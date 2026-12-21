//! Native TDS SQL Server adapter. Query results and transaction status are read
//! from one RPC response, including empty-result metadata. There is no describe
//! or routine ping. See docs/SQLSERVER-DRIVER.md for execution-scope limits.
mod details;
mod editing;
mod export;
mod import;
mod import_values;
mod indexes;
#[cfg(test)]
mod indexes_tests;
#[cfg(test)]
mod live_tests;
mod metadata;
mod transport;
mod values;
use super::*;
use crate::sqlserver_connection::Config;
use futures_util::TryStreamExt;
use std::{future::Future, task::Poll};
use tiberius::{Client, QueryItem};
use tokio_util::compat::TokioAsyncWriteCompatExt;
type TdsClient = Client<transport::BoundedIo>;
type CatalogSnapshot = (Vec<Object>, Vec<(String, String)>);

pub(super) struct SqlServerDriver {
    client: Option<TdsClient>,
    runtime: tokio::runtime::Runtime,
    cancel: Arc<AtomicBool>,
    state: TransactionState,
    wire_bytes: Arc<std::sync::atomic::AtomicUsize>,
    objects: Vec<Object>,
    column_collations: std::collections::HashMap<(String, String), String>,
    schemas: SchemaCatalog,
}
impl SqlServerDriver {
    pub(super) fn open(config: Config, cancel: Arc<AtomicBool>) -> Result<Self, String> {
        config.settings.validate()?;
        let mut tds = tiberius::Config::new();
        tds.host(&config.settings.host);
        tds.port(config.settings.port);
        tds.database(&config.settings.database);
        tds.authentication(tiberius::AuthMethod::sql_server(
            &config.settings.username,
            &config.password,
        ));
        tds.encryption(tiberius::EncryptionLevel::Required);
        tds.application_name("Rustable");
        tds.handshake_timeout(Some(Duration::from_secs(10)));
        tds.command_timeout(Some(Duration::from_secs(120)));
        if let Some(path) = &config.settings.root_certificate {
            tds.trust_cert_ca(path.to_string_lossy());
        }
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| e.to_string())?;
        let wire_bytes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let client = runtime.block_on(interruptible(
            async {
                let tcp = tokio::time::timeout(
                    Duration::from_secs(10),
                    tokio::net::TcpStream::connect(tds.get_addr()),
                )
                .await
                .map_err(|_| "SQL Server connection timed out".to_string())?
                .map_err(|e| e.to_string())?;
                tcp.set_nodelay(true).map_err(|e| e.to_string())?;
                Client::connect(
                    tds,
                    transport::BoundedIo::new(tcp.compat_write(), wire_bytes.clone()),
                )
                .await
                .map_err(|e| e.to_string())
            },
            &cancel,
        ))?;
        Ok(Self {
            client: Some(client),
            runtime,
            cancel,
            state: TransactionState::Idle,
            wire_bytes,
            objects: vec![],
            column_collations: Default::default(),
            schemas: SchemaCatalog::default(),
        })
    }
    fn run(&mut self, sql: &str) -> Result<Vec<Grid>, String> {
        self.run_parameters(sql, &[])
    }
    fn run_parameters(&mut self, sql: &str, parameters: &[Value]) -> Result<Vec<Grid>, String> {
        // TDS binds retain values exactly; the ordinary editor stays on its existing
        // SQL-batch path. Parameterized operations use one sp_executesql RPC, with
        // metadata/status consumed in the same response and no prepare round trip.
        if parameters.len() > tiberius::Query::MAX_PARAMETERS {
            return Err("SQL Server supports at most 2,100 bound values per operation.".into());
        }
        if result_store::row_bytes(parameters) > BYTE_LIMIT {
            return Err("SQL Server bound values exceed the 16 MiB operation budget.".into());
        }
        if parameters
            .iter()
            .any(|v| matches!(v, Value::Real(n) if !n.is_finite()))
        {
            return Err("SQL Server cannot bind non-finite floating point values.".into());
        }
        if self.cancel.load(Ordering::Acquire) {
            return Err("SQL Server operation cancelled before sending".into());
        }
        let client = self.client.as_mut().ok_or(
            "SQL Server connection is closed. Reconnect and verify writes before retrying.",
        )?;
        use ring::rand::SecureRandom;
        let mut nonce = [0u8; 12];
        ring::rand::SystemRandom::new()
            .fill(&mut nonce)
            .map_err(|_| "Could not create result identifiers")?;
        let nonce = nonce.iter().map(|b| format!("{b:02x}")).collect::<String>();
        let status_columns = [
            format!("__rustable_{nonce}_count"),
            format!("__rustable_{nonce}_xact"),
            format!("__rustable_{nonce}_depth"),
        ];
        let error_columns = [
            format!("__rustable_{nonce}_error"),
            format!("__rustable_{nonce}_number"),
        ];
        let status = |count: &str| {
            format!(
                "SELECT {count} AS {}, XACT_STATE() AS {}, @@TRANCOUNT AS {};",
                quote(&status_columns[0]),
                quote(&status_columns[1]),
                quote(&status_columns[2])
            )
        };
        // Module definitions must be first in their batch. Run only those in a
        // nested batch; normal editor batches retain temp tables and settings.
        let module = module_definition(sql);
        let body = if module {
            format!("EXEC sys.sp_executesql N'{}';", sql.replace('\'', "''"))
        } else {
            sql.to_owned()
        };
        let wrapper = format!(
            "BEGIN TRY\n{body}\n;{} END TRY BEGIN CATCH SELECT ERROR_MESSAGE() AS {}, ERROR_NUMBER() AS {}; {} END CATCH;",
            status(if module { "0" } else { "@@ROWCOUNT" }),
            quote(&error_columns[0]),
            quote(&error_columns[1]),
            status("0")
        );
        self.wire_bytes.store(0, Ordering::Release);
        let result=self.runtime.block_on(interruptible(async {
            let mut stream = if parameters.is_empty() {
                client.simple_query(wrapper).await
            } else {
                let mut query = tiberius::Query::new(wrapper);
                for value in parameters {
                    match value {
                        Value::Null => query.bind(None::<&str>),
                        Value::Integer(value) => query.bind(*value),
                        Value::Real(value) => query.bind(*value),
                        Value::Text(value) => query.bind(value.as_str()),
                        Value::Blob(value) => query.bind(value.as_slice()),
                    }
                }
                query.query(client).await
            }.map_err(|e|e.to_string())?;
            let mut grids:Vec<Grid>=vec![];
            let mut bytes=0usize;
            while let Some(item)=stream.try_next().await.map_err(|e|e.to_string())? {
                match item {
                    QueryItem::Metadata(meta)=> {
                        if meta.columns().len()>512 || grids.len()>=128 {return Err("SQL Server result exceeds 512 columns or 128 result sets. Select fewer columns or statements.".into());}
                        let header_bytes=meta.columns().iter().fold(std::mem::size_of::<Grid>(), |size,column| size.saturating_add(std::mem::size_of::<String>()).saturating_add(column.name().len()));
                        if bytes.saturating_add(header_bytes)>BYTE_LIMIT {return Err("SQL Server result headers exceed the 16 MiB memory budget.".into());}
                        bytes+=header_bytes;
                        grids.push(Grid{columns:meta.columns().iter().map(|c|c.name().into()).collect(),..Default::default()});
                    },
                    QueryItem::Row(row)=> {
                        let grid=grids.last_mut().ok_or("SQL Server returned rows without column metadata")?;
                        let internal=grid.columns==status_columns || grid.columns==error_columns;
                        if internal && !grid.rows.is_empty() {return Err("Invalid internal SQL Server result".into());}
                        if !internal && (grid.rows.len()>=QUERY_LIMIT || bytes>=BYTE_LIMIT) {grid.truncated=true;continue;}
                        let row=values::row(row)?;
                        let row_bytes=super::result_store::row_bytes(&row);
                        if internal && row_bytes>65536 {return Err("SQL Server internal status/error response exceeds 64 KiB.".into());}
                        if !internal && bytes.saturating_add(row_bytes)>BYTE_LIMIT {grid.truncated=true;continue;}
                        bytes+=row_bytes;grid.rows.push(row);
                    }
                }
            }
            Ok(grids)
        },&self.cancel));
        let mut grids = match result {
            Ok(grids) => grids,
            Err(error) => {
                // Attention is only sent for cancellation/error recovery, never
                // as routine teardown. It must acknowledge before reuse.
                self.wire_bytes.store(0, Ordering::Release);
                let recovered = self.runtime.block_on(async {
                    let recovery =
                        tokio::time::timeout(Duration::from_secs(2), client.cancel_query()).await;
                    #[cfg(test)]
                    if !matches!(&recovery, Ok(Ok(()))) {
                        eprintln!("SQL Server attention recovery: {recovery:?}");
                    }
                    recovery.is_ok_and(|r| r.is_ok())
                });
                if recovered {
                    // A cancelled batch may have opened or doomed a transaction.
                    // Recover authoritative state only on this exceptional path.
                    let status = self.runtime.block_on(async {
                        tokio::time::timeout(Duration::from_secs(2), async {
                            client
                                .simple_query("SELECT XACT_STATE(), @@TRANCOUNT")
                                .await?
                                .into_row()
                                .await
                        })
                        .await
                    });
                    #[cfg(test)]
                    if !matches!(&status, Ok(Ok(Some(_)))) {
                        eprintln!("SQL Server recovery status: {status:?}");
                    }
                    match status {
                        Ok(Ok(Some(row))) => {
                            self.state = state(
                                row.try_get::<i32, _>(0).ok().flatten(),
                                row.try_get::<i32, _>(1).ok().flatten(),
                            );
                        }
                        _ => {
                            self.state = TransactionState::Disconnected;
                            self.client = None;
                        }
                    }
                } else {
                    self.state = TransactionState::Disconnected;
                    self.client = None;
                }
                return Err(format!(
                    "{error}. {}Verify writes before retrying; cancellation does not undo completed statements.",
                    if self.state == TransactionState::Disconnected {
                        "The connection was closed because recovery could not be confirmed. Reconnect before continuing. "
                    } else {
                        ""
                    }
                ));
            }
        };
        let status = if grids
            .last()
            .is_some_and(|g| g.columns == status_columns && g.rows.len() == 1)
        {
            grids.pop().unwrap()
        } else {
            // RETURN can legitimately bypass the appended status. Recover only
            // in that exceptional control-flow path, never on ordinary queries.
            self.wire_bytes.store(0, Ordering::Release);
            let recovered = self.runtime.block_on(async {
                tokio::time::timeout(Duration::from_secs(2), async {
                    client
                        .simple_query("SELECT XACT_STATE(), @@TRANCOUNT")
                        .await?
                        .into_row()
                        .await
                })
                .await
            });
            match recovered {
                Ok(Ok(Some(row))) => {
                    self.state = state(
                        row.try_get::<i32, _>(0).ok().flatten(),
                        row.try_get::<i32, _>(1).ok().flatten(),
                    );
                    return Ok(grids);
                }
                _ => {
                    self.state = TransactionState::Disconnected;
                    self.client = None;
                    return Err("SQL Server did not return transaction status. Reconnect and verify writes before retrying.".into());
                }
            }
        };
        let int = |v: Option<&Value>| {
            if let Some(Value::Integer(n)) = v {
                i32::try_from(*n).ok()
            } else {
                None
            }
        };
        self.state = state(int(status.rows[0].get(1)), int(status.rows[0].get(2)));
        if let Some(error) = grids.pop_if(|g| g.columns == error_columns) {
            return Err(error
                .rows
                .first()
                .and_then(|r| r.first())
                .map(value_text)
                .unwrap_or_else(|| "SQL Server query failed".into()));
        }
        // @@ROWCOUNT is captured immediately after the user's final statement,
        // before control-flow/status statements can overwrite it.
        let affected = int(status.rows[0].first()).unwrap_or(0).max(0) as usize;
        if let Some(last) = grids.last_mut() {
            // OUTPUT produces a rowset as well as an affected-row count.
            last.affected = affected;
        } else {
            grids.push(Grid {
                affected,
                ..Default::default()
            });
        }
        Ok(grids)
    }
    fn first(&mut self, sql: &str) -> Result<Grid, String> {
        self.run(sql)?
            .into_iter()
            .next()
            .ok_or_else(|| "SQL Server returned no result metadata".into())
    }
}
impl SqlServerDriver {
    fn load_objects(&mut self, signatures: bool) -> Result<CatalogSnapshot, String> {
        self.load_scoped_objects(signatures, &[])
    }

