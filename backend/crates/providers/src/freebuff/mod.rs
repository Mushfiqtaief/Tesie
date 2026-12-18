pub mod oauth;
pub mod quota;

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use bytes::Bytes;
use futures::{Stream, StreamExt};
use rand::Rng;
use rand::seq::SliceRandom;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tesie_core::{
    FreebuffQuotaSnapshot, ParsedModel, ProviderConnection, Result, TesRouteError, UsageLogInput,
    WireFormat, freebuff_route, normalize_routing_strategy,
};
use tesie_proxy::{MihomoController, RelayRequest};
use tesie_store::{Store, now_ms};

use crate::antigravity::oauth::{OAuthSessionPollStatus, StartedOAuthFlow};
use crate::freebuff::oauth::{
    FreebuffAuthData, FREEBUFF_AGENT_RUNS_URL, FREEBUFF_CHAT_URL, FREEBUFF_SESSION_URL,
    FREEBUFF_UA_AUTH, FREEBUFF_UA_CHAT,
};
use crate::opencode::executor::{
    ActiveRequestInfo, AttemptLeg, ProviderRequest, ProviderStreamResponse, extract_dial_phase,
};
use crate::opencode::fingerprint::ToolRenameMap;
use crate::translator::StreamTranslator;
use crate::translator::sse::{SsePreCommit, pre_commit_sse_response};
use crate::translator::translate_request;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FreebuffAccountView {
    pub id: String,
    pub name: String,
    pub email: Option<String>,
    pub enabled: bool,
    pub status: String,
    pub cooldown_until: Option<i64>,
    pub last_error: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    pub access_tier: Option<String>,
    pub quota: Option<FreebuffQuotaSnapshot>,
}

pub struct FreebuffEngine {
    store: Store,
    mihomo: Arc<MihomoController>,
    rr_cursor: AtomicUsize,
    active_requests: Arc<Mutex<HashMap<String, ActiveRequestInfo>>>,
    last_signal: Arc<Mutex<Option<(String, i64)>>>,
    last_error: Arc<Mutex<Option<(String, i64)>>>,
    oauth_sessions: Arc<Mutex<HashMap<String, OAuthSessionPollStatus>>>,
}

struct FreebuffStreamGuard {
    key: String,
    active: Arc<Mutex<HashMap<String, ActiveRequestInfo>>>,
}

impl Drop for FreebuffStreamGuard {
    fn drop(&mut self) {
        if let Ok(mut g) = self.active.lock() {
            g.remove(&self.key);
        }
    }
}

fn generate_client_session_id() -> String {
    const ALPHABET: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut rng = rand::thread_rng();
    (0..13)
        .map(|_| ALPHABET[rng.gen_range(0..ALPHABET.len())] as char)
        .collect()
}

fn apply_buffy_prompt(body: &mut Value) {
    let Some(messages) = body.get_mut("messages").and_then(Value::as_array_mut) else {
        return;
    };
    let has_buffy = messages
        .first()
        .map(|m| {
            m.get("role").and_then(Value::as_str) == Some("system")
                && m.get("content")
                    .and_then(Value::as_str)
                    .is_some_and(|c| c.trim_start().starts_with("You are Buffy"))
        })
        .unwrap_or(false);
    if !has_buffy {
        messages.insert(
            0,
            json!({ "role": "system", "content": "You are Buffy, the strategic coding assistant." }),
        );
    }
}

fn attempt_leg(
    attempt: usize,
    proxy: &str,
    egress_ip: Option<String>,
    status: u16,
    latency_ms: i64,
    phase: &str,
    model: &str,
    wire_model: &str,
    cooldown_applied: Option<String>,
    session_id: Option<String>,
    detail: Option<String>,
) -> AttemptLeg {
    AttemptLeg {
        attempt,
        proxy: proxy.to_string(),
        egress_ip,
        status,
        latency_ms,
        phase: phase.to_string(),
        model: Some(model.to_string()),
        wire_model: Some(wire_model.to_string()),
        reasoning_level: None,
        cooldown_applied,
        session_id,
        detail: detail.map(|s| s.chars().take(220).collect()),
    }
}

