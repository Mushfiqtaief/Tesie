use serde_json::Value;
use tesie_core::{FreecodeQuotaSnapshot, ProviderConnection};
use tesie_store::now_ms;

use crate::freecode::protocol::FreecodeAuthData;

fn number_at(payload: &Value, path: &[&str]) -> Option<f64> {
    let mut cur = payload;
    for key in path {
        cur = cur.get(*key)?;
    }
    cur.as_f64()
}

fn string_at(payload: &Value, path: &[&str]) -> Option<String> {
    let mut cur = payload;
    for key in path {
        cur = cur.get(*key)?;
    }
    cur.as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// Parses `/api/workspace/usage` into the stored quota snapshot.
pub fn parse_usage_snapshot(payload: &Value, models: Vec<String>) -> FreecodeQuotaSnapshot {
    // The endpoint wraps its payload under `usage`; tolerate both shapes.
    let root = payload.get("usage").unwrap_or(payload);
    let used_ratio = number_at(root, &["today", "usedRatio"])
        .or_else(|| number_at(root, &["usedRatio"]));
    let resets_at = string_at(root, &["today", "resetsAt"])
        .or_else(|| string_at(root, &["resetsAt"]));
    let messages_today = number_at(root, &["today", "messages"]).map(|v| v as i64);
    let tokens_today = number_at(root, &["today", "tokens"]).map(|v| v as i64);
    let total_messages = number_at(root, &["totals", "messages"])
        .or_else(|| number_at(root, &["messages"]))
        .map(|v| v as i64);
    let total_tokens = number_at(root, &["totals", "tokens"])
        .or_else(|| number_at(root, &["tokens"]))
        .map(|v| v as i64);
    FreecodeQuotaSnapshot {
        plan: string_at(root, &["plan"])
            .or_else(|| string_at(payload, &["plan"])),
        exhausted: used_ratio.map(|r| r >= 1.0).unwrap_or(false),
        used_ratio,
        resets_at,
        messages_today,
        tokens_today,
        total_messages,
        total_tokens,
        models,
        fetched_at: now_ms(),
    }
}

/// Returns the persisted quota snapshot for a connection, if any.
pub fn snapshot_for_connection(conn: &ProviderConnection) -> Option<FreecodeQuotaSnapshot> {
    conn.quota_json
        .as_deref()
        .and_then(|s| serde_json::from_str::<FreecodeQuotaSnapshot>(s).ok())
}

/// Returns `(models, exhausted)` for display sorting.
pub fn snapshot_models(conn: &ProviderConnection) -> Vec<String> {
    snapshot_for_connection(conn)
        .map(|s| s.models)
        .unwrap_or_default()
}

pub fn parse_auth(conn: &ProviderConnection) -> FreecodeAuthData {
    conn.auth_data_json
        .as_deref()
        .and_then(|s| serde_json::from_str::<FreecodeAuthData>(s).ok())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_wrapped_usage_payload() {
        let payload = json!({
            "usage": {
                "today": { "usedRatio": 0.75, "resetsAt": "2026-12-27T00:00:00Z" },
                "totals": { "messages": 12, "tokens": 3400 }
            }
        });
        let snap = parse_usage_snapshot(&payload, vec!["free".into()]);
        assert_eq!(snap.used_ratio, Some(0.75));
        assert_eq!(snap.resets_at.as_deref(), Some("2026-12-27T00:00:00Z"));
        assert_eq!(snap.total_messages, Some(12));
        assert_eq!(snap.total_tokens, Some(3400));
        assert!(!snap.exhausted);
        assert_eq!(snap.models, vec!["free".to_string()]);
    }

    #[test]
    fn flags_exhausted_when_ratio_reaches_one() {
        let payload = json!({ "today": { "usedRatio": 1.0 } });
        let snap = parse_usage_snapshot(&payload, Vec::new());
        assert!(snap.exhausted);
    }
}
