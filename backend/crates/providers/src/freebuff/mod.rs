pub mod catalog;
pub mod device;
pub mod oauth;
pub mod policy;
pub mod protocol;
pub mod quota;

use std::collections::{HashMap, VecDeque};
use std::env;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use futures::{Stream, StreamExt};
use rand::Rng;
use rand::seq::SliceRandom;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tesie_core::{
    FreebuffQuotaSnapshot, ParsedModel, ProviderConnection, Result, TesRouteError, UsageLogInput,
    WireFormat, canonical_freebuff_model, freebuff_route, normalize_routing_strategy,
};
use tesie_proxy::{MihomoController, RelayRequest};
use tesie_store::{Store, now_ms};

use crate::antigravity::oauth::{OAuthSessionPollStatus, StartedOAuthFlow};
use crate::freebuff::catalog::{
    FreebuffCatalog, FreebuffCatalogCache, handle_for_key, parse_freebuff_catalog,
    resolve_catalog_handle, row_for_handle,
};
use crate::freebuff::device::{DeviceKeyRecord, DeviceSigner};
use crate::freebuff::oauth::FreebuffAuthData;
use crate::freebuff::policy::{
    FREEBUFF_SAME_ACCOUNT_MAX_RETRIES, FreebuffFallbackDecision, describe_upstream_error,
    extract_error_fields, resolve_freebuff_fallback_decision,
};
use crate::freebuff::protocol::{
    ERR_CATALOG_STALE, FREEBUFF_AGENT_ID, FREEBUFF_CATALOG_PROTOCOL_VERSION, FREEBUFF_CHAT_UA,
    FREEBUFF_CLIENT, FREEBUFF_ENV_FINGERPRINT, FREEBUFF_RUNTIME_UA, HEADER_ACTING_USER_ID,
    HEADER_CATALOG_FETCH, HEADER_CATALOG_PROTOCOL, HEADER_CLIENT, HEADER_CLIENT_VERSION,
    HEADER_DESKTOP_ATTEMPT_ID, HEADER_ENV, HEADER_INSTANCE_ID, HEADER_MODEL,
    HEADER_MULTI_SESSION, HEADER_PURCHASE_CONTINUITY, HEADER_SSE_GZIP_RECOVERY,
    HEADER_TAKEOVER_INSTANCE_ID, HEADER_TIMEZONE, HEADER_WALLET_SPEND_LIMIT,
    freebuff_client_version, freebuff_timezone, normalize_messages,
};
use crate::opencode::executor::{
    ActiveRequestInfo, AttemptLeg, ProviderRequest, ProviderStreamResponse, extract_dial_phase,
};
use crate::opencode::fingerprint::ToolRenameMap;
use crate::translator::StreamTranslator;
use crate::translator::sse::{SsePreCommit, pre_commit_sse_response};
use crate::translator::translate_request;

const ACCOUNT_TTL_MS: i64 = 60 * 60 * 1000;
const INSTANCE_CACHE_LIMIT: usize = 512;
const FREEBUFF_MODEL_RETRY_MAX: usize = 2;

const SLOT_TAKEOVER_STATUSES: &[&str] = &[
    "premium_slot_taken",
    "purchase_in_use",
    "purchase_capacity",
];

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

#[derive(Debug, Clone)]
struct FreebuffConversationState {
    instance_id: String,
    trace_session_id: String,
    client_id: String,
    last_run_id: String,
}

#[derive(Default)]
struct ConversationCache {
    order: VecDeque<String>,
    map: HashMap<String, FreebuffConversationState>,
}

impl ConversationCache {
    fn touch(&mut self, key: &str) {
        if let Some(pos) = self.order.iter().position(|k| k == key) {
            self.order.remove(pos);
        }
        self.order.push_back(key.to_string());
    }

    fn trim(&mut self) {
        while self.map.len() > INSTANCE_CACHE_LIMIT {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            self.map.remove(&oldest);
        }
    }

    fn get_or_create(&mut self, key: &str) -> FreebuffConversationState {
        if let Some(existing) = self.map.get(key).cloned() {
            self.touch(key);
            return existing;
        }
        let created = FreebuffConversationState {
            instance_id: format!("cli:{}", uuid::Uuid::new_v4()),
            trace_session_id: uuid::Uuid::new_v4().to_string(),
            client_id: generate_client_session_id(),
            last_run_id: String::new(),
        };
        self.map.insert(key.to_string(), created.clone());
        self.touch(key);
        self.trim();
        created
    }

    fn remember_instance(&mut self, key: &str, instance_id: &str) {
        if instance_id.is_empty() {
            return;
        }
        let mut st = self.get_or_create(key);
        st.instance_id = instance_id.to_string();
        self.map.insert(key.to_string(), st);
        self.touch(key);
        self.trim();
    }

    fn forget_instance(&mut self, key: &str) {
        if let Some(st) = self.map.get_mut(key) {
            st.instance_id = format!("cli:{}", uuid::Uuid::new_v4());
            st.last_run_id.clear();
        }
    }

    fn remember_run(&mut self, key: &str, run_id: &str) {
        if run_id.is_empty() {
            return;
        }
        let mut st = self.get_or_create(key);
        st.last_run_id = run_id.to_string();
        self.map.insert(key.to_string(), st);
        self.touch(key);
        self.trim();
    }

    fn forget_run(&mut self, key: &str, expected_run_id: &str) {
        if let Some(st) = self.map.get_mut(key)
            && st.last_run_id == expected_run_id
        {
            st.last_run_id.clear();
        }
    }
}

#[derive(Debug)]
struct AdmissionOutcome {
    status: u16,
    retry_after: Option<String>,
    text: String,
    instance_id: String,
    model_key: String,
    status_name: String,
    current_instance_id: String,
    parsed_json: Value,
}

pub struct FreebuffEngine {
    store: Store,
    mihomo: Arc<MihomoController>,
    api_base: String,
    origin: String,
    device_key_path: Option<PathBuf>,
    retry_delay_override_ms: Option<u64>,
    rr_cursor: AtomicUsize,
    active_requests: Arc<Mutex<HashMap<String, ActiveRequestInfo>>>,
    last_signal: Arc<Mutex<Option<(String, i64)>>>,
    last_error: Arc<Mutex<Option<(String, i64)>>>,
    oauth_sessions: Arc<Mutex<HashMap<String, OAuthSessionPollStatus>>>,
    account_cache: Arc<Mutex<HashMap<String, (String, i64)>>>,
    account_slots: Arc<Mutex<HashMap<String, String>>>,
    catalog_cache: Arc<FreebuffCatalogCache>,
    conversation_cache: Arc<Mutex<ConversationCache>>,
    device_key: tokio::sync::Mutex<Option<(DeviceKeyRecord, bool)>>,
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

fn token_fingerprint(token: &str) -> String {
    let hex_digest = hex::encode(Sha256::digest(token.as_bytes()));
    hex_digest[..32].to_string()
}

fn origin_from_api_base(api_base: &str) -> String {
    url::Url::parse(api_base)
        .ok()
        .map(|u| u.origin().ascii_serialization())
        .filter(|o| o != "null")
        .unwrap_or_else(|| protocol::FREEBUFF_ORIGIN.to_string())
}

fn path_from_url(full_url: &str) -> String {
    url::Url::parse(full_url)
        .ok()
        .map(|u| u.path().to_string())
        .unwrap_or_else(|| "/".to_string())
}

fn header_value_ci<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
        .map(str::trim)
        .filter(|v| !v.is_empty())
}

