//! GoogleSQL boundaries, without allocating token text on the editor hot path.
//! Covers single/double/triple strings, raw/bytes prefixes, escaped backtick names,
//! and #, --, /* */ comments. SQL scripts remain rejected by the cloud driver.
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
    let mut index = 0;
    let mut start = 0;
    let mut code = false;
    while index < bytes.len() {
        match bytes[index] {
            b'#' => {
                while index < bytes.len() && bytes[index] != b'\n' {
                    index += 1;
                }
                open_line_comment = index == bytes.len();
            }
            b'-' if bytes.get(index + 1) == Some(&b'-') => {
                index += 2;
                while index < bytes.len() && bytes[index] != b'\n' {
                    index += 1;
                }
                open_line_comment = index == bytes.len();
            }
            b'/' if bytes.get(index + 1) == Some(&b'*') => {
                index += 2;
                let mut closed = false;
                while index < bytes.len() {
                    if bytes.get(index..index + 2) == Some(b"*/") {
                        index += 2;
                        closed = true;
                        break;
                    }
                    index += 1;
                }
                if !closed && strict {
                    return Err("Unterminated BigQuery block comment");
                }
            }
            b'\'' | b'"' | b'`' => {
                code = true;
                let quote = bytes[index];
                let width = if quote != b'`'
                    && bytes.get(index..index + 3) == Some(&[quote, quote, quote])
                {
                    3
                } else {
                    1
                };
                index += width;
                let mut closed = false;
                while index < bytes.len() {
                    if bytes[index] == b'\\' {
                        index = (index + 2).min(bytes.len());
                        continue;
                    }
                    if bytes[index] == quote
                        && (width == 1
                            || bytes.get(index..index + 3) == Some(&[quote, quote, quote]))
                    {
                        index += width;
                        closed = true;
                        break;
                    }
                    index += 1;
                }
                if !closed && strict {
                    return Err("Unterminated BigQuery string or quoted identifier");
                }
            }
            b';' => {
                index += 1;
                if code {
                    emit(start..index);
                }
                start = index;
                code = false;
            }
            byte => {
                if !byte.is_ascii_whitespace() {
                    code = true;
                }
                index += 1;
            }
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
    fn pairing_keeps_unfinished_context() {
        assert!(ranges("SELECT r'raw\\'", true).is_err());
        assert!(!parentheses_allowed("SELECT r'raw\\'"));
        assert!(!parentheses_allowed("SELECT '''open"));
        assert!(!parentheses_allowed("# open"));
        assert!(!parentheses_allowed("-- open"));
        assert!(parentheses_allowed("-- closed\nSELECT "));
    }
    #[test]
    fn triple_strings_backticks_and_comments_keep_semicolons() {
        let sql = "SELECT '''one;\ntwo''', \"\"\"three;four\"\"\", `project.dataset.a;b`; # trailing ;\nSELECT rb'''raw;\\tail'''; -- ;\nSELECT b'bytes;';";
        let statements = ranges(sql, true).unwrap();
        assert_eq!(statements.len(), 3);
        assert!(sql[statements[0].clone()].contains("a;b"));
        assert!(sql[statements[1].clone()].contains("raw;"));
        assert!(
            ranges("# comment;\n/* comment; */", true)
                .unwrap()
                .is_empty()
        );
    }
    #[test]
    fn unicode_and_incomplete_edits_are_bounded() {
        let sql = "SELECT '日本;🦀'; SELECT '''unfinished;";
        assert!(ranges(sql, true).is_err());
        let spans = ranges(sql, false).unwrap();
        assert_eq!(spans.len(), 2);
        assert_eq!(&sql[spans[0].clone()], "SELECT '日本;🦀';");
        assert_eq!(spans[1].end, sql.len());
    }
    #[test]
    fn backslash_quotes_match_google_lexer() {
        let sql = "SELECT 'escaped\\';still'; SELECT r'raw\\';still'; SELECT 2;";
        assert_eq!(ranges(sql, true).unwrap().len(), 3);
    }
}
