//! Bounded typed item drafts and atomic, field-scoped optimistic write plans.
use super::{Key, validate_name};
use crate::aws_http::{Error, Result};
use base64::Engine as _;
use serde_json::{Map, Value, json};

pub const DRAFT_LIMIT: usize = 512 * 1024;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Create,
    Edit,
    Delete,
}
#[derive(Clone, Debug)]
pub struct Change {
    pub label: String,
    pub before: String,
    pub after: String,
}
#[derive(Clone, Debug)]
pub struct Plan {
    pub key: Value,
    pub operation: &'static str,
    pub body: Value,
    pub changes: Vec<Change>,
}
#[derive(Clone, Debug)]
pub enum Outcome {
    Applied,
    Rejected(Error),
    Unknown(Error),
}

pub fn parse(text: &str) -> Result<Value> {
    parse_bounded(text, DRAFT_LIMIT, 200)
}
pub(super) fn parse_import(text: &str) -> Result<Value> {
    parse_bounded(text, 1024 * 1024, 100_000)
}
fn parse_bounded(text: &str, limit: usize, attributes: usize) -> Result<Value> {
    if text.len() > limit {
        return Err(Error::message(format!("Typed item exceeds {limit} bytes")));
    }
    // Reject duplicate object fields instead of silently accepting the last one.
    #[derive(Debug)]
    struct Unique(Value);
    impl<'de> serde::Deserialize<'de> for Unique {
        fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
            struct Visitor;
            impl<'de> serde::de::Visitor<'de> for Visitor {
                type Value = Unique;
                fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                    f.write_str("typed JSON without duplicate fields")
                }
                fn visit_bool<E: serde::de::Error>(
                    self,
                    v: bool,
                ) -> std::result::Result<Unique, E> {
                    Ok(Unique(Value::Bool(v)))
                }
                fn visit_str<E: serde::de::Error>(self, v: &str) -> std::result::Result<Unique, E> {
                    Ok(Unique(Value::String(v.into())))
                }
                fn visit_string<E: serde::de::Error>(
                    self,
                    v: String,
                ) -> std::result::Result<Unique, E> {
                    Ok(Unique(Value::String(v)))
                }
                fn visit_seq<A: serde::de::SeqAccess<'de>>(
                    self,
                    mut a: A,
                ) -> std::result::Result<Unique, A::Error> {
                    let mut v = vec![];
                    while let Some(Unique(x)) = a.next_element()? {
                        v.push(x);
                    }
                    Ok(Unique(Value::Array(v)))
                }
                fn visit_map<A: serde::de::MapAccess<'de>>(
                    self,
                    mut a: A,
                ) -> std::result::Result<Unique, A::Error> {
                    let mut m = Map::new();
                    while let Some((k, Unique(v))) = a.next_entry::<String, Unique>()? {
                        if m.insert(k, v).is_some() {
                            return Err(serde::de::Error::custom("Duplicate JSON field"));
                        }
                    }
                    Ok(Unique(Value::Object(m)))
                }
            }
            d.deserialize_any(Visitor)
        }
    }
    let Unique(value) = serde_json::from_str(text).map_err(|_| {
        Error::message(
            "Use valid DynamoDB typed JSON with unique fields; numbers belong in N strings",
        )
    })?;
    validate_item_bounded(&value, limit, attributes)?;
    Ok(value)
}
pub(super) fn validate_item(value: &Value) -> Result<()> {
    validate_item_bounded(value, DRAFT_LIMIT, 200)
}
fn validate_item_bounded(value: &Value, limit: usize, attributes: usize) -> Result<()> {
    let object = value
        .as_object()
        .filter(|o| !o.is_empty())
        .ok_or_else(|| Error::message("An item must be a nonempty attribute object"))?;
    if object.len() > attributes {
        return Err(Error::message(format!(
            "Item supports up to {attributes} top-level attributes"
        )));
    }
    for (name, value) in object {
        if name.is_empty() || name.len() > 65535 {
            return Err(Error::message(
                "Attribute names must contain 1–65535 UTF-8 bytes",
            ));
        }
        attribute(value, 0)?;
    }
    if value.to_string().len() > limit {
        return Err(Error::message(format!(
            "Typed item exceeds its {limit}-byte request budget"
        )));
    }
    Ok(())
}
fn attribute(value: &Value, depth: usize) -> Result<()> {
    if depth > 32 {
        return Err(Error::message(
            "DynamoDB document nesting exceeds 32 levels",
        ));
    }
    let map=value.as_object().filter(|m|m.len()==1).ok_or_else(||Error::message("Each attribute needs exactly one DynamoDB type (S, N, B, BOOL, NULL, M, L, SS, NS, BS)"))?;
    let (kind, v) = map.iter().next().unwrap();
    let invalid = || Error::message(format!("Invalid {kind} attribute value"));
    match kind.as_str() {
        "S" => {
            v.as_str().ok_or_else(invalid)?;
        }
        "N" => {
            number(v.as_str().ok_or_else(invalid)?)?;
        }
        "B" => {
            base64::engine::general_purpose::STANDARD
                .decode(v.as_str().ok_or_else(invalid)?)
                .map_err(|_| invalid())?;
        }
        "BOOL" => {
            v.as_bool().ok_or_else(invalid)?;
        }
        "NULL" if v == &Value::Bool(true) => {}
        "M" => {
            for (name, x) in v.as_object().ok_or_else(invalid)? {
                if name.is_empty() || name.len() > 65535 {
                    return Err(invalid());
                }
                attribute(x, depth + 1)?;
            }
        }
        "L" => {
            for x in v.as_array().ok_or_else(invalid)? {
                attribute(x, depth + 1)?;
            }
        }
        "SS" | "NS" | "BS" => {
            let values = v.as_array().filter(|a| !a.is_empty()).ok_or_else(invalid)?;
            let mut seen = std::collections::HashSet::new();
            for x in values {
                let s = x.as_str().ok_or_else(invalid)?;
                attribute(&json!({(&kind[..1]):s}), depth + 1)?;
                let identity = if kind == "NS" {
                    super::transfer::canonical_number(s)
                } else {
                    s.to_owned()
                };
                if !seen.insert(identity) {
                    return Err(Error::message("Sets cannot contain duplicate values"));
                }
            }
        }
        _ => return Err(invalid()),
    }
    Ok(())
}
fn number(s: &str) -> Result<()> {
    crate::dynamodb_workspace::query_builder::attribute(
        &Key {
            name: "number".into(),
            data_type: "N".into(),
            partition: false,
        },
        s,
    )
    .map(|_| ())
    .map_err(Error::message)
}
pub fn key(item: &Value, keys: &[Key]) -> Result<Value> {
    if keys.is_empty() || keys.len() > 2 || !keys.iter().any(|k| k.partition) {
        return Err(Error::message(
            "Base-table primary key metadata is required",
        ));
    }
    let mut result = Map::new();
    for k in keys {
        let v = item
            .get(&k.name)
            .ok_or_else(|| Error::message("Item is missing a base-table primary key"))?;
        let text = v
            .get(&k.data_type)
            .and_then(Value::as_str)
            .ok_or_else(|| Error::message("Primary key type does not match the table"))?;
        if v.as_object().is_none_or(|m| m.len() != 1) {
            return Err(Error::message("Invalid primary key attribute"));
        }
        crate::dynamodb_workspace::query_builder::attribute(k, text).map_err(Error::message)?;
        result.insert(k.name.clone(), v.clone());
    }
    Ok(Value::Object(result))
}
pub fn prepare(
    kind: Kind,
    table: &str,
    keys: &[Key],
    original: Option<&Value>,
    desired: Option<Value>,
) -> Result<Plan> {
    validate_name(table)?;
    if let Some(value) = &desired {
        validate_item(value)?;
    }
    if let Some(value) = original {
        validate_item(value)?;
    }
    let item = if kind == Kind::Create {
        desired.as_ref()
    } else {
        original
    }
    .ok_or_else(|| Error::message("Load the complete original item first"))?;
    let primary = key(item, keys)?;
    if let Some(value) = &desired
        && key(value, keys)? != primary
    {
        return Err(Error::message(
            "Primary partition and sort keys cannot be changed; create a new item instead",
        ));
    }
    let mut names = Map::new();
    let mut values = Map::new();
    let mut conditions = vec![];
    let mut changes = vec![];
    let mut sets = vec![];
    let mut removes = vec![];
    let pk = keys.iter().find(|k| k.partition).unwrap();
    names.insert("#pk".into(), json!(pk.name));
    conditions.push(
        if kind == Kind::Create {
            "attribute_not_exists(#pk)"
        } else {
            "attribute_exists(#pk)"
        }
        .to_owned(),
    );
    if kind != Kind::Create {
        let old = original.unwrap().as_object().unwrap();
        let new = desired.as_ref().and_then(Value::as_object);
        let all: std::collections::BTreeSet<_> = old
            .keys()
            .chain(new.into_iter().flat_map(|m| m.keys()))
            .collect();
        for name in all {
            if keys.iter().any(|k| &k.name == name) {
                continue;
            }
            let before = old.get(name);
            let after = new.and_then(|m| m.get(name));
            if kind == Kind::Edit && before == after {
                continue;
            }
            let n = format!("#a{}", changes.len());
            let previous = format!(":old{}", changes.len());
            let next = format!(":new{}", changes.len());
            names.insert(n.clone(), json!(name));
            if let Some(v) = before {
                conditions.push(format!("{n} = {previous}"));
                values.insert(previous, v.clone());
            } else {
                conditions.push(format!("attribute_not_exists({n})"));
            }
            if kind == Kind::Edit {
                if let Some(v) = after {
                    sets.push(format!("{n} = {next}"));
                    values.insert(next, v.clone());
                } else {
                    removes.push(n);
                }
            }
            changes.push(Change {
                label: format!(
                    "{} {name}",
                    if kind == Kind::Delete {
                        "Check"
                    } else if after.is_none() {
                        "Remove"
                    } else if before.is_none() {
                        "Add"
                    } else {
                        "Replace"
                    }
                ),
                before: before
                    .map(crate::document_backend::serialized_preview)
                    .unwrap_or_else(|| "Absent".into()),
                after: after
                    .map(crate::document_backend::serialized_preview)
                    .unwrap_or_else(|| "Absent".into()),
            });
        }
        if kind == Kind::Edit && changes.is_empty() {
            return Err(Error::message("No item changes to save"));
        }
    }
    let mut body = json!({"TableName":table,"ConditionExpression":conditions.join(" AND "),"ExpressionAttributeNames":names});
    if !values.is_empty() {
        body["ExpressionAttributeValues"] = Value::Object(values);
    }
    let operation = match kind {
        Kind::Create => {
            body["Item"] = desired.clone().unwrap();
            for (name, value) in desired.as_ref().unwrap().as_object().unwrap() {
                changes.push(Change {
                    label: format!("Create {name}"),
                    before: "Absent".into(),
                    after: crate::document_backend::serialized_preview(value),
                });
            }
            "PutItem"
        }
        Kind::Edit => {
            body["Key"] = primary.clone();
            let mut expressions = vec![];
            if !sets.is_empty() {
                expressions.push(format!("SET {}", sets.join(", ")));
            }
            if !removes.is_empty() {
                expressions.push(format!("REMOVE {}", removes.join(", ")));
            }
            body["UpdateExpression"] = json!(expressions.join(" "));
            "UpdateItem"
        }
        Kind::Delete => {
            body["Key"] = primary.clone();
            "DeleteItem"
        }
    };
    for field in ["ConditionExpression", "UpdateExpression"] {
        if body[field].as_str().is_some_and(|s| s.len() > 4096) {
            return Err(Error::message(
                "Write exceeds DynamoDB's 4 KiB expression limit; reduce the number of changed attributes",
            ));
        }
    }
    if body.to_string().len() > 1024 * 1024 {
        return Err(Error::message(
            "Reviewed write exceeds 1 MiB; reduce the item size",
        ));
    }
    Ok(Plan {
        key: primary,
        operation,
        body,
        changes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn keys() -> Vec<Key> {
        vec![
            Key {
                name: "pk".into(),
                data_type: "S".into(),
                partition: true,
            },
            Key {
                name: "sk".into(),
                data_type: "N".into(),
                partition: false,
            },
        ]
    }
    fn item() -> Value {
        json!({"pk":{"S":"tenant"},"sk":{"N":"12345678901234567890123456789012345678"},"nullable":{"NULL":true},"nested":{"M":{"active":{"BOOL":true}}},"untouched":{"B":"AAEC/w=="}})
    }
    #[test]
    fn typed_json_rejects_duplicates_and_preserves_decimal_and_absence() {
        let original = item();
        assert_eq!(parse(&original.to_string()).unwrap(), original);
        assert!(parse(r#"{"pk":{"S":"a"},"pk":{"S":"b"}}"#).is_err());
        assert!(parse(r#"{"n":{"N":3}}"#).is_err());
        assert!(parse(r#"{"n":{"N":"1e126"}}"#).is_err());
        assert!(parse(r#"{"b":{"B":"AB=="}}"#).is_err());
        assert!(parse(r#"{"s":{"SS":[]}}"#).is_err());
        assert!(parse(r#"{"s":{"NS":["1","1.0"]}}"#).is_err());
        assert!(parse(r#"{"s":{"NS":["-0","0e20"]}}"#).is_err());
        assert!(parse(r#"{"s":{"NS":["1","1.0000000000000000000000000000000000001"]}}"#).is_ok());
        let mut desired = original.clone();
        desired.as_object_mut().unwrap().remove("nullable");
        desired["added.dot"] = json!({"NULL":true});
        let plan = prepare(
            Kind::Edit,
            "orders",
            &keys(),
            Some(&original),
            Some(desired),
        )
        .unwrap();
        assert_eq!(plan.operation, "UpdateItem");
        assert_eq!(
            plan.key["sk"]["N"],
            "12345678901234567890123456789012345678"
        );
        assert!(
            plan.body["ConditionExpression"]
                .as_str()
                .unwrap()
                .contains("attribute_not_exists(#a0)")
        );
        assert!(
            plan.body["UpdateExpression"]
                .as_str()
                .unwrap()
                .contains("REMOVE")
        );
        assert!(!plan.body.to_string().contains("untouched"));
        assert_eq!(plan.body["ExpressionAttributeNames"]["#a0"], "added.dot");
        assert_eq!(
            plan.body["ExpressionAttributeValues"][":old1"],
            json!({"NULL":true})
        );
    }
    #[test]
    fn keys_immutable_create_conditional_delete_checks_observed_values() {
        let old = item();
        let mut changed = old.clone();
        changed["pk"] = json!({"S":"other"});
        assert!(prepare(Kind::Edit, "orders", &keys(), Some(&old), Some(changed)).is_err());
        let create = prepare(Kind::Create, "orders", &keys(), None, Some(old.clone())).unwrap();
        assert_eq!(
            create.body["ConditionExpression"],
            "attribute_not_exists(#pk)"
        );
        let delete = prepare(Kind::Delete, "orders", &keys(), Some(&old), None).unwrap();
        assert_eq!(delete.operation, "DeleteItem");
        assert_eq!(delete.changes.len(), 3);
        assert_eq!(delete.body["Key"], create.key);
        assert!(prepare(Kind::Edit, "orders", &keys(), Some(&old), Some(old.clone())).is_err());
    }
}
