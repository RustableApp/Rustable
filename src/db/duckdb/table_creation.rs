//! Reviewed table creation uses an absence guard inside the owned apply transaction.
use super::*;

impl DuckDbDriver {
    pub(super) fn plan_create_table(&mut self, changes: &[Change]) -> Result<ChangePlan, String> {
        self.editable_idle()?;
        let [Change::CreateTable { table, definition }] = changes else {
            return Err("Review a new table separately from other changes.".into());
        };
        let schema = structure::identifier(&definition.schema)?;
        let name = structure::identifier(&definition.name)?;
        let qualified = format!("{schema}.{name}");
        if *table != qualified {
            return Err("The table target does not match its reviewed definition.".into());
        }
        if definition.columns.is_empty() || definition.columns.len() > 64 {
            return Err("Define between 1 and 64 columns for a new table.".into());
        }
        let mut names = std::collections::HashSet::new();
        let mut definitions = Vec::with_capacity(definition.columns.len() + 1);
        let mut bytes = 0usize;
        for column in &definition.columns {
            let column_name = structure::identifier(&column.name)?;
            if !names.insert(column.name.to_ascii_lowercase()) {
                return Err("Column names must be unique (ignoring ASCII letter case).".into());
            }
            let kind = structure::scalar_type(&column.data_type)?;
            let default = column
                .default
                .as_ref()
                .map(|v| structure::constant(v, &kind))
                .transpose()?;
            let sql = format!(
                "{column_name} {kind}{}{}",
                if column.not_null { " NOT NULL" } else { "" },
                default.map_or(String::new(), |value| format!(" DEFAULT {value}"))
            );
            bytes = bytes.saturating_add(sql.len());
            if bytes > 1024 * 1024 {
                return Err("The table definition exceeds 1 MiB.".into());
            }
            definitions.push(sql);
        }
        let mut primary = std::collections::HashSet::new();
        let mut keys = Vec::new();
        if definition.primary_key.len() > definition.columns.len() {
            return Err("Invalid primary key.".into());
        }
        for name in &definition.primary_key {
            if !definition.columns.iter().any(|column| column.name == *name)
                || !primary.insert(name.to_ascii_lowercase())
            {
                return Err("Primary key columns must be distinct columns in this table.".into());
            }
            keys.push(structure::identifier(name)?);
        }
        if !keys.is_empty() {
            definitions.push(format!("PRIMARY KEY ({})", keys.join(", ")));
        }
        let mut plan = ChangePlan::default();
        plan.preconditions.push(PlannedPrecondition {
            before_statement: 0,
            sql: "SELECT CASE WHEN EXISTS (SELECT 1 FROM duckdb_schemas() WHERE database_name=current_database() AND schema_name=?) AND NOT EXISTS (SELECT 1 FROM information_schema.tables WHERE table_catalog=current_database() AND lower(table_schema)=lower(?) AND lower(table_name)=lower(?)) THEN 1 ELSE 0 END".into(),
            parameters: vec![Value::Text(definition.schema.clone()),Value::Text(definition.schema.clone()),Value::Text(definition.name.clone())],
        });
        plan.statements.push(PlannedStatement {
            sql: format!(
                "CREATE TABLE {qualified} (\n  {}\n);",
                definitions.join(",\n  ")
            ),
            parameters: vec![],
            expected_rows: None,
        });
        Ok(plan)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn memory() -> DuckDbDriver {
        DuckDbDriver::open(
            Settings {
                path: ":memory:".into(),
                ..Default::default()
            },
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap()
    }
    fn create(name: &str) -> Change {
        Change::CreateTable {
            table: format!("\"main\".{}", quote(name)),
            definition: TableDefinition {
                schema: "main".into(),
                name: name.into(),
                primary_key: vec!["id".into()],
                columns: vec![
                    ColumnDefinition {
                        name: "id".into(),
                        data_type: "BIGINT".into(),
                        not_null: true,
                        default: None,
                    },
                    ColumnDefinition {
                        name: "label".into(),
                        data_type: "VARCHAR".into(),
                        not_null: true,
                        default: Some(Value::Text("O'Brien 日本".into())),
                    },
                    ColumnDefinition {
                        name: "amount".into(),
                        data_type: "DECIMAL(38,4)".into(),
                        not_null: false,
                        default: Some(Value::Text("12345678901234567890123456789012.3456".into())),
                    },
                ],
            },
        }
    }
    #[test]
    fn reviewed_create_preserves_quoted_identity_defaults_and_primary_key() {
        let mut db = memory();
        let plan = db.plan(&[create("new\"table")]).unwrap();
        db.apply(&plan).unwrap();
        db.conn
            .execute_batch("INSERT INTO \"new\"\"table\"(id) VALUES(1)")
            .unwrap();
        let values: (String, String) = db
            .conn
            .query_row(
                "SELECT label,CAST(amount AS VARCHAR) FROM \"new\"\"table\"",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(
            values,
            (
                "O'Brien 日本".into(),
                "12345678901234567890123456789012.3456".into()
            )
        );
        assert!(
            db.conn
                .execute_batch("INSERT INTO \"new\"\"table\"(id) VALUES(1)")
                .is_err()
        );
        let objects = db.objects().unwrap();
        assert!(objects.iter().any(|o| o.name == "\"main\".\"new\"\"table\""
            && o.columns.iter().any(|c| c.name == "id" && c.pk)));
    }
    #[test]
    fn stale_create_never_overwrites_and_unsafe_definitions_fail_closed() {
        let mut db = memory();
        let change = create("items");
        let plan = db.plan(std::slice::from_ref(&change)).unwrap();
        db.conn
            .execute_batch("CREATE TABLE items(existing INTEGER); INSERT INTO items VALUES(42)")
            .unwrap();
        assert!(db.apply(&plan).is_err());
        assert_eq!(
            db.conn
                .query_row("SELECT existing FROM items", [], |row| row.get::<_, i32>(0))
                .unwrap(),
            42
        );
        let Change::CreateTable {
            table,
            mut definition,
        } = create("safe")
        else {
            unreachable!()
        };
        definition.columns[0].data_type = "INTEGER); DROP TABLE items;--".into();
        assert!(
            db.plan(&[Change::CreateTable {
                table: table.clone(),
                definition: definition.clone()
            }])
            .is_err()
        );
        definition.columns[0].data_type = "INTEGER".into();
        definition.columns[1].name = "ID".into();
        assert!(
            db.plan(&[Change::CreateTable { table, definition }])
                .is_err()
        );
        db.cancel.store(true, Ordering::Release);
        assert!(db.apply(&plan).is_err());
        db.cancel.store(false, Ordering::Release);
        db.conn.execute_batch("BEGIN").unwrap();
        db.active = true;
        assert!(db.plan(&[create("other")]).is_err());
    }
}
