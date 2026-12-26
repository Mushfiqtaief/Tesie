use std::collections::HashMap;

use bytes::Bytes;
use chrono::{DateTime, Utc};
use serde_json::Value;
use tesie_core::{
    FreebuffActiveSession, FreebuffQuotaSnapshot, ProviderConnection, Result, TesRouteError,
};
use tesie_proxy::{MihomoController, RelayRequest};
use tesie_store::{Store, now_ms};

use crate::freebuff::protocol::{
    FREEBUFF_RUNTIME_UA, HEADER_CLIENT_VERSION, HEADER_INCLUDE_RATE_LIMITS,
    freebuff_client_version,
};

pub const FREEBUFF_DAILY_SESSION_LIMIT: u32 = 5;

pub fn default_snapshot(access_tier: Option<String>) -> FreebuffQuotaSnapshot {
    FreebuffQuotaSnapshot {
        access_tier,
        limited_sessions_used_today: 0,
        limited_sessions_total: FREEBUFF_DAILY_SESSION_LIMIT,
        active_session: None,
        limit_reached: false,
        freebucks_balance: None,
        freebucks_daily_limit: None,
        freebucks_daily_spent: None,
        freebucks_daily_remaining: None,
        freebucks_wallet_balance: None,
        freebucks_reset_at: None,
        session_pool_label: None,
        session_reset_at: None,
        verification_required: false,
        verification_kind: None,
        fetched_at: now_ms(),
    }
}

