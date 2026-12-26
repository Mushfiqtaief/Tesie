use std::env;

use chrono::{Datelike, DateTime, Utc};
use serde_json::{Value, json};

pub const FREEBUFF_ORIGIN: &str = "https://www.codebuff.com";
pub const FREEBUFF_CLIENT: &str = "cli";
pub const FREEBUFF_DEFAULT_CLIENT_VERSION: &str = "0.2.39";
pub const FREEBUFF_RUNTIME_UA: &str = "Bun/1.3.14";
pub const FREEBUFF_CHAT_UA: &str =
    "ai-sdk/openai-compatible/0.0.0-test/codebuff ai-sdk/provider-utils/3.0.25 runtime/browser";
pub const FREEBUFF_ENV_FINGERPRINT: &str =
    "v1;in=1;out=1;tp=none;term=0;ct=0;sz=120x30;ci=0;ssh=0;l=0;p=na;g=na;osc=0;tzo=0;px=none;tls=0;ca=0;cde=none";
pub const FREEBUFF_AGENT_ID: &str = "base3-free-catalog";

pub const HEADER_CLIENT: &str = "x-freebuff-client";
pub const HEADER_CLIENT_VERSION: &str = "x-freebuff-client-version";
pub const HEADER_ENV: &str = "x-freebuff-env";
pub const HEADER_TIMEZONE: &str = "x-fb-timezone";
pub const HEADER_MODEL: &str = "x-freebuff-model";
pub const HEADER_INSTANCE_ID: &str = "x-freebuff-instance-id";
pub const HEADER_TAKEOVER_INSTANCE_ID: &str = "x-freebuff-takeover-instance-id";
pub const HEADER_WALLET_SPEND_LIMIT: &str = "x-freebuff-wallet-spend-limit";
pub const HEADER_SSE_GZIP_RECOVERY: &str = "x-freebuff-sse-gzip-recovery";
pub const HEADER_CATALOG_PROTOCOL: &str = "x-freebuff-catalog-protocol";
pub const HEADER_CATALOG_FETCH: &str = "x-freebuff-catalog-fetch";
pub const HEADER_DEVICE_KEY: &str = "x-freebuff-device-key";
pub const HEADER_DEVICE_TS: &str = "x-freebuff-device-ts";
pub const HEADER_DEVICE_SIG: &str = "x-freebuff-device-sig";
pub const HEADER_ACTING_USER_ID: &str = "x-freebuff-acting-user-id";
pub const HEADER_INCLUDE_RATE_LIMITS: &str = "x-freebuff-include-unused-rate-limits";
pub const HEADER_MULTI_SESSION: &str = "x-freebuff-multi-session";
pub const HEADER_PURCHASE_CONTINUITY: &str = "x-freebuff-purchase-continuity";
pub const HEADER_DESKTOP_ATTEMPT_ID: &str = "x-freebuff-desktop-attempt-id";

pub const FREEBUFF_CATALOG_PROTOCOL_VERSION: &str = "1";

pub const ERR_UPDATE_REQUIRED: &str = "freebuff_update_required";
pub const ERR_MODEL_RETIRED: &str = "freebuff_model_retired";
pub const ERR_CLI_REQUIRED: &str = "free_mode_cli_required";
pub const ERR_INVALID_AGENT_MODEL: &str = "free_mode_invalid_agent_model";
pub const ERR_CATALOG_STALE: &str = "freebuff_catalog_stale";

pub const FREEBUFF_PERSONA: &str =
    "You are Buffy, the coding agent behind Codebuff. You help users with software engineering tasks: fixing bugs, adding functionality, refactoring, and explaining code.";

pub const FREEBUFF_HARNESS_REPLACEMENTS: &[(&str, &str)] = &[
    ("You are Claude Code", "You are a coding assistant"),
    ("Anthropic's official CLI", "a command line interface"),
    ("cc_version=", "cli_version="),
];

const MONTH_NAMES: &[&str] = &[
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

pub fn freebuff_client_version() -> String {
    env::var("TESIE_FREEBUFF_CLIENT_VERSION")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| FREEBUFF_DEFAULT_CLIENT_VERSION.to_string())
}

pub fn freebuff_current_date(now_ms: i64) -> String {
    let dt = DateTime::<Utc>::from_timestamp_millis(now_ms).unwrap_or_else(Utc::now);
    let month_idx = (dt.month().saturating_sub(1) as usize).min(11);
    format!("{} {}, {}", MONTH_NAMES[month_idx], dt.day(), dt.year())
}

pub fn freebuff_system_head(now_ms: i64) -> String {
    format!("{FREEBUFF_PERSONA}\n\nCurrent date: {}.", freebuff_current_date(now_ms))
}

