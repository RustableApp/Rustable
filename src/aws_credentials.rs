//! Explicit OS-keychain envelope. AWS secrets never enter saved connection settings.
use crate::aws_connection::Credentials;

pub fn encode(credentials: &Credentials) -> String {
    serde_json::json!([
        credentials.access_key_id,
        credentials.secret_access_key,
        credentials.session_token
    ])
    .to_string()
}
pub fn for_settings(
    settings: &crate::aws_connection::Settings,
    value: &str,
) -> Result<Credentials, String> {
    if settings.authentication == crate::aws_connection::Authentication::Manual {
        decode(value)
    } else {
        Ok(Credentials::default())
    }
}
pub fn decode(value: &str) -> Result<Credentials, String> {
    if value.is_empty() {
        return Ok(Credentials::default());
    }
    let fields: [String; 3] = serde_json::from_str(value)
        .map_err(|_| "Stored AWS credentials could not be read. Enter them again.".to_string())?;
    let [access_key_id, secret_access_key, session_token] = fields;
    Ok(Credentials {
        access_key_id,
        secret_access_key,
        session_token,
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn keychain_envelope_roundtrips_all_credentials_without_accepting_partial_values() {
        let credentials = Credentials {
            access_key_id: "AKIAEXAMPLE".into(),
            secret_access_key: "secret+/value".into(),
            session_token: "session/token=".into(),
        };
        let restored = decode(&encode(&credentials)).unwrap();
        assert_eq!(restored.access_key_id, credentials.access_key_id);
        assert_eq!(restored.secret_access_key, credentials.secret_access_key);
        assert_eq!(restored.session_token, credentials.session_token);
        assert!(decode("[\"id\",\"secret\"]").is_err());
        assert!(decode("plain-secret").is_err());
    }
}
