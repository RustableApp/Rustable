//! Opt-in process-provider fixtures never load the user's AWS config or helpers.
#![cfg(all(test, unix))]
use aws_credential_types::provider::ProvideCredentials;
use std::{
    process::Command,
    time::{Duration, Instant},
};

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}
fn quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}
fn alive(pid: u32) -> bool {
    Command::new("/bin/kill")
        .args(["-0", &pid.to_string()])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap()
        .success()
}
fn assert_gone(pid: u32) {
    let until = Instant::now() + Duration::from_secs(2);
    while alive(pid) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        !alive(pid),
        "fixture process {pid} outlived credential provider cleanup"
    );
}
#[test]
fn bounded_process_returns_credentials_and_sanitizes_command_and_stderr() {
    let json = r#"{"Version":1,"AccessKeyId":"FIXTUREKEY","SecretAccessKey":"fixture-secret","SessionToken":"fixture-session"}"#;
    let provider = aws_config::credential_process::CredentialProcessProvider::new(format!(
        "printf '%s' {}",
        quote(json)
    ));
    assert!(!format!("{provider:?}").contains("fixture-secret"));
    let credentials = runtime().block_on(provider.provide_credentials()).unwrap();
    assert_eq!(credentials.access_key_id(), "FIXTUREKEY");
    let provider = aws_config::credential_process::CredentialProcessProvider::new(
        "printf 'DO_NOT_LEAK_SECRET' >&2; exit 9".into(),
    );
    let error = runtime()
        .block_on(provider.provide_credentials())
        .unwrap_err();
    assert!(!format!("{error:?}").contains("DO_NOT_LEAK_SECRET"));
}
#[test]
fn named_profile_process_preserves_sdk_selection_and_expiration() {
    use aws_runtime::env_config::file::{EnvConfigFileKind, EnvConfigFiles};
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("config");
    let expiration = (chrono::Utc::now() + chrono::Duration::hours(1)).to_rfc3339();
    let json=serde_json::json!({"Version":1,"AccessKeyId":"PROFILEKEY","SecretAccessKey":"fixture-secret","Expiration":expiration}).to_string();
    std::fs::write(&path,format!("[profile chosen]\ncredential_process = printf '%s' {}\n[default]\naws_access_key_id = WRONGKEY\naws_secret_access_key = wrong-secret\n",quote(&json))).unwrap();
    let files = EnvConfigFiles::builder()
        .include_default_config_file(false)
        .include_default_credentials_file(false)
        .with_file(EnvConfigFileKind::Config, path)
        .build();
    let provider = aws_config::profile::ProfileFileCredentialsProvider::builder()
        .profile_files(files)
        .profile_name("chosen")
        .build();
    let credentials = runtime().block_on(provider.provide_credentials()).unwrap();
    assert_eq!(credentials.access_key_id(), "PROFILEKEY");
    assert!(credentials.expiry().unwrap() > std::time::SystemTime::now());
}
#[test]
fn stdout_and_stderr_overflow_fail_promptly_with_bounded_capture() {
    for command in [
        "head -c 131073 /dev/zero; sleep 60",
        "head -c 65537 /dev/zero >&2; sleep 60",
    ] {
        let provider =
            aws_config::credential_process::CredentialProcessProvider::new(command.into());
        let started = Instant::now();
        assert!(runtime().block_on(provider.provide_credentials()).is_err());
        assert!(started.elapsed() < Duration::from_secs(3));
    }
}
#[test]
fn cancellation_reaps_silent_child_and_grandchild_holding_pipes() {
    for grandchild in [false, true] {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("pid");
        let path_shell = quote(path.to_str().unwrap());
        let command = if grandchild {
            format!("sleep 60 & child=$!; printf '%s' $child > {path_shell}; wait")
        } else {
            format!("printf '%s' $$ > {path_shell}; exec sleep 60")
        };
        let provider = aws_config::credential_process::CredentialProcessProvider::new(command);
        let pid=runtime().block_on(async {
            let mut future=Box::pin(provider.provide_credentials());
            let start=Instant::now();
            let pid=loop {
                tokio::select! {
                    _ = &mut future => panic!("silent process exited unexpectedly"),
                    _ = tokio::time::sleep(Duration::from_millis(10)) => {
                        if let Ok(pid)=std::fs::read_to_string(&path) && let Ok(pid)=pid.parse::<u32>() { break pid; }
                        assert!(start.elapsed()<Duration::from_secs(3));
                    }
                }
            };
            assert!(alive(pid));
            assert!(tokio::time::timeout(Duration::from_millis(20),future).await.is_err());
            pid
        });
        assert_gone(pid);
    }
}
#[test]
#[ignore = "20-second actual SDK process deadline; run once for lifecycle qualification"]
fn internal_deadline_kills_and_reaps_silent_process() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("pid");
    let provider = aws_config::credential_process::CredentialProcessProvider::new(format!(
        "printf '%s' $$ > {}; exec sleep 60",
        quote(path.to_str().unwrap())
    ));
    let started = Instant::now();
    assert!(runtime().block_on(provider.provide_credentials()).is_err());
    assert!(started.elapsed() < Duration::from_secs(23));
    let pid = std::fs::read_to_string(path).unwrap().parse().unwrap();
    assert_gone(pid);
}
