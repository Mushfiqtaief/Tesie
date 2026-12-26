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

/// How long a quota-exhausted WARP egress block stays unusable before a
/// replacement may reuse it. Free-tier quota is ledgered per egress block
/// (IPv6 /64, IPv4 /32), so rotating inside the same block repeats the wall.
pub const WARP_EGRESS_COOLDOWN_MS: i64 = 30 * 60 * 1000;
/// Registrar pacing: Cloudflare's 429 `Retry-After` is the global pacer.
pub const WARP_REG_DEFAULT_PAUSE_MS: i64 = 12_000;
pub const WARP_REG_MAX_PAUSE_MS: i64 = 5 * 60 * 1000;
/// Saturation backoff: consecutive duplicate-egress failures pause refills.
pub const WARP_REFILL_FAIL_THRESHOLD: u32 = 3;
pub const WARP_REFILL_PAUSE_BASE_MS: i64 = 60_000;
pub const WARP_REFILL_PAUSE_MAX_MS: i64 = 5 * 60 * 1000;

/// Masks an egress address to its quota block: IPv6 /64, IPv4 /32 (the
/// address itself). Non-IP input is returned trimmed/lowercased.
pub fn egress_block_key(ip: &str) -> String {
    let trimmed = ip.trim().to_ascii_lowercase();
    if trimmed.contains(':') && is_valid_ipv6_literal(&trimmed) {
        normalize_prefix64(&trimmed)
    } else {
        trimmed
    }
}

#[derive(Debug, Default)]
struct EgressRegistry {
    /// block key -> node name currently holding it (reserved).
    reserved: std::collections::HashMap<String, String>,
    /// block key -> ms epoch until which the block is cooling.
    cooling: std::collections::HashMap<String, i64>,
    /// ms epoch until which registration is paused (CF 429 pacing).
    blocked_till_ms: i64,
    /// consecutive duplicate-egress failures (saturation backoff).
    refill_failures: u32,
    refill_paused_till_ms: i64,
}

fn egress_registry() -> &'static Mutex<EgressRegistry> {
    static REG: std::sync::OnceLock<Mutex<EgressRegistry>> = std::sync::OnceLock::new();
    REG.get_or_init(|| Mutex::new(EgressRegistry::default()))
}

fn now_ms_wall() -> i64 {
    tesie_store::now_ms()
}

/// True when `block` is reserved by another node or still cooling.
pub fn egress_block_unavailable(block: &str, exclude_name: Option<&str>) -> bool {
    let Ok(mut g) = egress_registry().lock() else {
        return false;
    };
    prune_expired_cooling(&mut g, now_ms_wall());
    if let Some(holder) = g.reserved.get(block)
        && Some(holder.as_str()) != exclude_name
    {
        return true;
    }
    g.cooling.get(block).is_some_and(|&until| until > now_ms_wall())
}

fn prune_expired_cooling(reg: &mut EgressRegistry, now: i64) {
    reg.cooling.retain(|_, until| *until > now);
}

/// Records `block` as held by `name`. Returns false when another node holds
/// it or it is cooling (duplicate egress — rotating inside one block is a
/// no-op against the quota).
pub fn reserve_egress_block(block: &str, name: &str) -> bool {
    let Ok(mut g) = egress_registry().lock() else {
        return true;
    };
    let now = now_ms_wall();
    prune_expired_cooling(&mut g, now);
    if let Some(holder) = g.reserved.get(block)
        && holder != name
    {
        return false;
    }
    if g.cooling.get(block).is_some_and(|&until| until > now) {
        return false;
    }
    g.reserved.insert(block.to_string(), name.to_string());
    true
}

/// Releases a reservation (node disabled/deleted) without cooling the block.
pub fn release_egress_block(block: &str, name: &str) {
    if let Ok(mut g) = egress_registry().lock()
        && g.reserved.get(block).is_some_and(|h| h == name)
    {
        g.reserved.remove(block);
    }
}

/// Puts a block into cooling for `cooldown_ms` and drops its reservation.
/// Used when a WARP exit is retired on quota/transport failure.
pub fn cool_egress_block(block: &str, cooldown_ms: i64) {
    if let Ok(mut g) = egress_registry().lock() {
        let now = now_ms_wall();
        prune_expired_cooling(&mut g, now);
        let until = now.saturating_add(cooldown_ms.max(1_000));
        let entry = g.cooling.entry(block.to_string()).or_insert(until);
        *entry = (*entry).max(until);
        g.reserved.remove(block);
    }
}

/// Milliseconds until registration may proceed (CF pacing and saturation
/// backoff combined); 0 when registration is not paused.
pub fn registration_pause_remaining_ms() -> i64 {
    let Ok(g) = egress_registry().lock() else {
        return 0;
    };
    let now = now_ms_wall();
    (g.blocked_till_ms.max(g.refill_paused_till_ms) - now).max(0)
}

/// Records a Cloudflare registration 429 pause (windows only grow).
fn note_registration_rate_limited(retry_after_ms: Option<i64>) {
    let pause = retry_after_ms
        .unwrap_or(WARP_REG_DEFAULT_PAUSE_MS)
        .clamp(1_000, WARP_REG_MAX_PAUSE_MS);
    if let Ok(mut g) = egress_registry().lock() {
        let until = now_ms_wall().saturating_add(pause);
        g.blocked_till_ms = g.blocked_till_ms.max(until);
    }
}

