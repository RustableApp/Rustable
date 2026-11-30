//! Cloud warehouse profiles contain no authentication tokens.
use serde::{Deserialize, Serialize};
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Engine {
    BigQuery,
    Snowflake,
}
impl Engine {
    pub fn label(self) -> &'static str {
        match self {
            Self::BigQuery => "BigQuery",
            Self::Snowflake => "Snowflake",
        }
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum TokenKind {
    #[default]
    OAuth,
    PersonalAccessToken,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub engine: Engine,
    pub endpoint: String,
    pub project: String,
    /// BigQuery dataset; Snowflake database.
    pub database: String,
    pub schema: String,
    pub location: String,
    pub warehouse: String,
    pub role: String,
    pub token_kind: TokenKind,
    pub maximum_bytes_billed: Option<u64>,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            engine: Engine::BigQuery,
            endpoint: "https://bigquery.googleapis.com".into(),
            project: String::new(),
            database: String::new(),
            schema: String::new(),
            location: "US".into(),
            warehouse: String::new(),
            role: String::new(),
            token_kind: TokenKind::OAuth,
            maximum_bytes_billed: Some(1_073_741_824),
        }
    }
}
impl Settings {
    pub fn new(engine: Engine) -> Self {
        Self::for_engine(engine)
    }
    pub fn with_token(&self, token: String) -> Config {
        Config {
            settings: self.clone(),
            token,
        }
    }
    pub fn for_engine(engine: Engine) -> Self {
        match engine {
            Engine::BigQuery => Self::default(),
            Engine::Snowflake => Self {
                engine,
                endpoint: String::new(),
                schema: "PUBLIC".into(),
                location: String::new(),
                maximum_bytes_billed: None,
                ..Default::default()
            },
        }
    }
    pub fn validate(&self) -> Result<(), String> {
        let (scheme, rest) = self
            .endpoint
            .split_once("://")
            .ok_or("Enter a complete HTTPS account endpoint")?;
        let host = rest.trim_end_matches('/');
        if !matches!(scheme, "https" | "http")
            || host.is_empty()
            || host.contains(['@', '?', '#', '/', '%'])
            || self.endpoint.chars().any(char::is_whitespace)
        {
            return Err(
                "Endpoint must be a root URL without credentials, path, query, or fragment".into(),
            );
        }
        if scheme == "http" {
            let name = if host.starts_with('[') {
                host.split(']').next().unwrap_or("").trim_start_matches('[')
            } else {
                host.split(':').next().unwrap_or("")
            };
            if name != "localhost"
                && !name
                    .parse::<std::net::IpAddr>()
                    .is_ok_and(|ip| ip.is_loopback())
            {
                return Err("HTTPS is required except for local test servers".into());
            }
        }
        for field in [
            &self.project,
            &self.database,
            &self.schema,
            &self.location,
            &self.warehouse,
            &self.role,
        ] {
            if field.len() > 256 || field.chars().any(char::is_control) {
                return Err("Connection field is too long or contains control characters".into());
            }
        }
        if self.database.trim().is_empty() {
            return Err(match self.engine {
                Engine::BigQuery => "Enter a BigQuery dataset",
                Engine::Snowflake => "Enter a Snowflake database",
            }
            .into());
        }
        match self.engine {
            Engine::BigQuery => {
                if self.token_kind != TokenKind::OAuth {
                    return Err("BigQuery requires an OAuth access token".into());
                }
                if self.project.is_empty()
                    || !self
                        .project
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-.:".contains(&b))
                {
                    return Err("Enter a valid Google Cloud project ID".into());
                }
                if !self
                    .database
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_')
                {
                    return Err("Enter a valid BigQuery dataset ID".into());
                }
                if self.location.is_empty() {
                    return Err("Enter the dataset location, such as US or europe-west1".into());
                }
                if self.maximum_bytes_billed == Some(0) {
                    return Err("Maximum bytes billed must be positive or unset".into());
                }
            }
            Engine::Snowflake => {
                if self.schema.trim().is_empty() || self.warehouse.trim().is_empty() {
                    return Err("Enter a Snowflake schema and warehouse".into());
                }
            }
        }
        Ok(())
    }
}
#[derive(Clone)]
pub struct Config {
    pub settings: Settings,
    pub token: String,
}
impl Drop for Config {
    fn drop(&mut self) {
        zeroize::Zeroize::zeroize(&mut self.token);
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn profiles_reject_embedded_credentials() {
        let mut settings = Settings {
            project: "project-id".into(),
            database: "analytics".into(),
            ..Default::default()
        };
        assert!(settings.validate().is_ok());
        for endpoint in [
            "https://user:secret@example.com",
            "https://example.com?token=secret",
            "http://example.com",
        ] {
            settings.endpoint = endpoint.into();
            assert!(settings.validate().is_err());
        }
    }
}
