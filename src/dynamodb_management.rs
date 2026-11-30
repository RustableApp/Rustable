//! Reviewed DynamoDB control-plane operations. No polling, retries, or item scans.
use super::{Error, Key, Result, Table};
use serde_json::{Value, json};
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Capacity {
    OnDemand,
    Provisioned { read: u64, write: u64 },
}
#[derive(Clone, Debug)]
pub enum Projection {
    All,
    KeysOnly,
    Include(Vec<String>),
}
#[derive(Clone, Debug)]
pub struct IndexDefinition {
    pub name: String,
    pub keys: Vec<Key>,
    pub projection: Projection,
    pub capacity: Option<Capacity>,
}
#[derive(Clone, Debug)]
pub struct Ttl {
    pub status: String,
    pub attribute: Option<String>,
}
#[derive(Clone, Debug)]
pub enum Change {
    Ttl {
        table: String,
        original: Ttl,
        enabled: bool,
        attribute: String,
    },
    Create {
        table: String,
        keys: Vec<Key>,
        capacity: Capacity,
        protection: bool,
        local_indexes: Vec<IndexDefinition>,
    },
    Settings {
        table: String,
        capacity: Capacity,
        protection: bool,
        index_capacity: Vec<(String, u64, u64)>,
    },
    AddIndex {
        table: String,
        index: IndexDefinition,
    },
    DeleteIndex {
        table: String,
        index: String,
    },
    DeleteTable {
        table: String,
    },
}
#[derive(Clone, Debug)]
pub struct Plan {
    pub table: String,
    pub operation: &'static str,
    pub body: Value,
    pub summary: Vec<String>,
    pub destructive: bool,
    pub confirmation: String,
}
pub enum Outcome {
    Applied(Option<Table>),
    Rejected(Error),
    Unknown(Error),
}
impl Change {
    pub fn table(&self) -> &str {
        match self {
            Self::Ttl { table, .. }
            | Self::Create { table, .. }
            | Self::Settings { table, .. }
            | Self::AddIndex { table, .. }
            | Self::DeleteIndex { table, .. }
            | Self::DeleteTable { table } => table,
        }
    }
}
fn name(value: &str) -> Result<()> {
    if !(3..=255).contains(&value.len())
        || !value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_.-".contains(&c))
    {
        return Err(Error::message(
            "Table and index names require 3–255 ASCII letters, digits, underscores, dots or hyphens",
        ));
    }
    Ok(())
}
fn key_schema(keys: &[Key]) -> Result<(Value, Value)> {
    if !(1..=2).contains(&keys.len()) || keys.iter().filter(|key| key.partition).count() != 1 {
        return Err(Error::message(
            "Choose exactly one partition key and at most one sort key",
        ));
    }
    let mut names = std::collections::HashSet::new();
    for key in keys {
        if key.name.is_empty()
            || key.name.len() > 255
            || key.name.chars().any(char::is_control)
            || !matches!(key.data_type.as_str(), "S" | "N" | "B")
            || !names.insert(&key.name)
        {
            return Err(Error::message(
                "Key names must be unique, 1–255 bytes, and have String, Number or Binary type",
            ));
        }
    }
    Ok((Value::Array(keys.iter().map(|key|json!({"AttributeName":key.name,"KeyType":if key.partition{"HASH"}else{"RANGE"}})).collect()),Value::Array(keys.iter().map(|key|json!({"AttributeName":key.name,"AttributeType":key.data_type})).collect())))
}
fn throughput(read: u64, write: u64) -> Result<Value> {
    if read == 0 || write == 0 || read > i64::MAX as u64 || write > i64::MAX as u64 {
        return Err(Error::message(
            "Enter positive read and write capacity units",
        ));
    }
    Ok(json!({"ReadCapacityUnits":read,"WriteCapacityUnits":write}))
}
fn projection(
    value: &Projection,
    primary: &[Key],
    index: &[Key],
    existing: usize,
) -> Result<Value> {
    Ok(match value {
        Projection::All => json!({"ProjectionType":"ALL"}),
        Projection::KeysOnly => json!({"ProjectionType":"KEYS_ONLY"}),
        Projection::Include(names) => {
            let mut unique = std::collections::HashSet::new();
            if names.is_empty()
                || names.len() > 20
                || existing + names.len() > 100
                || names.iter().any(|name| {
                    name.is_empty()
                        || name.len() > 255
                        || name.chars().any(char::is_control)
                        || !unique.insert(name)
                        || primary.iter().chain(index).any(|key| &key.name == name)
                })
            {
                return Err(Error::message(
                    "Include at most 20 unique non-key attributes per index and 100 projected entries across all indexes",
                ));
            }
            json!({"ProjectionType":"INCLUDE","NonKeyAttributes":names})
        }
    })
}
fn capacity(body: &mut Value, value: &Capacity) -> Result<()> {
    match value {
        Capacity::OnDemand => body["BillingMode"] = json!("PAY_PER_REQUEST"),
        Capacity::Provisioned { read, write } => {
            body["BillingMode"] = json!("PROVISIONED");
            body["ProvisionedThroughput"] = throughput(*read, *write)?;
        }
    }
    Ok(())
}
pub fn prepare(change: &Change, snapshot: Option<&Table>) -> Result<Plan> {
    name(change.table())?;
    let mut body = json!({"TableName":change.table()});
    let mut summary = vec![];
    let (operation, destructive) = match change {
        Change::Create {
            keys,
            capacity: billing,
            protection,
            local_indexes,
            ..
        } => {
            let (schema, attributes) = key_schema(keys)?;
            body["KeySchema"] = schema;
            body["AttributeDefinitions"] = attributes;
            capacity(&mut body, billing)?;
            body["DeletionProtectionEnabled"] = json!(protection);
            if !local_indexes.is_empty() {
                if local_indexes.len() > 5 || keys.len() != 2 {
                    return Err(Error::message(
                        "Local indexes require a table sort key and at most five indexes",
                    ));
                }
                let partition = keys.iter().find(|key| key.partition).unwrap();
                let mut definitions = keys.clone();
                let mut names = std::collections::HashSet::new();
                let mut projected = 0;
                let mut indexes = vec![];
                for index in local_indexes {
                    name(&index.name)?;
                    if !names.insert(&index.name) || index.capacity.is_some() {
                        return Err(Error::message(
                            "Local index names must be unique; capacity is shared with the table",
                        ));
                    }
                    let (schema, _) = key_schema(&index.keys)?;
                    if index.keys.len() != 2
                        || !index.keys.iter().any(|key| {
                            key.partition
                                && key.name == partition.name
                                && key.data_type == partition.data_type
                        })
                    {
                        return Err(Error::message(
                            "A local index requires the table's partition key and one alternate sort key",
                        ));
                    }
                    for key in &index.keys {
                        if let Some(known) = definitions.iter().find(|known| known.name == key.name)
                        {
                            if known.data_type != key.data_type {
                                return Err(Error::message(
                                    "An existing key attribute has a different type",
                                ));
                            }
                        } else {
                            definitions.push(key.clone());
                        }
                    }
                    let projection = projection(&index.projection, keys, &index.keys, projected)?;
                    if let Projection::Include(fields) = &index.projection {
                        projected += fields.len();
                    }
                    indexes.push(
                        json!({"IndexName":index.name,"KeySchema":schema,"Projection":projection}),
                    );
                }
                body["AttributeDefinitions"] = Value::Array(
                    definitions
                        .iter()
                        .map(|key| json!({"AttributeName":key.name,"AttributeType":key.data_type}))
                        .collect(),
                );
                body["LocalSecondaryIndexes"] = Value::Array(indexes);
                summary.push("Local indexes cannot be added or removed later. Table and index data share a 10 GB limit per partition key value.".into());
            }
            summary.push(
                "Create a new table with the reviewed primary key. AWS capacity charges can apply."
                    .into(),
            );
            ("CreateTable", false)
        }
        _ => {
            let table = snapshot
                .filter(|table| table.name == change.table())
                .ok_or_else(|| {
                    Error::message("Load current table metadata before reviewing this change")
                })?;
            if table.status != "ACTIVE" {
                return Err(Error::message(
                    "Wait for the table to become ACTIVE, then explicitly refresh metadata",
                ));
            }
            match change {
                Change::Ttl {
                    original,
                    enabled,
                    attribute,
                    ..
                } => {
                    if attribute.is_empty()
                        || attribute.len() > 255
                        || attribute.chars().any(char::is_control)
                    {
                        return Err(Error::message(
                            "TTL attribute requires 1–255 bytes without control characters",
                        ));
                    }
                    match original.status.as_str() {
                        "DISABLED" if *enabled => (),
                        "ENABLED"
                            if !*enabled
                                && original.attribute.as_deref() == Some(attribute.as_str()) => {}
                        "ENABLING" | "DISABLING" => {
                            return Err(Error::message(
                                "TTL transition is still in progress. Refresh explicitly later; transitions can take up to one hour",
                            ));
                        }
                        _ => {
                            return Err(Error::message(
                                "TTL change does not match the loaded state. Disable the existing attribute before enabling a different one",
                            ));
                        }
                    }
                    body["TimeToLiveSpecification"] =
                        json!({"Enabled":enabled,"AttributeName":attribute});
                    summary.push(if *enabled {format!("Enable automatic deletion using Number attribute {attribute} containing Unix epoch seconds. Existing expired items can be permanently deleted; deletion is asynchronous.")} else {format!("Disable expiration using {attribute}. Already queued deletions may continue while disabling.")});
                    summary.push("TTL transitions can take up to one hour. Refresh status explicitly; do not repeat a request during a transition.".into());
                    ("UpdateTimeToLive", *enabled)
                }
                Change::Settings {
                    capacity: billing,
                    protection,
                    index_capacity,
                    ..
                } => {
                    let mode = match billing {
                        Capacity::OnDemand => "PAY_PER_REQUEST",
                        Capacity::Provisioned { .. } => "PROVISIONED",
                    };
                    let switching = table.billing_mode != mode;
                    if switching {
                        body["BillingMode"] = json!(mode);
                    }
                    if *protection != table.deletion_protection {
                        body["DeletionProtectionEnabled"] = json!(protection);
                    }
                    if let Capacity::Provisioned { read, write } = billing {
                        let units = throughput(*read, *write)?;
                        if switching
                            || table.read_capacity != Some(*read)
                            || table.write_capacity != Some(*write)
                        {
                            body["ProvisionedThroughput"] = units;
                        }
                        let mut updates = vec![];
                        for index in table.indexes.iter().filter(|index| index.global) {
                            let (_,read,write)=index_capacity.iter().find(|(name,_,_)|name==&index.name).ok_or_else(||Error::message("Enter provisioned capacity for every global secondary index"))?;
                            let units = throughput(*read, *write)?;
                            if switching
                                || index.read_capacity != Some(*read)
                                || index.write_capacity != Some(*write)
                            {
                                updates.push(json!({"Update":{"IndexName":index.name,"ProvisionedThroughput":units}}));
                            }
                        }
                        if !updates.is_empty() {
                            body["GlobalSecondaryIndexUpdates"] = Value::Array(updates);
                        }
                    }
                    if body.as_object().is_some_and(|fields| fields.len() == 1) {
                        return Err(Error::message(
                            "No settings changed from the loaded metadata",
                        ));
                    }
                    summary.push("Update billing/capacity and deletion protection. This operation can change AWS charges.".into());
                    ("UpdateTable", false)
                }
                Change::AddIndex { index, .. } => {
                    name(&index.name)?;
                    if table.indexes.iter().any(|known| known.name == index.name) {
                        return Err(Error::message("An index with this name already exists"));
                    }
                    let (schema, attributes) = key_schema(&index.keys)?;
                    for key in &index.keys {
                        if table
                            .keys
                            .iter()
                            .chain(table.indexes.iter().flat_map(|index| &index.keys))
                            .any(|known| known.name == key.name && known.data_type != key.data_type)
                        {
                            return Err(Error::message(
                                "An existing key attribute has a different type",
                            ));
                        }
                    }
                    let projected = table
                        .indexes
                        .iter()
                        .map(|index| index.non_key_attributes.len())
                        .sum();
                    let projection =
                        projection(&index.projection, &table.keys, &index.keys, projected)?;
                    let mut create =
                        json!({"IndexName":index.name,"KeySchema":schema,"Projection":projection});
                    if table.billing_mode == "PROVISIONED" {
                        let Some(Capacity::Provisioned { read, write }) = &index.capacity else {
                            return Err(Error::message(
                                "Enter this index's provisioned read/write capacity",
                            ));
                        };
                        create["ProvisionedThroughput"] = throughput(*read, *write)?;
                    } else if table.billing_mode != "PAY_PER_REQUEST" {
                        return Err(Error::message("Refresh to load the table billing mode"));
                    }
                    body["AttributeDefinitions"] = attributes;
                    body["GlobalSecondaryIndexUpdates"] = json!([{"Create":create}]);
                    summary.push(format!("Create global index {}. Backfill is asynchronous; the index is not queryable until ACTIVE.",index.name));
                    ("UpdateTable", false)
                }
                Change::DeleteIndex { index, .. } => {
                    let index = table
                        .indexes
                        .iter()
                        .find(|known| &known.name == index)
                        .ok_or_else(|| {
                            Error::message("This index is no longer present; refresh metadata")
                        })?;
                    if !index.global {
                        return Err(Error::message(
                            "Local secondary indexes cannot be deleted independently of their table",
                        ));
                    }
                    if index.status != "ACTIVE" {
                        return Err(Error::message(
                            "Wait for this index to become ACTIVE before deleting it",
                        ));
                    }
                    body["GlobalSecondaryIndexUpdates"] =
                        json!([{"Delete":{"IndexName":index.name}}]);
                    summary.push(format!(
                        "Delete global index {}. Base-table items are preserved.",
                        index.name
                    ));
                    ("UpdateTable", true)
                }
                Change::DeleteTable { .. } => {
                    if table.deletion_protection {
                        return Err(Error::message(
                            "Deletion protection is enabled. Disable it in a separate reviewed settings update first",
                        ));
                    }
                    summary.push("Permanently delete this table, every item and every index. This cannot be undone in Rustable.".into());
                    ("DeleteTable", true)
                }
                Change::Create { .. } => unreachable!(),
            }
        }
    };
    if serde_json::to_vec(&body)
        .map_err(|_| Error::message("Unable to encode table operation"))?
        .len()
        > 64 * 1024
    {
        return Err(Error::message(
            "Table operation exceeds the 64 KiB review limit",
        ));
    }
    Ok(Plan {
        table: change.table().into(),
        operation,
        body,
        summary,
        destructive,
        confirmation: match change {
            Change::DeleteIndex { index, .. } => index.clone(),
            _ => change.table().into(),
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn table() -> Table {
        Table {
            name: "orders".into(),
            status: "ACTIVE".into(),
            billing_mode: "PAY_PER_REQUEST".into(),
            keys: vec![Key {
                name: "pk".into(),
                data_type: "S".into(),
                partition: true,
            }],
            ..Default::default()
        }
    }
    #[test]
    fn reviewed_table_operations_preserve_identity_and_protection() {
        let mut table = table();
        let create = prepare(
            &Change::Create {
                table: table.name.clone(),
                keys: table.keys.clone(),
                capacity: Capacity::OnDemand,
                protection: true,
                local_indexes: vec![],
            },
            None,
        )
        .unwrap();
        assert_eq!(create.operation, "CreateTable");
        assert_eq!(create.body["DeletionProtectionEnabled"], true);
        assert!(create.body.get("ProvisionedThroughput").is_none());
        table.deletion_protection = true;
        assert!(
            prepare(
                &Change::DeleteTable {
                    table: "orders".into()
                },
                Some(&table)
            )
            .unwrap_err()
            .message
            .contains("separate")
        );
        let settings = prepare(
            &Change::Settings {
                table: "orders".into(),
                capacity: Capacity::OnDemand,
                protection: false,
                index_capacity: vec![],
            },
            Some(&table),
        )
        .unwrap();
        assert_eq!(
            settings.body,
            json!({"TableName":"orders","DeletionProtectionEnabled":false})
        );
        table.deletion_protection = false;
        let delete = prepare(
            &Change::DeleteTable {
                table: "orders".into(),
            },
            Some(&table),
        )
        .unwrap();
        assert!(delete.destructive);
        assert_eq!(delete.confirmation, "orders");
        table.status = "UPDATING".into();
        assert!(
            prepare(
                &Change::DeleteTable {
                    table: "orders".into()
                },
                Some(&table)
            )
            .is_err()
        );
    }
    #[test]
    fn global_indexes_require_matching_types_and_explicit_provisioned_capacity() {
        let mut table = table();
        let mut index = IndexDefinition {
            name: "status-index".into(),
            keys: vec![Key {
                name: "pk".into(),
                data_type: "N".into(),
                partition: true,
            }],
            projection: Projection::KeysOnly,
            capacity: None,
        };
        assert!(
            prepare(
                &Change::AddIndex {
                    table: table.name.clone(),
                    index: index.clone()
                },
                Some(&table)
            )
            .is_err()
        );
        index.keys[0].name = "status".into();
        index.keys[0].data_type = "S".into();
        let plan = prepare(
            &Change::AddIndex {
                table: table.name.clone(),
                index: index.clone(),
            },
            Some(&table),
        )
        .unwrap();
        assert_eq!(
            plan.body["GlobalSecondaryIndexUpdates"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert!(
            plan.body["GlobalSecondaryIndexUpdates"][0]["Create"]
                .get("ProvisionedThroughput")
                .is_none()
        );
        table.billing_mode = "PROVISIONED".into();
        assert!(
            prepare(
                &Change::AddIndex {
                    table: table.name.clone(),
                    index: index.clone()
                },
                Some(&table)
            )
            .is_err()
        );
        index.capacity = Some(Capacity::Provisioned { read: 5, write: 5 });
        assert!(
            prepare(
                &Change::AddIndex {
                    table: table.name.clone(),
                    index
                },
                Some(&table)
            )
            .is_ok()
        );
    }
    #[test]
    fn primary_schema_and_projection_inputs_are_bounded_and_unambiguous() {
        assert!(
            key_schema(&[
                Key {
                    name: "pk".into(),
                    data_type: "S".into(),
                    partition: true
                },
                Key {
                    name: "pk".into(),
                    data_type: "N".into(),
                    partition: false
                }
            ])
            .is_err()
        );
        assert!(name("bad name").is_err());
        assert!(throughput(0, 5).is_err());
        let table = table();
        let index = IndexDefinition {
            name: "status-index".into(),
            keys: vec![Key {
                name: "status".into(),
                data_type: "S".into(),
                partition: true,
            }],
            projection: Projection::Include(vec!["pk".into()]),
            capacity: None,
        };
        assert!(
            prepare(
                &Change::AddIndex {
                    table: table.name.clone(),
                    index
                },
                Some(&table)
            )
            .is_err()
        );
        assert!(
            prepare(
                &Change::Settings {
                    table: table.name.clone(),
                    capacity: Capacity::OnDemand,
                    protection: false,
                    index_capacity: vec![]
                },
                Some(&table)
            )
            .is_err()
        );
    }
    #[test]
    fn ttl_transitions_require_explicit_current_attribute_and_stable_status() {
        let table = table();
        let mut change = Change::Ttl {
            table: table.name.clone(),
            original: Ttl {
                status: "DISABLED".into(),
                attribute: None,
            },
            enabled: true,
            attribute: "expires_at".into(),
        };
        let plan = prepare(&change, Some(&table)).unwrap();
        assert_eq!(plan.operation, "UpdateTimeToLive");
        assert!(plan.destructive);
        assert_eq!(plan.confirmation, table.name);
        assert_eq!(plan.body["TimeToLiveSpecification"]["Enabled"], true);
        if let Change::Ttl { original, .. } = &mut change {
            original.status = "ENABLING".into();
        }
        assert!(prepare(&change, Some(&table)).is_err());
        if let Change::Ttl {
            original, enabled, ..
        } = &mut change
        {
            *original = Ttl {
                status: "ENABLED".into(),
                attribute: Some("different".into()),
            };
            *enabled = false;
        }
        assert!(prepare(&change, Some(&table)).is_err());
        if let Change::Ttl { attribute, .. } = &mut change {
            *attribute = "different".into();
        }
        assert!(!prepare(&change, Some(&table)).unwrap().destructive);
    }
    #[test]
    fn local_indexes_share_partition_types_and_bound_projection_count() {
        let partition = Key {
            name: "pk".into(),
            data_type: "S".into(),
            partition: true,
        };
        let sort = Key {
            name: "sk".into(),
            data_type: "N".into(),
            partition: false,
        };
        let alternate = Key {
            name: "created".into(),
            data_type: "N".into(),
            partition: false,
        };
        let index = IndexDefinition {
            name: "created-index".into(),
            keys: vec![partition.clone(), alternate],
            projection: Projection::Include(vec!["note".into()]),
            capacity: None,
        };
        let mut change = Change::Create {
            table: "events".into(),
            keys: vec![partition, sort],
            capacity: Capacity::OnDemand,
            protection: true,
            local_indexes: vec![index.clone()],
        };
        let plan = prepare(&change, None).unwrap();
        assert_eq!(
            plan.body["LocalSecondaryIndexes"][0]["KeySchema"][0]["AttributeName"],
            "pk"
        );
        assert_eq!(
            plan.body["AttributeDefinitions"].as_array().unwrap().len(),
            3
        );
        if let Change::Create { local_indexes, .. } = &mut change {
            local_indexes[0].keys[0].name = "wrong".into();
        }
        assert!(prepare(&change, None).is_err());
        if let Change::Create { local_indexes, .. } = &mut change {
            *local_indexes = vec![index.clone()];
            local_indexes[0].projection =
                Projection::Include((0..21).map(|n| format!("field_{n}")).collect());
        }
        assert!(prepare(&change, None).is_err());
        if let Change::Create { local_indexes, .. } = &mut change {
            *local_indexes = vec![index; 6];
        }
        assert!(prepare(&change, None).is_err());
    }
    #[test]
    #[ignore = "requires isolated DynamoDB Local and RUSTABLE_DYNAMO_QA=1"]
    fn disposable_create_update_index_capacity_protection_and_delete() {
        assert_eq!(std::env::var("RUSTABLE_DYNAMO_QA").as_deref(), Ok("1"));
        let session = crate::dynamodb_backend::Session::connect(
            crate::aws_connection::Settings {
                endpoint: "http://127.0.0.1:48000".into(),
                ..Default::default()
            },
            crate::aws_connection::Credentials {
                access_key_id: "RUSTABLELOCALONLY".into(),
                secret_access_key: "disposable-local-secret".into(),
                session_token: String::new(),
            },
        )
        .unwrap();
        let name = format!(
            "rustable_management_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let active = || {
            for _ in 0..100 {
                if let Ok(table) = session.describe(&name, &cancel)
                    && table.status == "ACTIVE"
                    && table.indexes.iter().all(|index| index.status == "ACTIVE")
                {
                    return table;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            panic!("disposable table did not become ACTIVE within5seconds");
        };
        let execute = |change: &Change, snapshot: Option<&Table>| {
            let plan = prepare(change, snapshot).unwrap();
            match session.manage(&plan, &cancel) {
                Outcome::Applied(_) => (),
                Outcome::Rejected(error) | Outcome::Unknown(error) => panic!("{}", error.message),
            }
        };
        execute(
            &Change::Create {
                table: name.clone(),
                keys: vec![
                    Key {
                        name: "pk".into(),
                        data_type: "S".into(),
                        partition: true,
                    },
                    Key {
                        name: "sk".into(),
                        data_type: "S".into(),
                        partition: false,
                    },
                ],
                capacity: Capacity::OnDemand,
                protection: true,
                local_indexes: vec![IndexDefinition {
                    name: "created-local".into(),
                    keys: vec![
                        Key {
                            name: "pk".into(),
                            data_type: "S".into(),
                            partition: true,
                        },
                        Key {
                            name: "created".into(),
                            data_type: "N".into(),
                            partition: false,
                        },
                    ],
                    projection: Projection::KeysOnly,
                    capacity: None,
                }],
            },
            None,
        );
        let table = active();
        assert!(table.deletion_protection);
        assert_eq!(
            table.indexes.iter().filter(|index| !index.global).count(),
            1
        );
        let ttl = session.ttl(&name, &cancel).unwrap();
        assert_eq!(ttl.status, "DISABLED");
        execute(
            &Change::Ttl {
                table: name.clone(),
                original: ttl,
                enabled: true,
                attribute: "expires_at".into(),
            },
            Some(&table),
        );
        let ttl = session.ttl(&name, &cancel).unwrap();
        assert!(matches!(ttl.status.as_str(), "ENABLED" | "ENABLING"));
        assert_eq!(ttl.attribute.as_deref(), Some("expires_at"));

        execute(
            &Change::AddIndex {
                table: name.clone(),
                index: IndexDefinition {
                    name: "status-index".into(),
                    keys: vec![Key {
                        name: "status".into(),
                        data_type: "S".into(),
                        partition: true,
                    }],
                    projection: Projection::Include(vec!["note".into()]),
                    capacity: None,
                },
            },
            Some(&table),
        );
        let table = active();
        assert_eq!(table.indexes.len(), 2);
        assert_eq!(
            table
                .indexes
                .iter()
                .find(|index| index.global)
                .unwrap()
                .projection,
            "INCLUDE"
        );
        execute(
            &Change::Settings {
                table: name.clone(),
                capacity: Capacity::Provisioned { read: 5, write: 5 },
                protection: true,
                index_capacity: vec![("status-index".into(), 5, 5)],
            },
            Some(&table),
        );
        let table = active();
        assert_eq!(table.billing_mode, "PROVISIONED");
        assert_eq!(table.read_capacity, Some(5));
        execute(
            &Change::DeleteIndex {
                table: name.clone(),
                index: "status-index".into(),
            },
            Some(&table),
        );
        let table = active();
        assert_eq!(table.indexes.len(), 1);
        assert!(!table.indexes[0].global);
        assert!(
            prepare(
                &Change::DeleteTable {
                    table: name.clone()
                },
                Some(&table)
            )
            .is_err()
        );
        execute(
            &Change::Settings {
                table: name.clone(),
                capacity: Capacity::OnDemand,
                protection: false,
                index_capacity: vec![],
            },
            Some(&table),
        );
        let table = active();
        assert!(!table.deletion_protection);
        execute(
            &Change::DeleteTable {
                table: name.clone(),
            },
            Some(&table),
        );
        assert_eq!(
            session
                .describe(&name, &cancel)
                .unwrap_err()
                .code
                .as_deref(),
            Some("ResourceNotFoundException")
        );
    }
}
