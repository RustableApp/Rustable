//! Bounded inspection of server-emitted SingleStore DDL, not a general SQL parser.
use super::*;
use sqlparser::tokenizer::{Token, Tokenizer, Whitespace};
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Storage {
    Rowstore,
    Columnstore,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum KeyKind {
    Primary,
    Unique,
    Secondary,
    Shard,
    Sort,
    Fulltext,
}
#[derive(Clone, Debug)]
pub(super) struct Key {
    pub name: String,
    pub kind: KeyKind,
    pub columns: Vec<String>,
    pub enforced: bool,
}
#[derive(Clone, Debug)]
pub(super) struct Definition {
    pub storage: Storage,
    pub temporary: bool,
    pub reference: bool,
    pub computed: std::collections::HashSet<String>,
    pub columns: Vec<String>,
    pub keys: Vec<Key>,
    pub signature: Vec<String>,
}
fn word(token: Option<&Token>, expected: &str) -> bool {
    matches!(token,Some(Token::Word(w)) if w.quote_style.is_none() && w.value.eq_ignore_ascii_case(expected))
}
fn top_word(tokens: &[Token], expected: &str) -> bool {
    let mut depth = 0usize;
    for token in tokens {
        match token {
            Token::LParen => depth += 1,
            Token::RParen => depth = depth.saturating_sub(1),
            _ => {
                if depth == 0 && word(Some(token), expected) {
                    return true;
                }
            }
        }
    }
    false
}
fn key_columns(tokens: &[Token]) -> Result<Vec<String>, String> {
    let start = tokens
        .iter()
        .position(|t| matches!(t, Token::LParen))
        .ok_or("Missing index columns")?;
    let mut columns = vec![];
    let mut at = start + 1;
    while !matches!(tokens.get(at), Some(Token::RParen)) {
        let Some(Token::Word(name)) = tokens.get(at) else {
            return Err("Unsupported index expression; explicit column keys are required.".into());
        };
        columns.push(name.value.clone());
        at += 1;
        if word(tokens.get(at), "ASC") || word(tokens.get(at), "DESC") {
            at += 1;
        }
        match tokens.get(at) {
            Some(Token::Comma) => at += 1,
            Some(Token::RParen) => {}
            _ => return Err("Unsupported index column modifier.".into()),
        }
        if columns.len() > 512 {
            return Err("Index exceeds512columns.".into());
        }
    }
    Ok(columns)
}
pub(super) fn definition(ddl: &str, mode: Mode) -> Result<Definition, String> {
    if ddl.len() > 1024 * 1024 {
        return Err("SingleStore table definition exceeds1MiB.".into());
    }
    let tokens = Tokenizer::new(&crate::sql::mysql::Lexer(mode), ddl)
        .tokenize()
        .map_err(|e| e.to_string())?
        .into_iter()
        .filter(|t| {
            !matches!(
                t,
                Token::Whitespace(Whitespace::Space | Whitespace::Newline | Whitespace::Tab)
            )
        })
        .collect::<Vec<_>>();
    let start = tokens
        .iter()
        .position(|t| matches!(t, Token::LParen))
        .ok_or("Missing table column definitions")?;
    let header = &tokens[..start];
    if !word(header.first(), "CREATE") || !top_word(header, "TABLE") {
        return Err("An editable base table definition is required.".into());
    }
    let mut table_keyword = 1;
    while [
        "ROWSTORE",
        "COLUMNSTORE",
        "REFERENCE",
        "GLOBAL",
        "TEMPORARY",
    ]
    .iter()
    .any(|modifier| word(header.get(table_keyword), modifier))
    {
        table_keyword += 1;
    }
    if !word(header.get(table_keyword), "TABLE") {
        return Err("Unexpected server table definition header.".into());
    }
    let target = &header[table_keyword + 1..];
    if !matches!(
        target,
        [Token::Word(_)] | [Token::Word(_), Token::Period, Token::Word(_)]
    ) {
        return Err("Unexpected table identity in definition.".into());
    }
    let mut result = Definition {
        storage: if top_word(header, "ROWSTORE") {
            Storage::Rowstore
        } else {
            Storage::Columnstore
        },
        temporary: top_word(header, "TEMPORARY") || top_word(header, "GLOBAL"),
        reference: top_word(header, "REFERENCE"),
        computed: Default::default(),
        columns: vec![],
        keys: vec![],
        signature: super::super::editing::schema_signature(ddl, mode)?,
    };
    let mut parts = vec![];
    let mut part = start + 1;
    let mut depth = 1usize;
    let mut end = false;
    for at in start + 1..tokens.len() {
        match tokens[at] {
            Token::LParen => depth += 1,
            Token::RParen => {
                depth = depth.checked_sub(1).ok_or("Unbalanced table DDL")?;
                if depth == 0 {
                    parts.push(&tokens[part..at]);
                    end = true;
                    break;
                }
            }
            Token::Comma if depth == 1 => {
                parts.push(&tokens[part..at]);
                part = at + 1;
            }
            _ => {}
        }
    }
    if !end || parts.len() > 1024 {
        return Err("Incomplete or oversized table DDL.".into());
    }
    for tokens in parts {
        if let Some(Token::Word(name)) = tokens.first()
            && name.quote_style.is_some()
        {
            result.columns.push(name.value.clone());
            if top_word(&tokens[1..], "AS") {
                result.computed.insert(name.value.clone());
            }
            continue;
        }
        let (kind, name_at) = if word(tokens.first(), "PRIMARY") {
            (KeyKind::Primary, 2)
        } else if word(tokens.first(), "UNIQUE") {
            (KeyKind::Unique, 2)
        } else if word(tokens.first(), "SHARD") {
            (KeyKind::Shard, 2)
        } else if word(tokens.first(), "SORT") {
            (KeyKind::Sort, 2)
        } else if word(tokens.first(), "FULLTEXT") {
            (KeyKind::Fulltext, 2)
        } else if word(tokens.first(), "KEY") || word(tokens.first(), "INDEX") {
            (
                if top_word(tokens, "COLUMNSTORE") {
                    KeyKind::Sort
                } else {
                    KeyKind::Secondary
                },
                1,
            )
        } else {
            return Err("Unsupported table definition entry; editing is unavailable until its metadata can be verified.".into());
        };
        let columns = key_columns(tokens)?;
        let name = match tokens.get(name_at) {
            Some(Token::Word(name)) => name.value.clone(),
            _ => match kind {
                KeyKind::Primary => "PRIMARY",
                KeyKind::Shard => "SHARD",
                KeyKind::Sort => "SORT",
                _ => "",
            }
            .into(),
        };
        result.keys.push(Key {
            name,
            kind,
            columns,
            enforced: !top_word(tokens, "UNENFORCED"),
        });
    }
    if result.columns.is_empty() || result.columns.len() > 512 {
        return Err("Table requires1–512verifiedcolumns.".into());
    }
    for key in &result.keys {
        if key
            .columns
            .iter()
            .any(|name| !result.columns.contains(name))
        {
            return Err("Index references an unrecognized column.".into());
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn primary_shard_sort_unenforced_and_computed_are_distinct() {
        let ddl = "CREATE TABLE `items` (`id` bigint NOT NULL,`part` int,`label` varchar(32),`calc` AS (`id`+1) PERSISTED bigint,PRIMARY KEY (`id`,`part`) USING HASH,SHARD KEY (`part`),SORT KEY `sort_label` (`label`),UNIQUE KEY `metadata_only` (`label`) UNENFORCED RELY)";
        let meta = definition(ddl, Mode::default()).unwrap();
        assert_eq!(meta.storage, Storage::Columnstore);
        assert!(!meta.reference);
        assert!(!meta.signature.is_empty());
        assert_eq!(meta.keys[0].name, "PRIMARY");
        assert_eq!(meta.keys[2].name, "sort_label");
        assert_eq!(meta.computed.into_iter().collect::<Vec<_>>(), ["calc"]);
        assert_eq!(meta.keys[0].kind, KeyKind::Primary);
        assert!(meta.keys[0].enforced);
        assert_eq!(meta.keys[1].kind, KeyKind::Shard);
        assert_eq!(meta.keys[2].kind, KeyKind::Sort);
        assert!(!meta.keys[3].enforced);
    }
    #[test]
    fn rowstore_temporary_and_quoted_names_are_preserved() {
        let meta = definition(
            "CREATE ROWSTORE TEMPORARY TABLE `a``b` (`why?` int, PRIMARY KEY (`why?`))",
            Mode::default(),
        )
        .unwrap();
        assert_eq!(meta.storage, Storage::Rowstore);
        assert!(meta.temporary);
        assert_eq!(meta.columns, ["why?"]);
        assert!(definition("CREATE VIEW `v` AS SELECT 1", Mode::default()).is_err());
    }
}
