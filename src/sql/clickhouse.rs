//! Linear statement boundaries following ClickHouse's Lexer.cpp. This scanner
//! does not allocate token text and keeps unfinished literals in the editor tail.
use std::ops::Range;
pub fn ranges(sql: &str, strict: bool) -> Result<Vec<Range<usize>>, String> {
    scan(sql, strict).map(|(ranges, _)| ranges)
}
pub fn parentheses_allowed(sql: &str) -> bool {
    scan(sql, true).is_ok_and(|(_, open_comment)| !open_comment)
}
fn scan(sql: &str, strict: bool) -> Result<(Vec<Range<usize>>, bool), String> {
    let mut open_comment = false;
    let b = sql.as_bytes();
    let (mut i, mut start, mut code, mut insert) = (0, 0, false, false);
    let mut out = Vec::new();
    while i < b.len() {
        if b.get(i..i + 2) == Some(b"--")
            || b.get(i..i + 2) == Some(b"//")
            || b[i] == b'#' && matches!(b.get(i + 1), Some(b' ' | b'!'))
        {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
            open_comment = i == b.len();
        } else if b.get(i..i + 2) == Some(b"/*") {
            if let Some(end) = super::pg_comment_end(b, i) {
                i = end;
            } else if strict {
                return Err("Unterminated ClickHouse comment".into());
            } else {
                i = b.len();
            }
        } else if matches!(b[i], b'\'' | b'"' | b'`') {
            code = true;
            let quote = b[i];
            i += 1;
            let mut closed = false;
            while i < b.len() {
                if b[i] == b'\\' {
                    i = (i + 2).min(b.len());
                } else if b[i] == quote {
                    i += 1;
                    if b.get(i) == Some(&quote) {
                        i += 1;
                    } else {
                        closed = true;
                        break;
                    }
                } else {
                    i += 1;
                }
            }
            if !closed && strict {
                return Err("Unterminated ClickHouse quote".into());
            }
        } else if b.get(i..i + 3) == Some("‘".as_bytes()) || b.get(i..i + 3) == Some("“".as_bytes())
        {
            code = true;
            let close = if b[i + 2] == 0x98 { "’" } else { "”" };
            i += 3;
            if let Some(end) = sql[i..].find(close) {
                i += end + close.len();
            } else if strict {
                return Err("Unterminated ClickHouse Unicode quote".into());
            } else {
                i = b.len();
            }
        } else if b[i] == b'$' {
            code = true;
            let mut end = i + 1;
            while end < b.len() && (b[end].is_ascii_alphanumeric() || b[end] == b'_') {
                end += 1;
            }
            if b.get(end) == Some(&b'$') {
                let tag = &sql[i..end + 1];
                if let Some(close) = sql[end + 1..].find(tag) {
                    i = end + 1 + close + tag.len();
                } else if strict {
                    return Err("Unterminated ClickHouse heredoc".into());
                } else {
                    i = b.len();
                }
            } else {
                i = end;
            }
        } else if b[i].is_ascii_alphabetic() || b[i] == b'_' {
            let word = i;
            i += 1;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || matches!(b[i], b'_' | b'$')) {
                i += 1;
            }
            if !code {
                insert = sql[word..i].eq_ignore_ascii_case("INSERT");
            }
            code = true;
            // INSERT FORMAT switches to a data parser: payload semicolons are
            // not SQL statement boundaries. Never select its data as SQL.
            if insert && sql[word..i].eq_ignore_ascii_case("FORMAT") {
                i = b.len();
            }
        } else if b[i] == b';' {
            i += 1;
            if code {
                out.push(start..i);
            }
            start = i;
            code = false;
            insert = false;
        } else {
            let ch = sql[i..].chars().next().unwrap();
            if !ch.is_whitespace() {
                code = true;
            }
            i += ch.len_utf8();
        }
    }
    if code {
        out.push(start..sql.len());
    }
    Ok((out, open_comment))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn registered_engines_and_pairing_use_their_lexical_rules() {
        use super::super::Dialect;
        assert_eq!(Dialect::for_engine("ClickHouse"), Dialect::ClickHouse);
        assert_eq!(Dialect::for_engine("Amazon Redshift"), Dialect::Redshift);
        assert_eq!(Dialect::for_engine("PostgreSQL"), Dialect::Postgres);
        for engine in [
            "CockroachDB",
            "Greenplum",
            "DuckDB",
            "Vertica",
            "Amazon Athena",
        ] {
            assert_eq!(Dialect::for_engine(engine), Dialect::Postgres, "{engine}");
        }
        assert!(matches!(
            Dialect::for_engine("SingleStore"),
            Dialect::Mysql(_)
        ));
        for engine in ["libSQL", "Cloudflare D1"] {
            assert_eq!(Dialect::for_engine(engine), Dialect::Sqlite);
        }
        for prefix in [
            "SELECT 'a\\'",
            "SELECT `a\\`",
            "SELECT \"a\\\"",
            "SELECT $t$;",
            "SELECT 1 // comment",
            "# comment",
            "/* nested /* */",
        ] {
            assert!(!parentheses_allowed(prefix), "{prefix}");
        }
        assert!(parentheses_allowed("SELECT 'a\\\''; "));
    }
    #[test]
    fn literals_identifiers_comments_and_payload_remain_whole() {
        for body in [
            r"'a\'; DROP TABLE hidden; still string'",
            r#""a\"; DROP TABLE hidden; identifier""#,
            r"`a\`; DROP TABLE hidden; identifier`",
            "$tag$; DROP TABLE hidden;$tag$",
            "$123$; x;$123$",
            "‘x; y’",
            "“x; y”",
            "'a'';b'",
        ] {
            let sql = format!("SELECT {body}; SELECT 2;");
            let parts = ranges(&sql, true).unwrap();
            assert_eq!(parts.len(), 2, "{sql}");
            let caret = sql.find(';').unwrap();
            let chars = sql[..caret].chars().count();
            let selected = super::super::execution_range_for_dialect(
                &sql,
                chars..chars,
                false,
                super::super::Dialect::ClickHouse,
            )
            .unwrap();
            assert!(sql[selected].starts_with("SELECT "));
        }
        assert_eq!(
            ranges(
                "/* a /* ; */ b */ // ;\n# ;\n#! ;\nSELECT 1; SELECT 2",
                true
            )
            .unwrap()
            .len(),
            2
        );
        assert_eq!(
            ranges(
                "\u{2003}INSERT INTO t FORMAT CSV\n1; DROP TABLE hidden;",
                true
            )
            .unwrap()
            .len(),
            1
        );
        assert!(ranges("SELECT 'unfinished; DROP x", true).is_err());
        assert_eq!(
            ranges("SELECT 'unfinished; DROP x", false).unwrap().len(),
            1
        );
        assert!(ranges("SELECT $tag$unfinished;", true).is_err());
    }
}
