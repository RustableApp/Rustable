//! SingleStore uses MySQL transport, not MySQL session variables or transaction
//! wrappers. SQL mode/database metadata share the user's COM_QUERY response.
#[cfg(test)]
mod binding;
#[cfg(test)]
mod latency_tests;
#[cfg(test)]
mod live_tests;
#[cfg(test)]
mod managed_metadata;
#[cfg(test)]
mod metadata;
#[cfg(test)]
mod qualification;
mod safety;
use super::*;
use ring::rand::SecureRandom;

struct SingleStoreDriver {
    connection: Option<Conn>,
    config: MysqlConfig,
    tunnel: Option<crate::ssh_tunnel::Tunnel>,
    destination: Option<std::net::SocketAddr>,
    cancel: Arc<AtomicBool>,
    mode: Mode,
    schemas: SchemaCatalog,
    objects: Vec<Object>,
    session_dirty: bool,
    session_known: bool,
}
pub(crate) fn open(
    config: &MysqlConfig,
    cancel: Arc<AtomicBool>,
) -> Result<Box<dyn Driver>, String> {
    crate::connection_profiles::MysqlProfile::from(config).validate()?;
    if cancel.load(Ordering::Acquire) {
        return Err("Connection cancelled".into());
    }
    let tunnel = if let Some(ssh) = &config.ssh {
        let mut ssh = ssh.clone();
        ssh.remote_host = config.host.clone();
        ssh.remote_port = config.port;
        Some(crate::ssh_tunnel::Tunnel::start(&ssh, &cancel)?)
    } else {
        None
    };
    let destination = tunnel
        .as_ref()
        .map(|t| std::net::SocketAddr::from(([127, 0, 0, 1], t.local_port())));
    // Retain verified TLS, UTF8MB4, bounded packets/timeouts, and SSH identity.
    // Do not enable MySQL session_track_system_variables: SingleStore does not
    // document that facility. No version/ping query is required to connect.
    let connection = Conn::new(OptsBuilder::from(config).tcp_destination(destination))
        .map_err(|e| error_message(&e))?;
    Ok(Box::new(SingleStoreDriver {
        connection: Some(connection),
        config: config.clone(),
        tunnel,
        destination,
        cancel,
        mode: Mode::default(),
        schemas: SchemaCatalog::default(),
        objects: vec![],
        session_dirty: false,
        session_known: false,
    }))
}
impl Drop for SingleStoreDriver {
    fn drop(&mut self) {
        use zeroize::Zeroize;
        self.config.password.zeroize();
    }
}
#[derive(Default)]
struct Outcome {
    grids: Vec<Grid>,
    error: Option<String>,
    session: Option<(String, Option<String>)>,
    disconnected: bool,
}
impl SingleStoreDriver {
    fn refresh_session(&mut self) -> Result<(), String> {
        if self.cancel.load(Ordering::Acquire) {
            return Err("Cancelled before refreshing session metadata".into());
        }
        let conn = self
            .connection
            .as_mut()
            .ok_or("SingleStore connection is closed")?;
        let socket = conn.shutdown_handle().ok_or(
            "SingleStore TCP cancellation handle is unavailable; metadata was not requested",
        )?;
        let (result, cancel_error, aborted) = with_cancel(
            &self.config,
            self.destination,
            conn.connection_id(),
            socket,
            &self.cancel,
            || conn.query_first::<(String, Option<String>), _>("SELECT @@sql_mode,DATABASE()"),
        );
        if aborted {
            self.connection = None;
        }
        if let Some(error) = cancel_error {
            return Err(error);
        }
        let (mode, database) = result
            .map_err(|e| error_message(&e))?
            .ok_or("SingleStore did not return session metadata")?;
        self.mode = parse_mode(&mode);
        self.schemas.selected = database;
        self.session_dirty = false;
        self.session_known = true;
        Ok(())
    }
    fn run(&mut self, sql: &str, budget: &mut usize) -> ScriptResult {
        let started = std::time::Instant::now();
        let failure = |error| ScriptResult {
            error: Some(error),
            elapsed: started.elapsed(),
            ..Default::default()
        };
        if self.cancel.load(Ordering::Acquire) {
            return failure("Cancelled before sending".into());
        }
        if let Some(tunnel) = &mut self.tunnel
            && let Err(error) = tunnel.check_alive()
        {
            self.connection = None;
            return failure(error);
        }
        if self.session_dirty
            && let Err(error) = self.refresh_session()
        {
            return failure(error);
        }
        let Some(conn) = self.connection.as_mut() else {
            return failure(
                "SingleStore connection is closed. Reconnect and verify writes before retrying."
                    .into(),
            );
        };
        let mut nonce = [0u8; 12];
        if ring::rand::SystemRandom::new().fill(&mut nonce).is_err() {
            return failure("Could not create result identifiers".into());
        }
        let nonce = nonce.iter().map(|b| format!("{b:02x}")).collect::<String>();
        let state_columns = [
            format!("__rustable_{nonce}_mode"),
            format!("__rustable_{nonce}_database"),
        ];
        let batch = format!(
            "{sql}\n; SELECT @@sql_mode AS {},DATABASE() AS {}",
            quote(&state_columns[0]),
            quote(&state_columns[1])
        );
        let Some(socket) = conn.shutdown_handle() else {
            return failure(
                "SingleStore TCP cancellation handle is unavailable; query was not sent".into(),
            );
        };
        let (mut outcome, cancel_error, aborted) = cancellation::with_statement_cancel(
            &self.config,
            self.destination,
            conn.connection_id(),
            socket,
            &self.cancel,
            sql,
            || match conn.query_iter(batch) {
                Ok(results) => collect(results, budget, &state_columns),
                Err(error) => Outcome {
                    disconnected: error.is_connectivity_error(),
                    error: Some(error_message(&error)),
                    ..Default::default()
                },
            },
        );
        outcome.disconnected |= aborted;
        if outcome.disconnected {
            self.connection = None;
        }
        let mut error = match (outcome.error, cancel_error) {
            (Some(query), Some(cancel)) => Some(format!("{query}\n{cancel}")),
            (query, cancel) => query.or(cancel),
        };
        if outcome.disconnected {
            error = Some(format!(
                "{} Connection closed; a submitted write may have committed. Verify its outcome before retrying.",
                error.unwrap_or_default()
            ));
        }
        if let Some((mode, database)) = outcome.session {
            self.mode = parse_mode(&mode);
            self.schemas.selected = database;
            self.session_dirty = false;
            self.session_known = true;
        } else {
            self.session_dirty = true;
            if error.is_none() {
                error = Some(
                    "Session metadata was not returned. Verify writes before retrying.".into(),
                );
            }
        }
        ScriptResult {
            grids: outcome
                .grids
                .into_iter()
                .map(|mut g| {
                    g.elapsed = started.elapsed();
                    g.query_source = Some(QuerySource::statement(sql));
                    Arc::new(g)
                })
                .collect(),
            error,
            elapsed: started.elapsed(),
            ..Default::default()
        }
    }
    fn read(&mut self, sql: &str) -> Result<Vec<Arc<Grid>>, String> {
        let mut budget = BYTE_LIMIT;
        let result = self.run(sql, &mut budget);
        match result.error {
            Some(error) => Err(error),
            None => Ok(result.grids),
        }
    }
    fn catalog(&mut self, prefix: &str) -> Result<Vec<Object>, String> {
        let sql = format!(
            "{prefix}SHOW DATABASES; SELECT t.TABLE_NAME,t.TABLE_TYPE,c.COLUMN_NAME,c.COLUMN_TYPE,c.IS_NULLABLE,c.COLUMN_DEFAULT,c.EXTRA FROM information_schema.TABLES t LEFT JOIN information_schema.COLUMNS c ON c.TABLE_SCHEMA=t.TABLE_SCHEMA AND c.TABLE_NAME=t.TABLE_NAME WHERE t.TABLE_SCHEMA=DATABASE() ORDER BY t.TABLE_NAME,c.ORDINAL_POSITION LIMIT 5001"
        );
        let grids = self.read(&sql)?;
        let offset = if prefix.is_empty() { 0 } else { 1 };
        let names = grids.get(offset).ok_or("Missing SingleStore databases")?;
        self.schemas.names = names
            .rows
            .iter()
            .filter_map(|r| r.first())
            .map(text)
            .collect();
        let grid = grids.get(offset + 1).ok_or("Missing SingleStore catalog")?;
        if grid.truncated {
            return Err(
                "SingleStore catalog exceeds 5,000 columns. Choose a smaller database scope."
                    .into(),
            );
        }
        let mut objects: Vec<Object> = vec![];
        for row in &grid.rows {
            if row.len() != 7 {
                return Err("Invalid SingleStore catalog response".into());
            }
            let name = text(&row[0]);
            if objects.last().is_none_or(|o| o.name != name) {
                objects.push(Object {
                    name,
                    kind: if text(&row[1]).contains("VIEW") {
                        "view"
                    } else {
                        "table"
                    }
                    .into(),
                    schema: self.schemas.selected.clone(),
                    display_name: None,
                    foreign_keys: vec![],
                    metadata_error: None,
                    columns: vec![],
                    ddl: String::new(),
                });
            }
            if !matches!(row[2], Value::Null) {
                objects.last_mut().unwrap().columns.push(Column {
                    name: text(&row[2]),
                    data_type: text(&row[3]),
                    not_null: text(&row[4]) == "NO",
                    default: text(&row[5]),
                    pk: false,
                    generated: text(&row[6])
                        .split_whitespace()
                        .any(|part| part.eq_ignore_ascii_case("computed")),
                });
            }
        }
        self.objects = objects.clone();
        Ok(objects)
    }
}
fn text(value: &Value) -> String {
    match value {
        Value::Text(s) => s.clone(),
        Value::Integer(n) => n.to_string(),
        _ => String::new(),
    }
}
fn collect(
    mut results: ::mysql::QueryResult<'_, '_, '_, ::mysql::Text>,
    budget: &mut usize,
    state_columns: &[String; 2],
) -> Outcome {
    let mut outcome = Outcome::default();
    let mut sets = 0;
    while let Some(mut set) = results.iter() {
        sets += 1;
        let columns = set.columns().as_ref().to_vec();
        let names = columns
            .iter()
            .map(|c| c.name_str().into_owned())
            .collect::<Vec<_>>();
        let internal = names == *state_columns;
        let mut grid = Grid {
            columns: names,
            affected: usize::try_from(set.affected_rows()).unwrap_or(usize::MAX),
            ..Default::default()
        };
        let mut retain = sets <= 129 && columns.len() <= 512;
        if !retain {
            outcome.error.get_or_insert_with(|| {
                "SingleStore results exceed 128 result sets or 512 columns".into()
            });
        }
        let header_bytes = grid
            .columns
            .iter()
            .fold(std::mem::size_of::<Grid>(), |n, c| {
                n.saturating_add(std::mem::size_of::<String>())
                    .saturating_add(c.len())
            });
        if !internal {
            if header_bytes > *budget {
                retain = false;
                outcome
                    .error
                    .get_or_insert_with(|| "Result headers exceed the memory budget".into());
            }
            *budget = budget.saturating_sub(header_bytes);
        }
        for row in set.by_ref() {
            let row = match row {
                Ok(row) => row,
                Err(error) => {
                    outcome.disconnected |= error.is_connectivity_error();
                    outcome.error = Some(error_message(&error));
                    continue;
                }
            };
            if !retain {
                continue;
            }
            if internal && !grid.rows.is_empty() {
                outcome.error = Some("Invalid internal SingleStore result".into());
                continue;
            }
            if !internal && (grid.rows.len() >= QUERY_LIMIT || *budget == 0) {
                grid.truncated = true;
                continue;
            }
            let row = match columns
                .iter()
                .zip(row.unwrap())
                .map(Value::try_from)
                .collect::<Result<Vec<_>, _>>()
            {
                Ok(row) => row,
                Err(error) => {
                    outcome.error = Some(error);
                    continue;
                }
            };
            let bytes = super::super::result_store::row_bytes(&row);
            if !internal && bytes > *budget {
                grid.truncated = true;
                continue;
            }
            if !internal {
                *budget = budget.saturating_sub(bytes);
            } else if bytes > 65536 {
                outcome.error = Some("Oversized SingleStore session metadata".into());
                continue;
            }
            grid.rows.push(row);
        }
        if internal {
            if let Some(row) = grid.rows.first()
                && let [Value::Text(mode), database] = row.as_slice()
            {
                outcome.session = Some((
                    mode.clone(),
                    if let Value::Text(s) = database {
                        Some(s.clone())
                    } else {
                        None
                    },
                ));
            }
        } else if retain {
            outcome.grids.push(grid);
        }
    }
    outcome
}
impl Driver for SingleStoreDriver {
    fn engine_name(&self) -> &'static str {
        "SingleStore"
    }
    fn sql_dialect(&self) -> crate::sql::Dialect {
        crate::sql::Dialect::Mysql(self.mode)
    }
    fn set_cancellation(&mut self, cancel: Arc<AtomicBool>) {
        self.cancel = cancel;
    }
    fn transaction_state(&mut self) -> TransactionState {
        match self.connection.as_ref().map(Conn::transaction_status) {
            None => TransactionState::Disconnected,
            Some(Some(true)) => TransactionState::Active,
            Some(Some(false)) => TransactionState::Idle,
            Some(None) => TransactionState::Failed,
        }
    }
    fn objects(&mut self) -> Result<Vec<Object>, String> {
        self.catalog("")
    }
    fn schema_catalog(&self) -> SchemaCatalog {
        self.schemas.clone()
    }
    fn select_schema(&mut self, name: &str) -> Result<Vec<Object>, String> {
        if self.transaction_state() != TransactionState::Idle {
            return Err("Finish the transaction before changing databases".into());
        }
        if !self.schemas.names.iter().any(|n| n == name) {
            return Err("Choose a database from the loaded catalog".into());
        }
        self.catalog(&format!("USE {}; ", quote(name)))
    }
    fn databases(&mut self) -> Result<Vec<String>, String> {
        let grids = self.read("SHOW DATABASES")?;
        Ok(grids
            .first()
            .ok_or("Missing databases")?
            .rows
            .iter()
            .filter_map(|r| r.first())
            .map(text)
            .collect())
    }
    fn definition(&mut self, name: &str) -> Result<String, String> {
        if !self.objects.iter().any(|o| o.name == name) {
            return Err("Refresh the catalog before opening a definition".into());
        }
        let schema = self.schemas.selected.clone().ok_or("Choose a database")?;
        let grids = self.read(&format!(
            "SHOW CREATE TABLE {}.{}",
            quote(&schema),
            quote(name)
        ))?;
        grids
            .first()
            .and_then(|g| g.rows.first())
            .and_then(|r| r.get(1))
            .map(text)
            .ok_or_else(|| "The server returned no definition".into())
    }
    fn execute(&mut self, sql: &str, safe: bool, _cancel: &AtomicBool) -> ScriptResult {
        let started = std::time::Instant::now();
        let mut report = ScriptResult::default();
        let mut offset = 0;
        let mut delimiter = ";".to_owned();
        let mut budget = BYTE_LIMIT;
        let mut count = 0;
        while offset < sql.len() {
            // A catalog may already have supplied authoritative sql_mode in its
            // response. A direct first editor call must bootstrap before lexing.
            if (!self.session_known || self.session_dirty)
                && let Err(error) = self.refresh_session()
            {
                report.error = Some(error);
                break;
            }
            let (range, consumed, next) =
                match crate::sql::mysql::next_statement(&sql[offset..], self.mode, &delimiter) {
                    Ok(next) => next,
                    Err(error) => {
                        report.error = Some(error);
                        break;
                    }
                };
            delimiter = next;
            let Some(range) = range else {
                break;
            };
            let statement = &sql[offset + range.start..offset + range.end];
            offset += consumed;
            count += 1;
            if count > 128 {
                report.error =
                    Some("Stopped after 128 statements; later statements were not sent".into());
                break;
            }
            if safe && let Err(error) = safety::validate(statement, self.mode) {
                report.error = Some(error);
                break;
            }
            let result = self.run(statement, &mut budget);
            report.grids.extend(result.grids);
            if result.error.is_some() {
                report.error = result.error;
                break;
            }
        }
        report.elapsed = started.elapsed();
        report
    }
    fn browse(&mut self, request: &Browse) -> Result<TableData, String> {
        let object = self
            .objects
            .iter()
            .find(|o| o.name == request.table)
            .cloned()
            .ok_or("Refresh the catalog before browsing this table")?;
        let schema = self.schemas.selected.clone().ok_or("Choose a database")?;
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
                return Err("Choose a column to search".into());
            }
        }
        let predicate = filters::predicate(&filters, &names, self.sql_dialect())?;
        let mut sql = format!("SELECT * FROM {}.{}", quote(&schema), quote(&object.name));
        if !predicate.is_empty() {
            sql.push_str(&format!(" WHERE {predicate}"));
        }
        if let Some((column, descending)) = &request.sort {
            if !names.contains(column) {
                return Err("Unknown sort column; refresh this table".into());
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
        let grids = self.read(&sql)?;
        let mut grid = Arc::unwrap_or_clone(
            grids
                .into_iter()
                .next()
                .ok_or("SingleStore returned no table result")?,
        );
        grid.truncated |= grid.rows.len() > request.page_size();
        grid.rows.truncate(request.page_size());
        grid.set_browse_total(request.offset, None);
        Ok(TableData {
            details_loaded: true,
            sql,
            parameters: vec![],
            grid,
            columns: object.columns,
            indexes: vec![],
            triggers: vec![],
            foreign_keys: vec![],
        })
    }
    fn plan(&mut self, _: &[Change]) -> Result<ChangePlan, String> {
        Err(
            "SingleStore grid editing is not yet available. Use explicit SQL with Safe mode off."
                .into(),
        )
    }
    fn apply(&mut self, _: &ChangePlan) -> Result<(), String> {
        Err("SingleStore grid editing is not yet available.".into())
    }
}
