//! Document sessions and explicitly reviewed mutations, owned by a background thread.
//! No ping precedes a query. Elasticsearch catalogs/search each use one HTTP exchange;
//! MongoDB uses its pooled native driver (discovery/authentication on first use).
use crate::document_connection::{Authentication, Credentials, Engine, Settings};
use crate::document_mutation::{self as mutation, Kind, Mutation, Outcome, Revision, Target};
#[path = "document_index_backend.rs"]
mod index_backend;
#[path = "document_resource_backend.rs"]
mod resource_backend;
use serde_json::Value;
#[cfg(test)]
use serde_json::json;
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

pub const MAX_DOCUMENTS: usize = 500;
const MAX_BYTES: usize = 16 * 1024 * 1024;
const MAX_CATALOG: usize = 10_000;
const TIMEOUT: Duration = Duration::from_secs(30);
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
    fn cancelled() -> Self {
        Self {
            message:
                "Cancelled. An already dispatched read may finish on the server within its timeout."
                    .into(),
            cancelled: true,
        }
    }
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for Error {}
type Result<T> = std::result::Result<T, Error>;
#[derive(Clone, Debug, Default)]
pub struct Catalog {
    pub collections: Vec<String>,
    pub truncated: bool,
}
#[derive(Clone, Debug)]
pub struct Document {
    pub id: String,
    pub collection: String,
    pub field_count: Option<usize>,
    pub preview: String,
    pub json: Arc<str>,
    pub revision: Option<Revision>,
}
#[derive(Clone, Debug, Default)]
pub struct Page {
    pub documents: Vec<Document>,
    pub total: Option<u64>,
    pub total_exact: bool,
    pub has_more: bool,
    pub warnings: Vec<String>,
    pub elapsed: Duration,
}
#[derive(Clone, Debug)]
pub struct Query {
    pub collection: String,
    pub text: String,
    pub offset: u64,
    pub limit: usize,
}
impl Query {
    fn validate(&self) -> Result<()> {
        if self.collection.is_empty()
            || self.collection.len() > 1024
            || self.collection.chars().any(char::is_control)
        {
            return Err(Error::message("Choose a valid index or collection"));
        }
        if !(1..=MAX_DOCUMENTS).contains(&self.limit) {
            return Err(Error::message("Page size must be between 1 and 500"));
        }
        if self.text.len() > 256 * 1024 {
            return Err(Error::message("Query exceeds the 256 KiB editor limit"));
        }
        if self.offset > 1_000_000 {
            return Err(Error::message(
                "Offset exceeds the browsing limit; narrow the filter",
            ));
        }
        Ok(())
    }
}
fn check(cancel: &AtomicBool) -> Result<()> {
    if cancel.load(Ordering::Relaxed) {
        Err(Error::cancelled())
    } else {
        Ok(())
    }
}

pub enum Session {
    Elasticsearch(Box<Elastic>),
    MongoDb(Mongo),
}
pub struct Elastic {
    client: crate::backend_http::Transport,
    endpoint: reqwest::Url,
    settings: Settings,
    credentials: Credentials,
}
pub struct Mongo {
    database: mongodb::Database,
    runtime: tokio::runtime::Runtime,
    active: Arc<AtomicBool>,
}
impl Session {
    pub fn connect(settings: Settings, credentials: Credentials) -> Result<Self> {
        settings.validate().map_err(Error::message)?;
        match settings.engine {
            Engine::Elasticsearch => {
                let mut endpoint = reqwest::Url::parse(&settings.endpoint)
                    .map_err(|_| Error::message("Invalid Elasticsearch endpoint"))?;
                if endpoint.host_str().is_none()
                    || !endpoint.username().is_empty()
                    || endpoint.password().is_some()
                {
                    return Err(Error::message(
                        "Endpoint must have a host and no credentials",
                    ));
                }
                endpoint.set_path(&format!("{}/", endpoint.path().trim_end_matches('/')));
                let client = crate::backend_http::Transport::new()
                    .map_err(|_| Error::message("Unable to initialize HTTPS transport"))?;
                Ok(Self::Elasticsearch(Box::new(Elastic {
                    client,
                    endpoint,
                    settings,
                    credentials,
                })))
            }
            Engine::MongoDb => {
                let runtime = tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(1)
                    .enable_all()
                    .build()
                    .map_err(|_| Error::message("Unable to initialize MongoDB runtime"))?;
                let mut options = runtime
                    .block_on(async {
                        tokio::time::timeout(
                            Duration::from_secs(8),
                            mongodb::options::ClientOptions::parse(&settings.endpoint),
                        )
                        .await
                    })
                    .map_err(|_| Error::message("MongoDB DNS discovery timed out"))?
                    .map_err(|_| Error::message("Invalid MongoDB URI or DNS discovery failure"))?;
                options.connect_timeout = Some(Duration::from_secs(8));
                options.server_selection_timeout = Some(Duration::from_secs(8));
                options.max_pool_size = Some(2);
                options.min_pool_size = Some(0);
                options.retry_reads = Some(false);
                options.retry_writes = Some(false);
                options.app_name = Some("Rustable".into());
                if settings.authentication == Authentication::Password {
                    options.credential = Some(
                        mongodb::options::Credential::builder()
                            .username(Some(settings.username))
                            .password(Some(credentials.secret.clone()))
                            .source(Some(settings.auth_database))
                            .build(),
                    );
                }
                let client = {
                    let _guard = runtime.enter();
                    mongodb::Client::with_options(options)
                }
                .map_err(|_| Error::message("Unable to initialize MongoDB client"))?;
                Ok(Self::MongoDb(Mongo {
                    database: client.database(&settings.database),
                    runtime,
                    active: Arc::new(AtomicBool::new(false)),
                }))
            }
        }
    }
    pub fn collections(&mut self, cancel: &AtomicBool) -> Result<Catalog> {
        check(cancel)?;
        let mut catalog = match self {
            Self::Elasticsearch(session) => {
                // Resolve-index is a structured API (CAT is intended for humans).
                let bytes = session.request(&["_resolve", "index", "*"], None, cancel)?;
                let value: Value = serde_json::from_slice(&bytes)
                    .map_err(|_| Error::message("Server returned invalid JSON"))?;
                let mut names = std::collections::BTreeSet::new();
                let mut truncated = false;
                for key in ["indices", "aliases", "data_streams"] {
                    if let Some(items) = value[key].as_array() {
                        for item in items {
                            if let Some(name) = item["name"].as_str() {
                                catalog_name(name)?;
                                if names.len() < MAX_CATALOG {
                                    names.insert(name.to_owned());
                                } else if !names.contains(name) {
                                    truncated = true;
                                }
                            }
                        }
                    }
                }
                Catalog {
                    truncated,
                    collections: names.into_iter().take(MAX_CATALOG).collect(),
                }
            }
            Self::MongoDb(session) => session.catalog(cancel)?,
        };
        check(cancel)?;
        catalog.collections.sort_unstable();
        Ok(catalog)
    }
    pub fn query(&mut self, query: &Query, cancel: &AtomicBool) -> Result<Page> {
        check(cancel)?;
        query.validate()?;
        let start = Instant::now();
        let mut page = match self {
            Self::Elasticsearch(session) => session.query(query, cancel)?,
            Self::MongoDb(session) => session.query(query, cancel)?,
        };
        check(cancel)?;
        page.elapsed = start.elapsed();
        Ok(page)
    }
}
fn mongo_error(error: mongodb::error::Error) -> Error {
    // Avoid echoing a URI, filter value, or server-generated document into diagnostics.
    Error::message(
        if matches!(
            *error.kind,
            mongodb::error::ErrorKind::ServerSelection { .. }
        ) {
            "MongoDB server selection failed; check host, TLS, and replica set"
        } else {
            "MongoDB operation failed; check credentials, permissions, and query syntax"
        },
    )
}
// RawValue keeps numeric lexemes intact without enabling arbitrary_precision globally.
#[derive(serde::Deserialize)]
struct RawSearch<'a> {
    #[serde(borrow)]
    hits: RawHits<'a>,
    #[serde(default)]
    timed_out: bool,
    #[serde(default)]
    terminated_early: bool,
    #[serde(rename = "_shards")]
    shards: Option<Value>,
    #[serde(borrow)]
    aggregations: Option<&'a serde_json::value::RawValue>,
}
#[derive(serde::Deserialize)]
struct RawHits<'a> {
    total: Option<Value>,
    #[serde(borrow, deserialize_with = "bounded_raw_hits")]
    hits: Vec<&'a serde_json::value::RawValue>,
}
fn bounded_raw_hits<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Vec<&'de serde_json::value::RawValue>, D::Error> {
    struct Hits;
    impl<'de> serde::de::Visitor<'de> for Hits {
        type Value = Vec<&'de serde_json::value::RawValue>;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("at most 500 search hits")
        }
        fn visit_seq<A: serde::de::SeqAccess<'de>>(
            self,
            mut seq: A,
        ) -> std::result::Result<Self::Value, A::Error> {
            let mut hits = Vec::new();
            while let Some(hit) = seq.next_element()? {
                if hits.len() >= MAX_DOCUMENTS {
                    return Err(serde::de::Error::custom("too many search hits"));
                }
                hits.push(hit);
            }
            Ok(hits)
        }
    }
    deserializer.deserialize_seq(Hits)
}
#[derive(serde::Deserialize)]
struct RawHit<'a> {
    #[serde(default, rename = "_id")]
    id: String,
    #[serde(rename = "_index")]
    index: Option<String>,
    #[serde(
        default,
        borrow,
        rename = "_source",
        deserialize_with = "present_raw_source"
    )]
    source: Option<&'a serde_json::value::RawValue>,
    #[serde(borrow)]
    fields: Option<&'a serde_json::value::RawValue>,
    #[serde(rename = "_seq_no")]
    sequence: Option<i64>,
    #[serde(rename = "_primary_term")]
    primary_term: Option<u64>,
    #[serde(rename = "_routing")]
    routing: Option<String>,
}
fn present_raw_source<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Option<&'de serde_json::value::RawValue>, D::Error> {
    serde::Deserialize::deserialize(deserializer).map(Some)
}

