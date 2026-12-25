use std::collections::HashSet;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use sqlx::{Row, SqlitePool};
use tesie_core::{
    default_routing_sticky_requests, default_routing_strategy_for, normalize_routing_sticky_requests,
    normalize_routing_strategy, ProviderConfig, Result,
};

use crate::{map_sqlx_err, now_ms, StoreRuntimeCache};

pub const MIN_PROBE_INTERVAL_SEC: i64 = 5;
pub const MAX_PROBE_INTERVAL_SEC: i64 = 86_400;
pub const DEFAULT_PROBE_INTERVAL_SEC: i64 = 30;

#[derive(Clone, Debug)]
pub struct ProviderConfigsRepo {
    pool: SqlitePool,
    cache: Arc<StoreRuntimeCache>,
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
pub struct UpdateProviderConfigInput {
    pub enabled: Option<bool>,
    pub proxy_mode: Option<String>,
    pub selected_proxy_ids: Option<Vec<String>>,
    pub window_duration_ms: Option<i64>,
    #[serde(default, deserialize_with = "crate::deserialize_double_option")]
    pub max_requests_per_window: Option<Option<i64>>,
    #[serde(default, deserialize_with = "crate::deserialize_double_option")]
    pub max_tokens_per_window: Option<Option<i64>>,
    pub session_ttl_ms: Option<i64>,
    pub thinking_level: Option<String>,
    #[serde(default)]
    pub max_attempts: Option<usize>,
    pub probe_enabled: Option<bool>,
    pub probe_interval_sec: Option<i64>,
    pub routing_strategy: Option<String>,
    pub routing_sticky_requests: Option<usize>,
    /// Per-provider WARP share: only `WARP_IPV6_1..=N` are used. `None` leaves
    /// the current value; `0` (or negative) clears it back to the whole pool.
    pub warp_pool_size: Option<i64>,
}

impl ProviderConfigsRepo {
    pub fn new(pool: SqlitePool) -> Self {
        Self::with_cache(pool, Arc::new(StoreRuntimeCache::default()))
    }

    pub fn with_cache(pool: SqlitePool, cache: Arc<StoreRuntimeCache>) -> Self {
        Self { pool, cache }
    }

