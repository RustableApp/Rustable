//! Cloud SQL jobs with bounded results and no automatic replay. BigQuery uses
//! a billed-byte cap for browsing; result schema and values come from the same
//! query response. Each backend documents its actual job round trips.
#[cfg(test)]
mod adversarial_tests;
mod bigquery;
mod snowflake;
use super::*;
use crate::cloud_warehouse_connection::{Config, Engine, TokenKind};
use serde_json::{Value as Json, json};
use std::time::Instant;

pub(super) struct CloudWarehouseDriver {
    config: Config,
    endpoint: reqwest::Url,
    http: crate::backend_http::Transport,
    cancel: Arc<AtomicBool>,
    objects: Vec<Object>,
    uncertain: bool,
}
struct Response {
    status: u16,
    value: Json,
}
struct Failure {
    message: String,
    ambiguous: bool,
}
impl CloudWarehouseDriver {
    pub(super) fn open(config: Config, cancel: Arc<AtomicBool>) -> Result<Self, String> {
        config.settings.validate()?;
        if config.token.is_empty() || config.token.chars().any(char::is_whitespace) {
            return Err(
                "Enter an access token without whitespace. Tokens are not refreshed automatically."
                    .into(),
            );
        }
        let endpoint = reqwest::Url::parse(&config.settings.endpoint)
            .map_err(|_| "Invalid warehouse endpoint")?;
        if endpoint.host_str().is_none()
            || !endpoint.username().is_empty()
            || endpoint.password().is_some()
            || endpoint.query().is_some()
            || endpoint.fragment().is_some()
            || endpoint.path() != "/"
        {
            return Err(
                "Warehouse endpoint must be a root URL without credentials or query parameters"
                    .into(),
            );
        }
        let http = crate::backend_http::Transport::new()
            .map_err(|_| "Could not initialize warehouse HTTPS transport")?;
        Ok(Self {
            config,
            endpoint,
            http,
            cancel,
            objects: vec![],
            uncertain: false,
        })
    }
    fn request(
        &self,
        method: reqwest::Method,
        path: &[&str],
        parameters: &[(&str, String)],
        body: Option<Json>,
    ) -> Result<Response, Failure> {
        let mut url = self.endpoint.clone();
        {
            let mut parts = url.path_segments_mut().map_err(|_| Failure {
                message: "Invalid API endpoint".into(),
                ambiguous: false,
            })?;
            parts.clear();
            for part in path {
                parts.push(part);
            }
        }
        let mut request = self
            .http
            .client
            .request(method.clone(), url)
            .query(parameters)
            .bearer_auth(&self.config.token)
            .header("Accept", "application/json");
        if self.config.settings.engine == Engine::Snowflake {
            request = request.header(
                "X-Snowflake-Authorization-Token-Type",
                match self.config.settings.token_kind {
                    TokenKind::OAuth => "OAUTH",
                    TokenKind::PersonalAccessToken => "PROGRAMMATIC_ACCESS_TOKEN",
                },
            );
        }
        if let Some(body) = body {
            let body = body.to_string();
            if body.len() > 1024 * 1024 {
                return Err(Failure {
                    message: "Warehouse request exceeds 1 MiB".into(),
                    ambiguous: false,
                });
            }
            request = request
                .header("Content-Type", "application/json")
                .body(body);
        }
        let stopping = path.last() == Some(&"cancel");
        let submission = method == reqwest::Method::POST && !stopping;
        if !stopping && self.cancel.load(Ordering::Relaxed) {
            return Err(Failure {
                message: "Cancelled before dispatch".into(),
                ambiguous: false,
            });
        }
        let never_cancel = AtomicBool::new(false);
        let response = self
            .http
            .send(
                request,
                if stopping {
                    &never_cancel
                } else {
                    &self.cancel
                },
                Duration::from_secs(if stopping { 5 } else { 35 }),
                if submission {
                    Duration::from_secs(2)
                } else {
                    Duration::ZERO
                },
                BYTE_LIMIT,
            )
            .map_err(|error| Failure {
                message: match error {
                    crate::backend_http::Error::Cancelled => {
                        "Warehouse request cancelled; the server may have received it"
                    }
                    crate::backend_http::Error::Timeout => {
                        "Warehouse request timed out; the server may have received it"
                    }
                    crate::backend_http::Error::Transport => {
                        "Warehouse connection failed or response was interrupted"
                    }
                    crate::backend_http::Error::TooLarge => {
                        "Warehouse response exceeds 16 MiB; narrow the result"
                    }
                }
                .into(),
                ambiguous: true,
            })?;
        let status = response.status.as_u16();
        let bytes = response.bytes;
        if !(200..300).contains(&status)
            && !(status == 408 && self.config.settings.engine == Engine::Snowflake)
        {
            let hint = match status {
                401 => "access token expired or invalid; reconnect with a fresh token",
                403 => "insufficient permissions or query cost limit exceeded",
                404 => "project, database, dataset, or statement not found",
                429 => "service is busy; retry manually",
                _ => "check query syntax and service query history",
            };
            return Err(Failure {
                message: format!("Warehouse HTTP {status}: {hint}"),
                ambiguous: status >= 500,
            });
        }
        let value = if bytes.is_empty() {
            json!({})
        } else {
            serde_json::from_slice(&bytes).map_err(|_| Failure {
                message: "Warehouse returned invalid JSON".into(),
                ambiguous: true,
            })?
        };
        Ok(Response { status, value })
    }
    fn check(&self) -> Result<(), String> {
        if self.cancel.load(Ordering::Relaxed) {
            Err("Cancelled".into())
        } else {
            Ok(())
        }
    }
    fn run(&mut self, sql: &str, safe: bool) -> Result<Grid, String> {
        if self.uncertain {
            return Err("Previous warehouse query outcome is unknown. Inspect query history before reconnecting or retrying writes.".into());
        }
        validate(sql, self.config.settings.engine, safe)?;
        self.check()?;
        let started = Instant::now();
        let mut grid = match self.config.settings.engine {
            Engine::BigQuery => self.bigquery_query(sql, safe)?,
            Engine::Snowflake => self.snowflake_query(sql, safe)?,
        };
        grid.elapsed = started.elapsed();
        grid.query_source = Some(QuerySource::statement(sql));
        Ok(grid)
    }
}
impl Driver for CloudWarehouseDriver {
    fn engine_name(&self) -> &'static str {
        self.config.settings.engine.label()
    }
    fn sql_dialect(&self) -> crate::sql::Dialect {
        match self.config.settings.engine {
            Engine::BigQuery => crate::sql::Dialect::BigQuery,
            Engine::Snowflake => crate::sql::Dialect::Snowflake,
        }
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
        self.check()?;
        let objects = match self.config.settings.engine {
            Engine::BigQuery => self.bigquery_objects()?,
            Engine::Snowflake => self.snowflake_objects()?,
        };
        self.objects = objects.clone();
        Ok(objects)
    }
    fn execute(&mut self, sql: &str, safe: bool, _: &AtomicBool) -> ScriptResult {
        let started = Instant::now();
        match self.run(sql, safe) {
            Ok(grid) => ScriptResult {
                grids: vec![Arc::new(grid)],
                elapsed: started.elapsed(),
                ..Default::default()
            },
            Err(error) => ScriptResult {
                error: Some(error),
                elapsed: started.elapsed(),
                ..Default::default()
            },
        }
    }
    fn browse(&mut self, request: &Browse) -> Result<TableData, String> {
        self.check()?;
        if !self.objects.iter().any(|o| o.name == request.table) {
            return Err("Refresh the catalog before browsing this table".into());
        }
        match self.config.settings.engine {
            Engine::BigQuery => self.bigquery_browse(request),
            Engine::Snowflake => self.snowflake_browse(request),
        }
    }
    fn plan(&mut self, _: &[Change]) -> Result<ChangePlan, String> {
        Err("Warehouse grid editing is unavailable. Use explicit SQL with Safe mode off.".into())
    }
    fn apply(&mut self, _: &ChangePlan) -> Result<(), String> {
        Err("Warehouse grid editing is unavailable".into())
    }
}
fn validate(sql: &str, engine: Engine, safe: bool) -> Result<(), String> {
    use sqlparser::{
        ast::Statement,
        dialect::{BigQueryDialect, Dialect, SnowflakeDialect},
        parser::Parser,
        tokenizer::{Token, Tokenizer},
    };
    if sql.len() > 256 * 1024 {
        return Err("Warehouse SQL exceeds 256 KiB".into());
    }
    let dialect: &dyn Dialect = match engine {
        Engine::BigQuery => &BigQueryDialect {},
        Engine::Snowflake => &SnowflakeDialect {},
    };
    let statements = Parser::parse_sql(dialect, sql)
        .map_err(|e| format!("Could not validate warehouse SQL: {e}"))?;
    if statements.len() != 1 {
        return Err("Run one warehouse statement at a time".into());
    }
    let words: Vec<_> = Tokenizer::new(dialect, sql)
        .tokenize()
        .map_err(|e| e.to_string())?
        .into_iter()
        .filter_map(|t| match t {
            Token::Word(w) if w.quote_style.is_none() => Some(w.value.to_ascii_uppercase()),
            _ => None,
        })
        .collect();
    if words.first().is_some_and(|word| {
        matches!(
            word.as_str(),
            "BEGIN"
                | "START"
                | "COMMIT"
                | "ROLLBACK"
                | "SET"
                | "USE"
                | "EXECUTE"
                | "CALL"
                | "DECLARE"
                | "PREPARE"
        )
    }) {
        return Err("Session commands, scripts, procedures, and explicit transactions are unavailable on this warehouse connection".into());
    }
    if safe
        && (!matches!(statements.first(), Some(Statement::Query(_)))
            || words.iter().any(|word| {
                matches!(
                    word.as_str(),
                    "INTO"
                        | "INSERT"
                        | "UPDATE"
                        | "DELETE"
                        | "MERGE"
                        | "CREATE"
                        | "ALTER"
                        | "DROP"
                        | "EXPORT"
                        | "EXTERNAL_QUERY"
                        | "NEXTVAL"
                        | "NEXT"
                )
            }))
    {
        return Err("Safe mode permits SELECT queries only on cloud warehouses".into());
    }
    if safe {
        super::function_safety::validate(&statements)?;
    }
    Ok(())
}
fn token() -> Result<String, String> {
    let mut data = [0u8; 16];
    ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut data)
        .map_err(|_| "Unable to generate warehouse request ID")?;
    data[6] = (data[6] & 0x0f) | 0x40;
    data[8] = (data[8] & 0x3f) | 0x80;
    Ok(data.iter().map(|b| format!("{b:02x}")).collect())
}
fn quote(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}
fn literal(value: &str) -> String {
    format!("'{}'", value.replace('\\', "\\\\").replace('\'', "''"))
}
fn table_data(sql: String, grid: Grid, columns: Vec<Column>) -> TableData {
    TableData {
        details_loaded: true,
        sql,
        parameters: vec![],
        grid,
        columns,
        indexes: vec![],
        triggers: vec![],
        foreign_keys: vec![],
    }
}
fn column(name: String, data_type: String) -> Column {
    Column {
        name,
        data_type,
        not_null: false,
        default: String::new(),
        pk: false,
        generated: true,
    }
}
fn wait(cancel: &AtomicBool, delay: Duration) {
    let until = Instant::now() + delay;
    while Instant::now() < until && !cancel.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader, Read, Write},
        net::{TcpListener, TcpStream},
    };
    pub(super) fn read(socket: TcpStream) -> (TcpStream, String, Json) {
        socket.set_nonblocking(false).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut reader = BufReader::new(socket);
        let mut first = String::new();
        reader.read_line(&mut first).unwrap();
        let mut length = 0;
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            if line == "\r\n" {
                break;
            }
            if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                length = value.trim().parse::<usize>().unwrap();
            }
        }
        let mut body = vec![0; length];
        reader.read_exact(&mut body).unwrap();
        let value = if body.is_empty() {
            Json::Null
        } else {
            serde_json::from_slice(&body).unwrap()
        };
        (reader.into_inner(), first, value)
    }
    pub(super) fn reply(mut socket: TcpStream, status: u16, value: Json) {
        let body = value.to_string();
        write!(socket,"HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
    }
    pub(super) fn config(engine: Engine, endpoint: String) -> Config {
        let mut settings = crate::cloud_warehouse_connection::Settings::new(engine);
        settings.endpoint = endpoint;
        settings.project = "fixture-project".into();
        settings.database = "fixture_dataset".into();
        settings.warehouse = "FIXTURE".into();
        Config {
            settings,
            token: "fixture-access-token".into(),
        }
    }
    #[test]
    fn safe_mode_denies_mutations_and_scripts() {
        for engine in [Engine::BigQuery, Engine::Snowflake] {
            assert!(validate("SELECT 1", engine, true).is_ok());
            for sql in [
                "DELETE FROM events",
                "SELECT 1; SELECT 2",
                "BEGIN",
                "SELECT 1 INTO other",
            ] {
                assert!(validate(sql, engine, true).is_err(), "{engine:?}: {sql}");
            }
        }
    }
    #[test]
    fn bigquery_browse_uses_bounded_job_schema_and_rows_together() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}/", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (socket, path, body) = read(listener.accept().unwrap().0);
            assert!(path.starts_with("POST /bigquery/v2/projects/fixture-project/queries "));
            assert_eq!(body["maximumBytesBilled"], "1073741824");
            assert_eq!(body["timeoutMs"], 1000);
            assert!(
                body["query"]
                    .as_str()
                    .unwrap()
                    .contains("LIMIT 501 OFFSET 0")
            );
            std::thread::sleep(Duration::from_millis(40));
            reply(
                socket,
                200,
                json!({"jobReference":{"jobId":"browse-job"},"jobComplete":true,"totalBytesProcessed":"1234","totalBytesBilled":"2048","cacheHit":false,
                "schema":{"fields":[{"name":"fresh_b","type":"INTEGER"},{"name":"fresh_a","type":"INTEGER"}]},
                "rows":[{"f":[{"v":"42"},{"v":"7"}]}]}),
            );
            listener.set_nonblocking(true).unwrap();
            assert!(
                listener.accept().is_err(),
                "completed browse needs no describe or poll exchange"
            );
        });
        let mut driver = CloudWarehouseDriver::open(
            config(Engine::BigQuery, endpoint),
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap();
        driver.objects.push(Object {
            name: "events".into(),
            kind: "table".into(),
            schema: None,
            display_name: None,
            foreign_keys: vec![],
            metadata_error: None,
            columns: vec![
                column("stale_a".into(), String::new()),
                column("stale_b".into(), String::new()),
            ],
            ddl: String::new(),
        });
        let started = Instant::now();
        let result = driver
            .browse(&Browse {
                table: "events".into(),
                ..Default::default()
            })
            .unwrap();
        eprintln!(
            "BQ bounded browse: one completed-query exchange with40ms simulated RTT took {:?}",
            started.elapsed()
        );
        assert_eq!(result.grid.columns, ["fresh_b", "fresh_a"]);
        assert_eq!(
            result.grid.rows,
            vec![vec![Value::Text("42".into()), Value::Text("7".into())]]
        );
        let details = result.grid.warehouse_execution.as_ref().unwrap();
        assert_eq!(details.provider_id, "browse-job");
        assert!(
            details.returned_location.is_none(),
            "configured location is not a server-reported value"
        );
        assert_eq!(details.bytes_processed, Some(1234));
        assert_eq!(details.bytes_billed, Some(2048));
        assert_eq!(details.reused_result, Some(false));
        assert!(result.grid.execution_note.unwrap().contains("billing cap"));
        server.join().unwrap();
        driver.config.settings.maximum_bytes_billed = None;
        assert!(
            driver
                .browse(&Browse {
                    table: "events".into(),
                    ..Default::default()
                })
                .err()
                .unwrap()
                .contains("billed-byte limit")
        );
    }
    #[test]
    fn snowflake_completed_statement_needs_no_status_or_describe_request() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}/", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (socket, _) = listener.accept().unwrap();
            let (socket, path, body) = read(socket);
            assert!(path.starts_with("POST /api/v2/statements?requestId="));
            assert_eq!(body["statement"], "SELECT 1");
            assert!(body.get("role").is_none());
            reply(
                socket,
                200,
                json!({"statementHandle":"fixture-handle","resultSetMetaData":{"numRows":1,"rowType":[{"name":"answer","type":"FIXED"}],"partitionInfo":[{"rowCount":1,"uncompressedSize":20}]},"data":[["1"]]}),
            );
        });
        let mut driver = CloudWarehouseDriver::open(
            config(Engine::Snowflake, endpoint),
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap();
        let grid = driver.run("SELECT 1", true).unwrap();
        assert_eq!(grid.rows, vec![vec![Value::Text("1".into())]]);
        let details = grid.warehouse_execution.as_ref().unwrap();
        assert_eq!(details.provider_id, "fixture-handle");
        assert!(details.bytes_billed.is_none());
        assert!(matches!(
            details.context,
            WarehouseContext::Snowflake { .. }
        ));
        server.join().unwrap();
    }
    #[test]
    fn bigquery_submits_once_then_polls_existing_job() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}/", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            for first in [true, false] {
                let (socket, _) = listener.accept().unwrap();
                let (socket, path, body) = read(socket);
                if first {
                    assert!(
                        path.starts_with("POST /bigquery/v2/projects/fixture-project/queries HTTP")
                    );
                    assert_eq!(body["maximumBytesBilled"], "1073741824");
                    reply(
                        socket,
                        200,
                        json!({"jobReference":{"jobId":"fixture-job","location":"US"},"jobComplete":false}),
                    );
                } else {
                    assert!(path.starts_with(
                        "GET /bigquery/v2/projects/fixture-project/queries/fixture-job?"
                    ));
                    reply(
                        socket,
                        200,
                        json!({"jobComplete":true,"schema":{"fields":[{"name":"answer","type":"INT64"}]},"rows":[{"f":[{"v":"1"}]}]}),
                    );
                }
            }
        });
        let mut driver = CloudWarehouseDriver::open(
            config(Engine::BigQuery, endpoint),
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap();
        assert_eq!(driver.run("SELECT 1", true).unwrap().rows.len(), 1);
        server.join().unwrap();
    }
}