impl FreebuffEngine {
    pub fn new(store: Store, mihomo: Arc<MihomoController>) -> Self {
        Self {
            store,
            mihomo,
            rr_cursor: AtomicUsize::new(0),
            active_requests: Arc::new(Mutex::new(HashMap::new())),
            last_signal: Arc::new(Mutex::new(None)),
            last_error: Arc::new(Mutex::new(None)),
            oauth_sessions: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub fn active_requests_snapshot(&self) -> Vec<ActiveRequestInfo> {
        let now = now_ms();
        let mut g = self.active_requests.lock().unwrap();
        g.retain(|_, v| now.saturating_sub(v.started_at) < 120_000);
        g.values().cloned().collect()
    }

    pub fn recent_signals(&self) -> (Option<(String, i64)>, Option<(String, i64)>) {
        (
            self.last_signal.lock().unwrap().clone(),
            self.last_error.lock().unwrap().clone(),
        )
    }

    pub async fn start_oauth(&self) -> Result<StartedOAuthFlow> {
        oauth::start_freebuff_oauth_flow(self.store.clone(), self.oauth_sessions.clone()).await
    }

    pub fn poll_oauth(&self, state: &str) -> Option<OAuthSessionPollStatus> {
        self.oauth_sessions.lock().ok()?.get(state).cloned()
    }

    pub async fn import_token(
        &self,
        label: Option<&str>,
        email_hint: Option<&str>,
        token: &str,
    ) -> Result<ProviderConnection> {
        oauth::import_freebuff_token(&self.store, label, email_hint, token).await
    }

    pub async fn list_accounts(&self) -> Result<Vec<FreebuffAccountView>> {
        let now = now_ms();
        let conns = self.store.connections().list_for_provider("freebuff").await?;
        let mut views = Vec::with_capacity(conns.len());
        for c in conns {
            let auth: FreebuffAuthData = c
                .auth_data_json
                .as_deref()
                .and_then(|s| serde_json::from_str(s).ok())
                .unwrap_or_default();
            let cooling = c.cooldown_until.map(|u| u > now).unwrap_or(false);
            let status = if !c.enabled {
                "disabled".to_string()
            } else if cooling {
                "cooling".to_string()
            } else {
                "ready".to_string()
            };
            let quota = Some(quota::refreshed_snapshot(&c));
            views.push(FreebuffAccountView {
                id: c.id,
                name: c.name,
                email: c.email.or(auth.email),
                enabled: c.enabled,
                status,
                cooldown_until: c.cooldown_until,
                last_error: c.last_error,
                created_at: c.created_at,
                updated_at: c.updated_at,
                access_tier: quota.as_ref().and_then(|q| q.access_tier.clone()),
                quota,
            });
        }
        Ok(views)
    }

    pub async fn refresh_all_account_quotas(&self) -> Result<usize> {
        let conns = self.store.connections().list_for_provider("freebuff").await?;
        let mut refreshed = 0;
        for c in conns.iter().filter(|c| c.enabled) {
            let snap = quota::refreshed_snapshot(c);
            if quota::persist_snapshot(&self.store, &c.id, &snap).await.is_ok() {
                refreshed += 1;
            }
        }
        Ok(refreshed)
    }

    pub async fn refresh_single_account_quota(&self, id: &str) -> Result<FreebuffQuotaSnapshot> {
        let conn = self
            .store
            .connections()
            .get_connection(id)
            .await?
            .ok_or_else(|| TesRouteError::NotFound(format!("Connection {id} not found")))?;
        let snap = quota::refreshed_snapshot(&conn);
        quota::persist_snapshot(&self.store, &conn.id, &snap).await?;
        Ok(snap)
    }

    pub async fn execute_chat(
        &self,
        req: ProviderRequest,
        parsed: ParsedModel,
    ) -> Result<ProviderStreamResponse> {
        let now = now_ms();
        let cfg = self
            .store
            .provider_configs()
            .get_or_default("freebuff")
            .await?;
        if !cfg.enabled {
            return Err(TesRouteError::BadRequest(
                "provider 'freebuff' is currently disabled in Provider Settings".into(),
            ));
        }

        let all_conns = self.store.connections().list_for_provider("freebuff").await?;
        let enabled_conns: Vec<ProviderConnection> = all_conns
            .into_iter()
            .filter(|c| c.enabled)
            .collect();
        if enabled_conns.is_empty() {
            return Err(TesRouteError::BadRequest(
                "No enabled Freebuff accounts configured. Connect freebuff.com via OAuth or import a Freebuff auth token.".into(),
            ));
        }

        let strategy = normalize_routing_strategy(&cfg.routing_strategy, "round-robin");
        let (mut ready, mut cooling): (Vec<ProviderConnection>, Vec<ProviderConnection>) =
            enabled_conns.into_iter().partition(|c| {
                c.cooldown_until.map(|u| u <= now).unwrap_or(true)
            });

        if ready.is_empty() {
            cooling.sort_by_key(|c| c.cooldown_until.unwrap_or(0));
            ready = cooling;
            cooling = Vec::new();
        }

        match strategy.as_str() {
            "round-robin" => {
                let n = ready.len();
                if n > 1 {
                    let start = self.rr_cursor.fetch_add(1, Ordering::Relaxed) % n;
                    ready.rotate_left(start);
                }
            }
            "random" => {
                let mut rng = rand::thread_rng();
                ready.shuffle(&mut rng);
            }
            _ => {}
        }
        ready.extend(cooling);

        let (canonical_model, _) = tesie_core::canonical_freebuff_model(&parsed.model_id);
        let Some((route_model, upstream_model, agent_id)) = freebuff_route(&canonical_model) else {
            return Err(TesRouteError::BadRequest(format!(
                "Unsupported Freebuff model '{}'",
                parsed.model_id
            )));
        };
        let canonical_model = route_model.to_string();

        let mut base_body = translate_request(
            req.source_format,
            WireFormat::OpenAiChat,
            &canonical_model,
            &req.body,
        );
        if let Some(obj) = base_body.as_object_mut() {
            obj.insert("model".into(), Value::String(upstream_model.to_string()));
            obj.insert("stream".into(), Value::Bool(true));
        }
        apply_buffy_prompt(&mut base_body);

        let proxies = self
            .store
            .proxies()
            .list_for_provider_config(&cfg)
            .await
            .unwrap_or_default();
        let mihomo_states = self.mihomo.fetch_proxy_states().await.unwrap_or_default();

        let mut attempt_legs: Vec<AttemptLeg> = Vec::new();
        let mut last_error: Option<String> = None;
        let mut attempt_num = 0;

        for conn in ready {
            attempt_num += 1;
            let attempt_start = now_ms();

            let mut auth_data: FreebuffAuthData = conn
                .auth_data_json
                .as_deref()
                .and_then(|s| serde_json::from_str(s).ok())
                .unwrap_or_default();
            let token = if !auth_data.auth_token.trim().is_empty() {
                auth_data.auth_token.trim().to_string()
            } else {
                conn.api_key.clone().unwrap_or_default().trim().to_string()
            };
            if auth_data.auth_token.trim().is_empty() && !token.is_empty() {
                auth_data.auth_token = token.clone();
            }
            if token.is_empty() {
                attempt_legs.push(attempt_leg(
                    attempt_num,
                    "NONE",
                    None,
                    401,
                    1,
                    "token_missing",
                    &canonical_model,
                    upstream_model,
                    None,
                    None,
                    Some("No Freebuff auth token available for account".into()),
                ));
                continue;
            }

            let proxy_node_opt = conn
                .sticky_proxy_id
                .as_deref()
                .or(conn.proxy_node_id.as_deref())
                .and_then(|pid| proxies.iter().find(|p| p.id == pid || p.name == pid))
                .or_else(|| {
                    proxies.iter().find(|p| {
                        mihomo_states
                            .get(&p.name)
                            .map(|s| s.alive)
                            .unwrap_or(p.is_direct || p.alive)
                    })
                });
            let proxy_name = proxy_node_opt
                .map(|p| p.name.clone())
                .unwrap_or_else(|| "DIRECT".to_string());
            let egress_display = proxy_node_opt
                .and_then(|p| p.egress_ip.clone().or_else(|| p.ip.clone()));

            let session_resp = self
                .mihomo
                .relay(RelayRequest {
                    target_url: FREEBUFF_SESSION_URL.into(),
                    proxy_name: proxy_name.clone(),
                    method: "POST".into(),
                    fingerprint: "standard".into(),
                    timeout_ms: 30_000,
                    upstream_authorization: Some(format!("Bearer {token}")),
                    headers: vec![
                        ("Content-Type".into(), "application/json".into()),
                        ("Accept".into(), "application/json".into()),
                        ("User-Agent".into(), FREEBUFF_UA_AUTH.into()),
                        ("x-freebuff-model".into(), upstream_model.to_string()),
                    ],
                    body: Bytes::from_static(b"{}"),
                })
                .await;

            let session_value: Value = match session_resp {
                Ok(resp) => {
                    let code = resp.status().as_u16();
                    let text = resp.text().await.unwrap_or_default();
                    if !(200..300).contains(&code) {
                        let lat = (now_ms() - attempt_start).max(1);
                        let phrasing = if code == 429 || code == 401 || code == 403 {
                            format!("HTTP {code}")
                        } else {
                            format!("upstream_http_{code}")
                        };
                        if code == 429 || code == 401 || code == 403 {
                            let cd_secs = if code == 429 { 60_000 } else { 300_000 };
                            let _ = self
                                .store
                                .connections()
                                .record_cooldown(
                                    &conn.id,
                                    now_ms() + cd_secs,
                                    &format!("Freebuff session failed (HTTP {code})"),
                                    now_ms(),
                                )
                                .await;
                        }
                        attempt_legs.push(attempt_leg(
                            attempt_num,
                            &proxy_name,
                            egress_display.clone(),
                            code,
                            lat,
                            &phrasing,
                            &canonical_model,
                            upstream_model,
                            Some(format!("session_http_{code}")),
                            None,
                            Some(text.clone()),
                        ));
                        last_error = Some(format!(
                            "Freebuff session failed (HTTP {code}): {}",
                            text.chars().take(200).collect::<String>()
                        ));
                        continue;
                    }
                    serde_json::from_str(&text).unwrap_or_else(|_| json!({}))
                }
                Err(err) => {
                    let msg = err.to_string();
                    attempt_legs.push(attempt_leg(
                        attempt_num,
                        &proxy_name,
                        egress_display.clone(),
                        502,
                        (now_ms() - attempt_start).max(1),
                        "session_transport",
                        &canonical_model,
                        upstream_model,
                        None,
                        None,
                        Some(msg.clone()),
                    ));
                    last_error = Some(msg);
                    continue;
                }
            };

            let instance_id = quota::parse_session_instance_id(&session_value);
            if instance_id.is_empty() {
                attempt_legs.push(attempt_leg(
                    attempt_num,
                    &proxy_name,
                    egress_display.clone(),
                    502,
                    (now_ms() - attempt_start).max(1),
                    "session_missing_instance",
                    &canonical_model,
                    upstream_model,
                    None,
                    None,
                    Some(session_value.to_string()),
                ));
                last_error = Some("Freebuff session response missing instanceId".into());
                continue;
            }
            quota::record_session_success(&self.store, &conn, &canonical_model, &session_value).await;

            let run_id = match self
                .mihomo
                .relay(RelayRequest {
                    target_url: FREEBUFF_AGENT_RUNS_URL.into(),
                    proxy_name: proxy_name.clone(),
                    method: "POST".into(),
                    fingerprint: "standard".into(),
                    timeout_ms: 30_000,
                    upstream_authorization: Some(format!("Bearer {token}")),
                    headers: vec![
                        ("Content-Type".into(), "application/json".into()),
                        ("Accept".into(), "application/json".into()),
                        ("User-Agent".into(), FREEBUFF_UA_AUTH.into()),
                    ],
                    body: Bytes::from(
                        serde_json::to_vec(&json!({ "action": "START", "agentId": agent_id }))
                            .unwrap_or_default(),
                    ),
                })
                .await
            {
                Ok(resp) => {
                    let code = resp.status().as_u16();
                    let text = resp.text().await.unwrap_or_default();
                    if (200..300).contains(&code) {
                        serde_json::from_str::<Value>(&text)
                            .ok()
                            .and_then(|v| v.get("runId").and_then(Value::as_str).map(str::to_string))
                            .unwrap_or_default()
                    } else {
                        String::new()
                    }
                }
                Err(_) => String::new(),
            };

            let client_session_id = generate_client_session_id();
            let mut chat_body = base_body.clone();
            if let Some(obj) = chat_body.as_object_mut() {
                let mut meta = obj
                    .get("codebuff_metadata")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                meta.insert("run_id".into(), Value::String(run_id.clone()));
                meta.insert("cost_mode".into(), Value::String("free".into()));
                meta.insert("client_id".into(), Value::String(client_session_id));
                meta.insert("freebuff_instance_id".into(), Value::String(instance_id.clone()));
                obj.insert("codebuff_metadata".into(), Value::Object(meta));
            }

            let mut chat_headers = vec![
                ("Content-Type".into(), "application/json".into()),
                ("Accept".into(), "application/json, text/event-stream".into()),
                ("User-Agent".into(), FREEBUFF_UA_CHAT.into()),
                ("x-freebuff-instance-id".into(), instance_id.clone()),
                ("x-codebuff-agent-id".into(), agent_id.to_string()),
            ];
            if !run_id.is_empty() {
                chat_headers.push(("x-codebuff-run-id".into(), run_id.clone()));
            }

            let relay_resp = self
                .mihomo
                .relay(RelayRequest {
                    target_url: FREEBUFF_CHAT_URL.into(),
                    proxy_name: proxy_name.clone(),
                    method: "POST".into(),
                    fingerprint: "standard".into(),
                    timeout_ms: 120_000,
                    upstream_authorization: Some(format!("Bearer {token}")),
                    headers: chat_headers,
                    body: Bytes::from(serde_json::to_vec(&chat_body).unwrap_or_default()),
                })
                .await;

            let resp = match relay_resp {
                Ok(r) => r,
                Err(err) => {
                    let msg = err.to_string();
                    attempt_legs.push(attempt_leg(
                        attempt_num,
                        &proxy_name,
                        egress_display.clone(),
                        502,
                        (now_ms() - attempt_start).max(1),
                        "relay_transport",
                        &canonical_model,
                        upstream_model,
                        None,
                        Some(run_id.clone()),
                        Some(msg.clone()),
                    ));
                    last_error = Some(msg);
                    continue;
                }
            };

            let status_code = resp.status().as_u16();

            if status_code == 429 || status_code == 401 || status_code == 403 {
                let err_text = resp.text().await.unwrap_or_default();
                let lat = (now_ms() - attempt_start).max(1);
                let (cd_ms, phase) = match status_code {
                    429 => (60_000, "rate_limited"),
                    401 => (300_000, "unauthorized"),
                    _ => (300_000, "forbidden"),
                };
                let _ = self
                    .store
                    .connections()
                    .record_cooldown(
                        &conn.id,
                        now_ms() + cd_ms,
                        &format!("Freebuff chat failed (HTTP {status_code})"),
                        now_ms(),
                    )
                    .await;
                attempt_legs.push(attempt_leg(
                    attempt_num,
                    &proxy_name,
                    egress_display.clone(),
                    status_code,
                    lat,
                    phase,
                    &canonical_model,
                    upstream_model,
                    Some(format!("{}s backoff", cd_ms / 1000)),
                    Some(run_id.clone()),
                    Some(err_text),
                ));
                last_error = Some(format!("Freebuff chat HTTP {status_code}"));
                continue;
            }

            if !resp.status().is_success() {
                let lat = (now_ms() - attempt_start).max(1);
                let is_dial_failed = status_code == 502
                    && resp.headers().get("x-tesie-proxy-used").is_none()
                    && resp.headers().get("x-tesroute-proxy-used").is_none();
                let err_text = resp.text().await.unwrap_or_default();
                let phase = if is_dial_failed {
                    format!("upstream_dial_{}", extract_dial_phase(&err_text))
                } else {
                    format!("upstream_http_{status_code}")
                };
                attempt_legs.push(attempt_leg(
                    attempt_num,
                    &proxy_name,
                    egress_display.clone(),
                    status_code,
                    lat,
                    &phase,
                    &canonical_model,
                    upstream_model,
                    None,
                    Some(run_id.clone()),
                    Some(err_text.clone()),
                ));
                last_error = Some(format!(
                    "Freebuff HTTP {status_code}: {}",
                    err_text.chars().take(200).collect::<String>()
                ));
                continue;
            }

            if !run_id.is_empty() {
                let token_clone = token.clone();
                let run_clone = run_id.clone();
                tokio::spawn(async move {
                    let _ = oauth::http_client()
                        .post(FREEBUFF_AGENT_RUNS_URL)
                        .header("Authorization", format!("Bearer {token_clone}"))
                        .header("Content-Type", "application/json")
                        .header("User-Agent", FREEBUFF_UA_AUTH)
                        .json(&json!({
                            "action": "FINISH",
                            "runId": run_clone,
                            "status": "completed",
                            "totalSteps": 1,
                            "directCredits": 0,
                            "totalCredits": 0
                        }))
                        .send()
                        .await;
                });
            }

            match pre_commit_sse_response(resp).await {
                SsePreCommit::Ok { stream } => {
                    let _ = self.store.connections().clear_error(&conn.id, now_ms()).await;
                    *self.last_signal.lock().unwrap() = Some(("freebuff".to_string(), now_ms()));
                    return Ok(self.wrap_success_stream(
                        stream,
                        req,
                        canonical_model,
                        proxy_name,
                        egress_display,
                        attempt_legs,
                        attempt_start,
                    ));
                }
                SsePreCommit::UpstreamError { raw_detail, .. } => {
                    attempt_legs.push(attempt_leg(
                        attempt_num,
                        &proxy_name,
                        egress_display.clone(),
                        502,
                        (now_ms() - attempt_start).max(1),
                        "sse_upstream_error",
                        &canonical_model,
                        upstream_model,
                        None,
                        None,
                        Some(raw_detail.clone()),
                    ));
                    last_error = Some(raw_detail);
                    continue;
                }
                SsePreCommit::TransportError(msg) => {
                    attempt_legs.push(attempt_leg(
                        attempt_num,
                        &proxy_name,
                        egress_display.clone(),
                        502,
                        (now_ms() - attempt_start).max(1),
                        "sse_stream_transport",
                        &canonical_model,
                        upstream_model,
                        None,
                        None,
                        Some(msg.clone()),
                    ));
                    last_error = Some(msg);
                    continue;
                }
            }
        }

        let attempts = attempt_legs.len().max(1);
        let err_summary = last_error.unwrap_or_else(|| "All Freebuff accounts failed".into());
        *self.last_error.lock().unwrap() = Some(("freebuff".to_string(), now_ms()));

        let _ = self
            .store
            .usage()
            .insert_log(UsageLogInput {
                request_id: req.request_id.clone(),
                api_key_id: req.api_key_id.clone(),
                provider_id: "freebuff".to_string(),
                model: parsed.model_id.clone(),
                proxy_name: "NONE".into(),
                egress_ip: None,
                status_code: 502,
                prompt_tokens: 0,
                cached_tokens: 0,
                completion_tokens: 0,
                total_tokens: 0,
                latency_ms: (now_ms() - now).max(1),
                ttft_ms: None,
                tokens_per_sec: None,
                error_kind: Some("exhausted".into()),
                error_detail: Some(err_summary.clone()),
                upstream_url: Some(FREEBUFF_CHAT_URL.into()),
                attempt_count: attempts as i64,
                attempt_trace: serde_json::to_string(&attempt_legs).ok(),
                session_id: None,
                wire_format: Some("openai".into()),
            })
            .await;

        Err(TesRouteError::UpstreamsExhausted {
            attempts,
            last_phase: "freebuff_exhausted".into(),
            message: err_summary,
        })
    }

    fn wrap_success_stream<S>(
        &self,
        upstream: S,
        req: ProviderRequest,
        model_id: String,
        proxy_name: String,
        egress_ip: Option<String>,
        prior_legs: Vec<AttemptLeg>,
        attempt_start: i64,
    ) -> ProviderStreamResponse
    where
        S: Stream<Item = std::result::Result<Bytes, reqwest::Error>> + Send + Unpin + 'static,
    {
        let store = self.store.clone();
        let source_format = req.source_format;
        let translator = StreamTranslator::new(
            source_format,
            WireFormat::OpenAiChat,
            model_id.clone(),
            ToolRenameMap::default(),
        );
        let provider_id = "freebuff".to_string();

        {
            let mut active = self.active_requests.lock().unwrap();
            active.insert(
                req.request_id.clone(),
                ActiveRequestInfo {
                    request_id: req.request_id.clone(),
                    provider_id: provider_id.clone(),
                    model: model_id.clone(),
                    proxy_name: proxy_name.clone(),
                    egress_ip: egress_ip.clone(),
                    started_at: attempt_start,
                },
            );
        }
        let guard = FreebuffStreamGuard {
            key: req.request_id.clone(),
            active: self.active_requests.clone(),
        };
        let last_signal = self.last_signal.clone();

        struct FreebuffStreamState<S> {
            upstream: S,
            translator: StreamTranslator,
            pending: std::collections::VecDeque<Bytes>,
            finished: bool,
            committed: bool,
            store: Store,
            provider_id: String,
            model_id: String,
            proxy_name: String,
            egress_ip: Option<String>,
            request_id: String,
            api_key_id: Option<String>,
            prior_legs: Vec<AttemptLeg>,
            attempt_start: i64,
            first_token_at: Option<i64>,
            _guard: FreebuffStreamGuard,
            last_signal: Arc<Mutex<Option<(String, i64)>>>,
        }

        let initial = FreebuffStreamState {
            upstream,
            translator,
            pending: std::collections::VecDeque::new(),
            finished: false,
            committed: false,
            store,
            provider_id: provider_id.clone(),
            model_id: model_id.clone(),
            proxy_name: proxy_name.clone(),
            egress_ip: egress_ip.clone(),
            request_id: req.request_id.clone(),
            api_key_id: req.api_key_id.clone(),
            prior_legs,
            attempt_start,
            first_token_at: None,
            _guard: guard,
            last_signal,
        };

        let stream = futures::stream::unfold(initial, |mut st| async move {
            loop {
                if let Some(chunk) = st.pending.pop_front() {
                    return Some((Ok(chunk), st));
                }

                if st.finished {
                    if !st.committed {
                        st.committed = true;
                        let usage = st.translator.usage;
                        let now = now_ms();
                        if let Ok(mut g) = st.last_signal.lock() {
                            *g = Some((st.provider_id.clone(), now));
                        }
                        let latency_ms = (now - st.attempt_start).max(1);
                        let ttft_ms = st.first_token_at.map(|t| (t - st.attempt_start).max(1));
                        let tps = if usage.completion_tokens > 0 {
                            let win = match st.first_token_at {
                                Some(t) if now - t >= 200 => now - t,
                                _ => latency_ms.max(50),
                            };
                            let raw = (usage.completion_tokens as f64) * 1000.0 / (win as f64);
                            Some(((raw.min(500.0)) * 100.0).round() / 100.0)
                        } else {
                            None
                        };

                        let mut legs = st.prior_legs.clone();
                        legs.push(AttemptLeg {
                            attempt: legs.len() + 1,
                            proxy: st.proxy_name.clone(),
                            egress_ip: st.egress_ip.clone(),
                            status: 200,
                            latency_ms,
                            phase: "ok".into(),
                            model: Some(st.model_id.clone()),
                            wire_model: Some(st.model_id.clone()),
                            reasoning_level: None,
                            cooldown_applied: None,
                            session_id: None,
                            detail: None,
                        });

                        let total = usage.prompt_tokens + usage.completion_tokens;
                        let _ = st
                            .store
                            .usage()
                            .insert_log(UsageLogInput {
                                request_id: st.request_id.clone(),
                                api_key_id: st.api_key_id.clone(),
                                provider_id: st.provider_id.clone(),
                                model: st.model_id.clone(),
                                proxy_name: st.proxy_name.clone(),
                                egress_ip: st.egress_ip.clone(),
                                status_code: 200,
                                prompt_tokens: usage.prompt_tokens,
                                cached_tokens: 0,
                                completion_tokens: usage.completion_tokens,
                                total_tokens: total,
                                latency_ms,
                                ttft_ms,
                                tokens_per_sec: tps,
                                error_kind: None,
                                error_detail: None,
                                upstream_url: Some(FREEBUFF_CHAT_URL.into()),
                                attempt_count: legs.len() as i64,
                                attempt_trace: serde_json::to_string(&legs).ok(),
                                session_id: None,
                                wire_format: Some("openai".into()),
                            })
                            .await;
                    }
                    return None;
                }

                match st.upstream.next().await {
                    Some(Ok(bytes)) => {
                        let frames = st.translator.push_bytes(&bytes);
                        if st.first_token_at.is_none()
                            && frames.iter().any(|f| f.as_ref() != b"data: [DONE]\n\n")
                        {
                            st.first_token_at = Some(now_ms());
                        }
                        for f in frames {
                            st.pending.push_back(f);
                        }
                    }
                    Some(Err(err)) => {
                        st.finished = true;
                        return Some((
                            Err(TesRouteError::ProxyRelay(format!(
                                "freebuff provider upstream stream error: {err}"
                            ))),
                            st,
                        ));
                    }
                    None => {
                        for f in st.translator.finish() {
                            st.pending.push_back(f);
                        }
                        st.finished = true;
                    }
                }
            }
        });

        ProviderStreamResponse {
            stream: Box::pin(stream),
            provider_id,
            proxy_name,
            egress_ip,
            model: model_id,
            source_format,
        }
    }
}