    pub async fn list_configs(&self) -> Result<Vec<ProviderConfig>> {
        let rows = sqlx::query(
            "SELECT provider_id, enabled, proxy_mode, selected_proxy_ids_json, window_duration_ms,
                    max_requests_per_window, max_tokens_per_window, session_ttl_ms,
                    thinking_level, max_attempts, probe_enabled, probe_interval_sec, routing_strategy,
                    routing_sticky_requests, warp_pool_size, updated_at
             FROM provider_configs
             ORDER BY provider_id ASC",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx_err)?;

        rows.iter().map(row_to_config).collect()
    }

    /// Lists configs from an externally supplied connection (e.g. inside a
    /// backup-export read snapshot) instead of the pool.
    pub async fn list_configs_on(
        &self,
        conn: &mut sqlx::SqliteConnection,
    ) -> Result<Vec<ProviderConfig>> {
        let rows = sqlx::query(
            "SELECT provider_id, enabled, proxy_mode, selected_proxy_ids_json, window_duration_ms,
                    max_requests_per_window, max_tokens_per_window, session_ttl_ms,
                    thinking_level, max_attempts, probe_enabled, probe_interval_sec, routing_strategy,
                    routing_sticky_requests, warp_pool_size, updated_at
             FROM provider_configs
             ORDER BY provider_id ASC",
        )
        .fetch_all(&mut *conn)
        .await
        .map_err(map_sqlx_err)?;

        rows.iter().map(row_to_config).collect()
    }

    pub async fn get_or_default(&self, provider_id: &str) -> Result<ProviderConfig> {
        if let Ok(guard) = self.cache.provider_configs.read()
            && let Some(cached) = guard.get(provider_id)
        {
            return Ok(cached.clone());
        }

        let row = sqlx::query(
            "SELECT provider_id, enabled, proxy_mode, selected_proxy_ids_json, window_duration_ms,
                    max_requests_per_window, max_tokens_per_window, session_ttl_ms,
                    thinking_level, max_attempts, probe_enabled, probe_interval_sec, routing_strategy,
                    routing_sticky_requests, warp_pool_size, updated_at
             FROM provider_configs
             WHERE provider_id = ?",
        )
        .bind(provider_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx_err)?;

        let cfg = if let Some(r) = row {
            row_to_config(&r)?
        } else {
            let is_custom = provider_id.starts_with("cp-");
            let default_probe_interval = if provider_id == "antigravity" {
                600
            } else {
                DEFAULT_PROBE_INTERVAL_SEC
            };
            let default_proxy_mode = if is_custom { "direct" } else { "all" };
            let (default_window_ms, default_max_reqs) =
                tesie_core::anonymous_ip_limits_for(provider_id).unwrap_or((3_600_000, None));

            ProviderConfig {
                provider_id: provider_id.to_string(),
                enabled: true,
                proxy_mode: default_proxy_mode.to_string(),
                selected_proxy_ids: Vec::new(),
                window_duration_ms: default_window_ms,
                max_requests_per_window: default_max_reqs,
                max_tokens_per_window: None,
                session_ttl_ms: 14_400_000,
                thinking_level: "auto".to_string(),
                max_attempts: None,
                probe_enabled: !is_custom,
                probe_interval_sec: default_probe_interval,
                routing_strategy: default_routing_strategy_for(provider_id).to_string(),
                routing_sticky_requests: default_routing_sticky_requests(),
                warp_pool_slice: None,
                updated_at: now_ms(),
            }
        };

        if let Ok(mut guard) = self.cache.provider_configs.write() {
            guard.insert(provider_id.to_string(), cfg.clone());
        }
        Ok(cfg)
    }

    pub async fn delete_config(&self, provider_id: &str) -> Result<()> {
        sqlx::query("DELETE FROM provider_configs WHERE provider_id = ?")
            .bind(provider_id)
            .execute(&self.pool)
            .await
            .map_err(map_sqlx_err)?;
        if let Ok(mut guard) = self.cache.provider_configs.write() {
            guard.remove(provider_id);
        }
        Ok(())
    }

    pub async fn update_config(
        &self,
        provider_id: &str,
        input: UpdateProviderConfigInput,
    ) -> Result<ProviderConfig> {
        let current = self.get_or_default(provider_id).await?;
        let now = now_ms();

        let next_enabled = input.enabled.unwrap_or(current.enabled);
        let mut seen = HashSet::new();
        let next_selected_ids: Vec<String> = input
            .selected_proxy_ids
            .unwrap_or(current.selected_proxy_ids)
            .into_iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty() && seen.insert(s.clone()))
            .collect();

        let requested_mode = input
            .proxy_mode
            .as_deref()
            .map(normalize_proxy_mode)
            .unwrap_or_else(|| current.proxy_mode.clone());

        // When mode is "selected" with 0 selected proxies, auto-resolve to "direct" (no proxy)
        let next_mode = if requested_mode == "selected" && next_selected_ids.is_empty() {
            "direct".to_string()
        } else {
            requested_mode
        };

        let selected_json =
            serde_json::to_string(&next_selected_ids).unwrap_or_else(|_| "[]".to_string());

        let next_window = input
            .window_duration_ms
            .filter(|&v| v > 0)
            .unwrap_or(current.window_duration_ms);
        let next_max_req = input
            .max_requests_per_window
            .map(|opt| opt.filter(|&v| v > 0))
            .unwrap_or(current.max_requests_per_window);
        let next_max_tok = input
            .max_tokens_per_window
            .map(|opt| opt.filter(|&v| v > 0))
            .unwrap_or(current.max_tokens_per_window);
        let next_ttl = input
            .session_ttl_ms
            .filter(|&v| v > 0)
            .unwrap_or(current.session_ttl_ms);
        let next_thinking = input
            .thinking_level
            .as_deref()
            .map(normalize_thinking_level)
            .unwrap_or_else(|| normalize_thinking_level(&current.thinking_level));
        // `Some(0)` is the explicit "auto" sentinel: clear back to the
        // provider/engine default instead of pinning an attempt count.
        let next_max_attempts = match input.max_attempts {
            Some(0) => None,
            Some(v) => Some(v),
            None => current.max_attempts,
        };
        let next_probe_enabled = input.probe_enabled.unwrap_or(current.probe_enabled);
        let next_probe_interval = input
            .probe_interval_sec
            .map(|s| s.clamp(MIN_PROBE_INTERVAL_SEC, MAX_PROBE_INTERVAL_SEC))
            .unwrap_or_else(|| {
                current
                    .probe_interval_sec
                    .clamp(MIN_PROBE_INTERVAL_SEC, MAX_PROBE_INTERVAL_SEC)
            });
        let default_strategy = default_routing_strategy_for(provider_id);
        let next_strategy = input
            .routing_strategy
            .as_deref()
            .map(|s| normalize_routing_strategy(s, default_strategy))
            .unwrap_or_else(|| normalize_routing_strategy(&current.routing_strategy, default_strategy));
        let next_sticky_requests = input
            .routing_sticky_requests
            .map(normalize_routing_sticky_requests)
            .unwrap_or_else(|| {
                normalize_routing_sticky_requests(current.routing_sticky_requests)
            });
        let next_warp_slice = input
            .warp_pool_size
            .map(tesie_core::normalize_warp_pool_slice)
            .unwrap_or(current.warp_pool_slice);

        sqlx::query(
            "INSERT INTO provider_configs (
                provider_id, enabled, proxy_mode, selected_proxy_ids_json, window_duration_ms,
                max_requests_per_window, max_tokens_per_window, session_ttl_ms,
                thinking_level, max_attempts, probe_enabled, probe_interval_sec, routing_strategy,
                routing_sticky_requests, warp_pool_size, updated_at
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(provider_id) DO UPDATE SET
                enabled = excluded.enabled,
                proxy_mode = excluded.proxy_mode,
                selected_proxy_ids_json = excluded.selected_proxy_ids_json,
                window_duration_ms = excluded.window_duration_ms,
                max_requests_per_window = excluded.max_requests_per_window,
                max_tokens_per_window = excluded.max_tokens_per_window,
                session_ttl_ms = excluded.session_ttl_ms,
                thinking_level = excluded.thinking_level,
                max_attempts = excluded.max_attempts,
                probe_enabled = excluded.probe_enabled,
                probe_interval_sec = excluded.probe_interval_sec,
                routing_strategy = excluded.routing_strategy,
                routing_sticky_requests = excluded.routing_sticky_requests,
                warp_pool_size = excluded.warp_pool_size,
                updated_at = excluded.updated_at",
        )
        .bind(provider_id)
        .bind(if next_enabled { 1_i64 } else { 0_i64 })
        .bind(&next_mode)
        .bind(&selected_json)
        .bind(next_window)
        .bind(next_max_req)
        .bind(next_max_tok)
        .bind(next_ttl)
        .bind(&next_thinking)
        .bind(next_max_attempts.map(|v| v as i64))
        .bind(if next_probe_enabled { 1_i64 } else { 0_i64 })
        .bind(next_probe_interval)
        .bind(&next_strategy)
        .bind(next_sticky_requests as i64)
        .bind(next_warp_slice.map(|v| v as i64))
        .bind(now)
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_err)?;

