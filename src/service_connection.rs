//! Portable saved settings for HTTPS SQL services. Secrets remain session-only.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Engine {
    ClickHouse,
    Libsql,
    CloudflareD1,
}
impl Engine {
    pub fn label(self) -> &'static str {
        match self {
            Self::ClickHouse => "ClickHouse",
            Self::Libsql => "libSQL",
            Self::CloudflareD1 => "Cloudflare D1",
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Settings {
    pub engine: Engine,
    pub endpoint: String,
    pub database: String,
    pub username: String,
    pub account_id: String,
}
impl Settings {
    pub fn new(engine: Engine) -> Self {
        Self {
            engine,
            endpoint: match engine {
                Engine::ClickHouse => "https://localhost:8443",
                Engine::Libsql => "",
                Engine::CloudflareD1 => "https://api.cloudflare.com/client/v4",
            }
            .into(),
            database: if engine == Engine::ClickHouse {
                "default"
            } else {
                ""
            }
            .into(),
            username: if engine == Engine::ClickHouse {
                "default"
            } else {
                ""
            }
            .into(),
            account_id: String::new(),
        }
    }
    pub fn validate(&self) -> Result<(), String> {
        let endpoint = self.endpoint.trim();
        if endpoint.is_empty() {
            return Err("Enter the service endpoint URL.".into());
        }
        let (_, rest) = endpoint
            .split_once("://")
            .ok_or("Enter a complete HTTPS endpoint URL.")?;
        let authority = rest.split('/').next().unwrap_or_default();
        if authority.is_empty()
            || authority.contains('@')
            || endpoint.contains(['?', '#'])
            || endpoint.chars().any(char::is_control)
        {
            return Err("Endpoint URLs cannot contain embedded credentials, query parameters, fragments, or control characters.".into());
        }
        if self.engine == Engine::CloudflareD1 {
            for (name, value) in [
                ("Account ID", &self.account_id),
                ("Database ID", &self.database),
            ] {
                if value.is_empty()
                    || !value
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                {
                    return Err(format!(
                        "{name} must contain only letters, numbers, and hyphens."
                    ));
                }
            }
        }
        Ok(())
    }
    pub fn with_secret(&self, secret: String) -> Config {
        Config {
            settings: self.clone(),
            secret,
        }
    }
    pub fn label(&self) -> String {
        format!("{} · {}", self.engine.label(), self.endpoint)
    }
}
#[derive(Clone)]
pub struct Config {
    pub settings: Settings,
    pub secret: String,
}
impl Config {
    pub fn validate(&self) -> Result<(), String> {
        self.settings.validate()
    }
}

impl Drop for Config {
    fn drop(&mut self) {
        use zeroize::Zeroize;
        self.secret.zeroize();
    }
}
