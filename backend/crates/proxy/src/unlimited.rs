use std::collections::{BTreeMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use futures::StreamExt;
use rand::RngCore;
use serde_json::{Value, json};
use url::Url;
use x25519_dalek::{PublicKey, StaticSecret};

pub const CLOUDFLARE_IPV6_BASE32: [&str; 14] = [
    "2400:cb00",
    "2606:4700",
    "2803:f800",
    "2405:b500",
    "2405:8100",
    "2a06:98c0",
    "2a06:98c1",
    "2a06:98c2",
    "2a06:98c3",
    "2a06:98c4",
    "2a06:98c5",
    "2a06:98c6",
    "2a06:98c7",
    "2c0f:f248",
];
pub const PREFIXES_PER_BASE32: usize = 512;
pub const DEFAULT_CANONICAL_EDGE: &str = "2606:4700:10::ac42:ad95";
pub const DOH_URL: &str = "https://1.1.1.1/dns-query?name=opencode.ai&type=AAAA";
pub const WARP_REG_URL: &str = "https://api.cloudflareclient.com/v0a5641/reg";
pub const WARP_CLIENT_VERSION: &str = "a-6.38.9-5641";
pub const WARP_USER_AGENT: &str = "1.1.1.1/6.38.9-5641 (Android 16.0.0)";
pub const COOLDOWN_SECONDS: u64 = 75;
pub const MAX_HOP_TRIES: usize = 12;
pub const BLACKLIST_MAX: usize = 8192;

#[derive(Debug, Clone)]
pub struct LaneIdentity {
    pub session: String,
    pub project: String,
    pub machine_id: String,
    pub edge: String,
    pub prefix64: String,
}

#[derive(Debug, Clone)]
pub struct HopGuardSnapshot {
    pub blacklist: Vec<String>,
    pub hops: usize,
    pub last_hop_sec: u64,
    pub current_edge: String,
    pub current_prefix64: String,
    pub current_session: String,
    pub pool: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct WarpEndpoint {
    pub name: String,
    pub private_key: String,
    pub public_key: String,
    pub endpoint_host: String,
    pub endpoint_port: u16,
    pub endpoint_public_key: String,
    pub ipv6: String,
    pub client_id: String,
    pub access_token: String,
    pub dialer_proxy: Option<String>,
}

impl WarpEndpoint {
    pub fn mihomo_outbound(&self) -> Value {
        let mut obj = serde_json::Map::new();
        obj.insert("name".into(), json!(self.name));
        obj.insert("type".into(), json!("wireguard"));
        obj.insert("server".into(), json!(self.endpoint_host));
        obj.insert("port".into(), json!(self.endpoint_port));
        obj.insert("ipv6".into(), json!(self.ipv6));
        obj.insert("private-key".into(), json!(self.private_key));
        obj.insert("public-key".into(), json!(self.endpoint_public_key));
        obj.insert("udp".into(), json!(true));
        obj.insert("mtu".into(), json!(1280));
        obj.insert("persistent-keepalive".into(), json!(15));
        // WARP should egress over its own IPv6 /64: the tunnel only carries the
        // IPv6 local address (mihomo emits `allowed_ip=::/0`), so the INNER
        // target must resolve to AAAA.
        //
        // `ipv6-prefer` (not `ipv6`): mihomo maps `ipv6` to an IPv6-only dialer
        // (`network=6`), which also governs the OUTER WireGuard UDP transport to
        // Cloudflare's edge — so it fails with `dns resolve failed: ip version
        // error` on IPv4-only hosts. `ipv6-prefer` keeps the AAAA preference for
        // the target while still allowing the edge connection over IPv4.
        obj.insert("ip-version".into(), json!("ipv6-prefer"));
        if let Some(relay) = self.dialer_proxy.as_deref() {
            obj.insert("dialer-proxy".into(), json!(relay));
        }
        Value::Object(obj)
    }
}

pub fn expand_ipv6_hextets(ipv6: &str) -> Vec<String> {
    if !ipv6.contains("::") {
        return ipv6.split(':').map(str::to_string).collect();
    }
    let (left_raw, right_raw) = ipv6.split_once("::").unwrap_or((ipv6, ""));
    let left: Vec<&str> = if left_raw.is_empty() {
        Vec::new()
    } else {
        left_raw.split(':').collect()
    };
    let right: Vec<&str> = if right_raw.is_empty() {
        Vec::new()
    } else {
        right_raw.split(':').collect()
    };
    let missing = 8usize.saturating_sub(left.len() + right.len());
    let mut out: Vec<String> = Vec::with_capacity(8);
    out.extend(left.into_iter().map(str::to_string));
    for _ in 0..missing {
        out.push("0".to_string());
    }
    out.extend(right.into_iter().map(str::to_string));
    out
}

pub fn is_valid_ipv6_literal(value: &str) -> bool {
    let trimmed = value.trim();
    if !trimmed.contains(':')
        || !trimmed.bytes().all(|b| b.is_ascii_hexdigit() || b == b':')
        || trimmed.matches("::").count() > 1
    {
        return false;
    }
    expand_ipv6_hextets(trimmed).len() == 8
}

pub fn is_global_unicast_ipv6(value: &str) -> bool {
    let trimmed = value.trim();
    if !is_valid_ipv6_literal(trimmed) {
        return false;
    }
    let first = expand_ipv6_hextets(trimmed)
        .first()
        .and_then(|h| u16::from_str_radix(h, 16).ok())
        .unwrap_or(0);
    (first & 0xe000) == 0x2000
}

pub fn normalize_prefix64(ipv6: &str) -> String {
    let trimmed = ipv6.trim().to_ascii_lowercase();
    if !is_valid_ipv6_literal(&trimmed) {
        return trimmed;
    }
    expand_ipv6_hextets(&trimmed)
        .iter()
        .take(4)
        .map(|h| format!("{:x}", u16::from_str_radix(h, 16).unwrap_or(0)))
        .collect::<Vec<_>>()
        .join(":")
}

pub fn generate_cloudflare_edge_pool() -> Vec<String> {
    let mut edges = vec![DEFAULT_CANONICAL_EDGE.to_string()];
    for base in CLOUDFLARE_IPV6_BASE32 {
        for i in 0..PREFIXES_PER_BASE32 {
            let hextet3 = format!("{:x}", i >> 8);
            let hextet4 = format!("{:x}", i & 0xff);
            edges.push(format!("{base}:{hextet3}:{hextet4}::1"));
        }
    }
    dedupe_edge_pool(&edges)
}

fn dedupe_edge_pool(edges: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(edges.len());
    for raw in edges {
        let edge = raw.trim();
        if !is_global_unicast_ipv6(edge) {
            continue;
        }
        let prefix = normalize_prefix64(edge);
        if seen.insert(prefix) {
            out.push(edge.to_string());
        }
    }
    out
}

pub fn merge_edge_pools(primary: &[String], fallback: &[String]) -> Vec<String> {
    let mut combined = Vec::with_capacity(primary.len() + fallback.len());
    combined.extend_from_slice(primary);
    combined.extend_from_slice(fallback);
    dedupe_edge_pool(&combined)
}

pub async fn resolve_doh_aaaa(client: &reqwest::Client, timeout_ms: u64) -> Vec<String> {
    let fallback = generate_cloudflare_edge_pool();
    let resp = match tokio::time::timeout(
        std::time::Duration::from_millis(timeout_ms),
        client
            .get(DOH_URL)
            .header("Accept", "application/dns-json")
            .send(),
    )
    .await
    {
        Ok(Ok(r)) if r.status().is_success() => r,
        _ => return fallback,
    };
    let Ok(payload) = resp.json::<Value>().await else {
        return fallback;
    };
    let mut answers = Vec::new();
    if let Some(arr) = payload.get("Answer").and_then(Value::as_array) {
        for entry in arr {
            if let Some(data) = entry.get("data").and_then(Value::as_str)
                && is_global_unicast_ipv6(data)
            {
                answers.push(data.trim().to_ascii_lowercase());
            }
        }
    }
    if answers.is_empty() {
        return fallback;
    }
    answers.sort();
    merge_edge_pools(&answers, &fallback)
}

pub fn is_quota_wall(status: u16, body: &str) -> bool {
    if status == 429 || status == 402 || status == 529 {
        return true;
    }
    let lower = body.to_ascii_lowercase();
    [
        "quotaexceeded",
        "free usage limit reached",
        "freeusagelimiterror",
        "gousagelimiterror",
        "freetiererror",
        "rate_limit_exceeded",
        "rate_limit_error",
        "rate limit exceeded",
        "creditlimitexceeded",
        "quota exceeded",
        "account budget exceeded",
        "you've used today's free messages",
        "you’ve used today's free messages",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

fn random_hex(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    rand::thread_rng().fill_bytes(&mut buf);
    hex::encode(buf)
}

pub fn create_lane_identity(scope: &str, edge: &str) -> LaneIdentity {
    let _seed = format!("{scope}\0{}", random_hex(16));
    LaneIdentity {
        session: format!("ses_{}", &random_hex(16)[..12]),
        project: random_hex(20),
        machine_id: random_hex(16),
        edge: edge.to_string(),
        prefix64: normalize_prefix64(edge),
    }
}

#[derive(Debug)]
pub struct HopGuard {
    blacklist: VecDeque<String>,
    blacklist_set: HashSet<String>,
    hops: usize,
    last_hop_sec: u64,
    pool: Vec<String>,
    active: LaneIdentity,
    scope: String,
}

impl HopGuard {
    pub fn new(pool: Vec<String>, scope: &str) -> Self {
        let pool = if pool.is_empty() {
            generate_cloudflare_edge_pool()
        } else {
            merge_edge_pools(&pool, &generate_cloudflare_edge_pool())
        };
        let edge = pool
            .first()
            .cloned()
            .unwrap_or_else(|| DEFAULT_CANONICAL_EDGE.to_string());
        let active = create_lane_identity(scope, &edge);
        Self {
            blacklist: VecDeque::new(),
            blacklist_set: HashSet::new(),
            hops: 0,
            last_hop_sec: 0,
            pool,
            active,
            scope: scope.to_string(),
        }
    }

    pub fn set_pool(&mut self, pool: Vec<String>) {
        if !pool.is_empty() {
            self.pool = merge_edge_pools(&pool, &generate_cloudflare_edge_pool());
        }
    }

    pub fn current(&self) -> &LaneIdentity {
        &self.active
    }

    pub fn is_burnt(&self, edge: &str) -> bool {
        self.blacklist_set.contains(&normalize_prefix64(edge))
    }

    pub fn blacklist_add(&mut self, edge: &str) {
        let prefix = normalize_prefix64(edge);
        if prefix.is_empty() || self.blacklist_set.contains(&prefix) {
            return;
        }
        self.blacklist_set.insert(prefix.clone());
        self.blacklist.push_back(prefix);
        while self.blacklist.len() > BLACKLIST_MAX {
            if let Some(oldest) = self.blacklist.pop_front() {
                self.blacklist_set.remove(&oldest);
            }
        }
    }

    pub fn hop(&mut self, burn_current: bool, now_sec: u64) -> &LaneIdentity {
        if burn_current {
            let edge = self.active.edge.clone();
            self.blacklist_add(&edge);
        }
        let mut chosen = None;
        for tries in 0..self.pool.len() {
            let candidate = &self.pool[(self.hops + tries) % self.pool.len()];
            if !self.is_burnt(candidate) {
                chosen = Some(candidate.clone());
                break;
            }
        }
        if chosen.is_none() {
            if let Some(oldest) = self.blacklist.pop_front() {
                self.blacklist_set.remove(&oldest);
                chosen = self
                    .pool
                    .iter()
                    .find(|edge| normalize_prefix64(edge) == oldest)
                    .cloned();
            }
            if chosen.is_none() {
                chosen = self.pool.first().cloned();
            }
        }
        self.hops += 1;
        self.last_hop_sec = now_sec;
        self.active = create_lane_identity(
            &self.scope,
            &chosen.unwrap_or_else(|| DEFAULT_CANONICAL_EDGE.to_string()),
        );
        &self.active
    }

    pub async fn execute_with_guard<T, F, Fut>(&mut self, mut attempt: F) -> (usize, T)
    where
        F: FnMut(LaneIdentity, usize) -> Fut,
        Fut: std::future::Future<Output = (u16, String, T)>,
    {
        let mut tries = 0usize;
        loop {
            let lane = self.active.clone();
            let (status, body, value) = attempt(lane, tries + 1).await;
            if !is_quota_wall(status, &body) || tries >= MAX_HOP_TRIES {
                return (tries + 1, value);
            }
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            self.hop(true, now);
            tries += 1;
        }
    }

    pub fn snapshot(&self) -> HopGuardSnapshot {
        HopGuardSnapshot {
            blacklist: self.blacklist.iter().cloned().collect(),
            hops: self.hops,
            last_hop_sec: self.last_hop_sec,
            current_edge: self.active.edge.clone(),
            current_prefix64: self.active.prefix64.clone(),
            current_session: self.active.session.clone(),
            pool: self.pool.clone(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct WarpPoolConfig {
    pub enabled: bool,
    pub pool_size: usize,
    pub stack_ipv6: bool,
    pub socks_udp_relay: Option<String>,
}

impl Default for WarpPoolConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            pool_size: 4,
            stack_ipv6: true,
            socks_udp_relay: None,
        }
    }
}

fn build_warp_client(proxy_url: Option<&str>) -> reqwest::Client {
    // Public proxies are slow to connect: give the TCP/proxy handshake its own
    // short budget so a dead proxy fails fast and the endpoint can try the next.
    let mut builder = reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(6))
        .timeout(std::time::Duration::from_secs(12));
    if let Some(url) = proxy_url
        && let Ok(proxy) = reqwest::Proxy::all(url)
    {
        builder = builder.proxy(proxy);
    }
    builder.build().unwrap_or_default()
}

/// Redacts credentials from a proxy URL so registration logs never leak them.
fn proxy_label(proxy_url: Option<&str>) -> String {
    match proxy_url {
        None => "direct".to_string(),
        Some(raw) => match Url::parse(raw) {
            Ok(parsed) => {
                let host = parsed.host_str().unwrap_or("?").to_string();
                match parsed.port() {
                    Some(port) => format!("{}://{host}:{port}", parsed.scheme()),
                    None => format!("{}://{host}", parsed.scheme()),
                }
            }
            Err(_) => "proxy".to_string(),
        },
    }
}

#[derive(Debug, Clone)]
pub enum WarpRegisterError {
    Transport(String),
    Timeout,
    Http { status: u16, body: String },
    Parse(String),
}

impl WarpRegisterError {
    /// A different egress proxy can fix transport failures, timeouts, and
    /// throttling/5xx replies. Bad request shape or an unparseable response
    /// will fail identically through every exit, so stop immediately.
    fn retry_with_next_proxy(&self) -> bool {
        match self {
            WarpRegisterError::Transport(_) | WarpRegisterError::Timeout => true,
            WarpRegisterError::Http { status, body } => {
                *status == 429
                    || *status == 402
                    || *status == 529
                    || *status >= 500
                    || body.contains("1015")
            }
            WarpRegisterError::Parse(_) => false,
        }
    }

    fn category(&self) -> String {
        match self {
            WarpRegisterError::Timeout => "timeout".to_string(),
            WarpRegisterError::Transport(msg) => msg.chars().take(120).collect(),
            WarpRegisterError::Http { status, .. } => format!("http_{status}"),
            WarpRegisterError::Parse(msg) => {
                format!("parse: {}", msg.chars().take(90).collect::<String>())
            }
        }
    }
}

impl std::fmt::Display for WarpRegisterError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WarpRegisterError::Transport(msg) => write!(f, "{msg}"),
            WarpRegisterError::Timeout => write!(f, "WARP registration timed out"),
            WarpRegisterError::Http { status, body } => {
                write!(f, "WARP registration returned {status}: {body}")
            }
            WarpRegisterError::Parse(msg) => write!(f, "WARP registration parse failed: {msg}"),
        }
    }
}

/// reqwest's `Display` stops at "error sending request for url (...)"; the actual
/// reason (connect timeout, refused, TLS, SOCKS failure) lives in the source chain.
fn describe_warp_transport_error(err: &reqwest::Error) -> String {
    let kind = if err.is_timeout() {
        "timeout"
    } else if err.is_connect() {
        "connect"
    } else if err.is_body() || err.is_decode() {
        "body"
    } else {
        "request"
    };
    let mut chain = Vec::new();
    let mut source: Option<&(dyn std::error::Error + 'static)> = std::error::Error::source(err);
    while let Some(cause) = source {
        let text = cause.to_string();
        if !text.is_empty() && !chain.iter().any(|existing| existing == &text) {
            chain.push(text);
        }
        source = cause.source();
    }
    if chain.is_empty() {
        format!("WARP registration {kind} error: {err}")
    } else {
        format!("WARP registration {kind} error: {}", chain.join(": "))
    }
}

fn collect_registration_proxies(proxies: &[tesie_core::ProxyNode]) -> Vec<String> {
    let mut out = Vec::new();
    if let Ok(raw) = std::env::var("TESIE_WARP_REGISTER_PROXY") {
        for part in raw.split(',') {
            let trimmed = part.trim();
            if !trimmed.is_empty() {
                out.push(trimmed.to_string());
            }
        }
    }
    for p in proxies {
        if p.is_direct || !p.enabled || p.proxy_type.eq_ignore_ascii_case("wireguard") {
            continue;
        }
        if p.name.starts_with("WARP_IPV6_") {
            continue;
        }
        if let Some(url) = p.proxy_url.as_deref() {
            let lower = url.to_ascii_lowercase();
            if (lower.starts_with("http://")
                || lower.starts_with("https://")
                || lower.starts_with("socks5://")
                || lower.starts_with("socks5h://"))
                && !out.iter().any(|existing| existing == url)
            {
                out.push(url.to_string());
            }
        }
    }
    out
}

fn random_x25519_keypair() -> (StaticSecret, String, String) {
    let mut seed = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut seed);
    seed[0] &= 248;
    seed[31] &= 127;
    seed[31] |= 64;
    let secret = StaticSecret::from(seed);
    let public = PublicKey::from(&secret);
    let private_b64 = STANDARD.encode(secret.to_bytes());
    let public_b64 = STANDARD.encode(public.as_bytes());
    (secret, private_b64, public_b64)
}

/// Registers one anonymous Cloudflare WARP endpoint and returns a mihomo wireguard
/// outbound plus its /64 egress prefix. Credentials are never logged.
pub async fn register_warp_endpoint(
    client: &reqwest::Client,
    name: String,
    timeout_ms: u64,
) -> Result<WarpEndpoint, WarpRegisterError> {
    let (_, private_key, public_key) = random_x25519_keypair();
    let tos = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let payload = json!({
        "fcm_token": "",
        "install_id": "",
        "key": public_key,
        "locale": "en_US",
        "model": "PC",
        "tos": tos,
        "serial_number": "",
        "os_version": "16.0.0",
        "key_type": "curve25519",
        "tunnel_type": "wireguard",
    });
    let resp = tokio::time::timeout(
        std::time::Duration::from_millis(timeout_ms),
        client
            .post(WARP_REG_URL)
            .header("Content-Type", "application/json; charset=UTF-8")
            .header("User-Agent", WARP_USER_AGENT)
            .header("CF-Client-Version", WARP_CLIENT_VERSION)
            .header("Connection", "Keep-Alive")
            .json(&payload)
            .send(),
    )
    .await
    .map_err(|_| WarpRegisterError::Timeout)?
    .map_err(|e| WarpRegisterError::Transport(describe_warp_transport_error(&e)))?;
    if !resp.status().is_success() {
        let status = resp.status().as_u16();
        let body = resp.text().await.unwrap_or_default();
        let snippet: String = body.chars().take(240).collect();
        return Err(WarpRegisterError::Http {
            status,
            body: snippet,
        });
    }
    let body: Value = resp
        .json()
        .await
        .map_err(|e| WarpRegisterError::Parse(e.to_string()))?;
    parse_warp_registration(&body, name, private_key, public_key)
        .map_err(WarpRegisterError::Parse)
}

fn parse_warp_registration(
    body: &Value,
    name: String,
    private_key: String,
    public_key: String,
) -> Result<WarpEndpoint, String> {
    let peer = body
        .pointer("/config/peers/0")
        .ok_or("WARP response missing peer")?;
    // Prefer numeric edge addresses over the hostname: the outer WireGuard UDP
    // transport then needs no DNS lookup inside the container.
    let raw_endpoint = peer
        .pointer("/endpoint/v4")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            peer.pointer("/endpoint/v6")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
        })
        .or_else(|| {
            peer.pointer("/endpoint/host")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
        })
        .ok_or("WARP response missing endpoint host")?;
    let (endpoint_host, host_port) = if let Some(rest) = raw_endpoint.strip_prefix('[')
        && let Some((h, tail)) = rest.split_once(']')
    {
        let port = tail
            .strip_prefix(':')
            .and_then(|p| p.parse::<u16>().ok())
            .filter(|&port| port > 0);
        (h.to_string(), port)
    } else if let Some((h, p)) = raw_endpoint.rsplit_once(':')
        && !h.contains(':')
    {
        let port = p.parse::<u16>().ok().filter(|&port| port > 0);
        (h.to_string(), port)
    } else {
        (raw_endpoint.trim_matches(['[', ']']).to_string(), None)
    };
    let endpoint_port = peer
        .pointer("/endpoint/ports/0")
        .and_then(Value::as_u64)
        .and_then(|p| u16::try_from(p).ok())
        .filter(|&port| port > 0)
        .or(host_port)
        .unwrap_or(2408);
    let endpoint_public_key = peer
        .pointer("/public_key")
        .or_else(|| peer.pointer("/endpoint/public_key"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or("WARP response missing endpoint public key")?
        .to_string();
    let ipv6 = body
        .pointer("/config/interface/addresses/v6")
        .and_then(Value::as_str)
        .ok_or("WARP response missing IPv6 address")?
        .split('/')
        .next()
        .unwrap_or("")
        .to_string();
    if !is_valid_ipv6_literal(&ipv6) {
        return Err("WARP returned an invalid IPv6 address".into());
    }
    let client_id = body
        .pointer("/config/client_id")
        .or_else(|| body.get("id"))
        .or_else(|| body.get("client_id"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let access_token = body
        .get("token")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    Ok(WarpEndpoint {
        name,
        private_key,
        public_key,
        endpoint_host,
        endpoint_port,
        endpoint_public_key,
        ipv6,
        client_id,
        access_token,
        dialer_proxy: None,
    })
}

fn parse_socks_udp_relay(raw: &str) -> Option<(String, u16)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (host, port) = if let Some((h, p)) = trimmed.rsplit_once(':') {
        (
            h.trim_matches(['[', ']']),
            p.parse::<u16>().ok().unwrap_or(1080),
        )
    } else {
        (trimmed, 1080)
    };
    if host.is_empty() {
        return None;
    }
    Some((host.to_string(), port))
}

pub async fn ensure_warp_pool(
    client: &reqwest::Client,
    cfg: &WarpPoolConfig,
    timeout_ms: u64,
) -> Vec<Value> {
    if !cfg.enabled || cfg.pool_size == 0 {
        return Vec::new();
    }
    let relay = cfg
        .socks_udp_relay
        .as_deref()
        .and_then(parse_socks_udp_relay);
    let mut out = Vec::with_capacity(cfg.pool_size + usize::from(relay.is_some()));
    let relay_name = relay.as_ref().map(|_| "WARP_UDP_RELAY".to_string());
    if let (Some((host, port)), Some(name)) = (&relay, &relay_name) {
        out.push(json!({
            "name": name,
            "type": "socks5",
            "server": host,
            "port": port,
            "udp": true,
        }));
    }
    for i in 0..cfg.pool_size {
        let name = format!("WARP_IPV6_{}", i + 1);
        match register_warp_endpoint(client, name.clone(), timeout_ms).await {
            Ok(mut endpoint) => {
                endpoint.dialer_proxy = relay_name.clone();
                out.push(endpoint.mihomo_outbound());
            }
            Err(err) => {
                tracing::warn!(name = %name, error = %err, "WARP endpoint registration failed");
            }
        }
    }
    out
}

static WARP_OUTBOUNDS: std::sync::OnceLock<Mutex<Vec<Value>>> = std::sync::OnceLock::new();

fn warp_node_index(name: &str) -> Option<usize> {
    name.strip_prefix("WARP_IPV6_")
        .and_then(|suffix| suffix.parse::<usize>().ok())
        .filter(|idx| *idx > 0)
}

pub fn cached_warp_outbounds() -> Vec<Value> {
    WARP_OUTBOUNDS
        .get_or_init(|| Mutex::new(Vec::new()))
        .lock()
        .map(|g| g.clone())
        .unwrap_or_default()
}

pub fn set_cached_warp_outbounds(outbounds: Vec<Value>) {
    if let Ok(mut g) = WARP_OUTBOUNDS.get_or_init(|| Mutex::new(Vec::new())).lock() {
        *g = outbounds;
    }
}

/// Repairs outbounds persisted by earlier builds (IPv4 DNS preference and a
/// hostname edge endpoint) so already-registered WARP nodes keep working
/// without a full re-registration.
async fn repair_stored_warp_outbound(obj: &mut serde_json::Map<String, Value>) -> bool {
    let mut dirty = false;
    // Migrate the IPv6-only dialer written by earlier builds: it broke every
    // node on IPv4-only hosts (`ip version error` while resolving/dialling the
    // WARP edge), because `ip-version` also drives the outer WireGuard
    // transport. `ipv6-prefer` keeps the inner AAAA preference.
    if obj.get("ip-version").and_then(Value::as_str) != Some("ipv6-prefer") {
        obj.insert("ip-version".into(), json!("ipv6-prefer"));
        dirty = true;
    }
    let server = obj
        .get("server")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if !server.is_empty() && server.parse::<std::net::IpAddr>().is_err() {
        // A hostname edge forces a DNS lookup on the connect path; collapse it
        // to a literal at sync time. Prefer IPv4 (works for both IPv4-only and
        // dual-stack hosts), fall back to IPv6 when only AAAA exists.
        let resolved = tokio::net::lookup_host((server.as_str(), 2408))
            .await
            .ok()
            .and_then(|addrs| {
                let mut v6 = None;
                for addr in addrs {
                    match addr.ip() {
                        std::net::IpAddr::V4(ip) => return Some(ip.to_string()),
                        std::net::IpAddr::V6(ip) if v6.is_none() => v6 = Some(ip.to_string()),
                        std::net::IpAddr::V6(_) => {}
                    }
                }
                v6
            });
        if let Some(ip) = resolved {
            obj.insert("server".into(), json!(ip));
            dirty = true;
        }
    }
    dirty
}

/// Applies the configured anonymous WARP IPv6 pool to the proxy store.
///
/// Source of truth is the persisted `GatewaySettings` (`warp_enabled`,
/// `warp_pool_size`, `warp_socks_udp_relay`); when a key was never saved, the
/// `TESIE_WARP_ENABLED` / `TESIE_WARP_POOL_SIZE` / `TESIE_WARP_SOCKS_UDP_RELAY`
/// environment variables provide the initial default.
pub async fn sync_warp_pool(store: &tesie_store::Store) {
    let raw_enabled = store
        .settings()
        .get_raw("warp_enabled")
        .await
        .ok()
        .flatten();
    let enabled = match raw_enabled.as_deref() {
        Some(v) => matches!(v.trim().to_ascii_lowercase().as_str(), "true" | "1"),
        None => std::env::var("TESIE_WARP_ENABLED")
            .map(|v| v.eq_ignore_ascii_case("true") || v == "1")
            .unwrap_or(false),
    };
    let pool_size = store
        .settings()
        .get_raw("warp_pool_size")
        .await
        .ok()
        .flatten()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .or_else(|| {
            std::env::var("TESIE_WARP_POOL_SIZE")
                .ok()
                .and_then(|v| v.parse::<usize>().ok())
        })
        .unwrap_or(4)
        .clamp(
            tesie_core::MIN_WARP_POOL_SIZE as usize,
            tesie_core::MAX_WARP_POOL_SIZE,
        );
    let relay_raw = store
        .settings()
        .get_raw("warp_socks_udp_relay")
        .await
        .ok()
        .flatten()
        .filter(|v| !v.trim().is_empty())
        .or_else(|| {
            std::env::var("TESIE_WARP_SOCKS_UDP_RELAY")
                .ok()
                .filter(|v| !v.trim().is_empty())
        });
    let relay = relay_raw.as_deref().and_then(parse_socks_udp_relay);

    if raw_enabled.is_none() {
        let _ = store
            .settings()
            .update_settings(tesie_store::settings::UpdateSettingsInput {
                warp_enabled: Some(enabled),
                warp_pool_size: Some(pool_size as i64),
                warp_socks_udp_relay: relay_raw.clone(),
                ..Default::default()
            })
            .await;
    }
    let relay_name = relay.as_ref().map(|_| "WARP_UDP_RELAY".to_string());

    let proxies = store.proxies().list_proxies().await.unwrap_or_default();
    let warp_nodes: Vec<_> = proxies
        .iter()
        .filter(|p| p.name.starts_with("WARP_IPV6_"))
        .cloned()
        .collect();

    if !enabled {
        let names: Vec<String> = warp_nodes
            .iter()
            .filter(|p| p.enabled)
            .map(|p| p.name.clone())
            .collect();
        let _ = store
            .proxies()
            .set_proxies_enabled_by_name(&names, false)
            .await;
        let _ = store
            .proxies()
            .set_proxy_enabled("WARP_UDP_RELAY", false)
            .await;
        set_cached_warp_outbounds(Vec::new());
        return;
    }

    if let Some((host, port)) = &relay {
        let outbound = json!({
            "name": "WARP_UDP_RELAY",
            "type": "socks5",
            "server": host,
            "port": port,
            "udp": true,
        });
        let input = tesie_store::proxies::CreateProxyInput {
            name: "WARP_UDP_RELAY".to_string(),
            proxy_type: Some("socks5".to_string()),
            raw_outbound_json: Some(outbound.to_string()),
            ..Default::default()
        };
        let _ = store.proxies().upsert_proxy(input).await;
    } else {
        let _ = store
            .proxies()
            .set_proxy_enabled("WARP_UDP_RELAY", false)
            .await;
    }

    let mut enabled_count = 0usize;
    // Collect every per-node write first, then flush each kind in one
    // transaction instead of one statement per WARP node (pool can be 512).
    let mut disable_names: Vec<String> = Vec::new();
    let mut enable_names: Vec<String> = Vec::new();
    let mut outbound_updates: Vec<(String, String)> = Vec::new();
    for node in &warp_nodes {
        let Some(index) = warp_node_index(&node.name) else {
            continue;
        };
        if index > pool_size {
            // Shrinking the pool must also retire excess nodes, otherwise the
            // selector keeps routing through endpoints the user disabled.
            if node.enabled {
                disable_names.push(node.name.clone());
            }
            continue;
        }
        let Some(raw) = node.raw_outbound_json.as_deref() else {
            continue;
        };
        let Ok(mut parsed) = serde_json::from_str::<Value>(raw) else {
            continue;
        };
        let Some(obj) = parsed.as_object_mut() else {
            continue;
        };
        let before = obj
            .get("dialer-proxy")
            .and_then(Value::as_str)
            .map(str::to_string);
        let mut dirty = repair_stored_warp_outbound(obj).await;
        match &relay_name {
            Some(name) => {
                obj.insert("dialer-proxy".into(), json!(name));
            }
            None => {
                obj.remove("dialer-proxy");
            }
        }
        if before != relay_name {
            dirty = true;
        }
        if dirty
            && let Ok(encoded) = serde_json::to_string(&parsed)
        {
            outbound_updates.push((node.name.clone(), encoded));
        }
        if !node.enabled {
            enable_names.push(node.name.clone());
        }
        enabled_count += 1;
    }
    let _ = store
        .proxies()
        .set_proxies_enabled_by_name(&disable_names, false)
        .await;
    let _ = store
        .proxies()
        .set_proxies_enabled_by_name(&enable_names, true)
        .await;
    let _ = store
        .proxies()
        .update_proxies_raw_outbound_bulk(&outbound_updates)
        .await;

    let need = pool_size.saturating_sub(enabled_count);
    if need == 0 {
        return;
    }

    let registration_proxies = collect_registration_proxies(&proxies);
    let used_names: HashSet<String> = warp_nodes.iter().map(|p| p.name.clone()).collect();
    let mut pending_names: Vec<String> = Vec::with_capacity(need);
    let mut idx = 1usize;
    while pending_names.len() < need && idx <= pool_size {
        let name = format!("WARP_IPV6_{idx}");
        if !used_names.contains(&name) {
            pending_names.push(name);
        }
        idx += 1;
    }
    if pending_names.is_empty() {
        return;
    }

    // One client per egress path (reused across the whole batch). Building a
    // fresh reqwest client per attempt rebuilt its TLS/connection pool each time.
    let mut clients: Vec<(String, Option<String>, reqwest::Client)> = Vec::new();
    for proxy_url in &registration_proxies {
        let client = build_warp_client(Some(proxy_url));
        clients.push((
            proxy_label(Some(proxy_url)),
            Some(proxy_url.clone()),
            client,
        ));
    }
    clients.push(("direct".to_string(), None, build_warp_client(None)));
    let clients = Arc::new(clients);
    let proxy_count = registration_proxies.len();

    // Spread every pending node across its own window of registration egress
    // paths, then RETRY the leftovers for several passes. Cloudflare rate-limits
    // registration per source IP (429/1015), so a single pass over a large pool
    // silently under-fills it; extra passes let the pool actually reach the
    // configured size as individual proxies free up.
    let mut remaining: Vec<String> = pending_names;
    let mut results: Vec<(String, bool, String, Option<WarpRegisterError>)> = Vec::new();
    for pass in 0..REGISTER_PASSES {
        if remaining.is_empty() {
            break;
        }
        if pass > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(
                REGISTER_RETRY_BACKOFF_MS * pass as u64,
            ))
            .await;
        }
        let batch = register_warp_batch(
            remaining,
            &clients,
            proxy_count,
            &relay_name,
            store,
            pass,
        )
        .await;
        remaining = batch
            .iter()
            .filter(|(_, ok, _, _)| !ok)
            .map(|(name, ..)| name.clone())
            .collect();
        results.extend(batch);
        if remaining.is_empty() {
            break;
        }
    }

    let mut registered = 0usize;
    let mut failed = 0usize;
    let mut failure_categories: BTreeMap<String, usize> = BTreeMap::new();
    for (name, ok, via, err) in results {
        if ok {
            registered += 1;
            continue;
        }
        failed += 1;
        if let Some(err) = err {
            *failure_categories
                .entry(format!("{} via={}", err.category(), via.split(':').next().unwrap_or("?")))
                .or_insert(0) += 1;
            tracing::debug!(name = %name, via = %via, error = %err, "WARP endpoint registration failed");
        }
    }
    let mut failure_categories: Vec<(String, usize)> = failure_categories.into_iter().collect();
    failure_categories.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let top_failures = failure_categories
        .iter()
        .take(3)
        .map(|(reason, count)| format!("{count}x {reason}"))
        .collect::<Vec<_>>()
        .join(" | ");
    tracing::info!(
        registered,
        failed,
        proxies = registration_proxies.len(),
        top_failures = %top_failures,
        "WARP endpoint registration batch finished"
    );
}

