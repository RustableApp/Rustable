//! Key-aware DynamoDB browsing and explicitly reviewed conditional item writes. Every page is one signed API exchange.
//! A continuation means more items may be evaluated, not necessarily more matches.
use crate::{
    aws_connection::{Credentials, Service, Settings},
    aws_http::{Client, Error, Result},
};
use serde_json::{Value, json};
use std::{
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};

#[path = "dynamodb_management.rs"]
pub(crate) mod management;
#[path = "dynamodb_mutation.rs"]
pub(crate) mod mutation;
#[path = "dynamodb_transfer.rs"]
pub(crate) mod transfer;

#[derive(Clone, Debug, Default)]
pub struct Tables {
    pub names: Vec<String>,
    pub next: Option<String>,
}
#[derive(Clone, Debug)]
pub struct Key {
    pub name: String,
    pub data_type: String,
    pub partition: bool,
}
#[derive(Clone, Debug, Default)]
pub struct Index {
    pub name: String,
    pub keys: Vec<Key>,
    pub global: bool,
    pub status: String,
    pub projection: String,
    pub non_key_attributes: Vec<String>,
    pub read_capacity: Option<u64>,
    pub write_capacity: Option<u64>,
}
#[derive(Clone, Debug, Default)]
pub struct Table {
    pub name: String,
    pub id: String,
    pub creation_time: Option<String>,
    pub custom_identity_allowed: bool,
    pub keys: Vec<Key>,
    pub indexes: Vec<Index>,
    pub status: String,
    pub approximate_items: Option<u64>,
    pub billing_mode: String,
    pub read_capacity: Option<u64>,
    pub write_capacity: Option<u64>,
    pub deletion_protection: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Query,
    Scan,
}
#[derive(Clone, Debug)]
pub struct Request {
    pub table: String,
    pub index: Option<String>,
    pub mode: Mode,
    /// Query/Scan parameters (expressions and typed AttributeValue maps), never an
    /// arbitrary API action. Table, index, page size, cursor owned by the workspace.
    pub parameters: String,
    pub limit: usize,
    pub cursor: Option<Value>,
}
#[derive(Clone, Debug)]
pub struct Item {
    pub value: Value,
    pub json: String,
    pub preview: String,
}
#[derive(Clone, Debug, Default)]
pub struct Page {
    pub items: Vec<Item>,
    pub next: Option<Value>,
    pub evaluated: u64,
    pub capacity_units: Option<f64>,
    pub elapsed: Duration,
}
pub struct Session {
    client: Client,
    custom_endpoint: bool,
}
impl Session {
    pub fn connect(settings: Settings, credentials: Credentials) -> Result<Self> {
        if settings.service != Service::DynamoDb {
            return Err(Error::message("Choose a DynamoDB connection"));
        }
        let custom_endpoint = !settings.endpoint.is_empty()
            && reqwest::Url::parse(&settings.endpoint)
                .ok()
                .and_then(|url| url.host_str().map(str::to_owned))
                .is_some_and(|host| {
                    let host = host.trim_end_matches('.');
                    ![
                        "amazonaws.com",
                        "amazonaws.com.cn",
                        "api.aws",
                        "amazonwebservices.com.cn",
                        "c2s.ic.gov",
                        "sc2s.sgov.gov",
                    ]
                    .iter()
                    .any(|suffix| host.ends_with(suffix))
                });
        Ok(Self {
            client: Client::new(settings, credentials)?,
            custom_endpoint,
        })
    }
    pub fn item(&self, table: &str, key: &Value, cancel: &AtomicBool) -> Result<Option<Value>> {
        validate_name(table)?;
        let response = self.client.call(
            "GetItem",
            &json!({"TableName":table,"Key":key,"ConsistentRead":true}),
            cancel,
        )?;
        match response.get("Item") {
            None => Ok(None),
            Some(value) if value.is_object() => {
                mutation::validate_item(value)?;
                Ok(Some(value.clone()))
            }
            _ => Err(Error::message("DynamoDB returned an invalid item")),
        }
    }
    pub fn write(&self, plan: &mutation::Plan, cancel: &AtomicBool) -> mutation::Outcome {
        use mutation::Outcome;
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            return Outcome::Rejected(Error::message("Write cancelled before dispatch"));
        }
        match self.client.call(plan.operation, &plan.body, cancel) {
            Ok(_) => Outcome::Applied,
            Err(error) if rejected(&error) => Outcome::Rejected(error),
            Err(error) => Outcome::Unknown(error),
        }
    }
    pub fn manage(&self, plan: &management::Plan, cancel: &AtomicBool) -> management::Outcome {
        use management::Outcome;
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            return Outcome::Rejected(Error::message("Table operation cancelled before dispatch"));
        }
        match self.client.call(plan.operation, &plan.body, cancel) {
            Ok(response) => Outcome::Applied(
                response
                    .get("TableDescription")
                    .and_then(|detail| parse_table(&plan.table, detail).ok()),
            ),
            Err(error) if rejected(&error) => Outcome::Rejected(error),
            Err(error) => Outcome::Unknown(error),
        }
    }
    pub fn tables(&self, after: Option<&str>, cancel: &AtomicBool) -> Result<Tables> {
        let mut body = json!({"Limit":100});
        if let Some(after) = after {
            validate_name(after)?;
            body["ExclusiveStartTableName"] = json!(after);
        }
        let response = self.client.call("ListTables", &body, cancel)?;
        let names = response["TableNames"]
            .as_array()
            .ok_or_else(|| Error::message("DynamoDB response is missing TableNames"))?
            .iter()
            .take(100)
            .map(|name| {
                let name = name
                    .as_str()
                    .ok_or_else(|| Error::message("Invalid DynamoDB table name"))?;
                validate_name(name)?;
                Ok(name.to_owned())
            })
            .collect::<Result<Vec<_>>>()?;
        let next = match response.get("LastEvaluatedTableName") {
            None | Some(Value::Null) => None,
            Some(value) => {
                let name = value
                    .as_str()
                    .ok_or_else(|| Error::message("Invalid DynamoDB catalog continuation"))?;
                if name.is_empty() {
                    None
                } else {
                    validate_name(name)?;
                    Some(name.to_owned())
                }
            }
        };
        Ok(Tables { names, next })
    }
    pub fn ttl(&self, table: &str, cancel: &AtomicBool) -> Result<management::Ttl> {
        validate_name(table)?;
        let response =
            self.client
                .call("DescribeTimeToLive", &json!({"TableName":table}), cancel)?;
        let description = response
            .get("TimeToLiveDescription")
            .ok_or_else(|| Error::message("DynamoDB response is missing TTL state"))?;
        let status = description
            .get("TimeToLiveStatus")
            .and_then(Value::as_str)
            .filter(|status| matches!(*status, "ENABLED" | "DISABLED" | "ENABLING" | "DISABLING"))
            .ok_or_else(|| Error::message("DynamoDB returned an invalid TTL status"))?;
        let attribute = description
            .get("AttributeName")
            .and_then(Value::as_str)
            .filter(|name| {
                !name.is_empty() && name.len() <= 255 && !name.chars().any(char::is_control)
            });
        if status != "DISABLED" && attribute.is_none() {
            return Err(Error::message(
                "DynamoDB returned TTL state without a valid attribute",
            ));
        }
        Ok(management::Ttl {
            status: status.into(),
            attribute: attribute.map(str::to_owned),
        })
    }
    pub fn describe(&self, table: &str, cancel: &AtomicBool) -> Result<Table> {
        validate_name(table)?;
        let response = self
            .client
            .call("DescribeTable", &json!({"TableName":table}), cancel)?;
        let detail = response
            .get("Table")
            .filter(|v| v.is_object())
            .ok_or_else(|| Error::message("DynamoDB response is missing Table"))?;
        let mut parsed = parse_table(table, detail)?;
        parsed.custom_identity_allowed = self.custom_endpoint
            && parsed.id.is_empty()
            && parsed.creation_time.is_some()
            && detail.get("TableId").is_none_or(Value::is_null);
        Ok(parsed)
    }

    pub fn read(&self, request: &Request, cancel: &AtomicBool) -> Result<Page> {
        let start = Instant::now();
        let body = payload(request)?;
        let response = self.client.call(
            match request.mode {
                Mode::Query => "Query",
                Mode::Scan => "Scan",
            },
            &body,
            cancel,
        )?;
        let values = response["Items"]
            .as_array()
            .ok_or_else(|| Error::message("DynamoDB response is missing Items"))?;
        if values.len() > request.limit {
            return Err(Error::message(
                "DynamoDB response exceeded the requested item limit",
            ));
        }
        let items = values
            .iter()
            .map(|value| {
                // Preserve DynamoDB typed values (especially exact decimals and binary).
                let compact = value.to_string();
                let mut preview: String = compact.chars().take(180).collect();
                if compact.chars().nth(180).is_some() {
                    preview.push('…');
                }
                Item {
                    value: value.clone(),
                    json: crate::document_backend::display_json(value, compact),
                    preview,
                }
            })
            .collect();
        let next = continuation(response.get("LastEvaluatedKey"))?;
        Ok(Page {
            items,
            next,
            evaluated: response["ScannedCount"].as_u64().unwrap_or(0),
            capacity_units: response["ConsumedCapacity"]["CapacityUnits"].as_f64(),
            elapsed: start.elapsed(),
        })
    }
}
fn continuation(value: Option<&Value>) -> Result<Option<Value>> {
    let Some(value) = value.filter(|value| !value.is_null()) else {
        return Ok(None);
    };
    let object = value
        .as_object()
        .ok_or_else(|| Error::message("Invalid DynamoDB continuation key"))?;
    if object.is_empty() {
        return Ok(None);
    }
    // Serialization counts bytes without creating an unbounded temporary string.
    struct Budget(usize);
    impl std::io::Write for Budget {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 = self.0.saturating_add(bytes.len());
            if self.0 > 64 * 1024 {
                return Err(std::io::Error::other("cursor limit"));
            }
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    serde_json::to_writer(Budget(0), value)
        .map_err(|_| Error::message("DynamoDB continuation key exceeds 64 KiB"))?;
    Ok(Some(value.clone()))
}
fn validate_name(name: &str) -> Result<()> {
    if !(3..=255).contains(&name.len())
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
    {
        return Err(Error::message("Enter a valid DynamoDB table or index name"));
    }
    Ok(())
}
fn payload(request: &Request) -> Result<Value> {
    validate_name(&request.table)?;
    if let Some(index) = &request.index {
        validate_name(index)?;
    }
    if !(1..=500).contains(&request.limit) {
        return Err(Error::message(
            "Read page size must be between 1 and 500 evaluated items",
        ));
    }
    if request.parameters.len() > 256 * 1024 {
        return Err(Error::message("DynamoDB request exceeds 256 KiB"));
    }
    let mut body: Value = serde_json::from_str(&request.parameters).map_err(|e| {
        Error::message(format!(
            "Invalid JSON at line {}, column {}",
            e.line(),
            e.column()
        ))
    })?;
    let object = body
        .as_object_mut()
        .ok_or_else(|| Error::message("Enter a JSON object containing DynamoDB expressions"))?;
    const ALLOWED: &[&str] = &[
        "KeyConditionExpression",
        "FilterExpression",
        "ExpressionAttributeNames",
        "ExpressionAttributeValues",
        "ProjectionExpression",
        "ConsistentRead",
        "ScanIndexForward",
    ];
    for key in object.keys() {
        if !ALLOWED.contains(&key.as_str()) {
            return Err(Error::message(format!(
                "Unsupported read parameter: {key}. Table, index, limit, and continuation are controlled by the workspace"
            )));
        }
        if request.mode == Mode::Scan
            && matches!(key.as_str(), "KeyConditionExpression" | "ScanIndexForward")
        {
            return Err(Error::message(
                "Key conditions and sort direction apply to Query, not Scan",
            ));
        }
    }
    if request.mode == Mode::Query
        && !object
            .get("KeyConditionExpression")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty())
    {
        return Err(Error::message(
            "Query requires KeyConditionExpression with partition-key equality; choose Scan explicitly to browse without a key",
        ));
    }
    object.insert("TableName".into(), json!(request.table));
    if let Some(index) = &request.index {
        object.insert("IndexName".into(), json!(index));
    }
    object.insert("Limit".into(), json!(request.limit));
    object.insert("ReturnConsumedCapacity".into(), json!("TOTAL"));
    if let Some(cursor) = &request.cursor
        && let Some(cursor) = continuation(Some(cursor))?
    {
        object.insert("ExclusiveStartKey".into(), cursor);
    }
    Ok(body)
}
fn rejected(error: &Error) -> bool {
    error.code.as_deref().is_some_and(|code| {
        matches!(
            code,
            "ConditionalCheckFailedException"
                | "TransactionCanceledException"
                | "IdempotentParameterMismatchException"
                | "CredentialsProviderError"
                | "ValidationException"
                | "AccessDeniedException"
                | "AccessDenied"
                | "ResourceNotFoundException"
                | "ResourceInUseException"
                | "LimitExceededException"
                | "ExpiredTokenException"
                | "ExpiredToken"
                | "UnrecognizedClientException"
                | "InvalidSignatureException"
                | "SignatureDoesNotMatch"
                | "ProvisionedThroughputExceededException"
                | "ThrottlingException"
        )
    })
}

