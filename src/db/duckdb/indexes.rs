//! On-demand ART/constraint index metadata and transactional reviewed index changes.
use super::*;
impl DuckDbDriver {
    pub(super) fn index_details(&mut self, name: &str) -> Result<Vec<Index>, String> {
        self.objects()?;
        let object = self
            .objects
            .iter()
            .find(|object| object.name == name)
            .cloned()
            .ok_or("Index details require an existing DuckDB table.")?;
        if object.kind == "view" {
            return Ok(Vec::new());
        }
        self.object_indexes(&object)
    }
    fn object_indexes(&self, object: &Object) -> Result<Vec<Index>, String> {
        let schema = object.schema.as_deref().ok_or("Missing table schema")?;
        let parameters = [
            Value::Text(schema.into()),
            Value::Text(object.display_name().into()),
        ];
        let grid = self.metadata("SELECT index_name,is_unique,sql FROM duckdb_indexes() WHERE database_name=current_database() AND schema_name=? AND table_name=? ORDER BY index_name LIMIT 4097",&parameters)?;
        if grid.truncated || grid.row_count() > 4096 {
            return Err("Index metadata exceeds 4,096 entries.".into());
        }
        let mut indexes = Vec::new();
        grid.visit_rows(&self.cancel, |_, row| {
            let (Some(Value::Text(name)), Some(unique), Some(Value::Text(ddl))) =
                (row.first(), row.get(1), row.get(2))
            else {
                return Err("Index definition is unavailable.".into());
            };
            let parsed =
                sqlparser::parser::Parser::parse_sql(&sqlparser::dialect::DuckDbDialect {}, ddl)
                    .map_err(|e| format!("Cannot read index definition: {e}"))?;
            let [sqlparser::ast::Statement::CreateIndex(index)] = parsed.as_slice() else {
                return Err("Index definition was not CREATE INDEX.".into());
            };
            indexes.push(Index {
                name: name.clone(),
                unique: matches!(display(unique).as_str(), "true" | "1"),
                origin: "c".into(),
                partial: false,
                columns: index
                    .columns
                    .iter()
                    .map(|column| {
                        if let sqlparser::ast::Expr::Identifier(name) = &column.column.expr
                            && column.operator_class.is_none()
                            && column.column.options == Default::default()
                            && column.column.with_fill.is_none()
                        {
                            name.value.clone()
                        } else {
                            column.to_string()
                        }
                    })
                    .collect(),
                ddl: ddl.clone(),
            });
            Ok(true)
        })?;
        let constraints=self.metadata("SELECT constraint_name,constraint_type,constraint_text,unnest(constraint_column_names) FROM duckdb_constraints() WHERE database_name=current_database() AND schema_name=? AND table_name=? AND constraint_type IN ('PRIMARY KEY','UNIQUE','FOREIGN KEY') ORDER BY constraint_index LIMIT 16385",&parameters)?;
        if constraints.truncated || constraints.row_count() > 16384 {
            return Err("Constraint index metadata exceeds 16,384 columns.".into());
        }
        constraints.visit_rows(&self.cancel, |_, row| {
            let text = |index: usize| row.get(index).map(display).unwrap_or_default();
            let name = text(0);
            let kind = text(1);
            let origin = match kind.as_str() {
                "PRIMARY KEY" => "pk",
                "UNIQUE" => "u",
                _ => "fk",
            };
            if indexes
                .last()
                .is_none_or(|index| index.name != name || index.origin != origin)
            {
                indexes.push(Index {
                    name,
                    unique: origin != "fk",
                    origin: origin.into(),
                    partial: false,
                    columns: vec![],
                    ddl: text(2),
                });
            }
            indexes.last_mut().unwrap().columns.push(text(3));
            Ok(true)
        })?;
        if indexes.iter().fold(0usize, |n, i| {
            n.saturating_add(
                i.ddl.len() + i.name.len() + i.columns.iter().map(String::len).sum::<usize>(),
            )
        }) > BYTE_LIMIT
        {
            return Err("Index and constraint definitions exceed 16 MiB.".into());
        }
        Ok(indexes)
    }
    pub(super) fn plan_indexes(&mut self, changes: &[Change]) -> Result<ChangePlan, String> {
        self.editable_idle()?;
        if changes.len() > 4096
            || changes.iter().any(|change| {
                !matches!(
                    change,
                    Change::CreateIndex { .. } | Change::DropIndex { .. }
                )
            })
        {
            return Err("Review index changes separately from row or column changes, at most 4,096 at once.".into());
        }
        self.objects()?;
        let mut plan = ChangePlan::default();
        let mut seen = std::collections::HashSet::new();
        // Retain only one table's bounded metadata; consecutive drops reuse it.
        let mut inspected: Option<(String, Vec<Index>)> = None;
        for change in changes {
            let object = self
                .objects
                .iter()
                .find(|object| object.name == change.table() && object.kind == "table")
                .cloned()
                .ok_or("Index destination is no longer a table.")?;
            if let Some(error) = &object.metadata_error {
                return Err(error.clone());
            }
            let schema = object.schema.as_deref().ok_or("Missing table schema")?;
            if !plan.schemas.iter().any(|(name, _)| name == &object.name) {
                plan.schemas.push((object.name.clone(), object.ddl.clone()));
            }
            let (sql, check_sql, parameters, name) = match change {
                Change::CreateIndex {
                    name,
                    columns,
                    unique,
                    ..
                } => {
                    identifier(name)?;
                    if columns.is_empty() || columns.len() > 64 {
                        return Err("Choose between 1 and 64 index columns.".into());
                    }
                    let mut names = std::collections::HashSet::new();
                    for (name, descending) in columns {
                        if *descending {
                            return Err("DuckDB ART indexes do not support a meaningful descending sort order; clear Descending.".into());
                        }
                        if !names.insert(name)
                            || !object
                                .columns
                                .iter()
                                .any(|column| column.name == *name && !column.generated)
                        {
                            return Err(
                                "Index contains a duplicate, missing or generated column.".into()
                            );
                        }
                    }
                    // DuckDB derives the index schema from the qualified table target.
                    let sql = format!(
                        "CREATE {}INDEX {} ON {} ({})",
                        if *unique { "UNIQUE " } else { "" },
                        quote(name),
                        object.name,
                        columns
                            .iter()
                            .map(|(name, _)| quote(name))
                            .collect::<Vec<_>>()
                            .join(", ")
                    );
                    (sql,"SELECT CASE WHEN count(*)=0 THEN 1 ELSE 0 END FROM duckdb_indexes() WHERE database_name=current_database() AND schema_name=? AND lower(index_name)=lower(?)".to_owned(),vec![Value::Text(schema.into()),Value::Text(name.clone())],name)
                }
                Change::DropIndex { name, .. } => {
                    identifier(name)?;
                    if inspected
                        .as_ref()
                        .is_none_or(|(table, _)| table != &object.name)
                    {
                        inspected = Some((object.name.clone(), self.object_indexes(&object)?));
                    }
                    let existing=inspected.as_ref().unwrap().1.iter().find(|index|index.name==*name && index.origin=="c").ok_or("Only an existing explicit index can be removed; constraints cannot be dropped as indexes.")?;
                    (format!("DROP INDEX {}.{}",quote(schema),quote(name)),"SELECT CASE WHEN count(*)=1 THEN 1 ELSE 0 END FROM duckdb_indexes() WHERE database_name=current_database() AND schema_name=? AND index_name=? AND table_name=? AND sql=?".to_owned(),vec![Value::Text(schema.into()),Value::Text(name.clone()),Value::Text(object.display_name().into()),Value::Text(existing.ddl.clone())],name)
                }
                _ => unreachable!(),
            };
            if !seen.insert((schema.to_ascii_lowercase(), name.to_ascii_lowercase())) {
                return Err("Review each index name once per batch.".into());
            }
            plan.preconditions.push(PlannedPrecondition {
                before_statement: plan.statements.len(),
                sql: check_sql,
                parameters,
            });
            plan.statements.push(PlannedStatement {
                sql: format!("{sql};"),
                parameters: vec![],
                expected_rows: None,
            });
            let bytes = plan.statements.iter().map(|s| s.sql.len()).sum::<usize>()
                + plan
                    .preconditions
                    .iter()
                    .map(|p| p.sql.len() + result_store::row_bytes(&p.parameters))
                    .sum::<usize>()
                + plan
                    .schemas
                    .iter()
                    .map(|(name, ddl)| name.len() + ddl.len())
                    .sum::<usize>();
            if bytes > BYTE_LIMIT {
                return Err("Index review exceeds 16 MiB.".into());
            }
        }
        Ok(plan)
    }
}
fn identifier(name: &str) -> Result<(), String> {
    if name.trim().is_empty() || name.len() > 1024 || name.contains('\0') {
        return Err("Index names must contain 1–1,024 bytes and no NUL.".into());
    }
    Ok(())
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
    fn create(name: &str, unique: bool) -> Change {
        Change::CreateIndex {
            table: "\"odd.schema\".\"items\"".into(),
            name: name.into(),
            columns: vec![("label".into(), false)],
            unique,
        }
    }
    fn setup(db: &mut DuckDbDriver) {
        db.conn.execute_batch("CREATE SCHEMA \"odd.schema\"; CREATE TABLE \"odd.schema\".parents(code INTEGER PRIMARY KEY); INSERT INTO \"odd.schema\".parents VALUES(10),(20); CREATE TABLE \"odd.schema\".items(id INTEGER PRIMARY KEY,label VARCHAR,code INTEGER UNIQUE,CHECK(code>0),FOREIGN KEY(code) REFERENCES \"odd.schema\".parents(code)); INSERT INTO \"odd.schema\".items VALUES(1,'one',10),(2,'two',20)").unwrap();
    }
    #[test]
    fn on_demand_details_and_reviewed_create_drop_preserve_constraint_indexes() {
        let mut db = memory();
        setup(&mut db);
        assert!(db.capabilities().index_edits && db.capabilities().table_details);
        let details = db.index_details("\"odd.schema\".\"items\"").unwrap();
        assert!(
            details
                .iter()
                .any(|i| i.origin == "pk" && i.columns == ["id"])
        );
        assert!(
            details
                .iter()
                .any(|i| i.origin == "u" && i.columns == ["code"])
        );
        assert!(
            details
                .iter()
                .any(|index| index.origin == "fk" && index.columns == ["code"])
        );
        let plan = db.plan(&[create("name\"idx", true)]).unwrap();
        assert_eq!(plan.preconditions.len(), 1);
        db.apply(&plan).unwrap();
        let details = db.index_details("\"odd.schema\".\"items\"").unwrap();
        let index = details.iter().find(|i| i.name == "name\"idx").unwrap();
        assert!(index.unique);
        assert_eq!(index.origin, "c");
        let drop = db
            .plan(&[Change::DropIndex {
                table: "\"odd.schema\".\"items\"".into(),
                name: index.name.clone(),
            }])
            .unwrap();
        db.apply(&drop).unwrap();
        assert!(
            !db.index_details("\"odd.schema\".\"items\"")
                .unwrap()
                .iter()
                .any(|i| i.name == "name\"idx")
        );
        let primary = details.iter().find(|i| i.origin == "pk").unwrap();
        assert!(
            db.plan(&[Change::DropIndex {
                table: "\"odd.schema\".\"items\"".into(),
                name: primary.name.clone()
            }])
            .is_err()
        );
        assert!(
            db.definition("\"odd.schema\".\"items\"")
                .unwrap()
                .contains("CHECK")
        );
    }
    #[test]
    fn stale_index_definition_and_unique_failure_rollback_entire_plan() {
        let mut db = memory();
        setup(&mut db);
        db.conn
            .execute_batch("CREATE INDEX old_idx ON \"odd.schema\".items(label)")
            .unwrap();
        let plan = db
            .plan(&[
                create("first_idx", false),
                Change::DropIndex {
                    table: "\"odd.schema\".\"items\"".into(),
                    name: "old_idx".into(),
                },
            ])
            .unwrap();
        db.conn.execute_batch("DROP INDEX \"odd.schema\".old_idx; CREATE INDEX old_idx ON \"odd.schema\".items(code)").unwrap();
        assert!(db.apply(&plan).unwrap_err().contains("metadata changed"));
        let indexes = db.index_details("\"odd.schema\".\"items\"").unwrap();
        assert!(!indexes.iter().any(|i| i.name == "first_idx"));
        assert!(
            indexes
                .iter()
                .find(|i| i.name == "old_idx")
                .unwrap()
                .columns
                .iter()
                .any(|c| c.contains("code"))
        );
        db.conn
            .execute_batch("UPDATE \"odd.schema\".items SET label='duplicate'")
            .unwrap();
        let plan = db
            .plan(&[create("good_idx", false), create("unique_idx", true)])
            .unwrap();
        assert!(db.apply(&plan).is_err());
        let indexes = db.index_details("\"odd.schema\".\"items\"").unwrap();
        assert!(
            !indexes
                .iter()
                .any(|i| i.name == "good_idx" || i.name == "unique_idx")
        );
        assert!(
            db.conn
                .query_row("SELECT 1", [], |r| r.get::<_, i64>(0))
                .is_ok()
        );
    }
    #[test]
    fn metadata_is_strictly_bounded_without_changing_user_result_spooling() {
        let mut db = memory();
        let sql = "SELECT repeat('x', 1048576) AS text FROM range(20)";
        assert!(
            db.metadata(sql, &[])
                .unwrap_err()
                .contains("metadata exceeds 16 MiB")
        );
        let grid = db.run(sql, false, BYTE_LIMIT).unwrap();
        assert_eq!(grid.row_count(), 20);
        assert!(grid.is_stored());
        let default = "x".repeat(512);
        let columns = (0..200)
            .map(|i| format!("c{i} VARCHAR DEFAULT '{default}'"))
            .collect::<Vec<_>>()
            .join(",");
        db.conn
            .execute_batch(&format!(
                "CREATE TABLE wide({columns}); CREATE VIEW wide_view AS SELECT c0 FROM wide"
            ))
            .unwrap();
        db.conn.execute_batch("CREATE TABLE ordinals(first INTEGER,second INTEGER); ALTER TABLE ordinals DROP COLUMN first").unwrap();
        let objects = db.objects().unwrap();
        assert!(
            objects
                .iter()
                .find(|o| o.display_name() == "ordinals")
                .unwrap()
                .metadata_error
                .is_none()
        );
        let table = objects.iter().find(|o| o.display_name() == "wide").unwrap();
        assert_eq!(table.columns.len(), 200);
        assert!(table.metadata_error.is_none());
        assert!(table.ddl.contains("c199"));
        assert!(
            objects
                .iter()
                .find(|o| o.display_name() == "wide_view")
                .unwrap()
                .ddl
                .contains("CREATE VIEW")
        );
        assert!(
            db.index_details("\"main\".\"wide_view\"")
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn unsafe_drafts_mixed_batches_and_cancellation_are_rejected() {
        let mut db = memory();
        setup(&mut db);
        let mut change = create("idx", false);
        if let Change::CreateIndex { columns, .. } = &mut change {
            columns[0].1 = true;
        }
        assert!(db.plan(&[change]).unwrap_err().contains("descending"));
        assert!(
            db.plan(&[
                create("idx", false),
                Change::InsertRow {
                    id: 1,
                    table: "\"odd.schema\".\"items\"".into(),
                    fields: vec![]
                }
            ])
            .is_err()
        );
        let plan = db.plan(&[create("idx", false)]).unwrap();
        db.cancel.store(true, Ordering::Release);
        assert!(db.apply(&plan).is_err());
        db.cancel.store(false, Ordering::Release);
        assert!(
            !db.index_details("\"odd.schema\".\"items\"")
                .unwrap()
                .iter()
                .any(|i| i.name == "idx")
        );
        db.read_only = true;
        assert!(!db.capabilities().index_edits);
        assert!(db.plan(&[create("idx", false)]).is_err());
    }
}
