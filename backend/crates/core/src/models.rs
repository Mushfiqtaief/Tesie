use std::collections::HashMap;
use std::net::IpAddr;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WireFormat {
    OpenAiChat,
    OpenAiResponses,
    AnthropicMessages,
}

impl WireFormat {
    pub fn as_str(&self) -> &'static str {
        match self {
            WireFormat::OpenAiChat => "openai",
            WireFormat::OpenAiResponses => "openai-responses",
            WireFormat::AnthropicMessages => "claude",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProviderKind {
    #[serde(rename = "opencode")]
    OpenCodeFree,
    #[serde(rename = "antigravity")]
    Antigravity,
    #[serde(rename = "ovh")]
    Ovh,
    #[serde(rename = "kilocode")]
    KiloCode,
    #[serde(rename = "openai")]
    OpenAi,
    #[serde(rename = "codex")]
    Codex,
    #[serde(rename = "freebuff")]
    Freebuff,
    #[serde(rename = "freecode")]
    Freecode,
}

impl ProviderKind {
    pub fn id(&self) -> &'static str {
        match self {
            ProviderKind::OpenCodeFree => "opencode",
            ProviderKind::Antigravity => "antigravity",
            ProviderKind::Ovh => "ovh",
            ProviderKind::KiloCode => "kilocode",
            ProviderKind::OpenAi => "openai",
            ProviderKind::Codex => "codex",
            ProviderKind::Freebuff => "freebuff",
            ProviderKind::Freecode => "freecode",
        }
    }

    /// Resolves a provider id, canonical id, or model prefix (`fc`, `oc`, ...) to a provider.
    pub fn from_id(id: &str) -> Option<Self> {
        let lower = id.trim().to_ascii_lowercase();
        match lower.as_str() {
            "opencode" | "oc" => Some(ProviderKind::OpenCodeFree),
            "antigravity" | "ag" => Some(ProviderKind::Antigravity),
            "ovh" => Some(ProviderKind::Ovh),
            "kilocode" | "kilo" | "kc" => Some(ProviderKind::KiloCode),
            "openai" | "oa" => Some(ProviderKind::OpenAi),
            "codex" | "cx" | "chatgpt" => Some(ProviderKind::Codex),
            "freebuff" | "fb" => Some(ProviderKind::Freebuff),
            "freecode" | "fc" => Some(ProviderKind::Freecode),
            _ => None,
        }
    }

    pub fn prefix(&self) -> &'static str {
        match self {
            ProviderKind::OpenCodeFree => "oc",
            ProviderKind::Antigravity => "ag",
            ProviderKind::Ovh => "ovh",
            ProviderKind::KiloCode => "kilocode",
            ProviderKind::OpenAi => "openai",
            ProviderKind::Codex => "codex",
            ProviderKind::Freebuff => "fb",
            ProviderKind::Freecode => "fc",
        }
    }

