//! D1-specific authoritative metadata and lossless table browsing.
use super::*;

impl ServiceSqlDriver {
    pub(super) fn d1_batch_read(&mut self, statements: &[String]) -> Result<Vec<Grid>, String> {
        if self.uncertain {
            return Err(
                "Reconnect before continuing; the previous request outcome is unknown.".into(),
            );
        }
        if self.cancel.load(Ordering::Acquire) {
            return Err("Request cancelled before sending.".into());
        }
        if statements.is_empty()
            || statements.len() > 128
            || statements
                .iter()
                .any(|s| s.len() > d1_values::STATEMENT_LIMIT)
        {
            return Err("D1 request exceeds the statement count or 100 KB statement limit.".into());
        }
        let body=json!({"batch":statements.iter().map(|sql|json!({"sql":sql,"params":[]})).collect::<Vec<_>>()}).to_string();
        if body.len() > BYTE_LIMIT {
            return Err("D1 request exceeds 16 MiB.".into());
        }
        let request = self
            .client
            .post(self.endpoint.clone())
            .bearer_auth(&self.config.secret)
            .header("Content-Type", "application/json")
            .body(body);
        let bytes = self.send_request(request, true, true)?;
        let response: Json =
            serde_json::from_slice(&bytes).map_err(|_| "D1 returned invalid JSON")?;
        if response["success"] != true {
            return Err(d1::http_error(200, &bytes, &self.config.secret));
        }
        let results = response["result"]
            .as_array()
            .ok_or("D1 returned no batch results")?;
        if results.len() != statements.len() {
            return Err("D1 returned an incomplete batch response.".into());
        }
        results
            .iter()
            .map(|result| {
                let wrapper = json!({"success":true,"result":[result]});
                decode::response(
                    Engine::CloudflareD1,
                    &serde_json::to_vec(&wrapper).map_err(|_| "Invalid D1 response")?,
                    true,
                )
                .map_err(|e| d1::redacted(&e, &self.config.secret, 2048))
            })
            .collect()
    }

    fn d1_metadata_queries(name: &str) -> Result<Vec<String>, String> {
        let quoted = d1_values::identifier(name)?;
        let literal = d1_values::literal(&Value::Text(name.into()))?;
        Ok(vec![
            format!("PRAGMA table_xinfo({quoted})"),
            format!(
                "SELECT type,name,sql FROM sqlite_schema WHERE tbl_name={literal} AND type IN ('table','view','index','trigger') ORDER BY type,name LIMIT 513"
            ),
        ])
    }

