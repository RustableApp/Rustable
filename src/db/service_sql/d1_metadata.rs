//! Authoritative, bounded D1 table metadata.
use crate::db::{Column, Grid, Object, Value};

pub(super) struct Metadata {
    pub object: Object,
}

/// Decode PRAGMA table_xinfo and ordered sqlite_schema rows from one batch.
/// Failure is explicit: no invented types or generated-column placeholders.
pub(super) fn decode(name: &str, xinfo: &Grid, schema: &Grid) -> Result<Metadata, String> {
    if xinfo.truncated || schema.truncated || xinfo.rows.len() > 100 || schema.rows.len() > 512 {
        return Err("D1 table metadata exceeds the supported review budget.".into());
    }
    if xinfo.rows.is_empty() {
        return Err(
            "D1 table no longer exists or has no visible columns. Refresh the catalog.".into(),
        );
    }
    let slot = |grid: &Grid, name: &str| {
        grid.columns
            .iter()
            .position(|n| n.eq_ignore_ascii_case(name))
            .ok_or_else(|| format!("Missing D1 metadata field: {name}"))
    };
    let text = |row: &[Value], at: usize| match row.get(at) {
        Some(Value::Text(value)) => Ok(value.clone()),
        Some(Value::Null) => Ok(String::new()),
        _ => Err("Invalid text in D1 table metadata.".to_owned()),
    };
    let number = |row: &[Value], at: usize| match row.get(at) {
        Some(Value::Integer(value)) => Ok(*value),
        _ => Err("Invalid integer in D1 table metadata.".to_owned()),
    };
    let (column_name, column_type, nullability, default, pk, hidden) = (
        slot(xinfo, "name")?,
        slot(xinfo, "type")?,
        slot(xinfo, "notnull")?,
        slot(xinfo, "dflt_value")?,
        slot(xinfo, "pk")?,
        slot(xinfo, "hidden")?,
    );
    let mut names = std::collections::HashSet::new();
    let mut primary = Vec::new();
    let mut columns = Vec::with_capacity(xinfo.rows.len());
    for row in &xinfo.rows {
        if row.len() != xinfo.columns.len() {
            return Err("Incomplete D1 column metadata.".into());
        }
        let name = text(row, column_name)?;
        if name.is_empty() || !names.insert(name.clone()) {
            return Err("Invalid duplicate D1 column metadata.".into());
        }
        let pk = number(row, pk)?;
        let hidden = number(row, hidden)?;
        let not_null = number(row, nullability)?;
        if pk < 0 || !(0..=3).contains(&hidden) || !(0..=1).contains(&not_null) {
            return Err("Invalid D1 column flags.".into());
        }
        if pk > 0 {
            primary.push((pk, name.clone()));
        }
        columns.push(Column {
            name,
            data_type: text(row, column_type)?,
            not_null: not_null == 1,
            default: text(row, default)?,
            pk: pk > 0,
            generated: hidden != 0,
        });
    }
    primary.sort_by_key(|(position, _)| *position);
    if primary
        .iter()
        .enumerate()
        .any(|(index, (position, _))| *position != index as i64 + 1)
    {
        return Err("Invalid D1 primary-key order.".into());
    }
    let (kind, name_slot, sql_slot) = (
        slot(schema, "type")?,
        slot(schema, "name")?,
        slot(schema, "sql")?,
    );
    let mut table = None;
    for row in &schema.rows {
        if row.len() != schema.columns.len() {
            return Err("Incomplete D1 schema metadata.".into());
        }
        let kind = text(row, kind)?;
        if text(row, name_slot)? == name && matches!(kind.as_str(), "table" | "view") {
            if table.is_some() {
                return Err("Ambiguous D1 table definition.".into());
            }
            table = Some((kind, text(row, sql_slot)?));
        }
    }
    let (kind, ddl) = table.ok_or("Missing D1 table definition. Refresh the catalog.")?;
    Ok(Metadata {
        object: Object {
            name: name.into(),
            schema: None,
            kind,
            display_name: None,
            foreign_keys: vec![],
            metadata_error: None,
            columns,
            ddl,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn s(value: &str) -> Value {
        Value::Text(value.into())
    }
    fn metadata() -> (Grid, Grid) {
        (
            Grid {
                columns: [
                    "cid",
                    "name",
                    "type",
                    "notnull",
                    "dflt_value",
                    "pk",
                    "hidden",
                ]
                .map(String::from)
                .to_vec(),
                rows: vec![
                    vec![
                        Value::Integer(0),
                        s("id"),
                        s("INTEGER"),
                        Value::Integer(0),
                        Value::Null,
                        Value::Integer(1),
                        Value::Integer(0),
                    ],
                    vec![
                        Value::Integer(1),
                        s("title"),
                        s("TEXT"),
                        Value::Integer(1),
                        s("'untitled'"),
                        Value::Integer(0),
                        Value::Integer(0),
                    ],
                    vec![
                        Value::Integer(2),
                        s("doubled"),
                        s("INTEGER"),
                        Value::Integer(0),
                        Value::Null,
                        Value::Integer(0),
                        Value::Integer(3),
                    ],
                ],
                ..Grid::default()
            },
            Grid {
                columns: ["type", "name", "sql"].map(String::from).to_vec(),
                rows: vec![vec![
                    s("table"),
                    s("books"),
                    s(
                        "CREATE TABLE books(id INTEGER PRIMARY KEY,title TEXT NOT NULL DEFAULT 'untitled',doubled INTEGER GENERATED ALWAYS AS(id*2) STORED)",
                    ),
                ]],
                ..Grid::default()
            },
        )
    }
    #[test]
    fn actual_schema_preserves_types_defaults_keys_and_generated_flags() {
        let (xinfo, schema) = metadata();
        let actual = decode("books", &xinfo, &schema).unwrap();
        let c = &actual.object.columns;
        assert_eq!(c[0].data_type, "INTEGER");
        assert!(c[0].pk);
        assert!(!c[0].generated);
        assert_eq!(c[1].default, "'untitled'");
        assert!(c[1].not_null);
        assert!(!c[1].pk);
        assert!(!c[1].generated);
        assert!(c[2].generated);
    }
    #[test]
    fn missing_or_incomplete_metadata_fails_instead_of_inventing_structure() {
        let (mut xinfo, mut schema) = metadata();
        xinfo.truncated = true;
        assert!(decode("books", &xinfo, &schema).is_err());
        xinfo.truncated = false;
        schema.rows.clear();
        assert!(decode("books", &xinfo, &schema).is_err());
        let (mut xinfo, schema) = metadata();
        xinfo.rows[1][5] = Value::Integer(1);
        assert!(decode("books", &xinfo, &schema).is_err());
        let (mut xinfo, schema) = metadata();
        xinfo.rows[0][6] = Value::Integer(9);
        assert!(decode("books", &xinfo, &schema).is_err());
    }

    #[test]
    fn sqlite_text_primary_key_does_not_invent_a_not_null_constraint() {
        let (mut xinfo, mut schema) = metadata();
        xinfo.rows.truncate(1);
        xinfo.rows[0][2] = s("TEXT");
        schema.rows[0][2] = s("CREATE TABLE books(id TEXT PRIMARY KEY)");
        let actual = decode("books", &xinfo, &schema).unwrap();
        assert!(actual.object.columns[0].pk);
        assert!(!actual.object.columns[0].not_null);
    }
}