        if provider_id == "opencode" {
            let strict_str = if matches!(next_mode.as_str(), "pool_strict" | "all" | "selected" | "warp_only" | "pool_excluding_warp") {
                "true"
            } else {
                "false"
            };
            for (k, v) in [
                ("strict_proxy_mode", strict_str.to_string()),
                ("default_free_ip_window_ms", next_window.to_string()),
                (
                    "default_free_ip_max_requests",
                    next_max_req.map(|n| n.to_string()).unwrap_or_default(),
                ),
                (
                    "default_free_ip_max_tokens",
                    next_max_tok.map(|n| n.to_string()).unwrap_or_default(),
                ),
                ("session_ttl_ms", next_ttl.to_string()),
            ] {
                sqlx::query(
                    "INSERT INTO settings (key, value, updated_at) VALUES (?, ?, ?)
                     ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
                )
                .bind(k)
                .bind(v)
                .bind(now)
                .execute(&self.pool)
                .await
                .map_err(map_sqlx_err)?;
            }
            if let Ok(mut guard) = self.cache.settings.write() {
                *guard = None;
            }
        }

        if let Ok(mut guard) = self.cache.provider_configs.write() {
            guard.remove(provider_id);
        }
        self.get_or_default(provider_id).await
    }

    /// Loads many configs with one SELECT, falling back to
    /// [`Self::get_or_default`] semantics (runtime-cache first, then the
    /// default config) for ids with no stored row, preserving input order.
    pub async fn get_or_defaults(&self, provider_ids: &[String]) -> Result<Vec<ProviderConfig>> {
        if provider_ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut missing: Vec<String> = Vec::new();
        let mut by_id: std::collections::HashMap<String, ProviderConfig> =
            std::collections::HashMap::new();
        if let Ok(guard) = self.cache.provider_configs.read() {
            for id in provider_ids {
                if let Some(cfg) = guard.get(id.as_str()) {
                    by_id.entry(id.clone()).or_insert_with(|| cfg.clone());
                } else if !missing.contains(id) {
                    missing.push(id.clone());
                }
            }
        } else {
            missing = provider_ids.to_vec();
        }
        if !missing.is_empty() {
            let mut qb = sqlx::QueryBuilder::new(
                "SELECT provider_id, enabled, proxy_mode, selected_proxy_ids_json, window_duration_ms, \
                        max_requests_per_window, max_tokens_per_window, session_ttl_ms, \
                        thinking_level, max_attempts, probe_enabled, probe_interval_sec, routing_strategy, \
                        routing_sticky_requests, warp_pool_size, updated_at \
                 FROM provider_configs WHERE provider_id IN (",
            );
            qb.push_values(missing.iter(), |mut b, id| {
                b.push_bind(id);
            });
            qb.push(")");
            let rows = qb
                .build()
                .fetch_all(&self.pool)
                .await
                .map_err(map_sqlx_err)?;
            for row in &rows {
                let cfg = row_to_config(row)?;
                by_id.insert(cfg.provider_id.clone(), cfg);
            }
        }
        let mut result = Vec::with_capacity(provider_ids.len());
        for id in provider_ids {
            if let Some(cfg) = by_id.get(id) {
                result.push(cfg.clone());
            } else {
                // No stored row and not cached: synthesize the same default
                // `get_or_default` would return (without the query/cache write).
                let cfg = self.get_or_default(id).await?;
                by_id.insert(id.clone(), cfg.clone());
                result.push(cfg);
            }
        }
        Ok(result)
    }

