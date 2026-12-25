use std::collections::{HashSet, VecDeque};
use std::sync::{Arc, Mutex};

use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use rand::RngCore;
use serde_json::{Value, json};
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
pub const WARP_REG_URL: &str = "https://api.cloudflareclient.com/v0a3947/reg";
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
    pub endpoint_public_key: String,
    pub ipv6: String,
    pub client_id: String,
    pub access_token: String,
}

impl WarpEndpoint {
    pub fn mihomo_outbound(&self) -> Value {
        json!({
            "name": self.name,
            "type": "wireguard",
            "server": self.endpoint_host,
            "port": 2408,
            "ip": self.ipv6,
            "private-key": self.private_key,
            "public-key": self.endpoint_public_key,
            "udp": true,
            "mtu": 1280,
            "ip-version": "ipv6",
        })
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

fn random_x25519_keypair() -> (StaticSecret, String, String) {
    let mut seed = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut seed);
    let secret = StaticSecret::from(seed);
    let public = PublicKey::from(&secret);
    let private_b64 = STANDARD.encode(secret.to_bytes());
    let public_b64 = STANDARD.encode(public.as_bytes());
    (secret, private_b64, public_b64)
}

fn random_uuid_v4() -> String {
    let mut b = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut b);
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0],
        b[1],
        b[2],
        b[3],
        b[4],
        b[5],
        b[6],
        b[7],
        b[8],
        b[9],
        b[10],
        b[11],
        b[12],
        b[13],
        b[14],
        b[15]
    )
}

/// Registers one anonymous Cloudflare WARP endpoint and returns a mihomo wireguard
/// outbound plus its /64 egress prefix. Credentials are never logged.
pub async fn register_warp_endpoint(
    client: &reqwest::Client,
    name: String,
    timeout_ms: u64,
) -> Result<WarpEndpoint, String> {
    let (_, private_key, public_key) = random_x25519_keypair();
    let install_id = random_uuid_v4();
    let fcm_token = format!("{:a>140}", URL_SAFE_NO_PAD.encode(random_hex(32)));
    let payload = json!({
        "key": public_key,
        "install_id": install_id,
        "fcm_token": fcm_token,
        "tos": chrono_like_now_secs(),
        "type": "ios",
        "locale": "en_US",
    });
    let resp = tokio::time::timeout(
        std::time::Duration::from_millis(timeout_ms),
        client
            .post(WARP_REG_URL)
            .header("Content-Type", "application/json; charset=UTF-8")
            .header("User-Agent", "go-warp/1.0")
            .json(&payload)
            .send(),
    )
    .await
    .map_err(|_| "WARP registration timed out".to_string())?
    .map_err(|e| format!("WARP registration request failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("WARP registration returned {}", resp.status()));
    }
    let body: Value = resp
        .json()
        .await
        .map_err(|e| format!("WARP registration parse failed: {e}"))?;
    let peer = body
        .pointer("/config/peers/0")
        .ok_or("WARP response missing peer")?;
    let endpoint_host = peer
        .pointer("/endpoint/host")
        .and_then(Value::as_str)
        .ok_or("WARP response missing endpoint host")?
        .to_string();
    let endpoint_public_key = peer
        .pointer("/endpoint/public_key")
        .and_then(Value::as_str)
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
        .get("client_id")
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
        endpoint_public_key,
        ipv6,
        client_id,
        access_token,
    })
}

fn chrono_like_now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub async fn ensure_warp_pool(
    client: &reqwest::Client,
    cfg: &WarpPoolConfig,
    timeout_ms: u64,
) -> Vec<Value> {
    if !cfg.enabled || cfg.pool_size == 0 {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(cfg.pool_size);
    for i in 0..cfg.pool_size {
        let name = format!("WARP_IPV6_{}", i + 1);
        match register_warp_endpoint(client, name.clone(), timeout_ms).await {
            Ok(endpoint) => {
                if let Some(relay) = cfg.socks_udp_relay.as_deref()
                    && !relay.trim().is_empty()
                {
                    out.push(json!({
                        "name": format!("{name}_UDP_RELAY"),
                        "type": "socks5",
                        "server": relay,
                        "port": 1080,
                        "udp": true,
                    }));
                }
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

/// Boots the anonymous WARP IPv6 rotating pool from environment variables:
/// `TESIE_WARP_ENABLED`, `TESIE_WARP_POOL_SIZE`, `TESIE_WARP_SOCKS_UDP_RELAY`.
/// The UDP relay fallback routes WARP's UDP handshake through a SOCKS5 node on
/// hosts without native public IPv6 (matching `warp.socks_udp`).
pub async fn bootstrap_warp_pool_from_env() {
    let enabled = std::env::var("TESIE_WARP_ENABLED")
        .map(|v| v.eq_ignore_ascii_case("true") || v == "1")
        .unwrap_or(false);
    if !enabled || !cached_warp_outbounds().is_empty() {
        return;
    }
    let pool_size = std::env::var("TESIE_WARP_POOL_SIZE")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(4)
        .clamp(1, 32);
    let cfg = WarpPoolConfig {
        enabled: true,
        pool_size,
        stack_ipv6: true,
        socks_udp_relay: std::env::var("TESIE_WARP_SOCKS_UDP_RELAY").ok(),
    };
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .unwrap_or_default();
    let outbounds = ensure_warp_pool(&client, &cfg, 10_000).await;
    if !outbounds.is_empty() {
        set_cached_warp_outbounds(outbounds);
    }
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
}
