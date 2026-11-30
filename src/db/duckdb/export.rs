//! Complete-table streaming export without enabling DuckDB filesystem SQL access.
use super::*;
use std::{
    io,
    path::{Path, PathBuf},
};
impl DuckDbDriver {
    pub(super) fn export_schema_parts(&mut self, name: &str) -> Result<(String, String), String> {
        if self.active || self.failed {
            return Err("Finish the SQL transaction before exporting definitions.".into());
        }
        self.objects()?;
        let object = self
            .objects
            .iter()
            .find(|o| o.name == name && o.kind == "table")
            .cloned()
            .ok_or("Export requires an existing DuckDB table.")?;
        if let Some(error) = &object.metadata_error {
            return Err(error.clone());
        }
        let schema = object
            .schema
            .as_deref()
            .ok_or("Table schema metadata is unavailable")?;
        let indexes=self.metadata("SELECT sql FROM duckdb_indexes() WHERE database_name=current_database() AND schema_name=? AND table_name=? ORDER BY index_name LIMIT 4097", &[Value::Text(schema.into()),Value::Text(object.display_name().into())])?;
        if indexes.truncated || indexes.row_count() > 4096 {
            return Err("Table index definitions exceed the export limit.".into());
        }
        // Catalog CREATE definitions can omit the default schema. Qualify only the
        // target; preserve engine-emitted types, constraints and generated expressions.
        let mut statements = sqlparser::parser::Parser::parse_sql(
            &sqlparser::dialect::DuckDbDialect {},
            &object.ddl,
        )
        .map_err(|e| e.to_string())?;
        let [sqlparser::ast::Statement::CreateTable(table)] = statements.as_mut_slice() else {
            return Err("Table CREATE definition is unavailable".into());
        };
        table.name = sqlparser::ast::ObjectName(vec![
            sqlparser::ast::ObjectNamePart::Identifier(sqlparser::ast::Ident::with_quote(
                '"', schema,
            )),
            sqlparser::ast::ObjectNamePart::Identifier(sqlparser::ast::Ident::with_quote(
                '"',
                object.display_name(),
            )),
        ]);
        let before = format!(
            "CREATE SCHEMA IF NOT EXISTS {};\n{};",
            quote(schema),
            statements[0]
        );
        let mut after = String::new();
        indexes.visit_rows(&self.cancel, |_, row| {
            let Some(Value::Text(sql)) = row.first() else {
                return Err("Index CREATE definition is unavailable".into());
            };
            after.push_str(sql);
            if !sql.trim_end().ends_with(';') {
                after.push(';');
            }
            after.push('\n');
            if before.len().saturating_add(after.len()) > BYTE_LIMIT {
                return Err("Table definitions exceed16MiB".into());
            }
            Ok(true)
        })?;
        Ok((before, after))
    }
    pub(super) fn validate_destination(&self, destination: &Path) -> Result<(), String> {
        let resolved_destination = resolved(destination).map_err(|e| e.to_string())?;
        let mut statement=self.conn.prepare("SELECT path FROM duckdb_databases() WHERE path IS NOT NULL AND path <> '' LIMIT 4097").map_err(|e|e.to_string())?;
        let mut rows = statement.query([]).map_err(|e| e.to_string())?;
        let mut count = 0;
        while let Some(row) = rows.next().map_err(|e| e.to_string())? {
            count += 1;
            if count > 4096 {
                return Err("Too many attached databases to safely validate export paths.".into());
            }
            let path: String = row.get(0).map_err(|e| e.to_string())?;
            for suffix in ["", ".wal", ".tmp"] {
                protect(
                    destination,
                    &resolved_destination,
                    &PathBuf::from(format!("{path}{suffix}")),
                    suffix == ".tmp",
                )?;
            }
        }
        let temporary: String = self
            .conn
            .query_row("SELECT current_setting('temp_directory')", [], |row| {
                row.get(0)
            })
            .map_err(|e| e.to_string())?;
        if !temporary.is_empty() {
            protect(
                destination,
                &resolved_destination,
                Path::new(&temporary),
                true,
            )?;
        }
        Ok(())
    }
    pub(super) fn export_all(
        &mut self,
        path: &Path,
        browse: &Browse,
        cancel: &AtomicBool,
        format: ExportFormat,
    ) -> Result<(), String> {
        if self.active || self.failed {
            return Err("Finish the SQL transaction before exporting DuckDB tables.".into());
        }
        if cancel.load(Ordering::Acquire) {
            return Err("Export cancelled; destination unchanged.".into());
        }
        self.validate_destination(path)?;
        csv::publish(path, cancel, |output| {
            self.export_snapshot(output, browse, cancel, format)
                .map_err(io::Error::other)
        })
        .map_err(|e| e.to_string())
    }
    fn export_snapshot(
        &mut self,
        output: &mut dyn io::Write,
        browse: &Browse,
        cancel: &AtomicBool,
        format: ExportFormat,
    ) -> Result<(), String> {
        self.conn
            .execute_batch("BEGIN TRANSACTION READ ONLY")
            .map_err(|e| e.to_string())?;
        // Borrow the operation's exact flag; neither a detached task nor a late interrupt
        // may survive into rollback, publication, or the next database operation.
        let result = std::thread::scope(|scope| {
            let done = Arc::new(AtomicBool::new(false));
            struct Finish(Arc<AtomicBool>);
            impl Drop for Finish {
                fn drop(&mut self) {
                    self.0.store(true, Ordering::Release);
                }
            }
            let stopped = done.clone();
            let handle = self.conn.interrupt_handle();
            let watcher = scope.spawn(move || {
                while !stopped.load(Ordering::Acquire) {
                    if cancel.load(Ordering::Acquire) {
                        handle.interrupt();
                    }
                    std::thread::park_timeout(Duration::from_millis(20));
                }
            });
            let finish = Finish(done);
            let result = self.export_rows(output, browse, cancel, format);
            drop(finish);
            watcher.thread().unpark();
            let _ = watcher.join();
            result
        });
        if let Err(error) = self.conn.execute_batch("ROLLBACK") {
            self.active = true;
            self.failed = true;
            return Err(format!(
                "Export cleanup failed ({error}); destination unchanged. Reconnect before continuing."
            ));
        }
        result
    }
    fn export_rows(
        &mut self,
        output: &mut dyn io::Write,
        browse: &Browse,
        cancel: &AtomicBool,
        format: ExportFormat,
    ) -> Result<(), String> {
        self.objects()?;
        let object = self
            .objects
            .iter()
            .find(|o| o.name == browse.table)
            .cloned()
            .ok_or("Export table no longer exists; refresh the catalog.")?;
        if format == ExportFormat::Sql
            && let Some(error) = &object.metadata_error
        {
            return Err(error.clone());
        }
        if format == ExportFormat::Sql && object.kind != "table" {
            return Err("SQL inserts require a table, not a view.".into());
        }
        if format == ExportFormat::Sql
            && object.columns.iter().any(|c| {
                let t = c.data_type.to_ascii_uppercase();
                t.contains('[')
                    || t.starts_with("STRUCT(")
                    || t.starts_with("MAP(")
                    || t.starts_with("UNION(")
            })
        {
            return Err("SQL export of nested DuckDB values is not yet supported. Export CSV or JSON representations instead.".into());
        }
        let names = object
            .columns
            .iter()
            .map(|c| c.name.clone())
            .collect::<Vec<_>>();
        let mut rules = browse.filters.clone();
        if !browse.filter.is_empty() {
            let column = browse
                .filter_column
                .as_ref()
                .ok_or("Choose an export filter column.")?;
            rules.push(filters::Filter {
                enabled: true,
                column: column.clone(),
                operator: "Contains".into(),
                value: browse.filter.clone(),
            });
        }
        let predicate = filters::predicate(&rules, &names, crate::sql::Dialect::Postgres)?;
        let order = if let Some((column, descending)) = &browse.sort {
            if !names.contains(column) {
                return Err("Export sort column no longer exists.".into());
            }
            format!(
                " ORDER BY {} {}",
                quote(column),
                if *descending { "DESC" } else { "ASC" }
            )
        } else {
            String::new()
        };
        // Full-table export deliberately has no page LIMIT/OFFSET.
        let sql = format!(
            "SELECT * FROM {}{}{}",
            object.name,
            if predicate.is_empty() {
                String::new()
            } else {
                format!(" WHERE {predicate}")
            },
            order
        );
        let mut statement = self.conn.prepare(&sql).map_err(|e| e.to_string())?;
        let mut arrow = statement.stream_arrow([]).map_err(|e| e.to_string())?;
        let schema = arrow.get_schema();
        let actual = schema
            .fields()
            .iter()
            .map(|f| f.name().clone())
            .collect::<Vec<_>>();
        if actual != names
            || actual.len() > 4096
            || actual.iter().map(|s| s.len()).sum::<usize>() > BYTE_LIMIT
        {
            return Err("Export column metadata changed or exceeds the supported bound.".into());
        }
        let mut writer =
            row_export::Writer::table(output, &names, cancel, format, || sql_export::Spec {
                dialect: sql_export::Dialect::DuckDb,
                table: object.name.clone(),
                columns: names.iter().map(|n| quote(n)).collect(),
                included: object.columns.iter().map(|c| !c.generated).collect(),
                after: String::new(),
            })
            .map_err(|e| e.to_string())?;
        for batch in &mut arrow {
            if cancel.load(Ordering::Acquire) {
                return Err("Export cancelled; destination unchanged.".into());
            }
            let batch = batch.map_err(|e| e.to_string())?;
            let options = ::duckdb::arrow::util::display::FormatOptions::default();
            let formatters = batch
                .columns()
                .iter()
                .map(|c| {
                    ::duckdb::arrow::util::display::ArrayFormatter::try_new(c.as_ref(), &options)
                        .map_err(|e| e.to_string())
                })
                .collect::<Result<Vec<_>, _>>()?;
            for index in 0..batch.num_rows() {
                if cancel.load(Ordering::Acquire) {
                    return Err("Export cancelled; destination unchanged.".into());
                }
                let row = cells::decode_row(&batch, &formatters, index)?;
                writer
                    .row(row.iter().map(|value| Ok(csv::Cell::from(value))))
                    .map_err(|e| e.to_string())?;
            }
        }
        writer.finish().map_err(|e| e.to_string())
    }
}
fn resolved(path: &Path) -> io::Result<PathBuf> {
    match path.canonicalize() {
        Ok(path) => Ok(path),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let parent = path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(Path::new("."));
            let name = path
                .file_name()
                .ok_or_else(|| io::Error::other("Export path has no filename"))?;
            Ok(parent.canonicalize()?.join(name))
        }
        Err(error) => Err(error),
    }
}
fn protect(
    destination: &Path,
    resolved_destination: &Path,
    owned: &Path,
    directory: bool,
) -> Result<(), String> {
    let target = resolved(owned).map_err(|e| e.to_string())?;
    let alias = match same_file::is_same_file(destination, owned) {
        Ok(v) => v,
        Err(e) if e.kind() == io::ErrorKind::NotFound => false,
        Err(e) => return Err(e.to_string()),
    };
    if alias
        || resolved_destination == target
        || (directory && resolved_destination.starts_with(&target))
    {
        return Err("Choose another export destination: this path belongs to an open DuckDB database or its temporary storage.".into());
    }
    Ok(())
}
