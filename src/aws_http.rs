//! Minimal regional AWS JSON transport. Signs the exact bytes transmitted; no
//! redirects, service retries, or health-check round trips. Optional SDK identity
//! discovery/refresh occurs before signing on the backend worker.
//! Reference: https://docs.aws.amazon.com/IAM/latest/UserGuide/reference_sigv-create-signed-request.html
use crate::aws_connection::{Credentials, Service, Settings};
use serde_json::Value;
use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};
const MAX_RESPONSE: usize = 16 * 1024 * 1024;
#[derive(Clone, Debug)]
pub struct Error {
    pub message: String,
    pub code: Option<String>,
    pub cancelled: bool,
}
impl Error {
    pub fn message(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            code: None,
            cancelled: false,
        }
    }
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for Error {}
pub type Result<T> = std::result::Result<T, Error>;
pub struct Client {
    settings: Settings,
    identity: crate::aws_identity::Identity,
    endpoint: reqwest::Url,
    http: crate::backend_http::Transport,
}
impl Client {
    pub fn new(settings: Settings, credentials: Credentials) -> Result<Self> {
        settings.validate().map_err(Error::message)?;
        if settings.authentication == crate::aws_connection::Authentication::Manual {
            credentials.validate().map_err(Error::message)?;
        }
        let identity = crate::aws_identity::Identity::new(&settings, credentials)
            .map_err(|_| Error::message("Unable to initialize AWS credential provider"))?;
        let endpoint = reqwest::Url::parse(&settings.endpoint_url())
            .map_err(|_| Error::message("Invalid AWS endpoint"))?;
        validate_endpoint(&endpoint)?;
        let http = crate::backend_http::Transport::new()
            .map_err(|_| Error::message("Unable to initialize AWS HTTPS transport"))?;
        Ok(Self {
            settings,
            identity,
            endpoint,
            http,
        })
    }
    pub fn call(&self, operation: &str, payload: &Value, cancel: &AtomicBool) -> Result<Value> {
        self.call_with_grace(operation, payload, cancel, Duration::ZERO)
    }
    pub fn submit(&self, operation: &str, payload: &Value, cancel: &AtomicBool) -> Result<Value> {
        self.call_with_grace(operation, payload, cancel, Duration::from_secs(2))
    }
    fn call_with_grace(
        &self,
        operation: &str,
        payload: &Value,
        cancel: &AtomicBool,
        grace: Duration,
    ) -> Result<Value> {
        check(cancel)?;
        if operation.is_empty() || !operation.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return Err(Error::message("Invalid AWS operation"));
        }
        let body = serde_json::to_vec(payload)
            .map_err(|_| Error::message("Unable to encode AWS request"))?;
        if body.len() > 1024 * 1024 {
            return Err(Error::message("AWS request exceeds 1 MiB"));
        }
        let target = match self.settings.service {
            Service::DynamoDb => format!("DynamoDB_20120810.{operation}"),
            Service::Athena => format!("AmazonAthena.{operation}"),
        };
        let credentials = self.identity.resolve(cancel).map_err(|error| Error {
            message: match error {
                crate::aws_identity::Error::Cancelled => "Credential loading cancelled before the AWS request was sent.",
                crate::aws_identity::Error::Timeout => "AWS credential loading timed out before the request was sent. Check your profile or external login, then reconnect.",
                crate::aws_identity::Error::Unavailable => "AWS credentials unavailable; no service request was sent. Check the selected profile, environment or external SSO login, then reconnect. Configured credential helpers must finish within 20 seconds and return bounded output.",
            }.into(),
            code: Some("CredentialsProviderError".into()),
            cancelled: error == crate::aws_identity::Error::Cancelled,
        })?;
        let timestamp = chrono::Utc::now().format("%Y%m%dT%H%M%SZ").to_string();
        let host = host_header(&self.endpoint);
        let signed = sign(
            &self.settings,
            &credentials,
            &host,
            &target,
            &body,
            &timestamp,
        );
        let mut request = self
            .http
            .client
            .post(self.endpoint.clone())
            .header("Content-Type", content_type(self.settings.service))
            .header("Host", host)
            .header("X-Amz-Date", timestamp)
            .header("X-Amz-Target", target)
            .header("Authorization", sensitive(&signed)?)
            .body(body);
        if !credentials.session_token.is_empty() {
            request = request.header(
                "X-Amz-Security-Token",
                sensitive(&credentials.session_token)?,
            );
        }
        let stopping = operation == "StopQueryExecution";
        let response = self
            .http
            .send(
                request,
                cancel,
                Duration::from_secs(if stopping { 5 } else { 30 }),
                grace,
                MAX_RESPONSE,
            )
            .map_err(|error| match error {
                crate::backend_http::Error::Cancelled => Error {
                    message: "Cancelled; a dispatched request may finish on the server".into(),
                    code: None,
                    cancelled: true,
                },
                crate::backend_http::Error::TooLarge => {
                    Error::message("AWS response exceeds 16 MiB; narrow your request")
                }
                crate::backend_http::Error::Timeout => {
                    Error::message("AWS request timed out; outcome may be unknown")
                }
                crate::backend_http::Error::Transport => {
                    Error::message("AWS connection failed; check endpoint and TLS")
                }
            })?;
        let status = response.status;
        let bytes = response.bytes;
        let value: Value = serde_json::from_slice(&bytes).map_err(|_| {
            Error::message(format!(
                "AWS returned invalid JSON (HTTP {})",
                status.as_u16()
            ))
        })?;
        if !status.is_success() {
            let code = value
                .get("__type")
                .or_else(|| value.get("code"))
                .and_then(Value::as_str)
                .unwrap_or("RequestFailed")
                .rsplit('#')
                .next()
                .unwrap_or("RequestFailed");
            // Only known protocol codes are displayed: arbitrary strings can echo secrets.
            let code = match code {
                "ConditionalCheckFailedException"
                | "TransactionCanceledException"
                | "IdempotentParameterMismatchException"
                | "TransactionInProgressException"
                | "ExpiredTokenException"
                | "ExpiredToken"
                | "UnrecognizedClientException"
                | "InvalidSignatureException"
                | "SignatureDoesNotMatch"
                | "AccessDeniedException"
                | "AccessDenied"
                | "ProvisionedThroughputExceededException"
                | "ThrottlingException"
                | "ResourceNotFoundException"
                | "ResourceInUseException"
                | "LimitExceededException"
                | "ValidationException"
                | "InvalidRequestException" => code,
                _ => "RequestFailed",
            }
            .to_owned();
            let hint = match code.as_str() {
                "TransactionCanceledException" => {
                    "transaction rejected; no items in this batch were committed (an existing key, invalid item, conflict or capacity condition may be responsible)"
                }
                "IdempotentParameterMismatchException" => {
                    "request identifier conflicts with another operation; do not replay it"
                }
                "TransactionInProgressException" => {
                    "transaction may still be in progress; outcome is unknown and must not be replayed"
                }
                "ConditionalCheckFailedException" => {
                    "item changed or the primary key already exists; reload and review before trying again"
                }
                "ExpiredTokenException" | "ExpiredToken" => {
                    "session credentials expired; reconnect with a fresh token"
                }
                "UnrecognizedClientException"
                | "InvalidSignatureException"
                | "SignatureDoesNotMatch" => {
                    "check access key, secret, token, region, and system clock"
                }
                "AccessDeniedException" | "AccessDenied" => {
                    "credentials do not permit this operation"
                }
                "ProvisionedThroughputExceededException" | "ThrottlingException" => {
                    "request throttled; retry manually"
                }
                "ResourceNotFoundException" => "resource not found in this region",
                "ResourceInUseException" => {
                    "resource exists or has an operation in progress; refresh its status"
                }
                "LimitExceededException" => "AWS resource or concurrent-operation limit reached",
                "ValidationException" | "InvalidRequestException" => {
                    "check the request fields and key condition"
                }
                _ => "check request parameters and AWS permissions",
            };
            return Err(Error {
                message: format!("AWS {code} (HTTP {}): {hint}", status.as_u16()),
                code: Some(code),
                cancelled: false,
            });
        }
        Ok(value)
    }
}
fn sensitive(value: &str) -> Result<reqwest::header::HeaderValue> {
    let mut value = reqwest::header::HeaderValue::from_str(value)
        .map_err(|_| Error::message("Invalid AWS credential header"))?;
    value.set_sensitive(true);
    Ok(value)
}
pub fn check(cancel: &AtomicBool) -> Result<()> {
    if cancel.load(Ordering::Relaxed) {
        Err(Error {
            message: "Cancelled; a dispatched request may finish on the server".into(),
            code: None,
            cancelled: true,
        })
    } else {
        Ok(())
    }
}
fn validate_endpoint(url: &reqwest::Url) -> Result<()> {
    let local = url.host_str().is_some_and(|host| {
        host == "localhost"
            || host
                .trim_matches(['[', ']'])
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
    });
    if url.host_str().is_none() || !(url.scheme() == "https" || url.scheme() == "http" && local) {
        return Err(Error::message(
            "AWS endpoints require HTTPS; HTTP is allowed only for loopback emulators",
        ));
    }
    if !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.path() != "/"
    {
        return Err(Error::message(
            "AWS endpoint must be a root URL without credentials, query, fragment, or path",
        ));
    }
    Ok(())
}
fn content_type(service: Service) -> &'static str {
    match service {
        Service::DynamoDb => "application/x-amz-json-1.0",
        Service::Athena => "application/x-amz-json-1.1",
    }
}
fn host_header(url: &reqwest::Url) -> String {
    let host = url.host_str().unwrap_or("");
    match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_owned(),
    }
}
fn hex(bytes: &[u8]) -> String {
    const HEX: &[u8] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 15) as usize] as char);
    }
    out
}
fn hash(bytes: &[u8]) -> String {
    hex(ring::digest::digest(&ring::digest::SHA256, bytes).as_ref())
}
fn hmac(key: &[u8], data: &[u8]) -> Vec<u8> {
    ring::hmac::sign(&ring::hmac::Key::new(ring::hmac::HMAC_SHA256, key), data)
        .as_ref()
        .to_vec()
}
fn sign(
    settings: &Settings,
    credentials: &Credentials,
    host: &str,
    target: &str,
    body: &[u8],
    timestamp: &str,
) -> String {
    let date = &timestamp[..8];
    let mut headers = format!(
        "content-type:{}\nhost:{host}\nx-amz-date:{timestamp}\n",
        content_type(settings.service)
    );
    let mut signed_headers = "content-type;host;x-amz-date".to_owned();
    if !credentials.session_token.is_empty() {
        headers.push_str(&format!(
            "x-amz-security-token:{}\n",
            credentials.session_token
        ));
        signed_headers.push_str(";x-amz-security-token");
    }
    headers.push_str(&format!("x-amz-target:{target}\n"));
    signed_headers.push_str(";x-amz-target");
    let canonical = format!("POST\n/\n\n{headers}\n{signed_headers}\n{}", hash(body));
    let scope = format!(
        "{date}/{}/{}/aws4_request",
        settings.region,
        settings.service.signing_name()
    );
    let string_to_sign = format!(
        "AWS4-HMAC-SHA256\n{timestamp}\n{scope}\n{}",
        hash(canonical.as_bytes())
    );
    let prefix = zeroize::Zeroizing::new(format!("AWS4{}", credentials.secret_access_key));
    let date_key = zeroize::Zeroizing::new(hmac(prefix.as_bytes(), date.as_bytes()));
    let region_key = zeroize::Zeroizing::new(hmac(&date_key, settings.region.as_bytes()));
    let service_key = zeroize::Zeroizing::new(hmac(
        &region_key,
        settings.service.signing_name().as_bytes(),
    ));
    let signing_key = zeroize::Zeroizing::new(hmac(&service_key, b"aws4_request"));
    let signature = hex(&hmac(&signing_key, string_to_sign.as_bytes()));
    format!(
        "AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={signed_headers}, Signature={signature}",
        credentials.access_key_id
    )
}