    fn load_scoped_objects(
        &mut self,
        signatures: bool,
        tables: &[String],
    ) -> Result<CatalogSnapshot, String> {
        self.load_scoped_objects_with_setup(signatures, tables, "")
    }

    fn load_scoped_objects_with_setup(
        &mut self,
        signatures: bool,
        tables: &[String],
        setup: &str,
    ) -> Result<CatalogSnapshot, String> {
        // Catalog and column details are one ordered response. Avoid one query
        // per table and have enough metadata for immediate filters/completion.
        let sql = r#"SELECT TOP (5001) s.name, o.name,
            CASE o.type WHEN 'V' THEN 'view' ELSE 'table' END, c.name,
            CASE WHEN t.is_user_defined=1 THEN QUOTENAME(SCHEMA_NAME(t.schema_id))+'.'+QUOTENAME(t.name)
              WHEN t.name IN ('varchar','char','varbinary','binary','nvarchar','nchar')
                THEN t.name+'('+CASE WHEN c.max_length=-1 THEN 'max' ELSE CONVERT(varchar(10),
                  CASE WHEN t.name IN ('nvarchar','nchar') THEN c.max_length/2 ELSE c.max_length END) END+')'
              WHEN t.name IN ('decimal','numeric')
                THEN t.name+'('+CONVERT(varchar(10),c.precision)+','+CONVERT(varchar(10),c.scale)+')'
              WHEN t.name IN ('datetime2','datetimeoffset','time')
                THEN t.name+'('+CONVERT(varchar(10),c.scale)+')'
              ELSE t.name END,
            c.is_nullable, c.is_identity, c.is_computed, dc.definition,
            CONVERT(int, CASE WHEN EXISTS (
              SELECT 1 FROM sys.indexes pi JOIN sys.index_columns pic
                ON pic.object_id=pi.object_id AND pic.index_id=pi.index_id
              WHERE pi.object_id=o.object_id AND pi.is_primary_key=1 AND pic.column_id=c.column_id
            ) THEN 1 ELSE 0 END),
            CONVERT(int, CASE WHEN c.system_type_id=189 OR c.generated_always_type<>0 THEN 1 ELSE 0 END), c.collation_name
            FROM sys.objects o JOIN sys.schemas s ON s.schema_id=o.schema_id
            LEFT JOIN sys.columns c ON c.object_id=o.object_id
            LEFT JOIN sys.types t ON t.user_type_id=c.user_type_id
            LEFT JOIN sys.default_constraints dc ON dc.object_id=c.default_object_id
            WHERE o.type IN ('U','V') AND o.is_ms_shipped=0
            ORDER BY s.name,o.name,c.column_id"#;
        let sql = sql.replace(
            "ORDER BY s.name,o.name,c.column_id",
            &format!(
                "{} ORDER BY s.name,o.name,c.column_id",
                metadata::object_scope(tables)
            ),
        );
        let sql = if signatures {
            format!("{sql}; {}", metadata::signatures_query(tables))
        } else {
            sql.to_owned()
        };
        let mut grids = self.run(&format!("{setup}{sql}"))?.into_iter();
        let grid = grids
            .next()
            .ok_or("SQL Server returned no catalog metadata")?;
        let fingerprints = if signatures {
            metadata::parse_signatures(
                grids
                    .next()
                    .ok_or("SQL Server returned no schema signatures")?,
            )?
        } else {
            Vec::new()
        };
        if grids.next().is_some() {
            return Err("SQL Server returned unexpected catalog result sets".into());
        }
        if grid.truncated {
            return Err(
                "SQL Server catalog exceeds 5,000 columns. A narrower catalog scope is needed."
                    .into(),
            );
        }
        let selected = self.schemas.selected.clone();
        let mut objects: Vec<Object> = vec![];
        let mut schemas = std::collections::BTreeSet::new();
        let mut collations = std::collections::HashMap::new();
        for row in grid.rows {
            if row.len() < 12 {
                return Err("SQL Server returned incomplete catalog metadata".into());
            }
            let schema = value_text(&row[0]);
            schemas.insert(schema.clone());
            if selected.as_ref().is_some_and(|s| s != &schema) {
                continue;
            }
            let display = value_text(&row[1]);
            let name = format!("{}.{}", quote(&schema), quote(&display));
            if objects.last().is_none_or(|o| o.name != name) {
                objects.push(Object {
                    schema: Some(schema),
                    display_name: Some(display),
                    name,
                    kind: value_text(&row[2]),
                    ddl: String::new(),
                    foreign_keys: vec![],
                    metadata_error: None,
                    columns: vec![],
                });
            }
            if !matches!(row[3], Value::Null) {
                if let Value::Text(collation) = &row[11] {
                    collations.insert(
                        (objects.last().unwrap().name.clone(), value_text(&row[3])),
                        collation.clone(),
                    );
                }
                objects.last_mut().unwrap().columns.push(Column {
                    name: value_text(&row[3]),
                    data_type: value_text(&row[4]),
                    not_null: matches!(row[5], Value::Integer(0)),
                    default: value_text(&row[8]),
                    pk: matches!(row[9], Value::Integer(1)),
                    generated: matches!(row[6], Value::Integer(1))
                        || matches!(row[7], Value::Integer(1))
                        || matches!(row[10], Value::Integer(1)),
                });
            }
        }
        if tables.is_empty() {
            self.column_collations = collations;
            self.schemas.names = schemas.into_iter().collect();
            self.objects = objects.clone();
        } else {
            // Refresh only requested objects, including removal of dropped tables.
            self.column_collations
                .retain(|(table, _), _| !tables.contains(table));
            self.column_collations.extend(collations);
            self.objects.retain(|object| !tables.contains(&object.name));
            self.objects.extend(objects.iter().cloned());
            for schema in schemas {
                if !self.schemas.names.contains(&schema) {
                    self.schemas.names.push(schema);
                }
            }
            self.schemas.names.sort();
        }
        Ok((objects, fingerprints))
    }
}

