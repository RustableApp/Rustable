//! Embedded DuckDB on the database owner thread, with bounded Arrow streaming.
use super::*;
use crate::duckdb_connection::Settings;
use ::duckdb::{AccessMode, Config, Connection};
use std::time::Instant;
mod cells;
mod editing;
mod export;
#[cfg(test)]
mod export_tests;
mod import;
#[cfg(test)]
mod import_tests;
mod indexes;
mod structure;
mod table_creation;

pub(super) struct DuckDbDriver {
    conn: Connection,
    cancel: Arc<AtomicBool>,
    objects: Vec<Object>,
    schemas: SchemaCatalog,
    active: bool,
    failed: bool,
    read_only: bool,
}
impl DuckDbDriver {
    pub(super) fn open(settings: Settings, cancel: Arc<AtomicBool>) -> Result<Self, String> {
        settings.validate()?;
        if settings.path.to_str() != Some(":memory:") && !settings.path.is_file() {
            return Err("Choose an existing DuckDB database file. Rustable will not create a file when an existing connection path is missing.".into());
        }
        let config = Config::default()
            .access_mode(if settings.read_only {
                AccessMode::ReadOnly
            } else {
                AccessMode::ReadWrite
            })
            .and_then(|c| c.enable_external_access(settings.external_access))
            .and_then(|c| c.enable_autoload_extension(false))
            .and_then(|c| c.max_memory("512MB"))
            .and_then(|c| c.threads(2))
            .and_then(|c| c.with("allow_persistent_secrets", "false"))
            .and_then(|c| c.with("max_temp_directory_size", "1GB"))
            .map_err(|e| e.to_string())?;
        let conn = if settings.path.to_str() == Some(":memory:") {
            Connection::open_in_memory_with_flags(config)
        } else {
            Connection::open_with_flags(&settings.path, config)
        }
        .map_err(|e| e.to_string())?;
        conn.execute_batch("SET lock_configuration = true")
            .map_err(|e| e.to_string())?;
        Ok(Self {
            conn,
            cancel,
            objects: vec![],
            schemas: Default::default(),
            active: false,
            failed: false,
            read_only: settings.read_only,
        })
    }
    fn run(&self, sql: &str, stream: bool, budget: usize) -> Result<Grid, String> {
        self.run_parameters(sql, &[], stream, budget)
    }
    fn run_parameters(
        &self,
        sql: &str,
        parameters: &[Value],
        stream: bool,
        budget: usize,
    ) -> Result<Grid, String> {
        self.collect_query::<false>(sql, parameters, stream, budget)
    }
    fn metadata(&self, sql: &str, parameters: &[Value]) -> Result<Grid, String> {
        self.collect_query::<true>(sql, parameters, false, BYTE_LIMIT)
    }
    fn collect_query<const METADATA: bool>(
        &self,
        sql: &str,
        parameters: &[Value],
        stream: bool,
        budget: usize,
    ) -> Result<Grid, String> {
        if self.cancel.load(Ordering::Acquire) {
            return Err("Cancelled before execution".into());
        }
        let _watch = Interrupt::new(self.conn.interrupt_handle(), self.cancel.clone());
        let started = Instant::now();
        let mut statement = self.conn.prepare(sql).map_err(|e| e.to_string())?;
        let mut arrow = statement
            .stream_arrow(::duckdb::params_from_iter(
                parameters.iter().map(editing::parameter),
            ))
            .map_err(|e| e.to_string())?;
        let schema = arrow.get_schema();
        if schema.fields().len() > 4096 {
            return Err("Result exceeds 4,096 columns; select fewer columns.".into());
        }
        let mut grid = Grid {
            columns: schema
                .fields()
                .iter()
                .map(|field| field.name().clone())
                .collect(),
            query_source: Some(QuerySource::statement(sql)),
            ..Default::default()
        };
        let header_bytes = grid.columns.iter().fold(0usize, |total, name| {
            total
                .saturating_add(name.capacity())
                .saturating_add(std::mem::size_of::<String>())
        });
        if header_bytes > budget {
            return Err("Result headers exceed the remaining 16 MiB script memory budget.".into());
        }
        let mut collector = result_store::Collector::new(budget - header_bytes);
        let mut metadata_bytes = header_bytes;
        if stream {
            collector.start_stream(&mut grid);
        }
        for batch in &mut arrow {
            if self.cancel.load(Ordering::Acquire) {
                return Err(
                    "DuckDB query cancelled. Explicit transactions may require ROLLBACK.".into(),
                );
            }
            let batch = batch.map_err(|e| e.to_string())?;
            let options = ::duckdb::arrow::util::display::FormatOptions::default();
            let formatters = batch
                .columns()
                .iter()
                .map(|column| {
                    ::duckdb::arrow::util::display::ArrayFormatter::try_new(
                        column.as_ref(),
                        &options,
                    )
                    .map_err(|e| e.to_string())
                })
                .collect::<Result<Vec<_>, _>>()?;
            for row in 0..batch.num_rows() {
                let cells = cells::decode_row(&batch, &formatters, row)?;
                if METADATA {
                    metadata_bytes = metadata_bytes.saturating_add(result_store::row_bytes(&cells));
                    if metadata_bytes > budget {
                        return Err(
                            "DuckDB metadata exceeds 16 MiB; narrow the database scope.".into()
                        );
                    }
                    grid.rows.push(cells);
                } else {
                    collector.push(cells)?;
                }
            }
        }
        if !METADATA {
            collector.finish(&mut grid)?;
        }
        grid.elapsed = started.elapsed();
        Ok(grid)
    }
}
struct BoundedText(String, usize);
impl std::fmt::Write for BoundedText {
    fn write_str(&mut self, text: &str) -> std::fmt::Result {
        if text.len() > self.1.saturating_sub(self.0.len()) {
            return Err(std::fmt::Error);
        }
        self.0.push_str(text);
        Ok(())
    }
}
struct Interrupt {
    done: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}
