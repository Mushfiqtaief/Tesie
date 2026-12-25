use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::{Row, SqliteConnection, SqlitePool};
use tesie_core::{
    ApiKeyRecord, ComboRecord, CustomProvider, GatewaySettings, ProviderConfig, ProviderConnection,
    ProxyNode, Result, TesRouteError, TokenSaverConfig, default_routing_strategy_for,
    normalize_routing_sticky_requests, normalize_routing_strategy,
};

use crate::custom_providers::CustomProvidersRepo;
use crate::provider_configs::{
    MAX_PROBE_INTERVAL_SEC, MIN_PROBE_INTERVAL_SEC, ProviderConfigsRepo, normalize_proxy_mode,
    normalize_thinking_level,
};
use crate::settings::{SettingsRepo, UpdateSettingsInput, build_settings_updates};
use crate::token_saver::TokenSaverRepo;
use crate::{map_sqlx_err, now_ms, StoreRuntimeCache};

#[derive(Clone, Debug)]
pub struct BackupRepo {
    pool: SqlitePool,
    cache: Arc<StoreRuntimeCache>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct BackupImportSummary {
    pub settings_updated: bool,
    pub token_saver_updated: bool,
    pub provider_configs: usize,
    pub custom_providers: usize,
    pub combos: usize,
    pub proxies: usize,
    pub connections: usize,
    pub api_keys: usize,
}

#[derive(Debug, Clone, Deserialize)]
struct BackupDocument {
    #[serde(default = "default_version")]
    version: u32,
    #[serde(default)]
    settings: Option<GatewaySettings>,
    #[serde(default)]
    admin_password: Option<String>,
    #[serde(default)]
    token_saver_config: Option<TokenSaverConfig>,
    #[serde(default)]
    provider_configs: Vec<ProviderConfig>,
    #[serde(default)]
    custom_providers: Vec<CustomProvider>,
    #[serde(default)]
    combos: Vec<ComboRecord>,
    #[serde(default)]
    proxies: Vec<ProxyNode>,
    #[serde(default)]
    connections: Vec<ProviderConnection>,
    #[serde(default)]
    api_keys: Vec<ApiKeyRecord>,
}

fn default_version() -> u32 {
    1
}

/// RAII rollback for the deferred read transaction pinning a backup export's
/// snapshot. Holds the pooled connection for the export's whole duration;
/// `finish` commits it, and the drop path (early `?` returns) rolls back.
struct SnapshotReadGuard {
    conn: Option<sqlx::pool::PoolConnection<sqlx::Sqlite>>,
}

impl SnapshotReadGuard {
    async fn finish(&mut self) -> Result<()> {
        if let Some(mut conn) = self.conn.take() {
            sqlx::query("COMMIT")
                .execute(&mut *conn)
                .await
                .map_err(map_sqlx_err)?;
        }
        Ok(())
    }
}

impl Drop for SnapshotReadGuard {
    fn drop(&mut self) {
        if let Some(mut conn) = self.conn.take() {
            // Best-effort rollback on a detached task; the connection is
            // returned to the pool after this completes.
            tokio::spawn(async move {
                let _ = sqlx::query("ROLLBACK").execute(&mut *conn).await;
            });
        }
    }
}

async fn upsert_settings_row(
    conn: &mut SqliteConnection,
    key: &str,
    value: &str,
    now: i64,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO settings (key, value, updated_at) VALUES (?, ?, ?)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
    )
    .bind(key)
    .bind(value)
    .bind(now)
    .execute(conn)
    .await
    .map_err(map_sqlx_err)?;
    Ok(())
}

impl BackupRepo {
    pub fn new(pool: SqlitePool) -> Self {
        Self::with_cache(pool, Arc::new(StoreRuntimeCache::default()))
    }

    pub fn with_cache(pool: SqlitePool, cache: Arc<StoreRuntimeCache>) -> Self {
        Self { pool, cache }
    }

