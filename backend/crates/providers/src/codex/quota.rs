use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use tesie_core::{
    CodexModelQuotaEntry, CodexQuotaSnapshot, CodexWindowQuota, ProviderConnection, Result,
    TesRouteError,
};
use tesie_proxy::MihomoController;
use tesie_store::{now_ms, Store};
use uuid::Uuid;

use crate::codex::oauth::{refresh_codex_tokens, CodexAuthData, CODEX_CLI_VERSION};

pub const CODEX_USAGE_URL: &str = "https://chatgpt.com/backend-api/wham/usage";
pub const CODEX_RESET_CREDITS_URL: &str =
    "https://chatgpt.com/backend-api/wham/rate-limit-reset-credits";
pub const CODEX_RESET_CREDITS_CONSUME_URL: &str =
    "https://chatgpt.com/backend-api/wham/rate-limit-reset-credits/consume";

fn parse_reset_timestamp(val: Option<&Value>) -> Option<i64> {
    let v = val?;
    if let Some(sec) = v.as_i64() {
        return if sec < 100_000_000_000 {
            Some(sec * 1000)
        } else {
            Some(sec)
        };
    }
    if let Some(sec_f) = v.as_f64() {
        let sec = sec_f as i64;
        return if sec < 100_000_000_000 {
            Some(sec * 1000)
        } else {
            Some(sec)
        };
    }
    if let Some(s) = v.as_str() {
        if let Ok(ts) = chrono::DateTime::parse_from_rfc3339(s) {
            return Some(ts.timestamp_millis());
        }
    }
    None
}

fn extract_window(obj: Option<&Value>, default_label: &str) -> Option<CodexWindowQuota> {
    let v = obj?;
    if v.is_null() || !v.is_object() {
        return None;
    }

    let used_percent = v
        .get("used_percent")
        .or_else(|| v.get("percent_used"))
        .and_then(Value::as_f64)
        .unwrap_or(0.0)
        .clamp(0.0, 100.0);
    let remaining_percent = (100.0 - used_percent).max(0.0);

    let limit_window_seconds = v.get("limit_window_seconds").and_then(Value::as_i64);
    let reset_after_seconds = v.get("reset_after_seconds").and_then(Value::as_i64);
    let reset_at = parse_reset_timestamp(
        v.get("reset_at")
            .or_else(|| v.get("resets_at"))
            .or_else(|| v.get("resetAt")),
    );

    let label = if let Some(secs) = limit_window_seconds {
        let hours = secs / 3600;
        let days = hours / 24;
        if days >= 7 {
            "Weekly Quota Window".into()
        } else if hours > 0 {
            format!("{hours}-Hour Rolling Window")
        } else {
            default_label.to_string()
        }
    } else {
        default_label.to_string()
    };

    Some(CodexWindowQuota {
        label,
        used_percent,
        remaining_percent,
        limit_window_seconds,
        reset_after_seconds,
        reset_at,
        limit_reached: remaining_percent <= 0.0,
    })
}

/// Fetches live Codex rate limit and usage snapshot from ChatGPT's wham API.
fn codex_quota_client(timeout_secs: u64) -> &'static reqwest::Client {
    static CLIENT_20S: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    static CLIENT_25S: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    let cell = if timeout_secs <= 20 { &CLIENT_20S } else { &CLIENT_25S };
    cell.get_or_init(|| {
        reqwest::Client::builder()
            .timeout(Duration::from_secs(timeout_secs))
            .build()
            .expect("build codex quota reqwest client")
    })
}

