use chrono::DateTime;
use regex::Regex;
use serde_json::Value;
use std::sync::LazyLock;

use crate::freebuff::protocol::{
    ERR_CLI_REQUIRED, ERR_INVALID_AGENT_MODEL, ERR_MODEL_RETIRED, ERR_UPDATE_REQUIRED,
};

pub const DEFAULT_EXHAUSTED_COOLDOWN_MS: i64 = 60 * 60 * 1000;
pub const MAX_FREEBUFF_COOLDOWN_MS: i64 = 7 * 24 * 60 * 60 * 1000;
pub const FREEBUFF_SAME_ACCOUNT_RETRY_DELAY_MS: u64 = 3_000;
pub const FREEBUFF_SAME_ACCOUNT_MAX_RETRIES: usize = 3;

static RETRY_AFTER_MS_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?i)"retryAfterMs"\s*:\s*(\d+)"#).unwrap());
static RESET_AT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?i)"resetAt"\s*:\s*"([^"]+)""#).unwrap());
static RECENT_COUNT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?i)"recentCount"\s*:\s*(\d+)"#).unwrap());
static LIMIT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?i)"limit"\s*:\s*(\d+)"#).unwrap());
static BALANCE_ZERO_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?i)"balance"\s*:\s*(\d+)"#).unwrap());
static POOL_FREEBUCKS_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?i)"pool"\s*:\s*"freebucks""#).unwrap());

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FreebuffFallbackDecision {
    RotateQuotaExhausted {
        cooldown_ms: i64,
        reason: &'static str,
    },
    RotateAccountFailure {
        disable_permanently: bool,
        cooldown_ms: i64,
        reason: &'static str,
    },
    PauseStrikeWarning {
        reason: &'static str,
    },
    StaySameAccount {
        retryable: bool,
        retry_delay_ms: u64,
        reason: &'static str,
    },
}

pub fn is_freebuff_third_party_warning(
    status: u16,
    error_text: &str,
    error_code: Option<&str>,
) -> bool {
    if error_code == Some("third_party_client_warning") {
        return true;
    }
    if status != 403 {
        return false;
    }
    let lower = error_text.to_ascii_lowercase();
    lower.contains("third_party_client_warning")
        || lower.contains("third-party client")
        || (lower.contains("strike") && lower.contains("suspend"))
}

pub fn parse_freebuff_reset_ms(
    error_text: &str,
    retry_after_header: Option<&str>,
    now_ms: i64,
) -> Option<i64> {
    if let Some(raw) = retry_after_header.map(str::trim).filter(|s| !s.is_empty()) {
        if raw.bytes().all(|b| b.is_ascii_digit()) {
            if let Ok(secs) = raw.parse::<i64>()
                && secs > 0
            {
                return Some((secs * 1000).min(MAX_FREEBUFF_COOLDOWN_MS));
            }
        } else if let Ok(dt) = DateTime::parse_from_rfc2822(raw)
            .or_else(|_| DateTime::parse_from_rfc3339(raw))
        {
            let ts = dt.timestamp_millis();
            if ts > now_ms {
                return Some((ts - now_ms).min(MAX_FREEBUFF_COOLDOWN_MS));
            }
        }
    }

    if let Some(cap) = RETRY_AFTER_MS_RE.captures(error_text)
        && let Ok(ms) = cap[1].parse::<i64>()
        && ms > 0
    {
        return Some(ms.min(MAX_FREEBUFF_COOLDOWN_MS));
    }

    if let Some(cap) = RESET_AT_RE.captures(error_text)
        && let Ok(dt) = DateTime::parse_from_rfc3339(&cap[1])
    {
        let ts = dt.timestamp_millis();
        if ts > now_ms {
            return Some((ts - now_ms).min(MAX_FREEBUFF_COOLDOWN_MS));
        }
    }

    None
}

pub fn extract_error_fields(error_text: &str) -> (String, String, String) {
    let mut code = String::new();
    let mut status_name = String::new();
    let mut message = String::new();
    if let Ok(val) = serde_json::from_str::<Value>(error_text) {
        if let Some(c) = val.get("error").and_then(Value::as_str) {
            code = c.to_string();
        }
        if let Some(s) = val.get("status").and_then(Value::as_str) {
            status_name = s.to_string();
        }
        if let Some(m) = val.get("message").and_then(Value::as_str) {
            message = m.to_string();
        }
    }
    (code, status_name, message)
}

