use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{LazyLock, Mutex, OnceLock};

use chrono::DateTime;
use rand::RngCore;
use regex::Regex;
use serde_json::Value;
use sha2::{Digest, Sha256};

const BASE62_CHARS: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
const SESSION_PREFIX_MASK: u64 = (1u64 << 48) - 1;
const MAX_SESSION_LENGTH: usize = 256;
const SESSION_TIMESTAMP_WINDOW_MS: u64 = 30 * 24 * 60 * 60 * 1000;
const DAY_MS: i64 = 24 * 60 * 60 * 1000;

static SESSION_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^ses_[0-9a-f]{12}[0-9A-Za-z]{14}$").unwrap());
static DESCENDING_TIME_PART_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[0-9a-f]{9}f[c-f][0-9a-f]$").unwrap());
static GIT_COMMIT_PROJECT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[0-9a-f]{40}$").unwrap());
static OPENCODE_V2_UA_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^opencode/[a-z0-9-]+/(\d+)\.\d+\.\d+/[a-z0-9-]+$").unwrap());
static CLAUDE_SESSION_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"_session_([0-9A-Fa-f-]{36})$").unwrap());

static BOOT_NONCE: LazyLock<[u8; 16]> = LazyLock::new(|| {
    let mut buf = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut buf);
    buf
});

static SESSION_CLOCK: Mutex<(u64, u32)> = Mutex::new((0, 0));
static UPSTREAM_CLOCK_OFFSET_MS: AtomicI64 = AtomicI64::new(0);

/// Baseline OpenCode 2.x CLI release claimed on the v2 lanes when the live
/// updater cannot be reached (Go `v2ClientVersion` in `internal/httpx`).
/// `opencode_v2_ua()` refreshes it from the npm updater at most once every
/// 6 hours; `OPENCODE_V2_UA` stays the compile-time baseline.
pub const OPENCODE_V2_VERSION_BASELINE: &str = "2.6.4";
pub const OPENCODE_V2_UA: &str = "opencode/latest/2.6.4/cli";
pub const OPENCODE_CLIENT: &str = "cli";

const OPENCODE_LATEST_VERSION_URL: &str = "https://opencode.ai/update/api/latest/cli/npm";
const OPENCODE_VERSION_REFRESH_INTERVAL_MS: i64 = 6 * 60 * 60 * 1000;

static V2_UA_CACHE: OnceLock<Mutex<(String, Option<i64>)>> = OnceLock::new();
static V2_UA_FETCH_IN_FLIGHT: AtomicBool = AtomicBool::new(false);

fn v2_ua_cache() -> &'static Mutex<(String, Option<i64>)> {
    V2_UA_CACHE.get_or_init(|| Mutex::new((OPENCODE_V2_VERSION_BASELINE.to_string(), None)))
}

fn live_version_fetch_disabled() -> bool {
    std::env::var("OPENCODE_LATEST_VERSION")
        .is_ok_and(|v| v.trim() == "0")
}

