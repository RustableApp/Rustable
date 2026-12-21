//! Long-lived Java JDBC bridge for Oracle, Dameng and Vertica. Process, socket, and pipe work
//! stay on the database owner thread. A broken/uncertain bridge is never replayed.
use super::*;
use crate::jdbc_connection::{Config, Engine};
use serde_json::{Value as Json, json};
use std::{
    io::{Read, Write},
    process::{Child, Stdio},
    time::Instant,
};
const FRAME_LIMIT: usize = 16 * 1024 * 1024;
type WriteRequest = (
    zeroize::Zeroizing<Vec<u8>>,
    mpsc::SyncSender<Result<(), String>>,
);
pub(super) struct JdbcDriver {
    config: Config,
    child: Child,
    writes: mpsc::SyncSender<WriteRequest>,
    replies: mpsc::Receiver<Result<Json, String>>,
    cancel: Arc<AtomicBool>,
    next_id: u64,
    broken: bool,
    objects: Vec<Object>,
}
impl JdbcDriver {
    pub(super) fn open(config: Config, cancel: Arc<AtomicBool>) -> Result<Self, String> {
        config.settings.validate()?;
        let (java, bridge, driver) = runtime_paths(&config.settings)?;
        let classpath = std::env::join_paths([&bridge, &driver])
            .map_err(|_| "JDBC paths cannot contain the platform classpath separator")?;
        let mut child=std::process::Command::new(java).args(["-Xms16m","-Xmx192m","-Dfile.encoding=UTF-8","-cp"]).arg(classpath).arg("com.rustable.jdbc.Bridge")
            .env_remove("JAVA_TOOL_OPTIONS").env_remove("_JAVA_OPTIONS").env_remove("JDK_JAVA_OPTIONS").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().map_err(|e|format!("Could not start JDBC runtime: {e}. Configure Java 21 and the bridge/driver JAR paths."))?;
        let mut input = child.stdin.take().ok_or("JDBC process has no input pipe")?;
        let (writes, write_requests) = mpsc::sync_channel::<WriteRequest>(1);
        std::thread::spawn(move || {
            while let Ok((bytes, acknowledge)) = write_requests.recv() {
                let result = input
                    .write_all(&(bytes.len() as u32).to_be_bytes())
                    .and_then(|()| input.write_all(&bytes))
                    .and_then(|()| input.flush())
                    .map_err(|_| "JDBC input pipe failed".to_owned());
                let failed = result.is_err();
                let _ = acknowledge.send(result);
                if failed {
                    break;
                }
            }
        });
        let mut output = child
            .stdout
            .take()
            .ok_or("JDBC process has no output pipe")?;
        let (sender, replies) = mpsc::sync_channel(1);
        std::thread::spawn(move || {
            loop {
                let value = read_frame(&mut output);
                let failed = value.is_err();
                if sender.send(value).is_err() || failed {
                    break;
                }
            }
        });
        let mut session = Self {
            config,
            child,
            writes,
            replies,
            cancel,
            next_id: 0,
            broken: false,
            objects: vec![],
        };
        let request = json!({"op":"connect","settings":session.config.settings,"password":session.config.password});
        session.exchange(request)?;
        Ok(session)
    }
    fn exchange(&mut self, mut request: Json) -> Result<Json, String> {
        if self.broken {
            return Err(
                "JDBC connection is unavailable. Verify previous writes before reconnecting."
                    .into(),
            );
        }
        if self.cancel.load(Ordering::Relaxed) {
            return Err("Cancelled before sending JDBC request".into());
        }
        self.next_id += 1;
        let id = self.next_id;
        request["id"] = json!(id);
        let unsafe_statement = request["op"] == "execute" && request["safe"] == false;
        let connecting = request["op"] == "connect";
        let started = Instant::now();
        self.write(&request)?;
        let mut cancelled_at = None;
        loop {
            match self.replies.recv_timeout(Duration::from_millis(25)) {
                Ok(Ok(response)) => {
                    if response["id"].as_u64() != Some(id) {
                        self.break_connection();
                        return Err("JDBC bridge returned an unexpected request ID".into());
                    }
                    if let Some(error) = response["error"].as_str() {
                        if response["uncertain"] == true
                            || (unsafe_statement && cancelled_at.is_some())
                        {
                            self.break_connection();
                        }
                        return Err(error.into());
                    }
                    if unsafe_statement && cancelled_at.is_some() {
                        self.break_connection();
                        return Err("JDBC request completed during cancellation. Verify the write outcome before reconnecting.".into());
                    }
                    return Ok(response);
                }
                Ok(Err(error)) => {
                    self.break_connection();
                    return Err(format!(
                        "{error}. Verify writes before reconnecting; nothing was retried."
                    ));
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    self.break_connection();
                    return Err("JDBC process stopped. Verify writes before reconnecting.".into());
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
            if self.cancel.load(Ordering::Relaxed) && cancelled_at.is_none() {
                self.write(&json!({"id":id,"op":"cancel"}))?;
                cancelled_at = Some(Instant::now());
            }
            if started.elapsed() > Duration::from_secs(40)
                || cancelled_at.is_some_and(|since| {
                    since.elapsed() > Duration::from_secs(if connecting { 1 } else { 5 })
                })
            {
                self.break_connection();
                return Err("JDBC operation timed out or could not be cancelled promptly. Connection closed; verify writes before reconnecting.".into());
            }
        }
    }
    fn write(&mut self, value: &Json) -> Result<(), String> {
        let bytes = zeroize::Zeroizing::new(
            serde_json::to_vec(value).map_err(|_| "Could not encode JDBC request")?,
        );
        if bytes.len() > 1024 * 1024 {
            return Err("JDBC request exceeds 1 MiB".into());
        }
        let (acknowledge, completed) = mpsc::sync_channel(1);
        if self.writes.try_send((bytes, acknowledge)).is_err() {
            self.break_connection();
            return Err("JDBC writer stopped or is busy; connection closed without retry".into());
        }
        let started = Instant::now();
        loop {
            match completed.recv_timeout(Duration::from_millis(20)) {
                Ok(Ok(())) => return Ok(()),
                Ok(Err(error)) => {
                    self.break_connection();
                    return Err(format!(
                        "{error}. Request outcome is unknown; verify writes before reconnecting."
                    ));
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    self.break_connection();
                    return Err("JDBC writer stopped; request outcome is unknown".into());
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
            if started.elapsed() > Duration::from_secs(2)
                || (value["op"] != "cancel" && self.cancel.load(Ordering::Relaxed))
            {
                self.break_connection();
                return Err("JDBC request could not be sent promptly. Connection closed; verify writes before reconnecting.".into());
            }
        }
    }

    fn break_connection(&mut self) {
        self.broken = true;
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
    fn query(&mut self, sql: &str, safe: bool) -> Result<Grid, String> {
        validate(sql, self.config.settings.engine, safe)?;
        let started = Instant::now();
        let sql = sql.trim().trim_end_matches(';').trim();
        let response =
            self.exchange(json!({"op":"execute","sql":sql,"safe":safe,"limit":QUERY_LIMIT}))?;
        let columns = response["columns"]
            .as_array()
            .ok_or("JDBC response has no column metadata")?
            .iter()
            .map(|c| c.as_str().unwrap_or("").to_owned())
            .collect::<Vec<_>>();
        let types = response["types"]
            .as_array()
            .ok_or("JDBC response has no type metadata")?;
        let mut rows = Vec::new();
        for row in response["rows"]
            .as_array()
            .ok_or("JDBC response has no rows")?
        {
            let row = row.as_array().ok_or("Invalid JDBC row")?;
            if row.len() != columns.len() {
                return Err("JDBC result shape changed while reading".into());
            }
            let mut cells = Vec::with_capacity(row.len());
            for (index, value) in row.iter().enumerate() {
                let cell = if value.is_null() {
                    Value::Null
                } else {
                    let text = value.as_str().ok_or("Invalid JDBC cell")?;
                    let kind = types
                        .get(index)
                        .and_then(Json::as_str)
                        .unwrap_or("")
                        .to_ascii_uppercase();
                    if matches!(
                        kind.as_str(),
                        "BLOB" | "RAW" | "LONG RAW" | "BINARY" | "VARBINARY" | "LONG VARBINARY"
                    ) {
                        Value::Blob(hex_bytes(text)?)
                    } else {
                        Value::Text(text.into())
                    }
                };
                cells.push(cell);
            }
            rows.push(cells);
        }
        Ok(Grid {
            columns,
            rows,
            truncated: response["truncated"] == true,
            affected: response["affected"]
                .as_u64()
                .unwrap_or(0)
                .min(usize::MAX as u64) as usize,
            elapsed: started.elapsed(),
            query_source: Some(QuerySource::statement(sql)),
            ..Default::default()
        })
    }
}
impl Drop for JdbcDriver {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
impl Driver for JdbcDriver {
    fn engine_name(&self) -> &'static str {
        self.config.settings.engine.label()
    }
    fn sql_dialect(&self) -> crate::sql::Dialect {
        self.config.settings.engine.dialect()
    }
    fn set_cancellation(&mut self, cancel: Arc<AtomicBool>) {
        self.cancel = cancel;
    }
    fn transaction_state(&mut self) -> TransactionState {
        if self.broken {
            TransactionState::Disconnected
        } else {
            TransactionState::Idle
        }
    }
    fn objects(&mut self) -> Result<Vec<Object>, String> {
        let schema = self.config.settings.schema_name();
        let sql = catalog_sql(self.config.settings.engine, &schema);
        let grid = self.query(&sql, true)?;
        if grid.truncated || grid.rows.len() > 5000 {
            return Err("JDBC catalog exceeds 5,000 objects; choose a smaller schema".into());
        }
        self.objects = grid
            .rows
            .iter()
            .filter_map(|row| {
                let Some(Value::Text(name)) = row.first() else {
                    return None;
                };
                Some(Object {
                    name: name.clone(),
                    schema: Some(schema.clone()),
                    display_name: None,
                    foreign_keys: vec![],
                    metadata_error: None,
                    columns: vec![],
                    kind: if matches!(row.get(1),Some(Value::Text(kind))if kind=="VIEW") {
                        "view"
                    } else {
                        "table"
                    }
                    .into(),
                    ddl: String::new(),
                })
            })
            .collect();
        Ok(self.objects.clone())
    }
    fn execute(&mut self, sql: &str, safe: bool, _: &AtomicBool) -> ScriptResult {
        let start = Instant::now();
        match self.query(sql, safe) {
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
        let known = self
            .objects
            .iter()
            .find(|object| object.name == request.table)
            .ok_or("Refresh the catalog before opening this table")?
            .columns
            .iter()
            .map(|column| column.name.clone())
            .collect::<Vec<_>>();
        let predicate = browse_predicate(request, &known, self.config.settings.engine)?;
        let mut sql = format!(
            "SELECT * FROM {}.{}",
            quote(&self.config.settings.schema_name()),
            quote(&request.table)
        );
        if !predicate.is_empty() {
            sql.push_str(&format!(" WHERE {predicate}"));
        }
        if let Some((name, descending)) = &request.sort {
            if !known.contains(name) {
                return Err("Refresh the table before sorting this column".into());
            }
            sql.push_str(&format!(
                " ORDER BY {} {}",
                quote(name),
                if *descending { "DESC" } else { "ASC" }
            ));
        }
        sql.push_str(&match self.config.settings.engine {
            Engine::Oracle => format!(
                " OFFSET {} ROWS FETCH NEXT {} ROWS ONLY",
                request.offset,
                request.page_size() + 1
            ),
            Engine::Dameng | Engine::Vertica => format!(
                " LIMIT {} OFFSET {}",
                request.page_size() + 1,
                request.offset
            ),
        });
        let mut grid = self.query(&sql, true)?;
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
        if let Some(object) = self
            .objects
            .iter_mut()
            .find(|object| object.name == request.table)
        {
            object.columns = columns.clone();
        }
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
        Err("JDBC grid editing is unavailable. Use explicit SQL with Safe mode off.".into())
    }
    fn apply(&mut self, _: &ChangePlan) -> Result<(), String> {
        Err("JDBC grid editing is unavailable".into())
    }
}
fn read_frame(input: &mut impl Read) -> Result<Json, String> {
    let mut size = [0; 4];
    input
        .read_exact(&mut size)
        .map_err(|_| "JDBC process closed its output")?;
    let size = u32::from_be_bytes(size) as usize;
    if size == 0 || size > FRAME_LIMIT {
        return Err("JDBC response exceeds frame limits".into());
    }
    let mut bytes = vec![0; size];
    input
        .read_exact(&mut bytes)
        .map_err(|_| "JDBC response was interrupted")?;
    serde_json::from_slice(&bytes).map_err(|_| "JDBC returned invalid JSON".into())
}
fn hex_bytes(text: &str) -> Result<Vec<u8>, String> {
    if !text.len().is_multiple_of(2) {
        return Err("Invalid JDBC binary value".into());
    }
    text.as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| {
            let hi = (pair[0] as char)
                .to_digit(16)
                .ok_or("Invalid JDBC binary value")?;
            let lo = (pair[1] as char)
                .to_digit(16)
                .ok_or("Invalid JDBC binary value")?;
            Ok(((hi << 4) | lo) as u8)
        })
        .collect()
}
fn runtime_paths(
    settings: &crate::jdbc_connection::Settings,
) -> Result<(PathBuf, PathBuf, PathBuf), String> {
    let executable = std::env::current_exe().map_err(|_| "Cannot locate Rustable executable")?;
    let parent = executable.parent().unwrap_or(std::path::Path::new("."));
    let bundle = if cfg!(target_os = "macos") {
        parent.join("../Resources/jdbc")
    } else {
        parent.join("jdbc")
    };
    let java_relative = if cfg!(windows) {
        "runtime/bin/java.exe"
    } else {
        "runtime/bin/java"
    };
    let java_name = if cfg!(windows) { "java.exe" } else { "java" };
    let dev = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tools/jdbc/target");
    let base = if bundle.is_dir() {
        bundle
    } else if cfg!(debug_assertions) {
        dev
    } else {
        bundle
    };
    let java = if !settings.java_path.is_empty() {
        PathBuf::from(&settings.java_path)
    } else if base.join(java_relative).is_file() {
        base.join(java_relative)
    } else if cfg!(debug_assertions) {
        std::env::var_os("JAVA_HOME")
            .map(PathBuf::from)
            .map(|home| home.join("bin").join(java_name))
            .ok_or("Configure Java 21 path or run development commands through mise")?
    } else {
        return Err("Configure the Java 21 executable path".into());
    };
    let bridge = if settings.bridge_jar.is_empty() {
        base.join("rustable-jdbc.jar")
    } else {
        PathBuf::from(&settings.bridge_jar)
    };
    let driver = if settings.driver_jar.is_empty() {
        base.join("drivers").join(match settings.engine {
            Engine::Oracle => "oracle.jar",
            Engine::Dameng => "dameng.jar",
            Engine::Vertica => "vertica.jar",
        })
    } else {
        PathBuf::from(&settings.driver_jar)
    };
    for (path, label) in [
        (&java, "Java executable"),
        (&bridge, "JDBC bridge JAR"),
        (&driver, "database driver JAR"),
    ] {
        if !path.is_file() {
            return Err(format!(
                "{label} not found at {}. Configure the JDBC runtime paths.",
                path.display()
            ));
        }
    }
    Ok((java, bridge, driver))
}
pub(super) fn validate(sql: &str, engine: Engine, safe: bool) -> Result<(), String> {
    use sqlparser::{
        ast::Statement,
        dialect::{Dialect, OracleDialect, PostgreSqlDialect},
        parser::Parser,
        tokenizer::{Token, Tokenizer},
    };
    if sql.len() > 256 * 1024 {
        return Err("JDBC SQL exceeds 256 KiB".into());
    }
    let dialect: &dyn Dialect = match engine {
        Engine::Oracle | Engine::Dameng => &OracleDialect {},
        Engine::Vertica => &PostgreSqlDialect {},
    };
    let statements = Parser::parse_sql(dialect, sql)
        .map_err(|error| format!("Could not validate JDBC SQL: {error}"))?;
    if statements.len() != 1 {
        return Err("Run one JDBC statement at a time".into());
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
                | "SAVEPOINT"
                | "SET"
                | "CALL"
                | "EXECUTE"
                | "DECLARE"
                | "PREPARE"
        )
    }) {
        return Err(
            "Session transactions and procedural blocks are unavailable in this JDBC workspace"
                .into(),
        );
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
                        | "DROP"
                        | "ALTER"
                        | "NEXTVAL"
                )
            }))
    {
        return Err("Safe mode permits SELECT queries only in the JDBC workspace".into());
    }
    if safe {
        super::function_safety::validate(&statements)?;
    }
    Ok(())
}
// Column names come from the previous browse response; filtering adds no metadata
// exchange. Vertica explicitly supports PostgreSQL-style E'...' string literals.
fn browse_predicate(request: &Browse, known: &[String], engine: Engine) -> Result<String, String> {
    let mut filters = request.filters.clone();
    if !request.filter.is_empty() {
        let column = request
            .filter_column
            .as_ref()
            .ok_or("Choose a column for searching this table.")?;
        filters.push(filters::Filter {
            enabled: true,
            column: column.clone(),
            operator: "Contains".into(),
            value: request.filter.clone(),
        });
    }
    filters::predicate(&filters, known, engine.dialect())
}
fn catalog_sql(engine: Engine, schema: &str) -> String {
    let owner = literal(schema);
    match engine {
        Engine::Oracle | Engine::Dameng => {
            let limit = if engine == Engine::Oracle {
                "FETCH FIRST 5001 ROWS ONLY"
            } else {
                "LIMIT 5001"
            };
            format!(
                "SELECT object_name, object_type FROM all_objects WHERE owner = {owner} AND object_type IN ('TABLE','VIEW') ORDER BY object_name {limit}"
            )
        }
        Engine::Vertica => format!(
            "SELECT table_name, 'TABLE' FROM v_catalog.tables WHERE table_schema = {owner} UNION ALL SELECT table_name, 'VIEW' FROM v_catalog.views WHERE table_schema = {owner} ORDER BY 1 LIMIT 5001"
        ),
    }
}
fn quote(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}
fn literal(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dameng_safe_mode_accepts_catalog_and_pagination() {
        for sql in [
            &catalog_sql(Engine::Dameng, "ANALYST'S"),
            r#"SELECT * FROM "ANALYST"."EVENTS" ORDER BY "ID" ASC LIMIT 2 OFFSET 1"#,
        ] {
            validate(sql, Engine::Dameng, true).unwrap();
        }
    }
    #[test]
    fn frames_are_bounded_before_allocation() {
        assert!(read_frame(&mut std::io::Cursor::new(u32::MAX.to_be_bytes())).is_err());
        assert_eq!(hex_bytes("00ff12").unwrap(), [0, 255, 18]);
    }
    #[test]
    fn safe_mode_rejects_write_sql_and_transactions() {
        for engine in [Engine::Oracle, Engine::Dameng, Engine::Vertica] {
            assert!(validate("SELECT 1 FROM dual", engine, true).is_ok());
            for sql in ["DELETE FROM events", "COMMIT", "SELECT 1 INTO other"] {
                assert!(validate(sql, engine, true).is_err());
            }
        }
    }
}