    pub(super) fn d1_browse(&mut self, request: &Browse) -> Result<TableData, String> {
        let started = std::time::Instant::now();
        let position = self
            .objects
            .iter()
            .position(|o| o.name == request.table)
            .ok_or("Table is absent from the catalog. Refresh the catalog before browsing.")?;
        if d1::reserved(&request.table) {
            return Err("Cloudflare internal tables cannot be browsed.".into());
        }
        let cached = self.objects[position].columns.clone();
        let mut statements = Self::d1_metadata_queries(&request.table)?;
        let cold = cached.is_empty();
        let (metadata, mut grid, sql) = if cold {
            let grids = self.d1_batch_read(&statements)?;
            let metadata = d1_metadata::decode(&request.table, &grids[0], &grids[1])?;
            let sql = table_query(request, &metadata.object.columns)?;
            statements.push(sql.clone());
            let mut grids = self.d1_batch_read(&statements)?;
            let current = d1_metadata::decode(&request.table, &grids[0], &grids[1])?;
            if current.object.columns.iter().map(|c| &c.name).ne(metadata
                .object
                .columns
                .iter()
                .map(|c| &c.name))
            {
                return Err(
                    "The D1 table's columns changed while loading. Refresh the table.".into(),
                );
            }
            (current, grids.remove(2), sql)
        } else {
            let sql = table_query(request, &cached)?;
            statements.push(sql.clone());
            let result = self.d1_batch_read(&statements);
            let mut grids = match result {
                Ok(grids) => grids,
                Err(error) => {
                    self.objects[position].columns.clear();
                    return Err(error);
                }
            };
            let metadata = d1_metadata::decode(&request.table, &grids[0], &grids[1])?;
            if metadata
                .object
                .columns
                .iter()
                .map(|c| &c.name)
                .ne(cached.iter().map(|c| &c.name))
            {
                self.objects[position].columns.clear();
                return Err("The D1 table's columns changed. Refresh the table to load its current structure.".into());
            }
            (metadata, grids.remove(2), sql)
        };
        let names = metadata
            .object
            .columns
            .iter()
            .map(|c| c.name.clone())
            .collect::<Vec<_>>();
        if grid.columns != names {
            return Err(
                "D1 result columns no longer match the reviewed table metadata. Refresh the table."
                    .into(),
            );
        }
        for row in &mut grid.rows {
            for value in row {
                let Value::Text(encoded) = value else {
                    return Err("D1 returned an invalid exact table value.".into());
                };
                *value = d1_values::decode(encoded)?;
            }
        }
        grid.truncated |= grid.rows.len() > request.page_size();
        grid.rows.truncate(request.page_size());
        grid.set_browse_total(request.offset, None);
        grid.elapsed = started.elapsed();
        let columns = metadata.object.columns.clone();
        self.objects[position] = metadata.object;
        Ok(TableData {
            sql,
            parameters: vec![],
            grid,
            columns,
            indexes: vec![],
            triggers: vec![],
            foreign_keys: vec![],
            details_loaded: false,
        })
    }
}

fn table_query(request: &Browse, columns: &[Column]) -> Result<String, String> {
    let names = columns.iter().map(|c| c.name.clone()).collect::<Vec<_>>();
    let mut conditions = request.filters.clone();
    if !request.filter.is_empty() {
        let column = request
            .filter_column
            .as_ref()
            .ok_or("Choose a column to search this D1 table.")?;
        conditions.push(filters::Filter {
            enabled: true,
            column: column.clone(),
            operator: "Contains".into(),
            value: request.filter.clone(),
        });
    }
    let predicate = filters::predicate(&conditions, &names, crate::sql::Dialect::Sqlite)?;
    let projection = names
        .iter()
        .map(|name| d1_values::projection(name))
        .collect::<Result<Vec<_>, _>>()?
        .join(",");
    let mut sql = format!(
        "SELECT {projection} FROM {}",
        d1_values::identifier(&request.table)?
    );
    if !predicate.is_empty() {
        sql.push_str(&format!(" WHERE {predicate}"));
    }
    if let Some((name, descending)) = &request.sort {
        if !names.contains(name) {
            return Err("Unknown D1 sort column. Refresh the table.".into());
        }
        sql.push_str(&format!(
            " ORDER BY {}.{} {}",
            d1_values::identifier(&request.table)?,
            d1_values::identifier(name)?,
            if *descending { "DESC" } else { "ASC" }
        ));
    }
    sql.push_str(&format!(
        " LIMIT {} OFFSET {}",
        request.page_size() + 1,
        request.offset
    ));
    if sql.len() > d1_values::STATEMENT_LIMIT {
        return Err(
            "D1 table query exceeds 100 KB. Reduce filters or the selected columns.".into(),
        );
    }
    Ok(sql)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_projection_sorts_native_values_instead_of_encoded_text_aliases() {
        let db = rusqlite::Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE items(id INTEGER);INSERT INTO items VALUES(10),(2)")
            .unwrap();
        let request = Browse {
            table: "items".into(),
            sort: Some(("id".into(), false)),
            ..Default::default()
        };
        let columns = vec![Column {
            name: "id".into(),
            data_type: "INTEGER".into(),
            not_null: false,
            default: String::new(),
            pk: false,
            generated: false,
        }];
        let sql = table_query(&request, &columns).unwrap();
        let mut statement = db.prepare(&sql).unwrap();
        let values = statement
            .query_map([], |row| row.get::<_, String>(0))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(values, ["i2", "i10"]);
    }
}