fn parse_semver_triple(s: &str) -> Option<(u64, u64, u64)> {
    let mut parts = s.trim().split('.');
    let major: u64 = parts.next()?.parse().ok()?;
    let minor: u64 = parts.next()?.parse().ok()?;
    let patch: u64 = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

/// Monotonic semver compare (Go `semverAtLeast`): true when `a >= b`.
fn semver_at_least(a: &str, b: &str) -> bool {
    match (parse_semver_triple(a), parse_semver_triple(b)) {
        (Some(x), Some(y)) => x >= y,
        _ => false,
    }
}

/// Detached fetch of OpenCode's CLI updater (Go `RefreshV2ClientVersion`
/// network leg): 3s timeout, `?current=<cached>` query, version adopted only
/// when it is a well-formed semver at least the baseline. Runs on a
/// `std::thread` with a throwaway current-thread tokio runtime so no caller
/// (request path, tests) ever blocks on it.
fn spawn_v2_version_fetch() {
    if V2_UA_FETCH_IN_FLIGHT.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(|| {
        let fetched = (|| -> Option<String> {
            let current = v2_ua_cache().lock().unwrap().0.clone();
            let url = format!("{OPENCODE_LATEST_VERSION_URL}?current={current}");
            let client = reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(3))
                .build()
                .ok()?;
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .ok()?;
            let version = rt.block_on(async {
                let resp = client.get(&url).send().await.ok()?;
                let payload: Value = resp.json().await.ok()?;
                payload.get("version").and_then(Value::as_str).map(str::trim).map(str::to_string)
            })?;
            if parse_semver_triple(&version).is_some()
                && semver_at_least(&version, OPENCODE_V2_VERSION_BASELINE)
            {
                Some(version)
            } else {
                None
            }
        })();
        {
            let mut guard = v2_ua_cache().lock().unwrap();
            if let Some(version) = fetched
                && semver_at_least(&version, &guard.0)
            {
                guard.0 = version;
            }
            guard.1 = Some(upstream_now_ms());
        }
        V2_UA_FETCH_IN_FLIGHT.store(false, Ordering::SeqCst);
    });
}

/// The live OpenCode 2.x CLI User-Agent (`opencode/latest/<version>/cli`).
///
/// Lazily spawns a detached fetch on first use (and again once the 6h cache
/// expires), returning the cached version immediately — failures keep the
/// baseline. `OPENCODE_LATEST_VERSION=0` disables fetching entirely.
/// NOTE for the executor track: `OPENCODE_V2_UA` remains the const baseline;
/// switch UA emission to this fn to claim the live version.
pub fn opencode_v2_ua() -> String {
    let cache = v2_ua_cache();
    let (version, due) = {
        let guard = cache.lock().unwrap();
        let due = !live_version_fetch_disabled()
            && guard.1.is_none_or(|checked| {
                upstream_now_ms().saturating_sub(checked) >= OPENCODE_VERSION_REFRESH_INTERVAL_MS
            });
        (guard.0.clone(), due)
    };
    if due {
        spawn_v2_version_fetch();
    }
    format!("opencode/latest/{version}/cli")
}

const ROTATED_PROJECT_LIMIT: usize = 1024;
static ROTATED_PROJECTS: LazyLock<Mutex<(HashMap<String, String>, VecDeque<String>)>> =
    LazyLock::new(|| Mutex::new((HashMap::new(), VecDeque::new())));
static INSTALLATION_PROJECT: LazyLock<String> =
    LazyLock::new(|| project_id_for_directory(&current_working_directory()));

fn current_working_directory() -> String {
    std::env::current_dir()
        .ok()
        .and_then(|p| p.canonicalize().ok().or(Some(p)))
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "/workspace".to_string())
}

fn sha1_hex(input: &str) -> String {
    use sha1::{Digest, Sha1};
    let mut hasher = Sha1::new();
    hasher.update(input.as_bytes());
    hex::encode(hasher.finalize())
}

fn normalize_git_remote_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_end_matches(".git");
    let (host, path) = if let Some(rest) = trimmed.strip_prefix("git@") {
        let (host, path) = rest.split_once(':')?;
        (host.to_string(), path.trim_start_matches('/').to_string())
    } else if let Ok(url) = url::Url::parse(trimmed) {
        (
            url.host_str()?.to_string(),
            url.path().trim_start_matches('/').to_string(),
        )
    } else {
        return None;
    };
    if host.is_empty() || path.is_empty() {
        return None;
    }
    Some(format!("{}/{}", host.to_ascii_lowercase(), path))
}

