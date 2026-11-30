//! Distinct PostgreSQL-protocol products, never aliases for PostgreSQL catalogs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Engine {
    Redshift,
    Cockroach,
    Greenplum,
}
impl Engine {
    pub fn label(self) -> &'static str {
        match self {
            Self::Redshift => "Amazon Redshift",
            Self::Cockroach => "CockroachDB",
            Self::Greenplum => "Greenplum",
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Settings {
    pub engine: Engine,
    pub connection: crate::connection_profiles::PostgresProfile,
}
impl Settings {
    pub fn new(engine: Engine) -> Self {
        let mut connection = crate::connection_profiles::PostgresProfile::default();
        match engine {
            Engine::Redshift => {
                connection.port = 5439;
                connection.database = "dev".into();
                connection.user = String::new();
            }
            Engine::Cockroach => {
                connection.port = 26257;
                connection.database = "defaultdb".into();
                connection.user = "root".into();
            }
            Engine::Greenplum => {
                connection.database = "postgres".into();
                connection.user = "gpadmin".into();
            }
        }
        Self { engine, connection }
    }
    pub fn validate(&self) -> Result<(), String> {
        if self.connection.host.trim().is_empty()
            || self.connection.database.trim().is_empty()
            || self.connection.user.trim().is_empty()
            || self.connection.port == 0
        {
            return Err("Enter a hostname, valid port, database, and username.".into());
        }
        Ok(())
    }
    pub fn label(&self) -> String {
        format!(
            "{} · {}@{}:{}/{}",
            self.engine.label(),
            self.connection.user,
            self.connection.host,
            self.connection.port,
            self.connection.database
        )
    }
    pub fn with_password(&self, password: String) -> Config {
        Config {
            engine: self.engine,
            connection: self.connection.with_password(password),
        }
    }
}
#[derive(Clone)]
pub struct Config {
    pub engine: Engine,
    pub connection: crate::connection::PostgresConfig,
}
impl Drop for Config {
    fn drop(&mut self) {
        use zeroize::Zeroize;
        self.connection.password.zeroize();
    }
}
