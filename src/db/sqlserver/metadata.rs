//! Schema signatures are requested only while preparing reviewed changes.
//! The same server expression can be rechecked inside an atomic save batch.
use super::*;

pub(super) fn signature_expression(object_id: &str) -> String {
    // MAX on the first CONCAT operand prevents silent 4,000-character truncation.
    // Object identity detects drop/recreate even when the visible shape matches.
    format!(
        r#"CONVERT(varchar(64), HASHBYTES('SHA2_256', CONCAT(
      CONVERT(nvarchar(max), {object_id}), N'|',
      (SELECT c.column_id,c.name,c.system_type_id,c.user_type_id,c.max_length,
        c.precision,c.scale,c.collation_name,c.is_nullable,c.is_identity,
        c.is_computed,c.generated_always_type,c.is_hidden,c.is_sparse,
        c.encryption_type,c.default_object_id,d.definition AS default_definition,
        cc.definition AS computed_definition,
        CONVERT(nvarchar(100),ic.seed_value) AS identity_seed,
        CONVERT(nvarchar(100),ic.increment_value) AS identity_increment
       FROM sys.columns c
       LEFT JOIN sys.default_constraints d ON d.object_id=c.default_object_id
       LEFT JOIN sys.computed_columns cc ON cc.object_id=c.object_id AND cc.column_id=c.column_id
       LEFT JOIN sys.identity_columns ic ON ic.object_id=c.object_id AND ic.column_id=c.column_id
       WHERE c.object_id={object_id} ORDER BY c.column_id
       FOR JSON PATH, INCLUDE_NULL_VALUES), N'|',
      (SELECT i.index_id,i.name,i.type,i.is_unique,i.is_primary_key,
        i.is_unique_constraint,i.is_disabled,i.filter_definition,
        c.column_id,c.key_ordinal,c.is_descending_key,c.is_included_column
       FROM sys.indexes i LEFT JOIN sys.index_columns c
         ON c.object_id=i.object_id AND c.index_id=i.index_id
       WHERE i.object_id={object_id} AND i.is_hypothetical=0
       ORDER BY i.index_id,c.index_column_id FOR JSON PATH, INCLUDE_NULL_VALUES), N'|',
      (SELECT t.object_id,t.name,t.modify_date,t.is_disabled,
        OBJECT_DEFINITION(t.object_id) AS definition
       FROM sys.triggers t WHERE t.parent_id={object_id}
       ORDER BY t.object_id FOR JSON PATH, INCLUDE_NULL_VALUES)
    )), 2)"#
    )
}

pub(super) fn object_scope(tables: &[String]) -> String {
    if tables.is_empty() {
        return String::new();
    }
    let ids = tables
        .iter()
        .map(|name| format!("OBJECT_ID(N'{}')", name.replace('\'', "''")))
        .collect::<Vec<_>>()
        .join(",");
    format!("AND o.object_id IN ({ids})")
}

pub(super) fn signatures_query(tables: &[String]) -> String {
    format!(
        "SELECT TOP (5001) QUOTENAME(s.name)+'.'+QUOTENAME(o.name), {} \
         FROM sys.objects o JOIN sys.schemas s ON s.schema_id=o.schema_id \
         WHERE o.type IN ('U','V') AND o.is_ms_shipped=0 {} ORDER BY s.name,o.name;",
        signature_expression("o.object_id"),
        object_scope(tables)
    )
}

pub(super) fn parse_signatures(grid: Grid) -> Result<Vec<(String, String)>, String> {
    if grid.truncated {
        return Err("SQL Server schema signatures exceeded the catalog limit.".into());
    }
    grid.rows
        .into_iter()
        .map(|row| {
            let [Value::Text(name), Value::Text(signature)] = row.as_slice() else {
                return Err("SQL Server returned incomplete schema signatures.".into());
            };
            if signature.len() != 64 || !signature.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err("SQL Server returned an invalid schema signature.".into());
            }
            Ok((name.clone(), signature.clone()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn missing_or_partial_signatures_fail_closed() {
        assert!(
            parse_signatures(Grid {
                truncated: true,
                ..Default::default()
            })
            .is_err()
        );
        assert!(
            parse_signatures(Grid {
                rows: vec![vec![Value::Text("t".into()), Value::Null]],
                ..Default::default()
            })
            .is_err()
        );
        assert!(
            parse_signatures(Grid {
                rows: vec![vec![Value::Text("t".into()), Value::Text("abc".into())]],
                ..Default::default()
            })
            .is_err()
        );
    }
}