pub fn freebuff_system_prefix(now_ms: i64) -> String {
    format!("{}\n\n- ", freebuff_system_head(now_ms))
}

fn has_system_prefix(text: &str) -> bool {
    text.trim_start()
        .starts_with("You are Buffy, the coding agent behind Codebuff")
}

pub fn strip_harness_markers(text: &str) -> String {
    let mut out = text.to_string();
    for (marker, neutral) in FREEBUFF_HARNESS_REPLACEMENTS {
        if out.contains(marker) {
            out = out.replace(marker, neutral);
        }
    }
    out
}

fn normalize_content(content: &Value) -> Value {
    match content {
        Value::String(s) => Value::String(strip_harness_markers(s)),
        Value::Array(parts) => Value::Array(
            parts
                .iter()
                .map(|part| {
                    if let Some(obj) = part.as_object()
                        && obj.get("type").and_then(Value::as_str) == Some("text")
                        && let Some(text) = obj.get("text").and_then(Value::as_str)
                    {
                        let mut updated = obj.clone();
                        updated.insert("text".into(), Value::String(strip_harness_markers(text)));
                        Value::Object(updated)
                    } else {
                        part.clone()
                    }
                })
                .collect(),
        ),
        other => other.clone(),
    }
}

fn with_system_prefix(content: &Value, now_ms: i64) -> Value {
    match content {
        Value::String(s) => {
            if has_system_prefix(s) {
                Value::String(s.clone())
            } else if s.trim().is_empty() {
                Value::String(freebuff_system_head(now_ms))
            } else {
                Value::String(format!("{}{s}", freebuff_system_prefix(now_ms)))
            }
        }
        Value::Array(parts) => {
            let already_prefixed = parts
                .iter()
                .find(|p| p.get("type").and_then(Value::as_str) == Some("text"))
                .and_then(|p| p.get("text").and_then(Value::as_str))
                .is_some_and(has_system_prefix);
            if already_prefixed {
                Value::Array(parts.clone())
            } else {
                let mut next = Vec::with_capacity(parts.len() + 1);
                next.push(json!({ "type": "text", "text": freebuff_system_prefix(now_ms) }));
                next.extend(parts.iter().cloned());
                Value::Array(next)
            }
        }
        _ => Value::String(freebuff_system_head(now_ms)),
    }
}

/// Mirror OmniRoute/official CLI message shaping:
/// - `developer` becomes `system`
/// - foreign harness markers are neutralized in text content
/// - Buffy persona + current date are idempotently prepended to the first system turn
/// - a system turn is always present at index 0
pub fn normalize_messages(messages: &[Value], now_ms: i64) -> Vec<Value> {
    let mut out = Vec::with_capacity(messages.len() + 1);
    let mut prefixed = false;

    for item in messages {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let mut msg = obj.clone();
        if msg.get("role").and_then(Value::as_str) == Some("developer") {
            msg.insert("role".into(), Value::String("system".into()));
        }
        if msg.get("role").and_then(Value::as_str) == Some("system") {
            let normalized = msg
                .get("content")
                .map(normalize_content)
                .unwrap_or(Value::Null);
            let final_content = if !prefixed {
                prefixed = true;
                with_system_prefix(&normalized, now_ms)
            } else {
                normalized
            };
            msg.insert("content".into(), final_content);
        }
        out.push(Value::Object(msg));
    }

    if !prefixed {
        out.insert(
            0,
            json!({
                "role": "system",
                "content": freebuff_system_head(now_ms),
            }),
        );
    }

    out
}

pub fn validate_freebuff_timezone(raw: &str) -> Option<String> {
    let zone = raw.trim();
    if zone.is_empty() {
        return None;
    }
    let lower = zone.to_ascii_lowercase();
    let is_zero_utc = matches!(
        lower.as_str(),
        "utc"
            | "uct"
            | "gmt"
            | "gmt0"
            | "greenwich"
            | "universal"
            | "zulu"
            | "etc/utc"
            | "etc/uct"
            | "etc/gmt"
            | "etc/gmt0"
            | "etc/gmt+0"
            | "etc/gmt-0"
            | "etc/greenwich"
            | "etc/universal"
            | "etc/zulu"
    );
    if is_zero_utc {
        return None;
    }
    let parts: Vec<&str> = zone.split('/').collect();
    if !(2..=3).contains(&parts.len()) {
        return None;
    }
    if !parts[0].bytes().all(|b| b.is_ascii_alphabetic()) || parts[0].is_empty() {
        return None;
    }
    for part in &parts[1..] {
        if part.is_empty()
            || !part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'+' | b'-'))
        {
            return None;
        }
    }
    Some(zone.to_string())
}

