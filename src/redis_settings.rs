//! Saved Redis settings contain no credentials.
use serde::{Deserialize, Serialize};
use std::{path::PathBuf, time::Duration};

/// A logical database endpoint mapped to an existing local TCP forward.
/// Keep the logical hostname for TLS SNI, verification and Cluster routing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct PortForward {
    pub host: String,
    pub port: u16,
    pub local_port: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TlsMode {
    VerifyFull,
    Require,
    Disable,
}
impl TlsMode {
    pub fn from_flags(tls: bool, verify: bool) -> Self {
        if !tls {
            Self::Disable
        } else if verify {
            Self::VerifyFull
        } else {
            Self::Require
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::VerifyFull => "Verify full",
            Self::Require => "Require TLS (unverified)",
            Self::Disable => "Disabled (unencrypted)",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SentinelSeed {
    pub host: String,
    pub port: u16,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Sentinel {
    pub service: String,
    pub seeds: Vec<SentinelSeed>,
    pub username: String,
    pub tls: bool,
    /// Independent from encryption; absent in legacy profiles means verified TLS.
    pub verify_tls: bool,
    pub root_certificate: Option<PathBuf>,
    pub client_certificate: Option<PathBuf>,
    pub client_key: Option<PathBuf>,
    pub remember_password: bool,
}
impl Default for Sentinel {
    fn default() -> Self {
        Self {
            service: "mymaster".into(),
            seeds: vec![SentinelSeed {
                host: "localhost".into(),
                port: 26379,
            }],
            username: String::new(),
            tls: true,
            verify_tls: true,
            root_certificate: None,
            client_certificate: None,
            client_key: None,
            remember_password: false,
        }
    }
}
impl Sentinel {
    fn validate(&self) -> Result<(), String> {
        validate_identity(self.tls, &self.client_certificate, &self.client_key)?;
        if self.service.trim().is_empty() || self.service.len() > 256 || self.service.contains('\0')
        {
            return Err(
                "Enter a Sentinel service name of 1–256 bytes without NUL characters.".into(),
            );
        }
        if self.seeds.is_empty() || self.seeds.len() > 8 {
            return Err("Configure 1–8 Sentinel addresses.".into());
        }
        let mut seen = std::collections::HashSet::new();
        for seed in &self.seeds {
            if seed.host.trim().is_empty()
                || seed.host.len() > 1024
                || seed.host.contains('\0')
                || seed.port == 0
            {
                return Err("Each Sentinel needs a host and a port between 1 and 65535.".into());
            }
            if !seen.insert((&seed.host, seed.port)) {
                return Err("Remove duplicate Sentinel addresses.".into());
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Settings {
    pub host: String,
    pub port: u16,
    pub database: u32,
    pub cluster: bool,
    pub ssh: Option<crate::connection_profiles::SshOptions>,
    pub cluster_seeds: Vec<SentinelSeed>,
    pub port_forwards: Vec<PortForward>,
    pub sentinel: Option<Sentinel>,
    pub username: String,
    pub tls: bool,
    /// Independent from encryption; absent in legacy profiles means verified TLS.
    pub verify_tls: bool,
    pub root_certificate: Option<PathBuf>,
    pub client_certificate: Option<PathBuf>,
    pub client_key: Option<PathBuf>,
    pub connect_timeout: Duration,
    pub read_timeout: Duration,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            host: "localhost".into(),
            port: 6379,
            database: 0,
            cluster: false,
            ssh: None,
            cluster_seeds: Vec::new(),
            port_forwards: Vec::new(),
            sentinel: None,
            username: String::new(),
            tls: true,
            verify_tls: true,
            root_certificate: None,
            client_certificate: None,
            client_key: None,
            connect_timeout: Duration::from_secs(5),
            read_timeout: Duration::from_secs(5),
        }
    }
}
impl Settings {
    pub fn tls_mode(&self) -> TlsMode {
        TlsMode::from_flags(self.tls, self.verify_tls)
    }
    #[cfg(any(test, not(target_arch = "wasm32")))]
    pub fn forwarded_endpoint(&self) -> Option<std::net::SocketAddr> {
        self.port_forwards
            .iter()
            .find(|forward| forward.host == self.host && forward.port == self.port)
            .map(|forward| std::net::SocketAddr::from(([127, 0, 0, 1], forward.local_port)))
    }
    pub fn validate(&self) -> Result<(), String> {
        if self.port_forwards.len() > 16 {
            return Err("Configure at most 16 port forwards.".into());
        }
        if self.ssh.is_some() && !self.port_forwards.is_empty() {
            return Err("Choose built-in SSH or existing local port forwards, not both.".into());
        }
        let mut forwards = std::collections::HashSet::new();
        for forward in &self.port_forwards {
            if forward.host.trim().is_empty()
                || forward.host.len() > 253
                || forward.host.chars().any(|c| {
                    c.is_whitespace() || c.is_control() || matches!(c, '/' | '\\' | '@' | '#' | '?')
                })
                || forward.port == 0
                || forward.local_port == 0
            {
                return Err(
                    "Each port forward needs a database host, database port and local port.".into(),
                );
            }
            if !forwards.insert((&forward.host, forward.port)) {
                return Err(
                    "Remove duplicate port forwards for the same database endpoint.".into(),
                );
            }
        }
        if let Some(ssh) = &self.ssh
            && ssh.host.trim().is_empty()
        {
            return Err("Enter an SSH gateway host.".into());
        }
        validate_identity(self.tls, &self.client_certificate, &self.client_key)?;
        if let Some(sentinel) = &self.sentinel {
            if self.cluster {
                return Err("Choose either Cluster or Sentinel deployment.".into());
            }
            sentinel.validate()?;
        }
        if self.cluster {
            if self.cluster_seeds.len() > 7 {
                return Err("Configure at most seven alternate Cluster seeds.".into());
            }
            let mut seen = std::collections::HashSet::new();
            seen.insert((self.host.as_str(), self.port));
            for seed in &self.cluster_seeds {
                if seed.host.is_empty()
                    || seed.host.len() > 253
                    || seed.port == 0
                    || seed.host.chars().any(|c| {
                        c.is_whitespace()
                            || c.is_control()
                            || matches!(c, '/' | '\\' | '@' | '#' | '?')
                    })
                    || (seed.host.contains(':') && seed.host.parse::<std::net::Ipv6Addr>().is_err())
                {
                    return Err("Each alternate Cluster seed needs a host name or IP address and a valid port.".into());
                }
                if !seen.insert((seed.host.as_str(), seed.port)) {
                    return Err("Remove duplicate Cluster seed addresses.".into());
                }
            }
        }
        if self.cluster && self.database != 0 {
            return Err("Redis Cluster only supports database zero.".into());
        }
        if self.sentinel.is_none() && self.host.trim().is_empty() {
            return Err("Enter a Redis host.".into());
        }
        if self.sentinel.is_none() && self.port == 0 {
            return Err("Redis port must be between 1 and 65535.".into());
        }
        for (name, timeout) in [
            ("Connect", self.connect_timeout),
            ("Read", self.read_timeout),
        ] {
            if timeout.is_zero() || timeout > Duration::from_secs(300) {
                return Err(format!(
                    "{name} timeout must be greater than zero and at most 300 seconds."
                ));
            }
        }
        Ok(())
    }
}

// Test-only file overrides keep live SSH fixtures out of the user's trust store.
// Gateway, identity, forwarding and verification still use the production path.
#[cfg(all(test, unix, not(target_arch = "wasm32")))]
thread_local! {
    static SSH_TEST_FILES: std::cell::RefCell<Option<(PathBuf, PathBuf)>> = const { std::cell::RefCell::new(None) };
}
#[cfg(all(test, unix, not(target_arch = "wasm32")))]
pub(crate) fn with_ssh_test_files<T>(
    known_hosts: PathBuf,
    config: PathBuf,
    run: impl FnOnce() -> T,
) -> T {
    struct Restore(Option<(PathBuf, PathBuf)>);
    impl Drop for Restore {
        fn drop(&mut self) {
            SSH_TEST_FILES.with(|files| *files.borrow_mut() = self.0.take());
        }
    }
    let _restore = Restore(SSH_TEST_FILES.with(|files| files.replace(Some((known_hosts, config)))));
    run()
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn start_tunnel(
    settings: &Settings,
    cancelled: &std::sync::atomic::AtomicBool,
) -> Result<Option<crate::ssh_tunnel::Tunnel>, String> {
    settings
        .ssh
        .as_ref()
        .map(|ssh| {
            let config = crate::ssh_tunnel::Config {
                host: ssh.host.clone(),
                port: ssh.port,
                user: ssh.user.clone(),
                identity_file: ssh.identity_file.clone(),
                known_hosts_file: None,
                config_file: ssh.ignore_config.then(|| PathBuf::from("/dev/null")),
                remote_host: settings.host.clone(),
                remote_port: settings.port,
            };
            #[cfg(all(test, unix))]
            let config = SSH_TEST_FILES.with(|files| {
                let mut config = config;
                if let Some((known_hosts, file)) = files.borrow().as_ref() {
                    config.known_hosts_file = Some(known_hosts.clone());
                    config.config_file = Some(file.clone());
                }
                config
            });
            crate::ssh_tunnel::Tunnel::start(&config, cancelled)
        })
        .transpose()
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn read_pem(path: &std::path::Path, label: &str) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|file| file.take(1024 * 1024 + 1).read_to_end(&mut bytes))
        .map_err(|e| format!("Cannot read Redis {label}: {e}"))?;
    if bytes.len() > 1024 * 1024 {
        return Err(format!("Redis {label} exceeds the 1 MiB limit."));
    }
    Ok(bytes)
}

fn validate_identity(
    tls: bool,
    certificate: &Option<PathBuf>,
    key: &Option<PathBuf>,
) -> Result<(), String> {
    if certificate.is_some() != key.is_some() {
        return Err("Configure both the Redis client certificate and private key.".into());
    }
    if !tls && certificate.is_some() {
        return Err("Redis client certificates require verified TLS.".into());
    }
    if certificate
        .iter()
        .chain(key.iter())
        .any(|p| p.as_os_str().is_empty())
    {
        return Err("Redis client certificate and key paths cannot be empty.".into());
    }
    Ok(())
}

// Live tests supply disposable ports. Port zero when absent keeps shared mock
// settings construction harmless and never targets a user's local Redis.
#[cfg(test)]
pub(crate) fn fixture_port(tls: bool) -> u16 {
    std::env::var(if tls {
        "RUSTABLE_REDIS_TLS_PORT"
    } else {
        "RUSTABLE_REDIS_TEST_PORT"
    })
    .map(|port| port.parse().expect("valid disposable fixture port"))
    .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn client_identity_requires_verified_tls_and_paired_paths() {
        let mut settings: Settings = serde_json::from_str(r#"{"host":"legacy"}"#).unwrap();
        assert!(settings.client_certificate.is_none());
        assert!(settings.client_key.is_none());
        settings.client_certificate = Some("client.pem".into());
        assert!(settings.validate().unwrap_err().contains("both"));
        settings.client_key = Some("client.key".into());
        assert!(settings.validate().is_ok());
        let encoded = serde_json::to_string(&settings).unwrap();
        assert_eq!(
            serde_json::from_str::<Settings>(&encoded).unwrap(),
            settings
        );
        settings.tls = false;
        assert!(settings.validate().unwrap_err().contains("verified TLS"));
        settings.tls = true;
        settings.sentinel = Some(Sentinel {
            client_key: Some("sentinel.key".into()),
            ..Default::default()
        });
        assert!(settings.validate().unwrap_err().contains("both"));
        settings.sentinel.as_mut().unwrap().client_certificate = Some("sentinel.pem".into());
        assert!(settings.validate().is_ok());
        settings.sentinel.as_mut().unwrap().tls = false;
        assert!(settings.validate().unwrap_err().contains("verified TLS"));
    }

    #[test]
    fn cluster_seed_profiles_are_bounded_validated_and_backward_compatible() {
        let old: Settings = serde_json::from_str(r#"{"cluster":true,"host":"legacy"}"#).unwrap();
        assert!(old.cluster_seeds.is_empty());
        let mut settings = Settings {
            cluster: true,
            cluster_seeds: vec![SentinelSeed {
                host: "alternate".into(),
                port: 6379,
            }],
            ..Default::default()
        };
        assert!(settings.validate().is_ok());
        assert_eq!(
            serde_json::from_str::<Settings>(&serde_json::to_string(&settings).unwrap()).unwrap(),
            settings
        );
        settings.cluster_seeds[0].host = settings.host.clone();
        assert!(settings.validate().unwrap_err().contains("duplicate"));
        settings.cluster_seeds[0].host = "redis://unsafe".into();
        assert!(settings.validate().is_err());
        settings.cluster_seeds = (0..8)
            .map(|i| SentinelSeed {
                host: format!("seed-{i}"),
                port: 6379,
            })
            .collect();
        assert!(settings.validate().is_err());
    }
    #[test]
    fn sentinel_settings_are_bounded_separate_from_data_auth_and_backward_compatible() {
        let old: Settings = serde_json::from_str(r#"{"host":"legacy","database":4}"#).unwrap();
        assert!(old.sentinel.is_none());
        let mut settings = Settings {
            host: String::new(),
            port: 0,
            database: 4,
            username: "data-user".into(),
            sentinel: Some(Sentinel {
                username: "discovery-user".into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert!(settings.validate().is_ok());
        let encoded = serde_json::to_string(&settings).unwrap();
        assert_eq!(
            serde_json::from_str::<Settings>(&encoded).unwrap(),
            settings
        );
        settings.cluster = true;
        assert!(settings.validate().is_err());
        settings.cluster = false;
        let sentinel = settings.sentinel.as_mut().unwrap();
        sentinel.seeds.push(sentinel.seeds[0].clone());
        assert!(settings.validate().unwrap_err().contains("duplicate"));
        settings.sentinel.as_mut().unwrap().seeds.clear();
        assert!(settings.validate().is_err());
        settings.sentinel = Some(Sentinel::default());
        settings.sentinel.as_mut().unwrap().service = "a".repeat(257);
        assert!(settings.validate().is_err());
    }
    #[test]
    fn old_profiles_remain_standalone_and_cluster_requires_database_zero() {
        let mut settings: Settings =
            serde_json::from_str(r#"{"host":"redis.example","database":2}"#).unwrap();
        assert!(!settings.cluster);
        assert!(settings.validate().is_ok());
        settings.cluster = true;
        assert!(settings.validate().unwrap_err().contains("database zero"));
        settings.database = 0;
        assert!(settings.validate().is_ok());
        let restored: Settings =
            serde_json::from_str(&serde_json::to_string(&settings).unwrap()).unwrap();
        assert_eq!(restored, settings);
    }
}

#[cfg(test)]
mod tls_policy_tests {
    use super::*;
    #[test]
    fn legacy_profiles_preserve_encryption_and_verification() {
        for tls in [false, true] {
            let profile: Settings =
                serde_json::from_value(serde_json::json!({"tls": tls, "sentinel": {"tls": tls}}))
                    .unwrap();
            assert_eq!(profile.tls, tls);
            assert!(profile.verify_tls);
            assert!(profile.sentinel.as_ref().unwrap().verify_tls);
            assert_eq!(profile.sentinel.as_ref().unwrap().tls, tls);
        }
        let profile = Settings {
            verify_tls: false,
            port_forwards: vec![PortForward {
                host: "db.example.test".into(),
                port: 6379,
                local_port: 16379,
            }],
            ..Default::default()
        };
        let restored: Settings =
            serde_json::from_str(&serde_json::to_string(&profile).unwrap()).unwrap();
        assert_eq!(restored, profile);
        assert_eq!(restored.tls_mode(), TlsMode::Require);
        assert_eq!(Settings::default().tls_mode(), TlsMode::VerifyFull);
    }
    #[test]
    fn forwards_are_exact_bounded_and_do_not_override_other_nodes() {
        let mut settings = Settings {
            host: "db.example.test".into(),
            port_forwards: vec![PortForward {
                host: "db.example.test".into(),
                port: 6379,
                local_port: 16379,
            }],
            ..Default::default()
        };
        settings.validate().unwrap();
        assert_eq!(
            settings.forwarded_endpoint().unwrap().to_string(),
            "127.0.0.1:16379"
        );
        settings.host = "other.example.test".into();
        assert!(settings.forwarded_endpoint().is_none());
        settings
            .port_forwards
            .push(settings.port_forwards[0].clone());
        assert!(settings.validate().unwrap_err().contains("duplicate"));
        settings.port_forwards.pop();
        settings.port_forwards[0].local_port = 0;
        assert!(settings.validate().is_err());
        settings.port_forwards[0].local_port = 16379;
        settings.ssh = Some(Default::default());
        assert!(settings.validate().unwrap_err().contains("not both"));
    }
}