    pub async fn export_backup(&self, include_secrets: bool) -> Result<Value> {
        // Pin one snapshot for the whole export with a deferred READ
        // transaction on a single acquired connection, and run EVERY repo
        // read below on that same connection, so all seven reads observe
        // one consistent WAL snapshot without taking the write lock (an
        // IMMEDIATE transaction on a spare pooled connection stalls every
        // concurrent writer behind its busy-timeout, and on `:memory:` —
        // where each pooled connection is a private database — it would
        // also see empty tables; both were reproduced in the e2e suite).
        // The guard rolls back when the (possibly error-returning) export
        // ends without reaching the commit in `finish`.
        let mut snapshot_conn = self.pool.acquire().await.map_err(map_sqlx_err)?;
        sqlx::query("BEGIN")
            .execute(&mut *snapshot_conn)
            .await
            .map_err(map_sqlx_err)?;
        let mut snapshot_guard = SnapshotReadGuard {
            conn: Some(snapshot_conn),
        };
        let conn = snapshot_guard.conn.as_mut().expect("snapshot connection");

        let settings = SettingsRepo::new(self.pool.clone())
            .get_settings_on(&mut **conn)
            .await?;
        // The dashboard credential is never written into a backup, even a full one: it is a
        // local gate on this instance, and a backup file travels. Restoring one leaves the
        // target instance's existing password (or lack of one) untouched.
        let admin_password: Option<String> = None;
        let token_saver_config = TokenSaverRepo::new(self.pool.clone())
            .get_config_on(&mut **conn)
            .await?;
        let provider_configs = ProviderConfigsRepo::new(self.pool.clone())
            .list_configs_on(&mut **conn)
            .await?;

        let mut custom_providers = CustomProvidersRepo::new(self.pool.clone())
            .list_on(&mut **conn)
            .await?;
        if !include_secrets {
            for cp in &mut custom_providers {
                cp.api_keys.clear();
            }
        }

        let combos = crate::combos::CombosRepo::new(self.pool.clone())
            .list_combos_on(&mut **conn)
            .await?;
        let mut proxies = crate::proxies::ProxiesRepo::new(self.pool.clone())
            .list_proxies_on(&mut **conn)
            .await?;
        if !include_secrets {
            for px in &mut proxies {
                px.password = None;
            }
        }

        let connections = if include_secrets {
            crate::connections::ConnectionsRepo::new(self.pool.clone())
                .list_connections_on(&mut **conn)
                .await?
        } else {
            Vec::new()
        };

        let api_keys = if include_secrets {
            crate::keys::KeysRepo::new(self.pool.clone())
                .list_keys_on(&mut **conn)
                .await?
        } else {
            Vec::new()
        };

        snapshot_guard.finish().await?;

        Ok(json!({
            "version": 1,
            "app": "Tesie",
            "exported_at": now_ms(),
            "include_secrets": include_secrets,
            "settings": settings,
            "admin_password": admin_password,
            "token_saver_config": token_saver_config,
            "provider_configs": provider_configs,
            "custom_providers": custom_providers,
            "combos": combos,
            "proxies": proxies,
            "connections": connections,
            "api_keys": api_keys
        }))
    }