    pub async fn prune_deleted_proxy_ids(&self, deleted_ids: &[String]) -> Result<()> {
        if deleted_ids.is_empty() {
            return Ok(());
        }
        let drop_set: HashSet<&str> = deleted_ids.iter().map(String::as_str).collect();
        let mut updates: Vec<(String, String, String)> = Vec::new();
        for cfg in self.list_configs().await? {
            if cfg.selected_proxy_ids.is_empty() {
                continue;
            }
            let filtered: Vec<String> = cfg
                .selected_proxy_ids
                .iter()
                .filter(|id| !drop_set.contains(id.as_str()))
                .cloned()
                .collect();
            if filtered.len() != cfg.selected_proxy_ids.len() {
                let next_mode = if cfg.proxy_mode == "selected" && filtered.is_empty() {
                    "direct".to_string()
                } else {
                    cfg.proxy_mode.clone()
                };
                let selected_json =
                    serde_json::to_string(&filtered).unwrap_or_else(|_| "[]".to_string());
                updates.push((cfg.provider_id, next_mode, selected_json));
            }
        }
        if updates.is_empty() {
            return Ok(());
        }
        let now = now_ms();
        let mut tx = self.pool.begin().await.map_err(map_sqlx_err)?;
        for (provider_id, next_mode, selected_json) in &updates {
            sqlx::query(
                "UPDATE provider_configs
                 SET proxy_mode = ?, selected_proxy_ids_json = ?, updated_at = ?
                 WHERE provider_id = ?",
            )
            .bind(next_mode)
            .bind(selected_json)
            .bind(now)
            .bind(provider_id)
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_err)?;
        }
        // Preserve `update_config`'s mirror for the opencode provider, which
        // the bulk path bypasses: `strict_proxy_mode` reflects whether the
        // opencode mode routes through proxies at all.
        if let Some((_, oc_mode, _)) = updates.iter().find(|(id, ..)| id == "opencode") {
            let strict_str = if matches!(oc_mode.as_str(), "pool_strict" | "all" | "selected" | "warp_only" | "pool_excluding_warp") {
                "true"
            } else {
                "false"
            };
            sqlx::query(
                "INSERT INTO settings (key, value, updated_at) VALUES (?, ?, ?)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
            )
            .bind("strict_proxy_mode")
            .bind(strict_str)
            .bind(now)
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_err)?;
        }
        tx.commit().await.map_err(map_sqlx_err)?;
        if let Ok(mut guard) = self.cache.provider_configs.write() {
            for (provider_id, ..) in &updates {
                guard.remove(provider_id);
            }
        }
        Ok(())
    }
}