/// Saturation backoff bookkeeping: a successful registration clears it; a
/// duplicate-egress failure increments toward the pause threshold.
fn note_registration_success() {
    if let Ok(mut g) = egress_registry().lock() {
        g.refill_failures = 0;
        g.refill_paused_till_ms = 0;
    }
}

fn note_duplicate_egress_failure() {
    if let Ok(mut g) = egress_registry().lock() {
        g.refill_failures = g.refill_failures.saturating_add(1);
        if g.refill_failures >= WARP_REFILL_FAIL_THRESHOLD {
            let shift = (g.refill_failures - WARP_REFILL_FAIL_THRESHOLD).min(3);
            let pause = (WARP_REFILL_PAUSE_BASE_MS << shift).min(WARP_REFILL_PAUSE_MAX_MS);
            g.refill_paused_till_ms = now_ms_wall().saturating_add(pause);
        }
    }
}

/// Settings-table key holding the persisted egress-block cooling deadlines
/// (JSON `{"<block>": <until_ms>}`), so a restart does not lose cooling for
/// quota-spent blocks and `sync_warp_pool` cannot re-register into them.
pub const WARP_EGRESS_COOLING_KEY: &str = "warp_egress_cooling";

fn encode_egress_cooling(cooling: &std::collections::HashMap<String, i64>) -> String {
    serde_json::to_string(cooling).unwrap_or_else(|_| "{}".to_string())
}

fn decode_egress_cooling(raw: &str) -> std::collections::HashMap<String, i64> {
    serde_json::from_str(raw).unwrap_or_default()
}

/// Snapshot of the in-memory cooling map (expired entries already pruned).
fn cooling_snapshot() -> std::collections::HashMap<String, i64> {
    egress_registry()
        .lock()
        .map(|mut g| {
            prune_expired_cooling(&mut g, now_ms_wall());
            g.cooling.clone()
        })
        .unwrap_or_default()
}

async fn persist_egress_cooling(store: &tesie_store::Store) {
    let snapshot = cooling_snapshot();
    if snapshot.is_empty() {
        return;
    }
    let _ = store
        .settings()
        .set_raw_entry(WARP_EGRESS_COOLING_KEY, &encode_egress_cooling(&snapshot))
        .await;
}

/// Loads persisted cooling deadlines into the registry (exp-only merge:
/// entries keep the later deadline, expired ones are dropped). Called at
/// `sync_warp_pool` start so cooling survives restarts before any
/// re-registration decision is made.
pub async fn load_egress_cooling(store: &tesie_store::Store) {
    let Ok(Some(raw)) = store.settings().get_raw(WARP_EGRESS_COOLING_KEY).await else {
        return;
    };
    let stored = decode_egress_cooling(&raw);
    if stored.is_empty() {
        return;
    }
    let now = now_ms_wall();
    if let Ok(mut g) = egress_registry().lock() {
        prune_expired_cooling(&mut g, now);
        for (block, until) in stored {
            if until > now {
                let entry = g.cooling.entry(block).or_insert(until);
                *entry = (*entry).max(until);
            }
        }
    }
}

/// How many peer endpoint candidates one registration may carry.
pub const WARP_ENDPOINT_CANDIDATES_MAX: usize = 10;
/// How long a peer block whose candidates all failed stays deprioritized.
pub const WARP_ENDPOINT_DEAD_TTL_MS: i64 = 10 * 60 * 1000;
/// Cap on remembered dead endpoint blocks (FIFO eviction beyond this).
pub const WARP_ENDPOINT_DEAD_MAX: usize = 64;

/// Fallback peer endpoints used when a registration reply omits some shapes.
const WARP_FALLBACK_ENDPOINTS: [(&str, u16); 4] = [
    ("162.159.192.1", 2408),
    ("2606:4700:d0::a29f:c001", 2408),
    ("162.159.193.1", 2408),
    ("engage.cloudflareclient.com", 2408),
];

/// In-memory peer-block memory: which Cloudflare peer block answered last per
/// node, and which blocks' candidates all failed recently. Every WARP node
/// talks to the same anycast peers, so remembering what worked keeps later
/// registrations and repairs from re-walking dead candidates.
#[derive(Debug, Default)]
struct EndpointMemory {
    /// node name -> block key that last answered for that node.
    last_good: std::collections::HashMap<String, String>,
    /// block key -> ms epoch until which the block is dead.
    dead: std::collections::HashMap<String, i64>,
    /// dead block keys in insertion order, for FIFO eviction at the cap.
    dead_order: VecDeque<String>,
}

fn endpoint_memory() -> &'static Mutex<EndpointMemory> {
    static MEM: std::sync::OnceLock<Mutex<EndpointMemory>> = std::sync::OnceLock::new();
    MEM.get_or_init(|| Mutex::new(EndpointMemory::default()))
}

/// Groups peer endpoints the way Cloudflare publishes them: peers inside one
/// IPv6 /64 or one IPv4 /24 are either all usable or all dead from a given
/// source. Hostnames (and anything unparsable) key on themselves.
pub fn endpoint_block_key(host: &str) -> String {
    let trimmed = host.trim().trim_matches(['[', ']']).to_ascii_lowercase();
    if trimmed.contains(':') && is_valid_ipv6_literal(&trimmed) {
        normalize_prefix64(&trimmed)
    } else if let Ok(ip) = trimmed.parse::<std::net::Ipv4Addr>() {
        let o = ip.octets();
        format!("{}.{}.{}.0/24", o[0], o[1], o[2])
    } else {
        trimmed
    }
}

