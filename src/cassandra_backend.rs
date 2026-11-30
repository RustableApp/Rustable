//! Native Cassandra partition reads with a bounded owned column catalog.
//! Lightweight driver metadata retains routing; warm reads reuse typed keys.
#[path = "cassandra_catalog.rs"]
mod catalog;
use crate::cassandra_connection::{Credentials, Settings};
use scylla::{
    client::{
        PoolSize, execution_profile::ExecutionProfile, session::Session as NativeSession,
        session_builder::SessionBuilder,
    },
    frame::response::result::{ColumnType, NativeType},
    policies::retry::FallthroughRetryPolicy,
    response::PagingState,
    statement::prepared::PreparedStatement,
    value::{CqlValue, Row},
};
use std::{
    collections::HashMap,
    num::NonZeroUsize,
    ops::ControlFlow,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
#[derive(Clone, Debug)]
pub struct Error {
    pub message: String,
    pub cancelled: bool,
}
impl Error {
    fn message(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            cancelled: false,
        }
    }
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
pub type Result<T> = std::result::Result<T, Error>;
#[derive(Clone, Debug)]
pub struct Key {
    pub name: String,
    pub data_type: String,
    pub supported: bool,
}
#[derive(Clone, Debug)]
pub struct Table {
    pub name: String,
    pub partition: Vec<Key>,
    pub clustering: Vec<String>,
    pub columns: usize,
}
#[derive(Clone, Debug, Default)]
pub struct Catalog {
    pub tables: Vec<Table>,
    pub truncated: bool,
}
#[derive(Clone)]
pub struct Request {
    pub table: String,
    pub values: Vec<String>,
    pub cursor: Option<PagingState>,
}
#[derive(Default)]
pub struct Page {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<String>>,
    pub previews: Vec<Vec<String>>,
    pub next: Option<PagingState>,
    pub query: String,
    pub csv: String,
    pub elapsed: Duration,
}
pub struct Session {
    runtime: tokio::runtime::Runtime,
    native: NativeSession,
    settings: Settings,
    prepared: HashMap<String, PreparedStatement>,
    schema: std::collections::BTreeMap<String, catalog::Table>,
}
impl Session {
    pub fn connect(settings: Settings, credentials: Credentials) -> Result<Self> {
        settings.validate().map_err(Error::message)?;
        if settings.username.is_empty() && !credentials.secret.is_empty() {
            return Err(Error::message(
                "Cassandra password authentication requires a username",
            ));
        }
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .map_err(|_| Error::message("Could not start Cassandra worker runtime"))?;
        let profile = ExecutionProfile::builder()
            .request_timeout(Some(Duration::from_secs(30)))
            .retry_policy(Arc::new(FallthroughRetryPolicy::new()))
            .build();
        let mut builder = SessionBuilder::new()
            .known_node(settings.address())
            .keyspaces_to_fetch([settings.keyspace.clone()])
            .fetch_full_schema_metadata(false)
            .schema_metadata_name_limits(Some((1000, 16 * 1024 * 1024)))
            .pool_size(PoolSize::PerHost(NonZeroUsize::new(1).unwrap()))
            .default_execution_profile_handle(profile.into_handle());
        if !settings.username.is_empty() {
            builder = builder.user(&settings.username, &credentials.secret);
        }
        if settings.tls {
            let mut roots = rustls::RootCertStore::empty();
            if settings.ca_file.is_empty() {
                roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
            } else {
                let file = std::fs::File::open(&settings.ca_file)
                    .map_err(|_| Error::message("Cannot open Cassandra CA file"))?;
                let mut reader = std::io::BufReader::new(file);
                for cert in rustls_pemfile::certs(&mut reader) {
                    roots
                        .add(cert.map_err(|_| Error::message("Invalid PEM certificate"))?)
                        .map_err(|_| Error::message("Invalid CA certificate"))?;
                }
                if roots.is_empty() {
                    return Err(Error::message("CA file contains no certificates"));
                }
            }
            let config = rustls::ClientConfig::builder_with_provider(Arc::new(
                rustls::crypto::ring::default_provider(),
            ))
            .with_safe_default_protocol_versions()
            .map_err(|_| Error::message("Could not configure TLS"))?
            .with_root_certificates(roots)
            .with_no_client_auth();
            builder = builder.tls_context(Some(Arc::new(config)));
        }
        let native = runtime
            .block_on(async {
                tokio::time::timeout(Duration::from_secs(30), builder.build()).await
            })
            .map_err(|_| Error::message("Cassandra connection timed out"))?
            .map_err(|error| {
                if matches!(error, scylla::errors::NewSessionError::MetadataError(
                    scylla::errors::MetadataError::FetchError(scylla::errors::MetadataFetchError {
                        error: scylla::errors::MetadataFetchErrorKind::SchemaNameBudgetExceeded, ..
                    })
                )) {
                    Error::message("Cassandra routing catalog exceeds the 1,000 table/view or 16 MiB limit; choose a smaller keyspace")
                } else {
                    Error::message("Cassandra connection failed. Check host, credentials and TLS CA/IP identity.")
                }
            })?;
        Ok(Self {
            runtime,
            native,
            settings,
            prepared: HashMap::new(),
            schema: Default::default(),
        })
    }
    fn load_schema(&mut self, cancel: &AtomicBool) -> Result<()> {
        let query = format!(
            "SELECT table_name, column_name, kind, position, type FROM system_schema.columns WHERE keyspace_name = '{}' LIMIT 128001",
            self.settings.keyspace.replace("'", "''")
        );
        let mut statement = scylla::statement::unprepared::Statement::new(query);
        statement.set_page_size(1024);
        let mut cursor = PagingState::start();
        let mut builder = catalog::Builder::default();
        let started = Instant::now();
        loop {
            check(cancel)?;
            let remaining = Duration::from_secs(30).saturating_sub(started.elapsed());
            if remaining.is_zero() {
                return Err(Error::message("Cassandra catalog timed out"));
            }
            let (result, paging) = self
                .runtime
                .block_on(async {
                    tokio::time::timeout(
                        remaining,
                        self.native.query_single_page(statement.clone(), (), cursor),
                    )
                    .await
                })
                .map_err(|_| Error::message("Cassandra catalog timed out"))?
                .map_err(|_| {
                    Error::message(
                        "Could not read Cassandra column metadata; check schema permissions",
                    )
                })?;
            check(cancel)?;
            let rows = result
                .into_rows_result()
                .map_err(|_| Error::message("Cassandra returned no column metadata"))?;
            if rows.rows_bytes_size() > 16 * 1024 * 1024 || rows.rows_num() > 1024 {
                return Err(Error::message(
                    "Cassandra metadata page exceeds the 16 MiB / 1,024 row limit",
                ));
            }
            for row in rows
                .rows::<(String, String, String, i32, String)>()
                .map_err(|_| Error::message("Invalid Cassandra column metadata"))?
            {
                check(cancel)?;
                builder.accept(
                    row.map_err(|_| Error::message("Invalid Cassandra column metadata"))?,
                )?;
            }
            match paging.into_paging_control_flow() {
                ControlFlow::Continue(next) => {
                    validate_cursor(Some(&next))?;
                    cursor = next;
                }
                ControlFlow::Break(()) => break,
            }
        }
        // Commit only a complete, validated catalog; failures preserve the old one.
        self.schema = builder.finish()?;
        self.prepared.clear();
        Ok(())
    }
    pub fn catalog(&mut self, refresh: bool, cancel: &AtomicBool) -> Result<Catalog> {
        check(cancel)?;
        if refresh {
            self.runtime
                .block_on(async {
                    tokio::time::timeout(Duration::from_secs(30), self.native.refresh_metadata())
                        .await
                })
                .map_err(|_| Error::message("Schema refresh timed out"))?
                .map_err(|_| Error::message("Could not refresh Cassandra routing metadata"))?;
        }
        if self
            .native
            .get_cluster_state()
            .get_keyspace(&self.settings.keyspace)
            .is_none()
        {
            return Err(Error::message("Keyspace not found or schema access denied"));
        }
        self.load_schema(cancel)?;
        let mut bytes = 0;
        let mut tables = Vec::with_capacity(self.schema.len());
        for (name, table) in &self.schema {
            let entry_bytes = std::mem::size_of::<Table>()
                + name.len()
                + table
                    .partition
                    .values()
                    .map(|key| key.name.len() + std::mem::size_of::<Key>() + 64)
                    .sum::<usize>()
                + table
                    .clustering
                    .values()
                    .map(|key| key.len() + std::mem::size_of::<String>())
                    .sum::<usize>();
            charge_catalog_bytes(&mut bytes, entry_bytes)?;
            tables.push(Table {
                name: name.clone(),
                columns: table.columns,
                partition: table
                    .partition
                    .values()
                    .map(|key| {
                        let typ = key.column_type();
                        Key {
                            name: key.name.clone(),
                            data_type: typ.as_ref().map_or_else(
                                || "Composite key type (unsupported)".into(),
                                key_type_label,
                            ),
                            supported: typ.as_ref().is_some_and(supported),
                        }
                    })
                    .collect(),
                clustering: table.clustering.values().cloned().collect(),
            });
        }
        Ok(Catalog {
            tables,
            truncated: false,
        })
    }
    pub fn read(&mut self, request: &Request, cancel: &AtomicBool) -> Result<Page> {
        validate_cursor(request.cursor.as_ref())?;
        check(cancel)?;
        let started = Instant::now();
        let table = self.schema.get(&request.table).ok_or_else(|| {
            Error::message("Table is absent from the cached schema. Refresh the catalog.")
        })?;
        if table.columns > 128 {
            return Err(Error::message(
                "This explorer supports tables with up to 128 columns",
            ));
        }
        if table.partition.is_empty() || request.values.len() != table.partition.len() {
            return Err(Error::message("Enter every component of the partition key"));
        }
        let values: Vec<CqlValue> = table
            .partition
            .values()
            .zip(&request.values)
            .map(|(key, value)| {
                let typ = key.column_type().ok_or_else(|| {
                    Error::message("Composite partition value types are not supported yet")
                })?;
                parse_key(&typ, value)
                    .map_err(|error| Error::message(format!("{}: {}", key.name, error.message)))
            })
            .collect::<Result<_>>()?;
        let keys: Vec<_> = table
            .partition
            .values()
            .map(|key| key.name.clone())
            .collect();
        let query = select(&self.settings.keyspace, &request.table, &keys);
        if !self.prepared.contains_key(&query) {
            let mut prepared = self
                .runtime
                .block_on(async {
                    tokio::time::timeout(
                        Duration::from_secs(30),
                        self.native.prepare(query.clone()),
                    )
                    .await
                })
                .map_err(|_| Error::message("Preparing partition query timed out"))?
                .map_err(|_| {
                    Error::message(
                        "Could not prepare partition query; refresh schema and check permissions",
                    )
                })?;
            prepared.set_page_size(100);
            prepared.set_request_timeout(Some(Duration::from_secs(30)));
            if self.prepared.len() >= 64 {
                self.prepared.clear();
            }
            self.prepared.insert(query.clone(), prepared);
        }
        check(cancel)?;
        let prepared = &self.prepared[&query];
        let (result, paging) = self
            .runtime
            .block_on(async {
                tokio::time::timeout(
                    Duration::from_secs(30),
                    self.native.execute_single_page(
                        prepared,
                        values,
                        request.cursor.clone().unwrap_or_else(PagingState::start),
                    ),
                )
                .await
            })
            .map_err(|_| Error::message("Partition read timed out"))?
            .map_err(|_| {
                Error::message("Partition read failed; check key values, permissions and schema")
            })?;
        check(cancel)?;
        let result = result
            .into_rows_result()
            .map_err(|_| Error::message("Cassandra returned no row metadata"))?;
        if result.rows_bytes_size() > 16 * 1024 * 1024 || result.rows_num() > 1000 {
            return Err(Error::message(
                "Page exceeds the 16 MiB / 1,000 row display limit",
            ));
        }
        let columns = result
            .column_specs()
            .iter()
            .map(|column| column.name().to_string())
            .collect();
        let mut page = Page {
            columns,
            query,
            next: match paging.into_paging_control_flow() {
                ControlFlow::Continue(cursor) => Some(cursor),
                ControlFlow::Break(()) => None,
            },
            ..Default::default()
        };
        validate_cursor(page.next.as_ref())?;
        for row in result
            .rows::<Row>()
            .map_err(|_| Error::message("Cannot decode Cassandra result metadata"))?
        {
            check(cancel)?;
            let row = row.map_err(|_| Error::message("Cannot decode Cassandra row"))?;
            let cells: Vec<String> = row
                .columns
                .into_iter()
                .map(|value| value.map_or_else(|| "NULL".into(), |value| value.to_string()))
                .collect();
            page.previews.push(
                cells
                    .iter()
                    .map(|value| {
                        let mut preview: String = value.chars().take(512).collect();
                        if value.chars().nth(512).is_some() {
                            preview.push('…');
                        }
                        preview
                    })
                    .collect(),
            );
            page.rows.push(cells);
        }
        let mut csv = csv::Writer::from_writer(Vec::new());
        csv.write_record(&page.columns)
            .map_err(|_| Error::message("Cannot create CSV"))?;
        for row in &page.rows {
            csv.write_record(row)
                .map_err(|_| Error::message("Cannot create CSV"))?;
        }
        page.csv = String::from_utf8(
            csv.into_inner()
                .map_err(|_| Error::message("Cannot finish CSV"))?,
        )
        .map_err(|_| Error::message("Invalid CSV text"))?;
        page.elapsed = started.elapsed();
        Ok(page)
    }
}
fn check(cancel: &AtomicBool) -> Result<()> {
    if cancel.load(Ordering::Relaxed) {
        Err(Error {
            message: "Cancelled; previously dispatched reads may finish on the server.".into(),
            cancelled: true,
        })
    } else {
        Ok(())
    }
}
fn quote(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}
pub fn select(keyspace: &str, table: &str, keys: &[String]) -> String {
    format!(
        "SELECT * FROM {}.{} WHERE {}",
        quote(keyspace),
        quote(table),
        keys.iter()
            .map(|key| format!("{} = ?", quote(key)))
            .collect::<Vec<_>>()
            .join(" AND ")
    )
}
fn supported(typ: &ColumnType<'_>) -> bool {
    matches!(
        typ,
        ColumnType::Native(
            NativeType::Ascii
                | NativeType::Text
                | NativeType::Boolean
                | NativeType::TinyInt
                | NativeType::SmallInt
                | NativeType::Int
                | NativeType::BigInt
                | NativeType::Float
                | NativeType::Double
                | NativeType::Uuid
                | NativeType::Timeuuid
                | NativeType::Inet
                | NativeType::Timestamp
                | NativeType::Blob
        )
    )
}
/// UI validation uses exactly the parser used for native bound key values.
pub(crate) fn validate_partition_value(data_type: &str, value: &str) -> Result<()> {
    let kind = catalog::native_type(data_type).ok_or_else(|| {
        Error::message("This partition-key type is not supported by the explorer")
    })?;
    parse_key(&ColumnType::Native(kind), value).map(|_| ())
}
fn parse_key(typ: &ColumnType<'_>, value: &str) -> Result<CqlValue> {
    if value.len() > 65536 {
        return Err(Error::message("Partition value exceeds 64 KiB"));
    }
    let invalid = || Error::message(format!("Enter a valid {typ} value"));
    let ColumnType::Native(kind) = typ else {
        return Err(Error::message(
            "Composite partition value types are not supported yet",
        ));
    };
    Ok(match kind {
        NativeType::Ascii => {
            if !value.is_ascii() {
                return Err(invalid());
            }
            CqlValue::Ascii(value.into())
        }
        NativeType::Text => CqlValue::Text(value.into()),
        NativeType::Boolean => CqlValue::Boolean(value.parse().map_err(|_| invalid())?),
        NativeType::TinyInt => CqlValue::TinyInt(value.parse().map_err(|_| invalid())?),
        NativeType::SmallInt => CqlValue::SmallInt(value.parse().map_err(|_| invalid())?),
        NativeType::Int => CqlValue::Int(value.parse().map_err(|_| invalid())?),
        NativeType::BigInt => CqlValue::BigInt(value.parse().map_err(|_| invalid())?),
        NativeType::Float => {
            let number: f32 = value.parse().map_err(|_| invalid())?;
            if !number.is_finite() {
                return Err(invalid());
            }
            CqlValue::Float(number)
        }
        NativeType::Double => {
            let number: f64 = value.parse().map_err(|_| invalid())?;
            if !number.is_finite() {
                return Err(invalid());
            }
            CqlValue::Double(number)
        }
        NativeType::Uuid => CqlValue::Uuid(value.parse().map_err(|_| invalid())?),
        NativeType::Timeuuid => {
            let value: scylla::value::CqlTimeuuid = value.parse().map_err(|_| invalid())?;
            if value.as_bytes()[6] >> 4 != 1 {
                return Err(invalid());
            }
            CqlValue::Timeuuid(value)
        }
        NativeType::Inet => CqlValue::Inet(value.parse().map_err(|_| invalid())?),
        NativeType::Timestamp => CqlValue::Timestamp(scylla::value::CqlTimestamp(
            chrono::DateTime::parse_from_rfc3339(value)
                .map_err(|_| invalid())?
                .timestamp_millis(),
        )),
        NativeType::Blob => {
            let text = value.strip_prefix("0x").unwrap_or(value);
            if !text.len().is_multiple_of(2) || !text.bytes().all(|c| c.is_ascii_hexdigit()) {
                return Err(invalid());
            }
            CqlValue::Blob(
                (0..text.len())
                    .step_by(2)
                    .map(|index| u8::from_str_radix(&text[index..index + 2], 16).unwrap())
                    .collect(),
            )
        }
        _ => {
            return Err(Error::message(format!(
                "Partition type {typ} is not supported by this explorer yet"
            )));
        }
    })
}
fn validate_catalog_identifier(value: &str) -> Result<()> {
    if value.len() > 1024 || value.is_empty() || value.chars().any(char::is_control) {
        return Err(Error::message(
            "Cassandra schema contains an invalid or oversized identifier",
        ));
    }
    Ok(())
}
fn charge_catalog_bytes(total: &mut usize, amount: usize) -> Result<()> {
    let next = total.saturating_add(amount);
    if next > 16 * 1024 * 1024 {
        return Err(Error::message(
            "Cassandra catalog exceeds the 16 MiB display limit",
        ));
    }
    *total = next;
    Ok(())
}
fn key_type_label(typ: &ColumnType<'_>) -> String {
    // Unsupported composite keys must not expand an arbitrarily nested UDT or
    // collection definition just to label a disabled input.
    match typ {
        ColumnType::Native(_) => typ.to_string(),
        _ => "Composite key type (unsupported)".into(),
    }
}

fn validate_cursor(cursor: Option<&PagingState>) -> Result<()> {
    if cursor
        .and_then(PagingState::as_bytes_slice)
        .is_some_and(|bytes| bytes.len() > 64 * 1024)
    {
        return Err(Error::message(
            "Cassandra paging token exceeds the 64 KiB navigation limit",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn catalog_budget_and_identifiers_fail_before_retention() {
        let mut bytes = 16 * 1024 * 1024 - 1;
        assert!(super::charge_catalog_bytes(&mut bytes, 1).is_ok());
        assert!(super::charge_catalog_bytes(&mut bytes, 1).is_err());
        assert_eq!(bytes, 16 * 1024 * 1024);
        assert!(super::validate_catalog_identifier(&"x".repeat(1025)).is_err());
        assert!(super::validate_catalog_identifier("bad\nname").is_err());
        assert!(super::validate_catalog_identifier("合法_identifier").is_ok());
        let typ = super::ColumnType::Tuple(vec![
            super::ColumnType::Native(super::NativeType::Text);
            10_000
        ]);
        assert_eq!(
            super::key_type_label(&typ),
            "Composite key type (unsupported)"
        );
    }
    #[test]
    fn oversized_paging_tokens_are_rejected() {
        assert!(super::validate_cursor(None).is_ok());
        assert!(
            super::validate_cursor(Some(&super::PagingState::new_from_raw_bytes(vec![
                0;
                64 * 1024
            ])))
            .is_ok()
        );
        assert!(
            super::validate_cursor(Some(&super::PagingState::new_from_raw_bytes(vec![
                0;
                64 * 1024
                    + 1
            ])))
            .is_err()
        );
    }
    use super::*;
    #[test]
    fn generated_partition_reads_quote_identifiers_and_bind_values() {
        let query = select("a\"b", "events", &["tenant".into(), "region".into()]);
        assert_eq!(
            query,
            "SELECT * FROM \"a\"\"b\".\"events\" WHERE \"tenant\" = ? AND \"region\" = ?"
        );
        assert!(!query.contains("ALLOW FILTERING"));
        assert!(parse_key(&ColumnType::Native(NativeType::Int), "1 OR 1=1").is_err());
        assert!(parse_key(&ColumnType::Native(NativeType::Double), "NaN").is_err());
        assert!(parse_key(&ColumnType::Native(NativeType::Blob), "0x0z").is_err());
    }
    #[test]
    #[ignore = "requires seeded isolated Cassandra fixture and RUSTABLE_CASSANDRA_QA=1"]
    fn live_disposable_routing_budget() {
        assert_eq!(std::env::var("RUSTABLE_CASSANDRA_QA").as_deref(), Ok("1"));
        let runtime = tokio::runtime::Runtime::new().unwrap();
        for limits in [(0, 16 * 1024 * 1024), (1000, 1)] {
            let result = runtime
                .block_on(async {
                    tokio::time::timeout(
                        Duration::from_secs(30),
                        SessionBuilder::new()
                            .known_node("127.0.0.1:43942")
                            .keyspaces_to_fetch(["rustable_qa"])
                            .fetch_full_schema_metadata(false)
                            .schema_metadata_name_limits(Some(limits))
                            .build(),
                    )
                    .await
                })
                .expect("Budget rejection must finish within connection deadline");
            assert!(
                matches!(
                    result,
                    Err(scylla::errors::NewSessionError::MetadataError(
                        scylla::errors::MetadataError::FetchError(
                            scylla::errors::MetadataFetchError {
                                error:
                                    scylla::errors::MetadataFetchErrorKind::SchemaNameBudgetExceeded,
                                ..
                            }
                        )
                    ))
                ),
                "Routing budget did not reject metadata for {limits:?}"
            );
        }
    }
    #[test]
    #[ignore = "requires isolated Cassandra fixture and RUSTABLE_CASSANDRA_QA=1"]
    fn live_disposable_partition_pages() {
        assert_eq!(
            std::env::var("RUSTABLE_CASSANDRA_QA").as_deref(),
            Ok("1"),
            "Explicit fixture opt-in required"
        );
        let settings = Settings {
            host: "127.0.0.1".into(),
            port: 43942,
            keyspace: "rustable_qa".into(),
            tls: false,
            ..Default::default()
        };
        let mut session = Session::connect(settings, Credentials::default()).unwrap();
        let setup = [
            "CREATE KEYSPACE IF NOT EXISTS rustable_qa WITH replication = {'class':'SimpleStrategy','replication_factor':1}",
            "CREATE TABLE IF NOT EXISTS rustable_qa.events_qa (tenant text, day text, ordinal int, payload text, PRIMARY KEY ((tenant,day),ordinal))",
            "TRUNCATE rustable_qa.events_qa",
        ];
        for query in setup {
            session
                .runtime
                .block_on(session.native.query_unpaged(query, ()))
                .unwrap();
        }
        let mut seed = String::from("BEGIN UNLOGGED BATCH ");
        for index in 0..101 {
            seed.push_str(&format!("INSERT INTO rustable_qa.events_qa (tenant,day,ordinal,payload) VALUES ('tenant'' OR ''1''=''1','2026-11-29',{index},'row {index}');"));
        }
        seed.push_str("INSERT INTO rustable_qa.events_qa (tenant,day,ordinal,payload) VALUES ('other','2026-11-29',1,'isolated'); APPLY BATCH");
        session
            .runtime
            .block_on(session.native.query_unpaged(seed, ()))
            .unwrap();
        let version = session
            .runtime
            .block_on(
                session
                    .native
                    .query_unpaged("SELECT release_version FROM system.local", ()),
            )
            .unwrap()
            .into_rows_result()
            .unwrap()
            .single_row::<(String,)>()
            .unwrap()
            .0;
        eprintln!("Disposable Cassandra server {version}");
        let cancel = AtomicBool::new(false);
        let catalog = session.catalog(true, &cancel).unwrap();
        let table = catalog
            .tables
            .iter()
            .find(|table| table.name == "events_qa")
            .unwrap();
        assert_eq!(
            table
                .partition
                .iter()
                .map(|key| key.name.as_str())
                .collect::<Vec<_>>(),
            vec!["tenant", "day"]
        );
        let request = Request {
            table: "events_qa".into(),
            values: vec!["tenant' OR '1'='1".into(), "2026-11-29".into()],
            cursor: None,
        };
        let first = session.read(&request, &cancel).unwrap();
        assert_eq!(first.rows.len(), 100);
        assert!(first.next.is_some());
        let second = session
            .read(
                &Request {
                    cursor: first.next,
                    ..request.clone()
                },
                &cancel,
            )
            .unwrap();
        assert_eq!(second.rows.len(), 1);
        assert!(second.next.is_none());
        let empty = session
            .read(
                &Request {
                    values: vec!["absent".into(), "2026-11-29".into()],
                    ..request.clone()
                },
                &cancel,
            )
            .unwrap();
        assert!(empty.rows.is_empty());
        assert_eq!(empty.columns.len(), 4);
        cancel.store(true, Ordering::Relaxed);
        assert!(matches!(session.read(&request, &cancel), Err(error) if error.cancelled));
    }
}
