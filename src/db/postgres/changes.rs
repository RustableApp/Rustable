//! PostgreSQL generated writes use server-native casts from bound text, avoiding
//! lossy numeric conversion or pretending opaque binary values are text.
mod server_checks;
mod structure;
use super::*;
use ::postgres::GenericClient;
use std::collections::BTreeMap;

#[derive(Clone, Debug)]
struct EditColumn {
    name: String,
    cast: String,
    native_oid: u32,
    pk: bool,
    generated: bool,
}
#[derive(Clone, Debug)]
pub(super) struct Table {
    name: String,
    columns: Vec<EditColumn>,
    fingerprint: String,
    batch_deletes: bool,
    server_checks: bool,
}

fn native_equality(oid: u32) -> bool {
    matches!(
        oid,
        16 | 17
            | 19
            | 20
            | 21
            | 23
            | 25
            | 26
            | 700
            | 701
            | 1042
            | 1043
            | 1082
            | 1083
            | 1114
            | 1184
            | 1700
            | 2950
            | 3802
    )
}
// Every field comes from one fresh catalog snapshot. No schema cache is trusted.
fn metadata_sql(max_bytes: usize) -> String {
    let types = type_catalog_sql(
        "SELECT atttypid FROM pg_catalog.pg_attribute WHERE attrelid=(SELECT oid FROM target) AND attnum>0 AND NOT attisdropped",
    );
    format!(
        r#"WITH target AS (SELECT c.oid,n.nspname,c.relname FROM pg_catalog.pg_class c JOIN pg_catalog.pg_namespace n ON n.oid=c.relnamespace WHERE c.oid=pg_catalog.to_regclass($1) AND c.relkind IN ('r','p')),
        columns AS (SELECT COALESCE(jsonb_agg(jsonb_build_array(a.attname,a.atttypid::bigint,a.atttypmod,a.attnotnull,COALESCE(pg_catalog.pg_get_expr(d.adbin,d.adrelid),''), EXISTS(SELECT 1 FROM pg_catalog.pg_index i WHERE i.indrelid=a.attrelid AND i.indisprimary AND a.attnum=ANY(i.indkey)),(a.attgenerated<>'' OR a.attidentity<>''),tn.nspname,t.typname,t.typtype::text,a.attcollation::bigint,(WITH RECURSIVE domain_base AS (SELECT t.oid,t.typbasetype UNION ALL SELECT bt.oid,bt.typbasetype FROM pg_catalog.pg_type bt JOIN domain_base d ON bt.oid=d.typbasetype) SELECT oid::bigint FROM domain_base WHERE typbasetype=0 LIMIT 1)) ORDER BY a.attnum),'[]'::jsonb) AS value FROM pg_catalog.pg_attribute a JOIN pg_catalog.pg_type t ON t.oid=a.atttypid JOIN pg_catalog.pg_namespace tn ON tn.oid=t.typnamespace LEFT JOIN pg_catalog.pg_attrdef d ON d.adrelid=a.attrelid AND d.adnum=a.attnum WHERE a.attrelid=(SELECT oid FROM target) AND a.attnum>0 AND NOT a.attisdropped),
        details(constraints, trigger_definitions, trigger_functions, indexes, cascade_triggers) AS (SELECT ARRAY(SELECT pg_catalog.pg_get_constraintdef(oid) FROM pg_catalog.pg_constraint WHERE conrelid=(SELECT oid FROM target) ORDER BY oid), ARRAY(SELECT pg_catalog.pg_get_triggerdef(t.oid) FROM pg_catalog.pg_trigger t WHERE t.tgrelid=(SELECT oid FROM target) AND NOT t.tgisinternal ORDER BY t.oid), ARRAY(SELECT pg_catalog.pg_get_functiondef(t.tgfoid) FROM pg_catalog.pg_trigger t WHERE t.tgrelid=(SELECT oid FROM target) AND NOT t.tgisinternal ORDER BY t.oid), ARRAY(SELECT pg_catalog.pg_get_indexdef(indexrelid) FROM pg_catalog.pg_index WHERE indrelid=(SELECT oid FROM target) ORDER BY indexrelid), EXISTS(WITH RECURSIVE affected(oid) AS (SELECT (SELECT oid FROM target)::oid UNION SELECT c.conrelid FROM pg_catalog.pg_constraint c JOIN affected a ON c.confrelid=a.oid WHERE c.contype='f' AND c.confdeltype IN ('c','n','d')) SELECT 1 FROM pg_catalog.pg_trigger t JOIN affected a ON t.tgrelid=a.oid WHERE NOT t.tgisinternal)),
        types AS ({types}),
        payload AS (SELECT jsonb_build_object(
            'server_checks',EXISTS(SELECT 1 FROM pg_catalog.pg_language WHERE lanname='plpgsql' AND pg_catalog.has_language_privilege(oid,'USAGE')),'oid',target.oid::bigint,'schema',target.nspname,'relation',target.relname,
            'columns',columns.value,'constraints',details.constraints,
            'trigger_definitions',details.trigger_definitions,'trigger_functions',details.trigger_functions,
            'indexes',details.indexes,'cascade_triggers',details.cascade_triggers,
            'types',COALESCE((SELECT jsonb_agg(jsonb_build_array(type_oid::bigint,signature) ORDER BY type_oid) FROM types),'[]'::jsonb)
        )::text AS value FROM target CROSS JOIN columns CROSS JOIN details)
        SELECT CASE WHEN octet_length(value) <= {max_bytes} THEN value ELSE NULL END FROM payload"#
    )
}

type CatalogColumn = (
    String,
    u32,
    i32,
    bool,
    String,
    bool,
    bool,
    String,
    String,
    String,
    u32,
    u32,
);
#[derive(serde::Deserialize)]
struct EditCatalog {
    server_checks: bool,
    oid: u32,
    schema: String,
    relation: String,
    columns: Vec<CatalogColumn>,
    constraints: Vec<String>,
    trigger_definitions: Vec<String>,
    trigger_functions: Vec<String>,
    indexes: Vec<String>,
    cascade_triggers: bool,
    types: Vec<(u32, String)>,
}

fn decode_metadata(row: Option<Row>, data: bool) -> Result<Table, String> {
    let row = row.ok_or("Only existing PostgreSQL tables can be edited")?;
    let payload: Option<&str> = row.get(0);
    let catalog: EditCatalog = serde_json::from_str(
        payload.ok_or("Editing metadata exceeds the memory limit; nothing was saved")?,
    )
    .map_err(|e| format!("Invalid editing metadata: {e}"))?;
    let mut columns = Vec::new();
    let mut signatures = Vec::new();
    for (
        column,
        type_oid,
        modifier,
        not_null,
        default,
        pk,
        generated,
        namespace,
        name,
        kind,
        collation,
        base_oid,
    ) in catalog.columns
    {
        if data && matches!(kind.as_str(), "p" | "c") {
            return Err(format!(
                "PostgreSQL visual editing does not yet support composite/pseudo column {column}. Use SQL for this table."
            ));
        }
        let cast = format!("{}.{}", quote(&namespace), quote(&name));
        signatures.push((
            column.clone(),
            type_oid,
            modifier,
            not_null,
            default,
            pk,
            generated,
            cast.clone(),
            collation,
        ));
        columns.push(EditColumn {
            name: column,
            cast,
            native_oid: base_oid,
            pk,
            generated,
        });
    }
    if data && !columns.iter().any(|column| column.pk) {
        return Err("PostgreSQL visual editing requires a primary key".into());
    }
    let triggers = catalog
        .trigger_definitions
        .into_iter()
        .zip(catalog.trigger_functions)
        .collect::<Vec<_>>();
    let fingerprint = serde_json::to_string(&(
        catalog.oid,
        signatures,
        catalog.constraints,
        triggers,
        catalog.types,
        catalog.indexes,
        catalog.cascade_triggers,
    ))
    .map_err(|e| e.to_string())?;
    Ok(Table {
        name: format!("{}.{}", quote(&catalog.schema), quote(&catalog.relation)),
        columns,
        fingerprint,
        batch_deletes: !catalog.cascade_triggers,
        server_checks: catalog.server_checks,
    })
}

// The transaction path retains its lock-before-revalidation ordering. The
// existing generic client prepares and executes this one query (two exchanges).
fn metadata(client: &mut impl GenericClient, input: &str, data: bool) -> Result<Table, String> {
    decode_metadata(
        client
            .query_opt(&metadata_sql(BYTE_LIMIT), &[&input])
            .map_err(error)?,
        data,
    )
}