fn elastic_search_body(query: &Query) -> Result<String> {
    let mut object: std::collections::BTreeMap<String, Box<serde_json::value::RawValue>> =
        serde_json::from_str(&query.text).map_err(|e| {
            Error::message(format!(
                "Enter a JSON search object (line {}, column {})",
                e.line(),
                e.column()
            ))
        })?;
    if object.contains_key("pit") || object.contains_key("search_after") {
        return Err(Error::message(
            "Point-in-time and search_after queries require cursor browsing and are not supported here",
        ));
    }
    for (key, value) in [
        ("seq_no_primary_term", "true".into()),
        ("size", query.limit.to_string()),
        ("from", query.offset.to_string()),
        ("timeout", "\"25s\"".into()),
        ("track_total_hits", "10000".into()),
    ] {
        object.insert(
            key.into(),
            serde_json::value::RawValue::from_string(value).expect("controlled JSON literal"),
        );
    }
    if !object.contains_key("_source") {
        object.insert(
            "_source".into(),
            serde_json::value::RawValue::from_string("true".into()).unwrap(),
        );
    }
    let mut stored: Vec<String> = match object.get("stored_fields") {
        None => Vec::new(),
        Some(raw) => serde_json::from_str(raw.get())
            .or_else(|_| serde_json::from_str::<String>(raw.get()).map(|value| vec![value]))
            .map_err(|_| Error::message("stored_fields must be a field name or list"))?,
    };
    if !stored.iter().any(|field| field == "_routing") {
        stored.push("_routing".into());
    }
    object.insert(
        "stored_fields".into(),
        serde_json::value::RawValue::from_string(serde_json::to_string(&stored).unwrap()).unwrap(),
    );
    serde_json::to_string(&object).map_err(|_| Error::message("Unable to encode search JSON"))
}
fn raw_document(id: String, collection: String, raw: &str) -> Result<Document> {
    // Inspect only borrowed top-level values; never parse source numbers into floats.
    struct Fields;
    impl<'de> serde::de::Visitor<'de> for Fields {
        type Value = (usize, Vec<(String, &'de serde_json::value::RawValue)>);
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("a document object")
        }
        fn visit_map<A: serde::de::MapAccess<'de>>(
            self,
            mut map: A,
        ) -> std::result::Result<Self::Value, A::Error> {
            let mut count = 0usize;
            let mut fields = Vec::new();
            let mut useful = Vec::new();
            while let Some((key, value)) =
                map.next_entry::<String, &'de serde_json::value::RawValue>()?
            {
                count += 1;
                if key.len() <= 1024
                    && ["name", "title", "label", "email", "status"].contains(&key.as_str())
                    && useful.len() < 5
                {
                    useful.push((key, value));
                } else if key != "_id" && key.len() <= 1024 && fields.len() < 8 {
                    fields.push((key, value));
                }
            }
            useful.extend(fields);
            Ok((count, useful))
        }
    }
    struct Preview<'a>(&'a [(String, &'a serde_json::value::RawValue)]);
    impl serde::Serialize for Preview<'_> {
        fn serialize<S: serde::Serializer>(
            &self,
            serializer: S,
        ) -> std::result::Result<S::Ok, S::Error> {
            use serde::ser::SerializeMap;
            let mut map = serializer.serialize_map(None)?;
            for (key, value) in self.0 {
                map.serialize_entry(key, value)?;
            }
            map.end()
        }
    }
    let (field_count, preview) = if raw.trim_start().starts_with('{') {
        let mut parser = serde_json::Deserializer::from_str(raw);
        let (count, fields) = serde::Deserializer::deserialize_map(&mut parser, Fields)
            .map_err(|_| Error::message("Invalid document JSON"))?;
        (Some(count), serialized_preview(&Preview(&fields)))
    } else {
        let value: &serde_json::value::RawValue =
            serde_json::from_str(raw).map_err(|_| Error::message("Invalid document JSON"))?;
        (None, serialized_preview(value))
    };
    let json = crate::redis_value::pretty_json(raw.as_bytes()).unwrap_or_else(|_| raw.to_owned());
    Ok(Document {
        id,
        collection,
        field_count,
        preview,
        json: json.into(),
        revision: None,
    })
}

impl Elastic {
    fn request(
        &self,
        segments: &[&str],
        body: Option<String>,
        cancel: &AtomicBool,
    ) -> Result<Vec<u8>> {
        check(cancel)?;
        let mut url = self.endpoint.clone();
        {
            let mut path = url
                .path_segments_mut()
                .map_err(|_| Error::message("Endpoint cannot contain path segments"))?;
            path.pop_if_empty();
            for segment in segments {
                path.push(segment);
            }
        }
        let mut request = if let Some(body) = body {
            self.client
                .client
                .post(url)
                .header("Content-Type", "application/json")
                .body(body)
        } else {
            self.client.client.get(url)
        };
        request = match self.settings.authentication {
            Authentication::None => request,
            Authentication::Password => {
                request.basic_auth(&self.settings.username, Some(&self.credentials.secret))
            }
            Authentication::ApiKey => {
                let mut header = reqwest::header::HeaderValue::from_str(&format!(
                    "ApiKey {}",
                    self.credentials.secret
                ))
                .map_err(|_| Error::message("Invalid API key header"))?;
                header.set_sensitive(true);
                request.header("Authorization", header)
            }
        };
        let response = self
            .client
            .send(request, cancel, TIMEOUT, Duration::ZERO, MAX_BYTES)
            .map_err(|error| match error {
                crate::backend_http::Error::Cancelled => Error::cancelled(),
                crate::backend_http::Error::TooLarge => Error::message(
                    "Response exceeds 16 MiB; reduce page size or select fewer fields",
                ),
                crate::backend_http::Error::Timeout => {
                    Error::message("Elasticsearch request timed out")
                }
                crate::backend_http::Error::Transport => Error::message(
                    "Elasticsearch connection failed; check endpoint, TLS, and credentials",
                ),
            })?;
        let status = response.status;
        let bytes = response.bytes;
        if !status.is_success() {
            let hint = match status.as_u16() {
                401 => "authentication required or invalid",
                403 => "insufficient index privileges",
                404 => "index or endpoint not found",
                429 => "server is busy; retry manually",
                _ => "check query syntax and server logs",
            };
            return Err(Error::message(format!(
                "Elasticsearch HTTP {}: {hint}",
                status.as_u16()
            )));
        }
        Ok(bytes)
    }
    fn query(&self, query: &Query, cancel: &AtomicBool) -> Result<Page> {
        if query.offset + query.limit as u64 > 10_000 {
            return Err(Error::message(
                "Elasticsearch offset browsing is limited to 10,000 hits; narrow your query",
            ));
        }
        let body = elastic_search_body(query)?;
        let body_fields: std::collections::BTreeMap<String, &serde_json::value::RawValue> =
            serde_json::from_str(&body).map_err(|_| Error::message("Invalid prepared search"))?;
        let complete = body_fields
            .get("_source")
            .is_none_or(|value| value.get() == "true");
        let bytes = self.request(&[&query.collection, "_search"], Some(body), cancel)?;
        let response: RawSearch = serde_json::from_slice(&bytes)
            .map_err(|_| Error::message("Server returned invalid or excessive search JSON"))?;
        let hits = &response.hits.hits;
        let total = response
            .hits
            .total
            .as_ref()
            .and_then(|total| total.as_u64().or_else(|| total["value"].as_u64()));
        let failed_shards = response
            .shards
            .as_ref()
            .and_then(|value| value["failed"].as_u64())
            .unwrap_or(0)
            > 0;
        let partial = response.terminated_early || response.timed_out || failed_shards;
        let total_exact = response
            .hits
            .total
            .as_ref()
            .is_some_and(|total| total.is_u64() || total["relation"] == "eq")
            && !partial;
        let mut documents = Vec::with_capacity(hits.len().min(query.limit));
        let mut retained = MAX_DOCUMENTS * std::mem::size_of::<Document>();
        for hit in hits.iter().take(query.limit) {
            check(cancel)?;
            let hit: RawHit = serde_json::from_str(hit.get())
                .map_err(|_| Error::message("Invalid search hit"))?;
            let raw = hit
                .source
                .or(hit.fields)
                .map_or("null", serde_json::value::RawValue::get);
            let revision = hit
                .sequence
                .filter(|sequence| *sequence >= 0)
                .zip(hit.primary_term.filter(|term| *term > 0))
                .map(|(sequence, primary_term)| Revision::Elastic {
                    sequence: sequence as u64,
                    primary_term,
                    routing: hit.routing,
                    complete: complete && hit.source.is_some(),
                });
            let mut doc = raw_document(
                hit.id,
                hit.index.unwrap_or_else(|| query.collection.clone()),
                raw,
            )?;
            doc.revision = revision;
            retain_document(&mut retained, &doc)?;
            documents.push(doc);
        }
        let mut warnings = Vec::new();
        if response.timed_out {
            warnings.push("Search timed out; results may be incomplete".into());
        }
        if response.terminated_early {
            warnings.push("Search terminated early; results and totals may be incomplete".into());
        }
        if failed_shards {
            warnings.push("Some shards failed; results may be incomplete".into());
        }
        if response.aggregations.is_some() {
            warnings.push(
                "This browser displays document hits; aggregation output is not displayed".into(),
            );
        }
        let may_have_more = if partial {
            // A short partial page does not prove exhaustion. Only explicit user
            // paging may request more; empty pages and the hard window still stop.
            true
        } else if total_exact {
            total.is_some_and(|n| n > query.offset + hits.len() as u64)
        } else {
            hits.len() >= query.limit
        };
        let window_exhausted = query.offset + query.limit as u64 >= 10_000;
        if window_exhausted && may_have_more {
            warnings
                .push("Reached the 10,000-hit browsing limit; narrow the query to continue".into());
        }
        let has_more = !hits.is_empty() && may_have_more && !window_exhausted;
        Ok(Page {
            documents,
            total,
            total_exact,
            has_more,
            warnings,
            ..Default::default()
        })
    }
}
// MongoDB's SDK explicitly forbids cancelling a driver future by dropping it.
// Only the JoinHandle wait is interrupted. One owned task can drain safely while
// idle; a new operation is refused until it completes, so tasks cannot accumulate.
impl Mongo {
    fn run<T, F>(
        &self,
        cancel: &AtomicBool,
        work: impl FnOnce(Arc<AtomicBool>) -> F + Send + 'static,
    ) -> Result<T>
    where
        T: Send + 'static,
        F: std::future::Future<Output = Result<T>> + Send + 'static,
    {
        check(cancel)?;
        if self
            .active
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Err(Error::message(
                "The previous MongoDB operation is still finishing. Wait briefly or reconnect before running another operation.",
            ));
        }
        struct Completion(Arc<AtomicBool>);
        impl Drop for Completion {
            fn drop(&mut self) {
                self.0.store(false, Ordering::Release);
            }
        }
        let active = self.active.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let task_stop = stop.clone();
        let task = self.runtime.spawn(async move {
            let _completion = Completion(active);
            work(task_stop).await
        });
        let outcome = self.runtime.block_on(async {
            tokio::time::timeout(
                TIMEOUT,
                crate::backend_http::interruptible(task, cancel, Duration::ZERO),
            )
            .await
        });
        match outcome {
            Ok(Ok(Ok(result))) => result,
            Ok(Ok(Err(_))) => Err(Error::message(
                "MongoDB operation worker stopped; reconnect before retrying",
            )),
            Ok(Err(_)) => {
                stop.store(true, Ordering::Relaxed);
                Err(Error::cancelled())
            }
            Err(_) => {
                stop.store(true, Ordering::Relaxed);
                Err(Error::message(
                    "MongoDB operation timed out. Its driver task is finishing; wait or reconnect before retrying.",
                ))
            }
        }
    }
    fn catalog(&self, cancel: &AtomicBool) -> Result<Catalog> {
        let database = self.database.clone();
        self.run(cancel, move |stop| async move {
            let mut cursor = database
                .list_collections()
                .batch_size(200)
                .await
                .map_err(mongo_error)?;
            let mut names = Vec::new();
            let mut bytes = 0;
            let mut truncated = false;
            while cursor.advance().await.map_err(mongo_error)? {
                check(&stop)?;
                let collection = cursor.deserialize_current().map_err(mongo_error)?;
                catalog_name(&collection.name)?;
                bytes += collection.name.len() + std::mem::size_of::<String>();
                if names.len() >= MAX_CATALOG || bytes > MAX_BYTES {
                    truncated = true;
                    break;
                }
                names.push(collection.name);
            }
            Ok(Catalog {
                collections: names,
                truncated,
            })
        })
    }
    fn query(&self, query: &Query, cancel: &AtomicBool) -> Result<Page> {
        let filter: mongodb::bson::Document = serde_json::from_str(&query.text).map_err(|e| {
            Error::message(format!(
                "Invalid MongoDB filter at line {}, column {}",
                e.line(),
                e.column()
            ))
        })?;
        let collection = self
            .database
            .collection::<mongodb::bson::Document>(&query.collection);
        let query = query.clone();
        self.run(cancel, move |stop| async move {
            let mut cursor = collection
                .find(filter)
                .skip(query.offset)
                .limit((query.limit + 1) as i64)
                .batch_size((query.limit + 1) as u32)
                .max_time(Duration::from_secs(25))
                .await
                .map_err(mongo_error)?;
            let mut page = Page::default();
            page.documents.reserve_exact(query.limit);
            let mut bytes = MAX_DOCUMENTS * std::mem::size_of::<Document>();
            while cursor.advance().await.map_err(mongo_error)? {
                check(&stop)?;
                let bson = cursor.deserialize_current().map_err(mongo_error)?;
                if page.documents.len() == query.limit {
                    page.has_more = true;
                    break;
                }
                let value = mongodb::bson::Bson::Document(bson).into_canonical_extjson();
                let id = mongo_document_id(&value);
                let mongo_id: Arc<str> = value
                    .get("_id")
                    .ok_or_else(|| Error::message("MongoDB document has no _id"))?
                    .to_string()
                    .into();
                let mut document = document(id, query.collection.clone(), value);
                document.revision = Some(Revision::Mongo {
                    original: document.json.clone(),
                    id: mongo_id,
                });
                retain_document(&mut bytes, &document)?;
                page.documents.push(document);
            }
            Ok(page)
        })
    }
}