fn parse_table(table: &str, detail: &Value) -> Result<Table> {
    let mut indexes = Vec::new();
    for (field, global) in [
        ("GlobalSecondaryIndexes", true),
        ("LocalSecondaryIndexes", false),
    ] {
        if let Some(values) = detail[field].as_array() {
            for index in values.iter().take(100) {
                indexes.push(Index {
                    name: index["IndexName"].as_str().unwrap_or("").into(),
                    keys: keys(index, detail),
                    global,
                    status: if global {
                        index["IndexStatus"].as_str().unwrap_or("Unknown").into()
                    } else {
                        "ACTIVE".into()
                    },
                    projection: index["Projection"]["ProjectionType"]
                        .as_str()
                        .unwrap_or("Unknown")
                        .into(),
                    non_key_attributes: index["Projection"]["NonKeyAttributes"]
                        .as_array()
                        .map(|values| {
                            values
                                .iter()
                                .take(100)
                                .filter_map(Value::as_str)
                                .map(str::to_owned)
                                .collect()
                        })
                        .unwrap_or_default(),
                    read_capacity: index["ProvisionedThroughput"]["ReadCapacityUnits"].as_u64(),
                    write_capacity: index["ProvisionedThroughput"]["WriteCapacityUnits"].as_u64(),
                });
            }
        }
    }
    Ok(Table {
        name: table.into(),
        id: detail["TableId"]
            .as_str()
            .filter(|id| id.len() <= 1024 && !id.chars().any(char::is_control))
            .unwrap_or_default()
            .into(),
        creation_time: detail
            .get("CreationDateTime")
            .filter(|value| {
                value
                    .as_f64()
                    .is_some_and(|time| time.is_finite() && time >= 0.0)
            })
            .map(|value| transfer::canonical_number(&value.to_string())),
        custom_identity_allowed: false,
        keys: keys(detail, detail),
        indexes,
        status: detail["TableStatus"].as_str().unwrap_or("Unknown").into(),
        approximate_items: detail["ItemCount"].as_u64(),
        billing_mode: detail["BillingModeSummary"]["BillingMode"]
            .as_str()
            .unwrap_or("PROVISIONED")
            .into(),
        read_capacity: detail["ProvisionedThroughput"]["ReadCapacityUnits"].as_u64(),
        write_capacity: detail["ProvisionedThroughput"]["WriteCapacityUnits"].as_u64(),
        deletion_protection: detail["DeletionProtectionEnabled"]
            .as_bool()
            .unwrap_or(false),
    })
}