pub async fn fetch_codex_account_quota(
    store: &Store,
    mihomo: &Arc<MihomoController>,
    conn: &ProviderConnection,
) -> Result<CodexQuotaSnapshot> {
    let now = now_ms();
    let mut auth_data: CodexAuthData = conn
        .auth_data_json
        .as_deref()
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or_default();

    let token_expired = auth_data
        .expires_at_ms
        .map(|exp| exp <= now + 180_000)
        .unwrap_or(false);

    if (token_expired || auth_data.access_token.is_empty()) && !auth_data.refresh_token.is_empty() {
        if let Ok((new_acc, new_ref, new_id, exp_ms)) =
            refresh_codex_tokens(mihomo, &auth_data.refresh_token).await
        {
            auth_data.access_token = new_acc.clone();
            auth_data.refresh_token = new_ref;
            if new_id.is_some() {
                auth_data.id_token = new_id;
            }
            auth_data.expires_at_ms = Some(exp_ms);
            auth_data.last_refresh_at = Some(now);

            if let Ok(raw) = serde_json::to_string(&auth_data) {
                let _ = store
                    .connections()
                    .update_auth_data(&conn.id, &new_acc, &raw, now)
                    .await;
            }
        }
    }

    let access_token = auth_data.access_token.clone();
    if access_token.is_empty() {
        return Err(TesRouteError::BadRequest(
            "Codex account has no access token. Please re-authenticate.".into(),
        ));
    }

    let client = codex_quota_client(20);

    let mut req = client
        .get(CODEX_USAGE_URL)
        .header("Authorization", format!("Bearer {access_token}"))
        .header("Accept", "application/json")
        .header("originator", "codex_cli_rs")
        .header("User-Agent", format!("codex_cli_rs/{CODEX_CLI_VERSION}"));

    if let Some(ref acc_id) = auth_data.chatgpt_account_id {
        req = req.header("ChatGPT-Account-ID", acc_id);
    }

    let resp = req.send().await.map_err(|e| TesRouteError::Upstream {
        status: 502,
        message: format!("Failed to reach Codex usage API: {e}"),
    })?;

    let status = resp.status().as_u16();
    if status != 200 {
        let err_text = resp.text().await.unwrap_or_default();
        return Err(TesRouteError::Upstream {
            status,
            message: format!("Codex usage API returned HTTP {status}: {err_text}"),
        });
    }

    let data: Value = resp
        .json()
        .await
        .map_err(|e| TesRouteError::Internal(format!("Parse Codex usage JSON: {e}")))?;

    // Also fetch reset credits
    let mut reset_credits_count: u32 = data
        .get("rate_limit_reset_credits")
        .and_then(|r| r.get("available_count"))
        .and_then(Value::as_u64)
        .unwrap_or(0) as u32;

    let mut req_credits = client
        .get(CODEX_RESET_CREDITS_URL)
        .header("Authorization", format!("Bearer {access_token}"))
        .header("Accept", "application/json")
        .header("OpenAI-Beta", "codex-1")
        .header("originator", "codex_cli_rs");

    if let Some(ref acc_id) = auth_data.chatgpt_account_id {
        req_credits = req_credits.header("ChatGPT-Account-ID", acc_id);
    }

    if let Ok(c_resp) = req_credits.send().await
        && c_resp.status().is_success()
        && let Ok(c_json) = c_resp.json::<Value>().await
        && let Some(cnt) = c_json.get("available_count").and_then(Value::as_u64)
    {
        reset_credits_count = cnt as u32;
    }

    let plan_type = data
        .get("plan_type")
        .and_then(Value::as_str)
        .or_else(|| auth_data.chatgpt_plan_type.as_deref())
        .unwrap_or("plus")
        .to_string();

    let rate_limit = data.get("rate_limit");
    let limit_reached = rate_limit
        .and_then(|r| r.get("limit_reached"))
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let primary_window = extract_window(
        rate_limit.and_then(|r| r.get("primary_window")),
        "5h Limit",
    );
    let secondary_window = extract_window(
        rate_limit.and_then(|r| r.get("secondary_window")),
        "Weekly",
    );

    let review_limit = data.get("code_review_rate_limit");
    let code_review_window = extract_window(
        review_limit
            .and_then(|r| r.get("primary_window"))
            .or_else(|| review_limit.and_then(|r| r.get("secondary_window"))),
        "Code Review",
    );

    let spark_limit = data.get("spark_rate_limit");
    let spark_window = extract_window(
        spark_limit
            .and_then(|r| r.get("primary_window"))
            .or_else(|| spark_limit.and_then(|r| r.get("secondary_window"))),
        "Spark Window",
    );

    let mut model_usage = Vec::new();
    if let Some(models_obj) = data.get("model_usage").and_then(Value::as_object) {
        for (m, info) in models_obj {
            let available = info
                .get("available")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let available_at = parse_reset_timestamp(info.get("available_at"));
            model_usage.push(CodexModelQuotaEntry {
                model: m.clone(),
                available,
                available_at,
            });
        }
    }

    let snapshot = CodexQuotaSnapshot {
        plan_type: plan_type.clone(),
        limit_reached,
        primary_window,
        secondary_window,
        code_review_window,
        spark_window,
        reset_credits_available: reset_credits_count,
        model_usage,
        fetched_at: now,
    };

    if let Ok(raw_snap) = serde_json::to_string(&snapshot) {
        let _ = store
            .connections()
            .update_quota_snapshot(&conn.id, &raw_snap, now)
            .await;
    }

    // Auto-update cooldown if limit reached or clear cooldown if healthy
    if limit_reached {
        if let Some(ref pw) = snapshot.primary_window
            && let Some(rst) = pw.reset_at
            && rst > now
        {
            let _ = store
                .connections()
                .record_cooldown(&conn.id, rst, "Codex rate limit reached", now)
                .await;
        }
    } else if conn.cooldown_until.map(|u| u > now).unwrap_or(false) {
        let _ = store.connections().clear_error(&conn.id, now).await;
    }

    Ok(snapshot)
}