    pub fn from_prefix(prefix: &str) -> Option<Self> {
        match prefix.trim().to_ascii_lowercase().as_str() {
            "oc" | "opencode" => Some(ProviderKind::OpenCodeFree),
            "ag" | "antigravity" => Some(ProviderKind::Antigravity),
            "ovh" => Some(ProviderKind::Ovh),
            "kilocode" | "kilo" | "kc" => Some(ProviderKind::KiloCode),
            "openai" | "oa" => Some(ProviderKind::OpenAi),
            "codex" | "cx" | "chatgpt" => Some(ProviderKind::Codex),
            "freebuff" | "fb" => Some(ProviderKind::Freebuff),
            "freecode" | "fc" => Some(ProviderKind::Freecode),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum IpQuotaStatus {
    Active,
    Cooldown,
}

impl IpQuotaStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            IpQuotaStatus::Active => "active",
            IpQuotaStatus::Cooldown => "cooldown",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "cooldown" => IpQuotaStatus::Cooldown,
            _ => IpQuotaStatus::Active,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProxyNode {
    pub id: String,
    pub name: String,
    pub proxy_type: String,
    pub ip: Option<String>,
    #[serde(default)]
    pub host: Option<String>,
    #[serde(default)]
    pub port: Option<u16>,
    #[serde(default)]
    pub username: Option<String>,
    #[serde(default)]
    pub password: Option<String>,
    pub latency_ms: Option<i64>,
    pub alive: bool,
    pub proxy_url: Option<String>,
    pub raw_outbound_json: Option<String>,
    pub is_direct: bool,
    pub enabled: bool,
    pub egress_ip: Option<String>,
    pub last_delay_ms: Option<i64>,
    pub last_probed_at: Option<i64>,
    pub consecutive_failures: i64,
    pub created_at: i64,
    pub updated_at: i64,
}

impl ProxyNode {
    /// True for endpoints minted by the built-in WARP pool
    /// (`WARP_IPV6_<n>` wireguard outbounds). The `WARP_UDP_RELAY` socks5
    /// hop is deliberately excluded: it is a dialer chained under the
    /// WARP nodes, never an egress candidate itself.
    /// 1-based WARP pool index for `WARP_IPV6_<n>` endpoints.
    pub fn warp_egress_index(&self) -> Option<usize> {
        self.name
            .strip_prefix("WARP_IPV6_")
            .and_then(|n| n.parse::<usize>().ok())
            .filter(|v| *v > 0)
    }

    pub fn is_warp_egress(&self) -> bool {
        self.warp_egress_index().is_some()
    }

    /// True for rotating-gateway proxies marked with a `#pool` fragment (or
    /// `pool+` scheme prefix) on their URL. Each attempt must open a fresh
    /// connection so the gateway yields a new exit IP per try; such proxies
    /// are never cooled, quarantined, or quota-gated by host IP.
    pub fn is_pool_proxy(&self) -> bool {
        self.proxy_url
            .as_deref()
            .map(str::trim)
            .is_some_and(|u| {
                u.to_ascii_lowercase().starts_with("pool+")
                    || u.contains("#pool")
            })
    }

    /// URL with the `#pool` marker fragment stripped (mihomo cannot dial it).
    pub fn dial_proxy_url(&self) -> Option<String> {
        self.proxy_url.as_deref().map(|u| {
            let trimmed = u.trim();
            let stripped = trimmed
                .strip_prefix("pool+")
                .unwrap_or(trimmed)
                .split('#')
                .next()
                .unwrap_or(trimmed);
            stripped.to_string()
        })
    }

    pub fn ip_key(&self) -> String {
        if self.is_pool_proxy() {
            // Rotating gateways change exit per connection: accounting by
            // gateway host would charge every exit to one bucket.
            return format!("pool:{}", self.name);
        }
        if let Some(ip) = self.egress_ip.as_deref().map(str::trim)
            && !ip.is_empty()
        {
            return normalize_proxy_ip_key(ip);
        }
        if let Some(ip) = self.ip.as_deref().map(str::trim)
            && let Ok(parsed) = ip.parse::<IpAddr>()
            && !parsed.is_loopback()
            && !parsed.is_unspecified()
        {
            return normalize_proxy_ip_key(ip);
        }
        format!("unprobed:{}", self.name)
    }
}

/// IPv6 egress quota is accounted per /64 prefix, so collapse global-unicast
/// IPv6 addresses to their /64 bucket in the same way IPv4 uses /24 subnets.
fn normalize_proxy_ip_key(ip: &str) -> String {
    if let Ok(IpAddr::V6(addr)) = ip.parse::<IpAddr>() {
        let segs = addr.segments();
        if (segs[0] & 0xe000) == 0x2000 {
            return format!("{:x}:{:x}:{:x}:{:x}", segs[0], segs[1], segs[2], segs[3]);
        }
    }
    ip.to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IpQuota {
    pub ip_key: String,
    pub provider_id: String,
    pub window_started_at: i64,
    pub window_duration_ms: i64,
    pub requests_in_window: i64,
    pub max_requests_per_window: Option<i64>,
    pub tokens_in_window: i64,
    pub max_tokens_per_window: Option<i64>,
    pub total_requests: i64,
    pub total_prompt_tokens: i64,
    pub total_completion_tokens: i64,
    pub total_rate_limits: i64,
    pub status: IpQuotaStatus,
    pub cooldown_until: Option<i64>,
    pub backoff_level: i64,
    pub canonical_session_id: Option<String>,
    pub session_created_at: Option<i64>,
    pub last_error: Option<String>,
    pub last_used_at: Option<i64>,
    pub last_quota_checked_at: Option<i64>,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IpCandidate {
    pub proxy: ProxyNode,
    pub quota: IpQuota,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderConnection {
    pub id: String,
    pub provider_id: String,
    pub name: String,
    #[serde(default)]
    pub email: Option<String>,
    pub api_key: Option<String>,
    #[serde(default)]
    pub auth_data_json: Option<String>,
    #[serde(default)]
    pub quota_json: Option<String>,
    pub proxy_node_id: Option<String>,
    #[serde(default)]
    pub sticky_proxy_id: Option<String>,
    pub enabled: bool,
    pub cooldown_until: Option<i64>,
    pub backoff_level: i64,
    pub last_error: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct AntigravityPoolWindow {
    /// Stable pool key: `"gemini_weekly"`, `"gemini_session"`, `"gemini_argon_weekly"`,
    /// `"gemini_argon_session"`, `"claude_gpt_weekly"`, `"claude_gpt_session"`
    pub key: String,
    /// Group heading matching official Antigravity client: `"Gemini Models"`, `"Gemini 4 Argon"`, `"Claude and GPT models"`
    pub group_name: String,
    /// `"Weekly limit"` | `"5h limit"`
    pub window_label: String,
    pub remaining_percentage: f64,
    pub reset_at: Option<i64>,
    #[serde(default = "default_true")]
    pub unlocked: bool,
}

fn default_true() -> bool {
    true
}

fn default_thinking_level() -> String {
    "auto".to_string()
}

fn default_probe_interval_sec() -> i64 {
    30
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct AntigravityModelQuotaEntry {
    pub model: String,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub family: String,
    #[serde(default = "default_true")]
    pub unlocked: bool,
    pub remaining_percentage: f64,
    pub reset_at: Option<i64>,
    #[serde(default)]
    pub weekly_remaining_percentage: Option<f64>,
    #[serde(default)]
    pub weekly_reset_at: Option<i64>,
    #[serde(default)]
    pub session_remaining_percentage: Option<f64>,
    #[serde(default)]
    pub session_reset_at: Option<i64>,
    #[serde(default)]
    pub failure_count: u32,
    #[serde(default)]
    pub failure_cooldown_until: Option<i64>,
    #[serde(default)]
    pub failure_reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct AntigravityQuotaSnapshot {
    #[serde(default)]
    pub plan: Option<String>,
    #[serde(default)]
    pub is_free_tier: bool,
    #[serde(default)]
    pub pools: Vec<AntigravityPoolWindow>,
    pub models: Vec<AntigravityModelQuotaEntry>,
    pub fetched_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct CodexWindowQuota {
    pub label: String,
    pub used_percent: f64,
    pub remaining_percent: f64,
    #[serde(default)]
    pub limit_window_seconds: Option<i64>,
    #[serde(default)]
    pub reset_after_seconds: Option<i64>,
    #[serde(default)]
    pub reset_at: Option<i64>,
    #[serde(default)]
    pub limit_reached: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct CodexModelQuotaEntry {
    pub model: String,
    pub available: bool,
    #[serde(default)]
    pub available_at: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct CodexQuotaSnapshot {
    pub plan_type: String,
    pub limit_reached: bool,
    #[serde(default)]
    pub primary_window: Option<CodexWindowQuota>,
    #[serde(default)]
    pub secondary_window: Option<CodexWindowQuota>,
    #[serde(default)]
    pub code_review_window: Option<CodexWindowQuota>,
    #[serde(default)]
    pub spark_window: Option<CodexWindowQuota>,
    #[serde(default)]
    pub reset_credits_available: u32,
    #[serde(default)]
    pub model_usage: Vec<CodexModelQuotaEntry>,
    pub fetched_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct FreebuffQuotaSnapshot {
    #[serde(default)]
    pub access_tier: Option<String>,
    #[serde(default)]
    pub limited_sessions_used_today: u32,
    #[serde(default = "default_freebuff_session_limit")]
    pub limited_sessions_total: u32,
    #[serde(default)]
    pub active_session: Option<FreebuffActiveSession>,
    #[serde(default)]
    pub limit_reached: bool,
    #[serde(default)]
    pub freebucks_balance: Option<f64>,
    #[serde(default)]
    pub freebucks_daily_limit: Option<f64>,
    #[serde(default)]
    pub freebucks_daily_spent: Option<f64>,
    #[serde(default)]
    pub freebucks_daily_remaining: Option<f64>,
    #[serde(default)]
    pub freebucks_wallet_balance: Option<f64>,
    #[serde(default)]
    pub freebucks_reset_at: Option<i64>,
    #[serde(default)]
    pub session_pool_label: Option<String>,
    #[serde(default)]
    pub session_reset_at: Option<i64>,
    #[serde(default)]
    pub verification_required: bool,
    #[serde(default)]
    pub verification_kind: Option<String>,
    pub fetched_at: i64,
}

fn default_freebuff_session_limit() -> u32 {
    5
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct FreebuffActiveSession {
    pub instance_id: String,
    pub model: String,
    pub expires_at: Option<i64>,
    pub remaining_seconds: Option<i64>,
    pub access_tier: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct FreecodeQuotaSnapshot {
    #[serde(default)]
    pub plan: Option<String>,
    /// Today's usage ratio from `/api/workspace/usage` (`today.usedRatio`).
    #[serde(default)]
    pub used_ratio: Option<f64>,
    #[serde(default)]
    pub resets_at: Option<String>,
    #[serde(default)]
    pub messages_today: Option<i64>,
    #[serde(default)]
    pub tokens_today: Option<i64>,
    #[serde(default)]
    pub total_messages: Option<i64>,
    #[serde(default)]
    pub total_tokens: Option<i64>,
    #[serde(default)]
    pub exhausted: bool,
    #[serde(default)]
    pub models: Vec<String>,
    pub fetched_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApiKeyRecord {
    pub id: String,
    pub name: String,
    pub key_hash: String,
    pub key_prefix: String,
    pub raw_key: Option<String>,
    pub quota_tokens_limit: Option<i64>,
    pub quota_tokens_used: i64,
    pub quota_requests_limit: Option<i64>,
    pub quota_requests_used: i64,
    pub enabled: bool,
    pub created_at: i64,
    pub last_used_at: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderConfig {
    pub provider_id: String,
    pub enabled: bool,
    /// Proxy selection mode across the global TesieCore proxy pool:
    /// - `"all"`: use all external proxies in the global pool (auto-falls back to direct if pool is empty)
    /// - `"selected"`: use only proxies listed in `selected_proxy_ids` (0 selected => direct)
    /// - `"warp_only"`: only `WARP_IPV6_*` unlimited-egress nodes (never direct)
    /// - `"pool_excluding_warp"`: external pool without WARP nodes (never direct; direct only if empty)
    /// - `"warp_with_direct"`: WARP nodes plus the DIRECT outbound last
    /// - `"none"` / `"direct"`: direct host egress only (no proxy)
    pub proxy_mode: String,
    #[serde(default)]
    pub selected_proxy_ids: Vec<String>,
    pub window_duration_ms: i64,
    pub max_requests_per_window: Option<i64>,
    pub max_tokens_per_window: Option<i64>,
    pub session_ttl_ms: i64,
    /// Default thinking level when caller does not specify one:
    /// `"auto"` | `"none"` | `"minimal"` | `"low"` | `"medium"` | `"high"` | `"xhigh"` | `"max"`
    #[serde(default = "default_thinking_level")]
    pub thinking_level: String,
    /// Max relay attempts per provider request before failing over/exhausting (default: 5).
    #[serde(default)]
    pub max_attempts: Option<usize>,
    /// Whether background quota probes are enabled for this provider.
    #[serde(default = "default_true")]
    pub probe_enabled: bool,
    /// Background probe interval in seconds (default `30`, clamped `5..=86400`).
    #[serde(default = "default_probe_interval_sec")]
    pub probe_interval_sec: i64,
    /// Multi-IP / multi-account / multi-key routing order (`"fallback"` | `"round-robin"` | `"random"`).
    #[serde(default)]
    pub routing_strategy: String,
    /// Consecutive selections served by one candidate before `round-robin` advances
    /// (default `1`; clamped `1..=1000`). Ignored by `fallback` / `random`.
    #[serde(default = "default_routing_sticky_requests")]
    pub routing_sticky_requests: usize,
    /// Per-provider slice of the WARP pool: use only `WARP_IPV6_1..=N`.
    /// `None` = the whole pool. Lets one provider take 32 exits while another
    /// takes 8, instead of the global `warp_pool_size` applying to everyone.
    #[serde(default)]
    pub warp_pool_slice: Option<usize>,
    pub updated_at: i64,
}

pub fn default_routing_sticky_requests() -> usize {
    1
}

pub const MIN_ROUTING_STICKY_REQUESTS: usize = 1;
pub const MAX_ROUTING_STICKY_REQUESTS: usize = 1000;

pub const MIN_WARP_POOL_SLICE: usize = 1;
pub const MAX_WARP_POOL_SLICE: usize = MAX_WARP_POOL_SIZE;

/// Bounds on the global WARP pool. Each registration yields its own IPv6
/// /64 (and therefore its own quota bucket), so the ceiling is set by how
/// many distinct registration egress paths you can route through.
pub const MIN_WARP_POOL_SIZE: i64 = 1;
pub const MAX_WARP_POOL_SIZE: usize = 4096;

/// Normalizes a per-provider WARP slice: `<= 0` clears it (use the whole
/// pool), otherwise clamp to `1..=512`.
pub fn normalize_warp_pool_slice(raw: i64) -> Option<usize> {
    (raw > 0).then(|| (raw as usize).clamp(MIN_WARP_POOL_SLICE, MAX_WARP_POOL_SLICE))
}

pub fn normalize_routing_sticky_requests(raw: usize) -> usize {
    raw.clamp(MIN_ROUTING_STICKY_REQUESTS, MAX_ROUTING_STICKY_REQUESTS)
}

/// Applies a provider's proxy-selection mode to an already-loaded pool.
/// Single source of truth shared by the store resolver
/// (`ProxiesRepo::list_for_provider_config`) and the admin handlers, which
/// load the pool once and derive every provider view from it.
///
/// Modes: `direct`/`none`, `selected` (fall back to direct when nothing
/// selected matches), `warp_only` (never direct), `pool_excluding_warp`
/// (falls back to direct only when the non-WARP pool is empty),
/// `warp_with_direct` (WARP egress plus DIRECT last), legacy
/// `pool_strict` / `pool_with_direct`, and `all` (default).
pub fn proxies_for_mode(
    pool: &[ProxyNode],
    mode: &str,
    selected_proxy_ids: &[String],
    warp_pool_slice: Option<usize>,
) -> Vec<ProxyNode> {
    let warp_ok = |p: &ProxyNode| match (p.warp_egress_index(), warp_pool_slice) {
        (Some(idx), Some(limit)) => idx <= limit,
        (Some(_), None) => true,
        (None, _) => false,
    };
    let direct_nodes: Vec<ProxyNode> = pool
        .iter()
        .filter(|p| p.enabled && p.is_direct)
        .cloned()
        .collect();
    let external: Vec<ProxyNode> = pool
        .iter()
        .filter(|p| p.enabled && !p.is_direct)
        .cloned()
        .collect();

    match mode {
        "direct" | "none" => direct_nodes,
        "selected" => {
            if selected_proxy_ids.is_empty() {
                return direct_nodes;
            }
            let wanted: std::collections::HashSet<&str> =
                selected_proxy_ids.iter().map(String::as_str).collect();
            let selected: Vec<ProxyNode> = external
                .into_iter()
                .filter(|p| wanted.contains(p.id.as_str()))
                .collect();
            if selected.is_empty() {
                direct_nodes
            } else {
                selected
            }
        }
        "warp_only" | "warp" => external.into_iter().filter(warp_ok).collect(),
        "pool_excluding_warp" | "no_warp" => {
            let non_warp: Vec<ProxyNode> = external
                .into_iter()
                .filter(|p| !p.is_warp_egress())
                .collect();
            if non_warp.is_empty() {
                direct_nodes
            } else {
                non_warp
            }
        }
        "warp_with_direct" => {
            let mut out: Vec<ProxyNode> = external.into_iter().filter(warp_ok).collect();
            out.extend(direct_nodes);
            out
        }
        "pool_strict" => external
            .into_iter()
            .filter(|p| !p.is_warp_egress() || warp_ok(p))
            .collect(),
        "pool_with_direct" | "pool" => pool
            .iter()
            .filter(|p| p.enabled && (!p.is_warp_egress() || warp_ok(p)))
            .cloned()
            .collect(),
        // Default / "all": the slice still bounds this provider's WARP share.
        _ => {
            let filtered: Vec<ProxyNode> = external
                .into_iter()
                .filter(|p| !p.is_warp_egress() || warp_ok(p))
                .collect();
            if filtered.is_empty() {
                direct_nodes
            } else {
                filtered
            }
        }
    }
}

/// Index offset into a candidate list for `round-robin` routing that keeps
/// `sticky_requests` consecutive selections on the same candidate before advancing.
pub fn sticky_round_robin_offset(counter: usize, len: usize, sticky_requests: usize) -> usize {
    if len == 0 {
        return 0;
    }
    (counter / normalize_routing_sticky_requests(sticky_requests)) % len
}

/// Window duration and max requests per window for anonymous per-IP providers.
pub fn anonymous_ip_limits_for(provider_id: &str) -> Option<(i64, Option<i64>)> {
    match provider_id.trim().to_ascii_lowercase().as_str() {
        "ovh" => Some((60_000, Some(2))),
        "kilocode" => Some((3_600_000, Some(200))),
        _ => None,
    }
}

pub fn default_routing_strategy_for(provider_id: &str) -> &'static str {
    if provider_id.eq_ignore_ascii_case("opencode")
        || provider_id.eq_ignore_ascii_case("ovh")
        || provider_id.eq_ignore_ascii_case("kilocode")
        || provider_id.eq_ignore_ascii_case("openai")
        || provider_id.eq_ignore_ascii_case("codex")
        || provider_id.eq_ignore_ascii_case("freebuff")
        || provider_id.eq_ignore_ascii_case("freecode")
    {
        "round-robin"
    } else {
        "fallback"
    }
}

pub fn normalize_routing_strategy(raw: &str, default_for_provider: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "round-robin" | "round_robin" | "rr" => "round-robin".to_string(),
        "random" | "rand" => "random".to_string(),
        "fallback" | "smart_fallback" | "smart-fallback" => "fallback".to_string(),
        _ => match default_for_provider.trim().to_ascii_lowercase().as_str() {
            "round-robin" | "round_robin" | "rr" => "round-robin".to_string(),
            "random" | "rand" => "random".to_string(),
            _ => "fallback".to_string(),
        },
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CustomProvider {
    pub id: String,
    pub name: String,
    pub prefix: String,
    /// `"openai"` | `"anthropic"`
    pub protocol: String,
    /// `"chat"` (`/chat/completions`) | `"responses"` (`/responses`) | `"messages"` (`/messages`)
    pub api_type: String,
    pub base_url: String,
    #[serde(default)]
    pub api_keys: Vec<String>,
    #[serde(default)]
    pub models: Vec<String>,
    #[serde(default)]
    pub custom_headers: std::collections::BTreeMap<String, String>,
    pub favicon_url: Option<String>,
    pub color: String,
    pub enabled: bool,
    pub created_at: i64,
    pub updated_at: i64,
}

/// A named rotation group for gateway model dispatch (Track D).
///
/// Configured through the raw `settings` key `rotation_groups` (a JSON array
/// of these) and read per-request by the gateway handler, so edits take effect
/// without a restart. When a request's model matches `alias`, the gateway
/// walks `order` (skipping models currently paused after a failure) and
/// dispatches each in turn until one succeeds. Parsing is lenient: a
/// malformed `order` (non-array, or with non-string members) degrades to the
/// valid members only instead of failing the whole array.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RotationGroup {
    pub alias: String,
    #[serde(default, deserialize_with = "rotation_order")]
    pub order: Vec<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn rotation_order<'de, D>(deserializer: D) -> std::result::Result<Vec<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(match value {
        serde_json::Value::Array(items) => items
            .into_iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect(),
        _ => Vec::new(),
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ComboRecord {
    pub id: String,
    pub name: String,
    /// `"fallback"` | `"round-robin"` | `"random"`
    pub strategy: String,
    pub models: Vec<String>,
    pub enabled: bool,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UsageLogInput {
    pub request_id: String,
    pub api_key_id: Option<String>,
    pub provider_id: String,
    pub model: String,
    pub proxy_name: String,
    pub egress_ip: Option<String>,
    pub status_code: i64,
    pub prompt_tokens: i64,
    pub cached_tokens: i64,
    pub completion_tokens: i64,
    pub total_tokens: i64,
    pub latency_ms: i64,
    pub ttft_ms: Option<i64>,
    pub tokens_per_sec: Option<f64>,
    pub error_kind: Option<String>,
    pub error_detail: Option<String>,
    pub upstream_url: Option<String>,
    pub attempt_count: i64,
    pub attempt_trace: Option<String>,
    pub session_id: Option<String>,
    pub wire_format: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UsageLogRecord {
    pub id: i64,
    pub request_id: String,
    pub api_key_id: Option<String>,
    pub provider_id: String,
    pub model: String,
    pub proxy_name: String,
    pub egress_ip: Option<String>,
    pub status_code: i64,
    pub prompt_tokens: i64,
    pub cached_tokens: i64,
    pub completion_tokens: i64,
    pub total_tokens: i64,
    pub latency_ms: i64,
    pub ttft_ms: Option<i64>,
    pub tokens_per_sec: Option<f64>,
    pub error_kind: Option<String>,
    pub error_detail: Option<String>,
    pub upstream_url: Option<String>,
    pub attempt_count: i64,
    pub attempt_trace: Option<String>,
    pub session_id: Option<String>,
    pub wire_format: Option<String>,
    pub created_at: i64,
}

pub const DEFAULT_PROXY_TEST_URL: &str = "https://www.gstatic.com/generate_204";

fn default_proxy_test_url() -> String {
    DEFAULT_PROXY_TEST_URL.to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GatewaySettings {
    pub strict_proxy_mode: bool,
    pub default_free_ip_window_ms: i64,
    pub default_free_ip_max_requests: Option<i64>,
    pub default_free_ip_max_tokens: Option<i64>,
    pub session_ttl_ms: i64,
    pub proxy_test_interval_sec: u64,
    #[serde(default = "default_proxy_test_url")]
    pub proxy_test_url: String,
    pub exhaustive_failover: bool,
    pub response_cache_enabled: bool,
    pub response_cache_ttl_sec: i64,
    pub response_cache_max_entries: i64,
    pub log_retention_days: Option<i64>,
    pub log_max_entries: Option<i64>,
    /// Public model name -> upstream ID mapping. Requests using a public alias are
    /// routed to the upstream ID; responses echo the public alias.
    pub model_aliases: HashMap<String, String>,
    /// Automatically publish routable `*-free` models without the `-free` suffix
    /// (when the name is not reserved or already a known upstream ID).
    pub strip_free_suffix: bool,
    /// Optional path to a file that mirrors structured log records to disk.
    /// Empty disables file logging. Relative paths resolve beside the configuration.
    pub log_file_path: String,
    /// Enable the anonymous WARP IPv6 egress pool (userspace WireGuard nodes).
    #[serde(default)]
    pub warp_enabled: bool,
    /// Number of distinct WARP /64 egress endpoints to register (1-32).
    #[serde(default = "default_warp_pool_size")]
    pub warp_pool_size: i64,
    /// Optional SOCKS5 `host:port` relay for WARP's UDP handshake.
    #[serde(default)]
    pub warp_socks_udp_relay: String,
    /// Rotation groups for gateway model dispatch. Persisted through the raw
    /// `settings` key `rotation_groups` (see [`RotationGroup`]); the gateway
    /// handler reads the raw key per request so config reloads apply
    /// immediately. Empty (the default) disables rotation groups entirely.
    #[serde(default)]
    pub rotation_groups: Vec<RotationGroup>,
}

fn default_warp_pool_size() -> i64 {
    4
}

impl Default for GatewaySettings {
    fn default() -> Self {
        Self {
            strict_proxy_mode: false,
            default_free_ip_window_ms: 3_600_000,
            default_free_ip_max_requests: None,
            default_free_ip_max_tokens: None,
            session_ttl_ms: 14_400_000,
            proxy_test_interval_sec: 15,
            proxy_test_url: default_proxy_test_url(),
            exhaustive_failover: true,
            response_cache_enabled: true,
            response_cache_ttl_sec: 86_400,
            response_cache_max_entries: 5_000,
            log_retention_days: Some(30),
            log_max_entries: Some(25_000),
            model_aliases: HashMap::new(),
            strip_free_suffix: false,
            log_file_path: String::new(),
            warp_enabled: false,
            warp_pool_size: default_warp_pool_size(),
            warp_socks_udp_relay: String::new(),
            rotation_groups: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResponseCacheRecord {
    pub cache_key: String,
    pub model: String,
    pub source_format: String,
    pub response_payload: String,
    pub prompt_tokens: i64,
    pub completion_tokens: i64,
    pub total_tokens: i64,
    pub created_at: i64,
    pub expires_at: i64,
    pub hit_count: i64,
    pub last_hit_at: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ResponseCacheStats {
    pub total_entries: i64,
    pub hit_count: i64,
    pub miss_count: i64,
    pub tokens_saved: i64,
    pub memory_entries: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MultimodalBridgeConfig {
    pub vision_enabled: bool,
    pub vision_model: Option<String>,
    pub vision_mode: String,
    pub vision_prompt: Option<String>,
    pub audio_enabled: bool,
    pub audio_model: Option<String>,
    pub audio_prompt: Option<String>,
}

impl Default for MultimodalBridgeConfig {
    fn default() -> Self {
        Self {
            vision_enabled: false,
            vision_model: None,
            vision_mode: "standard".to_string(),
            vision_prompt: None,
            audio_enabled: false,
            audio_model: None,
            audio_prompt: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BridgeEvent {
    pub transcriber_provider: String,
    pub target_provider: String,
    pub transcriber_model: String,
    pub target_model: String,
    pub kind: String,
    pub timestamp_ms: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BridgeStats {
    pub total_transcriptions: u64,
    pub images_transcribed: u64,
    pub audio_transcribed: u64,
    pub last_event: Option<BridgeEvent>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AntigravityMitmConfig {
    pub enabled: bool,
    pub default_target_model: Option<String>,
    pub model_aliases: std::collections::HashMap<String, String>,
}

impl Default for AntigravityMitmConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            default_target_model: None,
            model_aliases: std::collections::HashMap::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ModelOverride {
    pub provider_id: String,
    pub model_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_length: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_input_tokens: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vision: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call: Option<bool>,
    pub updated_at: i64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sticky_round_robin_holds_each_candidate_for_sticky_requests() {
        let offsets: Vec<usize> = (0..8).map(|i| sticky_round_robin_offset(i, 4, 2)).collect();
        assert_eq!(offsets, vec![0, 0, 1, 1, 2, 2, 3, 3]);

        let single: Vec<usize> = (0..4).map(|i| sticky_round_robin_offset(i, 4, 1)).collect();
        assert_eq!(single, vec![0, 1, 2, 3]);
    }

    #[test]
    fn rotation_group_parses_leniently() {
        let v: Vec<RotationGroup> = serde_json::from_str(
            r#"[{"alias":"sota","order":["openai/gpt-5","deepseek-v4-flash-free"]},{"alias":"bad","order":"nope"},{"alias":"sweet","order":["kimi-k2"]}]"#,
        )
        .unwrap();
        assert_eq!(v.len(), 3);
        assert_eq!(v[0].alias, "sota");
        assert_eq!(v[0].order, vec!["openai/gpt-5", "deepseek-v4-flash-free"]);
        assert!(v[0].enabled);
        assert!(v[1].order.is_empty(), "non-array order drops to empty");
        assert!(GatewaySettings::default().rotation_groups.is_empty());
    }

    #[test]
    fn sticky_requests_are_clamped_and_zero_length_is_safe() {
        assert_eq!(
            normalize_routing_sticky_requests(0),
            MIN_ROUTING_STICKY_REQUESTS
        );
        assert_eq!(
            normalize_routing_sticky_requests(99_999),
            MAX_ROUTING_STICKY_REQUESTS
        );
        assert_eq!(sticky_round_robin_offset(7, 0, 3), 0);
    }
}
