pub mod oauth;
pub mod quota;

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use bytes::Bytes;
use futures::{Stream, StreamExt};
use rand::seq::SliceRandom;
use serde::{Deserialize, Serialize};
use tesie_core::{
    normalize_routing_strategy, CodexQuotaSnapshot, ParsedModel, ProviderConnection, Result,
    TesRouteError, UsageLogInput, WireFormat,
};
use tesie_proxy::{MihomoController, RelayRequest};
use tesie_store::{now_ms, Store};
use tracing::warn;

use crate::antigravity::oauth::{OAuthSessionPollStatus, StartedOAuthFlow};
use crate::codex::oauth::{
    refresh_codex_tokens, start_codex_oauth_flow, CodexAuthData, CODEX_CLI_VERSION,
};
use crate::opencode::executor::{
    extract_dial_phase, ActiveRequestInfo, AttemptLeg, ProviderRequest, ProviderStreamResponse,
};
use crate::opencode::fingerprint::ToolRenameMap;
use crate::translator::translate_request;
use crate::translator::sse::{pre_commit_sse_response, SsePreCommit};
use crate::translator::StreamTranslator;

pub const CODEX_RESPONSES_URL: &str = "https://chatgpt.com/backend-api/codex/responses";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CodexAccountView {
    pub id: String,
    pub name: String,
    pub email: Option<String>,
    pub enabled: bool,
    pub status: String,
    pub plan_type: Option<String>,
    pub chatgpt_account_id: Option<String>,
    pub cooldown_until: Option<i64>,
    pub last_error: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    pub quota: Option<CodexQuotaSnapshot>,
}

pub struct CodexEngine {
    store: Store,
    mihomo: Arc<MihomoController>,
    rr_cursor: AtomicUsize,
    active_requests: Arc<Mutex<HashMap<String, ActiveRequestInfo>>>,
    last_signal: Arc<Mutex<Option<(String, i64)>>>,
    last_error: Arc<Mutex<Option<(String, i64)>>>,
    oauth_sessions: Arc<Mutex<HashMap<String, OAuthSessionPollStatus>>>,
    pkce_store: Arc<Mutex<HashMap<String, (String, String)>>>,
    listener_active: Arc<std::sync::atomic::AtomicBool>,
}

struct CodexStreamGuard {
    key: String,
    active: Arc<Mutex<HashMap<String, ActiveRequestInfo>>>,
}

impl Drop for CodexStreamGuard {
    fn drop(&mut self) {
        if let Ok(mut g) = self.active.lock() {
            g.remove(&self.key);
        }
    }
}

