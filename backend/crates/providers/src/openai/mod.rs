use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use bytes::Bytes;
use futures::{Stream, StreamExt};
use rand::seq::SliceRandom;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tesie_core::{
    display_name_for_model, normalize_routing_strategy, ParsedModel, ProviderConnection,
    ProviderKind, ProxyNode, Result, TesRouteError, UsageLogInput, WireFormat,
};
use tesie_proxy::{MihomoController, RelayRequest};
use tesie_store::{now_ms, Store};
use tracing::warn;

use crate::opencode::catalog::infer_model_capabilities;
use crate::opencode::executor::{
    extract_dial_phase, ActiveRequestInfo, AttemptLeg, ProviderRequest, ProviderStreamResponse,
};
use crate::opencode::fingerprint::{
    apply_forced_thinking_level, apply_thinking_level, encode_opencode_body, ToolRenameMap,
};
use crate::translator::sse::{pre_commit_sse_response, SsePreCommit};
use crate::translator::{translate_request, StreamTranslator};

pub const DEFAULT_OPENAI_BASE_URL: &str = "https://api.openai.com/v1";

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct OpenAiAuthData {
    pub base_url: Option<String>,
    pub organization: Option<String>,
    pub project: Option<String>,
}

pub struct OpenAiEngine {
    store: Store,
    mihomo: Arc<MihomoController>,
    rr_cursor: AtomicUsize,
    active_requests: Arc<Mutex<HashMap<String, ActiveRequestInfo>>>,
    last_signal: Arc<Mutex<Option<(String, i64)>>>,
    last_error: Arc<Mutex<Option<(String, i64)>>>,
}

struct OpenAiStreamGuard {
    key: String,
    active: Arc<Mutex<HashMap<String, ActiveRequestInfo>>>,
}

impl Drop for OpenAiStreamGuard {
    fn drop(&mut self) {
        if let Ok(mut g) = self.active.lock() {
            g.remove(&self.key);
        }
    }
}

