//! Reviewed native ALTER statements, preserving engine dependencies and rejecting lossy casts.
use super::*;
pub(super) fn identifier(name: &str) -> Result<String, String> {
    if name.trim().is_empty() || name.len() > 1024 || name.contains('\0') {
        return Err("Column names must contain 1–1,024 bytes and no NUL.".into());
    }
    Ok(quote(name))
}
pub(super) fn scalar_type(input: &str) -> Result<String, String> {
    if input.len() > 128 {
        return Err("Type declaration is too long.".into());
    }
    let kind = input
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_uppercase();
    let kind = match kind.as_str() {
        "INT" | "INT4" => "INTEGER",
        "INT8" => "BIGINT",
        "INT2" => "SMALLINT",
        "TEXT" | "STRING" => "VARCHAR",
        "REAL" | "FLOAT4" => "FLOAT",
        "FLOAT8" | "DOUBLE PRECISION" => "DOUBLE",
        "BOOL" => "BOOLEAN",
        "TIMESTAMPTZ" => "TIMESTAMP WITH TIME ZONE",
        _ => &kind,
    };
    if [
        "BOOLEAN",
        "TINYINT",
        "SMALLINT",
        "INTEGER",
        "BIGINT",
        "HUGEINT",
        "UTINYINT",
        "USMALLINT",
        "UINTEGER",
        "UBIGINT",
        "UHUGEINT",
        "FLOAT",
        "DOUBLE",
        "VARCHAR",
        "BLOB",
        "UUID",
        "DATE",
        "TIME",
        "TIME WITH TIME ZONE",
        "TIMESTAMP",
        "TIMESTAMP_S",
        "TIMESTAMP_MS",
        "TIMESTAMP_NS",
        "TIMESTAMP WITH TIME ZONE",
    ]
    .contains(&kind)
    {
        return Ok(kind.into());
    }
    if let Some(modifiers) = kind
        .strip_prefix("DECIMAL(")
        .and_then(|s| s.strip_suffix(')'))
    {
        let (precision, scale) = modifiers
            .split_once(',')
            .ok_or("Use DECIMAL(precision, scale)")?;
        let precision = precision
            .trim()
            .parse::<u8>()
            .map_err(|_| "Invalid decimal precision")?;
        let scale = scale
            .trim()
            .parse::<u8>()
            .map_err(|_| "Invalid decimal scale")?;
        if (1..=38).contains(&precision) && scale <= precision {
            return Ok(format!("DECIMAL({precision},{scale})"));
        }
    }
    Err("Choose a supported DuckDB scalar type (including DECIMAL(p,s)); nested, enum and custom type alterations require explicit SQL.".into())
}
pub(super) fn constant(value: &Value, kind: &str) -> Result<String, String> {
    let text = match value {
        Value::Null => return Ok("NULL".into()),
        Value::Blob(bytes) => {
            if kind != "BLOB" || bytes.len() > 64 * 1024 {
                return Err("Binary defaults require BLOB and at most 64 KiB.".into());
            }
            return Ok(format!(
                "from_hex('{}')",
                bytes.iter().map(|b| format!("{b:02x}")).collect::<String>()
            ));
        }
        Value::Integer(value) => value.to_string(),
        Value::Real(value) if value.is_finite() => value.to_string(),
        Value::Real(_) => return Err("Non-finite numeric defaults are not supported.".into()),
        Value::Text(text) if text.len() <= 64 * 1024 => text.clone(),
        Value::Text(_) => return Err("Column defaults are limited to 64 KiB.".into()),
    };
    if text.len() > 64 * 1024 {
        return Err("Column defaults are limited to 64 KiB.".into());
    }
    // The same exact conversion rules apply to CSV text and literal defaults.
    import::validate_text(&text, kind)?;
    if text.contains('\0') {
        return Ok(format!(
            "decode(from_hex('{}'))",
            text.as_bytes()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        ));
    }
    if kind == "BLOB" {
        return Ok(format!("from_hex('{}')", text));
    }
    Ok(format!("'{}'", text.replace('\'', "''")))
}
fn push(plan: &mut ChangePlan, mut sql: String) {
    if !sql.trim_end().ends_with(';') {
        sql.push(';');
    }
    plan.statements.push(PlannedStatement {
        sql,
        parameters: vec![],
        expected_rows: None,
    });
}
impl DuckDbDriver {
    pub(super) fn plan_structure(&mut self, changes: &[Change]) -> Result<ChangePlan, String> {
        self.editable_idle()?;
        if changes.len() > 512
            || changes.iter().any(|change| {
                !matches!(
                    change,
                    Change::DropColumn { .. }
                        | Change::RenameColumn { .. }
                        | Change::AddColumn { .. }
                        | Change::AlterColumn { .. }
                )
            })
        {
            return Err(
                "Review column changes separately from row/index changes, at most 512 at once."
                    .into(),
            );
        }
        self.objects()?;
        let mut tables = std::collections::HashMap::new();
        let mut plan = ChangePlan::default();
        for change in changes {
            if tables.contains_key(change.table()) {
                continue;
            }
            let table = self
                .objects
                .iter()
                .find(|object| object.name == change.table() && object.kind == "table")
                .cloned()
                .ok_or("Column changes require an existing table.")?;
            if let Some(error) = &table.metadata_error {
                return Err(error.clone());
            }
            plan.schemas.push((table.name.clone(), table.ddl.clone()));
            tables.insert(table.name.clone(), table);
        }
        // Names from the current grid remain valid throughout property changes.
        let ordered = changes
            .iter()
            .filter(|change| !matches!(change, Change::RenameColumn { .. }))
            .chain(
                changes
                    .iter()
                    .filter(|change| matches!(change, Change::RenameColumn { .. })),
            );
        for change in ordered {
            let table = tables.get_mut(change.table()).unwrap();
            match change {
                Change::DropColumn { column, .. } => {
                    let index = table
                        .columns
                        .iter()
                        .position(|entry| entry.name == *column)
                        .ok_or("Column no longer exists.")?;
                    if table.columns.len() <= 1 {
                        return Err("A table must retain at least one column.".into());
                    }
                    if table.columns[index].pk {
                        return Err(
                            "A primary-key column cannot be dropped through this editor.".into(),
                        );
                    }
                    push(
                        &mut plan,
                        format!(
                            "ALTER TABLE {} DROP COLUMN {} RESTRICT",
                            table.name,
                            identifier(column)?
                        ),
                    );
                    table.columns.remove(index);
                }

                Change::RenameColumn { from, to, .. } => {
                    let target = identifier(to)?;
                    if table
                        .columns
                        .iter()
                        .any(|column| column.name.eq_ignore_ascii_case(to))
                    {
                        return Err("A column with that name already exists.".into());
                    }
                    let column = table
                        .columns
                        .iter_mut()
                        .find(|column| column.name == *from)
                        .ok_or("Column no longer exists.")?;
                    push(
                        &mut plan,
                        format!(
                            "ALTER TABLE {} RENAME COLUMN {} TO {target}",
                            table.name,
                            quote(from)
                        ),
                    );
                    column.name = to.clone();
                }
                Change::AddColumn { definition, .. } => {
                    let name = identifier(&definition.name)?;
                    if table
                        .columns
                        .iter()
                        .any(|column| column.name.eq_ignore_ascii_case(&definition.name))
                    {
                        return Err("A column with that name already exists.".into());
                    }
                    let kind = scalar_type(&definition.data_type)?;
                    let default = definition
                        .default
                        .as_ref()
                        .map(|value| constant(value, &kind))
                        .transpose()?;
                    push(
                        &mut plan,
                        format!(
                            "ALTER TABLE {} ADD COLUMN {name} {kind}{}",
                            table.name,
                            default
                                .as_ref()
                                .map_or(String::new(), |value| format!(" DEFAULT {value}"))
                        ),
                    );
                    // DuckDB1.2 does not accept constraints directly on ADD COLUMN.
                    if definition.not_null {
                        push(
                            &mut plan,
                            format!(
                                "ALTER TABLE {} ALTER COLUMN {name} SET NOT NULL",
                                table.name
                            ),
                        );
                    }
                    table.columns.push(Column {
                        name: definition.name.clone(),
                        data_type: kind,
                        not_null: definition.not_null,
                        default: default.unwrap_or_default(),
                        pk: false,
                        generated: false,
                    });
                }
                Change::AlterColumn {
                    column,
                    data_type,
                    not_null,
                    default,
                    ..
                } => {
                    let current = table
                        .columns
                        .iter_mut()
                        .find(|entry| entry.name == *column)
                        .ok_or("Column no longer exists.")?;
                    if current.generated {
                        return Err("Generated-column properties require explicit SQL; the structure editor will not replace their expressions.".into());
                    }
                    let name = quote(column);
                    if default.is_some() {
                        push(
                            &mut plan,
                            format!(
                                "ALTER TABLE {} ALTER COLUMN {name} DROP DEFAULT",
                                table.name
                            ),
                        );
                    }
                    if let Some(input) = data_type {
                        let target = scalar_type(input)?;
                        let original = scalar_type(&current.data_type)?;
                        plan.preconditions.push(PlannedPrecondition {before_statement:plan.statements.len(),sql:format!("SELECT CASE WHEN EXISTS (SELECT 1 FROM {} WHERE {name} IS DISTINCT FROM CAST(CAST({name} AS {target}) AS {original})) THEN 0 ELSE 1 END",table.name),parameters:vec![]});
                        push(
                            &mut plan,
                            format!(
                                "ALTER TABLE {} ALTER COLUMN {name} TYPE {target}",
                                table.name
                            ),
                        );
                        current.data_type = target;
                    }
                    if let Some(Some(value)) = default {
                        let kind = scalar_type(&current.data_type)?;
                        push(
                            &mut plan,
                            format!(
                                "ALTER TABLE {} ALTER COLUMN {name} SET DEFAULT {}",
                                table.name,
                                constant(value, &kind)?
                            ),
                        );
                    }
                    if let Some(not_null) = not_null {
                        push(
                            &mut plan,
                            format!(
                                "ALTER TABLE {} ALTER COLUMN {name} {} NOT NULL",
                                table.name,
                                if *not_null { "SET" } else { "DROP" }
                            ),
                        );
                        current.not_null = *not_null;
                    }
                }
                _ => unreachable!(),
            }
            let bytes = plan.statements.iter().map(|s| s.sql.len()).sum::<usize>()
                + plan
                    .preconditions
                    .iter()
                    .map(|p| p.sql.len())
                    .sum::<usize>()
                + plan
                    .schemas
                    .iter()
                    .map(|(name, ddl)| name.len() + ddl.len())
                    .sum::<usize>();
            if bytes > BYTE_LIMIT {
                return Err("Column-change review exceeds 16 MiB.".into());
            }
        }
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
    fn table() -> String {
        "\"main\".\"items\"".into()
    }
    #[test]
    fn reviewed_drop_column_is_transactional_and_preserves_dependencies() {
        let mut db = memory();
        db.conn.execute_batch("CREATE TABLE items(id INTEGER PRIMARY KEY,keep VARCHAR,obsolete INTEGER); INSERT INTO items VALUES(1,'kept',42)").unwrap();
        let drop = Change::DropColumn {
            table: table(),
            column: "obsolete".into(),
        };
        let plan = db.plan(&[drop]).unwrap();
        db.apply(&plan).unwrap();
        assert_eq!(
            db.conn
                .query_row("SELECT keep FROM items", [], |r| r.get::<_, String>(0))
                .unwrap(),
            "kept"
        );
        assert!(db.conn.prepare("SELECT obsolete FROM items").is_err());
        assert!(
            db.plan(&[Change::DropColumn {
                table: table(),
                column: "id".into()
            }])
            .is_err()
        );
        db.conn
            .execute_batch("CREATE INDEX keep_index ON items(keep)")
            .unwrap();
        let changes = [
            Change::AddColumn {
                table: table(),
                definition: ColumnDefinition {
                    name: "rollback_me".into(),
                    data_type: "INTEGER".into(),
                    not_null: false,
                    default: None,
                },
            },
            Change::DropColumn {
                table: table(),
                column: "keep".into(),
            },
        ];
        let plan = db.plan(&changes).unwrap();
        assert!(db.apply(&plan).is_err());
        assert!(db.conn.prepare("SELECT rollback_me FROM items").is_err());
        assert!(db.conn.prepare("SELECT keep FROM items").is_ok());
        assert_eq!(
            db.conn
                .query_row(
                    "SELECT count(*) FROM duckdb_indexes() WHERE index_name='keep_index'",
                    [],
                    |r| r.get::<_, i64>(0)
                )
                .unwrap(),
            1
        );
        let plan = db
            .plan(&[Change::DropColumn {
                table: table(),
                column: "keep".into(),
            }])
            .unwrap();
        db.conn
            .execute_batch("ALTER TABLE items ADD COLUMN external INTEGER")
            .unwrap();
        assert!(db.apply(&plan).is_err());
    }
    #[test]
    fn native_column_add_rename_defaults_nullability_and_exact_type_changes() {
        let mut db = memory();
        let initial = "CREATE TABLE items(id INTEGER PRIMARY KEY,amount DECIMAL(10,2),label VARCHAR); INSERT INTO items VALUES(1,12.50,'one'),(2,30.00,'two')";
        db.conn.execute_batch(initial).unwrap();
        let changes = [
            Change::AddColumn {
                table: table(),
                definition: ColumnDefinition {
                    name: "new\"column".into(),
                    data_type: "VARCHAR".into(),
                    not_null: true,
                    default: Some(Value::Text("O'Reilly 日本".into())),
                },
            },
            Change::AlterColumn {
                table: table(),
                column: "amount".into(),
                data_type: Some("DECIMAL(18,4)".into()),
                not_null: Some(true),
                default: Some(Some(Value::Text("9.1250".into()))),
            },
            Change::RenameColumn {
                table: table(),
                from: "label".into(),
                to: "caption".into(),
            },
        ];
        let plan = db.plan(&changes).unwrap();
        let copy = memory();
        copy.conn.execute_batch(initial).unwrap();
        let copied_sql = plan
            .statements
            .iter()
            .map(|statement| {
                crate::review_sql::readable_duckdb(&statement.sql, &statement.parameters)
            })
            .collect::<Vec<_>>()
            .join("\n\n");
        copy.conn
            .execute_batch(&copied_sql)
            .expect("Copied multi-statement review must be executable SQL");
        db.apply(&plan).unwrap();
        let object = db
            .objects()
            .unwrap()
            .into_iter()
            .find(|o| o.name == table())
            .unwrap();
        assert!(object.columns.iter().any(|c| c.name == "caption"));
        assert!(
            object
                .columns
                .iter()
                .any(|c| c.name == "amount" && c.data_type == "DECIMAL(18,4)" && c.not_null)
        );
        let value: String = db
            .conn
            .query_row("SELECT \"new\"\"column\" FROM items WHERE id=1", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(value, "O'Reilly 日本");
        db.conn
            .execute_batch("INSERT INTO items(id) VALUES(3)")
            .unwrap();
        let value: String = db
            .conn
            .query_row("SELECT amount::VARCHAR FROM items WHERE id=3", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(value, "9.1250");
        let plan = db
            .plan(&[Change::AlterColumn {
                table: table(),
                column: "amount".into(),
                data_type: None,
                not_null: Some(false),
                default: Some(None),
            }])
            .unwrap();
        db.apply(&plan).unwrap();
        db.conn
            .execute_batch("INSERT INTO items(id) VALUES(4)")
            .unwrap();
        assert!(
            db.conn
                .query_row("SELECT amount IS NULL FROM items WHERE id=4", [], |r| r
                    .get::<_, bool>(0))
                .unwrap()
        );
    }
    #[test]
    fn lossy_conversion_and_constraints_rollback_prior_alter_statements() {
        let mut db = memory();
        db.conn.execute_batch("CREATE TABLE items(id INTEGER PRIMARY KEY,amount DECIMAL(10,2)); INSERT INTO items VALUES(1,1.25); CREATE INDEX amount_idx ON items(amount)").unwrap();
        let add = || Change::AddColumn {
            table: table(),
            definition: ColumnDefinition {
                name: "temporary".into(),
                data_type: "INTEGER".into(),
                not_null: false,
                default: None,
            },
        };
        let alter = || Change::AlterColumn {
            table: table(),
            column: "amount".into(),
            data_type: Some("INTEGER".into()),
            not_null: None,
            default: None,
        };
        let plan = db.plan(&[add(), alter()]).unwrap();
        assert!(db.apply(&plan).unwrap_err().contains("without loss"));
        assert!(
            !db.objects()
                .unwrap()
                .into_iter()
                .find(|o| o.name == table())
                .unwrap()
                .columns
                .iter()
                .any(|c| c.name == "temporary")
        );
        assert!(
            db.index_details(&table())
                .unwrap()
                .iter()
                .any(|i| i.name == "amount_idx")
        );
        db.conn
            .execute_batch("UPDATE items SET amount=2.00")
            .unwrap();
        let plan = db.plan(&[add(), alter()]).unwrap();
        assert!(
            db.apply(&plan).is_err(),
            "indexed column dependency must not be removed to make ALTER pass"
        );
        assert!(
            !db.objects()
                .unwrap()
                .into_iter()
                .find(|o| o.name == table())
                .unwrap()
                .columns
                .iter()
                .any(|c| c.name == "temporary")
        );
        assert!(
            db.index_details(&table())
                .unwrap()
                .iter()
                .any(|i| i.name == "amount_idx")
        );
        let required = Change::AddColumn {
            table: table(),
            definition: ColumnDefinition {
                name: "required".into(),
                data_type: "INTEGER".into(),
                not_null: true,
                default: None,
            },
        };
        let plan = db.plan(&[required]).unwrap();
        assert!(db.apply(&plan).is_err());
        assert!(
            !db.objects()
                .unwrap()
                .into_iter()
                .find(|o| o.name == table())
                .unwrap()
                .columns
                .iter()
                .any(|c| c.name == "required")
        );
    }
    #[test]
    fn unsafe_types_defaults_generated_properties_and_stale_schema_fail_closed() {
        let mut db = memory();
        db.conn
            .execute_batch(
                "CREATE TABLE items(id INTEGER, computed INTEGER GENERATED ALWAYS AS(id*2))",
            )
            .unwrap();
        for input in [
            "INTEGER); DROP TABLE items; --",
            "VARCHAR(3)",
            "DECIMAL(39,2)",
            "INTEGER[]",
        ] {
            assert!(scalar_type(input).is_err(), "{input}");
        }
        assert!(constant(&Value::Text("1.235".into()), "DECIMAL(5,2)").is_err());
        assert!(
            db.plan(&[Change::AlterColumn {
                table: table(),
                column: "computed".into(),
                data_type: Some("BIGINT".into()),
                not_null: None,
                default: None
            }])
            .is_err()
        );
        let plan = db
            .plan(&[Change::RenameColumn {
                table: table(),
                from: "id".into(),
                to: "renamed".into(),
            }])
            .unwrap();
        db.conn
            .execute_batch("ALTER TABLE items ADD COLUMN extra VARCHAR")
            .unwrap();
        assert!(db.apply(&plan).is_err());
        assert!(
            db.objects()
                .unwrap()
                .into_iter()
                .find(|o| o.name == table())
                .unwrap()
                .columns
                .iter()
                .any(|c| c.name == "id")
        );
    }
}
