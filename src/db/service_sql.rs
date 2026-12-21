//! SQL service adapters. ClickHouse/D1 and unsafe libSQL use one HTTP exchange.
//! Safe libSQL uses describe+close then execute+close; no routine health check.
//! Official protocols: clickhouse.com/docs/interfaces/http,
//! docs.turso.tech/sdk/http/reference, developers.cloudflare.com/api/resources/d1/.
mod d1;
mod d1_browse;
mod d1_metadata;
#[cfg(test)]
mod d1_tests;
mod d1_values;
mod decode;
mod libsql;
use super::*;
use crate::service_connection::{Config, Engine};
use serde_json::{Value as Json, json};
use std::{future::Future, task::Poll};

pub(super) struct ServiceSqlDriver {
    config: Config,
    endpoint: reqwest::Url,
    client: reqwest::Client,
    runtime: tokio::runtime::Runtime,
    cancel: Arc<AtomicBool>,
    objects: Vec<Object>,
    uncertain: bool,
}
impl ServiceSqlDriver {
    pub(super) fn open(config: Config, cancel: Arc<AtomicBool>) -> Result<Self, String> {
        config.validate()?;
        let endpoint = endpoint(&config)?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| e.to_string())?;
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(120))
            .build()
            .map_err(|_| "Could not initialize HTTPS transport")?;
        Ok(Self {
            config,
            endpoint,
            client,
            runtime,
            cancel,
            objects: vec![],
            uncertain: false,
        })
    }
    fn request(&mut self, sql: &str, safe: bool) -> Result<Grid, String> {
        if self.uncertain {
            return Err("Reconnect before continuing. The previous request outcome is unknown; verify writes before retrying.".into());
        }
        if self.cancel.load(Ordering::Acquire) {
            return Err("Query cancelled before sending".into());
        }
        if self.config.settings.engine == Engine::Libsql && safe {
            return self.libsql_readonly(sql);
        }
        let started = std::time::Instant::now();
        let engine = self.config.settings.engine;
        let mut request = self.client.post(self.endpoint.clone());
        match engine {
            Engine::ClickHouse => {
                request = request
                    .basic_auth(&self.config.settings.username, Some(&self.config.secret))
                    .query(&[
                        ("database", self.config.settings.database.as_str()),
                        ("default_format", "JSONCompact"),
                        ("output_format_json_quote_decimals", "1"),
                        ("output_format_json_quote_64bit_integers", "1"),
                        ("wait_end_of_query", "1"),
                        ("max_result_rows", "5001"),
                        ("max_result_bytes", "12000000"),
                        ("result_overflow_mode", "throw"),
                        ("max_execution_time", "110"),
                    ]);
                if safe {
                    request = request.query(&[("readonly", "1")]);
                }
                request = request.body(sql.to_owned());
            }
            Engine::Libsql => {
                let operation = json!({"type":"execute","stmt":{"sql":sql,"want_rows":true}});
                request = request
                    .bearer_auth(&self.config.secret)
                    .header("Content-Type", "application/json")
                    .body(json!({"requests":[operation,{"type":"close"}]}).to_string());
            }
            Engine::CloudflareD1 => {
                request = request
                    .bearer_auth(&self.config.secret)
                    .header("Content-Type", "application/json")
                    .body(json!({"sql":sql,"params":[]}).to_string());
            }
        }
        let bytes = self.send_request(request, safe, true)?;
        let mut grid = decode::response(engine, &bytes, safe).map_err(|error| {
            if !safe {
                self.uncertain = true;
            }
            // Tokens must never appear even if a server echoes them in an error.
            if engine == Engine::CloudflareD1 {
                d1::redacted(&error, &self.config.secret, 2048)
            } else if self.config.secret.is_empty() {
                error
            } else {
                error.replace(&self.config.secret, "[redacted]")
            }
        })?;
        grid.elapsed = started.elapsed();
        grid.query_source = Some(QuerySource::statement(sql));
        Ok(grid)
    }
    fn send_request(
        &mut self,
        request: reqwest::RequestBuilder,
        safe: bool,
        cancellable: bool,
    ) -> Result<Vec<u8>, String> {
        let cancel = self.cancel.clone();
        let engine = self.config.settings.engine;
        let secret = &self.config.secret;
        let result = self.runtime.block_on(async {
            let operation = async {
                let mut response = request.send().await.map_err(|_| "Service request failed (network or timeout). The server may have received it.".to_string())?;
                let status = response.status();
                let mut bytes = Vec::new();
                while let Some(chunk) = response.chunk().await.map_err(|_| "Response interrupted; the server may have completed the query.".to_string())? {
                    if bytes.len().saturating_add(chunk.len()) > BYTE_LIMIT { return Err("Response exceeds 16 MiB. Add a LIMIT or select fewer columns; writes may already have completed.".into()); }
                    bytes.extend_from_slice(&chunk);
                }
                if !status.is_success() {
                    if engine == Engine::CloudflareD1 { return Err(d1::http_error(status.as_u16(), &bytes, secret)); }
                    // Server messages can echo SQL. Never echo response bodies which may
                    // contain credentials from proxies; status gives a safe actionable error.
                    return Err(format!("Service returned HTTP {}. Check endpoint, credentials, permissions, and query syntax.", status.as_u16()));
                }
                Ok(bytes)
            };
            let mut operation = std::pin::pin!(operation);
            let timer = tokio::time::sleep(Duration::from_millis(40));
            let mut timer = std::pin::pin!(timer);
            std::future::poll_fn(|cx| {
                if cancellable && cancel.load(Ordering::Acquire) { return Poll::Ready(Err("Request cancelled. The server may still finish it; verify writes before retrying.".into())); }
                if let Poll::Ready(result) = operation.as_mut().poll(cx) { return Poll::Ready(result); }
                if timer.as_mut().poll(cx).is_ready() { timer.as_mut().reset(tokio::time::Instant::now() + Duration::from_millis(40)); let _ = timer.as_mut().poll(cx); }
                Poll::Pending
            }).await
        });
        match result {
            Ok(bytes) => Ok(bytes),
            Err(error) => {
                if !safe {
                    self.uncertain = true;
                }
                Err(error)
            }
        }
    }
}