/// Records `host`'s block as the last-good block for `node` and revives it.
pub fn remember_endpoint_good(node: &str, host: &str) {
    let block = endpoint_block_key(host);
    if let Ok(mut g) = endpoint_memory().lock() {
        g.last_good.insert(node.to_string(), block.clone());
        if g.dead.remove(&block).is_some() {
            g.dead_order.retain(|b| b != &block);
        }
    }
}

/// Marks `block` dead for `WARP_ENDPOINT_DEAD_TTL_MS` (FIFO-capped) and drops
/// any last-good pointing at it. Only a block whose every candidate failed is
/// written off — one bad address says nothing about its block-mates.
fn forget_endpoint_block(block: &str) {
    if let Ok(mut g) = endpoint_memory().lock() {
        let now = now_ms_wall();
        let expired: Vec<String> = g
            .dead
            .iter()
            .filter(|(_, until)| **until <= now)
            .map(|(b, _)| b.clone())
            .collect();
        for b in expired {
            g.dead.remove(&b);
        }
        let live_blocks: std::collections::HashSet<String> = g.dead.keys().cloned().collect();
        g.dead_order.retain(|b| live_blocks.contains(b));
        if !g.dead.contains_key(block) {
            g.dead_order.push_back(block.to_string());
        }
        g.dead
            .insert(block.to_string(), now.saturating_add(WARP_ENDPOINT_DEAD_TTL_MS));
        let stale: Vec<String> = g
            .last_good
            .iter()
            .filter(|(_, b)| *b == block)
            .map(|(n, _)| n.clone())
            .collect();
        for n in stale {
            g.last_good.remove(&n);
        }
        while g.dead.len() > WARP_ENDPOINT_DEAD_MAX {
            let Some(oldest) = g.dead_order.pop_front() else {
                break;
            };
            g.dead.remove(&oldest);
        }
    }
}

/// True when a recent sweep gave up on this block.
pub fn endpoint_block_dead(block: &str) -> bool {
    endpoint_memory()
        .lock()
        .ok()
        .and_then(|g| g.dead.get(block).copied())
        .is_some_and(|until| until > now_ms_wall())
}

fn endpoint_last_good_block(node: &str) -> Option<String> {
    endpoint_memory()
        .lock()
        .ok()
        .and_then(|g| g.last_good.get(node).cloned())
}

/// Reorders `candidates` for `node`: the node's last-good block first, then
/// one candidate per live block in rounds, dead blocks last (also interleaved).
pub fn order_endpoint_candidates(node: &str, candidates: &[(String, u16)]) -> Vec<(String, u16)> {
    if candidates.len() < 2 {
        return candidates.to_vec();
    }
    let (last_good, dead) = match endpoint_memory().lock() {
        Ok(g) => {
            let now = now_ms_wall();
            let dead: HashSet<String> = g
                .dead
                .iter()
                .filter(|(_, until)| **until > now)
                .map(|(b, _)| b.clone())
                .collect();
            (g.last_good.get(node).cloned(), dead)
        }
        Err(_) => (None, HashSet::new()),
    };
    let mut preferred: Vec<(String, u16)> = Vec::new();
    let mut alive: Vec<(String, u16)> = Vec::new();
    let mut unreachable: Vec<(String, u16)> = Vec::new();
    for cand in candidates {
        let block = endpoint_block_key(&cand.0);
        if last_good.as_deref() == Some(block.as_str()) {
            preferred.push(cand.clone());
        } else if dead.contains(&block) {
            unreachable.push(cand.clone());
        } else {
            alive.push(cand.clone());
        }
    }
    let mut out = preferred;
    out.extend(interleave_by_block(&alive));
    out.extend(interleave_by_block(&unreachable));
    out
}

/// Returns candidates in rounds — the first of every block, then the second
/// of every block — so a live block is reached before a dead one is walked.
fn interleave_by_block(candidates: &[(String, u16)]) -> Vec<(String, u16)> {
    if candidates.len() < 2 {
        return candidates.to_vec();
    }
    let mut order: Vec<String> = Vec::new();
    let mut groups: std::collections::HashMap<String, Vec<(String, u16)>> =
        std::collections::HashMap::new();
    for cand in candidates {
        let block = endpoint_block_key(&cand.0);
        if !groups.contains_key(&block) {
            order.push(block.clone());
        }
        groups.entry(block).or_default().push(cand.clone());
    }
    if order.len() < 2 {
        return candidates.to_vec();
    }
    let mut out: Vec<(String, u16)> = Vec::with_capacity(candidates.len());
    let mut round = 0usize;
    loop {
        let mut added = false;
        for block in &order {
            if let Some(group) = groups.get(block)
                && let Some(cand) = group.get(round)
            {
                out.push(cand.clone());
                added = true;
            }
        }
        if !added {
            return out;
        }
        round += 1;
    }
}

