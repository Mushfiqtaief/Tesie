pub mod cli_tools;
pub mod system;

use std::collections::HashSet;
use std::path::{Path as StdPath, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Path, Query, Request, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post, put};
use axum::{Json, Router};
use bytes::Bytes;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tesie_core::{
    compress_text_detailed, default_routing_strategy_for, normalize_routing_strategy,
    style_prompt_for, ApiKeyRecord, CustomProvider, IpQuotaStatus, ProviderConnection, ProxyNode,
    TesRouteError, TokenSaverConfig,
};
use tesie_providers::{
    discover_favicon_data_uri, fetch_custom_provider_models, ModelCatalogCache, OpenCodeEngine,
};
use tesie_proxy::{MihomoController, RelayRequest};
use tesie_store::combos::{CreateComboInput, UpdateComboInput};
use tesie_store::connections::{CreateConnectionInput, UpdateConnectionInput};
use tesie_store::custom_providers::{CreateCustomProviderInput, UpdateCustomProviderInput};
use tesie_store::keys::{CreateApiKeyInput, UpdateApiKeyInput};
use tesie_store::model_overrides::UpsertModelOverrideInput;
use tesie_store::provider_configs::UpdateProviderConfigInput;
use tesie_store::proxies::{CreateProxyInput, UpdateProxyInput};
use tesie_store::quotas::UpdateIpQuotaLimitsInput;
use tesie_store::settings::UpdateSettingsInput;
use tesie_store::usage::LogQueryFilter;
use tesie_store::{now_ms, Store};

#[derive(Clone)]
pub struct AdminState {
    pub store: Store,
    pub mihomo: Arc<MihomoController>,
    pub engine: Arc<OpenCodeEngine>,
    pub catalog: Arc<ModelCatalogCache>,
    pub zen_base_url: String,
    pub fetch_live_models: bool,
    pub admin_token: Option<String>,
    /// When true, requests are rejected while no credential is configured, instead of
    /// falling through to wide-open access. The container image sets this.
    pub require_admin_auth: bool,
    /// Failed-unlock tracking, keyed by client IP.
    pub auth_limiter: Arc<AuthAttemptLimiter>,
    /// Optional shared L1 in-memory cache for live entry reporting and atomic purge.
    pub memory_cache: Option<tesie_core::MemoryCache>,
}

pub fn admin_router(state: AdminState) -> Router {
    Router::new()
        .route("/status", get(get_status))
        .route("/auth/status", get(get_auth_status))
        .route("/system/autostart", post(update_system_autostart))
        .route("/topology", get(get_topology))
        .route("/models", get(list_models_admin))
        .route("/providers", get(list_providers))
        .route(
            "/providers/{id}/config",
            put(update_provider_config).patch(update_provider_config),
        )
        .route("/providers/{id}/test", post(test_provider))
        .route("/providers/{id}/fetch-models", post(fetch_provider_models_handler))
        .route(
            "/providers/{id}/model-overrides",
            get(list_provider_model_overrides)
                .put(upsert_provider_model_override)
                .delete(delete_provider_model_override),
        )
        .route(
            "/providers/{id}/custom-models",
            get(list_provider_custom_models)
                .post(add_provider_custom_model)
                .delete(remove_provider_custom_model),
        )
        .route(
            "/custom-providers",
            get(list_custom_providers).post(create_custom_provider),
        )
        .route(
            "/custom-providers/favicon",
            get(discover_custom_provider_favicon),
        )
        .route(
            "/custom-providers/fetch-models",
            post(fetch_custom_provider_models_preview),
        )
        .route(
            "/custom-providers/{id}",
            put(update_custom_provider)
                .patch(update_custom_provider)
                .delete(delete_custom_provider),
        )
        .route(
            "/custom-providers/{id}/refresh-favicon",
            post(refresh_custom_provider_favicon),
        )
        .route(
            "/custom-providers/{id}/fetch-models",
            post(fetch_custom_provider_models_handler),
        )
        .route("/combos", get(list_combos).post(create_combo))
        .route("/combos/{id}", put(update_combo).delete(delete_combo))
        .route("/cli-tools/status", get(cli_tools::get_all_cli_statuses))
        .route(
            "/cli-tools/opencode",
            get(cli_tools::get_opencode_settings)
                .post(cli_tools::apply_opencode_settings)
                .delete(cli_tools::reset_opencode_settings),
        )
        .route(
            "/cli-tools/claude",
            get(cli_tools::get_claude_settings)
                .post(cli_tools::apply_claude_settings)
                .delete(cli_tools::reset_claude_settings),
        )
        .route(
            "/cli-tools/codex",
            get(cli_tools::get_codex_settings)
                .post(cli_tools::apply_codex_settings)
                .delete(cli_tools::reset_codex_settings),
        )
        .route("/proxies", get(list_proxies).post(create_proxy))
        .route("/proxies/brief", get(list_proxies_brief))
        .route("/proxies/import", post(import_proxies))
        .route("/proxies/batch-delete", post(batch_delete_proxies))
        .route("/proxies/normalize-names", post(normalize_proxy_names))
        .route("/proxies/test-config", put(update_proxy_test_config))
        .route("/proxies/test", post(test_all_proxies))
        .route("/proxies/probe", post(probe_all_proxies))
        .route("/proxies/{id}", patch(update_proxy).delete(delete_proxy))
        .route("/proxies/{id}/test", post(test_single_proxy))
        .route("/proxies/{id}/probe", post(probe_single_proxy))
        .route("/quotas/ips", get(list_ip_quotas))
        .route("/quotas/ips/check", post(check_ip_quotas_live))
        .route("/quotas/ips/reset-all", post(reset_all_cooling_quotas))
        .route("/quotas/ips/{ip_key}", patch(update_ip_quota_limits))
        .route("/quotas/ips/{ip_key}/reset", post(reset_ip_quota))
        .route("/quotas/providers", get(get_provider_quotas))
        .route("/antigravity/accounts", get(list_antigravity_accounts))
        .route("/antigravity/oauth/start", post(start_antigravity_oauth))
        .route("/antigravity/oauth/poll/{state}", get(poll_antigravity_oauth))
        .route("/antigravity/oauth/complete", post(complete_antigravity_oauth))
        .route("/antigravity/accounts/import", post(import_antigravity_account))
        .route("/antigravity/quotas/refresh", post(refresh_antigravity_quotas))
        .route(
            "/antigravity/accounts/{id}/refresh-quota",
            post(refresh_single_antigravity_quota),
        )
        .route("/codex/accounts", get(list_codex_accounts))
        .route("/codex/oauth/start", post(start_codex_oauth))
        .route("/codex/oauth/poll/{state}", get(poll_codex_oauth))
        .route("/codex/oauth/complete", post(complete_codex_oauth))
        .route("/codex/accounts/import", post(import_codex_account))
        .route("/codex/quotas/refresh", post(refresh_codex_quotas))
        .route(
            "/codex/accounts/{id}/refresh-quota",
            post(refresh_single_codex_quota),
        )
        .route(
            "/codex/accounts/{id}/redeem-credit",
            post(redeem_codex_credit),
        )
        .route("/freebuff/accounts", get(list_freebuff_accounts))
        .route("/freebuff/oauth/start", post(start_freebuff_oauth))
        .route("/freebuff/oauth/poll/{state}", get(poll_freebuff_oauth))
        .route("/freebuff/accounts/import", post(import_freebuff_account))
        .route("/freebuff/quotas/refresh", post(refresh_freebuff_quotas))
        .route(
            "/freebuff/accounts/{id}/refresh-quota",
            post(refresh_single_freebuff_quota),
        )
        .route("/freecode/accounts", get(list_freecode_accounts))
        .route("/freecode/oauth/start", post(start_freecode_oauth))
        .route("/freecode/oauth/poll/{state}", get(poll_freecode_oauth))
        .route("/freecode/accounts/import", post(import_freecode_account))
        .route("/freecode/quotas/refresh", post(refresh_freecode_quotas))
        .route(
            "/freecode/accounts/{id}/refresh-quota",
            post(refresh_single_freecode_quota),
        )
        .route("/connections", get(list_connections).post(create_connection))
        .route(
            "/connections/{id}",
            patch(update_connection).delete(delete_connection),
        )
        .route("/keys", get(list_keys).post(create_key))
        .route("/keys/{id}", patch(update_key).delete(delete_key))
        .route("/usage", get(get_usage))
        .route("/logs", get(query_logs).delete(clear_logs))
        .route(
            "/system-logs",
            get(query_system_logs).delete(clear_system_logs),
        )
        .route("/settings", get(get_settings).put(update_settings))
        .route("/backup/export", get(export_backup))
        .route("/backup/import", post(import_backup))
        .route(
            "/maintenance/reset-cooldowns",
            post(reset_all_cooldowns_maintenance),
        )
        .route("/maintenance/prune-logs", post(prune_logs_maintenance))
        .route("/maintenance/factory-reset", post(factory_reset_maintenance))
        .route("/cache/stats", get(get_cache_stats))
        .route("/cache/purge", post(purge_cache))
        .route(
            "/token-saver",
            get(get_token_saver)
                .put(update_token_saver)
                .patch(update_token_saver),
        )
        .route("/token-saver/test", post(test_token_saver))
        .route(
            "/token-saver/stats",
            axum::routing::delete(clear_token_saver_stats),
        )
        .route(
            "/bridge",
            get(get_bridge_config)
                .put(update_bridge_config)
                .patch(update_bridge_config),
        )
        .route("/bridge/stats", get(get_bridge_stats))
        .route("/bridge/simulate-event", post(simulate_bridge_event))
        .route(
            "/mitm/config",
            get(get_mitm_config)
                .put(update_mitm_config)
                .patch(update_mitm_config),
        )
        .route("/update/check", get(check_update))
        .route("/update/apply", post(apply_update))
        .layer(middleware::from_fn(audit_admin_mutations))
        .layer(middleware::from_fn_with_state(state.clone(), require_admin_auth))
        .with_state(state)
}

fn classify_admin_mutation(method: &Method, path: &str) -> (&'static str, String) {
    let clean = path.strip_prefix("/api/admin").unwrap_or(path);
    let source = if clean.starts_with("/update") {
        "updater"
    } else if clean.starts_with("/proxies") {
        "proxy"
    } else if clean.starts_with("/providers")
        || clean.starts_with("/antigravity")
        || clean.starts_with("/codex")
        || clean.starts_with("/freebuff")
        || clean.starts_with("/freecode")
        || clean.starts_with("/custom-providers")
        || clean.starts_with("/quotas")
    {
        "provider"
    } else {
        "action"
    };

    let summary = match (method.as_str(), clean) {
        ("PUT", "/proxies/test-config") => "Updated proxy pool test settings".to_string(),
        ("POST", "/proxies/test") => "Triggered manual test of all proxies".to_string(),
        ("POST", "/proxies/probe") => "Triggered manual egress IP probe of all proxies".to_string(),
        ("POST", "/proxies/import") => "Imported proxy nodes".to_string(),
        ("POST", "/proxies/batch-delete") => "Deleted selected proxy nodes".to_string(),
        ("POST", "/proxies/normalize-names") => "Renumbered proxy nodes sequentially".to_string(),
        ("POST", "/proxies") => "Added new proxy node".to_string(),
        ("POST", "/update/apply") => "Triggered in-app self-update".to_string(),
        ("PUT", "/settings") => "Updated gateway settings".to_string(),
        ("POST", "/maintenance/reset-cooldowns") => "Reset all cooldowns".to_string(),
        ("POST", "/maintenance/prune-logs") => "Manually pruned request logs".to_string(),
        ("POST", "/maintenance/factory-reset") => "Executed factory reset".to_string(),
        ("DELETE", "/logs") => "Cleared AI routing logs".to_string(),
        _ => format!("{method} {clean}"),
    };

    (source, summary)
}

async fn audit_admin_mutations(req: Request<Body>, next: Next) -> Response {
    let method = req.method().clone();
    if !matches!(
        method,
        Method::POST | Method::PUT | Method::PATCH | Method::DELETE
    ) {
        return next.run(req).await;
    }

    let raw_path = req.uri().path().to_string();
    let clean_path = raw_path
        .strip_prefix("/api/admin")
        .unwrap_or(raw_path.as_str())
        .to_string();

    if method == Method::DELETE && clean_path == "/system-logs" {
        return next.run(req).await;
    }

    let started = std::time::Instant::now();
    let resp = next.run(req).await;
    let status = resp.status().as_u16();
    let elapsed_ms = started.elapsed().as_millis() as u64;

    let (source, label) = classify_admin_mutation(&method, &clean_path);
    let level = if status >= 500 {
        "error"
    } else if status >= 400 {
        "warn"
    } else {
        "info"
    };

    let mut fields = serde_json::Map::new();
    fields.insert("method".into(), Value::String(method.to_string()));
    fields.insert("path".into(), Value::String(clean_path));
    fields.insert("status".into(), Value::from(status));
    fields.insert("elapsed_ms".into(), Value::from(elapsed_ms));

    tesie_core::record_system_log(
        level,
        source,
        "manual",
        "tesie_admin::action",
        format!("{label} ({status})"),
        Some(fields),
    );

    resp
}

fn extract_provided_token(headers: &HeaderMap) -> Option<&str> {
    headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| {
            s.trim()
                .strip_prefix("Bearer ")
                .or_else(|| s.trim().strip_prefix("bearer "))
        })
        .or_else(|| headers.get("x-admin-token").and_then(|v| v.to_str().ok()))
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

const MAX_FAILED_UNLOCK_ATTEMPTS: u32 = 5;
const UNLOCK_LOCKOUT_MS: i64 = 60_000;

/// In-memory failed-unlock tracker. Keyed by client address so one attacker cannot consume
/// the attempts of another, and pruned on every check so it cannot grow without bound.
///
/// Semantics: the first `MAX_FAILED_UNLOCK_ATTEMPTS` bad credentials each get a plain 401.
/// Once that many have been recorded, every further attempt from the same client — including
/// one carrying the correct credential — is refused until the lockout window expires.
#[derive(Default)]
pub struct AuthAttemptLimiter {
    inner: std::sync::Mutex<std::collections::HashMap<String, AttemptWindow>>,
}

#[derive(Clone, Copy)]
struct AttemptWindow {
    failures: u32,
    window_started_at: i64,
    seen_at: i64,
}

impl AuthAttemptLimiter {
    /// Returns the remaining lockout in milliseconds, or 0 when the caller may try again.
    pub fn retry_after_ms(&self, key: &str) -> i64 {
        let now = now_ms();
        let mut guard = match self.inner.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        guard.retain(|_, w| now - w.seen_at < UNLOCK_LOCKOUT_MS);

        let Some(w) = guard.get_mut(key) else {
            return 0;
        };
        if w.failures < MAX_FAILED_UNLOCK_ATTEMPTS {
            return 0;
        }
        let elapsed = now - w.window_started_at;
        if elapsed >= UNLOCK_LOCKOUT_MS {
            // Window expired: forget the failures so the client starts clean.
            guard.remove(key);
            return 0;
        }
        UNLOCK_LOCKOUT_MS - elapsed
    }

    pub fn record_failure(&self, key: &str) {
        let now = now_ms();
        let mut guard = match self.inner.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        let window = guard.entry(key.to_string()).or_insert(AttemptWindow {
            failures: 0,
            window_started_at: now,
            seen_at: now,
        });
        if now - window.window_started_at >= UNLOCK_LOCKOUT_MS {
            window.failures = 0;
            window.window_started_at = now;
        }
        window.failures = window.failures.saturating_add(1);
        window.seen_at = now;
    }

    pub fn record_success(&self, key: &str) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.remove(key);
        }
    }
}

fn client_key(headers: &HeaderMap) -> String {
    headers
        .get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.split(',').next())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("unknown")
        .to_string()
}

/// Resolves the credential the request must present: the env token wins, then the stored
/// dashboard password. `require_admin_auth` decides what happens when neither exists.
async fn require_admin_auth(
    State(state): State<AdminState>,
    headers: HeaderMap,
    req: Request,
    next: Next,
) -> std::result::Result<Response, Response> {
    // The status probe must stay reachable so the SPA can tell "locked" from "offline".
    if req.uri().path().ends_with("/auth/status") {
        return Ok(next.run(req).await);
    }

    let provided = extract_provided_token(&headers);
    let key = client_key(&headers);

    let env_token = state
        .admin_token
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let password_set = state
        .store
        .settings()
        .has_admin_password()
        .await
        .unwrap_or(false);

    if env_token.is_none() && !password_set {
        if state.require_admin_auth {
            return Err((
                StatusCode::UNAUTHORIZED,
                Json(json!({
                    "error": "admin auth is required but no ADMIN_TOKEN or dashboard password is configured"
                })),
            )
                .into_response());
        }
        return Ok(next.run(req).await);
    }

    let retry_after = state.auth_limiter.retry_after_ms(&key);
    if retry_after > 0 {
        return Err((
            StatusCode::TOO_MANY_REQUESTS,
            Json(json!({
                "error": "too many failed unlock attempts, try again shortly",
                "retry_after_ms": retry_after,
            })),
        )
            .into_response());
    }

    let Some(provided) = provided else {
        return Err(unauthorized());
    };

    // The env token short-circuits password verification, but a mismatch must still be
    // counted so an attacker cannot probe credentials for free.
    if let Some(expected) = env_token
        && ct_eq_str(expected, provided)
    {
        state.auth_limiter.record_success(&key);
        return Ok(next.run(req).await);
    }

    if password_set
        && state
            .store
            .settings()
            .verify_admin_password(provided)
            .await
            .unwrap_or(false)
    {
        state.auth_limiter.record_success(&key);
        return Ok(next.run(req).await);
    }

    // Record the failure, then reject. The next request from this client is gated by the
    // `retry_after_ms` check above, so a client gets exactly MAX plain rejections.
    state.auth_limiter.record_failure(&key);
    Err(unauthorized())
}

fn unauthorized() -> Response {
    (
        StatusCode::UNAUTHORIZED,
        Json(json!({ "error": "unauthorized admin request" })),
    )
        .into_response()
}

/// Length-checked, branch-free string comparison for the env token path.
fn ct_eq_str(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    a.iter()
        .zip(b.iter())
        .fold(0u8, |acc, (x, y)| acc | (x ^ y))
        == 0
}

async fn get_auth_status(
    State(state): State<AdminState>,
    headers: HeaderMap,
) -> std::result::Result<Json<Value>, Response> {
    let env_token_active = state
        .admin_token
        .as_deref()
        .map(str::trim)
        .is_some_and(|s| !s.is_empty());
    let password_set = state
        .store
        .settings()
        .has_admin_password()
        .await
        .unwrap_or(false);
    let protected = env_token_active || password_set || state.require_admin_auth;

    let provided = extract_provided_token(&headers);
    let authenticated = if !protected {
        true
    } else {
        let env_match = state
            .admin_token
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .zip(provided)
            .is_some_and(|(expected, given)| ct_eq_str(expected, given));
        env_match
            || match provided {
                Some(given) if password_set => state
                    .store
                    .settings()
                    .verify_admin_password(given)
                    .await
                    .unwrap_or(false),
                _ => false,
            }
    };

    Ok(Json(json!({
        "protected": protected,
        "authenticated": authenticated,
        "env_token_active": env_token_active,
        "password_set": password_set,
    })))
}

async fn get_status(State(state): State<AdminState>) -> std::result::Result<Json<Value>, Response> {
    let core_health = state.mihomo.health().await.ok();
    let total_proxies = state.store.proxies().count_proxies().await.map_err(err_resp)?;

    // Counted in SQL. This endpoint is polled every few seconds from every
    // dashboard route, so it must never build the quota list: doing that ran a
    // full-table UPDATE, a 12k-row insert and two 12k-row reads just to count
    // two values.
    // Scoped to IPs still present in the pool so the numbers match what the
    // quota views list (ip_quotas retains rows for removed proxies). Both counts
    // come from one pool scan.
    let status_counts = state
        .store
        .quotas()
        .count_live_ip_quotas_by_statuses(&["active", "cooldown"], false)
        .await
        .unwrap_or_default();
    let active_ips = status_counts.get("active").copied().unwrap_or(0);
    let cooling_ips = status_counts.get("cooldown").copied().unwrap_or(0);

    let data_dir = state
        .mihomo
        .work_dir()
        .parent()
        .unwrap_or_else(|| state.mihomo.work_dir())
        .to_string_lossy()
        .to_string();
    let auto_start_enabled = tokio::task::spawn_blocking(system::is_autostart_enabled)
        .await
        .unwrap_or(false);

    Ok(Json(json!({
        "status": "ok",
        "app_name": "Tesie",
        "core_name": "TesieCore",
        "core_healthy": core_health.is_some(),
        "core": core_health,
        "mihomo_healthy": core_health.is_some(),
        "mihomo": core_health,
        "data_dir": data_dir,
        "auto_start_enabled": auto_start_enabled,
        "total_proxies": total_proxies,
        "active_ips": active_ips,
        "cooling_ips": cooling_ips
    })))
}

#[derive(Deserialize)]
struct UpdateAutostartInput {
    enabled: bool,
}

async fn update_system_autostart(
    State(state): State<AdminState>,
    Json(input): Json<UpdateAutostartInput>,
) -> std::result::Result<Json<Value>, Response> {
    let data_dir = state
        .mihomo
        .work_dir()
        .parent()
        .unwrap_or_else(|| state.mihomo.work_dir());
    let daemon_exe = system::resolve_daemon_exe_path(data_dir);
    let daemon_exe_for_set = daemon_exe.clone();
    let enabled_flag = input.enabled;
    let enabled = tokio::task::spawn_blocking(move || {
        system::set_autostart_enabled(enabled_flag, &daemon_exe_for_set)
    })
    .await
    .map_err(|e| err_resp(TesRouteError::Internal(e.to_string())))?
    .map_err(|msg| err_resp(TesRouteError::Internal(msg)))?;
    Ok(Json(json!({
        "auto_start_enabled": enabled,
        "daemon_path": daemon_exe.to_string_lossy(),
        "data_dir": data_dir.to_string_lossy()
    })))
}

#[derive(Serialize)]
struct ProxyWithQuota {
    #[serde(flatten)]
    proxy: ProxyNode,
    ip_key: String,
    quota_status: Option<IpQuotaStatus>,
    window_started_at: Option<i64>,
    window_duration_ms: i64,
    requests_in_window: i64,
    max_requests_per_window: Option<i64>,
    tokens_in_window: i64,
    max_tokens_per_window: Option<i64>,
    total_requests: i64,
    total_prompt_tokens: i64,
    total_completion_tokens: i64,
    total_rate_limits: i64,
    cooldown_until: Option<i64>,
    backoff_level: i64,
    canonical_session_id: Option<String>,
    last_error: Option<String>,
    last_used_at: Option<i64>,
}

async fn list_models_admin(
    State(state): State<AdminState>,
) -> std::result::Result<Json<Value>, Response> {
    let fc_live = state.engine.freecode().live_models(false).await;
    state.catalog.set_live_freecode(fc_live);
    let models = state
        .catalog
        .list_models(
            &state.store,
            Some(&state.mihomo),
            &state.zen_base_url,
            state.fetch_live_models,
        )
        .await;
    Ok(Json(json!({ "object": "list", "data": models })))
}

/// Query for the paginated pool table. A large pool is paged server-side:
/// shipping every row with its quota made each dashboard poll a multi-megabyte
/// response, which is what made the page time out.
#[derive(Deserialize)]
struct ProxyListQuery {
    #[serde(default)]
    limit: Option<usize>,
    #[serde(default)]
    offset: Option<usize>,
    #[serde(default)]
    q: Option<String>,
    /// `all` | `healthy` | `timeout`
    #[serde(default)]
    status: Option<String>,
}

const PROXY_PAGE_DEFAULT: usize = 100;
const PROXY_PAGE_MAX: usize = 500;

