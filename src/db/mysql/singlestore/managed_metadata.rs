//! Fresh, bounded metadata for reviewed SingleStore operations.
use super::*;

pub(super) struct Table {
    pub object: Object,
    pub definition: metadata::Definition,
    pub fingerprint: String,
}
impl SingleStoreDriver {
    pub(super) fn managed_tables(&mut self, names: &[String]) -> Result<Vec<Table>, String> {
        if names.is_empty() || names.len() > 32 {
            return Err("Review between one and 32 SingleStore tables at a time.".into());
        }
        let schema = self
            .schemas
            .selected
            .clone()
            .ok_or("Choose a database first")?;
        let mut sql = String::new();
        for name in names {
            if name.len() > 1024 || name.contains('\0') {
                return Err("Invalid table name.".into());
            }
            sql.push_str(&format!(
                "SHOW CREATE TABLE {}.{};",
                quote(&schema),
                quote(name)
            ));
            sql.push_str(&binding::generated("SELECT t.TABLE_TYPE,t.STORAGE_TYPE,CAST(t.CREATE_TIME AS CHAR),CAST(t.ALTER_TIME AS CHAR),c.COLUMN_NAME,c.COLUMN_TYPE,c.IS_NULLABLE,c.COLUMN_DEFAULT,c.EXTRA FROM information_schema.TABLES t JOIN information_schema.COLUMNS c ON c.TABLE_SCHEMA=t.TABLE_SCHEMA AND c.TABLE_NAME=t.TABLE_NAME WHERE t.TABLE_SCHEMA=? AND t.TABLE_NAME=? ORDER BY c.ORDINAL_POSITION LIMIT 513;", &[Value::Text(schema.clone()),Value::Text(name.clone())],self.mode)?);
        }
        let grids = self.read(&sql)?;
        if grids.len() != names.len() * 2 {
            return Err("Incomplete SingleStore table metadata.".into());
        }
        names.iter().zip(grids.as_chunks::<2>().0).map(|(name,grids)| {
            let ddl = grids[0].rows.first().and_then(|r|r.get(1)).map(text).ok_or("Missing table definition")?;
            let definition = metadata::definition(&ddl,self.mode)?;
            if definition.temporary { return Err("Temporary tables cannot shadow a reviewed destination.".into()); }
            let rows = &grids[1].rows;
            if grids[1].truncated || rows.is_empty() || rows.len()>512 || rows.iter().any(|r|r.len()!=9) {
                return Err("Table metadata is missing or exceeds 512 columns.".into());
            }
            let first=&rows[0];
            if text(&first[0])!="BASE TABLE" { return Err("Reviewed edits require a base table.".into()); }
            let storage=text(&first[1]);
            let expected=match definition.storage { metadata::Storage::Rowstore=>"INMEMORY_ROWSTORE", metadata::Storage::Columnstore=>"COLUMNSTORE" };
            if storage!=expected { return Err("Table storage metadata disagrees with its definition. Refresh and review again.".into()); }
            let key=definition.keys.iter().find(|k| k.kind==metadata::KeyKind::Primary && k.enforced);
            let columns=rows.iter().map(|r| {
                let name=text(&r[4]);
                let generated=text(&r[8]).split_whitespace().any(|s|s.eq_ignore_ascii_case("computed"));
                if generated!=definition.computed.contains(&name) { return Err("Computed-column metadata changed. Refresh the table.".to_owned()); }
                Ok(Column { pk:key.is_some_and(|k|k.columns.contains(&name)), generated, name, data_type:text(&r[5]), not_null:text(&r[6])=="NO", default:text(&r[7]) })
            }).collect::<Result<Vec<_>,String>>()?;
            if columns.iter().map(|c|&c.name).ne(definition.columns.iter()) { return Err("Table column order changed. Refresh and review again.".into()); }
            let fingerprint=serde_json::to_string(&(&definition.signature,&storage,text(&first[2]),text(&first[3]),&columns)).map_err(|e|e.to_string())?;
            Ok(Table { object:Object { name:name.clone(),schema:Some(schema.clone()),kind:"table".into(),display_name:None,foreign_keys:vec![],metadata_error:None,columns,ddl },definition,fingerprint })
        }).collect()
    }
}
