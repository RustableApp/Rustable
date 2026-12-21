use super::*;
impl CloudWarehouseDriver {
    pub(super) fn snowflake_query(&mut self, sql: &str, safe: bool) -> Result<Grid, String> {
        let settings = &self.config.settings;
        let started = Instant::now();
        let mut body = json!({"statement":sql,"timeout":120,"database":settings.database,"schema":settings.schema,"warehouse":settings.warehouse,"role":settings.role,"parameters":{"MULTI_STATEMENT_COUNT":"1","DATE_OUTPUT_FORMAT":"YYYY-MM-DD","TIME_OUTPUT_FORMAT":"HH24:MI:SS.FF9","TIMESTAMP_NTZ_OUTPUT_FORMAT":"YYYY-MM-DD HH24:MI:SS.FF9","TIMESTAMP_LTZ_OUTPUT_FORMAT":"YYYY-MM-DD HH24:MI:SS.FF9 TZH:TZM","TIMESTAMP_TZ_OUTPUT_FORMAT":"YYYY-MM-DD HH24:MI:SS.FF9 TZH:TZM"}});
        if self.config.settings.role.is_empty() {
            body.as_object_mut().unwrap().remove("role");
        }
        // A request ID is supplied but an uncertain submission is never replayed.
        let id = token()?;
        let request_id = format!(
            "{}-{}-{}-{}-{}",
            &id[..8],
            &id[8..12],
            &id[12..16],
            &id[16..20],
            &id[20..]
        );
        let mut response = self
            .request(
                reqwest::Method::POST,
                &["api", "v2", "statements"],
                &[("requestId", request_id), ("async", "true".into())],
                Some(body),
            )
            .map_err(|error| {
                if error.ambiguous {
                    self.uncertain = true;
                }
                format!(
                    "{}. Inspect Snowflake query history before retrying.",
                    error.message
                )
            })?;
        let handle = crate::backend_http::job_id(&response.value["statementHandle"])
            .ok_or_else(|| {
                self.uncertain = true;
                "Snowflake returned an invalid statement handle; inspect query history before retrying"
                    .to_string()
            })?
            .to_owned();
        let mut polls = 0;
        while matches!(response.status, 202 | 408) {
            if self.cancel.load(Ordering::Relaxed) || started.elapsed() > Duration::from_secs(300) {
                if !safe {
                    self.uncertain = true;
                }
                return match self.request(
                    reqwest::Method::POST,
                    &["api", "v2", "statements", &handle, "cancel"],
                    &[],
                    Some(json!({})),
                ) {
                    Ok(_) => Err(format!(
                        "Cancellation requested for Snowflake statement {handle}; inspect final status before retrying writes"
                    )),
                    Err(error) => {
                        self.uncertain = true;
                        Err(format!(
                            "Could not cancel Snowflake statement {handle}: {}",
                            error.message
                        ))
                    }
                };
            }
            // Async submission returns ownership promptly. Fetch the first result
            // immediately; only repeated running responses require backoff.
            if polls > 0 {
                wait(
                    &self.cancel,
                    Duration::from_millis((250 + polls * 250).min(2000)),
                );
            }
            polls += 1;
            if self.cancel.load(Ordering::Relaxed) {
                continue;
            }
            response=self.request(reqwest::Method::GET,&["api","v2","statements",&handle],&[],None).map_err(|error|{
                self.uncertain=true;
                let stopped=self.request(reqwest::Method::POST,&["api","v2","statements",&handle,"cancel"],&[],Some(json!({}))).is_ok();
                format!("{}. Snowflake statement {handle}: {}; inspect query history before retrying.",error.message,if stopped {"cancellation requested"}else{"cancellation could not be confirmed"})
            })?;
        }
        let metadata = &response.value["resultSetMetaData"];
        let row_type = metadata["rowType"]
            .as_array()
            .ok_or("Snowflake results are missing column metadata")?;
        let mut grid = Grid {
            columns: row_type
                .iter()
                .map(|column| column["name"].as_str().unwrap_or("").into())
                .collect(),
            ..Default::default()
        };
        grid.execution_note = Some(
            format!(
                "Snowflake statement {handle} · Warehouse {}",
                self.config.settings.warehouse
            )
            .chars()
            .take(240)
            .collect(),
        );
        grid.warehouse_execution = Some(Arc::new(WarehouseExecution::new(
            WarehouseContext::warehouse(&self.config.settings),
            handle.clone(),
        )));
        let partitions = metadata["partitionInfo"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        if partitions.len() > 100_000 {
            return Err(
                "Snowflake returned excessive result partition metadata; narrow the query".into(),
            );
        }
        let mut bytes = 0;
        append_rows(&mut grid, &response.value, &mut bytes)?;
        // Empty partitions must not create an unbounded sequence of network waits.
        grid.truncated |= partitions.len() > 100;
        for (number, partition) in partitions.iter().take(100).enumerate().skip(1) {
            if grid.rows.len() >= QUERY_LIMIT
                || bytes >= BYTE_LIMIT
                || partition["uncompressedSize"]
                    .as_u64()
                    .is_some_and(|n| n > BYTE_LIMIT as u64)
            {
                grid.truncated = true;
                break;
            }
            self.check().map_err(|_| {
                format!("Stopped loading results; Snowflake statement {handle} completed")
            })?;
            let response=self.request(reqwest::Method::GET,&["api","v2","statements",&handle],&[("partition",number.to_string())],None).map_err(|error|format!("{}. Statement {handle} completed; rerun is not required to retrieve results.",error.message))?;
            append_rows(&mut grid, &response.value, &mut bytes)?;
        }
        let total = metadata["numRows"].as_u64();
        grid.truncated |= total.is_some_and(|n| n > grid.rows.len() as u64);
        Ok(grid)
    }
    pub(super) fn snowflake_objects(&mut self) -> Result<Vec<Object>, String> {
        let sql = format!(
            "SELECT TABLE_NAME, TABLE_TYPE FROM {}.INFORMATION_SCHEMA.TABLES WHERE TABLE_SCHEMA = {} ORDER BY TABLE_NAME LIMIT 5001",
            quote(&self.config.settings.database),
            literal(&self.config.settings.schema)
        );
        let grid = self.run(&sql, true)?;
        if grid.truncated || grid.rows.len() > 5000 {
            return Err("Snowflake catalog exceeds 5,000 objects; choose a smaller schema".into());
        }
        grid.rows
            .iter()
            .map(|row| {
                let name = match row.first() {
                    Some(Value::Text(name)) => name.clone(),
                    _ => return Err("Snowflake returned an invalid table name".into()),
                };
                let view = matches!(row.get(1),Some(Value::Text(kind))if kind.contains("VIEW"));
                Ok(Object {
                    name,
                    schema: Some(self.config.settings.schema.clone()),
                    display_name: None,
                    foreign_keys: vec![],
                    metadata_error: None,
                    columns: vec![],
                    kind: if view { "view" } else { "table" }.into(),
                    ddl: String::new(),
                })
            })
            .collect()
    }
    pub(super) fn snowflake_browse(&mut self, request: &Browse) -> Result<TableData, String> {
        let known = self
            .objects
            .iter()
            .find(|object| object.name == request.table)
            .ok_or("Unknown Snowflake table")?
            .columns
            .iter()
            .map(|column| column.name.clone())
            .collect::<Vec<_>>();
        let mut filters = request.filters.clone();
        if !request.filter.is_empty() {
            filters.push(super::super::filters::Filter {
                enabled: true,
                column: request
                    .filter_column
                    .clone()
                    .ok_or("Choose a column before searching this table")?,
                operator: "Contains".into(),
                value: request.filter.clone(),
            });
        }
        let predicate =
            super::super::filters::predicate(&filters, &known, crate::sql::Dialect::Snowflake)?;
        let mut sql = format!(
            "SELECT * FROM {}.{}.{}",
            quote(&self.config.settings.database),
            quote(&self.config.settings.schema),
            quote(&request.table)
        );
        if !predicate.is_empty() {
            sql.push_str(&format!(" WHERE {predicate}"));
        }
        if let Some((name, descending)) = &request.sort {
            if !known.contains(name) {
                return Err("Refresh the table before sorting by this column".into());
            }
            sql.push_str(&format!(
                " ORDER BY {} {}",
                quote(name),
                if *descending { "DESC" } else { "ASC" }
            ));
        }
        sql.push_str(&format!(
            " LIMIT {} OFFSET {}",
            request.page_size() + 1,
            request.offset
        ));
        let mut grid = self.run(&sql, true)?;
        let columns = grid
            .columns
            .iter()
            .map(|name| column(name.clone(), String::new()))
            .collect::<Vec<_>>();
        if let Some(object) = self
            .objects
            .iter_mut()
            .find(|object| object.name == request.table)
        {
            object.columns = columns.clone();
        }
        grid.truncated |= grid.rows.len() > request.page_size();
        grid.rows.truncate(request.page_size());
        grid.set_browse_total(request.offset, None);
        Ok(table_data(sql, grid, columns))
    }
}
fn append_rows(grid: &mut Grid, response: &Json, bytes: &mut usize) -> Result<(), String> {
    let rows = response["data"]
        .as_array()
        .ok_or("Snowflake results are missing row data")?;
    for row in rows {
        if grid.rows.len() >= QUERY_LIMIT {
            grid.truncated = true;
            break;
        }
        let values = row.as_array().ok_or("Snowflake returned an invalid row")?;
        if values.len() != grid.columns.len() {
            return Err("Snowflake result column count changed".into());
        }
        let mut cells = Vec::with_capacity(values.len());
        for value in values {
            cells.push(if value.is_null() {
                Value::Null
            } else {
                let text = value
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| value.to_string());
                *bytes += text.len();
                Value::Text(text)
            });
        }
        if *bytes > BYTE_LIMIT {
            grid.truncated = true;
            break;
        }
        grid.rows.push(cells);
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_numeric_and_null_rows_are_retained() {
        let mut grid = Grid {
            columns: vec!["number".into(), "nullable".into()],
            ..Default::default()
        };
        append_rows(
            &mut grid,
            &json!({"data":[["12345678901234567890.123",null]]}),
            &mut 0,
        )
        .unwrap();
        assert_eq!(
            grid.rows[0],
            vec![Value::Text("12345678901234567890.123".into()), Value::Null]
        );
    }
}