fn keys(value: &Value, table: &Value) -> Vec<Key> {
    value["KeySchema"]
        .as_array()
        .into_iter()
        .flatten()
        .take(2)
        .filter_map(|key| {
            let name = key["AttributeName"].as_str()?;
            let data_type = table["AttributeDefinitions"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|attribute| attribute["AttributeName"] == name)
                .and_then(|attribute| attribute["AttributeType"].as_str())
                .unwrap_or("?")
                .into();
            Some(Key {
                name: name.into(),
                data_type,
                partition: key["KeyType"] == "HASH",
            })
        })
        .collect()
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scans_are_explicit_and_query_cursor_is_owned() {
        let mut request = Request {
            table: "events".into(),
            index: None,
            mode: Mode::Query,
            parameters: "{}".into(),
            limit: 100,
            cursor: None,
        };
        assert!(payload(&request).is_err());
        request.mode = Mode::Scan;
        assert_eq!(payload(&request).unwrap()["Limit"], 100);
        request.parameters = "{\"TableName\":\"other\"}".into();
        assert!(payload(&request).is_err());
        request.parameters = "{\"KeyConditionExpression\":\"#pk = :pk\",\"ExpressionAttributeValues\":{\":pk\":{\"S\":\"account\"}}}".into();
        request.mode = Mode::Query;
        request.cursor = Some(json!({"pk":{"S":"account"}}));
        assert_eq!(
            payload(&request).unwrap()["ExclusiveStartKey"],
            request.cursor.unwrap()
        );
    }
}