impl OpenAiEngine {
    pub fn new(store: Store, mihomo: Arc<MihomoController>) -> Self {
        Self {
            store,
            mihomo,
            rr_cursor: AtomicUsize::new(0),
            active_requests: Arc::new(Mutex::new(HashMap::new())),
            last_signal: Arc::new(Mutex::new(None)),
            last_error: Arc::new(Mutex::new(None)),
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

    pub async fn execute_chat(
        &self,
        req: ProviderRequest,
        parsed: ParsedModel,
    ) -> Result<ProviderStreamResponse> {
        let now = now_ms();
        let cfg = self
            .store
            .provider_configs()
            .get_or_default("openai")
            .await?;
        if !cfg.enabled {
            return Err(TesRouteError::BadRequest(
                "provider 'openai' is currently disabled in Provider Settings".into(),
            ));
        }

        // Clean up model id: strip "openai/", "oa/", or "chatgpt/" prefix if present
        let upstream_model_id = if let Some(stripped) = parsed.model_id.strip_prefix("openai/") {
            stripped.to_string()
        } else if let Some(stripped) = parsed.model_id.strip_prefix("oa/") {
            stripped.to_string()
        } else if let Some(stripped) = parsed.model_id.strip_prefix("chatgpt/") {
            stripped.to_string()
        } else {
            parsed.model_id.clone()
        };

        let target_format = WireFormat::OpenAiChat;
        let mut upstream_body = translate_request(
            req.source_format,
            target_format,
            &upstream_model_id,
            &req.body,
        );

        if let Some(obj) = upstream_body.as_object_mut() {
            obj.insert("stream".into(), Value::Bool(true));
            if !obj.contains_key("stream_options") {
                obj.insert("stream_options".into(), json!({ "include_usage": true }));
            }
        }

        let (_, model_has_reasoning, _, _) =
            infer_model_capabilities(&parsed.model_id, None, None, None, None);
        let has_reasoning = model_has_reasoning == Some(true)
            || upstream_model_id.starts_with("o1")
            || upstream_model_id.starts_with("o3")
            || upstream_model_id.starts_with("o4")
            || upstream_model_id.starts_with("gpt-5");

        let reasoning_level = if let Some(ref eff) = parsed.reasoning_effort {
            apply_thinking_level(target_format, &mut upstream_body, eff, true);
            Some(eff.clone())
        } else if has_reasoning {
            apply_forced_thinking_level(target_format, &mut upstream_body, &cfg.thinking_level);
            (!cfg.thinking_level.eq_ignore_ascii_case("auto"))
                .then(|| cfg.thinking_level.clone())
        } else {
            None
        };

        let body_bytes = encode_opencode_body(&upstream_body, target_format)?;

        let all_conns = self.store.connections().list_for_provider("openai").await?;
        if all_conns.is_empty() {
            return Err(TesRouteError::BadRequest(
                "No OpenAI API keys configured. Please add an API key in Provider Settings -> OpenAI.".into(),
            ));
        }

        let mut active_conns: Vec<ProviderConnection> = all_conns
            .into_iter()
            .filter(|c| {
                c.enabled
                    && c.api_key.as_deref().map_or(false, |k| !k.trim().is_empty())
                    && c.cooldown_until.map_or(true, |cd| cd <= now)
            })
            .collect();

        let model_label = display_name_for_model(ProviderKind::OpenAi, &parsed.model_id);
        if active_conns.is_empty() {
            return Err(TesRouteError::ModelQuotaExhausted(format!(
                "All OpenAI API keys for {model_label} are currently disabled or cooling down due to rate limits."
            )));
        }

        // Apply routing strategy (round-robin, random, fallback)
        if active_conns.len() > 1 {
            match normalize_routing_strategy(&cfg.routing_strategy, "round-robin").as_str() {
                "round-robin" => {
                    let off = tesie_core::sticky_round_robin_offset(
                        self.rr_cursor.fetch_add(1, Ordering::Relaxed),
                        active_conns.len(),
                        cfg.routing_sticky_requests,
                    );
                    active_conns.rotate_left(off);
                }
                "random" => {
                    active_conns.shuffle(&mut rand::thread_rng());
                }
                _ => {}
            }
        }

        let mihomo_states = self.mihomo.fetch_proxy_states().await.unwrap_or_default();
        let proxy_candidates = self
            .store
            .proxies()
            .list_for_provider_config(&cfg)
            .await
            .unwrap_or_default();

        let healthy_proxies: Vec<ProxyNode> = proxy_candidates
            .into_iter()
            .filter(|p| {
                mihomo_states
                    .get(&p.name)
                    .map(|s| s.alive)
                    .unwrap_or(p.is_direct || p.alive)
            })
            .collect();

        if healthy_proxies.is_empty() {
            return Err(TesRouteError::ProxyRelay(
                "No healthy proxy available for OpenAI provider".into(),
            ));
        }

        let wire_label = target_format.as_str().to_string();
        let mut attempt_legs: Vec<AttemptLeg> = Vec::new();
        let mut last_error: Option<String> = None;
        const MAX_OPENAI_ATTEMPTS: usize = 4;

        for conn in active_conns {
            if attempt_legs.len() >= MAX_OPENAI_ATTEMPTS {
                warn!(
                    model = %upstream_model_id,
                    attempts = attempt_legs.len(),
                    "OpenAI reached maximum attempt count ({MAX_OPENAI_ATTEMPTS}); failing over"
                );
                break;
            }

            let attempt_start = now_ms();
            let attempt_num = attempt_legs.len() + 1;
            let api_key = match conn.api_key.as_deref().map(str::trim) {
                Some(k) if !k.is_empty() => k.to_string(),
                _ => continue,
            };

            // Parse optional custom base URL, organization, project
            let auth_data: OpenAiAuthData = conn
                .auth_data_json
                .as_deref()
                .and_then(|raw| serde_json::from_str(raw).ok())
                .unwrap_or_default();

            let base_url = auth_data
                .base_url
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(DEFAULT_OPENAI_BASE_URL)
                .trim_end_matches('/');

            let target_url = format!("{base_url}/chat/completions");

            // Resolve proxy: sticky proxy from connection, or healthy proxy from pool
            let proxy_node = if let Some(ref pid) = conn.sticky_proxy_id.or(conn.proxy_node_id.clone())
                && let Some(sp) = healthy_proxies.iter().find(|p| p.id == *pid || p.name == *pid)
            {
                sp.clone()
            } else {
                healthy_proxies[(attempt_num - 1) % healthy_proxies.len()].clone()
            };

            let egress_display = proxy_node
                .egress_ip
                .clone()
                .or_else(|| proxy_node.ip.clone())
                .or_else(|| Some(proxy_node.ip_key()));

            let mut headers = vec![
                ("Content-Type".into(), "application/json".into()),
                ("Accept".into(), "text/event-stream".into()),
            ];
            if base_url != DEFAULT_OPENAI_BASE_URL {
                headers.extend(crate::custom::resolve_coding_client_headers(
                    &std::collections::BTreeMap::new(),
                    &req.headers,
                    target_format,
                ));
            }
            if let Some(ref org) = auth_data.organization {
                if !org.trim().is_empty() {
                    headers.push(("OpenAI-Organization".into(), org.trim().to_string()));
                }
            }
            if let Some(ref proj) = auth_data.project {
                if !proj.trim().is_empty() {
                    headers.push(("OpenAI-Project".into(), proj.trim().to_string()));
                }
            }

            let relay_resp = self
                .mihomo
                .relay(RelayRequest {
                    target_url: target_url.clone(),
                    proxy_name: proxy_node.name.clone(),
                    method: "POST".to_string(),
                    fingerprint: "standard".to_string(),
                    timeout_ms: 300_000,
                    upstream_authorization: Some(format!("Bearer {api_key}")),
                    fresh_connection: false,
                    headers,
                    body: body_bytes.clone(),
                })
                .await;

            let resp = match relay_resp {
                Ok(r) => r,
                Err(err) => {
                    let msg = err.to_string();
                    attempt_legs.push(AttemptLeg {
                        attempt: attempt_num,
                        proxy: proxy_node.name.clone(),
                        egress_ip: egress_display,
                        status: 502,
                        latency_ms: (now_ms() - attempt_start).max(1),
                        phase: "relay_transport".into(),
                        model: Some(parsed.model_id.clone()),
                        wire_model: Some(upstream_model_id.clone()),
                        reasoning_level: reasoning_level.clone(),
                        cooldown_applied: None,
                        session_id: None,
                        detail: Some(msg.chars().take(220).collect()),
                    });
                    last_error = Some(msg);
                    continue;
                }
            };

            let status_code = resp.status().as_u16();

            // Handle 429 Rate Limit
            if status_code == 429 {
                let err_text = resp.text().await.unwrap_or_default();
                let lat = (now_ms() - attempt_start).max(1);
                let cd_until = now_ms() + 60_000;
                let _ = self
                    .store
                    .connections()
                    .record_cooldown(&conn.id, cd_until, "Rate limited (HTTP 429)", now_ms())
                    .await;
                attempt_legs.push(AttemptLeg {
                    attempt: attempt_num,
                    proxy: proxy_node.name.clone(),
                    egress_ip: egress_display,
                    status: 429,
                    latency_ms: lat,
                    phase: "rate_limited".into(),
                    model: Some(parsed.model_id.clone()),
                    wire_model: Some(upstream_model_id.clone()),
                    reasoning_level: reasoning_level.clone(),
                    cooldown_applied: Some("60s backoff".into()),
                    session_id: None,
                    detail: Some(err_text.chars().take(220).collect()),
                });
                warn!(
                    conn = %conn.name,
                    "OpenAI API key rate limited (429); cooling down connection for 60s and trying next key"
                );
                last_error = Some("OpenAI rate limit (429)".into());
                continue;
            }

            // Handle 401 Unauthorized / Invalid Key
            if status_code == 401 {
                let err_text = resp.text().await.unwrap_or_default();
                let lat = (now_ms() - attempt_start).max(1);
                let cd_until = now_ms() + 3600_000;
                let _ = self
                    .store
                    .connections()
                    .record_cooldown(&conn.id, cd_until, "Invalid API key (HTTP 401)", now_ms())
                    .await;
                attempt_legs.push(AttemptLeg {
                    attempt: attempt_num,
                    proxy: proxy_node.name.clone(),
                    egress_ip: egress_display,
                    status: 401,
                    latency_ms: lat,
                    phase: "unauthorized".into(),
                    model: Some(parsed.model_id.clone()),
                    wire_model: Some(upstream_model_id.clone()),
                    reasoning_level: reasoning_level.clone(),
                    cooldown_applied: None,
                    session_id: None,
                    detail: Some(err_text.chars().take(220).collect()),
                });
                last_error = Some("Invalid OpenAI API key (HTTP 401)".into());
                continue;
            }

            // Handle other HTTP errors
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
                        proxy: proxy_node.name.clone(),
                        egress_ip: egress_display,
                        status: 502,
                        latency_ms: lat,
                        phase: format!("upstream_dial_{phase}"),
                        model: Some(parsed.model_id.clone()),
                        wire_model: Some(upstream_model_id.clone()),
                        reasoning_level: reasoning_level.clone(),
                        cooldown_applied: None,
                        session_id: None,
                        detail: Some(err_text.chars().take(220).collect()),
                    });
                    last_error = Some(format!("upstream dial failed ({phase})"));
                    continue;
                }

                attempt_legs.push(AttemptLeg {
                    attempt: attempt_num,
                    proxy: proxy_node.name.clone(),
                    egress_ip: egress_display,
                    status: status_code,
                    latency_ms: lat,
                    phase: "upstream_error".into(),
                    model: Some(parsed.model_id.clone()),
                    wire_model: Some(upstream_model_id.clone()),
                    reasoning_level: reasoning_level.clone(),
                    cooldown_applied: None,
                    session_id: None,
                    detail: Some(err_text.chars().take(220).collect()),
                });
                last_error = Some(format!("HTTP {status_code}: {}", err_text.chars().take(200).collect::<String>()));
                continue;
            }

