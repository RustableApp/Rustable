//! Exact SQLite values across D1's JSON/JavaScript transport.
//! Table browsing converts values before the JSON transport can round integers.
use crate::db::Value;
use std::fmt::Write;

pub(super) const STATEMENT_LIMIT: usize = 100_000;
pub(super) const VALUE_LIMIT: usize = 2_000_000;

pub(super) fn identifier(name: &str) -> Result<String, String> {
    if name.is_empty() || name.len() > 1024 || name.contains('\0') {
        return Err("Invalid D1 column or table name.".into());
    }
    Ok(format!("\"{}\"", name.replace('"', "\"\"")))
}

/// The tag and payload are one TEXT column, preserving the 100-column D1 limit.
/// SQL performs numeric conversion before JavaScript can round an INTEGER.
pub(super) fn projection(name: &str) -> Result<String, String> {
    let q = identifier(name)?;
    Ok(format!(
        "CASE typeof({q}) WHEN 'null' THEN 'n' WHEN 'integer' THEN 'i'||CAST({q} AS TEXT) WHEN 'real' THEN 'r'||printf('%!.17g',{q}) WHEN 'blob' THEN 'b'||hex({q}) WHEN 'text' THEN 't'||{q} END AS {q}"
    ))
}

pub(super) fn decode(encoded: &str) -> Result<Value, String> {
    if encoded.len() > VALUE_LIMIT.saturating_mul(2).saturating_add(1) {
        return Err("D1 value exceeds the supported size.".into());
    }
    let (tag, payload) = encoded
        .split_at_checked(1)
        .ok_or("Invalid exact D1 value")?;
    match tag {
        "n" if payload.is_empty() => Ok(Value::Null),
        "i" => payload
            .parse::<i64>()
            .map(Value::Integer)
            .map_err(|_| "Invalid D1 INTEGER result.".into()),
        "r" => {
            let value = payload
                .parse::<f64>()
                .map_err(|_| "Invalid D1 REAL result.")?;
            if !value.is_finite() {
                return Err("Non-finite D1 values cannot be reviewed safely.".into());
            }
            Ok(Value::Real(value))
        }
        "t" if payload.len() <= VALUE_LIMIT => Ok(Value::Text(payload.into())),
        "b" if payload.len().is_multiple_of(2) => {
            let mut bytes = Vec::with_capacity(payload.len() / 2);
            for pair in payload.as_bytes().as_chunks::<2>().0 {
                let digit = |c: u8| (c as char).to_digit(16).map(|n| n as u8);
                let high = digit(pair[0]).ok_or("Invalid D1 BLOB encoding")?;
                let low = digit(pair[1]).ok_or("Invalid D1 BLOB encoding")?;
                bytes.push(high * 16 + low);
            }
            Ok(Value::Blob(bytes))
        }
        _ => Err("Invalid exact D1 value.".into()),
    }
}

/// SQL constants avoid a JavaScript Number intermediary and preserve NUL text.
/// Callers still enforce the complete statement and complete request budgets.
pub(super) fn literal(value: &Value) -> Result<String, String> {
    match value {
        Value::Null => Ok("NULL".into()),
        Value::Integer(n) => Ok(n.to_string()),
        Value::Real(n) if n.is_finite() => Ok(format!("{n:?}")),
        Value::Real(_) => Err("D1 reviewed writes require finite numbers.".into()),
        Value::Text(text) => hex(text.as_bytes(), true),
        Value::Blob(bytes) => hex(bytes, false),
    }
}

fn hex(bytes: &[u8], text: bool) -> Result<String, String> {
    if bytes.len() > VALUE_LIMIT
        || bytes.len().saturating_mul(2).saturating_add(32) > STATEMENT_LIMIT
    {
        return Err("This value exceeds D1's 100 KB statement limit when encoded exactly.".into());
    }
    let mut result = String::with_capacity(bytes.len() * 2 + 32);
    if text {
        result.push_str("CAST(");
    }
    result.push_str("X'");
    for b in bytes {
        write!(result, "{b:02X}").unwrap();
    }
    result.push('\'');
    if text {
        result.push_str(" AS TEXT)");
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_transport_preserves_sqlite_integer_blob_and_text_values() {
        assert_eq!(
            decode("i9223372036854775807").unwrap(),
            Value::Integer(i64::MAX)
        );
        assert_eq!(
            decode("i-9223372036854775808").unwrap(),
            Value::Integer(i64::MIN)
        );
        assert_eq!(decode("b00FF80").unwrap(), Value::Blob(vec![0, 255, 128]));
        assert_eq!(decode("t日本\0'").unwrap(), Value::Text("日本\0'".into()));
        assert_eq!(
            literal(&Value::Integer(i64::MAX)).unwrap(),
            "9223372036854775807"
        );
        assert_eq!(
            literal(&Value::Text("a\0'".into())).unwrap(),
            "CAST(X'610027' AS TEXT)"
        );
        for bad in [
            "",
            "nextra",
            "i9223372036854775808",
            "b0",
            "bZZ",
            "rNaN",
            "rinf",
            "日本",
        ] {
            assert!(decode(bad).is_err(), "{bad}");
        }
        assert!(literal(&Value::Real(f64::INFINITY)).is_err());
        assert!(literal(&Value::Blob(vec![0; STATEMENT_LIMIT])).is_err());
    }

    #[test]
    fn sqlite_projection_roundtrips_values_before_json_number_conversion() {
        let connection = rusqlite::Connection::open_in_memory().unwrap();
        connection.execute_batch("CREATE TABLE t(value)").unwrap();
        let values = [
            Value::Null,
            Value::Integer(i64::MAX),
            Value::Integer(i64::MIN),
            Value::Real(0.1),
            Value::Real(f64::MIN_POSITIVE),
            Value::Real(f64::MAX),
            Value::Text("日本\0quote'".into()),
            Value::Blob(vec![0, 255, 128]),
        ];
        for value in values {
            connection.execute("DELETE FROM t", []).unwrap();
            connection
                .execute_batch(&format!(
                    "INSERT INTO t VALUES({})",
                    literal(&value).unwrap()
                ))
                .unwrap();
            let encoded: String = connection
                .query_row(
                    &format!("SELECT {} FROM t", projection("value").unwrap()),
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(decode(&encoded).unwrap(), value, "{encoded}");
        }
    }
}