/// Parses a `Retry-After` header value (delta-seconds or HTTP-date) into ms.
pub fn parse_retry_after_header(value: &str) -> Option<i64> {
    let trimmed = value.trim();
    if let Ok(secs) = trimmed.parse::<u64>() {
        return Some((secs as i64).saturating_mul(1000));
    }
    if let Ok(parsed) = chrono::DateTime::parse_from_rfc2822(trimmed) {
        let delta = parsed.timestamp_millis() - now_ms_wall();
        return Some(delta.max(0));
    }
    None
}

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
    /// All peer candidates (registration reply plus fallbacks), memory-ordered;
    /// `endpoint_host`/`endpoint_port` are the head. Mihomo accepts only one
    /// server/port per outbound, so the rest ride along for repair/future use.
    pub endpoint_candidates: Vec<(String, u16)>,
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
    /// Registration is paused by Cloudflare pacing (429 window/backoff).
    RateLimited { retry_after_ms: i64 },
    /// The fresh endpoint landed in an egress block already held or cooling.
    DuplicateEgress,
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
            // Paused globally (not per-proxy) and duplicate egress: retrying the
            // same egress path cannot help; a later pass after the pause can.
            WarpRegisterError::RateLimited { .. } | WarpRegisterError::DuplicateEgress => false,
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
            WarpRegisterError::RateLimited { .. } => "http_429_paused".to_string(),
            WarpRegisterError::DuplicateEgress => "duplicate_egress".to_string(),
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
            WarpRegisterError::RateLimited { retry_after_ms } => {
                write!(f, "WARP registration paused for {retry_after_ms}ms (Cloudflare pacing)")
            }
            WarpRegisterError::DuplicateEgress => {
                write!(f, "WARP endpoint egress block already held or cooling")
            }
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
    // Cloudflare pacing: while a 429 window (or saturation backoff) is active,
    // fail fast instead of sleeping under the batch lock.
    let pause_ms = registration_pause_remaining_ms();
    if pause_ms > 0 {
        return Err(WarpRegisterError::RateLimited { retry_after_ms: pause_ms });
    }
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
        if status == 429 || status == 402 || status == 529 {
            let retry_after_ms = resp
                .headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok())
                .and_then(parse_retry_after_header);
            note_registration_rate_limited(retry_after_ms);
        }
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

/// Splits an endpoint string (`host`, `host:port`, `[v6]`, `[v6]:port`) into
/// host and optional port; a bare IPv6 literal keeps its colons.
fn split_endpoint_host_port(raw: &str) -> (String, Option<u16>) {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix('[')
        && let Some((h, tail)) = rest.split_once(']')
    {
        let port = tail
            .strip_prefix(':')
            .and_then(|p| p.parse::<u16>().ok())
            .filter(|&port| port > 0);
        return (h.to_string(), port);
    }
    if let Some((h, p)) = trimmed.rsplit_once(':')
        && !h.contains(':')
    {
        let port = p.parse::<u16>().ok().filter(|&port| port > 0);
        return (h.to_string(), port);
    }
    (trimmed.trim_matches(['[', ']']).to_string(), None)
}

