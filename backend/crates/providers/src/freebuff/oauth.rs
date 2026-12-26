use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tesie_core::{ProviderConnection, Result, TesRouteError};
use tesie_store::{Store, now_ms};

use crate::antigravity::oauth::{OAuthSessionPollStatus, StartedOAuthFlow};

pub const FREEBUFF_ORIGIN: &str = "https://freebuff.com";
pub const FREEBUFF_CODE_URL: &str = "https://freebuff.com/api/auth/cli/code";
pub const FREEBUFF_STATUS_URL: &str = "https://freebuff.com/api/auth/cli/status";
pub const FREEBUFF_API_BASE: &str = "https://www.codebuff.com/api/v1";
pub const FREEBUFF_SESSION_URL: &str = "https://www.codebuff.com/api/v1/freebuff/session";
pub const FREEBUFF_MODELS_URL: &str = "https://www.codebuff.com/api/v1/freebuff/models";
pub const FREEBUFF_DEVICE_KEYS_URL: &str = "https://www.codebuff.com/api/v1/freebuff/device-keys";
pub const FREEBUFF_ADMISSION_URL: &str =
    "https://www.codebuff.com/api/v1/freebuff/session/admission";
pub const FREEBUFF_SESSION_ATTEMPT_URL: &str =
    "https://www.codebuff.com/api/v1/freebuff/session/attempt";
pub const FREEBUFF_AGENT_RUNS_URL: &str = "https://www.codebuff.com/api/v1/agent-runs";
pub const FREEBUFF_CHAT_URL: &str = "https://www.codebuff.com/api/v1/chat/completions";
pub const FREEBUFF_ME_URL: &str = "https://www.codebuff.com/api/v1/me?fields=id%2Cemail";
pub const FREEBUFF_UA_AUTH: &str = "Bun/1.3.14";

pub fn http_client() -> &'static reqwest::Client {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .timeout(Duration::from_secs(25))
            .build()
            .expect("build freebuff http client")
    })
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct FreebuffAuthData {
    #[serde(default)]
    pub auth_token: String,
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub user_id: Option<String>,
    #[serde(default)]
    pub fingerprint_id: Option<String>,
    #[serde(default)]
    pub access_tier: Option<String>,
    #[serde(default)]
    pub last_validated_at: Option<i64>,
}

fn random_hex(bytes: usize) -> String {
    let mut b = vec![0u8; bytes];
    rand::thread_rng().fill_bytes(&mut b);
    hex::encode(b)
}

