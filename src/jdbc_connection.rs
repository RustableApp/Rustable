//! JDBC profiles have explicit runtime paths; no automatic unmanaged installation.
use serde::{Deserialize, Serialize};
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Engine {
    Oracle,
    Vertica,
}
impl Engine {
    pub fn label(self) -> &'static str {
        match self {
            Self::Oracle => "Oracle",
            Self::Vertica => "Vertica",
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub engine: Engine,
    pub host: String,
    pub port: u16,
    pub database: String,
    pub schema: String,
    pub username: String,
    pub tls: bool,
    /// Empty uses a bundled runtime, or JAVA_HOME in a development build.
    pub java_path: String,
    /// Empty uses the bundled bridge/driver, or tools/jdbc/target in development.
    pub driver_jar: String,
    pub bridge_jar: String,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            engine: Engine::Oracle,
            host: "localhost".into(),
            port: 2484,
            database: "FREEPDB1".into(),
            schema: String::new(),
            username: String::new(),
            tls: true,
            java_path: String::new(),
            driver_jar: String::new(),
            bridge_jar: String::new(),
        }
    }
}
impl Settings {
    pub fn new(engine: Engine) -> Self {
        match engine {
            Engine::Oracle => Self::default(),
            Engine::Vertica => Self {
                engine,
                port: 5433,
                database: String::new(),
                schema: "public".into(),
                ..Self::default()
            },
        }
    }
    pub fn with_password(&self, password: String) -> Config {
        Config {
            settings: self.clone(),
            password,
        }
    }
    pub fn validate(&self) -> Result<(), String> {
        if self.host.is_empty()
            || self.host.len() > 253
            || self
                .host
                .chars()
                .any(|c| c.is_whitespace() || "/?#@;()\\=".contains(c))
            || self.port == 0
        {
            return Err("Enter a valid database host and port".into());
        }
        if !self.tls
            && self.host != "localhost"
            && !self
                .host
                .trim_matches(['[', ']'])
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
        {
            return Err("Oracle and Vertica require verified TLS; plaintext is only available for loopback test databases".into());
        }
        if self.database.is_empty()
            || self.database.len() > 256
            || !self
                .database
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.-$".contains(&b))
        {
            return Err("Enter a valid Oracle service name or Vertica database name".into());
        }
        if self.schema.contains('\\') {
            return Err(
                "Schema names containing backslashes are not supported by this JDBC connection"
                    .into(),
            );
        }
        if self.username.is_empty()
            || self.username.len() > 256
            || self
                .username
                .chars()
                .chain(self.schema.chars())
                .any(char::is_control)
        {
            return Err("Enter a valid database username/schema".into());
        }
        for path in [&self.java_path, &self.bridge_jar, &self.driver_jar] {
            if !path.is_empty() && !std::path::Path::new(path).is_absolute() {
                return Err("Java and JDBC JAR overrides must be absolute paths".into());
            }
        }
        Ok(())
    }
}
#[derive(Clone)]
pub struct Config {
    pub settings: Settings,
    pub password: String,
}
impl Drop for Config {
    fn drop(&mut self) {
        zeroize::Zeroize::zeroize(&mut self.password);
    }
}
