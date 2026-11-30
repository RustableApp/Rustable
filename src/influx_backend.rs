//! Generated, read-only InfluxDB queries with explicit versioned transports.
//! Protocol references: docs.influxdata.com/influxdb/v2/query-data/execute-queries/influx-api/
//! and docs.influxdata.com/influxdb3/core/query-data/execute-queries/influxdb-v3-api/.
use crate::influx_connection::{Credentials, Settings, Version, validate_name};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};
const MAX_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_ROWS: usize = 1000;
const MAX_COLUMNS: usize = 128;
const MAX_SERIES: usize = 16;
fn series_label(value: String) -> String {
    if value.len() <= 512 {
        return value;
    }
    use std::hash::{Hash, Hasher};
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    value.hash(&mut hash);
    format!(
        "{}… [{:016x}]",
        value.chars().take(200).collect::<String>(),
        hash.finish()
    )
}
#[derive(Clone, Debug)]
pub struct Error {
    pub message: String,
    pub cancelled: bool,
}
impl Error {
    fn message(s: impl Into<String>) -> Self {
        Self {
            message: s.into(),
            cancelled: false,
        }
    }
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
type Result<T> = std::result::Result<T, Error>;
#[derive(Clone, Debug, Default)]
pub struct Catalog {
    pub measurements: Vec<String>,
    pub truncated: bool,
}
#[derive(Clone, Debug)]
pub struct Query {
    pub measurement: String,
    pub start: String,
    pub stop: String,
}
#[derive(Clone, Debug)]
pub struct Series {
    pub name: String,
    pub points: Vec<(i64, f64)>,
}
#[derive(Clone, Debug, Default)]
pub struct Data {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<String>>,
    pub previews: Vec<Vec<String>>,
    pub series: Vec<Series>,
    pub csv: String,
    pub query: String,
    pub truncated: bool,
    pub elapsed: Duration,
}
struct RawRow {
    fields: Vec<(String, Value)>,
    series: String,
}
pub struct Session {
    settings: Settings,
    credentials: Credentials,
    endpoint: reqwest::Url,
    http: crate::backend_http::Transport,
}
impl Session {
    pub fn connect(settings: Settings, credentials: Credentials) -> Result<Self> {
        settings.validate().map_err(Error::message)?;
        if settings.version == Version::V1InfluxQl
            && !credentials.secret.is_empty()
            && settings.username.is_empty()
        {
            return Err(Error::message(
                "InfluxDB 1 password authentication requires a username",
            ));
        }
        let mut endpoint = reqwest::Url::parse(&settings.endpoint)
            .map_err(|_| Error::message("Invalid InfluxDB endpoint"))?;
        if endpoint.host_str().is_none()
            || !endpoint.username().is_empty()
            || endpoint.password().is_some()
        {
            return Err(Error::message(
                "Endpoint needs a host and no embedded credentials",
            ));
        }
        endpoint.set_path(&format!("{}/", endpoint.path().trim_end_matches('/')));
        let http = crate::backend_http::Transport::new()
            .map_err(|_| Error::message("Could not initialize HTTPS transport"))?;
        Ok(Self {
            settings,
            credentials,
            endpoint,
            http,
        })
    }
    pub fn catalog(&self, cancel: &AtomicBool) -> Result<Catalog> {
        let query=match self.settings.version {
            Version::V1InfluxQl=>"SHOW MEASUREMENTS LIMIT 1001".into(),
            Version::V2Flux=>format!("import \"influxdata/influxdb/schema\"\nschema.measurements(bucket: {}, start: -30d) |> limit(n: 1001)",flux_string(&self.settings.database)),
            Version::V3Sql=>"SELECT table_name FROM information_schema.tables WHERE table_schema = 'iox' ORDER BY table_name LIMIT 1001".into(),
        };
        let rows = self.request(&query, cancel)?;
        let field = match self.settings.version {
            Version::V1InfluxQl => "name",
            Version::V2Flux => "_value",
            Version::V3Sql => "table_name",
        };
        let mut names: BTreeSet<String> = rows
            .into_iter()
            .filter_map(|row| {
                row.fields
                    .into_iter()
                    .find(|(key, _)| key == field)
                    .and_then(|(_, value)| value.as_str().map(str::to_owned))
            })
            .collect();
        let truncated = names.len() > MAX_ROWS;
        while names.len() > MAX_ROWS {
            names.pop_last();
        }
        Ok(Catalog {
            measurements: names.into_iter().collect(),
            truncated,
        })
    }
    pub fn query(&self, query: &Query, cancel: &AtomicBool) -> Result<Data> {
        check(cancel)?;
        let started = Instant::now();
        let sql = query_text(&self.settings, query)?;
        let rows = self.request(&sql, cancel)?;
        check(cancel)?;
        let mut data = prepare(rows)?;
        data.query = sql;
        data.elapsed = started.elapsed();
        Ok(data)
    }
    fn request(&self, query: &str, cancel: &AtomicBool) -> Result<Vec<RawRow>> {
        check(cancel)?;
        let suffix = match self.settings.version {
            Version::V1InfluxQl => "query",
            Version::V2Flux => "api/v2/query",
            Version::V3Sql => "api/v3/query_sql",
        };
        let mut url = self
            .endpoint
            .join(suffix)
            .map_err(|_| Error::message("Invalid InfluxDB endpoint path"))?;
        let mut request = match self.settings.version {
            Version::V1InfluxQl => {
                url.query_pairs_mut()
                    .append_pair("db", &self.settings.database)
                    .append_pair("q", query);
                self.http
                    .client
                    .get(url)
                    .header("Accept", "application/json")
            }
            Version::V2Flux => {
                url.query_pairs_mut()
                    .append_pair("org", &self.settings.organization);
                self.http
                    .client
                    .post(url)
                    .header("Content-Type", "application/json")
                    .header("Accept", "application/csv")
                    .body(
                        json!({
                            "query": query,
                            "type": "flux",
                            "dialect": {
                                "header": true,
                                "annotations": ["datatype", "group", "default"],
                                "dateTimeFormat": "RFC3339"
                            }
                        })
                        .to_string(),
                    )
            }
            Version::V3Sql => self
                .http
                .client
                .post(url)
                .header("Content-Type", "application/json")
                .body(json!({"db":self.settings.database,"q":query,"format":"jsonl"}).to_string()),
        };
        if !self.credentials.secret.is_empty() {
            request = match self.settings.version {
                Version::V1InfluxQl if !self.settings.username.is_empty() => {
                    request.basic_auth(&self.settings.username, Some(&self.credentials.secret))
                }
                Version::V1InfluxQl | Version::V2Flux => {
                    let mut token = reqwest::header::HeaderValue::from_str(&format!(
                        "Token {}",
                        self.credentials.secret
                    ))
                    .map_err(|_| Error::message("Invalid InfluxDB token"))?;
                    token.set_sensitive(true);
                    request.header(reqwest::header::AUTHORIZATION, token)
                }
                Version::V3Sql => request.bearer_auth(&self.credentials.secret),
            };
        }
        let response = self.http.send(request, cancel, Duration::from_secs(30), Duration::ZERO, MAX_BYTES)
            .map_err(|error| match error {
                crate::backend_http::Error::Cancelled => cancelled(),
                crate::backend_http::Error::Timeout => Error::message("InfluxDB request timed out"),
                crate::backend_http::Error::TooLarge => Error::message("Response exceeds 16 MiB. Choose a shorter time range or a more specific measurement"),
                crate::backend_http::Error::Transport => Error::message("InfluxDB connection failed; check endpoint, TLS and credentials"),
            })?;
        check(cancel)?;
        let status = response.status;
        let bytes = response.bytes;
        if !status.is_success() {
            return Err(Error::message(format!(
                "InfluxDB HTTP {}: {}",
                status.as_u16(),
                match status.as_u16() {
                    401 | 403 => "check token permissions and organization",
                    404 => "check endpoint, protocol version and database",
                    _ => "query failed; check server logs",
                }
            )));
        }
        match self.settings.version {
            Version::V1InfluxQl => parse_v1(&bytes),
            Version::V2Flux => parse_flux(&bytes),
            Version::V3Sql => parse_jsonl(&bytes),
        }
    }
}
fn cancelled() -> Error {
    Error {
        message: "Cancelled locally; the server may continue the already-dispatched read.".into(),
        cancelled: true,
    }
}
fn check(cancel: &AtomicBool) -> Result<()> {
    if cancel.load(Ordering::Relaxed) {
        Err(cancelled())
    } else {
        Ok(())
    }
}
/// Flux interpolates ${...}, unlike JSON. Escape it as well as quotes/backslashes.
fn flux_string(value: &str) -> String {
    let mut out = String::from("\"");
    let mut chars = value.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '$' if chars.peek() == Some(&'{') => out.push_str("\\$"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            other => out.push(other),
        }
    }
    out.push('"');
    out
}
fn influx_identifier(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}
fn sql_identifier(value: &str) -> String {
    format!("\"{}\"", value.replace('"', "\"\""))
}
pub fn query_text(settings: &Settings, query: &Query) -> Result<String> {
    validate_name(&query.measurement, "measurement").map_err(Error::message)?;
    let start = chrono::DateTime::parse_from_rfc3339(&query.start)
        .map_err(|_| Error::message("Start must be an RFC3339 timestamp"))?
        .with_timezone(&chrono::Utc);
    let stop = chrono::DateTime::parse_from_rfc3339(&query.stop)
        .map_err(|_| Error::message("Stop must be an RFC3339 timestamp"))?
        .with_timezone(&chrono::Utc);
    if start >= stop || stop.signed_duration_since(start) > chrono::Duration::days(366) {
        return Err(Error::message(
            "Choose a positive time range no longer than one year",
        ));
    }
    let start = start.to_rfc3339();
    let stop = stop.to_rfc3339();
    Ok(match settings.version {
        Version::V1InfluxQl => format!(
            "SELECT * FROM {} WHERE time >= '{start}' AND time < '{stop}' ORDER BY time DESC LIMIT 1001",
            influx_identifier(&query.measurement)
        ),
        Version::V2Flux => format!(
            "from(bucket: {})\n  |> range(start: time(v: {}), stop: time(v: {}))\n  |> filter(fn: (r) => r._measurement == {})\n  |> sort(columns: [\"_time\"], desc: true)\n  |> limit(n: 1001)",
            flux_string(&settings.database),
            flux_string(&start),
            flux_string(&stop),
            flux_string(&query.measurement)
        ),
        Version::V3Sql => format!(
            "SELECT * FROM {} WHERE time >= TIMESTAMP '{start}' AND time < TIMESTAMP '{stop}' ORDER BY time DESC LIMIT 1001",
            sql_identifier(&query.measurement)
        ),
    })
}
fn parse_v1(bytes: &[u8]) -> Result<Vec<RawRow>> {
    let value: Value = serde_json::from_slice(bytes)
        .map_err(|_| Error::message("InfluxDB returned invalid JSON"))?;
    if value.get("error").is_some() {
        return Err(Error::message(
            "InfluxDB rejected the query; check database and permissions",
        ));
    }
    let results = value["results"]
        .as_array()
        .ok_or_else(|| Error::message("InfluxDB response has no results"))?;
    let mut rows = Vec::new();
    for result in results {
        if result.get("error").is_some() {
            return Err(Error::message(
                "InfluxDB query failed; check database and measurement permissions",
            ));
        }
        for series in result["series"].as_array().into_iter().flatten() {
            let columns = series["columns"]
                .as_array()
                .ok_or_else(|| Error::message("Missing InfluxDB columns"))?;
            if columns.len() > MAX_COLUMNS
                || columns
                    .iter()
                    .any(|name| name.as_str().is_none_or(|name| name.len() > 256))
            {
                return Err(Error::message("Measurement exceeds 128 columns"));
            }
            let tag = series
                .get("tags")
                .map(Value::to_string)
                .map(series_label)
                .unwrap_or_default();
            for values in series["values"].as_array().into_iter().flatten() {
                if rows.len() > MAX_ROWS {
                    return Ok(rows);
                }
                let fields: Vec<(String, Value)> = columns
                    .iter()
                    .zip(values.as_array().into_iter().flatten())
                    .map(|(name, value)| (name.as_str().unwrap_or("").into(), value.clone()))
                    .collect();
                rows.push(RawRow {
                    series: series_label(format!(
                        "{tag} {}",
                        fields
                            .iter()
                            .filter(|(name, value)| name != "time" && value.is_string())
                            .map(|(name, value)| format!("{name}={value}"))
                            .collect::<Vec<_>>()
                            .join(", ")
                    )),
                    fields,
                });
            }
        }
    }
    Ok(rows)
}
fn parse_jsonl(bytes: &[u8]) -> Result<Vec<RawRow>> {
    let mut rows = Vec::new();
    for line in bytes
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.iter().all(u8::is_ascii_whitespace))
    {
        if rows.len() > MAX_ROWS {
            break;
        }
        let value: Value = serde_json::from_slice(line)
            .map_err(|_| Error::message("InfluxDB returned invalid JSON lines"))?;
        let object = value
            .as_object()
            .ok_or_else(|| Error::message("Expected one JSON object per InfluxDB row"))?;
        if object.len() > MAX_COLUMNS {
            return Err(Error::message("Measurement exceeds 128 columns"));
        }
        let series = object
            .iter()
            .filter(|(name, value)| name.as_str() != "time" && value.is_string())
            .map(|(name, value)| format!("{name}={value}"))
            .collect::<Vec<_>>()
            .join(", ");
        rows.push(RawRow {
            fields: object
                .iter()
                .map(|(name, value)| (name.clone(), value.clone()))
                .collect(),
            series: series_label(series),
        });
    }
    Ok(rows)
}
fn parse_flux(bytes: &[u8]) -> Result<Vec<RawRow>> {
    // Flexible records are required: tables can have different schemas. csv's
    // parser preserves quoted embedded newlines rather than splitting on lines.
    let mut csv = csv::ReaderBuilder::new()
        .has_headers(false)
        .flexible(true)
        .from_reader(bytes);
    let mut names: Vec<String> = Vec::new();
    let mut defaults: Vec<String> = Vec::new();
    let mut types: Vec<String> = Vec::new();
    let mut groups: Vec<String> = Vec::new();
    let mut needs_header = true;
    let mut rows = Vec::new();
    for record in csv.records() {
        let record = record.map_err(|_| Error::message("Invalid annotated CSV response"))?;
        if record.len() > MAX_COLUMNS + 3 {
            return Err(Error::message("Measurement exceeds 128 columns"));
        }
        match record.get(0).unwrap_or("") {
            "#datatype" => {
                types = record.iter().map(str::to_owned).collect();
                needs_header = true;
                continue;
            }
            "#default" => {
                defaults = record.iter().map(str::to_owned).collect();
                continue;
            }
            "#group" => {
                groups = record.iter().map(str::to_owned).collect();
                continue;
            }
            value if value.starts_with('#') => continue,
            _ => {}
        }
        if record.iter().all(str::is_empty) {
            needs_header = true;
            continue;
        }
        if needs_header || record.get(1) == Some("result") && record.get(2) == Some("table") {
            if record.iter().any(|name| name.len() > 256) {
                return Err(Error::message("Column name exceeds 256 bytes"));
            }
            names = record.iter().map(str::to_owned).collect();
            needs_header = false;
            if names.iter().any(|name| name == "error") {
                return Err(Error::message("InfluxDB returned a Flux execution error"));
            }
            continue;
        }
        if rows.len() > MAX_ROWS {
            break;
        }
        let mut fields = Vec::new();
        let mut series = Vec::new();
        for (index, name) in names.iter().enumerate() {
            if name.is_empty() || matches!(name.as_str(), "result" | "table" | "_start" | "_stop") {
                continue;
            }
            let value = record
                .get(index)
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| defaults.get(index).map_or("", String::as_str));
            if groups.get(index).is_some_and(|g| g == "true") && name != "_measurement" {
                series.push(format!("{name}={value}"));
            }
            let value = match types.get(index).map(String::as_str).unwrap_or("") {
                "double" => value
                    .parse::<f64>()
                    .ok()
                    .and_then(serde_json::Number::from_f64)
                    .map(Value::Number)
                    .unwrap_or_else(|| Value::String(value.into())),
                "long" => value
                    .parse::<i64>()
                    .map(Value::from)
                    .unwrap_or_else(|_| Value::String(value.into())),
                "unsignedLong" => value
                    .parse::<u64>()
                    .map(Value::from)
                    .unwrap_or_else(|_| Value::String(value.into())),
                "boolean" => value
                    .parse::<bool>()
                    .map(Value::Bool)
                    .unwrap_or_else(|_| Value::String(value.into())),
                _ => Value::String(value.into()),
            };
            fields.push((name.clone(), value));
        }
        rows.push(RawRow {
            fields,
            series: series_label(series.join(", ")),
        });
    }
    Ok(rows)
}
fn prepare(rows: Vec<RawRow>) -> Result<Data> {
    let mut data = Data {
        truncated: rows.len() > MAX_ROWS,
        ..Default::default()
    };
    let mut series: BTreeMap<String, Vec<(i64, f64)>> = BTreeMap::new();
    for row in rows.iter().take(MAX_ROWS) {
        for (name, _) in &row.fields {
            if name.len() > 256 {
                return Err(Error::message("Column name exceeds 256 bytes"));
            }
            if !data.columns.contains(name) {
                if data.columns.len() == MAX_COLUMNS {
                    return Err(Error::message("Results exceed 128 columns"));
                }
                data.columns.push(name.clone());
            }
        }
    }
    // Keep the timestamp first regardless of JSON object key ordering.
    if let Some(index) = data
        .columns
        .iter()
        .position(|name| matches!(name.as_str(), "time" | "_time"))
    {
        data.columns.swap(0, index);
    }
    for row in rows.into_iter().take(MAX_ROWS) {
        let time = row
            .fields
            .iter()
            .find(|(name, _)| matches!(name.as_str(), "time" | "_time"))
            .and_then(|(_, value)| value.as_str())
            .and_then(|value| {
                chrono::DateTime::parse_from_rfc3339(value)
                    .map(|t| t.timestamp_millis())
                    .ok()
                    .or_else(|| {
                        chrono::NaiveDateTime::parse_from_str(value, "%Y-%m-%dT%H:%M:%S%.f")
                            .ok()
                            .map(|t| t.and_utc().timestamp_millis())
                    })
            });
        if let Some(time) = time {
            for (name, value) in &row.fields {
                if let Some(number) = value.as_f64().filter(|v| v.is_finite()) {
                    let label = if row.series.is_empty() {
                        name.clone()
                    } else {
                        format!("{name} · {}", row.series)
                    };
                    if series.len() < MAX_SERIES || series.contains_key(&label) {
                        series.entry(label).or_default().push((time, number));
                    }
                }
            }
        }
        let values: Vec<String> = data
            .columns
            .iter()
            .map(|name| {
                row.fields
                    .iter()
                    .find(|(key, _)| key == name)
                    .map(|(_, value)| match value {
                        Value::String(s) => s.clone(),
                        Value::Null => String::new(),
                        other => other.to_string(),
                    })
                    .unwrap_or_default()
            })
            .collect();
        data.previews.push(
            values
                .iter()
                .map(|value| {
                    let mut text: String = value.chars().take(512).collect();
                    if value.chars().nth(512).is_some() {
                        text.push('…');
                    }
                    text
                })
                .collect(),
        );
        data.rows.push(values);
    }
    data.series = series
        .into_iter()
        .map(|(name, mut points)| {
            points.sort_by_key(|point| point.0);
            Series { name, points }
        })
        .collect();
    let mut csv = csv::Writer::from_writer(Vec::new());
    csv.write_record(&data.columns)
        .map_err(|_| Error::message("Could not prepare CSV"))?;
    for row in &data.rows {
        csv.write_record(row)
            .map_err(|_| Error::message("Could not prepare CSV"))?;
    }
    data.csv = String::from_utf8(
        csv.into_inner()
            .map_err(|_| Error::message("Could not prepare CSV"))?,
    )
    .map_err(|_| Error::message("CSV is not UTF-8"))?;
    Ok(data)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn generated_flux_escapes_interpolation_and_never_uses_raw_time_text() {
        let settings = Settings {
            database: "bucket${die(msg: \"oops\")}".into(),
            organization: "test".into(),
            ..Default::default()
        };
        let query = Query {
            measurement: "x\" |> to(bucket: \"other\") //".into(),
            start: "2026-01-01T00:00:00Z".into(),
            stop: "2026-01-02T00:00:00Z".into(),
        };
        let text = query_text(&settings, &query).unwrap();
        assert!(text.contains("bucket\\${die"));
        assert!(text.contains("x\\\" |> to"));
        assert!(
            query_text(
                &settings,
                &Query {
                    start: "now() |> to(bucket: \"x\")".into(),
                    ..query
                }
            )
            .is_err()
        );
    }
    #[test]
    fn flux_csv_preserves_quotes_defaults_numeric_types_and_series() {
        let rows=parse_flux(b"#group,false,false,false,false,true\n#datatype,string,long,dateTime:RFC3339,double,string\n#default,_result,,,,\n,result,table,_time,_value,host\n,,0,2026-01-01T00:00:00Z,1.5,\"host,one\"\n").unwrap();
        let data = prepare(rows).unwrap();
        assert_eq!(data.rows.len(), 1);
        assert_eq!(data.series.len(), 1);
        assert_eq!(data.series[0].points[0].1, 1.5);
        assert!(data.series[0].name.contains("host,one"));
    }
    #[test]
    fn csv_embedded_errors_are_not_successful_empty_results() {
        assert!(parse_flux(b",error,reference\n,query failed,123\n").is_err());
    }
    #[test]
    #[ignore = "requires isolated Influx fixture and RUSTABLE_INFLUX_QA=1|2|3"]
    fn live_disposable_versioned_reads() {
        let version = match std::env::var("RUSTABLE_INFLUX_QA").as_deref() {
            Ok("1") => Version::V1InfluxQl,
            Ok("2") => Version::V2Flux,
            Ok("3") => Version::V3Sql,
            _ => panic!("Explicit versioned fixture opt-in required"),
        };
        let port = match version {
            Version::V1InfluxQl => 43861,
            Version::V2Flux => 43862,
            Version::V3Sql => 43863,
        };
        let endpoint = format!("http://127.0.0.1:{port}");
        let client = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(3))
            .build()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            if client
                .get(format!("{endpoint}/health"))
                .send()
                .is_ok_and(|response| response.status().is_success())
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "Local Influx fixture did not become healthy"
            );
            std::thread::sleep(Duration::from_millis(250));
        }
        let token = if version == Version::V2Flux {
            "rustable-disposable-qa-token"
        } else {
            ""
        };
        let now = chrono::Utc::now();
        let measurement = format!("rustable_smoke_{}", now.timestamp_millis());
        let body = format!(
            "{measurement},host=a value=1.5 {}\n{measurement},host=b value=2.5 {}",
            now.timestamp(),
            now.timestamp()
        );
        let path = match version {
            Version::V1InfluxQl => "/write?db=rustable_qa&precision=s",
            Version::V2Flux => "/api/v2/write?org=rustable_qa&bucket=rustable_qa&precision=s",
            Version::V3Sql => "/api/v3/write_lp?db=rustable_qa&precision=second",
        };
        let mut request = client.post(format!("{endpoint}{path}")).body(body);
        if !token.is_empty() {
            request = request.header("Authorization", format!("Token {token}"));
        }
        let response = request.send().unwrap();
        eprintln!(
            "Disposable Influx {:?} write status {}, version header {:?}",
            version,
            response.status(),
            response.headers().get("x-influxdb-version")
        );
        assert!(response.status().is_success());
        let settings = Settings {
            version,
            endpoint,
            database: "rustable_qa".into(),
            organization: "rustable_qa".into(),
            username: String::new(),
        };
        let session = Session::connect(
            settings.clone(),
            Credentials {
                secret: token.into(),
            },
        )
        .unwrap();
        let cancel = AtomicBool::new(false);
        let catalog = session.catalog(&cancel).unwrap();
        assert!(catalog.measurements.contains(&measurement));
        let query = Query {
            measurement,
            start: (now - chrono::Duration::seconds(1)).to_rfc3339(),
            stop: (now + chrono::Duration::seconds(2)).to_rfc3339(),
        };
        let data = session.query(&query, &cancel).unwrap();
        assert_eq!(data.rows.len(), 2);
        assert_eq!(data.series.len(), 2);
        let empty = session
            .query(
                &Query {
                    start: (now + chrono::Duration::hours(1)).to_rfc3339(),
                    stop: (now + chrono::Duration::hours(2)).to_rfc3339(),
                    ..query.clone()
                },
                &cancel,
            )
            .unwrap();
        assert!(empty.rows.is_empty());
        if version == Version::V2Flux {
            let denied = Session::connect(
                settings,
                Credentials {
                    secret: "invalid-fixture-token".into(),
                },
            )
            .unwrap();
            assert!(denied.catalog(&cancel).is_err());
        }
        cancel.store(true, Ordering::Relaxed);
        assert!(session.query(&query, &cancel).unwrap_err().cancelled);
    }
}

