//! Bounded, lossless typed-JSON transfer; create-only transaction batches.
use super::{Error, Key, Request, Result, Session, Table, mutation};
use ring::{
    digest,
    rand::{SecureRandom, SystemRandom},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    fs::File,
    io::{BufRead, BufReader, BufWriter, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
};
const LINE_LIMIT: usize = 1024 * 1024;
const BATCH_LIMIT: usize = 3 * 1024 * 1024;
const DISK_LIMIT: u64 = 1024 * 1024 * 1024;
const RECORD_LIMIT: u64 = 100_000;
#[derive(Clone, Debug)]
pub struct Preview {
    pub id: String,
    pub source: String,
    pub table: String,
    pub rows: u64,
    pub batches: u64,
    pub bytes: u64,
    pub digest: String,
    pub keys: Vec<String>,
    pub weak_identity: bool,
}
pub struct Snapshot {
    file: tempfile::NamedTempFile,
    pub preview: Preview,
    table: Table,
    report: Option<Report>,
}
#[derive(Serialize, Deserialize)]
struct Batch {
    first: u64,
    count: u64,
    request: Value,
}
#[derive(Clone, Debug)]
pub struct Report {
    pub acknowledged: u64,
    pub batches: u64,
    pub failed_range: Option<(u64, u64)>,
    pub unknown: bool,
    pub message: String,
}
#[derive(Clone, Debug)]
pub struct ExportReport {
    pub path: PathBuf,
    pub rows: u64,
    pub pages: u64,
    pub evaluated: u64,
    pub capacity: f64,
}
fn local(error: impl std::fmt::Display) -> Error {
    Error::message(format!("File transfer: {error}"))
}
fn cancelled(cancel: &AtomicBool) -> Result<()> {
    if cancel.load(Ordering::Relaxed) {
        Err(Error::message("Transfer cancelled"))
    } else {
        Ok(())
    }
}
fn token() -> Result<String> {
    let mut bytes = [0; 16];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| local("Unable to generate a request identifier"))?;
    Ok(hex(&bytes))
}
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
fn line(reader: &mut impl BufRead, maximum: usize) -> Result<Option<String>> {
    let mut bytes = Vec::new();
    let count = reader
        .take((maximum + 1) as u64)
        .read_until(b'\n', &mut bytes)
        .map_err(local)?;
    if count == 0 {
        return Ok(None);
    }
    if count > maximum {
        return Err(local("A JSON record exceeds its byte limit"));
    }
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|_| local("Use UTF-8 JSON Lines"))
}
pub(super) fn canonical_number(text: &str) -> String {
    let (mantissa, exponent) = text
        .split_once(['e', 'E'])
        .map_or((text, 0), |(m, e)| (m, e.parse::<i32>().unwrap_or(0)));
    let negative = mantissa.starts_with('-');
    let mantissa = mantissa.trim_start_matches(['-', '+']);
    let fraction = mantissa.split_once('.').map_or(0, |(_, f)| f.len()) as i32;
    let digits: String = mantissa.chars().filter(|c| *c != '.').collect();
    let digits = digits.trim_start_matches('0');
    if digits.is_empty() {
        return "0".into();
    }
    let significant = digits.trim_end_matches('0');
    format!(
        "{}{}e{}",
        if negative { "-" } else { "" },
        significant,
        exponent - fraction + (digits.len() - significant.len()) as i32
    )
}
fn key_fingerprint(mut key: Value) -> [u8; 32] {
    for attribute in key.as_object_mut().unwrap().values_mut() {
        if let Some(n) = attribute.get_mut("N") {
            *n = Value::String(canonical_number(n.as_str().unwrap()));
        }
    }
    let encoded = serde_json::to_vec(&key).unwrap();
    digest::digest(&digest::SHA256, &encoded)
        .as_ref()
        .try_into()
        .unwrap()
}
fn equivalent(a: &Value, b: &Value) -> bool {
    fn attribute(value: &Value) -> Value {
        let Some(fields) = value.as_object().filter(|fields| fields.len() == 1) else {
            return value.clone();
        };
        let (kind, raw) = fields.iter().next().unwrap();
        let normalized = match kind.as_str() {
            "N" => raw
                .as_str()
                .map(|n| Value::String(canonical_number(n)))
                .unwrap_or_else(|| raw.clone()),
            "SS" | "NS" | "BS" => {
                let Some(values) = raw.as_array() else {
                    return value.clone();
                };
                let mut values: Vec<_> = values
                    .iter()
                    .map(|v| {
                        if kind == "NS" {
                            v.as_str()
                                .map(|n| Value::String(canonical_number(n)))
                                .unwrap_or_else(|| v.clone())
                        } else {
                            v.clone()
                        }
                    })
                    .collect();
                values.sort_by_key(Value::to_string);
                Value::Array(values)
            }
            "L" => raw
                .as_array()
                .map(|values| Value::Array(values.iter().map(attribute).collect()))
                .unwrap_or_else(|| raw.clone()),
            "M" => item(raw),
            _ => raw.clone(),
        };
        json!({kind:normalized})
    }
    fn item(value: &Value) -> Value {
        value
            .as_object()
            .map(|fields| {
                Value::Object(
                    fields
                        .iter()
                        .map(|(name, value)| (name.clone(), attribute(value)))
                        .collect(),
                )
            })
            .unwrap_or_else(|| value.clone())
    }
    item(a) == item(b)
}
fn flush_batch(
    file: &mut File,
    items: &mut Vec<Value>,
    first: u64,
    written: &mut u64,
) -> Result<()> {
    if items.is_empty() {
        return Ok(());
    }
    let batch = Batch {
        first,
        count: items.len() as u64,
        request: json!({"TransactItems":std::mem::take(items),"ClientRequestToken":token()?,"ReturnConsumedCapacity":"TOTAL"}),
    };
    let text = serde_json::to_vec(&batch).map_err(local)?;
    *written = written.saturating_add(text.len() as u64 + 1);
    if *written > DISK_LIMIT {
        return Err(local("Import snapshot exceeds 1 GiB"));
    }
    file.write_all(&text).map_err(local)?;
    file.write_all(b"\n").map_err(local)
}
pub fn stage(
    path: &Path,
    table: Table,
    cancel: &AtomicBool,
    progress: &AtomicU64,
) -> Result<Snapshot> {
    if table.id.is_empty() && !(table.custom_identity_allowed && table.creation_time.is_some()) {
        return Err(local(
            "A table UUID is required. For an explicitly configured non-AWS endpoint that omits UUIDs, acknowledge creation-time/key-schema preflight mode before choosing the file",
        ));
    }
    let input = File::open(path).map_err(local)?;
    let metadata = input.metadata().map_err(local)?;
    if !metadata.is_file() || metadata.len() > DISK_LIMIT {
        return Err(local("Choose a regular JSON Lines file up to 1 GiB"));
    }
    let mut reader = BufReader::new(input);
    let mut file = tempfile::NamedTempFile::new().map_err(local)?;
    let mut preview = Preview {
        id: token()?,
        source: path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into(),
        table: table.name.clone(),
        rows: 0,
        batches: 0,
        bytes: 0,
        digest: String::new(),
        keys: vec![],
        weak_identity: table.id.is_empty(),
    };
    let mut hash = digest::Context::new(&digest::SHA256);
    let mut fingerprints = HashSet::new();
    let mut items = vec![];
    let mut batch_bytes = 0;
    let mut written = 0;
    let mut first = 1;
    let partition = table
        .keys
        .iter()
        .find(|key| key.partition)
        .ok_or_else(|| local("Partition key metadata is missing"))?;
    while let Some(text) = line(&mut reader, LINE_LIMIT)? {
        cancelled(cancel)?;
        preview.bytes += text.len() as u64;
        if preview.bytes > DISK_LIMIT {
            return Err(local("Source exceeds 1 GiB"));
        }
        hash.update(text.as_bytes());
        if text.trim().is_empty() {
            continue;
        }
        if preview.rows >= RECORD_LIMIT {
            return Err(local(
                "Import is limited to 100,000 items per reviewed file",
            ));
        }
        let item = mutation::parse_import(text.trim())
            .map_err(|error| local(format!("Record {}: {}", preview.rows + 1, error.message)))?;
        validate_index_keys(&item, &table)?;
        let key = mutation::key(&item, &table.keys)?;
        if !fingerprints.insert(key_fingerprint(key.clone())) {
            return Err(local(format!(
                "Duplicate primary key at record {}",
                preview.rows + 1
            )));
        }
        if preview.keys.len() < 20 {
            let key = serde_json::to_string(&key).unwrap();
            preview.keys.push(key);
        }
        let put = json!({"Put":{"TableName":table.name,"Item":item,"ConditionExpression":"attribute_not_exists(#pk)","ExpressionAttributeNames":{"#pk":partition.name}}});
        let bytes = serde_json::to_vec(&put).map_err(local)?.len();
        if !items.is_empty() && (items.len() == 100 || batch_bytes + bytes > BATCH_LIMIT) {
            flush_batch(file.as_file_mut(), &mut items, first, &mut written)?;
            preview.batches += 1;
            first = preview.rows + 1;
            batch_bytes = 0;
        }
        items.push(put);
        batch_bytes += bytes;
        preview.rows += 1;
        progress.store(preview.rows, Ordering::Relaxed);
    }
    let after = reader.get_ref().metadata().map_err(local)?;
    if after.len() != metadata.len() || after.modified().ok() != metadata.modified().ok() {
        return Err(local("Source file changed while staging; choose it again"));
    }
    if preview.rows == 0 {
        return Err(local("No items found in this JSON Lines file"));
    }
    if !items.is_empty() {
        flush_batch(file.as_file_mut(), &mut items, first, &mut written)?;
        preview.batches += 1;
    }
    file.as_file_mut().flush().map_err(local)?;
    file.as_file_mut().seek(SeekFrom::Start(0)).map_err(local)?;
    preview.digest = hex(hash.finish().as_ref());
    Ok(Snapshot {
        file,
        preview,
        table,
        report: None,
    })
}
// Sparse indexes permit absent keys, but any present key must have the declared
// scalar type and service key length. Check all records before sending a batch.
fn validate_index_keys(item: &Value, table: &Table) -> Result<()> {
    for key in table.indexes.iter().flat_map(|index| &index.keys) {
        let Some(value) = item.get(&key.name) else {
            continue;
        };
        let text = value
            .as_object()
            .filter(|map| map.len() == 1)
            .and_then(|map| map.get(&key.data_type))
            .and_then(Value::as_str)
            .ok_or_else(|| local("An item index key does not match its declared scalar type"))?;
        crate::dynamodb_workspace::query_builder::attribute(key, text).map_err(local)?;
    }
    Ok(())
}
fn same_index_keys(a: &Table, b: &Table) -> bool {
    a.indexes.len() == b.indexes.len()
        && a.indexes.iter().all(|index| {
            b.indexes.iter().any(|other| {
                index.name == other.name
                    && index.global == other.global
                    && same_keys(&index.keys, &other.keys)
            })
        })
}
fn same_keys(a: &[Key], b: &[Key]) -> bool {
    a.len() == b.len()
        && a.iter().all(|key| {
            b.iter().any(|other| {
                key.name == other.name
                    && key.data_type == other.data_type
                    && key.partition == other.partition
            })
        })
}
impl Session {
    pub fn import(
        &self,
        snapshot: &mut Snapshot,
        cancel: &AtomicBool,
        progress: &AtomicU64,
        wake: impl Fn(),
    ) -> Report {
        if let Some(report) = &snapshot.report {
            return report.clone();
        }
        let mut report = Report {
            acknowledged: 0,
            batches: 0,
            failed_range: None,
            unknown: false,
            message: String::new(),
        };
        let operation = (|| -> Result<()> {
            cancelled(cancel)?;
            let current = self.describe(&snapshot.table.name, cancel)?;
            let identity_matches = if snapshot.table.id.is_empty() {
                self.custom_endpoint
                    && snapshot.table.custom_identity_allowed
                    && current.custom_identity_allowed
                    && current.id.is_empty()
                    && current.creation_time == snapshot.table.creation_time
            } else {
                current.id == snapshot.table.id
            };
            if !identity_matches
                || !same_keys(&current.keys, &snapshot.table.keys)
                || !same_index_keys(&current, &snapshot.table)
                || current.status != "ACTIVE"
            {
                return Err(local(
                    "Table identity, key schema or availability changed since preview; stage a new import",
                ));
            }
            snapshot
                .file
                .as_file_mut()
                .seek(SeekFrom::Start(0))
                .map_err(local)?;
            let mut reader = BufReader::new(snapshot.file.as_file());
            while let Some(text) = line(&mut reader, BATCH_LIMIT + LINE_LIMIT)? {
                cancelled(cancel)?;
                let batch: Batch = serde_json::from_str(&text).map_err(local)?;
                let range = (batch.first, batch.first + batch.count - 1);
                match self
                    .client
                    .call("TransactWriteItems", &batch.request, cancel)
                {
                    Ok(_) => {
                        report.acknowledged += batch.count;
                        report.batches += 1;
                        progress.store(report.acknowledged, Ordering::Relaxed);
                        wake();
                    }
                    Err(error) => {
                        report.failed_range = Some(range);
                        report.unknown = !super::rejected(&error);
                        return Err(error);
                    }
                }
            }
            Ok(())
        })();
        report.message = match operation {
            Ok(()) => format!(
                "Imported {} new items in {} acknowledged transactions.",
                report.acknowledged, report.batches
            ),
            Err(error) => error.message,
        };
        snapshot.report = Some(report.clone());
        report
    }
    pub fn reconcile_import(&self, snapshot: &mut Snapshot, cancel: &AtomicBool) -> Result<String> {
        let range = snapshot
            .report
            .as_ref()
            .filter(|report| report.unknown)
            .and_then(|report| report.failed_range)
            .ok_or_else(|| local("No unknown import batch is retained"))?;
        snapshot
            .file
            .as_file_mut()
            .seek(SeekFrom::Start(0))
            .map_err(local)?;
        let mut reader = BufReader::new(snapshot.file.as_file());
        let mut expected = Vec::new();
        while let Some(text) = line(&mut reader, BATCH_LIMIT + LINE_LIMIT)? {
            cancelled(cancel)?;
            let batch: Batch = serde_json::from_str(&text).map_err(local)?;
            if batch.first == range.0 {
                expected = batch.request["TransactItems"]
                    .as_array()
                    .ok_or_else(|| local("Import snapshot is invalid"))?
                    .iter()
                    .map(|action| action["Put"]["Item"].clone())
                    .collect();
                break;
            }
        }
        if expected.is_empty() {
            return Err(local(
                "Unknown batch was not found in the retained snapshot",
            ));
        }
        let keys = expected
            .iter()
            .map(|item| mutation::key(item, &snapshot.table.keys))
            .collect::<Result<Vec<_>>>()?;
        let body =
            json!({"RequestItems":{&snapshot.table.name:{"Keys":keys,"ConsistentRead":true}}});
        let response = self.client.call("BatchGetItem", &body, cancel)?;
        let rows = response["Responses"][&snapshot.table.name]
            .as_array()
            .ok_or_else(|| local("Reconciliation response is missing items"))?;
        let unprocessed = response["UnprocessedKeys"][&snapshot.table.name]["Keys"]
            .as_array()
            .map_or(0, Vec::len);
        if rows.len() > 100 || unprocessed > 100 {
            return Err(local("Reconciliation response exceeds batch size"));
        }
        let mut found = std::collections::HashMap::new();
        for row in rows {
            let key = mutation::key(row, &snapshot.table.keys)?;
            found.insert(key_fingerprint(key), row);
        }
        let mut matching = 0;
        let mut different = 0;
        for item in &expected {
            let key = mutation::key(item, &snapshot.table.keys)?;
            if let Some(current) = found.get(&key_fingerprint(key)) {
                if equivalent(item, current) {
                    matching += 1
                } else {
                    different += 1
                }
            }
        }
        let absent = expected
            .len()
            .saturating_sub(matching + different + unprocessed);
        if unprocessed > 0 {
            return Err(local(format!(
                "Reconciliation incomplete: {unprocessed} keys were not processed. Refresh explicitly; no writes were sent"
            )));
        }
        Ok(format!(
            "Current state for records {}–{}: {matching} match the staged items, {different} contain different values, {absent} are absent. This read does not prove which writer committed them. No import was replayed; reconcile these rows before choosing a new file.",
            range.0, range.1
        ))
    }
    pub fn export(
        &self,
        mut request: Request,
        path: &Path,
        cancel: &AtomicBool,
        progress: &AtomicU64,
        wake: impl Fn(),
    ) -> Result<ExportReport> {
        request.cursor = None;
        request.limit = 500;
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let mut file = tempfile::NamedTempFile::new_in(parent).map_err(local)?;
        let mut report = ExportReport {
            path: path.into(),
            rows: 0,
            pages: 0,
            evaluated: 0,
            capacity: 0.0,
        };
        {
            let mut writer = BufWriter::new(file.as_file_mut());
            loop {
                cancelled(cancel)?;
                let page = self.read(&request, cancel)?;
                for item in page.items {
                    cancelled(cancel)?;
                    serde_json::to_writer(&mut writer, &item.value).map_err(local)?;
                    writer.write_all(b"\n").map_err(local)?;
                    report.rows += 1;
                }
                report.pages += 1;
                report.evaluated += page.evaluated;
                report.capacity += page.capacity_units.unwrap_or(0.0);
                progress.store(report.rows, Ordering::Relaxed);
                wake();
                match page.next {
                    None => break,
                    Some(next) => {
                        if request.cursor.as_ref() == Some(&next) {
                            return Err(local("Server repeated the export continuation token"));
                        }
                        request.cursor = Some(next);
                    }
                }
            }
            writer.flush().map_err(local)?;
        }
        cancelled(cancel)?;
        file.as_file().sync_all().map_err(local)?;
        file.persist(path).map_err(|error| local(error.error))?;
        Ok(report)
    }
}

#[cfg(test)]
#[path = "dynamodb_transfer_tests.rs"]
mod tests;