/// Registration passes per sync. Each pass retries only the nodes that are
/// still missing, so a transient 429 on one proxy does not permanently shrink
/// the pool.
const REGISTER_PASSES: usize = 3;
/// How many registration egress paths one node may try within a pass.
const REGISTER_PROXY_WINDOW: usize = 8;
const REGISTER_RETRY_BACKOFF_MS: u64 = 900;

type RegistrationOutcome = (String, bool, String, Option<WarpRegisterError>);

/// One registration pass. Nodes are spread over disjoint windows of the
/// available proxy clients so concurrent attempts never pile onto the same
/// egress IP, and the window rotates by pass so retries hit fresh proxies.
async fn register_warp_batch(
    names: Vec<String>,
    clients: &Arc<Vec<(String, Option<String>, reqwest::Client)>>,
    proxy_count: usize,
    relay_name: &Option<String>,
    store: &tesie_store::Store,
    pass: usize,
) -> Vec<RegistrationOutcome> {
    futures::stream::iter(names.into_iter().enumerate())
        .map(|(pos, name)| {
            let clients = Arc::clone(clients);
            let relay_name = relay_name.clone();
            async move {
                // Disjoint proxy windows keep concurrent attempts off the same
                // egress IP so Cloudflare's per-IP registration limit is spread out.
                let mut attempts: Vec<usize> = Vec::new();
                if proxy_count > 0 {
                    let take = proxy_count.min(REGISTER_PROXY_WINDOW);
                    let start = (pos * take + pass * take * 3) % proxy_count;
                    for offset in 0..take {
                        attempts.push((start + offset) % proxy_count);
                    }
                }
                attempts.push(clients.len() - 1); // direct fallback

                let mut last_err: Option<WarpRegisterError> = None;
                let mut last_via = String::from("direct");
                for idx in attempts {
                    let (label, _proxy_url, client) = &clients[idx];
                    last_via = label.clone();
                    match register_warp_endpoint(client, name.clone(), 12_000).await {
                        Ok(mut endpoint) => {
                            endpoint.dialer_proxy = relay_name.clone();
                            let outbound = endpoint.mihomo_outbound();
                            let input = tesie_store::proxies::CreateProxyInput {
                                name: name.clone(),
                                proxy_type: Some("wireguard".to_string()),
                                raw_outbound_json: Some(outbound.to_string()),
                                ..Default::default()
                            };
                            return match store.proxies().upsert_proxy(input).await {
                                Ok(_) => {
                                    let _ = store
                                        .proxies()
                                        .set_proxy_egress_ip(&name, &endpoint.ipv6)
                                        .await;
                                    (name, true, label.clone(), None)
                                }
                                Err(err) => (
                                    name,
                                    false,
                                    label.clone(),
                                    Some(WarpRegisterError::Parse(format!(
                                        "store upsert failed: {err}"
                                    ))),
                                ),
                            };
                        }
                        Err(err) => {
                            let retry = err.retry_with_next_proxy();
                            last_err = Some(err);
                            if !retry {
                                break;
                            }
                        }
                    }
                }
                (name, false, last_via, last_err)
            }
        })
        .buffer_unordered(16)
        .collect::<Vec<_>>()
        .await
}