async fn list_proxies(
    State(state): State<AdminState>,
    Query(query): Query<ProxyListQuery>,
) -> std::result::Result<Json<Value>, Response> {
    let (settings_res, proxies_res, mihomo_states_res, cooling_res) = tokio::join!(
        async { state.store.settings().get_settings().await },
        async { state.store.proxies().list_proxies_lean().await },
        state.mihomo.fetch_proxy_states(),
        async { state.store.quotas().count_ip_quotas_by_status("cooldown").await },
    );
    let settings = settings_res.map_err(err_resp)?;
    let mut proxies = proxies_res.map_err(err_resp)?;
    // Mihomo state is best-effort enrichment: report the failure instead of silently
    // rendering every proxy as not-alive.
    let mihomo_states = mihomo_states_res.ok();
    let mihomo_states_error = if mihomo_states.is_none() {
        Some("TesieCore proxy state unavailable; alive flags may be stale")
    } else {
        None
    };

    // Merge live Mihomo state as the authoritative source of truth before any
    // filtering, so `status` filtering and the summary agree with the rows.
    for proxy in proxies.iter_mut() {
        if let Some(st) = mihomo_states.as_ref().and_then(|m| m.get(&proxy.name)) {
            proxy.alive = st.alive;
            if st.alive {
                if let Some(d) = st.delay_ms {
                    proxy.latency_ms = Some(d);
                    proxy.last_delay_ms = Some(d);
                }
            } else {
                proxy.latency_ms = None;
                proxy.last_delay_ms = None;
            }
        }
    }

    // Summary over the whole external pool, so the header needs no rows at all.
    let mut healthy_count = 0usize;
    let mut delay_sum: i64 = 0;
    let mut delay_count: usize = 0;
    let mut distinct_ips = std::collections::HashSet::new();
    let mut external_total = 0usize;
    for proxy in proxies.iter().filter(|p| !p.is_direct) {
        external_total += 1;
        if proxy.alive {
            healthy_count += 1;
            if let Some(d) = proxy.latency_ms.filter(|d| *d > 0) {
                delay_sum += d;
                delay_count += 1;
            }
        }
        if let Some(ip) = proxy.ip.as_deref().filter(|ip| !ip.is_empty()) {
            distinct_ips.insert(ip);
        }
    }
    let cooling_count = cooling_res.unwrap_or(0);

    let q_lower = query
        .q
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_ascii_lowercase());
    let status_filter = query.status.as_deref().unwrap_or("all");

    let filtered: Vec<&ProxyNode> = proxies
        .iter()
        .filter(|p| !p.is_direct)
        .filter(|p| match status_filter {
            "healthy" => p.alive,
            "timeout" => !p.alive,
            _ => true,
        })
        .filter(|p| {
            let Some(q) = q_lower.as_deref() else {
                return true;
            };
            contains_ascii_ci(&p.name, q)
                || contains_ascii_ci(&p.proxy_type, q)
                || p.ip.as_deref().is_some_and(|v| contains_ascii_ci(v, q))
                || p.host.as_deref().is_some_and(|v| contains_ascii_ci(v, q))
                || p.port.map(|v| v.to_string()).is_some_and(|v| v.contains(q))
        })
        .collect();

    let total = filtered.len();
    let limit = query.limit.unwrap_or(PROXY_PAGE_DEFAULT).clamp(1, PROXY_PAGE_MAX);
    let offset = query.offset.unwrap_or(0).min(total);
    let page = &filtered[offset..(offset + limit).min(total)];

    // Quotas only for the rows actually being returned.
    let page_ip_keys: Vec<String> = page.iter().map(|p| p.ip_key()).collect();
    let quotas = state
        .store
        .quotas()
        .list_ip_quotas_for_keys(&page_ip_keys)
        .await
        .map_err(err_resp)?;

    let items: Vec<ProxyWithQuota> = page
        .iter()
        .map(|proxy| {
            let ip_key = proxy.ip_key();
            let q = quotas.get(&ip_key);
            ProxyWithQuota {
                proxy: (*proxy).clone(),
                ip_key,
                quota_status: q.map(|x| x.status),
                window_started_at: q.map(|x| x.window_started_at),
                window_duration_ms: q.map(|x| x.window_duration_ms).unwrap_or(3_600_000),
                requests_in_window: q.map(|x| x.requests_in_window).unwrap_or(0),
                max_requests_per_window: q.and_then(|x| x.max_requests_per_window),
                tokens_in_window: q.map(|x| x.tokens_in_window).unwrap_or(0),
                max_tokens_per_window: q.and_then(|x| x.max_tokens_per_window),
                total_requests: q.map(|x| x.total_requests).unwrap_or(0),
                total_prompt_tokens: q.map(|x| x.total_prompt_tokens).unwrap_or(0),
                total_completion_tokens: q.map(|x| x.total_completion_tokens).unwrap_or(0),
                total_rate_limits: q.map(|x| x.total_rate_limits).unwrap_or(0),
                cooldown_until: q.and_then(|x| x.cooldown_until),
                backoff_level: q.map(|x| x.backoff_level).unwrap_or(0),
                canonical_session_id: q.and_then(|x| x.canonical_session_id.clone()),
                last_error: q.and_then(|x| x.last_error.clone()),
                last_used_at: q.and_then(|x| x.last_used_at),
            }
        })
        .collect();

    Ok(Json(json!({
        "proxies": items,
        "total": total,
        "offset": offset,
        "limit": limit,
        "next_node_index": next_node_index_from_pool(&proxies),
        "summary": {
            "total": external_total,
            "healthy": healthy_count,
            "timeout": external_total.saturating_sub(healthy_count),
            "distinct_ips": distinct_ips.len(),
            "avg_delay_ms": if delay_count > 0 { Some(delay_sum / delay_count as i64) } else { None },
            "cooling": cooling_count,
        },
        "test_interval_sec": settings.proxy_test_interval_sec,
        "test_url": settings.proxy_test_url,
        "last_auto_test_at": state.mihomo.last_auto_test_at(),
        "state_warning": mihomo_states_error
    })))
}

/// Identity-only pool listing for the dropdowns and counters that views other
/// than the pool table need. Keeps a 12k-node pool at ~1 MB instead of the
/// full quota-joined payload.
async fn list_proxies_brief(
    State(state): State<AdminState>,
) -> std::result::Result<Json<Value>, Response> {
    let settings = state
        .store
        .settings()
        .get_settings()
        .await
        .map_err(err_resp)?;
    let proxies = state
        .store
        .proxies()
        .list_proxies_lean()
        .await
        .map_err(err_resp)?;
    let mihomo_states = state.mihomo.fetch_proxy_states().await.ok();

    let items: Vec<Value> = proxies
        .iter()
        .map(|p| {
            let alive = mihomo_states
                .as_ref()
                .and_then(|m| m.get(&p.name))
                .map(|s| s.alive)
                .unwrap_or(p.alive);
            let latency_ms = if alive { p.latency_ms } else { None };
            json!({
                "id": p.id,
                "name": p.name,
                "proxy_type": p.proxy_type,
                "ip": p.ip,
                "host": p.host,
                "port": p.port,
                "username": p.username,
                // Never ship proxy credentials on a list endpoint that several
                // dashboard views poll; the edit modal reads them from the
                // paginated `/proxies` page instead.
                "proxy_url": p.proxy_url,
                "is_direct": p.is_direct,
                "enabled": p.enabled,
                "alive": alive,
                "egress_ip": p.egress_ip,
                "latency_ms": latency_ms,
                "ip_key": p.ip_key(),
            })
        })
        .collect();

    Ok(Json(json!({
        "proxies": items,
        "test_interval_sec": settings.proxy_test_interval_sec,
        "test_url": settings.proxy_test_url,
        "last_auto_test_at": state.mihomo.last_auto_test_at(),
    })))
}

async fn create_proxy(
    State(state): State<AdminState>,
    Json(input): Json<CreateProxyInput>,
) -> std::result::Result<(StatusCode, Json<Value>), Response> {
    if let Some(raw_url) = input
        .proxy_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        tesie_proxy::config_gen::validate_proxy_url(raw_url).map_err(err_resp)?;
    }
    if let Some(raw_json) = input
        .raw_outbound_json
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let val: Value = serde_json::from_str(raw_json).map_err(|e| {
            err_resp(TesRouteError::BadRequest(format!(
                "invalid raw_outbound_json: {e}"
            )))
        })?;
        if !val.is_object() {
            return Err(err_resp(TesRouteError::BadRequest(
                "raw_outbound_json must be a JSON object".into(),
            )));
        }
    }

    let node = state
        .store
        .proxies()
        .upsert_proxy(input)
        .await
        .map_err(err_resp)?;
    state
        .mihomo
        .reload_from_store(&state.store)
        .await
        .map_err(err_resp)?;
    Ok((StatusCode::CREATED, Json(json!({ "proxy": node }))))
}

#[derive(Deserialize)]
struct ImportProxiesRequest {
    urls_text: String,
}

async fn import_proxies(
    State(state): State<AdminState>,
    Json(req): Json<ImportProxiesRequest>,
) -> std::result::Result<Json<Value>, Response> {
    let mut valid_lines = Vec::new();
    let mut skipped_lines = Vec::new();
    for raw_line in req.urls_text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        match tesie_proxy::config_gen::validate_proxy_url(line) {
            Ok(()) => valid_lines.push(line),
            Err(err) => skipped_lines.push(format!("{line}: {err}")),
        }
    }

    let filtered_text = valid_lines.join("\n");
    let nodes = state
        .store
        .proxies()
        .bulk_import_proxy_urls(&filtered_text)
        .await
        .map_err(err_resp)?;
    state
        .mihomo
        .reload_from_store(&state.store)
        .await
        .map_err(err_resp)?;

    Ok(Json(json!({
        "imported": nodes.len(),
        "skipped": skipped_lines,
        "proxies": nodes
    })))
}

#[derive(Deserialize, Default)]
struct UpdateProxyTestConfigRequest {
    test_interval_sec: Option<u64>,
    test_url: Option<String>,
}

async fn update_proxy_test_config(
    State(state): State<AdminState>,
    Json(req): Json<UpdateProxyTestConfigRequest>,
) -> std::result::Result<Json<Value>, Response> {
    let interval_changed = req.test_interval_sec.is_some();
    let url_changed = req.test_url.is_some();
    let settings = state
        .store
        .settings()
        .update_settings(UpdateSettingsInput {
            proxy_test_interval_sec: req.test_interval_sec.map(|v| v.clamp(5, 3600)),
            proxy_test_url: req.test_url,
            ..Default::default()
        })
        .await
        .map_err(err_resp)?;
    if interval_changed {
        state
            .mihomo
            .set_auto_test_interval_sec(settings.proxy_test_interval_sec);
    }
    if url_changed {
        if let Err(err) = state.mihomo.reload_from_store(&state.store).await {
            tracing::warn!(
                target: "tesie_proxy::reload",
                error = %err,
                "failed to reload TesieCore after updating proxy_test_url"
            );
        }
    }
    tracing::info!(
        target: "tesie_admin::proxy",
        log_source = "proxy",
        log_trigger = "manual",
        interval_sec = settings.proxy_test_interval_sec,
        test_url = %settings.proxy_test_url,
        "Updated proxy pool test configuration"
    );
    Ok(Json(json!({
        "test_interval_sec": settings.proxy_test_interval_sec,
        "test_url": settings.proxy_test_url,
        "last_auto_test_at": state.mihomo.last_auto_test_at()
    })))
}

async fn update_proxy(
    State(state): State<AdminState>,
    Path(id): Path<String>,
    Json(input): Json<UpdateProxyInput>,
) -> std::result::Result<Json<Value>, Response> {
    let node = state
        .store
        .proxies()
        .update_proxy(&id, input)
        .await
        .map_err(err_resp)?;
    state
        .mihomo
        .reload_from_store(&state.store)
        .await
        .map_err(err_resp)?;
    Ok(Json(json!({ "proxy": node })))
}

async fn delete_proxy(
    State(state): State<AdminState>,
    Path(id): Path<String>,
) -> std::result::Result<StatusCode, Response> {
    state
        .store
        .proxies()
        .delete_proxy(&id)
        .await
        .map_err(err_resp)?;
    let _ = state
        .store
        .provider_configs()
        .prune_deleted_proxy_ids(std::slice::from_ref(&id))
        .await;
    state
        .mihomo
        .reload_from_store(&state.store)
        .await
        .map_err(err_resp)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct BatchDeleteProxiesRequest {
    ids: Vec<String>,
}

async fn batch_delete_proxies(
    State(state): State<AdminState>,
    Json(req): Json<BatchDeleteProxiesRequest>,
) -> std::result::Result<Json<Value>, Response> {
    let deleted = state
        .store
        .proxies()
        .delete_proxies_batch(&req.ids)
        .await
        .map_err(err_resp)?;
    let _ = state
        .store
        .provider_configs()
        .prune_deleted_proxy_ids(&req.ids)
        .await;
    state
        .mihomo
        .reload_from_store(&state.store)
        .await
        .map_err(err_resp)?;
    Ok(Json(json!({ "deleted": deleted })))
}

async fn normalize_proxy_names(
    State(state): State<AdminState>,
) -> std::result::Result<Json<Value>, Response> {
    let renamed = state
        .store
        .proxies()
        .normalize_all_external_names_to_nodes()
        .await
        .map_err(err_resp)?;
    state
        .mihomo
        .reload_from_store(&state.store)
        .await
        .map_err(err_resp)?;
    Ok(Json(json!({ "renamed": renamed })))
}

#[derive(Deserialize, Default)]
struct ProbeQuery {
    url: Option<String>,
}

async fn test_all_proxies(
    State(state): State<AdminState>,
    Query(q): Query<ProbeQuery>,
) -> std::result::Result<Json<Value>, Response> {
    let states = state
        .mihomo
        .test_all_delays(&state.store, q.url.as_deref())
        .await
        .map_err(err_resp)?;
    Ok(Json(json!({
        "tested": states,
        "last_auto_test_at": state.mihomo.last_auto_test_at()
    })))
}

async fn test_single_proxy(
    State(state): State<AdminState>,
    Path(id): Path<String>,
    Query(q): Query<ProbeQuery>,
) -> std::result::Result<Json<Value>, Response> {
    let node = state
        .store
        .proxies()
        .get_proxy(&id)
        .await
        .map_err(err_resp)?
        .ok_or_else(|| err_resp(TesRouteError::NotFound(format!("proxy {id} not found"))))?;

    let effective_url = if let Some(u) = q.url.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(u.to_string())
    } else {
        state
            .store
            .settings()
            .get_settings()
            .await
            .ok()
            .map(|s| s.proxy_test_url)
    };

    let delay_res = state
        .mihomo
        .test_proxy_delay(&node.name, effective_url.as_deref(), 5000)
        .await;
    let delay = match delay_res {
        Ok(d) => d,
        Err(err) if err.to_string().contains("404") || err.to_string().contains("Resource not found") => {
            // Self-heal if TesieCore's running proxy list fell out of sync with SQLite
            let _ = state.mihomo.reload_from_store(&state.store).await;
            state
                .mihomo
                .test_proxy_delay(&node.name, effective_url.as_deref(), 5000)
                .await
                .map_err(|e| err_resp(TesRouteError::ProxyRelay(format!("Proxy '{}' check failed: {e}", node.name))))?
        }
        Err(err) => {
            return Err(err_resp(TesRouteError::ProxyRelay(format!(
                "Proxy '{}' check failed: {err}",
                node.name
            ))));
        }
    };
    let alive = delay.is_some();
    let now = now_ms();

    state
        .store
        .proxies()
        .sync_mihomo_delay(&node.name, alive, delay, now)
        .await
        .map_err(err_resp)?;

    if alive && node.egress_ip.is_none() && q.url.is_none() {
        if let Ok(probe) = state.mihomo.probe_proxy(&node.name, None).await {
            let _ = state
                .store
                .proxies()
                .update_proxy_probe(&node.id, &probe.egress_ip, delay.unwrap_or(probe.delay_ms), now)
                .await;
        }
    }

    let updated = state
        .store
        .proxies()
        .get_proxy(&node.id)
        .await
        .map_err(err_resp)?;
    Ok(Json(json!({
        "proxy": updated,
        "alive": alive,
        "latency_ms": delay
    })))
}

async fn probe_all_proxies(
    State(state): State<AdminState>,
    Query(q): Query<ProbeQuery>,
) -> std::result::Result<Json<Value>, Response> {
    if q.url.as_deref().is_some_and(|u| !u.trim().is_empty()) {
        let results = state
            .mihomo
            .probe_all_enabled(&state.store, q.url.as_deref())
            .await
            .map_err(err_resp)?;
        return Ok(Json(json!({ "probed": results })));
    }
    let states = state
        .mihomo
        .test_all_delays(&state.store, None)
        .await
        .map_err(err_resp)?;
    Ok(Json(json!({
        "probed": states,
        "last_auto_test_at": state.mihomo.last_auto_test_at()
    })))
}

async fn probe_single_proxy(
    State(state): State<AdminState>,
    Path(id): Path<String>,
    Query(q): Query<ProbeQuery>,
) -> std::result::Result<Json<Value>, Response> {
    if q.url.as_deref().is_some_and(|u| !u.trim().is_empty()) {
        let node = state
            .store
            .proxies()
            .get_proxy(&id)
            .await
            .map_err(err_resp)?
            .ok_or_else(|| err_resp(TesRouteError::NotFound(format!("proxy {id} not found"))))?;

        let probe = state
            .mihomo
            .probe_proxy(&node.name, q.url.as_deref())
            .await
            .map_err(err_resp)?;
        let updated = state
            .store
            .proxies()
            .update_proxy_probe(&node.id, &probe.egress_ip, probe.delay_ms, now_ms())
            .await
            .map_err(err_resp)?;
        return Ok(Json(json!({ "proxy": updated, "probe": probe })));
    }
    test_single_proxy(State(state), Path(id), Query(q)).await
}

#[derive(Deserialize, Default)]
struct QuotaListQuery {
    #[serde(default)]
    limit: Option<usize>,
    #[serde(default)]
    offset: Option<usize>,
}

const QUOTA_PAGE_MAX: usize = 1000;

async fn list_ip_quotas(
    State(state): State<AdminState>,
    Query(query): Query<QuotaListQuery>,
) -> std::result::Result<Json<Value>, Response> {
    let now = now_ms();
    let default_ovh = || tesie_core::ProviderConfig {
        provider_id: "ovh".into(),
        enabled: true,
        proxy_mode: "all".into(),
        selected_proxy_ids: Vec::new(),
        window_duration_ms: 60_000,
        max_requests_per_window: Some(2),
        max_tokens_per_window: None,
        session_ttl_ms: 14_400_000,
        thinking_level: "auto".into(),
        max_attempts: Some(5),
        probe_enabled: false,
        probe_interval_sec: 60,
        routing_strategy: "round-robin".into(),
        routing_sticky_requests: 1,
        warp_pool_slice: None,
        updated_at: now,
    };

    let (oc_cfg_res, ovh_cfg_res, kilocode_cfg_res, full_pool_res) = tokio::join!(
        async { state.store.provider_configs().get_or_default("opencode").await },
        async { state.store.provider_configs().get_or_default("ovh").await },
        async { state.store.provider_configs().get_or_default("kilocode").await },
        async { state.store.proxies().list_proxies_lean().await },
    );
    let oc_cfg = oc_cfg_res.map_err(err_resp)?;
    let ovh_cfg = ovh_cfg_res.unwrap_or_else(|_| default_ovh());
    let full_pool = full_pool_res.map_err(err_resp)?;

    let oc_pool = proxies_for_cfg(&full_pool, &oc_cfg);
    let ovh_pool = proxies_for_cfg(&full_pool, &ovh_cfg);
    let kilocode_cfg = kilocode_cfg_res.ok();
    let kilocode_pool = kilocode_cfg
        .as_ref()
        .map(|cfg| proxies_for_cfg(&full_pool, cfg));
    let (oc_quotas_res, ovh_quotas_res, kilocode_quotas_res) = tokio::join!(
        async {
            state
                .store
                .quotas()
                .list_ip_quotas_for_config_with_proxies(&oc_cfg, oc_pool, now)
                .await
        },
        async {
            state
                .store
                .quotas()
                .list_ip_quotas_for_config_with_proxies(&ovh_cfg, ovh_pool, now)
                .await
        },
        async {
            match (kilocode_cfg.as_ref(), kilocode_pool) {
                (Some(cfg), Some(pool)) => state
                    .store
                    .quotas()
                    .list_ip_quotas_for_config_with_proxies(cfg, pool, now)
                    .await
                    .ok(),
                _ => None,
            }
        },
    );
    let mut all_quotas = oc_quotas_res.map_err(err_resp)?;
    if let Ok(ovh_quotas) = ovh_quotas_res {
        all_quotas.extend(ovh_quotas);
    }
    if let Some(kilocode_quotas) = kilocode_quotas_res {
        all_quotas.extend(kilocode_quotas);
    }

    // Whole-set counters so the UI never needs every row to show a total.
    let total = all_quotas.len();
    let active = all_quotas
        .iter()
        .filter(|q| q.quota.status == IpQuotaStatus::Active)
        .count();
    let cooling = all_quotas
        .iter()
        .filter(|q| q.quota.status == IpQuotaStatus::Cooldown)
        .count();

    // Pagination is opt-in: the quota view pages and filters client-side over the
    // full set, so truncating by default would silently hide rows and corrupt its
    // counts. Callers that only need a window can pass limit/offset.
    let offset = query.offset.unwrap_or(0).min(total);
    let limit = query
        .limit
        .unwrap_or(total.saturating_sub(offset))
        .clamp(1, QUOTA_PAGE_MAX.max(1));
    let page: Vec<_> = all_quotas.into_iter().skip(offset).take(limit).collect();

    let probe_status = state.engine.quota_probe_status().await;
    Ok(Json(json!({
        "ip_quotas": page,
        "total": total,
        "offset": offset,
        "limit": limit,
        "summary": {
            "total": total,
            "active": active,
            "cooling": cooling,
        },
        "proxy_mode": oc_cfg.proxy_mode,
        "selected_proxy_count": oc_cfg.selected_proxy_ids.len(),
        "refreshed_at": now,
        "refresh_interval_sec": probe_status.interval_sec,
        "probe_status": probe_status
    })))
}

async fn check_ip_quotas_live(
    State(state): State<AdminState>,
) -> std::result::Result<Json<Value>, Response> {
    let oc_cfg = state
        .store
        .provider_configs()
        .get_or_default("opencode")
        .await
        .map_err(err_resp)?;
    let summary = state
        .engine
        .probe_ip_quotas_live(true)
        .await
        .map_err(err_resp)?;
    let quotas = state
        .store
        .quotas()
        .list_ip_quotas_for_config(&oc_cfg)
        .await
        .map_err(err_resp)?;
    let probe_status = state.engine.quota_probe_status().await;
    Ok(Json(json!({
        "summary": summary,
        "ip_quotas": quotas,
        "proxy_mode": oc_cfg.proxy_mode,
        "selected_proxy_count": oc_cfg.selected_proxy_ids.len(),
        "probe_status": probe_status
    })))
}

async fn reset_all_cooling_quotas(
    State(state): State<AdminState>,
) -> std::result::Result<Json<Value>, Response> {
    let res = state
        .engine
        .verify_and_reset_all_cooling()
        .await
        .map_err(err_resp)?;
    Ok(Json(json!(res)))
}

async fn reset_ip_quota(
    State(state): State<AdminState>,
    Path(ip_key): Path<String>,
) -> std::result::Result<Json<Value>, Response> {
    let res = state
        .engine
        .verify_and_reset_ip_quota(&ip_key)
        .await
        .map_err(err_resp)?;
    Ok(Json(json!(res)))
}

async fn update_ip_quota_limits(
    State(state): State<AdminState>,
    Path(ip_key): Path<String>,
    Json(input): Json<UpdateIpQuotaLimitsInput>,
) -> std::result::Result<Json<Value>, Response> {
    let quota = state
        .store
        .quotas()
        .update_ip_quota_limits(&ip_key, input, now_ms())
        .await
        .map_err(err_resp)?;
    Ok(Json(json!({ "quota": quota })))
}

