//! T-SQL batch boundaries. A semicolon does not end a batch: local variables,
//! TRY/CATCH, and BEGIN/END blocks retain their execution scope. GO is a client
//! separator only on its own line outside strings, bracket identifiers/comments.
use std::ops::Range;
#[derive(Clone, Copy, PartialEq)]
enum State {
    Normal,
    Quote(u8),
    Bracket,
    Comment(usize),
}
pub fn batches(sql: &str, strict: bool) -> Result<Vec<Range<usize>>, String> {
    let mut state = State::Normal;
    let mut start = 0;
    let mut offset = 0;
    let mut out = vec![];
    for line in sql.split_inclusive('\n') {
        let trimmed = line.trim();
        if state == State::Normal {
            let candidate = trimmed.split_once("--").map_or(trimmed, |(s, _)| s).trim();
            if candidate.eq_ignore_ascii_case("GO") {
                if !sql[start..offset].trim().is_empty() {
                    out.push(start..offset);
                }
                offset += line.len();
                start = offset;
                continue;
            }
            if candidate
                .split_whitespace()
                .next()
                .is_some_and(|s| s.eq_ignore_ascii_case("GO"))
            {
                return Err("GO repetition counts are not supported. Repeat a batch explicitly to avoid accidental repeated writes.".into());
            }
        }
        let bytes = line.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            match state {
                State::Normal => match bytes[i] {
                    b'\'' | b'"' => state = State::Quote(bytes[i]),
                    b'[' => state = State::Bracket,
                    b'-' if bytes.get(i + 1) == Some(&b'-') => break,
                    b'/' if bytes.get(i + 1) == Some(&b'*') => {
                        state = State::Comment(1);
                        i += 1;
                    }
                    _ => {}
                },
                State::Quote(q) if bytes[i] == q => {
                    if bytes.get(i + 1) == Some(&q) {
                        i += 1;
                    } else {
                        state = State::Normal;
                    }
                }
                State::Bracket if bytes[i] == b']' => {
                    if bytes.get(i + 1) == Some(&b']') {
                        i += 1;
                    } else {
                        state = State::Normal;
                    }
                }
                State::Comment(depth) => {
                    if bytes.get(i..i + 2) == Some(b"/*") {
                        state = State::Comment(depth + 1);
                        i += 1;
                    } else if bytes.get(i..i + 2) == Some(b"*/") {
                        state = if depth == 1 {
                            State::Normal
                        } else {
                            State::Comment(depth - 1)
                        };
                        i += 1;
                    }
                }
                _ => {}
            }
            i += 1;
        }
        offset += line.len();
    }
    if strict && state != State::Normal {
        return Err("Unterminated T-SQL string, identifier, or comment".into());
    }
    if !sql[start..].trim().is_empty() {
        out.push(start..sql.len());
    }
    Ok(out)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn batches_keep_blocks_and_do_not_split_quoted_go() {
        let sql = "DECLARE @x int = 1; SELECT @x;\nGO -- next\nSELECT 'a\nGO\nb', [a]];b]; /* nested /* GO */ */\nGO\nSELECT 3;";
        let ranges = batches(sql, true).unwrap();
        assert_eq!(ranges.len(), 3);
        assert!(sql[ranges[0].clone()].contains("SELECT @x"));
        assert!(sql[ranges[1].clone()].contains("GO\nb"));
        assert!(batches("SELECT 1\nGO 100", true).is_err());
        assert!(batches("SELECT [unclosed", true).is_err());
    }
}
