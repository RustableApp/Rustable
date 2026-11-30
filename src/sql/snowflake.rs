//! Snowflake statement boundaries: backslash single quotes, doubled identifier
//! quotes, $$ literal strings, and --, //, # and block comments.
use std::ops::Range;
pub fn ranges(sql: &str, strict: bool) -> Result<Vec<Range<usize>>, String> {
    let mut out = Vec::new();
    scan(sql, strict, |range| out.push(range)).map_err(str::to_owned)?;
    Ok(out)
}
pub fn parentheses_allowed(sql: &str) -> bool {
    scan(sql, true, |_| {}).is_ok_and(|open_line_comment| !open_line_comment)
}
fn scan(sql: &str, strict: bool, mut emit: impl FnMut(Range<usize>)) -> Result<bool, &'static str> {
    let mut open_line_comment = false;
    let b = sql.as_bytes();
    let (mut i, mut start, mut code) = (0, 0, false);
    while i < b.len() {
        if b[i].is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if b[i] == b'#' || b.get(i..i + 2) == Some(b"--") || b.get(i..i + 2) == Some(b"//") {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
            open_line_comment = i == b.len();
            continue;
        }
        if b.get(i..i + 2) == Some(b"/*") {
            let mut depth = 1;
            i += 2;
            while i < b.len() && depth > 0 {
                if b.get(i..i + 2) == Some(b"/*") {
                    depth += 1;
                    i += 2;
                } else if b.get(i..i + 2) == Some(b"*/") {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            if depth > 0 && strict {
                return Err("Unterminated Snowflake comment");
            }
            continue;
        }
        if b[i] == b';' {
            if code {
                emit(start..i + 1);
            }
            i += 1;
            start = i;
            code = false;
            continue;
        }
        code = true;
        if b.get(i..i + 2) == Some(b"$$") {
            i += 2;
            if let Some(end) = sql[i..].find("$$") {
                i += end + 2;
            } else if strict {
                return Err("Unterminated Snowflake dollar string");
            } else {
                i = b.len();
            }
        } else if matches!(b[i], b'\'' | b'"') {
            let q = b[i];
            i += 1;
            let mut closed = false;
            while i < b.len() {
                if q == b'\'' && b[i] == b'\\' {
                    i = (i + 2).min(b.len());
                } else if b[i] == q {
                    i += 1;
                    if b.get(i) == Some(&q) {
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
                return Err("Unterminated Snowflake quote");
            }
        } else {
            i += 1;
        }
    }
    if code {
        emit(start..sql.len());
    }
    Ok(open_line_comment)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pairing_keeps_unfinished_lexical_context() {
        assert!(!parentheses_allowed("SELECT 'open"));
        assert!(!parentheses_allowed("SELECT \"open"));
        assert!(!parentheses_allowed("-- open"));
        assert!(!parentheses_allowed("/* open"));
        assert!(parentheses_allowed("-- closed\nSELECT "));
        assert!(!parentheses_allowed("SELECT $$open"));
        assert!(!parentheses_allowed("// open"));
        assert!(!parentheses_allowed("# open"));
        assert!(parentheses_allowed("SELECT $$closed$$ "));
    }
    #[test]
    fn strings_identifiers_and_comments_keep_statement_boundaries() {
        assert_eq!(
            super::super::Dialect::for_engine("Snowflake"),
            super::super::Dialect::Snowflake
        );
        let sql = "SELECT 'a\\'; hidden', $$b; ' \\$$, \"a\\\"; SELECT 2; // ;hidden\n# hidden;\n SELECT 3";
        let r = ranges(sql, true).unwrap();
        assert_eq!(r.len(), 3);
        assert!(sql[r[0].clone()].ends_with("\"a\\\";"));
        assert!(ranges("SELECT 'bad\\'", true).is_err());
        assert!(ranges("SELECT $$bad", true).is_err());
        assert!(ranges("// ; hidden\n# hidden;", true).unwrap().is_empty());
    }
}
