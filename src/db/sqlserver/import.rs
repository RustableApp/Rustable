//! Reviewed CSV rows use bounded parameter batches in one owned transaction.
use super::*;
impl SqlServerDriver {
    pub(super) fn import_rows(
        &mut self,
        request: &csv_import::Request,
        cancel: &AtomicBool,
    ) -> Result<u64, String> {
        self.editable_idle()?;
        request.sqlserver_sql()?;
        if cancel.load(Ordering::Acquire) {
            return Err("Import cancelled before execution.".into());
        }
        if request.destinations.iter().flatten().count() > 2100 {
            return Err("SQL Server imports support at most 2,100 mapped columns.".into());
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

        // Start the owned transaction in the catalog SQL batch: sp_executesql RPC
        // rejects a changed transaction nesting count across its return boundary.
        let prepared = (|| {
            let (objects, signatures) =
            self.load_scoped_objects_with_setup(true, std::slice::from_ref(&request.table), "IF @@TRANCOUNT <> 0 THROW 51002, 'Finish the current transaction before importing.', 1; BEGIN TRANSACTION;")?;
            let object = objects
                .iter()
                .find(|o| o.name == request.table && o.kind == "table")
                .ok_or("Import destination no longer exists; select it again.")?;
            if object.columns != request.columns {
                return Err("Import destination columns changed; select the table again.".into());
            }
            let signature = signatures
                .iter()
                .find(|(table, _)| table == &request.table)
                .ok_or("Import destination schema signature is unavailable.")?
                .1
                .clone();
            Ok::<_, String>((object.clone(), signature))
        })();
        let (object, signature) = match prepared {
            Ok(value) => value,
            Err(error) => {
                if matches!(
                    self.state,
                    TransactionState::Active | TransactionState::Failed
                ) {
                    self.rollback_owned_save();
                }
                return Err(error);
            }
        };
        let selected: Vec<Column> = request
            .destinations
            .iter()
            .flatten()
            .map(|i| request.columns[*i].clone())
            .collect();
        let collations: Vec<Option<String>> = selected
            .iter()
            .map(|column| {
                self.column_collations
                    .get(&(request.table.clone(), column.name.clone()))
                    .cloned()
            })
            .collect();
        let names = selected
            .iter()
            .map(|c| quote(&c.name))
            .collect::<Vec<_>>()
            .join(",");
        let per_batch = 64usize.min(2100 / selected.len()).max(1);
        let object_id = format!("OBJECT_ID(N'{}')", object.name.replace('\'', "''"));
        let guard = format!(
            "IF {object_id} IS NULL OR {} <> '{}' THROW 51001, 'Import destination schema changed; no rows saved.', 1;",
            metadata::signature_expression(&object_id),
            signature
        );
        let mut values = Vec::new();
        let mut rows = 0usize;
        let mut bytes = 0usize;
        let mut imported = 0u64;
        let owned = true;
        let outcome = (|| {
            let mut flush = |values: &mut Vec<Value>, rows: &mut usize| -> Result<(), String> {
                if *rows == 0 {
                    return Ok(());
                }
                if cancel.load(Ordering::Acquire) {
                    return Err("Import cancelled.".into());
                }
                let tuples = (0..*rows)
                    .map(|row| {
                        format!(
                            "({})",
                            (0..selected.len())
                                .map(|column| format!("@P{}", row * selected.len() + column + 1))
                                .collect::<Vec<_>>()
                                .join(",")
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(",");
                let mut conversions = String::new();
                for row in 0..*rows {
                    for (column, metadata) in selected.iter().enumerate() {
                        let kind = metadata.data_type.to_ascii_lowercase();
                        let base = kind.split('(').next().unwrap_or(&kind);
                        if !matches!(base, "varchar" | "char" | "text") {
                            continue;
                        }
                        let collation = collations[column]
                            .as_ref()
                            .ok_or("Destination code-page metadata is unavailable.")?;
                        // COLLATE accepts a bare collation token, not bracket identifiers.
                        // Accept only the server catalog's bounded ASCII token grammar.
                        if collation.is_empty()
                            || collation.len() > 128
                            || !collation
                                .bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b == b'_')
                        {
                            return Err("Invalid destination collation metadata.".into());
                        }
                        let parameter = format!("@P{}", row * selected.len() + column + 1);
                        let encoded =
                            format!("CONVERT(varchar(max),{parameter} COLLATE {})", collation);
                        conversions.push_str(&format!("IF {parameter} IS NOT NULL AND CONVERT(varbinary(max),{parameter}) <> CONVERT(varbinary(max),CONVERT(nvarchar(max),{encoded} COLLATE {})) THROW 51004, 'CSV text cannot be represented by the destination collation.', 1;",collation));
                        if let Some(limit) = kind
                            .split_once('(')
                            .and_then(|(_, size)| size.strip_suffix(')'))
                            .and_then(|size| size.parse::<usize>().ok())
                        {
                            conversions.push_str(&format!("IF DATALENGTH({encoded})>{limit} THROW 51005, 'CSV text exceeds destination byte length.', 1;"));
                        }
                    }
                }
                // ANSI_WARNINGS makes oversized destination strings fail instead of
                // silently truncating under a caller's permissive session setting.
                let sql = format!(
                    "DECLARE @rustable_warnings bit=CASE WHEN (@@OPTIONS & 8)<>0 THEN 1 ELSE 0 END; SET ANSI_WARNINGS ON; BEGIN TRY {guard} {conversions} INSERT INTO {} ({names}) VALUES {tuples}; IF @@ROWCOUNT <> {} THROW 51003, 'Unexpected import row count.', 1; IF @rustable_warnings=0 SET ANSI_WARNINGS OFF; END TRY BEGIN CATCH IF @rustable_warnings=0 SET ANSI_WARNINGS OFF; THROW; END CATCH;",
                    request.table, *rows
                );
                self.run_parameters(&sql, values)?;
                imported += *rows as u64;
                values.clear();
                *rows = 0;
                Ok(())
            };
            let count = csv_preview::visit(
                &request.source,
                request.options,
                request.destinations.len(),
                cancel,
                |record| {
                    if rows > 0 && bytes.saturating_add(record.as_slice().len()) > 1024 * 1024 {
                        flush(&mut values, &mut rows)?;
                        bytes = 0;
                    }
                    for (source, target) in request
                        .destinations
                        .iter()
                        .enumerate()
                        .filter_map(|(source, target)| target.map(|target| (source, target)))
                    {
                        let text = &record[source];
                        values.push(if request.empty_as_null && text.is_empty() {
                            Value::Null
                        } else {
                            convert(text, &request.columns[target].data_type).map_err(|e| {
                                format!("Column {}: {e}", request.columns[target].name)
                            })?
                        });
                    }
                    rows += 1;
                    bytes += record.as_slice().len();
                    if rows == per_batch {
                        flush(&mut values, &mut rows)?;
                        bytes = 0;
                    }
                    Ok(())
                },
            )?;
            flush(&mut values, &mut rows)?;
            if count != imported {
                return Err("Import row count does not match the CSV source.".into());
            }
            if cancel.load(Ordering::Acquire) {
                return Err("Import cancelled.".into());
            }
            if owned {
                self.run(&format!("{guard} COMMIT TRANSACTION;"))?;
            }
            Ok(count)
        })();
        if outcome.is_err()
            && owned
            && matches!(
                self.state,
                TransactionState::Active | TransactionState::Failed
            )
            && !self.rollback_owned_save()
        {
            return Err("Import failed and rollback could not be confirmed. Connection closed; inspect server state before retrying.".into());
        }
        outcome
    }
}

fn convert(text: &str, kind: &str) -> Result<Value, String> {
    let kind = kind.to_ascii_lowercase();
    let base = kind.split('(').next().unwrap_or(&kind);
    let invalid = || format!("Value cannot be imported into {kind} without loss.");
    match base {
        "bigint" | "int" | "smallint" | "tinyint" | "bit" => {
            let normalized = import_values::decimal(text, 19, 0)?;
            let n = normalized.parse::<i64>().map_err(|_| invalid())?;
            let valid = match base {
                "int" => i32::try_from(n).is_ok(),
                "smallint" => i16::try_from(n).is_ok(),
                "tinyint" => u8::try_from(n).is_ok(),
                "bit" => n == 0 || n == 1,
                _ => true,
            };
            if !valid {
                return Err(invalid());
            }
            Ok(Value::Integer(n))
        }
        "decimal" | "numeric" | "money" | "smallmoney" => {
            let (precision, scale) = if base == "money" {
                (19, 4)
            } else if base == "smallmoney" {
                (10, 4)
            } else {
                let args = kind
                    .strip_prefix(&format!("{base}("))
                    .and_then(|s| s.strip_suffix(')'))
                    .ok_or_else(invalid)?;
                let (p, s) = args.split_once(',').ok_or_else(invalid)?;
                (
                    p.parse::<usize>().map_err(|_| invalid())?,
                    s.parse::<usize>().map_err(|_| invalid())?,
                )
            };
            Ok(Value::Text(import_values::decimal(text, precision, scale)?))
        }
        "float" | "real" => {
            let n = text.trim().parse::<f64>().map_err(|_| invalid())?;
            let nonzero = text
                .trim()
                .split(['e', 'E'])
                .next()
                .unwrap_or("")
                .bytes()
                .any(|b| matches!(b, b'1'..=b'9'));
            if !n.is_finite()
                || (n == 0.0 && nonzero)
                || (base == "real" && (!(n as f32).is_finite() || (n != 0.0 && n as f32 == 0.0)))
            {
                return Err(invalid());
            }
            Ok(Value::Real(n))
        }
        "date" | "time" | "datetime" | "datetime2" | "datetimeoffset" | "smalldatetime" => {
            Ok(Value::Text(import_values::temporal(text, &kind)?))
        }
        "binary" | "varbinary" => {
            let text = text.strip_prefix("0x").unwrap_or(text);
            if !text.len().is_multiple_of(2) || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err("Binary CSV values must contain hexadecimal byte pairs.".into());
            }
            let bytes = (0..text.len())
                .step_by(2)
                .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
                .collect::<Vec<_>>();
            if let Some(limit) = kind
                .strip_prefix(&format!("{base}("))
                .and_then(|s| s.strip_suffix(')'))
                .and_then(|s| s.parse::<usize>().ok())
                && bytes.len() > limit
            {
                return Err(invalid());
            }
            Ok(Value::Blob(bytes))
        }
        "nvarchar" | "nchar" => {
            if let Some(limit) = kind
                .split_once('(')
                .and_then(|(_, size)| size.strip_suffix(')'))
                .and_then(|size| size.parse::<usize>().ok())
                && text.encode_utf16().count() > limit
            {
                return Err(invalid());
            }
            Ok(Value::Text(text.into()))
        }
        "uniqueidentifier" => {
            if text.len() != 36
                || !text.bytes().enumerate().all(|(i, b)| {
                    if [8, 13, 18, 23].contains(&i) {
                        b == b'-'
                    } else {
                        b.is_ascii_hexdigit()
                    }
                })
            {
                return Err(invalid());
            }
            Ok(Value::Text(text.into()))
        }
        "varchar" | "char" | "text" | "ntext" | "xml" => Ok(Value::Text(text.into())),
        _ => Err(format!(
            "CSV conversion for {kind} requires an explicit conversion workflow; this import cannot silently coerce it."
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn conversions_reject_rounding_truncation_and_overflow() {
        assert_eq!(convert("255", "tinyint").unwrap(), Value::Integer(255));
        assert!(convert("256", "tinyint").is_err());
        assert!(convert("-1", "tinyint").is_err());
        assert!(convert("1.1", "int").is_err());
        assert!(convert("123.456", "decimal(5,2)").is_err());
        assert!(convert("1234.5", "decimal(5,2)").is_err());
        assert!(convert("123.4500", "decimal(5,2)").is_ok());
        assert!(convert("1e-500", "float").is_err());
        assert!(convert("1e-50", "real").is_err());
        assert!(convert("NaN", "float").is_err());
        // Code-page representability is checked by the actual column collation in the batch.
        assert!(convert("日本", "varchar(20)").is_ok());
        assert!(convert("日本", "nvarchar(20)").is_ok());
        assert!(convert("0x00FF", "varbinary(1)").is_err());
        assert_eq!(
            convert("0x00FF", "varbinary(2)").unwrap(),
            Value::Blob(vec![0, 255])
        );
        assert!(
            convert(
                "00000000-0000-0000-0000-000000000000junk",
                "uniqueidentifier"
            )
            .is_err()
        );
    }
}
