//! On-demand catalog details: both result sets share one TDS batch exchange.
use super::*;

impl SqlServerDriver {
    pub(super) fn load_details(
        &mut self,
        table: &str,
    ) -> Result<(Vec<Index>, Vec<Object>), String> {
        if !self.objects.iter().any(|object| object.name == table) {
            return Err("Refresh the catalog before opening SQL Server table details".into());
        }
        let literal = format!("N'{}'", table.replace('\'', "''"));
        let sql = format!(
            "DECLARE @object_id int = OBJECT_ID({literal});
             IF @object_id IS NULL THROW 50000, 'The table no longer exists or is not visible. Refresh the catalog.', 1;
             SELECT TOP (5001) i.index_id, i.name, CONVERT(int,i.is_unique),
               CONVERT(int,i.is_primary_key), CONVERT(int,i.is_unique_constraint),
               CONVERT(int,i.has_filter), i.filter_definition, i.type_desc,
               CONVERT(int,i.is_disabled), c.name, CONVERT(int,ic.is_descending_key),
               CONVERT(int,ic.is_included_column), ic.key_ordinal
             FROM sys.indexes i
             LEFT JOIN sys.index_columns ic ON ic.object_id=i.object_id AND ic.index_id=i.index_id
             LEFT JOIN sys.columns c ON c.object_id=ic.object_id AND c.column_id=ic.column_id
             WHERE i.object_id=@object_id AND i.index_id>0 AND i.is_hypothetical=0
             ORDER BY i.index_id, ic.is_included_column, ic.key_ordinal, ic.index_column_id;
             SELECT TOP (5001) s.name, t.name, m.definition, CONVERT(int,t.is_disabled)
             FROM sys.triggers t JOIN sys.objects o ON o.object_id=t.object_id
             JOIN sys.schemas s ON s.schema_id=o.schema_id
             LEFT JOIN sys.sql_modules m ON m.object_id=t.object_id
             WHERE t.parent_id=@object_id ORDER BY s.name,t.name;"
        );
        let grids = self.run(&sql)?;
        parse_details(grids)
    }
}

fn parse_details(grids: Vec<Grid>) -> Result<(Vec<Index>, Vec<Object>), String> {
    if grids.len() != 2 || grids.iter().any(|g| g.truncated) {
        return Err(
            "SQL Server table details were incomplete or exceeded the result limit.".into(),
        );
    }
    let mut indexes: Vec<Index> = Vec::new();
    let mut last_id = None;
    for row in &grids[0].rows {
        if row.len() != 13 {
            return Err("SQL Server returned incomplete index metadata".into());
        }
        let yes = |n| matches!(row[n], Value::Integer(1));
        let id = value_text(&row[0]);
        if last_id.as_ref() != Some(&id) {
            last_id = Some(id);
            let mut description = format!(
                "-- Catalog description (not a recreation script)\n-- Type: {}\n-- State: {}\n",
                value_text(&row[7]),
                if yes(8) { "Disabled" } else { "Enabled" }
            );
            if yes(5) {
                description.push_str(&format!(
                    "-- Filter: {}\n",
                    if matches!(row[6], Value::Null) {
                        "Unavailable; VIEW DEFINITION permission may be required".into()
                    } else {
                        value_text(&row[6]).replace('\n', "\n-- ").replace('\r', "")
                    }
                ));
            }
            indexes.push(Index {
                name: value_text(&row[1]),
                unique: yes(2),
                origin: if yes(3) {
                    "pk"
                } else if yes(4) {
                    "u"
                } else {
                    "c"
                }
                .into(),
                partial: yes(5),
                columns: Vec::new(),
                ddl: description,
            });
        }
        if !matches!(row[9], Value::Null) {
            let name = value_text(&row[9]);
            let role = if yes(11) {
                "Included"
            } else if matches!(row[12], Value::Integer(0)) {
                "Stored"
            } else {
                "Key"
            };
            let direction = if role == "Key" {
                if yes(10) { " DESC" } else { " ASC" }
            } else {
                ""
            };
            let index = indexes.last_mut().unwrap();
            index.columns.push(format!(
                "{}{}{}",
                quote(&name),
                direction,
                if role == "Included" {
                    " (included)"
                } else {
                    ""
                }
            ));
            index.ddl.push_str(&format!(
                "-- {role}: {}{direction}\n",
                quote(&name).replace('\n', "\n-- ").replace('\r', "")
            ));
        }
    }
    let mut triggers = Vec::new();
    for row in &grids[1].rows {
        if row.len() != 4 {
            return Err("SQL Server returned incomplete trigger metadata".into());
        }
        let schema = value_text(&row[0]);
        let name = value_text(&row[1]);
        let unavailable = matches!(row[2], Value::Null);
        triggers.push(Object {
            name: format!("{}.{}", quote(&schema), quote(&name)),
            schema: Some(schema), display_name: Some(name), kind: "trigger".into(),
            ddl: if unavailable {
                "-- Definition unavailable: encrypted, non-SQL trigger, or VIEW DEFINITION permission required.".into()
            } else { format!("-- State: {}\n{}", if matches!(row[3], Value::Integer(1)) { "Disabled" } else { "Enabled" }, value_text(&row[2])) },
            foreign_keys: vec![],
            metadata_error: unavailable.then(|| "Trigger definition is not available for this connection.".into()),
            columns: vec![],
        });
    }
    Ok((indexes, triggers))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn incomplete_metadata_is_never_an_empty_inspector() {
        assert!(parse_details(vec![]).is_err());
        assert!(parse_details(vec![Grid::default()]).is_err());
        assert!(
            parse_details(vec![
                Grid {
                    truncated: true,
                    ..Default::default()
                },
                Grid::default()
            ])
            .is_err()
        );
        assert!(
            parse_details(vec![
                Grid {
                    rows: vec![vec![Value::Null]],
                    ..Default::default()
                },
                Grid::default()
            ])
            .is_err()
        );
    }

    #[test]
    fn inaccessible_trigger_definition_keeps_the_trigger_visible() {
        let (_, triggers) = parse_details(vec![
            Grid::default(),
            Grid {
                rows: vec![vec![
                    Value::Text("dbo".into()),
                    Value::Text("hidden]trigger".into()),
                    Value::Null,
                    Value::Integer(1),
                ]],
                ..Default::default()
            },
        ])
        .unwrap();
        assert_eq!(triggers[0].name, "[dbo].[hidden]]trigger]");
        assert!(triggers[0].metadata_error.is_some());
        assert!(triggers[0].ddl.contains("VIEW DEFINITION"));
    }
}
