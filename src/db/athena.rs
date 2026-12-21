//! Athena shares the SQL grid, with explicit workgroup/cost settings. This is a
//! job API: submit + status poll(s) + result page(s) are unavoidable dependencies.
//! Catalog discovery uses ListTableMetadata directly, never billable SQL queries.
use super::*;
use crate::{aws_connection::AthenaConfig, aws_http::Client};
use serde_json::{Value as Json, json};
use std::time::Instant;

pub(super) struct AthenaDriver {
    settings: crate::aws_connection::AthenaSettings,
    client: Client,
    cancel: Arc<AtomicBool>,
    objects: Vec<Object>,
    uncertain: bool,
}
impl AthenaDriver {
    pub(super) fn open(config: AthenaConfig, cancel: Arc<AtomicBool>) -> Result<Self, String> {
        config.settings.validate()?;
        let client = Client::new(config.settings.aws.clone(), config.credentials)
            .map_err(|e| e.to_string())?;
        Ok(Self {
            settings: config.settings,
            client,
            cancel,
            objects: vec![],
            uncertain: false,
        })
    }
    fn call(&self, action: &str, body: &Json) -> Result<Json, String> {
        self.client
            .call(action, body, &self.cancel)
            .map_err(|e| e.to_string())
    }
    fn stop(&self, id: &str) -> Result<(), String> {
        self.client
            .call(
                "StopQueryExecution",
                &json!({"QueryExecutionId":id}),
                &AtomicBool::new(false),
            )
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
    fn run(&mut self, sql: &str, safe: bool) -> Result<Grid, String> {
        if self.uncertain {
            return Err("A previous Athena submission has an unknown outcome. Check the workgroup query history before reconnecting or retrying.".into());
        }
        let has_header = validate(sql, safe)?;
        if self.cancel.load(Ordering::Relaxed) {
            return Err("Cancelled before submitting Athena query".into());
        }
        let start = Instant::now();
        let mut entropy = [0u8; 32];
        ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut entropy)
            .map_err(|_| "Unable to generate Athena request token")?;
        let token: String = entropy.iter().map(|byte| format!("{byte:02x}")).collect();
        let mut body = json!({"QueryString":sql,"ClientRequestToken":token,"QueryExecutionContext":{"Catalog":self.settings.catalog,"Database":self.settings.database},"WorkGroup":self.settings.workgroup});
        if !self.settings.output_location.is_empty() {
            body["ResultConfiguration"] = json!({"OutputLocation":self.settings.output_location});
        }
        if let Some(age) = self.settings.reuse_minutes {
            body["ResultReuseConfiguration"] =
                json!({"ResultReuseByAgeConfiguration":{"Enabled":true,"MaxAgeInMinutes":age}});
        }
        // Do not lose the execution ID when cancellation arrives during submission.
        // Never retry a possibly accepted submission, even though its token is unique.
        let submitted = self.client.submit("StartQueryExecution", &body, &self.cancel).map_err(|error| {
            if error.code.as_deref().is_none_or(|code| code == "RequestFailed") { self.uncertain = true; }
            format!("{error}. Submission token: {token}. Check the workgroup query history before retrying.")
        })?;
        let id = crate::backend_http::job_id(&submitted["QueryExecutionId"]).ok_or_else(|| { self.uncertain = true; "Athena submission returned an invalid execution ID; inspect workgroup history before retrying".to_string() })?.to_owned();
        let mut polls = 0usize;
        let execution = loop {
            if self.cancel.load(Ordering::Relaxed) || start.elapsed() > Duration::from_secs(300) {
                if !safe {
                    self.uncertain = true;
                }
                return match self.stop(&id) {
                    Ok(()) => Err(format!(
                        "Cancellation requested for Athena query {id}. Check its final status in the workgroup before retrying writes."
                    )),
                    Err(error) => {
                        self.uncertain = true;
                        Err(format!(
                            "Could not cancel Athena query {id}: {error}. It may still be running."
                        ))
                    }
                };
            }
            // Status calls must preserve their response when cancellation arrives;
            // the next loop iteration then issues StopQueryExecution exactly once.
            let status = self.client.call("GetQueryExecution", &json!({"QueryExecutionId":id}), &self.cancel)
                .map_err(|e| {
                    self.uncertain = true;
                    let cleanup = if self.stop(&id).is_ok() { "Cancellation requested" } else { "Cancellation could not be confirmed" };
                    format!("Could not determine status of Athena query {id}: {e}. {cleanup}; check query history before retrying.")
                })?;
            match status["QueryExecution"]["Status"]["State"].as_str() {
                Some("SUCCEEDED") => break status["QueryExecution"].clone(),
                Some("FAILED") => {
                    return Err(format!(
                        "Athena query {id} failed. Inspect its workgroup query details for the server error."
                    ));
                }
                Some("CANCELLED") => return Err(format!("Athena query {id} was cancelled")),
                Some("QUEUED" | "RUNNING") => {}
                _ => {
                    self.uncertain = true;
                    let _ = self.stop(&id);
                    return Err(format!(
                        "Unknown status for Athena query {id}; inspect workgroup history"
                    ));
                }
            }
            polls += 1;
            // Bounded backoff avoids busy polling; cancellation observed every 50ms.
            let delay = Duration::from_millis((250 + polls as u64 * 250).min(2000));
            let until = Instant::now() + delay;
            while Instant::now() < until && !self.cancel.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(50));
            }
        };
        let mut grid = Grid::default();
        let mut note = format!("Athena query {id} · Workgroup {}", self.settings.workgroup);
        if let Some(bytes) = execution["Statistics"]["DataScannedInBytes"].as_u64() {
            note.push_str(&format!(" · {bytes} bytes scanned"));
        }
        if execution["Statistics"]["ResultReuseInformation"]["ReusedPreviousResult"] == true {
            note.push_str(" · Reused previous result");
        }
        grid.execution_note = Some(note.chars().take(240).collect());
        let mut details =
            WarehouseExecution::new(WarehouseContext::athena(&self.settings), id.clone());
        details.bytes_scanned = execution["Statistics"]["DataScannedInBytes"].as_u64();
        details.reused_result =
            execution["Statistics"]["ResultReuseInformation"]["ReusedPreviousResult"].as_bool();
        grid.warehouse_execution = Some(Arc::new(details));
        let mut next: Option<String> = None;
        let mut seen = std::collections::HashSet::new();
        let mut first = true;
        let mut bytes = 0usize;
        loop {
            let mut request =
                json!({"QueryExecutionId":id,"MaxResults":1000,"QueryResultType":"DATA_ROWS"});
            if let Some(token) = &next {
                request["NextToken"] = json!(token);
            }
            let response = self.call("GetQueryResults", &request).map_err(|error| format!("{error}. Athena query {id} completed; rerun is not required to recover its results."))?;
            append_page(&mut grid, &response, first, has_header, &mut bytes)?;
            first = false;
            next = crate::backend_http::page_token(&response["NextToken"])?;
            if next.is_none() || grid.rows.len() >= QUERY_LIMIT || bytes >= BYTE_LIMIT {
                grid.truncated |= next.is_some();
                break;
            }
            if !seen.insert(next.clone().unwrap()) || seen.len() > 100 {
                return Err(
                    "Athena results returned excessive or repeated pagination tokens".into(),
                );
            }
        }
        grid.elapsed = start.elapsed();
        grid.query_source = Some(QuerySource::statement(sql));
        Ok(grid)
    }
}
impl Driver for AthenaDriver {
    fn engine_name(&self) -> &'static str {
        "Amazon Athena"
    }
    fn sql_dialect(&self) -> crate::sql::Dialect {
        crate::sql::Dialect::Postgres
    }
    fn set_cancellation(&mut self, cancel: Arc<AtomicBool>) {
        self.cancel = cancel;
    }
    fn transaction_state(&mut self) -> TransactionState {
        if self.uncertain {
            TransactionState::Disconnected
        } else {
            TransactionState::Idle
        }
    }
    fn objects(&mut self) -> Result<Vec<Object>, String> {
        let mut objects = Vec::new();
        let mut retained_bytes = 0usize;
        let mut next: Option<String> = None;
        let mut seen = std::collections::HashSet::new();
        loop {
            let mut body = json!({"CatalogName":self.settings.catalog,"DatabaseName":self.settings.database,"WorkGroup":self.settings.workgroup,"MaxResults":50});
            if let Some(token) = &next {
                body["NextToken"] = json!(token);
            }
            let response = self.call("ListTableMetadata", &body)?;
            let tables = response["TableMetadataList"]
                .as_array()
                .ok_or("Athena catalog response is missing table metadata")?;
            for table in tables {
                if objects.len() >= 5000 {
                    return Err(
                        "Athena catalog exceeds 5,000 objects; choose a smaller database".into(),
                    );
                }
                let name = table["Name"]
                    .as_str()
                    .ok_or("Athena catalog returned an invalid table name")?;
                catalog_text(name, 1024)?;
                catalog_charge(
                    &mut retained_bytes,
                    std::mem::size_of::<Object>() + name.len() + self.settings.database.len() + 4,
                )?;
                let mut columns = Vec::new();
                for field in ["Columns", "PartitionKeys"] {
                    if let Some(values) = table[field].as_array() {
                        for column in values {
                            if columns.len() >= 4096 {
                                return Err("Athena table exceeds 4,096 catalog columns; choose a narrower catalog".into());
                            }
                            let column_name = column["Name"]
                                .as_str()
                                .ok_or("Athena catalog column is missing its name")?;
                            let data_type = column["Type"]
                                .as_str()
                                .ok_or("Athena catalog column is missing its type")?;
                            catalog_text(column_name, 1024)?;
                            catalog_text(data_type, 16 * 1024)?;
                            catalog_charge(
                                &mut retained_bytes,
                                std::mem::size_of::<Column>() + column_name.len() + data_type.len(),
                            )?;
                            columns.push(Column {
                                name: column_name.into(),
                                data_type: data_type.into(),
                                not_null: false,
                                default: String::new(),
                                pk: false,
                                generated: true,
                            });
                        }
                    }
                }
                objects.push(Object {
                    name: name.into(),
                    schema: Some(self.settings.database.clone()),
                    display_name: None,
                    foreign_keys: vec![],
                    metadata_error: None,
                    columns,
                    kind: if table["TableType"] == "VIRTUAL_VIEW" {
                        "view"
                    } else {
                        "table"
                    }
                    .into(),
                    ddl: String::new(),
                });
            }
            next = crate::backend_http::page_token(&response["NextToken"])?;
            if next.is_none() {
                break;
            }
            if !seen.insert(next.clone().unwrap()) || seen.len() > 100 {
                return Err(
                    "Athena catalog returned excessive or repeated continuation tokens".into(),
                );
            }
        }
        self.objects = objects.clone();
        Ok(objects)
    }
    fn execute(&mut self, sql: &str, safe: bool, _: &AtomicBool) -> ScriptResult {
        let start = Instant::now();
        match self.run(sql, safe) {
            Ok(grid) => ScriptResult {
                grids: vec![Arc::new(grid)],
                elapsed: start.elapsed(),
                ..Default::default()
            },
            Err(error) => ScriptResult {
                error: Some(error),
                elapsed: start.elapsed(),
                ..Default::default()
            },
        }
    }
    fn browse(&mut self, request: &Browse) -> Result<TableData, String> {
        let object = self
            .objects
            .iter()
            .find(|object| object.name == request.table)
            .ok_or("Refresh the Athena catalog before browsing this table")?;
        let columns = object.columns.clone();
        let names: Vec<_> = columns.iter().map(|c| c.name.clone()).collect();
        if !request.filters.is_empty() || !request.filter.is_empty() {
            return Err("Use the SQL editor WHERE clause to filter Athena tables. Queries may scan billable data.".into());
        }
        let mut sql = format!(
            "SELECT * FROM {}.{}.{}",
            quote(&self.settings.catalog),
            quote(&self.settings.database),
            quote(&request.table)
        );
        if let Some((name, desc)) = &request.sort {
            if !names.contains(name) {
                return Err("Unknown sort column; refresh the catalog".into());
            }
            sql.push_str(&format!(
                " ORDER BY {} {}",
                quote(name),
                if *desc { "DESC" } else { "ASC" }
            ));
        }
        // Athena engine v3 supports OFFSET before LIMIT. Large offsets still scan data.
        sql.push_str(&format!(
            " OFFSET {} LIMIT {}",
            request.offset,
            request.page_size() + 1
        ));
        let mut grid = self.run(&sql, true)?;
        grid.truncated |= grid.rows.len() > request.page_size();
        grid.rows.truncate(request.page_size());
        grid.set_browse_total(request.offset, None);
        Ok(TableData {
            details_loaded: true,
            sql,
            parameters: vec![],
            grid,
            columns,
            indexes: vec![],
            triggers: vec![],
            foreign_keys: vec![],
        })
    }
    fn plan(&mut self, _: &[Change]) -> Result<ChangePlan, String> {
        Err(
            "Athena grid editing is unavailable; use an explicit SQL statement with Safe mode off"
                .into(),
        )
    }
    fn apply(&mut self, _: &ChangePlan) -> Result<(), String> {
        Err("Athena grid editing is unavailable".into())
    }
}
fn quote(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}
fn validate(sql: &str, safe: bool) -> Result<bool, String> {
    use sqlparser::{
        ast::Statement,
        dialect::GenericDialect,
        parser::Parser,
        tokenizer::{Token, Tokenizer},
    };
    if sql.len() > 262144 {
        return Err("Athena SQL exceeds 256 KiB".into());
    }
    let statements = Parser::parse_sql(&GenericDialect {}, sql)
        .map_err(|e| format!("Could not validate Athena SQL: {e}"))?;
    if statements.len() != 1 {
        return Err("Run one Athena statement at a time".into());
    }
    let words: Vec<String> = Tokenizer::new(&GenericDialect {}, sql)
        .tokenize()
        .map_err(|e| e.to_string())?
        .into_iter()
        .filter_map(|token| match token {
            Token::Word(word) if word.quote_style.is_none() => {
                Some(word.value.to_ascii_uppercase())
            }
            _ => None,
        })
        .collect();
    if words.first().is_some_and(|w| {
        matches!(
            w.as_str(),
            "BEGIN" | "START" | "COMMIT" | "ROLLBACK" | "PREPARE" | "EXECUTE"
        )
    }) {
        return Err("Athena session transactions and prepared execution are unavailable".into());
    }
    if safe
        && (!matches!(statements.first(), Some(Statement::Query(_)))
            || words.iter().any(|w| {
                matches!(
                    w.as_str(),
                    "INTO"
                        | "INSERT"
                        | "UPDATE"
                        | "DELETE"
                        | "MERGE"
                        | "CREATE"
                        | "DROP"
                        | "ALTER"
                        | "UNLOAD"
                        | "EXTERNAL"
                        | "FUNCTION"
                )
            }))
    {
        return Err("Safe mode permits SELECT queries only on Athena".into());
    }
    if safe {
        super::function_safety::validate(&statements)?;
    }
    Ok(matches!(statements.first(), Some(Statement::Query(_))))
}
fn append_page(
    grid: &mut Grid,
    response: &Json,
    first: bool,
    has_header: bool,
    bytes: &mut usize,
) -> Result<(), String> {
    let columns = response["ResultSet"]["ResultSetMetadata"]["ColumnInfo"]
        .as_array()
        .ok_or("Athena results are missing column metadata")?;
    if first {
        grid.columns = columns
            .iter()
            .map(|c| {
                c["Label"]
                    .as_str()
                    .or_else(|| c["Name"].as_str())
                    .unwrap_or("")
                    .into()
            })
            .collect();
    }
    if columns.len() != grid.columns.len() {
        return Err("Athena result schema changed between pages".into());
    }
    grid.affected = response["UpdateCount"]
        .as_u64()
        .unwrap_or(0)
        .min(usize::MAX as u64) as usize;
    let rows = response["ResultSet"]["Rows"]
        .as_array()
        .ok_or("Athena results are missing rows")?;
    // SELECT first pages contain column labels; utility/DDL results do not.
    for row in rows.iter().skip(usize::from(first && has_header)) {
        if grid.rows.len() >= QUERY_LIMIT {
            grid.truncated = true;
            break;
        }
        let values = row["Data"]
            .as_array()
            .ok_or("Athena returned invalid row data")?;
        let mut output = Vec::with_capacity(grid.columns.len());
        for index in 0..grid.columns.len() {
            match values.get(index).and_then(|v| v["VarCharValue"].as_str()) {
                Some(value) => {
                    *bytes += value.len();
                    output.push(Value::Text(value.into()));
                }
                None => output.push(Value::Null),
            }
        }
        if *bytes > BYTE_LIMIT {
            grid.truncated = true;
            break;
        }
        grid.rows.push(output);
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn safe_queries_reject_mutations_and_external_functions() {
        assert!(validate("SELECT 1", true).is_ok());
        for sql in [
            "CREATE TABLE x AS SELECT 1",
            "SELECT 1 INTO x",
            "DELETE FROM x",
            "SELECT 1; SELECT 2",
        ] {
            assert!(validate(sql, true).is_err(), "{sql}");
        }
    }
    #[test]
    fn result_pages_skip_header_once_and_preserve_null_and_decimal() {
        let mut grid = Grid::default();
        let mut bytes = 0;
        let response = json!({"ResultSet":{"ResultSetMetadata":{"ColumnInfo":[{"Name":"amount"}]},"Rows":[{"Data":[{"VarCharValue":"amount"}]},{"Data":[{"VarCharValue":"12345678901234567890.12"}]}]}});
        append_page(&mut grid, &response, true, true, &mut bytes).unwrap();
        let second = json!({"ResultSet":{"ResultSetMetadata":{"ColumnInfo":[{"Name":"amount"}]},"Rows":[{"Data":[{}]}]}});
        append_page(&mut grid, &second, false, true, &mut bytes).unwrap();
        assert_eq!(grid.rows.len(), 2);
        assert_eq!(grid.rows[1][0], Value::Null);
    }
}

#[cfg(test)]
mod protocol_tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader, Read, Write},
        net::TcpListener,
    };
    #[test]
    fn successful_query_submits_once_then_status_then_results() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}/", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            for operation in [
                "StartQueryExecution",
                "GetQueryExecution",
                "GetQueryResults",
            ] {
                let (socket, _) = listener.accept().unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut reader = BufReader::new(socket);
                let mut first = String::new();
                reader.read_line(&mut first).unwrap();
                assert_eq!(first, "POST / HTTP/1.1\r\n");
                let mut length = 0;
                let mut target = String::new();
                let mut signed = false;
                loop {
                    let mut header = String::new();
                    reader.read_line(&mut header).unwrap();
                    if header == "\r\n" {
                        break;
                    }
                    let lower = header.to_ascii_lowercase();
                    if let Some(value) = lower.strip_prefix("content-length:") {
                        length = value.trim().parse::<usize>().unwrap();
                    }
                    if let Some(value) = header
                        .split_once(':')
                        .filter(|(key, _)| key.eq_ignore_ascii_case("x-amz-target"))
                    {
                        target = value.1.trim().into();
                    }
                    signed |= lower.starts_with("authorization: aws4-hmac-sha256 ");
                }
                assert_eq!(target, format!("AmazonAthena.{operation}"));
                assert!(signed);
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                let body: Json = serde_json::from_slice(&body).unwrap();
                let response=match operation {
                    "StartQueryExecution"=>{assert_eq!(body["QueryString"],"SELECT 1");assert_eq!(body["WorkGroup"],"primary");assert_eq!(body["ClientRequestToken"].as_str().unwrap().len(),64);json!({"QueryExecutionId":"fixture-query"})},
                    "GetQueryExecution"=>json!({"QueryExecution":{"Status":{"State":"SUCCEEDED"},"Statistics":{"DataScannedInBytes":1024,"ResultReuseInformation":{"ReusedPreviousResult":false}}}}),
                    _=>json!({"ResultSet":{"ResultSetMetadata":{"ColumnInfo":[{"Name":"answer"}]},"Rows":[{"Data":[{"VarCharValue":"answer"}]},{"Data":[{"VarCharValue":"1"}]}]}}),
                }.to_string();
                write!(reader.get_mut(),"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}",response.len()).unwrap();
            }
        });
        let mut settings = crate::aws_connection::AthenaSettings::default();
        settings.aws.endpoint = endpoint;
        let credentials = crate::aws_connection::Credentials {
            access_key_id: "TESTKEY".into(),
            secret_access_key: "test-secret".into(),
            session_token: String::new(),
        };
        let mut driver = AthenaDriver::open(
            AthenaConfig {
                settings,
                credentials,
            },
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap();
        let result = driver.run("SELECT 1", true).unwrap();
        assert_eq!(result.rows, vec![vec![Value::Text("1".into())]]);
        let details = result.warehouse_execution.as_ref().unwrap();
        assert_eq!(details.provider_id, "fixture-query");
        assert_eq!(details.bytes_scanned, Some(1024));
        assert_eq!(details.reused_result, Some(false));
        server.join().unwrap();
    }
}

#[cfg(test)]
#[path = "athena_adversarial.rs"]
mod adversarial;

fn catalog_text(value: &str, limit: usize) -> Result<(), String> {
    if value.is_empty() || value.len() > limit || value.chars().any(char::is_control) {
        return Err("Athena catalog metadata exceeds supported field bounds".into());
    }
    Ok(())
}
fn catalog_charge(total: &mut usize, bytes: usize) -> Result<(), String> {
    *total = total.saturating_add(bytes);
    if *total > 16 * 1024 * 1024 {
        return Err(
            "Athena catalog exceeds the 16 MiB retained metadata budget; choose a smaller database"
                .into(),
        );
    }
    Ok(())
}
#[cfg(test)]
mod catalog_bounds_tests {
    use super::*;
    #[test]
    fn metadata_budget_accumulates_across_pages_before_cloning() {
        let mut total = 0;
        for _ in 0..16 {
            catalog_charge(&mut total, 1024 * 1024).unwrap();
        }
        assert!(catalog_charge(&mut total, 1).is_err());
        assert!(catalog_text(&"x".repeat(1025), 1024).is_err());
        assert!(catalog_text("bad\nname", 1024).is_err());
    }
}
