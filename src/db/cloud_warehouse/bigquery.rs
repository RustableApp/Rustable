use super::*;
impl CloudWarehouseDriver {
    pub(super) fn bigquery_objects(&self) -> Result<Vec<Object>, String> {
        let settings = &self.config.settings;
        let mut objects = Vec::new();
        let mut next = None;
        let mut seen = std::collections::HashSet::new();
        loop {
            self.check()?;
            let mut parameters = vec![("maxResults", "1000".into())];
            if let Some(token) = next {
                parameters.push(("pageToken", token));
            }
            let response = self
                .request(
                    reqwest::Method::GET,
                    &[
                        "bigquery",
                        "v2",
                        "projects",
                        &settings.project,
                        "datasets",
                        &settings.database,
                        "tables",
                    ],
                    &parameters,
                    None,
                )
                .map_err(|e| e.message)?
                .value;
            if let Some(tables) = response["tables"].as_array() {
                for table in tables {
                    if objects.len() >= 5000 {
                        return Err(
                            "BigQuery catalog exceeds 5,000 tables; choose a smaller dataset"
                                .into(),
                        );
                    }
                    let name = table["tableReference"]["tableId"]
                        .as_str()
                        .ok_or("BigQuery returned a table without an ID")?;
                    if name.is_empty() || name.len() > 1024 || name.chars().any(char::is_control) {
                        return Err("BigQuery returned an invalid or oversized table ID".into());
                    }
                    objects.push(Object {
                        name: name.into(),
                        schema: Some(settings.database.clone()),
                        display_name: None,
                        foreign_keys: vec![],
                        metadata_error: None,
                        columns: vec![],
                        kind: if table["type"] == "VIEW" || table["type"] == "MATERIALIZED_VIEW" {
                            "view"
                        } else {
                            "table"
                        }
                        .into(),
                        ddl: String::new(),
                    });
                }
            }
            next = crate::backend_http::page_token(&response["nextPageToken"])?;
            if next.is_none() {
                break;
            }
            if !seen.insert(next.clone().unwrap()) || seen.len() > 100 {
                return Err("BigQuery catalog pagination did not advance".into());
            }
        }
        Ok(objects)
    }
    pub(super) fn bigquery_query(&mut self, sql: &str, safe: bool) -> Result<Grid, String> {
        let project = self.config.settings.project.clone();
        let location = self.config.settings.location.clone();
        let started = Instant::now();
        let mut body = json!({"query":sql,"useLegacySql":false,"timeoutMs":1000,"maxResults":1000,"location":location,"defaultDataset":{"projectId":project,"datasetId":self.config.settings.database},"requestId":token()?});
        if let Some(limit) = self.config.settings.maximum_bytes_billed {
            body["maximumBytesBilled"] = json!(limit.to_string());
        }
        let mut response = self
            .request(
                reqwest::Method::POST,
                &["bigquery", "v2", "projects", &project, "queries"],
                &[],
                Some(body),
            )
            .map_err(|error| {
                if error.ambiguous {
                    self.uncertain = true;
                }
                format!(
                    "{}. Check BigQuery job history before retrying.",
                    error.message
                )
            })?
            .value;
        let id = crate::backend_http::job_id(&response["jobReference"]["jobId"])
            .ok_or_else(|| {
                self.uncertain = true;
                "BigQuery returned an invalid job ID; inspect job history before retrying"
                    .to_string()
            })?
            .to_owned();
        let returned_location = response["jobReference"].get("location");
        let has_returned_location = returned_location.is_some();
        let location = match returned_location {
            None => location,
            Some(value) => crate::backend_http::job_id(value)
                .filter(|location| location.len() <= 128)
                .ok_or_else(|| {
                    self.uncertain = true;
                    "BigQuery returned an invalid job location; inspect job history before retrying"
                        .to_string()
                })?
                .to_owned(),
        };
        let mut grid = Grid::default();
        let mut bytes = 0;
        let mut seen = std::collections::HashSet::new();
        loop {
            if self.cancel.load(Ordering::Relaxed) || started.elapsed() > Duration::from_secs(300) {
                if !safe {
                    self.uncertain = true;
                }
                let stopped = self.request(
                    reqwest::Method::POST,
                    &[
                        "bigquery", "v2", "projects", &project, "jobs", &id, "cancel",
                    ],
                    &[("location", location.clone())],
                    Some(json!({})),
                );
                return match stopped {
                    Ok(_) => Err(format!(
                        "Cancellation requested for BigQuery job {id}; inspect final status before retrying writes"
                    )),
                    Err(error) => {
                        self.uncertain = true;
                        Err(format!(
                            "Could not cancel BigQuery job {id}: {}",
                            error.message
                        ))
                    }
                };
            }
            // errors[] also includes nonterminal warnings; never abandon a job because
            // of this field alone. Result schema is returned only on successful completion.
            if response["jobComplete"] == true {
                break;
            }
            wait(&self.cancel, Duration::from_millis(250));
            if self.cancel.load(Ordering::Relaxed) {
                continue;
            }
            response = self
                .request(
                    reqwest::Method::GET,
                    &["bigquery", "v2", "projects", &project, "queries", &id],
                    &[
                        ("location", location.clone()),
                        ("timeoutMs", "1000".into()),
                        ("maxResults", "1000".into()),
                    ],
                    None,
                )
                .map_err(|error| {
                    self.uncertain = true;
                    let stopped = self
                        .request(
                            reqwest::Method::POST,
                            &[
                                "bigquery", "v2", "projects", &project, "jobs", &id, "cancel",
                            ],
                            &[("location", location.clone())],
                            Some(json!({})),
                        )
                        .is_ok();
                    format!(
                        "{}. BigQuery job {id}: {}; inspect job history before retrying.",
                        error.message,
                        if stopped {
                            "cancellation requested"
                        } else {
                            "cancellation could not be confirmed"
                        }
                    )
                })?
                .value;
        }
        if response["errors"]
            .as_array()
            .is_some_and(|errors| !errors.is_empty())
            && response.get("schema").is_none()
            && response.get("numDmlAffectedRows").is_none()
        {
            // Only ambiguous diagnostic responses need this extra status exchange.
            let status = self
                .request(
                    reqwest::Method::GET,
                    &["bigquery", "v2", "projects", &project, "jobs", &id],
                    &[("location", location.clone())],
                    None,
                )
                .map_err(|error| error.message)?
                .value;
            if status["status"]
                .get("errorResult")
                .is_some_and(|value| !value.is_null())
            {
                return Err(format!(
                    "BigQuery job {id} failed; inspect job history for the server diagnostic"
                ));
            }
            if status["status"]["state"] != "DONE" {
                self.uncertain = true;
                let _ = self.request(
                    reqwest::Method::POST,
                    &[
                        "bigquery", "v2", "projects", &project, "jobs", &id, "cancel",
                    ],
                    &[("location", location.clone())],
                    Some(json!({})),
                );
                return Err(format!(
                    "BigQuery job {id} returned inconsistent completion status; cancellation requested"
                ));
            }
        }
        let mut note = format!("BigQuery job {id} · Location {location}");
        if let Some(bytes) = response["totalBytesProcessed"].as_str() {
            note.push_str(&format!(" · {bytes} bytes processed"));
        }
        if let Some(bytes) = response["totalBytesBilled"].as_str() {
            note.push_str(&format!(" · {bytes} bytes billed"));
        }
        if response["cacheHit"] == true {
            note.push_str(" · Cached result");
        }
        grid.execution_note = Some(note.chars().take(240).collect());
        let mut execution = WarehouseExecution::new(
            WarehouseContext::warehouse(&self.config.settings),
            id.clone(),
        );
        execution.returned_location = has_returned_location.then(|| location.clone());
        execution.bytes_processed = response["totalBytesProcessed"]
            .as_str()
            .and_then(|value| value.parse().ok());
        execution.bytes_billed = response["totalBytesBilled"]
            .as_str()
            .and_then(|value| value.parse().ok());
        execution.reused_result = response["cacheHit"].as_bool();
        grid.warehouse_execution = Some(Arc::new(execution));
        let fields = response["schema"]["fields"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        grid.columns = fields
            .iter()
            .map(|field| field["name"].as_str().unwrap_or("").into())
            .collect();
        grid.affected = response["numDmlAffectedRows"]
            .as_str()
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        loop {
            append_rows(&mut grid, &response, &fields, &mut bytes)?;
            let next = crate::backend_http::page_token(&response["pageToken"])?;
            if next.is_none() || grid.rows.len() >= QUERY_LIMIT || bytes >= BYTE_LIMIT {
                grid.truncated |= next.is_some();
                break;
            }
            let next = next.unwrap();
            if !seen.insert(next.clone()) || seen.len() > 100 {
                return Err("BigQuery result pagination did not advance".into());
            }
            self.check().map_err(|_| {
                format!("Stopped loading results; BigQuery job {id} completed successfully")
            })?;
            response = self
                .request(
                    reqwest::Method::GET,
                    &["bigquery", "v2", "projects", &project, "queries", &id],
                    &[
                        ("location", location.clone()),
                        ("pageToken", next),
                        ("maxResults", "1000".into()),
                    ],
                    None,
                )
                .map_err(|error| {
                    format!(
                        "{}. Job {id} completed; rerun is not required to recover its results.",
                        error.message
                    )
                })?
                .value;
        }
        Ok(grid)
    }
    pub(super) fn bigquery_browse(&mut self, request: &Browse) -> Result<TableData, String> {
        let cap = self.config.settings.maximum_bytes_billed
            .ok_or("Enable a billed-byte limit in this BigQuery connection before browsing tables. Browsing runs a query; LIMIT does not cap bytes scanned.")?;
        let index = self
            .objects
            .iter()
            .position(|object| object.name == request.table)
            .ok_or("Unknown BigQuery table")?;
        let known = self.objects[index]
            .columns
            .iter()
            .map(|column| column.name.clone())
            .collect::<Vec<_>>();
        let qualified = format!(
            "{}.{}.{}",
            self.config.settings.project, self.config.settings.database, request.table
        );
        if qualified.contains(['`', '\\']) || qualified.chars().any(char::is_control) {
            return Err("Table name cannot be represented safely in a BigQuery query".into());
        }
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
            super::super::filters::predicate(&filters, &known, crate::sql::Dialect::BigQuery)?;
        let mut sql = format!("SELECT * FROM `{qualified}`");
        if !predicate.is_empty() {
            sql.push_str(&format!(" WHERE {predicate}"));
        }
        if let Some((column, descending)) = &request.sort {
            if !known.contains(column) || column.contains(['`', '\\']) {
                return Err("Refresh the table before sorting this column".into());
            }
            sql.push_str(&format!(
                " ORDER BY `{column}` {}",
                if *descending { "DESC" } else { "ASC" }
            ));
        }
        sql.push_str(&format!(
            " LIMIT {} OFFSET {}",
            request.page_size() + 1,
            request.offset
        ));
        // Query schema and values describe the same result. Two independent REST
        // table reads cannot protect against a same-width concurrent schema change.
        let mut grid = self.run(&sql, true)?;
        grid.truncated |= grid.rows.len() > request.page_size();
        grid.rows.truncate(request.page_size());
        grid.set_browse_total(request.offset, None);
        let columns = grid
            .columns
            .iter()
            .map(|name| column(name.clone(), String::new()))
            .collect::<Vec<_>>();
        self.objects[index].columns = columns.clone();
        grid.execution_note = Some(
            format!(
                "{} · Browse billing cap {cap} bytes",
                grid.execution_note.as_deref().unwrap_or("BigQuery query")
            )
            .chars()
            .take(240)
            .collect(),
        );
        Ok(table_data(sql, grid, columns))
    }
}
fn append_rows(
    grid: &mut Grid,
    response: &Json,
    fields: &[Json],
    bytes: &mut usize,
) -> Result<(), String> {
    if let Some(rows) = response["rows"].as_array() {
        for row in rows {
            if grid.rows.len() >= QUERY_LIMIT {
                grid.truncated = true;
                break;
            }
            let values = row["f"]
                .as_array()
                .ok_or("BigQuery returned an invalid row")?;
            if values.len() != fields.len() {
                return Err("BigQuery schema changed; refresh the catalog and table".into());
            }
            let mut cells = Vec::with_capacity(fields.len());
            for (value, field) in values.iter().zip(fields) {
                let value = decode_value(&value["v"], field)?;
                let cell = if value.is_null() {
                    Value::Null
                } else if let Some(value) = value.as_str() {
                    *bytes += value.len();
                    Value::Text(value.into())
                } else {
                    let value = value.to_string();
                    *bytes += value.len();
                    Value::Text(value)
                };
                cells.push(cell);
            }
            if *bytes > BYTE_LIMIT {
                grid.truncated = true;
                break;
            }
            grid.rows.push(cells);
        }
    }
    Ok(())
}
fn decode_value(value: &Json, field: &Json) -> Result<Json, String> {
    if value.is_null() {
        return Ok(Json::Null);
    }
    if field["mode"] == "REPEATED" {
        let mut scalar = field.clone();
        scalar["mode"] = json!("NULLABLE");
        let items = value
            .as_array()
            .ok_or("BigQuery repeated field is not an array")?;
        return items
            .iter()
            .map(|item| {
                decode_value(
                    item.get("v")
                        .ok_or("BigQuery repeated field has no value")?,
                    &scalar,
                )
            })
            .collect::<Result<Vec<_>, _>>()
            .map(Json::Array);
    }
    if field["type"] == "RECORD" || field["type"] == "STRUCT" {
        let fields = field["fields"]
            .as_array()
            .ok_or("BigQuery record schema is missing fields")?;
        let values = value["f"]
            .as_array()
            .ok_or("BigQuery record is missing values")?;
        if fields.len() != values.len() {
            return Err("BigQuery nested record shape changed".into());
        }
        let mut record = serde_json::Map::new();
        for (field, value) in fields.iter().zip(values) {
            let name = field["name"]
                .as_str()
                .ok_or("BigQuery record field has no name")?;
            if record
                .insert(
                    name.into(),
                    decode_value(
                        value.get("v").ok_or("BigQuery record field has no value")?,
                        field,
                    )?,
                )
                .is_some()
            {
                return Err("BigQuery record contains duplicate field names".into());
            }
        }
        return Ok(Json::Object(record));
    }
    Ok(value.clone())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn malformed_nested_results_fail_instead_of_silently_dropping_values() {
        let schema = json!({"type":"RECORD","fields":[{"name":"a","type":"STRING"},{"name":"b","type":"STRING"}]});
        assert!(decode_value(&json!({"f":[{"v":"one"}]}), &schema).is_err());
        assert!(
            decode_value(
                &json!({"f":[{"v":"one"},{"v":"two"},{"v":"extra"}]}),
                &schema
            )
            .is_err()
        );
        assert!(
            decode_value(
                &json!("not-array"),
                &json!({"type":"STRING","mode":"REPEATED"})
            )
            .is_err()
        );
    }
    #[test]
    fn nested_values_keep_names_exact_numbers_and_null() {
        let field = json!({"name":"record","type":"RECORD","fields":[{"name":"amount","type":"NUMERIC"},{"name":"tags","type":"STRING","mode":"REPEATED"}]});
        let value = json!({"f":[{"v":"12345678901234567890.123"},{"v":[{"v":"one"},{"v":"two"}]}]});
        assert_eq!(
            decode_value(&value, &field).unwrap(),
            json!({"amount":"12345678901234567890.123","tags":["one","two"]})
        );
    }
}