    pub async fn import_backup(&self, payload: &Value, replace: bool) -> Result<BackupImportSummary> {
        let doc: BackupDocument = serde_json::from_value(payload.clone()).map_err(|e| {
            TesRouteError::BadRequest(format!("invalid Tesie backup JSON format: {e}"))
        })?;
        if doc.version == 0 || doc.version > 5 {
            return Err(TesRouteError::BadRequest(format!(
                "unsupported backup version {}",
                doc.version
            )));
        }

        let mut summary = BackupImportSummary::default();
        let now = now_ms();

        // Hash the optional dashboard password before entering the transaction so the
        // CPU-bound Argon2 work never holds the SQLite write lock.
        let admin_password: Option<Option<String>> = match doc.admin_password.as_deref() {
            Some(pw) => {
                let clean = pw.trim();
                if clean.is_empty() {
                    Some(None)
                } else {
                    Some(Some(crate::settings::hash_admin_password(clean)?))
                }
            }
            None => None,
        };

        let mut tx = self
            .pool
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(map_sqlx_err)?;

        if replace {
            for sql in [
                "DELETE FROM custom_providers",
                "DELETE FROM combos",
                "DELETE FROM provider_connections",
                "DELETE FROM api_keys",
                "DELETE FROM proxy_nodes WHERE is_direct = 0",
            ] {
                sqlx::query(sql)
                    .execute(&mut *tx)
                    .await
                    .map_err(map_sqlx_err)?;
            }
        }

        if let Some(s) = doc.settings {
            let updates = build_settings_updates(&UpdateSettingsInput {
                strict_proxy_mode: Some(s.strict_proxy_mode),
                default_free_ip_window_ms: Some(s.default_free_ip_window_ms),
                default_free_ip_max_requests: Some(s.default_free_ip_max_requests),
                default_free_ip_max_tokens: Some(s.default_free_ip_max_tokens),
                session_ttl_ms: Some(s.session_ttl_ms),
                proxy_test_interval_sec: Some(s.proxy_test_interval_sec),
                proxy_test_url: Some(s.proxy_test_url),
                exhaustive_failover: Some(s.exhaustive_failover),
                response_cache_enabled: Some(s.response_cache_enabled),
                response_cache_ttl_sec: Some(s.response_cache_ttl_sec),
                response_cache_max_entries: Some(s.response_cache_max_entries),
                log_retention_days: Some(s.log_retention_days),
                log_max_entries: Some(s.log_max_entries),
                model_aliases: None,
                strip_free_suffix: None,
                log_file_path: None,
                warp_enabled: Some(s.warp_enabled),
                warp_pool_size: Some(s.warp_pool_size),
                warp_socks_udp_relay: Some(s.warp_socks_udp_relay),
            })?;
            for (key, value) in &updates {
                upsert_settings_row(&mut tx, key, value, now).await?;
            }
            summary.settings_updated = true;
        }
        if let Some(password_hash) = admin_password {
            match password_hash {
                Some(hash) => {
                    upsert_settings_row(&mut tx, "admin_password", &hash, now).await?;
                }
                None => {
                    sqlx::query("DELETE FROM settings WHERE key = 'admin_password'")
                        .execute(&mut *tx)
                        .await
                        .map_err(map_sqlx_err)?;
                }
            }
        }
        if let Some(ts) = doc.token_saver_config {
            let json_str = serde_json::to_string(&ts).unwrap_or_else(|_| "{}".to_string());
            upsert_settings_row(&mut tx, "token_saver_config", &json_str, now).await?;
            summary.token_saver_updated = true;
        }

        // Import proxies before provider_configs/connections so foreign references match cleanly
        for px in doc.proxies {
            if px.is_direct || px.name.eq_ignore_ascii_case("DIRECT") {
                continue;
            }
            sqlx::query(
                "INSERT INTO proxy_nodes (
                    id, name, proxy_type, proxy_url, raw_outbound_json, is_direct, enabled, alive,
                    egress_ip, last_delay_ms, last_probed_at, consecutive_failures, created_at, updated_at
                 ) VALUES (?, ?, ?, ?, ?, 0, ?, ?, ?, ?, ?, ?, ?, ?)
                 ON CONFLICT(name) DO UPDATE SET
                    proxy_type = excluded.proxy_type,
                    proxy_url = excluded.proxy_url,
                    raw_outbound_json = excluded.raw_outbound_json,
                    enabled = excluded.enabled,
                    updated_at = excluded.updated_at",
            )
            .bind(&px.id)
            .bind(&px.name)
            .bind(&px.proxy_type)
            .bind(&px.proxy_url)
            .bind(&px.raw_outbound_json)
            .bind(if px.enabled { 1_i64 } else { 0_i64 })
            .bind(if px.alive { 1_i64 } else { 0_i64 })
            .bind(&px.egress_ip)
            .bind(px.last_delay_ms)
            .bind(px.last_probed_at)
            .bind(px.consecutive_failures)
            .bind(if px.created_at > 0 { px.created_at } else { now })
            .bind(now)
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_err)?;
            summary.proxies += 1;
        }

        for cp in doc.custom_providers {
            let keys_json =
                serde_json::to_string(&cp.api_keys).unwrap_or_else(|_| "[]".to_string());
            let models_json = serde_json::to_string(&cp.models).unwrap_or_else(|_| "[]".to_string());
            let headers_json =
                serde_json::to_string(&cp.custom_headers).unwrap_or_else(|_| "{}".to_string());
            sqlx::query(
                "INSERT INTO custom_providers (
                    id, name, prefix, protocol, api_type, base_url,
                    api_keys_json, models_json, custom_headers_json,
                    favicon_url, color, enabled, created_at, updated_at
                 ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
                 ON CONFLICT(id) DO UPDATE SET
                    name = excluded.name,
                    prefix = excluded.prefix,
                    protocol = excluded.protocol,
                    api_type = excluded.api_type,
                    base_url = excluded.base_url,
                    api_keys_json = excluded.api_keys_json,
                    models_json = excluded.models_json,
                    custom_headers_json = excluded.custom_headers_json,
                    favicon_url = excluded.favicon_url,
                    color = excluded.color,
                    enabled = excluded.enabled,
                    updated_at = excluded.updated_at",
            )
            .bind(&cp.id)
            .bind(&cp.name)
            .bind(&cp.prefix)
            .bind(&cp.protocol)
            .bind(&cp.api_type)
            .bind(&cp.base_url)
            .bind(&keys_json)
            .bind(&models_json)
            .bind(&headers_json)
            .bind(&cp.favicon_url)
            .bind(&cp.color)
            .bind(if cp.enabled { 1_i64 } else { 0_i64 })
            .bind(cp.created_at)
            .bind(cp.updated_at)
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_err)?;
            summary.custom_providers += 1;
        }

        for pc in doc.provider_configs {
            let provider_id = pc.provider_id.clone();
            let mut seen = HashSet::new();
            let selected_ids: Vec<String> = pc
                .selected_proxy_ids
                .iter()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty() && seen.insert(s.clone()))
                .collect();
            let requested_mode = normalize_proxy_mode(&pc.proxy_mode);
            let next_mode = if requested_mode == "selected" && selected_ids.is_empty() {
                "direct".to_string()
            } else {
                requested_mode
            };
            let selected_json =
                serde_json::to_string(&selected_ids).unwrap_or_else(|_| "[]".to_string());
            let next_window = if pc.window_duration_ms > 0 {
                pc.window_duration_ms
            } else {
                3_600_000
            };
            let next_max_req = pc.max_requests_per_window.filter(|&v| v > 0);
            let next_max_tok = pc.max_tokens_per_window.filter(|&v| v > 0);
            let next_ttl = if pc.session_ttl_ms > 0 {
                pc.session_ttl_ms
            } else {
                14_400_000
            };
            let next_thinking = normalize_thinking_level(&pc.thinking_level);
            let next_probe_interval = pc
                .probe_interval_sec
                .clamp(MIN_PROBE_INTERVAL_SEC, MAX_PROBE_INTERVAL_SEC);
            let default_strategy = default_routing_strategy_for(&provider_id);
            let next_strategy =
                normalize_routing_strategy(&pc.routing_strategy, default_strategy);
            let next_sticky = normalize_routing_sticky_requests(pc.routing_sticky_requests);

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
            .bind(&provider_id)
            .bind(if pc.enabled { 1_i64 } else { 0_i64 })
            .bind(&next_mode)
            .bind(&selected_json)
            .bind(next_window)
            .bind(next_max_req)
            .bind(next_max_tok)
            .bind(next_ttl)
            .bind(&next_thinking)
            .bind(pc.max_attempts.map(|v| v as i64))
            .bind(if pc.probe_enabled { 1_i64 } else { 0_i64 })
            .bind(next_probe_interval)
            .bind(&next_strategy)
            .bind(next_sticky as i64)
            .bind(pc.warp_pool_slice.map(|v| v.clamp(1, tesie_core::MAX_WARP_POOL_SIZE) as i64))
            .bind(now)
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_err)?;

            if provider_id == "opencode" {
                let strict_str = if matches!(next_mode.as_str(), "pool_strict" | "all" | "selected" | "warp_only" | "pool_excluding_warp") {
                    "true"
                } else {
                    "false"
                };
                for (key, value) in [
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
                    upsert_settings_row(&mut tx, key, &value, now).await?;
                }
            }
            summary.provider_configs += 1;
        }

        for combo in doc.combos {
            let models_json =
                serde_json::to_string(&combo.models).unwrap_or_else(|_| "[]".to_string());
            sqlx::query(
                "INSERT INTO combos (id, name, strategy, models_json, enabled, created_at, updated_at)
                 VALUES (?, ?, ?, ?, ?, ?, ?)
                 ON CONFLICT(name) DO UPDATE SET
                    strategy = excluded.strategy,
                    models_json = excluded.models_json,
                    enabled = excluded.enabled,
                    updated_at = excluded.updated_at",
            )
            .bind(&combo.id)
            .bind(&combo.name)
            .bind(&combo.strategy)
            .bind(&models_json)
            .bind(if combo.enabled { 1_i64 } else { 0_i64 })
            .bind(if combo.created_at > 0 { combo.created_at } else { now })
            .bind(now)
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_err)?;
            summary.combos += 1;
        }

        // One query resolves every proxy FK instead of one SELECT per connection.
        let valid_proxy_ids: HashSet<String> = sqlx::query_scalar::<_, String>(
            "SELECT id FROM proxy_nodes",
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx_err)?
        .into_iter()
        .collect();

        for conn in doc.connections {
            // Check whether referenced proxy_node_id exists before binding FK
            let valid_proxy_node_id = conn
                .proxy_node_id
                .filter(|pid| valid_proxy_ids.contains(pid));
            sqlx::query(
                "INSERT INTO provider_connections (
                    id, provider_id, name, email, api_key, auth_data_json, quota_json,
                    proxy_node_id, sticky_proxy_id, enabled, cooldown_until, backoff_level,
                    last_error, created_at, updated_at
                 ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
                 ON CONFLICT(id) DO UPDATE SET
                    name = excluded.name,
                    email = excluded.email,
                    api_key = COALESCE(excluded.api_key, provider_connections.api_key),
                    auth_data_json = COALESCE(excluded.auth_data_json, provider_connections.auth_data_json),
                    quota_json = COALESCE(excluded.quota_json, provider_connections.quota_json),
                    proxy_node_id = excluded.proxy_node_id,
                    sticky_proxy_id = excluded.sticky_proxy_id,
                    enabled = excluded.enabled,
                    updated_at = excluded.updated_at",
            )
            .bind(&conn.id)
            .bind(&conn.provider_id)
            .bind(&conn.name)
            .bind(&conn.email)
            .bind(&conn.api_key)
            .bind(&conn.auth_data_json)
            .bind(&conn.quota_json)
            .bind(valid_proxy_node_id)
            .bind(&conn.sticky_proxy_id)
            .bind(if conn.enabled { 1_i64 } else { 0_i64 })
            .bind(conn.cooldown_until)
            .bind(conn.backoff_level)
            .bind(&conn.last_error)
            .bind(if conn.created_at > 0 { conn.created_at } else { now })
            .bind(now)
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_err)?;
            summary.connections += 1;
        }

        // Load hash -> id once instead of one SELECT per imported key.
        let mut key_id_by_hash: HashMap<String, String> = sqlx::query(
            "SELECT id, key_hash FROM api_keys",
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx_err)?
        .into_iter()
        .map(|row| {
            let id: String = row.try_get("id").map_err(map_sqlx_err)?;
            let hash: String = row.try_get("key_hash").map_err(map_sqlx_err)?;
            Ok((hash, id))
        })
        .collect::<Result<_>>()?;

        for key in doc.api_keys {
            if key.key_hash.trim().is_empty() {
                continue;
            }
            if let Some(existing_id) = key_id_by_hash.get(&key.key_hash) {
                sqlx::query(
                    "UPDATE api_keys
                     SET name = ?, quota_tokens_limit = ?, quota_requests_limit = ?, enabled = ?
                     WHERE id = ?",
                )
                .bind(&key.name)
                .bind(key.quota_tokens_limit)
                .bind(key.quota_requests_limit)
                .bind(if key.enabled { 1_i64 } else { 0_i64 })
                .bind(existing_id)
                .execute(&mut *tx)
                .await
                .map_err(map_sqlx_err)?;
            } else {
                sqlx::query(
                    "INSERT INTO api_keys (
                        id, name, key_hash, key_prefix, raw_key,
                        quota_tokens_limit, quota_tokens_used,
                        quota_requests_limit, quota_requests_used,
                        enabled, created_at, last_used_at
                     ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                )
                .bind(&key.id)
                .bind(&key.name)
                .bind(&key.key_hash)
                .bind(&key.key_prefix)
                .bind(&key.raw_key)
                .bind(key.quota_tokens_limit)
                .bind(key.quota_tokens_used)
                .bind(key.quota_requests_limit)
                .bind(key.quota_requests_used)
                .bind(if key.enabled { 1_i64 } else { 0_i64 })
                .bind(if key.created_at > 0 { key.created_at } else { now })
                .bind(key.last_used_at)
                .execute(&mut *tx)
                .await
                .map_err(map_sqlx_err)?;
                key_id_by_hash.insert(key.key_hash.clone(), key.id.clone());
            }
            summary.api_keys += 1;
        }

        tx.commit().await.map_err(map_sqlx_err)?;
        self.cache.invalidate_all();

        Ok(summary)
    }
}
