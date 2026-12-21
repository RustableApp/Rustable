//! Product-specific PostgreSQL wire adapters. Do not use PostgreSQL's modern
//! pg_attribute/pg_index catalog assumptions for Redshift, CockroachDB or GP.
use super::*;
use crate::pg_compatible::{Config, Engine};
pub(crate) struct CompatibleDriver {
    pub(super) inner: PostgresDriver,
    engine: Engine,
    objects: Vec<Object>,
}
impl CompatibleDriver {
    pub(crate) fn open(config: Config, cancel: Arc<AtomicBool>) -> Result<Self, String> {
        let source = &config.connection;
        let tunnel = if let Some(ssh) = &source.ssh {
            let mut ssh = ssh.clone();
            ssh.remote_host = source.host.clone();
            ssh.remote_port = source.port;
            Some(crate::ssh_tunnel::Tunnel::start(&ssh, &cancel)?)
        } else {
            None
        };
        // Redshift does not implement PostgreSQL lock_timeout or
        // standard_conforming_strings. Avoid PostgreSQL-only startup options.
        let mut connection = ::postgres::Config::new();
        connection
            .host(&source.host)
            .port(tunnel.as_ref().map_or(source.port, |t| t.local_port()))
            .dbname(&source.database)
            .user(&source.user)
            .password(&source.password)
            .application_name("Rustable")
            .connect_timeout(Duration::from_secs(10))
            .keepalives_idle(Duration::from_secs(15))
            .keepalives_interval(Duration::from_secs(5))
            .keepalives_retries(3)
            .ssl_mode(source.tls.ssl_mode());
        if tunnel.is_some() {
            connection.hostaddr(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST));
        }
        let tls = if source.tls.enabled() {
            Some(MakeTlsConnector::new(
                source.tls.connector().map_err(|e| e.to_string())?,
            ))
        } else {
            None
        };
        let client = match &tls {
            Some(tls) => connection.connect(tls.clone()),
            None => connection.connect(NoTls),
        }
        .map_err(error)?;
        let inner = PostgresDriver {
            client,
            config: source.clone(),
            cancel,
            tls,
            tunnel,
            schemas: SchemaCatalog::default(),
            browse_catalog: vec![],
            edit_catalog: None,
            browse_hints: vec![],
            result_origins: Default::default(),
        };
        Ok(Self {
            inner,
            engine: config.engine,
            objects: vec![],
        })
    }
    fn query(
        &mut self,
        sql: &str,
        parameters: &[String],
        safe: bool,
        budget: usize,
    ) -> Result<Grid, String> {
        self.inner.check_tunnel()?;
        if self.inner.cancel.load(Ordering::Acquire) {
            return Err("Query cancelled before sending".into());
        }
        let recovery = matches!(
            first_word(sql).as_deref(),
            Some("COMMIT" | "END" | "ROLLBACK" | "ABORT")
        );
        let owned_read_only = safe && !recovery;
        if owned_read_only && self.inner.transaction_state() != TransactionState::Idle {
            return Err(format!(
                "Finish the current transaction before running {} Safe mode queries or browsing.",
                self.engine.label()
            ));
        }
        let watch = self.inner.watch();
        let started = Instant::now();
        let parameters = parameters
            .iter()
            .map(|p| (p as &(dyn ToSql + Sync), Type::TEXT));
        let response = if owned_read_only {
            if self.engine == Engine::Redshift {
                self.inner
                    .client
                    .query_text_bounded_read_only_without_string_setup(
                        sql,
                        parameters,
                        QUERY_LIMIT,
                        budget,
                    )
            } else {
                self.inner
                    .client
                    .query_text_bounded_read_only(sql, parameters, QUERY_LIMIT, budget)
            }
        } else {
            self.inner.client.query_text_bounded_with_prefix(
                sql,
                parameters,
                prefixes(self.engine, sql, safe),
                QUERY_LIMIT,
                budget,
            )
        };
        drop(watch);
        let (messages, truncated) = match response {
            Ok(response) => response,
            Err(e) => {
                // ErrorResponse may arrive before ReadyForQuery. Drain only
                // this exceptional path before publishing transaction status.
                if self.inner.client.transaction_status().is_none() {
                    let _ = self.inner.client.check_connection();
                }
                if owned_read_only && self.inner.client.batch_execute("ROLLBACK").is_err() {
                    return Err(format!(
                        "{}; read-only transaction cleanup failed. Reconnect before continuing.",
                        error(e)
                    ));
                }
                return Err(error(e));
            }
        };
        let mut grid = Grid {
            truncated,
            elapsed: started.elapsed(),
            query_source: Some(QuerySource::statement(sql)),
            ..Default::default()
        };
        let mut retained = 0usize;
        for message in messages {
            match message {
                ::postgres::SimpleQueryMessage::RowDescription(columns) => {
                    grid.columns = columns.iter().map(|c| c.name().into()).collect();
                    retained = header_bytes(&grid);
                    if grid.columns.len() > 4096 || retained > budget {
                        return Err("Result headers exceed the retained-result budget. Select fewer columns or statements.".into());
                    }
                }
                ::postgres::SimpleQueryMessage::Row(row) => {
                    // Preserve unknown product types (SUPER, GEOMETRY, enums)
                    // as server text. No pg_type catalog lookup can occur.
                    let values = row
                        .columns()
                        .iter()
                        .enumerate()
                        .map(|(i, column)| {
                            let value = row.try_get(i).map_err(error)?;
                            match (value, column.type_oid()) {
                                (None, _) => Ok(Value::Null),
                                (Some(v), 16) => {
                                    Ok(Value::Integer(i64::from(v == "t" || v == "true")))
                                }
                                (Some(v), 20 | 21 | 23) => Ok(v
                                    .parse::<i64>()
                                    .map(Value::Integer)
                                    .unwrap_or_else(|_| Value::Text(v.into()))),
                                (Some(v), _) => Ok(Value::Text(v.into())),
                            }
                        })
                        .collect::<Result<Vec<_>, String>>()?;
                    let bytes = super::super::result_store::row_bytes(&values);
                    if retained.saturating_add(bytes) > budget {
                        grid.truncated = true;
                        continue;
                    }
                    retained += bytes;
                    grid.rows.push(values);
                }
                ::postgres::SimpleQueryMessage::CommandComplete(n) => {
                    grid.affected = n.min(usize::MAX as u64) as usize
                }
                _ => {}
            }
        }
        Ok(grid)
    }
    fn load_catalog(&mut self) -> Result<Vec<Object>, String> {
        let selected = self.inner.schemas.selected.clone().unwrap_or_default();
        // Schemas and the selected schema's complete column shape share one
        // response, including empty schemas. Only portable information_schema
        // columns and text/int results are used; no attgenerated/attidentity.
        let sql = "SELECT CASE WHEN schema_name=current_schema() THEN 'current' ELSE 'schema' END AS entry, schema_name, '' AS table_name, '' AS table_type, '' AS column_name, '' AS data_type, '' AS is_nullable, '' AS column_default, 0 AS ordinal_position FROM information_schema.schemata WHERE schema_name NOT IN ('information_schema','pg_catalog') UNION ALL SELECT 'column',t.table_schema,t.table_name,t.table_type,coalesce(c.column_name,''),coalesce(c.data_type,''),coalesce(c.is_nullable,''),coalesce(c.column_default,''),coalesce(c.ordinal_position,0) FROM information_schema.tables t LEFT JOIN information_schema.columns c ON c.table_schema=t.table_schema AND c.table_name=t.table_name WHERE t.table_schema=coalesce(nullif($1,''),current_schema()) ORDER BY 1,2,3,9 LIMIT 5001";
        let grid = self.query(sql, std::slice::from_ref(&selected), true, BYTE_LIMIT)?;
        if grid.truncated {
            return Err("Catalog exceeds 5,000 entries. Choose a smaller schema scope.".into());
        }
        let mut names = Vec::new();
        let mut current = None;
        let mut objects: Vec<Object> = vec![];
        for row in grid.rows {
            if row.len() != 9 {
                return Err("Incomplete compatible database catalog metadata".into());
            }
            let field = |i: usize| match &row[i] {
                Value::Text(s) => s.clone(),
                Value::Integer(n) => n.to_string(),
                _ => String::new(),
            };
            let entry = field(0);
            let schema = field(1);
            if entry != "column" {
                if entry == "current" {
                    current = Some(schema.clone());
                }
                names.push(schema);
                continue;
            }
            let display = field(2);
            let name = format!("{}.{}", quote(&schema), quote(&display));
            if objects.last().is_none_or(|o| o.name != name) {
                objects.push(Object {
                    schema: Some(schema),
                    display_name: Some(display),
                    name,
                    kind: if field(3).contains("VIEW") {
                        "view"
                    } else {
                        "table"
                    }
                    .into(),
                    ddl: String::new(),
                    foreign_keys: vec![],
                    metadata_error: None,
                    columns: vec![],
                });
            }
            let name = field(4);
            if !name.is_empty() {
                objects.last_mut().unwrap().columns.push(Column {
                    name,
                    data_type: field(5),
                    not_null: field(6) == "NO",
                    default: field(7),
                    pk: false,
                    generated: true,
                });
            }
        }
        names.sort();
        names.dedup();
        self.inner.schemas = SchemaCatalog {
            selected: if selected.is_empty() {
                current.or_else(|| names.first().cloned())
            } else {
                Some(selected)
            },
            names,
        };
        self.objects = objects.clone();
        Ok(objects)
    }
}
fn header_bytes(grid: &Grid) -> usize {
    grid.columns
        .iter()
        .fold(std::mem::size_of::<Grid>(), |size, name| {
            size.saturating_add(std::mem::size_of::<String>())
                .saturating_add(name.len())
        })
}

