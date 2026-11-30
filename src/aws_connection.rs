//! AWS connection settings and ephemeral credentials shared by regional services.
use serde::{Deserialize, Serialize};
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Service {
    DynamoDb,
    Athena,
}
impl Service {
    pub fn signing_name(self) -> &'static str {
        match self {
            Self::DynamoDb => "dynamodb",
            Self::Athena => "athena",
        }
    }
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Authentication {
    #[default]
    Manual,
    Profile {
        name: String,
    },
    DefaultChain,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub service: Service,
    pub authentication: Authentication,
    pub region: String,
    /// Empty uses the regional AWS endpoint. Custom endpoints must be HTTPS,
    /// except explicit local emulator endpoints.
    pub endpoint: String,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            service: Service::DynamoDb,
            authentication: Authentication::Manual,
            region: "us-east-1".into(),
            endpoint: String::new(),
        }
    }
}
impl Settings {
    pub fn validate(&self) -> Result<(), String> {
        if let Authentication::Profile { name } = &self.authentication
            && (name.trim().is_empty() || name.len() > 256 || name.chars().any(char::is_control))
        {
            return Err(
                "Enter an AWS profile name (up to 256 bytes, without control characters)".into(),
            );
        }
        if self.region.len() < 5
            || self.region.len() > 64
            || !self
                .region
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        {
            return Err("Enter a valid AWS region, such as us-east-1".into());
        }
        if self.endpoint.chars().any(char::is_whitespace) {
            return Err("AWS endpoint cannot contain whitespace".into());
        }
        if !self.endpoint.is_empty() {
            let (scheme, rest) = self
                .endpoint
                .split_once("://")
                .ok_or("Enter a complete AWS endpoint URL")?;
            let authority = rest.trim_end_matches('/');
            if !matches!(scheme, "https" | "http")
                || authority.is_empty()
                || authority.contains(['/', '?', '#', '@', '%'])
            {
                return Err(
                    "AWS endpoint must be a root URL without credentials, path, query, or fragment"
                        .into(),
                );
            }
            if scheme == "http" {
                let host = if authority.starts_with('[') {
                    authority
                        .split(']')
                        .next()
                        .unwrap_or("")
                        .trim_start_matches('[')
                } else {
                    authority.split(':').next().unwrap_or("")
                };
                if host != "localhost"
                    && !host
                        .parse::<std::net::IpAddr>()
                        .is_ok_and(|ip| ip.is_loopback())
                {
                    return Err("AWS endpoints require HTTPS except for loopback emulators".into());
                }
            }
        }
        Ok(())
    }
    pub fn endpoint_url(&self) -> String {
        if !self.endpoint.is_empty() {
            return self.endpoint.clone();
        }
        let suffix = if self.region.starts_with("cn-") {
            "amazonaws.com.cn"
        } else {
            "amazonaws.com"
        };
        format!(
            "https://{}.{}.{suffix}/",
            self.service.signing_name(),
            self.region
        )
    }
}
/// All fields intentionally lack Debug/serde; callers may use the OS credential store.
#[derive(Clone, Default)]
pub struct Credentials {
    pub access_key_id: String,
    pub secret_access_key: String,
    pub session_token: String,
}
impl Credentials {
    pub fn validate(&self) -> Result<(), String> {
        if self.access_key_id.is_empty()
            || !self
                .access_key_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric())
        {
            return Err("Enter a valid AWS access key ID".into());
        }
        if self.secret_access_key.is_empty()
            || self.secret_access_key.chars().any(char::is_whitespace)
        {
            return Err("Enter an AWS secret access key".into());
        }
        if self.session_token.chars().any(char::is_whitespace) {
            return Err("AWS session token cannot contain whitespace".into());
        }
        Ok(())
    }
}
impl Drop for Credentials {
    fn drop(&mut self) {
        use zeroize::Zeroize;
        self.access_key_id.zeroize();
        self.secret_access_key.zeroize();
        self.session_token.zeroize();
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AthenaSettings {
    pub aws: Settings,
    pub catalog: String,
    pub database: String,
    pub workgroup: String,
    /// Empty delegates results storage/encryption to the selected workgroup.
    pub output_location: String,
    /// Disabled by default: reuse can return older data and must be explicit.
    pub reuse_minutes: Option<u16>,
}
impl Default for AthenaSettings {
    fn default() -> Self {
        Self {
            aws: Settings {
                service: Service::Athena,
                ..Default::default()
            },
            catalog: "AwsDataCatalog".into(),
            database: "default".into(),
            workgroup: "primary".into(),
            output_location: String::new(),
            reuse_minutes: None,
        }
    }
}
impl AthenaSettings {
    pub fn validate(&self) -> Result<(), String> {
        self.aws.validate()?;
        if self.aws.service != Service::Athena {
            return Err("Choose an Athena AWS service".into());
        }
        if self.catalog.is_empty()
            || self.database.is_empty()
            || self.catalog.len() > 256
            || self.database.len() > 256
            || self
                .catalog
                .chars()
                .chain(self.database.chars())
                .any(char::is_control)
        {
            return Err("Enter an Athena catalog and database".into());
        }
        if self.workgroup.is_empty()
            || self.workgroup.len() > 128
            || !self
                .workgroup
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        {
            return Err("Enter a valid Athena workgroup".into());
        }
        if !self.output_location.is_empty()
            && (!self.output_location.starts_with("s3://")
                || self.output_location.len() < 7
                || self.output_location.chars().any(char::is_whitespace)
                || self.output_location.contains(['?', '#', '@']))
        {
            return Err(
                "Output location must be an S3 bucket URL, or empty to use workgroup settings"
                    .into(),
            );
        }
        if self.reuse_minutes.is_some_and(|m| m == 0 || m > 10_080) {
            return Err("Result reuse age must be between 1 and 10,080 minutes".into());
        }
        Ok(())
    }
}
#[derive(Clone)]
pub struct AthenaConfig {
    pub settings: AthenaSettings,
    pub credentials: Credentials,
}
