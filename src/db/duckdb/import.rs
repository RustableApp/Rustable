//! Streaming reviewed imports. Text conversion is validated before an owned transaction commits.
use super::*;
impl DuckDbDriver {
    pub(super) fn import_rows(
        &mut self,
        request: &csv_import::Request,
        cancel: &AtomicBool,
    ) -> Result<u64, String> {
        if self.read_only || self.active || self.failed {
            return Err(
                "CSV import requires a writable DuckDB connection with no active transaction."
                    .into(),
            );
        }
        if cancel.load(Ordering::Acquire) {
            return Err("Import cancelled before execution.".into());
        }
        let options = request.options;
        if !options.delimiter.is_ascii()
            || !options.quote.is_ascii()
            || options.delimiter == options.quote
            || [0, b'\r', b'\n'].contains(&options.delimiter)
            || [0, b'\r', b'\n'].contains(&options.quote)
        {
            return Err("Invalid CSV delimiter or quote.".into());
        }
        let sql = request.duckdb_sql()?;
        self.conn
            .execute_batch("BEGIN TRANSACTION")
            .map_err(|e| e.to_string())?;
        let outcome = std::thread::scope(|scope| {
            let done = Arc::new(AtomicBool::new(false));
            struct Finish(Arc<AtomicBool>);
            impl Drop for Finish {
                fn drop(&mut self) {
                    self.0.store(true, Ordering::Release);
                }
            }
            let stopped = done.clone();
            let handle = self.conn.interrupt_handle();
            let watcher = scope.spawn(move || {
                while !stopped.load(Ordering::Acquire) {
                    if cancel.load(Ordering::Acquire) {
                        handle.interrupt();
                    }
                    std::thread::park_timeout(Duration::from_millis(20));
                }
            });
            let finish = Finish(done);
            let result = (|| {
                self.objects()?;
                let object = self
                    .objects
                    .iter()
                    .find(|o| o.name == request.table && o.kind == "table")
                    .ok_or("Import destination is no longer a table; select it again.")?;
                if object.metadata_error.is_some() || object.columns != request.columns {
                    return Err("Destination schema changed or generated-column metadata is unavailable; select the table again.".into());
                }
                let (prefix, tuple) = sql
                    .trim_end_matches(';')
                    .rsplit_once(" VALUES ")
                    .ok_or("Invalid generated import command")?;
                let fields = request.destinations.iter().flatten().count();
                let batch_limit = 64usize.min(32_767 / fields).max(1);
                let mut parameters = Vec::new();
                let (mut rows, mut bytes, mut inserted) = (0usize, 0usize, 0u64);
                let mut flush = |parameters: &mut Vec<::duckdb::types::Value>,
                                 rows: &mut usize|
                 -> Result<(), String> {
                    if *rows == 0 {
                        return Ok(());
                    }
                    if cancel.load(Ordering::Acquire) {
                        return Err("CSV import cancelled".into());
                    }
                    let batch_sql = format!("{prefix} VALUES {}", vec![tuple; *rows].join(","));
                    let mut statement = self
                        .conn
                        .prepare_cached(&batch_sql)
                        .map_err(|e| e.to_string())?;
                    let affected = statement
                        .execute(::duckdb::params_from_iter(parameters.iter()))
                        .map_err(|e| {
                            format!("CSV rows {}–{}: {e}", inserted + 1, inserted + *rows as u64)
                        })?;
                    if affected != *rows {
                        return Err(
                            "Import affected an unexpected number of rows; no rows were saved."
                                .into(),
                        );
                    }
                    inserted += affected as u64;
                    parameters.clear();
                    *rows = 0;
                    Ok(())
                };
                let count = csv_preview::visit(
                    &request.source,
                    options,
                    request.destinations.len(),
                    cancel,
                    |record| {
                        let row_bytes = record.as_slice().len();
                        if rows > 0 && bytes.saturating_add(row_bytes) > 1024 * 1024 {
                            flush(&mut parameters, &mut rows)?;
                            bytes = 0;
                        }
                        for (source, target) in
                            request.destinations.iter().enumerate().filter_map(
                                |(source, target)| target.map(|target| (source, target)),
                            )
                        {
                            let text = &record[source];
                            if request.empty_as_null && text.is_empty() {
                                parameters.push(::duckdb::types::Value::Null);
                                continue;
                            }
                            let column = &request.columns[target];
                            validate_text(text, &column.data_type)
                                .map_err(|reason| format!("Column {}: {reason}", column.name))?;
                            parameters.push(::duckdb::types::Value::Text(text.into()));
                        }
                        rows += 1;
                        bytes += row_bytes;
                        if rows == batch_limit {
                            flush(&mut parameters, &mut rows)?;
                            bytes = 0;
                        }
                        Ok(())
                    },
                )?;
                flush(&mut parameters, &mut rows)?;
                if inserted != count {
                    return Err("Import row count did not match the source.".into());
                }
                Ok(count)
            })();
            drop(finish);
            watcher.thread().unpark();
            let _ = watcher.join();
            result
        });
        let outcome = outcome.and_then(|count| {
            if cancel.load(Ordering::Acquire) {
                Err("Import cancelled. No rows were imported.".into())
            } else {
                Ok(count)
            }
        });
        let count = match outcome {
            Ok(count) => count,
            Err(error) => {
                if let Err(rollback) = self.conn.execute_batch("ROLLBACK") {
                    self.active = true;
                    self.failed = true;
                    return Err(format!(
                        "{error}. Rollback was not confirmed ({rollback}); reconnect before retrying."
                    ));
                }
                return Err(error);
            }
        };
        if let Err(error) = self.conn.execute_batch("COMMIT") {
            if self.conn.execute_batch("ROLLBACK").is_err() {
                self.active = true;
                self.failed = true;
            }
            return Err(format!(
                "Import commit was not confirmed ({error}). Refresh before retrying; rows were not replayed."
            ));
        }
        Ok(count)
    }
}

