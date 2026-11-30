//! Persisted document connection settings. Authentication secrets are session-only.
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Engine {
    Elasticsearch,
    MongoDb,
}
impl Engine {
    pub fn label(self) -> &'static str {
        match self {
            Self::Elasticsearch => "Elasticsearch",
            Self::MongoDb => "MongoDB",
        }
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Authentication {
    #[default]
    None,
    Password,
    ApiKey,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub engine: Engine,
    pub endpoint: String,
    pub database: String,
    pub username: String,
    pub auth_database: String,
    pub authentication: Authentication,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            engine: Engine::Elasticsearch,
            endpoint: "https://localhost:9200".into(),
            database: String::new(),
            username: String::new(),
            auth_database: "admin".into(),
            authentication: Authentication::None,
        }
    }
}
impl Settings {
    pub fn for_engine(engine: Engine) -> Self {
        match engine {
            Engine::Elasticsearch => Self::default(),
            Engine::MongoDb => Self {
                engine,
                endpoint: "mongodb://localhost:27017/?tls=true".into(),
                database: "test".into(),
                ..Self::default()
            },
        }
    }
    pub fn validate(&self) -> Result<(), String> {
        if self.endpoint.trim() != self.endpoint || self.endpoint.chars().any(char::is_control) {
            return Err("Endpoint must not contain whitespace or control characters".into());
        }
        let (scheme, rest) = self
            .endpoint
            .split_once("://")
            .ok_or("Enter a complete endpoint URL")?;
        let allowed = match self.engine {
            Engine::Elasticsearch => matches!(scheme, "https" | "http"),
            Engine::MongoDb => matches!(scheme, "mongodb" | "mongodb+srv"),
        };
        if !allowed {
            return Err(format!("Invalid URL scheme for {}", self.engine.label()));
        }
        let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
        if authority.is_empty() || authority.contains('@') {
            return Err(
                "Enter a host without embedded credentials; use the authentication fields".into(),
            );
        }
        if rest.contains('#') {
            return Err("Endpoint fragments are not supported".into());
        }
        if self.engine == Engine::Elasticsearch && rest.contains('?') {
            return Err("Elasticsearch endpoint must not contain query parameters".into());
        }
        if self.engine == Engine::MongoDb {
            if self.database.trim().is_empty()
                || self
                    .database
                    .chars()
                    .any(|c| c.is_control() || "/\\. \"$".contains(c))
            {
                return Err("Enter a valid MongoDB database name".into());
            }
            if self.authentication == Authentication::ApiKey {
                return Err(
                    "MongoDB uses a username and password, not an Elasticsearch API key".into(),
                );
            }
            // Keep secrets out of persisted URI options and never bypass identity verification.
            for pair in rest
                .split_once('?')
                .map(|(_, q)| q)
                .unwrap_or("")
                .split('&')
            {
                let key = pair.split('=').next().unwrap_or("").to_ascii_lowercase();
                if key.contains('%')
                    || matches!(
                        key.as_str(),
                        "password"
                            | "authmechanismproperties"
                            | "tlsallowinvalidcertificates"
                            | "tlsallowinvalidhostnames"
                            | "tlsinsecure"
                            | "sslallowinvalidcertificates"
                            | "sslallowinvalidhostnames"
                    )
                {
                    return Err("This URI option is not supported; keep credentials in authentication fields and TLS identity verification enabled".into());
                }
            }
        }
        if self.authentication == Authentication::Password && self.username.trim().is_empty() {
            return Err("Enter an authentication username".into());
        }
        Ok(())
    }
}
/// Deliberately has neither Debug nor Serialize implementations.
#[derive(Clone, Default)]
pub struct Credentials {
    pub secret: String,
}
impl Drop for Credentials {
    fn drop(&mut self) {
        zeroize::Zeroize::zeroize(&mut self.secret);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn credentials_cannot_hide_in_persisted_endpoints() {
        for endpoint in [
            "https://user:secret@example.com",
            "https://example.com?api_key=secret",
            "https://example.com/#secret",
        ] {
            assert!(
                Settings {
                    endpoint: endpoint.into(),
                    ..Default::default()
                }
                .validate()
                .is_err()
            );
        }
        let mut mongo = Settings::for_engine(Engine::MongoDb);
        assert!(mongo.validate().is_ok());
        mongo.endpoint = "mongodb://localhost/?tlsAllowInvalidCertificates=true".into();
        assert!(mongo.validate().is_err());
        mongo.endpoint =
            "mongodb://localhost/?authMechanismProperties=AWS_SESSION_TOKEN:secret".into();
        assert!(mongo.validate().is_err());
    }
}