// Account for the prepared representation we actually retain, including cached
// preview, identifiers and Arc storage. Callers reserve the bounded node-vector budget.
fn retain_document(bytes: &mut usize, document: &Document) -> Result<()> {
    *bytes = bytes
        .saturating_add(document.json.len())
        .saturating_add(document.preview.capacity())
        .saturating_add(document.id.capacity())
        .saturating_add(document.collection.capacity())
        .saturating_add(2 * std::mem::size_of::<usize>());
    *bytes = bytes.saturating_add(match &document.revision {
        Some(Revision::Elastic { routing, .. }) => routing.as_ref().map_or(0, String::capacity),
        // The original source shares document.json; only the typed ID is separate.
        Some(Revision::Mongo { id, .. }) => id.len() + 2 * std::mem::size_of::<usize>(),
        None => 0,
    });
    if *bytes > MAX_BYTES {
        Err(Error::message(
            "Prepared results exceed 16 MiB; narrow the query or select fewer fields",
        ))
    } else {
        Ok(())
    }
}

/// Pretty-print within a linear memory budget; deeply nested documents can
/// otherwise expand indentation by orders of magnitude. Compact JSON is lossless.
pub(crate) fn display_json(value: &Value, compact: String) -> String {
    struct Bounded {
        bytes: Vec<u8>,
        limit: usize,
    }
    impl std::io::Write for Bounded {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            if self.bytes.len().saturating_add(bytes.len()) > self.limit {
                return Err(std::io::Error::other("formatted JSON budget"));
            }
            self.bytes.extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let limit = compact
        .len()
        .saturating_mul(2)
        .saturating_add(1024)
        .min(1024 * 1024);
    if compact.len() > limit {
        return compact;
    }
    let mut writer = Bounded {
        bytes: Vec::with_capacity(compact.len()),
        limit,
    };
    if serde_json::to_writer_pretty(&mut writer, value).is_ok() {
        String::from_utf8(writer.bytes).unwrap_or(compact)
    } else {
        compact
    }
}

pub(crate) fn mongo_document_id(value: &Value) -> String {
    let Some(id) = value.get("_id") else {
        return String::new();
    };
    if let Some(object) = id.as_object()
        && object.len() == 1
        && let Some(hex) = object.get("$oid").and_then(Value::as_str)
        && hex.len() == 24
        && hex.bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        return hex.to_owned();
    }
    id.as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| id.to_string())
}

