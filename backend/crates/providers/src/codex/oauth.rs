use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tesie_core::{ProviderConnection, Result, TesRouteError};
use tesie_proxy::MihomoController;
use tesie_store::connections::CreateConnectionInput;
use tesie_store::{now_ms, Store};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use url::Url;

use crate::antigravity::oauth::{OAuthSessionPollStatus, StartedOAuthFlow};

pub const CODEX_CLIENT_ID: &str = "app_EMoamEEZ73f0CkXaXp7hrann";
pub const CODEX_AUTH_URL: &str = "https://auth.openai.com/oauth/authorize";
pub const CODEX_TOKEN_URL: &str = "https://auth.openai.com/oauth/token";
pub const CODEX_SCOPE: &str = "openid profile email offline_access";
pub const CODEX_FIXED_PORT: u16 = 1455;
pub const CODEX_CALLBACK_PATH: &str = "/auth/callback";
pub const CODEX_CLI_VERSION: &str = "0.167.1";

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct CodexAuthData {
    pub access_token: String,
    pub refresh_token: String,
    #[serde(default)]
    pub id_token: Option<String>,
    #[serde(default)]
    pub expires_at_ms: Option<i64>,
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub chatgpt_account_id: Option<String>,
    #[serde(default)]
    pub chatgpt_plan_type: Option<String>,
    #[serde(default)]
    pub last_refresh_at: Option<i64>,
}

fn generate_pkce() -> (String, String) {
    let mut random_bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut random_bytes);
    let verifier = URL_SAFE_NO_PAD.encode(random_bytes);

    let mut hasher = Sha256::new();
    hasher.update(verifier.as_bytes());
    let hash = hasher.finalize();
    let challenge = URL_SAFE_NO_PAD.encode(hash);

    (verifier, challenge)
}

fn random_hex(bytes: usize) -> String {
    let mut b = vec![0u8; bytes];
    rand::thread_rng().fill_bytes(&mut b);
    hex::encode(b)
}

pub fn decode_jwt_payload(jwt: &str) -> Option<Value> {
    let parts: Vec<&str> = jwt.split('.').collect();
    if parts.len() < 2 {
        return None;
    }
    let payload_b64 = parts[1];
    let padded = match payload_b64.len() % 4 {
        2 => format!("{payload_b64}=="),
        3 => format!("{payload_b64}="),
        _ => payload_b64.to_string(),
    };
    let clean = padded.replace('-', "+").replace('_', "/");
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(clean.as_bytes())
        .or_else(|_| URL_SAFE_NO_PAD.decode(padded.trim_end_matches('=')))
        .ok()?;
    serde_json::from_slice(&bytes).ok()
}

pub fn extract_codex_account_info(
    id_token: Option<&str>,
    access_token: Option<&str>,
) -> (Option<String>, Option<String>, Option<String>) {
    let mut email = None;
    let mut account_id = None;
    let mut plan_type = None;

    if let Some(tok) = id_token
        && let Some(payload) = decode_jwt_payload(tok)
    {
        if let Some(em) = payload.get("email").and_then(Value::as_str) {
            email = Some(em.to_string());
        }
        if let Some(auth) = payload.get("https://api.openai.com/auth").and_then(Value::as_object) {
            if let Some(acc) = auth.get("chatgpt_account_id").and_then(Value::as_str) {
                account_id = Some(acc.to_string());
            }
            if let Some(plan) = auth.get("chatgpt_plan_type").and_then(Value::as_str) {
                plan_type = Some(plan.to_string());
            }
        }
        if account_id.is_none() {
            account_id = payload.get("account_id").and_then(Value::as_str).map(String::from);
        }
        if plan_type.is_none() {
            plan_type = payload.get("plan_type").and_then(Value::as_str).map(String::from);
        }
    }

    if email.is_none()
        && let Some(tok) = access_token
        && let Some(payload) = decode_jwt_payload(tok)
    {
        email = payload
            .get("email")
            .or_else(|| payload.get("preferred_username"))
            .or_else(|| payload.get("sub"))
            .and_then(Value::as_str)
            .map(String::from);
    }

    (email, account_id, plan_type)
}