pub fn normalize_thinking_level(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "none" | "disabled" | "off" => "none".to_string(),
        "minimal" => "minimal".to_string(),
        "low" => "low".to_string(),
        "medium" => "medium".to_string(),
        "high" => "high".to_string(),
        "xhigh" => "xhigh".to_string(),
        "max" => "max".to_string(),
        _ => "auto".to_string(),
    }
}

pub(crate) fn normalize_proxy_mode(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "all" => "all".to_string(),
        "selected" | "custom" => "selected".to_string(),
        "none" | "direct" => "direct".to_string(),
        "pool_strict" | "strict" => "pool_strict".to_string(),
        "pool_with_direct" | "pool_fallback" => "pool_with_direct".to_string(),
        "warp_only" | "warp" => "warp_only".to_string(),
        "pool_excluding_warp" | "no_warp" | "non_warp" | "exclude_warp" => {
            "pool_excluding_warp".to_string()
        }
        "warp_with_direct" | "warp_fallback" | "warp_pool" => "warp_with_direct".to_string(),
        "pool" => "all".to_string(),
        _ => "all".to_string(),
    }
}

fn row_to_config(row: &sqlx::sqlite::SqliteRow) -> Result<ProviderConfig> {
    let provider_id: String = row.try_get("provider_id").map_err(map_sqlx_err)?;
    let raw_ids: String = row
        .try_get("selected_proxy_ids_json")
        .unwrap_or_else(|_| "[]".to_string());
    let selected_proxy_ids: Vec<String> = serde_json::from_str(&raw_ids).unwrap_or_default();
    let raw_thinking: String = row
        .try_get("thinking_level")
        .unwrap_or_else(|_| "auto".to_string());
    let probe_enabled: bool = row
        .try_get::<i64, _>("probe_enabled")
        .map(|v| v != 0)
        .unwrap_or(true);
    let probe_interval_sec: i64 = row
        .try_get::<i64, _>("probe_interval_sec")
        .unwrap_or(DEFAULT_PROBE_INTERVAL_SEC)
        .clamp(MIN_PROBE_INTERVAL_SEC, MAX_PROBE_INTERVAL_SEC);
    let raw_strategy: String = row
        .try_get("routing_strategy")
        .unwrap_or_default();
    let default_strategy = default_routing_strategy_for(&provider_id);

    Ok(ProviderConfig {
        provider_id,
        enabled: row.try_get::<i64, _>("enabled").map_err(map_sqlx_err)? != 0,
        proxy_mode: row.try_get("proxy_mode").map_err(map_sqlx_err)?,
        selected_proxy_ids,
        window_duration_ms: row.try_get("window_duration_ms").map_err(map_sqlx_err)?,
        max_requests_per_window: row
            .try_get("max_requests_per_window")
            .map_err(map_sqlx_err)?,
        max_tokens_per_window: row
            .try_get("max_tokens_per_window")
            .map_err(map_sqlx_err)?,
        session_ttl_ms: row.try_get("session_ttl_ms").map_err(map_sqlx_err)?,
        thinking_level: normalize_thinking_level(&raw_thinking),
        max_attempts: row
            .try_get::<Option<i64>, _>("max_attempts")
            .ok()
            .flatten()
            .map(|v| v as usize),
        probe_enabled,
        probe_interval_sec,
        routing_strategy: normalize_routing_strategy(&raw_strategy, default_strategy),
        warp_pool_slice: row
            .try_get::<Option<i64>, _>("warp_pool_size")
            .ok()
            .flatten()
            .and_then(tesie_core::normalize_warp_pool_slice),
        routing_sticky_requests: row
            .try_get::<i64, _>("routing_sticky_requests")
            .map(|v| normalize_routing_sticky_requests(v.max(0) as usize))
            .unwrap_or_else(|_| default_routing_sticky_requests()),
        updated_at: row.try_get("updated_at").map_err(map_sqlx_err)?,
    })
}