/// Builds the deduped candidate list (cap `WARP_ENDPOINT_CANDIDATES_MAX`,
/// 2408 first) from a registration reply: every advertised port × v4, v6 and
/// host, then the well-known fallbacks. `ports[0]` > host-port > 2408 holds
/// for the primary port; later advertised ports trail in reply order.
fn collect_endpoint_candidates(
    v4: Option<&str>,
    v6: Option<&str>,
    host: Option<&str>,
    ports: &[u16],
) -> Vec<(String, u16)> {
    let primary_port = ports.first().copied().filter(|&p| p > 0);
    let mut raws: Vec<(String, Option<u16>)> = Vec::new();
    for raw in [v4, v6, host].into_iter().flatten() {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let (h, hp) = split_endpoint_host_port(trimmed);
        if !h.is_empty() {
            raws.push((h, hp));
        }
    }
    if raws.is_empty() {
        return Vec::new();
    }
    let port_for = |hp: Option<u16>| primary_port.or(hp).unwrap_or(2408);
    let mut ordered: Vec<(String, u16)> = raws.iter().map(|(h, hp)| (h.clone(), port_for(*hp))).collect();
    for extra in ports.iter().skip(1).copied().filter(|&p| p > 0) {
        for (h, _) in &raws {
            ordered.push((h.clone(), extra));
        }
    }
    for (h, p) in WARP_FALLBACK_ENDPOINTS {
        ordered.push((h.to_string(), p));
    }
    // 2408 first (stable), then dedupe by host+port keeping first occurrence.
    ordered.sort_by_key(|(_, p)| *p != 2408);
    let mut seen: HashSet<(String, u16)> = HashSet::new();
    let mut out: Vec<(String, u16)> = Vec::new();
    for cand in ordered {
        if seen.insert(cand.clone()) {
            out.push(cand);
        }
        if out.len() >= WARP_ENDPOINT_CANDIDATES_MAX {
            break;
        }
    }
    out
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
    let endpoint = peer.get("endpoint");
    let v4 = endpoint
        .and_then(|e| e.get("v4"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty());
    let v6 = endpoint
        .and_then(|e| e.get("v6"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty());
    let host = endpoint
        .and_then(|e| e.get("host"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty());
    let ports: Vec<u16> = endpoint
        .and_then(|e| e.get("ports"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_u64)
                .filter_map(|p| u16::try_from(p).ok())
                .filter(|&p| p > 0)
                .collect()
        })
        .unwrap_or_default();
    if v4.is_none() && v6.is_none() && host.is_none() {
        return Err("WARP response missing endpoint host".into());
    }
    // No active probing here: mihomo's egress probe needs a loaded outbound,
    // so ordering relies on memory + the delay-sweep alive state instead.
    let endpoint_candidates = order_endpoint_candidates(
        &name,
        &collect_endpoint_candidates(v4, v6, host, &ports),
    );
    let (endpoint_host, endpoint_port) = endpoint_candidates
        .first()
        .cloned()
        .ok_or("WARP response missing endpoint host")?;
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
        endpoint_candidates,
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
/// without a full re-registration. `node_name` keys the endpoint-block memory.
async fn repair_stored_warp_outbound(
    obj: &mut serde_json::Map<String, Value>,
    node_name: &str,
) -> bool {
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
        // to a literal at sync time. Walking the memory-ordered candidates
        // (last-good block first, dead blocks last) and preferring an IPv4
        // literal in a live block keeps the old works-everywhere preference
        // without re-picking blocks a recent sweep already gave up on. Note
        // this only orders the OUTER transport; the inner `ipv6-prefer` dialer
        // preference is untouched.
        let port = obj
            .get("port")
            .and_then(Value::as_u64)
            .and_then(|p| u16::try_from(p).ok())
            .filter(|&p| p > 0)
            .unwrap_or(2408);
        let mut candidates = collect_endpoint_candidates(None, None, Some(&server), &[]);
        if let Ok(addrs) = tokio::net::lookup_host((server.as_str(), port)).await {
            for addr in addrs {
                candidates.push((addr.ip().to_string(), port));
            }
        }
        // Dedupe (lookup may repeat the fallback literals) before ordering.
        let mut seen: HashSet<(String, u16)> = HashSet::new();
        candidates.retain(|c| seen.insert(c.clone()));
        candidates.truncate(WARP_ENDPOINT_CANDIDATES_MAX);
        let ordered = order_endpoint_candidates(node_name, &candidates);
        let chosen = ordered
            .iter()
            .find(|(h, _)| h.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_ipv4()))
            .or_else(|| ordered.first());
        if let Some((ip, new_port)) = chosen {
            obj.insert("server".into(), json!(ip));
            if *new_port != port {
                obj.insert("port".into(), json!(new_port));
            }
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
/// Effective WARP pool configuration as resolved from the store (settings
/// rows win; env vars seed absent rows). Used as the identity key for
/// [`sync_warp_pool_cached`]'s pool-reuse fast path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WarpPoolSettings {
    pub enabled: bool,
    pub pool_size: usize,
    pub relay: Option<String>,
}

/// Reads the effective WARP settings exactly as `sync_warp_pool` resolves
/// them, without performing the one-time env-seed write-back.
async fn read_warp_pool_settings(store: &tesie_store::Store) -> WarpPoolSettings {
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
    WarpPoolSettings {
        enabled,
        pool_size,
        relay: relay_raw,
    }
}

/// Last pool identity a full sync completed for (process-wide, no TTL): the
/// cached reload path compares against it instead of re-running the whole
/// sync — the Tesie analogue of reusing an unchanged WARP pool object.
static LAST_WARP_SYNC: std::sync::OnceLock<Mutex<Option<WarpPoolSettings>>> =
    std::sync::OnceLock::new();

fn last_warp_sync_settings() -> Option<WarpPoolSettings> {
    LAST_WARP_SYNC
        .get_or_init(|| Mutex::new(None))
        .lock()
        .ok()
        .and_then(|g| g.clone())
}

fn note_warp_sync_settings(settings: WarpPoolSettings) {
    if let Ok(mut g) = LAST_WARP_SYNC.get_or_init(|| Mutex::new(None)).lock() {
        *g = Some(settings);
    }
}

/// Cheap pool-completeness check for the cached path: every
/// `WARP_IPV6_1..=pool_size` node exists and is enabled (one list read).
fn warp_pool_complete(nodes: &[tesie_core::ProxyNode], pool_size: usize) -> bool {
    if pool_size == 0 {
        return true;
    }
    let mut present = vec![false; pool_size + 1];
    for node in nodes {
        if let Some(index) = warp_node_index(&node.name)
            && index <= pool_size
            && node.enabled
        {
            present[index] = true;
        }
    }
    present.iter().skip(1).all(|&p| p)
}

/// Reload-path sync: skips the full [`sync_warp_pool`] when the effective
/// `(enabled, pool_size, relay)` matches the last completed sync AND the
/// pool is still complete in the store — mirroring "reuse the pool object
/// when size|stack|source is unchanged". Any drift (settings change, node
/// deleted/disabled externally, deficit) falls through to the full sync,
/// which still performs deficit-only registration. The admin settings path
/// keeps calling `sync_warp_pool` directly (uncached).
pub async fn sync_warp_pool_cached(store: &tesie_store::Store) {
    let settings = read_warp_pool_settings(store).await;
    if last_warp_sync_settings().as_ref() == Some(&settings) {
        if !settings.enabled {
            return;
        }
        let nodes = store.proxies().list_proxies().await.unwrap_or_default();
        if warp_pool_complete(&nodes, settings.pool_size) {
            return;
        }
    }
    sync_warp_pool(store).await;
    note_warp_sync_settings(settings);
}

pub async fn sync_warp_pool(store: &tesie_store::Store) {
    load_egress_cooling(store).await;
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
        for node in &warp_nodes {
            if let Some(ip) = node.egress_ip.as_deref().filter(|s| !s.trim().is_empty()) {
                release_egress_block(&egress_block_key(ip), &node.name);
            }
        }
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
        let block = node
            .egress_ip
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(egress_block_key)
            .unwrap_or_default();
        if index > pool_size {
            // Shrinking the pool must also retire excess nodes, otherwise the
            // selector keeps routing through endpoints the user disabled.
            if node.enabled {
                disable_names.push(node.name.clone());
            }
            if !block.is_empty() {
                release_egress_block(&block, &node.name);
            }
            continue;
        }
        if !block.is_empty() && egress_block_unavailable(&block, Some(&node.name)) {
            // The node's egress block is cooling (retired on quota) or held by
            // another node: keep it disabled; deficits below mint replacements
            // in fresh blocks instead of re-enabling a spent quota bucket.
            if node.enabled {
                disable_names.push(node.name.clone());
            }
            continue;
        }
        if !block.is_empty() {
            reserve_egress_block(&block, &node.name);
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
        // Seed endpoint memory from the stored literal so hostname repairs
        // (and future registrations for this name) start from a proven block.
        if let Some(server) = obj.get("server").and_then(Value::as_str)
            && server.parse::<std::net::IpAddr>().is_ok()
        {
            remember_endpoint_good(&node.name, server);
        }
        let before = obj
            .get("dialer-proxy")
            .and_then(Value::as_str)
            .map(str::to_string);
        let mut dirty = repair_stored_warp_outbound(obj, &node.name).await;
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
/// Fresh registrations tried per node before accepting a duplicate-egress miss.
const REGISTER_DUP_TRIES: usize = 4;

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
                let mut dup_tries = 0usize;
                'attempts: for idx in attempts {
                    let (label, _proxy_url, client) = &clients[idx];
                    last_via = label.clone();
                    match register_warp_endpoint(client, name.clone(), 12_000).await {
                        Ok(mut endpoint) => {
                            endpoint.dialer_proxy = relay_name.clone();
                            // Duplicate-egress guard: a fresh tunnel in a block
                            // already held or cooling shares that block's quota —
                            // discard and draw a fresh registration (bounded).
                            let block = egress_block_key(&endpoint.ipv6);
                            if !reserve_egress_block(&block, &name) {
                                dup_tries += 1;
                                note_duplicate_egress_failure();
                                last_err = Some(WarpRegisterError::DuplicateEgress);
                                if dup_tries >= REGISTER_DUP_TRIES {
                                    break 'attempts;
                                }
                                continue 'attempts;
                            }
                            note_registration_success();
                            // Seed endpoint memory so later registrations and
                            // hostname repairs for this node start here.
                            remember_endpoint_good(&name, &endpoint.endpoint_host);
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

/// Retires one WARP node after a quota/transport failure: cools its egress
/// block (so the replacement never reuses the spent bucket), disables the
/// node in the store, and returns true when a background pool refill should
/// be scheduled. No-op (false) for non-WARP nodes. `endpoint_host`, when the
/// caller knows the node's stored endpoint, additionally writes off that
/// peer block in endpoint memory so repairs stop re-picking it.
pub async fn retire_warp_node(
    store: &tesie_store::Store,
    node_name: &str,
    egress_ip: Option<&str>,
    cooldown_ms: i64,
) -> bool {
    retire_warp_node_with_endpoint(store, node_name, egress_ip, cooldown_ms, None).await
}

/// [`retire_warp_node`] plus endpoint-block write-off for `endpoint_host`.
pub async fn retire_warp_node_with_endpoint(
    store: &tesie_store::Store,
    node_name: &str,
    egress_ip: Option<&str>,
    cooldown_ms: i64,
    endpoint_host: Option<&str>,
) -> bool {
    if warp_node_index(node_name).is_none() {
        return false;
    }
    if let Some(host) = endpoint_host.filter(|s| !s.trim().is_empty()) {
        forget_endpoint_block(&endpoint_block_key(host));
    }
    let block = egress_ip
        .map(egress_block_key)
        .filter(|b| !b.is_empty())
        .unwrap_or_default();
    if !block.is_empty() {
        cool_egress_block(&block, cooldown_ms.max(WARP_EGRESS_COOLDOWN_MS));
        persist_egress_cooling(store).await;
    }
    let _ = store
        .proxies()
        .set_proxies_enabled_by_name(&[node_name.to_string()], false)
        .await;
    tracing::warn!(
        node = %node_name,
        block = %block,
        cooldown_ms = cooldown_ms.max(WARP_EGRESS_COOLDOWN_MS),
        "WARP node retired on quota/transport failure; replacement refill scheduled"
    );
    true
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
            endpoint_candidates: vec![("162.159.192.1".into(), 2408)],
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
    fn endpoint_block_key_masks_v6_64_and_v4_24() {
        assert_eq!(
            endpoint_block_key("2606:4700:d0::a29f:c001"),
            "2606:4700:d0:0"
        );
        assert_eq!(endpoint_block_key("162.159.192.10"), "162.159.192.0/24");
        assert_eq!(endpoint_block_key("162.159.193.1"), "162.159.193.0/24");
        assert_eq!(
            endpoint_block_key("engage.cloudflareclient.com"),
            "engage.cloudflareclient.com"
        );
    }

    #[test]
    fn endpoint_candidates_carry_all_shapes_2408_first_and_capped() {
        let body = json!({
            "config": {
                "peers": [{
                    "public_key": "peer",
                    "endpoint": {
                        "v4": "162.159.192.10:0",
                        "v6": "[2606:4700:d0::a29f:c00a]:0",
                        "host": "engage.cloudflareclient.com:2408",
                        "ports": [2408, 500, 1701, 4500]
                    }
                }],
                "interface": {
                    "addresses": { "v6": "2606:4700:110:83c7::1" }
                }
            }
        });
        let ep = parse_warp_registration(&body, "WARP_IPV6_CAND".into(), "p".into(), "q".into())
            .expect("registration shape must parse");
        // v4 literal stays primary on a fresh node (no memory yet).
        assert_eq!(ep.endpoint_host, "162.159.192.10");
        assert_eq!(ep.endpoint_port, 2408);
        assert_eq!(
            ep.endpoint_candidates[0],
            ("162.159.192.10".to_string(), 2408)
        );
        assert!(ep.endpoint_candidates.len() <= WARP_ENDPOINT_CANDIDATES_MAX);
        assert_eq!(ep.endpoint_candidates[0].1, 2408);
        // Advertised ports are represented within the cap (fallbacks fill the
        // remaining 2408 slots, so the last advertised port may be trimmed).
        for port in [2408u16, 500, 1701] {
            assert!(
                ep.endpoint_candidates.iter().any(|(_, p)| *p == port),
                "missing port {port} in {:?}",
                ep.endpoint_candidates
            );
        }
        assert!(ep
            .endpoint_candidates
            .iter()
            .any(|(h, _)| h == "2606:4700:d0::a29f:c00a"));
        assert!(ep
            .endpoint_candidates
            .iter()
            .any(|(h, _)| h == "engage.cloudflareclient.com"));
        // Deduped.
        let unique: HashSet<&(String, u16)> = ep.endpoint_candidates.iter().collect();
        assert_eq!(unique.len(), ep.endpoint_candidates.len());
    }

    #[test]
    fn endpoint_memory_orders_last_good_first_dead_last_interleaved() {
        // Unique node names per run to avoid parallel-test interference.
        let node = format!("WARP_IPV6_MEM{}", rand::thread_rng().next_u32() & 0xfffff);
        let cands: Vec<(String, u16)> = vec![
            ("162.159.192.10".into(), 2408),
            ("162.159.192.20".into(), 2408),
            ("162.159.193.10".into(), 2408),
            ("2606:4700:d0::a29f:c001".into(), 2408),
        ];
        // Last-good block (the /24 of .192.x) goes first, in original order.
        remember_endpoint_good(&node, "162.159.192.99");
        let ordered = order_endpoint_candidates(&node, &cands);
        assert_eq!(ordered[0].0, "162.159.192.10");
        assert_eq!(ordered[1].0, "162.159.192.20");
        // A fresh node with no memory keeps live order, interleaved by block:
        // one per block before the second candidate of any block.
        let fresh = format!("WARP_IPV6_MEM{}F", rand::thread_rng().next_u32() & 0xfffff);
        let ordered = order_endpoint_candidates(&fresh, &cands);
        assert_eq!(ordered[0].0, "162.159.192.10");
        assert_eq!(ordered[1].0, "162.159.193.10");
        assert_eq!(ordered[2].0, "2606:4700:d0::a29f:c001");
        assert_eq!(ordered[3].0, "162.159.192.20");
        // A dead block sinks to the end.
        let dead_block = "162.159.194.0/24";
        forget_endpoint_block(dead_block);
        assert!(endpoint_block_dead(dead_block));
        let cands2: Vec<(String, u16)> = vec![
            ("162.159.194.7".into(), 2408),
            ("162.159.192.10".into(), 2408),
        ];
        let ordered = order_endpoint_candidates(&fresh, &cands2);
        assert_eq!(ordered[0].0, "162.159.192.10");
        assert_eq!(ordered[1].0, "162.159.194.7");
        // Last-good follows the newest success.
        remember_endpoint_good(&node, "162.159.193.5");
        assert_eq!(
            endpoint_last_good_block(&node).as_deref(),
            Some("162.159.193.0/24")
        );
    }

    #[test]
    fn warp_pool_complete_requires_every_index_enabled() {
        let node = |name: &str, enabled: bool| tesie_core::ProxyNode {
            id: name.to_string(),
            name: name.to_string(),
            proxy_type: "wireguard".to_string(),
            ip: None,
            host: None,
            port: None,
            username: None,
            password: None,
            latency_ms: None,
            alive: true,
            proxy_url: None,
            raw_outbound_json: None,
            is_direct: false,
            enabled,
            egress_ip: None,
            last_delay_ms: None,
            last_probed_at: None,
            consecutive_failures: 0,
            created_at: 0,
            updated_at: 0,
        };
        assert!(warp_pool_complete(&[], 0));
        assert!(warp_pool_complete(
            &[node("WARP_IPV6_1", true), node("WARP_IPV6_2", true)],
            2
        ));
        // Missing index, disabled node, or non-WARP name breaks completeness.
        assert!(!warp_pool_complete(&[node("WARP_IPV6_1", true)], 2));
        assert!(!warp_pool_complete(
            &[node("WARP_IPV6_1", true), node("WARP_IPV6_2", false)],
            2
        ));
        assert!(!warp_pool_complete(
            &[node("WARP_IPV6_1", true), node("WARP_UDP_RELAY", true)],
            2
        ));
        // Index 0 and oversized indices never count.
        assert!(!warp_pool_complete(
            &[node("WARP_IPV6_0", true), node("WARP_IPV6_3", true)],
            2
        ));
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
    fn egress_block_key_masks_ipv6_to_64_and_keeps_ipv4() {
        assert_eq!(
            egress_block_key("2606:4700:110:83c7:de69:e50f:9567:34c3"),
            "2606:4700:110:83c7"
        );
        assert_eq!(
            egress_block_key("2606:4700:110:8abc::1"),
            "2606:4700:110:8abc"
        );
        assert_eq!(egress_block_key("103.17.36.115"), "103.17.36.115");
        assert_eq!(egress_block_key("  2606:4700:10::1 "), "2606:4700:10:0");
    }

    #[test]
    fn egress_registry_reserve_cool_release_cycle() {
        // Unique block per test run to avoid parallel-test interference.
        let uniq = format!("2606:4700:1{:x}:9::1", rand::thread_rng().next_u32() & 0xffff);
        let block = egress_block_key(&uniq);
        assert!(reserve_egress_block(&block, "WARP_IPV6_T1"));
        assert!(egress_block_unavailable(&block, Some("WARP_IPV6_T2")));
        assert!(!reserve_egress_block(&block, "WARP_IPV6_T2"));
        // Same holder re-reserving is fine.
        assert!(reserve_egress_block(&block, "WARP_IPV6_T1"));
        cool_egress_block(&block, 60_000);
        assert!(egress_block_unavailable(&block, Some("WARP_IPV6_T1")));
        release_egress_block(&block, "WARP_IPV6_T1");
        assert!(egress_block_unavailable(&block, None));
    }

    #[test]
    fn parses_retry_after_delta_and_http_date() {
        assert_eq!(parse_retry_after_header("120"), Some(120_000));
        assert_eq!(parse_retry_after_header("0"), Some(0));
        assert_eq!(parse_retry_after_header("garbage"), None);
        let future = (chrono::Utc::now() + chrono::Duration::seconds(90))
            .to_rfc2822();
        let ms = parse_retry_after_header(&future).expect("http-date parses");
        assert!((60_000..120_000).contains(&ms), "got {ms}");
    }

    #[test]
    fn egress_cooling_encode_decode_round_trip() {
        let mut cooling = std::collections::HashMap::new();
        cooling.insert("2606:4700:110:83c7".to_string(), 1_700_000_000_000i64);
        cooling.insert("103.17.36.115".to_string(), 1_700_000_060_000i64);
        let encoded = encode_egress_cooling(&cooling);
        assert_eq!(decode_egress_cooling(&encoded), cooling);
        // Corrupt/legacy payloads decode to empty instead of panicking.
        assert!(decode_egress_cooling("not json").is_empty());
        assert!(decode_egress_cooling("{}").is_empty());
        assert!(decode_egress_cooling(r#"{"a": "soon"}"#).is_empty());
    }

    #[tokio::test]
    async fn egress_cooling_persists_and_reloads_across_restart() {
        let store = tesie_store::Store::connect_in_memory().await.unwrap();
        let uniq = format!("2606:4700:2{:x}:9::1", rand::thread_rng().next_u32() & 0xffff);
        let block = egress_block_key(&uniq);
        let until = now_ms_wall() + 30 * 60 * 1000;
        {
            let mut g = egress_registry().lock().unwrap();
            prune_expired_cooling(&mut g, now_ms_wall());
            // A parallel test may have cooled this block via retire; clear it
            // so the precondition is deterministic.
            g.cooling.remove(&block);
            g.cooling.insert(block.clone(), until);
        }
        persist_egress_cooling(&store).await;
        let raw = store
            .settings()
            .get_raw(WARP_EGRESS_COOLING_KEY)
            .await
            .unwrap()
            .expect("cooling persisted to settings");
        assert_eq!(decode_egress_cooling(&raw).get(&block), Some(&until));
        // Simulate a restart: drop the in-memory entry, reload from the store.
        {
            let mut g = egress_registry().lock().unwrap();
            g.cooling.remove(&block);
        }
        assert!(!egress_block_unavailable(&block, None));
        load_egress_cooling(&store).await;
        assert!(egress_block_unavailable(&block, None));
        // Expired entries are pruned on load, never resurrected.
        store
            .settings()
            .set_raw_entry(
                WARP_EGRESS_COOLING_KEY,
                &encode_egress_cooling(&std::collections::HashMap::from([(
                    "2606:4700:dead:0".to_string(),
                    now_ms_wall() - 1_000,
                )])),
            )
            .await
            .unwrap();
        load_egress_cooling(&store).await;
        assert!(!egress_block_unavailable("2606:4700:dead:0", None));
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
