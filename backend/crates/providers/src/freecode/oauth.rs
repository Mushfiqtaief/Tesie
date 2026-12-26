use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rand::RngCore;
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use tesie_core::{ProviderConnection, Result, TesRouteError};
use tesie_store::{Store, now_ms};

use crate::antigravity::oauth::{OAuthSessionPollStatus, StartedOAuthFlow};
use crate::freecode::dpop::Jwk;
use crate::freecode::identity;
use crate::freecode::protocol::{
    self, FreecodeAuthData, FREECODE_CLIENT_ID, FREECODE_SCOPE, GRANT_DEVICE_CODE, GRANT_REFRESH,
    PATH_DEVICE_CODE, PATH_SESSION, PATH_TOKEN,
};

fn auth_http_client() -> &'static reqwest::Client {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .timeout(Duration::from_secs(25))
            .build()
            .expect("build freecode auth http client")
    })
}

fn random_hex(bytes: usize) -> String {
    let mut b = vec![0u8; bytes];
    rand::thread_rng().fill_bytes(&mut b);
    hex::encode(b)
}

fn unix_secs() -> i64 {
    now_ms() / 1000
}

#[derive(Debug, Clone)]
pub struct UpstreamError {
    pub status: u16,
    pub code: Option<String>,
    pub message: String,
}

impl UpstreamError {
    pub fn from_body(status: u16, body: &str) -> Self {
        let (code, message) = protocol::extract_error_fields(body);
        Self {
            status,
            code,
            message: message.unwrap_or_else(|| {
                let trimmed = body.trim();
                if trimmed.is_empty() {
                    format!("HTTP {status}")
                } else {
                    trimmed.chars().take(300).collect()
                }
            }),
        }
    }

    pub fn is_code(&self, expected: &str) -> bool {
        self.code
            .as_deref()
            .map(|c| c.eq_ignore_ascii_case(expected))
            .unwrap_or(false)
    }
}

