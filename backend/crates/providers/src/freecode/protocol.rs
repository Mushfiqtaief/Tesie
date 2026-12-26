use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::freecode::dpop::Jwk;
use crate::freecode::identity;

pub const FREECODE_DEFAULT_AUTH_ORIGIN: &str = "https://auth.freecode.sh";
pub const FREECODE_DEFAULT_API_ORIGIN: &str = "https://api.freecode.sh";

pub const FREECODE_CLIENT_ID: &str = "freecode-cli";
pub const FREECODE_SCOPE: &str = "openid profile email offline_access freecode:inference";
/// Desktop client version sent as `x-freecode-version` / User-Agent.
pub const FREECODE_DEFAULT_CLIENT_VERSION: &str = "0.1.0-rc.2037";

pub const PATH_DEVICE_CODE: &str = "/api/auth/device/code";
pub const PATH_TOKEN: &str = "/api/auth/oauth2/token";
pub const PATH_SESSION: &str = "/api/auth/get-session";
pub const PATH_CATALOG: &str = "/api/workspace/funded-models";
pub const PATH_MESSAGES: &str = "/api/workspace/inference/v1/messages";
pub const PATH_USAGE: &str = "/api/workspace/usage";

pub const GRANT_DEVICE_CODE: &str = "urn:ietf:params:oauth:grant-type:device_code";
pub const GRANT_REFRESH: &str = "refresh_token";

pub const HEADER_MACHINE_IDENTITY: &str = "x-freecode-machine-identity";
pub const HEADER_INSTALLATION: &str = "x-freecode-installation";
pub const HEADER_VERSION: &str = "x-freecode-version";
pub const HEADER_SURFACE: &str = "x-freecode-surface";
pub const HEADER_CONVERSATION: &str = "x-freecode-conversation";
pub const HEADER_CONVERSATION_CREATED_AT: &str = "x-freecode-conversation-created-at";
pub const HEADER_FUNDED_CATALOG: &str = "x-freecode-desktop-funded-catalog";

/// Persisted per-account credentials. The refresh token rotates on every
/// refresh and the DPoP private key stays bound to the account.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct FreecodeAuthData {
    #[serde(default)]
    pub refresh_token: String,
    #[serde(default)]
    pub dpop_jwk: Option<Jwk>,
    #[serde(default)]
    pub access_token: Option<String>,
    #[serde(default)]
    pub expires_at_ms: Option<i64>,
    #[serde(default)]
    pub device_salt: Option<String>,
    #[serde(default)]
    pub install_id: Option<String>,
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub user_id: Option<String>,
    #[serde(default)]
    pub device_registered: bool,
    #[serde(default)]
    pub last_refresh_at: Option<i64>,
}

impl FreecodeAuthData {
    pub fn credential_ready(&self) -> bool {
        !self.refresh_token.trim().is_empty()
            && self.dpop_jwk.as_ref().map(Jwk::valid).unwrap_or(false)
    }
}

pub fn detect_timezone() -> String {
    if let Ok(tz) = std::env::var("TZ")
        && !tz.trim().is_empty()
    {
        return tz.trim().trim_start_matches(':').to_string();
    }
    if let Ok(target) = std::fs::read_link(Path::new("/etc/localtime"))
        && let Some(s) = target.to_str()
        && let Some(pos) = s.find("zoneinfo/")
    {
        let tz = s[pos + "zoneinfo/".len()..].trim();
        if !tz.is_empty() {
            return tz.to_string();
        }
    }
    "UTC".to_string()
}