fn endpoint(config: &Config) -> Result<reqwest::Url, String> {
    let value = config.settings.endpoint.trim();
    let normalized = value
        .strip_prefix("libsql://")
        .or_else(|| value.strip_prefix("turso://"))
        .map(|rest| format!("https://{rest}"))
        .unwrap_or_else(|| value.into());
    let mut url =
        reqwest::Url::parse(&normalized).map_err(|_| "Enter a valid HTTPS endpoint URL")?;
    if !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err("Put credentials in their separate fields; endpoint URLs cannot include credentials, query parameters, or fragments.".into());
    }
    let local = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    if url.scheme() != "https" && !(url.scheme() == "http" && local) {
        return Err("HTTPS is required except for a local development server.".into());
    }
    match config.settings.engine {
        Engine::ClickHouse => {}
        Engine::Libsql => {
            let path = format!(
                "{}/v2/pipeline",
                url.path()
                    .trim_end_matches('/')
                    .trim_end_matches("/v2/pipeline")
            );
            url.set_path(&path);
        }
        Engine::CloudflareD1 => {
            let path = format!(
                "{}/accounts/{}/d1/database/{}/raw",
                url.path().trim_end_matches('/'),
                config.settings.account_id,
                config.settings.database
            );
            url.set_path(&path);
        }
    }
    Ok(url)
}
fn quote(value: &str, engine: Engine) -> String {
    if engine == Engine::ClickHouse {
        format!("`{}`", value.replace('\\', "\\\\").replace('`', "\\`"))
    } else {
        format!("\"{}\"", value.replace('"', "\"\""))
    }
}
fn text(value: Option<&Value>) -> String {
    match value {
        Some(Value::Text(s)) => s.clone(),
        Some(Value::Integer(n)) => n.to_string(),
        _ => String::new(),
    }
}