#[derive(Serialize)]
struct RedactedConnection {
    pub id: String,
    pub provider_id: String,
    pub name: String,
    pub has_api_key: bool,
    pub api_key_preview: Option<String>,
    pub proxy_node_id: Option<String>,
    pub enabled: bool,
    pub cooldown_until: Option<i64>,
    pub backoff_level: i64,
    pub last_error: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

impl From<ProviderConnection> for RedactedConnection {
    fn from(c: ProviderConnection) -> Self {
        let preview = c.api_key.as_deref().map(|k| {
            let head: String = k.chars().take(6).collect();
            format!("{head}***")
        });
        Self {
            id: c.id,
            provider_id: c.provider_id,
            name: c.name,
            has_api_key: c.api_key.as_ref().is_some_and(|s| !s.is_empty()),
            api_key_preview: preview,
            proxy_node_id: c.proxy_node_id,
            enabled: c.enabled,
            cooldown_until: c.cooldown_until,
            backoff_level: c.backoff_level,
            last_error: c.last_error,
            created_at: c.created_at,
            updated_at: c.updated_at,
        }
    }
}

async fn list_antigravity_accounts(
    State(state): State<AdminState>,
) -> std::result::Result<Json<Value>, Response> {
    let accounts = state
        .engine
        .antigravity()
        .list_accounts_with_partitions()
        .await
        .map_err(err_resp)?;
    Ok(Json(json!({ "accounts": accounts })))
}

async fn start_antigravity_oauth(
    State(state): State<AdminState>,
) -> std::result::Result<Json<Value>, Response> {
    let started = state
        .engine
        .antigravity()
        .start_oauth()
        .await
        .map_err(err_resp)?;
    Ok(Json(json!(started)))
}

async fn poll_antigravity_oauth(
    State(state): State<AdminState>,
    Path(oauth_state): Path<String>,
) -> std::result::Result<Json<Value>, Response> {
    let Some(status) = state.engine.antigravity().poll_oauth(&oauth_state) else {
        return Err(err_resp(TesRouteError::NotFound(
            "OAuth state not found or expired".into(),
        )));
    };
    Ok(Json(json!(status)))
}

#[derive(Deserialize)]
struct CompleteAntigravityOAuthRequest {
    callback_url: String,
    #[serde(default)]
    redirect_uri: Option<String>,
}

async fn complete_antigravity_oauth(
    State(state): State<AdminState>,
    Json(req): Json<CompleteAntigravityOAuthRequest>,
) -> std::result::Result<Json<Value>, Response> {
    let conn = state
        .engine
        .antigravity()
        .complete_oauth_manual(&req.callback_url, req.redirect_uri.as_deref())
        .await
        .map_err(err_resp)?;
    let accounts = state
        .engine
        .antigravity()
        .list_accounts_with_partitions()
        .await
        .map_err(err_resp)?;
    Ok(Json(json!({
        "connection": RedactedConnection::from(conn),
        "accounts": accounts
    })))
}

#[derive(Deserialize)]
struct ImportAntigravityAccountRequest {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    email: Option<String>,
    refresh_token: String,
    #[serde(default)]
    project_id: Option<String>,
}

async fn import_antigravity_account(
    State(state): State<AdminState>,
    Json(req): Json<ImportAntigravityAccountRequest>,
) -> std::result::Result<Json<Value>, Response> {
    let conn = state
        .engine
        .antigravity()
        .import_refresh_token(
            req.name.as_deref(),
            req.email.as_deref(),
            &req.refresh_token,
            req.project_id.as_deref(),
        )
        .await
        .map_err(err_resp)?;
    let accounts = state
        .engine
        .antigravity()
        .list_accounts_with_partitions()
        .await
        .map_err(err_resp)?;
    Ok(Json(json!({
        "connection": RedactedConnection::from(conn),
        "accounts": accounts
    })))
}

async fn refresh_antigravity_quotas(
    State(state): State<AdminState>,
) -> std::result::Result<Json<Value>, Response> {
    let refreshed = state
        .engine
        .antigravity()
        .refresh_all_account_quotas()
        .await
        .map_err(err_resp)?;
    let accounts = state
        .engine
        .antigravity()
        .list_accounts_with_partitions()
        .await
        .map_err(err_resp)?;
    Ok(Json(json!({
        "refreshed": refreshed,
        "accounts": accounts
    })))
}

async fn refresh_single_antigravity_quota(
    State(state): State<AdminState>,
    Path(id): Path<String>,
) -> std::result::Result<Json<Value>, Response> {
    let quota = state
        .engine
        .antigravity()
        .refresh_single_account_quota(&id)
        .await
        .map_err(err_resp)?;
    let accounts = state
        .engine
        .antigravity()
        .list_accounts_with_partitions()
        .await
        .map_err(err_resp)?;
    Ok(Json(json!({
        "quota": quota,
        "accounts": accounts
    })))
}

async fn list_codex_accounts(
    State(state): State<AdminState>,
) -> std::result::Result<Json<Value>, Response> {
    let accounts = state.engine.codex().list_accounts().await.map_err(err_resp)?;
    Ok(Json(json!({ "accounts": accounts })))
}

async fn start_codex_oauth(
    State(state): State<AdminState>,
) -> std::result::Result<Json<Value>, Response> {
    let started = state.engine.codex().start_oauth().await.map_err(err_resp)?;
    Ok(Json(json!(started)))
}

async fn poll_codex_oauth(
    State(state): State<AdminState>,
    Path(oauth_state): Path<String>,
) -> std::result::Result<Json<Value>, Response> {
    let Some(status) = state.engine.codex().poll_oauth(&oauth_state) else {
        return Err(err_resp(TesRouteError::NotFound(
            "OAuth state not found or expired".into(),
        )));
    };
    Ok(Json(json!(status)))
}

#[derive(Deserialize)]
struct CompleteCodexOAuthRequest {
    callback_url: String,
    #[serde(default)]
    redirect_uri: Option<String>,
    #[serde(default)]
    code_verifier: Option<String>,
}

async fn complete_codex_oauth(
    State(state): State<AdminState>,
    Json(req): Json<CompleteCodexOAuthRequest>,
) -> std::result::Result<Json<Value>, Response> {
    let conn = state
        .engine
        .codex()
        .complete_oauth_manual(
            &req.callback_url,
            req.redirect_uri.as_deref(),
            req.code_verifier.as_deref(),
        )
        .await
        .map_err(err_resp)?;
    let accounts = state.engine.codex().list_accounts().await.map_err(err_resp)?;
    Ok(Json(json!({
        "connection": RedactedConnection::from(conn),
        "accounts": accounts
    })))
}

#[derive(Deserialize)]
struct ImportCodexAccountRequest {
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    email_hint: Option<String>,
    refresh_token: String,
}

async fn import_codex_account(
    State(state): State<AdminState>,
    Json(req): Json<ImportCodexAccountRequest>,
) -> std::result::Result<Json<Value>, Response> {
    let conn = state
        .engine
        .codex()
        .import_refresh_token(
            req.label.as_deref(),
            req.email_hint.as_deref(),
            &req.refresh_token,
        )
        .await
        .map_err(err_resp)?;
    let accounts = state.engine.codex().list_accounts().await.map_err(err_resp)?;
    Ok(Json(json!({
        "connection": RedactedConnection::from(conn),
        "accounts": accounts
    })))
}

async fn refresh_codex_quotas(
    State(state): State<AdminState>,
) -> std::result::Result<Json<Value>, Response> {
    let refreshed = state
        .engine
        .codex()
        .refresh_all_account_quotas()
        .await
        .map_err(err_resp)?;
    let accounts = state.engine.codex().list_accounts().await.map_err(err_resp)?;
    Ok(Json(json!({
        "refreshed": refreshed,
        "accounts": accounts
    })))
}

async fn refresh_single_codex_quota(
    State(state): State<AdminState>,
    Path(id): Path<String>,
) -> std::result::Result<Json<Value>, Response> {
    let quota = state
        .engine
        .codex()
        .refresh_single_account_quota(&id)
        .await
        .map_err(err_resp)?;
    let accounts = state.engine.codex().list_accounts().await.map_err(err_resp)?;
    Ok(Json(json!({
        "quota": quota,
        "accounts": accounts
    })))
}

async fn redeem_codex_credit(
    State(state): State<AdminState>,
    Path(id): Path<String>,
) -> std::result::Result<Json<Value>, Response> {
    let quota = state
        .engine
        .codex()
        .redeem_reset_credit(&id)
        .await
        .map_err(err_resp)?;
    let accounts = state.engine.codex().list_accounts().await.map_err(err_resp)?;
    Ok(Json(json!({
        "quota": quota,
        "accounts": accounts
    })))
}

async fn list_freebuff_accounts(
    State(state): State<AdminState>,
) -> std::result::Result<Json<Value>, Response> {
    let accounts = state
        .engine
        .freebuff()
        .list_accounts()
        .await
        .map_err(err_resp)?;
    Ok(Json(json!({ "accounts": accounts })))
}

async fn start_freebuff_oauth(
    State(state): State<AdminState>,
) -> std::result::Result<Json<Value>, Response> {
    let started = state
        .engine
        .freebuff()
        .start_oauth()
        .await
        .map_err(err_resp)?;
    Ok(Json(json!(started)))
}

async fn poll_freebuff_oauth(
    State(state): State<AdminState>,
    Path(oauth_state): Path<String>,
) -> std::result::Result<Json<Value>, Response> {
    let Some(status) = state.engine.freebuff().poll_oauth(&oauth_state) else {
        return Err(err_resp(TesRouteError::NotFound(
            "OAuth state not found or expired".into(),
        )));
    };
    Ok(Json(json!(status)))
}

#[derive(Deserialize)]
struct ImportFreebuffAccountRequest {
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    email_hint: Option<String>,
    #[serde(default, alias = "auth_token", alias = "token")]
    auth_token: String,
}

async fn import_freebuff_account(
    State(state): State<AdminState>,
    Json(req): Json<ImportFreebuffAccountRequest>,
) -> std::result::Result<Json<Value>, Response> {
    let conn = state
        .engine
        .freebuff()
        .import_token(req.label.as_deref(), req.email_hint.as_deref(), &req.auth_token)
        .await
        .map_err(err_resp)?;
    let accounts = state
        .engine
        .freebuff()
        .list_accounts()
        .await
        .map_err(err_resp)?;
    Ok(Json(json!({
        "connection": RedactedConnection::from(conn),
        "accounts": accounts
    })))
}

async fn refresh_freebuff_quotas(
    State(state): State<AdminState>,
) -> std::result::Result<Json<Value>, Response> {
    let refreshed = state
        .engine
        .freebuff()
        .refresh_all_account_quotas()
        .await
        .map_err(err_resp)?;
    let accounts = state
        .engine
        .freebuff()
        .list_accounts()
        .await
        .map_err(err_resp)?;
    Ok(Json(json!({
        "refreshed": refreshed,
        "accounts": accounts
    })))
}

async fn refresh_single_freebuff_quota(
    State(state): State<AdminState>,
    Path(id): Path<String>,
) -> std::result::Result<Json<Value>, Response> {
    let quota = state
        .engine
        .freebuff()
        .refresh_single_account_quota(&id)
        .await
        .map_err(err_resp)?;
    let accounts = state
        .engine
        .freebuff()
        .list_accounts()
        .await
        .map_err(err_resp)?;
    Ok(Json(json!({
        "quota": quota,
        "accounts": accounts
    })))
}

async fn list_freecode_accounts(
    State(state): State<AdminState>,
) -> std::result::Result<Json<Value>, Response> {
    let accounts = state
        .engine
        .freecode()
        .list_accounts()
        .await
        .map_err(err_resp)?;
    Ok(Json(json!({ "accounts": accounts })))
}

async fn start_freecode_oauth(
    State(state): State<AdminState>,
) -> std::result::Result<Json<Value>, Response> {
    let started = state
        .engine
        .freecode()
        .start_oauth()
        .await
        .map_err(err_resp)?;
    Ok(Json(json!(started)))
}

async fn poll_freecode_oauth(
    State(state): State<AdminState>,
    Path(oauth_state): Path<String>,
) -> std::result::Result<Json<Value>, Response> {
    let Some(status) = state.engine.freecode().poll_oauth(&oauth_state) else {
        return Err(err_resp(TesRouteError::NotFound(
            "OAuth state not found or expired".into(),
        )));
    };
    Ok(Json(json!(status)))
}

#[derive(Deserialize)]
struct ImportFreecodeAccountRequest {
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    email_hint: Option<String>,
    #[serde(
        default,
        alias = "auth_token",
        alias = "token",
        alias = "refresh_token",
        alias = "credential"
    )]
    auth_token: String,
}

async fn import_freecode_account(
    State(state): State<AdminState>,
    Json(req): Json<ImportFreecodeAccountRequest>,
) -> std::result::Result<Json<Value>, Response> {
    let conn = state
        .engine
        .freecode()
        .import_token(
            req.label.as_deref(),
            req.email_hint.as_deref(),
            &req.auth_token,
        )
        .await
        .map_err(err_resp)?;
    let accounts = state
        .engine
        .freecode()
        .list_accounts()
        .await
        .map_err(err_resp)?;
    Ok(Json(json!({
        "connection": RedactedConnection::from(conn),
        "accounts": accounts
    })))
}

async fn refresh_freecode_quotas(
    State(state): State<AdminState>,
) -> std::result::Result<Json<Value>, Response> {
    let refreshed = state
        .engine
        .freecode()
        .refresh_all_account_quotas()
        .await
        .map_err(err_resp)?;
    let accounts = state
        .engine
        .freecode()
        .list_accounts()
        .await
        .map_err(err_resp)?;
    Ok(Json(json!({
        "refreshed": refreshed,
        "accounts": accounts
    })))
}

#[derive(Deserialize)]
struct CustomModelInput {
    #[serde(alias = "model", alias = "id")]
    model_id: String,
}

/// Custom providers declare their model list directly, so the custom-model registry only
/// applies to the built-in providers.
fn builtin_provider_id(id: &str) -> std::result::Result<String, Response> {
    match tesie_core::ProviderKind::from_id(id) {
        Some(provider) => Ok(provider.id().to_string()),
        None => Err(err_resp(TesRouteError::BadRequest(format!(
            "custom models are only supported for built-in providers, got '{id}'"
        )))),
    }
}

async fn list_provider_custom_models(
    State(state): State<AdminState>,
    Path(id): Path<String>,
) -> std::result::Result<Json<Value>, Response> {
    ensure_provider_exists(&state, &id).await?;
    // Normalize provider aliases (`fc` -> `freecode`) so the read matches the stored rows.
    let provider = tesie_core::ProviderKind::from_id(&id)
        .map(|p| p.id().to_string())
        .unwrap_or(id);
    let models = state
        .store
        .custom_models()
        .list_for_provider(&provider)
        .await
        .map_err(err_resp)?;
    Ok(Json(json!({ "custom_models": models })))
}

async fn add_provider_custom_model(
    State(state): State<AdminState>,
    Path(id): Path<String>,
    Json(input): Json<CustomModelInput>,
) -> std::result::Result<Json<Value>, Response> {
    ensure_provider_exists(&state, &id).await?;
    let provider = builtin_provider_id(&id)?;
    let custom = state
        .store
        .custom_models()
        .add(&provider, &input.model_id)
        .await
        .map_err(err_resp)?;
    Ok(Json(json!({ "custom_models": custom })))
}

async fn remove_provider_custom_model(
    State(state): State<AdminState>,
    Path(id): Path<String>,
    Json(input): Json<CustomModelInput>,
) -> std::result::Result<Json<Value>, Response> {
    ensure_provider_exists(&state, &id).await?;
    let provider = builtin_provider_id(&id)?;
    let custom = state
        .store
        .custom_models()
        .remove(&provider, &input.model_id)
        .await
        .map_err(err_resp)?;
    Ok(Json(json!({ "custom_models": custom })))
}

async fn refresh_single_freecode_quota(
    State(state): State<AdminState>,
    Path(id): Path<String>,
) -> std::result::Result<Json<Value>, Response> {
    let quota = state
        .engine
        .freecode()
        .refresh_single_account_quota(&id)
        .await
        .map_err(err_resp)?;
    let accounts = state
        .engine
        .freecode()
        .list_accounts()
        .await
        .map_err(err_resp)?;
    Ok(Json(json!({
        "quota": quota,
        "accounts": accounts
    })))
}

async fn list_connections(
    State(state): State<AdminState>,
) -> std::result::Result<Json<Value>, Response> {
    let conns: Vec<RedactedConnection> = state
        .store
        .connections()
        .list_connections()
        .await
        .map_err(err_resp)?
        .into_iter()
        .map(RedactedConnection::from)
        .collect();
    Ok(Json(json!({ "connections": conns })))
}

async fn create_connection(
    State(state): State<AdminState>,
    Json(input): Json<CreateConnectionInput>,
) -> std::result::Result<(StatusCode, Json<Value>), Response> {
    let conn = state
        .store
        .connections()
        .create_connection(input)
        .await
        .map_err(err_resp)?;
    Ok((
        StatusCode::CREATED,
        Json(json!({ "connection": RedactedConnection::from(conn) })),
    ))
}

async fn update_connection(
    State(state): State<AdminState>,
    Path(id): Path<String>,
    Json(input): Json<UpdateConnectionInput>,
) -> std::result::Result<Json<Value>, Response> {
    let conn = state
        .store
        .connections()
        .update_connection(&id, input)
        .await
        .map_err(err_resp)?;
    Ok(Json(json!({ "connection": RedactedConnection::from(conn) })))
}

async fn delete_connection(
    State(state): State<AdminState>,
    Path(id): Path<String>,
) -> std::result::Result<StatusCode, Response> {
    state
        .store
        .connections()
        .delete_connection(&id)
        .await
        .map_err(err_resp)?;
    Ok(StatusCode::NO_CONTENT)
}

/// Case-insensitive substring test that avoids allocating a lowercased copy.
/// The pool filter runs over every proxy on each poll, so a per-row `String`
/// allocation was measurable at 12k nodes.
fn contains_ascii_ci(haystack: &str, needle_lower: &str) -> bool {
    if needle_lower.is_empty() {
        return true;
    }
    let h = haystack.as_bytes();
    let n = needle_lower.as_bytes();
    if n.len() > h.len() {
        return false;
    }
    h.windows(n.len())
        .any(|w| w.eq_ignore_ascii_case(n))
}

/// Highest `NODE - N` index in an already-loaded pool, +1. Avoids re-reading and
/// re-parsing every proxy name on each poll just to pick the next default name.
fn next_node_index_from_pool(pool: &[ProxyNode]) -> usize {
    pool.iter()
        .filter(|p| !p.is_direct)
        .filter_map(|p| tesie_store::proxies::parse_node_number(&p.name))
        .max()
        .unwrap_or(0)
        + 1
}

/// Applies a provider's proxy-selection mode to an already-loaded pool.
///
/// Mirrors `ProxiesRepo::list_for_provider_config` without re-reading the pool,
/// so handlers that need several provider views scan the table once instead of
/// once per provider (a 12k-row scan each time).
fn proxies_for_cfg(pool: &[ProxyNode], cfg: &tesie_core::ProviderConfig) -> Vec<ProxyNode> {
    tesie_core::proxies_for_mode(
        pool,
        cfg.proxy_mode.as_str(),
        &cfg.selected_proxy_ids,
        cfg.warp_pool_slice,
    )
}
fn redact_api_key(k: &ApiKeyRecord) -> Value {
    json!({
        "id": k.id,
        "name": k.name,
        "key_prefix": k.key_prefix,
        "quota_tokens_limit": k.quota_tokens_limit,
        "quota_tokens_used": k.quota_tokens_used,
        "quota_requests_limit": k.quota_requests_limit,
        "quota_requests_used": k.quota_requests_used,
        "enabled": k.enabled,
        "created_at": k.created_at,
        "last_used_at": k.last_used_at
    })
}

async fn list_keys(State(state): State<AdminState>) -> std::result::Result<Json<Value>, Response> {
    let keys: Vec<Value> = state
        .store
        .keys()
        .list_keys()
        .await
        .map_err(err_resp)?
        .into_iter()
        .map(|k| redact_api_key(&k))
        .collect();
    Ok(Json(json!({ "keys": keys })))
}

async fn create_key(
    State(state): State<AdminState>,
    Json(input): Json<CreateApiKeyInput>,
) -> std::result::Result<(StatusCode, Json<Value>), Response> {
    let created = state
        .store
        .keys()
        .create_key(input)
        .await
        .map_err(err_resp)?;
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "id": created.record.id,
            "name": created.record.name,
            "key_prefix": created.record.key_prefix,
            "raw_key": created.raw_key,
            "quota_tokens_limit": created.record.quota_tokens_limit,
            "quota_requests_limit": created.record.quota_requests_limit,
            "created_at": created.record.created_at
        })),
    ))
}

async fn update_key(
    State(state): State<AdminState>,
    Path(id): Path<String>,
    Json(input): Json<UpdateApiKeyInput>,
) -> std::result::Result<Json<Value>, Response> {
    let updated = state
        .store
        .keys()
        .update_key(&id, input)
        .await
        .map_err(err_resp)?;
    Ok(Json(json!({ "key": redact_api_key(&updated) })))
}

async fn delete_key(
    State(state): State<AdminState>,
    Path(id): Path<String>,
) -> std::result::Result<StatusCode, Response> {
    state
        .store
        .keys()
        .delete_key(&id)
        .await
        .map_err(err_resp)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize, Default)]
struct UsageQuery {
    limit: Option<i64>,
    period: Option<String>,
}

async fn get_usage(
    State(state): State<AdminState>,
    Query(q): Query<UsageQuery>,
) -> std::result::Result<Json<Value>, Response> {
    let summary = state
        .store
        .usage()
        .summarize_usage_for_period(q.period.as_deref().unwrap_or("all"), q.limit.unwrap_or(50))
        .await
        .map_err(err_resp)?;
    Ok(Json(json!(summary)))
}

fn public_favicon_url_for_cp(cp: &CustomProvider) -> Option<String> {
    match cp.favicon_url.as_deref() {
        Some(raw) if raw.starts_with("data:") => {
            Some(format!("/api/custom-providers/{}/icon?v={}", cp.id, cp.updated_at))
        }
        other => other.map(str::to_string),
    }
}

async fn get_topology(
    State(state): State<AdminState>,
) -> std::result::Result<Json<Value>, Response> {
    let now_ts = tesie_store::now_ms();
    let (
        mihomo_health_res,
        mihomo_states_res,
        proxies_res,
        oc_cfg_res,
        ag_cfg_res,
        ovh_cfg_res,
        kilocode_cfg_res,
        openai_cfg_res,
        codex_cfg_res,
        freebuff_cfg_res,
        freecode_cfg_res,
        usage_res,
        ag_accounts_res,
        openai_conns_res,
        codex_accounts_res,
        freebuff_accounts_res,
        freecode_accounts_res,
        combos_res,
        custom_providers_res,
    ) = tokio::join!(
        state.mihomo.health(),
        state.mihomo.fetch_proxy_states(),
        async { state.store.proxies().list_proxies_lean().await },
        async { state.store.provider_configs().get_or_default("opencode").await },
        async { state.store.provider_configs().get_or_default("antigravity").await },
        async { state.store.provider_configs().get_or_default("ovh").await },
        async { state.store.provider_configs().get_or_default("kilocode").await },
        async { state.store.provider_configs().get_or_default("openai").await },
        async { state.store.provider_configs().get_or_default("codex").await },
        async { state.store.provider_configs().get_or_default("freebuff").await },
        async { state.store.provider_configs().get_or_default("freecode").await },
        async { state.store.usage().summarize_usage_for_period("24h", 15).await },
        state.engine.antigravity().list_accounts_with_partitions(),
        async { state.store.connections().list_for_provider("openai").await },
        state.engine.codex().list_accounts(),
        state.engine.freebuff().list_accounts(),
        state.engine.freecode().list_accounts(),
        async { state.store.combos().list_combos().await },
        async { state.store.custom_providers().list().await },
    );

    let mihomo_health = mihomo_health_res.ok();
    let mihomo_states = mihomo_states_res.ok();
    let proxies = proxies_res.map_err(err_resp)?;
    let oc_cfg = oc_cfg_res.map_err(err_resp)?;
    let ag_cfg = ag_cfg_res.map_err(err_resp)?;
    let ovh_cfg = ovh_cfg_res.unwrap_or_else(|_| tesie_core::ProviderConfig {
        provider_id: "ovh".into(),
        enabled: true,
        proxy_mode: "all".into(),
        selected_proxy_ids: Vec::new(),
        window_duration_ms: 60_000,
        max_requests_per_window: Some(2),
        max_tokens_per_window: None,
        session_ttl_ms: 14_400_000,
        thinking_level: "auto".into(),
        max_attempts: Some(5),
        probe_enabled: false,
        probe_interval_sec: 60,
        routing_strategy: "round-robin".into(),
        routing_sticky_requests: 1,
        warp_pool_slice: None,
        updated_at: now_ts,
    });
    let kilocode_cfg = kilocode_cfg_res.map_err(err_resp)?;
    let openai_cfg = openai_cfg_res.map_err(err_resp)?;
    let codex_cfg = codex_cfg_res.map_err(err_resp)?;
    let freebuff_cfg = freebuff_cfg_res.map_err(err_resp)?;
    let freecode_cfg = freecode_cfg_res.map_err(err_resp)?;
    let usage = usage_res.map_err(err_resp)?;
    let ag_accounts = ag_accounts_res.unwrap_or_default();
    let openai_conns = openai_conns_res.unwrap_or_default();
    let codex_accounts = codex_accounts_res.unwrap_or_default();
    let freebuff_accounts = freebuff_accounts_res.unwrap_or_default();
    let freecode_accounts = freecode_accounts_res.unwrap_or_default();
    let combos = combos_res.unwrap_or_default();
    let custom_providers = custom_providers_res.unwrap_or_default();

    // Reuse the pool already loaded above instead of scanning all proxies again.
    let oc_pool = proxies_for_cfg(&proxies, &oc_cfg);
    let ovh_pool = proxies_for_cfg(&proxies, &ovh_cfg);
    let kilocode_pool = proxies_for_cfg(&proxies, &kilocode_cfg);
    let kilocode_total = kilocode_pool.len();
    let (quotas_res, ovh_cands_res, kilocode_cands_res) = tokio::join!(
        async {
            state
                .store
                .quotas()
                .list_ip_quotas_for_config_with_proxies(&oc_cfg, oc_pool, now_ts)
                .await
        },
        async {
            state
                .store
                .quotas()
                .select_healthy_ovh_candidates_with_proxies(now_ts, &ovh_cfg, ovh_pool, |p| {
                    mihomo_states
                        .as_ref()
                        .and_then(|m| m.get(&p.name))
                        .map(|s| s.alive)
                        .unwrap_or(p.alive)
                })
                .await
        },
        async {
            state
                .store
                .quotas()
                .select_healthy_rate_limited_candidates_with_proxies(
                    "kilocode",
                    3_600_000,
                    Some(200),
                    now_ts,
                    &kilocode_cfg,
                    kilocode_pool,
                    |p| {
                        mihomo_states
                            .as_ref()
                            .and_then(|m| m.get(&p.name))
                            .map(|s| s.alive)
                            .unwrap_or(p.alive)
                    },
                )
                .await
        },
    );
    let quotas = quotas_res.map_err(err_resp)?;
    let ovh_cands = ovh_cands_res.unwrap_or_default();
    let kilocode_cands = kilocode_cands_res.unwrap_or_default();

    let active_ips = quotas
        .iter()
        .filter(|q| q.quota.status == IpQuotaStatus::Active)
        .count();
    let cooling_ips = quotas
        .iter()
        .filter(|q| q.quota.status == IpQuotaStatus::Cooldown)
        .count();
    let probed_ips = quotas
        .iter()
        .filter(|q| !q.quota.ip_key.starts_with("unprobed:"))
        .count();

    let mut healthy_proxies = 0usize;
    let mut unhealthy_proxies = 0usize;
    for p in &proxies {
        let is_alive = mihomo_states
            .as_ref()
            .and_then(|m| m.get(&p.name))
            .map(|s| s.alive)
            .unwrap_or(p.alive);
        if is_alive {
            healthy_proxies += 1;
        } else {
            unhealthy_proxies += 1;
        }
    }

    let oc_usage = usage
        .by_provider
        .iter()
        .find(|p| p.provider_id == "opencode");
    let ag_usage = usage
        .by_provider
        .iter()
        .find(|p| p.provider_id == "antigravity");

    let ag_ready_accounts = ag_accounts
        .iter()
        .filter(|a| a.enabled && a.status == "ready")
        .count();
    let ag_cooling_accounts = ag_accounts
        .iter()
        .filter(|a| a.enabled && a.status == "cooldown")
        .count();

    let mut providers = vec![
        json!({
            "id": "opencode",
            "name": "OpenCode Free",
            "color": "#E56A4A",
            "logo": "/providers/opencode.png",
            "enabled": oc_cfg.enabled,
            "quota_strategy": "ip_pool",
            "selection_strategy": normalize_routing_strategy(&oc_cfg.routing_strategy, default_routing_strategy_for("opencode")),
            "proxy_mode": oc_cfg.proxy_mode,
            "active_units": active_ips,
            "cooling_units": cooling_ips,
            "total_requests": oc_usage.map(|x| x.total_requests).unwrap_or(0),
            "total_tokens": oc_usage.map(|x| x.total_tokens).unwrap_or(0),
            "avg_tokens_per_sec": oc_usage.map(|x| x.avg_tokens_per_sec).unwrap_or(0.0)
        }),
        json!({
            "id": "antigravity",
            "name": "Antigravity",
            "color": "#38BDF8",
            "logo": "/providers/antigravity.png",
            "enabled": ag_cfg.enabled,
            "quota_strategy": "account",
            "selection_strategy": normalize_routing_strategy(&ag_cfg.routing_strategy, default_routing_strategy_for("antigravity")),
            "proxy_mode": ag_cfg.proxy_mode,
            "active_units": ag_ready_accounts,
            "cooling_units": ag_cooling_accounts,
            "total_requests": ag_usage.map(|x| x.total_requests).unwrap_or(0),
            "total_tokens": ag_usage.map(|x| x.total_tokens).unwrap_or(0),
            "avg_tokens_per_sec": ag_usage.map(|x| x.avg_tokens_per_sec).unwrap_or(0.0)
        }),
    ];

    let ovh_usage = usage.by_provider.iter().find(|p| p.provider_id == "ovh");
    let ovh_active = ovh_cands.len();
    let ovh_total = proxies.len();
    let ovh_cooling = ovh_total.saturating_sub(ovh_active);

    providers.push(json!({
        "id": "ovh",
        "name": "OVHcloud",
        "color": "#0053D6",
        "logo": "/providers/ovh.png",
        "enabled": ovh_cfg.enabled,
        "quota_strategy": "ip_pool",
        "selection_strategy": normalize_routing_strategy(&ovh_cfg.routing_strategy, default_routing_strategy_for("ovh")),
        "proxy_mode": ovh_cfg.proxy_mode,
        "active_units": ovh_active,
        "cooling_units": ovh_cooling,
        "total_requests": ovh_usage.map(|x| x.total_requests).unwrap_or(0),
        "total_tokens": ovh_usage.map(|x| x.total_tokens).unwrap_or(0),
        "avg_tokens_per_sec": ovh_usage.map(|x| x.avg_tokens_per_sec).unwrap_or(0.0)
    }));

    let kilocode_usage = usage.by_provider.iter().find(|p| p.provider_id == "kilocode");
    let kilocode_active = kilocode_cands.len();
    let kilocode_cooling = kilocode_total.saturating_sub(kilocode_active);

    providers.push(json!({
        "id": "kilocode",
        "name": "KiloCode",
        "color": "#FACC15",
        "logo": "/providers/kilocode.png",
        "enabled": kilocode_cfg.enabled,
        "quota_strategy": "ip_pool",
        "selection_strategy": normalize_routing_strategy(&kilocode_cfg.routing_strategy, default_routing_strategy_for("kilocode")),
        "proxy_mode": kilocode_cfg.proxy_mode,
        "active_units": kilocode_active,
        "cooling_units": kilocode_cooling,
        "total_requests": kilocode_usage.map(|x| x.total_requests).unwrap_or(0),
        "total_tokens": kilocode_usage.map(|x| x.total_tokens).unwrap_or(0),
        "avg_tokens_per_sec": kilocode_usage.map(|x| x.avg_tokens_per_sec).unwrap_or(0.0)
    }));

    let openai_usage = usage.by_provider.iter().find(|p| p.provider_id == "openai");
    let openai_active = openai_conns
        .iter()
        .filter(|c| {
            c.enabled
                && c.api_key.as_deref().map_or(false, |k| !k.trim().is_empty())
                && c.cooldown_until.map_or(true, |cd| cd <= now_ts)
        })
        .count();
    let openai_cooling = openai_conns
        .iter()
        .filter(|c| c.enabled && c.cooldown_until.map_or(false, |cd| cd > now_ts))
        .count();

    providers.push(json!({
        "id": "openai",
        "name": "OpenAI",
        "color": "#10A37F",
        "logo": "/providers/openai.png",
        "enabled": openai_cfg.enabled,
        "quota_strategy": "api_key",
        "selection_strategy": normalize_routing_strategy(&openai_cfg.routing_strategy, default_routing_strategy_for("openai")),
        "proxy_mode": openai_cfg.proxy_mode,
        "active_units": openai_active,
        "cooling_units": openai_cooling,
        "total_requests": openai_usage.map(|x| x.total_requests).unwrap_or(0),
        "total_tokens": openai_usage.map(|x| x.total_tokens).unwrap_or(0),
        "avg_tokens_per_sec": openai_usage.map(|x| x.avg_tokens_per_sec).unwrap_or(0.0)
    }));

    let codex_usage = usage.by_provider.iter().find(|p| p.provider_id == "codex");
    let codex_active = codex_accounts
        .iter()
        .filter(|a| a.enabled && a.status == "ready")
        .count();
    let codex_cooling = codex_accounts
        .iter()
        .filter(|a| a.enabled && a.status == "cooling")
        .count();

    providers.push(json!({
        "id": "codex",
        "name": "OpenAI Codex",
        "color": "#10A37F",
        "logo": "/providers/codex.png",
        "enabled": codex_cfg.enabled,
        "quota_strategy": "account",
        "selection_strategy": normalize_routing_strategy(&codex_cfg.routing_strategy, default_routing_strategy_for("codex")),
        "proxy_mode": codex_cfg.proxy_mode,
        "active_units": codex_active,
        "cooling_units": codex_cooling,
        "total_requests": codex_usage.map(|x| x.total_requests).unwrap_or(0),
        "total_tokens": codex_usage.map(|x| x.total_tokens).unwrap_or(0),
        "avg_tokens_per_sec": codex_usage.map(|x| x.avg_tokens_per_sec).unwrap_or(0.0)
    }));

    let freebuff_usage = usage.by_provider.iter().find(|p| p.provider_id == "freebuff");
    let freebuff_active = freebuff_accounts
        .iter()
        .filter(|a| a.enabled && a.status == "ready")
        .count();
    let freebuff_cooling = freebuff_accounts
        .iter()
        .filter(|a| a.enabled && a.status == "cooling")
        .count();

    providers.push(json!({
        "id": "freebuff",
        "name": "Freebuff",
        "color": "#F97316",
        "logo": "/providers/freebuff.png",
        "enabled": freebuff_cfg.enabled,
        "quota_strategy": "account",
        "selection_strategy": normalize_routing_strategy(&freebuff_cfg.routing_strategy, default_routing_strategy_for("freebuff")),
        "proxy_mode": freebuff_cfg.proxy_mode,
        "active_units": freebuff_active,
        "cooling_units": freebuff_cooling,
        "total_requests": freebuff_usage.map(|x| x.total_requests).unwrap_or(0),
        "total_tokens": freebuff_usage.map(|x| x.total_tokens).unwrap_or(0),
        "avg_tokens_per_sec": freebuff_usage.map(|x| x.avg_tokens_per_sec).unwrap_or(0.0)
    }));

    let freecode_usage = usage.by_provider.iter().find(|p| p.provider_id == "freecode");
    let freecode_active = freecode_accounts
        .iter()
        .filter(|a| a.enabled && a.status == "ready")
        .count();
    let freecode_cooling = freecode_accounts
        .iter()
        .filter(|a| a.enabled && a.status == "cooling")
        .count();

    providers.push(json!({
        "id": "freecode",
        "name": "FreeCode",
        "color": "#7C3AED",
        "logo": "/providers/freecode.png",
        "enabled": freecode_cfg.enabled,
        "quota_strategy": "account",
        "selection_strategy": normalize_routing_strategy(&freecode_cfg.routing_strategy, default_routing_strategy_for("freecode")),
        "proxy_mode": freecode_cfg.proxy_mode,
        "active_units": freecode_active,
        "cooling_units": freecode_cooling,
        "total_requests": freecode_usage.map(|x| x.total_requests).unwrap_or(0),
        "total_tokens": freecode_usage.map(|x| x.total_tokens).unwrap_or(0),
        "avg_tokens_per_sec": freecode_usage.map(|x| x.avg_tokens_per_sec).unwrap_or(0.0)
    }));

    // One IN(...) query for every custom provider instead of one read per provider.
    let cp_cfg_ids: Vec<String> = custom_providers.iter().map(|cp| cp.id.clone()).collect();
    let cp_cfgs = state
        .store
        .provider_configs()
        .get_or_defaults(&cp_cfg_ids)
        .await
        .unwrap_or_default();
    for (cp, cp_cfg) in custom_providers.into_iter().zip(cp_cfgs.into_iter()) {
        let cp_cfg = cp_cfg;
        let cp_usage = usage.by_provider.iter().find(|p| p.provider_id == cp.id);
        let icon_url = public_favicon_url_for_cp(&cp);
        providers.push(json!({
            "id": cp.id,
            "name": cp.name,
            "prefix": cp.prefix,
            "is_custom": true,
            "color": cp.color,
            "logo": icon_url,
            "enabled": cp.enabled && cp_cfg.enabled,
            "quota_strategy": "api_key",
            "selection_strategy": normalize_routing_strategy(&cp_cfg.routing_strategy, "fallback"),
            "proxy_mode": cp_cfg.proxy_mode,
            "active_units": cp.api_keys.len(),
            "cooling_units": 0,
            "total_requests": cp_usage.map(|x| x.total_requests).unwrap_or(0),
            "total_tokens": cp_usage.map(|x| x.total_tokens).unwrap_or(0),
            "avg_tokens_per_sec": cp_usage.map(|x| x.avg_tokens_per_sec).unwrap_or(0.0)
        }));
    }

    let active_requests = state.engine.active_requests_snapshot();
    let (last_provider, error_provider) = state.engine.recent_provider_signals();

    Ok(Json(json!({
        "core_healthy": mihomo_health.is_some(),
        "core": mihomo_health,
        "mihomo_healthy": mihomo_health.is_some(),
        "mihomo": mihomo_health,
        "active_requests": active_requests,
        "last_provider": last_provider,
        "error_provider": error_provider,
        "bridge_event": state.engine.last_bridge_event(),
        "bridge_stats": state.engine.bridge_stats(),
        "proxy_summary": {
            "total_proxies": proxies.iter().filter(|p| !p.is_direct).count(),
            "healthy_proxies": healthy_proxies,
            "unhealthy_proxies": unhealthy_proxies,
            "probed_ips": probed_ips,
            "active_ips": active_ips,
            "cooling_ips": cooling_ips
        },
        "providers": providers,
        "combos": combos,
        "antigravity_accounts": ag_accounts
    })))
}