// Numeric validation never passes through binary floating point for exact SQL types.
fn decimal_parts(text: &str) -> Result<(bool, String, i64), String> {
    let text = text.trim();
    if text.len() > 4096 {
        return Err("Numeric input exceeds 4,096 characters.".into());
    }
    let negative = text.starts_with('-');
    let text = text.strip_prefix(['-', '+']).unwrap_or(text);
    let mut exponent_parts = text.split(['e', 'E']);
    let mantissa = exponent_parts.next().unwrap_or_default();
    let exponent = exponent_parts
        .next()
        .map(|e| e.parse::<i64>())
        .transpose()
        .map_err(|_| "Invalid numeric exponent")?
        .unwrap_or(0);
    if exponent_parts.next().is_some() || exponent.abs_diff(0) > 1_000_000 {
        return Err("Invalid numeric exponent.".into());
    }
    let mut dot = None;
    let mut digits = String::new();
    for byte in mantissa.bytes() {
        if byte == b'.' && dot.is_none() {
            dot = Some(digits.len());
        } else if byte.is_ascii_digit() {
            digits.push(byte as char);
        } else {
            return Err("Expected an exact decimal number.".into());
        }
    }
    if digits.is_empty() {
        return Err("Expected a number.".into());
    }
    let point = dot.unwrap_or(digits.len()) as i64 + exponent;
    Ok((negative, digits, point))
}
pub(super) fn validate_text(text: &str, data_type: &str) -> Result<(), String> {
    let kind = data_type.to_ascii_uppercase();
    let value = text.trim();
    let invalid = || format!("Value cannot be imported into {data_type} without loss.");
    let integer_bits = match kind.as_str() {
        "TINYINT" => Some((8, false)),
        "SMALLINT" => Some((16, false)),
        "INTEGER" => Some((32, false)),
        "BIGINT" => Some((64, false)),
        "HUGEINT" => Some((128, false)),
        "UTINYINT" => Some((8, true)),
        "USMALLINT" => Some((16, true)),
        "UINTEGER" => Some((32, true)),
        "UBIGINT" => Some((64, true)),
        "UHUGEINT" => Some((128, true)),
        _ => None,
    };
    if integer_bits.is_some() || kind.starts_with("DECIMAL(") {
        let (negative, digits, point) = decimal_parts(value)?;
        let first = digits
            .bytes()
            .position(|c| c != b'0')
            .unwrap_or(digits.len());
        let last = digits
            .bytes()
            .rposition(|c| c != b'0')
            .map_or(first, |i| i + 1);
        let integer = if first == last {
            0
        } else {
            (point - first as i64).max(0)
        };
        let fractional = if first == last {
            0
        } else {
            (last as i64 - point).max(0)
        };
        if let Some((bits, unsigned)) = integer_bits {
            if fractional != 0 || integer > 39 {
                return Err(invalid());
            }
            let mut normalized = if first == last {
                "0".into()
            } else {
                digits[first..last].to_owned()
            };
            if first != last {
                normalized.extend(std::iter::repeat_n(
                    '0',
                    (point - last as i64).max(0) as usize,
                ));
            }
            if unsigned {
                if negative && first != last {
                    return Err(invalid());
                }
                let n = normalized.parse::<u128>().map_err(|_| invalid())?;
                if bits < 128 && n >= (1u128 << bits) {
                    return Err(invalid());
                }
            } else {
                if negative {
                    normalized.insert(0, '-');
                }
                let n = normalized.parse::<i128>().map_err(|_| invalid())?;
                if bits < 128 && (n < -(1i128 << (bits - 1)) || n >= (1i128 << (bits - 1))) {
                    return Err(invalid());
                }
            }
        } else {
            let (precision, scale) = kind
                .trim_start_matches("DECIMAL(")
                .trim_end_matches(')')
                .split_once(',')
                .ok_or_else(invalid)?;
            let precision = precision.trim().parse::<i64>().map_err(|_| invalid())?;
            let scale = scale.trim().parse::<i64>().map_err(|_| invalid())?;
            if integer > precision - scale || fractional > scale {
                return Err(invalid());
            }
        }
        return Ok(());
    }
    match kind.as_str() {
        "VARCHAR" | "UUID" => Ok(()),
        "BLOB" if text.len().is_multiple_of(2) && text.bytes().all(|b| b.is_ascii_hexdigit()) => {
            Ok(())
        }
        "BOOLEAN"
            if ["true", "false", "t", "f", "1", "0"]
                .contains(&value.to_ascii_lowercase().as_str()) =>
        {
            Ok(())
        }
        "FLOAT" | "DOUBLE" => {
            let number = value.parse::<f64>().map_err(|_| invalid())?;
            let explicit_special = [
                "nan",
                "inf",
                "+inf",
                "-inf",
                "infinity",
                "+infinity",
                "-infinity",
            ]
            .contains(&value.to_ascii_lowercase().as_str());
            if !explicit_special && (number == 0.0 || (kind == "FLOAT" && number as f32 == 0.0)) {
                let (_, digits, _) = decimal_parts(value)?;
                if digits.bytes().any(|digit| digit != b'0') {
                    return Err(invalid());
                }
            }
            if (!number.is_finite() || (kind == "FLOAT" && !(number as f32).is_finite()))
                && !explicit_special
            {
                Err(invalid())
            } else {
                Ok(())
            }
        }
        "DATE" => {
            if iso_date(value) {
                Ok(())
            } else {
                Err(invalid())
            }
        }
        _ if kind.starts_with("TIMESTAMP") || kind == "TIME" || kind == "TIME WITH TIME ZONE" => {
            validate_temporal(value, &kind).map_err(|_| invalid())
        }
        _ if kind.starts_with("ENUM(") => Ok(()),
        _ => Err(format!(
            "CSV import for {data_type} is not yet supported; no rows were imported."
        )),
    }
}
fn iso_date(value: &str) -> bool {
    value.len() == 10
        && value.bytes().enumerate().all(|(i, b)| {
            if i == 4 || i == 7 {
                b == b'-'
            } else {
                b.is_ascii_digit()
            }
        })
}
fn validate_temporal(value: &str, kind: &str) -> Result<(), ()> {
    if !value.is_ascii() {
        return Err(());
    }
    let time = if kind.starts_with("TIMESTAMP") {
        if value.len() < 19
            || !iso_date(&value[..10])
            || !matches!(value.as_bytes()[10], b' ' | b'T')
        {
            return Err(());
        }
        &value[11..]
    } else {
        value
    };
    // Byte slicing below is safe only after this guard. Database validates calendar/ranges.
    if !time.is_ascii()
        || time.len() < 8
        || time.as_bytes()[2] != b':'
        || time.as_bytes()[5] != b':'
        || !time[..8]
            .bytes()
            .enumerate()
            .all(|(i, b)| i == 2 || i == 5 || b.is_ascii_digit())
    {
        return Err(());
    }
    let suffix = &time[8..];
    let suffix = if let Some(fraction) = suffix.strip_prefix('.') {
        let count = fraction.bytes().take_while(u8::is_ascii_digit).count();
        let precision = match kind {
            "TIMESTAMP_NS" => 9,
            "TIMESTAMP_MS" => 3,
            "TIMESTAMP_S" => 0,
            _ => 6,
        };
        if count == 0
            || fraction
                .bytes()
                .take(count)
                .skip(precision)
                .any(|b| b != b'0')
        {
            return Err(());
        }
        &fraction[count..]
    } else {
        suffix
    };
    if !suffix.is_empty() && !kind.contains("WITH TIME ZONE") {
        return Err(());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_numeric_and_temporal_inputs_reject_silent_loss() {
        for (value, kind) in [
            ("1.2300", "DECIMAL(5,2)"),
            ("1e3", "INTEGER"),
            ("-170141183460469231731687303715884105728", "HUGEINT"),
            ("340282366920938463463374607431768211455", "UHUGEINT"),
            ("2026-11-29 12:00:00.123456000", "TIMESTAMP"),
            ("00fF", "BLOB"),
        ] {
            assert!(validate_text(value, kind).is_ok(), "{value} {kind}");
        }
        for (value, kind) in [
            ("1.231", "DECIMAL(5,2)"),
            ("1.5", "INTEGER"),
            ("128", "TINYINT"),
            ("1e-999", "DOUBLE"),
            ("1e-50", "FLOAT"),
            ("-1", "UBIGINT"),
            ("340282366920938463463374607431768211456", "UHUGEINT"),
            ("2026-11-29 12:00:00.1234561", "TIMESTAMP"),
            ("2026-11-29 12:00:00+01", "TIMESTAMP"),
            ("日本日本日本日本", "TIMESTAMP"),
            ("2026-11-29 12:00", "DATE"),
            ("fff", "BLOB"),
        ] {
            assert!(validate_text(value, kind).is_err(), "{value} {kind}");
        }
    }
}
