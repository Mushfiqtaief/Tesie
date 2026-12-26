use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use bytes::Bytes;
use futures::{Stream, StreamExt};
use rand::seq::SliceRandom;
use serde_json::{json, Value};
use tesie_core::{
    display_name_for_model, normalize_routing_strategy, IpCandidate, ParsedModel, ProviderKind,
    Result, TesRouteError, UsageLogInput, WireFormat,
};
use tesie_proxy::unlimited::{is_quota_wall, shared_hop_guard};
use tesie_proxy::{MihomoController, RelayRequest};
use tesie_store::{now_ms, quotas::interleave_candidates_by_subnet, Store};
use tracing::warn;

use crate::opencode::catalog::infer_model_capabilities;
use crate::opencode::executor::{
    extract_dial_phase, ActiveRequestInfo, AttemptLeg, ProviderRequest, ProviderStreamResponse,
};
use crate::opencode::fingerprint::{
    apply_forced_thinking_level, apply_thinking_level, encode_opencode_body, ToolRenameMap,
};
use crate::translator::{translate_request, StreamTranslator};
use crate::translator::sse::{
    is_upstream_quota_exhausted, pre_commit_sse_response, SsePreCommit,
};

pub struct AnonymousSpec {
    pub provider_kind: ProviderKind,
    pub provider_id: &'static str,
    pub display_name: &'static str,
    pub chat_url: &'static str,
    pub window_duration_ms: i64,
    pub max_requests: i64,
    pub reset_clamp_sec: i64,
    pub limit_summary: &'static str,
    pub upstream_authorization: Option<&'static str>,
    pub extra_headers: &'static [(&'static str, &'static str)],
    pub model_prefixes: &'static [&'static str],
}

pub struct AnonymousEngine {
    spec: &'static AnonymousSpec,
    store: Store,
    mihomo: Arc<MihomoController>,
    rr_cursor: AtomicUsize,
    active_requests: Arc<Mutex<HashMap<String, ActiveRequestInfo>>>,
    last_signal: Arc<Mutex<Option<(String, i64)>>>,
    last_error: Arc<Mutex<Option<(String, i64)>>>,
}

struct AnonymousStreamGuard {
    key: String,
    active: Arc<Mutex<HashMap<String, ActiveRequestInfo>>>,
}

impl Drop for AnonymousStreamGuard {
    fn drop(&mut self) {
        if let Ok(mut g) = self.active.lock() {
            g.remove(&self.key);
        }
    }
}

impl AnonymousEngine {
    pub fn new(
        spec: &'static AnonymousSpec,
        store: Store,
        mihomo: Arc<MihomoController>,
    ) -> Self {
        Self {
            spec,
            store,
            mihomo,
            rr_cursor: AtomicUsize::new(0),
            active_requests: Arc::new(Mutex::new(HashMap::new())),
            last_signal: Arc::new(Mutex::new(None)),
            last_error: Arc::new(Mutex::new(None)),
        }
    }

    fn record_quota_hop(&self, egress: Option<&str>, detail: &str) {
        if !is_quota_wall(429, detail) {
            return;
        }
        let now_sec = now_ms().max(0) as u64 / 1000;
        if let Ok(mut guard) = shared_hop_guard().lock() {
            if let Some(ip) = egress
                && ip.contains(':')
            {
                guard.blacklist_add(ip);
            }
            let lane = guard.hop(true, now_sec).clone();
            let hops = guard.snapshot().hops;
            tracing::debug!(
                provider = self.spec.provider_id,
                edge = %lane.edge,
                prefix64 = %lane.prefix64,
                hops,
                "Anonymous quota wall; rotated unlimited lane identity"
            );
        }
    }

