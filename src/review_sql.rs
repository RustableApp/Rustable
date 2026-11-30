//! Display-only expansion of generated database statements. Execution stays bound.
use crate::db::Value;

fn literal(value: &Value) -> String {
    match value {
        Value::Null => "NULL".into(),
        Value::Integer(n) => n.to_string(),
        Value::Real(n) if n.is_nan() => "NULL".into(),
        Value::Real(n) if n.is_infinite() => if n.is_sign_negative() {
            "-9e999"
        } else {
            "9e999"
        }
        .into(),
        Value::Real(n) => format!("{n:?}"),
        Value::Text(s) if s.contains('\0') => format!("CAST({} AS TEXT)", blob(s.as_bytes())),
        Value::Text(s) => format!("'{}'", s.replace('\'', "''")),
        Value::Blob(bytes) => blob(bytes),
    }
}
fn blob(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut out = String::from("X'");
    for byte in bytes {
        write!(out, "{byte:02X}").unwrap();
    }
    out.push('\'');
    out
}

pub fn expand(sql: &str, parameters: &[Value]) -> String {
    expand_impl(sql, parameters, false, false, false, false)
}

/// Readable presentation of our generated bound statements; never used for execution.
/// Only recognize the exact cast chain emitted by the PostgreSQL change planner.
pub fn readable(sql: &str, parameters: &[Value]) -> String {
    expand_impl(sql, parameters, true, false, false, false)
}

pub fn readable_dialect(sql: &str, parameters: &[Value], dialect: crate::sql::Dialect) -> String {
    if matches!(dialect, crate::sql::Dialect::Mysql(_)) {
        expand_impl(sql, parameters, true, true, false, false)
    } else if dialect == crate::sql::Dialect::SqlServer {
        expand_impl(sql, parameters, true, false, true, false)
    } else {
        readable(sql, parameters)
    }
}

/// DuckDB1.2 uses explicit hex decoding; X'...' is not a BLOB literal there.
pub fn readable_duckdb(sql: &str, parameters: &[Value]) -> String {
    expand_impl(sql, parameters, true, false, false, true)
}

pub fn readable_for_engine(
    sql: &str,
    parameters: &[Value],
    dialect: crate::sql::Dialect,
    engine: &str,
) -> String {
    if engine == "DuckDB" {
        readable_duckdb(sql, parameters)
    } else {
        readable_dialect(sql, parameters, dialect)
    }
}

fn duckdb_literal(value: &Value) -> String {
    let hex = |bytes: &[u8]| {
        let quoted = blob(bytes);
        quoted[2..quoted.len() - 1].to_owned()
    };
    match value {
        Value::Blob(bytes) => format!("from_hex('{}')", hex(bytes)),
        Value::Text(text) if text.contains('\0') => {
            format!("decode(from_hex('{}'))", hex(text.as_bytes()))
        }
        Value::Real(value) if value.is_nan() => "CAST('NaN' AS DOUBLE)".into(),
        Value::Real(value) if value.is_infinite() => format!(
            "CAST('{}Infinity' AS DOUBLE)",
            if value.is_sign_negative() { "-" } else { "" }
        ),
        _ => literal(value),
    }
}

fn sqlserver_literal(value: &Value) -> String {
    fn hex(bytes: &[u8]) -> String {
        let quoted = blob(bytes);
        format!("0x{}", &quoted[2..quoted.len() - 1])
    }
    match value {
        Value::Text(text) if text.contains('\0') => {
            let bytes = text
                .encode_utf16()
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>();
            format!("CONVERT(nvarchar(max), {})", hex(&bytes))
        }
        Value::Text(text) => format!("N'{}'", text.replace('\'', "''")),
        Value::Blob(bytes) => hex(bytes),
        _ => literal(value),
    }
}

fn mysql_literal(value: &Value) -> String {
    match value {
        Value::Real(value) if value.is_finite() => {
            let number = format!("{value:?}");
            if number.contains(['e', 'E']) {
                number
            } else {
                format!("{number}e0")
            }
        }
        // Hex conversion preserves UTF-8, NUL and backslashes in both normal
        // and NO_BACKSLASH_ESCAPES modes, without unreadable escape guessing.
        Value::Text(text) if text.contains(['\\', '\0']) => {
            format!("CONVERT({} USING utf8mb4)", blob(text.as_bytes()))
        }
        _ => literal(value),
    }
}