impl From<UpstreamError> for TesRouteError {
    fn from(e: UpstreamError) -> Self {
        TesRouteError::Upstream {
            status: e.status,
            message: match &e.code {
                Some(code) => format!("FreeCode HTTP {} ({}): {}", e.status, code, e.message),
                None => format!("FreeCode HTTP {}: {}", e.status, e.message),
            },
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
struct TokenResponse {
    #[serde(default)]
    access_token: String,
    #[serde(default)]
    refresh_token: String,
    #[serde(default)]
    expires_in: i64,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct SessionUser {
    pub user_id: String,
    pub name: String,
    pub email: String,
}

/// Posts a form-encoded grant to the OAuth token endpoint with a DPoP proof
/// (no `ath`: the proof is not bound to an access token).
pub async fn exchange_token(
    auth_origin: &str,
    version: &str,
    jwk: &Jwk,
    auth_basis: Option<&FreecodeAuthData>,
    form: &[(&str, &str)],
) -> std::result::Result<(String, String, i64), UpstreamError> {
    let url = format!("{}{}", auth_origin.trim_end_matches('/'), PATH_TOKEN);
    let proof = jwk
        .proof("POST", &url, None, unix_secs())
        .map_err(|e| UpstreamError {
            status: 500,
            code: None,
            message: e.to_string(),
        })?;
    let body = form
        .iter()
        .map(|(k, v)| format!("{k}={}", url_encode(v)))
        .collect::<Vec<_>>()
        .join("&");
    let mut req = auth_http_client()
        .post(&url)
        .header("content-type", "application/x-www-form-urlencoded")
        .header("dpop", proof)
        .body(body);
    for (k, v) in protocol::client_headers(auth_basis, version) {
        req = req.header(k, v);
    }
    let resp = req
        .send()
        .await
        .map_err(|e| UpstreamError {
            status: 502,
            code: None,
            message: format!("token request failed: {e}"),
        })?;
    let status = resp.status().as_u16();
    let text = resp.text().await.unwrap_or_default();
    if !(200..300).contains(&status) {
        return Err(UpstreamError::from_body(status, &text));
    }
    let parsed: TokenResponse = serde_json::from_str(&text).map_err(|e| UpstreamError {
        status: 500,
        code: None,
        message: format!("token response parse failed: {e}"),
    })?;
    if parsed.access_token.is_empty() {
        return Err(UpstreamError {
            status: 502,
            code: None,
            message: "upstream did not return an access token".into(),
        });
    }
    let ttl = if parsed.expires_in > 0 {
        parsed.expires_in
    } else {
        30 * 60
    };
    Ok((parsed.access_token, parsed.refresh_token, ttl))
}

fn url_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for b in value.bytes() {
        match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// `GET /api/auth/get-session`: validates the token and registers this
/// account's machine identity with the upstream.
pub async fn fetch_session(
    api_origin: &str,
    version: &str,
    jwk: &Jwk,
    auth: &FreecodeAuthData,
    access_token: &str,
) -> Result<SessionUser> {
    let url = format!("{}{}", api_origin.trim_end_matches('/'), PATH_SESSION);
    let proof = jwk.proof("GET", &url, Some(access_token), unix_secs())?;
    let mut req = auth_http_client()
        .get(&url)
        .header("dpop", proof)
        .header("authorization", format!("DPoP {access_token}"));
    for (k, v) in protocol::client_headers(Some(auth), version) {
        req = req.header(k, v);
    }
    let resp = req.send().await.map_err(|e| TesRouteError::Upstream {
        status: 502,
        message: format!("FreeCode get-session failed: {e}"),
    })?;
    let status = resp.status().as_u16();
    let text = resp.text().await.unwrap_or_default();
    if !(200..300).contains(&status) {
        return Err(UpstreamError::from_body(status, &text).into());
    }
    let payload: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
    let user = payload.get("user").cloned().unwrap_or_default();
    Ok(SessionUser {
        user_id: user
            .get("id")
            .and_then(|v| match v {
                serde_json::Value::String(s) => Some(s.clone()),
                serde_json::Value::Number(n) => Some(n.to_string()),
                _ => None,
            })
            .unwrap_or_default(),
        name: user
            .get("name")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .to_string(),
        email: user
            .get("email")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .to_string(),
    })
}

/// Refreshes the access token and writes the rotated refresh token back into
/// `auth`. Persisting to the store is the caller's responsibility.
pub async fn refresh_auth_data(
    auth_origin: &str,
    version: &str,
    auth: &mut FreecodeAuthData,
) -> Result<()> {
    let jwk = auth
        .dpop_jwk
        .clone()
        .ok_or_else(|| TesRouteError::BadRequest("FreeCode account has no DPoP key".into()))?;
    let refresh = auth.refresh_token.trim().to_string();
    if refresh.is_empty() {
        return Err(TesRouteError::BadRequest(
            "FreeCode account has no refresh token".into(),
        ));
    }
    let (access, rotated, ttl) = exchange_token(
        auth_origin,
        version,
        &jwk,
        Some(auth),
        &[
            ("grant_type", GRANT_REFRESH),
            ("refresh_token", refresh.as_str()),
            ("client_id", FREECODE_CLIENT_ID),
        ],
    )
    .await?;
    auth.access_token = Some(access);
    auth.expires_at_ms = Some(now_ms() + ttl * 1000);
    if !rotated.is_empty() {
        auth.refresh_token = rotated;
    }
    auth.last_refresh_at = Some(now_ms());
    Ok(())
}

#[derive(Debug, Deserialize)]
struct DeviceCode {
    #[serde(default)]
    device_code: String,
    #[serde(default)]
    user_code: String,
    #[serde(default)]
    verification_uri: String,
    #[serde(default)]
    verification_uri_complete: String,
    #[serde(default)]
    expires_in: i64,
    #[serde(default)]
    interval: i64,
}

fn set_session_status(
    sessions: &Arc<Mutex<HashMap<String, OAuthSessionPollStatus>>>,
    state: &str,
    status: OAuthSessionPollStatus,
) {
    if let Ok(mut guard) = sessions.lock() {
        guard.insert(state.to_string(), status);
    }
}

/// Starts the OAuth 2.0 device flow and spawns the token-polling task.
pub async fn start_freecode_oauth_flow(
    store: Store,
    sessions: Arc<Mutex<HashMap<String, OAuthSessionPollStatus>>>,
    auth_origin: &str,
    api_origin: &str,
    version: &str,
) -> Result<StartedOAuthFlow> {
    let state = random_hex(16);
    let url = format!("{}{}", auth_origin.trim_end_matches('/'), PATH_DEVICE_CODE);
    let mut req = auth_http_client().post(&url).json(&json!({
        "client_id": FREECODE_CLIENT_ID,
        "scope": FREECODE_SCOPE,
        "resource": api_origin,
    }));
    for (k, v) in protocol::client_headers(None, version) {
        req = req.header(k, v);
    }
    let resp = req.send().await.map_err(|e| TesRouteError::Upstream {
        status: 502,
        message: format!("FreeCode device login start failed: {e}"),
    })?;
    let status = resp.status().as_u16();
    let text = resp.text().await.unwrap_or_default();
    if !(200..300).contains(&status) {
        return Err(UpstreamError::from_body(status, &text).into());
    }
    let device: DeviceCode = serde_json::from_str(&text).map_err(|e| {
        TesRouteError::Internal(format!("parse FreeCode device code response: {e}"))
    })?;
    if device.device_code.is_empty() || device.user_code.is_empty() {
        return Err(TesRouteError::Upstream {
            status: 502,
            message: "FreeCode device code response incomplete".into(),
        });
    }
    let auth_url = if !device.verification_uri_complete.is_empty() {
        device.verification_uri_complete.clone()
    } else if !device.verification_uri.is_empty() {
        device.verification_uri.clone()
    } else {
        "https://freecode.sh/activate".to_string()
    };

    set_session_status(
        &sessions,
        &state,
        OAuthSessionPollStatus {
            state: state.clone(),
            status: "pending".into(),
            connection_id: None,
            email: None,
            error: None,
        },
    );

    let poll_state = state.clone();
    let poll_device_code = device.device_code.clone();
    let poll_sessions = sessions.clone();
    let poll_auth_origin = auth_origin.trim_end_matches('/').to_string();
    let poll_api_origin = api_origin.trim_end_matches('/').to_string();
    let poll_version = version.to_string();
    let expires_in = if device.expires_in > 0 { device.expires_in } else { 900 };
    let interval = device.interval.max(2) as u64;

    tokio::spawn(async move {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(expires_in.max(60) as u64);
        let jwk = match Jwk::generate() {
            Ok(j) => j,
            Err(err) => {
                set_session_status(
                    &poll_sessions,
                    &poll_state,
                    OAuthSessionPollStatus {
                        state: poll_state.clone(),
                        status: "error".into(),
                        connection_id: None,
                        email: None,
                        error: Some(err.to_string()),
                    },
                );
                return;
            }
        };
        loop {
            if tokio::time::Instant::now() >= deadline {
                set_session_status(
                    &poll_sessions,
                    &poll_state,
                    OAuthSessionPollStatus {
                        state: poll_state.clone(),
                        status: "error".into(),
                        connection_id: None,
                        email: None,
                        error: Some("FreeCode login timed out before authorization".into()),
                    },
                );
                return;
            }
            tokio::time::sleep(Duration::from_secs(interval)).await;

            match exchange_token(
                &poll_auth_origin,
                &poll_version,
                &jwk,
                None,
                &[
                    ("grant_type", GRANT_DEVICE_CODE),
                    ("device_code", poll_device_code.as_str()),
                    ("client_id", FREECODE_CLIENT_ID),
                ],
            )
            .await
            {
                Ok((access_token, refresh_token, ttl)) => {
                    if refresh_token.is_empty() {
                        set_session_status(
                            &poll_sessions,
                            &poll_state,
                            OAuthSessionPollStatus {
                                state: poll_state.clone(),
                                status: "error".into(),
                                connection_id: None,
                                email: None,
                                error: Some("upstream did not return a refresh token".into()),
                            },
                        );
                        return;
                    }
                    let salt = random_hex(16);
                    let mut auth = FreecodeAuthData {
                        refresh_token: refresh_token.clone(),
                        dpop_jwk: Some(jwk.clone()),
                        access_token: Some(access_token.clone()),
                        expires_at_ms: Some(now_ms() + ttl * 1000),
                        device_salt: Some(salt.clone()),
                        install_id: Some(identity::install_id_for_salt(&salt)),
                        last_refresh_at: Some(now_ms()),
                        ..Default::default()
                    };
                    let user = fetch_session(
                        &poll_api_origin,
                        &poll_version,
                        &jwk,
                        &auth,
                        &access_token,
                    )
                    .await
                    .unwrap_or_default();
                    auth.device_registered = !user.user_id.is_empty();
                    match upsert_freecode_connection(
                        &store,
                        None,
                        None,
                        &auth,
                        Some(&user.user_id),
                        Some(&user.email),
                        Some(&user.name),
                    )
                    .await
                    {
                        Ok(conn) => {
                            set_session_status(
                                &poll_sessions,
                                &poll_state,
                                OAuthSessionPollStatus {
                                    state: poll_state.clone(),
                                    status: "completed".into(),
                                    connection_id: Some(conn.id),
                                    email: conn.email,
                                    error: None,
                                },
                            );
                        }
                        Err(err) => {
                            set_session_status(
                                &poll_sessions,
                                &poll_state,
                                OAuthSessionPollStatus {
                                    state: poll_state.clone(),
                                    status: "error".into(),
                                    connection_id: None,
                                    email: None,
                                    error: Some(err.to_string()),
                                },
                            );
                        }
                    }
                    return;
                }
                Err(err) if err.is_code("authorization_pending") || err.is_code("slow_down") => {
                    continue;
                }
                Err(err) => {
                    set_session_status(
                        &poll_sessions,
                        &poll_state,
                        OAuthSessionPollStatus {
                            state: poll_state.clone(),
                            status: "error".into(),
                            connection_id: None,
                            email: None,
                            error: Some(err.message),
                        },
                    );
                    return;
                }
            }
        }
    });

    Ok(StartedOAuthFlow {
        state,
        auth_url,
        redirect_uri: "https://freecode.sh/activate".to_string(),
    })
}

/// Inserts or updates the connection for a FreeCode credential.
pub async fn upsert_freecode_connection(
    store: &Store,
    label: Option<&str>,
    email_hint: Option<&str>,
    auth: &FreecodeAuthData,
    user_id: Option<&str>,
    user_email: Option<&str>,
    user_name: Option<&str>,
) -> Result<ProviderConnection> {
    if !auth.credential_ready() {
        return Err(TesRouteError::BadRequest(
            "FreeCode credential is incomplete (needs refresh token and DPoP key)".into(),
        ));
    }

    let conn_id = match user_id.map(str::trim).filter(|s| !s.is_empty()) {
        Some(uid) => format!("freecode-{uid}"),
        None => format!(
            "freecode-{}",
            &hex::encode(Sha256::digest(auth.refresh_token.as_bytes()))[..16]
        ),
    };

    // Preserve an existing account's device salt so its fingerprint stays stable.
    let existing_salt = store
        .connections()
        .get_connection(&conn_id)
        .await
        .ok()
        .flatten()
        .and_then(|c| c.auth_data_json)
        .and_then(|json| serde_json::from_str::<FreecodeAuthData>(&json).ok())
        .and_then(|a| a.device_salt)
        .filter(|s| !s.trim().is_empty());

    let salt = existing_salt
        .or_else(|| {
            auth.device_salt
                .clone()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| random_hex(16));
    let mut stored = auth.clone();
    stored.device_salt = Some(salt.clone());
    stored.install_id = Some(identity::install_id_for_salt(&salt));

    let email = user_email
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| email_hint.map(str::trim).filter(|s| !s.is_empty()).map(str::to_string))
        .or_else(|| stored.email.clone());
    let pretty_name = user_name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    if stored.email.is_none() {
        stored.email = email.clone();
    }
    if stored.name.is_none() {
        stored.name = pretty_name.clone();
    }
    if stored.user_id.is_none() {
        stored.user_id = user_id.map(str::to_string);
    }

    let name = label
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| email.clone())
        .or(pretty_name)
        .unwrap_or_else(|| "FreeCode Account".to_string());

    let auth_json =
        serde_json::to_string(&stored).map_err(|e| TesRouteError::Internal(e.to_string()))?;
    let access = stored.access_token.clone().unwrap_or_default();

    store
        .connections()
        .upsert_oauth_connection(
            &conn_id,
            "freecode",
            &name,
            email.as_deref(),
            &access,
            &auth_json,
        )
        .await
}

#[derive(Debug, Deserialize)]
struct ImportedCredential {
    #[serde(alias = "refreshToken", alias = "refresh_token")]
    refresh_token: Option<String>,
    #[serde(
        alias = "dpopPrivateJwk",
        alias = "dpopJwk",
        alias = "dpop_jwk",
        alias = "dpop_private_jwk"
    )]
    dpop_jwk: Option<Jwk>,
}

/// Parses a desktop `session.json` plaintext credential (`fcv3:{...}`) or the
/// equivalent JSON blob into `(refresh_token, dpop_jwk)`.
pub fn parse_freecode_credential(raw: &str) -> Result<(String, Jwk)> {
    let trimmed = raw.trim();
    let json_part = trimmed.strip_prefix("fcv3:").unwrap_or(trimmed).trim();
    let parsed: ImportedCredential = serde_json::from_str(json_part).map_err(|e| {
        TesRouteError::BadRequest(format!(
            "invalid FreeCode credential: expected fcv3:{{refreshToken,dpopPrivateJwk}} JSON ({e})"
        ))
    })?;
    let refresh = parsed
        .refresh_token
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| TesRouteError::BadRequest("FreeCode credential missing refreshToken".into()))?;
    let jwk = parsed
        .dpop_jwk
        .ok_or_else(|| TesRouteError::BadRequest("FreeCode credential missing dpopPrivateJwk".into()))?;
    if !jwk.valid() {
        return Err(TesRouteError::BadRequest(
            "FreeCode credential has an invalid DPoP key".into(),
        ));
    }
    Ok((refresh, jwk))
}

/// Imports an existing desktop credential: exchanges the refresh token once to
/// validate it and fetch the account identity, then stores the connection.
pub async fn import_freecode_credential(
    store: &Store,
    auth_origin: &str,
    api_origin: &str,
    version: &str,
    label: Option<&str>,
    email_hint: Option<&str>,
    raw: &str,
) -> Result<ProviderConnection> {
    let (refresh_token, jwk) = parse_freecode_credential(raw)?;
    let salt = random_hex(16);
    let mut auth = FreecodeAuthData {
        refresh_token,
        dpop_jwk: Some(jwk.clone()),
        device_salt: Some(salt.clone()),
        install_id: Some(identity::install_id_for_salt(&salt)),
        ..Default::default()
    };
    refresh_auth_data(auth_origin, version, &mut auth).await?;
    let access = auth.access_token.clone().unwrap_or_default();
    let user = fetch_session(api_origin, version, &jwk, &auth, &access)
        .await
        .unwrap_or_default();
    auth.device_registered = !user.user_id.is_empty();
    let conn = upsert_freecode_connection(
        store,
        label,
        email_hint,
        &auth,
        Some(&user.user_id),
        Some(&user.email),
        Some(&user.name),
    )
    .await?;
    // If an existing connection kept its original device salt, register that
    // identity now so the first inference does not hit device_verification_required.
    if let Some(final_auth) = conn
        .auth_data_json
        .as_deref()
        .and_then(|s| serde_json::from_str::<FreecodeAuthData>(s).ok())
        && final_auth.device_salt != auth.device_salt
        && let Some(token) = final_auth.access_token.clone().filter(|t| !t.is_empty())
    {
        let _ = fetch_session(api_origin, version, &jwk, &final_auth, &token).await;
    }
    Ok(conn)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_fcv3_desktop_credential() {
        let jwk = Jwk::generate().unwrap();
        let payload = json!({
            "refreshToken": "fc_rt_abc",
            "dpopPrivateJwk": jwk,
        });
        let raw = format!("fcv3:{payload}");
        let (refresh, parsed) = parse_freecode_credential(&raw).unwrap();
        assert_eq!(refresh, "fc_rt_abc");
        assert_eq!(parsed, jwk);

        let snake = json!({
            "refresh_token": "fc_rt_def",
            "dpop_jwk": jwk,
        });
        let (refresh2, _) = parse_freecode_credential(&snake.to_string()).unwrap();
        assert_eq!(refresh2, "fc_rt_def");
    }

    #[test]
    fn rejects_incomplete_credentials() {
        assert!(parse_freecode_credential("not json").is_err());
        assert!(parse_freecode_credential(r#"{"refreshToken":"x"}"#).is_err());
        assert!(parse_freecode_credential(r#"{"dpopPrivateJwk":{"kty":"EC"}}"#).is_err());
    }
}