/// Starts an OpenAI Codex PKCE OAuth flow on port 1455 (falling back to dynamic port if busy).
pub async fn start_codex_oauth_flow(
    store: Store,
    mihomo: Arc<MihomoController>,
    sessions: Arc<std::sync::Mutex<HashMap<String, OAuthSessionPollStatus>>>,
    pkce_store: Arc<std::sync::Mutex<HashMap<String, (String, String)>>>,
) -> Result<StartedOAuthFlow> {
    let listener = match TcpListener::bind(format!("127.0.0.1:{CODEX_FIXED_PORT}")).await {
        Ok(l) => l,
        Err(_) => TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|e| TesRouteError::Internal(format!("bind codex oauth callback port: {e}")))?,
    };
    let port = listener
        .local_addr()
        .map_err(|e| TesRouteError::Internal(format!("codex oauth callback addr: {e}")))?
        .port();

    let redirect_uri = format!("http://localhost:{port}{CODEX_CALLBACK_PATH}");
    let (code_verifier, code_challenge) = generate_pkce();
    let state = random_hex(16);

    let mut auth_url = Url::parse(CODEX_AUTH_URL)
        .map_err(|e| TesRouteError::Internal(format!("parse codex auth url: {e}")))?;
    auth_url
        .query_pairs_mut()
        .append_pair("response_type", "code")
        .append_pair("client_id", CODEX_CLIENT_ID)
        .append_pair("redirect_uri", &redirect_uri)
        .append_pair("scope", CODEX_SCOPE)
        .append_pair("code_challenge", &code_challenge)
        .append_pair("code_challenge_method", "S256")
        .append_pair("id_token_add_organizations", "true")
        .append_pair("codex_cli_simplified_flow", "true")
        .append_pair("originator", "codex_cli_rs")
        .append_pair("state", &state);

    let auth_url_str = auth_url.to_string();

    {
        let mut guard = sessions.lock().unwrap();
        guard.insert(
            state.clone(),
            OAuthSessionPollStatus {
                state: state.clone(),
                status: "pending".into(),
                connection_id: None,
                email: None,
                error: None,
            },
        );
    }
    {
        let mut pguard = pkce_store.lock().unwrap();
        pguard.insert(state.clone(), (code_verifier.clone(), redirect_uri.clone()));
    }

    let state_clone = state.clone();
    let pkce_store_clone = pkce_store.clone();
    let sessions_clone = sessions.clone();
    let redirect_clone = redirect_uri.clone();

    tokio::spawn(async move {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(300);
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                let mut guard = sessions_clone.lock().unwrap();
                if let Some(entry) = guard.get_mut(&state_clone)
                    && entry.status == "pending"
                {
                    entry.status = "error".into();
                    entry.error = Some("OAuth login timed out before callback arrived".into());
                }
                return;
            }

            let accept_res = tokio::time::timeout(remaining, listener.accept()).await;
            let Ok(Ok((mut stream, _))) = accept_res else {
                let mut guard = sessions_clone.lock().unwrap();
                if let Some(entry) = guard.get_mut(&state_clone)
                    && entry.status == "pending"
                {
                    entry.status = "error".into();
                    entry.error = Some("OAuth login timed out before callback arrived".into());
                }
                return;
            };

            let mut buf = vec![0u8; 8192];
            let n = tokio::time::timeout(Duration::from_secs(5), stream.read(&mut buf))
                .await
                .ok()
                .and_then(std::result::Result::ok)
                .unwrap_or(0);
            if n == 0 {
                continue;
            }

            let req_text = String::from_utf8_lossy(&buf[..n]);
            let first_line = req_text.lines().next().unwrap_or("");
            let path_query = first_line.split_whitespace().nth(1).unwrap_or("/");

            if path_query.starts_with("/favicon")
                || (!path_query.contains("code=") && !path_query.contains("error="))
            {
                let _ = stream
                    .write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n")
                    .await;
                let _ = stream.shutdown().await;
                continue;
            }

            let full_cb = format!("http://localhost:{port}{path_query}");
            let (stored_verifier, _) = {
                let guard = pkce_store_clone.lock().unwrap();
                guard.get(&state_clone).cloned().unwrap_or_default()
            };

            let outcome = complete_codex_oauth_from_callback_or_code(
                &store,
                &mihomo,
                &full_cb,
                Some(&redirect_clone),
                Some(&stored_verifier),
            )
            .await;

            let (html, status_entry) = match outcome {
                Ok(conn) => {
                    let email_lbl = conn.email.clone().unwrap_or_else(|| conn.name.clone());
                    let page = format!(
                        "<!doctype html><html><head><meta charset='utf-8'><title>Tesie · OpenAI Codex Connected</title>\
                         <style>body{{background:#09090b;color:#fafafa;font-family:system-ui,sans-serif;display:flex;align-items:center;justify-content:center;height:100vh;margin:0}}\
                         .box{{border:1px solid #10b981;background:#062319;padding:32px 36px;border-radius:16px;max-width:440px;text-align:center}}\
                         h1{{font-size:18px;margin:0 0 8px;color:#34d399}}p{{font-size:13px;color:#a7f3d0;margin:0}}</style></head>\
                         <body><div class='box'><h1>OpenAI Codex Connected</h1><p>{email_lbl} is now linked to Tesie. Returning to Tesie…</p></div>\
                         <script>setTimeout(()=>{{try{{window.close()}}catch(_){{}}}},800)</script></body></html>"
                    );
                    (
                        page,
                        OAuthSessionPollStatus {
                            state: state_clone.clone(),
                            status: "completed".into(),
                            connection_id: Some(conn.id),
                            email: conn.email,
                            error: None,
                        },
                    )
                }
                Err(err) => {
                    let page = format!(
                        "<!doctype html><html><head><meta charset='utf-8'><title>Tesie · OAuth Error</title>\
                         <style>body{{background:#09090b;color:#fafafa;font-family:system-ui,sans-serif;display:flex;align-items:center;justify-content:center;height:100vh;margin:0}}\
                         .box{{border:1px solid #3f1d1d;background:#181012;padding:32px 36px;border-radius:16px;max-width:460px;text-align:center}}\
                         h1{{font-size:18px;margin:0 0 8px;color:#ef4444}}p{{font-size:13px;color:#d4d4d8;margin:0}}</style></head>\
                         <body><div class='box'><h1>Codex OAuth Failed</h1><p>{err}</p></div></body></html>"
                    );
                    (
                        page,
                        OAuthSessionPollStatus {
                            state: state_clone.clone(),
                            status: "error".into(),
                            connection_id: None,
                            email: None,
                            error: Some(err.to_string()),
                        },
                    )
                }
            };

            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                html.len(),
                html
            );
            let _ = stream.write_all(resp.as_bytes()).await;
            let _ = stream.shutdown().await;

            let mut guard = sessions_clone.lock().unwrap();
            guard.insert(state_clone.clone(), status_entry);
            return;
        }
    });

    Ok(StartedOAuthFlow {
        auth_url: auth_url_str,
        state,
        redirect_uri,
    })
}