fn document_preview(value: &Value) -> String {
    struct Preview<'a>(&'a Value);
    impl serde::Serialize for Preview<'_> {
        fn serialize<S: serde::Serializer>(
            &self,
            serializer: S,
        ) -> std::result::Result<S::Ok, S::Error> {
            use serde::ser::SerializeMap;
            let Some(object) = self.0.as_object() else {
                return serde::Serialize::serialize(self.0, serializer);
            };
            let mut map = serializer.serialize_map(None)?;
            const USEFUL: [&str; 5] = ["name", "title", "label", "email", "status"];
            for key in USEFUL {
                if let Some(value) = object.get(key) {
                    map.serialize_entry(key, value)?;
                }
            }
            for (key, value) in object {
                if key != "_id" && !USEFUL.contains(&key.as_str()) {
                    map.serialize_entry(key, value)?;
                }
            }
            map.end()
        }
    }
    serialized_preview(&Preview(value))
}

pub(crate) fn serialized_preview(value: &(impl serde::Serialize + ?Sized)) -> String {
    struct Prefix(Vec<u8>);
    impl std::io::Write for Prefix {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            let count = bytes.len().min(724usize.saturating_sub(self.0.len()));
            self.0.extend_from_slice(&bytes[..count]);
            if count < bytes.len() {
                return Err(std::io::Error::other("preview complete"));
            }
            Ok(count)
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut writer = Prefix(Vec::with_capacity(724));
    let stopped = serde_json::to_writer(&mut writer, value).is_err();
    let text = String::from_utf8_lossy(&writer.0);
    let mut preview: String = text.chars().take(180).collect();
    if stopped || text.chars().nth(180).is_some() {
        preview.push('…');
    }
    preview
}

pub(crate) fn document(id: String, collection: String, value: Value) -> Document {
    let compact = value.to_string();
    let preview = document_preview(&value);
    let json = display_json(&value, compact);
    Document {
        id,
        collection,
        field_count: value.as_object().map(|object| object.len()),
        preview,
        json: json.into(),
        revision: None,
    }
}

/// One bounded request slot; old responses carry their request ID so callers can
/// discard stale results. Cancellation is cooperative between bounded network calls.
pub enum Request {
    IndexPrepare(crate::document_index::Create),
    IndexCreate(crate::document_index::Create),
    ResourceDetails(String, crate::document_resource::Tab),
    ResourceValidate(crate::document_resource::Create),
    ResourceCreate(crate::document_resource::Create),
    Catalog,
    Query(Query),
    Mutate(Mutation),
    Reload(Target),
    ReconcileMongo { target: Target, json: Arc<str> },
}
pub enum Output {
    IndexReady(crate::document_index::Create, Arc<str>),
    IndexCreated(crate::document_resource::Created),
    ResourceDetails(crate::document_resource::Details),
    ResourceReady(crate::document_resource::Create),
    ResourceCreated(crate::document_resource::Created),
    Catalog(Catalog),
    Page(Page),
    Mutation(Outcome),
    Reloaded {
        target: Target,
        document: Option<Document>,
    },
}
pub struct Reply {
    pub id: u64,
    pub result: Result<Output>,
}
pub struct Worker {
    requests: mpsc::SyncSender<(u64, Request, Arc<AtomicBool>)>,
    pub replies: mpsc::Receiver<Reply>,
}
impl Worker {
    #[cfg(test)]
    pub(crate) fn test_replies() -> (Self, mpsc::SyncSender<Reply>) {
        let (requests, _) = mpsc::sync_channel(1);
        let (sender, replies) = mpsc::sync_channel(1);
        (Self { requests, replies }, sender)
    }
    pub fn spawn(
        settings: Settings,
        credentials: Credentials,
        wake: impl Fn() + Send + 'static,
    ) -> Self {
        let (requests, receiver) = mpsc::sync_channel::<(u64, Request, Arc<AtomicBool>)>(1);
        let (sender, replies) = mpsc::sync_channel(1);
        std::thread::spawn(move || {
            let mut session = Session::connect(settings, credentials);
            while let Ok((id, request, cancel)) = receiver.recv() {
                let result = match &mut session {
                    Ok(session) => match request {
                        Request::IndexPrepare(request) => check(&cancel)
                            .and_then(|()| request.spec().map_err(Error::message))
                            .map(|spec| {
                                let raw = mongodb::bson::Bson::Document(request.command(spec))
                                    .into_canonical_extjson()
                                    .to_string();
                                let json = crate::redis_value::pretty_json(raw.as_bytes())
                                    .unwrap_or(raw)
                                    .into();
                                Output::IndexReady(request, json)
                            }),
                        Request::IndexCreate(request) => {
                            Ok(Output::IndexCreated(session.index_create(request, &cancel)))
                        }
                        Request::ResourceDetails(name, tab) => session
                            .resource_details(name, tab, &cancel)
                            .map(Output::ResourceDetails),
                        Request::ResourceValidate(request) => {
                            let engine = match session {
                                Session::Elasticsearch(_) => Engine::Elasticsearch,
                                Session::MongoDb(_) => Engine::MongoDb,
                            };
                            check(&cancel)
                                .and_then(|()| request.validate(engine).map_err(Error::message))
                                .map(|()| Output::ResourceReady(request))
                        }
                        Request::ResourceCreate(request) => Ok(Output::ResourceCreated(
                            session.resource_create(request, &cancel),
                        )),
                        Request::Catalog => session.collections(&cancel).map(Output::Catalog),
                        Request::Query(query) => session.query(&query, &cancel).map(Output::Page),
                        Request::Mutate(mutation) => {
                            Ok(Output::Mutation(session.mutate(mutation, &cancel)))
                        }
                        Request::ReconcileMongo { mut target, json } => {
                            resolve_mongo_target(&mut target, &json)
                                .and_then(|()| session.reload(&target, &cancel))
                                .map(|document| Output::Reloaded { target, document })
                        }
                        Request::Reload(target) => session
                            .reload(&target, &cancel)
                            .map(|document| Output::Reloaded { target, document }),
                    },
                    Err(error) => Err(error.clone()),
                };
                if sender.send(Reply { id, result }).is_err() {
                    break;
                }
                wake();
            }
        });
        Self { requests, replies }
    }
    pub fn submit(&self, id: u64, request: Request, cancel: Arc<AtomicBool>) -> bool {
        self.requests.try_send((id, request, cancel)).is_ok()
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn elastic_numeric_literals_survive_request_response_and_copy() {
        let source = r#"{"_id":"duplicate","big":18446744073709551616123456789,"decimal":0.123456789012345678901234567890,"exponent":1.234567890123456789e+400,"tiny":-9.000000000000000001e-400,"name":"Exact"}"#;
        let query = Query {
            collection: "logs".into(),
            text: format!(r#"{{"query":{{"term":{source}}}}}"#),
            offset: 0,
            limit: 1,
        };
        let body = elastic_search_body(&query).unwrap();
        assert!(body.contains(source));
        let response =
            format!(r#"{{"hits":{{"total":1,"hits":[{{"_id":"a","_source":{source}}}]}}}}"#);
        let parsed: RawSearch = serde_json::from_str(&response).unwrap();
        let hit: RawHit = serde_json::from_str(parsed.hits.hits[0].get()).unwrap();
        let doc = raw_document(hit.id, "logs".into(), hit.source.unwrap().get()).unwrap();
        assert_eq!(doc.field_count, Some(6));
        for literal in [
            "18446744073709551616123456789",
            "0.123456789012345678901234567890",
            "1.234567890123456789e+400",
            "-9.000000000000000001e-400",
        ] {
            assert!(doc.json.contains(literal), "Copy JSON lost {literal}");
        }
        assert!(doc.preview.starts_with(r#"{"name":"Exact""#));
        assert!(!doc.preview.contains("duplicate"));
        let null_source: RawHit =
            serde_json::from_str(r#"{"_source":null,"fields":{"other":1}}"#).unwrap();
        assert_eq!(null_source.source.unwrap().get(), "null");
        let missing_source: RawHit = serde_json::from_str(r#"{"fields":{"other":1}}"#).unwrap();
        assert!(missing_source.source.is_none());
        let oversized = format!(
            r#"{{"hits":{{"hits":[{}]}}}}"#,
            vec!["{}"; MAX_DOCUMENTS + 1].join(",")
        );
        assert!(serde_json::from_str::<RawSearch>(&oversized).is_err());
        let large = format!(
            r#"{{"long":"{}","precise":1.000000000000000000001}}"#,
            "x".repeat(600_000)
        );
        assert_eq!(
            raw_document("a".into(), "logs".into(), &large)
                .unwrap()
                .json
                .as_ref(),
            large.as_str()
        );
    }
    use super::*;
    #[test]
    fn retained_budget_counts_prepared_json_not_compact_input() {
        let value = json!({"name":"Avery", "nested":{"count":1,"active":true}});
        let compact_len = value.to_string().len();
        let document = document("id".into(), "collection".into(), value);
        assert!(document.json.len() > compact_len);
        let mut near_limit = MAX_BYTES - compact_len;
        assert!(retain_document(&mut near_limit, &document).is_err());
        let mut bounded = MAX_DOCUMENTS * std::mem::size_of::<Document>();
        retain_document(&mut bounded, &document).unwrap();
        assert!(bounded >= document.json.len() + document.preview.len());
    }
    #[test]
    fn document_identifiers_and_previews_preserve_full_extended_json() {
        let value = json!({"_id":{"$oid":"507f1f77bcf86cd799439011"},"name":"Avery Chen","email":"avery@example.test","details":{"nested":true}});
        let id = mongo_document_id(&value);
        assert_eq!(id, "507f1f77bcf86cd799439011");
        let document = document(id, "customers".into(), value.clone());
        assert!(document.preview.starts_with("{\"name\":\"Avery Chen\""));
        assert!(!document.preview.contains("_id"));
        assert_eq!(
            document.field_count,
            value.as_object().map(|object| object.len())
        );
        assert_eq!(
            serde_json::from_str::<Value>(&document.json).unwrap(),
            value
        );
        for id in [
            json!({"$oid":"not-an-object-id"}),
            json!({"$oid":"507f1f77bcf86cd799439011","region":"EU"}),
            json!({"tenant":"acme","key":42}),
        ] {
            assert_eq!(
                mongo_document_id(&json!({"_id":id.clone()})),
                id.to_string()
            );
        }
        let preview = document_preview(&json!({"_id":"x","name":"🦀".repeat(10000)}));
        assert_eq!(preview.chars().count(), 181);
        assert!(preview.ends_with('…'));
        assert!(!preview.contains('�'));
    }

    #[test]
    fn cancelled_mongo_wait_does_not_drop_driver_work_or_accumulate_tasks() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let mut settings = Settings::for_engine(Engine::MongoDb);
        settings.endpoint = format!(
            "mongodb://{}/?directConnection=true",
            listener.local_addr().unwrap()
        );
        let Session::MongoDb(session) = Session::connect(settings, Credentials::default()).unwrap()
        else {
            unreachable!()
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let finish = Arc::new(AtomicBool::new(false));
        let completed = Arc::new(AtomicBool::new(false));
        let (started_tx, started_rx) = mpsc::channel();
        let flag = cancel.clone();
        let cancellation = std::thread::spawn(move || {
            started_rx.recv().unwrap();
            flag.store(true, Ordering::Relaxed);
        });
        let task_finish = finish.clone();
        let task_completed = completed.clone();
        let result = session.run(&cancel, move |_stop| async move {
            started_tx.send(()).unwrap();
            while !task_finish.load(Ordering::Relaxed) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            task_completed.store(true, Ordering::Relaxed);
            Ok(7)
        });
        assert!(result.unwrap_err().cancelled);
        assert!(
            !completed.load(Ordering::Relaxed),
            "cancel must not stop the driver future"
        );
        assert!(
            session
                .run(&AtomicBool::new(false), |_| async { Ok(8) })
                .unwrap_err()
                .message
                .contains("still finishing")
        );
        finish.store(true, Ordering::Relaxed);
        let until = Instant::now() + Duration::from_secs(1);
        while session.active.load(Ordering::Acquire) {
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(completed.load(Ordering::Relaxed));
        assert_eq!(
            session
                .run(&AtomicBool::new(false), |_| async { Ok(9) })
                .unwrap(),
            9
        );
        cancellation.join().unwrap();
    }
    #[test]
    fn bounded_queries_and_cancellation() {
        let mut query = Query {
            collection: "logs".into(),
            text: "{}".into(),
            offset: 0,
            limit: 500,
        };
        assert!(query.validate().is_ok());
        query.limit = 501;
        assert!(query.validate().is_err());
        assert!(check(&AtomicBool::new(true)).unwrap_err().cancelled);
    }
    #[test]
    fn url_segments_cannot_escape_selected_index() {
        let mut url = reqwest::Url::parse("https://example.com/proxy/").unwrap();
        {
            let mut path = url.path_segments_mut().unwrap();
            path.pop_if_empty()
                .push("logs/_delete_by_query?x=1")
                .push("_search");
        }
        assert_eq!(url.path(), "/proxy/logs%2F_delete_by_query%3Fx=1/_search");
        assert_eq!(url.query(), None);
    }
}

#[cfg(test)]
mod transport_tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader, Read, Write},
        net::TcpListener,
    };
    #[test]
    fn elastic_partial_results_and_window_end_are_explicit() {
        for (response, offset, limit, expected_more, warning) in [
            (
                r#"{"timed_out":true,"hits":{"total":{"value":1,"relation":"eq"},"hits":[{"_source":{"x":1}}]}}"#,
                0,
                100,
                true,
                "timed out",
            ),
            (
                r#"{"_shards":{"failed":1},"hits":{"total":{"value":1,"relation":"eq"},"hits":[{"_source":{"x":1}}]}}"#,
                0,
                100,
                true,
                "shards failed",
            ),
            (
                r#"{"terminated_early":true,"hits":{"total":{"value":2,"relation":"eq"},"hits":[{"_source":{"x":1}}]}}"#,
                0,
                1,
                true,
                "terminated early",
            ),
            (
                r#"{"hits":{"total":{"value":10001,"relation":"eq"},"hits":[{"_source":{"x":1}}]}}"#,
                9900,
                100,
                false,
                "10,000-hit",
            ),
            (
                r#"{"hits":{"total":{"value":200,"relation":"eq"},"hits":[]}}"#,
                0,
                100,
                false,
                "",
            ),
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let endpoint = format!("http://{}", listener.local_addr().unwrap());
            let server = std::thread::spawn(move || {
                let (stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut reader = BufReader::new(stream);
                let mut length = 0;
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if line == "\r\n" {
                        break;
                    }
                    if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = value.trim().parse::<usize>().unwrap();
                    }
                }
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                write!(
                    reader.get_mut(),
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}",
                    response.len()
                )
                .unwrap();
            });
            let mut session = Session::connect(
                Settings {
                    endpoint,
                    ..Default::default()
                },
                Credentials::default(),
            )
            .unwrap();
            let page = session
                .query(
                    &Query {
                        collection: "logs".into(),
                        text: "{}".into(),
                        offset,
                        limit,
                    },
                    &AtomicBool::new(false),
                )
                .unwrap();
            assert_eq!(page.has_more, expected_more);
            if !warning.is_empty() {
                assert!(
                    page.warnings.iter().any(|text| text.contains(warning)),
                    "{:?}",
                    page.warnings
                );
            }
            if !warning.is_empty() && warning != "10,000-hit" {
                assert!(!page.total_exact);
            }
            server.join().unwrap();
        }
    }
    #[test]
    fn elastic_catalog_and_bounded_search_each_use_one_exchange() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}/proxy", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            for index in 0..2 {
                let (stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut reader = BufReader::new(stream);
                let mut first = String::new();
                reader.read_line(&mut first).unwrap();
                let mut length = 0;
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if line == "\r\n" {
                        break;
                    }
                    if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = value.trim().parse::<usize>().unwrap();
                    }
                }
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                let response = if index == 0 {
                    assert!(first.starts_with("GET /proxy/_resolve/index/* HTTP/1.1"), "{first}");
                    json!({"indices":[{"name":"logs"}],"aliases":[{"name":"latest"}],"data_streams":[]})
                } else {
                    assert!(first.starts_with("POST /proxy/logs/_search HTTP/1.1"));
                    assert!(std::str::from_utf8(&body).unwrap().contains("18446744073709551616123456789"));
                    let body: Value = serde_json::from_slice(&body).unwrap();
                    assert_eq!(body["size"], 2); assert_eq!(body["from"], 0); assert_eq!(body["timeout"], "25s");
                    json!({"hits":{"total":{"value":3,"relation":"eq"},"hits":[{"_id":"a","_index":"logs","_source":{"message":"hello","exact":"RAW_EXACT_LITERAL"}},{"_id":"b","_index":"logs","_source":{"message":"world"}}]},"timed_out":false,"_shards":{"failed":0}})
                }.to_string().replace("\"RAW_EXACT_LITERAL\"", "18446744073709551616123456789");
                write!(reader.get_mut(), "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}", response.len()).unwrap();
            }
        });
        let mut session = Session::connect(
            Settings {
                endpoint,
                ..Default::default()
            },
            Credentials::default(),
        )
        .unwrap();
        let cancel = AtomicBool::new(false);
        assert_eq!(
            session.collections(&cancel).unwrap().collections,
            ["latest", "logs"]
        );
        let page = session
            .query(
                &Query {
                    collection: "logs".into(),
                    text: "{\"size\":100000,\"query\":{\"term\":{\"exact\":18446744073709551616123456789}}}".into(),
                    offset: 0,
                    limit: 2,
                },
                &cancel,
            )
            .unwrap();
        assert_eq!(page.documents.len(), 2);
        assert_eq!(page.total, Some(3));
        assert!(page.total_exact && page.has_more);
        assert!(page.documents[0].json.contains("hello"));
        assert!(
            page.documents[0]
                .json
                .contains("18446744073709551616123456789")
        );
        server.join().unwrap();
    }
}