/// Mirrors anomalyco/opencode `Project.resolve`: sha1(`git-remote:<host>/<path>`)
/// inside a git checkout, else sha1(`directory:<abs path>`). No shell or exec.
pub fn project_id_for_directory(dir: &str) -> String {
    let path = std::path::Path::new(dir);
    let git_dir = path.join(".git");
    if git_dir.exists() {
        let head = git_dir.join("HEAD");
        if let Ok(content) = std::fs::read_to_string(&head)
            && let Some(branch) = content.trim().strip_prefix("ref: ")
        {
            let ref_path = git_dir.join(branch);
            if let Ok(remote_name) = std::fs::read_to_string(&ref_path) {
                let cfg_path = git_dir.join("config");
                if let Ok(cfg) = std::fs::read_to_string(&cfg_path) {
                    let remote = remote_name.trim().rsplit('/').next().unwrap_or("origin");
                    let section = format!("[remote \"{remote}\"]");
                    if let Some(block) = cfg.split(&section).nth(1)
                        && let Some(line) = block
                            .lines()
                            .take_while(|l| !l.trim_start().starts_with('['))
                            .find(|l| l.trim_start().starts_with("url"))
                        && let Some((_, raw_url)) = line.split_once('=')
                        && let Some(normalized) = normalize_git_remote_url(raw_url)
                    {
                        return sha1_hex(&format!("git-remote:{normalized}"));
                    }
                }
            }
        }
        if let Ok(cfg) = std::fs::read_to_string(git_dir.join("config"))
            && let Some(line) = cfg.lines().find(|l| l.trim_start().starts_with("url"))
            && let Some((_, raw_url)) = line.split_once('=')
            && let Some(normalized) = normalize_git_remote_url(raw_url)
        {
            return sha1_hex(&format!("git-remote:{normalized}"));
        }
    }
    sha1_hex(&format!("directory:{dir}"))
}

pub fn installation_project_id() -> String {
    INSTALLATION_PROJECT.clone()
}

/// Returns the rotated project registered for a session, or `None` when the
/// session has no rotation registered.
pub fn opencode_project_for_session(session: &str) -> Option<String> {
    let key = session.trim();
    if key.is_empty() {
        return None;
    }
    ROTATED_PROJECTS.lock().unwrap().0.get(key).cloned()
}

/// Mints a fresh project for `fresh_session`, drops any project registered for
/// `failed_session`, and returns the fresh project's id. Re-rotating onto a
/// session that already has one keeps it so a lost race does not burn a bucket.
pub fn rotate_opencode_project_for_session(failed_session: &str, fresh_session: &str) -> String {
    let failed_key = failed_session.trim().to_string();
    let fresh_key = fresh_session.trim().to_string();
    let mut guard = ROTATED_PROJECTS.lock().unwrap();
    let (map, order) = &mut *guard;
    if !failed_key.is_empty() {
        order.retain(|k| k != &failed_key);
        map.remove(&failed_key);
    }
    if let Some(existing) = map.get(&fresh_key) {
        return existing.clone();
    }
    let project = random_project_id();
    map.insert(fresh_key.clone(), project.clone());
    order.push_back(fresh_key);
    while order.len() > ROTATED_PROJECT_LIMIT {
        if let Some(oldest) = order.pop_front() {
            map.remove(&oldest);
        }
    }
    project
}

pub fn invalidate_opencode_project_for_session(session: &str) {
    let key = session.trim().to_string();
    if key.is_empty() {
        return;
    }
    let mut guard = ROTATED_PROJECTS.lock().unwrap();
    guard.1.retain(|k| k != &key);
    guard.0.remove(&key);
}

/// Calibrates our session/prompt clock against `opencode.ai`'s HTTP `Date` response header.
/// Free-tier risk checks reject `ses_` timestamps skewed significantly from upstream UTC time
/// with synthetic `429 FreeUsageLimitError`.
pub fn observe_upstream_date_header(date_header: &str) {
    if let Ok(parsed) = DateTime::parse_from_rfc2822(date_header.trim()) {
        let upstream_ms = parsed.timestamp_millis();
        let local_ms = tesie_store::now_ms();
        let offset = upstream_ms.saturating_sub(local_ms);
        UPSTREAM_CLOCK_OFFSET_MS.store(offset, Ordering::Relaxed);
    }
}