#[cfg(test)]
mod cancellation_tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader, Read, Write},
        net::TcpListener,
        sync::Arc,
        thread,
    };
    fn read(socket: std::net::TcpStream) -> std::net::TcpStream {
        socket
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut reader = BufReader::new(socket);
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
        reader.into_inner()
    }
    #[test]
    fn stalled_headers_and_body_cancel_and_session_recovers_without_replay() {
        for version in [Version::V1InfluxQl, Version::V2Flux, Version::V3Sql] {
            for body_stall in [false, true] {
                let listener = TcpListener::bind("127.0.0.1:0").unwrap();
                let endpoint = format!("http://{}", listener.local_addr().unwrap());
                let cancel = Arc::new(AtomicBool::new(false));
                let flag = cancel.clone();
                let server = thread::spawn(move || {
                    let mut stalled = read(listener.accept().unwrap().0);
                    if body_stall {
                        stalled
                            .write_all(
                                b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n1\r\nx\r\n",
                            )
                            .unwrap();
                    }
                    flag.store(true, Ordering::Relaxed);
                    let mut byte = [0];
                    assert_eq!(
                        stalled.read(&mut byte).unwrap(),
                        0,
                        "cancel must close stalled transfer"
                    );
                    let mut socket = read(listener.accept().unwrap().0);
                    let body = match version {
                        Version::V1InfluxQl => {
                            "{\"results\":[{\"series\":[{\"columns\":[\"name\"],\"values\":[[\"events\"]]}]}]}"
                        }
                        Version::V2Flux => ",result,table,_value\n,,0,events\n",
                        Version::V3Sql => "{\"table_name\":\"events\"}\n",
                    };
                    write!(
                        socket,
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .unwrap();
                    listener.set_nonblocking(true).unwrap();
                    assert!(listener.accept().is_err());
                });
                let session = Session::connect(
                    Settings {
                        version,
                        endpoint,
                        database: "fixture".into(),
                        organization: "fixture".into(),
                        username: "fixture-user".into(),
                    },
                    Credentials {
                        secret: "fixture-token".into(),
                    },
                )
                .unwrap();
                let started = Instant::now();
                assert!(session.catalog(&cancel).unwrap_err().cancelled);
                assert!(started.elapsed() < Duration::from_secs(1));
                cancel.store(false, Ordering::Relaxed);
                assert_eq!(session.catalog(&cancel).unwrap().measurements, ["events"]);
                server.join().unwrap();
            }
        }
    }
}