#[cfg(test)]
mod tests {
    #[derive(Debug)]
    struct MissingIdentity;
    impl aws_credential_types::provider::ProvideCredentials for MissingIdentity {
        fn provide_credentials<'a>(
            &'a self,
        ) -> aws_credential_types::provider::future::ProvideCredentials<'a>
        where
            Self: 'a,
        {
            aws_credential_types::provider::future::ProvideCredentials::new(async {
                Err(aws_credential_types::provider::error::CredentialsError::not_loaded("fixture"))
            })
        }
    }
    #[test]
    fn provider_failure_is_known_not_dispatched_and_never_opens_service_socket() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let settings = Settings {
            endpoint: format!("http://{}", listener.local_addr().unwrap()),
            ..Default::default()
        };
        let mut client = Client::new(
            settings.clone(),
            Credentials {
                access_key_id: "FIXTUREKEY".into(),
                secret_access_key: "fixture-secret".into(),
                session_token: String::new(),
            },
        )
        .unwrap();
        client.identity = crate::aws_identity::Identity::test_provider(&settings, MissingIdentity);
        let error = client
            .call(
                "PutItem",
                &serde_json::json!({"TableName":"fixture"}),
                &AtomicBool::new(false),
            )
            .unwrap_err();
        assert_eq!(error.code.as_deref(), Some("CredentialsProviderError"));
        assert!(!error.message.contains("fixture-secret"));
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }

    use super::*;
    fn credentials() -> Credentials {
        Credentials {
            access_key_id: "AKIDEXAMPLE".into(),
            secret_access_key: "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY".into(),
            session_token: String::new(),
        }
    }
    #[test]
    fn exact_json_signature_matches_independent_reference() {
        // AWS documentation example credentials/date; expected signature independently
        // computed with Python hashlib/hmac following the official canonical algorithm.
        let settings = Settings::default();
        let creds = credentials();
        let signed = sign(
            &settings,
            &creds,
            "dynamodb.us-east-1.amazonaws.com",
            "DynamoDB_20120810.ListTables",
            br#"{"Limit":3}"#,
            "20150830T123600Z",
        );
        assert_eq!(
            signed,
            "AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/20150830/us-east-1/dynamodb/aws4_request, SignedHeaders=content-type;host;x-amz-date;x-amz-target, Signature=0cd4f18db3664d39e7bfee506e479de68b74186e14db757e2128a28174b170a4"
        );
        assert_ne!(
            signed,
            sign(
                &settings,
                &creds,
                "dynamodb.us-east-1.amazonaws.com",
                "DynamoDB_20120810.ListTables",
                br#"{ "Limit":3}"#,
                "20150830T123600Z"
            )
        );
        let mut temporary = credentials();
        temporary.session_token = "temporary-token".into();
        let temporary = sign(
            &settings,
            &temporary,
            "dynamodb.us-east-1.amazonaws.com",
            "DynamoDB_20120810.ListTables",
            br#"{"Limit":3}"#,
            "20150830T123600Z",
        );
        assert!(temporary.contains(
            "SignedHeaders=content-type;host;x-amz-date;x-amz-security-token;x-amz-target"
        ));
        assert_ne!(signed, temporary);
    }
    #[test]
    fn endpoints_protect_credentials_and_signature_scope() {
        for endpoint in [
            "http://example.com/",
            "https://user:secret@example.com/",
            "https://example.com/path",
            "https://example.com/?secret=key",
            "https://example.com/#fragment",
        ] {
            assert!(validate_endpoint(&reqwest::Url::parse(endpoint).unwrap()).is_err());
        }
        for endpoint in [
            "https://dynamodb.us-east-1.amazonaws.com/",
            "http://localhost:8000/",
            "http://127.0.0.1:8000/",
            "http://[::1]:8000/",
        ] {
            assert!(validate_endpoint(&reqwest::Url::parse(endpoint).unwrap()).is_ok());
        }
        assert_eq!(
            host_header(&reqwest::Url::parse("http://127.0.0.1:8000/").unwrap()),
            "127.0.0.1:8000"
        );
    }
}