pub async fn complete_codex_oauth_from_callback_or_code(
    store: &Store,
    _mihomo: &Arc<MihomoController>,
    callback_or_code: &str,
    redirect_uri: Option<&str>,
    code_verifier: Option<&str>,
) -> Result<ProviderConnection> {
    let clean = callback_or_code.trim();
    let (code, inferred_redirect) = if clean.contains("://") || clean.contains("code=") {
        let dummy = if clean.starts_with('/') {
            format!("http://localhost{clean}")
        } else {
            clean.to_string()
        };
        let parsed = Url::parse(&dummy)
            .map_err(|e| TesRouteError::BadRequest(format!("invalid callback url: {e}")))?;

        if let Some(err) = parsed.query_pairs().find(|(k, _)| k == "error") {
            let desc = parsed
                .query_pairs()
                .find(|(k, _)| k == "error_description")
                .map(|(_, v)| v.to_string())
                .unwrap_or_else(|| err.1.to_string());
            return Err(TesRouteError::BadRequest(format!("Codex OAuth rejected: {desc}")));
        }

        let code = parsed
            .query_pairs()
            .find(|(k, _)| k == "code")
            .map(|(_, v)| v.to_string())
            .ok_or_else(|| TesRouteError::BadRequest("no code= found in callback URL".into()))?;

        let red = format!(
            "{}://{}{}",
            parsed.scheme(),
            parsed.host_str().unwrap_or("localhost"),
            if let Some(p) = parsed.port() {
                format!(":{p}{}", parsed.path())
            } else {
                parsed.path().to_string()
            }
        );
        (code, Some(red))
    } else {
        (clean.to_string(), None)
    };

    let effective_redirect = redirect_uri
        .map(String::from)
        .or(inferred_redirect)
        .unwrap_or_else(|| format!("http://localhost:{CODEX_FIXED_PORT}{CODEX_CALLBACK_PATH}"));

    let verifier = code_verifier.unwrap_or("");

    let form_builder = Url::parse_with_params(
        "http://x",
        &[
            ("grant_type", "authorization_code"),
            ("client_id", CODEX_CLIENT_ID),
            ("code", code.as_str()),
            ("redirect_uri", effective_redirect.as_str()),
            ("code_verifier", verifier),
        ],
    )
    .map_err(|e| TesRouteError::Internal(e.to_string()))?;
    let body_str = form_builder.query().unwrap_or("").to_string();

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(25))
        .build()
        .map_err(|e| TesRouteError::Internal(e.to_string()))?;

    let resp = client
        .post(CODEX_TOKEN_URL)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .header("Accept", "application/json")
        .header("User-Agent", format!("codex_cli_rs/{CODEX_CLI_VERSION}"))
        .body(body_str)
        .send()
        .await
        .map_err(|e| TesRouteError::Upstream {
            status: 502,
            message: format!("Codex token exchange failed: {e}"),
        })?;

    let status = resp.status().as_u16();
    let resp_bytes = resp.bytes().await.unwrap_or_default().to_vec();

    if status != 200 {
        let err_text = String::from_utf8_lossy(&resp_bytes);
        return Err(TesRouteError::Upstream {
            status,
            message: format!("Codex token exchange failed (HTTP {status}): {err_text}"),
        });
    }

    let token_json: Value = serde_json::from_slice(&resp_bytes)
        .map_err(|e| TesRouteError::Internal(format!("parse token response: {e}")))?;

    let access_token = token_json.get("access_token").and_then(Value::as_str).unwrap_or("");
    let refresh_token = token_json.get("refresh_token").and_then(Value::as_str).unwrap_or("");
    let id_token = token_json.get("id_token").and_then(Value::as_str);
    let expires_in = token_json.get("expires_in").and_then(Value::as_i64).unwrap_or(3600);

    if access_token.is_empty() || refresh_token.is_empty() {
        return Err(TesRouteError::Upstream {
            status: 502,
            message: "Codex token exchange response missing access_token or refresh_token".into(),
        });
    }

    let (email, account_id, plan_type) = extract_codex_account_info(id_token, Some(access_token));
    let now = now_ms();
    let expires_at_ms = now + (expires_in * 1000);

    let auth_data = CodexAuthData {
        access_token: access_token.to_string(),
        refresh_token: refresh_token.to_string(),
        id_token: id_token.map(String::from),
        expires_at_ms: Some(expires_at_ms),
        email: email.clone(),
        chatgpt_account_id: account_id.clone(),
        chatgpt_plan_type: plan_type.clone(),
        last_refresh_at: Some(now),
    };

    let name = email.clone().unwrap_or_else(|| {
        if let Some(plan) = &plan_type {
            format!("ChatGPT ({plan})")
        } else {
            "OpenAI Codex Account".into()
        }
    });

    let auth_json = serde_json::to_string(&auth_data).map_err(|e| TesRouteError::Internal(e.to_string()))?;

    let conn = store
        .connections()
        .create_connection(CreateConnectionInput {
            provider_id: "codex".into(),
            name,
            email,
            api_key: Some(access_token.to_string()),
            auth_data_json: Some(auth_json),
            proxy_node_id: None,
            enabled: Some(true),
        })
        .await?;

    Ok(conn)
}

