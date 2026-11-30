use super::*;
pub(super) fn response(engine: Engine, bytes: &[u8], _safe: bool) -> Result<Grid, String> {
    if engine == Engine::ClickHouse && bytes.iter().all(u8::is_ascii_whitespace) {
        return Ok(Grid::default());
    }
    let json: Json = serde_json::from_slice(bytes).map_err(|_| "The service returned an invalid JSON result. For ClickHouse, remove an explicit FORMAT clause so Rustable can request JSONCompact.")?;
    match engine {
        Engine::ClickHouse => {
            if let Some(error) = json.get("exception") {
                return Err(format!(
                    "ClickHouse: {}",
                    error.as_str().unwrap_or("Query failed")
                ));
            }
            let meta = json["meta"]
                .as_array()
                .ok_or("Missing ClickHouse column metadata")?;
            let columns = meta
                .iter()
                .map(|c| {
                    c["name"]
                        .as_str()
                        .map(String::from)
                        .ok_or("Invalid column name")
                })
                .collect::<Result<Vec<_>, _>>()?;
            let rows = json["data"].as_array().ok_or("Missing ClickHouse rows")?;
            let mut grid = collect(columns, rows, scalar)?;
            grid.truncated |= json["rows_before_limit_at_least"]
                .as_u64()
                .is_some_and(|n| n > grid.rows.len() as u64);
            Ok(grid)
        }
        Engine::Libsql => {
            let result = &json["results"][0];
            if result["type"] != "ok" {
                return Err(format!(
                    "libSQL: {}",
                    result["error"]["message"]
                        .as_str()
                        .unwrap_or("Query failed")
                ));
            }
            if result["response"]["type"] != "execute" {
                return Err("libSQL returned an unexpected response type".into());
            }
            if json.get("baton") != Some(&Json::Null)
                || json["results"][1]["type"] != "ok"
                || json["results"][1]["response"]["type"] != "close"
            {
                return Err(
                    "libSQL did not confirm stream closure; verify writes before retrying".into(),
                );
            }
            let result = &result["response"]["result"];
            let columns = result["cols"]
                .as_array()
                .ok_or("Missing libSQL column metadata")?
                .iter()
                .map(|c| {
                    c["name"]
                        .as_str()
                        .map(String::from)
                        .ok_or("Invalid column name")
                })
                .collect::<Result<Vec<_>, _>>()?;
            let rows = result["rows"].as_array().ok_or("Missing libSQL rows")?;
            let mut grid = collect(columns, rows, hrana_value)?;
            grid.affected = result["affected_row_count"]
                .as_u64()
                .unwrap_or(0)
                .min(usize::MAX as u64) as usize;
            Ok(grid)
        }
        Engine::CloudflareD1 => {
            if json["success"] != true {
                return Err(format!(
                    "Cloudflare D1: {}",
                    json["errors"][0]["message"]
                        .as_str()
                        .unwrap_or("Query failed")
                ));
            }
            let result = &json["result"][0];
            if result["success"] != true {
                return Err(format!(
                    "Cloudflare D1: {}",
                    result["error"].as_str().unwrap_or("Query failed")
                ));
            }
            let columns = result["results"]["columns"]
                .as_array()
                .ok_or("Missing D1 column metadata")?
                .iter()
                .map(|c| c.as_str().map(String::from).ok_or("Invalid column name"))
                .collect::<Result<Vec<_>, _>>()?;
            let rows = result["results"]["rows"]
                .as_array()
                .ok_or("Missing D1 rows")?;
            let mut grid = collect(columns, rows, scalar)?;
            grid.affected = result["meta"]["changes"]
                .as_u64()
                .unwrap_or(0)
                .min(usize::MAX as u64) as usize;
            Ok(grid)
        }
    }
}
fn collect(
    columns: Vec<String>,
    rows: &[Json],
    value: fn(&Json) -> Result<Value, String>,
) -> Result<Grid, String> {
    if columns.len() > 4096 {
        return Err("Result exceeds 4,096 columns. Select fewer columns.".into());
    }
    let mut grid = Grid {
        columns,
        truncated: rows.len() > QUERY_LIMIT,
        ..Default::default()
    };
    for row in rows.iter().take(QUERY_LIMIT) {
        let row = row.as_array().ok_or("Invalid result row")?;
        if row.len() != grid.columns.len() {
            return Err("Result row does not match column metadata".into());
        }
        grid.rows
            .push(row.iter().map(value).collect::<Result<Vec<_>, _>>()?);
    }
    Ok(grid)
}
fn scalar(value: &Json) -> Result<Value, String> {
    Ok(match value {
        Json::Null => Value::Null,
        Json::Bool(v) => Value::Integer(i64::from(*v)),
        Json::Number(n) => {
            if let Some(n) = n.as_i64() {
                Value::Integer(n)
            } else if n.is_f64() {
                Value::Real(n.as_f64().ok_or("Invalid floating point value")?)
            } else {
                Value::Text(n.to_string())
            }
        }
        Json::String(s) => Value::Text(s.clone()),
        value => Value::Text(value.to_string()),
    })
}
fn hrana_value(value: &Json) -> Result<Value, String> {
    Ok(match value["type"].as_str() {
        Some("null") => Value::Null,
        Some("text") => Value::Text(value["value"].as_str().ok_or("Invalid text value")?.into()),
        Some("integer") => Value::Integer(
            value["value"]
                .as_str()
                .ok_or("Invalid integer value")?
                .parse()
                .map_err(|_| "Integer outside signed 64-bit range")?,
        ),
        Some("float") => Value::Real(
            value["value"]
                .as_f64()
                .or_else(|| value["value"].as_str().and_then(|s| s.parse().ok()))
                .ok_or("Invalid float value")?,
        ),
        Some("blob") => Value::Blob(base64(
            value["base64"].as_str().ok_or("Invalid blob value")?,
        )?),
        _ => return Err("Unrecognized libSQL value type".into()),
    })
}
fn base64(encoded: &str) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(encoded.len() / 4 * 3);
    let mut accumulator = 0u32;
    let mut bits = 0;
    let mut padding = false;
    for b in encoded.bytes() {
        if b == b'=' {
            padding = true;
            continue;
        }
        if padding {
            return Err("Invalid base64 blob".into());
        }
        let digit = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return Err("Invalid base64 blob".into()),
        };
        accumulator = (accumulator << 6) | u32::from(digit);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((accumulator >> bits) as u8);
        }
    }
    if bits == 6 || (bits != 0 && accumulator & ((1 << bits) - 1) != 0) {
        return Err("Invalid base64 blob".into());
    }
    Ok(out)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preserves_empty_columns_duplicate_names_and_wide_integers() {
        let d1 = br#"{"success":true,"result":[{"success":true,"results":{"columns":["x","x"],"rows":[]}}]}"#;
        assert_eq!(
            response(Engine::CloudflareD1, d1, true).unwrap().columns,
            ["x", "x"]
        );
        let ch = br#"{"meta":[{"name":"n"}],"data":[[18446744073709551615]]}"#;
        assert_eq!(
            response(Engine::ClickHouse, ch, true).unwrap().rows[0][0],
            Value::Text("18446744073709551615".into())
        );
        assert_eq!(
            hrana_value(&json!({"type":"integer","value":"9223372036854775807"})).unwrap(),
            Value::Integer(i64::MAX)
        );
        assert_eq!(
            hrana_value(&json!({"type":"blob","base64":"AP9h"})).unwrap(),
            Value::Blob(vec![0, 255, 97])
        );
    }
    #[test]
    fn execute_error_never_looks_successful() {
        let body = json!({"results":[{"type":"error","error":{"message":"statement failed"}}]});
        assert!(
            response(Engine::Libsql, body.to_string().as_bytes(), false)
                .unwrap_err()
                .contains("statement failed")
        );
    }
}