async fn get_provider_quotas(
    State(state): State<AdminState>,
) -> std::result::Result<Json<Value>, Response> {
    let now = now_ms();
    let default_ovh = || tesie_core::ProviderConfig {
        provider_id: "ovh".into(),
        enabled: true,
        proxy_mode: "all".into(),
        selected_proxy_ids: Vec::new(),
        window_duration_ms: 60_000,
        max_requests_per_window: Some(2),
        max_tokens_per_window: None,
        session_ttl_ms: 14_400_000,
        thinking_level: "auto".into(),
        max_attempts: Some(5),
        probe_enabled: false,
        probe_interval_sec: 60,
        routing_strategy: "round-robin".into(),
        routing_sticky_requests: 1,
        warp_pool_slice: None,
        updated_at: now,
    };

    let (
        oc_cfg_res,
        ag_cfg_res,
        ovh_cfg_res,
        kilocode_cfg_res,
        codex_cfg_res,
        freebuff_cfg_res,
        freecode_cfg_res,
        full_pool_res,
        ag_accounts_res,
        codex_accounts_res,
        freebuff_accounts_res,
        freecode_accounts_res,
        oc_probe,
        ag_probe,
        _,
    ) = tokio::join!(
        async { state.store.provider_configs().get_or_default("opencode").await },
        async { state.store.provider_configs().get_or_default("antigravity").await },
        async { state.store.provider_configs().get_or_default("ovh").await },
        async { state.store.provider_configs().get_or_default("kilocode").await },
        async { state.store.provider_configs().get_or_default("codex").await },
        async { state.store.provider_configs().get_or_default("freebuff").await },
        async { state.store.provider_configs().get_or_default("freecode").await },
        async { state.store.proxies().list_proxies_lean().await },
        state.engine.antigravity().list_accounts_with_partitions(),
        state.engine.codex().list_accounts(),
        state.engine.freebuff().list_accounts(),
        state.engine.freecode().list_accounts(),
        state.engine.quota_probe_status(),
        state.engine.antigravity().probe_status(),
        async { state.store.quotas().refresh_windows_and_cooldowns(now).await },
    );

    let oc_cfg = oc_cfg_res.map_err(err_resp)?;
    let ag_cfg = ag_cfg_res.map_err(err_resp)?;
    let ovh_cfg = ovh_cfg_res.unwrap_or_else(|_| default_ovh());
    let kilocode_cfg = kilocode_cfg_res.map_err(err_resp)?;
    let full_pool = full_pool_res.map_err(err_resp)?;
    let ag_accounts = ag_accounts_res.unwrap_or_default();
    let codex_accounts = codex_accounts_res.unwrap_or_default();
    let freebuff_accounts = freebuff_accounts_res.unwrap_or_default();
    let freecode_accounts = freecode_accounts_res.unwrap_or_default();

    let oc_proxies = proxies_for_cfg(&full_pool, &oc_cfg);
    let ovh_proxies = proxies_for_cfg(&full_pool, &ovh_cfg);
    let ovh_total = ovh_proxies.len();
    let kilocode_proxies = proxies_for_cfg(&full_pool, &kilocode_cfg);
    let kilocode_total = kilocode_proxies.len();

    let (quotas_res, ovh_cands_res, kilocode_cands_res) = tokio::join!(
        async {
            state
                .store
                .quotas()
                .list_ip_quotas_for_config_with_proxies(&oc_cfg, oc_proxies, now)
                .await
        },
        async {
            state
                .store
                .quotas()
                .select_healthy_ovh_candidates_with_proxies(now, &ovh_cfg, ovh_proxies, |_| true)
                .await
        },
        async {
            state
                .store
                .quotas()
                .select_healthy_rate_limited_candidates_with_proxies(
                    "kilocode",
                    3_600_000,
                    Some(200),
                    now,
                    &kilocode_cfg,
                    kilocode_proxies,
                    |_| true,
                )
                .await
        },
    );
    let quotas = quotas_res.map_err(err_resp)?;
    let ovh_cands = ovh_cands_res.unwrap_or_default();
    let kilocode_cands = kilocode_cands_res.unwrap_or_default();

    let oc_active = quotas
        .iter()
        .filter(|q| q.quota.status == IpQuotaStatus::Active)
        .count();
    let oc_cooling = quotas
        .iter()
        .filter(|q| q.quota.status == IpQuotaStatus::Cooldown)
        .count();
    let oc_probed = quotas
        .iter()
        .filter(|q| !q.quota.ip_key.starts_with("unprobed:"))
        .count();

    let ag_active = ag_accounts
        .iter()
        .filter(|a| a.enabled && a.status == "ready")
        .count();
    let ag_cooling = ag_accounts
        .iter()
        .filter(|a| a.enabled && a.status == "cooldown")
        .count();

    let oc_strategy = normalize_routing_strategy(
        &oc_cfg.routing_strategy,
        default_routing_strategy_for("opencode"),
    );
    let ag_strategy = normalize_routing_strategy(
        &ag_cfg.routing_strategy,
        default_routing_strategy_for("antigravity"),
    );

    let mut providers = vec![json!({
        "id": "opencode",
        "name": "OpenCode Free",
        "description": "Per-IP quota tracking across selected TesieCore proxies with configurable IP routing strategy and queued-until-verified probing.",
        "strategy": "ip_pool",
        "selection_strategy": oc_strategy,
        "routing_strategy": oc_strategy,
        "routing_sticky_requests": oc_cfg.routing_sticky_requests,
        "unit_label": "Exit IP",
        "active_count": oc_active,
        "cooling_count": oc_cooling,
        "probed_count": oc_probed,
        "quotas_count": quotas.len(),
        "proxy_mode": oc_cfg.proxy_mode,
        "window_duration_ms": oc_cfg.window_duration_ms,
        "default_max_requests": oc_cfg.max_requests_per_window,
        "default_max_tokens": oc_cfg.max_tokens_per_window,
        "probe_enabled": oc_cfg.probe_enabled,
        "probe_interval_sec": oc_cfg.probe_interval_sec,
        "probe_status": oc_probe,
        "refresh_interval_sec": oc_cfg.probe_interval_sec,
        "refreshed_at": now
    })];

    if !ag_accounts.is_empty() {
        providers.push(json!({
            "id": "antigravity",
            "name": "Antigravity",
            "description": "Per-account & per-model Google Cloud Code quota tracking with disjoint Smart Proxy Partitioning and configurable multi-account routing.",
            "strategy": "account",
            "selection_strategy": ag_strategy,
            "routing_strategy": ag_strategy,
            "routing_sticky_requests": ag_cfg.routing_sticky_requests,
            "unit_label": "Account",
            "active_count": ag_active,
            "cooling_count": ag_cooling,
            "probed_count": ag_accounts.len(),
            "quotas_count": ag_accounts.len(),
            "proxy_mode": ag_cfg.proxy_mode,
            "window_duration_ms": ag_cfg.window_duration_ms,
            "probe_enabled": ag_cfg.probe_enabled,
            "probe_interval_sec": ag_cfg.probe_interval_sec,
            "probe_status": ag_probe,
            "refresh_interval_sec": ag_cfg.probe_interval_sec,
            "refreshed_at": now
        }));
    }

    let ovh_strategy = normalize_routing_strategy(
        &ovh_cfg.routing_strategy,
        default_routing_strategy_for("ovh"),
    );
    let ovh_active = ovh_cands.len();
    let ovh_cooling = ovh_total.saturating_sub(ovh_active);

    providers.push(json!({
        "id": "ovh",
        "name": "OVHcloud",
        "description": "Per-IP rate tracking across proxy pool (2 requests/minute per IP) with automatic cooldown and rolling 60s windows.",
        "strategy": "ip_pool",
        "selection_strategy": ovh_strategy,
        "routing_strategy": ovh_strategy,
        "routing_sticky_requests": ovh_cfg.routing_sticky_requests,
        "unit_label": "Exit IP",
        "active_count": ovh_active,
        "cooling_count": ovh_cooling,
        "probed_count": ovh_total,
        "quotas_count": ovh_total,
        "proxy_mode": ovh_cfg.proxy_mode,
        "window_duration_ms": ovh_cfg.window_duration_ms,
        "default_max_requests": ovh_cfg.max_requests_per_window,
        "default_max_tokens": ovh_cfg.max_tokens_per_window,
        "probe_enabled": false,
        "probe_interval_sec": 60,
        "probe_status": json!({ "status": "idle" }),
        "refresh_interval_sec": 60,
        "refreshed_at": now
    }));

    let kilocode_strategy = normalize_routing_strategy(
        &kilocode_cfg.routing_strategy,
        default_routing_strategy_for("kilocode"),
    );
    let kilocode_active = kilocode_cands.len();
    let kilocode_cooling = kilocode_total.saturating_sub(kilocode_active);

    providers.push(json!({
        "id": "kilocode",
        "name": "KiloCode",
        "description": "Per-IP rate tracking across proxy pool (200 requests/hour per IP) with automatic cooldown and rolling 1h windows.",
        "strategy": "ip_pool",
        "selection_strategy": kilocode_strategy,
        "routing_strategy": kilocode_strategy,
        "routing_sticky_requests": kilocode_cfg.routing_sticky_requests,
        "unit_label": "Exit IP",
        "active_count": kilocode_active,
        "cooling_count": kilocode_cooling,
        "probed_count": kilocode_total,
        "quotas_count": kilocode_total,
        "proxy_mode": kilocode_cfg.proxy_mode,
        "window_duration_ms": kilocode_cfg.window_duration_ms,
        "default_max_requests": kilocode_cfg.max_requests_per_window,
        "default_max_tokens": kilocode_cfg.max_tokens_per_window,
        "probe_enabled": false,
        "probe_interval_sec": 60,
        "probe_status": json!({ "status": "idle" }),
        "refresh_interval_sec": 60,
        "refreshed_at": now
    }));

    if !codex_accounts.is_empty() {
        let codex_cfg = codex_cfg_res.unwrap_or_else(|_| tesie_core::ProviderConfig {
                provider_id: "codex".into(),
                enabled: true,
                proxy_mode: "all".into(),
                selected_proxy_ids: Vec::new(),
                window_duration_ms: 60_000,
                max_requests_per_window: None,
                max_tokens_per_window: None,
                session_ttl_ms: 14_400_000,
                thinking_level: "auto".into(),
                max_attempts: None,
                probe_enabled: true,
                probe_interval_sec: 60,
                routing_strategy: "round-robin".into(),
                routing_sticky_requests: 1,
                warp_pool_slice: None,
                updated_at: now,
            });
        let codex_strategy = normalize_routing_strategy(
            &codex_cfg.routing_strategy,
            default_routing_strategy_for("codex"),
        );
        let codex_active = codex_accounts
            .iter()
            .filter(|a| a.enabled && a.status == "ready")
            .count();
        let codex_cooling = codex_accounts
            .iter()
            .filter(|a| a.enabled && a.status == "cooling")
            .count();

        providers.push(json!({
            "id": "codex",
            "name": "OpenAI Codex",
            "description": "Per-account rate limit and quota tracking via ChatGPT backend API (5-hour rolling session limit, weekly quota, and reset credits).",
            "strategy": "account",
            "selection_strategy": codex_strategy,
            "routing_strategy": codex_strategy,
            "routing_sticky_requests": codex_cfg.routing_sticky_requests,
            "unit_label": "Account",
            "active_count": codex_active,
            "cooling_count": codex_cooling,
            "probed_count": codex_accounts.len(),
            "quotas_count": codex_accounts.len(),
            "proxy_mode": codex_cfg.proxy_mode,
            "window_duration_ms": codex_cfg.window_duration_ms,
            "probe_enabled": codex_cfg.probe_enabled,
            "probe_interval_sec": codex_cfg.probe_interval_sec,
            "probe_status": json!({ "status": "idle" }),
            "refresh_interval_sec": codex_cfg.probe_interval_sec,
            "refreshed_at": now
        }));
    }

    if !freebuff_accounts.is_empty() {
        let freebuff_cfg = freebuff_cfg_res.unwrap_or_else(|_| tesie_core::ProviderConfig {
            provider_id: "freebuff".into(),
            enabled: true,
            proxy_mode: "all".into(),
            selected_proxy_ids: Vec::new(),
            window_duration_ms: 60_000,
            max_requests_per_window: None,
            max_tokens_per_window: None,
            session_ttl_ms: 14_400_000,
            thinking_level: "auto".into(),
            max_attempts: None,
            probe_enabled: false,
            probe_interval_sec: 60,
            routing_strategy: "round-robin".into(),
            routing_sticky_requests: 1,
            warp_pool_slice: None,
            updated_at: now,
        });
        let freebuff_strategy = normalize_routing_strategy(
            &freebuff_cfg.routing_strategy,
            default_routing_strategy_for("freebuff"),
        );
        let freebuff_active = freebuff_accounts
            .iter()
            .filter(|a| a.enabled && a.status == "ready")
            .count();
        let freebuff_cooling = freebuff_accounts
            .iter()
            .filter(|a| a.enabled && a.status == "cooling")
            .count();

        providers.push(json!({
            "id": "freebuff",
            "name": "Freebuff",
            "description": "Per-account free-tier quota tracking for freebuff.com Codebuff sessions (5 limited sessions per day).",
            "strategy": "account",
            "selection_strategy": freebuff_strategy,
            "routing_strategy": freebuff_strategy,
            "routing_sticky_requests": freebuff_cfg.routing_sticky_requests,
            "unit_label": "Account",
            "active_count": freebuff_active,
            "cooling_count": freebuff_cooling,
            "probed_count": freebuff_accounts.len(),
            "quotas_count": freebuff_accounts.len(),
            "proxy_mode": freebuff_cfg.proxy_mode,
            "window_duration_ms": freebuff_cfg.window_duration_ms,
            "probe_enabled": freebuff_cfg.probe_enabled,
            "probe_interval_sec": freebuff_cfg.probe_interval_sec,
            "probe_status": json!({ "status": "idle" }),
            "refresh_interval_sec": freebuff_cfg.probe_interval_sec,
            "refreshed_at": now
        }));
    }

    if !freecode_accounts.is_empty() {
        let freecode_cfg = freecode_cfg_res.unwrap_or_else(|_| tesie_core::ProviderConfig {
            provider_id: "freecode".into(),
            enabled: true,
            proxy_mode: "all".into(),
            selected_proxy_ids: Vec::new(),
            window_duration_ms: 60_000,
            max_requests_per_window: None,
            max_tokens_per_window: None,
            session_ttl_ms: 14_400_000,
            thinking_level: "auto".into(),
            max_attempts: None,
            probe_enabled: false,
            probe_interval_sec: 60,
            routing_strategy: "round-robin".into(),
            routing_sticky_requests: 1,
            warp_pool_slice: None,
            updated_at: now,
        });
        let freecode_strategy = normalize_routing_strategy(
            &freecode_cfg.routing_strategy,
            default_routing_strategy_for("freecode"),
        );
        let freecode_active = freecode_accounts
            .iter()
            .filter(|a| a.enabled && a.status == "ready")
            .count();
        let freecode_cooling = freecode_accounts
            .iter()
            .filter(|a| a.enabled && a.status == "cooling")
            .count();

        providers.push(json!({
            "id": "freecode",
            "name": "FreeCode",
            "description": "Per-account daily allowance tracking for freecode.sh desktop upstream (DPoP device OAuth, Anthropic Messages).",
            "strategy": "account",
            "selection_strategy": freecode_strategy,
            "routing_strategy": freecode_strategy,
            "routing_sticky_requests": freecode_cfg.routing_sticky_requests,
            "unit_label": "Account",
            "active_count": freecode_active,
            "cooling_count": freecode_cooling,
            "probed_count": freecode_accounts.len(),
            "quotas_count": freecode_accounts.len(),
            "proxy_mode": freecode_cfg.proxy_mode,
            "window_duration_ms": freecode_cfg.window_duration_ms,
            "probe_enabled": freecode_cfg.probe_enabled,
            "probe_interval_sec": freecode_cfg.probe_interval_sec,
            "probe_status": json!({ "status": "idle" }),
            "refresh_interval_sec": freecode_cfg.probe_interval_sec,
            "refreshed_at": now
        }));
    }

    Ok(Json(json!({
        "providers": providers,
        "antigravity_accounts": ag_accounts,
        "antigravity_probe_status": ag_probe,
        "codex_accounts": codex_accounts,
        "freebuff_accounts": freebuff_accounts,
        "freecode_accounts": freecode_accounts,
        "refreshed_at": now,
        "refresh_interval_sec": oc_cfg.probe_interval_sec
    })))
}

