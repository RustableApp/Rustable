//! In-transaction assertions for D1's batch API. No helper tables or triggers.
//! Unregistered until real workerd qualification and the apply path are ready.
use super::*;

pub(super) fn require(condition: &str) -> Result<String,String> {
    let sql=format!("SELECT CASE WHEN ({condition}) THEN 1 ELSE json('Rustable review conflict') END AS rustable_guard");
    if sql.len()>d1_values::STATEMENT_LIMIT { return Err("D1 review guard exceeds 100 KB.".into()); }
    Ok(sql)
}

/// Preserve SQLite storage type as well as value and bypass text collations.
/// A text primary key comparison alone may be case-insensitive in SQLite.
pub(super) fn same_value(column:&str,value:&Value)->Result<String,String> {
    let column=d1_values::identifier(column)?;
    let kind=match value { Value::Null=>"null",Value::Integer(_)=>"integer",Value::Real(_)=>"real",Value::Text(_)=>"text",Value::Blob(_)=>"blob" };
    let value=d1_values::literal(value)?;
    Ok(format!("(typeof({column})='{kind}' AND {column} COLLATE BINARY IS {value})"))
}

pub(super) fn original_row(object:&Object,original:&[Value])->Result<String,String> {
    if original.len()!=object.columns.len() || !object.columns.iter().any(|c|c.pk) {
        return Err("D1 updates and deletes require current primary-key metadata and original row values.".into());
    }
    let mut key=Vec::new();
    let mut exact=Vec::new();
    for (column,value) in object.columns.iter().zip(original) {
        if column.pk {
            if matches!(value,Value::Null) { return Err("Rows with NULL primary-key values cannot be identified safely for D1 editing.".into()); }
            // Keep the native indexed predicate alongside the exact storage/value guard.
            key.push(format!("{} IS {}",d1_values::identifier(&column.name)?,d1_values::literal(value)?));
        }
        exact.push(same_value(&column.name,value)?);
    }
    require(&format!("(SELECT count(*) FROM {} WHERE ({}) AND ({}))=1",d1_values::identifier(&object.name)?,key.join(" AND "),exact.join(" AND ")))
}

pub(super) fn affected(expected:usize)->Result<String,String> {
    require(&format!("changes()={expected}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn runtime_guard_rolls_back_prior_mutation_in_same_owned_sqlite_transaction() {
        let mut db=rusqlite::Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE t(id INTEGER PRIMARY KEY,value TEXT COLLATE NOCASE);INSERT INTO t VALUES(1,'Before')").unwrap();
        {
            let tx=db.transaction().unwrap();
            tx.execute("UPDATE t SET value='after' WHERE id=1",[]).unwrap();
            tx.execute_batch(&affected(1).unwrap()).unwrap();
            assert!(tx.execute_batch(&require("0").unwrap()).is_err());
            tx.rollback().unwrap();
        }
        assert_eq!(db.query_row("SELECT value FROM t",[],|r|r.get::<_,String>(0)).unwrap(),"Before");
        let exact=same_value("value",&Value::Text("before".into())).unwrap();
        assert_eq!(db.query_row(&format!("SELECT count(*) FROM t WHERE {exact}"),[],|r|r.get::<_,i64>(0)).unwrap(),0);
    }
}