impl Driver for ServiceSqlDriver {
    fn sql_dialect(&self) -> crate::sql::Dialect {
        if self.config.settings.engine == Engine::ClickHouse {
            crate::sql::Dialect::ClickHouse
        } else {
            crate::sql::Dialect::Sqlite
        }
    }
    fn engine_name(&self) -> &'static str {
        self.config.settings.engine.label()
    }
    fn transaction_state(&mut self) -> TransactionState {
        if self.uncertain {
            TransactionState::Disconnected
        } else {
            TransactionState::Idle
        }
    }
    fn set_cancellation(&mut self, cancel: Arc<AtomicBool>) {
        self.cancel = cancel;
    }
    fn objects(&mut self) -> Result<Vec<Object>, String> {
        let sql = if self.config.settings.engine == Engine::ClickHouse {
            "SELECT name, if(engine = 'View' OR engine = 'MaterializedView', 'view', 'table'), create_table_query FROM system.tables WHERE database = currentDatabase() ORDER BY name LIMIT 5001"
        } else if self.config.settings.engine == Engine::CloudflareD1 {
            d1::CATALOG
        } else {
            "SELECT name, type, coalesce(sql, '') FROM sqlite_schema WHERE type IN ('table','view') AND name NOT LIKE 'sqlite_%' ORDER BY name LIMIT 5001"
        };
        let grid = self.request(sql, true)?;
        if grid.truncated {
            return Err("Catalog exceeds 5,000 objects. Choose a smaller database scope.".into());
        }
        self.objects = grid
            .rows
            .iter()
            .filter(|row| {
                self.config.settings.engine != Engine::CloudflareD1
                    || !d1::reserved(&text(row.first()))
            })
            .map(|row| Object {
                name: text(row.first()),
                kind: text(row.get(1)),
                ddl: text(row.get(2)),
                schema: None,
                display_name: None,
                foreign_keys: vec![],
                metadata_error: None,
                columns: vec![],
            })
            .collect();
        Ok(self.objects.clone())
    }
    fn definition(&mut self, name: &str) -> Result<String, String> {
        self.objects
            .iter()
            .find(|o| o.name == name)
            .map(|o| o.ddl.clone())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                "No definition is available. Refresh the catalog if the schema changed.".into()
            })
    }
    fn execute(&mut self, sql: &str, safe: bool, _cancel: &AtomicBool) -> ScriptResult {
        let start = std::time::Instant::now();
        let result = validate_statement(sql, self.config.settings.engine, safe)
            .and_then(|()| self.request(sql, safe));
        match result {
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
        if self.config.settings.engine == Engine::CloudflareD1 {
            return self.d1_browse(request);
        }
        let engine = self.config.settings.engine;
        if !self.objects.iter().any(|o| o.name == request.table) {
            return Err(
                "Table is absent from the catalog. Refresh the catalog before browsing.".into(),
            );
        }
        // Service response metadata describes all columns even for empty results.
        // Identifier validation uses names from prior metadata only when filtering.
        let known = self
            .objects
            .iter()
            .find(|o| o.name == request.table)
            .unwrap()
            .columns
            .iter()
            .map(|c| c.name.clone())
            .collect::<Vec<_>>();
        let mut filters = request.filters.clone();
        if !request.filter.is_empty() {
            if let Some(column) = &request.filter_column {
                filters.push(filters::Filter {
                    enabled: true,
                    column: column.clone(),
                    operator: "Contains".into(),
                    value: request.filter.clone(),
                });
            } else {
                return Err("Choose a column for searching this service table.".into());
            }
        }
        let predicate = if engine == Engine::ClickHouse {
            clickhouse_predicate(&filters, &known)?
        } else {
            filters::predicate(&filters, &known, crate::sql::Dialect::Sqlite)?
        };
        let mut sql = format!("SELECT * FROM {}", quote(&request.table, engine));
        if !predicate.is_empty() {
            sql.push_str(&format!(" WHERE {predicate}"));
        }
        if let Some((column, descending)) = &request.sort {
            if !known.contains(column) {
                return Err("Refresh the table before sorting by this column.".into());
            }
            sql.push_str(&format!(
                " ORDER BY {} {}",
                quote(column, engine),
                if *descending { "DESC" } else { "ASC" }
            ));
        }
        sql.push_str(&format!(
            " LIMIT {} OFFSET {}",
            request.page_size() + 1,
            request.offset
        ));
        let mut grid = self.request(&sql, true)?;
        grid.truncated |= grid.rows.len() > request.page_size();
        grid.rows.truncate(request.page_size());
        grid.set_browse_total(request.offset, None);
        let columns = grid
            .columns
            .iter()
            .map(|name| Column {
                name: name.clone(),
                data_type: String::new(),
                not_null: false,
                default: String::new(),
                pk: false,
                generated: true,
            })
            .collect::<Vec<_>>();
        if let Some(object) = self.objects.iter_mut().find(|o| o.name == request.table) {
            object.columns = columns.clone();
        }
        Ok(TableData {
            sql,
            parameters: vec![],
            grid,
            columns,
            indexes: vec![],
            triggers: vec![],
            foreign_keys: vec![],
            details_loaded: true,
        })
    }
    fn plan(&mut self, _: &[Change]) -> Result<ChangePlan, String> {
        Err("Grid editing is not yet supported for this service. Use an explicit SQL statement with Safe mode off.".into())
    }
    fn apply(&mut self, _: &ChangePlan) -> Result<(), String> {
        Err("Grid editing is not yet supported for this service.".into())
    }
}