async fn list_providers(
    State(state): State<AdminState>,
) -> std::result::Result<Json<Value>, Response> {
    let now = now_ms();
    let fc_live = state.engine.freecode().live_models(false).await;
    state.catalog.set_live_freecode(fc_live);
    let (
        settings_res,
        oc_cfg_res,
        ag_cfg_res,
        ovh_cfg_res,
        kilocode_cfg_res,
        openai_cfg_res,
        codex_cfg_res,
        freebuff_cfg_res,
        freecode_cfg_res,
        mihomo_states_res,
        ag_accounts_res,
        openai_conns_res,
        codex_accounts_res,
        freebuff_accounts_res,
        freecode_accounts_res,
        all_models,
        custom_providers_res,
    ) = tokio::join!(
        async { state.store.settings().get_settings().await },
        async { state.store.provider_configs().get_or_default("opencode").await },
        async { state.store.provider_configs().get_or_default("antigravity").await },
        async { state.store.provider_configs().get_or_default("ovh").await },
        async { state.store.provider_configs().get_or_default("kilocode").await },
        async { state.store.provider_configs().get_or_default("openai").await },
        async { state.store.provider_configs().get_or_default("codex").await },
        async { state.store.provider_configs().get_or_default("freebuff").await },
        async { state.store.provider_configs().get_or_default("freecode").await },
        state.mihomo.fetch_proxy_states(),
        state.engine.antigravity().list_accounts_with_partitions(),
        async { state.store.connections().list_for_provider("openai").await },
        state.engine.codex().list_accounts(),
        state.engine.freebuff().list_accounts(),
        state.engine.freecode().list_accounts(),
        state.catalog.list_models(
            &state.store,
            Some(&state.mihomo),
            &state.zen_base_url,
            state.fetch_live_models,
        ),
        async { state.store.custom_providers().list().await },
    );

    let settings = settings_res.map_err(err_resp)?;
    let oc_cfg = oc_cfg_res.map_err(err_resp)?;
    let ag_cfg = ag_cfg_res.map_err(err_resp)?;
    let ovh_cfg = ovh_cfg_res.map_err(err_resp)?;
    let kilocode_cfg = kilocode_cfg_res.map_err(err_resp)?;
    let openai_cfg = openai_cfg_res.map_err(err_resp)?;
    let codex_cfg = codex_cfg_res.map_err(err_resp)?;
    let freebuff_cfg = freebuff_cfg_res.map_err(err_resp)?;
    let freecode_cfg = freecode_cfg_res.map_err(err_resp)?;
    let mihomo_states = mihomo_states_res.ok();
    let ag_accounts = ag_accounts_res.unwrap_or_default();
    let openai_conns = openai_conns_res.unwrap_or_default();
    let codex_accounts = codex_accounts_res.unwrap_or_default();
    let freebuff_accounts = freebuff_accounts_res.unwrap_or_default();
    let freecode_accounts = freecode_accounts_res.unwrap_or_default();
    let custom_providers = custom_providers_res.map_err(err_resp)?;

    // Load the pool once and derive every provider view from it. Each
    // list_for_provider_config call scanned all 12k rows, and this ran it five
    // times plus once more inside the quota listing.
    let full_pool = state
        .store
        .proxies()
        .list_proxies_lean()
        .await
        .map_err(err_resp)?;
    let oc_proxies = proxies_for_cfg(&full_pool, &oc_cfg);
    let ag_proxies = proxies_for_cfg(&full_pool, &ag_cfg);
    let ovh_proxies = proxies_for_cfg(&full_pool, &ovh_cfg);
    let kilocode_proxies = proxies_for_cfg(&full_pool, &kilocode_cfg);
    let openai_proxies = proxies_for_cfg(&full_pool, &openai_cfg);
    let codex_proxies = proxies_for_cfg(&full_pool, &codex_cfg);
    let freebuff_proxies = proxies_for_cfg(&full_pool, &freebuff_cfg);
    let freecode_proxies = proxies_for_cfg(&full_pool, &freecode_cfg);
    let quotas = state
        .store
        .quotas()
        .list_ip_quotas_for_config_with_proxies(&oc_cfg, oc_proxies.clone(), now_ms())
        .await
        .map_err(err_resp)?;

    let count_health = |nodes: &[ProxyNode]| -> (usize, usize) {
        let mut h = 0usize;
        let mut u = 0usize;
        for p in nodes {
            let alive = mihomo_states
                .as_ref()
                .and_then(|m| m.get(&p.name))
                .map(|s| s.alive)
                .unwrap_or(p.is_direct || p.alive);
            if alive {
                h += 1;
            } else {
                u += 1;
            }
        }
        (h, u)
    };

    let (oc_healthy, oc_unhealthy) = count_health(&oc_proxies);
    let (ag_healthy, ag_unhealthy) = count_health(&ag_proxies);

    let oc_models: Vec<String> = all_models
        .iter()
        .filter(|m| m.owned_by == "opencode")
        .map(|m| {
            if m.id.contains('/') {
                m.id.clone()
            } else {
                format!("oc/{}", m.id)
            }
        })
        .collect();

    let ag_models: Vec<String> = all_models
        .iter()
        .filter(|m| m.owned_by == "antigravity")
        .map(|m| {
            if m.id.contains('/') {
                m.id.clone()
            } else {
                format!("ag/{}", m.id)
            }
        })
        .collect();

    let oc_active = quotas
        .iter()
        .filter(|q| q.quota.status == IpQuotaStatus::Active)
        .count();
    let oc_cooling = quotas
        .iter()
        .filter(|q| q.quota.status == IpQuotaStatus::Cooldown)
        .count();

    let ag_ready = ag_accounts
        .iter()
        .filter(|a| a.enabled && a.status == "ready")
        .count();
    let ag_cooling = ag_accounts
        .iter()
        .filter(|a| a.enabled && a.status == "cooldown")
        .count();

    let oc_strategy = normalize_routing_strategy(
        &oc_cfg.routing_strategy,
        default_routing_strategy_for("opencode"),
    );
    let ag_strategy = normalize_routing_strategy(
        &ag_cfg.routing_strategy,
        default_routing_strategy_for("antigravity"),
    );

    let mut providers = vec![
        json!({
            "id": "opencode",
            "name": "OpenCode Free",
            "prefix": "oc",
            "category": "free",
            "is_custom": false,
            "auth_type": "none",
            "logo": "/providers/opencode.png",
            "color": "#E56A4A",
            "description": "Zero-key OpenCode upstream with Bun TLS impersonation and smart proxy routing.",
            "config": oc_cfg,
            "selection_strategy": oc_strategy,
            "routing_strategy": oc_strategy,
            "routing_sticky_requests": oc_cfg.routing_sticky_requests,
            "quota_tracking": "per_ip",
            "quota_refresh_interval_sec": oc_cfg.probe_interval_sec,
            "proxy_test_interval_sec": settings.proxy_test_interval_sec,
            "health_source": "tesie-core",
            "healthy_proxies": oc_healthy,
            "unhealthy_proxies": oc_unhealthy,
            "active_units": oc_active,
            "cooling_units": oc_cooling,
            "total_units": quotas.len(),
            "refreshed_at": now,
            "models": oc_models
        }),
        json!({
            "id": "antigravity",
            "name": "Antigravity",
            "prefix": "ag",
            "category": "oauth",
            "is_custom": false,
            "auth_type": "oauth",
            "logo": "/providers/antigravity.png",
            "color": "#38BDF8",
            "description": "Multi-account Google Cloud Code / Antigravity provider with disjoint Smart Proxy Partitioning (e.g. 15/15 per account), configurable account routing, and live per-model quota tracking.",
            "config": ag_cfg,
            "selection_strategy": ag_strategy,
            "routing_strategy": ag_strategy,
            "routing_sticky_requests": ag_cfg.routing_sticky_requests,
            "quota_tracking": "per_account",
            "quota_refresh_interval_sec": ag_cfg.probe_interval_sec,
            "proxy_test_interval_sec": settings.proxy_test_interval_sec,
            "health_source": "tesie-core",
            "healthy_proxies": ag_healthy,
            "unhealthy_proxies": ag_unhealthy,
            "active_units": ag_ready,
            "cooling_units": ag_cooling,
            "total_units": ag_accounts.len(),
            "accounts": ag_accounts,
            "refreshed_at": now,
            "models": ag_models
        }),
    ];

    let (ovh_healthy, ovh_unhealthy) = count_health(&ovh_proxies);
    let ovh_strategy = normalize_routing_strategy(
        &ovh_cfg.routing_strategy,
        default_routing_strategy_for("ovh"),
    );
    let ovh_models: Vec<String> = tesie_core::catalog::OVH_MODELS
        .iter()
        .map(|m| format!("ovh/{}", m.id))
        .collect();

    providers.push(json!({
        "id": "ovh",
        "name": "OVHcloud AI Endpoints",
        "prefix": "ovh",
        "category": "free",
        "is_custom": false,
        "auth_type": "none",
        "logo": "/providers/ovh.png",
        "color": "#0053D6",
        "description": "Zero-key OVHcloud AI Endpoints free tier with 2 requests per minute per IP, proxy pool load balancing, and rate limit database caching.",
        "config": ovh_cfg,
        "selection_strategy": ovh_strategy,
        "routing_strategy": ovh_strategy,
        "routing_sticky_requests": ovh_cfg.routing_sticky_requests,
        "quota_tracking": "per_ip",
        "quota_refresh_interval_sec": 60,
        "proxy_test_interval_sec": settings.proxy_test_interval_sec,
        "health_source": "tesie-core",
        "healthy_proxies": ovh_healthy,
        "unhealthy_proxies": ovh_unhealthy,
        "active_units": ovh_healthy,
        "cooling_units": 0,
        "total_units": ovh_proxies.len(),
        "refreshed_at": now,
        "models": ovh_models
    }));

    let (kilocode_healthy, kilocode_unhealthy) = count_health(&kilocode_proxies);
    let kilocode_strategy = normalize_routing_strategy(
        &kilocode_cfg.routing_strategy,
        default_routing_strategy_for("kilocode"),
    );
    let kilocode_models: Vec<String> = all_models
        .iter()
        .filter(|m| m.owned_by == "kilocode")
        .map(|m| {
            if m.id.contains('/') {
                m.id.clone()
            } else {
                format!("kilocode/{}", m.id)
            }
        })
        .collect();

    providers.push(json!({
        "id": "kilocode",
        "name": "KiloCode",
        "prefix": "kilocode",
        "category": "free",
        "is_custom": false,
        "auth_type": "none",
        "logo": "/providers/kilocode.png",
        "color": "#FACC15",
        "description": "Zero-key KiloCode anonymous gateway with 200 requests per hour per IP, free/stealth model routing, proxy pool load balancing, and rate limit database caching.",
        "config": kilocode_cfg,
        "selection_strategy": kilocode_strategy,
        "routing_strategy": kilocode_strategy,
        "routing_sticky_requests": kilocode_cfg.routing_sticky_requests,
        "quota_tracking": "per_ip",
        "quota_refresh_interval_sec": 60,
        "proxy_test_interval_sec": settings.proxy_test_interval_sec,
        "health_source": "tesie-core",
        "healthy_proxies": kilocode_healthy,
        "unhealthy_proxies": kilocode_unhealthy,
        "active_units": kilocode_healthy,
        "cooling_units": 0,
        "total_units": kilocode_proxies.len(),
        "refreshed_at": now,
        "models": kilocode_models
    }));

    let (openai_healthy, openai_unhealthy) = count_health(&openai_proxies);
    let openai_strategy = normalize_routing_strategy(
        &openai_cfg.routing_strategy,
        default_routing_strategy_for("openai"),
    );
    let openai_models: Vec<String> = all_models
        .iter()
        .filter(|m| m.owned_by == "openai")
        .map(|m| {
            if m.id.contains('/') {
                m.id.clone()
            } else {
                format!("openai/{}", m.id)
            }
        })
        .collect();

    let openai_active = openai_conns
        .iter()
        .filter(|c| {
            c.enabled
                && c.api_key.as_deref().map_or(false, |k| !k.trim().is_empty())
                && c.cooldown_until.map_or(true, |cd| cd <= now)
        })
        .count();
    let openai_cooling = openai_conns
        .iter()
        .filter(|c| c.enabled && c.cooldown_until.map_or(false, |cd| cd > now))
        .count();

    let redacted_openai_conns: Vec<RedactedConnection> = openai_conns
        .into_iter()
        .map(RedactedConnection::from)
        .collect();

    providers.push(json!({
        "id": "openai",
        "name": "OpenAI",
        "prefix": "openai",
        "category": "apikey",
        "is_custom": false,
        "auth_type": "apikey",
        "logo": "/providers/openai.png",
        "color": "#10A37F",
        "description": "Official OpenAI API gateway with multi-key round-robin pooling, proxy routing, and direct streaming.",
        "config": openai_cfg,
        "selection_strategy": openai_strategy,
        "routing_strategy": openai_strategy,
        "routing_sticky_requests": openai_cfg.routing_sticky_requests,
        "quota_tracking": "per_key",
        "quota_refresh_interval_sec": openai_cfg.probe_interval_sec,
        "proxy_test_interval_sec": settings.proxy_test_interval_sec,
        "health_source": "tesie-core",
        "healthy_proxies": openai_healthy,
        "unhealthy_proxies": openai_unhealthy,
        "active_units": openai_active,
        "cooling_units": openai_cooling,
        "total_units": redacted_openai_conns.len(),
        "connections": redacted_openai_conns,
        "refreshed_at": now,
        "models": openai_models
    }));

    let (codex_healthy, codex_unhealthy) = count_health(&codex_proxies);
    let codex_strategy = normalize_routing_strategy(
        &codex_cfg.routing_strategy,
        default_routing_strategy_for("codex"),
    );
    let codex_models: Vec<String> = all_models
        .iter()
        .filter(|m| m.owned_by == "codex")
        .map(|m| {
            if m.id.contains('/') {
                m.id.clone()
            } else {
                format!("codex/{}", m.id)
            }
        })
        .collect();

    let codex_active = codex_accounts
        .iter()
        .filter(|a| a.enabled && a.status == "ready")
        .count();
    let codex_cooling = codex_accounts
        .iter()
        .filter(|a| a.enabled && a.status == "cooling")
        .count();

    providers.push(json!({
        "id": "codex",
        "name": "OpenAI Codex",
        "prefix": "codex",
        "category": "oauth",
        "is_custom": false,
        "auth_type": "oauth",
        "logo": "/providers/codex.png",
        "color": "#10A37F",
        "description": "ChatGPT OAuth Codex provider with PKCE flow, multi-account rotation, automatic token refresh, and responses streaming.",
        "config": codex_cfg,
        "selection_strategy": codex_strategy,
        "routing_strategy": codex_strategy,
        "routing_sticky_requests": codex_cfg.routing_sticky_requests,
        "quota_tracking": "per_account",
        "quota_refresh_interval_sec": 60,
        "proxy_test_interval_sec": settings.proxy_test_interval_sec,
        "health_source": "tesie-core",
        "healthy_proxies": codex_healthy,
        "unhealthy_proxies": codex_unhealthy,
        "active_units": codex_active,
        "cooling_units": codex_cooling,
        "total_units": codex_accounts.len(),
        "accounts": codex_accounts,
        "refreshed_at": now,
        "models": codex_models
    }));

    let (freebuff_healthy, freebuff_unhealthy) = count_health(&freebuff_proxies);
    let freebuff_strategy = normalize_routing_strategy(
        &freebuff_cfg.routing_strategy,
        default_routing_strategy_for("freebuff"),
    );
    let freebuff_models: Vec<String> = all_models
        .iter()
        .filter(|m| m.owned_by == "freebuff")
        .map(|m| {
            if m.id.contains('/') {
                m.id.clone()
            } else {
                format!("fb/{}", m.id)
            }
        })
        .collect();
    let freebuff_active = freebuff_accounts
        .iter()
        .filter(|a| a.enabled && a.status == "ready")
        .count();
    let freebuff_cooling = freebuff_accounts
        .iter()
        .filter(|a| a.enabled && a.status == "cooling")
        .count();

    providers.push(json!({
        "id": "freebuff",
        "name": "Freebuff",
        "prefix": "fb",
        "category": "oauth",
        "is_custom": false,
        "auth_type": "oauth",
        "logo": "/providers/freebuff.png",
        "color": "#F97316",
        "description": "Freebuff (freebuff.com) free-tier provider with device-code OAuth, multi-account rotation, and 5 daily limited sessions per account.",
        "config": freebuff_cfg,
        "selection_strategy": freebuff_strategy,
        "routing_strategy": freebuff_strategy,
        "quota_tracking": "per_account",
        "quota_refresh_interval_sec": freebuff_cfg.probe_interval_sec,
        "proxy_test_interval_sec": settings.proxy_test_interval_sec,
        "health_source": "tesie-core",
        "healthy_proxies": freebuff_healthy,
        "unhealthy_proxies": freebuff_unhealthy,
        "active_units": freebuff_active,
        "cooling_units": freebuff_cooling,
        "total_units": freebuff_accounts.len(),
        "accounts": freebuff_accounts,
        "refreshed_at": now,
        "models": freebuff_models
    }));

    let (freecode_healthy, freecode_unhealthy) = count_health(&freecode_proxies);
    let freecode_strategy = normalize_routing_strategy(
        &freecode_cfg.routing_strategy,
        default_routing_strategy_for("freecode"),
    );
    let freecode_models: Vec<String> = all_models
        .iter()
        .filter(|m| m.owned_by == "freecode")
        .map(|m| {
            if m.id.contains('/') {
                m.id.clone()
            } else {
                format!("fc/{}", m.id)
            }
        })
        .collect();
    let freecode_active = freecode_accounts
        .iter()
        .filter(|a| a.enabled && a.status == "ready")
        .count();
    let freecode_cooling = freecode_accounts
        .iter()
        .filter(|a| a.enabled && a.status == "cooling")
        .count();

    providers.push(json!({
        "id": "freecode",
        "name": "FreeCode",
        "prefix": "fc",
        "category": "oauth",
        "is_custom": false,
        "auth_type": "oauth",
        "logo": "/providers/freecode.png",
        "color": "#7C3AED",
        "description": "FreeCode (freecode.sh) desktop upstream with OAuth device flow + DPoP, machine-identity registration, and Anthropic Messages inference.",
        "config": freecode_cfg,
        "selection_strategy": freecode_strategy,
        "routing_strategy": freecode_strategy,
        "routing_sticky_requests": freecode_cfg.routing_sticky_requests,
        "quota_tracking": "per_account",
        "quota_refresh_interval_sec": freecode_cfg.probe_interval_sec,
        "proxy_test_interval_sec": settings.proxy_test_interval_sec,
        "health_source": "tesie-core",
        "healthy_proxies": freecode_healthy,
        "unhealthy_proxies": freecode_unhealthy,
        "active_units": freecode_active,
        "cooling_units": freecode_cooling,
        "total_units": freecode_accounts.len(),
        "accounts": freecode_accounts,
        "refreshed_at": now,
        "models": freecode_models
    }));

    // One IN(...) config query + the already-loaded pool, instead of a config
    // read and a full pool scan per custom provider.
    let cp_cfg_ids: Vec<String> = custom_providers.iter().map(|cp| cp.id.clone()).collect();
    let cp_cfgs = state
        .store
        .provider_configs()
        .get_or_defaults(&cp_cfg_ids)
        .await
        .map_err(err_resp)?;
    for (cp, mut cp_cfg) in custom_providers.into_iter().zip(cp_cfgs.into_iter()) {
        cp_cfg.enabled = cp.enabled && cp_cfg.enabled;
        let cp_proxies = proxies_for_cfg(&full_pool, &cp_cfg);
        let (cp_healthy, cp_unhealthy) = count_health(&cp_proxies);
        let cp_strategy = normalize_routing_strategy(&cp_cfg.routing_strategy, "fallback");
        let cp_prefix_slash = format!("{}/", cp.prefix);
        let cp_models: Vec<String> = cp
            .models
            .iter()
            .map(|m| {
                if m.starts_with(&cp_prefix_slash) {
                    m.clone()
                } else {
                    format!("{cp_prefix_slash}{m}")
                }
            })
            .collect();
        let icon_url = public_favicon_url_for_cp(&cp);
        let mut cp_summary = cp.clone();
        cp_summary.favicon_url = icon_url.clone();
        providers.push(json!({
            "id": cp.id,
            "name": cp.name,
            "prefix": cp.prefix,
            "category": "custom",
            "is_custom": true,
            "auth_type": "api_key",
            "protocol": cp.protocol,
            "api_type": cp.api_type,
            "base_url": cp.base_url,
            "logo": icon_url,
            "favicon_url": icon_url,
            "color": cp.color,
            "description": format!(
                "{} ({} {}) — {} model(s), {} key(s)",
                cp.base_url,
                cp.protocol.to_ascii_uppercase(),
                cp.api_type,
                cp.models.len(),
                cp.api_keys.len()
            ),
            "config": cp_cfg,
            "selection_strategy": cp_strategy,
            "routing_strategy": cp_strategy,
            "routing_sticky_requests": cp_cfg.routing_sticky_requests,
            "quota_tracking": "api_key",
            "quota_refresh_interval_sec": cp_cfg.probe_interval_sec,
            "proxy_test_interval_sec": settings.proxy_test_interval_sec,
            "health_source": "tesie-core",
            "healthy_proxies": cp_healthy,
            "unhealthy_proxies": cp_unhealthy,
            "active_units": cp.api_keys.len(),
            "cooling_units": 0,
            "total_units": cp.api_keys.len(),
            "custom_provider": cp_summary,
            "refreshed_at": now,
            "models": cp_models
        }));
    }

    // Every provider carries its user-declared custom model IDs so the dashboard can manage
    // them generically without provider-specific endpoints.
    let custom_models = state
        .store
        .custom_models()
        .list_all()
        .await
        .unwrap_or_default();
    for provider in &mut providers {
        let Some(id) = provider.get("id").and_then(Value::as_str) else {
            continue;
        };
        let owned: Vec<String> = custom_models
            .iter()
            .filter(|(pid, _)| pid.eq_ignore_ascii_case(id))
            .map(|(_, model)| model.clone())
            .collect();
        if let Some(obj) = provider.as_object_mut() {
            obj.insert("custom_models".into(), json!(owned));
        }
    }

    Ok(Json(json!({
        "providers": providers,
        "refreshed_at": now
    })))
}

async fn update_provider_config(
    State(state): State<AdminState>,
    Path(id): Path<String>,
    Json(input): Json<UpdateProviderConfigInput>,
) -> std::result::Result<Json<Value>, Response> {
    let custom_match = if id != "opencode" && id != "antigravity" && id != "ovh" && id != "kilocode" && id != "openai" && id != "codex" && id != "freebuff" && id != "freecode" {
        state
            .store
            .custom_providers()
            .get(&id)
            .await
            .map_err(err_resp)?
    } else {
        None
    };

    if id != "opencode" && id != "antigravity" && id != "ovh" && id != "kilocode" && id != "openai" && id != "codex" && id != "freebuff" && id != "freecode" && custom_match.is_none() {
        return Err(err_resp(TesRouteError::NotFound(format!(
            "provider '{id}' not found"
        ))));
    }

    let enabled_sync = input.enabled;
    let updated = state
        .store
        .provider_configs()
        .update_config(&id, input)
        .await
        .map_err(err_resp)?;

    if custom_match.is_some()
        && let Some(en) = enabled_sync
    {
        let _ = state
            .store
            .custom_providers()
            .update(
                &id,
                UpdateCustomProviderInput {
                    enabled: Some(en),
                    ..Default::default()
                },
            )
            .await;
    }

    state.engine.notify_probe_config_changed();
    Ok(Json(json!({ "config": updated })))
}

async fn ensure_provider_exists(state: &AdminState, id: &str) -> std::result::Result<(), Response> {
    if matches!(
        id,
        "opencode" | "antigravity" | "ovh" | "kilocode" | "openai" | "codex" | "freebuff" | "freecode"
    ) {
        return Ok(());
    }
    let custom_match = state
        .store
        .custom_providers()
        .get(id)
        .await
        .map_err(err_resp)?;
    if custom_match.is_none() {
        return Err(err_resp(TesRouteError::NotFound(format!(
            "provider '{id}' not found"
        ))));
    }
    Ok(())
}

async fn list_provider_model_overrides(
    State(state): State<AdminState>,
    Path(id): Path<String>,
) -> std::result::Result<Json<Value>, Response> {
    ensure_provider_exists(&state, &id).await?;
    let overrides = state
        .store
        .model_overrides()
        .list_for_provider(&id)
        .await
        .map_err(err_resp)?;
    Ok(Json(json!({ "overrides": overrides })))
}

async fn upsert_provider_model_override(
    State(state): State<AdminState>,
    Path(id): Path<String>,
    Json(input): Json<UpsertModelOverrideInput>,
) -> std::result::Result<Json<Value>, Response> {
    ensure_provider_exists(&state, &id).await?;
    let saved = state
        .store
        .model_overrides()
        .upsert(&id, input)
        .await
        .map_err(err_resp)?;
    Ok(Json(json!({ "override": saved })))
}

#[derive(Deserialize, Default)]
struct DeleteModelOverrideQuery {
    #[serde(default)]
    model_id: Option<String>,
}

async fn delete_provider_model_override(
    State(state): State<AdminState>,
    Path(id): Path<String>,
    Query(query): Query<DeleteModelOverrideQuery>,
) -> std::result::Result<Json<Value>, Response> {
    ensure_provider_exists(&state, &id).await?;
    if let Some(model_id) = query.model_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let deleted = state
            .store
            .model_overrides()
            .delete(&id, model_id)
            .await
            .map_err(err_resp)?;
        Ok(Json(json!({ "deleted": deleted })))
    } else {
        let deleted_count = state
            .store
            .model_overrides()
            .delete_for_provider(&id)
            .await
            .map_err(err_resp)?;
        Ok(Json(json!({ "deleted_count": deleted_count })))
    }
}