/// Redeems 1 rate-limit reset credit to instantly unlock/reset Codex windows.
pub async fn redeem_codex_reset_credit(
    store: &Store,
    mihomo: &Arc<MihomoController>,
    conn_id: &str,
) -> Result<CodexQuotaSnapshot> {
    let now = now_ms();
    let conn = store
        .connections()
        .get_connection(conn_id)
        .await?
        .ok_or_else(|| TesRouteError::NotFound(format!("Connection {conn_id} not found")))?;

    let mut auth_data: CodexAuthData = conn
        .auth_data_json
        .as_deref()
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or_default();

    let token_expired = auth_data
        .expires_at_ms
        .map(|exp| exp <= now + 180_000)
        .unwrap_or(false);

    if (token_expired || auth_data.access_token.is_empty()) && !auth_data.refresh_token.is_empty() {
        if let Ok((new_acc, new_ref, new_id, exp_ms)) =
            refresh_codex_tokens(mihomo, &auth_data.refresh_token).await
        {
            auth_data.access_token = new_acc.clone();
            auth_data.refresh_token = new_ref;
            if new_id.is_some() {
                auth_data.id_token = new_id;
            }
            auth_data.expires_at_ms = Some(exp_ms);
            auth_data.last_refresh_at = Some(now);

            if let Ok(raw) = serde_json::to_string(&auth_data) {
                let _ = store
                    .connections()
                    .update_auth_data(&conn.id, &new_acc, &raw, now)
                    .await;
            }
        }
    }

    let client = codex_quota_client(25);

    let redeem_request_id = Uuid::new_v4().to_string();
    let mut req = client
        .post(CODEX_RESET_CREDITS_CONSUME_URL)
        .header("Authorization", format!("Bearer {}", auth_data.access_token))
        .header("Content-Type", "application/json")
        .header("Accept", "application/json")
        .json(&json!({ "redeem_request_id": redeem_request_id }));

    if let Some(ref acc_id) = auth_data.chatgpt_account_id {
        req = req.header("ChatGPT-Account-ID", acc_id);
    }

    let resp = req.send().await.map_err(|e| TesRouteError::Upstream {
        status: 502,
        message: format!("Failed to reach Codex redeem credit API: {e}"),
    })?;

    let status = resp.status().as_u16();
    if !resp.status().is_success() {
        let err_text = resp.text().await.unwrap_or_default();
        return Err(TesRouteError::BadRequest(format!(
            "Failed to redeem Codex reset credit (HTTP {status}): {err_text}"
        )));
    }

    // Reset cooldown and fetch updated quota
    let _ = store.connections().clear_error(&conn.id, now).await;
    fetch_codex_account_quota(store, mihomo, &conn).await
}