            // Success (200 OK)
            match pre_commit_sse_response(resp).await {
                SsePreCommit::Ok { stream } => {
                    // Reset connection errors on successful response
                    let _ = self.store.connections().clear_error(&conn.id, now_ms()).await;

                    return Ok(self.wrap_success_stream(
                        stream,
                        req,
                        parsed.model_id.clone(),
                        target_format,
                        wire_label,
                        reasoning_level,
                        proxy_node.name.clone(),
                        egress_display,
                        target_url,
                        attempt_legs,
                        attempt_start,
                    ));
                }
                SsePreCommit::UpstreamError { raw_detail, .. } => {
                    let lat = (now_ms() - attempt_start).max(1);
                    attempt_legs.push(AttemptLeg {
                        attempt: attempt_num,
                        proxy: proxy_node.name.clone(),
                        egress_ip: egress_display,
                        status: 502,
                        latency_ms: lat,
                        phase: "sse_upstream_error".into(),
                        model: Some(parsed.model_id.clone()),
                        wire_model: Some(upstream_model_id.clone()),
                        reasoning_level: reasoning_level.clone(),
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
                        proxy: proxy_node.name.clone(),
                        egress_ip: egress_display,
                        status: 502,
                        latency_ms: lat,
                        phase: "sse_stream_transport".into(),
                        model: Some(parsed.model_id.clone()),
                        wire_model: Some(upstream_model_id.clone()),
                        reasoning_level: reasoning_level.clone(),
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
        let err_summary = last_error.unwrap_or_else(|| "All OpenAI connection candidates failed".into());
        *self.last_error.lock().unwrap() = Some(("openai".to_string(), now_ms()));

        let _ = self
            .store
            .usage()
            .insert_log(UsageLogInput {
                request_id: req.request_id.clone(),
                api_key_id: req.api_key_id.clone(),
                provider_id: "openai".to_string(),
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
                upstream_url: Some(format!("{DEFAULT_OPENAI_BASE_URL}/chat/completions")),
                attempt_count: attempts as i64,
                attempt_trace: serde_json::to_string(&attempt_legs).ok(),
                session_id: None,
                wire_format: Some(wire_label),
            })
            .await;

        Err(TesRouteError::UpstreamsExhausted {
            attempts,
            last_phase: "openai_exhausted".into(),
            message: err_summary,
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn wrap_success_stream<S>(
        &self,
        upstream: S,
        req: ProviderRequest,
        model_id: String,
        target_format: WireFormat,
        wire_label: String,
        reasoning_level: Option<String>,
        proxy_name: String,
        egress_ip: Option<String>,
        target_url: String,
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
            target_format,
            model_id.clone(),
            ToolRenameMap::default(),
        );
        let provider_id = "openai".to_string();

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
        let guard = OpenAiStreamGuard {
            key: req.request_id.clone(),
            active: self.active_requests.clone(),
        };
        let last_signal = self.last_signal.clone();

        struct StreamState<S> {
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
            target_url: String,
            request_id: String,
            api_key_id: Option<String>,
            prior_legs: Vec<AttemptLeg>,
            reasoning_level: Option<String>,
            attempt_start: i64,
            first_token_at: Option<i64>,
            wire_label: String,
            _guard: OpenAiStreamGuard,
            last_signal: Arc<Mutex<Option<(String, i64)>>>,
        }

        let initial = StreamState {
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
            target_url,
            request_id: req.request_id.clone(),
            api_key_id: req.api_key_id.clone(),
            prior_legs,
            reasoning_level,
            attempt_start,
            first_token_at: None,
            wire_label,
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
                            let raw = usage.completion_tokens as f64 / (win as f64 / 1000.0);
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
                            reasoning_level: st.reasoning_level.clone(),
                            cooldown_applied: None,
                            session_id: None,
                            detail: None,
                        });

                        if let Some(kid) = &st.api_key_id && usage.total_tokens > 0 {
                            let _ = st.store.keys().add_usage(kid, usage.total_tokens, now).await;
                        }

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
                                cached_tokens: usage.cached_tokens,
                                completion_tokens: usage.completion_tokens,
                                total_tokens: usage.total_tokens,
                                latency_ms,
                                ttft_ms,
                                tokens_per_sec: tps,
                                error_kind: None,
                                error_detail: None,
                                upstream_url: Some(st.target_url.clone()),
                                attempt_count: legs.len() as i64,
                                attempt_trace: serde_json::to_string(&legs).ok(),
                                session_id: None,
                                wire_format: Some(st.wire_label.clone()),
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
                                "openai provider upstream stream error: {err}"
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