// Planning uses the already-audited single-exchange API. Its sole output type is
// built-in TEXT, so custom table types never trigger client-side type lookups.
fn metadata_fast(client: &mut Client, input: &str, data: bool) -> Result<Table, String> {
    let mut rows = client
        .query_typed_raw_bounded_with_prefix(
            &metadata_sql(BYTE_LIMIT),
            [(&input as &(dyn ToSql + Sync), Type::TEXT)],
            &[],
            1,
            BYTE_LIMIT,
        )
        .map_err(error)?;
    let row = rows.next().map_err(error)?;
    // Read ReadyForQuery before returning, including for invalid/oversized data.
    if rows.next().map_err(error)?.is_some() || rows.truncated() {
        return Err("Invalid or oversized editing metadata".into());
    }
    decode_metadata(row, data)
}

fn metadata_tables(
    client: &mut Client,
    changes: &[Change],
    data: bool,
) -> Result<BTreeMap<String, Table>, String> {
    let names = changes
        .iter()
        .map(Change::table)
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();
    if names.is_empty() {
        return Ok(BTreeMap::new());
    }
    if names.len() == 1 {
        return Ok(BTreeMap::from([(
            names[0].to_owned(),
            metadata_fast(client, names[0], data)?,
        )]));
    }
    let catalog = metadata_sql(BYTE_LIMIT).replace("$1", "inputs.name");
    let sql = format!(
        "SELECT metadata.value,metadata.present FROM pg_catalog.unnest($1::pg_catalog.text[]) WITH ORDINALITY AS inputs(name,ordinal) LEFT JOIN LATERAL (SELECT catalog.value,true AS present FROM ({catalog}) AS catalog(value)) AS metadata ON true ORDER BY inputs.ordinal"
    );
    let mut rows = client
        .query_typed_raw_bounded_with_prefix(
            &sql,
            [(&names as &(dyn ToSql + Sync), Type::TEXT_ARRAY)],
            &[],
            names.len(),
            BYTE_LIMIT,
        )
        .map_err(error)?;
    let mut collected = Vec::new();
    while let Some(row) = rows.next().map_err(error)? {
        collected.push(row);
    }
    if rows.truncated() || collected.len() != names.len() {
        return Err("Invalid or oversized editing metadata".into());
    }
    // Decode only after draining the bounded response, even on invalid tables.
    names
        .into_iter()
        .zip(collected)
        .map(|(name, row)| {
            let present = row.get::<_, Option<bool>>(1).is_some();
            Ok((
                name.to_owned(),
                decode_metadata(present.then_some(row), data)?,
            ))
        })
        .collect()
}

#[cfg(test)]
fn metadata_legacy(
    client: &mut impl GenericClient,
    input: &str,
    data: bool,
) -> Result<Table, String> {
    let row=client.query_opt("SELECT c.oid,n.nspname,c.relname FROM pg_catalog.pg_class c JOIN pg_catalog.pg_namespace n ON n.oid=c.relnamespace WHERE c.oid=pg_catalog.to_regclass($1) AND c.relkind IN ('r','p')",&[&input]).map_err(error)?.ok_or("Only existing PostgreSQL tables can be edited")?;
    let oid: u32 = row.get(0);
    let schema: String = row.get(1);
    let relation: String = row.get(2);
    let name = format!("{}.{}", quote(&schema), quote(&relation));
    let rows=client.query("SELECT a.attname,a.atttypid,a.atttypmod,a.attnotnull,COALESCE(pg_catalog.pg_get_expr(d.adbin,d.adrelid),''), EXISTS(SELECT 1 FROM pg_catalog.pg_index i WHERE i.indrelid=a.attrelid AND i.indisprimary AND a.attnum=ANY(i.indkey)),(a.attgenerated<>'' OR a.attidentity<>''),tn.nspname,t.typname,t.typtype::text,a.attcollation,(WITH RECURSIVE domain_base AS (SELECT t.oid,t.typbasetype UNION ALL SELECT bt.oid,bt.typbasetype FROM pg_catalog.pg_type bt JOIN domain_base d ON bt.oid=d.typbasetype) SELECT oid FROM domain_base WHERE typbasetype=0 LIMIT 1) FROM pg_catalog.pg_attribute a JOIN pg_catalog.pg_type t ON t.oid=a.atttypid JOIN pg_catalog.pg_namespace tn ON tn.oid=t.typnamespace LEFT JOIN pg_catalog.pg_attrdef d ON d.adrelid=a.attrelid AND d.adnum=a.attnum WHERE a.attrelid=$1 AND a.attnum>0 AND NOT a.attisdropped ORDER BY a.attnum",&[&oid]).map_err(error)?;
    let mut columns = Vec::new();
    let mut signatures = Vec::new();
    for row in rows {
        let column: String = row.get(0);
        let type_oid: u32 = row.get(1);
        let pk: bool = row.get(5);
        let generated: bool = row.get(6);
        let type_kind: &str = row.get(9);
        if data && matches!(type_kind, "p" | "c") {
            return Err(format!(
                "PostgreSQL visual editing does not yet support composite/pseudo column {column}. Use SQL for this table."
            ));
        }
        let cast = format!("{}.{}", quote(row.get(7)), quote(row.get(8)));
        signatures.push((
            column.clone(),
            type_oid,
            row.get::<_, i32>(2),
            row.get::<_, bool>(3),
            row.get::<_, String>(4),
            pk,
            generated,
            cast.clone(),
            row.get::<_, u32>(10),
        ));
        columns.push(EditColumn {
            name: column,
            cast,
            native_oid: row.get(11),
            pk,
            generated,
        });
    }
    if data && !columns.iter().any(|c| c.pk) {
        return Err("PostgreSQL visual editing requires a primary key".into());
    }
    // Fetch independent catalog details together: each separate query costs a
    // network round trip, especially noticeable over SSH.
    let details = client.query_one(
        "SELECT ARRAY(SELECT pg_catalog.pg_get_constraintdef(oid) FROM pg_catalog.pg_constraint WHERE conrelid=$1 ORDER BY oid), ARRAY(SELECT pg_catalog.pg_get_triggerdef(t.oid) FROM pg_catalog.pg_trigger t WHERE t.tgrelid=$1 AND NOT t.tgisinternal ORDER BY t.oid), ARRAY(SELECT pg_catalog.pg_get_functiondef(t.tgfoid) FROM pg_catalog.pg_trigger t WHERE t.tgrelid=$1 AND NOT t.tgisinternal ORDER BY t.oid), ARRAY(SELECT pg_catalog.pg_get_indexdef(indexrelid) FROM pg_catalog.pg_index WHERE indrelid=$1 ORDER BY indexrelid), EXISTS(WITH RECURSIVE affected(oid) AS (SELECT $1::oid UNION SELECT c.conrelid FROM pg_catalog.pg_constraint c JOIN affected a ON c.confrelid=a.oid WHERE c.contype='f' AND c.confdeltype IN ('c','n','d')) SELECT 1 FROM pg_catalog.pg_trigger t JOIN affected a ON t.tgrelid=a.oid WHERE NOT t.tgisinternal)",
        &[&oid],
    ).map_err(error)?;
    let constraints: Vec<String> = details.get(0);
    let trigger_definitions: Vec<String> = details.get(1);
    let trigger_functions: Vec<String> = details.get(2);
    let triggers = trigger_definitions
        .into_iter()
        .zip(trigger_functions)
        .collect::<Vec<_>>();
    let indexes: Vec<String> = details.get(3);
    let types = type_fingerprints(client, oid)?;
    let fingerprint = serde_json::to_string(&(
        oid,
        signatures,
        constraints,
        triggers,
        types,
        indexes,
        details.get::<_, bool>(4),
    ))
    .map_err(|e| e.to_string())?;
    Ok(Table {
        name,
        columns,
        fingerprint,
        batch_deletes: !details.get::<_, bool>(4),
        server_checks: true, // Legacy reader is a test-only baseline.
    })
}
#[cfg(test)]
fn type_fingerprints(
    client: &mut impl GenericClient,
    relation: u32,
) -> Result<Vec<(u32, String)>, String> {
    let sql = type_catalog_sql(
        "SELECT atttypid FROM pg_catalog.pg_attribute WHERE attrelid=$1 AND attnum>0 AND NOT attisdropped",
    );
    let rows = client.query(&sql, &[&relation]).map_err(error)?;
    Ok(rows
        .into_iter()
        .map(|row| (row.get(0), row.get(1)))
        .collect())
}
/// Includes nested enum labels, domain constraints and range/array dependencies.
fn type_catalog_sql(seed: &str) -> String {
    format!(
        r#"WITH RECURSIVE dependencies(oid) AS (
        {seed}
        UNION
        SELECT dep.oid FROM dependencies d JOIN pg_catalog.pg_type t ON t.oid=d.oid
        CROSS JOIN LATERAL (VALUES (t.typbasetype),(t.typelem),(COALESCE((SELECT r.rngsubtype FROM pg_catalog.pg_range r WHERE r.rngtypid=t.oid OR r.rngmultitypid=t.oid),0::oid))) AS dep(oid)
        WHERE dep.oid<>0
    ) SELECT t.oid AS type_oid, pg_catalog.jsonb_build_object(
        'type',pg_catalog.to_jsonb(t),'schema',n.nspname,
        'enum',(SELECT pg_catalog.jsonb_agg(e.enumlabel ORDER BY e.enumsortorder) FROM pg_catalog.pg_enum e WHERE e.enumtypid=t.oid),
        'constraints',(SELECT pg_catalog.jsonb_agg(pg_catalog.pg_get_constraintdef(c.oid) ORDER BY c.oid) FROM pg_catalog.pg_constraint c WHERE c.contypid=t.oid),
        'input',pg_catalog.pg_get_functiondef(t.typinput),
        'output',pg_catalog.pg_get_functiondef(t.typoutput)
    )::text AS signature FROM dependencies d JOIN pg_catalog.pg_type t ON t.oid=d.oid JOIN pg_catalog.pg_namespace n ON n.oid=t.typnamespace ORDER BY t.oid"#
    )
}

