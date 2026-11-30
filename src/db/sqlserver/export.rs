//! Full-table exports stream one TDS batch into an atomically published file.
use super::*;
use std::{io, path::Path};

impl SqlServerDriver {
    pub(super) fn export_all(
        &mut self,
        path: &Path,
        browse: &Browse,
        cancel: &AtomicBool,
        format: ExportFormat,
    ) -> Result<(), String> {
        if self.state != TransactionState::Idle || self.client.is_none() {
            return Err(
                "Finish the transaction and reconnect if necessary before exporting.".into(),
            );
        }
        if cancel.load(Ordering::Acquire) || self.cancel.load(Ordering::Acquire) {
            return Err("Export cancelled; destination unchanged.".into());
        }
        let object = self
            .objects
            .iter()
            .find(|o| o.name == browse.table)
            .cloned()
            .ok_or("Refresh the catalog before exporting this SQL Server table.")?;
        if format == ExportFormat::Sql && object.kind != "table" {
            return Err("SQL INSERT export requires a table.".into());
        }
        let names: Vec<String> = object.columns.iter().map(|c| c.name.clone()).collect();
        if names.is_empty() || names.len() > 4096 {
            return Err("Export requires between 1 and 4,096 columns.".into());
        }
        let mut rules = browse.filters.clone();
        if !browse.filter.is_empty() {
            rules.push(filters::Filter {
                enabled: true,
                column: browse
                    .filter_column
                    .clone()
                    .ok_or("Choose an export filter column.")?,
                operator: "Contains".into(),
                value: browse.filter.clone(),
            });
        }
        let predicate = filters::predicate(&rules, &names, crate::sql::Dialect::SqlServer)?;
        let order = if let Some((name, descending)) = &browse.sort {
            if !names.contains(name) {
                return Err("Export sort column no longer exists.".into());
            }
            format!(
                " ORDER BY {} {}",
                quote(name),
                if *descending { "DESC" } else { "ASC" }
            )
        } else {
            String::new()
        };
        // Metadata and row stream share one batch. No page offset, TOP, cursor fetch,
        // describe round trip or per-row query is introduced. The ordinary server
        // SELECT isolation applies; this does not promise a point-in-time snapshot.
        let sql = format!(
            "SELECT c.name, CONVERT(int,c.is_identity), CONVERT(int,CASE WHEN c.is_computed=1 OR c.generated_always_type<>0 OR c.system_type_id=189 THEN 1 ELSE 0 END) FROM sys.columns c WHERE c.object_id=OBJECT_ID(N'{}') ORDER BY c.column_id; SELECT {} FROM {}{}{};",
            object.name.replace('\'', "''"),
            names.iter().map(|n| quote(n)).collect::<Vec<_>>().join(","),
            object.name,
            if predicate.is_empty() {
                String::new()
            } else {
                format!(" WHERE {predicate}")
            },
            order,
        );
        // Detect schema changes across metadata and data without another exchange.
        // Rows reach only the temporary file until this trailing guard succeeds.
        let object_id = format!("OBJECT_ID(N'{}')", object.name.replace('\'', "''"));
        let signature = metadata::signature_expression(&object_id);
        let sql = format!(
            "DECLARE @rustable_export_signature varchar(64) = {signature}; {sql} IF @rustable_export_signature IS NULL OR @rustable_export_signature <> {signature} THROW 51000, 'Table schema changed during export; refresh and try again.', 1;"
        );
        let client = self.client.as_mut().unwrap();
        let wire = self.wire_bytes.clone();
        let mut dispatched = false;
        let mut drained = false;
        let result = csv::publish(path, cancel, |output| {
            self.runtime.block_on(interruptible(async {
                wire.store(0, Ordering::Release);
                dispatched = true;
                let mut stream = client.simple_query(sql).await.map_err(|e| e.to_string())?;
                let mut set = 0;
                let mut metadata_names = Vec::new();
                let mut included = Vec::new();
                let mut identity = false;
                let mut writer = None;
                let mut destination = Some(output);
                while let Some(item) = stream.try_next().await.map_err(|e| e.to_string())? {
                    if cancel.load(Ordering::Acquire) { return Err("Export cancelled; destination unchanged.".into()); }
                    match item {
                        QueryItem::Metadata(meta) => {
                            set += 1;
                            if set > 2 { return Err("Unexpected SQL Server export result set.".into()); }
                            if set == 2 {
                                let actual: Vec<String> = meta.columns().iter().map(|c| c.name().into()).collect();
                                if actual != names || metadata_names != names || included.len() != names.len() {
                                    return Err("Table columns changed while preparing export; refresh and try again.".into());
                                }
                                let output = destination.take().ok_or("Duplicate export metadata")?;
                                if format == ExportFormat::Sql && identity {
                                    use io::Write;
                                    writeln!(output, "SET IDENTITY_INSERT {} ON;", object.name).map_err(|e| e.to_string())?;
                                }
                                writer = Some(row_export::Writer::table(&mut *output, &names, cancel, format, || sql_export::Spec {
                                    dialect: sql_export::Dialect::SqlServer,
                                    table: object.name.clone(), columns: names.iter().map(|n| quote(n)).collect(),
                                    included: included.clone(),
                                    after: if identity {format!("SET IDENTITY_INSERT {} OFF;\n", object.name)} else {String::new()},
                                }).map_err(|e| e.to_string())?);
                            }
                        }
                        QueryItem::Row(row) => {
                            let values = values::row(row)?;
                            if result_store::row_bytes(&values) > BYTE_LIMIT {
                                return Err("An export row exceeds 16 MiB; select smaller values.".into());
                            }
                            if set == 1 {
                                let [Value::Text(name), Value::Integer(id), Value::Integer(generated)] = values.as_slice() else {
                                    return Err("Incomplete SQL Server export metadata.".into());
                                };
                                if metadata_names.len() >= 4096 { return Err("Export metadata exceeds 4,096 columns.".into()); }
                                metadata_names.push(name.clone());
                                included.push(*generated == 0);
                                identity |= *id != 0;
                            } else {
                                if values.len() != names.len() { return Err("Export row width changed.".into()); }
                                writer.as_mut().ok_or("Missing export metadata")?
                                    .row(values.iter().map(|v| Ok(csv::Cell::from(v)))).map_err(|e| e.to_string())?;
                            }
                        }
                    }
                    // Bound each undecoded row/result item, not the entire export.
                    // A giant single value still fails in BoundedIo before allocation.
                    wire.store(0, Ordering::Release);
                }
                writer.ok_or("SQL Server returned no export rows metadata")?.finish().map_err(|e| e.to_string())?;
                drained = true;
                Ok(())
            }, cancel)).map_err(io::Error::other)
        });
        if result.is_err() && dispatched && !drained {
            // This read-only path cannot retain an unread response for later commands.
            // Dropping the connection also stops the server's outstanding SELECT.
            self.client = None;
            self.state = TransactionState::Disconnected;
        }
        result.map_err(|e| {
            if self.state == TransactionState::Disconnected {
                format!("{e}. Destination unchanged. The export connection closed; reconnect before continuing.")
            } else {
                format!("{e}. Destination unchanged.")
            }
        })
    }
}