pub fn is_freebuff_quota_exhausted(
    status: u16,
    error_text: &str,
    error_code: Option<&str>,
) -> bool {
    if matches!(
        error_code,
        Some("freebucks_exhausted" | "insufficient_quota" | "quota_exhausted")
    ) {
        return true;
    }
    if status != 429 && status != 402 {
        return false;
    }
    let lower = error_text.to_ascii_lowercase();
    if !lower.contains("freebucks") {
        return false;
    }
    if lower.contains("freebucksshortfall") {
        return true;
    }
    if let (Some(rc), Some(lim)) = (
        RECENT_COUNT_RE.captures(error_text),
        LIMIT_RE.captures(error_text),
    ) && let (Ok(recent), Ok(limit)) = (rc[1].parse::<u64>(), lim[1].parse::<u64>())
        && limit > 0
        && recent >= limit
    {
        return true;
    }
    if let Some(bal) = BALANCE_ZERO_RE.captures(error_text)
        && bal[1].parse::<u64>().ok() == Some(0)
        && POOL_FREEBUCKS_RE.is_match(error_text)
    {
        return true;
    }
    false
}

pub fn is_freebuff_account_failure(
    status: u16,
    error_text: &str,
    error_code: Option<&str>,
) -> Option<bool> {
    if status == 401
        || matches!(error_code, Some("invalid_token" | "invalid_api_key"))
    {
        return Some(false);
    }
    let lower = error_text.to_ascii_lowercase();
    let suspended = lower.contains("account is suspended")
        || lower.contains("account suspended")
        || lower.contains("account banned")
        || lower.contains("account deactivated");
    if error_code == Some("country_blocked") {
        return Some(false);
    }
    if status == 403 {
        if suspended {
            return Some(true);
        }
        if lower.contains("country_blocked") || lower.contains("verificationrequired") {
            return Some(false);
        }
    }
    None
}

pub fn resolve_freebuff_fallback_decision(
    status: u16,
    error_text: &str,
    retry_after_header: Option<&str>,
    now_ms: i64,
) -> FreebuffFallbackDecision {
    let (code, status_name, _) = extract_error_fields(error_text);
    let code_opt = (!code.is_empty()).then_some(code.as_str());

    if is_freebuff_quota_exhausted(status, error_text, code_opt) {
        let reset_ms = parse_freebuff_reset_ms(error_text, retry_after_header, now_ms)
            .unwrap_or(DEFAULT_EXHAUSTED_COOLDOWN_MS);
        return FreebuffFallbackDecision::RotateQuotaExhausted {
            cooldown_ms: reset_ms,
            reason: "quota_exhausted",
        };
    }

    if is_freebuff_third_party_warning(status, error_text, code_opt) {
        return FreebuffFallbackDecision::PauseStrikeWarning {
            reason: "third_party_client_warning",
        };
    }

    if let Some(disable_permanently) = is_freebuff_account_failure(status, error_text, code_opt) {
        return FreebuffFallbackDecision::RotateAccountFailure {
            disable_permanently,
            cooldown_ms: 300_000,
            reason: if disable_permanently {
                "account_suspended"
            } else if status == 401 {
                "unauthorized"
            } else {
                "account_blocked"
            },
        };
    }

    let retryable = matches!(
        status_name.as_str(),
        "model_unavailable" | "model_locked" | "catalog_stale" | "premium_slot_taken"
    ) || matches!(status, 408 | 425 | 429 | 500 | 502 | 503 | 504);

    let retry_delay_ms = parse_freebuff_reset_ms(error_text, retry_after_header, now_ms)
        .map(|ms| (ms.max(0) as u64).min(10_000))
        .unwrap_or(FREEBUFF_SAME_ACCOUNT_RETRY_DELAY_MS);

    let reason = if status == 429 {
        "rate_limit_exceeded"
    } else if status >= 500 {
        "server_error"
    } else if status == 409 {
        "model_capacity"
    } else {
        "unknown"
    };

    FreebuffFallbackDecision::StaySameAccount {
        retryable,
        retry_delay_ms,
        reason,
    }
}