async fn test_provider(
    State(state): State<AdminState>,
    Path(id): Path<String>,
) -> std::result::Result<Json<Value>, Response> {
    let custom_match = if id != "opencode" && id != "antigravity" && id != "ovh" && id != "kilocode" && id != "openai" && id != "codex" && id != "freebuff" && id != "freecode" {
        state
            .store
            .custom_providers()
            .get(&id)
            .await
            .map_err(err_resp)?
    } else {
        None
    };

    if id != "opencode" && id != "antigravity" && id != "ovh" && id != "kilocode" && id != "openai" && id != "codex" && id != "freebuff" && id != "freecode" && custom_match.is_none() {
        return Err(err_resp(TesRouteError::NotFound(format!(
            "provider '{id}' not found"
        ))));
    }
    let started = now_ms();
    let cfg = state
        .store
        .provider_configs()
        .get_or_default(&id)
        .await
        .map_err(err_resp)?;

    if !cfg.enabled || custom_match.as_ref().is_some_and(|c| !c.enabled) {
        return Ok(Json(json!({
            "ok": false,
            "provider_id": id,
            "latency_ms": 0,
            "message": "Provider is currently disabled"
        })));
    }

    if id == "kilocode" {
        let cands = state
            .store
            .quotas()
            .select_healthy_candidates_for_config(started, &cfg, |p| p.alive)
            .await
            .map_err(err_resp)?;
        let Some(first) = cands.first() else {
            return Ok(Json(json!({
                "ok": false,
                "provider_id": id,
                "latency_ms": now_ms() - started,
                "message": "No healthy active exit IPs available for KiloCode"
            })));
        };

        let resp = state
            .mihomo
            .relay(RelayRequest {
                target_url: tesie_providers::kilocode::KILOCODE_MODELS_URL.to_string(),
                proxy_name: first.proxy.name.clone(),
                method: "GET".to_string(),
                fingerprint: "opencode".to_string(),
                timeout_ms: 10000,
                upstream_authorization: Some("Bearer anonymous".to_string()),
                fresh_connection: false,
                headers: vec![
                    ("Accept".into(), "application/json".into()),
                    ("User-Agent".into(), "opencode-kilo-provider".into()),
                    ("X-KILOCODE-EDITORNAME".into(), "Kilo CLI".into()),
                ],
                body: Bytes::new(),
            })
            .await;

        let latency = (now_ms() - started).max(1);
        return match resp {
            Ok(r) if r.status().is_success() => Ok(Json(json!({
                "ok": true,
                "provider_id": id,
                "proxy": first.proxy.name,
                "egress_ip": first.proxy.ip,
                "latency_ms": latency,
                "message": format!("Reachable via {} ({}ms, KiloCode gateway live)", first.proxy.name, latency)
            }))),
            Ok(r) => Ok(Json(json!({
                "ok": false,
                "provider_id": id,
                "latency_ms": latency,
                "message": format!("KiloCode upstream returned HTTP {}", r.status().as_u16())
            }))),
            Err(e) => Ok(Json(json!({
                "ok": false,
                "provider_id": id,
                "latency_ms": latency,
                "message": e.to_string()
            }))),
        };
    }

    if id == "ovh" {
        let cands = state
            .store
            .quotas()
            .select_healthy_candidates_for_config(started, &cfg, |p| p.alive)
            .await
            .map_err(err_resp)?;
        let Some(first) = cands.first() else {
            return Ok(Json(json!({
                "ok": false,
                "provider_id": id,
                "latency_ms": now_ms() - started,
                "message": "No healthy active exit IPs available for OVHcloud"
            })));
        };

        let resp = state
            .mihomo
            .relay(RelayRequest {
                target_url: "https://oai.endpoints.kepler.ai.cloud.ovh.net/v1/models".to_string(),
                proxy_name: first.proxy.name.clone(),
                method: "GET".to_string(),
                fingerprint: "opencode".to_string(),
                timeout_ms: 10000,
                upstream_authorization: None,
                fresh_connection: false,
                headers: vec![("Accept".into(), "application/json".into())],
                body: Bytes::new(),
            })
            .await;

        let latency = (now_ms() - started).max(1);
        return match resp {
            Ok(r) if r.status().is_success() => Ok(Json(json!({
                "ok": true,
                "provider_id": id,
                "proxy": first.proxy.name,
                "egress_ip": first.proxy.ip,
                "latency_ms": latency,
                "message": format!("Reachable via {} ({}ms, OVHcloud AI Endpoints live)", first.proxy.name, latency)
            }))),
            Ok(r) => Ok(Json(json!({
                "ok": false,
                "provider_id": id,
                "latency_ms": latency,
                "message": format!("OVH upstream returned HTTP {}", r.status().as_u16())
            }))),
            Err(e) => Ok(Json(json!({
                "ok": false,
                "provider_id": id,
                "latency_ms": latency,
                "message": e.to_string()
            }))),
        };
    }

    if id == "openai" {
        let conns = state
            .store
            .connections()
            .list_for_provider("openai")
            .await
            .map_err(err_resp)?;
        let active_key = conns
            .into_iter()
            .find(|c| c.enabled && c.api_key.as_deref().map_or(false, |k| !k.trim().is_empty()));
        let Some(conn) = active_key else {
            return Ok(Json(json!({
                "ok": false,
                "provider_id": id,
                "latency_ms": now_ms() - started,
                "message": "No active OpenAI API keys configured. Please add an API key first."
            })));
        };

        let api_key = conn.api_key.unwrap_or_default();
        let auth_data: Option<serde_json::Value> = conn
            .auth_data_json
            .as_deref()
            .and_then(|raw| serde_json::from_str(raw).ok());
        let base_url = auth_data
            .as_ref()
            .and_then(|v| v.get("base_url"))
            .and_then(|v| v.as_str())
            .unwrap_or("https://api.openai.com/v1")
            .trim_end_matches('/');

        let test_url = format!("{base_url}/models");

        let proxies = state
            .store
            .proxies()
            .list_for_provider_config(&cfg)
            .await
            .map_err(err_resp)?;
        let proxy_name = proxies.first().map(|p| p.name.clone()).unwrap_or_else(|| "DIRECT".to_string());

        let resp = state
            .mihomo
            .relay(RelayRequest {
                target_url: test_url,
                proxy_name: proxy_name.clone(),
                method: "GET".to_string(),
                fingerprint: "standard".to_string(),
                timeout_ms: 10000,
                upstream_authorization: Some(format!("Bearer {api_key}")),
                fresh_connection: false,
                headers: vec![("Accept".into(), "application/json".into())],
                body: Bytes::new(),
            })
            .await;

        let latency = (now_ms() - started).max(1);
        return match resp {
            Ok(r) if r.status().is_success() => {
                let text = r.text().await.unwrap_or_default();
                let model_count = serde_json::from_str::<Value>(&text)
                    .ok()
                    .and_then(|v| v.get("data").and_then(|d| d.as_array().map(|a| a.len())));
                let msg = match model_count {
                    Some(c) => format!("OpenAI API key verified ({c} models available, via {proxy_name} in {latency}ms)"),
                    None => format!("OpenAI API key verified (via {proxy_name} in {latency}ms)"),
                };
                Ok(Json(json!({
                    "ok": true,
                    "provider_id": id,
                    "proxy": proxy_name,
                    "latency_ms": latency,
                    "message": msg
                })))
            }
            Ok(r) => {
                let status = r.status().as_u16();
                let err_txt = r.text().await.unwrap_or_default();
                let msg = if status == 401 {
                    "Invalid OpenAI API key (HTTP 401 Unauthorized)".into()
                } else if status == 429 {
                    "OpenAI rate limit (HTTP 429 Too Many Requests)".into()
                } else {
                    format!("OpenAI returned HTTP {status}: {}", err_txt.chars().take(120).collect::<String>())
                };
                Ok(Json(json!({
                    "ok": false,
                    "provider_id": id,
                    "latency_ms": latency,
                    "message": msg
                })))
            }
            Err(e) => Ok(Json(json!({
                "ok": false,
                "provider_id": id,
                "latency_ms": latency,
                "message": format!("Connection test failed: {e}")
            }))),
        };
    }

    if id == "codex" {
        let accounts = state
            .engine
            .codex()
            .list_accounts()
            .await
            .map_err(err_resp)?;
        let ready_acc = accounts.iter().find(|a| a.enabled && a.status == "ready");
        let Some(acc) = ready_acc else {
            let msg = if accounts.is_empty() {
                "No OpenAI Codex accounts connected. Connect your ChatGPT account via OAuth first."
            } else {
                "All connected OpenAI Codex accounts are disabled or currently cooling down."
            };
            return Ok(Json(json!({
                "ok": false,
                "provider_id": id,
                "latency_ms": now_ms() - started,
                "message": msg
            })));
        };

        return Ok(Json(json!({
            "ok": true,
            "provider_id": id,
            "latency_ms": (now_ms() - started).max(1),
            "message": format!("OpenAI Codex active ({} account(s) connected, ready: {})", accounts.len(), acc.name)
        })));
    }

    if id == "freebuff" {
        let accounts = state
            .engine
            .freebuff()
            .list_accounts()
            .await
            .map_err(err_resp)?;
        let ready_acc = accounts.iter().find(|a| a.enabled && a.status == "ready");
        let Some(acc) = ready_acc else {
            let msg = if accounts.is_empty() {
                "No Freebuff accounts connected. Sign in with Freebuff OAuth or import an auth token first."
            } else {
                "All connected Freebuff accounts are disabled or currently cooling down."
            };
            return Ok(Json(json!({
                "ok": false,
                "provider_id": id,
                "latency_ms": now_ms() - started,
                "message": msg
            })));
        };

        return Ok(Json(json!({
            "ok": true,
            "provider_id": id,
            "latency_ms": (now_ms() - started).max(1),
            "message": format!("Freebuff active ({} account(s) connected, ready: {})", accounts.len(), acc.name)
        })));
    }

    if id == "freecode" {
        let accounts = state
            .engine
            .freecode()
            .list_accounts()
            .await
            .map_err(err_resp)?;
        let ready_acc = accounts.iter().find(|a| a.enabled && a.status == "ready");
        let Some(acc) = ready_acc else {
            let msg = if accounts.is_empty() {
                "No FreeCode accounts connected. Sign in with FreeCode device OAuth or import a desktop fcv3 credential first."
            } else {
                "All connected FreeCode accounts are disabled or currently cooling down."
            };
            return Ok(Json(json!({
                "ok": false,
                "provider_id": id,
                "latency_ms": now_ms() - started,
                "message": msg
            })));
        };

        return Ok(Json(json!({
            "ok": true,
            "provider_id": id,
            "latency_ms": (now_ms() - started).max(1),
            "message": format!("FreeCode active ({} account(s) connected, ready: {})", accounts.len(), acc.name)
        })));
    }

    if let Some(cp) = custom_match {
        return match fetch_custom_provider_models(&cp, &state.mihomo, &cfg, &state.store).await {
            Ok(models) => {
                let lat = (now_ms() - started).max(1);
                Ok(Json(json!({
                    "ok": true,
                    "provider_id": id,
                    "latency_ms": lat,
                    "model_count": models.len(),
                    "models": models,
                    "message": format!("Connected to {} ({} models discovered in {}ms)", cp.name, models.len(), lat)
                })))
            }
            Err(err) => Ok(Json(json!({
                "ok": false,
                "provider_id": id,
                "latency_ms": (now_ms() - started).max(1),
                "message": err.to_string()
            }))),
        };
    }

    if id == "antigravity" {
        let accounts = state
            .engine
            .antigravity()
            .list_accounts_with_partitions()
            .await
            .map_err(err_resp)?;
        let Some(first_acc) = accounts.iter().find(|a| a.enabled) else {
            return Ok(Json(json!({
                "ok": false,
                "provider_id": id,
                "latency_ms": now_ms() - started,
                "message": "No enabled Antigravity accounts connected"
            })));
        };
        let proxy_label = first_acc
            .partition
            .as_ref()
            .and_then(|p| p.primary_proxy.as_ref())
            .map(|p| p.name.clone())
            .unwrap_or_else(|| "DIRECT".into());
        return match state
            .engine
            .antigravity()
            .refresh_single_account_quota(&first_acc.id)
            .await
        {
            Ok(snap) => {
                let lat = (now_ms() - started).max(1);
                Ok(Json(json!({
                    "ok": true,
                    "provider_id": id,
                    "proxy": proxy_label,
                    "latency_ms": lat,
                    "message": format!(
                        "Verified {} via {} ({} models synced in {}ms)",
                        first_acc.name,
                        proxy_label,
                        snap.models.len(),
                        lat
                    )
                })))
            }
            Err(err) => Ok(Json(json!({
                "ok": false,
                "provider_id": id,
                "latency_ms": (now_ms() - started).max(1),
                "message": err.to_string()
            }))),
        };
    }

    let cands = state
        .engine
        .selector()
        .select_candidates_for_config(&state.mihomo, started, &cfg)
        .await
        .map_err(err_resp)?;
    let Some(first) = cands.first() else {
        return Ok(Json(json!({
            "ok": false,
            "provider_id": id,
            "latency_ms": now_ms() - started,
            "message": "No healthy active exit IPs available in TesieCore for selected proxies"
        })));
    };

    let target_url = if state.zen_base_url.contains("127.0.0.1") || state.zen_base_url.contains("localhost") {
        format!("{}/zen/v1/models", state.zen_base_url.trim_end_matches('/'))
    } else {
        "https://models.opencode.ai/api.json".to_string()
    };
    let resp = state
        .mihomo
        .relay(RelayRequest {
            target_url,
            proxy_name: first.proxy.name.clone(),
            method: "GET".to_string(),
            fingerprint: "opencode".to_string(),
            timeout_ms: 8000,
            upstream_authorization: None,
            fresh_connection: false,
            headers: vec![("Accept".into(), "application/json".into())],
            body: Bytes::new(),
        })
        .await;

    let latency = (now_ms() - started).max(1);
    match resp {
        Ok(r) if r.status().is_success() => Ok(Json(json!({
            "ok": true,
            "provider_id": id,
            "proxy": first.proxy.name,
            "egress_ip": first.proxy.ip,
            "latency_ms": latency,
            "message": format!("Reachable via {} ({}ms)", first.proxy.name, latency)
        }))),
        Ok(r) => Ok(Json(json!({
            "ok": false,
            "provider_id": id,
            "latency_ms": latency,
            "message": format!("Upstream returned HTTP {}", r.status().as_u16())
        }))),
        Err(e) => Ok(Json(json!({
            "ok": false,
            "provider_id": id,
            "latency_ms": latency,
            "message": e.to_string()
        }))),
    }
}

async fn fetch_provider_models_handler(
    State(state): State<AdminState>,
    Path(id): Path<String>,
) -> std::result::Result<Json<Value>, Response> {
    match id.as_str() {
        "opencode" => {
            let live = state
                .catalog
                .force_fetch_live_free(Some(&state.mihomo), &state.zen_base_url)
                .await;
            let count = live.len();
            Ok(Json(json!({
                "status": "ok",
                "provider": "opencode",
                "name": "OpenCode",
                "count": count,
                "models": live,
            })))
        }
        "ovh" => {
            let live = state
                .catalog
                .force_fetch_live_ovh(Some(&state.mihomo))
                .await;
            let count = live.len();
            Ok(Json(json!({
                "status": "ok",
                "provider": "ovh",
                "name": "OVHcloud AI Endpoints",
                "count": count,
                "models": live,
            })))
        }
        "kilocode" => {
            let live = state
                .catalog
                .force_fetch_live_kilocode(Some(&state.mihomo))
                .await;
            let count = live.len();
            Ok(Json(json!({
                "status": "ok",
                "provider": "kilocode",
                "name": "KiloCode",
                "count": count,
                "models": live,
            })))
        }
        "freecode" => {
            let live = state.engine.freecode().live_models(true).await;
            let count = live.len();
            Ok(Json(json!({
                "status": "ok",
                "provider": "freecode",
                "name": "FreeCode",
                "count": count,
                "models": live,
            })))
        }
        other => {
            let cp = state
                .store
                .custom_providers()
                .get(other)
                .await
                .map_err(err_resp)?;
            if let Some(cp) = cp {
                let cfg = state
                    .store
                    .provider_configs()
                    .get_or_default(other)
                    .await
                    .map_err(err_resp)?;
                let fetched = fetch_custom_provider_models(&cp, &state.mihomo, &cfg, &state.store)
                    .await
                    .map_err(err_resp)?;
                let mut merged = cp.models.clone();
                let mut seen: HashSet<String> = merged.iter().cloned().collect();
                for m in &fetched {
                    if seen.insert(m.clone()) {
                        merged.push(m.clone());
                    }
                }
                let updated = state
                    .store
                    .custom_providers()
                    .update(
                        other,
                        UpdateCustomProviderInput {
                            models: Some(merged.clone()),
                            ..Default::default()
                        },
                    )
                    .await
                    .map_err(err_resp)?;
                Ok(Json(json!({
                    "status": "ok",
                    "provider": other,
                    "name": cp.name,
                    "count": merged.len(),
                    "models": merged,
                    "custom_provider": updated,
                })))
            } else {
                Err(err_resp(TesRouteError::NotFound(format!(
                    "provider '{id}' not found or does not support dynamic catalog fetch"
                ))))
            }
        }
    }
}

async fn list_combos(State(state): State<AdminState>) -> std::result::Result<Json<Value>, Response> {
    let combos = state.store.combos().list_combos().await.map_err(err_resp)?;
    Ok(Json(json!({ "combos": combos })))
}

async fn create_combo(
    State(state): State<AdminState>,
    Json(input): Json<CreateComboInput>,
) -> std::result::Result<(StatusCode, Json<Value>), Response> {
    let combo = state
        .store
        .combos()
        .create_combo(input)
        .await
        .map_err(err_resp)?;
    Ok((StatusCode::CREATED, Json(json!({ "combo": combo }))))
}

async fn update_combo(
    State(state): State<AdminState>,
    Path(id): Path<String>,
    Json(input): Json<UpdateComboInput>,
) -> std::result::Result<Json<Value>, Response> {
    let combo = state
        .store
        .combos()
        .update_combo(&id, input)
        .await
        .map_err(err_resp)?;
    Ok(Json(json!({ "combo": combo })))
}

async fn delete_combo(
    State(state): State<AdminState>,
    Path(id): Path<String>,
) -> std::result::Result<StatusCode, Response> {
    state
        .store
        .combos()
        .delete_combo(&id)
        .await
        .map_err(err_resp)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize, Default)]
struct LogsQuery {
    limit: Option<i64>,
    status: Option<String>,
    proxy: Option<String>,
    model: Option<String>,
    q: Option<String>,
}

async fn query_logs(
    State(state): State<AdminState>,
    Query(q): Query<LogsQuery>,
) -> std::result::Result<Json<Value>, Response> {
    let logs = state
        .store
        .usage()
        .query_logs(LogQueryFilter {
            limit: q.limit.unwrap_or(100),
            status: q.status,
            proxy: q.proxy,
            model: q.model,
            search: q.q,
        })
        .await
        .map_err(err_resp)?;
    Ok(Json(json!({ "logs": logs })))
}

async fn clear_logs(State(state): State<AdminState>) -> std::result::Result<Json<Value>, Response> {
    let deleted = state.store.usage().clear_logs().await.map_err(err_resp)?;
    Ok(Json(json!({ "deleted": deleted })))
}

#[derive(Deserialize, Default)]
struct SystemLogsQuery {
    limit: Option<usize>,
    level: Option<String>,
    source: Option<String>,
    trigger: Option<String>,
    q: Option<String>,
    after_id: Option<u64>,
}

async fn query_system_logs(
    Query(q): Query<SystemLogsQuery>,
) -> std::result::Result<Json<Value>, Response> {
    let limit = q.limit.unwrap_or(200).clamp(1, 2000);
    let (logs, summary) = tesie_core::global_system_logs().query(
        q.level.as_deref(),
        q.source.as_deref(),
        q.trigger.as_deref(),
        q.q.as_deref(),
        q.after_id,
        limit,
    );
    Ok(Json(json!({
        "logs": logs,
        "summary": summary,
    })))
}

async fn clear_system_logs() -> std::result::Result<Json<Value>, Response> {
    let deleted = tesie_core::global_system_logs().clear();
    Ok(Json(json!({ "deleted": deleted })))
}

#[derive(Deserialize)]
struct FaviconQuery {
    base_url: String,
}

async fn list_custom_providers(
    State(state): State<AdminState>,
) -> std::result::Result<Json<Value>, Response> {
    let custom_providers = state
        .store
        .custom_providers()
        .list()
        .await
        .map_err(err_resp)?;
    Ok(Json(json!({ "custom_providers": custom_providers })))
}

async fn discover_custom_provider_favicon(
    Query(q): Query<FaviconQuery>,
) -> std::result::Result<Json<Value>, Response> {
    let favicon_url = discover_favicon_data_uri(&q.base_url).await;
    Ok(Json(json!({
        "base_url": q.base_url,
        "favicon_url": favicon_url
    })))
}

#[derive(Deserialize)]
struct PreviewCustomModelsRequest {
    base_url: String,
    #[serde(default = "default_preview_protocol")]
    protocol: String,
    #[serde(default = "default_preview_api_type")]
    api_type: String,
    #[serde(default)]
    api_keys: Vec<String>,
    #[serde(default)]
    custom_headers: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    proxy_mode: Option<String>,
}

fn default_preview_protocol() -> String {
    "openai".to_string()
}

fn default_preview_api_type() -> String {
    "chat".to_string()
}

async fn fetch_custom_provider_models_preview(
    State(state): State<AdminState>,
    Json(req): Json<PreviewCustomModelsRequest>,
) -> std::result::Result<Json<Value>, Response> {
    let clean_base = req.base_url.trim().trim_end_matches('/').to_string();
    let cp = CustomProvider {
        id: "cp-preview".into(),
        name: "Preview".into(),
        prefix: "preview".into(),
        protocol: req.protocol,
        api_type: req.api_type,
        base_url: clean_base,
        api_keys: req
            .api_keys
            .into_iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect(),
        models: Vec::new(),
        custom_headers: req.custom_headers,
        favicon_url: None,
        color: "#0EA5E9".into(),
        enabled: true,
        created_at: 0,
        updated_at: 0,
    };
    let mut cfg = state
        .store
        .provider_configs()
        .get_or_default("cp-preview")
        .await
        .map_err(err_resp)?;
    if let Some(pm) = req.proxy_mode.as_deref().filter(|s| !s.is_empty()) {
        cfg.proxy_mode = pm.to_string();
    }
    let models = fetch_custom_provider_models(&cp, &state.mihomo, &cfg, &state.store)
        .await
        .map_err(err_resp)?;
    Ok(Json(json!({ "models": models })))
}

async fn create_custom_provider(
    State(state): State<AdminState>,
    Json(mut input): Json<CreateCustomProviderInput>,
) -> std::result::Result<(StatusCode, Json<Value>), Response> {
    if input
        .favicon_url
        .as_deref()
        .map(str::trim)
        .is_none_or(str::is_empty)
    {
        input.favicon_url = discover_favicon_data_uri(&input.base_url).await;
    }
    let cp = state
        .store
        .custom_providers()
        .create(input)
        .await
        .map_err(err_resp)?;
    Ok((StatusCode::CREATED, Json(json!({ "custom_provider": cp }))))
}

async fn update_custom_provider(
    State(state): State<AdminState>,
    Path(id): Path<String>,
    Json(mut input): Json<UpdateCustomProviderInput>,
) -> std::result::Result<Json<Value>, Response> {
    let existing = state
        .store
        .custom_providers()
        .get(&id)
        .await
        .map_err(err_resp)?
        .ok_or_else(|| err_resp(TesRouteError::NotFound(format!("custom provider '{id}' not found"))))?;

    if let Some(Some(ref url)) = input.favicon_url
        && url.starts_with("/api/custom-providers/")
    {
        input.favicon_url = None;
    }

    let base_changed = input
        .base_url
        .as_deref()
        .map(|u| u.trim().trim_end_matches('/') != existing.base_url.trim_end_matches('/'))
        .unwrap_or(false);
    if base_changed && input.favicon_url.is_none() {
        let target_url = input.base_url.as_deref().unwrap_or(&existing.base_url);
        if let Some(icon) = discover_favicon_data_uri(target_url).await {
            input.favicon_url = Some(Some(icon));
        }
    }

    let enabled_sync = input.enabled;
    let cp = state
        .store
        .custom_providers()
        .update(&id, input)
        .await
        .map_err(err_resp)?;

    if let Some(en) = enabled_sync {
        let _ = state
            .store
            .provider_configs()
            .update_config(
                &id,
                UpdateProviderConfigInput {
                    enabled: Some(en),
                    ..Default::default()
                },
            )
            .await;
    }
    Ok(Json(json!({ "custom_provider": cp })))
}

async fn delete_custom_provider(
    State(state): State<AdminState>,
    Path(id): Path<String>,
) -> std::result::Result<StatusCode, Response> {
    state
        .store
        .custom_providers()
        .delete(&id)
        .await
        .map_err(err_resp)?;
    let _ = state.store.provider_configs().delete_config(&id).await;
    Ok(StatusCode::NO_CONTENT)
}

async fn refresh_custom_provider_favicon(
    State(state): State<AdminState>,
    Path(id): Path<String>,
) -> std::result::Result<Json<Value>, Response> {
    let existing = state
        .store
        .custom_providers()
        .get(&id)
        .await
        .map_err(err_resp)?
        .ok_or_else(|| err_resp(TesRouteError::NotFound(format!("custom provider '{id}' not found"))))?;
    let icon = discover_favicon_data_uri(&existing.base_url).await;
    let updated = if let Some(ref data_uri) = icon {
        state
            .store
            .custom_providers()
            .update(
                &id,
                UpdateCustomProviderInput {
                    favicon_url: Some(Some(data_uri.clone())),
                    ..Default::default()
                },
            )
            .await
            .map_err(err_resp)?
    } else {
        existing
    };
    Ok(Json(json!({
        "custom_provider": updated,
        "favicon_url": icon
    })))
}

#[derive(Deserialize, Default)]
struct FetchCustomModelsOptions {
    #[serde(default)]
    save: Option<bool>,
}

async fn fetch_custom_provider_models_handler(
    State(state): State<AdminState>,
    Path(id): Path<String>,
    body: Option<Json<FetchCustomModelsOptions>>,
) -> std::result::Result<Json<Value>, Response> {
    let cp = state
        .store
        .custom_providers()
        .get(&id)
        .await
        .map_err(err_resp)?
        .ok_or_else(|| err_resp(TesRouteError::NotFound(format!("custom provider '{id}' not found"))))?;
    let cfg = state
        .store
        .provider_configs()
        .get_or_default(&id)
        .await
        .map_err(err_resp)?;
    let fetched = fetch_custom_provider_models(&cp, &state.mihomo, &cfg, &state.store)
        .await
        .map_err(err_resp)?;

    let should_save = body.and_then(|b| b.save).unwrap_or(false);
    let updated = if should_save && !fetched.is_empty() {
        let mut merged = cp.models.clone();
        let mut seen: HashSet<String> = merged.iter().cloned().collect();
        for m in &fetched {
            if seen.insert(m.clone()) {
                merged.push(m.clone());
            }
        }
        state
            .store
            .custom_providers()
            .update(
                &id,
                UpdateCustomProviderInput {
                    models: Some(merged),
                    ..Default::default()
                },
            )
            .await
            .map_err(err_resp)?
    } else {
        cp
    };

    Ok(Json(json!({
        "models": fetched,
        "custom_provider": updated
    })))
}

fn data_dir_from_state(state: &AdminState) -> PathBuf {
    state
        .mihomo
        .work_dir()
        .parent()
        .unwrap_or_else(|| state.mihomo.work_dir())
        .to_path_buf()
}

fn compute_db_size_bytes(data_dir: &std::path::Path) -> u64 {
    ["tesie.db", "tesie.db-wal", "tesie.db-shm"]
        .iter()
        .filter_map(|name| std::fs::metadata(data_dir.join(name)).ok())
        .map(|m| m.len())
        .sum()
}