#[cfg(test)]
mod live_tests {
    use super::*;
    #[test]
    #[ignore = "requires mise run build-jdbc"]
    fn packaged_dameng_driver_starts_handshake() {
        use std::net::TcpListener;
        let stage = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/jdbc");
        let mut settings = crate::jdbc_connection::Settings::new(Engine::Dameng);
        settings.username = "fixture".into();
        settings.java_path = stage
            .join(if cfg!(windows) {
                "runtime/bin/java.exe"
            } else {
                "runtime/bin/java"
            })
            .display()
            .to_string();
        settings.bridge_jar = stage.join("rustable-jdbc.jar").display().to_string();
        settings.driver_jar = stage.join("drivers/dameng.jar").display().to_string();
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        settings.port = listener.local_addr().unwrap().port();
        let client = std::thread::spawn(move || {
            JdbcDriver::open(
                settings.with_password("dummy-dm8".into()),
                Arc::new(AtomicBool::new(false)),
            )
            .err()
        });
        listener.set_nonblocking(true).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match listener.accept() {
                Ok((mut socket, _)) => {
                    socket.set_nonblocking(false).unwrap();
                    socket
                        .set_read_timeout(Some(Duration::from_secs(5)))
                        .unwrap();
                    socket.read_exact(&mut [0; 1]).unwrap();
                    break;
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    assert!(
                        Instant::now() < deadline && !client.is_finished(),
                        "DM8 driver never reached loopback"
                    );
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(error) => panic!("{error}"),
            }
        }
        drop(listener);
        let error = client.join().unwrap().unwrap();
        assert!(error.contains("08S01"), "{error}");
        assert!(!error.contains("dummy-dm8"));
    }
    #[test]
    #[ignore = "requires disposable DM8 on port 45236 and RUSTABLE_DM8_QA=1"]
    fn dameng_catalog_and_browse() {
        assert_eq!(std::env::var("RUSTABLE_DM8_QA").as_deref(), Ok("1"));
        let mut settings = crate::jdbc_connection::Settings::new(Engine::Dameng);
        settings.port = 45236;
        settings.username = "RUSTABLE_FIXTURE".into();
        let mut driver = JdbcDriver::open(
            settings.with_password("RustableFixtureOnly1".into()),
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap();
        assert!(driver.objects().unwrap().iter().any(|o| o.name == "EVENTS"));
        let mut page = Browse {
            table: "EVENTS".into(),
            limit: 1,
            ..Default::default()
        };
        assert!(driver.browse(&page).unwrap().grid.truncated);
        page.offset = 1;
        page.sort = Some(("ID".into(), false));
        assert_eq!(
            driver.browse(&page).unwrap().grid.rows[0][0],
            Value::Text("2".into())
        );
        assert!(driver.query("DELETE FROM EVENTS", true).is_err());
        let empty = driver
            .query("SELECT ID FROM EVENTS WHERE 1=0", true)
            .unwrap();
        assert_eq!(empty.columns, ["ID"]);
        assert!(empty.rows.is_empty());
    }
    fn fixture_settings() -> crate::jdbc_connection::Settings {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let stage = root.join("target/jdbc");
        let mut settings = crate::jdbc_connection::Settings::new(Engine::Oracle);
        settings.host = "127.0.0.1".into();
        settings.port = 41521;
        settings.database = "FREEPDB1".into();
        settings.schema = "RUSTABLE_FIXTURE".into();
        settings.username = "RUSTABLE_FIXTURE".into();
        settings.tls = false;
        settings.java_path = stage
            .join("runtime/bin/java")
            .to_string_lossy()
            .into_owned();
        settings.bridge_jar = stage
            .join("rustable-jdbc.jar")
            .to_string_lossy()
            .into_owned();
        settings.driver_jar = stage
            .join("drivers/oracle.jar")
            .to_string_lossy()
            .into_owned();
        settings
    }
    #[test]
    #[ignore = "requires disposable Oracle TCPS setup and RUSTABLE_ORACLE_TLS_QA=1"]
    fn native_oracle_tls_verifies_certificate_and_hostname() {
        assert_eq!(std::env::var("RUSTABLE_ORACLE_TLS_QA").as_deref(), Ok("1"));
        let mut settings = fixture_settings();
        settings.tls = true;
        settings.host = "localhost".into();
        settings.java_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("target/oracle-tls-qa/java-trusted")
            .to_string_lossy()
            .into_owned();
        let mut driver = JdbcDriver::open(
            settings.with_password("RustableFixtureOnly1".into()),
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap();
        assert_eq!(
            driver
                .query("SELECT COUNT(*) FROM EVENTS", true)
                .unwrap()
                .rows[0][0],
            Value::Text("2".into())
        );
        drop(driver);
        settings.host = "127.0.0.1".into();
        let mismatch = JdbcDriver::open(
            settings.with_password("RustableFixtureOnly1".into()),
            Arc::new(AtomicBool::new(false)),
        )
        .err()
        .expect("certificate CN localhost must reject IP hostname");
        eprintln!("Wrong hostname rejected: {mismatch}");
        assert!(
            mismatch.to_ascii_lowercase().contains("certificate")
                || mismatch.to_ascii_lowercase().contains("ssl")
                || mismatch.contains("ORA-29024"),
            "{mismatch}"
        );
        settings.host = "localhost".into();
        settings.java_path = fixture_settings().java_path;
        let untrusted = JdbcDriver::open(
            settings.with_password("RustableFixtureOnly1".into()),
            Arc::new(AtomicBool::new(false)),
        )
        .err()
        .expect("default trust store must reject private fixture CA");
        eprintln!("Untrusted certificate rejected: {untrusted}");
        assert!(
            untrusted.to_ascii_lowercase().contains("certificate")
                || untrusted.to_ascii_lowercase().contains("ssl")
                || untrusted.to_ascii_lowercase().contains("pkix"),
            "{untrusted}"
        );
        eprintln!(
            "Oracle TCPS: trusted localhost query passed, mismatched hostname and untrusted certificate rejected"
        );
    }
    #[test]
    #[ignore = "requires disposable Oracle Free fixture and RUSTABLE_ORACLE_QA=1"]
    fn native_oracle_catalog_browse_write_and_error_recovery() {
        assert_eq!(
            std::env::var("RUSTABLE_ORACLE_QA").as_deref(),
            Ok("1"),
            "Start only the disposable oracle.compose.yml fixture first"
        );
        let settings = fixture_settings();
        let mut driver = JdbcDriver::open(
            settings.with_password("RustableFixtureOnly1".into()),
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap();
        let objects = driver.objects().unwrap();
        assert!(objects.iter().any(|object| object.name == "EVENTS"));
        assert!(objects.iter().any(|object| object.name == "EMPTY_EVENTS"));
        let first = driver
            .browse(&Browse {
                table: "EVENTS".into(),
                limit: 1,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(first.grid.rows.len(), 1);
        assert!(first.grid.truncated);
        let result = driver
            .query("SELECT AMOUNT,LABEL,NOTE FROM EVENTS WHERE ID=1", true)
            .unwrap();
        assert_eq!(result.rows.len(), 1);
        match &result.rows[0][0] {
            Value::Text(value) => assert_eq!(
                value.trim_end_matches('0').trim_end_matches('.'),
                "12345678901234567890.123456789"
            ),
            _ => panic!("Oracle decimal must preserve exact text"),
        }
        assert_eq!(result.rows[0][1], Value::Text("Grüße 東京".into()));
        assert_eq!(result.rows[0][2], Value::Null);
        let typed = driver.query("SELECT HAPPENED,PRECISE_TS,ZONED_TS,PAYLOAD,LONG_TEXT,BINARY_LOB FROM TYPED_VALUES", true).unwrap();
        let text = |value: &Value| match value {
            Value::Text(value) => value.clone(),
            _ => panic!("expected typed text"),
        };
        assert!(text(&typed.rows[0][0]).contains("2026-11-29"));
        assert!(text(&typed.rows[0][1]).contains("123456"));
        assert_eq!(text(&typed.rows[0][2]), "2026-11-29 12:34:56.123456 +5:30");
        assert!(!text(&typed.rows[0][2]).contains("oracle.sql"));
        assert_eq!(typed.rows[0][3], Value::Blob(vec![0, 255, 18, 127]));
        assert_eq!(
            typed.rows[0][4],
            Value::Text("Unicode CLOB Grüße 東京".into())
        );
        assert_eq!(typed.rows[0][5], Value::Blob(vec![0xde, 0xad, 0xbe, 0xef]));
        let filtered = driver
            .browse(&Browse {
                table: "EVENTS".into(),
                filter_column: Some("LABEL".into()),
                filter: "second".into(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(filtered.grid.rows.len(), 1);
        let empty = driver
            .browse(&Browse {
                table: "EMPTY_EVENTS".into(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(empty.grid.columns, ["ID", "LABEL"]);
        assert!(empty.grid.rows.is_empty());
        assert!(driver.query("DELETE FROM EVENTS", true).is_err());
        assert!(
            driver
                .query("SELECT DBMS_RANDOM.VALUE() FROM dual", true)
                .is_err()
        );
        assert!(
            driver
                .query("SELECT missing_column FROM EVENTS", true)
                .is_err()
        );
        assert_eq!(
            driver
                .query("SELECT COUNT(*) FROM EVENTS", true)
                .unwrap()
                .rows[0][0],
            Value::Text("2".into())
        );
        driver.query("DELETE FROM WRITE_PROBE", false).unwrap();
        let inserted = driver
            .query(
                "INSERT INTO WRITE_PROBE(ID,LABEL) VALUES(7,'fixture only')",
                false,
            )
            .unwrap();
        assert_eq!(inserted.affected, 1);
        assert_eq!(
            driver
                .query("SELECT ID FROM WRITE_PROBE", true)
                .unwrap()
                .rows[0][0],
            Value::Text("7".into())
        );
        driver.query("DELETE FROM WRITE_PROBE", false).unwrap();
        assert!(
            driver
                .query("SELECT ID FROM WRITE_PROBE", true)
                .unwrap()
                .rows
                .is_empty()
        );
        eprintln!(
            "Oracle native JDBC connect/catalog/browse/filter/decimal/null/empty/safe-denial/write/recovery passed; plaintext disposable loopback, no TLS or WAN claim"
        );
    }
}
