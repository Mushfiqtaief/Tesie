pub mod catalog;
pub mod dpop;
pub mod identity;
pub mod oauth;
pub mod protocol;
pub mod quota;

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use bytes::Bytes;
use futures::{Stream, StreamExt};
use rand::seq::SliceRandom;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tesie_core::{
    FreecodeQuotaSnapshot, ParsedModel, ProviderConnection, Result, TesRouteError, UsageLogInput,
    WireFormat, canonical_freecode_model, normalize_routing_strategy,
};
use tesie_proxy::{MihomoController, RelayRequest};
use tesie_store::{Store, now_ms};
use tracing::warn;

use crate::antigravity::oauth::{OAuthSessionPollStatus, StartedOAuthFlow};
use crate::freecode::oauth::UpstreamError;
use crate::freecode::protocol::{
    FreecodeAuthData, FREECODE_DEFAULT_API_ORIGIN, FREECODE_DEFAULT_AUTH_ORIGIN,
    FREECODE_DEFAULT_CLIENT_VERSION, HEADER_CONVERSATION, HEADER_CONVERSATION_CREATED_AT,
    HEADER_FUNDED_CATALOG, HEADER_SURFACE, PATH_CATALOG, PATH_MESSAGES, PATH_SESSION, PATH_USAGE,
};
use crate::opencode::executor::{
    ActiveRequestInfo, AttemptLeg, ProviderRequest, ProviderStreamResponse, extract_dial_phase,
};
use crate::opencode::fingerprint::ToolRenameMap;
use crate::translator::StreamTranslator;
use crate::translator::sse::{SsePreCommit, pre_commit_sse_response};
use crate::translator::translate_request;

const CONVERSATION_CACHE_LIMIT: usize = 512;
const CATALOG_TTL_MS: i64 = 10 * 60 * 1000;
const DEFAULT_COOLDOWN_MS: i64 = 45_000;
const MAX_COOLDOWN_MS: i64 = 5 * 60 * 1000;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FreecodeAccountView {
    pub id: String,
    pub name: String,
    pub email: Option<String>,
    pub enabled: bool,
    pub status: String,
    pub cooldown_until: Option<i64>,
    pub last_error: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    pub user_id: Option<String>,
    pub identity_quality: String,
    pub fingerprint: String,
    pub quota: Option<FreecodeQuotaSnapshot>,
}

struct FreecodeStreamGuard {
    key: String,
    active: Arc<Mutex<HashMap<String, ActiveRequestInfo>>>,
}

impl Drop for FreecodeStreamGuard {
    fn drop(&mut self) {
        if let Ok(mut g) = self.active.lock() {
            g.remove(&self.key);
        }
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
        session_id: None,
        detail: detail.map(|s| s.chars().take(260).collect()),
    }
}

fn conversation_key(account_id: &str, headers: &[(String, String)], body: &Value) -> String {
    let mut tag = [
        "x-session-id",
        "x_session_id",
        "x-tesie-session-id",
        "x-conversation-id",
    ]
    .iter()
    .find_map(|h| {
        headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(h))
            .map(|(_, v)| v.trim().to_string())
            .filter(|v| !v.is_empty())
    })
    .unwrap_or_default();
    if tag.is_empty()
        && let Some(obj) = body.as_object()
    {
        for candidate in [
            obj.get("prompt_cache_key"),
            obj.get("promptCacheKey"),
            obj.get("conversation_id"),
            obj.get("conversationId"),
            obj.get("session_id"),
            obj.get("sessionId"),
        ]
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        let trimmed = candidate.trim();
        if !trimmed.is_empty() && trimmed.len() <= 4096 {
            tag = trimmed.to_string();
            break;
        }
        }
    }
    format!(
        "{account_id}:{}",
        if tag.is_empty() { "default" } else { &tag }
    )
}

fn parse_retry_after_ms(headers: &reqwest::header::HeaderMap) -> Option<i64> {
    let raw = headers.get("retry-after")?.to_str().ok()?.trim();
    let secs: i64 = raw.parse().ok()?;
    if secs <= 0 {
        return None;
    }
    Some((secs * 1000).clamp(1000, MAX_COOLDOWN_MS))
}

pub struct FreecodeEngine {
    store: Store,
    mihomo: Arc<MihomoController>,
    auth_origin: String,
    api_origin: String,
    client_version: String,
    rr_cursor: AtomicUsize,
    active_requests: Arc<Mutex<HashMap<String, ActiveRequestInfo>>>,
    last_signal: Arc<Mutex<Option<(String, i64)>>>,
    last_error: Arc<Mutex<Option<(String, i64)>>>,
    oauth_sessions: Arc<Mutex<HashMap<String, OAuthSessionPollStatus>>>,
    token_locks: Arc<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>>,
    conversations: Arc<Mutex<HashMap<String, (String, i64)>>>,
    catalog_cache: Arc<Mutex<HashMap<String, (i64, Vec<(String, String)>)>>>,
    catalog_labels: Arc<Mutex<HashMap<String, String>>>,
}

