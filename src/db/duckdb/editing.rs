//! Reviewed embedded writes: bound values, fresh schema checks and atomic optimistic updates.
use super::*;

pub(super) fn parameter(value: &Value) -> ::duckdb::types::Value {
    match value {
        Value::Null => ::duckdb::types::Value::Null,
        Value::Integer(v) => ::duckdb::types::Value::BigInt(*v),
        Value::Real(v) => ::duckdb::types::Value::Double(*v),
        Value::Text(v) => ::duckdb::types::Value::Text(v.clone()),
        Value::Blob(v) => ::duckdb::types::Value::Blob(v.clone()),
    }
}

pub(super) fn mark_writable_columns(object: &mut Object) {
    use sqlparser::{
        ast::{ColumnOption, Statement},
        dialect::DuckDbDialect,
        parser::Parser,
    };
    if object.kind != "table" {
        return;
    }
    for column in &mut object.columns {
        column.generated = true;
    }
    object.metadata_error = Some(
        "DuckDB table definition could not be validated; generated-column metadata is unavailable."
            .into(),
    );
    // DuckDB1.2 information_schema doesn't identify generated columns. Its own normalized
    // CREATE statement does. Unrecognized syntax leaves columns fail-closed, not writable.
    let Ok(statements) = Parser::parse_sql(&DuckDbDialect {}, &object.ddl) else {
        return;
    };
    let [Statement::CreateTable(table)] = statements.as_slice() else {
        return;
    };
    if table.columns.len() != object.columns.len()
        || object
            .columns
            .iter()
            .any(|c| !table.columns.iter().any(|d| d.name.value == c.name))
    {
        return;
    }
    object.metadata_error = None;
    for column in &mut object.columns {
        if let Some(definition) = table.columns.iter().find(|c| c.name.value == column.name) {
            column.generated = definition
                .options
                .iter()
                .any(|o| matches!(o.option, ColumnOption::Generated { .. }));
        }
    }
}

impl DuckDbDriver {
    pub(super) fn editable_idle(&self) -> Result<(), String> {
        if self.read_only {
            return Err("This DuckDB connection was opened read-only.".into());
        }
        if self.active || self.failed {
            return Err(
                "Finish the current transaction before reviewing or saving grid edits.".into(),
            );
        }
        if self.cancel.load(Ordering::Acquire) {
            return Err("Cancelled before saving. Nothing was saved.".into());
        }
        Ok(())
    }

