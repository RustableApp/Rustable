//! Portable SQL Server profile. Native TLS identity verification is mandatory.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Settings {
    pub host: String,
    pub port: u16,
    pub database: String,
    pub username: String,
    pub root_certificate: Option<std::path::PathBuf>,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            host: "localhost".into(),
            port: 1433,
            database: "master".into(),
            username: String::new(),
            root_certificate: None,
        }
    }
}
impl Settings {
    pub fn validate(&self) -> Result<(), String> {
        if self.host.trim().is_empty() || self.host.contains(['/', '@', ';']) {
            return Err("Enter a SQL Server hostname, without a URL or connection string.".into());
        }
        if self.port == 0 {
            return Err("Enter a port between 1 and 65535.".into());
        }
        if self.database.trim().is_empty() {
            return Err("Enter a database name.".into());
        }
        if self.username.trim().is_empty() {
            return Err("Enter a SQL Server login name.".into());
        }
        Ok(())
    }
    pub fn label(&self) -> String {
        format!(
            "{}@{}:{}/{}",
            self.username, self.host, self.port, self.database
        )
    }
    pub fn with_password(&self, password: String) -> Config {
        Config {
            settings: self.clone(),
            password,
        }
    }
}
#[derive(Clone)]
pub struct Config {
    pub settings: Settings,
    pub password: String,
}
impl Drop for Config {
    fn drop(&mut self) {
        use zeroize::Zeroize;
        self.password.zeroize();
    }
}