fn encoded(value: &Value, column: &EditColumn) -> Result<Value, String> {
    let value = match value {
        Value::Null => return Ok(Value::Null),
        Value::Text(value) => value.clone(),
        Value::Integer(value) => value.to_string(),
        Value::Real(value) => value.to_string(),
        Value::Blob(bytes) if column.native_oid == 17 => {
            use std::fmt::Write;
            let mut text = String::from("\\x");
            for byte in bytes {
                write!(text, "{byte:02x}").unwrap();
            }
            text
        }
        Value::Blob(_) => {
            return Err(format!(
                "Opaque binary value in {} cannot be safely edited",
                column.name
            ));
        }
    };
    if value.contains('\0') {
        return Err(format!(
            "PostgreSQL text cannot contain a NUL byte ({})",
            column.name
        ));
    }
    Ok(Value::Text(value))
}
fn parameter(
    parameters: &mut Vec<Value>,
    value: &Value,
    column: &EditColumn,
) -> Result<String, String> {
    parameters.push(encoded(value, column)?);
    Ok(format!(
        "${}::pg_catalog.text::{}",
        parameters.len(),
        column.cast
    ))
}
fn predicates(
    table: &Table,
    original: &[Value],
    parameters: &mut Vec<Value>,
    primary_only: bool,
) -> Result<String, String> {
    if original.len() != table.columns.len() {
        return Err("Table columns changed. Refresh before editing.".into());
    }
    let mut parts = Vec::new();
    for (column, value) in table.columns.iter().zip(original) {
        if primary_only && !column.pk {
            continue;
        }
        if column.pk && matches!(value, Value::Null) {
            return Err("Original PostgreSQL primary key is NULL; refresh the table".into());
        }
        let bound = parameter(parameters, value, column)?;
        // Complex/custom types may lack an equality operator (json arrays are
        // one example). Compare their server-rendered representation instead.
        let text_equality = !column.pk && !native_equality(column.native_oid);
        let suffix = if text_equality {
            "::pg_catalog.text"
        } else {
            ""
        };
        // Primary keys cannot be NULL. Equality keeps both the locking check
        // and write eligible for an index lookup on large tables.
        let operator = if column.pk {
            "="
        } else {
            "IS NOT DISTINCT FROM"
        };
        parts.push(format!(
            "{}{suffix} {operator} {bound}{suffix}",
            quote(&column.name)
        ));
    }
    Ok(parts.join(" AND "))
}
fn precondition(plan: &mut ChangePlan, table: &Table, original: &[Value]) -> Result<(), String> {
    let mut parameters = Vec::new();
    let predicate = predicates(table, original, &mut parameters, false)?;
    plan.preconditions.push(PlannedPrecondition {
        before_statement: plan.statements.len(),
        sql: format!(
            "SELECT COUNT(*) FROM (SELECT 1 FROM {} WHERE {} FOR UPDATE) AS rustable_original;",
            table.name, predicate
        ),
        parameters,
    });
    Ok(())
}
fn same_row(left: &[Value], right: &[Value]) -> bool {
    left.len() == right.len()
        && left.iter().zip(right).all(|(a, b)| {
            a == b || matches!((a,b), (Value::Real(a), Value::Real(b)) if a.is_nan() && b.is_nan())
        })
}
pub(super) fn plan(driver: &mut PostgresDriver, changes: &[Change]) -> Result<ChangePlan, String> {
    if changes
        .iter()
        .any(|c| matches!(c, Change::CreateTable { .. } | Change::DropColumn { .. }))
    {
        return Err("This connector does not support these reviewed schema operations.".into());
    }
    let cached = driver.edit_catalog.take();
    let data = changes.iter().all(|c| {
        matches!(
            c,
            Change::Cell { .. } | Change::InsertRow { .. } | Change::DeleteRow { .. }
        )
    });
    if data
        && driver.client.transaction_status() == Some(b'I')
        && let Some(cached) = cached
        && changes
            .iter()
            .all(|change| cached.contains_key(change.table()))
    {
        // Only canonical, fully qualified keys are cached. Search-path changes
        // cannot redirect a cached plan to a different relation. Apply still
        // revalidates every fingerprint under lock before any write.
        let result = plan_with_metadata(driver, changes, |_, changes, _| {
            Ok(changes
                .iter()
                .map(Change::table)
                .collect::<std::collections::BTreeSet<_>>()
                .into_iter()
                .map(|name| (name.to_owned(), cached[name].clone()))
                .collect())
        });
        if result.is_ok() {
            driver.edit_catalog = Some(cached);
            return result;
        }
        // A local planning error may reflect new columns/types. Retrying only
        // this read-only preparation is safe; execution is never replayed.
    }
    let mut fresh = None;
    let result = plan_with_metadata(driver, changes, |client, changes, data| {
        let tables = metadata_tables(client, changes, data)?;
        let size = tables
            .values()
            .map(|table| {
                table.name.len()
                    + table.fingerprint.len()
                    + table
                        .columns
                        .iter()
                        .map(|c| c.name.len() + c.cast.len() + std::mem::size_of::<EditColumn>())
                        .sum::<usize>()
            })
            .sum::<usize>();
        if data && size <= BYTE_LIMIT {
            fresh = Some(
                tables
                    .values()
                    .map(|table| (table.name.clone(), table.clone()))
                    .collect(),
            );
        }
        Ok(tables)
    });
    if result.is_ok() && driver.client.transaction_status() == Some(b'I') {
        driver.edit_catalog = fresh;
    }
    result
}
#[cfg(test)]
pub(super) fn plan_legacy(
    driver: &mut PostgresDriver,
    changes: &[Change],
) -> Result<ChangePlan, String> {
    plan_with_metadata(driver, changes, |client, changes, data| {
        let mut tables = BTreeMap::new();
        for change in changes {
            if !tables.contains_key(change.table()) {
                tables.insert(
                    change.table().to_owned(),
                    metadata_legacy(client, change.table(), data)?,
                );
            }
        }
        Ok(tables)
    })
}
fn plan_with_metadata(
    driver: &mut PostgresDriver,
    changes: &[Change],
    mut read_metadata: impl FnMut(
        &mut Client,
        &[Change],
        bool,
    ) -> Result<BTreeMap<String, Table>, String>,
) -> Result<ChangePlan, String> {
    driver.check_tunnel()?;
    let _watch = driver.watch();
    let data_count = changes
        .iter()
        .filter(|change| {
            matches!(
                change,
                Change::Cell { .. } | Change::InsertRow { .. } | Change::DeleteRow { .. }
            )
        })
        .count();
    if data_count != changes.len() {
        if data_count != 0 {
            return Err("Save data edits and structure changes separately for PostgreSQL".into());
        }
        return structure::plan(driver, changes);
    }
    let tables = read_metadata(&mut driver.client, changes, true)?;
    let mut plan = ChangePlan {
        postgres_server_checks: tables.values().all(|t| t.server_checks),
        schemas: tables
            .values()
            .map(|t| (t.name.clone(), t.fingerprint.clone()))
            .collect(),
        ..Default::default()
    };
    type RowEdits = (
        String,
        Vec<Value>,
        Vec<(String, Value)>,
        Option<Vec<String>>,
    );
    let mut edits: Vec<RowEdits> = Vec::new();
    for change in changes {
        if let Change::Cell {
            original_columns,
            table,
            column,
            original,
            value,
            ..
        } = change
        {
            let meta = &tables[table];
            if !meta
                .columns
                .iter()
                .any(|c| c.name == *column && !c.generated)
            {
                return Err("Column is generated or no longer exists".into());
            }
            let index = edits
                .iter()
                .position(|(t, row, _, names)| {
                    t == table && same_row(row, original) && names == original_columns
                })
                .unwrap_or_else(|| {
                    edits.push((
                        table.clone(),
                        original.clone(),
                        Vec::new(),
                        original_columns.clone(),
                    ));
                    edits.len() - 1
                });
            if let Some((_, old)) = edits[index].2.iter_mut().find(|(name, _)| name == column) {
                *old = value.clone();
            } else {
                edits[index].2.push((column.clone(), value.clone()));
            }
        }
    }
    for (table, original, fields, names) in edits {
        if changes
            .iter()
            .any(|c| matches!(c,Change::DeleteRow{table:t,original:o} if *t==table&&same_row(o, &original)))
        {
            continue;
        }
        let mut projected = tables[&table].clone();
        projected.columns = projected_columns(
            &projected.columns,
            names.as_deref(),
            |c| c.name.as_str(),
            |c| c.pk,
        )?;
        let meta = &projected;
        if original.len() != meta.columns.len() {
            return Err("Result columns changed. Run the query again.".into());
        }
        let mut saved = original.clone();
        for (name, value) in &fields {
            if let Some(index) = meta.columns.iter().position(|column| column.name == *name) {
                saved[index] = value.clone();
            }
        }
        let batch = plan.readback_batch(
            &table,
            meta.columns
                .iter()
                .map(|column| column.name.clone())
                .collect(),
        );
        let read_predicate = predicates(meta, &saved, &mut batch.parameters, true)?;
        batch.push(&original, &meta.name, &read_predicate);
        let mut parameters = Vec::new();
        let mut assignments = Vec::new();
        for (name, value) in fields {
            let column = meta
                .columns
                .iter()
                .find(|c| c.name == name && !c.generated)
                .ok_or("Edited column is not in the query result")?;
            assignments.push(format!(
                "{} = {}",
                quote(&name),
                parameter(&mut parameters, &value, column)?
            ));
        }
        let predicate = predicates(meta, &original, &mut parameters, true)?;
        precondition(&mut plan, meta, &original)?;
        plan.statements.push(PlannedStatement {
            sql: format!(
                "UPDATE {} SET {} WHERE {};",
                meta.name,
                assignments.join(", "),
                predicate
            ),
            parameters,
            expected_rows: Some(1),
        });
    }
    let mut deleted: Vec<(&String, &Vec<Value>)> = Vec::new();
    for change in changes {
        match change {
            Change::DeleteRow { table, original } => {
                if deleted
                    .iter()
                    .any(|(t, row)| *t == table && same_row(row, original))
                {
                    continue;
                }
                deleted.push((table, original));
                let meta = &tables[table];
                precondition(&mut plan, meta, original)?;
                plan.push_delete(&meta.name, meta.batch_deletes, |parameters| {
                    predicates(meta, original, parameters, true)
                })?;
            }
            Change::InsertRow { table, fields, .. } => {
                let meta = &tables[table];
                let mut parameters = Vec::new();
                let mut names = Vec::new();
                let mut values = Vec::new();
                for (name, value) in fields {
                    let column = meta
                        .columns
                        .iter()
                        .find(|c| c.name == *name && !c.generated)
                        .ok_or("Insert column is generated or no longer exists")?;
                    let quoted = quote(name);
                    if names.contains(&quoted) {
                        return Err("Duplicate insert column".into());
                    }
                    names.push(quoted);
                    values.push(parameter(&mut parameters, value, column)?);
                }
                let sql = if fields.is_empty() {
                    format!("INSERT INTO {} DEFAULT VALUES;", meta.name)
                } else {
                    format!(
                        "INSERT INTO {} ({}) VALUES ({});",
                        meta.name,
                        names.join(", "),
                        values.join(", ")
                    )
                };
                plan.statements.push(PlannedStatement {
                    sql,
                    parameters,
                    expected_rows: Some(1),
                });
            }
            _ => {}
        }
    }
    Ok(plan)
}
pub(super) fn bindings(parameters: &[Value]) -> Result<Vec<Option<String>>, String> {
    parameters
        .iter()
        .map(|value| match value {
            Value::Null => Ok(None),
            Value::Text(text) => Ok(Some(text.clone())),
            _ => Err("Invalid PostgreSQL reviewed parameter encoding; regenerate the plan".into()),
        })
        .collect()
}
pub(super) fn apply(driver: &mut PostgresDriver, plan: &ChangePlan) -> Result<(), String> {
    let result = if plan.postgres_server_checks {
        server_checks::apply(driver, plan)
    } else {
        apply_with_metadata(driver, plan, true, |client, input, data| {
            metadata(client, input, data)
        })
    };
    if result.is_err() || plan.statements.iter().any(|s| s.expected_rows.is_none()) {
        driver.edit_catalog = None;
    }
    result
}
#[cfg(test)]
pub(super) fn apply_legacy(driver: &mut PostgresDriver, plan: &ChangePlan) -> Result<(), String> {
    apply_with_metadata(driver, plan, false, |client, input, data| {
        metadata_legacy(client, input, data)
    })
}
#[cfg(test)]
pub(super) fn apply_six_exchanges(
    driver: &mut PostgresDriver,
    plan: &ChangePlan,
) -> Result<(), String> {
    apply_with_metadata(driver, plan, true, |client, input, data| {
        metadata(client, input, data)
    })
}
#[cfg(test)]
pub(super) fn apply_previous(driver: &mut PostgresDriver, plan: &ChangePlan) -> Result<(), String> {
    apply_with_metadata(driver, plan, false, |client, input, data| {
        metadata(client, input, data)
    })
}
fn apply_with_metadata(
    driver: &mut PostgresDriver,
    plan: &ChangePlan,
    single_exchange: bool,
    read_metadata: impl Fn(&mut ::postgres::Transaction<'_>, &str, bool) -> Result<Table, String>,
) -> Result<(), String> {
    driver.require_idle_transaction()?;
    driver.check_tunnel()?;
    let _watch = driver.watch();
    if plan.rebuild || plan.schema_version.is_some() {
        return Err("Invalid PostgreSQL change plan".into());
    }
    let mut tx = driver
        .client
        .build_transaction()
        .read_only(false)
        .start()
        .map_err(error)?;
    let schema_plan = plan
        .statements
        .iter()
        .all(|statement| statement.expected_rows.is_none());
    let mut schemas = plan.schemas.iter().collect::<Vec<_>>();
    schemas.sort_by(|a, b| a.0.cmp(&b.0));
    for (table, expected) in schemas {
        // Plan keys already contain fully qualified, quoted table names.
        // Lock first, then read the fingerprint once under that lock.
        let lock = format!(
            "LOCK TABLE {} IN {} MODE",
            table,
            if schema_plan {
                "ACCESS EXCLUSIVE"
            } else {
                "ROW EXCLUSIVE"
            }
        );
        let fresh = if single_exchange {
            let mut rows = tx
                .query_typed_raw_bounded_with_prefix(
                    &metadata_sql(BYTE_LIMIT),
                    [(table as &(dyn ToSql + Sync), Type::TEXT)],
                    &[&lock],
                    1,
                    BYTE_LIMIT,
                )
                .map_err(error)?;
            let row = rows.next().map_err(error)?;
            if rows.next().map_err(error)?.is_some() || rows.truncated() {
                return Err("Invalid or oversized editing metadata".into());
            }
            decode_metadata(row, !schema_plan)?
        } else {
            tx.batch_execute(&lock).map_err(error)?;
            read_metadata(&mut tx, table, !schema_plan)?
        };
        if fresh.fingerprint != *expected {
            return Err("Table structure changed since review. Nothing was saved; refresh and review again.".into());
        }
    }
    for (index, statement) in plan.statements.iter().enumerate() {
        if driver.cancel.load(Ordering::Relaxed) {
            return Err("Cancelled. Nothing was saved.".into());
        }
        for check in plan
            .preconditions
            .iter()
            .filter(|check| check.before_statement == index)
        {
            let values = bindings(&check.parameters)?;
            let parameters = values
                .iter()
                .map(|v| v as &(dyn ToSql + Sync))
                .collect::<Vec<_>>();
            let count: i64 = if single_exchange {
                let mut rows = tx
                    .query_typed_raw_bounded_with_prefix(
                        &check.sql,
                        parameters.iter().map(|p| (*p, Type::TEXT)),
                        &[],
                        1,
                        BYTE_LIMIT,
                    )
                    .map_err(error)?;
                let row = rows
                    .next()
                    .map_err(error)?
                    .ok_or("Missing concurrency check result")?;
                if rows.next().map_err(error)?.is_some() || rows.truncated() {
                    return Err("Invalid concurrency check result".into());
                }
                row.get(0)
            } else {
                tx.query_one(&check.sql, &parameters).map_err(error)?.get(0)
            };
            if count != 1 {
                return Err(if schema_plan {"A type definition changed since review. Nothing was saved; review the structure changes again."} else {"A row changed since it was loaded. Nothing was saved; pending changes are retained."}.into());
            }
        }
        let values = bindings(&statement.parameters)?;
        let parameters = values
            .iter()
            .map(|v| v as &(dyn ToSql + Sync))
            .collect::<Vec<_>>();
        let count = if single_exchange {
            // Every generated parameter is bound text with an explicit SQL cast.
            // execute_typed uses unnamed Parse/Bind/Describe/Execute/Sync, drains
            // ReadyForQuery and does not resolve returned custom-type metadata.
            let typed = parameters
                .iter()
                .map(|p| (*p, Type::TEXT))
                .collect::<Vec<_>>();
            tx.execute_typed(&statement.sql, &typed).map_err(error)?
        } else {
            tx.execute(&statement.sql, &parameters).map_err(error)?
        };
        if statement
            .expected_rows
            .is_some_and(|expected| count != expected as u64)
        {
            return Err("A write did not affect the expected number of rows. Nothing was saved; pending changes are retained.".into());
        }
    }
    if driver.cancel.load(Ordering::Relaxed) {
        return Err("Cancelled. Nothing was saved.".into());
    }
    tx.commit().map_err(error)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn binary_is_never_guessed_and_native_equality_is_explicit() {
        assert!(!native_equality(1007));
        assert!(!native_equality(114));
        assert!(native_equality(3802));
        let column = EditColumn {
            name: "b".into(),
            cast: "\"pg_catalog\".\"bytea\"".into(),
            native_oid: 17,
            pk: false,
            generated: false,
        };
        assert_eq!(
            encoded(&Value::Blob(vec![0, 255]), &column).unwrap(),
            Value::Text("\\x00ff".into())
        );
        let text = EditColumn {
            cast: "\"pg_catalog\".\"text\"".into(),
            native_oid: 25,
            ..column
        };
        assert!(encoded(&Value::Blob(vec![0, 255]), &text).is_err());
    }
    pub(super) fn fixture() -> PostgresDriver {
        assert_eq!(std::env::var("RUSTABLE_POSTGRES_QA").as_deref(), Ok("1"));
        PostgresDriver::open(
            &crate::connection::PostgresConfig {
                host: "127.0.0.1".into(),
                port: 54329,
                database: "rustable_qa".into(),
                user: "postgres".into(),
                password: "rustable_qa_only".into(),
                tls: crate::connection::PostgresTlsMode::Disable,
                ssh: None,
            },
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap()
    }
    #[test]
    #[ignore = "requires disposable PostgreSQL QA"]
    fn fresh_metadata_matches_legacy_and_rejects_invalid_payloads() {
        let mut driver = fixture();
        driver.client.batch_execute("CREATE TYPE pg_temp.plan_state AS ENUM('new','done'); CREATE DOMAIN pg_temp.plan_domain AS text CHECK (length(VALUE)<100); CREATE TEMP TABLE plan_catalog(id int PRIMARY KEY, state pg_temp.plan_state, label pg_temp.plan_domain DEFAULT 'x', n int GENERATED ALWAYS AS (id+1) STORED, UNIQUE(label)); CREATE INDEX plan_state_idx ON plan_catalog(state); CREATE FUNCTION pg_temp.plan_trigger() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RETURN NEW; END $$; CREATE TRIGGER plan_touch BEFORE UPDATE ON plan_catalog FOR EACH ROW EXECUTE FUNCTION pg_temp.plan_trigger(); CREATE TEMP TABLE plan_empty();").unwrap();
        for (table, data) in [("plan_catalog", true), ("plan_empty", false)] {
            let old = metadata_legacy(&mut driver.client, table, data).unwrap();
            // First and repeated use must work with uncached custom types.
            for _ in 0..2 {
                let fresh = metadata_fast(&mut driver.client, table, data).unwrap();
                assert_eq!(fresh.fingerprint, old.fingerprint);
                assert_eq!(fresh.name, old.name);
                assert_eq!(fresh.batch_deletes, old.batch_deletes);
                assert_eq!(
                    fresh
                        .columns
                        .iter()
                        .map(|c| (&c.name, &c.cast, c.native_oid, c.pk, c.generated))
                        .collect::<Vec<_>>(),
                    old.columns
                        .iter()
                        .map(|c| (&c.name, &c.cast, c.native_oid, c.pk, c.generated))
                        .collect::<Vec<_>>()
                );
            }
        }
        assert!(metadata_fast(&mut driver.client, "plan_missing", true).is_err());
        assert!(
            metadata_fast(&mut driver.client, "plan_empty", true)
                .unwrap_err()
                .contains("primary key")
        );
        let row = driver
            .client
            .query_opt(&metadata_sql(1), &[&"plan_catalog"])
            .unwrap();
        assert!(
            decode_metadata(row, true)
                .unwrap_err()
                .contains("memory limit")
        );
        driver.client.batch_execute("BEGIN").unwrap();
        assert!(metadata_fast(&mut driver.client, "plan_catalog", true).is_ok());
        driver.client.batch_execute("SELECT 1/0").unwrap_err();
        assert!(metadata_fast(&mut driver.client, "plan_catalog", true).is_err());
        driver.client.batch_execute("ROLLBACK").unwrap();
        assert!(metadata_fast(&mut driver.client, "plan_catalog", true).is_ok());
    }

    #[test]
    #[ignore = "requires disposable PostgreSQL QA"]
    fn transaction_prefix_failure_skips_query_and_restores_connection() {
        let mut driver = fixture();
        driver
            .client
            .batch_execute("CREATE TEMP SEQUENCE prefix_probe")
            .unwrap();
        {
            let mut tx = driver.client.transaction().unwrap();
            let result = tx.query_typed_raw_bounded_with_prefix(
                "SELECT nextval('prefix_probe')",
                std::iter::empty::<(&(dyn ToSql + Sync), Type)>(),
                &["LOCK TABLE missing_prefix_target IN ROW EXCLUSIVE MODE"],
                1,
                BYTE_LIMIT,
            );
            assert!(result.is_err());
        }
        // nextval cannot be undone by rollback, so this proves query suppression.
        assert!(
            !driver
                .client
                .query_one("SELECT is_called FROM prefix_probe", &[])
                .unwrap()
                .get::<_, bool>(0)
        );
        assert!(driver.require_idle_transaction().is_ok());
        driver.client.batch_execute("CREATE TEMP TABLE prefix_save(id int PRIMARY KEY, n int); INSERT INTO prefix_save VALUES(1,0)").unwrap();
        let edits = vec![Change::Cell {
            table: "prefix_save".into(),
            column: "n".into(),
            original: vec![Value::Integer(1), Value::Integer(0)],
            original_columns: None,
            value: Value::Integer(1),
        }];
        let reviewed = plan(&mut driver, &edits).unwrap();
        driver
            .client
            .batch_execute("DROP TABLE prefix_save")
            .unwrap();
        assert!(apply(&mut driver, &reviewed).is_err());
        assert!(driver.require_idle_transaction().is_ok());
        driver.client.batch_execute("CREATE TEMP TABLE prefix_save(id int PRIMARY KEY,n int); INSERT INTO prefix_save VALUES(1,0)").unwrap();
        let fresh = plan(&mut driver, &edits).unwrap();
        apply(&mut driver, &fresh).unwrap();
        assert_eq!(
            driver
                .client
                .query_one("SELECT n FROM prefix_save", &[])
                .unwrap()
                .get::<_, i32>(0),
            1
        );
    }

    #[test]
    #[ignore = "requires disposable PostgreSQL QA"]
    fn prefixed_metadata_observes_ddl_committed_while_waiting_for_lock() {
        let mut driver = fixture();
        driver.client.batch_execute("DROP SCHEMA IF EXISTS rustable_lock_snapshot CASCADE; CREATE SCHEMA rustable_lock_snapshot; CREATE TABLE rustable_lock_snapshot.t(id int PRIMARY KEY,n int); INSERT INTO rustable_lock_snapshot.t VALUES(1,0)").unwrap();
        let edits = vec![Change::Cell {
            table: "rustable_lock_snapshot.t".into(),
            column: "n".into(),
            original: vec![Value::Integer(1), Value::Integer(0)],
            original_columns: None,
            value: Value::Integer(1),
        }];
        let reviewed = plan(&mut driver, &edits).unwrap();
        let pid: i32 = driver
            .client
            .query_one("SELECT pg_backend_pid()", &[])
            .unwrap()
            .get(0);
        let mut other = fixture();
        other
            .client
            .batch_execute("BEGIN; ALTER TABLE rustable_lock_snapshot.t ADD COLUMN added int")
            .unwrap();
        let blocker = std::thread::spawn(move || {
            let deadline = Instant::now() + std::time::Duration::from_secs(5);
            loop {
                // Clear the observer's statistics snapshot between polls.
                other
                    .client
                    .batch_execute("SELECT pg_stat_clear_snapshot()")
                    .unwrap();
                let waiting: bool = other.client.query_one("SELECT COALESCE((SELECT wait_event_type='Lock' FROM pg_stat_activity WHERE pid=$1),false)", &[&pid]).unwrap().get(0);
                if waiting {
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "save never waited for the DDL lock"
                );
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            other.client.batch_execute("COMMIT").unwrap();
        });
        let result = apply(&mut driver, &reviewed);
        blocker.join().unwrap();
        assert!(result.unwrap_err().contains("structure changed"));
        assert!(driver.require_idle_transaction().is_ok());
        assert_eq!(
            driver
                .client
                .query_one("SELECT n FROM rustable_lock_snapshot.t", &[])
                .unwrap()
                .get::<_, i32>(0),
            0
        );
        driver
            .client
            .batch_execute("DROP SCHEMA rustable_lock_snapshot CASCADE")
            .unwrap();
    }

    #[test]
    #[ignore = "requires disposable PostgreSQL QA"]
    fn grouped_delete_preserves_cascade_trigger_checks_and_review_invalidation() {
        let mut driver = fixture();
        driver.client.batch_execute("CREATE TEMP TABLE delete_guard_root(id INT PRIMARY KEY,n INT); CREATE TEMP TABLE delete_guard_child(parent INT REFERENCES delete_guard_root(id) ON DELETE CASCADE); INSERT INTO delete_guard_root VALUES(1,0),(2,0); INSERT INTO delete_guard_child VALUES(1); CREATE FUNCTION pg_temp.delete_guard_touch() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN UPDATE delete_guard_root SET n=1 WHERE id=2; RETURN OLD; END $$;").unwrap();
        let changes: Vec<_> = (1..=2)
            .map(|id| Change::DeleteRow {
                table: "delete_guard_root".into(),
                original: vec![Value::Integer(id), Value::Integer(0)],
            })
            .collect();
        let grouped = plan(&mut driver, &changes).unwrap();
        assert_eq!(grouped.statements.len(), 1);
        driver.client.batch_execute("CREATE TRIGGER touch_root AFTER DELETE ON delete_guard_child FOR EACH ROW EXECUTE FUNCTION pg_temp.delete_guard_touch()").unwrap();
        assert!(
            apply(&mut driver, &grouped)
                .unwrap_err()
                .contains("structure changed")
        );
        let guarded = plan(&mut driver, &changes).unwrap();
        assert_eq!(guarded.statements.len(), 2);
        assert!(
            apply(&mut driver, &guarded)
                .unwrap_err()
                .contains("row changed")
        );
        assert_eq!(
            driver
                .client
                .query_one("SELECT count(*) FROM delete_guard_root", &[])
                .unwrap()
                .get::<_, i64>(0),
            2
        );
        driver.client.batch_execute("DROP TRIGGER touch_root ON delete_guard_child; CREATE TEMP TABLE delete_guard_unrelated(id INT); CREATE TRIGGER unrelated AFTER DELETE ON delete_guard_unrelated FOR EACH ROW EXECUTE FUNCTION pg_temp.delete_guard_touch()").unwrap();
        let grouped = plan(&mut driver, &changes).unwrap();
        assert_eq!(
            grouped.statements.len(),
            1,
            "unrelated triggers do not disable grouping"
        );
        apply(&mut driver, &grouped).unwrap();
        assert_eq!(
            driver
                .client
                .query_one("SELECT count(*) FROM delete_guard_root", &[])
                .unwrap()
                .get::<_, i64>(0),
            0
        );
    }
    #[test]
    #[ignore = "requires disposable PostgreSQL QA"]
    fn saved_row_readback_batches_keys_triggers_and_cold_custom_types() {
        let mut driver = fixture();
        driver.client.batch_execute("DROP SCHEMA IF EXISTS rustable_readback CASCADE; CREATE SCHEMA rustable_readback; CREATE TYPE rustable_readback.state AS ENUM('ok'); CREATE TABLE rustable_readback.t(id INT PRIMARY KEY, qty INT, revision INT DEFAULT 0, doubled INT GENERATED ALWAYS AS (qty*2) STORED, state rustable_readback.state DEFAULT 'ok'); INSERT INTO rustable_readback.t(id,qty) VALUES(1,2),(2,3); CREATE FUNCTION rustable_readback.bump() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN NEW.revision=OLD.revision+1; RETURN NEW; END $$; CREATE TRIGGER bumped BEFORE UPDATE ON rustable_readback.t FOR EACH ROW EXECUTE FUNCTION rustable_readback.bump();").unwrap();
        let originals = driver
            .execute(
                "SELECT * FROM rustable_readback.t ORDER BY id",
                false,
                &AtomicBool::new(false),
            )
            .grids[0]
            .rows
            .clone();
        let plan = driver
            .plan(&[
                cell(
                    "rustable_readback.t",
                    "id",
                    &originals[0],
                    Value::Integer(11),
                ),
                cell(
                    "rustable_readback.t",
                    "qty",
                    &originals[0],
                    Value::Integer(7),
                ),
                cell(
                    "rustable_readback.t",
                    "qty",
                    &originals[1],
                    Value::Integer(9),
                ),
            ])
            .unwrap();
        assert_eq!(plan.readbacks.len(), 1);
        driver.apply(&plan).unwrap();
        // Fresh connection has no cached enum description. Text-format readback
        // must still complete without a custom-type lookup behind unread rows.
        let mut fresh = fixture();
        let rows = crate::db::read_saved_rows(&mut fresh, &plan).unwrap();
        assert_eq!(
            rows[0].values,
            vec![
                Value::Integer(11),
                Value::Integer(7),
                Value::Integer(1),
                Value::Integer(14),
                Value::Text("ok".into())
            ]
        );
        assert_eq!(
            rows[1].values,
            vec![
                Value::Integer(2),
                Value::Integer(9),
                Value::Integer(1),
                Value::Integer(18),
                Value::Text("ok".into())
            ]
        );
        let projected = Change::Cell {
            original_columns: Some(vec!["qty".into(), "id".into()]),
            table: "rustable_readback.t".into(),
            column: "qty".into(),
            original: vec![Value::Integer(7), Value::Integer(11)],
            value: Value::Integer(8),
        };
        let plan = driver.plan(&[projected]).unwrap();
        driver.apply(&plan).unwrap();
        let rows = crate::db::read_saved_rows(&mut driver, &plan).unwrap();
        assert_eq!(rows[0].values, vec![Value::Integer(8), Value::Integer(11)]);
        assert!(
            driver
                .plan(&[Change::Cell {
                    original_columns: Some(vec!["qty".into()]),
                    table: "rustable_readback.t".into(),
                    column: "qty".into(),
                    original: vec![Value::Integer(8)],
                    value: Value::Integer(9),
                }])
                .is_err()
        );
        driver
            .client
            .batch_execute("DROP SCHEMA rustable_readback CASCADE")
            .unwrap();
    }

    fn row(driver: &mut PostgresDriver, sql: &str) -> Vec<Value> {
        decode_row(&driver.client.query_one(sql, &[]).unwrap()).unwrap()
    }
    fn cell(table: &str, column: &str, original: &[Value], value: Value) -> Change {
        Change::Cell {
            original_columns: None,
            table: table.into(),
            column: column.into(),
            original: original.to_vec(),
            value,
        }
    }
    #[test]
    #[ignore = "requires disposable PostgreSQL QA on localhost54329 with RUSTABLE_POSTGRES_QA=1"]
    fn live_postgres_generated_writes_preserve_types_and_atomicity() {
        let mut driver = fixture();
        driver.client.batch_execute(r#"DROP SCHEMA IF EXISTS "rustable.edit.qa" CASCADE;
        CREATE SCHEMA "rustable.edit.qa";
        CREATE TABLE "rustable.edit.qa"."typed.table" (id integer PRIMARY KEY, name text NOT NULL DEFAULT 'default', amount numeric(30,8), bytes bytea, yes boolean, day date, stamp timestamp, zoned timestamptz, clock time, uid uuid, j json, jb jsonb, document xml, f real, d double precision);
        INSERT INTO "rustable.edit.qa"."typed.table" VALUES(1,'before',12345678901234567890.12345678,decode('00ff','hex'),true,'2024-02-29','2024-02-29 12:34:56.123456','2024-02-29 12:34:56.123456+03','12:34:56.123456','00000000-0000-0000-0000-000000000001','{ "x": 1 }','{"x":1}','<x>hello</x>','NaN'::real,2.5);
        INSERT INTO "rustable.edit.qa"."typed.table"(id,name) VALUES(2,'second');"#).unwrap();
        let table = "\"rustable.edit.qa\".\"typed.table\"";
        let original = row(&mut driver, &format!("SELECT * FROM {table} WHERE id=1"));
        let reviewed = plan(
            &mut driver,
            &[
                cell(
                    table,
                    "name",
                    &original,
                    Value::Text("O'Reilly \\ exact".into()),
                ),
                cell(
                    table,
                    "amount",
                    &original,
                    Value::Text("98765432109876543210.87654321".into()),
                ),
                cell(table, "bytes", &original, Value::Blob(vec![0, 1, 255])),
                cell(table, "day", &original, Value::Text("2025-03-01".into())),
                cell(
                    table,
                    "uid",
                    &original,
                    Value::Text("ffffffff-ffff-ffff-ffff-ffffffffffff".into()),
                ),
            ],
        )
        .unwrap();
        assert_eq!(reviewed.statements.len(), 1);
        let where_sql = reviewed.statements[0].sql.split(" WHERE ").nth(1).unwrap();
        assert!(where_sql.contains("\"id\""));
        assert!(!where_sql.contains("name"));
        assert!(reviewed.preconditions[0].sql.contains("FOR UPDATE"));
        apply(&mut driver, &reviewed).unwrap();
        let updated = row(&mut driver, &format!("SELECT * FROM {table} WHERE id=1"));
        assert_eq!(updated[1], Value::Text("O'Reilly \\ exact".into()));
        assert_eq!(
            updated[2],
            Value::Text("98765432109876543210.87654321".into())
        );
        assert_eq!(updated[3], Value::Blob(vec![0, 1, 255]));
        assert_eq!(updated[5], Value::Text("2025-03-01".into()));
        // Full-row optimistic guards successfully bound every untouched native
        // value, including JSON/XML which lack native equality operators.
        for index in [4, 6, 7, 8, 10, 11, 12, 13, 14] {
            assert!(same_row(&updated[index..=index], &original[index..=index]));
        }
        // A stale later row rolls back an earlier valid write in the same save.
        let second = row(&mut driver, &format!("SELECT * FROM {table} WHERE id=2"));
        let stale = plan(
            &mut driver,
            &[
                cell(table, "name", &updated, Value::Text("must rollback".into())),
                cell(table, "name", &second, Value::Text("stale".into())),
            ],
        )
        .unwrap();
        let mut other = fixture();
        other
            .client
            .batch_execute(&format!("UPDATE {table} SET name='concurrent' WHERE id=2"))
            .unwrap();
        assert!(
            apply(&mut driver, &stale)
                .unwrap_err()
                .contains("row changed")
        );
        assert_eq!(
            row(&mut driver, &format!("SELECT name FROM {table} WHERE id=1"))[0],
            updated[1]
        );
        // Invalid casts also roll back all preceding writes, preserving precision.
        let invalid = plan(
            &mut driver,
            &[
                Change::InsertRow {
                    id: 1,
                    table: table.into(),
                    fields: vec![("id".into(), Value::Integer(3))],
                },
                Change::InsertRow {
                    id: 2,
                    table: table.into(),
                    fields: vec![
                        ("id".into(), Value::Integer(4)),
                        ("uid".into(), Value::Text("not-a-uuid".into())),
                    ],
                },
            ],
        )
        .unwrap();
        assert!(apply(&mut driver, &invalid).is_err());
        assert_eq!(
            driver
                .client
                .query_one(
                    &format!("SELECT COUNT(*) FROM {table} WHERE id IN (3,4)"),
                    &[]
                )
                .unwrap()
                .get::<_, i64>(0),
            0
        );
        let insert = plan(
            &mut driver,
            &[Change::InsertRow {
                id: 3,
                table: table.into(),
                fields: vec![
                    ("id".into(), Value::Integer(3)),
                    ("amount".into(), Value::Null),
                ],
            }],
        )
        .unwrap();
        apply(&mut driver, &insert).unwrap();
        let inserted = row(&mut driver, &format!("SELECT * FROM {table} WHERE id=3"));
        assert_eq!(inserted[1], Value::Text("default".into()));
        assert_eq!(inserted[2], Value::Null);
        let delete = plan(
            &mut driver,
            &[Change::DeleteRow {
                table: table.into(),
                original: inserted,
            }],
        )
        .unwrap();
        apply(&mut driver, &delete).unwrap();
        // Composite keys use original values even while a key itself is edited.
        driver.client.batch_execute(r#"CREATE TABLE "rustable.edit.qa".composite(a text,b int,n text,PRIMARY KEY(a,b));INSERT INTO "rustable.edit.qa".composite VALUES('old',7,'before');"#).unwrap();
        let composite = "\"rustable.edit.qa\".composite";
        let original = row(&mut driver, &format!("SELECT * FROM {composite}"));
        let key = plan(
            &mut driver,
            &[
                cell(composite, "a", &original, Value::Text("new".into())),
                cell(composite, "n", &original, Value::Text("after".into())),
            ],
        )
        .unwrap();
        apply(&mut driver, &key).unwrap();
        assert_eq!(
            row(&mut driver, &format!("SELECT * FROM {composite}")),
            vec![
                Value::Text("new".into()),
                Value::Integer(7),
                Value::Text("after".into())
            ]
        );
        // Review is invalidated by changed structure, not silently reinterpreted.
        let fresh = row(&mut driver, &format!("SELECT * FROM {table} WHERE id=1"));
        let changed = plan(
            &mut driver,
            &[cell(table, "name", &fresh, Value::Text("invalid".into()))],
        )
        .unwrap();
        driver
            .client
            .batch_execute(&format!("ALTER TABLE {table} ADD COLUMN extra text"))
            .unwrap();
        assert!(
            apply(&mut driver, &changed)
                .unwrap_err()
                .contains("structure changed")
        );
        driver.client.batch_execute(r#"CREATE TYPE "rustable.edit.qa".pair AS (a int,b text);CREATE TABLE "rustable.edit.qa".unsupported(id int PRIMARY KEY,a "rustable.edit.qa".pair);INSERT INTO "rustable.edit.qa".unsupported VALUES(1,ROW(1,'two'));"#).unwrap();
        assert!(
            plan(
                &mut driver,
                &[Change::InsertRow {
                    id: 4,
                    table: "\"rustable.edit.qa\".unsupported".into(),
                    fields: vec![("id".into(), Value::Integer(2))]
                }]
            )
            .unwrap_err()
            .contains("does not yet support")
        );
        driver
            .client
            .batch_execute("DROP SCHEMA \"rustable.edit.qa\" CASCADE")
            .unwrap();
    }
}

#[cfg(test)]
mod safety_tests {
    use super::*;
    #[test]
    #[ignore = "requires disposable PostgreSQL QA on localhost54329 with RUSTABLE_POSTGRES_QA=1"]
    fn live_postgres_triggers_rowcount_and_cancellation_rollback() {
        assert_eq!(std::env::var("RUSTABLE_POSTGRES_QA").as_deref(), Ok("1"));
        let config = crate::connection::PostgresConfig {
            host: "127.0.0.1".into(),
            port: 54329,
            database: "rustable_qa".into(),
            user: "postgres".into(),
            password: "rustable_qa_only".into(),
            tls: crate::connection::PostgresTlsMode::Disable,
            ssh: None,
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let mut driver = PostgresDriver::open(&config, cancel.clone()).unwrap();
        driver.client.batch_execute(r#"DROP SCHEMA IF EXISTS rustable_edit_safety CASCADE;CREATE SCHEMA rustable_edit_safety;
        CREATE TABLE rustable_edit_safety.t(id int PRIMARY KEY,n text);INSERT INTO rustable_edit_safety.t VALUES(1,'one'),(2,'two');
        CREATE FUNCTION rustable_edit_safety.touch_other() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN IF NEW.id=1 THEN UPDATE rustable_edit_safety.t SET n='trigger changed' WHERE id=2; END IF; RETURN NEW; END $$;
        CREATE TRIGGER touch_other AFTER UPDATE ON rustable_edit_safety.t FOR EACH ROW EXECUTE FUNCTION rustable_edit_safety.touch_other();"#).unwrap();
        let original = driver
            .client
            .query("SELECT * FROM rustable_edit_safety.t ORDER BY id", &[])
            .unwrap()
            .iter()
            .map(decode_row)
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        let changes = original
            .iter()
            .map(|row| Change::Cell {
                original_columns: None,
                table: "rustable_edit_safety.t".into(),
                column: "n".into(),
                original: row.clone(),
                value: Value::Text("edited".into()),
            })
            .collect::<Vec<_>>();
        let reviewed = plan(&mut driver, &changes).unwrap();
        assert!(
            apply(&mut driver, &reviewed)
                .unwrap_err()
                .contains("row changed")
        );
        assert_eq!(
            driver
                .client
                .query("SELECT * FROM rustable_edit_safety.t ORDER BY id", &[])
                .unwrap()
                .iter()
                .map(decode_row)
                .collect::<Result<Vec<_>, _>>()
                .unwrap(),
            original
        );
        driver.client.batch_execute("DROP TRIGGER touch_other ON rustable_edit_safety.t;CREATE FUNCTION rustable_edit_safety.suppress() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RETURN NULL; END $$;CREATE TRIGGER suppress BEFORE UPDATE ON rustable_edit_safety.t FOR EACH ROW EXECUTE FUNCTION rustable_edit_safety.suppress();").unwrap();
        let suppressed = plan(&mut driver, &changes[..1]).unwrap();
        assert!(
            apply(&mut driver, &suppressed)
                .unwrap_err()
                .contains("expected number of rows")
        );
        driver
            .client
            .batch_execute("DROP TRIGGER suppress ON rustable_edit_safety.t")
            .unwrap();
        let reviewed = plan(&mut driver, &changes[..1]).unwrap();
        let mut other = PostgresDriver::open(&config, Arc::new(AtomicBool::new(false))).unwrap();
        other
            .client
            .batch_execute("BEGIN;UPDATE rustable_edit_safety.t SET n=n WHERE id=1")
            .unwrap();
        let signal = cancel.clone();
        let canceller = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(120));
            signal.store(true, Ordering::Relaxed);
        });
        let started = Instant::now();
        let result = apply(&mut driver, &reviewed);
        canceller.join().unwrap();
        assert!(result.is_err());
        assert!(started.elapsed() < std::time::Duration::from_secs(3));
        cancel.store(false, Ordering::Relaxed);
        other.client.batch_execute("ROLLBACK").unwrap();
        assert_eq!(
            driver
                .client
                .query_one("SELECT n FROM rustable_edit_safety.t WHERE id=1", &[])
                .unwrap()
                .get::<_, String>(0),
            "one"
        );
        driver
            .client
            .batch_execute("DROP SCHEMA rustable_edit_safety CASCADE")
            .unwrap();
    }
}

#[cfg(test)]
mod complex_type_tests {
    use super::*;
    #[test]
    #[ignore = "requires disposable PostgreSQL QA on localhost54329 with RUSTABLE_POSTGRES_QA=1"]
    fn live_complex_type_casts_domains_arrays_and_review_invalidation() {
        assert_eq!(std::env::var("RUSTABLE_POSTGRES_QA").as_deref(), Ok("1"));
        let config = crate::connection::PostgresConfig {
            host: "127.0.0.1".into(),
            port: 54329,
            database: "rustable_qa".into(),
            user: "postgres".into(),
            password: "rustable_qa_only".into(),
            tls: crate::connection::PostgresTlsMode::Disable,
            ssh: None,
        };
        let mut driver = PostgresDriver::open(&config, Arc::new(AtomicBool::new(false))).unwrap();
        driver.client.batch_execute(r#"DROP SCHEMA IF EXISTS "rustable.type.qa" CASCADE;CREATE SCHEMA "rustable.type.qa";
        CREATE TYPE "rustable.type.qa"."status.with""quote" AS ENUM ('new','ready','quoted '' label');
        CREATE DOMAIN "rustable.type.qa".positive AS numeric(30,8) CHECK(VALUE>0);
        CREATE DOMAIN "rustable.type.qa".binary_domain AS bytea CHECK(octet_length(VALUE)>0);
        CREATE TABLE "rustable.type.qa".t(id integer PRIMARY KEY,n text, mood "rustable.type.qa"."status.with""quote", tags text[], matrix integer[], amount "rustable.type.qa".positive, payload "rustable.type.qa".binary_domain, elapsed interval, span int4range, time_zone timetz, document json[], moods "rustable.type.qa"."status.with""quote"[]);
        INSERT INTO "rustable.type.qa".t VALUES(1,'before','new',ARRAY['a,b','quote"','back\slash',NULL,'NULL','日本'],'[0:1][2:3]={{1,NULL},{3,4}}',12345678901234567890.12345678,decode('00ff','hex'),'2 days 03:04:05.123456','[1,5)','12:34:56+03',ARRAY['{"x":1}'::json,NULL],ARRAY['new'::"rustable.type.qa"."status.with""quote"]);"#).unwrap();
        let table = "\"rustable.type.qa\".t";
        let browse = Browse {
            table: table.into(),
            ..Default::default()
        };
        let original = driver.browse(&browse).unwrap().grid.rows[0].clone();
        assert!(
            matches!(&original[3],Value::Text(text) if text.contains("日本")&&text.contains("NULL"))
        );
        assert!(matches!(&original[4],Value::Text(text) if text.starts_with("[0:1][2:3]=")));
        assert_eq!(original[6], Value::Blob(vec![0, 255]));
        let edit = |column: &str, value: Value| Change::Cell {
            original_columns: None,
            table: table.into(),
            column: column.into(),
            original: original.clone(),
            value,
        };
        let reviewed = plan(
            &mut driver,
            &[
                edit("n", Value::Text("after".into())),
                edit("mood", Value::Text("quoted ' label".into())),
                edit(
                    "elapsed",
                    Value::Text("1 year 2 mons 3 days 04:05:06.123456".into()),
                ),
                edit(
                    "amount",
                    Value::Text("98765432109876543210.87654321".into()),
                ),
                edit("payload", Value::Blob(vec![1, 0, 255])),
                // Re-submit exact server output: dimensions, escaped strings and
                // SQL NULL elements must survive without client-side parsing.
                edit("tags", original[3].clone()),
                edit("matrix", Value::Text("[0:1][2:3]={{9,NULL},{3,4}}".into())),
                edit("span", Value::Text("[10,20)".into())),
                edit("moods", Value::Text("{ready,NULL}".into())),
            ],
        )
        .unwrap();
        assert!(
            reviewed.statements[0]
                .sql
                .contains("\"rustable.type.qa\".\"status.with\"\"quote\"")
        );
        apply(&mut driver, &reviewed).unwrap();
        let updated = driver.browse(&browse).unwrap().grid.rows[0].clone();
        assert_eq!(updated[2], Value::Text("quoted ' label".into()));
        assert_eq!(updated[3], original[3]);
        assert_eq!(
            updated[4],
            Value::Text("[0:1][2:3]={{9,NULL},{3,4}}".into())
        );
        assert_eq!(
            updated[5],
            Value::Text("98765432109876543210.87654321".into())
        );
        assert_eq!(updated[6], Value::Blob(vec![1, 0, 255]));
        assert_eq!(updated[9], original[9]);
        assert_eq!(updated[10], original[10]);
        assert_eq!(updated[8], Value::Text("[10,20)".into()));
        assert_eq!(updated[11], Value::Text("{ready,NULL}".into()));
        // Invalid domain input rolls back a preceding valid insert.
        let invalid = plan(
            &mut driver,
            &[
                Change::InsertRow {
                    id: 1,
                    table: table.into(),
                    fields: vec![
                        ("id".into(), Value::Integer(2)),
                        ("amount".into(), Value::Text("1.25".into())),
                    ],
                },
                Change::InsertRow {
                    id: 2,
                    table: table.into(),
                    fields: vec![
                        ("id".into(), Value::Integer(3)),
                        ("amount".into(), Value::Text("-1".into())),
                    ],
                },
            ],
        )
        .unwrap();
        assert!(apply(&mut driver, &invalid).is_err());
        assert_eq!(
            driver
                .client
                .query_one("SELECT COUNT(*) FROM \"rustable.type.qa\".t", &[])
                .unwrap()
                .get::<_, i64>(0),
            1
        );
        // Both enum labels and constraints of a domain are part of review.
        let pending = || Change::Cell {
            original_columns: None,
            table: table.into(),
            column: "n".into(),
            original: updated.clone(),
            value: Value::Text("should not save".into()),
        };
        let enum_changed = plan(&mut driver, &[pending()]).unwrap();
        driver
            .client
            .batch_execute(
                "ALTER TYPE \"rustable.type.qa\".\"status.with\"\"quote\" ADD VALUE 'later'",
            )
            .unwrap();
        assert!(
            apply(&mut driver, &enum_changed)
                .unwrap_err()
                .contains("structure changed")
        );
        let domain_changed = plan(&mut driver, &[pending()]).unwrap();
        driver.client.batch_execute("ALTER DOMAIN \"rustable.type.qa\".positive ADD CONSTRAINT positive_again CHECK(VALUE>0)").unwrap();
        assert!(
            apply(&mut driver, &domain_changed)
                .unwrap_err()
                .contains("structure changed")
        );
        // An enum nested only in an array is included recursively too.
        driver.client.batch_execute("CREATE TABLE \"rustable.type.qa\".nested(id int PRIMARY KEY, moods \"rustable.type.qa\".\"status.with\"\"quote\"[]); INSERT INTO \"rustable.type.qa\".nested VALUES(1,ARRAY['new'::\"rustable.type.qa\".\"status.with\"\"quote\"])").unwrap();
        let nested = Browse {
            table: "\"rustable.type.qa\".nested".into(),
            ..Default::default()
        };
        let row = driver.browse(&nested).unwrap().grid.rows[0].clone();
        let nested_plan = plan(
            &mut driver,
            &[Change::DeleteRow {
                table: nested.table,
                original: row,
            }],
        )
        .unwrap();
        driver
            .client
            .batch_execute(
                "ALTER TYPE \"rustable.type.qa\".\"status.with\"\"quote\" ADD VALUE 'latest'",
            )
            .unwrap();
        assert!(
            apply(&mut driver, &nested_plan)
                .unwrap_err()
                .contains("structure changed")
        );
        driver
            .client
            .batch_execute("DROP SCHEMA \"rustable.type.qa\" CASCADE")
            .unwrap();
    }
}