fn validate_statement(sql: &str, engine: Engine, safe: bool) -> Result<(), String> {
    use sqlparser::{
        dialect::{ClickHouseDialect, Dialect, SQLiteDialect},
        parser::Parser,
        tokenizer::{Token, Tokenizer},
    };
    let dialect: &dyn Dialect = if engine == Engine::ClickHouse {
        &ClickHouseDialect {}
    } else {
        &SQLiteDialect {}
    };
    if engine == Engine::ClickHouse && crate::sql::clickhouse::ranges(sql, true)?.len() != 1 {
        return Err("Run one complete ClickHouse statement at a time.".into());
    }
    let statements = Parser::parse_sql(dialect, sql)
        .map_err(|e| format!("Could not validate this service statement: {e}"))?;
    if statements.len() != 1 {
        return Err("Run one statement at a time on this SQL service.".into());
    }
    let tokens = Tokenizer::new(dialect, sql)
        .tokenize()
        .map_err(|e| e.to_string())?;
    let words = tokens
        .iter()
        .filter_map(|t| {
            if let Token::Word(w) = t {
                Some(w.value.to_ascii_uppercase())
            } else {
                None
            }
        })
        .collect::<Vec<_>>();
    let first = words.first().map(String::as_str).unwrap_or("");
    if matches!(
        first,
        "BEGIN"
            | "START"
            | "COMMIT"
            | "END"
            | "ROLLBACK"
            | "SAVEPOINT"
            | "RELEASE"
            | "ATTACH"
            | "DETACH"
            | "USE"
            | "SET"
            | "PRAGMA"
    ) {
        return Err("This service uses independent requests. Session settings and explicit transactions are not supported.".into());
    }
    if safe
        && engine != Engine::ClickHouse
        && (!matches!(statements[0], sqlparser::ast::Statement::Query(_))
            || words.iter().any(|w| {
                matches!(
                    w.as_str(),
                    "INSERT"
                        | "UPDATE"
                        | "DELETE"
                        | "REPLACE"
                        | "INTO"
                        | "LOAD_EXTENSION"
                        | "WRITEFILE"
                        | "EVAL"
                )
            }))
    {
        return Err("Safe mode allows read-only SELECT queries on this service.".into());
    }
    Ok(())
}

