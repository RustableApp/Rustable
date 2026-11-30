//! Local DuckDB settings. Extensions are never installed automatically.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Settings {
    pub path: std::path::PathBuf,
    pub read_only: bool,
    pub external_access: bool,
}
impl Settings {
    pub fn validate(&self) -> Result<(), String> {
        if self.path.as_os_str().is_empty() {
            return Err("Choose a DuckDB file.".into());
        }
        if self.path.to_str() == Some(":memory:") && self.read_only {
            return Err("An in-memory DuckDB database cannot be opened read-only.".into());
        }
        Ok(())
    }
}