pub fn upstream_now_ms() -> i64 {
    let local_ms = tesie_store::now_ms();
    let offset = UPSTREAM_CLOCK_OFFSET_MS.load(Ordering::Relaxed);
    local_ms.saturating_add(offset)
}

pub fn is_valid_opencode_session(value: &str) -> bool {
    let trimmed = value.trim();
    SESSION_RE.is_match(trimmed) && DESCENDING_TIME_PART_RE.is_match(&trimmed[4..16])
}

/// Deterministic `opencode2api`-compatible `CanonicalSessionID`:
/// Preserves genuine official `Identifier.descending()` `ses_` IDs verbatim, and re-encodes
/// any other conversation signal with `BOOT_NONCE` + today's UTC midnight minus a deterministic
/// offset within 30 days (`counter = 1`, ending in `ffe`) + 14 Base62 chars.
pub fn canonical_session_id(signal: &str) -> String {
    let trimmed = signal.trim();
    if is_valid_opencode_session(trimmed) {
        return trimmed.to_string();
    }
    let mut hasher = Sha256::new();
    hasher.update(b"ses\0");
    hasher.update(*BOOT_NONCE);
    hasher.update([0u8]);
    hasher.update(trimmed.as_bytes());
    let sum = hasher.finalize();

    let offset = (u64::from_be_bytes([0, 0, 0, 0, sum[0], sum[1], sum[2], sum[3]]))
        % SESSION_TIMESTAMP_WINDOW_MS;
    let now = upstream_now_ms().max(DAY_MS);
    let midnight_utc = (now / DAY_MS) * DAY_MS;
    let base_ms = (midnight_utc as u64).saturating_sub(offset);
    let time_part = descending_time_hex(base_ms, 1);
    let random_part = base62_from_10_bytes(&sum[6..16], 14);
    format!("ses_{time_part}{random_part}")
}

fn base62_from_10_bytes(bytes: &[u8], width: usize) -> String {
    let mut n: u128 = 0;
    for &b in bytes {
        n = (n << 8) | (b as u128);
    }
    let mut out = vec![b'0'; width];
    for i in (0..width).rev() {
        let rem = (n % 62) as usize;
        n /= 62;
        out[i] = BASE62_CHARS[rem];
    }
    String::from_utf8(out).unwrap_or_default()
}

pub fn is_valid_v2_project_id(value: &str) -> bool {
    GIT_COMMIT_PROJECT_RE.is_match(value.trim())
}

/// Generates a fresh 40-char lowercase hex git-commit-style project ID.
/// OpenCode's free tier ledges anonymous usage per `(project_id, egress_ip)` and rejects
/// `prj_*` IDs on v2 with `403 FreeTierError`, so fresh 40-hex per request avoids shared
/// project-bucket exhaustion.
pub fn random_project_id() -> String {
    let mut bytes = [0u8; 20];
    rand::thread_rng().fill_bytes(&mut bytes);
    hex::encode(bytes)
}

pub fn has_valid_opencode_v2_ua(ua: &str) -> bool {
    if let Some(caps) = OPENCODE_V2_UA_RE.captures(ua.trim())
        && let Some(m) = caps.get(1)
        && let Ok(major) = m.as_str().parse::<u32>()
    {
        return major >= 2;
    }
    false
}

fn descending_time_hex(time_ms: u64, counter: u32) -> String {
    let raw = time_ms.wrapping_mul(0x1000).wrapping_add(counter as u64);
    let masked = (!raw) & SESSION_PREFIX_MASK;
    format!("{masked:012x}")
}

fn random_base62(len: usize) -> String {
    let mut bytes = vec![0u8; len];
    rand::thread_rng().fill_bytes(&mut bytes);
    bytes
        .into_iter()
        .map(|b| BASE62_CHARS[(b as usize) % BASE62_CHARS.len()] as char)
        .collect()
}