impl CodexEngine {
    pub fn new(store: Store, mihomo: Arc<MihomoController>) -> Self {
        Self {
            store,
            mihomo,
            rr_cursor: AtomicUsize::new(0),
            active_requests: Arc::new(Mutex::new(HashMap::new())),
            last_signal: Arc::new(Mutex::new(None)),
            last_error: Arc::new(Mutex::new(None)),
            oauth_sessions: Arc::new(Mutex::new(HashMap::new())),
            pkce_store: Arc::new(Mutex::new(HashMap::new())),
            listener_active: Arc::new(std::sync::atomic::AtomicBool::new(false)),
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
        start_codex_oauth_flow(
            self.store.clone(),
            self.mihomo.clone(),
            self.oauth_sessions.clone(),
            self.pkce_store.clone(),
            self.listener_active.clone(),
        )
        .await
    }

    pub fn poll_oauth(&self, state: &str) -> Option<OAuthSessionPollStatus> {
        self.oauth_sessions.lock().ok()?.get(state).cloned()
    }

    pub async fn complete_oauth_manual(
        &self,
        callback_or_code: &str,
        redirect_uri: Option<&str>,
        code_verifier: Option<&str>,
    ) -> Result<ProviderConnection> {
        oauth::complete_codex_oauth_from_callback_or_code(
            &self.store,
            &self.mihomo,
            callback_or_code,
            redirect_uri,
            code_verifier,
            Some(&self.pkce_store),
        )
        .await
    }

    pub async fn import_refresh_token(
        &self,
        label: Option<&str>,
        email_hint: Option<&str>,
        refresh_token: &str,
    ) -> Result<ProviderConnection> {
        oauth::import_codex_refresh_token(
            &self.store,
            &self.mihomo,
            label,
            email_hint,
            refresh_token,
        )
        .await
    }

    pub async fn list_accounts(&self) -> Result<Vec<CodexAccountView>> {
        let now = now_ms();
        let conns = self.store.connections().list_for_provider("codex").await?;
        let mut views = Vec::with_capacity(conns.len());

        for c in conns {
            let auth: CodexAuthData = c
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

            let quota: Option<CodexQuotaSnapshot> = c
                .quota_json
                .as_deref()
                .and_then(|s| serde_json::from_str(s).ok());

            views.push(CodexAccountView {
                id: c.id,
                name: c.name,
                email: c.email.or(auth.email),
                enabled: c.enabled,
                status,
                plan_type: auth.chatgpt_plan_type,
                chatgpt_account_id: auth.chatgpt_account_id,
                cooldown_until: c.cooldown_until,
                last_error: c.last_error,
                created_at: c.created_at,
                updated_at: c.updated_at,
                quota,
            });
        }

        Ok(views)
    }

    pub async fn refresh_all_account_quotas(&self) -> Result<usize> {
        let conns = self.store.connections().list_for_provider("codex").await?;
        let mut refreshed = 0;
        for c in conns.iter().filter(|c| c.enabled) {
            if quota::fetch_codex_account_quota(&self.store, &self.mihomo, c)
                .await
                .is_ok()
            {
                refreshed += 1;
            }
        }
        Ok(refreshed)
    }

    pub async fn refresh_single_account_quota(&self, id: &str) -> Result<CodexQuotaSnapshot> {
        let conn = self
            .store
            .connections()
            .get_connection(id)
            .await?
            .ok_or_else(|| TesRouteError::NotFound(format!("Connection {id} not found")))?;
        quota::fetch_codex_account_quota(&self.store, &self.mihomo, &conn).await
    }

    pub async fn redeem_reset_credit(&self, id: &str) -> Result<CodexQuotaSnapshot> {
        quota::redeem_codex_reset_credit(&self.store, &self.mihomo, id).await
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
            .get_or_default("codex")
            .await?;
        if !cfg.enabled {
            return Err(TesRouteError::BadRequest(
                "provider 'codex' (OpenAI Codex) is currently disabled in Provider Settings".into(),
            ));
        }

        let all_conns = self.store.connections().list_for_provider("codex").await?;
        let enabled_conns: Vec<ProviderConnection> =
            all_conns.into_iter().filter(|c| c.enabled).collect();

        if enabled_conns.is_empty() {
            return Err(TesRouteError::BadRequest(
                "No enabled OpenAI Codex accounts configured. Connect your ChatGPT account via OAuth or import your Codex refresh token.".into(),
            ));
        }

        let strategy = normalize_routing_strategy(&cfg.routing_strategy, "round-robin");

        // Partition ready vs cooling connections
        let (mut ready, mut cooling): (Vec<ProviderConnection>, Vec<ProviderConnection>) =
            enabled_conns
                .into_iter()
                .partition(|c| c.cooldown_until.map(|u| u <= now).unwrap_or(true));

        if ready.is_empty() {
            cooling.sort_by_key(|c| c.cooldown_until.unwrap_or(0));
            ready = cooling;
            cooling = Vec::new();
        }

        match strategy.as_str() {
            "round-robin" => {
                let n = ready.len();
                if n > 1 {
                    let start = tesie_core::sticky_round_robin_offset(
                        self.rr_cursor.fetch_add(1, Ordering::Relaxed),
                        n,
                        cfg.routing_sticky_requests,
                    );
                    ready.rotate_left(start);
                }
            }
            "random" => {
                let mut rng = rand::thread_rng();
                ready.shuffle(&mut rng);
            }
            _ => {} // fallback preserves database sort
        }

        ready.extend(cooling);

        let mut attempt_legs: Vec<AttemptLeg> = Vec::new();
        let mut last_error: Option<String> = None;
        let mut attempt_num = 0;

        let proxies = self
            .store
            .proxies()
            .list_for_provider_config(&cfg)
            .await
            .unwrap_or_default();
        let mihomo_states = self.mihomo.fetch_proxy_states().await.unwrap_or_default();

        let (canonical_model, _) = tesie_core::catalog::canonical_codex_model(&parsed.model_id);

        // Convert incoming request body (AnthropicMessages, OpenAiChat, or OpenAiResponses) to Responses API payload
        let responses_body = translate_request(
            req.source_format,
            WireFormat::OpenAiResponses,
            &canonical_model,
            &req.body,
        );
        let body_bytes = Bytes::from(serde_json::to_vec(&responses_body).unwrap_or_default());

        for conn in ready {
            attempt_num += 1;
            let attempt_start = now_ms();

            // Check if token needs refreshing
            let mut auth_data: CodexAuthData = conn
                .auth_data_json
                .as_deref()
                .and_then(|s| serde_json::from_str(s).ok())
                .unwrap_or_default();

            let token_expired = auth_data
                .expires_at_ms
                .map(|exp| exp <= attempt_start + 180_000)
                .unwrap_or(false);

            if token_expired && !auth_data.refresh_token.is_empty() {
                match refresh_codex_tokens(&self.mihomo, &auth_data.refresh_token).await {
                    Ok((new_acc, new_ref, new_id, exp_in)) => {
                        auth_data.access_token = new_acc.clone();
                        auth_data.refresh_token = new_ref.clone();
                        if let Some(id) = new_id {
                            auth_data.id_token = Some(id);
                        }
                        let new_exp = now_ms() + (exp_in * 1000);
                        auth_data.expires_at_ms = Some(new_exp);
                        auth_data.last_refresh_at = Some(now_ms());

                        if let Ok(json_str) = serde_json::to_string(&auth_data) {
                            let _ = self
                                .store
                                .connections()
                                .update_auth_data(&conn.id, &new_acc, &json_str, now_ms())
                                .await;
                        }
                    }
                    Err(err) => {
                        warn!(account = %conn.name, "Codex token refresh failed: {err}");
                    }
                }
            }

            let access_token = auth_data.access_token.trim().to_string();
            if access_token.is_empty() {
                attempt_legs.push(AttemptLeg {
                    attempt: attempt_num,
                    proxy: "NONE".into(),
                    egress_ip: None,
                    status: 401,
                    latency_ms: 1,
                    phase: "token_missing".into(),
                    model: Some(parsed.model_id.clone()),
                    wire_model: Some(canonical_model.clone()),
                    reasoning_level: None,
                    cooldown_applied: None,
                    session_id: None,
                    detail: Some("No access token available for Codex account".into()),
                });
                continue;
            }

            // Select proxy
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

            let mut req_headers = vec![
                ("Content-Type".into(), "application/json".into()),
                ("Accept".into(), "text/event-stream".into()),
                ("originator".into(), "codex_cli_rs".into()),
                ("User-Agent".into(), format!("codex_cli_rs/{CODEX_CLI_VERSION}")),
                ("version".into(), CODEX_CLI_VERSION.into()),
                ("session_id".into(), req.request_id.clone()),
            ];

            if let Some(acc_id) = &auth_data.chatgpt_account_id {
                if !acc_id.is_empty() {
                    req_headers.push(("ChatGPT-Account-ID".into(), acc_id.clone()));
                }
            }

            let relay_req = RelayRequest {
                target_url: CODEX_RESPONSES_URL.into(),
                proxy_name: proxy_name.clone(),
                method: "POST".into(),
                fingerprint: "standard".into(),
                timeout_ms: 120_000,
                upstream_authorization: Some(format!("Bearer {access_token}")),
                fresh_connection: false,
                headers: req_headers,
                body: body_bytes.clone(),
            };

            let relay_resp = self.mihomo.relay(relay_req).await;
            let resp = match relay_resp {
                Ok(r) => r,
                Err(err) => {
                    let msg = err.to_string();
                    attempt_legs.push(AttemptLeg {
                        attempt: attempt_num,
                        proxy: proxy_name.clone(),
                        egress_ip: egress_display,
                        status: 502,
                        latency_ms: (now_ms() - attempt_start).max(1),
                        phase: "relay_transport".into(),
                        model: Some(parsed.model_id.clone()),
                        wire_model: Some(canonical_model.clone()),
                        reasoning_level: None,
                        cooldown_applied: None,
                        session_id: None,
                        detail: Some(msg.chars().take(220).collect()),
                    });
                    last_error = Some(msg);
                    continue;
                }
            };

            let status_code = resp.status().as_u16();

            // 429 Rate Limit
            if status_code == 429 {
                let err_text = resp.text().await.unwrap_or_default();
                let lat = (now_ms() - attempt_start).max(1);
                let cd_until = now_ms() + 60_000;
                let _ = self
                    .store
                    .connections()
                    .record_cooldown(&conn.id, cd_until, "Codex Rate limited (HTTP 429)", now_ms())
                    .await;
                attempt_legs.push(AttemptLeg {
                    attempt: attempt_num,
                    proxy: proxy_name.clone(),
                    egress_ip: egress_display,
                    status: 429,
                    latency_ms: lat,
                    phase: "rate_limited".into(),
                    model: Some(parsed.model_id.clone()),
                    wire_model: Some(canonical_model.clone()),
                    reasoning_level: None,
                    cooldown_applied: Some("60s backoff".into()),
                    session_id: None,
                    detail: Some(err_text.chars().take(220).collect()),
                });
                last_error = Some("OpenAI Codex rate limit (429)".into());
                continue;
            }

            // 401 Unauthorized / Token Expired
            if status_code == 401 {
                let err_text = resp.text().await.unwrap_or_default();
                let lat = (now_ms() - attempt_start).max(1);
                let cd_until = now_ms() + 300_000;
                let _ = self
                    .store
                    .connections()
                    .record_cooldown(&conn.id, cd_until, "Session Expired (HTTP 401)", now_ms())
                    .await;
                attempt_legs.push(AttemptLeg {
                    attempt: attempt_num,
                    proxy: proxy_name.clone(),
                    egress_ip: egress_display,
                    status: 401,
                    latency_ms: lat,
                    phase: "unauthorized".into(),
                    model: Some(parsed.model_id.clone()),
                    wire_model: Some(canonical_model.clone()),
                    reasoning_level: None,
                    cooldown_applied: None,
                    session_id: None,
                    detail: Some(err_text.chars().take(220).collect()),
                });
                last_error = Some("OpenAI Codex session expired (HTTP 401)".into());
                continue;
            }

            if !resp.status().is_success() {
                let lat = (now_ms() - attempt_start).max(1);
                let is_dial_failed = status_code == 502
                    && resp.headers().get("x-tesie-proxy-used").is_none()
                    && resp.headers().get("x-tesroute-proxy-used").is_none();
                let err_text = resp.text().await.unwrap_or_default();

                if is_dial_failed {
                    let phase = extract_dial_phase(&err_text);
                    attempt_legs.push(AttemptLeg {
                        attempt: attempt_num,
                        proxy: proxy_name.clone(),
                        egress_ip: egress_display,
                        status: 502,
                        latency_ms: lat,
                        phase: format!("upstream_dial_{phase}"),
                        model: Some(parsed.model_id.clone()),
                        wire_model: Some(canonical_model.clone()),
                        reasoning_level: None,
                        cooldown_applied: None,
                        session_id: None,
                        detail: Some(err_text.chars().take(220).collect()),
                    });
                } else {
                    attempt_legs.push(AttemptLeg {
                        attempt: attempt_num,
                        proxy: proxy_name.clone(),
                        egress_ip: egress_display,
                        status: status_code,
                        latency_ms: lat,
                        phase: format!("upstream_http_{status_code}"),
                        model: Some(parsed.model_id.clone()),
                        wire_model: Some(canonical_model.clone()),
                        reasoning_level: None,
                        cooldown_applied: None,
                        session_id: None,
                        detail: Some(err_text.chars().take(220).collect()),
                    });
                }
                last_error = Some(format!("Codex HTTP {status_code}: {}", err_text.chars().take(200).collect::<String>()));
                continue;
            }

            // Success (200 OK)
            match pre_commit_sse_response(resp).await {
                SsePreCommit::Ok { stream } => {
                    let _ = self.store.connections().clear_error(&conn.id, now_ms()).await;
                    *self.last_signal.lock().unwrap() = Some(("codex".to_string(), now_ms()));

                    return Ok(self.wrap_success_stream(
                        stream,
                        req,
                        parsed.model_id.clone(),
                        proxy_name.clone(),
                        egress_display,
                        attempt_legs,
                        attempt_start,
                    ));
                }
                SsePreCommit::UpstreamError { raw_detail, .. } => {
                    let lat = (now_ms() - attempt_start).max(1);
                    attempt_legs.push(AttemptLeg {
                        attempt: attempt_num,
                        proxy: proxy_name.clone(),
                        egress_ip: egress_display,
                        status: 502,
                        latency_ms: lat,
                        phase: "sse_upstream_error".into(),
                        model: Some(parsed.model_id.clone()),
                        wire_model: Some(canonical_model.clone()),
                        reasoning_level: None,
                        cooldown_applied: None,
                        session_id: None,
                        detail: Some(raw_detail.chars().take(220).collect()),
                    });
                    last_error = Some(raw_detail);
                    continue;
                }
                SsePreCommit::TransportError(msg) => {
                    let lat = (now_ms() - attempt_start).max(1);
                    attempt_legs.push(AttemptLeg {
                        attempt: attempt_num,
                        proxy: proxy_name.clone(),
                        egress_ip: egress_display,
                        status: 502,
                        latency_ms: lat,
                        phase: "sse_stream_transport".into(),
                        model: Some(parsed.model_id.clone()),
                        wire_model: Some(canonical_model.clone()),
                        reasoning_level: None,
                        cooldown_applied: None,
                        session_id: None,
                        detail: Some(msg.chars().take(220).collect()),
                    });
                    last_error = Some(msg);
                    continue;
                }
            }
        }

        let attempts = attempt_legs.len().max(1);
        let err_summary = last_error.unwrap_or_else(|| "All OpenAI Codex accounts failed".into());
        *self.last_error.lock().unwrap() = Some(("codex".to_string(), now_ms()));

        let _ = self
            .store
            .usage()
            .insert_log(UsageLogInput {
                request_id: req.request_id.clone(),
                api_key_id: req.api_key_id.clone(),
                provider_id: "codex".to_string(),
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
                upstream_url: Some(CODEX_RESPONSES_URL.into()),
                attempt_count: attempts as i64,
                attempt_trace: serde_json::to_string(&attempt_legs).ok(),
                session_id: None,
                wire_format: Some("openai-responses".into()),
            })
            .await;

        Err(TesRouteError::UpstreamsExhausted {
            attempts,
            last_phase: "codex_exhausted".into(),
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
        // Upstream is OpenAI Responses, downstream client wants req.source_format
        let translator = StreamTranslator::new(
            source_format,
            WireFormat::OpenAiResponses,
            model_id.clone(),
            ToolRenameMap::default(),
        );
        let provider_id = "codex".to_string();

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
        let guard = CodexStreamGuard {
            key: req.request_id.clone(),
            active: self.active_requests.clone(),
        };
        let last_signal = self.last_signal.clone();

        struct CodexStreamState<S> {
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
            _guard: CodexStreamGuard,
            last_signal: Arc<Mutex<Option<(String, i64)>>>,
        }

        let initial = CodexStreamState {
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
                                upstream_url: Some(CODEX_RESPONSES_URL.into()),
                                attempt_count: legs.len() as i64,
                                attempt_trace: serde_json::to_string(&legs).ok(),
                                session_id: None,
                                wire_format: Some("openai-responses".into()),
                            })
                            .await;
                    }
                    return None;
                }

                // Read next upstream chunk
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
                                "codex provider upstream stream error: {err}"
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