#[cfg(test)]
mod live_tests {
    #[test]
    #[ignore = "requires isolated DynamoDB Local and RUSTABLE_DYNAMO_QA=1"]
    fn disposable_reviewed_create_patch_conflict_delete() {
        assert_eq!(std::env::var("RUSTABLE_DYNAMO_QA").as_deref(), Ok("1"));
        let session = Session::connect(
            Settings {
                endpoint: "http://127.0.0.1:48000".into(),
                ..Default::default()
            },
            Credentials {
                access_key_id: "RUSTABLELOCALONLY".into(),
                secret_access_key: "disposable-local-secret".into(),
                session_token: String::new(),
            },
        )
        .unwrap();
        let cancel = AtomicBool::new(false);
        let table = format!("rustable_writes_{}", chrono::Utc::now().timestamp_millis());
        session.client.call("CreateTable",&json!({"TableName":table,"BillingMode":"PAY_PER_REQUEST","AttributeDefinitions":[{"AttributeName":"pk","AttributeType":"S"},{"AttributeName":"sk","AttributeType":"N"}],"KeySchema":[{"AttributeName":"pk","KeyType":"HASH"},{"AttributeName":"sk","KeyType":"RANGE"}]}),&cancel).unwrap();
        let keys = session.describe(&table, &cancel).unwrap().keys;
        let initial = json!({"pk":{"S":"tenant"},"sk":{"N":"12345678901234567890123456789012345678"},"version":{"N":"1"},"removed":{"NULL":true},"binary":{"B":"AAEC/w=="}});
        let create = mutation::prepare(
            mutation::Kind::Create,
            &table,
            &keys,
            None,
            Some(initial.clone()),
        )
        .unwrap();
        assert!(matches!(
            session.write(&create, &cancel),
            mutation::Outcome::Applied
        ));
        assert!(
            matches!(session.write(&create,&cancel),mutation::Outcome::Rejected(Error{code:Some(ref code),..}) if code=="ConditionalCheckFailedException")
        );
        let original = session.item(&table, &create.key, &cancel).unwrap().unwrap();
        let mut desired = original.clone();
        desired["version"] = json!({"N":"2"});
        desired["added.dot"] = json!({"M":{"flag":{"BOOL":true}}});
        desired.as_object_mut().unwrap().remove("removed");
        let edit = mutation::prepare(
            mutation::Kind::Edit,
            &table,
            &keys,
            Some(&original),
            Some(desired),
        )
        .unwrap();
        // An unrelated concurrent attribute must survive the patch.
        session.client.call("UpdateItem",&json!({"TableName":table,"Key":create.key,"UpdateExpression":"SET #a = :a","ExpressionAttributeNames":{"#a":"concurrent"},"ExpressionAttributeValues":{":a":{"S":"preserve me"}}}),&cancel).unwrap();
        assert!(matches!(
            session.write(&edit, &cancel),
            mutation::Outcome::Applied
        ));
        let current = session.item(&table, &create.key, &cancel).unwrap().unwrap();
        assert_eq!(current["concurrent"]["S"], "preserve me");
        assert!(current.get("removed").is_none());
        assert_eq!(current["sk"], initial["sk"]);
        assert_eq!(current["binary"], initial["binary"]);
        assert!(
            matches!(session.write(&edit,&cancel),mutation::Outcome::Rejected(Error{code:Some(ref code),..}) if code=="ConditionalCheckFailedException")
        );
        let stale_delete =
            mutation::prepare(mutation::Kind::Delete, &table, &keys, Some(&original), None)
                .unwrap();
        assert!(matches!(
            session.write(&stale_delete, &cancel),
            mutation::Outcome::Rejected(_)
        ));
        let delete =
            mutation::prepare(mutation::Kind::Delete, &table, &keys, Some(&current), None).unwrap();
        assert!(matches!(
            session.write(&delete, &cancel),
            mutation::Outcome::Applied
        ));
        assert!(
            session
                .item(&table, &create.key, &cancel)
                .unwrap()
                .is_none()
        );
        session
            .client
            .call("DeleteTable", &json!({"TableName":table}), &cancel)
            .unwrap();
    }
    use super::*;
    use std::sync::atomic::Ordering;