    pub(super) fn plan_edits(&mut self, changes: &[Change]) -> Result<ChangePlan, String> {
        if changes
            .iter()
            .any(|c| matches!(c, Change::CreateTable { .. }))
        {
            return self.plan_create_table(changes);
        }
        if changes.iter().any(|change| {
            matches!(
                change,
                Change::CreateIndex { .. } | Change::DropIndex { .. }
            )
        }) {
            return self.plan_indexes(changes);
        }
        if changes.iter().any(|change| {
            matches!(
                change,
                Change::DropColumn { .. }
                    | Change::RenameColumn { .. }
                    | Change::AddColumn { .. }
                    | Change::AlterColumn { .. }
            )
        }) {
            return self.plan_structure(changes);
        }
        self.editable_idle()?;
        if changes.len() > QUERY_LIMIT {
            return Err("Review at most 5,000 changes at once.".into());
        }
        let input_bytes = changes.iter().fold(0usize, |size, change| {
            let retained = match change {
                Change::Cell {
                    original, value, ..
                } => result_store::row_bytes(original)
                    .saturating_add(result_store::row_bytes(std::slice::from_ref(value))),
                Change::DeleteRow { original, .. } => result_store::row_bytes(original),
                Change::InsertRow { fields, .. } => {
                    fields.iter().fold(0usize, |n, (name, value)| {
                        n.saturating_add(name.len())
                            .saturating_add(result_store::row_bytes(std::slice::from_ref(value)))
                    })
                }
                _ => 0,
            };
            size.saturating_add(retained)
        });
        if input_bytes > BYTE_LIMIT {
            return Err("Reviewed changes exceed 16 MiB. Save a smaller batch.".into());
        }
        self.objects()?;
        let mut plan = ChangePlan::default();
        // Merge cell edits for one original row so the original-value guard is checked once.
        type RowEdit = (
            String,
            Vec<Value>,
            Option<Vec<String>>,
            Vec<(String, Value)>,
        );
        let mut edits: Vec<RowEdit> = Vec::new();
        for change in changes {
            let object = self
                .objects
                .iter()
                .find(|o| o.name == change.table() && o.kind == "table")
                .ok_or("Only current DuckDB tables can be edited. Refresh the catalog.")?;
            if let Some(error) = &object.metadata_error {
                return Err(error.clone());
            }
            if object.ddl.is_empty() {
                return Err("Table definition is unavailable; refresh before editing.".into());
            }
            if !plan.schemas.iter().any(|(name, _)| name == &object.name) {
                plan.schemas.push((object.name.clone(), object.ddl.clone()));
            }
            match change {
                Change::Cell {
                    table,
                    column,
                    original,
                    original_columns,
                    value,
                } => {
                    let columns = projected_columns(
                        &object.columns,
                        original_columns.as_deref(),
                        |c| c.name.as_str(),
                        |c| c.pk,
                    )?;
                    validate_original(&columns, original)?;
                    if !columns.iter().any(|c| c.name == *column && !c.generated) {
                        return Err("Missing or generated columns cannot be edited.".into());
                    }
                    let index = edits.iter().position(|(t, r, names, _)| {
                        t == table && r == original && names == original_columns
                    });
                    let index = index.unwrap_or_else(|| {
                        edits.push((
                            table.clone(),
                            original.clone(),
                            original_columns.clone(),
                            vec![],
                        ));
                        edits.len() - 1
                    });
                    if let Some((_, old)) =
                        edits[index].3.iter_mut().find(|(name, _)| name == column)
                    {
                        *old = value.clone();
                    } else {
                        edits[index].3.push((column.clone(), value.clone()));
                    }
                }
                Change::InsertRow { .. } | Change::DeleteRow { .. } => {}
                _ => return Err(
                    "DuckDB schema changes are not part of this row-edit review. Use explicit SQL."
                        .into(),
                ),
            }
        }
        for (table, original, names, fields) in edits {
            if changes.iter().any(|c| matches!(c, Change::DeleteRow { table:t, original:r } if *t==table && *r==original)) { continue; }
            let object = self.objects.iter().find(|o| o.name == table).unwrap();
            let columns = projected_columns(
                &object.columns,
                names.as_deref(),
                |c| c.name.as_str(),
                |c| c.pk,
            )?;
            let mut saved = original.clone();
            for (name, value) in &fields {
                saved[columns.iter().position(|c| c.name == *name).unwrap()] = value.clone();
            }
            let mut parameters: Vec<_> = fields.iter().map(|(_, value)| value.clone()).collect();
            let predicate = original_predicate(&columns, &original, &mut parameters);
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
            let batch =
                plan.readback_batch(&table, columns.iter().map(|c| c.name.clone()).collect());
            let key = columns
                .iter()
                .zip(&saved)
                .filter(|(c, _)| c.pk)
                .map(|(c, v)| {
                    batch.parameters.push(v.clone());
                    format!("{} IS NOT DISTINCT FROM ?", quote(&c.name))
                })
                .collect::<Vec<_>>()
                .join(" AND ");
            batch.push(&original, &table, &key);
        }
        let mut deleted = Vec::new();
        for change in changes {
            if let Change::DeleteRow { table, original } = change {
                if deleted.contains(&(table, original)) {
                    continue;
                }
                deleted.push((table, original));
                let object = self.objects.iter().find(|o| &o.name == table).unwrap();
                validate_original(&object.columns, original)?;
                let mut parameters = vec![];
                let predicate = original_predicate(&object.columns, original, &mut parameters);
                plan.statements.push(PlannedStatement {
                    sql: format!("DELETE FROM {table} WHERE {predicate}"),
                    parameters,
                    expected_rows: Some(1),
                });
            }
        }
        for change in changes {
            if let Change::InsertRow { table, fields, .. } = change {
                let object = self.objects.iter().find(|o| &o.name == table).unwrap();
                let mut seen = std::collections::HashSet::new();
                for (name, _) in fields {
                    if !seen.insert(name)
                        || !object
                            .columns
                            .iter()
                            .any(|c| c.name == *name && !c.generated)
                    {
                        return Err(
                            "Insert contains a duplicate, missing or generated column.".into()
                        );
                    }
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
        }
        for statement in &mut plan.statements {
            if !statement.sql.trim_end().ends_with(';') {
                statement.sql.push(';');
            }
        }
        let bytes: usize = plan
            .statements
            .iter()
            .map(|s| {
                s.sql
                    .len()
                    .saturating_add(result_store::row_bytes(&s.parameters))
            })
            .sum();
        let bytes = plan.readbacks.iter().fold(bytes, |n, readback| {
            n.saturating_add(readback.sql.len())
                .saturating_add(result_store::row_bytes(&readback.parameters))
                .saturating_add(
                    readback
                        .originals
                        .iter()
                        .map(|row| result_store::row_bytes(row))
                        .sum::<usize>(),
                )
        });
        let bytes = plan.schemas.iter().fold(bytes, |n, (name, ddl)| {
            n.saturating_add(name.len()).saturating_add(ddl.len())
        });
        if bytes > BYTE_LIMIT {
            return Err("Reviewed changes exceed 16 MiB. Save a smaller batch.".into());
        }
        Ok(plan)
    }

    pub(super) fn apply_edits(&mut self, plan: &ChangePlan) -> Result<(), String> {
        self.editable_idle()?;
        if plan.rebuild || plan.statements.len() > QUERY_LIMIT {
            return Err("Unsupported or oversized DuckDB change plan.".into());
        }
        self.conn
            .execute_batch("BEGIN TRANSACTION")
            .map_err(|e| e.to_string())?;
        let watch = Interrupt::new(self.conn.interrupt_handle(), self.cancel.clone());
        let outcome = (|| {
            self.objects()?;
            for (name, ddl) in &plan.schemas {
                if !self
                    .objects
                    .iter()
                    .any(|o| o.name == *name && o.ddl == *ddl)
                {
                    return Err("Table structure changed since review. Nothing was saved; refresh and review again.".into());
                }
            }
            for (statement_index, statement) in plan.statements.iter().enumerate() {
                for check in plan
                    .preconditions
                    .iter()
                    .filter(|check| check.before_statement == statement_index)
                {
                    let valid = self
                        .conn
                        .query_row(
                            &check.sql,
                            ::duckdb::params_from_iter(check.parameters.iter().map(parameter)),
                            |row| row.get::<_, i64>(0),
                        )
                        .map_err(|e| e.to_string())?;
                    if valid != 1 {
                        return Err("Schema metadata changed or values cannot be converted without loss; no changes were saved. Refresh and review again.".into());
                    }
                }
                if self.cancel.load(Ordering::Acquire) {
                    return Err("Save cancelled. Nothing was saved.".into());
                }
                let changed = self
                    .conn
                    .execute(
                        &statement.sql,
                        ::duckdb::params_from_iter(statement.parameters.iter().map(parameter)),
                    )
                    .map_err(|e| e.to_string())?;
                if statement
                    .expected_rows
                    .is_some_and(|expected| changed != expected)
                {
                    return Err("A row changed since it was loaded. Nothing was saved; pending changes are retained.".into());
                }
            }
            if self.cancel.load(Ordering::Acquire) {
                return Err("Save cancelled. Nothing was saved.".into());
            }
            Ok(())
        })();
        // No interrupt can arrive late during rollback/commit or poison the next operation.
        drop(watch);
        if let Err(error) = outcome {
            if let Err(rollback) = self.conn.execute_batch("ROLLBACK") {
                self.active = true;
                self.failed = true;
                return Err(format!(
                    "{error}. Rollback was not confirmed ({rollback}); reconnect before retrying."
                ));
            }
            return Err(error);
        }
        if let Err(error) = self.conn.execute_batch("COMMIT") {
            if self.conn.execute_batch("ROLLBACK").is_err() {
                self.active = true;
                self.failed = true;
            }
            return Err(format!(
                "Commit was not confirmed: {error}. Refresh before retrying; changes were not replayed."
            ));
        }
        Ok(())
    }
}
fn validate_original(columns: &[Column], original: &[Value]) -> Result<(), String> {
    if columns.len() != original.len() || !columns.iter().any(|c| c.pk) {
        return Err(
            "Updating or deleting rows requires the complete primary key and current row metadata."
                .into(),
        );
    }
    Ok(())
}
fn original_predicate(columns: &[Column], values: &[Value], parameters: &mut Vec<Value>) -> String {
    columns
        .iter()
        .zip(values)
        .map(|(c, v)| {
            parameters.push(v.clone());
            format!("{} IS NOT DISTINCT FROM ?", quote(&c.name))
        })
        .collect::<Vec<_>>()
        .join(" AND ")
}

#[cfg(test)]
mod tests {
    use super::*;
    fn database() -> DuckDbDriver {
        DuckDbDriver::open(
            Settings {
                path: ":memory:".into(),
                ..Default::default()
            },
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap()
    }
    fn setup(db: &mut DuckDbDriver, sql: &str) {
        assert!(
            db.execute(sql, false, &AtomicBool::new(false))
                .error
                .is_none()
        );
    }
    fn page(db: &mut DuckDbDriver) -> TableData {
        db.objects().unwrap();
        db.browse(&Browse {
            table: "\"main\".\"items\"".into(),
            ..Default::default()
        })
        .unwrap()
    }
    fn cell(original: Vec<Value>, column: &str, value: Value) -> Change {
        Change::Cell {
            table: "\"main\".\"items\"".into(),
            original_columns: None,
            original,
            column: column.into(),
            value,
        }
    }
    #[test]
    fn reviewed_rows_roundtrip_defaults_generated_composite_keys_and_readback() {
        let mut db = database();
        setup(
            &mut db,
            "CREATE TABLE items(a INT,b INT,label VARCHAR DEFAULT 'default',amount DECIMAL(20,4),payload BLOB,twice INT GENERATED ALWAYS AS(a*2),PRIMARY KEY(a,b)); INSERT INTO items(a,b,label,amount,payload) VALUES(1,2,'old',123.4500,'abc')",
        );
        let loaded = page(&mut db);
        assert!(db.capabilities().row_edits);
        assert!(loaded.columns[0].pk && loaded.columns[1].pk);
        assert!(!loaded.columns[2].generated && loaded.columns[5].generated);
        let original = loaded.grid.rows[0].clone();
        assert!(
            db.plan(&[cell(original.clone(), "twice", Value::Integer(9))])
                .is_err()
        );
        let plan = db
            .plan(&[
                cell(original.clone(), "a", Value::Integer(3)),
                cell(
                    original.clone(),
                    "label",
                    Value::Text("quoted ' 日本".into()),
                ),
                cell(original.clone(), "amount", Value::Text("999.0001".into())),
            ])
            .unwrap();
        assert_eq!(plan.statements.len(), 1);
        assert!(!plan.statements[0].sql.contains("日本"));
        db.apply(&plan).unwrap();
        let read = super::super::super::read_saved_rows(&mut db, &plan).unwrap();
        assert_eq!(read[0].original, original);
        assert_eq!(read[0].values[0], Value::Integer(3));
        assert_eq!(read[0].values[3], Value::Text("999.0001".into()));
        assert_eq!(read[0].values[5], Value::Integer(6));
        assert_eq!(read[0].values[4], Value::Blob(b"abc".to_vec()));
        let delete = Change::DeleteRow {
            table: "\"main\".\"items\"".into(),
            original: read[0].values.clone(),
        };
        let insert = Change::InsertRow {
            id: 1,
            table: "\"main\".\"items\"".into(),
            fields: vec![
                ("a".into(), Value::Integer(3)),
                ("b".into(), Value::Integer(2)),
            ],
        };
        let plan = db.plan(&[delete, insert]).unwrap();
        db.apply(&plan).unwrap();
        let loaded = page(&mut db);
        assert_eq!(loaded.grid.rows[0][2], Value::Text("default".into()));
        assert_eq!(loaded.grid.rows[0][3], Value::Null);
    }
    #[test]
    fn stale_rows_schema_constraints_and_active_transactions_never_partially_save() {
        let mut db = database();
        setup(
            &mut db,
            "CREATE TABLE items(id INT PRIMARY KEY,label VARCHAR); INSERT INTO items VALUES(1,'old'),(2,'second')",
        );
        let loaded = page(&mut db);
        let plan = db
            .plan(&[
                cell(
                    loaded.grid.rows[0].clone(),
                    "label",
                    Value::Text("new".into()),
                ),
                cell(
                    loaded.grid.rows[1].clone(),
                    "label",
                    Value::Text("also new".into()),
                ),
            ])
            .unwrap();
        setup(&mut db, "UPDATE items SET label='concurrent' WHERE id=2");
        assert!(db.apply(&plan).unwrap_err().contains("row changed"));
        assert_eq!(page(&mut db).grid.rows[0][1], Value::Text("old".into()));
        let current = page(&mut db).grid.rows[0].clone();
        let plan = db.plan(&[cell(current, "label", Value::Text("new".into()))]);
        let plan = plan.unwrap();
        setup(&mut db, "ALTER TABLE items ADD COLUMN added INT");
        assert!(db.apply(&plan).unwrap_err().contains("structure changed"));
        setup(&mut db, "BEGIN");
        assert!(db.plan(&[]).unwrap_err().contains("current transaction"));
        assert!(db.apply(&plan).unwrap_err().contains("current transaction"));
        setup(&mut db, "ROLLBACK");
        let loaded = page(&mut db);
        let plan = db
            .plan(&[
                cell(
                    loaded.grid.rows[0].clone(),
                    "label",
                    Value::Text("new".into()),
                ),
                Change::InsertRow {
                    id: 1,
                    table: "\"main\".\"items\"".into(),
                    fields: vec![("id".into(), Value::Integer(2))],
                },
            ])
            .unwrap();
        assert!(db.apply(&plan).is_err());
        assert_eq!(page(&mut db).grid.rows[0][1], Value::Text("old".into()));
        db.cancel.store(true, Ordering::Release);
        assert!(db.apply(&plan).unwrap_err().contains("Cancelled"));
        db.cancel.store(false, Ordering::Release);
        assert_eq!(db.transaction_state(), TransactionState::Idle);
    }
    #[test]
    fn cancellation_during_write_rolls_back_prior_write_and_reuses_connection() {
        let mut db = database();
        setup(
            &mut db,
            "CREATE TABLE items(id INT PRIMARY KEY,label VARCHAR); INSERT INTO items VALUES(1,'old')",
        );
        let original = page(&mut db).grid.rows[0].clone();
        let mut plan = db
            .plan(&[cell(original, "label", Value::Text("new".into()))])
            .unwrap();
        // Exercise the transaction's in-flight native interruption boundary with costly SQL;
        // normal grid-generated updates have the same execute/apply/rollback path.
        plan.statements.push(PlannedStatement { sql:"INSERT INTO items SELECT 2, CAST(sum(a.i*b.i) AS VARCHAR) FROM range(100000) a(i),range(100000) b(i)".into(), parameters:vec![], expected_rows:Some(1) });
        let flag = db.cancel.clone();
        let thread = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            flag.store(true, Ordering::Release);
        });
        let start = Instant::now();
        assert!(db.apply(&plan).is_err());
        thread.join().unwrap();
        assert!(start.elapsed() < Duration::from_secs(3));
        db.cancel.store(false, Ordering::Release);
        let loaded = page(&mut db);
        assert_eq!(
            loaded.grid.rows,
            vec![vec![Value::Integer(1), Value::Text("old".into())]]
        );
        assert_eq!(db.transaction_state(), TransactionState::Idle);
    }
    #[test]
    fn keyless_inserts_views_and_generated_fields_have_honest_boundaries() {
        let mut db = database();
        setup(
            &mut db,
            "CREATE TABLE items(label VARCHAR DEFAULT 'default'); CREATE VIEW v AS SELECT * FROM items",
        );
        db.objects().unwrap();
        let insert = Change::InsertRow {
            id: 1,
            table: "\"main\".\"items\"".into(),
            fields: vec![],
        };
        let plan = db.plan(&[insert]).unwrap();
        db.apply(&plan).unwrap();
        assert_eq!(page(&mut db).grid.rows[0][0], Value::Text("default".into()));
        assert!(
            db.plan(&[cell(
                vec![Value::Text("default".into())],
                "label",
                Value::Text("new".into())
            )])
            .is_err()
        );
        assert!(
            db.plan(&[Change::InsertRow {
                id: 2,
                table: "\"main\".\"v\"".into(),
                fields: vec![]
            }])
            .is_err()
        );
        assert!(
            !db.objects
                .iter()
                .find(|o| o.kind == "view")
                .unwrap()
                .columns
                .iter()
                .any(|c| !c.generated)
        );
    }

    #[test]
    fn readonly_connection_and_projected_composite_key_validation() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("review.duckdb");
        let connection = Connection::open(&path).unwrap();
        connection.execute_batch("CREATE TABLE items(a INT,b INT,label VARCHAR,PRIMARY KEY(a,b)); INSERT INTO items VALUES(1,2,NULL)").unwrap();
        drop(connection);
        let mut readonly = DuckDbDriver::open(
            Settings {
                path: path.clone(),
                read_only: true,
                ..Default::default()
            },
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap();
        assert!(!readonly.capabilities().row_edits);
        assert!(readonly.plan(&[]).unwrap_err().contains("read-only"));
        assert!(
            readonly
                .apply(&ChangePlan::default())
                .unwrap_err()
                .contains("read-only")
        );
        drop(readonly);
        let mut db = DuckDbDriver::open(
            Settings {
                path,
                ..Default::default()
            },
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap();
        let missing = Change::Cell {
            table: "\"main\".\"items\"".into(),
            original_columns: Some(vec!["a".into(), "label".into()]),
            original: vec![Value::Integer(1), Value::Null],
            column: "label".into(),
            value: Value::Text("new".into()),
        };
        assert!(db.plan(&[missing]).unwrap_err().contains("primary-key"));
        let complete = Change::Cell {
            table: "\"main\".\"items\"".into(),
            original_columns: Some(vec!["label".into(), "b".into(), "a".into()]),
            original: vec![Value::Null, Value::Integer(2), Value::Integer(1)],
            column: "label".into(),
            value: Value::Text("new".into()),
        };
        let plan = db.plan(&[complete]).unwrap();
        db.apply(&plan).unwrap();
        let refreshed = super::super::super::read_saved_rows(&mut db, &plan).unwrap();
        assert_eq!(
            refreshed[0].values,
            vec![
                Value::Text("new".into()),
                Value::Integer(2),
                Value::Integer(1)
            ]
        );
    }
}