#[cfg(test)]
mod live_tests {
    use super::*;
    #[test]
    #[ignore = "requires disposable MongoDB fixture and RUSTABLE_MONGODB_QA=1"]
    fn native_mongodb_catalog_find_and_error_recovery() {
        assert_eq!(
            std::env::var("RUSTABLE_MONGODB_QA").as_deref(),
            Ok("1"),
            "explicit disposable MongoDB opt-in required"
        );
        let settings = Settings {
            engine: Engine::MongoDb,
            endpoint: "mongodb://127.0.0.1:47017/?tls=false&directConnection=true".into(),
            database: "rustable_document_fixture".into(),
            username: "rustable_reader".into(),
            auth_database: "rustable_document_fixture".into(),
            authentication: Authentication::Password,
        };
        let mut session = Session::connect(
            settings.clone(),
            Credentials {
                secret: "rustable-test-only".into(),
            },
        )
        .unwrap();
        let cancel = AtomicBool::new(false);
        let catalog = session.collections(&cancel).unwrap();
        assert!(catalog.collections.iter().any(|name| name == "events"));
        assert!(
            catalog
                .collections
                .iter()
                .any(|name| name == "empty_collection")
        );
        if let Session::MongoDb(mongo) = &session {
            let build = mongo
                .runtime
                .block_on(async {
                    tokio::time::timeout(
                        TIMEOUT,
                        mongo
                            .database
                            .run_command(mongodb::bson::doc! {"buildInfo":1}),
                    )
                    .await
                })
                .unwrap()
                .unwrap();
            eprintln!(
                "Disposable MongoDB version: {}",
                build.get_str("version").unwrap()
            );
        }
        let request = Query {
            collection: "events".into(),
            text: "{\"kind\":\"fixture\"}".into(),
            offset: 0,
            limit: 2,
        };
        let first = session.query(&request, &cancel).unwrap();
        assert_eq!(first.documents.len(), 2);
        assert!(first.has_more);
        assert!(first.documents[0].json.contains("日本 🦀"));
        assert_eq!(
            serde_json::from_str::<Value>(&first.documents[0].json).unwrap()["amount"]["$numberDecimal"],
            "12345678901234567890.123456789"
        );
        assert_eq!(
            serde_json::from_str::<Value>(&first.documents[0].json).unwrap()["nested"]["optional"],
            Value::Null
        );
        let second = session
            .query(
                &Query {
                    offset: 2,
                    ..request.clone()
                },
                &cancel,
            )
            .unwrap();
        assert_ne!(first.documents[0].id, second.documents[0].id);
        let empty = session
            .query(
                &Query {
                    collection: "empty_collection".into(),
                    ..request.clone()
                },
                &cancel,
            )
            .unwrap();
        assert!(empty.documents.is_empty() && !empty.has_more);
        assert!(
            session
                .query(
                    &Query {
                        text: "{\"$unknown_fixture_operator\":1}".into(),
                        ..request.clone()
                    },
                    &cancel
                )
                .is_err()
        );
        assert_eq!(session.query(&request, &cancel).unwrap().documents.len(), 2);
        assert!(
            session
                .query(&request, &AtomicBool::new(true))
                .unwrap_err()
                .cancelled
        );
        let mut invalid = Session::connect(
            settings,
            Credentials {
                secret: "wrong-password-fixture".into(),
            },
        )
        .unwrap();
        let error = invalid.collections(&cancel).unwrap_err();
        assert!(!error.message.contains("wrong-password-fixture"));
    }
}