fn module_definition(sql: &str) -> bool {
    use sqlparser::{
        dialect::MsSqlDialect,
        tokenizer::{Token, Tokenizer},
    };
    let Ok(tokens) = Tokenizer::new(&MsSqlDialect {}, sql).tokenize() else {
        return false;
    };
    let words = tokens
        .iter()
        .filter_map(|t| {
            if let Token::Word(w) = t {
                Some(w.value.to_ascii_uppercase())
            } else {
                None
            }
        })
        .take(4)
        .collect::<Vec<_>>();
    matches!(words.first().map(String::as_str), Some("CREATE" | "ALTER"))
        && words.iter().skip(1).any(|w| {
            matches!(
                w.as_str(),
                "PROC" | "PROCEDURE" | "FUNCTION" | "TRIGGER" | "VIEW"
            )
        })
}
fn state(xact: Option<i32>, depth: Option<i32>) -> TransactionState {
    match (xact, depth) {
        (Some(-1), _) => TransactionState::Failed,
        (Some(1), _) => TransactionState::Active,
        (Some(0), Some(0)) => TransactionState::Idle,
        _ => TransactionState::Disconnected,
    }
}
fn quote(s: &str) -> String {
    format!("[{}]", s.replace(']', "]]"))
}
fn value_text(v: &Value) -> String {
    match v {
        Value::Text(s) => s.clone(),
        Value::Integer(n) => n.to_string(),
        _ => String::new(),
    }
}
async fn interruptible<T>(
    operation: impl Future<Output = Result<T, String>>,
    cancel: &AtomicBool,
) -> Result<T, String> {
    let mut operation = std::pin::pin!(operation);
    let mut tick = std::pin::pin!(tokio::time::sleep(Duration::from_millis(40)));
    std::future::poll_fn(|cx| {
        if cancel.load(Ordering::Acquire) {
            return Poll::Ready(Err("SQL Server operation cancelled".into()));
        }
        if let Poll::Ready(result) = operation.as_mut().poll(cx) {
            return Poll::Ready(result);
        }
        if tick.as_mut().poll(cx).is_ready() {
            tick.as_mut()
                .reset(tokio::time::Instant::now() + Duration::from_millis(40));
            let _ = tick.as_mut().poll(cx);
        }
        Poll::Pending
    })
    .await
}
impl Driver for SqlServerDriver {
    fn engine_name(&self) -> &'static str {
        "SQL Server"
    }
    fn sql_dialect(&self) -> crate::sql::Dialect {
        crate::sql::Dialect::SqlServer
    }
    fn capabilities(&self) -> ConnectorCapabilities {
        ConnectorCapabilities {
            row_edits: true,
            csv_import: true,
            full_table_export: true,
            table_details: true,
            index_edits: true,
            ..Default::default()
        }
    }
    fn import_csv(
        &mut self,
        request: &csv_import::Request,
        cancel: &AtomicBool,
    ) -> Result<u64, String> {
        self.import_rows(request, cancel)
    }
    fn export_table(
        &mut self,
        path: &std::path::Path,
        browse: &Browse,
        cancel: &AtomicBool,
        format: ExportFormat,
    ) -> Result<(), String> {
        self.export_all(path, browse, cancel, format)
    }
    fn table_details(&mut self, table: &str) -> Result<(Vec<Index>, Vec<Object>), String> {
        self.load_details(table)
    }
    fn transaction_state(&mut self) -> TransactionState {
        self.state
    }
    fn set_cancellation(&mut self, cancel: Arc<AtomicBool>) {
        self.cancel = cancel;
    }
    fn objects(&mut self) -> Result<Vec<Object>, String> {
        self.load_objects(false).map(|(objects, _)| objects)
    }
    fn schema_catalog(&self) -> SchemaCatalog {
        self.schemas.clone()
    }
    fn select_schema(&mut self, name: &str) -> Result<Vec<Object>, String> {
        if !self.schemas.names.iter().any(|s| s == name) {
            return Err("Choose a schema from the loaded catalog".into());
        }
        self.schemas.selected = Some(name.into());
        self.objects()
    }
    fn databases(&mut self) -> Result<Vec<String>, String> {
        let grid =
            self.first("SELECT name FROM sys.databases WHERE HAS_DBACCESS(name)=1 ORDER BY name")?;
        Ok(grid
            .rows
            .into_iter()
            .filter_map(|r| r.first().map(value_text))
            .collect())
    }
    fn definition(&mut self, name: &str) -> Result<String, String> {
        if !self.objects.iter().any(|o| o.name == name) {
            return Err("Refresh the catalog before opening this definition".into());
        }
        let literal = format!("N'{}'", name.replace('\'', "''"));
        let grid = self.first(&format!(
            "SELECT OBJECT_DEFINITION(OBJECT_ID({literal})) AS definition"
        ))?;
        let definition = grid
            .rows
            .first()
            .and_then(|r| r.first())
            .map(value_text)
            .unwrap_or_default();
        if definition.is_empty() {
            Err("No module definition is available for this object. Tables are described in the column inspector; view definitions require VIEW DEFINITION permission.".into())
        } else {
            Ok(definition)
        }
    }
    fn execute(&mut self, sql: &str, safe: bool, _cancel: &AtomicBool) -> ScriptResult {
        let start = std::time::Instant::now();
        let mut result = ScriptResult::default();
        let batches = match crate::sql::sqlserver::batches(sql, true) {
            Ok(b) => b,
            Err(error) => {
                result.error = Some(error);
                return result;
            }
        };
        if batches.len() > 128 {
            result.error = Some("Run at most 128 T-SQL batches at a time.".into());
            return result;
        }
        // Validate the whole script before any batch is sent in Safe mode.
        if safe {
            for batch in &batches {
                if let Err(error) = read_only(&sql[batch.clone()]) {
                    result.error = Some(error);
                    return result;
                }
            }
        }
        let mut retained_bytes = 0usize;
        'batches: for batch in batches {
            let text = &sql[batch];
            match self.run(text) {
                Ok(grids) => {
                    for mut grid in grids {
                        if let Err(error) =
                            retain_header(&grid, result.grids.len(), &mut retained_bytes)
                        {
                            result.error = Some(error);
                            break 'batches;
                        }
                        let mut keep = 0;
                        for row in &grid.rows {
                            let size = super::result_store::row_bytes(row);
                            if retained_bytes.saturating_add(size) > BYTE_LIMIT {
                                break;
                            }
                            retained_bytes += size;
                            keep += 1;
                        }
                        if keep < grid.rows.len() {
                            grid.rows.truncate(keep);
                            grid.truncated = true;
                        }
                        grid.query_source = Some(QuerySource::statement(text));
                        grid.elapsed = start.elapsed();
                        result.grids.push(Arc::new(grid));
                    }
                }
                Err(error) => {
                    result.error = Some(error);
                    break;
                }
            }
        }
        result.elapsed = start.elapsed();
        result
    }
    fn browse(&mut self, request: &Browse) -> Result<TableData, String> {
        let object = self
            .objects
            .iter()
            .find(|o| o.name == request.table)
            .cloned()
            .ok_or("Refresh the catalog before browsing this SQL Server table")?;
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
        let predicate = filters::predicate(&filters, &names, crate::sql::Dialect::SqlServer)?;
        // Explicit catalog order also includes hidden temporal/generated columns,
        // keeping row snapshots aligned with the metadata used for safe edits.
        let mut sql = format!(
            "SELECT {} FROM {}",
            names
                .iter()
                .map(|name| quote(name))
                .collect::<Vec<_>>()
                .join(", "),
            object.name
        );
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
        } else {
            sql.push_str(" ORDER BY (SELECT NULL)");
        }
        sql.push_str(&format!(
            " OFFSET {} ROWS FETCH NEXT {} ROWS ONLY",
            request.offset,
            request.page_size() + 1
        ));
        let mut grid = self.first(&sql)?;
        grid.truncated |= grid.rows.len() > request.page_size();
        grid.rows.truncate(request.page_size());
        grid.set_browse_total(request.offset, None);
        Ok(TableData {
            details_loaded: false,
            sql,
            parameters: vec![],
            grid,
            columns: object.columns,
            indexes: vec![],
            triggers: vec![],
            foreign_keys: vec![],
        })
    }
    fn plan(&mut self, changes: &[Change]) -> Result<ChangePlan, String> {
        if changes.iter().any(|change| {
            matches!(
                change,
                Change::CreateIndex { .. } | Change::DropIndex { .. }
            )
        }) {
            return self.plan_indexes(changes);
        }
        self.plan_edits(changes)
    }
    fn apply(&mut self, plan: &ChangePlan) -> Result<(), String> {
        if !plan.statements.is_empty()
            && plan
                .statements
                .iter()
                .all(|statement| statement.expected_rows.is_none())
        {
            return self.apply_indexes(plan);
        }
        self.apply_edits(plan)
    }
}
fn read_only(sql: &str) -> Result<(), String> {
    use sqlparser::{
        ast::Statement,
        dialect::MsSqlDialect,
        parser::Parser,
        tokenizer::{Token, Tokenizer},
    };
    let statements=Parser::parse_sql(&MsSqlDialect{},sql).map_err(|_|"Safe mode could not validate this T-SQL batch. Only read-only SELECT statements are supported.")?;
    if statements.is_empty() || statements.iter().any(|s| !matches!(s, Statement::Query(_))) {
        return Err("Safe mode allows only read-only SELECT statements for SQL Server.".into());
    }
    let tokens = Tokenizer::new(&MsSqlDialect {}, sql)
        .tokenize()
        .map_err(|e| e.to_string())?;
    let tokens = tokens
        .into_iter()
        .filter(|t| !matches!(t, Token::Whitespace(_)))
        .collect::<Vec<_>>();
    for (index, token) in tokens.iter().enumerate() {
        if let Token::Word(w) = token {
            if matches!(tokens.get(index + 1), Some(Token::LParen)) {
                let qualified = index > 0 && matches!(tokens[index - 1], Token::Period);
                let builtin = matches!(
                    w.value.to_ascii_uppercase().as_str(),
                    "AS" | "IN"
                        | "EXISTS"
                        | "OVER"
                        | "WITH"
                        | "VALUES"
                        | "COUNT"
                        | "COUNT_BIG"
                        | "SUM"
                        | "AVG"
                        | "MIN"
                        | "MAX"
                        | "COALESCE"
                        | "NULLIF"
                        | "ISNULL"
                        | "CAST"
                        | "CONVERT"
                        | "TRY_CAST"
                        | "TRY_CONVERT"
                        | "NVARCHAR"
                        | "VARCHAR"
                        | "DECIMAL"
                        | "NUMERIC"
                        | "LEN"
                        | "DATALENGTH"
                        | "LOWER"
                        | "UPPER"
                        | "LTRIM"
                        | "RTRIM"
                        | "TRIM"
                        | "SUBSTRING"
                        | "LEFT"
                        | "RIGHT"
                        | "REPLACE"
                        | "CONCAT"
                        | "CONCAT_WS"
                        | "STRING_AGG"
                        | "CHARINDEX"
                        | "PATINDEX"
                        | "ABS"
                        | "ROUND"
                        | "CEILING"
                        | "FLOOR"
                        | "POWER"
                        | "SQRT"
                        | "SIGN"
                        | "DATEADD"
                        | "DATEDIFF"
                        | "DATEDIFF_BIG"
                        | "DATEPART"
                        | "DATENAME"
                        | "YEAR"
                        | "MONTH"
                        | "DAY"
                        | "GETDATE"
                        | "GETUTCDATE"
                        | "SYSDATETIME"
                        | "SYSUTCDATETIME"
                        | "SYSDATETIMEOFFSET"
                        | "ROW_NUMBER"
                        | "RANK"
                        | "DENSE_RANK"
                        | "NTILE"
                        | "LAG"
                        | "LEAD"
                        | "FIRST_VALUE"
                        | "LAST_VALUE"
                        | "JSON_VALUE"
                        | "JSON_QUERY"
                        | "ISJSON"
                        | "DB_NAME"
                        | "DB_ID"
                        | "OBJECT_NAME"
                        | "OBJECT_ID"
                        | "SCHEMA_NAME"
                        | "SCHEMA_ID"
                        | "SUSER_SNAME"
                        | "USER_NAME"
                );
                if qualified || w.quote_style.is_some() || !builtin {
                    return Err("Safe mode permits known read-only built-in functions only; user-defined functions require Safe mode off.".into());
                }
            }
            if matches!(
                w.value.to_ascii_uppercase().as_str(),
                "INTO"
                    | "NEXT"
                    | "OPENROWSET"
                    | "OPENQUERY"
                    | "OPENDATASOURCE"
                    | "INSERT"
                    | "UPDATE"
                    | "DELETE"
                    | "EXEC"
                    | "EXECUTE"
            ) {
                return Err(
                    "Safe mode blocks SELECT INTO, sequences, remote queries, and writes.".into(),
                );
            }
        }
    }
    Ok(())
}
// Apply the same budget across GO batches, including empty result headers.
// Stop later batches instead of retaining up to 128 independent 16 MiB budgets.
fn retain_header(grid: &Grid, count: usize, retained: &mut usize) -> Result<(), String> {
    let size = grid
        .columns
        .iter()
        .fold(std::mem::size_of::<Grid>(), |size, name| {
            size.saturating_add(std::mem::size_of::<String>())
                .saturating_add(name.len())
        });
    if count >= 128 || retained.saturating_add(size) > BYTE_LIMIT {
        return Err("SQL Server script exceeds 128 result sets or the 16 MiB retained-result budget. The current batch completed; later batches were not sent. Verify writes before retrying.".into());
    }
    *retained += size;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn script_headers_and_empty_grids_share_one_budget() {
        let grid = Grid {
            columns: vec!["column".repeat(100)],
            ..Default::default()
        };
        let mut retained = 0;
        retain_header(&grid, 0, &mut retained).unwrap();
        assert!(retained > 600);
        assert!(retain_header(&grid, 128, &mut retained).is_err());
        retained = BYTE_LIMIT - 10;
        let before = retained;
        assert!(retain_header(&grid, 1, &mut retained).is_err());
        assert_eq!(retained, before);
    }
    #[test]
    fn safe_mode_checks_entire_batches_and_sequence_side_effects() {
        assert!(read_only("WITH c AS (SELECT 1 AS n) SELECT * FROM c;").is_ok());
        for sql in [
            "SELECT * INTO new_table FROM t",
            "SELECT NEXT VALUE FOR seq",
            "SELECT 1; DELETE FROM t",
            "EXEC proc",
            "SELECT dbo.side_effect()",
            "SELECT [side_effect]()",
            "SELECT * FROM OPENROWSET('x','y','z')",
        ] {
            assert!(read_only(sql).is_err(), "{sql}");
        }
        assert!(read_only("SELECT 'DELETE' AS [value]; SELECT 2;").is_ok());
    }
    #[test]
    fn transaction_state_and_identifiers_are_conservative() {
        assert_eq!(state(Some(-1), Some(1)), TransactionState::Failed);
        assert_eq!(state(Some(1), Some(2)), TransactionState::Active);
        assert_eq!(state(Some(0), Some(0)), TransactionState::Idle);
        assert_eq!(state(None, None), TransactionState::Disconnected);
        assert_eq!(quote("a]; DROP TABLE x"), "[a]]; DROP TABLE x]");
    }
}