fn conversation_key(
    account_id: Option<&str>,
    headers: &[(String, String)],
    body: &Value,
) -> String {
    let mut tag = [
        "x-session-id",
        "x_session_id",
        "x-tesie-session-id",
        "x-omniroute-session-id",
        "x-omniroute-session_id",
    ]
    .iter()
    .find_map(|h| header_value_ci(headers, h))
    .unwrap_or("")
    .to_string();

    if tag.is_empty()
        && let Some(obj) = body.as_object()
    {
        let meta_session = obj
            .get("metadata")
            .and_then(Value::as_object)
            .and_then(|m| m.get("session_id"))
            .and_then(Value::as_str);
        for candidate in [
            obj.get("prompt_cache_key").and_then(Value::as_str),
            obj.get("promptCacheKey").and_then(Value::as_str),
            obj.get("conversation_id").and_then(Value::as_str),
            obj.get("conversationId").and_then(Value::as_str),
            obj.get("session_id").and_then(Value::as_str),
            obj.get("sessionId").and_then(Value::as_str),
            meta_session,
        ]
        .into_iter()
        .flatten()
        {
            let trimmed = candidate.trim();
            if !trimmed.is_empty() && trimmed.len() <= 4096 {
                tag = trimmed.to_string();
                break;
            }
        }
    }

    format!(
        "{}:{}",
        account_id.filter(|s| !s.is_empty()).unwrap_or("anon"),
        if tag.is_empty() { "default" } else { &tag }
    )
}

fn catalog_headers(catalog: Option<&FreebuffCatalog>) -> Vec<(String, String)> {
    let Some(cat) = catalog else {
        return Vec::new();
    };
    if cat.fetch_id.is_empty() {
        return Vec::new();
    }
    vec![
        (
            HEADER_CATALOG_PROTOCOL.to_string(),
            FREEBUFF_CATALOG_PROTOCOL_VERSION.to_string(),
        ),
        (HEADER_CATALOG_FETCH.to_string(), cat.fetch_id.clone()),
    ]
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
        detail: detail.map(|s| s.chars().take(260).collect()),
    }
}

impl FreebuffEngine {
    pub fn new(store: Store, mihomo: Arc<MihomoController>) -> Self {
        let api_base = env::var("TESIE_FREEBUFF_API_BASE")
            .ok()
            .map(|s| s.trim().trim_end_matches('/').to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| oauth::FREEBUFF_API_BASE.to_string());
        Self::new_with_options(store, mihomo, api_base, None, None)
    }

    pub fn new_with_options(
        store: Store,
        mihomo: Arc<MihomoController>,
        api_base: impl Into<String>,
        device_key_path: Option<PathBuf>,
        retry_delay_override_ms: Option<u64>,
    ) -> Self {
        let api_base = api_base.into().trim().trim_end_matches('/').to_string();
        let origin = origin_from_api_base(&api_base);
        Self {
            store,
            mihomo,
            api_base,
            origin,
            device_key_path,
            retry_delay_override_ms,
            rr_cursor: AtomicUsize::new(0),
            active_requests: Arc::new(Mutex::new(HashMap::new())),
            last_signal: Arc::new(Mutex::new(None)),
            last_error: Arc::new(Mutex::new(None)),
            oauth_sessions: Arc::new(Mutex::new(HashMap::new())),
            account_cache: Arc::new(Mutex::new(HashMap::new())),
            account_slots: Arc::new(Mutex::new(HashMap::new())),
            catalog_cache: Arc::new(FreebuffCatalogCache::new()),
            conversation_cache: Arc::new(Mutex::new(ConversationCache::default())),
            device_key: tokio::sync::Mutex::new(None),
        }
    }