fn generate_fingerprint_id() -> String {
    let mut b = [0u8; 6];
    rand::thread_rng().fill_bytes(&mut b);
    let encoded = URL_SAFE_NO_PAD.encode(b);
    format!("codebuff-cli-{}", encoded.chars().take(8).collect::<String>())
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

pub async fn start_freebuff_oauth_flow(
    store: Store,
    sessions: Arc<Mutex<HashMap<String, OAuthSessionPollStatus>>>,
) -> Result<StartedOAuthFlow> {
    let state = random_hex(16);
    let fingerprint_id = generate_fingerprint_id();

    let response = http_client()
        .post(FREEBUFF_CODE_URL)
        .header("Content-Type", "application/json")
        .header("Accept", "application/json")
        .header("User-Agent", FREEBUFF_UA_AUTH)
        .json(&json!({ "fingerprintId": fingerprint_id }))
        .send()
        .await
        .map_err(|e| TesRouteError::Upstream {
            status: 502,
            message: format!("Freebuff login start failed: {e}"),
        })?;

    let status = response.status().as_u16();
    let raw = response.text().await.unwrap_or_default();
    if !(200..300).contains(&status) {
        return Err(TesRouteError::Upstream {
            status,
            message: format!("Freebuff login start failed (HTTP {status}): {raw}"),
        });
    }

    let payload: Value = serde_json::from_str(&raw).map_err(|e| TesRouteError::Internal(format!(
        "parse Freebuff login start response: {e}"
    )))?;

    let login_url = payload
        .get("loginUrl")
        .or_else(|| payload.get("login_url"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let fingerprint_hash = payload
        .get("fingerprintHash")
        .or_else(|| payload.get("fingerprint_hash"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let expires_at = payload
        .get("expiresAt")
        .or_else(|| payload.get("expires_at"))
        .map(|v| match v {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        })
        .unwrap_or_default();

    if login_url.is_empty() || fingerprint_hash.is_empty() {
        return Err(TesRouteError::Upstream {
            status: 502,
            message: "Freebuff login start response missing loginUrl or fingerprintHash".into(),
        });
    }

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
    let poll_fp = fingerprint_id.clone();
    let poll_hash = fingerprint_hash;
    let poll_expires = expires_at;
    let poll_sessions = sessions.clone();
    tokio::spawn(async move {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(300);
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
                        error: Some("Freebuff login timed out before authorization".into()),
                    },
                );
                return;
            }
            tokio::time::sleep(Duration::from_secs(2)).await;

            let resp = http_client()
                .get(FREEBUFF_STATUS_URL)
                .query(&[
                    ("fingerprintId", poll_fp.as_str()),
                    ("fingerprintHash", poll_hash.as_str()),
                    ("expiresAt", poll_expires.as_str()),
                ])
                .header("Accept", "application/json")
                .header("User-Agent", FREEBUFF_UA_AUTH)
                .send()
                .await;
            let Ok(resp) = resp else {
                continue;
            };
            let code = resp.status().as_u16();
            let text = resp.text().await.unwrap_or_default();
            if code == 401 || code == 404 {
                continue;
            }
            if !(200..300).contains(&code) {
                if code >= 500 {
                    continue;
                }
                set_session_status(
                    &poll_sessions,
                    &poll_state,
                    OAuthSessionPollStatus {
                        state: poll_state.clone(),
                        status: "error".into(),
                        connection_id: None,
                        email: None,
                        error: Some(format!("Freebuff login status failed (HTTP {code}): {text}")),
                    },
                );
                return;
            }

            let Ok(payload) = serde_json::from_str::<Value>(&text) else {
                continue;
            };
            let user = payload.get("user").unwrap_or(&payload);
            let token = user
                .get("authToken")
                .or_else(|| user.get("auth_token"))
                .or_else(|| user.get("token"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            if token.is_empty() {
                continue;
            }
            let email = user
                .get("email")
                .and_then(Value::as_str)
                .map(str::to_string);
            let name = user.get("name").and_then(Value::as_str).map(str::to_string);
            let user_id = user
                .get("id")
                .or_else(|| user.get("userId"))
                .and_then(|v| match v {
                    Value::String(s) => Some(s.clone()),
                    Value::Number(n) => Some(n.to_string()),
                    _ => None,
                });

            match upsert_freebuff_connection(
                &store,
                name.as_deref(),
                email.as_deref(),
                &token,
                user_id.as_deref(),
                Some(&poll_fp),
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
    });

    Ok(StartedOAuthFlow {
        state,
        auth_url: login_url,
        redirect_uri: FREEBUFF_ORIGIN.to_string(),
    })
}

pub async fn upsert_freebuff_connection(
    store: &Store,
    label: Option<&str>,
    email_hint: Option<&str>,
    raw_token: &str,
    user_id: Option<&str>,
    fingerprint_id: Option<&str>,
) -> Result<ProviderConnection> {
    let token = raw_token.trim();
    if token.is_empty() {
        return Err(TesRouteError::BadRequest(
            "Freebuff auth token cannot be empty".into(),
        ));
    }

    let email = email_hint
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let clean_label = label
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let auth = FreebuffAuthData {
        auth_token: token.to_string(),
        email: email.clone(),
        name: clean_label.clone(),
        user_id: user_id.map(str::to_string),
        fingerprint_id: fingerprint_id.map(str::to_string),
        access_tier: None,
        last_validated_at: Some(now_ms()),
    };
    let auth_json = serde_json::to_string(&auth).map_err(|e| TesRouteError::Internal(e.to_string()))?;

    let name = clean_label
        .or_else(|| email.clone())
        .unwrap_or_else(|| "Freebuff Account".to_string());

    let conn_id = if let Some(uid) = user_id.map(str::trim).filter(|s| !s.is_empty()) {
        format!("freebuff-{uid}")
    } else {
        format!(
            "freebuff-{}",
            &hex::encode(Sha256::digest(token.as_bytes()))[..16]
        )
    };

    let conn = store
        .connections()
        .upsert_oauth_connection(&conn_id, "freebuff", &name, email.as_deref(), token, &auth_json)
        .await?;

    let snapshot = super::quota::default_snapshot(None);
    let _ = super::quota::persist_snapshot(store, &conn.id, &snapshot).await;

    Ok(conn)
}

pub async fn import_freebuff_token(
    store: &Store,
    label: Option<&str>,
    email_hint: Option<&str>,
    raw_token: &str,
) -> Result<ProviderConnection> {
    upsert_freebuff_connection(store, label, email_hint, raw_token, None, None).await
}