pub fn shared_hop_guard() -> Arc<Mutex<HopGuard>> {
    static GUARD: std::sync::OnceLock<Arc<Mutex<HopGuard>>> = std::sync::OnceLock::new();
    GUARD
        .get_or_init(|| Arc::new(Mutex::new(HopGuard::new(Vec::new(), "tesie-unlimited"))))
        .clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_ipv6_prefix64_and_validates_global_unicast() {
        assert_eq!(
            normalize_prefix64("2606:4700:10::ac42:ad95"),
            "2606:4700:10:0"
        );
        assert_eq!(normalize_prefix64("2400:cb00:1:2:3:4:5:6"), "2400:cb00:1:2");
        assert_eq!(normalize_prefix64("103.17.36.115"), "103.17.36.115");
        assert!(is_global_unicast_ipv6("2606:4700:10::ac42:ad95"));
        assert!(!is_global_unicast_ipv6("::1"));
        assert!(!is_global_unicast_ipv6("fd00::1"));
        assert!(!is_valid_ipv6_literal("2606:4700::1::2"));
    }

    #[test]
    fn generates_deduplicated_cloudflare_edge_pool() {
        let pool = generate_cloudflare_edge_pool();
        assert_eq!(
            pool.len(),
            1 + CLOUDFLARE_IPV6_BASE32.len() * PREFIXES_PER_BASE32
        );
        let prefixes: HashSet<String> = pool.iter().map(|e| normalize_prefix64(e)).collect();
        assert_eq!(prefixes.len(), pool.len());
        assert_eq!(pool[0], DEFAULT_CANONICAL_EDGE);
    }

    #[test]
    fn detects_quota_walls() {
        assert!(is_quota_wall(429, ""));
        assert!(is_quota_wall(
            200,
            r#"{"error":{"type":"FreeUsageLimitError"}}"#
        ));
        assert!(is_quota_wall(200, "quota exceeded"));
        assert!(!is_quota_wall(200, "hello"));
    }

    #[test]
    fn hop_guard_blacklists_prefixes_and_recycles() {
        let pool = vec![
            "2606:4700:10::1".to_string(),
            "2606:4700:11::1".to_string(),
            "2606:4700:12::1".to_string(),
        ];
        let mut guard = HopGuard::new(pool, "test");
        let first = guard.current().edge.clone();
        guard.hop(true, 100);
        assert!(guard.is_burnt(&first));
        assert_ne!(guard.current().edge, first);
        let second = guard.current().edge.clone();
        guard.hop(true, 101);
        assert!(guard.is_burnt(&second));
        let third = guard.current().edge.clone();
        guard.hop(true, 102);
        assert!(guard.is_burnt(&third));
        assert!(guard.snapshot().blacklist.len() <= BLACKLIST_MAX);
    }

    #[tokio::test]
    async fn execute_with_guard_hops_until_non_quota() {
        let pool = vec!["2606:4700:10::1".to_string(), "2606:4700:11::1".to_string()];
        let mut guard = HopGuard::new(pool, "test-guard");
        let (attempts, ok) = guard
            .execute_with_guard(|lane, n| async move {
                if n < 3 {
                    (429, "FreeUsageLimitError".to_string(), false)
                } else {
                    (200, lane.edge, true)
                }
            })
            .await;
        assert_eq!(attempts, 3);
        assert!(ok);
        assert_eq!(guard.snapshot().hops, 2);
    }

    #[test]
    fn warp_outbound_uses_ipv6_field_and_udp_relay() {
        assert_eq!(
            parse_socks_udp_relay("10.0.0.5:1081"),
            Some(("10.0.0.5".to_string(), 1081))
        );
        assert_eq!(
            parse_socks_udp_relay("relay.internal"),
            Some(("relay.internal".to_string(), 1080))
        );
        let ep = WarpEndpoint {
            name: "WARP_IPV6_1".into(),
            private_key: "priv".into(),
            public_key: "pub".into(),
            endpoint_host: "162.159.192.1".into(),
            endpoint_port: 2408,
            endpoint_public_key: "peer".into(),
            ipv6: "2606:4700:110:8abc::1".into(),
            client_id: "cid".into(),
            access_token: "tok".into(),
            dialer_proxy: Some("WARP_UDP_RELAY".into()),
        };
        let outbound = ep.mihomo_outbound();
        assert_eq!(outbound["ipv6"].as_str(), Some("2606:4700:110:8abc::1"));
        assert!(outbound.get("ip").is_none());
        assert_eq!(outbound["dialer-proxy"].as_str(), Some("WARP_UDP_RELAY"));
        assert_eq!(outbound["persistent-keepalive"].as_i64(), Some(15));
        // IPv6-prefer, never IPv6-only: the outer WireGuard transport must
        // still be able to dial Cloudflare's edge over IPv4.
        assert_eq!(outbound["ip-version"].as_str(), Some("ipv6-prefer"));
        assert_eq!(outbound["port"].as_i64(), Some(2408));
    }

    #[test]
    fn parses_live_warp_registration_shape() {
        let body = json!({
            "id": "840cd434-a603-485f-8101-2978ae07b0b4",
            "token": "tok-123",
            "config": {
                "client_id": "/kwM",
                "peers": [{
                    "public_key": "bmXOC+F1FxEMF9dyiK2H5/1SUtzH0JuVo51h2wPfgyo=",
                    "endpoint": {
                        "v4": "162.159.192.10:0",
                        "v6": "[2606:4700:d0::a29f:c00a]:0",
                        "host": "engage.cloudflareclient.com:2408",
                        "ports": [2408, 500, 1701, 4500]
                    }
                }],
                "interface": {
                    "addresses": { "v6": "2606:4700:110:83c7:de69:e50f:9567:34c3" }
                }
            }
        });
        let ep = parse_warp_registration(&body, "WARP_IPV6_1".into(), "priv".into(), "pub".into())
            .expect("live registration shape must parse");
        assert_eq!(ep.endpoint_host, "162.159.192.10");
        assert_eq!(ep.endpoint_port, 2408);
        assert_eq!(
            ep.endpoint_public_key,
            "bmXOC+F1FxEMF9dyiK2H5/1SUtzH0JuVo51h2wPfgyo="
        );
        assert_eq!(ep.ipv6, "2606:4700:110:83c7:de69:e50f:9567:34c3");
        assert_eq!(ep.client_id, "/kwM");
        assert_eq!(ep.access_token, "tok-123");

        // v4 fallback with port 0 must not produce port 0.
        let mut alt = body.clone();
        alt["config"]["peers"][0]["endpoint"]
            .as_object_mut()
            .unwrap()
            .remove("host");
        alt["config"]["peers"][0]["endpoint"]
            .as_object_mut()
            .unwrap()
            .remove("ports");
        let ep2 =
            parse_warp_registration(&alt, "WARP_IPV6_2".into(), "p".into(), "q".into()).unwrap();
        assert_eq!(ep2.endpoint_host, "162.159.192.10");
        assert_eq!(ep2.endpoint_port, 2408);
    }

    #[test]
    fn parses_warp_node_index() {
        assert_eq!(warp_node_index("WARP_IPV6_1"), Some(1));
        assert_eq!(warp_node_index("WARP_IPV6_98"), Some(98));
        assert_eq!(warp_node_index("WARP_IPV6_0"), None);
        assert_eq!(warp_node_index("WARP_IPV6_x"), None);
        assert_eq!(warp_node_index("WARP_UDP_RELAY"), None);
    }

    #[test]
    fn classifies_warp_registration_errors_for_proxy_retry() {
        assert!(WarpRegisterError::Transport("reset".into()).retry_with_next_proxy());
        assert!(WarpRegisterError::Timeout.retry_with_next_proxy());
        assert!(
            WarpRegisterError::Http { status: 429, body: "error code: 1015".into() }
                .retry_with_next_proxy()
        );
        assert!(
            WarpRegisterError::Http { status: 200, body: "error code: 1015".into() }
                .retry_with_next_proxy()
        );
        assert!(
            !WarpRegisterError::Http { status: 400, body: "bad request".into() }
                .retry_with_next_proxy()
        );
        assert!(!WarpRegisterError::Parse("missing peer".into()).retry_with_next_proxy());
        assert_eq!(
            WarpRegisterError::Http { status: 429, body: "x".into() }.category(),
            "http_429"
        );
    }

    #[test]
    fn proxy_labels_strip_credentials() {
        assert_eq!(proxy_label(None), "direct");
        assert_eq!(
            proxy_label(Some("socks5://user:secret@10.0.0.5:1081")),
            "socks5://10.0.0.5:1081"
        );
        assert_eq!(
            proxy_label(Some("http://user:secret@proxy.example.com:8080")),
            "http://proxy.example.com:8080"
        );
    }
}