async fn build_settings_payload(state: &AdminState) -> std::result::Result<Value, Response> {
    let settings = state
        .store
        .settings()
        .get_settings()
        .await
        .map_err(err_resp)?;
    let env_token_active = state
        .admin_token
        .as_deref()
        .map(str::trim)
        .is_some_and(|s| !s.is_empty());
    let has_admin_password = state
        .store
        .settings()
        .has_admin_password()
        .await
        .unwrap_or(false);
    let data_dir = data_dir_from_state(state);
    let db_path = data_dir.join("tesie.db");
    let data_dir_fs = data_dir.clone();
    let (db_size_bytes, auto_start_enabled) = tokio::task::spawn_blocking(move || {
        (
            compute_db_size_bytes(&data_dir_fs),
            system::is_autostart_enabled(),
        )
    })
    .await
    .unwrap_or((0, false));
    let core_health = state.mihomo.health().await.ok();
    let tray_active = std::env::var("TESIE_TRAY_ACTIVE")
        .ok()
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));

    Ok(json!({
        "settings": settings,
        "system": {
            "version": env!("CARGO_PKG_VERSION"),
            "upstream_repo": "https://github.com/Mushfiqtaief/Tesie",
            "data_dir": data_dir.to_string_lossy(),
            "db_path": db_path.to_string_lossy(),
            "db_size_bytes": db_size_bytes,
            "db_log_count": state.store.usage().count_logs().await.unwrap_or(0),
            "auto_start_enabled": auto_start_enabled,
            "daemon_path": system::resolve_daemon_exe_path(&data_dir).to_string_lossy(),
            "tray_active": tray_active,
            "core_healthy": core_health.is_some(),
            "proxy_test_interval_sec": settings.proxy_test_interval_sec,
        },
        "security": {
            "has_admin_password": has_admin_password,
            "env_admin_token_active": env_token_active,
            "protection_enabled": env_token_active || has_admin_password,
        }
    }))
}

async fn get_settings(State(state): State<AdminState>) -> std::result::Result<Json<Value>, Response> {
    Ok(Json(build_settings_payload(&state).await?))
}

#[derive(Deserialize, Default)]
struct UpdateSettingsBody {
    pub strict_proxy_mode: Option<bool>,
    pub default_free_ip_window_ms: Option<i64>,
    #[serde(default, deserialize_with = "tesie_store::deserialize_double_option")]
    pub default_free_ip_max_requests: Option<Option<i64>>,
    #[serde(default, deserialize_with = "tesie_store::deserialize_double_option")]
    pub default_free_ip_max_tokens: Option<Option<i64>>,
    pub session_ttl_ms: Option<i64>,
    pub proxy_test_interval_sec: Option<u64>,
    pub proxy_test_url: Option<String>,
    pub exhaustive_failover: Option<bool>,
    pub response_cache_enabled: Option<bool>,
    pub response_cache_ttl_sec: Option<i64>,
    pub response_cache_max_entries: Option<i64>,
    #[serde(default, deserialize_with = "tesie_store::deserialize_double_option")]
    pub log_retention_days: Option<Option<i64>>,
    #[serde(default, deserialize_with = "tesie_store::deserialize_double_option")]
    pub log_max_entries: Option<Option<i64>>,
    #[serde(default, deserialize_with = "tesie_store::deserialize_double_option")]
    pub admin_password: Option<Option<String>>,
    #[serde(default)]
    pub clear_admin_password: Option<bool>,
    pub model_aliases: Option<String>,
    pub strip_free_suffix: Option<bool>,
    pub log_file_path: Option<String>,
    pub warp_enabled: Option<bool>,
    pub warp_pool_size: Option<i64>,
    pub warp_socks_udp_relay: Option<String>,
}

async fn update_settings(
    State(state): State<AdminState>,
    Json(body): Json<UpdateSettingsBody>,
) -> std::result::Result<Json<Value>, Response> {
    let proxy_url_changed = body.proxy_test_url.is_some();
    let proxy_interval_changed = body.proxy_test_interval_sec.is_some();
    let warp_changed = body.warp_enabled.is_some()
        || body.warp_pool_size.is_some()
        || body.warp_socks_udp_relay.is_some();
    let input = UpdateSettingsInput {
        strict_proxy_mode: body.strict_proxy_mode,
        default_free_ip_window_ms: body.default_free_ip_window_ms,
        default_free_ip_max_requests: body.default_free_ip_max_requests,
        default_free_ip_max_tokens: body.default_free_ip_max_tokens,
        session_ttl_ms: body.session_ttl_ms,
        proxy_test_interval_sec: body.proxy_test_interval_sec,
        proxy_test_url: body.proxy_test_url,
        exhaustive_failover: body.exhaustive_failover,
        response_cache_enabled: body.response_cache_enabled,
        response_cache_ttl_sec: body.response_cache_ttl_sec,
        response_cache_max_entries: body.response_cache_max_entries,
        log_retention_days: body.log_retention_days,
        log_max_entries: body.log_max_entries,
        model_aliases: body.model_aliases,
        strip_free_suffix: body.strip_free_suffix,
        log_file_path: body.log_file_path,
        warp_enabled: body.warp_enabled,
        warp_pool_size: body.warp_pool_size,
        warp_socks_udp_relay: body.warp_socks_udp_relay,
    };
    let updated_settings = state
        .store
        .settings()
        .update_settings(input)
        .await
        .map_err(err_resp)?;
    if proxy_interval_changed {
        state
            .mihomo
            .set_auto_test_interval_sec(updated_settings.proxy_test_interval_sec);
    }

    if body.clear_admin_password.unwrap_or(false) {
        state
            .store
            .settings()
            .set_admin_password(None)
            .await
            .map_err(err_resp)?;
    } else if let Some(pw_opt) = body.admin_password {
        state
            .store
            .settings()
            .set_admin_password(pw_opt.as_deref())
            .await
            .map_err(err_resp)?;
    }

    if proxy_url_changed {
        let _ = state.mihomo.reload_from_store(&state.store).await;
    }
    if warp_changed {
        tesie_proxy::unlimited::sync_warp_pool(&state.store).await;
        let _ = state.mihomo.reload_from_store(&state.store).await;
    }
    state.engine.notify_probe_config_changed();
    Ok(Json(build_settings_payload(&state).await?))
}

#[derive(Deserialize, Default)]
struct BackupExportQuery {
    #[serde(default)]
    include_secrets: Option<bool>,
}

async fn export_backup(
    State(state): State<AdminState>,
    Query(q): Query<BackupExportQuery>,
) -> std::result::Result<Json<Value>, Response> {
    let include_secrets = q.include_secrets.unwrap_or(true);
    let doc = state
        .store
        .backup()
        .export_backup(include_secrets)
        .await
        .map_err(err_resp)?;
    Ok(Json(doc))
}

#[derive(Deserialize, Default)]
struct BackupImportQuery {
    #[serde(default)]
    replace: Option<bool>,
}

async fn import_backup(
    State(state): State<AdminState>,
    Query(q): Query<BackupImportQuery>,
    Json(payload): Json<Value>,
) -> std::result::Result<Json<Value>, Response> {
    let (doc_val, replace_opt) = if let Some(inner) = payload.get("backup") {
        (
            inner,
            payload
                .get("replace")
                .and_then(Value::as_bool)
                .or(q.replace),
        )
    } else {
        (
            &payload,
            payload
                .get("replace")
                .and_then(Value::as_bool)
                .or(q.replace),
        )
    };
    let replace = replace_opt.unwrap_or(false);
    let summary = state
        .store
        .backup()
        .import_backup(doc_val, replace)
        .await
        .map_err(err_resp)?;

    let _ = state.mihomo.reload_from_store(&state.store).await;
    state.engine.notify_probe_config_changed();
    state.engine.antigravity().notify_probe_config_changed();

    Ok(Json(json!({
        "ok": true,
        "replace": replace,
        "summary": summary
    })))
}

async fn reset_all_cooldowns_maintenance(
    State(state): State<AdminState>,
) -> std::result::Result<Json<Value>, Response> {
    let now = now_ms();
    let cleared_ips = state
        .store
        .quotas()
        .reset_all_cooling(now)
        .await
        .map_err(err_resp)?;
    let cleared_connections = state
        .store
        .connections()
        .clear_all_cooldowns(now)
        .await
        .map_err(err_resp)?;
    let (cleared_model_locks, cleared_model_failures) =
        state.engine.antigravity().clear_all_model_cooldowns();

    Ok(Json(json!({
        "ok": true,
        "cleared_ips": cleared_ips,
        "cleared_connections": cleared_connections,
        "cleared_model_locks": cleared_model_locks,
        "cleared_model_failures": cleared_model_failures,
    })))
}

async fn prune_logs_maintenance(
    State(state): State<AdminState>,
) -> std::result::Result<Json<Value>, Response> {
    let settings = state
        .store
        .settings()
        .get_settings()
        .await
        .map_err(err_resp)?;
    let deleted = state
        .store
        .usage()
        .prune_logs(settings.log_retention_days, settings.log_max_entries)
        .await
        .map_err(err_resp)?;
    let remaining = state
        .store
        .usage()
        .count_logs()
        .await
        .map_err(err_resp)?;
    Ok(Json(json!({
        "ok": true,
        "deleted_logs": deleted,
        "remaining_logs": remaining,
        "message": format!("Pruned {} old logs. {} logs remaining.", deleted, remaining),
    })))
}

#[derive(Deserialize)]
struct FactoryResetInput {
    confirm: String,
}

async fn factory_reset_maintenance(
    State(state): State<AdminState>,
    Json(body): Json<FactoryResetInput>,
) -> std::result::Result<Json<Value>, Response> {
    if body.confirm != "RESET" {
        return Err(err_resp(TesRouteError::BadRequest(
            "factory reset requires confirm = \"RESET\"".to_string(),
        )));
    }

    let summary = state.store.factory_reset().await.map_err(err_resp)?;

    if let Some(ref mem) = state.memory_cache {
        mem.clear();
    }
    let _ = state.engine.antigravity().clear_all_model_cooldowns();
    let _ = state.mihomo.reload_from_store(&state.store).await;
    state.engine.notify_probe_config_changed();
    state.engine.antigravity().notify_probe_config_changed();

    Ok(Json(json!({
        "ok": true,
        "summary": summary,
        "message": "All data cleared. Configuration restored to defaults.",
    })))
}

async fn get_cache_stats(
    State(state): State<AdminState>,
) -> std::result::Result<Json<Value>, Response> {
    let mut stats = state
        .store
        .response_cache()
        .get_stats()
        .await
        .map_err(err_resp)?;
    if let Some(ref mem) = state.memory_cache {
        stats.memory_entries = mem.count();
    }
    Ok(Json(json!(stats)))
}

async fn purge_cache(
    State(state): State<AdminState>,
) -> std::result::Result<Json<Value>, Response> {
    if let Some(ref mem) = state.memory_cache {
        mem.clear();
    }
    let purged = state
        .store
        .response_cache()
        .purge_all()
        .await
        .map_err(err_resp)?;
    Ok(Json(json!({
        "ok": true,
        "purged_entries": purged,
        "message": format!("Purged {} cached responses", purged),
    })))
}

#[derive(Deserialize, Default)]
struct TokenSaverCategoriesPatch {
    git: Option<bool>,
    build: Option<bool>,
    test: Option<bool>,
    package: Option<bool>,
    docker: Option<bool>,
    system: Option<bool>,
}

#[derive(Deserialize, Default)]
struct UpdateTokenSaverInput {
    rtk_enabled: Option<bool>,
    rtk_intensity: Option<String>,
    rtk_max_lines: Option<usize>,
    rtk_deduplicate: Option<bool>,
    rtk_categories: Option<TokenSaverCategoriesPatch>,
    style_mode: Option<String>,
    style_level: Option<String>,
    custom_prompt: Option<String>,
}

async fn get_token_saver(
    State(state): State<AdminState>,
) -> std::result::Result<Json<Value>, Response> {
    let config = state
        .store
        .token_saver()
        .get_config()
        .await
        .map_err(err_resp)?;
    let stats = state
        .store
        .token_saver()
        .get_stats()
        .await
        .map_err(err_resp)?;
    Ok(Json(json!({ "config": config, "stats": stats })))
}

async fn update_token_saver(
    State(state): State<AdminState>,
    Json(input): Json<UpdateTokenSaverInput>,
) -> std::result::Result<Json<Value>, Response> {
    let mut cfg = state
        .store
        .token_saver()
        .get_config()
        .await
        .map_err(err_resp)?;

    if let Some(v) = input.rtk_enabled {
        cfg.rtk_enabled = v;
    }
    if let Some(v) = input.rtk_intensity {
        let low = v.trim().to_ascii_lowercase();
        if matches!(low.as_str(), "minimal" | "standard" | "aggressive") {
            cfg.rtk_intensity = low;
        }
    }
    if let Some(v) = input.rtk_max_lines {
        cfg.rtk_max_lines = v.clamp(40, 2000);
    }
    if let Some(v) = input.rtk_deduplicate {
        cfg.rtk_deduplicate = v;
    }
    if let Some(cats) = input.rtk_categories {
        if let Some(v) = cats.git {
            cfg.rtk_categories.git = v;
        }
        if let Some(v) = cats.build {
            cfg.rtk_categories.build = v;
        }
        if let Some(v) = cats.test {
            cfg.rtk_categories.test = v;
        }
        if let Some(v) = cats.package {
            cfg.rtk_categories.package = v;
        }
        if let Some(v) = cats.docker {
            cfg.rtk_categories.docker = v;
        }
        if let Some(v) = cats.system {
            cfg.rtk_categories.system = v;
        }
    }
    if let Some(v) = input.style_mode {
        let low = v.trim().to_ascii_lowercase();
        if matches!(low.as_str(), "off" | "caveman" | "ponytail" | "adhd" | "custom") {
            cfg.style_mode = low;
        }
    }
    if let Some(v) = input.style_level {
        let low = v.trim().to_ascii_lowercase();
        if matches!(low.as_str(), "lite" | "full" | "ultra") {
            cfg.style_level = low;
        }
    }
    if let Some(v) = input.custom_prompt {
        cfg.custom_prompt = v;
    }

    let saved = state
        .store
        .token_saver()
        .save_config(&cfg)
        .await
        .map_err(err_resp)?;
    let stats = state
        .store
        .token_saver()
        .get_stats()
        .await
        .map_err(err_resp)?;
    Ok(Json(json!({ "config": saved, "stats": stats })))
}

#[derive(Deserialize)]
struct TestTokenSaverInput {
    text: String,
    tool_name: Option<String>,
    command: Option<String>,
    config: Option<TokenSaverConfig>,
}

async fn test_token_saver(
    State(state): State<AdminState>,
    Json(input): Json<TestTokenSaverInput>,
) -> std::result::Result<Json<Value>, Response> {
    let cfg = match input.config {
        Some(c) => c,
        None => state
            .store
            .token_saver()
            .get_config()
            .await
            .map_err(err_resp)?,
    };
    let result = compress_text_detailed(
        &input.text,
        input.tool_name.as_deref(),
        input.command.as_deref(),
        &cfg,
    );
    let style_prompt_preview =
        style_prompt_for(&cfg.style_mode, &cfg.style_level, &cfg.custom_prompt);
    Ok(Json(json!({
        "result": result,
        "style_prompt_preview": style_prompt_preview,
    })))
}

async fn clear_token_saver_stats(
    State(state): State<AdminState>,
) -> std::result::Result<Json<Value>, Response> {
    let deleted = state
        .store
        .token_saver()
        .clear_stats()
        .await
        .map_err(err_resp)?;
    Ok(Json(json!({ "deleted": deleted })))
}

#[derive(Debug, Clone, Deserialize)]
struct UpdateBridgeInput {
    pub vision_enabled: Option<bool>,
    pub vision_model: Option<Option<String>>,
    pub vision_mode: Option<String>,
    pub vision_prompt: Option<Option<String>>,
    pub audio_enabled: Option<bool>,
    pub audio_model: Option<Option<String>>,
    pub audio_prompt: Option<Option<String>>,
}

async fn get_bridge_config(
    State(state): State<AdminState>,
) -> std::result::Result<Json<Value>, Response> {
    let config = state.store.bridge().get_config().await.map_err(err_resp)?;
    Ok(Json(json!({ "config": config })))
}

async fn update_bridge_config(
    State(state): State<AdminState>,
    Json(input): Json<UpdateBridgeInput>,
) -> std::result::Result<Json<Value>, Response> {
    let mut cfg = state.store.bridge().get_config().await.map_err(err_resp)?;
    if let Some(v) = input.vision_enabled {
        cfg.vision_enabled = v;
    }
    if let Some(v) = input.vision_model {
        cfg.vision_model = v;
    }
    if let Some(v) = input.vision_mode {
        cfg.vision_mode = v;
    }
    if let Some(v) = input.vision_prompt {
        cfg.vision_prompt = v;
    }
    if let Some(v) = input.audio_enabled {
        cfg.audio_enabled = v;
    }
    if let Some(v) = input.audio_model {
        cfg.audio_model = v;
    }
    if let Some(v) = input.audio_prompt {
        cfg.audio_prompt = v;
    }
    state.store.bridge().save_config(&cfg).await.map_err(err_resp)?;
    Ok(Json(json!({ "config": cfg })))
}

async fn get_bridge_stats(
    State(state): State<AdminState>,
) -> std::result::Result<Json<Value>, Response> {
    let stats = state.engine.bridge_stats();
    Ok(Json(json!({ "stats": stats })))
}

#[derive(Debug, Clone, Deserialize)]
struct SimulateBridgeInput {
    pub transcriber_provider: Option<String>,
    pub target_provider: Option<String>,
    pub transcriber_model: Option<String>,
    pub target_model: Option<String>,
    pub kind: Option<String>,
}

async fn simulate_bridge_event(
    State(state): State<AdminState>,
    Json(input): Json<SimulateBridgeInput>,
) -> std::result::Result<Json<Value>, Response> {
    let event = tesie_core::BridgeEvent {
        transcriber_provider: input.transcriber_provider.unwrap_or_else(|| "antigravity".into()),
        target_provider: input.target_provider.unwrap_or_else(|| "opencode".into()),
        transcriber_model: input.transcriber_model.unwrap_or_else(|| "ag/gemini-3.8-flash".into()),
        target_model: input.target_model.unwrap_or_else(|| "oc/deepseek-v4.1-flash-free".into()),
        kind: input.kind.unwrap_or_else(|| "image".into()),
        timestamp_ms: tesie_store::now_ms(),
    };
    state.engine.record_bridge_event(event.clone());
    Ok(Json(json!({ "ok": true, "event": event })))
}

#[derive(Debug, Clone, Deserialize)]
struct UpdateMitmConfigInput {
    pub enabled: Option<bool>,
    pub default_target_model: Option<Option<String>>,
    pub model_aliases: Option<std::collections::HashMap<String, String>>,
}

async fn get_mitm_config(
    State(state): State<AdminState>,
) -> std::result::Result<Json<Value>, Response> {
    let config = state.store.mitm().get_config().await.map_err(err_resp)?;
    Ok(Json(json!({ "config": config })))
}

async fn update_mitm_config(
    State(state): State<AdminState>,
    Json(input): Json<UpdateMitmConfigInput>,
) -> std::result::Result<Json<Value>, Response> {
    let mut cfg = state.store.mitm().get_config().await.map_err(err_resp)?;
    if let Some(v) = input.enabled {
        cfg.enabled = v;
    }
    if let Some(v) = input.default_target_model {
        cfg.default_target_model = v;
    }
    if let Some(aliases) = input.model_aliases {
        cfg.model_aliases = aliases;
    }
    state.store.mitm().save_config(&cfg).await.map_err(err_resp)?;
    Ok(Json(json!({ "config": cfg })))
}

fn split_version_core(v: &str) -> (&str, Option<&str>) {
    let clean = v.trim().trim_start_matches(|c: char| c == 'v' || c == 'V');
    match clean.split_once('-') {
        Some((core, pre)) if !pre.is_empty() && !core.is_empty() => (core, Some(pre)),
        _ => (clean, None),
    }
}

fn parse_version_numbers(v: &str) -> Vec<u64> {
    split_version_core(v)
        .0
        .split('.')
        .filter_map(|s| s.split('+').next()?.trim().parse::<u64>().ok())
        .collect()
}

fn is_prerelease_version(v: &str) -> bool {
    split_version_core(v).1.is_some()
}

fn is_stable_release_tag(tag: &str) -> bool {
    let clean = tag.trim().trim_start_matches(|c: char| c == 'v' || c == 'V');
    if clean.is_empty() || clean.contains('-') || clean.contains('+') {
        return false;
    }
    let parts: Vec<&str> = clean.split('.').collect();
    parts.len() >= 2
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
}

fn is_newer_version(latest: &str, current: &str) -> bool {
    let l_parts = parse_version_numbers(latest);
    let c_parts = parse_version_numbers(current);
    let max_len = l_parts.len().max(c_parts.len());
    for i in 0..max_len {
        let l = l_parts.get(i).copied().unwrap_or(0);
        let c = c_parts.get(i).copied().unwrap_or(0);
        if l > c {
            return true;
        } else if l < c {
            return false;
        }
    }
    // Same numeric core: stable > prerelease. Prerelease -> prerelease is not auto-offered.
    !is_prerelease_version(latest) && is_prerelease_version(current)
}

fn platform_release_archive_name() -> Option<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") => Some("tesie-windows-x64.zip"),
        ("windows", "aarch64") => Some("tesie-windows-arm64.zip"),
        ("macos", "aarch64") => Some("tesie-macos-arm64.tar.gz"),
        ("macos", "x86_64") => Some("tesie-macos-x64.tar.gz"),
        ("linux", "x86_64") => Some("tesie-linux-x64.tar.gz"),
        ("linux", "aarch64") => Some("tesie-linux-arm64.tar.gz"),
        _ => None,
    }
}

fn parse_sha256_sums_for(sums_text: &str, filename: &str) -> Option<String> {
    for line in sums_text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut parts = trimmed.splitn(2, char::is_whitespace);
        let hash = parts.next()?.trim();
        let rest = parts.next()?.trim();
        let clean_name = rest.trim_start_matches('*').trim();
        if clean_name == filename
            && hash.len() == 64
            && hash.chars().all(|c| c.is_ascii_hexdigit())
        {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

fn resolve_install_dir(state: &AdminState) -> PathBuf {
    if let Ok(exe) = std::env::current_exe()
        && let Some(exe_dir) = exe.parent()
        && exe_dir.file_name().is_some_and(|n| n.eq_ignore_ascii_case("bin"))
        && let Some(parent) = exe_dir.parent()
    {
        return parent.to_path_buf();
    }
    data_dir_from_state(state)
}

const UPSTREAM_REPO_URL: &str = "https://github.com/Mushfiqtaief/Tesie";
const GITHUB_API_LATEST_RELEASE_URL: &str =
    "https://api.github.com/repos/Mushfiqtaief/Tesie/releases/latest";
const GITHUB_WEB_LATEST_RELEASE_URL: &str =
    "https://github.com/Mushfiqtaief/Tesie/releases/latest";

#[derive(Debug, Clone)]
struct ResolvedReleaseAsset {
    asset_name: String,
    asset_download_url: String,
    asset_size_bytes: Option<u64>,
    checksums_url: Option<String>,
}

#[derive(Debug, Clone)]
struct UpstreamReleaseInfo {
    tag_name: String,
    clean_version: String,
    release_name: Option<String>,
    release_notes: Option<String>,
    published_at: Option<String>,
    html_url: String,
    resolved_asset: Option<ResolvedReleaseAsset>,
}

fn extract_tag_from_release_redirect(location: &str) -> Option<String> {
    let clean = location
        .split(['?', '#'])
        .next()
        .unwrap_or("")
        .trim_end_matches('/');
    let (_, tag) = clean.rsplit_once("/releases/tag/")?;
    let tag = tag.trim();
    if tag.is_empty()
        || tag.contains('/')
        || tag.eq_ignore_ascii_case("nightly")
        || !is_stable_release_tag(tag)
    {
        return None;
    }
    Some(tag.to_string())
}

fn extract_release_assets(release_json: &Value) -> (Option<ResolvedReleaseAsset>, Option<String>) {
    let expected_name = match platform_release_archive_name() {
        Some(n) => n,
        None => return (None, None),
    };
    let assets = match release_json.get("assets").and_then(|v| v.as_array()) {
        Some(a) => a,
        None => return (None, None),
    };

    let mut checksums_url: Option<String> = None;
    let mut matched: Option<(String, Option<u64>)> = None;

    for asset in assets {
        let name = asset.get("name").and_then(|v| v.as_str()).unwrap_or("");
        let url = asset
            .get("browser_download_url")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if url.is_empty() {
            continue;
        }
        if name == "SHA256SUMS.txt" {
            checksums_url = Some(url.to_string());
        } else if name == expected_name {
            let size = asset.get("size").and_then(|v| v.as_u64());
            matched = Some((url.to_string(), size));
        }
    }

    let resolved = matched.map(|(asset_download_url, asset_size_bytes)| ResolvedReleaseAsset {
        asset_name: expected_name.to_string(),
        asset_download_url,
        asset_size_bytes,
        checksums_url: checksums_url.clone(),
    });
    (resolved, checksums_url)
}

fn updater_user_agent() -> String {
    format!("Tesie-Gateway/{}", env!("CARGO_PKG_VERSION"))
}

fn updater_api_client() -> &'static reqwest::Client {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .user_agent(updater_user_agent())
            .timeout(std::time::Duration::from_secs(15))
            .build()
            .expect("build updater api reqwest client")
    })
}

fn updater_no_redirect_client() -> &'static reqwest::Client {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .user_agent(updater_user_agent())
            .redirect(reqwest::redirect::Policy::none())
            .timeout(std::time::Duration::from_secs(10))
            .build()
            .expect("build updater no-redirect reqwest client")
    })
}

fn updater_download_client() -> &'static reqwest::Client {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .user_agent(updater_user_agent())
            .timeout(std::time::Duration::from_secs(120))
            .build()
            .expect("build updater download reqwest client")
    })
}