pub async fn import_codex_refresh_token(
    store: &Store,
    _mihomo: &Arc<MihomoController>,
    label: Option<&str>,
    email_hint: Option<&str>,
    raw_refresh_token: &str,
) -> Result<ProviderConnection> {
    let clean_token = raw_refresh_token.trim();
    if clean_token.is_empty() {
        return Err(TesRouteError::BadRequest("refresh token cannot be empty".into()));
    }

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(25))
        .build()
        .map_err(|e| TesRouteError::Internal(e.to_string()))?;

    let req_body = json!({
        "client_id": CODEX_CLIENT_ID,
        "grant_type": "refresh_token",
        "refresh_token": clean_token
    });

    let resp = client
        .post(CODEX_TOKEN_URL)
        .header("Content-Type", "application/json")
        .header("Accept", "application/json")
        .header("User-Agent", format!("codex_cli_rs/{CODEX_CLI_VERSION}"))
        .json(&req_body)
        .send()
        .await
        .map_err(|e| TesRouteError::Upstream {
            status: 502,
            message: format!("Codex token refresh direct failed: {e}"),
        })?;

    let status = resp.status().as_u16();
    let resp_bytes = resp.bytes().await.unwrap_or_default().to_vec();

    if status != 200 {
        let err_text = String::from_utf8_lossy(&resp_bytes);
        return Err(TesRouteError::Upstream {
            status,
            message: format!("Failed to validate Codex refresh token (HTTP {status}): {err_text}"),
        });
    }

    let token_json: Value = serde_json::from_slice(&resp_bytes)
        .map_err(|e| TesRouteError::Internal(format!("parse token response: {e}")))?;

    let access_token = token_json.get("access_token").and_then(Value::as_str).unwrap_or("");
    let new_refresh = token_json.get("refresh_token").and_then(Value::as_str).unwrap_or(clean_token);
    let id_token = token_json.get("id_token").and_then(Value::as_str);
    let expires_in = token_json.get("expires_in").and_then(Value::as_i64).unwrap_or(3600);

    let (inferred_email, account_id, plan_type) = extract_codex_account_info(id_token, Some(access_token));
    let final_email = email_hint.map(String::from).or(inferred_email);
    let now = now_ms();
    let expires_at_ms = now + (expires_in * 1000);

    let auth_data = CodexAuthData {
        access_token: access_token.to_string(),
        refresh_token: new_refresh.to_string(),
        id_token: id_token.map(String::from),
        expires_at_ms: Some(expires_at_ms),
        email: final_email.clone(),
        chatgpt_account_id: account_id.clone(),
        chatgpt_plan_type: plan_type.clone(),
        last_refresh_at: Some(now),
    };

    let name = label.map(String::from).unwrap_or_else(|| {
        if let Some(em) = &final_email {
            em.clone()
        } else if let Some(plan) = &plan_type {
            format!("ChatGPT ({plan})")
        } else {
            "OpenAI Codex Account".into()
        }
    });

    let auth_json = serde_json::to_string(&auth_data).map_err(|e| TesRouteError::Internal(e.to_string()))?;

    let conn = store
        .connections()
        .create_connection(CreateConnectionInput {
            provider_id: "codex".into(),
            name,
            email: final_email,
            api_key: Some(access_token.to_string()),
            auth_data_json: Some(auth_json),
            proxy_node_id: None,
            enabled: Some(true),
        })
        .await?;

    Ok(conn)
}