    #[test]
    #[ignore = "requires isolated DynamoDB Local on 127.0.0.1:48000 and RUSTABLE_DYNAMO_QA=1"]
    fn disposable_schema_query_scan_cursor_and_exact_numbers() {
        assert_eq!(std::env::var("RUSTABLE_DYNAMO_QA").as_deref(), Ok("1"));
        let session = Session::connect(
            Settings {
                endpoint: "http://127.0.0.1:48000".into(),
                ..Default::default()
            },
            Credentials {
                access_key_id: "RUSTABLELOCALONLY".into(),
                secret_access_key: "disposable-local-secret".into(),
                session_token: String::new(),
            },
        )
        .unwrap();
        let cancel = AtomicBool::new(false);
        let deadline = Instant::now() + Duration::from_secs(30);
        while session.tables(None, &cancel).is_err() {
            assert!(
                Instant::now() < deadline,
                "DynamoDB Local fixture did not become ready"
            );
            std::thread::sleep(Duration::from_millis(250));
        }
        let table = format!("rustable_qa_{}", chrono::Utc::now().timestamp_millis());
        session.client.call("CreateTable", &json!({
            "TableName":table,"BillingMode":"PAY_PER_REQUEST",
            "AttributeDefinitions":[{"AttributeName":"pk","AttributeType":"S"},{"AttributeName":"sk","AttributeType":"N"},{"AttributeName":"category","AttributeType":"S"}],
            "KeySchema":[{"AttributeName":"pk","KeyType":"HASH"},{"AttributeName":"sk","KeyType":"RANGE"}],
            "GlobalSecondaryIndexes":[{"IndexName":"category-index","KeySchema":[{"AttributeName":"category","KeyType":"HASH"},{"AttributeName":"sk","KeyType":"RANGE"}],"Projection":{"ProjectionType":"ALL"}}]
        }), &cancel).unwrap();
        const EXACT: &str = "12345678901234567890123456789012345678";
        let mut writes = Vec::new();
        for index in 0..4 {
            writes.push(json!({"PutRequest":{"Item":{
                "pk":{"S":if index<3 {"tenant' OR '1'='1"} else {"other"}},
                "sk":{"N":index.to_string()},"category":{"S":"shared"},
                "exact":{"N":EXACT},"binary":{"B":"AAEC/w=="},
                "nested":{"M":{"enabled":{"BOOL":true}}}
            }}}));
        }
        let written = session
            .client
            .call(
                "BatchWriteItem",
                &json!({"RequestItems":{(table.clone()):writes}}),
                &cancel,
            )
            .unwrap();
        assert!(written["UnprocessedItems"].as_object().unwrap().is_empty());
        assert!(
            session
                .tables(None, &cancel)
                .unwrap()
                .names
                .contains(&table)
        );
        let schema = session.describe(&table, &cancel).unwrap();
        assert_eq!(
            schema
                .keys
                .iter()
                .map(|key| (key.name.as_str(), key.data_type.as_str(), key.partition))
                .collect::<Vec<_>>(),
            vec![("pk", "S", true), ("sk", "N", false)]
        );
        assert_eq!(schema.indexes.len(), 1);
        assert_eq!(schema.indexes[0].name, "category-index");
        assert!(schema.indexes[0].global);
        assert_eq!(schema.indexes[0].keys[0].name, "category");
        let parameters = json!({"KeyConditionExpression":"#pk = :pk","ExpressionAttributeNames":{"#pk":"pk"},"ExpressionAttributeValues":{":pk":{"S":"tenant' OR '1'='1"}},"ConsistentRead":true});
        let request = Request {
            table: table.clone(),
            index: None,
            mode: Mode::Query,
            parameters: parameters.to_string(),
            limit: 2,
            cursor: None,
        };
        let first = session.read(&request, &cancel).unwrap();
        assert_eq!(first.items.len(), 2);
        assert!(first.next.is_some());
        assert_eq!(first.items[0].value["exact"]["N"], EXACT);
        assert_eq!(first.items[0].value["binary"]["B"], "AAEC/w==");
        let last = session
            .read(
                &Request {
                    cursor: first.next,
                    ..request.clone()
                },
                &cancel,
            )
            .unwrap();
        assert_eq!(last.items.len(), 1);
        assert!(last.next.is_none());
        assert_eq!(last.items[0].value["sk"]["N"], "2");
        let mut filtered = parameters.clone();
        filtered["FilterExpression"] = json!("#exact = :absent");
        filtered["ExpressionAttributeNames"]["#exact"] = json!("exact");
        filtered["ExpressionAttributeValues"][":absent"] = json!({"N":"0"});
        let empty = session
            .read(
                &Request {
                    parameters: filtered.to_string(),
                    limit: 1,
                    ..request.clone()
                },
                &cancel,
            )
            .unwrap();
        assert!(empty.items.is_empty() && empty.next.is_some());
        assert_eq!(empty.evaluated, 1);
        let indexed = session.read(&Request {index:Some("category-index".into()),parameters:json!({"KeyConditionExpression":"#category = :category","ExpressionAttributeNames":{"#category":"category"},"ExpressionAttributeValues":{":category":{"S":"shared"}}}).to_string(),limit:10,..request.clone()}, &cancel).unwrap();
        assert_eq!(indexed.items.len(), 4);
        let mut scan = Request {
            mode: Mode::Scan,
            parameters: "{}".into(),
            ..request.clone()
        };
        let mut seen = std::collections::BTreeSet::new();
        for _ in 0..4 {
            let page = session.read(&scan, &cancel).unwrap();
            for item in page.items {
                assert!(seen.insert(item.value["sk"]["N"].as_str().unwrap().to_owned()));
            }
            scan.cursor = page.next;
            if scan.cursor.is_none() {
                break;
            }
        }
        assert_eq!(seen.len(), 4);
        assert!(scan.cursor.is_none());
        assert!(
            session
                .describe("rustable_qa_missing_table", &cancel)
                .is_err()
        );
        cancel.store(true, Ordering::Relaxed);
        assert!(session.read(&request, &cancel).unwrap_err().cancelled);
        cancel.store(false, Ordering::Relaxed);
        session
            .client
            .call("DeleteTable", &json!({"TableName":table}), &cancel)
            .unwrap();
        eprintln!(
            "DynamoDB Local: catalog/schema, Query, explicit Scan, GSI, empty filtered continuation, exact 38-digit number and binary preservation passed; cloud IAM/signature validation not claimed"
        );
    }
}

