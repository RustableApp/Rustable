//! Reviewed MongoDB index definition, preserving compound-key order.
use crate::document_connection::Engine;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyType {
    Ascending,
    Descending,
    Text,
    Sphere,
}
impl KeyType {
    pub fn label(self) -> &'static str {
        match self {
            Self::Ascending => "Ascending",
            Self::Descending => "Descending",
            Self::Text => "Text",
            Self::Sphere => "2dsphere",
        }
    }
}
#[derive(Clone, Debug)]
pub struct Key {
    pub field: String,
    pub kind: KeyType,
}
#[derive(Clone, Debug)]
pub enum Identity {
    Uuid(mongodb::bson::Binary),
    TimeSeriesName { acknowledged: bool },
}
#[derive(Clone, Debug)]
pub struct Create {
    pub collection: String,
    pub identity: Identity,
    pub time_series: bool,
    pub name: String,
    pub keys: Vec<Key>,
    pub unique: bool,
    pub sparse: bool,
    pub partial: String,
    pub ttl: Option<u32>,
    pub ttl_acknowledged: bool,
    pub confirmed: bool,
}
impl Create {
    pub fn new(collection: String, collection_uuid: mongodb::bson::Binary) -> Self {
        Self {
            collection,
            identity: Identity::Uuid(collection_uuid),
            time_series: false,
            name: String::new(),
            keys: vec![Key {
                field: String::new(),
                kind: KeyType::Ascending,
            }],
            unique: false,
            sparse: false,
            partial: "{}".into(),
            ttl: None,
            ttl_acknowledged: false,
            confirmed: false,
        }
    }
    pub fn time_series(collection: String, uuid: Option<mongodb::bson::Binary>) -> Self {
        let mut request = Self::new(
            collection,
            uuid.clone().unwrap_or(mongodb::bson::Binary {
                subtype: mongodb::bson::spec::BinarySubtype::Uuid,
                bytes: vec![],
            }),
        );
        request.time_series = true;
        request.identity = uuid
            .map(Identity::Uuid)
            .unwrap_or(Identity::TimeSeriesName {
                acknowledged: false,
            });
        request
    }
    pub fn command(&self, spec: mongodb::bson::Document) -> mongodb::bson::Document {
        let mut command =
            mongodb::bson::doc! {"createIndexes": &self.collection, "indexes": [spec]};
        if let Identity::Uuid(uuid) = &self.identity {
            command.insert("collectionUUID", uuid.clone());
        }
        command
    }
    pub fn spec(&self) -> Result<mongodb::bson::Document, String> {
        use mongodb::bson::{Bson, Document};
        match &self.identity {
            Identity::Uuid(uuid) if uuid.subtype != mongodb::bson::spec::BinarySubtype::Uuid || uuid.bytes.len() != 16 => return Err("Reload collection options to obtain a valid collection identity.".into()),
            Identity::TimeSeriesName { acknowledged: false } => return Err("Confirm name-bound targeting and possible creation of an ordinary collection if the namespace is missing.".into()),
            Identity::TimeSeriesName { .. } if !self.time_series => return Err("Name-bound mode is only available from logical time-series metadata.".into()),
            _ => {}
        }
        if self.time_series
            && (self.unique || self.keys.iter().any(|key| key.kind == KeyType::Text))
        {
            return Err(
                "MongoDB time-series collections do not support unique or text indexes.".into(),
            );
        }
        crate::document_resource::name(Engine::MongoDb, &self.collection, false)?;
        if self.name.is_empty()
            || self.name.len() > 128
            || self.name.chars().any(char::is_control)
            || self.name == "_id_"
        {
            return Err("Enter an index name of 1–128 bytes; _id_ is reserved.".into());
        }
        if self.keys.is_empty() || self.keys.len() > 16 {
            return Err("An index must have 1–16 ordered keys.".into());
        }
        let mut keys = Document::new();
        for key in &self.keys {
            if key.field.is_empty()
                || key.field.len() > 1024
                || key.field.chars().any(char::is_control)
            {
                return Err(
                    "Each key needs a field path of 1–1024 bytes without control characters."
                        .into(),
                );
            }
            if keys.contains_key(&key.field) {
                return Err("Compound keys must use distinct field paths.".into());
            }
            keys.insert(
                &key.field,
                match key.kind {
                    KeyType::Ascending => Bson::Int32(1),
                    KeyType::Descending => Bson::Int32(-1),
                    KeyType::Text => Bson::String("text".into()),
                    KeyType::Sphere => Bson::String("2dsphere".into()),
                },
            );
        }
        if self.partial.len() > 64 * 1024 {
            return Err("Partial filter is limited to 64 KiB.".into());
        }
        crate::document_mutation::validate_object(&self.partial)?;
        let partial = crate::document_mutation::mongo_document(&self.partial)?;
        if self.sparse && !partial.is_empty() {
            return Err("Choose either Sparse or a partial filter, not both.".into());
        }
        let mut spec = mongodb::bson::doc! {"key":keys,"name":&self.name};
        if self.unique {
            spec.insert("unique", true);
        }
        if self.sparse {
            spec.insert("sparse", true);
        }
        if !partial.is_empty() {
            spec.insert("partialFilterExpression", partial);
        }
        if let Some(seconds) = self.ttl {
            if seconds > 2_147_483_647
                || self.keys.len() != 1
                || !matches!(self.keys[0].kind, KeyType::Ascending | KeyType::Descending)
            {
                return Err(
                    "TTL requires one ascending/descending date key and 0–2147483647 seconds."
                        .into(),
                );
            }
            if !self.ttl_acknowledged {
                return Err(
                    "Confirm that TTL automatically deletes matching expired documents.".into(),
                );
            }
            spec.insert("expireAfterSeconds", i64::from(seconds));
        }
        Ok(spec)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn time_series_name_binding_requires_consent_and_never_removes_uuid() {
        let mut request = Create::time_series("measurements".into(), None);
        request.name = "tenant_time".into();
        request.keys[0].field = "tenant".into();
        assert!(request.spec().unwrap_err().contains("Confirm name-bound"));
        request.identity = Identity::TimeSeriesName { acknowledged: true };
        assert!(
            !request
                .command(request.spec().unwrap())
                .contains_key("collectionUUID")
        );
        request.unique = true;
        assert!(request.spec().unwrap_err().contains("unique or text"));
        request.unique = false;
        let uuid = mongodb::bson::Binary {
            subtype: mongodb::bson::spec::BinarySubtype::Uuid,
            bytes: vec![9; 16],
        };
        request.identity = Identity::Uuid(uuid.clone());
        assert_eq!(
            request
                .command(request.spec().unwrap())
                .get("collectionUUID"),
            Some(&mongodb::bson::Bson::Binary(uuid))
        );
    }
    #[test]
    fn ordered_keys_and_ttl_review_are_preserved() {
        let mut request = Create::new(
            "events".into(),
            mongodb::bson::Binary {
                subtype: mongodb::bson::spec::BinarySubtype::Uuid,
                bytes: vec![7; 16],
            },
        );
        request.name = "tenant_created".into();
        request.keys = vec![
            Key {
                field: "tenant".into(),
                kind: KeyType::Ascending,
            },
            Key {
                field: "created".into(),
                kind: KeyType::Descending,
            },
        ];
        let spec = request.spec().unwrap();
        let keys: Vec<_> = spec
            .get_document("key")
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(keys, ["tenant", "created"]);
        request.ttl = Some(3600);
        assert!(request.spec().is_err());
        request.keys.remove(0);
        assert!(request.spec().is_err());
        request.ttl_acknowledged = true;
        assert_eq!(
            request
                .spec()
                .unwrap()
                .get_i64("expireAfterSeconds")
                .unwrap(),
            3600
        );
    }
}