    pub fn api_base(&self) -> &str {
        &self.api_base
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

    async fn resolve_proxy_for_conn(
        &self,
        conn: &ProviderConnection,
        proxies: &[tesie_core::ProxyNode],
        mihomo_states: &HashMap<String, tesie_proxy::MihomoProxyState>,
    ) -> (String, Option<String>) {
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
        let egress_display = proxy_node_opt.and_then(|p| p.egress_ip.clone().or_else(|| p.ip.clone()));
        (proxy_name, egress_display)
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
            if self.refresh_single_account_quota(&c.id).await.is_ok() {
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
        let auth: FreebuffAuthData = conn
            .auth_data_json
            .as_deref()
            .and_then(|s| serde_json::from_str(s).ok())
            .unwrap_or_default();
        let token = if !auth.auth_token.trim().is_empty() {
            auth.auth_token.trim().to_string()
        } else {
            conn.api_key.clone().unwrap_or_default().trim().to_string()
        };
        if token.is_empty() {
            let snap = quota::refreshed_snapshot(&conn);
            quota::persist_snapshot(&self.store, &conn.id, &snap).await?;
            return Ok(snap);
        }

        let cfg = self
            .store
            .provider_configs()
            .get_or_default("freebuff")
            .await?;
        let proxies = self
            .store
            .proxies()
            .list_for_provider_config(&cfg)
            .await
            .unwrap_or_default();
        let mihomo_states = self.mihomo.fetch_proxy_states().await.unwrap_or_default();
        let (proxy_name, _) = self
            .resolve_proxy_for_conn(&conn, &proxies, &mihomo_states)
            .await;

        let snap = match quota::fetch_live_quota(&self.mihomo, &self.api_base, &proxy_name, &token).await {
            Ok(live) => live,
            Err(err) => {
                tracing::debug!(conn_id = %conn.id, "Freebuff live quota fetch failed: {err}");
                quota::refreshed_snapshot(&conn)
            }
        };
        quota::persist_snapshot(&self.store, &conn.id, &snap).await?;
        Ok(snap)
    }

    async fn fetch_account_id(
        &self,
        token: &str,
        stored_user_id: Option<&str>,
        proxy_name: &str,
    ) -> Option<String> {
        if let Some(uid) = stored_user_id.map(str::trim).filter(|s| !s.is_empty()) {
            return Some(uid.to_string());
        }
        let fp = token_fingerprint(token);
        let now = now_ms();
        if let Some((cached_id, expires_at)) = self.account_cache.lock().unwrap().get(&fp).cloned()
            && expires_at > now
        {
            return Some(cached_id);
        }
        let url = format!("{}/me?fields=id%2Cemail", self.api_base);
        let resp = self
            .mihomo
            .relay(RelayRequest {
                target_url: url,
                proxy_name: proxy_name.to_string(),
                method: "GET".into(),
                fingerprint: "opencode".into(),
                timeout_ms: 15_000,
                upstream_authorization: Some(format!("Bearer {token}")),
                fresh_connection: false,
                headers: vec![("User-Agent".into(), FREEBUFF_RUNTIME_UA.into())],
                body: Bytes::new(),
            })
            .await
            .ok()?;
        if !resp.status().is_success() {
            return None;
        }
        let text = resp.text().await.ok()?;
        let val: Value = serde_json::from_str(&text).ok()?;
        let id = val
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())?
            .to_string();
        self.account_cache
            .lock()
            .unwrap()
            .insert(fp, (id.clone(), now + ACCOUNT_TTL_MS));
        Some(id)
    }

    async fn sign_headers(
        &self,
        token: &str,
        account_id: Option<&str>,
        proxy_name: &str,
        method: &str,
        full_url: &str,
        body: &[u8],
        fetch_id: Option<&str>,
    ) -> Vec<(String, String)> {
        let Some(signer) = self.ensure_device_signer(token, account_id, proxy_name).await else {
            return Vec::new();
        };
        let pathname = path_from_url(full_url);
        signer.sign_headers(method, &pathname, now_ms(), body, fetch_id)
    }

    async fn ensure_device_signer(
        &self,
        token: &str,
        account_id: Option<&str>,
        proxy_name: &str,
    ) -> Option<DeviceSigner> {
        let mut guard = self.device_key.lock().await;
        if guard.is_none() {
            *guard = device::load_or_create_record(self.device_key_path.as_deref());
        }
        let (record, persistable) = guard.as_mut()?;
        let scope = device::scope_for(&self.origin, token, account_id);
        let existing_key_id = record
            .registrations
            .get(&scope)
            .cloned()
            .or_else(|| device::pick_origin_registration(record, &self.origin));

        let key_id = if let Some(id) = existing_key_id {
            id
        } else {
            if !*persistable {
                return None;
            }
            let body = serde_json::to_vec(&json!({
                "publicKey": record.public_key,
                "client": FREEBUFF_CLIENT
            }))
            .ok()?;
            let url = format!("{}/freebuff/device-keys", self.api_base);
            let headers = vec![
                ("Content-Type".to_string(), "application/json".to_string()),
                ("Accept".to_string(), "application/json".to_string()),
                ("User-Agent".to_string(), FREEBUFF_RUNTIME_UA.to_string()),
            ];
            let resp = self
                .mihomo
                .relay(RelayRequest {
                    target_url: url,
                    proxy_name: proxy_name.to_string(),
                    method: "POST".into(),
                    fingerprint: "opencode".into(),
                    timeout_ms: 15_000,
                    upstream_authorization: Some(format!("Bearer {token}")),
                    fresh_connection: false,
                    headers,
                    body: Bytes::from(body),
                })
                .await
                .ok()?;
            if !resp.status().is_success() {
                return None;
            }
            let text = resp.text().await.ok()?;
            let value: Value = serde_json::from_str(&text).ok()?;
            let key_id = value
                .get("keyId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|v| !v.is_empty())?
                .to_string();
            record.registrations.insert(scope, key_id.clone());
            let _ = device::save_record(record, self.device_key_path.as_deref());
            key_id
        };
        device::signer_for_record(record, &key_id)
    }

    async fn load_catalog(
        &self,
        token: &str,
        account_id: Option<&str>,
        proxy_name: &str,
    ) -> Option<FreebuffCatalog> {
        let now = now_ms();
        if let Some(cached) = self.catalog_cache.peek(now) {
            return Some(cached);
        }
        let url = format!("{}/freebuff/models", self.api_base);
        let mut headers = vec![
            ("Accept".to_string(), "application/json".to_string()),
            ("User-Agent".to_string(), FREEBUFF_RUNTIME_UA.to_string()),
            (
                HEADER_CATALOG_PROTOCOL.to_string(),
                FREEBUFF_CATALOG_PROTOCOL_VERSION.to_string(),
            ),
            (HEADER_CLIENT.to_string(), FREEBUFF_CLIENT.to_string()),
            (HEADER_CLIENT_VERSION.to_string(), freebuff_client_version()),
        ];
        headers.extend(
            self.sign_headers(token, account_id, proxy_name, "GET", &url, &[], None)
                .await,
        );
        let resp = self
            .mihomo
            .relay(RelayRequest {
                target_url: url,
                proxy_name: proxy_name.to_string(),
                method: "GET".into(),
                fingerprint: "opencode".into(),
                timeout_ms: 30_000,
                upstream_authorization: Some(format!("Bearer {token}")),
                fresh_connection: false,
                headers,
                body: Bytes::new(),
            })
            .await
            .ok()?;
        if !resp.status().is_success() {
            return None;
        }
        let text = resp.text().await.ok()?;
        let value: Value = serde_json::from_str(&text).ok()?;
        let catalog = parse_freebuff_catalog(&value)?;
        self.catalog_cache.set(catalog.clone(), now_ms());
        Some(catalog)
    }

    async fn admit(
        &self,
        token: &str,
        account_id: Option<&str>,
        proxy_name: &str,
        catalog: Option<&FreebuffCatalog>,
        handle: &str,
        instance_id: &str,
        takeover_instance_id: Option<&str>,
    ) -> Result<AdmissionOutcome> {
        let url = format!("{}/freebuff/session/admission", self.api_base);
        let attempt_id = instance_id.strip_prefix("cli:").unwrap_or(instance_id);
        let mut headers = vec![
            ("Content-Type".to_string(), "application/json".to_string()),
            ("User-Agent".to_string(), FREEBUFF_RUNTIME_UA.to_string()),
            (HEADER_CLIENT_VERSION.to_string(), freebuff_client_version()),
            (HEADER_ENV.to_string(), FREEBUFF_ENV_FINGERPRINT.to_string()),
            (HEADER_INSTANCE_ID.to_string(), instance_id.to_string()),
            (HEADER_DESKTOP_ATTEMPT_ID.to_string(), attempt_id.to_string()),
            (HEADER_MODEL.to_string(), handle.to_string()),
            (HEADER_WALLET_SPEND_LIMIT.to_string(), "session".to_string()),
            (HEADER_MULTI_SESSION.to_string(), "1".to_string()),
            (HEADER_PURCHASE_CONTINUITY.to_string(), "1".to_string()),
        ];
        if let Some(takeover) = takeover_instance_id.filter(|s| !s.is_empty()) {
            headers.push((HEADER_TAKEOVER_INSTANCE_ID.to_string(), takeover.to_string()));
        }
        if let Some(tz) = freebuff_timezone() {
            headers.push((HEADER_TIMEZONE.to_string(), tz));
        }
        headers.extend(catalog_headers(catalog));
        let fetch_id = catalog.map(|c| c.fetch_id.as_str());
        headers.extend(
            self.sign_headers(token, account_id, proxy_name, "POST", &url, &[], fetch_id)
                .await,
        );

        let resp = self
            .mihomo
            .relay(RelayRequest {
                target_url: url,
                proxy_name: proxy_name.to_string(),
                method: "POST".into(),
                fingerprint: "opencode".into(),
                timeout_ms: 30_000,
                upstream_authorization: Some(format!("Bearer {token}")),
                fresh_connection: false,
                headers,
                body: Bytes::new(),
            })
            .await?;

        let status = resp.status().as_u16();
        let retry_after = resp
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let text = resp.text().await.unwrap_or_default();
        let parsed_json: Value = serde_json::from_str(&text).unwrap_or_else(|_| json!({}));
        let instance_id = parsed_json
            .get("instanceId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let model_key = parsed_json
            .get("model")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let status_name = parsed_json
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let current_instance_id = parsed_json
            .get("currentInstanceId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();

        Ok(AdmissionOutcome {
            status,
            retry_after,
            text,
            instance_id,
            model_key,
            status_name,
            current_instance_id,
            parsed_json,
        })
    }

    async fn start_agent_run(
        &self,
        token: &str,
        account_id: Option<&str>,
        proxy_name: &str,
    ) -> Option<String> {
        let url = format!("{}/agent-runs", self.api_base);
        let mut headers = vec![
            ("Content-Type".to_string(), "application/json".to_string()),
            ("User-Agent".to_string(), FREEBUFF_RUNTIME_UA.to_string()),
        ];
        if let Some(uid) = account_id.filter(|s| !s.is_empty()) {
            headers.push((HEADER_ACTING_USER_ID.to_string(), uid.to_string()));
        }
        let body = serde_json::to_vec(&json!({
            "action": "START",
            "agentId": FREEBUFF_AGENT_ID
        }))
        .ok()?;
        let resp = self
            .mihomo
            .relay(RelayRequest {
                target_url: url,
                proxy_name: proxy_name.to_string(),
                method: "POST".into(),
                fingerprint: "opencode".into(),
                timeout_ms: 30_000,
                upstream_authorization: Some(format!("Bearer {token}")),
                fresh_connection: false,
                headers,
                body: Bytes::from(body),
            })
            .await
            .ok()?;
        if !resp.status().is_success() {
            return None;
        }
        let text = resp.text().await.ok()?;
        serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|v| v.get("runId").and_then(Value::as_str).map(str::to_string))
            .filter(|s| !s.is_empty())
    }

    fn spawn_finish_agent_run(
        &self,
        token: String,
        run_id: String,
        account_id: Option<String>,
        proxy_name: String,
    ) {
        if run_id.is_empty() {
            return;
        }
        let mihomo = self.mihomo.clone();
        let url = format!("{}/agent-runs", self.api_base);
        tokio::spawn(async move {
            let mut headers = vec![
                ("Content-Type".to_string(), "application/json".to_string()),
                ("User-Agent".to_string(), FREEBUFF_RUNTIME_UA.to_string()),
            ];
            if let Some(uid) = account_id.filter(|s| !s.is_empty()) {
                headers.push((HEADER_ACTING_USER_ID.to_string(), uid));
            }
            let body = serde_json::to_vec(&json!({
                "action": "FINISH",
                "runId": run_id,
                "status": "completed",
                "totalSteps": 1,
                "directCredits": 0,
                "totalCredits": 0
            }))
            .unwrap_or_default();
            let _ = mihomo
                .relay(RelayRequest {
                    target_url: url,
                    proxy_name,
                    method: "POST".into(),
                    fingerprint: "opencode".into(),
                    timeout_ms: 10_000,
                    upstream_authorization: Some(format!("Bearer {token}")),
                    fresh_connection: false,
                    headers,
                    body: Bytes::from(body),
                })
                .await;
        });
    }

    fn resolve_requested_upstream_model(&self, model_id: &str) -> String {
        let raw_trimmed = model_id.trim();
        let stripped_prefix = raw_trimmed
            .strip_prefix("freebuff/")
            .or_else(|| raw_trimmed.strip_prefix("fb/"))
            .unwrap_or(raw_trimmed);
        if stripped_prefix.starts_with("fbm1.") || stripped_prefix.starts_with("m-") {
            return stripped_prefix.to_string();
        }
        let (canonical, _) = canonical_freebuff_model(stripped_prefix);
        if let Some((_, upstream, _)) = freebuff_route(&canonical) {
            return upstream.to_string();
        }
        stripped_prefix.to_string()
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

        let requested_upstream = self.resolve_requested_upstream_model(&parsed.model_id);
        let display_model = canonical_freebuff_model(&parsed.model_id).0;
        let chat_url = format!("{}/chat/completions", self.api_base);

        let base_body = translate_request(
            req.source_format,
            WireFormat::OpenAiChat,
            &display_model,
            &req.body,
        );
        let effort = parsed
            .reasoning_effort
            .clone()
            .or_else(|| {
                base_body
                    .get("reasoning_effort")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            });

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

        'accounts: for conn in ready {
            let auth_data: FreebuffAuthData = conn
                .auth_data_json
                .as_deref()
                .and_then(|s| serde_json::from_str(s).ok())
                .unwrap_or_default();
            let token = if !auth_data.auth_token.trim().is_empty() {
                auth_data.auth_token.trim().to_string()
            } else {
                conn.api_key.clone().unwrap_or_default().trim().to_string()
            };
            if token.is_empty() {
                attempt_num += 1;
                attempt_legs.push(attempt_leg(
                    attempt_num,
                    "NONE",
                    None,
                    401,
                    1,
                    "token_missing",
                    &display_model,
                    &requested_upstream,
                    None,
                    None,
                    Some("No Freebuff auth token available for account".into()),
                ));
                continue;
            }

            let (proxy_name, egress_display) = self
                .resolve_proxy_for_conn(&conn, &proxies, &mihomo_states)
                .await;

            let account_id = self
                .fetch_account_id(&token, auth_data.user_id.as_deref(), &proxy_name)
                .await;
            let conv_key = conversation_key(account_id.as_deref(), &req.headers, &req.body);

            let mut same_account_attempt = 0usize;
            loop {
                attempt_num += 1;
                let attempt_start = now_ms();

                let mut catalog = self
                    .load_catalog(&token, account_id.as_deref(), &proxy_name)
                    .await;
                if catalog.is_none() && !requested_upstream.starts_with("fbm1.") {
                    self.catalog_cache.invalidate();
                    catalog = self
                        .load_catalog(&token, account_id.as_deref(), &proxy_name)
                        .await;
                }
                let mut handle = if requested_upstream.starts_with("fbm1.") {
                    requested_upstream.clone()
                } else {
                    match catalog
                        .as_ref()
                        .and_then(|c| resolve_catalog_handle(c, &requested_upstream, now_ms()))
                    {
                        Some(h) => h,
                        None => {
                            let msg = format!(
                                "Freebuff model catalog is unavailable or does not list '{}' — refusing to send raw model ID upstream",
                                requested_upstream
                            );
                            attempt_legs.push(attempt_leg(
                                attempt_num,
                                &proxy_name,
                                egress_display.clone(),
                                502,
                                (now_ms() - attempt_start).max(1),
                                "catalog_unavailable",
                                &display_model,
                                &requested_upstream,
                                None,
                                None,
                                Some(msg.clone()),
                            ));
                            last_error = Some(msg);
                            break 'accounts;
                        }
                    }
                };

                let mut conv_state = self.conversation_cache.lock().unwrap().get_or_create(&conv_key);
                let mut instance_id = self
                    .account_slots
                    .lock()
                    .unwrap()
                    .get(&conn.id)
                    .cloned()
                    .unwrap_or_else(|| conv_state.instance_id.clone());

                // 1. Session admission with stale-catalog, slot-takeover, claim-released, and model-unavailable handling.
                let mut admission = match self
                    .admit(
                        &token,
                        account_id.as_deref(),
                        &proxy_name,
                        catalog.as_ref(),
                        &handle,
                        &instance_id,
                        None,
                    )
                    .await
                {
                    Ok(adm) => adm,
                    Err(err) => {
                        let msg = err.to_string();
                        attempt_legs.push(attempt_leg(
                            attempt_num,
                            &proxy_name,
                            egress_display.clone(),
                            502,
                            (now_ms() - attempt_start).max(1),
                            "session_transport",
                            &display_model,
                            &handle,
                            None,
                            None,
                            Some(msg.clone()),
                        ));
                        last_error = Some(msg);
                        if same_account_attempt < FREEBUFF_SAME_ACCOUNT_MAX_RETRIES {
                            same_account_attempt += 1;
                            let delay = self.retry_delay_override_ms.unwrap_or(1_000);
                            if delay > 0 {
                                tokio::time::sleep(Duration::from_millis(delay)).await;
                            }
                            continue;
                        }
                        break 'accounts;
                    }
                };

                if admission.status == 409 && admission.text.contains(ERR_CATALOG_STALE) {
                    self.catalog_cache.invalidate();
                    catalog = self
                        .load_catalog(&token, account_id.as_deref(), &proxy_name)
                        .await;
                    handle = catalog
                        .as_ref()
                        .and_then(|c| resolve_catalog_handle(c, &requested_upstream, now_ms()))
                        .unwrap_or(handle);
                    if let Ok(retried) = self
                        .admit(
                            &token,
                            account_id.as_deref(),
                            &proxy_name,
                            catalog.as_ref(),
                            &handle,
                            &instance_id,
                            None,
                        )
                        .await
                    {
                        admission = retried;
                    }
                }

                if SLOT_TAKEOVER_STATUSES.contains(&admission.status_name.as_str()) {
                    let holder = admission.current_instance_id.clone();
                    if !holder.is_empty() && holder != instance_id {
                        if let Ok(retried) = self
                            .admit(
                                &token,
                                account_id.as_deref(),
                                &proxy_name,
                                catalog.as_ref(),
                                &handle,
                                &instance_id,
                                Some(&holder),
                            )
                            .await
                        {
                            admission = retried;
                        }
                        // On slotLimit=1 accounts where takeover still returns 409,
                        // adopt the active holder instanceId directly to share the slot.
                        if !(200..300).contains(&admission.status)
                            && SLOT_TAKEOVER_STATUSES.contains(&admission.status_name.as_str())
                        {
                            let adopted = if !admission.current_instance_id.is_empty() {
                                admission.current_instance_id.clone()
                            } else {
                                holder.clone()
                            };
                            instance_id = adopted;
                            if let Ok(retried) = self
                                .admit(
                                    &token,
                                    account_id.as_deref(),
                                    &proxy_name,
                                    catalog.as_ref(),
                                    &handle,
                                    &instance_id,
                                    None,
                                )
                                .await
                            {
                                admission = retried;
                            }
                        }
                    }
                }

                if admission.status_name == "purchase_claim_released" {
                    self.account_slots.lock().unwrap().remove(&conn.id);
                    self.conversation_cache
                        .lock()
                        .unwrap()
                        .forget_instance(&conv_key);
                    conv_state = self.conversation_cache.lock().unwrap().get_or_create(&conv_key);
                    instance_id = conv_state.instance_id.clone();
                    if let Ok(retried) = self
                        .admit(
                            &token,
                            account_id.as_deref(),
                            &proxy_name,
                            catalog.as_ref(),
                            &handle,
                            &instance_id,
                            None,
                        )
                        .await
                    {
                        admission = retried;
                    }
                }

                let mut model_retries = 0usize;
                while admission.status_name == "model_unavailable"
                    && model_retries < FREEBUFF_MODEL_RETRY_MAX
                {
                    model_retries += 1;
                    self.catalog_cache.invalidate();
                    catalog = self
                        .load_catalog(&token, account_id.as_deref(), &proxy_name)
                        .await;
                    handle = catalog
                        .as_ref()
                        .and_then(|c| resolve_catalog_handle(c, &requested_upstream, now_ms()))
                        .unwrap_or(handle);
                    if let Ok(retried) = self
                        .admit(
                            &token,
                            account_id.as_deref(),
                            &proxy_name,
                            catalog.as_ref(),
                            &handle,
                            &instance_id,
                            None,
                        )
                        .await
                    {
                        admission = retried;
                    } else {
                        break;
                    }
                }

                if !(200..300).contains(&admission.status) {
                    let lat = (now_ms() - attempt_start).max(1);
                    let decision = resolve_freebuff_fallback_decision(
                        admission.status,
                        &admission.text,
                        admission.retry_after.as_deref(),
                        now_ms(),
                    );
                    let err_msg = describe_upstream_error(admission.status, &admission.text);
                    if matches!(decision, FreebuffFallbackDecision::PauseStrikeWarning { .. }) {
                        let paused_msg = format!(
                            "Auto-paused to protect account from suspension: {err_msg}"
                        );
                        let _ = self
                            .store
                            .connections()
                            .disable_banned_connection(&conn.id, &paused_msg, now_ms())
                            .await;
                        attempt_legs.push(attempt_leg(
                            attempt_num,
                            &proxy_name,
                            egress_display.clone(),
                            403,
                            lat,
                            "third_party_client_warning",
                            &display_model,
                            &handle,
                            Some("auto-paused (strike guard)".into()),
                            None,
                            Some(admission.text.clone()),
                        ));
                        *self.last_error.lock().unwrap() = Some(("freebuff".to_string(), now_ms()));
                        let _ = self
                            .store
                            .usage()
                            .insert_log(UsageLogInput {
                                request_id: req.request_id.clone(),
                                api_key_id: req.api_key_id.clone(),
                                provider_id: "freebuff".to_string(),
                                model: parsed.model_id.clone(),
                                proxy_name,
                                egress_ip: egress_display,
                                status_code: 403,
                                prompt_tokens: 0,
                                cached_tokens: 0,
                                completion_tokens: 0,
                                total_tokens: 0,
                                latency_ms: (now_ms() - now).max(1),
                                ttft_ms: None,
                                tokens_per_sec: None,
                                error_kind: Some("third_party_client_warning".into()),
                                error_detail: Some(paused_msg.clone()),
                                upstream_url: Some(chat_url),
                                attempt_count: attempt_legs.len() as i64,
                                attempt_trace: serde_json::to_string(&attempt_legs).ok(),
                                session_id: None,
                                wire_format: Some("openai".into()),
                            })
                            .await;
                        return Err(TesRouteError::Upstream {
                            status: 403,
                            message: paused_msg,
                        });
                    }
                    let (cooldown_label, action) = match decision {
                        FreebuffFallbackDecision::PauseStrikeWarning { .. } => unreachable!(),
                        FreebuffFallbackDecision::RotateQuotaExhausted { cooldown_ms, reason } => {
                            let _ = self
                                .store
                                .connections()
                                .record_cooldown(&conn.id, now_ms() + cooldown_ms, &err_msg, now_ms())
                                .await;
                            (Some(format!("{}s ({reason})", cooldown_ms / 1000)), "rotate")
                        }
                        FreebuffFallbackDecision::RotateAccountFailure {
                            disable_permanently,
                            cooldown_ms,
                            reason,
                        } => {
                            if disable_permanently {
                                let _ = self
                                    .store
                                    .connections()
                                    .disable_banned_connection(&conn.id, &err_msg, now_ms())
                                    .await;
                                (Some("disabled".to_string()), "rotate")
                            } else {
                                let _ = self
                                    .store
                                    .connections()
                                    .record_cooldown(
                                        &conn.id,
                                        now_ms() + cooldown_ms,
                                        &err_msg,
                                        now_ms(),
                                    )
                                    .await;
                                (Some(format!("{}s ({reason})", cooldown_ms / 1000)), "rotate")
                            }
                        }
                        FreebuffFallbackDecision::StaySameAccount {
                            retryable,
                            retry_delay_ms,
                            reason,
                        } => {
                            if retryable && same_account_attempt < FREEBUFF_SAME_ACCOUNT_MAX_RETRIES {
                                attempt_legs.push(attempt_leg(
                                    attempt_num,
                                    &proxy_name,
                                    egress_display.clone(),
                                    admission.status,
                                    lat,
                                    reason,
                                    &display_model,
                                    &handle,
                                    None,
                                    None,
                                    Some(admission.text.clone()),
                                ));
                                same_account_attempt += 1;
                                let delay = self.retry_delay_override_ms.unwrap_or(retry_delay_ms);
                                if delay > 0 {
                                    tokio::time::sleep(Duration::from_millis(delay)).await;
                                }
                                continue;
                            }
                            (None, "stop")
                        }
                    };
                    attempt_legs.push(attempt_leg(
                        attempt_num,
                        &proxy_name,
                        egress_display.clone(),
                        admission.status,
                        lat,
                        &format!("admission_http_{}", admission.status),
                        &display_model,
                        &handle,
                        cooldown_label,
                        None,
                        Some(admission.text.clone()),
                    ));
                    last_error = Some(err_msg);
                    if action == "rotate" {
                        continue 'accounts;
                    }
                    break 'accounts;
                }

                if !admission.instance_id.is_empty() {
                    instance_id = admission.instance_id.clone();
                }
                self.account_slots
                    .lock()
                    .unwrap()
                    .insert(conn.id.clone(), instance_id.clone());
                self.conversation_cache
                    .lock()
                    .unwrap()
                    .remember_instance(&conv_key, &instance_id);
                quota::record_session_success(
                    &self.store,
                    &conn,
                    &display_model,
                    &admission.parsed_json,
                )
                .await;

                // Use the granted catalog model handle if admission returned a different key.
                let chat_model = catalog
                    .as_ref()
                    .and_then(|c| handle_for_key(c, Some(&admission.model_key)))
                    .unwrap_or_else(|| handle.clone());
                let granted_row_desc = catalog
                    .as_ref()
                    .and_then(|c| row_for_handle(c, &chat_model))
                    .map(|row| format!("granted: {} ({})", row.key, row.display_name));
                let resolved_model_name = display_model.clone();

                // 2. Agent run: reuse the conversation's live run id (official client keeps one per session).
                let mut run_id = conv_state.last_run_id.clone();
                if run_id.is_empty() {
                    if let Some(started) = self
                        .start_agent_run(&token, account_id.as_deref(), &proxy_name)
                        .await
                    {
                        self.conversation_cache
                            .lock()
                            .unwrap()
                            .remember_run(&conv_key, &started);
                        run_id = started;
                    }
                }
                if run_id.is_empty() {
                    let msg = "Freebuff could not start an agent run (no runId returned); the request was not sent upstream".to_string();
                    attempt_legs.push(attempt_leg(
                        attempt_num,
                        &proxy_name,
                        egress_display.clone(),
                        502,
                        (now_ms() - attempt_start).max(1),
                        "agent_run_missing",
                        &resolved_model_name,
                        &chat_model,
                        None,
                        None,
                        Some(msg.clone()),
                    ));
                    last_error = Some(msg);
                    break 'accounts;
                }

                // 3. Build official free-mode chat payload.
                let mut chat_body = base_body.clone();
                if let Some(obj) = chat_body.as_object_mut() {
                    let raw_messages = obj
                        .get("messages")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    obj.insert("model".into(), Value::String(chat_model.clone()));
                    obj.insert("messages".into(), Value::Array(normalize_messages(&raw_messages, now_ms())));
                    obj.insert("stream".into(), Value::Bool(true));
                    if !obj.contains_key("tool_choice") {
                        obj.insert("tool_choice".into(), Value::String("auto".into()));
                    }
                    let mut provider_obj = obj
                        .get("provider")
                        .and_then(Value::as_object)
                        .cloned()
                        .unwrap_or_default();
                    provider_obj.insert("data_collection".into(), Value::String("deny".into()));
                    obj.insert("provider".into(), Value::Object(provider_obj));

                    if obj.get("stop").is_some_and(Value::is_null) {
                        obj.remove("stop");
                    }

                    let mut meta = obj
                        .get("codebuff_metadata")
                        .and_then(Value::as_object)
                        .cloned()
                        .unwrap_or_default();
                    meta.insert("freebuff_instance_id".into(), Value::String(instance_id.clone()));
                    meta.insert("freebuff_multi_session".into(), Value::String("1".into()));
                    meta.insert("surface".into(), Value::String("cli".into()));
                    meta.insert(
                        "freebuff_client_env".into(),
                        Value::String(FREEBUFF_ENV_FINGERPRINT.into()),
                    );
                    meta.insert(
                        "trace_session_id".into(),
                        Value::String(conv_state.trace_session_id.clone()),
                    );
                    meta.insert("run_id".into(), Value::String(run_id.clone()));
                    meta.insert("client_id".into(), Value::String(conv_state.client_id.clone()));
                    meta.insert("cost_mode".into(), Value::String("free".into()));
                    if let Some(ref eff) = effort
                        && !eff.trim().is_empty()
                        && !eff.eq_ignore_ascii_case("auto")
                    {
                        meta.insert("reasoning_effort".into(), Value::String(eff.clone()));
                    }
                    obj.insert("codebuff_metadata".into(), Value::Object(meta));
                }

                let body_bytes = serde_json::to_vec(&chat_body).unwrap_or_default();

                // 4. Chat completion headers matching OmniRoute PR #20655 + PR #23587.
                let mut chat_headers = vec![
                    ("Content-Type".to_string(), "application/json".to_string()),
                    ("Accept".to_string(), "application/json, text/event-stream".to_string()),
                    ("User-Agent".to_string(), FREEBUFF_CHAT_UA.to_string()),
                    (HEADER_CLIENT_VERSION.to_string(), freebuff_client_version()),
                    (HEADER_SSE_GZIP_RECOVERY.to_string(), "1".to_string()),
                ];
                if let Some(uid) = account_id.as_deref().filter(|s| !s.is_empty()) {
                    chat_headers.push((HEADER_ACTING_USER_ID.to_string(), uid.to_string()));
                }
                chat_headers.extend(catalog_headers(catalog.as_ref()));
                let fetch_id = catalog.as_ref().map(|c| c.fetch_id.as_str());
                chat_headers.extend(
                    self.sign_headers(
                        &token,
                        account_id.as_deref(),
                        &proxy_name,
                        "POST",
                        &chat_url,
                        &body_bytes,
                        fetch_id,
                    )
                    .await,
                );

                let relay_resp = self
                    .mihomo
                    .relay(RelayRequest {
                        target_url: chat_url.clone(),
                        proxy_name: proxy_name.clone(),
                        method: "POST".into(),
                        fingerprint: "opencode".into(),
                        timeout_ms: 120_000,
                        upstream_authorization: Some(format!("Bearer {token}")),
                        fresh_connection: false,
                        headers: chat_headers,
                        body: Bytes::from(body_bytes),
                    })
                    .await;

                let resp = match relay_resp {
                    Ok(r) => r,
                    Err(err) => {
                        let msg = err.to_string();
                        self.conversation_cache
                            .lock()
                            .unwrap()
                            .forget_run(&conv_key, &run_id);
                        self.spawn_finish_agent_run(
                            token.clone(),
                            run_id.clone(),
                            account_id.clone(),
                            proxy_name.clone(),
                        );
                        attempt_legs.push(attempt_leg(
                            attempt_num,
                            &proxy_name,
                            egress_display.clone(),
                            502,
                            (now_ms() - attempt_start).max(1),
                            "relay_transport",
                            &resolved_model_name,
                            &chat_model,
                            None,
                            Some(run_id),
                            Some(msg.clone()),
                        ));
                        last_error = Some(msg);
                        if same_account_attempt < FREEBUFF_SAME_ACCOUNT_MAX_RETRIES {
                            same_account_attempt += 1;
                            let delay = self.retry_delay_override_ms.unwrap_or(1_000);
                            if delay > 0 {
                                tokio::time::sleep(Duration::from_millis(delay)).await;
                            }
                            continue;
                        }
                        break 'accounts;
                    }
                };

                let status_code = resp.status().as_u16();
                if !resp.status().is_success() {
                    let retry_after = resp
                        .headers()
                        .get("retry-after")
                        .and_then(|v| v.to_str().ok())
                        .map(str::to_string);
                    let is_dial_failed = status_code == 502
                        && resp.headers().get("x-tesie-proxy-used").is_none()
                        && resp.headers().get("x-tesroute-proxy-used").is_none();
                    let err_text = resp.text().await.unwrap_or_default();
                    let lat = (now_ms() - attempt_start).max(1);

                    // 5. Poisoned run cleanup on failed turn.
                    self.conversation_cache
                        .lock()
                        .unwrap()
                        .forget_run(&conv_key, &run_id);
                    self.spawn_finish_agent_run(
                        token.clone(),
                        run_id.clone(),
                        account_id.clone(),
                        proxy_name.clone(),
                    );

                    let (_, status_name, _) = extract_error_fields(&err_text);
                    if status_code == 409 && err_text.contains(ERR_CATALOG_STALE) {
                        self.catalog_cache.invalidate();
                    }
                    if status_name == "purchase_claim_released" {
                        self.conversation_cache
                            .lock()
                            .unwrap()
                            .forget_instance(&conv_key);
                    }

                    let decision = resolve_freebuff_fallback_decision(
                        status_code,
                        &err_text,
                        retry_after.as_deref(),
                        now_ms(),
                    );
                    let err_msg = describe_upstream_error(status_code, &err_text);
                    if matches!(decision, FreebuffFallbackDecision::PauseStrikeWarning { .. }) {
                        let paused_msg = format!(
                            "Auto-paused to protect account from suspension: {err_msg}"
                        );
                        let _ = self
                            .store
                            .connections()
                            .disable_banned_connection(&conn.id, &paused_msg, now_ms())
                            .await;
                        attempt_legs.push(attempt_leg(
                            attempt_num,
                            &proxy_name,
                            egress_display.clone(),
                            403,
                            lat,
                            "third_party_client_warning",
                            &resolved_model_name,
                            &chat_model,
                            Some("auto-paused (strike guard)".into()),
                            Some(run_id.clone()),
                            Some(err_text),
                        ));
                        *self.last_error.lock().unwrap() = Some(("freebuff".to_string(), now_ms()));
                        let _ = self
                            .store
                            .usage()
                            .insert_log(UsageLogInput {
                                request_id: req.request_id.clone(),
                                api_key_id: req.api_key_id.clone(),
                                provider_id: "freebuff".to_string(),
                                model: parsed.model_id.clone(),
                                proxy_name,
                                egress_ip: egress_display,
                                status_code: 403,
                                prompt_tokens: 0,
                                cached_tokens: 0,
                                completion_tokens: 0,
                                total_tokens: 0,
                                latency_ms: (now_ms() - now).max(1),
                                ttft_ms: None,
                                tokens_per_sec: None,
                                error_kind: Some("third_party_client_warning".into()),
                                error_detail: Some(paused_msg.clone()),
                                upstream_url: Some(chat_url),
                                attempt_count: attempt_legs.len() as i64,
                                attempt_trace: serde_json::to_string(&attempt_legs).ok(),
                                session_id: Some(run_id),
                                wire_format: Some("openai".into()),
                            })
                            .await;
                        return Err(TesRouteError::Upstream {
                            status: 403,
                            message: paused_msg,
                        });
                    }
                    let phase = if is_dial_failed {
                        format!("upstream_dial_{}", extract_dial_phase(&err_text))
                    } else {
                        format!("upstream_http_{status_code}")
                    };

                    let (cooldown_label, action) = match decision {
                        FreebuffFallbackDecision::PauseStrikeWarning { .. } => unreachable!(),
                        FreebuffFallbackDecision::RotateQuotaExhausted { cooldown_ms, reason } => {
                            let _ = self
                                .store
                                .connections()
                                .record_cooldown(
                                    &conn.id,
                                    now_ms() + cooldown_ms,
                                    &err_msg,
                                    now_ms(),
                                )
                                .await;
                            (Some(format!("{}s ({reason})", cooldown_ms / 1000)), "rotate")
                        }
                        FreebuffFallbackDecision::RotateAccountFailure {
                            disable_permanently,
                            cooldown_ms,
                            reason,
                        } => {
                            if disable_permanently {
                                let _ = self
                                    .store
                                    .connections()
                                    .disable_banned_connection(&conn.id, &err_msg, now_ms())
                                    .await;
                                (Some("disabled".to_string()), "rotate")
                            } else {
                                let _ = self
                                    .store
                                    .connections()
                                    .record_cooldown(
                                        &conn.id,
                                        now_ms() + cooldown_ms,
                                        &err_msg,
                                        now_ms(),
                                    )
                                    .await;
                                (Some(format!("{}s ({reason})", cooldown_ms / 1000)), "rotate")
                            }
                        }
                        FreebuffFallbackDecision::StaySameAccount {
                            retryable,
                            retry_delay_ms,
                            ..
                        } => {
                            if retryable && same_account_attempt < FREEBUFF_SAME_ACCOUNT_MAX_RETRIES {
                                attempt_legs.push(attempt_leg(
                                    attempt_num,
                                    &proxy_name,
                                    egress_display.clone(),
                                    status_code,
                                    lat,
                                    &phase,
                                    &resolved_model_name,
                                    &chat_model,
                                    None,
                                    Some(run_id),
                                    Some(err_text),
                                ));
                                same_account_attempt += 1;
                                let delay = self.retry_delay_override_ms.unwrap_or(retry_delay_ms);
                                if delay > 0 {
                                    tokio::time::sleep(Duration::from_millis(delay)).await;
                                }
                                continue;
                            }
                            (None, "stop")
                        }
                    };

                    attempt_legs.push(attempt_leg(
                        attempt_num,
                        &proxy_name,
                        egress_display.clone(),
                        status_code,
                        lat,
                        &phase,
                        &resolved_model_name,
                        &chat_model,
                        cooldown_label,
                        Some(run_id),
                        Some(err_text),
                    ));
                    last_error = Some(err_msg);
                    if action == "rotate" {
                        continue 'accounts;
                    }
                    break 'accounts;
                }

                // Success: keep run_id alive for subsequent turns in this conversation.
                match pre_commit_sse_response(resp).await {
                    SsePreCommit::Ok { stream } => {
                        let _ = self.store.connections().clear_error(&conn.id, now_ms()).await;
                        *self.last_signal.lock().unwrap() =
                            Some(("freebuff".to_string(), now_ms()));
                        return Ok(self.wrap_success_stream(
                            stream,
                            req,
                            resolved_model_name,
                            chat_model,
                            granted_row_desc,
                            proxy_name,
                            egress_display,
                            run_id,
                            attempt_legs,
                            attempt_start,
                        ));
                    }
                    SsePreCommit::UpstreamError { raw_detail, .. } => {
                        self.conversation_cache
                            .lock()
                            .unwrap()
                            .forget_run(&conv_key, &run_id);
                        self.spawn_finish_agent_run(
                            token.clone(),
                            run_id.clone(),
                            account_id.clone(),
                            proxy_name.clone(),
                        );
                        attempt_legs.push(attempt_leg(
                            attempt_num,
                            &proxy_name,
                            egress_display.clone(),
                            502,
                            (now_ms() - attempt_start).max(1),
                            "sse_upstream_error",
                            &resolved_model_name,
                            &chat_model,
                            None,
                            Some(run_id),
                            Some(raw_detail.clone()),
                        ));
                        last_error = Some(raw_detail);
                        if same_account_attempt < FREEBUFF_SAME_ACCOUNT_MAX_RETRIES {
                            same_account_attempt += 1;
                            let delay = self.retry_delay_override_ms.unwrap_or(1_000);
                            if delay > 0 {
                                tokio::time::sleep(Duration::from_millis(delay)).await;
                            }
                            continue;
                        }
                        break 'accounts;
                    }
                    SsePreCommit::TransportError(msg) => {
                        self.conversation_cache
                            .lock()
                            .unwrap()
                            .forget_run(&conv_key, &run_id);
                        self.spawn_finish_agent_run(
                            token.clone(),
                            run_id.clone(),
                            account_id.clone(),
                            proxy_name.clone(),
                        );
                        attempt_legs.push(attempt_leg(
                            attempt_num,
                            &proxy_name,
                            egress_display.clone(),
                            502,
                            (now_ms() - attempt_start).max(1),
                            "sse_stream_transport",
                            &resolved_model_name,
                            &chat_model,
                            None,
                            Some(run_id),
                            Some(msg.clone()),
                        ));
                        last_error = Some(msg);
                        if same_account_attempt < FREEBUFF_SAME_ACCOUNT_MAX_RETRIES {
                            same_account_attempt += 1;
                            let delay = self.retry_delay_override_ms.unwrap_or(1_000);
                            if delay > 0 {
                                tokio::time::sleep(Duration::from_millis(delay)).await;
                            }
                            continue;
                        }
                        break 'accounts;
                    }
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
                upstream_url: Some(chat_url),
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

    #[allow(clippy::too_many_arguments)]
    fn wrap_success_stream<S>(
        &self,
        upstream: S,
        req: ProviderRequest,
        model_id: String,
        wire_model: String,
        granted_detail: Option<String>,
        proxy_name: String,
        egress_ip: Option<String>,
        run_id: String,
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
        let upstream_url = format!("{}/chat/completions", self.api_base);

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
            pending: VecDeque<Bytes>,
            finished: bool,
            committed: bool,
            store: Store,
            provider_id: String,
            model_id: String,
            wire_model: String,
            granted_detail: Option<String>,
            proxy_name: String,
            egress_ip: Option<String>,
            request_id: String,
            api_key_id: Option<String>,
            run_id: String,
            upstream_url: String,
            prior_legs: Vec<AttemptLeg>,
            attempt_start: i64,
            first_token_at: Option<i64>,
            _guard: FreebuffStreamGuard,
            last_signal: Arc<Mutex<Option<(String, i64)>>>,
        }

        let initial = FreebuffStreamState {
            upstream,
            translator,
            pending: VecDeque::new(),
            finished: false,
            committed: false,
            store,
            provider_id: provider_id.clone(),
            model_id: model_id.clone(),
            wire_model,
            granted_detail,
            proxy_name: proxy_name.clone(),
            egress_ip: egress_ip.clone(),
            request_id: req.request_id.clone(),
            api_key_id: req.api_key_id.clone(),
            run_id,
            upstream_url,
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
                            wire_model: Some(st.wire_model.clone()),
                            reasoning_level: None,
                            cooldown_applied: None,
                            session_id: (!st.run_id.is_empty()).then(|| st.run_id.clone()),
                            detail: st.granted_detail.clone(),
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
                                upstream_url: Some(st.upstream_url.clone()),
                                attempt_count: legs.len() as i64,
                                attempt_trace: serde_json::to_string(&legs).ok(),
                                session_id: (!st.run_id.is_empty()).then(|| st.run_id.clone()),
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