fn expand_impl(
    sql: &str,
    parameters: &[Value],
    readable: bool,
    mysql: bool,
    sqlserver: bool,
    duckdb: bool,
) -> String {
    let mut out = String::with_capacity(sql.len());
    let mut chars = sql.chars().peekable();
    let mut parameter = 0;
    while let Some(c) = chars.next() {
        match c {
            '\'' | '"' | '`' | '[' => {
                let end = if c == '[' { ']' } else { c };
                out.push(c);
                while let Some(c) = chars.next() {
                    out.push(c);
                    if c == end {
                        if chars.peek() == Some(&end) {
                            out.push(chars.next().unwrap());
                        } else {
                            break;
                        }
                    }
                }
            }
            '-' if chars.peek() == Some(&'-') => {
                out.push(c);
                for c in chars.by_ref() {
                    out.push(c);
                    if c == '\n' {
                        break;
                    }
                }
            }
            '/' if chars.peek() == Some(&'*') => {
                out.push(c);
                out.push(chars.next().unwrap());
                while let Some(c) = chars.next() {
                    out.push(c);
                    if c == '*' && chars.peek() == Some(&'/') {
                        out.push(chars.next().unwrap());
                        break;
                    }
                }
            }
            '?' => {
                let mut digits = String::new();
                while chars.peek().is_some_and(char::is_ascii_digit) {
                    digits.push(chars.next().unwrap());
                }
                let index = digits
                    .parse::<usize>()
                    .ok()
                    .and_then(|i| i.checked_sub(1))
                    .unwrap_or(parameter);
                if let Some(value) = parameters.get(index) {
                    out.push_str(&if duckdb {
                        duckdb_literal(value)
                    } else if sqlserver {
                        sqlserver_literal(value)
                    } else if mysql {
                        mysql_literal(value)
                    } else {
                        literal(value)
                    });
                } else {
                    out.push('?');
                    out.push_str(&digits);
                }
                parameter = parameter.max(index + 1);
            }
            '$' if chars.peek().is_some_and(char::is_ascii_digit) => {
                let mut digits = String::new();
                while chars.peek().is_some_and(char::is_ascii_digit) {
                    digits.push(chars.next().unwrap());
                }
                if let Some(value) = digits
                    .parse::<usize>()
                    .ok()
                    .and_then(|index| index.checked_sub(1))
                    .and_then(|index| parameters.get(index))
                {
                    if readable {
                        let remainder: String = chars.clone().collect();
                        if let Some((length, schema, ty)) = generated_cast(&remainder) {
                            out.push_str(&typed_literal(value, &schema, &ty));
                            for _ in 0..remainder[..length].chars().count() {
                                chars.next();
                            }
                            continue;
                        }
                    }
                    match value {
                        // E strings preserve backslashes even if the server's
                        // standard_conforming_strings setting differs.
                        Value::Text(text) => out.push_str(&format!(
                            "E'{}'",
                            text.replace('\\', "\\\\").replace('\'', "''")
                        )),
                        Value::Blob(bytes) => {
                            let hex = blob(bytes);
                            out.push_str(&format!("decode({}, 'hex')", &hex[1..]));
                        }
                        other => out.push_str(&literal(other)),
                    }
                } else {
                    out.push('$');
                    out.push_str(&digits);
                }
            }
            _ => out.push(c),
        }
    }
    out
}

// Parse quoted identifiers, including embedded doubled quotes. No transformations of
// arbitrary SQL, string contents, comments, or user-authored casts are performed.
fn generated_cast(sql: &str) -> Option<(usize, String, String)> {
    fn identifier(input: &str) -> Option<(usize, String)> {
        let mut chars = input.char_indices();
        if chars.next()?.1 != '"' {
            return None;
        }
        let mut name = String::new();
        while let Some((offset, c)) = chars.next() {
            if c == '"' {
                if chars.clone().next().is_some_and(|(_, c)| c == '"') {
                    chars.next();
                    name.push('"');
                } else {
                    return Some((offset + 1, name));
                }
            } else {
                name.push(c);
            }
        }
        None
    }
    let prefix = "::pg_catalog.text::";
    let rest = sql.strip_prefix(prefix)?;
    let (a, schema) = identifier(rest)?;
    let (b, ty) = identifier(rest[a..].strip_prefix('.')?)?;
    Some((prefix.len() + a + 1 + b, schema, ty))
}

fn numeric_literal(text: &str) -> bool {
    // SQL numeric tokens, without loss from parsing large integers/precise decimals.
    let text = text.strip_prefix(['+', '-']).unwrap_or(text);
    let (mantissa, exponent) = text
        .find(['e', 'E'])
        .map_or((text, None), |i| (&text[..i], Some(&text[i + 1..])));
    let mut digits = 0;
    let mut dots = 0;
    for c in mantissa.chars() {
        if c.is_ascii_digit() {
            digits += 1;
        } else if c == '.' {
            dots += 1;
        } else {
            return false;
        }
    }
    digits > 0
        && dots <= 1
        && exponent.is_none_or(|exponent| {
            let exponent = exponent.strip_prefix(['+', '-']).unwrap_or(exponent);
            !exponent.is_empty() && exponent.bytes().all(|c| c.is_ascii_digit())
        })
}

