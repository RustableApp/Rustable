//! Single-document staged mutations. No retries or implicit overwrites.
use mongodb::bson::{self, Bson, Document, doc};
use std::sync::Arc;

pub const MAX_EDIT_BYTES: usize = 256 * 1024;
#[derive(Clone, Debug)]
pub enum Revision {
    Elastic {
        sequence: u64,
        primary_term: u64,
        routing: Option<String>,
        complete: bool,
    },
    Mongo {
        original: Arc<str>,
        id: Arc<str>,
    },
}
#[derive(Clone, Debug)]
pub struct Target {
    pub collection: String,
    pub id: String,
    pub routing: Option<String>,
    pub mongo_id: Option<Arc<str>>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Create,
    Replace,
    Delete,
}
#[derive(Clone, Debug)]
pub struct Mutation {
    pub confirmed: bool,
    pub kind: Kind,
    pub target: Target,
    pub original: Option<Revision>,
    pub json: Arc<str>,
}
#[derive(Debug)]
pub enum Outcome {
    Applied(Target),
    Conflict(String),
    Rejected(String),
    Unknown(String),
}
impl Outcome {
    pub fn unknown() -> Self {
        Self::Unknown("The server may have applied this change. It was not retried. Reload this document to inspect its current state before making another change.".into())
    }
}
impl Target {
    pub fn validate(&self) -> Result<(), String> {
        for (label, text, max) in [
            ("Collection/index", &self.collection, 1024),
            ("Document ID", &self.id, 1024),
        ] {
            if text.is_empty() || text.len() > max || text.chars().any(char::is_control) {
                return Err(format!(
                    "{label} must be nonempty, at most {max} bytes, and contain no control characters"
                ));
            }
        }
        if self
            .routing
            .as_ref()
            .is_some_and(|value| value.len() > 1024 || value.chars().any(char::is_control))
        {
            return Err("Routing exceeds supported bounds".into());
        }
        Ok(())
    }
}
impl Mutation {
    pub fn validate(&self) -> Result<(), String> {
        if !self.confirmed {
            return Err("Apply requires explicit write confirmation with Safe mode off".into());
        }
        self.target.validate()?;
        if self.json.len() > MAX_EDIT_BYTES {
            return Err("Document editing is limited to 256 KiB. No content was truncated.".into());
        }
        if self.kind != Kind::Create && self.original.is_none() {
            return Err(
                "Reload this document to obtain its concurrency revision before changing it".into(),
            );
        }
        if self.kind != Kind::Delete {
            validate_object(&self.json)?;
        }
        Ok(())
    }
}
/// Reject duplicate keys rather than silently replacing one while preparing BSON.
pub fn validate_object(source: &str) -> Result<(), String> {
    use serde::de::{MapAccess, Visitor};
    // RawValue first validates numeric lexemes without f64 overflow. The tree
    // model tracks duplicate fields separately below without numeric conversion.
    let raw: &serde_json::value::RawValue = serde_json::from_str(source).map_err(|error| {
        format!(
            "Invalid JSON at line {}, column {}",
            error.line(),
            error.column()
        )
    })?;
    if !raw.get().trim_start().starts_with('{') {
        return Err("Enter one JSON document object".into());
    }
    // A borrowed raw-value map visitor checks names recursively and preserves numbers.
    fn check(raw: &serde_json::value::RawValue, depth: usize) -> Result<(), String> {
        if depth > 64 {
            return Err("Editing supports nesting up to 64 levels".into());
        }
        if raw.get().starts_with('{') {
            struct Entries;
            impl<'de> Visitor<'de> for Entries {
                type Value = Vec<&'de serde_json::value::RawValue>;
                fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                    f.write_str("object")
                }
                fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
                    let mut names = std::collections::HashSet::new();
                    let mut values = Vec::new();
                    while let Some((key, value)) =
                        map.next_entry::<String, &'de serde_json::value::RawValue>()?
                    {
                        if !names.insert(key) {
                            return Err(serde::de::Error::custom("duplicate field name"));
                        }
                        values.push(value);
                    }
                    Ok(values)
                }
            }
            let values = serde::Deserializer::deserialize_map(
                &mut serde_json::Deserializer::from_str(raw.get()),
                Entries,
            )
            .map_err(|_| "Duplicate field name or invalid object".to_owned())?;
            for value in values {
                check(value, depth + 1)?;
            }
        } else if raw.get().starts_with('[') {
            let values: Vec<&serde_json::value::RawValue> =
                serde_json::from_str(raw.get()).map_err(|_| "Invalid array")?;
            for value in values {
                check(value, depth + 1)?;
            }
        }
        Ok(())
    }
    check(raw, 0)
}
pub fn mongo_document(source: &str) -> Result<Document, String> {
    if source.len() > MAX_EDIT_BYTES {
        return Err("Document editing is limited to 256 KiB".into());
    }
    validate_object(source)?;
    serde_json::from_str(source).map_err(|_| "Invalid MongoDB Extended JSON; retain canonical type wrappers such as $numberLong and $oid".into())
}
pub fn mongo_filter(original: &Document) -> Result<Document, String> {
    let id = original
        .get("_id")
        .ok_or("The original document has no _id")?
        .clone();
    let mut guards = vec![Bson::Document(
        doc! { "$eq": ["$$ROOT", {"$literal": original.clone()}] },
    )];
    fn types(
        value: &Bson,
        expression: Bson,
        depth: usize,
        guards: &mut Vec<Bson>,
        bytes: &mut usize,
    ) -> Result<(), String> {
        if depth > 32 || guards.len() > 4096 {
            return Err("This document is too complex for a bounded concurrency check".into());
        }
        let kind = match value {
            Bson::Double(_) => "double",
            Bson::Int32(_) => "int",
            Bson::Int64(_) => "long",
            Bson::Decimal128(_) => "decimal",
            Bson::Document(_) => "object",
            Bson::Array(_) => "array",
            Bson::String(_) => "string",
            Bson::Boolean(_) => "bool",
            Bson::Null => "null",
            Bson::ObjectId(_) => "objectId",
            Bson::DateTime(_) => "date",
            Bson::Timestamp(_) => "timestamp",
            Bson::Binary(_) => "binData",
            Bson::RegularExpression(_) => "regex",
            Bson::JavaScriptCode(_) => "javascript",
            Bson::JavaScriptCodeWithScope(_) => "javascriptWithScope",
            Bson::Symbol(_) => "symbol",
            Bson::Undefined => "undefined",
            Bson::MinKey => "minKey",
            Bson::MaxKey => "maxKey",
            _ => return Err("This BSON type cannot be safely edited yet".into()),
        };
        let guard = doc! { "$eq": [{"$type": expression.clone()}, kind] };
        *bytes = bytes.saturating_add(
            bson::to_vec(&guard)
                .map_err(|_| "Invalid concurrency expression")?
                .len(),
        );
        if *bytes > 1024 * 1024 {
            return Err("Concurrency filter exceeds 1 MiB; edit a smaller document".into());
        }
        guards.push(Bson::Document(guard));
        match value {
            Bson::Document(object) => {
                for (key, child) in object {
                    types(
                        child,
                        Bson::Document(
                            doc! { "$getField": {"field":{"$literal":key}, "input":expression.clone()} },
                        ),
                        depth + 1,
                        guards,
                        bytes,
                    )?;
                }
            }
            Bson::Array(array) => {
                for (index, child) in array.iter().enumerate() {
                    types(
                        child,
                        Bson::Document(doc! { "$arrayElemAt": [expression.clone(), index as i64] }),
                        depth + 1,
                        guards,
                        bytes,
                    )?;
                }
            }
            _ => (),
        }
        Ok(())
    }
    types(
        &Bson::Document(original.clone()),
        Bson::String("$$ROOT".into()),
        0,
        &mut guards,
        &mut bson::to_vec(original)
            .map_err(|_| "Invalid original BSON")?
            .len(),
    )?;
    let filter = doc! { "_id": id, "$expr": {"$and": guards} };
    if bson::to_vec(&filter)
        .map_err(|_| "Could not encode concurrency filter")?
        .len()
        > 1024 * 1024
    {
        return Err("Concurrency filter exceeds 1 MiB; edit a smaller document".into());
    }
    Ok(filter)
}
pub fn same_bson(left: &Bson, right: &Bson) -> bool {
    match (
        bson::to_vec(&doc! {"value":left}),
        bson::to_vec(&doc! {"value":right}),
    ) {
        (Ok(left), Ok(right)) => left == right,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validation_preserves_numeric_lexemes_and_rejects_duplicate_keys() {
        validate_object(r#"{"n":18446744073709551616123456789,"d":1.234567890123456789e+99}"#)
            .unwrap();
        for bad in [r#"{"x":1,"x":2}"#, r#"{"a":[{"x":1,"x":2}]}"#, r#"[]"#] {
            assert!(validate_object(bad).is_err(), "{bad}");
        }
    }
    #[test]
    fn canonical_bson_and_filter_preserve_types() {
        let document=mongo_document(r#"{"_id":{"$oid":"507f1f77bcf86cd799439011"},"a":{"$numberInt":"7"},"b":{"$numberLong":"7"},"d":{"$numberDecimal":"1.234567890123456789"}}"#).unwrap();
        assert!(matches!(document.get("a"), Some(Bson::Int32(7))));
        assert!(matches!(document.get("b"), Some(Bson::Int64(7))));
        assert!(!same_bson(
            document.get("a").unwrap(),
            document.get("b").unwrap()
        ));
        let filter = mongo_filter(&document).unwrap().to_string();
        assert!(
            filter.contains("$type")
                && filter.contains("int")
                && filter.contains("long")
                && filter.contains("$literal")
        );
    }
}
