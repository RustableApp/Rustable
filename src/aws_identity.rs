//! Worker-owned AWS identity discovery. Service calls never retry on refresh failure.
use crate::aws_connection::{Authentication, Credentials, Settings};
use aws_credential_types::provider::{ProvideCredentials, SharedCredentialsProvider};
use std::{
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant, SystemTime},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Cancelled,
    Timeout,
    Unavailable,
}
struct Cached {
    credentials: aws_credential_types::Credentials,
    refresh_at: Option<Instant>,
}
impl Cached {
    fn new(credentials: aws_credential_types::Credentials) -> Result<Self, Error> {
        let refresh_at = credentials
            .expiry()
            .map(|expiry| {
                let remaining = expiry
                    .duration_since(SystemTime::now())
                    .map_err(|_| Error::Unavailable)?;
                if remaining.is_zero() {
                    return Err(Error::Unavailable);
                }
                let advance = (remaining / 5).min(Duration::from_secs(60));
                Ok(Instant::now() + remaining.saturating_sub(advance))
            })
            .transpose()?;
        Ok(Self {
            credentials,
            refresh_at,
        })
    }
    fn fresh(&self) -> bool {
        self.refresh_at.is_none_or(|at| Instant::now() < at)
    }
    fn copy(&self) -> Credentials {
        Credentials {
            access_key_id: self.credentials.access_key_id().into(),
            secret_access_key: self.credentials.secret_access_key().into(),
            session_token: self.credentials.session_token().unwrap_or("").into(),
        }
    }
}
struct State {
    provider: Option<SharedCredentialsProvider>,
    cached: Option<Cached>,
}
pub struct Identity {
    manual: Option<Credentials>,
    settings: Settings,
    runtime: Option<tokio::runtime::Runtime>,
    state: Mutex<State>,
}
impl Identity {
    pub fn new(settings: &Settings, manual: Credentials) -> Result<Self, Error> {
        let is_manual = settings.authentication == Authentication::Manual;
        if is_manual {
            manual.validate().map_err(|_| Error::Unavailable)?;
        }
        let runtime = if is_manual {
            None
        } else {
            Some(
                tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(1)
                    .enable_all()
                    .build()
                    .map_err(|_| Error::Unavailable)?,
            )
        };
        Ok(Self {
            manual: is_manual.then_some(manual),
            settings: settings.clone(),
            runtime,
            state: Mutex::new(State {
                provider: None,
                cached: None,
            }),
        })
    }
    #[cfg(test)]
    pub(crate) fn test_provider(
        settings: &Settings,
        provider: impl ProvideCredentials + 'static,
    ) -> Self {
        let mut settings = settings.clone();
        settings.authentication = Authentication::DefaultChain;
        let identity = Self::new(&settings, Credentials::default()).unwrap();
        identity.state.lock().unwrap().provider = Some(SharedCredentialsProvider::new(provider));
        identity
    }
    pub fn resolve(&self, cancel: &AtomicBool) -> Result<Credentials, Error> {
        self.resolve_with_timeout(cancel, Duration::from_secs(30))
    }
    fn resolve_with_timeout(
        &self,
        cancel: &AtomicBool,
        timeout: Duration,
    ) -> Result<Credentials, Error> {
        if cancel.load(Ordering::Relaxed) {
            return Err(Error::Cancelled);
        }
        if let Some(manual) = &self.manual {
            return Ok(manual.clone());
        }
        let mut state = self.state.lock().map_err(|_| Error::Unavailable)?;
        if let Some(cached) = &state.cached
            && cached.fresh()
        {
            return Ok(cached.copy());
        }
        let runtime = self.runtime.as_ref().ok_or(Error::Unavailable)?;
        runtime.block_on(async {
            let load = async {
                if state.provider.is_none() {
                    let region = aws_types::region::Region::new(self.settings.region.clone());
                    let config = aws_config::provider_config::ProviderConfig::default()
                        .with_region(Some(region.clone()))
                        .with_behavior_version(Some(aws_config::BehaviorVersion::latest()))
                        .with_retry_config(aws_config::retry::RetryConfig::standard().with_max_attempts(1));
                    let provider = match &self.settings.authentication {
                        Authentication::Profile { name } => SharedCredentialsProvider::new(
                            aws_config::profile::ProfileFileCredentialsProvider::builder().configure(&config).profile_name(name).build()),
                        Authentication::DefaultChain => SharedCredentialsProvider::new(
                            aws_config::default_provider::credentials::DefaultCredentialsChain::builder().configure(config).region(region).build().await),
                        Authentication::Manual => return Err(Error::Unavailable),
                    };
                    state.provider = Some(provider);
                }
                let credentials = state.provider.as_ref().ok_or(Error::Unavailable)?.provide_credentials().await.map_err(|_| Error::Unavailable)?;
                let cached = Cached::new(credentials)?;
                let copied = cached.copy();
                copied.validate().map_err(|_| Error::Unavailable)?;
                state.cached = Some(cached);
                Ok(copied)
            };
            match crate::backend_http::interruptible(tokio::time::timeout(timeout, load), cancel, Duration::ZERO).await {
                Err(_) => Err(Error::Cancelled),
                Ok(Err(_)) => Err(Error::Timeout),
                Ok(Ok(result)) => result,
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, atomic::AtomicUsize};
    #[derive(Debug)]
    struct Counter(Arc<AtomicUsize>);
    impl ProvideCredentials for Counter {
        fn provide_credentials<'a>(
            &'a self,
        ) -> aws_credential_types::provider::future::ProvideCredentials<'a>
        where
            Self: 'a,
        {
            aws_credential_types::provider::future::ProvideCredentials::new(async move {
                self.0.fetch_add(1, Ordering::SeqCst);
                Ok(aws_credential_types::Credentials::new(
                    "FIXTUREKEY",
                    "fixture-secret",
                    Some("fixture-session".into()),
                    Some(SystemTime::now() + Duration::from_secs(3600)),
                    "fixture",
                ))
            })
        }
    }
    #[test]
    fn cache_refresh_and_cancel_do_not_repeat_cached_resolution() {
        let identity = Identity::new(
            &Settings {
                authentication: Authentication::DefaultChain,
                ..Default::default()
            },
            Credentials::default(),
        )
        .unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        identity.state.lock().unwrap().provider =
            Some(SharedCredentialsProvider::new(Counter(calls.clone())));
        let cancel = AtomicBool::new(false);
        assert_eq!(
            identity.resolve(&cancel).unwrap().session_token,
            "fixture-session"
        );
        identity.resolve(&cancel).unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        identity
            .state
            .lock()
            .unwrap()
            .cached
            .as_mut()
            .unwrap()
            .refresh_at = Some(Instant::now());
        identity.resolve(&cancel).unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        cancel.store(true, Ordering::Relaxed);
        assert!(matches!(identity.resolve(&cancel), Err(Error::Cancelled)));
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }
    #[test]
    fn explicit_profile_isolated_files_and_no_ambient_credentials() {
        use aws_runtime::env_config::file::{EnvConfigFileKind, EnvConfigFiles};
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("credentials");
        std::fs::write(&path,"[default]\naws_access_key_id = WRONGKEY\naws_secret_access_key = wrong-secret\n[chosen]\naws_access_key_id = CHOSENKEY\naws_secret_access_key = chosen-secret\naws_session_token = chosen-session\n").unwrap();
        let files = EnvConfigFiles::builder()
            .include_default_config_file(false)
            .include_default_credentials_file(false)
            .with_file(EnvConfigFileKind::Credentials, path)
            .build();
        let provider = aws_config::profile::ProfileFileCredentialsProvider::builder()
            .profile_files(files)
            .profile_name("chosen")
            .build();
        let identity = Identity::new(
            &Settings {
                authentication: Authentication::Profile {
                    name: "chosen".into(),
                },
                ..Default::default()
            },
            Credentials::default(),
        )
        .unwrap();
        identity.state.lock().unwrap().provider = Some(SharedCredentialsProvider::new(provider));
        let credentials = identity.resolve(&AtomicBool::new(false)).unwrap();
        assert_eq!(credentials.access_key_id, "CHOSENKEY");
        assert_eq!(credentials.session_token, "chosen-session");
    }
    #[derive(Debug)]
    struct Pending;
    impl ProvideCredentials for Pending {
        fn provide_credentials<'a>(
            &'a self,
        ) -> aws_credential_types::provider::future::ProvideCredentials<'a>
        where
            Self: 'a,
        {
            aws_credential_types::provider::future::ProvideCredentials::new(std::future::pending())
        }
    }
    #[test]
    fn stalled_provider_times_out_and_cancels_before_service_dispatch() {
        let identity = Identity::new(
            &Settings {
                authentication: Authentication::DefaultChain,
                ..Default::default()
            },
            Credentials::default(),
        )
        .unwrap();
        identity.state.lock().unwrap().provider = Some(SharedCredentialsProvider::new(Pending));
        assert!(matches!(
            identity.resolve_with_timeout(&AtomicBool::new(false), Duration::from_millis(10)),
            Err(Error::Timeout)
        ));
        let cancel = Arc::new(AtomicBool::new(false));
        let thread_cancel = cancel.clone();
        let thread = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(10));
            thread_cancel.store(true, Ordering::Relaxed);
        });
        let start = Instant::now();
        assert!(matches!(identity.resolve(&cancel), Err(Error::Cancelled)));
        assert!(start.elapsed() < Duration::from_secs(1));
        thread.join().unwrap();
        assert!(identity.state.lock().unwrap().cached.is_none());
    }
    #[test]
    fn old_profiles_remain_manual_and_expired_identity_is_rejected() {
        let settings: Settings =
            serde_json::from_str(r#"{"region":"eu-west-1","service":"DynamoDb"}"#).unwrap();
        assert_eq!(settings.authentication, Authentication::Manual);
        let expired = aws_credential_types::Credentials::new(
            "EXPIREDKEY",
            "secret",
            None,
            Some(SystemTime::now() - Duration::from_secs(1)),
            "fixture",
        );
        assert!(matches!(Cached::new(expired), Err(Error::Unavailable)));
        let settings = Settings {
            authentication: Authentication::Profile {
                name: "chosen".into(),
            },
            ..settings
        };
        let json = serde_json::to_string(&settings).unwrap();
        assert!(json.contains("chosen"));
        assert!(!json.contains("secret"));
        assert_eq!(serde_json::from_str::<Settings>(&json).unwrap(), settings);
    }
}
