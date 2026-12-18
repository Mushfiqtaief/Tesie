use chrono::{DateTime, Utc};
use serde_json::Value;
use tesie_core::{
    FreebuffActiveSession, FreebuffQuotaSnapshot, ProviderConnection, Result,
};
use tesie_store::{Store, now_ms};

pub const FREEBUFF_DAILY_SESSION_LIMIT: u32 = 5;

pub fn default_snapshot(access_tier: Option<String>) -> FreebuffQuotaSnapshot {
    FreebuffQuotaSnapshot {
        access_tier,
        limited_sessions_used_today: 0,
        limited_sessions_total: FREEBUFF_DAILY_SESSION_LIMIT,
        active_session: None,
        limit_reached: false,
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
        snap.limit_reached = false;
    }
    if let Some(remaining) = snap.active_session.as_mut() {
        if let Some(expires_at) = remaining.expires_at {
            remaining.remaining_seconds = Some(((expires_at - now) / 1000).max(0));
        }
    }
    snap
}

pub async fn persist_snapshot(
    store: &Store,
    conn_id: &str,
    snapshot: &FreebuffQuotaSnapshot,
) -> Result<()> {
    let raw = serde_json::to_string(snapshot)
        .map_err(|e| tesie_core::TesRouteError::Internal(e.to_string()))?;
    store
        .connections()
        .update_quota_snapshot(conn_id, &raw, now_ms())
        .await
}

fn parse_timestamp_ms(value: Option<&Value>) -> Option<i64> {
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