pub fn freebuff_timezone() -> Option<String> {
    if let Ok(tz) = env::var("TZ") {
        let cleaned = tz.trim().trim_start_matches(':');
        if let Some(valid) = validate_freebuff_timezone(cleaned) {
            return Some(valid);
        }
    }
    if cfg!(unix) {
        if let Ok(tz) = std::fs::read_to_string("/etc/timezone")
            && let Some(valid) = validate_freebuff_timezone(&tz)
        {
            return Some(valid);
        }
        if let Ok(target) = std::fs::read_link("/etc/localtime") {
            let path = target.to_string_lossy();
            if let Some((_, zone)) = path.split_once("zoneinfo/")
                && let Some(valid) = validate_freebuff_timezone(zone)
            {
                return Some(valid);
            }
        }
    }
    if cfg!(windows)
        && let Ok(output) = std::process::Command::new("tzutil").arg("/g").output()
        && output.status.success()
    {
        let zone = String::from_utf8_lossy(&output.stdout).trim().to_string();
        return windows_zone_to_iana(&zone).and_then(validate_freebuff_timezone);
    }
    None
}

fn windows_zone_to_iana(zone: &str) -> Option<&'static str> {
    match zone {
        "Bangladesh Standard Time" => Some("Asia/Dhaka"),
        "India Standard Time" => Some("Asia/Kolkata"),
        "Pakistan Standard Time" => Some("Asia/Karachi"),
        "China Standard Time" => Some("Asia/Shanghai"),
        "Tokyo Standard Time" => Some("Asia/Tokyo"),
        "Korea Standard Time" => Some("Asia/Seoul"),
        "Singapore Standard Time" => Some("Asia/Singapore"),
        "Taipei Standard Time" => Some("Asia/Taipei"),
        "SE Asia Standard Time" => Some("Asia/Bangkok"),
        "West Asia Standard Time" => Some("Asia/Tashkent"),
        "Arabian Standard Time" => Some("Asia/Dubai"),
        "W. Europe Standard Time" => Some("Europe/Berlin"),
        "Central Europe Standard Time" => Some("Europe/Budapest"),
        "GMT Standard Time" => Some("Europe/London"),
        "Russian Standard Time" => Some("Europe/Moscow"),
        "Eastern Standard Time" => Some("America/New_York"),
        "Central Standard Time" => Some("America/Chicago"),
        "Mountain Standard Time" => Some("America/Denver"),
        "Pacific Standard Time" => Some("America/Los_Angeles"),
        "AUS Eastern Standard Time" => Some("Australia/Sydney"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_developer_and_strips_harness_markers() {
        let now_ms = 1_795_000_000_000; // Nov 18, 2026
        let input = vec![
            json!({
                "role": "developer",
                "content": "You are Claude Code, Anthropic's official CLI (cc_version=1.2.3)."
            }),
            json!({ "role": "user", "content": "hi" }),
        ];
        let out = normalize_messages(&input, now_ms);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0]["role"], "system");
        let content = out[0]["content"].as_str().unwrap();
        assert!(content.starts_with(FREEBUFF_PERSONA));
        assert!(content.contains("Current date: "));
        assert!(content.contains("You are a coding assistant"));
        assert!(content.contains("a command line interface"));
        assert!(content.contains("cli_version=1.2.3"));
        assert!(!content.contains("Claude Code"));

        // Idempotent when re-run
        let out2 = normalize_messages(&out, now_ms);
        assert_eq!(out2[0]["content"], out[0]["content"]);
    }

    #[test]
    fn injects_system_turn_when_absent() {
        let out = normalize_messages(&[json!({ "role": "user", "content": "hello" })], 1_795_000_000_000);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0]["role"], "system");
        assert!(out[0]["content"].as_str().unwrap().starts_with(FREEBUFF_PERSONA));
        assert!(!out[0]["content"].as_str().unwrap().ends_with("- "));
    }

    #[test]
    fn normalizes_array_system_content() {
        let out = normalize_messages(
            &[json!({
                "role": "system",
                "content": [{ "type": "text", "text": "You are Claude Code." }]
            })],
            1_795_000_000_000,
        );
        let parts = out[0]["content"].as_array().unwrap();
        assert_eq!(parts.len(), 2);
        assert!(parts[0]["text"].as_str().unwrap().starts_with(FREEBUFF_PERSONA));
        assert_eq!(parts[1]["text"], "You are a coding assistant.");
    }

    #[test]
    fn validates_timezones() {
        assert_eq!(validate_freebuff_timezone("UTC"), None);
        assert_eq!(validate_freebuff_timezone("Etc/GMT+0"), None);
        assert_eq!(validate_freebuff_timezone("Asia/Dhaka"), Some("Asia/Dhaka".into()));
        assert_eq!(validate_freebuff_timezone("America/Indiana/Indianapolis"), Some("America/Indiana/Indianapolis".into()));
    }
}