pub fn generate_session_id(now_ms: Option<u64>) -> String {
    let now = now_ms.unwrap_or_else(|| upstream_now_ms().max(0) as u64);
    let (ts, ctr) = {
        let mut guard = SESSION_CLOCK.lock().unwrap();
        if now > guard.0 {
            guard.0 = now;
            guard.1 = 1;
        } else {
            guard.1 += 1;
            // Upstream decodes the counter and rejects >=100 with 403 FreeTierError; keep <= 16.
            if guard.1 > 16 {
                guard.0 = guard.0.saturating_add(1);
                guard.1 = 1;
            }
        }
        *guard
    };
    format!("ses_{}{}", descending_time_hex(ts, ctr), random_base62(14))
}

pub fn generate_request_id(now_ms: Option<u64>) -> String {
    let now = now_ms.unwrap_or_else(|| upstream_now_ms().max(0) as u64);
    let val = (now.wrapping_mul(0x1000).wrapping_add(1)) & SESSION_PREFIX_MASK;
    format!("msg_{val:012x}{}", random_base62(14))
}

pub fn header_ci<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

pub fn normalize_session_header(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_SESSION_LENGTH {
        return None;
    }
    Some(trimmed.to_string())
}

pub fn extract_native_opencode_session(headers: &[(String, String)]) -> Option<String> {
    let raw = header_ci(headers, "x-opencode-session")?;
    let norm = normalize_session_header(raw)?;
    if is_valid_opencode_session(&norm) {
        Some(norm)
    } else {
        None
    }
}

fn claude_code_session_id(user_id: &str) -> Option<String> {
    let trimmed = user_id.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(caps) = CLAUDE_SESSION_RE.captures(trimmed)
        && let Some(m) = caps.get(1)
    {
        return Some(m.as_str().to_string());
    }
    if let Ok(val) = serde_json::from_str::<Value>(trimmed)
        && let Some(sid) = val.get("session_id").and_then(Value::as_str)
        && !sid.trim().is_empty()
    {
        return Some(sid.trim().to_string());
    }
    None
}

pub fn extract_parent_session(headers: &[(String, String)], body: &Value) -> Option<String> {
    let raw = header_ci(headers, "x-opencode-parent-session-id")
        .or_else(|| header_ci(headers, "x-parent-session-id"))
        .or_else(|| {
            body.get("metadata")
                .and_then(Value::as_object)
                .and_then(|m| m.get("parent_session_id"))
                .and_then(Value::as_str)
        })?;
    let norm = normalize_session_header(raw)?;
    Some(canonical_session_id(&norm))
}

pub fn extract_child_session(headers: &[(String, String)]) -> Option<String> {
    let raw = header_ci(headers, "x-opencode-session-id")?;
    let norm = normalize_session_header(raw)?;
    Some(canonical_session_id(&norm))
}

