//! Reviewed table edits: bound values, exact original-row guards and atomic saves.
use super::*;

impl SqlServerDriver {
    pub(super) fn editable_idle(&self) -> Result<(), String> {
        if self.client.is_none() || self.state != TransactionState::Idle {
            return Err(
                "Reviewed SQL Server edits require a connected session with no active transaction."
                    .into(),
            );
        }
        if self.cancel.load(Ordering::Acquire) {
            return Err("Cancelled before saving; no changes were sent.".into());
        }
        Ok(())
    }

    pub(super) fn plan_edits(&mut self, changes: &[Change]) -> Result<ChangePlan, String> {
        self.editable_idle()?;
        if changes.is_empty() || changes.len() > QUERY_LIMIT {
            return Err("Review between 1 and 5,000 row changes at a time.".into());
        }
        let mut input_bytes = 0usize;
        for change in changes {
            input_bytes = input_bytes.saturating_add(match change {
                Change::Cell { original, value, .. } => result_store::row_bytes(original)
                    .saturating_add(result_store::row_bytes(std::slice::from_ref(value))),
                Change::DeleteRow { original, .. } => result_store::row_bytes(original),
                Change::InsertRow { fields, .. } => fields.iter().fold(0usize, |n, (name, value)| n.saturating_add(name.len()).saturating_add(result_store::row_bytes(std::slice::from_ref(value)))),
                _ => return Err("This SQL Server review supports row changes; schema changes use a separate workflow.".into()),
            });
        }
        if input_bytes > BYTE_LIMIT {
            return Err("Reviewed row changes exceed 16 MiB; save a smaller batch.".into());
        }
        let previous = self.objects.clone();
        let mut tables: Vec<String> = changes
            .iter()
            .map(|change| change.table().to_owned())
            .collect();
        tables.sort();
        tables.dedup();
        let (objects, signatures) = self.load_scoped_objects(true, &tables)?;
        let mut plan = ChangePlan::default();
        for change in changes {
            let object = objects
                .iter()
                .find(|o| o.name == change.table() && o.kind == "table")
                .ok_or("Only current SQL Server tables can be edited; refresh the catalog.")?;
            if previous
                .iter()
                .find(|o| o.name == object.name)
                .is_none_or(|old| old.columns != object.columns || old.kind != object.kind)
            {
                return Err(
                    "Table columns changed since loading; refresh and review the row again.".into(),
                );
            }
            if !plan.schemas.iter().any(|(name, _)| name == &object.name) {
                let signature = signatures
                    .iter()
                    .find(|(name, _)| name == &object.name)
                    .ok_or("The table schema signature is unavailable.")?;
                plan.schemas.push(signature.clone());
            }
        }
        // One UPDATE per original row, so multiple edited cells share one guard.
        type EditedRow = (String, Vec<Value>, Vec<(String, Value)>);
        let mut edited: Vec<EditedRow> = Vec::new();
        for change in changes {
            if let Change::Cell {
                table,
                column,
                original,
                value,
                original_columns,
            } = change
            {
                if original_columns.is_some() {
                    return Err("Edit this row from its table tab; SQL Server query-result lineage is unavailable.".into());
                }
                let object = objects.iter().find(|o| o.name == *table).unwrap();
                validate_original(&object.columns, original)?;
                if !object
                    .columns
                    .iter()
                    .any(|c| c.name == *column && !c.generated)
                {
                    return Err("A missing or server-generated column cannot be edited.".into());
                }
                let index = edited
                    .iter()
                    .position(|(t, row, _)| t == table && row == original)
                    .unwrap_or_else(|| {
                        edited.push((table.clone(), original.clone(), Vec::new()));
                        edited.len() - 1
                    });
                if let Some((_, old)) = edited[index].2.iter_mut().find(|(name, _)| name == column)
                {
                    *old = value.clone();
                } else {
                    edited[index].2.push((column.clone(), value.clone()));
                }
            }
        }
        for (table, original, fields) in edited {
            if changes.iter().any(|c| matches!(c, Change::DeleteRow {table:t, original:r} if t == &table && r == &original)) { continue; }
            let object = objects.iter().find(|o| o.name == table).unwrap();
            let mut parameters = fields.iter().map(|(_, v)| v.clone()).collect::<Vec<_>>();
            let predicate = original_predicate(&object.columns, &original, &mut parameters)?;
            plan.statements.push(PlannedStatement {
                sql: format!(
                    "UPDATE {table} SET {} WHERE {predicate}",
                    fields
                        .iter()
                        .map(|(name, _)| format!("{} = ?", quote(name)))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
                parameters,
                expected_rows: Some(1),
            });
        }
        let mut deleted = Vec::new();
        for change in changes {
            match change {
                Change::DeleteRow { table, original } => {
                    if deleted.contains(&(table, original)) {
                        continue;
                    }
                    deleted.push((table, original));
                    let object = objects.iter().find(|o| o.name == *table).unwrap();
                    validate_original(&object.columns, original)?;
                    let mut parameters = Vec::new();
                    let predicate = original_predicate(&object.columns, original, &mut parameters)?;
                    plan.statements.push(PlannedStatement {
                        sql: format!("DELETE FROM {table} WHERE {predicate}"),
                        parameters,
                        expected_rows: Some(1),
                    });
                }
                Change::InsertRow { table, fields, .. } => {
                    let object = objects.iter().find(|o| o.name == *table).unwrap();
                    let mut names = std::collections::HashSet::new();
                    if fields.iter().any(|(name, _)| {
                        !names.insert(name)
                            || !object
                                .columns
                                .iter()
                                .any(|c| c.name == *name && !c.generated)
                    }) {
                        return Err(
                            "Insert includes duplicate, missing or server-generated columns."
                                .into(),
                        );
                    }
                    plan.statements.push(PlannedStatement {
                        sql: if fields.is_empty() {
                            format!("INSERT INTO {table} DEFAULT VALUES")
                        } else {
                            format!(
                                "INSERT INTO {table} ({}) VALUES ({})",
                                fields
                                    .iter()
                                    .map(|(name, _)| quote(name))
                                    .collect::<Vec<_>>()
                                    .join(", "),
                                vec!["?"; fields.len()].join(", ")
                            )
                        },
                        parameters: fields.iter().map(|(_, v)| v.clone()).collect(),
                        expected_rows: Some(1),
                    });
                }
                _ => (),
            }
        }
        validate_plan_budget(&plan)?;
        Ok(plan)
    }

    pub(super) fn apply_edits(&mut self, plan: &ChangePlan) -> Result<(), String> {
        self.editable_idle()?;
        validate_plan_budget(plan)?;
        if plan.schemas.is_empty()
            || plan.rebuild
            || !plan.preconditions.is_empty()
            || plan.schema_version.is_some()
            || plan.statements.iter().any(|s| s.expected_rows != Some(1))
        {
            return Err("Unsupported SQL Server row-change plan; review again.".into());
        }
        let mut parameters = Vec::new();
        let mut guards = String::new();
        for (table, signature) in &plan.schemas {
            if !self
                .objects
                .iter()
                .any(|o| o.name == *table && o.kind == "table")
                || signature.len() != 64
                || !signature.bytes().all(|b| b.is_ascii_hexdigit())
            {
                return Err("Invalid reviewed table identity; refresh and review again.".into());
            }
            parameters.push(Value::Text(signature.clone()));
            let id = format!("OBJECT_ID(N'{}')", table.replace('\'', "''"));
            guards.push_str(&format!("IF {id} IS NULL OR {} <> @P{} THROW 50001, 'Table structure changed since review. Refresh and review again.', 1;\n", metadata::signature_expression(&id), parameters.len()));
        }
        let mut writes = String::new();
        for statement in &plan.statements {
            let (sql, count) = number_parameters(&statement.sql, parameters.len());
            if count != statement.parameters.len() {
                return Err("Invalid SQL Server parameter mapping; review again.".into());
            }
            parameters.extend(statement.parameters.iter().cloned());
            writes.push_str(&sql);
            writes.push_str(";\nIF @@ROWCOUNT <> 1 THROW 50002, 'A row changed or disappeared since loading. Refresh and review again.', 1;\n");
        }
        // Pre/post schema checks cover DDL racing the first write. Once writes
        // take their normal transaction locks, incompatible DDL waits. A changed
        // schema or row aborts the entire owned transaction, never a partial save.
        let sql = format!("IF @@TRANCOUNT <> 0 THROW 50003, 'Finish the current transaction before saving reviewed edits.', 1;
          DECLARE @rustable_abort bit = CASE WHEN (@@OPTIONS & 16384) <> 0 THEN 1 ELSE 0 END;
          SET XACT_ABORT ON;
          BEGIN TRY
            BEGIN TRANSACTION;
            {guards}
            {writes}
            {guards}
            COMMIT TRANSACTION;
            IF @rustable_abort=0 SET XACT_ABORT OFF;
          END TRY BEGIN CATCH
            IF XACT_STATE()<>0 ROLLBACK TRANSACTION;
            IF @rustable_abort=0 SET XACT_ABORT OFF;
            THROW;
          END CATCH;");
        if sql
            .len()
            .saturating_add(result_store::row_bytes(&parameters))
            > BYTE_LIMIT
        {
            return Err(
                "Reviewed save exceeds the 16 MiB operation budget; save a smaller batch.".into(),
            );
        }
        match self.run_parameters(&sql, &parameters) {
            Ok(_) => Ok(()),
            Err(error) => {
                // Same-scope deferred compilation errors can bypass T-SQL CATCH.
                // This transaction was ours; never leave it open for a later
                // unrelated COMMIT. Only this exceptional path adds a request.
                if matches!(
                    self.state,
                    TransactionState::Active | TransactionState::Failed
                ) && !self.rollback_owned_save()
                {
                    return Err(format!(
                        "{error}. Rollback could not be confirmed; the connection was closed. Verify database state before retrying."
                    ));
                }
                Err(error)
            }
        }
    }

    pub(super) fn rollback_owned_save(&mut self) -> bool {
        self.wire_bytes.store(0, Ordering::Release);
        let Some(client) = self.client.as_mut() else {
            return false;
        };
        let result = self.runtime.block_on(async {
            tokio::time::timeout(Duration::from_secs(2), async {
                client.simple_query("IF @@TRANCOUNT > 0 ROLLBACK TRANSACTION; SELECT XACT_STATE(), @@TRANCOUNT;")
                    .await?.into_results().await
            }).await
        });
        let confirmed = match result {
            Ok(Ok(results)) => results
                .last()
                .and_then(|rows| rows.first())
                .is_some_and(|row| {
                    row.try_get::<i32, _>(0).ok().flatten() == Some(0)
                        && row.try_get::<i32, _>(1).ok().flatten() == Some(0)
                }),
            _ => false,
        };
        self.state = if confirmed {
            TransactionState::Idle
        } else {
            TransactionState::Disconnected
        };
        if !confirmed {
            self.client = None;
        }
        confirmed
    }
}

fn validate_plan_budget(plan: &ChangePlan) -> Result<(), String> {
    if plan.statements.is_empty() || plan.statements.len() > QUERY_LIMIT {
        return Err("Invalid or oversized SQL Server row-change plan.".into());
    }
    let count = plan.statements.iter().fold(plan.schemas.len(), |n, s| {
        n.saturating_add(s.parameters.len())
    });
    let bytes = plan.statements.iter().fold(0usize, |n, s| {
        n.saturating_add(s.sql.len())
            .saturating_add(result_store::row_bytes(&s.parameters))
    });
    if count > tiberius::Query::MAX_PARAMETERS || bytes > BYTE_LIMIT {
        return Err(
            "Reviewed save exceeds 2,100 bound values or 16 MiB; save a smaller batch.".into(),
        );
    }
    Ok(())
}
fn validate_original(columns: &[Column], original: &[Value]) -> Result<(), String> {
    if columns.len() != original.len() || !columns.iter().any(|c| c.pk) {
        return Err(
            "Updates and deletes require current column metadata and a declared primary key."
                .into(),
        );
    }
    Ok(())
}

fn original_predicate(
    columns: &[Column],
    row: &[Value],
    parameters: &mut Vec<Value>,
) -> Result<String, String> {
    columns.iter().zip(row).map(|(column, value)| {
        let name = quote(&column.name);
        if matches!(value, Value::Null) { return Ok(format!("{name} IS NULL")); }
        let data_type = column.data_type.to_ascii_lowercase();
        let base = data_type.split('(').next().unwrap_or_default();
        let text = matches!(base, "char"|"varchar"|"nchar"|"nvarchar"|"text"|"ntext"|"xml");
        let cast = if text { "nvarchar(max)" } else if matches!(base, "timestamp"|"rowversion") { "binary(8)" } else {
            if !matches!(base, "tinyint"|"smallint"|"int"|"bigint"|"bit"|"real"|"float"|"decimal"|"numeric"|"money"|"smallmoney"|"date"|"time"|"datetime"|"smalldatetime"|"datetime2"|"datetimeoffset"|"uniqueidentifier"|"binary"|"varbinary"|"image") {
                return Err(format!("Exact concurrency checks for {} columns are not implemented yet; use explicit SQL for this row.", column.data_type));
            }
            if base == "image" { "varbinary(max)" } else { &data_type }
        };
        // Keep the declared key directly searchable by its index; the exact
        // binary residual below still rejects case/trailing-space changes.
        let seek = if column.pk {
            parameters.push(value.clone());
            let right = if matches!(base, "varchar"|"char"|"text"|"ntext") { "?".into() }
                else { format!("CAST(? AS {})", if text { data_type.as_str() } else { cast }) };
            format!("{name} = {right} AND ")
        } else { String::new() };
        parameters.push(value.clone());
        // Binary Unicode comparison ignores neither case nor trailing spaces,
        // even on a case-insensitive column/database collation.
        let left = if text { format!("CONVERT(nvarchar(max), {name})") } else { name };
        Ok(format!("{seek}CONVERT(varbinary(max), {left}) = CONVERT(varbinary(max), CAST(? AS {cast}))"))
    }).collect::<Result<Vec<_>, _>>().map(|clauses| clauses.join(" AND "))
}

pub(super) fn number_parameters(sql: &str, offset: usize) -> (String, usize) {
    let mut result = String::with_capacity(sql.len());
    let mut chars = sql.chars().peekable();
    let mut bracketed = false;
    let mut count = 0;
    while let Some(ch) = chars.next() {
        match ch {
            '[' if !bracketed => {
                bracketed = true;
                result.push(ch);
            }
            ']' if bracketed => {
                result.push(ch);
                if chars.peek() == Some(&']') {
                    result.push(chars.next().unwrap());
                } else {
                    bracketed = false;
                }
            }
            '?' if !bracketed => {
                count += 1;
                result.push_str(&format!("@P{}", offset + count));
            }
            _ => result.push(ch),
        }
    }
    (result, count)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires opt-in official SQL Server fixture43322 with generated TLS CA"]
    fn owned_rollback_finishes_even_after_user_cancellation() {
        let cancel = Arc::new(AtomicBool::new(false));
        let mut driver = SqlServerDriver::open(
            super::super::live_tests::config("localhost"),
            cancel.clone(),
        )
        .unwrap();
        driver.run("CREATE TABLE #owned_rollback(id INT); INSERT INTO #owned_rollback VALUES(1); BEGIN TRANSACTION; UPDATE #owned_rollback SET id=2").unwrap();
        assert_eq!(driver.state, TransactionState::Active);
        cancel.store(true, Ordering::Release);
        assert!(driver.rollback_owned_save());
        assert!(
            cancel.load(Ordering::Acquire),
            "cleanup must not clear the user's cancel signal"
        );
        assert_eq!(driver.state, TransactionState::Idle);
        cancel.store(false, Ordering::Release);
        assert_eq!(
            driver.first("SELECT id FROM #owned_rollback").unwrap().rows,
            vec![vec![Value::Integer(1)]]
        );
    }

    #[test]
    fn parameter_numbering_preserves_quoted_identifiers() {
        assert_eq!(
            number_parameters("UPDATE [dbo].[why?]]x] SET [value?] = ? WHERE [id] = ?", 9),
            (
                "UPDATE [dbo].[why?]]x] SET [value?] = @P10 WHERE [id] = @P11".into(),
                2
            )
        );
    }
}
