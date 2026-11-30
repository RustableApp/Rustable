//! D1 exposes protected Cloudflare storage tables in sqlite_schema. They are
//! metadata-visible but cannot be queried, so never choose them for browsing.
//! https://developers.cloudflare.com/d1/best-practices/import-export-data/
use super::*;

pub(super) const CATALOG: &str = "SELECT name, type, coalesce(sql, '') FROM sqlite_schema WHERE type IN ('table','view') AND name NOT LIKE 'sqlite_%' AND lower(substr(name,1,4)) <> '_cf_' ORDER BY name LIMIT 5001";
pub(super) fn reserved(name: &str) -> bool {
    name.get(..4)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("_cf_"))
}
pub(super) fn http_error(status: u16, bytes: &[u8], secret: &str) -> String {
    let prefix = format!("Cloudflare D1 returned HTTP {status}");
    let Ok(body) = serde_json::from_slice::<Json>(bytes) else {
        return format!(
            "{prefix}. The response did not contain a structured D1 error. Check the API endpoint and token permissions."
        );
    };
    let errors = body.get("errors").and_then(Json::as_array);
    let details = errors
        .into_iter()
        .flatten()
        .take(4)
        .filter_map(|error| {
            let message = error.get("message")?.as_str()?;
            let message = redacted(message, secret, 512);
            if message.trim().is_empty() {
                return None;
            }
            Some(match error.get("code").and_then(Json::as_u64) {
                Some(code) => format!("{code}: {message}"),
                None => message,
            })
        })
        .collect::<Vec<_>>();
    if details.is_empty() {
        format!("{prefix}. Check the API endpoint, token permissions, and query syntax.")
    } else {
        format!("{prefix}: {}", details.join("; "))
    }
}
pub(super) fn redacted(message: &str, secret: &str, limit: usize) -> String {
    let message = if secret.is_empty() {
        message.to_owned()
    } else {
        message.replace(secret, "[redacted]")
    };
    let mut output = message
        .chars()
        .take(limit)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>();
    if message.chars().nth(limit).is_some() {
        output.push('…');
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reserved_prefix_is_literal_and_d1_errors_are_bounded_and_redacted() {
        for name in ["_cf_KV", "_cf_METADATA", "_CF_private"] {
            assert!(reserved(name));
        }
        for name in ["xcf_users", "_cfish", "d1_migrations", "users", "日本"] {
            assert!(!reserved(name));
        }
        let error=http_error(400,br#"{"success":false,"errors":[{"code":7500,"message":"access to _cf_KV.key is prohibited: SQLITE_AUTH; test-secret"}],"private":"do-not-display"}"#,"test-secret");
        assert!(error.contains("7500") && error.contains("SQLITE_AUTH"));
        assert!(!error.contains("test-secret") && !error.contains("do-not-display"));
        assert!(error.contains("[redacted]"));
        assert!(!http_error(400, b"<html>proxy-secret</html>", "").contains("proxy-secret"));
        assert!(redacted(&"x".repeat(5000), "", 512).chars().count() == 513);
    }
}