/// Desktop client identification headers (mirrors `freeCodeClientHeaders`).
pub fn client_headers(auth: Option<&FreecodeAuthData>, version: &str) -> Vec<(String, String)> {
    let salt = auth
        .and_then(|a| a.device_salt.as_deref())
        .map(str::trim)
        .unwrap_or("");
    let identity = identity::detect_identity_for_salt(salt);
    let install_id = auth
        .and_then(|a| a.install_id.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| identity::install_id_for_salt(salt));

    let headers = vec![
        ("user-agent".to_string(), format!("FreeCode/{version}")),
        (HEADER_VERSION.to_string(), version.to_string()),
        ("accept".to_string(), "application/json".to_string()),
        ("x-freecode-platform".to_string(), identity::node_platform()),
        ("x-freecode-architecture".to_string(), identity::node_arch()),
        ("x-freecode-device-label".to_string(), identity::device_label()),
        ("x-freecode-timezone".to_string(), detect_timezone()),
        (HEADER_INSTALLATION.to_string(), install_id),
        (HEADER_MACHINE_IDENTITY.to_string(), identity.encoded()),
    ];
    headers
}

/// Extracts `(code, message)` from an upstream error body.
pub fn extract_error_fields(body: &str) -> (Option<String>, Option<String>) {
    let Ok(payload) = serde_json::from_str::<Value>(body) else {
        return (None, None);
    };
    let mut code = payload
        .get("code")
        .and_then(Value::as_str)
        .map(str::to_string);
    let mut message = payload
        .get("message")
        .and_then(Value::as_str)
        .map(str::to_string);
    if let Some(err) = payload.get("error") {
        if let Some(obj) = err.as_object() {
            if code.is_none() {
                code = obj.get("code").and_then(Value::as_str).map(str::to_string);
            }
            if code.is_none() {
                code = obj.get("type").and_then(Value::as_str).map(str::to_string);
            }
            if let Some(em) = obj.get("message").and_then(Value::as_str).map(str::to_string) {
                // Nested error.message is the full upstream message; top-level
                // message can be a truncated copy.
                message = Some(em);
            }
        } else if let Some(s) = err.as_str()
            && code.is_none()
        {
            code = Some(s.to_string());
        }
    }
    (code, message)
}

/// True for upstream device-attestation failures (`device_verification_required`
/// plus the generic 403 "couldn't verify this device" api_error body).
pub fn is_device_verification_error(status: u16, code: Option<&str>, body: &str) -> bool {
    if status != 403 {
        return false;
    }
    if code.map(|c| c == "device_verification_required").unwrap_or(false) {
        return true;
    }
    let lower = body.to_ascii_lowercase();
    lower.contains("verify this device") || lower.contains("device_verification")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headers_carry_client_identity_and_install_id() {
        let auth = FreecodeAuthData {
            device_salt: Some("aaaa1111111111111111111111111111".into()),
            ..Default::default()
        };
        let headers = client_headers(Some(&auth), "0.1.0-rc.2037");
        let find = |name: &str| {
            headers
                .iter()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.clone())
                .unwrap_or_default()
        };
        assert_eq!(find("user-agent"), "FreeCode/0.1.0-rc.2037");
        assert_eq!(find(HEADER_VERSION), "0.1.0-rc.2037");
        assert!(find(HEADER_INSTALLATION).starts_with("h1_"));
        assert_eq!(find(HEADER_INSTALLATION).len(), 67);
        assert!(!find(HEADER_MACHINE_IDENTITY).is_empty());

        let host = client_headers(None, "0.1.0-rc.2037");
        let host_identity = host
            .iter()
            .find(|(k, _)| k == HEADER_MACHINE_IDENTITY)
            .map(|(_, v)| v.clone())
            .unwrap();
        assert_ne!(host_identity, find(HEADER_MACHINE_IDENTITY));
    }

    #[test]
    fn parses_upstream_error_shapes() {
        assert_eq!(
            extract_error_fields(r#"{"code":"device_verification_required","message":"x"}"#),
            (
                Some("device_verification_required".into()),
                Some("x".into())
            )
        );
        assert_eq!(
            extract_error_fields(r#"{"error":{"code":"authorization_pending","message":"wait"}}"#),
            (Some("authorization_pending".into()), Some("wait".into()))
        );
        assert_eq!(extract_error_fields("not json"), (None, None));
    }
}