    /// Retires a quota-walled WARP node (disable + egress-block cooling) and
    /// schedules a background pool refill so a fresh exit replaces it without
    /// blocking this request. No-op for non-WARP proxies. Mirrors the
    /// OpenCode lane's `retire_warp_if_needed`.
    async fn retire_warp_if_needed(&self, candidate: &IpCandidate, cooldown_ms: i64) {
        let egress = candidate
            .proxy
            .egress_ip
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .or(candidate.proxy.ip.as_deref());
        if tesie_proxy::unlimited::retire_warp_node(
            &self.store,
            &candidate.proxy.name,
            egress,
            cooldown_ms,
        )
        .await
        {
            self.mihomo.mark_proxy_unhealthy(&candidate.proxy.name, now_ms());
            self.mihomo.request_background_reload(&self.store);
        }
    }

    pub fn spec(&self) -> &'static AnonymousSpec {
        self.spec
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
            .get_or_default(self.spec.provider_id)
            .await?;
        if !cfg.enabled {
            return Err(TesRouteError::BadRequest(format!(
                "provider '{}' is currently disabled in Provider Settings",
                self.spec.provider_id
            )));
        }

        let mut upstream_model_id = parsed.model_id.clone();
        for prefix in self.spec.model_prefixes {
            if let Some(stripped) = upstream_model_id.strip_prefix(prefix) {
                upstream_model_id = stripped.to_string();
                break;
            }
        }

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
        let has_reasoning = model_has_reasoning == Some(true);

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
        tracing::debug!(
            provider = self.spec.provider_id,
            model = %upstream_model_id,
            body = %String::from_utf8_lossy(&body_bytes),
            "Anonymous provider prepared upstream request body"
        );

        let mihomo_states = self.mihomo.fetch_proxy_states().await.unwrap_or_default();
        let mut candidates = self
            .store
            .quotas()
            .select_healthy_candidates_for_config(now, &cfg, |p| {
                mihomo_states
                    .get(&p.name)
                    .map(|s| s.alive)
                    .unwrap_or(p.is_direct || p.alive)
            })
            .await?;

        let model_label =
            display_name_for_model(self.spec.provider_kind, &parsed.model_id);
        if candidates.is_empty() {
            return Err(TesRouteError::ModelQuotaExhausted(format!(
                "No healthy proxy or available quota for {model_label} ({} limit: {}). All proxies currently cooling down.",
                self.spec.display_name, self.spec.limit_summary
            )));
        }

        if candidates.len() > 1 {
            let min_reqs = candidates[0].quota.requests_in_window;
            let top_tier_end = candidates
                .iter()
                .position(|c| c.quota.requests_in_window != min_reqs)
                .unwrap_or(candidates.len());
            let rest = candidates.split_off(top_tier_end);
            candidates = interleave_candidates_by_subnet(candidates);
            candidates.extend(rest);
        }

        if candidates.len() > 1 {
            // Respect the per-IP rate limit: candidates are pre-sorted so proxies with
            // 0 requests in the current window come before proxies with 1 request.
            // Only rotate or shuffle within the tier sharing the lowest in-window requests.
            let min_reqs = candidates[0].quota.requests_in_window;
            let top_tier_len = candidates
                .iter()
                .take_while(|c| c.quota.requests_in_window == min_reqs)
                .count();

            match normalize_routing_strategy(&cfg.routing_strategy, "round-robin").as_str() {
                "round-robin" if top_tier_len > 1 => {
                    let off = tesie_core::sticky_round_robin_offset(
                        self.rr_cursor.fetch_add(1, Ordering::Relaxed),
                        top_tier_len,
                        cfg.routing_sticky_requests,
                    );
                    candidates[0..top_tier_len].rotate_left(off);
                }
                "random" if top_tier_len > 1 => {
                    candidates[0..top_tier_len].shuffle(&mut rand::thread_rng());
                }
                _ => {}
            }
        }

        let wire_label = target_format.as_str().to_string();
        let mut attempt_legs: Vec<AttemptLeg> = Vec::new();
        let mut last_error: Option<String> = None;
        const DEFAULT_MAX_ATTEMPTS: usize = 5;
        let max_attempts = cfg.max_attempts.unwrap_or(DEFAULT_MAX_ATTEMPTS);