#[cfg(test)]
mod continuation_bounds_tests {
    use super::*;
    #[test]
    fn invalid_server_cursor_fails_before_retention() {
        assert!(continuation(None).unwrap().is_none());
        assert!(continuation(Some(&json!({}))).unwrap().is_none());
        assert!(continuation(Some(&json!("wrong shape"))).is_err());
        assert!(continuation(Some(&json!({"key":{"S":"x".repeat(65536)}}))).is_err());
        let key = json!({"pk":{"S":"fixture"},"sk":{"N":"12345678901234567890"}});
        assert_eq!(continuation(Some(&key)).unwrap(), Some(key));
    }
}

#[cfg(test)]
mod write_transport_tests {
    use super::*;
    use std::{
        io::{Read, Write},
        net::TcpListener,
        sync::{Arc, atomic::Ordering},
    };
    #[test]
    fn lost_write_acknowledgement_is_unknown_and_never_replayed() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut bytes = vec![];
            let mut byte = [0];
            while !bytes.ends_with(b"\r\n\r\n") {
                socket.read_exact(&mut byte).unwrap();
                bytes.push(byte[0]);
            }
            let headers = String::from_utf8(bytes).unwrap();
            assert!(headers.contains("PutItem"));
            let size = headers
                .lines()
                .find_map(|line| {
                    line.to_ascii_lowercase()
                        .strip_prefix("content-length:")
                        .map(|v| v.trim().parse::<usize>().unwrap())
                })
                .unwrap();
            let mut body = vec![0; size];
            socket.read_exact(&mut body).unwrap();
            drop(socket);
            listener.set_nonblocking(true).unwrap();
            std::thread::sleep(Duration::from_millis(150));
            assert!(listener.accept().is_err(), "write must not be replayed");
        });
        let session = Session::connect(
            Settings {
                endpoint: format!("http://{address}"),
                ..Default::default()
            },
            Credentials {
                access_key_id: "LOCALONLY".into(),
                secret_access_key: "local-only-secret".into(),
                session_token: String::new(),
            },
        )
        .unwrap();
        let keys = vec![Key {
            name: "pk".into(),
            data_type: "S".into(),
            partition: true,
        }];
        let plan = mutation::prepare(
            mutation::Kind::Create,
            "orders",
            &keys,
            None,
            Some(json!({"pk":{"S":"test"}})),
        )
        .unwrap();
        assert!(matches!(
            session.write(&plan, &AtomicBool::new(false)),
            mutation::Outcome::Unknown(_)
        ));
        server.join().unwrap();
    }
    #[test]
    fn conditional_failure_has_a_deterministic_conflict_code() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let ready = Arc::new(AtomicBool::new(false));
        let worker_ready = ready.clone();
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut bytes = vec![];
            let mut byte = [0];
            while !bytes.ends_with(b"\r\n\r\n") {
                socket.read_exact(&mut byte).unwrap();
                bytes.push(byte[0]);
            }
            let headers = String::from_utf8(bytes).unwrap();
            let size = headers
                .lines()
                .find_map(|line| {
                    line.to_ascii_lowercase()
                        .strip_prefix("content-length:")
                        .map(|v| v.trim().parse::<usize>().unwrap())
                })
                .unwrap();
            let mut body = vec![0; size];
            socket.read_exact(&mut body).unwrap();
            let response = r#"{"__type":"ConditionalCheckFailedException"}"#;
            write!(
                socket,
                "HTTP/1.1 400 Bad Request\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                response.len(),
                response
            )
            .unwrap();
            worker_ready.store(true, Ordering::Relaxed);
        });
        let session = Session::connect(
            Settings {
                endpoint: format!("http://{address}"),
                ..Default::default()
            },
            Credentials {
                access_key_id: "LOCALONLY".into(),
                secret_access_key: "local-only-secret".into(),
                session_token: String::new(),
            },
        )
        .unwrap();
        let keys = vec![Key {
            name: "pk".into(),
            data_type: "S".into(),
            partition: true,
        }];
        let plan = mutation::prepare(
            mutation::Kind::Create,
            "orders",
            &keys,
            None,
            Some(json!({"pk":{"S":"test"}})),
        )
        .unwrap();
        assert!(
            matches!(session.write(&plan,&AtomicBool::new(false)),mutation::Outcome::Rejected(Error{code:Some(ref code),..}) if code=="ConditionalCheckFailedException")
        );
        server.join().unwrap();
        assert!(ready.load(Ordering::Relaxed));
    }
}