#[cfg(test)]
mod elastic_live_tests {
    use super::*;

    #[test]
    #[ignore = "requires authenticated disposable Elasticsearch on 127.0.0.1:49200 and RUSTABLE_ELASTIC_QA=1"]
    fn disposable_catalog_search_paging_and_authentication() {
        assert_eq!(std::env::var("RUSTABLE_ELASTIC_QA").as_deref(), Ok("1"));
        const ENDPOINT: &str = "http://127.0.0.1:49200";
        const PASSWORD: &str = "rustable-disposable-elastic-password";
        let http = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(10))
            .build()
            .unwrap();
        let call = |method: reqwest::Method, path: &str, body: Option<Value>| -> Value {
            let mut request = http
                .request(method, format!("{ENDPOINT}{path}"))
                .basic_auth("elastic", Some(PASSWORD));
            if let Some(body) = body {
                request = request
                    .header("Content-Type", "application/json")
                    .body(body.to_string());
            }
            let response = request.send().unwrap();
            let status = response.status();
            let value: Value = serde_json::from_slice(&response.bytes().unwrap()).unwrap();
            assert!(
                status.is_success(),
                "Disposable fixture setup {status}: {value}"
            );
            value
        };
        eprintln!(
            "Disposable Elasticsearch {}",
            call(reqwest::Method::GET, "/", None)["version"]["number"]
        );
        let index = format!("rustable-qa-{}", chrono::Utc::now().timestamp_millis());
        let alias = format!("{index}-alias");
        call(
            reqwest::Method::PUT,
            &format!("/{index}"),
            Some(json!({
                "settings":{"number_of_shards":1,"number_of_replicas":0},
                "mappings":{"properties":{"ordinal":{"type":"integer"},"exact":{"type":"unsigned_long"},"tag":{"type":"keyword"}}},
                "aliases":{(alias.clone()):{}}
            })),
        );
        for ordinal in 0..3 {
            call(
                reqwest::Method::PUT,
                &format!("/{index}/_doc/{ordinal}?refresh=true"),
                Some(
                    json!({"ordinal":ordinal,"exact":9007199254740993_u64,"tag":"tenant' OR '1'='1","nested":{"message":"λ"}}),
                ),
            );
        }
        let settings = Settings {
            engine: Engine::Elasticsearch,
            endpoint: ENDPOINT.into(),
            username: "elastic".into(),
            authentication: Authentication::Password,
            ..Settings::for_engine(Engine::Elasticsearch)
        };
        let mut session = Session::connect(
            settings.clone(),
            Credentials {
                secret: PASSWORD.into(),
            },
        )
        .unwrap();
        let cancel = AtomicBool::new(false);
        let catalog = session.collections(&cancel).unwrap();
        assert!(catalog.collections.contains(&index));
        assert!(catalog.collections.contains(&alias));
        let query = Query {
            collection: alias,
            text: json!({"query":{"term":{"tag":"tenant' OR '1'='1"}},"sort":[{"ordinal":"asc"}]})
                .to_string(),
            offset: 0,
            limit: 2,
        };
        let first = session.query(&query, &cancel).unwrap();
        assert_eq!(first.total, Some(3));
        assert!(first.total_exact && first.has_more);
        assert_eq!(first.documents.len(), 2);
        assert_eq!(
            serde_json::from_str::<Value>(&first.documents[0].json).unwrap()["exact"].as_u64(),
            Some(9007199254740993)
        );
        assert_eq!(
            serde_json::from_str::<Value>(&first.documents[0].json).unwrap()["nested"]["message"],
            "λ"
        );
        let last = session
            .query(
                &Query {
                    offset: 2,
                    ..query.clone()
                },
                &cancel,
            )
            .unwrap();
        assert_eq!(last.documents.len(), 1);
        assert!(!last.has_more);
        assert_eq!(
            serde_json::from_str::<Value>(&last.documents[0].json).unwrap()["ordinal"],
            2
        );
        let empty = session
            .query(
                &Query {
                    text: r#"{"query":{"term":{"tag":"absent"}}}"#.into(),
                    ..query.clone()
                },
                &cancel,
            )
            .unwrap();
        assert!(empty.documents.is_empty() && !empty.has_more);
        let mut denied = Session::connect(
            settings.clone(),
            Credentials {
                secret: "invalid-fixture-password".into(),
            },
        )
        .unwrap();
        assert!(
            denied
                .collections(&cancel)
                .unwrap_err()
                .message
                .contains("401")
        );
        let key = call(
            reqwest::Method::POST,
            "/_security/api_key",
            Some(
                json!({"name":"rustable-qa-read","role_descriptors":{"read":{"indices":[{"names":[index,query.collection],"privileges":["read","view_index_metadata"]}]}}}),
            ),
        );
        let mut token_session = Session::connect(
            Settings {
                authentication: Authentication::ApiKey,
                ..settings
            },
            Credentials {
                secret: key["encoded"].as_str().unwrap().into(),
            },
        )
        .unwrap();
        assert_eq!(
            token_session
                .query(&query, &cancel)
                .unwrap()
                .documents
                .len(),
            2
        );
        cancel.store(true, Ordering::Relaxed);
        assert!(session.query(&query, &cancel).unwrap_err().cancelled);
        call(reqwest::Method::DELETE, &format!("/{index}"), None);
        call(
            reqwest::Method::DELETE,
            "/_security/api_key",
            Some(json!({"ids":[key["id"]]})),
        );
    }
}

