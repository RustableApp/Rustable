//! Oracle SQL statement boundaries, including q'[...]' / nq'...' alternatives.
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
    let bytes = sql.as_bytes();
    let mut i = 0;
    let mut start = 0;
    let mut code = false;
    while i < bytes.len() {
        match bytes[i] {
            b'-' if bytes.get(i + 1) == Some(&b'-') => {
                i += 2;
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
                open_line_comment = i == bytes.len();
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                if let Some(end) = sql[i + 2..].find("*/") {
                    i += end + 4;
                } else if strict {
                    return Err("Unterminated Oracle comment");
                } else {
                    i = bytes.len();
                }
            }
            b'\'' if alternative_prefix(bytes, i) => {
                code = true;
                let Some(delimiter) = sql[i + 1..].chars().next() else {
                    if strict {
                        return Err("Unterminated Oracle alternative quote");
                    }
                    break;
                };
                if delimiter.is_whitespace() {
                    return Err("Invalid Oracle alternative quote delimiter");
                }
                let end = match delimiter {
                    '[' => ']',
                    '{' => '}',
                    '(' => ')',
                    '<' => '>',
                    other => other,
                };
                let mut encoded = [0u8; 5];
                let length = end.encode_utf8(&mut encoded[..4]).len();
                encoded[length] = b'\'';
                let closing = &encoded[..length + 1];
                let body = i + 1 + delimiter.len_utf8();
                if let Some(length) = bytes[body..]
                    .windows(closing.len())
                    .position(|window| window == closing)
                {
                    i = body + length + closing.len();
                } else if strict {
                    return Err("Unterminated Oracle alternative quote");
                } else {
                    i = bytes.len();
                }
            }
            b'\'' | b'"' => {
                code = true;
                let quote = bytes[i];
                i += 1;
                let mut closed = false;
                while i < bytes.len() {
                    if bytes[i] == quote {
                        if bytes.get(i + 1) == Some(&quote) {
                            i += 2;
                            continue;
                        }
                        i += 1;
                        closed = true;
                        break;
                    }
                    i += 1;
                }
                if !closed && strict {
                    return Err("Unterminated Oracle quote");
                }
            }
            b';' => {
                i += 1;
                if code {
                    emit(start..i);
                }
                start = i;
                code = false;
            }
            byte => {
                if !byte.is_ascii_whitespace() {
                    code = true;
                }
                i += 1;
            }
        }
    }
    if code {
        emit(start..sql.len());
    }
    Ok(open_line_comment)
}
fn alternative_prefix(bytes: &[u8], quote: usize) -> bool {
    let ident = |b: u8| b.is_ascii_alphanumeric() || b"_$#".contains(&b) || b >= 128;
    if quote >= 1
        && matches!(bytes[quote - 1], b'q' | b'Q')
        && (quote == 1 || !ident(bytes[quote - 2]))
    {
        return true;
    }
    quote >= 2
        && matches!(bytes[quote - 2], b'n' | b'N')
        && matches!(bytes[quote - 1], b'q' | b'Q')
        && (quote == 2 || !ident(bytes[quote - 3]))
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
        assert!(!parentheses_allowed("SELECT q'[open"));
        assert!(!parentheses_allowed("SELECT q'🦀open"));
        assert!(parentheses_allowed("SELECT q'🦀closed🦀' "));
    }
    #[test]
    fn alternative_quotes_never_expose_embedded_statements() {
        let sql = "SELECT q'[a'; DROP TABLE users; still text]' FROM dual; SELECT nq'<日本;''>' FROM dual; SELECT q'🦀x;y🦀' FROM dual;";
        let spans = ranges(sql, true).unwrap();
        assert_eq!(spans.len(), 3);
        assert!(sql[spans[0].clone()].contains("DROP TABLE users"));
        assert!(ranges("SELECT q'[unfinished;", true).is_err());
        assert_eq!(ranges("SELECT q'[unfinished;", false).unwrap().len(), 1);
    }
}