pub async fn refresh_codex_tokens(
    _mihomo: &Arc<MihomoController>,
    refresh_token: &str,
) -> Result<(String, String, Option<String>, i64)> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(25))
        .build()
        .map_err(|e| TesRouteError::Internal(e.to_string()))?;

    let req_body = json!({
        "client_id": CODEX_CLIENT_ID,
        "grant_type": "refresh_token",
        "refresh_token": refresh_token
    });

    let resp = client
        .post(CODEX_TOKEN_URL)
        .header("Content-Type", "application/json")
        .header("Accept", "application/json")
        .header("User-Agent", format!("codex_cli_rs/{CODEX_CLI_VERSION}"))
        .json(&req_body)
        .send()
        .await
        .map_err(|e| TesRouteError::Upstream {
            status: 502,
            message: format!("Codex token refresh direct failed: {e}"),
        })?;

    let status = resp.status().as_u16();
    let resp_bytes = resp.bytes().await.unwrap_or_default().to_vec();

    if status != 200 {
        let err_text = String::from_utf8_lossy(&resp_bytes);
        return Err(TesRouteError::Upstream {
            status,
            message: format!("Codex token refresh failed (HTTP {status}): {err_text}"),
        });
    }

    let token_json: Value = serde_json::from_slice(&resp_bytes)
        .map_err(|e| TesRouteError::Internal(format!("parse token response: {e}")))?;

    let access_token = token_json.get("access_token").and_then(Value::as_str).unwrap_or("");
    let new_refresh = token_json.get("refresh_token").and_then(Value::as_str).unwrap_or(refresh_token);
    let id_token = token_json.get("id_token").and_then(Value::as_str).map(String::from);
    let expires_in = token_json.get("expires_in").and_then(Value::as_i64).unwrap_or(3600);

    if access_token.is_empty() {
        return Err(TesRouteError::Upstream {
            status: 502,
            message: "Codex token refresh missing access_token".into(),
        });
    }

    Ok((access_token.to_string(), new_refresh.to_string(), id_token, expires_in))
}