impl Interrupt {
    fn new(handle: Arc<::duckdb::InterruptHandle>, cancel: Arc<AtomicBool>) -> Self {
        let done = Arc::new(AtomicBool::new(false));
        let stopped = done.clone();
        let thread = std::thread::spawn(move || {
            while !stopped.load(Ordering::Acquire) {
                if cancel.load(Ordering::Acquire) {
                    handle.interrupt();
                }
                std::thread::park_timeout(Duration::from_millis(20));
            }
        });
        Self {
            done,
            thread: Some(thread),
        }
    }
}
impl Drop for Interrupt {
    fn drop(&mut self) {
        self.done.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            thread.thread().unpark();
            let _ = thread.join();
        }
    }
}

impl Driver for DuckDbDriver {
    fn engine_name(&self) -> &'static str {
        "DuckDB"
    }
    fn sql_dialect(&self) -> crate::sql::Dialect {
        crate::sql::Dialect::Postgres
    }
    fn set_cancellation(&mut self, cancel: Arc<AtomicBool>) {
        self.cancel = cancel;
    }
    fn transaction_state(&mut self) -> TransactionState {
        // duckdb-rs 1.20001.0 is_autocommit() is a constant-true stub.
        // Track successful explicit transaction commands rather than using it.
        if !self.active {
            TransactionState::Idle
        } else if self.failed {
            TransactionState::Failed
        } else {
            TransactionState::Active
        }
    }
    fn schema_catalog(&self) -> SchemaCatalog {
        self.schemas.clone()
    }
    fn objects(&mut self) -> Result<Vec<Object>, String> {
        let grid=self.metadata("SELECT t.table_schema,t.table_name,t.table_type,c.column_name,c.data_type,c.is_nullable,c.column_default, CASE WHEN c.ordinal_position=1 OR c.column_name IS NULL THEN COALESCE(d.sql,v.sql) ELSE NULL END, EXISTS(SELECT 1 FROM duckdb_constraints() k WHERE k.database_name=t.table_catalog AND k.schema_name=t.table_schema AND k.table_name=t.table_name AND k.constraint_type='PRIMARY KEY' AND list_contains(k.constraint_column_names,c.column_name)) FROM information_schema.tables t LEFT JOIN information_schema.columns c USING(table_catalog,table_schema,table_name) LEFT JOIN duckdb_tables() d ON d.database_name=t.table_catalog AND d.schema_name=t.table_schema AND d.table_name=t.table_name LEFT JOIN duckdb_views() v ON v.database_name=t.table_catalog AND v.schema_name=t.table_schema AND v.view_name=t.table_name WHERE t.table_catalog=current_database() AND t.table_schema NOT IN ('information_schema','pg_catalog') ORDER BY t.table_schema,t.table_name,c.ordinal_position LIMIT 50001",&[])?;
        if grid.row_count() > 50000 {
            return Err("Catalog exceeds 50,000 columns; narrow the database scope.".into());
        }
        let mut objects: Vec<Object> = vec![];
        let mut schemas = std::collections::BTreeSet::new();
        grid.visit_rows(&self.cancel, |_, row| {
            let text = |i: usize| row.get(i).map(display).unwrap_or_default();
            let schema = text(0);
            let name = text(1);
            let qualified = format!("{}.{}", quote(&schema), quote(&name));
            schemas.insert(schema.clone());
            if objects.last().is_none_or(|o| o.name != qualified) {
                objects.push(Object {
                    name: qualified,
                    schema: Some(schema),
                    display_name: Some(name),
                    kind: if text(2) == "VIEW" { "view" } else { "table" }.into(),
                    ddl: if matches!(row.get(7), Some(Value::Null)) {
                        String::new()
                    } else {
                        text(7)
                    },
                    foreign_keys: vec![],
                    metadata_error: None,
                    columns: vec![],
                });
            }
            if row.get(3).is_some_and(|v| !matches!(v, Value::Null)) {
                objects.last_mut().unwrap().columns.push(Column {
                    name: text(3),
                    data_type: text(4),
                    not_null: text(5) == "NO",
                    default: if matches!(row.get(6), Some(Value::Null)) {
                        String::new()
                    } else {
                        text(6)
                    },
                    pk: matches!(text(8).as_str(), "true" | "1"),
                    generated: true,
                });
            }
            Ok(true)
        })?;
        for object in &mut objects {
            editing::mark_writable_columns(object);
        }
        self.schemas.names = schemas.into_iter().collect();
        if self
            .schemas
            .selected
            .as_ref()
            .is_none_or(|s| !self.schemas.names.contains(s))
        {
            self.schemas.selected = self
                .schemas
                .names
                .iter()
                .find(|s| s.as_str() == "main")
                .or(self.schemas.names.first())
                .cloned();
        }
        self.objects = objects;
        Ok(self
            .objects
            .iter()
            .filter(|o| o.schema == self.schemas.selected)
            .cloned()
            .collect())
    }
    fn select_schema(&mut self, name: &str) -> Result<Vec<Object>, String> {
        if !self.schemas.names.iter().any(|s| s == name) {
            return Err("Refresh the catalog before choosing this schema.".into());
        }
        self.schemas.selected = Some(name.into());
        Ok(self
            .objects
            .iter()
            .filter(|o| o.schema.as_deref() == Some(name))
            .cloned()
            .collect())
    }
    fn execute(&mut self, sql: &str, safe: bool, _cancel: &AtomicBool) -> ScriptResult {
        let start = Instant::now();
        let mut report = ScriptResult::default();
        let statements = match crate::sql::postgres_statements(sql) {
            Ok(s) => s,
            Err(error) => {
                report.error = Some(error);
                return report;
            }
        };
        if statements.len() > 128 {
            report.error = Some("Run at most 128 statements at once.".into());
            return report;
        }
        let mut budget = BYTE_LIMIT;
        for range in statements {
            let text = &sql[range];
            use sqlparser::ast::Statement;
            let parsed =
                sqlparser::parser::Parser::parse_sql(&sqlparser::dialect::DuckDbDialect {}, text)
                    .ok();
            let transaction = parsed.as_ref().and_then(|statements| statements.first());
            let recovery = matches!(
                transaction,
                Some(Statement::Rollback { .. } | Statement::Commit { .. })
            );
            let managed = safe && !recovery;
            if managed {
                if self.active {
                    report.error =
                        Some("Finish the explicit transaction before running in Safe mode.".into());
                    break;
                }
                if let Err(error) = read_only(text).and_then(|()| {
                    self.conn
                        .execute_batch("BEGIN TRANSACTION READ ONLY")
                        .map_err(|e| e.to_string())
                }) {
                    report.error = Some(error);
                    break;
                }
            }
            let result = self.run(text, true, budget);
            if managed && let Err(error) = self.conn.execute_batch("ROLLBACK") {
                self.active = true;
                self.failed = true;
                report.error = Some(format!("Could not finish read-only transaction: {error}"));
                break;
            }
            match result {
                Ok(grid) => {
                    match transaction {
                        Some(Statement::StartTransaction { .. }) => {
                            self.active = true;
                            self.failed = false;
                        }
                        Some(
                            Statement::Commit { chain, .. } | Statement::Rollback { chain, .. },
                        ) => {
                            self.active = *chain;
                            self.failed = false;
                        }
                        _ => {}
                    }
                    let retained = grid
                        .columns
                        .iter()
                        .fold(0usize, |total, name| {
                            total
                                .saturating_add(name.capacity())
                                .saturating_add(std::mem::size_of::<String>())
                        })
                        .saturating_add(
                            grid.rows
                                .iter()
                                .map(|row| result_store::row_bytes(row))
                                .sum::<usize>(),
                        );
                    budget = budget.saturating_sub(retained);
                    report.grids.push(Arc::new(grid));
                }
                Err(error) => {
                    self.failed = self.active;
                    report.error = Some(error);
                    break;
                }
            }
        }
        report.elapsed = start.elapsed();
        report
    }
    fn browse(&mut self, request: &Browse) -> Result<TableData, String> {
        let object = self
            .objects
            .iter()
            .find(|o| o.name == request.table)
            .cloned()
            .ok_or("Refresh the catalog before browsing this table.")?;
        let names = object
            .columns
            .iter()
            .map(|c| c.name.clone())
            .collect::<Vec<_>>();
        let mut rules = request.filters.clone();
        if !request.filter.is_empty() {
            if let Some(column) = &request.filter_column {
                rules.push(filters::Filter {
                    enabled: true,
                    column: column.clone(),
                    operator: "Contains".into(),
                    value: request.filter.clone(),
                });
            } else {
                return Err("Choose a filter column.".into());
            }
        }
        let predicate = filters::predicate(&rules, &names, crate::sql::Dialect::Postgres)?;
        let order = if let Some((name, desc)) = &request.sort {
            if !names.contains(name) {
                return Err("Unknown sort column.".into());
            }
            format!(
                " ORDER BY {} {}",
                quote(name),
                if *desc { "DESC" } else { "ASC" }
            )
        } else {
            String::new()
        };
        let sql = format!(
            "SELECT * FROM {}{}{} LIMIT {} OFFSET {}",
            object.name,
            if predicate.is_empty() {
                String::new()
            } else {
                format!(" WHERE {predicate}")
            },
            order,
            request.page_size() + 1,
            request.offset
        );
        let mut result = self.execute(&sql, true, &AtomicBool::new(false));
        if let Some(error) = result.error {
            return Err(error);
        }
        let grid = result.grids.pop().ok_or("Missing DuckDB result")?;
        let mut grid = Arc::try_unwrap(grid).unwrap_or_else(|g| (*g).clone());
        grid.truncated = grid.row_count() > request.page_size();
        if grid.stored.is_some() {
            // Table pages need resident rows for editing/selection/paging. An
            // editor result may spill, including a 5,001-row sentinel page.
            let mut rows = Vec::new();
            let mut bytes = grid.columns.iter().fold(0usize, |total, name| {
                total
                    .saturating_add(name.capacity())
                    .saturating_add(std::mem::size_of::<String>())
            });
            grid.visit_rows(&self.cancel, |index, row| {
                if index >= request.page_size() { return Ok(false); }
                bytes = bytes.saturating_add(result_store::row_bytes(row));
                if bytes > BYTE_LIMIT {
                    return Err("This table page exceeds 16 MiB. Choose a smaller page size or select fewer columns in the SQL editor.".into());
                }
                rows.push(row.to_vec());
                Ok(true)
            })?;
            grid.rows = rows;
            grid.stored = None;
        } else {
            grid.rows.truncate(request.page_size());
        }
        Ok(TableData {
            details_loaded: false,
            sql,
            parameters: vec![],
            grid,
            columns: object.columns,
            indexes: vec![],
            triggers: vec![],
            foreign_keys: vec![],
        })
    }
    fn capabilities(&self) -> ConnectorCapabilities {
        ConnectorCapabilities {
            row_edits: !self.read_only,
            csv_import: !self.read_only,
            full_table_export: true,
            table_details: true,
            index_edits: !self.read_only,
            schema_edits: !self.read_only,
            table_create: !self.read_only,
            column_drop: !self.read_only,
        }
    }
    fn table_details(&mut self, table: &str) -> Result<(Vec<Index>, Vec<Object>), String> {
        self.index_details(table)
            .map(|indexes| (indexes, Vec::new()))
    }
    fn import_csv(
        &mut self,
        request: &csv_import::Request,
        cancel: &AtomicBool,
    ) -> Result<u64, String> {
        self.import_rows(request, cancel)
    }
    fn export_definition_parts(&mut self, name: &str) -> Result<(String, String), String> {
        self.export_schema_parts(name)
    }
    fn validate_export_path(&self, path: &std::path::Path) -> Result<(), String> {
        self.validate_destination(path)
    }
    fn export_table(
        &mut self,
        path: &std::path::Path,
        browse: &Browse,
        cancel: &AtomicBool,
        format: ExportFormat,
    ) -> Result<(), String> {
        self.export_all(path, browse, cancel, format)
    }
    fn plan(&mut self, changes: &[Change]) -> Result<ChangePlan, String> {
        self.plan_edits(changes)
    }
    fn apply(&mut self, plan: &ChangePlan) -> Result<(), String> {
        self.apply_edits(plan)
    }
    fn readback(&mut self, query: &RowReadback, budget: usize) -> Result<Grid, String> {
        self.run_parameters(&query.sql, &query.parameters, false, budget)
    }
}
fn quote(value: &str) -> String {
    format!("\"{}\"", value.replace('"', "\"\""))
}
fn read_only(sql: &str) -> Result<(), String> {
    use sqlparser::{ast::Statement, dialect::DuckDbDialect, parser::Parser};
    let statements = Parser::parse_sql(&DuckDbDialect {}, sql)
        .map_err(|e| format!("Safe mode could not validate this DuckDB query: {e}"))?;
    if statements.len() != 1 || !matches!(statements[0], Statement::Query(_)) {
        return Err(
            "Safe mode permits SELECT queries only. Turn it off explicitly for changes.".into(),
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn driver() -> DuckDbDriver {
        DuckDbDriver::open(
            Settings {
                path: ":memory:".into(),
                ..Default::default()
            },
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap()
    }
    fn execute(driver: &mut DuckDbDriver, sql: &str, safe: bool) -> ScriptResult {
        driver.execute(sql, safe, &AtomicBool::new(false))
    }
    #[test]
    fn embedded_queries_metadata_safe_mode_and_transactions() {
        let mut db = driver();
        assert!(execute(&mut db,"CREATE TABLE measurements(id BIGINT, amount DECIMAL(20,4), optional VARCHAR); INSERT INTO measurements VALUES (1, 123456789012.3456, NULL)",false).error.is_none());
        let catalog = db.objects().unwrap();
        assert_eq!(catalog.len(), 1);
        assert_eq!(catalog[0].display_name(), "measurements");
        let page = db
            .browse(&Browse {
                table: catalog[0].name.clone(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(
            page.grid.rows[0][1],
            Value::Text("123456789012.3456".into())
        );
        assert_eq!(page.grid.rows[0][2], Value::Null);
        let empty = execute(
            &mut db,
            "SELECT id, amount FROM measurements WHERE false",
            true,
        );
        assert!(empty.error.is_none(), "{:?}", empty.error);
        assert_eq!(empty.grids[0].columns, vec!["id", "amount"]);
        assert!(empty.grids[0].rows.is_empty());
        assert!(
            execute(&mut db, "DELETE FROM measurements", true)
                .error
                .is_some()
        );
        assert!(
            execute(
                &mut db,
                "BEGIN; INSERT INTO measurements VALUES(2, 1, 'pending')",
                false
            )
            .error
            .is_none()
        );
        assert_eq!(db.transaction_state(), TransactionState::Active);
        assert!(
            execute(&mut db, "SELECT * FROM measurements", true)
                .error
                .is_some()
        );
        assert!(execute(&mut db, "ROLLBACK", true).error.is_none());
        assert_eq!(db.transaction_state(), TransactionState::Idle);
        let count = execute(&mut db, "SELECT count(*) FROM measurements", true);
        assert_eq!(count.grids[0].rows[0][0], Value::Integer(1));
    }
    #[test]
    fn safe_readonly_transaction_stops_hidden_sequence_mutation_and_spills_large_results() {
        let mut db = driver();
        assert!(
            execute(&mut db, "CREATE SEQUENCE counter", false)
                .error
                .is_none()
        );
        assert!(
            execute(&mut db, "SELECT nextval('counter')", true)
                .error
                .is_some()
        );
        assert_eq!(db.transaction_state(), TransactionState::Idle);
        let results = execute(&mut db, "SELECT range AS n FROM range(10001)", true);
        assert!(results.error.is_none(), "{:?}", results.error);
        assert_eq!(results.grids[0].row_count(), 10001);
        assert!(results.grids[0].stored.is_some());
        assert!(
            execute(&mut db, "SET enable_external_access=true", false)
                .error
                .is_some()
        );
    }
    #[test]
    fn table_paging_uses_a_sentinel_even_when_the_maximum_page_spills() {
        let mut db = driver();
        assert!(
            execute(
                &mut db,
                "CREATE TABLE paged AS SELECT range AS id FROM range(5001)",
                false
            )
            .error
            .is_none()
        );
        let table = db
            .objects()
            .unwrap()
            .into_iter()
            .find(|table| table.display_name() == "paged")
            .unwrap();
        for limit in [1, 5000] {
            let mut request = Browse {
                table: table.name.clone(),
                limit,
                sort: Some(("id".into(), false)),
                ..Default::default()
            };
            let first = db.browse(&request).unwrap();
            assert_eq!(first.grid.rows.len(), limit);
            assert!(first.grid.truncated);
            assert!(first.grid.stored.is_none());
            request.offset = 5000;
            let last = db.browse(&request).unwrap();
            assert_eq!(last.grid.rows, vec![vec![Value::Integer(5000)]]);
            assert!(!last.grid.truncated);
            request.offset = 5001;
            let empty = db.browse(&request).unwrap();
            assert!(empty.grid.rows.is_empty());
            assert_eq!(empty.grid.columns, vec!["id"]);
            assert!(!empty.grid.truncated);
        }
    }
    #[test]
    fn scripts_share_one_resident_budget_and_spilled_values_remain_exact() {
        let mut db = driver();
        let result = execute(
            &mut db,
            "SELECT repeat('a', 6000000) AS value; SELECT repeat('b', 6000000) AS value; SELECT repeat('c', 6000000) AS value",
            true,
        );
        assert!(result.error.is_none(), "{:?}", result.error);
        assert_eq!(result.grids.len(), 3);
        let retained: usize = result
            .grids
            .iter()
            .flat_map(|grid| grid.rows.iter())
            .map(|row| result_store::row_bytes(row))
            .sum();
        assert!(retained <= BYTE_LIMIT, "resident row bytes: {retained}");
        assert!(result.grids[2].stored.is_some());
        result.grids[2]
            .visit_rows(&AtomicBool::new(false), |_, row| {
                assert_eq!(row, &[Value::Text("c".repeat(6000000))]);
                Ok(true)
            })
            .unwrap();
    }
    #[test]
    fn oversized_row_fails_before_cloning_all_cells_and_connection_recovers() {
        let mut db = driver();
        let result = execute(
            &mut db,
            "SELECT repeat('a', 14000000), repeat('b', 14000000), repeat('c', 14000000), repeat('d', 14000000), repeat('e', 14000000)",
            true,
        );
        assert!(
            result
                .error
                .as_deref()
                .is_some_and(|error| error.contains("64 MiB")),
            "{:?}",
            result.error
        );
        assert_eq!(db.transaction_state(), TransactionState::Idle);
        assert!(execute(&mut db, "SELECT 1", true).error.is_none());
    }
    #[test]
    fn cancellation_interrupts_engine_work_and_allows_rollback() {
        let mut db = driver();
        let cancel = db.cancel.clone();
        let thread = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(40));
            cancel.store(true, Ordering::Release);
        });
        let started = Instant::now();
        let result = execute(
            &mut db,
            "SELECT sum(a.range*b.range) FROM range(10000000) a, range(10000000) b",
            true,
        );
        thread.join().unwrap();
        assert!(result.error.is_some());
        assert!(started.elapsed() < Duration::from_secs(5));
        db.cancel.store(false, Ordering::Release);
        let _ = execute(&mut db, "ROLLBACK", false);
        assert!(execute(&mut db, "SELECT 1", true).error.is_none());
    }
}