fn pg_string(text: &str) -> String {
    if text.contains('\\') {
        format!("E'{}'", text.replace('\\', "\\\\").replace('\'', "''"))
    } else {
        format!("'{}'", text.replace('\'', "''"))
    }
}

fn typed_literal(value: &Value, schema: &str, ty: &str) -> String {
    if matches!(value, Value::Null) {
        return "NULL".into();
    }
    let Value::Text(text) = value else {
        return literal(value);
    };
    if schema == "pg_catalog" {
        match ty {
            "int2" | "int4" | "int8" | "oid" | "numeric" | "float4" | "float8"
                if numeric_literal(text) =>
            {
                return text.clone();
            }
            "bool" if matches!(text.as_str(), "t" | "true") => return "TRUE".into(),
            "bool" if matches!(text.as_str(), "f" | "false") => return "FALSE".into(),
            "text" | "varchar" | "bpchar" | "name" => return pg_string(text),
            _ => {}
        }
    }
    // Preserve domains, enums, arrays, dates, nonfinite floats, and other typed values.
    format!(
        "{}::\"{}\".\"{}\"",
        pg_string(text),
        schema.replace('"', "\"\""),
        ty.replace('"', "\"\"")
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn readable_changes_render_numbers_without_binding_casts() {
        let sql = r#"UPDATE "public"."address" SET "available" = $1::pg_catalog.text::"pg_catalog"."numeric" WHERE "id" = $2::pg_catalog.text::"pg_catalog"."int4";"#;
        let values = [
            Value::Text("1.00000000000000000001".into()),
            Value::Text("5".into()),
        ];
        assert_eq!(
            readable(sql, &values),
            r#"UPDATE "public"."address" SET "available" = 1.00000000000000000001 WHERE "id" = 5;"#
        );
        // Exact expansion remains available for diagnostics, execution remains bound.
        assert!(expand(sql, &values).contains("::pg_catalog.text::"));
    }

    #[test]
    fn readable_values_keep_text_quoting_and_meaningful_types() {
        for (ty, value, expected) in [
            ("text", "123", "'123'"),
            ("text", "O'Brien", "'O''Brien'"),
            ("text", r"a\b", r"E'a\\b'"),
            ("bool", "t", "TRUE"),
            ("bool", "false", "FALSE"),
            ("numeric", "-1.25e+30", "-1.25e+30"),
            ("numeric", "NaN", "'NaN'::\"pg_catalog\".\"numeric\""),
            (
                "int4",
                "1; DELETE FROM t",
                "'1; DELETE FROM t'::\"pg_catalog\".\"int4\"",
            ),
            ("_int4", "{1,2}", "'{1,2}'::\"pg_catalog\".\"_int4\""),
        ] {
            let sql = format!("$1::pg_catalog.text::\"pg_catalog\".\"{ty}\"");
            assert_eq!(readable(&sql, &[Value::Text(value.into())]), expected);
            assert_eq!(readable(&sql, &[Value::Null]), "NULL");
        }
        assert_eq!(
            readable(
                r#"$1::pg_catalog.text::"custom"."my""enum""#,
                &[Value::Text("ready".into())]
            ),
            r#"'ready'::"custom"."my""enum""#
        );
    }

    #[test]
    fn readable_only_rewrites_generated_parameter_casts() {
        let sql = r#"SELECT '$1::pg_catalog.text::"pg_catalog"."int4"', "$1", $1::pg_catalog.int4, $2; -- $1::pg_catalog.text::"pg_catalog"."int4""#;
        assert_eq!(
            readable(sql, &[Value::Text("4".into())]),
            expand(sql, &[Value::Text("4".into())])
        );
        for invalid in ["", ".", "-", "1e", "1e+", "1e2e3", "1.2.3", "1 --comment"] {
            assert!(!numeric_literal(invalid), "{invalid}");
        }
    }

    #[test]
    fn postgres_numbered_parameters_keep_typed_casts_and_escape_literal_backslashes() {
        assert_eq!(
            expand(
                "UPDATE \"$1\" SET \"name\"=$2::pg_catalog.text WHERE \"id\"=$1::pg_catalog.int4 AND \"nullable\" IS NOT DISTINCT FROM $3; -- $2",
                &[
                    Value::Text("4".into()),
                    Value::Text("O'Brien\\path".into()),
                    Value::Null
                ]
            ),
            "UPDATE \"$1\" SET \"name\"=E'O''Brien\\\\path'::pg_catalog.text WHERE \"id\"=E'4'::pg_catalog.int4 AND \"nullable\" IS NOT DISTINCT FROM NULL; -- $2"
        );
    }
    #[test]
    fn expansion_preserves_quoted_identifiers_comments_and_parameter_order() {
        assert_eq!(
            expand(
                "UPDATE \"why?\" SET x=? WHERE y=?; -- ?\n/* ? */ SELECT '?', ?1;",
                &[Value::Text("O'Brien".into()), Value::Null]
            ),
            "UPDATE \"why?\" SET x='O''Brien' WHERE y=NULL; -- ?\n/* ? */ SELECT '?', 'O''Brien';"
        );
    }
    #[test]
    fn mysql_review_preserves_backslashes_and_nul_in_all_modes() {
        for mode in [
            crate::sql::mysql::Mode::default(),
            crate::sql::mysql::Mode {
                ansi_quotes: true,
                no_backslash_escapes: true,
            },
        ] {
            let dialect = crate::sql::Dialect::Mysql(mode);
            assert_eq!(
                readable_dialect(
                    "UPDATE `why?` SET `value`=? WHERE id=?",
                    &[Value::Text("a\\b\0".into()), Value::Integer(1)],
                    dialect
                ),
                "UPDATE `why?` SET `value`=CONVERT(X'615C6200' USING utf8mb4) WHERE id=1"
            );
            assert_eq!(
                readable_dialect("SELECT ?", &[Value::Text("O'Brien".into())], dialect),
                "SELECT 'O''Brien'"
            );
        }
    }

    #[test]
    fn rendered_literals_round_trip_through_sqlite() {
        let db = rusqlite::Connection::open_in_memory().unwrap();
        for value in [
            Value::Integer(i64::MIN),
            Value::Real(607.0),
            Value::Text("".into()),
            Value::Text("a'\n?日本".into()),
            Value::Text("a\0b".into()),
            Value::Blob(vec![0, 255]),
            Value::Null,
        ] {
            let sql = expand("SELECT ?", std::slice::from_ref(&value));
            let rendered: rusqlite::types::Value = db.query_row(&sql, [], |r| r.get(0)).unwrap();
            let bound: rusqlite::types::Value = db
                .query_row("SELECT ?", rusqlite::params![&value], |r| r.get(0))
                .unwrap();
            assert_eq!(rendered, bound);
        }
    }
}

#[cfg(test)]
mod sqlserver_tests {
    use super::*;
    #[test]
    fn reviewed_tsql_uses_unicode_binary_and_escaped_brackets() {
        let result = readable_dialect(
            "UPDATE [why?]]next?] SET [t]=?, [b]=?, [n]=?",
            &[
                Value::Text("日本 'text'".into()),
                Value::Blob(vec![0, 255]),
                Value::Text("a\0😀".into()),
            ],
            crate::sql::Dialect::SqlServer,
        );
        assert_eq!(
            result,
            "UPDATE [why?]]next?] SET [t]=N'日本 ''text''', [b]=0x00FF, [n]=CONVERT(nvarchar(max), 0x610000003DD800DE)"
        );
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod duckdb_tests {
    use super::*;

    #[test]
    fn copied_duckdb_literals_preserve_binary_nul_unicode_and_nonfinite_numbers() {
        let db = duckdb::Connection::open_in_memory().unwrap();
        let text = "a\0日本\\O'Brien";
        let sql = readable_for_engine(
            "SELECT ?, ?, ?, ?, ?, '?'",
            &[
                Value::Blob(vec![0, 255]),
                Value::Text(text.into()),
                Value::Real(f64::NAN),
                Value::Real(f64::INFINITY),
                Value::Real(f64::NEG_INFINITY),
            ],
            crate::sql::Dialect::Postgres,
            "DuckDB",
        );
        db.query_row(&sql, [], |row| {
            assert_eq!(row.get::<_, Vec<u8>>(0)?, vec![0, 255]);
            assert_eq!(row.get::<_, String>(1)?, text);
            assert!(row.get::<_, f64>(2)?.is_nan());
            assert_eq!(row.get::<_, f64>(3)?, f64::INFINITY);
            assert_eq!(row.get::<_, f64>(4)?, f64::NEG_INFINITY);
            assert_eq!(row.get::<_, String>(5)?, "?");
            Ok(())
        })
        .unwrap();
        let values = [Value::Blob(vec![0, 255])];
        assert_eq!(
            readable_for_engine("SELECT ?", &values, crate::sql::Dialect::Sqlite, "SQLite"),
            readable_dialect("SELECT ?", &values, crate::sql::Dialect::Sqlite),
        );
    }
}
