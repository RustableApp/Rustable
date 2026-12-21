//! Read-only navigation for joins. A result label is never a source identifier.
use crate::db::{Grid, Object, foreign_keys::ForeignKey};
use crate::sql::Dialect;
use sqlparser::ast::{ObjectNamePart, SetExpr, Statement, TableFactor};
use std::{collections::HashMap, sync::Arc};

#[derive(Debug)]
pub(crate) struct Link {
    pub key: Arc<ForeignKey>,
    /// Result slots in constraint order, independent of aliases and duplicate headings.
    pub slots: Vec<usize>,
}

pub(crate) type Links = Arc<[Option<Arc<Link>>]>;

pub(crate) fn joined(
    sql: &str,
    dialect: Dialect,
    objects: &[Object],
    grid: &Grid,
) -> Option<Links> {
    if sql.len() > 64 * 1024
        || grid.column_origins.len() != grid.columns.len()
        || grid.column_origins.iter().all(Option::is_none)
    {
        return None;
    }
    // In particular, a UNION may inherit origins from just its first arm.
    let statements = crate::result_edit::parse(sql, dialect)?;
    let [Statement::Query(query)] = statements.as_slice() else {
        return None;
    };
    let SetExpr::Select(select) = query.body.as_ref() else {
        return None;
    };
    if query.with.is_some()
        || (select.from.len() < 2 && select.from.iter().all(|f| f.joins.is_empty()))
    {
        return None;
    }

    // The wire identifies base tables, not separate aliases of a self-join.
    // Never combine parts of a composite key across different instances.
    let mut occurrences = HashMap::new();
    for factor in select.from.iter().flat_map(|from| {
        std::iter::once(&from.relation).chain(from.joins.iter().map(|join| &join.relation))
    }) {
        let TableFactor::Table {
            name, args: None, ..
        } = factor
        else {
            return None;
        };
        let ObjectNamePart::Identifier(name) = name.0.last()? else {
            return None;
        };
        *occurrences
            .entry(name.value.to_ascii_lowercase())
            .or_insert(0usize) += 1;
    }

    let mut sources = HashMap::new();
    for (slot, origin) in grid.column_origins.iter().enumerate() {
        let Some(origin) = origin else { continue };
        sources
            .entry((origin.schema.as_str(), origin.table.as_str()))
            .or_insert_with(HashMap::new)
            .entry(origin.column.as_str())
            .or_insert_with(Vec::new)
            .push(slot);
    }
    let mut links = vec![None; grid.columns.len()];
    for object in objects
        .iter()
        .filter(|o| o.kind == "table" && o.metadata_error.is_none() && !o.foreign_keys.is_empty())
    {
        let schema = match dialect {
            Dialect::Sqlite => "main",
            Dialect::Postgres | Dialect::Mysql(_) => object.schema.as_deref()?,
            _ => return None,
        };
        let table = object.display_name();
        let Some(columns) = sources.get(&(schema, table)) else {
            continue;
        };
        let Some(count) = occurrences.get(&table.to_ascii_lowercase()) else {
            continue;
        };
        for key in &object.foreign_keys {
            if key.columns.is_empty() || key.columns.len() != key.referenced_columns.len() {
                continue;
            }
            if let [name] = key.columns.as_slice() {
                let Some(slots) = columns.get(name.as_str()) else {
                    continue;
                };
                let key = Arc::new(key.clone());
                for &slot in slots {
                    links[slot].get_or_insert_with(|| {
                        Arc::new(Link {
                            key: key.clone(),
                            slots: vec![slot],
                        })
                    });
                }
            } else if *count == 1 {
                let slots = key
                    .columns
                    .iter()
                    .map(|name| columns.get(name.as_str())?.first().copied())
                    .collect::<Option<Vec<_>>>();
                let Some(slots) = slots else { continue };
                let link = Arc::new(Link {
                    key: Arc::new(key.clone()),
                    slots,
                });
                for name in &key.columns {
                    for &slot in &columns[name.as_str()] {
                        links[slot].get_or_insert_with(|| link.clone());
                    }
                }
            }
        }
    }
    links.iter().any(Option::is_some).then(|| links.into())
}