fn auth_tier(conn: &ProviderConnection) -> Option<String> {
    conn.auth_data_json
        .as_deref()
        .and_then(|s| serde_json::from_str::<Value>(s).ok())
        .and_then(|v| {
            v.get("access_tier")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .filter(|s| !s.is_empty())
}

pub fn snapshot_for_connection(conn: &ProviderConnection) -> FreebuffQuotaSnapshot {
    let mut snap = conn
        .quota_json
        .as_deref()
        .and_then(|s| serde_json::from_str::<FreebuffQuotaSnapshot>(s).ok())
        .unwrap_or_else(|| default_snapshot(auth_tier(conn)));
    if snap.limited_sessions_total == 0 {
        snap.limited_sessions_total = FREEBUFF_DAILY_SESSION_LIMIT;
    }
    if snap.access_tier.is_none() {
        snap.access_tier = auth_tier(conn);
    }
    snap
}

pub fn refreshed_snapshot(conn: &ProviderConnection) -> FreebuffQuotaSnapshot {
    let now = now_ms();
    let mut snap = snapshot_for_connection(conn);
    snap.fetched_at = now;
    if let Some(active) = snap.active_session.clone()
        && let Some(expires_at) = active.expires_at
        && expires_at <= now
    {
        snap.active_session = None;
    }
    if let Some(remaining) = snap.active_session.as_mut()
        && let Some(expires_at) = remaining.expires_at
    {
        remaining.remaining_seconds = Some(((expires_at - now) / 1000).max(0));
    }
    snap
}

pub async fn persist_snapshot(
    store: &Store,
    conn_id: &str,
    snapshot: &FreebuffQuotaSnapshot,
) -> Result<()> {
    let raw = serde_json::to_string(snapshot)
        .map_err(|e| TesRouteError::Internal(e.to_string()))?;
    store
        .connections()
        .update_quota_snapshot(conn_id, &raw, now_ms())
        .await
}

pub fn parse_timestamp_ms(value: Option<&Value>) -> Option<i64> {
    match value? {
        Value::Number(n) => {
            let raw = n.as_i64()?;
            if raw > 100_000_000_000 {
                Some(raw)
            } else {
                Some(raw * 1000)
            }
        }
        Value::String(s) => {
            let trimmed = s.trim();
            if let Ok(num) = trimmed.parse::<i64>() {
                if num > 100_000_000_000 {
                    Some(num)
                } else {
                    Some(num * 1000)
                }
            } else {
                DateTime::parse_from_rfc3339(trimmed)
                    .ok()
                    .map(|dt| dt.with_timezone(&Utc).timestamp_millis())
            }
        }
        _ => None,
    }
}

pub fn parse_session_instance_id(value: &Value) -> String {
    value
        .get("instanceId")
        .or_else(|| value.get("instance_id"))
        .or_else(|| value.get("id"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

fn json_number(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::Number(n) => n.as_f64().filter(|v| v.is_finite()),
        Value::String(s) => s.trim().parse::<f64>().ok().filter(|v| v.is_finite()),
        _ => None,
    }
}

/// Mirror OmniRoute `open-sse/services/usage/freebuff.ts`:
/// parses weighted session pools (`rateLimitsByModel` / `rateLimit`),
/// shared daily `freebucks`, active 1-hour session countdown, and verification wall.
pub fn parse_freebuff_usage(payload: &Value, now: i64) -> FreebuffQuotaSnapshot {
    let mut snap = default_snapshot(
        payload
            .get("accessTier")
            .or_else(|| payload.get("access_tier"))
            .and_then(Value::as_str)
            .map(str::to_string),
    );
    snap.fetched_at = now;

    // 1. Weighted session pools grouped by `pool` (keep worst-case usage, tightest limit).
    let mut rows: Vec<&Value> = Vec::new();
    if let Some(by_model) = payload.get("rateLimitsByModel").and_then(Value::as_object) {
        rows.extend(by_model.values());
    }
    if rows.is_empty()
        && let Some(single) = payload.get("rateLimit")
        && single.is_object()
    {
        rows.push(single);
    }

    struct PoolAgg {
        label: String,
        limit: f64,
        used: f64,
        reset_at: Option<i64>,
    }
    let mut pools: HashMap<String, PoolAgg> = HashMap::new();
    let mut pool_order: Vec<String> = Vec::new();
    for row in rows {
        let Some(limit) = json_number(row.get("limit")) else {
            continue;
        };
        if limit <= 0.0 {
            continue;
        }
        let model = row.get("model").and_then(Value::as_str).unwrap_or("");
        let pool_key = row
            .get("pool")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .or_else(|| (!model.is_empty()).then_some(model))
            .unwrap_or("pool")
            .to_string();
        let label = row
            .get("poolLabel")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .or_else(|| (!model.is_empty()).then_some(model))
            .unwrap_or("Sessions")
            .to_string();
        let used = json_number(row.get("recentCount")).unwrap_or(0.0).max(0.0);
        let reset_at = parse_timestamp_ms(row.get("resetAt"));

        if let Some(existing) = pools.get_mut(&pool_key) {
            existing.limit = existing.limit.min(limit);
            existing.used = existing.used.max(used);
            if existing.reset_at.is_none() {
                existing.reset_at = reset_at;
            }
        } else {
            pool_order.push(pool_key.clone());
            pools.insert(
                pool_key,
                PoolAgg {
                    label,
                    limit,
                    used,
                    reset_at,
                },
            );
        }
    }

    if let Some(primary_key) = pool_order
        .iter()
        .find(|k| k.as_str() == "limited")
        .or_else(|| pool_order.first())
        && let Some(agg) = pools.get(primary_key)
    {
        let total = agg.limit.round().max(1.0) as u32;
        let used = agg.used.round().max(0.0).min(total as f64) as u32;
        snap.limited_sessions_total = total;
        snap.limited_sessions_used_today = used;
        snap.session_pool_label = Some(agg.label.clone());
        snap.session_reset_at = agg.reset_at;
        snap.limit_reached = used >= total;
    }

    // 2. Freebucks daily credit pool & wallet.
    if let Some(freebucks) = payload.get("freebucks").and_then(Value::as_object) {
        snap.freebucks_balance = json_number(freebucks.get("balance"));
        snap.freebucks_wallet_balance = freebucks
            .get("wallet")
            .and_then(Value::as_object)
            .and_then(|w| json_number(w.get("balance")));
        if let Some(daily) = freebucks.get("daily").and_then(Value::as_object)
            && let Some(limit) = json_number(daily.get("limit"))
            && limit > 0.0
        {
            let remaining = json_number(daily.get("remaining"));
            let spent = match remaining {
                Some(rem) => (limit - rem).max(0.0),
                None => json_number(daily.get("spent")).unwrap_or(0.0).max(0.0),
            };
            let rem = (limit - spent).max(0.0);
            snap.freebucks_daily_limit = Some(limit);
            snap.freebucks_daily_spent = Some(spent);
            snap.freebucks_daily_remaining = Some(rem);
            snap.freebucks_reset_at = parse_timestamp_ms(daily.get("resetAt"));
            if rem <= 0.0 {
                snap.limit_reached = true;
            }
        }
    }

    // 3. Active one-hour session countdown.
    if payload.get("status").and_then(Value::as_str) == Some("active") {
        let instance_id = parse_session_instance_id(payload);
        let model = payload
            .get("model")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let remaining_ms = json_number(payload.get("remainingMs"))
            .map(|v| v.max(0.0) as i64);
        let expires_at = parse_timestamp_ms(
            payload
                .get("expiresAt")
                .or_else(|| payload.get("expires_at")),
        )
        .or_else(|| remaining_ms.map(|r| now + r));
        let remaining_seconds = remaining_ms
            .map(|r| r / 1000)
            .or_else(|| expires_at.map(|exp| ((exp - now) / 1000).max(0)));
        snap.active_session = Some(FreebuffActiveSession {
            instance_id,
            model,
            expires_at,
            remaining_seconds,
            access_tier: snap.access_tier.clone(),
        });
    }

    // 4. Verification wall.
    if payload
        .get("verificationRequired")
        .and_then(Value::as_bool)
        == Some(true)
    {
        snap.verification_required = true;
        snap.verification_kind = payload
            .get("verificationKind")
            .and_then(Value::as_str)
            .map(str::to_string);
        snap.limit_reached = true;
    }

    snap
}

pub async fn fetch_live_quota(
    mihomo: &MihomoController,
    api_base: &str,
    proxy_name: &str,
    token: &str,
) -> Result<FreebuffQuotaSnapshot> {
    let url = format!("{}/freebuff/session", api_base.trim_end_matches('/'));
    let headers = vec![
        ("Accept".to_string(), "application/json".to_string()),
        ("User-Agent".to_string(), FREEBUFF_RUNTIME_UA.to_string()),
        (
            HEADER_CLIENT_VERSION.to_string(),
            freebuff_client_version(),
        ),
        (HEADER_INCLUDE_RATE_LIMITS.to_string(), "1".to_string()),
    ];
    let resp = mihomo
        .relay(RelayRequest {
            target_url: url,
            proxy_name: proxy_name.to_string(),
            method: "GET".into(),
            fingerprint: "opencode".into(),
            timeout_ms: 20_000,
            upstream_authorization: Some(format!("Bearer {token}")),
            fresh_connection: false,
            headers,
            body: Bytes::new(),
        })
        .await?;

    let status = resp.status().as_u16();
    if status == 401 || status == 403 {
        return Err(TesRouteError::Upstream {
            status,
            message: "Freebuff auth token was rejected while fetching session quota".into(),
        });
    }
    let raw = resp.text().await.unwrap_or_default();
    if !(200..300).contains(&status) && status != 429 {
        return Err(TesRouteError::Upstream {
            status,
            message: format!("Freebuff session quota returned HTTP {status}"),
        });
    }
    let payload: Value = serde_json::from_str(&raw).map_err(|e| {
        TesRouteError::Internal(format!("parse Freebuff session quota JSON: {e}"))
    })?;
    Ok(parse_freebuff_usage(&payload, now_ms()))
}

pub async fn record_session_success(
    store: &Store,
    conn: &ProviderConnection,
    model: &str,
    session_response: &Value,
) {
    let now = now_ms();
    let mut snap = snapshot_for_connection(conn);
    let had_live_session = snap
        .active_session
        .as_ref()
        .and_then(|a| a.expires_at)
        .map(|exp| exp > now)
        .unwrap_or(false);

    if !had_live_session {
        snap.limited_sessions_used_today = snap
            .limited_sessions_used_today
            .saturating_add(1)
            .min(snap.limited_sessions_total);
    }

    let access_tier = session_response
        .get("accessTier")
        .or_else(|| session_response.get("access_tier"))
        .or_else(|| session_response.get("tier"))
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| snap.access_tier.clone());
    if access_tier.is_some() {
        snap.access_tier = access_tier.clone();
    }

    if let Some(used) = session_response
        .get("sessionsUsedToday")
        .or_else(|| session_response.get("sessions_used_today"))
        .and_then(Value::as_u64)
    {
        snap.limited_sessions_used_today = (used as u32).min(snap.limited_sessions_total);
    }
    if let Some(limit) = session_response
        .get("dailyLimit")
        .or_else(|| session_response.get("daily_limit"))
        .or_else(|| session_response.get("sessionsLimit"))
        .and_then(Value::as_u64)
        && limit > 0
    {
        snap.limited_sessions_total = limit as u32;
    }

    let expires_at = parse_timestamp_ms(
        session_response
            .get("expiresAt")
            .or_else(|| session_response.get("expires_at")),
    )
    .unwrap_or(now + 3_600_000);
    let instance_id = parse_session_instance_id(session_response);

    if !instance_id.is_empty() {
        snap.active_session = Some(FreebuffActiveSession {
            instance_id,
            model: model.to_string(),
            expires_at: Some(expires_at),
            remaining_seconds: Some(((expires_at - now) / 1000).max(0)),
            access_tier,
        });
    }
    snap.limit_reached = snap.limited_sessions_used_today >= snap.limited_sessions_total;
    snap.fetched_at = now;

    let _ = persist_snapshot(store, &conn.id, &snap).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_omniroute_session_fixture_shape() {
        let now = 1_794_430_000_000;
        let payload = json!({
            "status": "active",
            "accessTier": "limited",
            "instanceId": "cli:abc",
            "model": "m-096e75164d",
            "remainingMs": 1_800_000,
            "expiresAt": now + 1_800_000,
            "freebucks": {
                "balance": 10,
                "daily": {
                    "limit": 25,
                    "spent": 15,
                    "remaining": 10,
                    "resetAt": "2026-11-11T22:00:00.000Z"
                },
                "wallet": { "balance": 5 }
            },
            "rateLimitsByModel": {
                "m-096e75164d": {
                    "model": "m-096e75164d",
                    "limit": 6,
                    "pool": "limited",
                    "poolLabel": "Daily",
                    "recentCount": 2,
                    "resetAt": "2026-11-12T08:00:00.000Z"
                },
                "m-00032eaeec": {
                    "model": "m-00032eaeec",
                    "limit": 6,
                    "pool": "limited",
                    "poolLabel": "Daily",
                    "recentCount": 1,
                    "resetAt": "2026-11-12T08:00:00.000Z"
                }
            }
        });
        let snap = parse_freebuff_usage(&payload, now);
        assert_eq!(snap.access_tier.as_deref(), Some("limited"));
        assert_eq!(snap.limited_sessions_total, 6);
        assert_eq!(snap.limited_sessions_used_today, 2);
        assert_eq!(snap.session_pool_label.as_deref(), Some("Daily"));
        assert_eq!(snap.freebucks_balance, Some(10.0));
        assert_eq!(snap.freebucks_daily_limit, Some(25.0));
        assert_eq!(snap.freebucks_daily_spent, Some(15.0));
        assert_eq!(snap.freebucks_daily_remaining, Some(10.0));
        assert_eq!(snap.freebucks_wallet_balance, Some(5.0));
        let active = snap.active_session.unwrap();
        assert_eq!(active.instance_id, "cli:abc");
        assert_eq!(active.remaining_seconds, Some(1800));
        assert!(!snap.verification_required);
    }

    #[test]
    fn parses_verification_wall() {
        let payload = json!({
            "verificationRequired": true,
            "verificationKind": "phone"
        });
        let snap = parse_freebuff_usage(&payload, 1000);
        assert!(snap.verification_required);
        assert_eq!(snap.verification_kind.as_deref(), Some("phone"));
        assert!(snap.limit_reached);
    }
}
