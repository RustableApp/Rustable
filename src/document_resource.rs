//! Explicit single-resource management requests, separate from document queries.
use crate::document_connection::Engine;
use std::sync::Arc;
pub const MAX_OPTIONS: usize = 64 * 1024;
pub const MAX_METADATA: usize = 2 * 1024 * 1024;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Definition,
    Indexes,
}
#[derive(Clone, Debug)]
pub struct Create {
    pub name: String,
    pub options: Arc<str>,
    pub confirmed: bool,
}
#[derive(Clone, Debug)]
pub struct Details {
    pub name: String,
    pub tab: Tab,
    pub json: Arc<str>,
    pub missing: bool,
    pub partial: bool,
    pub mongo_uuid: Option<mongodb::bson::Binary>,
    pub mongo_time_series: bool,
    pub index_reason: Option<String>,
}
#[derive(Clone, Debug)]
pub enum Created {
    Applied(String),
    Rejected(String),
    Unknown(String),
}
impl Created {
    pub fn unknown() -> Self {
        Self::Unknown("The server may have created this resource. It was not retried. Inspect this exact name before another create attempt.".into())
    }
}
pub fn name(engine: Engine, value: &str, creating: bool) -> Result<(), String> {
    if value.is_empty() || value.len() > 255 || value.chars().any(char::is_control) {
        return Err("Enter a resource name of 1–255 bytes without control characters.".into());
    }
    match engine {
        Engine::Elasticsearch => {
            if value == "."
                || value == ".."
                || value == "_all"
                || value.starts_with(['_', '-', '+'])
                || value
                    .chars()
                    .any(|c| c.is_uppercase() || c.is_whitespace() || "\\/*?\"<>|,#:".contains(c))
            {
                return Err("Use a lowercase index name without spaces, wildcards, comma, colon or reserved prefixes.".into());
            }
        }
        Engine::MongoDb => {
            if value.contains('$') || (creating && value.starts_with("system.")) {
                return Err(
                    "Collection names cannot contain $ or use the reserved system. prefix.".into(),
                );
            }
        }
    }
    Ok(())
}
impl Create {
    pub fn validate(&self, engine: Engine) -> Result<(), String> {
        name(engine, &self.name, true)?;
        if self.options.len() > MAX_OPTIONS {
            return Err("Creation options are limited to 64 KiB. Nothing was truncated.".into());
        }
        crate::document_mutation::validate_object(&self.options)?;
        let object: std::collections::BTreeMap<String, &serde_json::value::RawValue> =
            serde_json::from_str(&self.options).map_err(|_| "Enter one options object")?;
        let allowed: &[&str] = match engine {
            Engine::Elasticsearch => &["settings", "mappings", "aliases"],
            Engine::MongoDb => &[
                "capped",
                "size",
                "max",
                "validator",
                "validationLevel",
                "validationAction",
                "collation",
                "timeseries",
                "expireAfterSeconds",
                "clusteredIndex",
                "changeStreamPreAndPostImages",
                "indexOptionDefaults",
                "storageEngine",
            ],
        };
        for key in object.keys() {
            if !allowed.contains(&key.as_str()) {
                return Err(format!(
                    "Unsupported create option {key:?}. Database, command and write concern cannot be overridden here."
                ));
            }
        }
        if engine == Engine::Elasticsearch {
            for value in object.values() {
                if !value.get().starts_with('{') {
                    return Err("Settings, mappings and aliases must be JSON objects.".into());
                }
            }
            if let Some(aliases) = object.get("aliases") {
                let aliases: std::collections::BTreeMap<String, &serde_json::value::RawValue> =
                    serde_json::from_str(aliases.get()).map_err(|_| "Invalid aliases object")?;
                for alias in aliases.keys() {
                    name(engine, alias, true)?;
                }
            }
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn targeted_names_and_options_cannot_escape_scope() {
        for value in ["*", "one,two", "_all", "../path", "UPPER", "a/b"] {
            assert!(name(Engine::Elasticsearch, value, true).is_err());
        }
        let options = Create {
            name: "events".into(),
            options: r#"{"writeConcern":{"w":0}}"#.into(),
            confirmed: false,
        };
        assert!(options.validate(Engine::MongoDb).is_err());
        let options = Create {
            name: "events".into(),
            options: r#"{"mappings":{"properties":{"amount":{"type":"double"}}}}"#.into(),
            confirmed: false,
        };
        options.validate(Engine::Elasticsearch).unwrap();
    }
}
