//! Cassandra connection identity; password remains in the platform credential store.
use serde::{Deserialize, Serialize};
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub host: String,
    pub port: u16,
    pub keyspace: String,
    pub username: String,
    pub tls: bool,
    pub ca_file: String,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            host: "localhost".into(),
            port: 9042,
            keyspace: String::new(),
            username: String::new(),
            tls: true,
            ca_file: String::new(),
        }
    }
}
impl Settings {
    pub fn validate(&self) -> Result<(), String> {
        if self.host.trim().is_empty()
            || self
                .host
                .chars()
                .any(|c| c.is_whitespace() || matches!(c, '/' | '@' | '?' | '#'))
        {
            return Err("Enter a Cassandra host without credentials or a URL scheme".into());
        }
        if self.port == 0 {
            return Err("Port must be between 1 and 65535".into());
        }
        if self.keyspace.trim().is_empty()
            || self.keyspace.len() > 256
            || self.keyspace.chars().any(char::is_control)
        {
            return Err(
                "Enter a keyspace name without control characters (up to 256 bytes)".into(),
            );
        }
        if self.username.chars().any(char::is_control) {
            return Err("Username cannot contain control characters".into());
        }
        Ok(())
    }

    pub fn address(&self) -> String {
        if self.host.contains(':') && !self.host.starts_with('[') {
            format!("[{}]:{}", self.host, self.port)
        } else {
            format!("{}:{}", self.host, self.port)
        }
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