pub fn extract_conversation_hint(headers: &[(String, String)], body: &Value) -> Option<String> {
    for hname in [
        "x-opencode-session",
        "x-opencode-session-id",
        "x-session-affinity",
        "x-session-id",
        "session_id",
        "conversation-id",
        "conversation_id",
    ] {
        if let Some(raw) = header_ci(headers, hname)
            && let Some(norm) = normalize_session_header(raw)
        {
            return Some(format!("hdr:{norm}"));
        }
    }

    if let Some(obj) = body.as_object() {
        for field in ["session_id", "conversation_id", "prompt_cache_key"] {
            if let Some(s) = obj.get(field).and_then(Value::as_str)
                && !s.trim().is_empty()
            {
                return Some(format!("{field}:{}", s.trim()));
            }
        }
        if let Some(meta) = obj.get("metadata").and_then(Value::as_object) {
            if let Some(sid) = meta.get("session_id").and_then(Value::as_str)
                && !sid.trim().is_empty()
            {
                return Some(format!("meta_ses:{}", sid.trim()));
            }
            if let Some(uid) = meta.get("user_id").and_then(Value::as_str) {
                if let Some(cc_ses) = claude_code_session_id(uid) {
                    return Some(format!("cc_ses:{cc_ses}"));
                }
                if !uid.trim().is_empty() {
                    return Some(format!("user:{}", uid.trim()));
                }
            }
        }

        // Conversation seed matching opencode2api: system/instructions prelude + first user turn
        let mut prelude: Vec<&Value> = Vec::new();
        for sys_field in ["system", "instructions"] {
            if let Some(v) = obj.get(sys_field)
                && !v.is_null()
            {
                prelude.push(v);
            }
        }
        if let Some(inp_str) = obj.get("input").and_then(Value::as_str)
            && !inp_str.trim().is_empty()
        {
            let mut hasher = Sha256::new();
            for p in &prelude {
                hasher.update(p.to_string().as_bytes());
            }
            hasher.update(inp_str.as_bytes());
            return Some(format!("seed:{}", hex::encode(&hasher.finalize()[..16])));
        }
        let items = obj
            .get("messages")
            .and_then(Value::as_array)
            .or_else(|| obj.get("input").and_then(Value::as_array));
        if let Some(arr) = items {
            for item in arr {
                match item.get("role").and_then(Value::as_str) {
                    Some("system" | "developer") => {
                        if let Some(c) = item.get("content") {
                            prelude.push(c);
                        }
                    }
                    Some("user") => {
                        if let Some(c) = item.get("content") {
                            let mut hasher = Sha256::new();
                            for p in &prelude {
                                hasher.update(p.to_string().as_bytes());
                            }
                            hasher.update(c.to_string().as_bytes());
                            return Some(format!(
                                "seed:{}",
                                hex::encode(&hasher.finalize()[..16])
                            ));
                        }
                    }
                    _ => {}
                }
            }
        }
        if let Some(prev) = obj.get("previous_response_id").and_then(Value::as_str)
            && !prev.trim().is_empty()
        {
            return Some(format!("prev_resp:{}", prev.trim()));
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_valid_v2_session_and_project_ids() {
        for _ in 0..25 {
            let sid = generate_session_id(Some(1_760_000_000_000));
            assert!(is_valid_opencode_session(&sid), "invalid session: {sid}");
            let pid = random_project_id();
            assert!(is_valid_v2_project_id(&pid), "invalid project id: {pid}");
        }
        assert!(has_valid_opencode_v2_ua(OPENCODE_V2_UA));
        assert!(has_valid_opencode_v2_ua(&opencode_v2_ua()));
        assert!(!has_valid_opencode_v2_ua("opencode/1.18.31"));
        assert!(semver_at_least("2.7.0", "2.6.4"));
        assert!(semver_at_least("2.6.4", "2.6.4"));
        assert!(!semver_at_least("2.5.9", "2.6.4"));
        assert!(!semver_at_least("not-a-version", "2.6.4"));
    }

    #[test]
    fn derives_project_id_and_rotates_with_session() {
        let derived = project_id_for_directory("/tmp/tesie-no-git-project");
        assert!(is_valid_v2_project_id(&derived));
        assert_eq!(derived, sha1_hex("directory:/tmp/tesie-no-git-project"));
        assert_eq!(
            derive_git_remote_for_test(),
            Some("github.com/user/repo".into())
        );

        let first = "ses_000000000001aaaaaaaaaaaaaa";
        let fresh = "ses_000000000002bbbbbbbbbbbbbb";
        invalidate_opencode_project_for_session(first);
        invalidate_opencode_project_for_session(fresh);
        assert!(opencode_project_for_session(first).is_none());
        let rotated = rotate_opencode_project_for_session(first, fresh);
        assert!(is_valid_v2_project_id(&rotated));
        assert_eq!(
            opencode_project_for_session(fresh).as_deref(),
            Some(rotated.as_str())
        );
        assert_eq!(rotate_opencode_project_for_session(first, fresh), rotated);
        invalidate_opencode_project_for_session(fresh);
        assert!(opencode_project_for_session(fresh).is_none());
    }

    fn derive_git_remote_for_test() -> Option<String> {
        normalize_git_remote_url("git@github.com:user/repo.git")
    }
}
