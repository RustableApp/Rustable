//! Text binding only for Rustable-generated SQL, never interpolation of user SQL.
//! Hex strings keep values independent of the current quote/backslash SQL mode.
use super::*;
use std::fmt::Write;

const LIMIT: usize = 16 * 1024 * 1024;
fn literal(value: &Value) -> Result<String, String> {
    match value {
        Value::Null => Ok("NULL".into()),
        Value::Integer(value) => Ok(value.to_string()),
        Value::Real(value) if value.is_finite() => Ok(format!("{value:?}")),
        Value::Real(_) => Err("SingleStore reviewed values must use finite numbers.".into()),
        Value::Text(text) => hex(text.as_bytes(), true),
        Value::Blob(bytes) => hex(bytes, false),
    }
}
fn hex(bytes: &[u8], text: bool) -> Result<String, String> {
    let size = bytes
        .len()
        .checked_mul(2)
        .and_then(|n| n.checked_add(32))
        .ok_or("Reviewed value is too large")?;
    if size > LIMIT {
        return Err("Reviewed values exceed the 16 MiB statement budget.".into());
    }
    let mut out = String::with_capacity(size);
    if text {
        out.push_str("CAST(");
    }
    out.push_str("X'");
    for byte in bytes {
        write!(out, "{byte:02X}").unwrap();
    }
    out.push('\'');
    if text {
        out.push_str(" AS CHAR)");
    }
    Ok(out)
}

pub(super) fn generated(sql: &str, parameters: &[Value], mode: Mode) -> Result<String, String> {
    if sql.len() > LIMIT || sql.contains('\0') {
        return Err("Invalid or oversized generated SQL.".into());
    }
    let bytes = sql.as_bytes();
    let mut out = String::with_capacity(sql.len());
    let mut at = 0;
    let mut parameter = 0;
    while at < bytes.len() {
        match bytes[at] {
            quote @ (b'\'' | b'"' | b'`') => {
                let start = at;
                at += 1;
                let mut closed = false;
                let string = quote == b'\'' || quote == b'"' && !mode.ansi_quotes;
                while at < bytes.len() {
                    if string && !mode.no_backslash_escapes && bytes[at] == b'\\' {
                        at = (at + 2).min(bytes.len());
                        continue;
                    }
                    if bytes[at] == quote {
                        at += 1;
                        if bytes.get(at) == Some(&quote) {
                            at += 1;
                            continue;
                        }
                        closed = true;
                        break;
                    }
                    at += 1;
                }
                if !closed {
                    return Err("Unterminated quoted token in generated SQL.".into());
                }
                out.push_str(&sql[start..at]);
            }
            b'?' => {
                if bytes.get(at + 1).is_some_and(u8::is_ascii_digit) {
                    return Err(
                        "Numbered placeholders are not supported in generated MySQL SQL.".into(),
                    );
                }
                let value = parameters
                    .get(parameter)
                    .ok_or("Missing reviewed SQL parameter")?;
                let value = literal(value)?;
                if out
                    .len()
                    .saturating_add(value.len())
                    .saturating_add(sql.len() - at - 1)
                    > LIMIT
                {
                    return Err("Reviewed statement exceeds 16 MiB.".into());
                }
                out.push_str(&value);
                parameter += 1;
                at += 1;
            }
            b'#' => return Err("Comments are not supported in generated SQL.".into()),
            b'-' if bytes.get(at + 1) == Some(&b'-') => {
                return Err("Comments are not supported in generated SQL.".into());
            }
            b'/' if bytes.get(at + 1) == Some(&b'*') => {
                return Err("Comments are not supported in generated SQL.".into());
            }
            _ => {
                let c = sql[at..].chars().next().unwrap();
                out.push(c);
                at += c.len_utf8();
            }
        }
        if out.len() > LIMIT {
            return Err("Reviewed statement exceeds 16 MiB.".into());
        }
    }
    if parameter != parameters.len() {
        return Err("Unused reviewed SQL parameters.".into());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn generated_binding_preserves_identifier_question_marks_and_exact_value_bytes() {
        for mode in [
            Mode::default(),
            Mode {
                ansi_quotes: true,
                no_backslash_escapes: true,
            },
        ] {
            assert_eq!(
                generated(
                    "UPDATE `a?``b` SET `日本`=? WHERE `id` <=> ? AND '?'='?'",
                    &[
                        Value::Text("O'Brien\\\0日本".into()),
                        Value::Blob(vec![0, 255])
                    ],
                    mode
                )
                .unwrap(),
                "UPDATE `a?``b` SET `日本`=CAST(X'4F27427269656E5C00E697A5E69CAC' AS CHAR) WHERE `id` <=> X'00FF' AND '?'='?'"
            );
        }
    }
    #[test]
    fn generated_binding_rejects_ambiguous_parameters_and_nonfinite_values() {
        for (sql, parameters) in [
            ("SELECT ?", vec![]),
            ("SELECT 1", vec![Value::Null]),
            ("SELECT ?1", vec![Value::Null]),
            ("SELECT '?' -- ?", vec![]),
            ("SELECT `unfinished", vec![]),
            ("SELECT ?", vec![Value::Real(f64::NAN)]),
        ] {
            assert!(
                generated(sql, &parameters, Mode::default()).is_err(),
                "{sql}"
            );
        }
        assert_eq!(
            generated(
                "SELECT ?,?,?",
                &[Value::Integer(i64::MIN), Value::Real(1.5), Value::Null],
                Mode::default()
            )
            .unwrap(),
            "SELECT -9223372036854775808,1.5,NULL"
        );
    }
}
