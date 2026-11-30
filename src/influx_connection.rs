//! Explicit InfluxDB protocol identity; secrets never enter persisted settings.
use serde::{Deserialize, Serialize};
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Version {
    V1InfluxQl,
    #[default]
    V2Flux,
    V3Sql,
}
impl Version {
    pub const ALL: [Self; 3] = [Self::V1InfluxQl, Self::V2Flux, Self::V3Sql];
    pub fn label(self) -> &'static str {
        match self {
            Self::V1InfluxQl => "InfluxDB 1 · InfluxQL",
            Self::V2Flux => "InfluxDB 2 · Flux",
            Self::V3Sql => "InfluxDB 3 · SQL HTTP API",
        }
    }
    pub fn language(self) -> &'static str {
        match self {
            Self::V1InfluxQl => "InfluxQL",
            Self::V2Flux => "Flux",
            Self::V3Sql => "SQL",
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub version: Version,
    pub endpoint: String,
    /// Database in v1/v3; bucket in v2.
    pub database: String,
    pub organization: String,
    /// Optional v1 Basic-auth username. The password stays in Credentials.
    pub username: String,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            version: Version::V2Flux,
            endpoint: "https://localhost:8086".into(),
            database: String::new(),
            organization: String::new(),
            username: String::new(),
        }
    }
}
impl Settings {
    pub fn validate(&self) -> Result<(), String> {
        if self.endpoint.trim() != self.endpoint || self.endpoint.chars().any(char::is_control) {
            return Err("Enter an endpoint without whitespace or control characters".into());
        }
        let (scheme, rest) = self
            .endpoint
            .split_once("://")
            .ok_or("Enter a complete HTTP or HTTPS endpoint")?;
        if !matches!(scheme, "http" | "https")
            || rest.split('/').next().unwrap_or("").is_empty()
            || rest.contains(['?', '#', '@'])
        {
            return Err("Endpoint must be an HTTP(S) URL without credentials, query parameters or fragments".into());
        }
        validate_name(&self.database, "database or bucket")?;
        if self.version == Version::V2Flux {
            validate_name(&self.organization, "organization")?;
        }
        if self.username.chars().any(char::is_control) {
            return Err("Username cannot contain control characters".into());
        }
        Ok(())
    }
}
pub fn validate_name(name: &str, label: &str) -> Result<(), String> {
    if name.trim().is_empty() || name.len() > 1024 || name.chars().any(char::is_control) {
        Err(format!(
            "Enter a {label} name between 1 and 1024 bytes without control characters"
        ))
    } else {
        Ok(())
    }
}
#[derive(Clone, Default)]
pub struct Credentials {
    pub secret: String,
}
impl Drop for Credentials {
    fn drop(&mut self) {
        zeroize::Zeroize::zeroize(&mut self.secret);
    }
}