pub(super) fn prefixes(engine: Engine, sql: &str, safe: bool) -> &'static [&'static str] {
    if matches!(
        first_word(sql).as_deref(),
        Some("COMMIT" | "END" | "ROLLBACK" | "ABORT")
    ) {
        return &[];
    }
    match (engine, safe) {
        // Match each product's owned transaction setup. Redshift does not
        // implement PostgreSQL's standard_conforming_strings setting.
        (Engine::Redshift, true) => &["BEGIN READ ONLY"],
        (Engine::Redshift, false) => &[],
        (_, true) => &[
            "BEGIN READ ONLY",
            "SET LOCAL standard_conforming_strings=on",
        ],
        (_, false) => &["SET LOCAL standard_conforming_strings=on"],
    }
}
impl Driver for CompatibleDriver {
    fn engine_name(&self) -> &'static str {
        self.engine.label()
    }
    fn sql_dialect(&self) -> crate::sql::Dialect {
        if self.engine == Engine::Redshift {
            crate::sql::Dialect::Redshift
        } else {
            crate::sql::Dialect::Postgres
        }
    }
    fn set_cancellation(&mut self, cancel: Arc<AtomicBool>) {
        self.inner.cancel = cancel;
    }
    fn transaction_state(&mut self) -> TransactionState {
        self.inner.transaction_state()
    }
    fn ensure_connected(&mut self) -> Result<(), String> {
        let lost = self
            .inner
            .tunnel
            .as_mut()
            .is_some_and(|t| t.check_alive().is_err());
        if !self.inner.client.is_closed() && !lost {
            return Ok(());
        }
        let mut replacement = Self::open(
            Config {
                engine: self.engine,
                connection: self.inner.config.clone(),
            },
            self.inner.cancel.clone(),
        )?;
        replacement.inner.schemas = self.inner.schemas.clone();
        replacement.objects = self.objects.clone();
        *self = replacement;
        Ok(())
    }
    fn objects(&mut self) -> Result<Vec<Object>, String> {
        self.load_catalog()
    }
    fn schema_catalog(&self) -> SchemaCatalog {
        self.inner.schemas.clone()
    }
    fn select_schema(&mut self, name: &str) -> Result<Vec<Object>, String> {
        if !self.inner.schemas.names.iter().any(|s| s == name) {
            return Err("Select a schema from the loaded catalog".into());
        }
        let previous = self.inner.schemas.selected.replace(name.into());
        match self.load_catalog() {
            Ok(objects) => Ok(objects),
            Err(error) => {
                self.inner.schemas.selected = previous;
                Err(error)
            }
        }
    }
    fn databases(&mut self) -> Result<Vec<String>, String> {
        let sql = match self.engine {
            Engine::Cockroach => "SHOW DATABASES",
            Engine::Redshift => "SELECT datname FROM pg_catalog.pg_database ORDER BY datname",
            Engine::Greenplum => {
                "SELECT datname FROM pg_catalog.pg_database WHERE datallowconn ORDER BY datname"
            }
        };
        Ok(self
            .query(sql, &[], true, BYTE_LIMIT)?
            .rows
            .into_iter()
            .filter_map(|r| r.into_iter().next())
            .filter_map(|v| {
                if let Value::Text(s) = v {
                    Some(s)
                } else {
                    None
                }
            })
            .collect())
    }
    fn definition(&mut self, name: &str) -> Result<String, String> {
        let object = self
            .objects
            .iter()
            .find(|o| o.name == name)
            .cloned()
            .ok_or("Refresh the catalog before opening this definition")?;
        if self.engine == Engine::Cockroach
            || (self.engine == Engine::Redshift && object.kind == "table")
        {
            let command = if self.engine == Engine::Cockroach {
                "SHOW CREATE TABLE"
            } else {
                "SHOW TABLE"
            };
            let grid = self.query(&format!("{command} {}", object.name), &[], true, BYTE_LIMIT)?;
            return grid
                .rows
                .first()
                .and_then(|r| r.last())
                .and_then(|v| {
                    if let Value::Text(s) = v {
                        Some(s.clone())
                    } else {
                        None
                    }
                })
                .ok_or_else(|| "No definition was returned".into());
        }
        if object.kind != "view" {
            return Err("Table DDL scripting is not yet available for this product. Columns are available in the table inspector.".into());
        }
        let grid=self.query("SELECT view_definition FROM information_schema.views WHERE table_schema=$1 AND table_name=$2",&[object.schema.unwrap_or_default(),object.display_name.unwrap_or_default()],true,BYTE_LIMIT)?;
        grid.rows
            .first()
            .and_then(|r| r.first())
            .and_then(|v| {
                if let Value::Text(s) = v {
                    Some(s.clone())
                } else {
                    None
                }
            })
            .ok_or_else(|| {
                "The view definition is unavailable or requires additional privileges".into()
            })
    }
    fn execute(&mut self, sql: &str, safe: bool, cancel: &AtomicBool) -> ScriptResult {
        let started = Instant::now();
        let mut result = ScriptResult::default();
        let statements = if self.engine == Engine::Redshift {
            crate::sql::redshift_statements(sql)
        } else {
            crate::sql::postgres_statements(sql)
        };
        let ranges = match statements {
            Ok(s) => s,
            Err(error) => {
                result.error = Some(error);
                return result;
            }
        };
        if ranges.len() > 128 {
            result.error = Some("Run at most 128 statements at a time".into());
            return result;
        }
        for range in &ranges {
            if let Err(error) = check_statement(&sql[range.clone()], safe) {
                result.error = Some(error.replace(
                    "PostgreSQL transaction_read_only",
                    "the server's read-only transaction mode",
                ));
                return result;
            }
        }
        let mut budget = BYTE_LIMIT;
        for range in ranges {
            if cancel.load(Ordering::Acquire) {
                result.error =
                    Some("Cancelled. Completed writes are not replayed or undone.".into());
                break;
            }
            match self.query(&sql[range], &[], safe, budget) {
                Ok(grid) => {
                    budget = budget.saturating_sub(
                        header_bytes(&grid).saturating_add(
                            grid.rows
                                .iter()
                                .map(|row| super::super::result_store::row_bytes(row))
                                .sum::<usize>(),
                        ),
                    );
                    result.grids.push(Arc::new(grid));
                }
                Err(error) => {
                    result.error = Some(format!(
                        "{error}. Completed statements remain committed; verify writes before retrying. Explicit transactions may need ROLLBACK."
                    ));
                    break;
                }
            }
        }
        result.elapsed = started.elapsed();
        result
    }
    fn browse(&mut self, request: &Browse) -> Result<TableData, String> {
        let object = self
            .objects
            .iter()
            .find(|o| o.name == request.table)
            .cloned()
            .ok_or("Refresh the catalog before browsing this relation")?;
        let names = object
            .columns
            .iter()
            .map(|c| c.name.clone())
            .collect::<Vec<_>>();
        let mut filters = request.filters.clone();
        if !request.filter.is_empty() {
            if let Some(column) = &request.filter_column {
                filters.push(filters::Filter {
                    enabled: true,
                    column: column.clone(),
                    operator: "Contains".into(),
                    value: request.filter.clone(),
                });
            } else {
                return Err("Choose a column for searching this table".into());
            }
        }
        let predicate = filters::predicate(&filters, &names, self.sql_dialect())?;
        let mut sql = format!("SELECT * FROM {}", object.name);
        if !predicate.is_empty() {
            sql.push_str(&format!(" WHERE {predicate}"));
        }
        if let Some((column, descending)) = &request.sort {
            if !names.contains(column) {
                return Err("Refresh the table before sorting by this column".into());
            }
            sql.push_str(&format!(
                " ORDER BY {} {}",
                quote(column),
                if *descending { "DESC" } else { "ASC" }
            ));
        }
        sql.push_str(&format!(
            " LIMIT {} OFFSET {}",
            request.page_size() + 1,
            request.offset
        ));
        let mut grid = self.query(&sql, &[], true, BYTE_LIMIT)?;
        grid.truncated |= grid.rows.len() > request.page_size();
        grid.rows.truncate(request.page_size());
        grid.set_browse_total(request.offset, None);
        let columns = grid
            .columns
            .iter()
            .map(|name| {
                object
                    .columns
                    .iter()
                    .find(|c| c.name == *name)
                    .cloned()
                    .unwrap_or(Column {
                        name: name.clone(),
                        data_type: String::new(),
                        not_null: false,
                        default: String::new(),
                        pk: false,
                        generated: true,
                    })
            })
            .collect();
        Ok(TableData {
            details_loaded: true,
            sql,
            parameters: vec![],
            grid,
            columns,
            indexes: vec![],
            triggers: vec![],
            foreign_keys: vec![],
        })
    }
    fn plan(&mut self, _: &[Change]) -> Result<ChangePlan, String> {
        Err("Grid editing is not yet available for this product. Use explicit SQL with Safe mode off.".into())
    }
    fn apply(&mut self, _: &ChangePlan) -> Result<(), String> {
        Err("Grid editing is not yet available for this product.".into())
    }
}

#[cfg(test)]
mod retained_budget_tests {
    use super::*;
    #[test]
    fn empty_result_headers_are_charged_to_script_budget() {
        let grid = Grid {
            columns: vec!["x".repeat(1024); 5],
            ..Default::default()
        };
        assert!(header_bytes(&grid) >= 5 * (1024 + std::mem::size_of::<String>()));
        assert!(header_bytes(&Grid::default()) >= std::mem::size_of::<Grid>());
    }
}
