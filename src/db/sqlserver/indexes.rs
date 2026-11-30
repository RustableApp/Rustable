//! Reviewed nonclustered indexes with transactional schema identity guards.
use super::*;
impl SqlServerDriver {
    pub(super) fn plan_indexes(&mut self, changes: &[Change]) -> Result<ChangePlan, String> {
        self.editable_idle()?;
        if changes.is_empty()
            || changes.len() > 256
            || changes
                .iter()
                .any(|c| !matches!(c, Change::CreateIndex { .. } | Change::DropIndex { .. }))
        {
            return Err(
                "Review at most 256 index changes separately from row or column changes.".into(),
            );
        }
        let mut tables = changes
            .iter()
            .map(|c| c.table().to_owned())
            .collect::<Vec<_>>();
        tables.sort();
        tables.dedup();
        let (objects, signatures) = self.load_scoped_objects(true, &tables)?;
        let mut plan = ChangePlan::default();
        let mut seen = std::collections::HashSet::new();
        for change in changes {
            let object = objects
                .iter()
                .find(|o| o.name == change.table() && o.kind == "table")
                .ok_or("Index destination is no longer a table; refresh the catalog.")?;
            if !plan.schemas.iter().any(|(name, _)| name == &object.name) {
                plan.schemas.push(
                    signatures
                        .iter()
                        .find(|(name, _)| name == &object.name)
                        .ok_or("Index destination schema signature is unavailable.")?
                        .clone(),
                );
            }
            let (name, sql) = match change {
                Change::CreateIndex {
                    name,
                    columns,
                    unique,
                    ..
                } => {
                    if columns.is_empty() || columns.len() > 32 {
                        return Err("Choose between 1 and 32 index key columns.".into());
                    }
                    let mut keys = std::collections::HashSet::new();
                    for (column, _) in columns {
                        if !keys.insert(column) || !object.columns.iter().any(|c| c.name == *column)
                        {
                            return Err(
                                "Index has duplicate or missing columns; refresh and review again."
                                    .into(),
                            );
                        }
                    }
                    (
                        name,
                        format!(
                            "CREATE {}NONCLUSTERED INDEX {} ON {} ({});",
                            if *unique { "UNIQUE " } else { "" },
                            quote(name),
                            object.name,
                            columns
                                .iter()
                                .map(|(name, descending)| format!(
                                    "{} {}",
                                    quote(name),
                                    if *descending { "DESC" } else { "ASC" }
                                ))
                                .collect::<Vec<_>>()
                                .join(", ")
                        ),
                    )
                }
                Change::DropIndex { name, .. } => {
                    let literal = name.replace('\'', "''");
                    let target = object.name.replace('\'', "''");
                    (
                        name,
                        format!(
                            "IF EXISTS(SELECT 1 FROM sys.indexes WHERE object_id=OBJECT_ID(N'{target}') AND name=N'{literal}' AND (is_primary_key=1 OR is_unique_constraint=1)) THROW 51020, 'Constraint-backed indexes must be managed through their constraint.', 1;\nDROP INDEX {} ON {};",
                            quote(name),
                            object.name
                        ),
                    )
                }
                _ => unreachable!(),
            };
            if name.is_empty() || name.encode_utf16().count() > 128 || name.contains('\0') {
                return Err("Index names must contain 1–128 UTF-16 units and no NUL.".into());
            }
            if !seen.insert((object.name.clone(), name.clone())) {
                return Err("Review one operation per index name at a time.".into());
            }
            plan.statements.push(PlannedStatement {
                sql,
                parameters: Vec::new(),
                expected_rows: None,
            });
        }
        Ok(plan)
    }

    pub(super) fn apply_indexes(&mut self, plan: &ChangePlan) -> Result<(), String> {
        self.editable_idle()?;
        if plan.statements.is_empty()
            || plan.statements.len() > 256
            || plan.schemas.is_empty()
            || plan.rebuild
            || !plan.preconditions.is_empty()
            || plan.schema_version.is_some()
            || plan
                .statements
                .iter()
                .any(|s| s.expected_rows.is_some() || !s.parameters.is_empty())
        {
            return Err("Unsupported SQL Server index plan; review again.".into());
        }
        // Stable ordering prevents two multi-table reviews acquiring table locks in
        // opposite orders. Retained shared locks protect identity while allowing reads;
        // DDL upgrades locks as required. Deadlock victims roll back the full batch.
        let mut schemas = plan.schemas.clone();
        schemas.sort_by(|a, b| a.0.cmp(&b.0));
        let mut guards = String::new();
        for (table, signature) in &schemas {
            if !self
                .objects
                .iter()
                .any(|o| o.name == *table && o.kind == "table")
                || signature.len() != 64
                || !signature.bytes().all(|b| b.is_ascii_hexdigit())
            {
                return Err("Invalid reviewed index destination; refresh and review again.".into());
            }
            let id = format!("OBJECT_ID(N'{}')", table.replace('\'', "''"));
            // A real TOP(1) scan (not TOP(0)/WHERE false) takes the shared table lock even
            // when empty; live empty-table/drop-recreate races must verify this.
            guards.push_str(&format!("SELECT TOP(1) @rustable_lock=1 FROM {table} WITH(TABLOCK,HOLDLOCK); IF {id} IS NULL OR {} <> '{signature}' THROW 51021, 'Table or indexes changed since review.', 1;\n",metadata::signature_expression(&id)));
        }
        let statements = plan
            .statements
            .iter()
            .map(|s| s.sql.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let sql = format!(
            "IF @@TRANCOUNT<>0 THROW 51022, 'Finish the transaction before changing indexes.', 1;
            DECLARE @rustable_abort bit=CASE WHEN (@@OPTIONS & 16384)<>0 THEN 1 ELSE 0 END;
            DECLARE @rustable_lock int;
            SET XACT_ABORT ON;
            BEGIN TRY BEGIN TRANSACTION; {guards} {statements} COMMIT TRANSACTION;
                IF @rustable_abort=0 SET XACT_ABORT OFF;
            END TRY BEGIN CATCH IF XACT_STATE()<>0 ROLLBACK TRANSACTION;
                IF @rustable_abort=0 SET XACT_ABORT OFF; THROW; END CATCH;"
        );
        if sql.len() > BYTE_LIMIT {
            return Err("Index review exceeds 16 MiB; use a smaller batch.".into());
        }
        match self.run(&sql) {
            Ok(_) => Ok(()),
            Err(error) => {
                if matches!(
                    self.state,
                    TransactionState::Active | TransactionState::Failed
                ) && !self.rollback_owned_save()
                {
                    return Err(format!(
                        "{error}. Rollback could not be confirmed; connection closed. Inspect server state before retrying."
                    ));
                }
                Err(error)
            }
        }
    }
}