fn clickhouse_predicate(filters: &[filters::Filter], columns: &[String]) -> Result<String, String> {
    let mut parts = Vec::new();
    for filter in filters.iter().filter(|f| f.enabled) {
        if !columns.contains(&filter.column) {
            return Err("Choose a loaded column for this filter; raw SQL filters are unavailable for ClickHouse.".into());
        }
        let column = quote(&filter.column, Engine::ClickHouse);
        let literal = |s: &str| {
            format!(
                "'{}'",
                s.replace('\\', "\\\\")
                    .replace('\'', "\\'")
                    .replace('\0', "\\0")
            )
        };
        let value = literal(&filter.value);
        parts.push(match filter.operator.as_str() {
            "=" | "<>" | "<" | ">" | "<=" | ">=" => format!("{column} {} {value}", filter.operator),
            "IS NULL" | "IS NOT NULL" => format!("{column} {}", filter.operator),
            "Contains" => format!("position(toString({column}), {value}) > 0"),
            "Not contains" => format!("position(toString({column}), {value}) = 0"),
            "Has prefix" => format!("startsWith(toString({column}), {value})"),
            "Has suffix" => format!("endsWith(toString({column}), {value})"),
            _ => return Err("This filter operator is not yet supported for ClickHouse.".into()),
        });
    }
    Ok(parts
        .into_iter()
        .map(|p| format!("({p})"))
        .collect::<Vec<_>>()
        .join(" AND "))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn endpoints_preserve_security_and_libsql_scheme() {
        let mut config =
            crate::service_connection::Settings::new(Engine::Libsql).with_secret("secret".into());
        config.settings.endpoint = "libsql://example.turso.io".into();
        assert_eq!(
            endpoint(&config).unwrap().as_str(),
            "https://example.turso.io/v2/pipeline"
        );
        for value in [
            "http://example.com",
            "https://user:secret@example.com",
            "https://example.com?token=secret",
            "ftp://localhost",
        ] {
            config.settings.endpoint = value.into();
            assert!(endpoint(&config).is_err());
        }
        config.settings.endpoint = "http://127.0.0.1:8080".into();
        assert!(endpoint(&config).is_ok());
    }
    #[test]
    fn rejects_multiple_statements_session_state_and_safe_mode_writes() {
        for engine in [Engine::Libsql, Engine::CloudflareD1] {
            for query in [
                "SELECT 1; DELETE FROM t",
                "BEGIN",
                "COMMIT",
                "PRAGMA query_only=OFF",
                "DELETE FROM t",
                "SELECT load_extension('x')",
            ] {
                assert!(validate_statement(query, engine, true).is_err(), "{query}");
            }
            assert!(validate_statement("SELECT 'DELETE' AS value", engine, true).is_ok());
            assert!(
                validate_statement("WITH x AS (SELECT 1) SELECT * FROM x", engine, true).is_ok()
            );
            assert!(validate_statement("DELETE FROM t", engine, false).is_ok());
        }
    }
    #[test]
    fn clickhouse_literals_cannot_escape_filters() {
        let filter = filters::Filter {
            enabled: true,
            column: "name".into(),
            operator: "Contains".into(),
            value: "a'\\; DROP TABLE t".into(),
        };
        let sql = clickhouse_predicate(&[filter], &["name".into()]).unwrap();
        assert_eq!(
            sql,
            "(position(toString(`name`), 'a\\'\\\\; DROP TABLE t') > 0)"
        );
        assert_eq!(quote("a`\\b", Engine::ClickHouse), "`a\\`\\\\b`");
    }
}

#[cfg(test)]
mod protocol_tests;

#[cfg(test)]
mod live_tests;

#[cfg(test)]
mod libsql_tests;