impl FreecodeEngine {
    pub fn new(store: Store, mihomo: Arc<MihomoController>) -> Self {
        let env_or = |key: &str, default: &str| {
            std::env::var(key)
                .ok()
                .map(|s| s.trim().trim_end_matches('/').to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| default.to_string())
        };
        Self::new_with_options(
            store,
            mihomo,
            env_or("TESIE_FREECODE_AUTH_ORIGIN", FREECODE_DEFAULT_AUTH_ORIGIN),
            env_or("TESIE_FREECODE_API_ORIGIN", FREECODE_DEFAULT_API_ORIGIN),
            std::env::var("TESIE_FREECODE_VERSION")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| FREECODE_DEFAULT_CLIENT_VERSION.to_string()),
        )
    }

    pub fn new_with_options(
        store: Store,
        mihomo: Arc<MihomoController>,
        auth_origin: impl Into<String>,
        api_origin: impl Into<String>,
        client_version: impl Into<String>,
    ) -> Self {
        Self {
            store,
            mihomo,
            auth_origin: auth_origin.into().trim().trim_end_matches('/').to_string(),
            api_origin: api_origin.into().trim().trim_end_matches('/').to_string(),
            client_version: client_version.into().trim().to_string(),
            rr_cursor: AtomicUsize::new(0),
            active_requests: Arc::new(Mutex::new(HashMap::new())),
            last_signal: Arc::new(Mutex::new(None)),
            last_error: Arc::new(Mutex::new(None)),
            oauth_sessions: Arc::new(Mutex::new(HashMap::new())),
            token_locks: Arc::new(Mutex::new(HashMap::new())),
            conversations: Arc::new(Mutex::new(HashMap::new())),
            catalog_cache: Arc::new(Mutex::new(HashMap::new())),
            catalog_labels: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub fn auth_origin(&self) -> &str {
        &self.auth_origin
    }

    pub fn api_origin(&self) -> &str {
        &self.api_origin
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
        oauth::start_freecode_oauth_flow(
            self.store.clone(),
            self.oauth_sessions.clone(),
            &self.auth_origin,
            &self.api_origin,
            &self.client_version,
        )
        .await
    }

    pub fn poll_oauth(&self, state: &str) -> Option<OAuthSessionPollStatus> {
        self.oauth_sessions.lock().ok()?.get(state).cloned()
    }

    pub async fn import_token(
        &self,
        label: Option<&str>,
        email_hint: Option<&str>,
        credential: &str,
    ) -> Result<ProviderConnection> {
        oauth::import_freecode_credential(
            &self.store,
            &self.auth_origin,
            &self.api_origin,
            &self.client_version,
            label,
            email_hint,
            credential,
        )
        .await
    }

    pub async fn list_accounts(&self) -> Result<Vec<FreecodeAccountView>> {
        let now = now_ms();
        let conns = self.store.connections().list_for_provider("freecode").await?;
        let mut views = Vec::with_capacity(conns.len());
        for c in conns {
            let auth = quota::parse_auth(&c);
            let cooling = c.cooldown_until.map(|u| u > now).unwrap_or(false);
            let status = if !c.enabled {
                "disabled".to_string()
            } else if cooling {
                "cooling".to_string()
            } else {
                "ready".to_string()
            };
            views.push(FreecodeAccountView {
                id: c.id.clone(),
                name: c.name.clone(),
                email: c.email.clone().or(auth.email.clone()),
                enabled: c.enabled,
                status,
                cooldown_until: c.cooldown_until,
                last_error: c.last_error.clone(),
                created_at: c.created_at,
                updated_at: c.updated_at,
                user_id: auth.user_id.clone(),
                identity_quality: identity::detect_identity_for_salt(
                    auth.device_salt.as_deref().unwrap_or(""),
                )
                .quality,
                fingerprint: identity::detect_identity_for_salt(
                    auth.device_salt.as_deref().unwrap_or(""),
                )
                .fingerprint,
                quota: quota::snapshot_for_connection(&c),
            });
        }
        Ok(views)
    }

    pub async fn refresh_all_account_quotas(&self) -> Result<usize> {
        let conns = self.store.connections().list_for_provider("freecode").await?;
        let mut refreshed = 0;
        for c in conns.iter().filter(|c| c.enabled) {
            if self.refresh_single_account_quota(&c.id).await.is_ok() {
                refreshed += 1;
            }
        }
        Ok(refreshed)
    }

    pub async fn refresh_single_account_quota(&self, id: &str) -> Result<FreecodeQuotaSnapshot> {
        let conn = self
            .store
            .connections()
            .get_connection(id)
            .await?
            .ok_or_else(|| TesRouteError::NotFound(format!("Connection {id} not found")))?;
        let mut auth = quota::parse_auth(&conn);
        if !auth.credential_ready() {
            return Err(TesRouteError::BadRequest(
                "FreeCode account credential is incomplete".into(),
            ));
        }
        let cfg = self
            .store
            .provider_configs()
            .get_or_default("freecode")
            .await?;
        let proxies = self
            .store
            .proxies()
            .list_for_provider_config(&cfg)
            .await
            .unwrap_or_default();
        let mihomo_states = self.mihomo.fetch_proxy_states().await.unwrap_or_default();
        let (proxy_name, _) = self.resolve_proxy_for_conn(&conn, &proxies, &mihomo_states);

        let access = self.ensure_access_token(&conn.id, &mut auth).await?;
        let url = format!("{}{}", self.api_origin, PATH_USAGE);
        let mut resp = self
            .relay_authed(
                &auth,
                &access,
                "GET",
                &url,
                Bytes::new(),
                vec![],
                &proxy_name,
                25_000,
            )
            .await?;
        let mut status = resp.status().as_u16();
        let mut text = resp.text().await.unwrap_or_default();
        if status == 403 {
            let (code, _) = protocol::extract_error_fields(&text);
            if code.as_deref() == Some("device_verification_required")
                && self.register_device(&auth, &access, &proxy_name).await.is_ok()
            {
                resp = self
                    .relay_authed(
                        &auth,
                        &access,
                        "GET",
                        &url,
                        Bytes::new(),
                        vec![],
                        &proxy_name,
                        25_000,
                    )
                    .await?;
                status = resp.status().as_u16();
                text = resp.text().await.unwrap_or_default();
            }
        }
        if !(200..300).contains(&status) {
            return Err(UpstreamError::from_body(status, &text).into());
        }
        let payload: Value = serde_json::from_str(&text).unwrap_or_default();
        let models: Vec<String> = self
            .fetch_funded_models_for(&conn, &auth, &access, &proxy_name)
            .await
            .map(|(list, _)| list.into_iter().map(|(id, _)| id).collect())
            .unwrap_or_default();
        let snapshot = quota::parse_usage_snapshot(&payload, models);
        let json =
            serde_json::to_string(&snapshot).map_err(|e| TesRouteError::Internal(e.to_string()))?;
        let _ = self
            .store
            .connections()
            .update_quota_snapshot(&conn.id, &json, now_ms())
            .await;
        Ok(snapshot)
    }

    async fn fetch_funded_models_for(
        &self,
        conn: &ProviderConnection,
        auth: &FreecodeAuthData,
        access_token: &str,
        proxy_name: &str,
    ) -> Result<(Vec<(String, String)>, Option<String>)> {
        let url = format!("{}{}", self.api_origin, PATH_CATALOG);
        let extra = vec![(HEADER_FUNDED_CATALOG.to_string(), "1".to_string())];
        let mut resp = self
            .relay_authed(
                auth,
                access_token,
                "GET",
                &url,
                Bytes::new(),
                extra.clone(),
                proxy_name,
                20_000,
            )
            .await?;
        let mut status = resp.status().as_u16();
        let mut text = resp.text().await.unwrap_or_default();
        if status == 403
            && protocol::is_device_verification_error(
                status,
                protocol::extract_error_fields(&text).0.as_deref(),
                &text,
            )
            && self.register_device(auth, access_token, proxy_name).await.is_ok()
        {
            resp = self
                .relay_authed(
                    auth,
                    access_token,
                    "GET",
                    &url,
                    Bytes::new(),
                    extra,
                    proxy_name,
                    20_000,
                )
                .await?;
            status = resp.status().as_u16();
            text = resp.text().await.unwrap_or_default();
        }
        if !(200..300).contains(&status) {
            return Err(UpstreamError::from_body(status, &text).into());
        }
        let payload: Value = serde_json::from_str(&text).map_err(|e| {
            TesRouteError::Upstream {
                status: 502,
                message: format!("FreeCode catalog parse failed: {e}"),
            }
        })?;
        let (models, default_model) = catalog::parse_funded_models(&payload);
        if models.is_empty() {
            return Err(TesRouteError::Upstream {
                status: 502,
                message: "FreeCode funded-models catalog is empty".into(),
            });
        }
        let pairs: Vec<(String, String)> =
            models.into_iter().map(|m| (m.id, m.label)).collect();
        let now = now_ms();
        if let Ok(mut guard) = self.catalog_cache.lock() {
            guard.insert(conn.id.clone(), (now, pairs.clone()));
        }
        if let Ok(mut labels) = self.catalog_labels.lock() {
            for (id, label) in &pairs {
                labels.insert(id.clone(), label.clone());
            }
        }
        Ok((pairs, default_model))
    }

    /// Live union of model catalogs across connected accounts (10-minute cache).
    /// Pass `force = true` to re-fetch every account's funded-models catalog.
    pub async fn live_models(&self, force: bool) -> Vec<(String, String)> {
        let now = now_ms();
        let conns = self
            .store
            .connections()
            .list_enabled_for_provider("freecode", now)
            .await
            .unwrap_or_default();
        let cfg = self
            .store
            .provider_configs()
            .get_or_default("freecode")
            .await
            .ok();
        let proxies = match &cfg {
            Some(c) => self
                .store
                .proxies()
                .list_for_provider_config(c)
                .await
                .unwrap_or_default(),
            None => Vec::new(),
        };
        let mihomo_states = self.mihomo.fetch_proxy_states().await.unwrap_or_default();

        for conn in &conns {
            let stale = {
                let guard = self.catalog_cache.lock().unwrap();
                guard
                    .get(&conn.id)
                    .map(|(ts, list)| force || now.saturating_sub(*ts) > CATALOG_TTL_MS || list.is_empty())
                    .unwrap_or(true)
            };
            if !stale {
                continue;
            }
            let mut auth = quota::parse_auth(conn);
            if !auth.credential_ready() {
                continue;
            }
            let Ok(access) = self.ensure_access_token(&conn.id, &mut auth).await else {
                continue;
            };
            let (proxy_name, _) =
                self.resolve_proxy_for_conn(conn, &proxies, &mihomo_states);
            let _ = self
                .fetch_funded_models_for(conn, &auth, &access, &proxy_name)
                .await;
        }

        let mut merged: HashMap<String, String> = HashMap::new();
        if let Ok(labels) = self.catalog_labels.lock() {
            for (id, label) in labels.iter() {
                merged.insert(id.clone(), label.clone());
            }
        }
        if let Ok(cache) = self.catalog_cache.lock() {
            for (ts, list) in cache.values() {
                if now.saturating_sub(*ts) <= CATALOG_TTL_MS || merged.is_empty() {
                    for (id, label) in list {
                        merged.entry(id.clone()).or_insert_with(|| label.clone());
                    }
                }
            }
        }
        let mut out: Vec<(String, String)> = merged.into_iter().collect();
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    fn forget_account_model(&self, conn_id: &str, model_id: &str) {
        let mut cache = self.catalog_cache.lock().unwrap();
        if let Some((_, list)) = cache.get_mut(conn_id) {
            list.retain(|(id, _)| !id.eq_ignore_ascii_case(model_id));
        }
    }

    pub async fn custom_models(&self) -> Vec<String> {
        let raw = self
            .store
            .settings()
            .get_raw(catalog::CUSTOM_MODELS_SETTING_KEY)
            .await
            .ok()
            .flatten();
        catalog::parse_custom_models(raw)
    }

    pub async fn add_custom_model(&self, model_id: &str) -> Result<Vec<String>> {
        let mut raw = model_id.trim();
        if let Some(rest) = raw.strip_prefix("freecode/") {
            raw = rest;
        } else if let Some(rest) = raw.strip_prefix("fc/") {
            raw = rest;
        }
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.len() > 200 || trimmed.chars().any(char::is_whitespace) {
            return Err(TesRouteError::BadRequest(
                "Custom model ID must be a non-empty model slug without spaces".into(),
            ));
        }
        let mut models = self.custom_models().await;
        if !models.iter().any(|m| m.eq_ignore_ascii_case(trimmed)) {
            models.push(trimmed.to_string());
        }
        let json = serde_json::to_string(&models)
            .map_err(|e| TesRouteError::Internal(e.to_string()))?;
        self.store
            .settings()
            .set_raw_entry(catalog::CUSTOM_MODELS_SETTING_KEY, &json)
            .await?;
        Ok(models)
    }

    pub async fn remove_custom_model(&self, model_id: &str) -> Result<Vec<String>> {
        let trimmed = model_id.trim();
        let mut models = self.custom_models().await;
        models.retain(|m| !m.eq_ignore_ascii_case(trimmed));
        let json = serde_json::to_string(&models)
            .map_err(|e| TesRouteError::Internal(e.to_string()))?;
        self.store
            .settings()
            .set_raw_entry(catalog::CUSTOM_MODELS_SETTING_KEY, &json)
            .await?;
        Ok(models)
    }

    fn resolve_proxy_for_conn(
        &self,
        conn: &ProviderConnection,
        proxies: &[tesie_core::ProxyNode],
        mihomo_states: &HashMap<String, tesie_proxy::MihomoProxyState>,
    ) -> (String, Option<String>) {
        let node = conn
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
        let name = node
            .map(|p| p.name.clone())
            .unwrap_or_else(|| "DIRECT".to_string());
        let egress = node.and_then(|p| p.egress_ip.clone().or_else(|| p.ip.clone()));
        (name, egress)
    }

    fn token_lock(&self, conn_id: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut guard = self.token_locks.lock().unwrap();
        guard
            .entry(conn_id.to_string())
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    }

    async fn persist_auth(&self, conn_id: &str, auth: &FreecodeAuthData) {
        if let Ok(json) = serde_json::to_string(auth) {
            let access = auth.access_token.clone().unwrap_or_default();
            let _ = self
                .store
                .connections()
                .update_auth_data(conn_id, &access, &json, now_ms())
                .await;
        }
    }

    /// Returns a fresh access token, refreshing (and persisting the rotated
    /// refresh token) when the cached one is missing or about to expire.
    async fn ensure_access_token(
        &self,
        conn_id: &str,
        auth: &mut FreecodeAuthData,
    ) -> Result<String> {
        let now = now_ms();
        if let Some(token) = auth.access_token.as_deref().filter(|t| !t.is_empty())
            && auth.expires_at_ms.map(|e| e > now + 30_000).unwrap_or(true)
        {
            return Ok(token.to_string());
        }
        let lock = self.token_lock(conn_id);
        let _guard = lock.lock().await;
        if let Ok(Some(fresh)) = self.store.connections().get_connection(conn_id).await {
            let fresh_auth = quota::parse_auth(&fresh);
            let fresh_token = fresh_auth
                .access_token
                .as_deref()
                .filter(|t| !t.is_empty())
                .map(str::to_string);
            let fresh_valid = fresh_auth
                .expires_at_ms
                .map(|e| e > now + 30_000)
                .unwrap_or(true);
            if let (Some(token), true) = (fresh_token, fresh_valid) {
                *auth = fresh_auth;
                return Ok(token);
            }
        }
        oauth::refresh_auth_data(&self.auth_origin, &self.client_version, auth).await?;
        let token = auth.access_token.clone().unwrap_or_default();
        self.persist_auth(conn_id, auth).await;
        Ok(token)
    }

    async fn force_refresh_token(&self, conn_id: &str, auth: &mut FreecodeAuthData) -> Result<String> {
        let lock = self.token_lock(conn_id);
        let _guard = lock.lock().await;
        oauth::refresh_auth_data(&self.auth_origin, &self.client_version, auth).await?;
        let token = auth.access_token.clone().unwrap_or_default();
        self.persist_auth(conn_id, auth).await;
        Ok(token)
    }

    async fn relay_authed(
        &self,
        auth: &FreecodeAuthData,
        access_token: &str,
        method: &str,
        url: &str,
        body: Bytes,
        extra_headers: Vec<(String, String)>,
        proxy_name: &str,
        timeout_ms: u64,
    ) -> Result<reqwest::Response> {
        let jwk = auth
            .dpop_jwk
            .as_ref()
            .ok_or_else(|| TesRouteError::BadRequest("FreeCode account has no DPoP key".into()))?;
        let proof = jwk.proof(method, url, Some(access_token), now_ms() / 1000)?;
        let mut headers = protocol::client_headers(Some(auth), &self.client_version);
        headers.extend(extra_headers);
        headers.push(("dpop".to_string(), proof));
        headers.push((
            "accept".to_string(),
            if method.eq_ignore_ascii_case("GET") {
                "application/json".to_string()
            } else {
                "text/event-stream, application/json".to_string()
            },
        ));
        self.mihomo
            .relay(RelayRequest {
                target_url: url.to_string(),
                proxy_name: proxy_name.to_string(),
                method: method.to_string(),
                fingerprint: "standard".to_string(),
                timeout_ms,
                upstream_authorization: Some(format!("DPoP {access_token}")),
                fresh_connection: false,
                headers,
                body,
            })
            .await
    }

    async fn register_device(
        &self,
        auth: &FreecodeAuthData,
        access_token: &str,
        proxy_name: &str,
    ) -> Result<oauth::SessionUser> {
        let url = format!("{}{}", self.api_origin, PATH_SESSION);
        let resp = self
            .relay_authed(
                auth,
                access_token,
                "GET",
                &url,
                Bytes::new(),
                vec![],
                proxy_name,
                25_000,
            )
            .await?;
        let status = resp.status().as_u16();
        let text = resp.text().await.unwrap_or_default();
        if !(200..300).contains(&status) {
            return Err(UpstreamError::from_body(status, &text).into());
        }
        let payload: Value = serde_json::from_str(&text).unwrap_or_default();
        let user = payload.get("user").cloned().unwrap_or_default();
        let has_id = user
            .get("id")
            .map(|v| match v {
                Value::String(s) => !s.trim().is_empty(),
                Value::Number(_) => true,
                _ => false,
            })
            .unwrap_or(false);
        if !has_id {
            return Err(TesRouteError::Upstream {
                status: 403,
                message: "FreeCode get-session returned no user (device not registered)".into(),
            });
        }
        Ok(oauth::SessionUser {
            user_id: user
                .get("id")
                .and_then(|v| match v {
                    Value::String(s) => Some(s.clone()),
                    Value::Number(n) => Some(n.to_string()),
                    _ => None,
                })
                .unwrap_or_default(),
            name: user
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            email: user
                .get("email")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
        })
    }

    fn conversation_for(&self, key: &str) -> (String, i64) {
        let mut guard = self.conversations.lock().unwrap();
        if let Some(existing) = guard.get(key) {
            return existing.clone();
        }
        let created = (uuid::Uuid::new_v4().to_string(), now_ms());
        if guard.len() >= CONVERSATION_CACHE_LIMIT {
            guard.clear();
        }
        guard.insert(key.to_string(), created.clone());
        created
    }

    fn record_cooldown(&self, conn_id: &str, ms: i64, reason: &str) {
        let store = self.store.clone();
        let id = conn_id.to_string();
        let reason = reason.to_string();
        tokio::spawn(async move {
            let _ = store
                .connections()
                .record_cooldown(&id, now_ms() + ms, &reason, now_ms())
                .await;
        });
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
            .get_or_default("freecode")
            .await?;
        if !cfg.enabled {
            return Err(TesRouteError::BadRequest(
                "provider 'freecode' is currently disabled in Provider Settings".into(),
            ));
        }

        let all_conns = self.store.connections().list_for_provider("freecode").await?;
        let enabled_conns: Vec<ProviderConnection> =
            all_conns.into_iter().filter(|c| c.enabled).collect();
        if enabled_conns.is_empty() {
            return Err(TesRouteError::BadRequest(
                "No enabled FreeCode accounts configured. Sign in with FreeCode OAuth (device code) or import a desktop fcv3 credential.".into(),
            ));
        }

        let strategy = normalize_routing_strategy(&cfg.routing_strategy, "round-robin");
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
            _ => {}
        }
        ready.extend(cooling);

        let (canonical_model, _) = canonical_freecode_model(&parsed.model_id);
        let messages_url = format!("{}{}", self.api_origin, PATH_MESSAGES);

        let mut upstream_body = translate_request(
            req.source_format,
            WireFormat::AnthropicMessages,
            &canonical_model,
            &req.body,
        );
        if let Some(obj) = upstream_body.as_object_mut() {
            obj.insert("stream".into(), Value::Bool(true));
        }
        let body_bytes = Bytes::from(serde_json::to_vec(&upstream_body).unwrap_or_default());

        let proxies = self
            .store
            .proxies()
            .list_for_provider_config(&cfg)
            .await
            .unwrap_or_default();
        let mihomo_states = self.mihomo.fetch_proxy_states().await.unwrap_or_default();

        let mut attempt_legs: Vec<AttemptLeg> = Vec::new();
        let mut last_error: Option<String> = None;
        let mut attempt_num = 0usize;

        for conn in ready {
            let mut auth = quota::parse_auth(&conn);
            if !auth.credential_ready() {
                attempt_legs.push(attempt_leg(
                    attempt_num + 1,
                    "NONE",
                    None,
                    401,
                    1,
                    "credential_incomplete",
                    &parsed.model_id,
                    &canonical_model,
                    None,
                    Some("FreeCode account is missing refresh token or DPoP key".into()),
                ));
                attempt_num += 1;
                last_error = Some("FreeCode account credential is incomplete".into());
                continue;
            }

            let (proxy_name, egress_display) =
                self.resolve_proxy_for_conn(&conn, &proxies, &mihomo_states);

            let mut access_token = match self.ensure_access_token(&conn.id, &mut auth).await {
                Ok(t) => t,
                Err(err) => {
                    attempt_num += 1;
                    let msg = err.to_string();
                    self.record_cooldown(&conn.id, 60_000, "FreeCode token refresh failed");
                    attempt_legs.push(attempt_leg(
                        attempt_num,
                        &proxy_name,
                        egress_display.clone(),
                        401,
                        (now_ms() - now).max(1),
                        "token_refresh_failed",
                        &parsed.model_id,
                        &canonical_model,
                        Some("60s backoff".into()),
                        Some(msg.clone()),
                    ));
                    last_error = Some(msg);
                    continue;
                }
            };

            if !auth.device_registered {
                match self.register_device(&auth, &access_token, &proxy_name).await {
                    Ok(_) => {
                        auth.device_registered = true;
                        self.persist_auth(&conn.id, &auth).await;
                    }
                    Err(err) => {
                        warn!(account = %conn.name, "FreeCode device pre-registration failed: {err}");
                    }
                }
            }

            let mut conn_fatal: Option<TesRouteError> = None;

            for try_idx in 0..4usize {
                attempt_num += 1;
                let attempt_start = now_ms();
                let conv_key = conversation_key(&conn.id, &req.headers, &req.body);
                let (conv_id, conv_created) = self.conversation_for(&conv_key);
                let extra_headers = vec![
                    (HEADER_SURFACE.to_string(), "desktop".to_string()),
                    (HEADER_CONVERSATION.to_string(), conv_id),
                    (
                        HEADER_CONVERSATION_CREATED_AT.to_string(),
                        conv_created.to_string(),
                    ),
                    ("content-type".to_string(), "application/json".to_string()),
                ];

                let relay_resp = self
                    .relay_authed(
                        &auth,
                        &access_token,
                        "POST",
                        &messages_url,
                        body_bytes.clone(),
                        extra_headers,
                        &proxy_name,
                        120_000,
                    )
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
                            &parsed.model_id,
                            &canonical_model,
                            None,
                            Some(msg.clone()),
                        ));
                        last_error = Some(msg);
                        break;
                    }
                };

                let status = resp.status().as_u16();
                let retry_after = parse_retry_after_ms(resp.headers());

                if resp.status().is_success() {
                    match pre_commit_sse_response(resp).await {
                        SsePreCommit::Ok { stream } => {
                            let _ = self.store.connections().clear_error(&conn.id, now_ms()).await;
                            *self.last_signal.lock().unwrap() =
                                Some(("freecode".to_string(), now_ms()));
                            return Ok(self.wrap_success_stream(
                                stream,
                                req,
                                parsed.model_id.clone(),
                                canonical_model.clone(),
                                proxy_name.clone(),
                                egress_display.clone(),
                                attempt_legs,
                                attempt_start,
                                messages_url.clone(),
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
                                &parsed.model_id,
                                &canonical_model,
                                None,
                                Some(raw_detail.clone()),
                            ));
                            last_error = Some(raw_detail);
                            break;
                        }
                        SsePreCommit::TransportError(msg) => {
                            attempt_legs.push(attempt_leg(
                                attempt_num,
                                &proxy_name,
                                egress_display.clone(),
                                502,
                                (now_ms() - attempt_start).max(1),
                                "sse_stream_transport",
                                &parsed.model_id,
                                &canonical_model,
                                None,
                                Some(msg.clone()),
                            ));
                            last_error = Some(msg);
                            break;
                        }
                    }
                }

                let err_text = resp.text().await.unwrap_or_default();
                let (code, _) = protocol::extract_error_fields(&err_text);
                let lat = (now_ms() - attempt_start).max(1);

                match status {
                    401 if try_idx < 3 => {
                        attempt_legs.push(attempt_leg(
                            attempt_num,
                            &proxy_name,
                            egress_display.clone(),
                            401,
                            lat,
                            "unauthorized_retry",
                            &parsed.model_id,
                            &canonical_model,
                            None,
                            Some(err_text.chars().take(220).collect()),
                        ));
                        match self.force_refresh_token(&conn.id, &mut auth).await {
                            Ok(t) => {
                                access_token = t;
                                continue;
                            }
                            Err(err) => {
                                last_error = Some(err.to_string());
                                break;
                            }
                        }
                    }
                    _ if status == 403
                        && try_idx < 3
                        && protocol::is_device_verification_error(
                            status,
                            code.as_deref(),
                            &err_text,
                        ) => {
                        attempt_legs.push(attempt_leg(
                            attempt_num,
                            &proxy_name,
                            egress_display.clone(),
                            403,
                            lat,
                            "device_register_retry",
                            &parsed.model_id,
                            &canonical_model,
                            None,
                            Some("registering machine identity via get-session".into()),
                        ));
                        match self.register_device(&auth, &access_token, &proxy_name).await {
                            Ok(user) => {
                                if auth.user_id.is_none() && !user.user_id.is_empty() {
                                    auth.user_id = Some(user.user_id);
                                }
                                auth.device_registered = true;
                                self.persist_auth(&conn.id, &auth).await;
                                continue;
                            }
                            Err(err) => {
                                last_error = Some(err.to_string());
                                break;
                            }
                        }
                    }
                    409 => {
                        let msg = format!(
                            "FreeCode client update required (HTTP 409): {}",
                            err_text.chars().take(220).collect::<String>()
                        );
                        attempt_legs.push(attempt_leg(
                            attempt_num,
                            &proxy_name,
                            egress_display.clone(),
                            409,
                            lat,
                            "client_update_required",
                            &parsed.model_id,
                            &canonical_model,
                            None,
                            Some(msg.clone()),
                        ));
                        conn_fatal = Some(TesRouteError::Upstream {
                            status: 409,
                            message: msg,
                        });
                        break;
                    }
                    _ if matches!(
                        code.as_deref(),
                        Some(
                            "unsupported_model_route"
                                | "model_not_available"
                                | "model_unavailable"
                                | "model_not_found"
                        )
                    ) =>
                    {
                        let msg = format!(
                            "FreeCode model '{canonical_model}' not available on account ({}): {}",
                            code.clone().unwrap_or_default(),
                            err_text.chars().take(220).collect::<String>()
                        );
                        attempt_legs.push(attempt_leg(
                            attempt_num,
                            &proxy_name,
                            egress_display.clone(),
                            status,
                            lat,
                            "unsupported_model_route",
                            &parsed.model_id,
                            &canonical_model,
                            None,
                            Some(msg.clone()),
                        ));
                        self.forget_account_model(&conn.id, &canonical_model);
                        last_error = Some(msg);
                        break;
                    }
                    400 | 404 | 413 | 422 => {
                        let msg = format!(
                            "FreeCode rejected request (HTTP {status}): {}",
                            err_text.chars().take(300).collect::<String>()
                        );
                        attempt_legs.push(attempt_leg(
                            attempt_num,
                            &proxy_name,
                            egress_display.clone(),
                            status,
                            lat,
                            "request_rejected",
                            &parsed.model_id,
                            &canonical_model,
                            None,
                            Some(msg.clone()),
                        ));
                        conn_fatal = Some(TesRouteError::Upstream {
                            status,
                            message: msg,
                        });
                        break;
                    }
                    401 | 403 => {
                        let device_err =
                            protocol::is_device_verification_error(status, code.as_deref(), &err_text);
                        let phase = format!("upstream_http_{status}");
                        attempt_legs.push(attempt_leg(
                            attempt_num,
                            &proxy_name,
                            egress_display.clone(),
                            status,
                            lat,
                            &phase,
                            &parsed.model_id,
                            &canonical_model,
                            Some(if device_err { "brief retry".into() } else { "account cooldown".into() }),
                            Some(err_text.chars().take(220).collect()),
                        ));
                        last_error = Some(format!(
                            "FreeCode HTTP {status}: {}",
                            err_text.chars().take(400).collect::<String>()
                        ));
                        if device_err {
                            // Device attestation issue, not a dead account: short cooldown and try other accounts.
                            self.record_cooldown(&conn.id, 20_000, "FreeCode device verification failed");
                            conn_fatal = Some(TesRouteError::Upstream {
                                status: 403,
                                message: format!(
                                    "FreeCode device verification failed (HTTP 403): {}",
                                    err_text.chars().take(400).collect::<String>()
                                ),
                            });
                        } else {
                            self.record_cooldown(
                                &conn.id,
                                5 * 60_000,
                                &format!("FreeCode HTTP {status} ({})", code.unwrap_or_default()),
                            );
                        }
                        break;
                    }
                    429 => {
                        let cd = retry_after.unwrap_or(DEFAULT_COOLDOWN_MS);
                        attempt_legs.push(attempt_leg(
                            attempt_num,
                            &proxy_name,
                            egress_display.clone(),
                            429,
                            lat,
                            "rate_limited",
                            &parsed.model_id,
                            &canonical_model,
                            Some(format!("{}ms backoff", cd)),
                            Some(err_text.chars().take(220).collect()),
                        ));
                        self.record_cooldown(&conn.id, cd, "FreeCode rate limited (HTTP 429)");
                        last_error = Some(format!(
                            "FreeCode rate limited (429): {}",
                            err_text.chars().take(200).collect::<String>()
                        ));
                        break;
                    }
                    _ => {
                        let cd = retry_after.unwrap_or(DEFAULT_COOLDOWN_MS);
                        let phase = if status == 502 {
                            format!("upstream_dial_{}", extract_dial_phase(&err_text))
                        } else {
                            format!("upstream_http_{status}")
                        };
                        attempt_legs.push(attempt_leg(
                            attempt_num,
                            &proxy_name,
                            egress_display.clone(),
                            status,
                            lat,
                            &phase,
                            &parsed.model_id,
                            &canonical_model,
                            Some(format!("{}ms backoff", cd)),
                            Some(err_text.chars().take(220).collect()),
                        ));
                        self.record_cooldown(
                            &conn.id,
                            cd,
                            &format!("FreeCode upstream HTTP {status}"),
                        );
                        last_error = Some(format!(
                            "FreeCode HTTP {status}: {}",
                            err_text.chars().take(200).collect::<String>()
                        ));
                        break;
                    }
                }
            }

            if let Some(err) = conn_fatal {
                *self.last_error.lock().unwrap() = Some(("freecode".to_string(), now_ms()));
                return Err(err);
            }
        }

        let attempts = attempt_legs.len().max(1);
        let err_summary = last_error.unwrap_or_else(|| "All FreeCode accounts failed".into());
        *self.last_error.lock().unwrap() = Some(("freecode".to_string(), now_ms()));

        let _ = self
            .store
            .usage()
            .insert_log(UsageLogInput {
                request_id: req.request_id.clone(),
                api_key_id: req.api_key_id.clone(),
                provider_id: "freecode".to_string(),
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
                upstream_url: Some(messages_url),
                attempt_count: attempts as i64,
                attempt_trace: serde_json::to_string(&attempt_legs).ok(),
                session_id: None,
                wire_format: Some("claude".into()),
            })
            .await;

        Err(TesRouteError::UpstreamsExhausted {
            attempts,
            last_phase: "freecode_exhausted".into(),
            message: err_summary,
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn wrap_success_stream<S>(
        &self,
        upstream: S,
        req: ProviderRequest,
        model_id: String,
        wire_model: String,
        proxy_name: String,
        egress_ip: Option<String>,
        prior_legs: Vec<AttemptLeg>,
        attempt_start: i64,
        upstream_url: String,
    ) -> ProviderStreamResponse
    where
        S: Stream<Item = std::result::Result<Bytes, reqwest::Error>> + Send + Unpin + 'static,
    {
        let store = self.store.clone();
        let source_format = req.source_format;
        let translator = StreamTranslator::new(
            source_format,
            WireFormat::AnthropicMessages,
            model_id.clone(),
            ToolRenameMap::default(),
        );
        let provider_id = "freecode".to_string();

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
        let guard = FreecodeStreamGuard {
            key: req.request_id.clone(),
            active: self.active_requests.clone(),
        };
        let last_signal = self.last_signal.clone();

        struct FreecodeStreamState<S> {
            upstream: S,
            translator: StreamTranslator,
            pending: std::collections::VecDeque<Bytes>,
            finished: bool,
            committed: bool,
            store: Store,
            provider_id: String,
            model_id: String,
            wire_model: String,
            proxy_name: String,
            egress_ip: Option<String>,
            request_id: String,
            api_key_id: Option<String>,
            prior_legs: Vec<AttemptLeg>,
            attempt_start: i64,
            first_token_at: Option<i64>,
            upstream_url: String,
            _guard: FreecodeStreamGuard,
            last_signal: Arc<Mutex<Option<(String, i64)>>>,
        }

        let initial = FreecodeStreamState {
            upstream,
            translator,
            pending: std::collections::VecDeque::new(),
            finished: false,
            committed: false,
            store,
            provider_id: provider_id.clone(),
            model_id: model_id.clone(),
            wire_model,
            proxy_name: proxy_name.clone(),
            egress_ip: egress_ip.clone(),
            request_id: req.request_id.clone(),
            api_key_id: req.api_key_id.clone(),
            prior_legs,
            attempt_start,
            first_token_at: None,
            upstream_url,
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
                            wire_model: Some(st.wire_model.clone()),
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
                                cached_tokens: usage.cached_tokens,
                                completion_tokens: usage.completion_tokens,
                                total_tokens: total,
                                latency_ms,
                                ttft_ms,
                                tokens_per_sec: tps,
                                error_kind: None,
                                error_detail: None,
                                upstream_url: Some(st.upstream_url.clone()),
                                attempt_count: legs.len() as i64,
                                attempt_trace: serde_json::to_string(&legs).ok(),
                                session_id: None,
                                wire_format: Some("claude".into()),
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
                                "freecode provider upstream stream error: {err}"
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