async fn fetch_latest_upstream_release(
    client: &reqwest::Client,
) -> std::result::Result<UpstreamReleaseInfo, String> {
    let api_error = match client.get(GITHUB_API_LATEST_RELEASE_URL).send().await {
        Ok(resp) if resp.status().is_success() => match resp.json::<Value>().await {
            Ok(json) => {
                if let Some(tag) = json.get("tag_name").and_then(|v| v.as_str()) {
                    let tag_trimmed = tag.trim();
                    let is_prerelease = json
                        .get("prerelease")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                    let is_draft = json.get("draft").and_then(|v| v.as_bool()).unwrap_or(false);
                    if !tag_trimmed.is_empty()
                        && !is_prerelease
                        && !is_draft
                        && is_stable_release_tag(tag_trimmed)
                    {
                        let clean_version = tag_trimmed
                            .trim_start_matches(|c: char| c == 'v' || c == 'V')
                            .to_string();
                        let release_name = json
                            .get("name")
                            .and_then(|v| v.as_str())
                            .map(String::from);
                        let release_notes = json
                            .get("body")
                            .and_then(|v| v.as_str())
                            .map(String::from);
                        let published_at = json
                            .get("published_at")
                            .and_then(|v| v.as_str())
                            .map(String::from);
                        let html_url = json
                            .get("html_url")
                            .and_then(|v| v.as_str())
                            .map(String::from)
                            .unwrap_or_else(|| format!("{UPSTREAM_REPO_URL}/releases/tag/{tag_trimmed}"));
                        let (resolved_asset, _) = extract_release_assets(&json);
                        return Ok(UpstreamReleaseInfo {
                            tag_name: tag_trimmed.to_string(),
                            clean_version,
                            release_name,
                            release_notes,
                            published_at,
                            html_url,
                            resolved_asset,
                        });
                    }
                }
                "GitHub API latest release is a prerelease, draft, or non-stable tag".to_string()
            }
            Err(e) => format!("Invalid GitHub API release metadata JSON: {e}"),
        },
        Ok(resp) => format!("GitHub API returned HTTP {}", resp.status()),
        Err(e) => format!("Failed to reach GitHub API: {e}"),
    };

    // Fallback to the unthrottled github.com /releases/latest 302 redirect + direct asset HEAD check
    let no_redirect_client = updater_no_redirect_client();

    let redirect_resp = no_redirect_client
        .get(GITHUB_WEB_LATEST_RELEASE_URL)
        .send()
        .await
        .map_err(|e| format!("{api_error}; fallback redirect request failed: {e}"))?;

    let status = redirect_resp.status();
    let location = redirect_resp
        .headers()
        .get(reqwest::header::LOCATION)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
        .ok_or_else(|| {
            format!(
                "{api_error}; fallback redirect returned HTTP {status} without Location header"
            )
        })?;

    let tag_name = extract_tag_from_release_redirect(&location).ok_or_else(|| {
        format!("{api_error}; could not extract release tag from redirect '{location}'")
    })?;

    let clean_version = tag_name
        .trim_start_matches(|c: char| c == 'v' || c == 'V')
        .to_string();
    let html_url = format!("{UPSTREAM_REPO_URL}/releases/tag/{tag_name}");
    let release_name = Some(format!("Tesie {tag_name}"));

    let mut resolved_asset = None;
    if let Some(expected_name) = platform_release_archive_name() {
        let asset_download_url =
            format!("{UPSTREAM_REPO_URL}/releases/download/{tag_name}/{expected_name}");
        let checksums_url = Some(format!(
            "{UPSTREAM_REPO_URL}/releases/download/{tag_name}/SHA256SUMS.txt"
        ));
        if let Ok(head_resp) = client.head(&asset_download_url).send().await
            && head_resp.status().is_success()
        {
            let asset_size_bytes = head_resp
                .headers()
                .get(reqwest::header::CONTENT_LENGTH)
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.parse::<u64>().ok())
                .or_else(|| head_resp.content_length())
                .filter(|&n| n > 0);
            resolved_asset = Some(ResolvedReleaseAsset {
                asset_name: expected_name.to_string(),
                asset_download_url,
                asset_size_bytes,
                checksums_url,
            });
        }
    }

    Ok(UpstreamReleaseInfo {
        tag_name,
        clean_version,
        release_name,
        release_notes: None,
        published_at: None,
        html_url,
        resolved_asset,
    })
}

async fn check_update(
    State(_state): State<AdminState>,
) -> std::result::Result<Json<Value>, Response> {
    let current_version = env!("CARGO_PKG_VERSION");
    let client = updater_api_client();

    let upstream_repo = UPSTREAM_REPO_URL;
    let mut latest_version = current_version.to_string();
    let mut release_name: Option<String> = None;
    let mut release_notes: Option<String> = None;
    let mut published_at: Option<String> = None;
    let mut html_url = format!("{}/releases", upstream_repo);
    let mut update_available = false;
    let mut resolved_asset: Option<ResolvedReleaseAsset> = None;

    // 1. Check latest GitHub release (API primary, web redirect fallback when API is rate-limited)
    if let Ok(info) = fetch_latest_upstream_release(client).await
        && is_newer_version(&info.clean_version, current_version)
    {
        latest_version = info.clean_version;
        update_available = true;
        release_name = info.release_name;
        release_notes = info.release_notes;
        published_at = info.published_at;
        html_url = info.html_url;
        resolved_asset = info.resolved_asset;
    }

    // 2. Fallback to GitHub Tags if no formal release is marked latest or not newer
    if !update_available {
        let tags_url = "https://api.github.com/repos/Mushfiqtaief/Tesie/tags";
        if let Ok(resp) = client.get(tags_url).send().await {
            if resp.status().is_success() {
                if let Ok(tags) = resp.json::<Vec<Value>>().await {
                    for tag_obj in tags {
                        if let Some(name) = tag_obj.get("name").and_then(|v| v.as_str()) {
                            if !is_stable_release_tag(name) {
                                continue;
                            }
                            let clean_tag = name.trim_start_matches(|c: char| c == 'v' || c == 'V');
                            if is_newer_version(clean_tag, current_version) {
                                latest_version = clean_tag.to_string();
                                update_available = true;
                                html_url = format!("{}/releases/tag/{}", upstream_repo, name);
                                if release_name.is_none() {
                                    release_name = Some(format!("Version {}", clean_tag));
                                }
                                break;
                            }
                        }
                    }
                }
            }
        }
    }

    let can_auto_update = resolved_asset.is_some();

    Ok(Json(json!({
        "current_version": current_version,
        "latest_version": latest_version,
        "update_available": update_available,
        "release_name": release_name,
        "release_notes": release_notes,
        "published_at": published_at,
        "html_url": html_url,
        "upstream_repo": upstream_repo,
        "asset_name": resolved_asset.as_ref().map(|a| a.asset_name.clone()),
        "asset_download_url": resolved_asset.as_ref().map(|a| a.asset_download_url.clone()),
        "asset_size_bytes": resolved_asset.as_ref().and_then(|a| a.asset_size_bytes),
        "can_auto_update": can_auto_update,
    })))
}

static UPDATE_IN_PROGRESS: AtomicBool = AtomicBool::new(false);

struct UpdateInProgressGuard {
    armed: bool,
}

impl UpdateInProgressGuard {
    fn acquire() -> Option<Self> {
        UPDATE_IN_PROGRESS
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .ok()
            .map(|_| Self { armed: true })
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for UpdateInProgressGuard {
    fn drop(&mut self) {
        if self.armed {
            UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
        }
    }
}

fn update_error_response(message: impl Into<String>, log: Vec<String>) -> Json<Value> {
    Json(json!({
        "status": "error",
        "restarting": false,
        "message": message.into(),
        "log": log.join("\n"),
    }))
}

#[cfg(windows)]
fn ps_single_quote(path: &StdPath) -> String {
    format!("'{}'", path.to_string_lossy().replace('\'', "''"))
}

#[cfg(not(windows))]
fn sh_single_quote(path: &StdPath) -> String {
    format!("'{}'", path.to_string_lossy().replace('\'', "'\\''"))
}

async fn apply_update(
    State(state): State<AdminState>,
) -> std::result::Result<Json<Value>, Response> {
    let Some(mut lock_guard) = UpdateInProgressGuard::acquire() else {
        return Ok(update_error_response(
            "An update is already in progress. Please wait a few seconds.",
            vec![],
        ));
    };

    let current_version = env!("CARGO_PKG_VERSION");
    let mut log_output = Vec::new();

    let api_client = updater_api_client();

    log_output.push(format!(
        "Checking latest GitHub release ({GITHUB_API_LATEST_RELEASE_URL})…"
    ));

    let release_info = match fetch_latest_upstream_release(api_client).await {
        Ok(info) => info,
        Err(err_msg) => {
            return Ok(update_error_response(
                format!("Failed to reach GitHub Releases: {err_msg}"),
                log_output,
            ));
        }
    };

    let target_version = release_info.clean_version.clone();
    log_output.push(format!("Latest upstream release: {}", release_info.tag_name));

    if target_version.is_empty() || !is_newer_version(&target_version, current_version) {
        return Ok(Json(json!({
            "status": "success",
            "restarting": false,
            "target_version": current_version,
            "message": format!("Tesie is already up to date (v{current_version})."),
            "log": log_output.join("\n"),
        })));
    }

    let expected_archive = match platform_release_archive_name() {
        Some(name) => name,
        None => {
            return Ok(update_error_response(
                format!(
                    "No automatic prebuilt update archive is available for {}/{}. Please update manually from GitHub Releases.",
                    std::env::consts::OS,
                    std::env::consts::ARCH
                ),
                log_output,
            ));
        }
    };

    let Some(resolved) = release_info.resolved_asset else {
        return Ok(update_error_response(
            format!(
                "Release v{target_version} does not have prebuilt archive '{expected_archive}' yet. Wait for GitHub Actions to finish publishing all assets."
            ),
            log_output,
        ));
    };

    log_output.push(format!(
        "Downloading {} for v{}…",
        resolved.asset_name, target_version
    ));

    let dl_client = updater_download_client();

    let archive_resp = match dl_client.get(&resolved.asset_download_url).send().await {
        Ok(r) if r.status().is_success() => r,
        Ok(r) => {
            return Ok(update_error_response(
                format!("Failed to download {}: HTTP {}", resolved.asset_name, r.status()),
                log_output,
            ));
        }
        Err(e) => {
            return Ok(update_error_response(
                format!("Failed to download {}: {e}", resolved.asset_name),
                log_output,
            ));
        }
    };

    let archive_bytes = match archive_resp.bytes().await {
        Ok(b) => b,
        Err(e) => {
            return Ok(update_error_response(
                format!("Failed reading downloaded archive stream: {e}"),
                log_output,
            ));
        }
    };

    log_output.push(format!(
        "Downloaded {} ({:.2} MB).",
        resolved.asset_name,
        archive_bytes.len() as f64 / (1024.0 * 1024.0)
    ));

    if let Some(ref sums_url) = resolved.checksums_url {
        match dl_client.get(sums_url).send().await {
            Ok(r) if r.status().is_success() => match r.text().await {
                Ok(sums_text) => {
                    if let Some(expected_sha) =
                        parse_sha256_sums_for(&sums_text, &resolved.asset_name)
                    {
                        use sha2::Digest;
                        let actual_sha = hex::encode(sha2::Sha256::digest(&archive_bytes));
                        if actual_sha != expected_sha {
                            return Ok(update_error_response(
                                format!(
                                    "SHA-256 verification failed for {} (expected {}, got {}).",
                                    resolved.asset_name, expected_sha, actual_sha
                                ),
                                log_output,
                            ));
                        }
                        log_output.push(format!("Verified SHA-256 checksum ({}).", &actual_sha[..12]));
                    } else {
                        log_output.push("SHA256SUMS.txt did not contain an entry for archive; continuing.".into());
                    }
                }
                Err(e) => {
                    log_output.push(format!("Warning: could not read SHA256SUMS.txt: {e}"));
                }
            },
            Ok(r) => {
                log_output.push(format!("Warning: SHA256SUMS.txt returned HTTP {}", r.status()));
            }
            Err(e) => {
                log_output.push(format!("Warning: could not fetch SHA256SUMS.txt: {e}"));
            }
        }
    }

    let temp_root = std::env::temp_dir().join(format!("tesie-update-{}", uuid::Uuid::new_v4()));
    let archive_path = temp_root.join(&resolved.asset_name);
    let stage_dir = temp_root.join("stage");
    let archive_name_clone = resolved.asset_name.clone();
    let archive_path_clone = archive_path.clone();
    let stage_dir_clone = stage_dir.clone();
    let bytes_clone = archive_bytes.clone();

    let extract_res = tokio::task::spawn_blocking(move || -> std::result::Result<(), String> {
        std::fs::create_dir_all(&stage_dir_clone)
            .map_err(|e| format!("create staging directory: {e}"))?;
        std::fs::write(&archive_path_clone, &bytes_clone)
            .map_err(|e| format!("write archive to temp dir: {e}"))?;

        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            let ps_cmd = format!(
                "Expand-Archive -LiteralPath {} -DestinationPath {} -Force",
                ps_single_quote(&archive_path_clone),
                ps_single_quote(&stage_dir_clone)
            );
            let out = std::process::Command::new("powershell")
                .args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", &ps_cmd])
                .creation_flags(CREATE_NO_WINDOW)
                .output()
                .map_err(|e| format!("invoke Expand-Archive: {e}"))?;
            if !out.status.success() {
                let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
                return Err(format!("Expand-Archive failed: {stderr}"));
            }
        }

        #[cfg(not(windows))]
        {
            let out = std::process::Command::new("tar")
                .arg("-xzf")
                .arg(&archive_path_clone)
                .arg("-C")
                .arg(&stage_dir_clone)
                .output()
                .map_err(|e| format!("invoke tar: {e}"))?;
            if !out.status.success() {
                let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
                return Err(format!("tar extraction failed: {stderr}"));
            }
        }

        let bin_ext = if cfg!(windows) { ".exe" } else { "" };
        for req_bin in ["tesie", "tesie-daemon", "tesie-core"] {
            let p = stage_dir_clone.join("bin").join(format!("{req_bin}{bin_ext}"));
            if !p.is_file() {
                return Err(format!(
                    "Extracted archive '{archive_name_clone}' is missing bin/{req_bin}{bin_ext}"
                ));
            }
        }
        if !stage_dir_clone.join("www").join("index.html").is_file() {
            return Err(format!(
                "Extracted archive '{archive_name_clone}' is missing www/index.html"
            ));
        }
        Ok(())
    })
    .await
    .map_err(|e| err_resp(TesRouteError::Internal(format!("extract task panicked: {e}"))))?;

    if let Err(err_msg) = extract_res {
        let _ = std::fs::remove_dir_all(&temp_root);
        return Ok(update_error_response(err_msg, log_output));
    }

    log_output.push("Archive extracted and staged cleanly.".into());

    let install_dir = resolve_install_dir(&state);
    let dest_bin = install_dir.join("bin");
    let dest_www = install_dir.join("www");
    let log_file = install_dir.join("last-update.log");
    let stage_bin = stage_dir.join("bin");
    let stage_www = stage_dir.join("www");

    let spawn_res: std::result::Result<(), String> = (|| {
        std::fs::create_dir_all(&dest_bin)
            .map_err(|e| format!("create install bin dir: {e}"))?;

        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
            const DETACHED_PROCESS: u32 = 0x0000_0008;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;

            let script_path = temp_root.join("apply_update.ps1");
            let dest_tesie = dest_bin.join("tesie.exe");
            let script_body = format!(
                r#"$ErrorActionPreference = 'Stop'
$InstallDir = {install_dir}
$DestBin = {dest_bin}
$DestWww = {dest_www}
$StageBin = {stage_bin}
$StageWww = {stage_www}
$DestTesie = {dest_tesie}
$TempRoot = {temp_root}
$LogFile = {log_file}

function Log-Msg([string]$m) {{
    $ts = (Get-Date).ToString('o')
    Add-Content -Path $LogFile -Value "[$ts] $m" -ErrorAction SilentlyContinue
}}

try {{
    Start-Sleep -Milliseconds 1000
    Log-Msg "Stopping Tesie processes cleanly..."
    if (Test-Path $DestTesie) {{
        try {{ & $DestTesie stop | Out-Null }} catch {{}}
    }}

    $bins = @('tesie.exe', 'tesie-daemon.exe', 'tesie-core.exe')
    $deadline = (Get-Date).AddSeconds(15)
    while ((Get-Date) -lt $deadline) {{
        $locked = $false
        foreach ($b in $bins) {{
            $target = Join-Path $DestBin $b
            if (Test-Path $target) {{
                try {{
                    $fs = [System.IO.File]::Open($target, 'Open', 'ReadWrite', 'None')
                    $fs.Close()
                }} catch {{
                    $locked = $true
                    break
                }}
            }}
        }}
        if (-not $locked) {{ break }}
        Start-Sleep -Milliseconds 300
        if ((Get-Date) -gt $deadline.AddSeconds(-8)) {{
            try {{
                $prefix = $DestBin.ToLowerInvariant()
                Get-CimInstance Win32_Process -ErrorAction SilentlyContinue | Where-Object {{
                    $_.ExecutablePath -and $_.ExecutablePath.ToLowerInvariant().StartsWith($prefix)
                }} | ForEach-Object {{
                    Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue
                }}
            }} catch {{}}
        }}
    }}

    New-Item -ItemType Directory -Force -Path $DestBin, $DestWww | Out-Null
    Copy-Item -Force (Join-Path $StageBin '*') $DestBin
    Remove-Item -Recurse -Force $DestWww -ErrorAction SilentlyContinue
    New-Item -ItemType Directory -Force -Path $DestWww | Out-Null
    Copy-Item -Recurse -Force (Join-Path $StageWww '*') $DestWww

    Get-ChildItem -Path $DestBin -File | ForEach-Object {{
        try {{ Unblock-File -Path $_.FullName -ErrorAction SilentlyContinue }} catch {{}}
    }}

    Log-Msg "Swapped binaries & www; starting updated Tesie daemon..."
    & $DestTesie start | Out-Null
    Log-Msg "Update applied cleanly."
}} catch {{
    Log-Msg ("Update error: " + $_.Exception.Message)
}} finally {{
    Start-Sleep -Milliseconds 500
    Remove-Item -Recurse -Force $TempRoot -ErrorAction SilentlyContinue
}}
"#,
                install_dir = ps_single_quote(&install_dir),
                dest_bin = ps_single_quote(&dest_bin),
                dest_www = ps_single_quote(&dest_www),
                stage_bin = ps_single_quote(&stage_bin),
                stage_www = ps_single_quote(&stage_www),
                dest_tesie = ps_single_quote(&dest_tesie),
                temp_root = ps_single_quote(&temp_root),
                log_file = ps_single_quote(&log_file),
            );
            std::fs::write(&script_path, script_body)
                .map_err(|e| format!("write apply_update.ps1: {e}"))?;

            std::process::Command::new("powershell")
                .args([
                    "-NoProfile",
                    "-NonInteractive",
                    "-WindowStyle",
                    "Hidden",
                    "-ExecutionPolicy",
                    "Bypass",
                    "-File",
                ])
                .arg(&script_path)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .creation_flags(CREATE_NEW_PROCESS_GROUP | DETACHED_PROCESS | CREATE_NO_WINDOW)
                .spawn()
                .map_err(|e| format!("spawn detached updater: {e}"))?;
        }

        #[cfg(not(windows))]
        {
            use std::os::unix::fs::PermissionsExt;
            let script_path = temp_root.join("apply_update.sh");
            let dest_tesie = dest_bin.join("tesie");
            let script_body = format!(
                r#"#!/usr/bin/env bash
set -euo pipefail
INSTALL_DIR={install_dir}
DEST_BIN={dest_bin}
DEST_WWW={dest_www}
STAGE_BIN={stage_bin}
STAGE_WWW={stage_www}
DEST_TESIE={dest_tesie}
TEMP_ROOT={temp_root}
LOG_FILE={log_file}

cleanup() {{
  rm -rf "$TEMP_ROOT" || true
}}
trap cleanup EXIT

exec >>"$LOG_FILE" 2>&1
sleep 1
echo "[$(date -Iseconds)] Stopping Tesie cleanly..."
if [ -x "$DEST_TESIE" ]; then
  "$DEST_TESIE" stop || true
fi
sleep 0.6

mkdir -p "$DEST_BIN" "$DEST_WWW"
rm -f "$DEST_BIN/tesie" "$DEST_BIN/tesie-daemon" "$DEST_BIN/tesie-core"
cp -f "$STAGE_BIN/tesie" "$STAGE_BIN/tesie-daemon" "$STAGE_BIN/tesie-core" "$DEST_BIN/"
chmod +x "$DEST_BIN/tesie" "$DEST_BIN/tesie-daemon" "$DEST_BIN/tesie-core"

rm -rf "$DEST_WWW"
mkdir -p "$DEST_WWW"
cp -R "$STAGE_WWW/." "$DEST_WWW/"

if command -v xattr >/dev/null 2>&1; then
  xattr -cr "$INSTALL_DIR" 2>/dev/null || true
fi

echo "[$(date -Iseconds)] Starting updated Tesie..."
"$DEST_TESIE" start
echo "[$(date -Iseconds)] Update applied cleanly."
"#,
                install_dir = sh_single_quote(&install_dir),
                dest_bin = sh_single_quote(&dest_bin),
                dest_www = sh_single_quote(&dest_www),
                stage_bin = sh_single_quote(&stage_bin),
                stage_www = sh_single_quote(&stage_www),
                dest_tesie = sh_single_quote(&dest_tesie),
                temp_root = sh_single_quote(&temp_root),
                log_file = sh_single_quote(&log_file),
            );
            std::fs::write(&script_path, script_body)
                .map_err(|e| format!("write apply_update.sh: {e}"))?;
            let mut perms = std::fs::metadata(&script_path)
                .map_err(|e| format!("stat apply_update.sh: {e}"))?
                .permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&script_path, perms)
                .map_err(|e| format!("chmod apply_update.sh: {e}"))?;

            std::process::Command::new("bash")
                .arg(&script_path)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .map_err(|e| format!("spawn detached updater: {e}"))?;
        }

        Ok(())
    })();

    if let Err(err_msg) = spawn_res {
        let _ = std::fs::remove_dir_all(&temp_root);
        return Ok(update_error_response(err_msg, log_output));
    }

    lock_guard.disarm();
    log_output.push(format!(
        "Scheduled restart in {} — swapping binaries & dashboard to v{}.",
        install_dir.display(),
        target_version
    ));
    tracing::info!(
        target: "tesie_admin::updater",
        log_source = "updater",
        log_trigger = "manual",
        target_version = %target_version,
        asset = %resolved.asset_name,
        install_dir = %install_dir.display(),
        "Downloaded & verified release; scheduled Tesie restart to apply update"
    );

    Ok(Json(json!({
        "status": "success",
        "restarting": true,
        "target_version": target_version,
        "asset_name": resolved.asset_name,
        "message": format!("Downloaded & verified v{target_version}. Restarting Tesie to finish applying the update…"),
        "log": log_output.join("\n"),
    })))
}

#[cfg(test)]
mod update_tests {
    use super::*;

    #[test]
    fn parses_and_compares_semver_cleanly() {
        assert!(is_newer_version("0.2.1", "0.2.0"));
        assert!(is_newer_version("v0.2.2", "0.2.1"));
        assert!(is_newer_version("1.0.0", "0.9.9"));
        assert!(!is_newer_version("0.2.1", "0.2.1"));
        assert!(!is_newer_version("0.2.0", "0.2.1"));
        assert!(!is_newer_version("0.3.0-rc.1", "0.3.0"));
        assert!(is_newer_version("0.3.0", "0.3.0-rc.1"));
        assert!(!is_newer_version("0.3.0-rc.1", "0.3.0-rc.1"));
        assert!(!is_newer_version("nightly", "0.2.4"));
    }

    #[test]
    fn only_stable_semver_tags_are_release_candidates() {
        assert!(is_stable_release_tag("v0.2.4"));
        assert!(is_stable_release_tag("v0.3.0"));
        assert!(!is_stable_release_tag("v0.3.0-rc.1"));
        assert!(!is_stable_release_tag("v0.3.0-rc.2"));
        assert!(!is_stable_release_tag("nightly"));
        assert!(!is_stable_release_tag("v0.3.0+build.1"));
    }

    #[test]
    fn redirect_fallback_rejects_prerelease_tags() {
        assert_eq!(
            extract_tag_from_release_redirect(
                "https://github.com/Mushfiqtaief/Tesie/releases/tag/v0.3.0-rc.1"
            ),
            None
        );
    }

    #[test]
    fn extracts_matching_sha256_entry() {
        let sums = "\
abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789  tesie-linux-x64.tar.gz
1111222233334444555566667777888899990000aaaabbbbccccddddeeeeffff *tesie-windows-x64.zip
";
        assert_eq!(
            parse_sha256_sums_for(sums, "tesie-windows-x64.zip").as_deref(),
            Some("1111222233334444555566667777888899990000aaaabbbbccccddddeeeeffff")
        );
        assert_eq!(parse_sha256_sums_for(sums, "tesie-macos-arm64.tar.gz"), None);
    }

    #[test]
    fn maps_current_platform_archive_name() {
        assert!(platform_release_archive_name().is_some());
    }

    #[test]
    fn extracts_tag_from_github_release_redirect() {
        assert_eq!(
            extract_tag_from_release_redirect(
                "https://github.com/Mushfiqtaief/Tesie/releases/tag/v0.2.2"
            )
            .as_deref(),
            Some("v0.2.2")
        );
        assert_eq!(
            extract_tag_from_release_redirect(
                "https://github.com/Mushfiqtaief/Tesie/releases/tag/v0.2.3?ref=1#notes"
            )
            .as_deref(),
            Some("v0.2.3")
        );
        assert_eq!(
            extract_tag_from_release_redirect("/Mushfiqtaief/Tesie/releases/tag/v1.0.0/")
                .as_deref(),
            Some("v1.0.0")
        );
        assert_eq!(
            extract_tag_from_release_redirect(
                "https://github.com/Mushfiqtaief/Tesie/releases/tag/nightly"
            ),
            None
        );
        assert_eq!(
            extract_tag_from_release_redirect("https://github.com/Mushfiqtaief/Tesie/releases"),
            None
        );
    }
}

fn err_resp(err: TesRouteError) -> Response {
    let status = match &err {
        TesRouteError::BadRequest(_) => StatusCode::BAD_REQUEST,
        TesRouteError::Unauthorized(_) => StatusCode::UNAUTHORIZED,
        TesRouteError::ModelQuotaExhausted(_) => StatusCode::FORBIDDEN,
        TesRouteError::NotFound(_) => StatusCode::NOT_FOUND,
        TesRouteError::Conflict(_) => StatusCode::CONFLICT,
        TesRouteError::ProxyRelay(_) => StatusCode::BAD_GATEWAY,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    };
    (status, Json(json!({ "error": err.to_string() }))).into_response()
}
