//! JDBC profiles have explicit runtime paths; no automatic unmanaged installation.
use serde::{Deserialize, Serialize};
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Engine {
    Oracle,
    Vertica,
    Dameng,
}
impl Engine {
    pub fn dialect(self) -> crate::sql::Dialect {
        match self {
            Self::Oracle | Self::Dameng => crate::sql::Dialect::Oracle,
            Self::Vertica => crate::sql::Dialect::Postgres,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Oracle => "Oracle",
            Self::Dameng => "Dameng DM8",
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
            Engine::Dameng => Self {
                engine,
                host: "127.0.0.1".into(),
                port: 5236,
                database: String::new(),
                tls: false,
                ..Self::default()
            },
            Engine::Vertica => Self {
                engine,
                port: 5433,
                database: String::new(),
                schema: "public".into(),
                ..Self::default()
            },
        }
    }
    pub fn schema_name(&self) -> String {
        if self.schema.is_empty() {
            self.username.to_uppercase()
        } else {
            self.schema.clone()
        }
    }
    pub fn scope(&self) -> std::borrow::Cow<'_, str> {
        if self.engine == Engine::Dameng {
            self.schema_name().into()
        } else {
            self.database.as_str().into()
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
        if self.engine == Engine::Dameng {
            if self.tls || !matches!(self.host.as_str(), "127.0.0.1" | "localhost") {
                return Err(
                    "Dameng DM8 preview requires a local endpoint on 127.0.0.1 without TLS".into(),
                );
            }
            if !self.database.is_empty() {
                return Err("Dameng DM8 uses a schema instead of a database name".into());
            }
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
        if self.engine != Engine::Dameng
            && (self.database.is_empty()
                || self.database.len() > 256
                || !self
                    .database
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_.-$".contains(&b)))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dameng_is_schema_scoped_and_loopback_only() {
        let mut settings = Settings::new(Engine::Dameng);
        settings.username = "analyst".into();
        assert_eq!(settings.port, 5236);
        assert_eq!(
            settings.engine.dialect(),
            crate::sql::Dialect::for_engine(settings.engine.label())
        );
        assert_eq!(settings.scope(), "ANALYST");
        settings.validate().unwrap();
        settings.schema = "MixedCase".into();
        assert_eq!(settings.scope(), "MixedCase");
        for host in [
            "remote.test",
            "127.0.0.1:5236",
            "localhost?x=1",
            "[127.0.0.1]",
        ] {
            settings.host = host.into();
            assert!(settings.validate().is_err());
        }
        settings.host = "localhost".into();
        settings.tls = true;
        assert!(settings.validate().is_err());
        settings.tls = false;
        settings.database = "ignored".into();
        assert!(settings.validate().is_err());
    }
}