fn catalog_name(name: &str) -> Result<()> {
    if name.is_empty() || name.len() > 1024 || name.chars().any(char::is_control) {
        return Err(Error::message(
            "Server returned an invalid or oversized collection name",
        ));
    }
    Ok(())
}
#[cfg(test)]
mod catalog_bounds_tests {
    use super::*;
    #[test]
    fn collection_names_are_bounded_before_catalog_retention() {
        assert!(catalog_name("fixture").is_ok());
        assert!(catalog_name(&"x".repeat(1025)).is_err());
        assert!(catalog_name("bad\nname").is_err());
    }
}

impl Session {
    fn mutate(&mut self, change: Mutation, cancel: &AtomicBool) -> Outcome {
        if let Err(message) = change.validate() {
            return Outcome::Rejected(message);
        }
        if cancel.load(Ordering::Relaxed) {
            return Outcome::Rejected("Cancelled before dispatch; no change sent".into());
        }
        match self {
            Self::Elasticsearch(session) => session.mutate(change, cancel),
            Self::MongoDb(session) => session.mutate(change, cancel),
        }
    }
    fn reload(&mut self, target: &Target, cancel: &AtomicBool) -> Result<Option<Document>> {
        target.validate().map_err(Error::message)?;
        match self {
            Self::Elasticsearch(session) => session.reload(target, cancel),
            Self::MongoDb(session) => session.reload(target, cancel),
        }
    }
}
impl Document {
    pub fn target(&self) -> Target {
        Target {
            collection: self.collection.clone(),
            id: self.id.clone(),
            routing: match &self.revision {
                Some(Revision::Elastic { routing, .. }) => routing.clone(),
                _ => None,
            },
            mongo_id: match &self.revision {
                Some(Revision::Mongo { id, .. }) => Some(id.clone()),
                _ => None,
            },
        }
    }
    pub fn edit_reason(&self) -> Option<&'static str> {
        if self.json.len() > mutation::MAX_EDIT_BYTES {
            Some(
                "Editing is limited to 256 KiB. Full JSON can still be copied; no content is truncated.",
            )
        } else {
            match &self.revision {
                None => Some("Reload the document to obtain its concurrency revision"),
                Some(Revision::Elastic {
                    complete: false, ..
                }) => Some(
                    "This search returned filtered fields. Reload the full document before editing",
                ),
                _ => None,
            }
        }
    }
}
impl Elastic {
    fn target_request(
        &self,
        method: reqwest::Method,
        target: &Target,
        create: bool,
    ) -> Result<reqwest::RequestBuilder> {
        let mut url = self.endpoint.clone();
        {
            let mut path = url
                .path_segments_mut()
                .map_err(|_| Error::message("Invalid endpoint"))?;
            path.pop_if_empty()
                .push(&target.collection)
                .push(if create { "_create" } else { "_doc" })
                .push(&target.id);
        }
        if let Some(routing) = &target.routing
            && !routing.is_empty()
        {
            url.query_pairs_mut().append_pair("routing", routing);
        }
        let request = self.client.client.request(method, url);
        Ok(match self.settings.authentication {
            Authentication::None => request,
            Authentication::Password => {
                request.basic_auth(&self.settings.username, Some(&self.credentials.secret))
            }
            Authentication::ApiKey => {
                let mut header = reqwest::header::HeaderValue::from_str(&format!(
                    "ApiKey {}",
                    self.credentials.secret
                ))
                .map_err(|_| Error::message("Invalid API key header"))?;
                header.set_sensitive(true);
                request.header("Authorization", header)
            }
        })
    }
    fn mutate(&self, change: Mutation, cancel: &AtomicBool) -> Outcome {
        let method = if change.kind == Kind::Delete {
            reqwest::Method::DELETE
        } else {
            reqwest::Method::PUT
        };
        let mut request =
            match self.target_request(method, &change.target, change.kind == Kind::Create) {
                Ok(request) => request,
                Err(error) => return Outcome::Rejected(error.message),
            };
        if change.kind != Kind::Create {
            let Some(Revision::Elastic {
                sequence,
                primary_term,
                complete,
                ..
            }) = change.original
            else {
                return Outcome::Rejected(
                    "Reload Elasticsearch concurrency metadata before writing".into(),
                );
            };
            if change.kind == Kind::Replace && !complete {
                return Outcome::Rejected(
                    "Reload the full document before replacing filtered source".into(),
                );
            }
            request = request.query(&[("if_seq_no", sequence), ("if_primary_term", primary_term)]);
        }
        if change.kind != Kind::Delete {
            request = request
                .header("Content-Type", "application/json")
                .body(change.json.to_string());
        }
        if cancel.load(Ordering::Relaxed) {
            return Outcome::Rejected("Cancelled before dispatch; no change sent".into());
        }
        let response = match self
            .client
            .send(request, cancel, TIMEOUT, Duration::ZERO, MAX_BYTES)
        {
            Ok(response) => response,
            Err(_) => return Outcome::unknown(),
        };
        if response.status.as_u16() == 409 {
            return Outcome::Conflict("The document changed, was removed, or the chosen ID already exists. Reload before applying a new draft.".into());
        }
        if !response.status.is_success() {
            return if matches!(response.status.as_u16(), 400 | 401 | 403 | 404 | 413 | 429) {
                Outcome::Rejected(format!(
                    "Elasticsearch rejected the change (HTTP {}). Check document syntax, ID, routing and write privileges.",
                    response.status.as_u16()
                ))
            } else {
                Outcome::unknown()
            };
        }
        let value: Value = match serde_json::from_slice(&response.bytes) {
            Ok(value) => value,
            Err(_) => return Outcome::unknown(),
        };
        if !matches!(
            value["result"].as_str(),
            Some("created" | "updated" | "deleted")
        ) || value["_id"].as_str() != Some(&change.target.id)
        {
            return Outcome::unknown();
        }
        let mut target = change.target;
        if let Some(index) = value["_index"].as_str() {
            target.collection = index.into();
        }
        if target.validate().is_err() {
            return Outcome::unknown();
        }
        Outcome::Applied(target)
    }
    fn reload(&self, target: &Target, cancel: &AtomicBool) -> Result<Option<Document>> {
        let request = self
            .target_request(reqwest::Method::GET, target, false)?
            .query(&[("realtime", "true")]);
        let response = self
            .client
            .send(request, cancel, TIMEOUT, Duration::ZERO, MAX_BYTES)
            .map_err(|error| {
                if error == crate::backend_http::Error::Cancelled {
                    Error::cancelled()
                } else {
                    Error::message("Document reload failed; check connection and permissions")
                }
            })?;
        if response.status.as_u16() == 404 {
            return Ok(None);
        }
        if !response.status.is_success() {
            return Err(Error::message(format!(
                "Document reload failed (HTTP {})",
                response.status.as_u16()
            )));
        }
        let hit: RawHit = serde_json::from_slice(&response.bytes)
            .map_err(|_| Error::message("Invalid document response"))?;
        let source = hit.source.ok_or_else(|| {
            Error::message(
                "This index does not expose stored source; replacement editing is unavailable",
            )
        })?;
        let mut document = raw_document(
            hit.id,
            hit.index.unwrap_or_else(|| target.collection.clone()),
            source.get(),
        )?;
        document.revision = hit
            .sequence
            .filter(|sequence| *sequence >= 0)
            .zip(hit.primary_term.filter(|term| *term > 0))
            .map(|(sequence, primary_term)| Revision::Elastic {
                sequence: sequence as u64,
                primary_term,
                routing: hit.routing.or_else(|| target.routing.clone()),
                complete: true,
            });
        Ok(Some(document))
    }
}
impl Mongo {
    fn mutate(&self, change: Mutation, cancel: &AtomicBool) -> Outcome {
        use mongodb::{
            bson::{self},
            options::ReturnDocument,
        };
        if self
            .database
            .write_concern()
            .is_some_and(|concern| concern.w == Some(mongodb::options::Acknowledgment::Nodes(0)))
        {
            return Outcome::Rejected("Document edits require acknowledged writes. Remove w=0 from the MongoDB URI; stronger configured write concerns are preserved.".into());
        }
        let original = match &change.original {
            Some(Revision::Mongo { original, .. }) => match mutation::mongo_document(original) {
                Ok(document) => Some(document),
                Err(error) => return Outcome::Rejected(error),
            },
            None if change.kind == Kind::Create => None,
            _ => {
                return Outcome::Rejected(
                    "Reload the original MongoDB document before writing".into(),
                );
            }
        };
        let replacement = if change.kind == Kind::Delete {
            None
        } else {
            match mutation::mongo_document(&change.json) {
                Ok(document) => Some(document),
                Err(error) => return Outcome::Rejected(error),
            }
        };
        if let Some(replacement) = &replacement {
            let Some(id) = replacement.get("_id") else {
                return Outcome::Rejected(
                    "Keep an explicit _id in the document; it is immutable after creation".into(),
                );
            };
            if let Some(original) = &original
                && !original
                    .get("_id")
                    .is_some_and(|old| mutation::same_bson(old, id))
            {
                return Outcome::Rejected("_id is immutable; restore the original ID".into());
            }
        }
        let filter = match original.as_ref().map(mutation::mongo_filter).transpose() {
            Ok(filter) => filter,
            Err(error) => return Outcome::Rejected(error),
        };
        let mut target = change.target;
        if let Some(replacement) = &replacement {
            target.id = mongo_document_id(
                &bson::Bson::Document(replacement.clone()).into_canonical_extjson(),
            );
            target.mongo_id = Some(
                replacement
                    .get("_id")
                    .unwrap()
                    .clone()
                    .into_canonical_extjson()
                    .to_string()
                    .into(),
            );
        }
        if let Err(error) = target.validate() {
            return Outcome::Rejected(error);
        }
        let collection = self
            .database
            .collection::<bson::Document>(&target.collection);
        let dispatched = Arc::new(AtomicBool::new(false));
        let sent = dispatched.clone();
        let outcome = self.run(cancel, move |stop| async move {
            if stop.load(Ordering::Relaxed) {
                return Ok(Outcome::Rejected("Cancelled before dispatch".into()));
            }
            sent.store(true, Ordering::Relaxed);
            let result: std::result::Result<bool, mongodb::error::Error> = match change.kind {
                Kind::Create => collection
                    .insert_one(replacement.unwrap())
                    .await
                    .map(|_| true),
                Kind::Replace => collection
                    .find_one_and_replace(filter.unwrap(), replacement.unwrap())
                    .collation(
                        mongodb::options::Collation::builder()
                            .locale("simple".to_owned())
                            .build(),
                    )
                    .return_document(ReturnDocument::After)
                    .await
                    .map(|document| document.is_some()),
                Kind::Delete => collection
                    .find_one_and_delete(filter.unwrap())
                    .collation(
                        mongodb::options::Collation::builder()
                            .locale("simple".to_owned())
                            .build(),
                    )
                    .await
                    .map(|document| document.is_some()),
            };
            Ok(match result {
                Ok(true) => Outcome::Applied(target),
                Ok(false) => Outcome::Conflict(
                    "The original document no longer matches. Reload before applying a new draft."
                        .into(),
                ),
                Err(error) => mongo_write_error(error),
            })
        });
        match outcome {
            Ok(outcome) => outcome,
            Err(error) if !dispatched.load(Ordering::Relaxed) => Outcome::Rejected(error.message),
            Err(_) => Outcome::unknown(),
        }
    }
    fn reload(&self, target: &Target, cancel: &AtomicBool) -> Result<Option<Document>> {
        let id: mongodb::bson::Bson =
            serde_json::from_str(target.mongo_id.as_deref().ok_or_else(|| {
                Error::message("MongoDB ID type is unavailable; run the query again")
            })?)
            .map_err(|_| Error::message("Invalid MongoDB document ID"))?;
        let name = target.collection.clone();
        let collection = self
            .database
            .collection_with_options::<mongodb::bson::Document>(
                &name,
                mongodb::options::CollectionOptions::builder()
                    .selection_criteria(mongodb::options::SelectionCriteria::ReadPreference(
                        mongodb::options::ReadPreference::Primary,
                    ))
                    .build(),
            );
        self.run(cancel, move |stop| async move {
            check(&stop)?;
            let result = collection
                .find_one(mongodb::bson::doc! {"_id":id})
                .max_time(Duration::from_secs(25))
                .await
                .map_err(mongo_error)?;
            result
                .map(|bson| {
                    let value = mongodb::bson::Bson::Document(bson).into_canonical_extjson();
                    let id: Arc<str> = value
                        .get("_id")
                        .ok_or_else(|| Error::message("Missing document ID"))?
                        .to_string()
                        .into();
                    let mut document = document(mongo_document_id(&value), name, value);
                    document.revision = Some(Revision::Mongo {
                        original: document.json.clone(),
                        id,
                    });
                    Ok(document)
                })
                .transpose()
        })
    }
}
fn mongo_write_error(error: mongodb::error::Error) -> Outcome {
    use mongodb::error::{ErrorKind, WriteFailure};
    let code = match error.kind.as_ref() {
        ErrorKind::Command(error) => Some(error.code),
        ErrorKind::Write(WriteFailure::WriteError(error)) => Some(error.code),
        _ => None,
    };
    match code {
        Some(11000) => Outcome::Conflict("A document with this ID or unique key already exists. Reload and choose a distinct ID.".into()),
        Some(2 | 9 | 13 | 18 | 121) => Outcome::Rejected("MongoDB rejected the change. Check Extended JSON, document validation, and write privileges.".into()),
        _ => Outcome::unknown(),
    }
}

fn resolve_mongo_target(target: &mut Target, source: &str) -> Result<()> {
    let document = mutation::mongo_document(source).map_err(Error::message)?;
    let id = document
        .get("_id")
        .ok_or_else(|| Error::message("An explicit _id is required to reconcile this draft"))?;
    target.mongo_id = Some(id.clone().into_canonical_extjson().to_string().into());
    target.id =
        mongo_document_id(&mongodb::bson::Bson::Document(document).into_canonical_extjson());
    target.validate().map_err(Error::message)
}
#[cfg(test)]
#[path = "document_mutation_tests.rs"]
mod mutation_tests;