pub fn describe_upstream_error(status: u16, text: &str) -> String {
    let (code, status_name, message) = extract_error_fields(text);
    let detail = if !message.is_empty() {
        message
    } else if !text.trim().is_empty() {
        text.chars().take(300).collect()
    } else {
        format!("HTTP {status}")
    };

    if status == 401 {
        return format!("Freebuff authentication failed (401): {detail}");
    }
    match code.as_str() {
        ERR_UPDATE_REQUIRED => {
            return format!(
                "Freebuff rejected this client version (410 {code}). Protocol refresh required: {detail}"
            );
        }
        ERR_MODEL_RETIRED => {
            return format!("Freebuff retired this model ({code}): {detail}");
        }
        ERR_CLI_REQUIRED => {
            return format!("Freebuff free mode requires the official CLI client ({code}): {detail}");
        }
        ERR_INVALID_AGENT_MODEL => {
            return format!("Freebuff rejected this agent/model combination ({code}): {detail}");
        }
        _ => {}
    }
    match status_name.as_str() {
        "purchase_claim_released" => {
            format!("Freebuff released this session upstream ({status_name}): {detail}")
        }
        "country_blocked" => format!("Freebuff blocks this region ({status_name}): {detail}"),
        _ if is_freebuff_quota_exhausted(status, text, (!code.is_empty()).then_some(&code)) => {
            format!(
                "Freebuff Freebucks limit reached ({}): {detail}",
                if status_name.is_empty() {
                    "rate_limited"
                } else {
                    &status_name
                }
            )
        }
        "spend_limited" | "rate_limited" | _ if status == 429 => {
            format!(
                "Freebuff limit reached ({}): {detail}",
                if status_name.is_empty() {
                    "rate_limited"
                } else {
                    &status_name
                }
            )
        }
        _ => format!("Freebuff upstream failed ({status}): {detail}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distinguishes_freebucks_exhausted_from_transient_429() {
        let exhausted = r#"{"status":"rate_limited","pool":"freebucks","freebucksShortfall":15,"retryAfterMs":7200000}"#;
        assert_eq!(
            resolve_freebuff_fallback_decision(429, exhausted, None, 1000),
            FreebuffFallbackDecision::RotateQuotaExhausted {
                cooldown_ms: 7_200_000,
                reason: "quota_exhausted",
            }
        );

        let transient = r#"{"status":"rate_limited","message":"Slow down"}"#;
        assert_eq!(
            resolve_freebuff_fallback_decision(429, transient, None, 1000),
            FreebuffFallbackDecision::StaySameAccount {
                retryable: true,
                retry_delay_ms: FREEBUFF_SAME_ACCOUNT_RETRY_DELAY_MS,
                reason: "rate_limit_exceeded",
            }
        );

        assert_eq!(
            resolve_freebuff_fallback_decision(403, r#"{"error":"third_party_client_warning"}"#, None, 1000),
            FreebuffFallbackDecision::PauseStrikeWarning {
                reason: "third_party_client_warning",
            }
        );

        assert_eq!(
            resolve_freebuff_fallback_decision(401, r#"{"error":"invalid_token"}"#, None, 1000),
            FreebuffFallbackDecision::RotateAccountFailure {
                disable_permanently: false,
                cooldown_ms: 300_000,
                reason: "unauthorized",
            }
        );

        assert_eq!(
            resolve_freebuff_fallback_decision(403, r#"{"error":"country_blocked"}"#, None, 1000),
            FreebuffFallbackDecision::RotateAccountFailure {
                disable_permanently: false,
                cooldown_ms: 300_000,
                reason: "account_blocked",
            }
        );
    }

    #[test]
    fn parses_retry_after_header_and_reset_at() {
        assert_eq!(parse_freebuff_reset_ms("", Some("120"), 1000), Some(120_000));
        let now = DateTime::parse_from_rfc3339("2026-11-11T20:00:00Z")
            .unwrap()
            .timestamp_millis();
        let body = r#"{"resetAt":"2026-11-11T22:00:00.000Z"}"#;
        assert_eq!(parse_freebuff_reset_ms(body, None, now), Some(7_200_000));
    }
}