        for candidate in candidates {
            if attempt_legs.len() >= max_attempts {
                warn!(
                    provider = self.spec.provider_id,
                    model = %upstream_model_id,
                    attempts = attempt_legs.len(),
                    "Anonymous provider reached maximum candidate attempts ({max_attempts}); failing fast to protect proxy fleet and avoid client timeout"
                );
                break;
            }

            let attempt_start = now_ms();
            let attempt_num = attempt_legs.len() + 1;
            let ip_key = format!("{}:{}", self.spec.provider_id, candidate.proxy.ip_key());
            let egress_display = candidate
                .proxy
                .egress_ip
                .clone()
                .or_else(|| candidate.proxy.ip.clone())
                .or_else(|| Some(candidate.proxy.ip_key()));

            let mut headers = vec![
                ("Content-Type".into(), "application/json".into()),
                ("Accept".into(), "text/event-stream".into()),
            ];
            for (k, v) in self.spec.extra_headers {
                headers.push(((*k).into(), (*v).into()));
            }

            let relay_resp = self
                .mihomo
                .relay(RelayRequest {
                    target_url: self.spec.chat_url.to_string(),
                    proxy_name: candidate.proxy.name.clone(),
                    method: "POST".to_string(),
                    fingerprint: "opencode".to_string(),
                    // Total request + SSE stream budget (dialProxyRawConn already aborts dead proxies in 14s).
                    timeout_ms: 120_000,
                    upstream_authorization: self.spec.upstream_authorization.map(str::to_string),
                    // Rotating gateways must dial fresh per attempt to land on a
                    // new exit; static proxies keep the pooled connection.
                    fresh_connection: candidate.proxy.is_pool_proxy(),
                    headers,
                    body: body_bytes.clone(),
                })
                .await;

            let resp = match relay_resp {
                Ok(r) => r,
                Err(err) => {
                    let msg = err.to_string();
                    let lat = (now_ms() - attempt_start).max(1);
                    // The local relay is node-invariant: if 127.0.0.1:29090 is unreachable,
                    // picking another proxy cannot help, so fail fast instead of walking the fleet.
                    let is_local_relay_unreachable = (msg.contains("127.0.0.1")
                        || msg.contains("localhost"))
                        && (msg.contains("connection refused")
                            || msg.contains("actively refused"));
                    warn!(
                        provider = self.spec.provider_id,
                        proxy = %candidate.proxy.name,
                        error = %msg,
                        is_local_relay_unreachable,
                        "Anonymous provider relay transport error; handling candidate failure"
                    );
                    attempt_legs.push(AttemptLeg {
                        attempt: attempt_num,
                        proxy: candidate.proxy.name.clone(),
                        egress_ip: egress_display.clone(),
                        status: 502,
                        latency_ms: lat,
                        phase: "relay_transport".into(),
                        model: Some(parsed.model_id.clone()),
                        wire_model: Some(upstream_model_id.clone()),
                        reasoning_level: reasoning_level.clone(),
                        cooldown_applied: Some(if is_local_relay_unreachable {
                            "relay daemon unreachable".to_string()
                        } else {
                            "relay error".to_string()
                        }),
                        session_id: None,
                        detail: Some(msg.clone()),
                    });
                    if is_local_relay_unreachable {
                        let err_summary = format!(
                            "TesieCore local relay daemon is unreachable (port 29090) after {} attempt(s). Ensure tesie-core is running.",
                            attempt_legs.len()
                        );
                        return Err(self
                            .fail_exhausted(req, parsed, wire_label, now, attempt_legs, err_summary)
                            .await);
                    }
                    last_error = Some(msg);
                    continue;
                }
            };

            let status_code = resp.status().as_u16();

            // Handle 429 Too Many Requests
            if status_code == 429 {
                let lat = (now_ms() - attempt_start).max(1);
                let now_s = now_ms() / 1000;
                let retry_after_sec = resp
                    .headers()
                    .get("retry-after")
                    .and_then(|v| v.to_str().ok())
                    .and_then(|s| s.trim().parse::<i64>().ok())
                    .or_else(|| {
                        resp.headers()
                            .get("ratelimit-reset")
                            .and_then(|v| v.to_str().ok())
                            .and_then(|s| s.trim().parse::<i64>().ok())
                            .map(|r| if r > now_s { r - now_s } else { r })
                    })
                    .unwrap_or(self.spec.window_duration_ms / 1000)
                    .clamp(1, self.spec.reset_clamp_sec);

                let err_bytes = resp.bytes().await.unwrap_or_default();
                let err_text = String::from_utf8_lossy(&err_bytes).to_string();
                self.record_quota_hop(egress_display.as_deref(), &err_text);

                let cooldown_until = now_ms() + retry_after_sec * 1000;
                let _ = self
                    .store
                    .quotas()
                    .record_anonymous_rate_limit(
                        self.spec.provider_id,
                        &ip_key,
                        cooldown_until,
                        "Rate limit exceeded (429)",
                        self.spec.max_requests,
                        now_ms(),
                    )
                    .await;

                // WARP exits are disposable: retire the spent node and mint a
                // replacement in the background instead of cooling this exit.
                self.retire_warp_if_needed(&candidate, retry_after_sec * 1000)
                    .await;

                warn!(
                    provider = self.spec.provider_id,
                    proxy = %candidate.proxy.name,
                    egress = ?egress_display,
                    retry_after_sec,
                    body = %err_text,
                    "Anonymous provider rate limit (429); cooling proxy and failing over"
                );
                attempt_legs.push(AttemptLeg {
                    attempt: attempt_num,
                    proxy: candidate.proxy.name.clone(),
                    egress_ip: egress_display.clone(),
                    status: 429,
                    latency_ms: lat,
                    phase: "rate_limit".into(),
                    model: Some(parsed.model_id.clone()),
                    wire_model: Some(upstream_model_id.clone()),
                    reasoning_level: reasoning_level.clone(),
                    cooldown_applied: Some(format!("cooldown {retry_after_sec}s")),
                    session_id: None,
                    detail: Some(err_text.chars().take(256).collect()),
                });
                last_error = Some(format!("Rate limit exceeded (429): {err_text}"));
                continue;
            }

            // Handle other HTTP errors (4xx / 5xx)
            if !resp.status().is_success() {
                let lat = (now_ms() - attempt_start).max(1);
                // A 502 lacking X-Tesie-Proxy-Used is mihomo's dial failure, not an upstream reply.
                let is_dial_failed = status_code == 502
                    && resp.headers().get("x-tesie-proxy-used").is_none()
                    && resp.headers().get("x-tesroute-proxy-used").is_none();
                let err_bytes = resp.bytes().await.unwrap_or_default();
                let err_text = String::from_utf8_lossy(&err_bytes).to_string();
                self.record_quota_hop(egress_display.as_deref(), &err_text);

                if is_dial_failed {
                    let phase = extract_dial_phase(&err_text);
                    let ts = now_ms();
                    self.mihomo.mark_proxy_unhealthy(&candidate.proxy.name, ts);
                    let _ = self
                        .store
                        .proxies()
                        .sync_mihomo_delay(&candidate.proxy.name, false, None, ts)
                        .await;
                    let _ = self
                        .store
                        .proxies()
                        .record_proxy_failure(&candidate.proxy.id, ts)
                        .await;
                    warn!(
                        provider = self.spec.provider_id,
                        proxy = %candidate.proxy.name,
                        phase = %phase,
                        detail = %err_text,
                        "Anonymous provider upstream dial failed; quarantining proxy and failing over"
                    );
                    attempt_legs.push(AttemptLeg {
                        attempt: attempt_num,
                        proxy: candidate.proxy.name.clone(),
                        egress_ip: egress_display.clone(),
                        status: status_code,
                        latency_ms: lat,
                        phase: format!("upstream_dial_{phase}"),
                        model: Some(parsed.model_id.clone()),
                        wire_model: Some(upstream_model_id.clone()),
                        reasoning_level: reasoning_level.clone(),
                        cooldown_applied: Some("quarantined until healthy".into()),
                        session_id: None,
                        detail: Some(err_text.chars().take(256).collect()),
                    });
                    last_error = Some(format!("upstream dial failed ({phase})"));
                    continue;
                }

                if status_code == 404 && err_text.contains("not found in TesieCore") {
                    let ts = now_ms();
                    self.mihomo.mark_proxy_unhealthy(&candidate.proxy.name, ts);
                    self.mihomo.invalidate_proxy_states_cache().await;
                    self.mihomo.request_background_reload(&self.store);
                    warn!(
                        provider = self.spec.provider_id,
                        proxy = %candidate.proxy.name,
                        "TesieCore proxy missing; refreshing core config and failing over"
                    );
                    attempt_legs.push(AttemptLeg {
                        attempt: attempt_num,
                        proxy: candidate.proxy.name.clone(),
                        egress_ip: egress_display.clone(),
                        status: status_code,
                        latency_ms: lat,
                        phase: "relay_proxy_missing".into(),
                        model: Some(parsed.model_id.clone()),
                        wire_model: Some(upstream_model_id.clone()),
                        reasoning_level: reasoning_level.clone(),
                        cooldown_applied: Some("quarantined until core reload".into()),
                        session_id: None,
                        detail: Some(err_text.chars().take(256).collect()),
                    });
                    last_error = Some("TesieCore proxy missing; reloading core config".into());
                    continue;
                }

                warn!(
                    provider = self.spec.provider_id,
                    proxy = %candidate.proxy.name,
                    status = status_code,
                    body = %err_text,
                    "Anonymous provider upstream error response; failing over"
                );
                attempt_legs.push(AttemptLeg {
                    attempt: attempt_num,
                    proxy: candidate.proxy.name.clone(),
                    egress_ip: egress_display.clone(),
                    status: status_code,
                    latency_ms: lat,
                    phase: "upstream_error".into(),
                    model: Some(parsed.model_id.clone()),
                    wire_model: Some(upstream_model_id.clone()),
                    reasoning_level: reasoning_level.clone(),
                    cooldown_applied: None,
                    session_id: None,
                    detail: Some(err_text.chars().take(256).collect()),
                });
                last_error = Some(format!(
                    "HTTP {status_code}: {}",
                    summarize_upstream_error(&err_text)
                ));
                continue;
            }

            // Success (200 OK): intercept quota/free-tier errors emitted inside the first
            // SSE frame before committing anything downstream, then cool and fail over.
            let stream_remaining_reqs = resp
                .headers()
                .get("ratelimit-remaining")
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.trim().parse::<i64>().ok());
            let now_s = now_ms() / 1000;
            let stream_reset_sec = resp
                .headers()
                .get("ratelimit-reset")
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.trim().parse::<i64>().ok())
                .map(|r| if r > now_s { r - now_s } else { r })
                .map(|r| r.clamp(1, self.spec.reset_clamp_sec));

            match pre_commit_sse_response(resp).await {
                SsePreCommit::Ok { stream } => {
                    let remaining_reqs = stream_remaining_reqs;
                    let reset_sec = stream_reset_sec;
                    return Ok(self.wrap_success_stream(
                        stream,
                        req,
                        parsed.model_id,
                        target_format,
                        wire_label,
                        reasoning_level,
                        candidate.proxy.name,
                        egress_display,
                        ip_key,
                        attempt_legs,
                        attempt_start,
                        remaining_reqs,
                        reset_sec,
                    ));
                }
                SsePreCommit::UpstreamError {
                    is_quota,
                    raw_detail,
                } => {
                    let lat = (now_ms() - attempt_start).max(1);
                    let cooldown_sec = if is_quota {
                        self.record_quota_hop(egress_display.as_deref(), &raw_detail);
                        let now_s = now_ms() / 1000;
                        let retry_after = parse_retry_after_seconds(
                            &raw_detail,
                            now_s,
                            self.spec.window_duration_ms / 1000,
                            self.spec.reset_clamp_sec,
                        );
                        let _ = self
                            .store
                            .quotas()
                            .record_anonymous_rate_limit(
                                self.spec.provider_id,
                                &ip_key,
                                now_ms() + retry_after * 1000,
                                &raw_detail,
                                self.spec.max_requests,
                                now_ms(),
                            )
                            .await;
                        // WARP exits are disposable: retire the spent node and
                        // mint a replacement in the background instead of
                        // cooling this exit.
                        self.retire_warp_if_needed(&candidate, retry_after * 1000)
                            .await;
                        retry_after
                    } else {
                        0
                    };
                    warn!(
                        provider = self.spec.provider_id,
                        proxy = %candidate.proxy.name,
                        is_quota,
                        body = %raw_detail,
                        "Anonymous provider upstream SSE error; failing over"
                    );
                    attempt_legs.push(AttemptLeg {
                        attempt: attempt_num,
                        proxy: candidate.proxy.name.clone(),
                        egress_ip: egress_display.clone(),
                        status: if is_quota { 429 } else { 502 },
                        latency_ms: lat,
                        phase: if is_quota {
                            "sse_quota_exhausted".into()
                        } else {
                            "sse_upstream_error".into()
                        },
                        model: Some(parsed.model_id.clone()),
                        wire_model: Some(upstream_model_id.clone()),
                        reasoning_level: reasoning_level.clone(),
                        cooldown_applied: (cooldown_sec > 0)
                            .then(|| format!("cooldown {cooldown_sec}s")),
                        session_id: None,
                        detail: Some(raw_detail.chars().take(256).collect()),
                    });
                    last_error = Some(summarize_upstream_error(&raw_detail));
                    continue;
                }
                SsePreCommit::TransportError(msg) => {
                    let lat = (now_ms() - attempt_start).max(1);
                    self.mihomo
                        .mark_proxy_unhealthy(&candidate.proxy.name, now_ms());
                    warn!(
                        provider = self.spec.provider_id,
                        proxy = %candidate.proxy.name,
                        error = %msg,
                        "Anonymous provider SSE transport error; quarantining proxy and failing over"
                    );
                    attempt_legs.push(AttemptLeg {
                        attempt: attempt_num,
                        proxy: candidate.proxy.name.clone(),
                        egress_ip: egress_display.clone(),
                        status: 502,
                        latency_ms: lat,
                        phase: "sse_stream_transport".into(),
                        model: Some(parsed.model_id.clone()),
                        wire_model: Some(upstream_model_id.clone()),
                        reasoning_level: reasoning_level.clone(),
                        cooldown_applied: Some("quarantined until healthy".into()),
                        session_id: None,
                        detail: Some(msg.chars().take(256).collect()),
                    });
                    last_error = Some(msg);
                    continue;
                }
            }
        }

        // All candidates failed
        let err_summary = last_error.unwrap_or_else(|| "All candidate proxies exhausted".into());
        Err(self
            .fail_exhausted(req, parsed, wire_label, now, attempt_legs, err_summary)
            .await)
    }

    /// Records the terminal failure and returns a synthesized exhaustion error.
    /// The last leg's raw body must never reach the client: a per-attempt transport
    /// payload is not a request-level verdict and misleads downstream CLIs.
    async fn fail_exhausted(
        &self,
        req: ProviderRequest,
        parsed: ParsedModel,
        wire_label: String,
        started_at: i64,
        attempt_legs: Vec<AttemptLeg>,
        err_summary: String,
    ) -> TesRouteError {
        let attempts = attempt_legs.len();
        let last_phase = attempt_legs
            .last()
            .map(|leg| leg.phase.clone())
            .unwrap_or_else(|| "unknown".into());

        if let Ok(mut g) = self.last_error.lock() {
            *g = Some((self.spec.provider_id.into(), now_ms()));
        }

        let _ = self
            .store
            .usage()
            .insert_log(UsageLogInput {
                request_id: req.request_id,
                api_key_id: req.api_key_id,
                provider_id: self.spec.provider_id.into(),
                model: parsed.model_id,
                proxy_name: "none".into(),
                egress_ip: None,
                status_code: 502,
                prompt_tokens: 0,
                cached_tokens: 0,
                completion_tokens: 0,
                total_tokens: 0,
                latency_ms: (now_ms() - started_at).max(1),
                ttft_ms: None,
                tokens_per_sec: None,
                error_kind: Some("exhausted".into()),
                error_detail: Some(err_summary.clone()),
                upstream_url: Some(self.spec.chat_url.to_string()),
                attempt_count: attempts as i64,
                attempt_trace: serde_json::to_string(&attempt_legs).ok(),
                session_id: None,
                wire_format: Some(wire_label),
            })
            .await;

        TesRouteError::UpstreamsExhausted {
            attempts,
            last_phase,
            message: err_summary,
        }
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
        ip_key: String,
        prior_legs: Vec<AttemptLeg>,
        attempt_start: i64,
        remaining_reqs: Option<i64>,
        reset_sec: Option<i64>,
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
        let provider_id = self.spec.provider_id.to_string();
        let chat_url = self.spec.chat_url.to_string();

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
        let guard = AnonymousStreamGuard {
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
            stream_error: Option<String>,
            store: Store,
            provider_id: String,
            chat_url: String,
            model_id: String,
            proxy_name: String,
            egress_ip: Option<String>,
            ip_key: String,
            request_id: String,
            api_key_id: Option<String>,
            prior_legs: Vec<AttemptLeg>,
            reasoning_level: Option<String>,
            attempt_start: i64,
            first_token_at: Option<i64>,
            remaining_reqs: Option<i64>,
            reset_sec: Option<i64>,
            wire_label: String,
            _guard: AnonymousStreamGuard,
            last_signal: Arc<Mutex<Option<(String, i64)>>>,
        }

        let initial = StreamState {
            upstream,
            translator,
            pending: std::collections::VecDeque::new(),
            finished: false,
            committed: false,
            stream_error: None,
            store,
            provider_id: provider_id.clone(),
            chat_url,
            model_id: model_id.clone(),
            proxy_name: proxy_name.clone(),
            egress_ip: egress_ip.clone(),
            ip_key,
            request_id: req.request_id,
            api_key_id: req.api_key_id,
            prior_legs,
            reasoning_level,
            attempt_start,
            first_token_at: None,
            remaining_reqs,
            reset_sec,
            wire_label,
            _guard: guard,
            last_signal,
        };

        let out_stream = futures::stream::unfold(initial, |mut st| async move {
            loop {
                if let Some(chunk) = st.pending.pop_front() {
                    return Some((Ok(chunk), st));
                }
                if st.finished {
                    if !st.committed {
                        st.committed = true;
                        st.translator.usage.finalize_fallback();
                        let usage = st.translator.usage;
                        let now = now_ms();
                        {
                            if let Ok(mut g) = st.last_signal.lock() {
                                *g = Some((st.provider_id.clone(), now));
                            }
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

                        let is_err = st.stream_error.is_some()
                            || (usage.total_tokens == 0 && usage.emitted_chars == 0);
                        let final_status = if is_err { 502 } else { 200 };
                        let err_kind = if st.stream_error.is_some() {
                            Some("upstream_stream_drop".to_string())
                        } else if usage.total_tokens == 0 && usage.emitted_chars == 0 {
                            Some("empty_upstream_stream".to_string())
                        } else {
                            None
                        };
                        let err_detail = st.stream_error.clone().or_else(|| {
                            (usage.total_tokens == 0 && usage.emitted_chars == 0)
                                .then(|| {
                                    "Upstream closed connection without returning tokens"
                                        .to_string()
                                })
                        });

                        let mut legs = st.prior_legs.clone();
                        legs.push(AttemptLeg {
                            attempt: legs.len() + 1,
                            proxy: st.proxy_name.clone(),
                            egress_ip: st.egress_ip.clone(),
                            status: final_status,
                            latency_ms,
                            phase: if is_err { "stream_error".into() } else { "ok".into() },
                            model: Some(st.model_id.clone()),
                            wire_model: Some(st.model_id.clone()),
                            reasoning_level: st.reasoning_level.clone(),
                            cooldown_applied: if st.remaining_reqs == Some(0) {
                                Some(format!(
                                    "exhausted window (reset {}s)",
                                    st.reset_sec.unwrap_or(3600).clamp(1, 3600)
                                ))
                            } else {
                                None
                            },
                            session_id: None,
                            detail: err_detail.clone(),
                        });

                        if !is_err {
                            // Record success and remaining rate limits into database
                            let _ = st
                                .store
                                .quotas()
                                .record_anonymous_success(
                                    &st.provider_id,
                                    &st.ip_key,
                                    usage.prompt_tokens,
                                    usage.completion_tokens,
                                    st.remaining_reqs,
                                    st.reset_sec,
                                    now,
                                )
                                .await;

                            if let Some(kid) = &st.api_key_id
                                && usage.total_tokens > 0
                            {
                                let _ =
                                    st.store.keys().add_usage(kid, usage.total_tokens, now).await;
                            }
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
                                status_code: final_status as i64,
                                prompt_tokens: usage.prompt_tokens,
                                cached_tokens: usage.cached_tokens,
                                completion_tokens: usage.completion_tokens,
                                total_tokens: usage.total_tokens,
                                latency_ms,
                                ttft_ms,
                                tokens_per_sec: tps,
                                error_kind: err_kind,
                                error_detail: err_detail,
                                upstream_url: Some(st.chat_url.clone()),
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
                        let msg = err.to_string();
                        st.finished = true;
                        st.stream_error = Some(msg.clone());
                        return Some((
                            Err(TesRouteError::ProxyRelay(format!(
                                "{} upstream stream error: {msg}",
                                st.provider_id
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
            provider_id,
            model: model_id,
            proxy_name,
            egress_ip,
            source_format,
            stream: Box::pin(out_stream),
        }
    }
}

fn parse_retry_after_seconds(
    body: &str,
    now_s: i64,
    window_sec: i64,
    clamp_sec: i64,
) -> i64 {
    static RESET_RE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r#"(?i)(?:retry[_-]?after|reset[_-]?after)[":\s]+(\d+)\s*s?"#).unwrap()
    });
    if let Some(caps) = RESET_RE.captures(body)
        && let Some(m) = caps.get(1)
        && let Ok(secs) = m.as_str().parse::<i64>()
        && secs > 0
    {
        return secs.clamp(1, clamp_sec);
    }
    let _ = (now_s, is_upstream_quota_exhausted);
    window_sec.clamp(1, clamp_sec)
}

/// Reduces a raw upstream body to a client-safe summary so an attempt-level transport
/// payload cannot leak out as the request-level error message.
fn summarize_upstream_error(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Ok(val) = serde_json::from_str::<Value>(trimmed)
        && let Some(err) = val.get("error").and_then(Value::as_str)
    {
        return match val.get("phase").and_then(Value::as_str) {
            Some(phase) if !phase.is_empty() => format!("{err} ({phase})"),
            _ => err.to_string(),
        };
    }
    tesie_core::extract_clean_context_message(trimmed)
        .chars()
        .take(200)
        .collect()
}
