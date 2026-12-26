use std::collections::HashMap;
use std::sync::Arc;

use argon2::password_hash::{PasswordHash, SaltString, rand_core::OsRng};
use argon2::{Argon2, PasswordHasher, PasswordVerifier};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::{Row, SqlitePool};
use tesie_core::{DEFAULT_PROXY_TEST_URL, GatewaySettings, Result, TesRouteError};
use url::Url;

use crate::{StoreRuntimeCache, map_sqlx_err, now_ms};

#[derive(Clone, Debug)]
pub struct SettingsRepo {
    pool: SqlitePool,
    cache: Arc<StoreRuntimeCache>,
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
pub struct UpdateSettingsInput {
    pub strict_proxy_mode: Option<bool>,
    pub default_free_ip_window_ms: Option<i64>,
    #[serde(default, deserialize_with = "crate::deserialize_double_option")]
    pub default_free_ip_max_requests: Option<Option<i64>>,
    #[serde(default, deserialize_with = "crate::deserialize_double_option")]
    pub default_free_ip_max_tokens: Option<Option<i64>>,
    pub session_ttl_ms: Option<i64>,
    pub proxy_test_interval_sec: Option<u64>,
    pub proxy_test_url: Option<String>,
    pub exhaustive_failover: Option<bool>,
    pub response_cache_enabled: Option<bool>,
    pub response_cache_ttl_sec: Option<i64>,
    pub response_cache_max_entries: Option<i64>,
    #[serde(default, deserialize_with = "crate::deserialize_double_option")]
    pub log_retention_days: Option<Option<i64>>,
    #[serde(default, deserialize_with = "crate::deserialize_double_option")]
    pub log_max_entries: Option<Option<i64>>,
    pub model_aliases: Option<String>,
    pub strip_free_suffix: Option<bool>,
    pub log_file_path: Option<String>,
    pub warp_enabled: Option<bool>,
    pub warp_pool_size: Option<i64>,
    pub warp_socks_udp_relay: Option<String>,
}

impl SettingsRepo {
    pub fn new(pool: SqlitePool) -> Self {
        Self::with_cache(pool, Arc::new(StoreRuntimeCache::default()))
    }

    pub fn with_cache(pool: SqlitePool, cache: Arc<StoreRuntimeCache>) -> Self {
        Self { pool, cache }
    }

    /// Returns one raw `settings` row value, or `None` when the key has never been set.
    pub async fn get_raw(&self, key: &str) -> Result<Option<String>> {
        let row = sqlx::query("SELECT value FROM settings WHERE key = ?")
            .bind(key)
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx_err)?;
        Ok(row.and_then(|r| r.try_get::<String, _>("value").ok()))
    }

    pub async fn get_settings(&self) -> Result<GatewaySettings> {
        if let Ok(guard) = self.cache.settings.read()
            && let Some(ref cached) = *guard
        {
            return Ok(cached.clone());
        }

        let rows = sqlx::query("SELECT key, value FROM settings")
            .fetch_all(&self.pool)
            .await
            .map_err(map_sqlx_err)?;

        let mut map = HashMap::new();
        for row in rows {
            let key: String = row.try_get("key").map_err(map_sqlx_err)?;
            let value: String = row.try_get("value").map_err(map_sqlx_err)?;
            map.insert(key, value);
        }

        let mut out = GatewaySettings::default();
        if let Some(v) = map.get("strict_proxy_mode") {
            out.strict_proxy_mode = matches!(v.trim().to_ascii_lowercase().as_str(), "true" | "1");
        }
        if let Some(v) = map.get("default_free_ip_window_ms")
            && let Ok(n) = v.trim().parse::<i64>()
            && n > 0
        {
            out.default_free_ip_window_ms = n;
        }
        if let Some(v) = map.get("default_free_ip_max_requests") {
            let trimmed = v.trim();
            if trimmed.is_empty() {
                out.default_free_ip_max_requests = None;
            } else if let Ok(n) = trimmed.parse::<i64>() {
                out.default_free_ip_max_requests = Some(n);
            }
        }
        if let Some(v) = map.get("default_free_ip_max_tokens") {
            let trimmed = v.trim();
            if trimmed.is_empty() {
                out.default_free_ip_max_tokens = None;
            } else if let Ok(n) = trimmed.parse::<i64>() {
                out.default_free_ip_max_tokens = Some(n);
            }
        }
        if let Some(v) = map.get("session_ttl_ms")
            && let Ok(n) = v.trim().parse::<i64>()
            && n > 0
        {
            out.session_ttl_ms = n;
        }
        if let Some(v) = map.get("proxy_test_interval_sec")
            && let Ok(n) = v.trim().parse::<u64>()
        {
            out.proxy_test_interval_sec = n.clamp(5, 3600);
        }
        if let Some(v) = map.get("proxy_test_url") {
            let trimmed = v.trim();
            if !trimmed.is_empty()
                && Url::parse(trimmed).ok().is_some_and(|u| {
                    matches!(u.scheme(), "http" | "https") && u.host_str().is_some()
                })
            {
                out.proxy_test_url = trimmed.to_string();
            }
        }
        if let Some(v) = map.get("exhaustive_failover") {
            out.exhaustive_failover =
                matches!(v.trim().to_ascii_lowercase().as_str(), "true" | "1");
        }
        if let Some(v) = map.get("response_cache_enabled") {
            out.response_cache_enabled =
                matches!(v.trim().to_ascii_lowercase().as_str(), "true" | "1");
        }
        if let Some(v) = map.get("response_cache_ttl_sec")
            && let Ok(n) = v.trim().parse::<i64>()
            && n > 0
        {
            out.response_cache_ttl_sec = n.clamp(60, 2_592_000); // 1 min to 30 days
        }
        if let Some(v) = map.get("response_cache_max_entries")
            && let Ok(n) = v.trim().parse::<i64>()
            && n > 0
        {
            out.response_cache_max_entries = n.clamp(100, 100_000);
        }
        if let Some(v) = map.get("log_retention_days") {
            let trimmed = v.trim();
            if trimmed.is_empty() || trimmed == "0" {
                out.log_retention_days = None;
            } else if let Ok(n) = trimmed.parse::<i64>() {
                out.log_retention_days = Some(n.clamp(1, 365));
            }
        }
        if let Some(v) = map.get("log_max_entries") {
            let trimmed = v.trim();
            if trimmed.is_empty() || trimmed == "0" {
                out.log_max_entries = None;
            } else if let Ok(n) = trimmed.parse::<i64>() {
                out.log_max_entries = Some(n.clamp(1_000, 1_000_000));
            }
        }
        if let Some(v) = map.get("model_aliases") {
            let trimmed = v.trim();
            if !trimmed.is_empty() {
                if let Ok(parsed) = serde_json::from_str::<HashMap<String, String>>(trimmed) {
                    out.model_aliases = parsed;
                }
            }
        }
        if let Some(v) = map.get("strip_free_suffix") {
            out.strip_free_suffix = matches!(v.trim().to_ascii_lowercase().as_str(), "true" | "1");
        }
        if let Some(v) = map.get("log_file_path") {
            out.log_file_path = v.trim().to_string();
        }
        if let Some(v) = map.get("warp_enabled") {
            out.warp_enabled = matches!(v.trim().to_ascii_lowercase().as_str(), "true" | "1");
        }
        if let Some(v) = map.get("warp_pool_size")
            && let Ok(n) = v.trim().parse::<i64>()
        {
            out.warp_pool_size = n.clamp(tesie_core::MIN_WARP_POOL_SIZE, tesie_core::MAX_WARP_POOL_SIZE as i64);
        }
        if let Some(v) = map.get("warp_socks_udp_relay") {
            out.warp_socks_udp_relay = v.trim().to_string();
        }

        if let Ok(mut guard) = self.cache.settings.write() {
            *guard = Some(out.clone());
        }

        Ok(out)
    }

    /// Reads settings from an externally supplied connection (e.g. inside a
    /// backup-export read snapshot), bypassing the runtime cache so the
    /// snapshot reflects the database as of that transaction.
    pub async fn get_settings_on(
        &self,
        conn: &mut sqlx::SqliteConnection,
    ) -> Result<GatewaySettings> {
        let rows = sqlx::query("SELECT key, value FROM settings")
            .fetch_all(&mut *conn)
            .await
            .map_err(map_sqlx_err)?;

        let mut map = HashMap::new();
        for row in rows {
            let key: String = row.try_get("key").map_err(map_sqlx_err)?;
            let value: String = row.try_get("value").map_err(map_sqlx_err)?;
            map.insert(key, value);
        }

        let mut out = GatewaySettings::default();
        if let Some(v) = map.get("strict_proxy_mode") {
            out.strict_proxy_mode = matches!(v.trim().to_ascii_lowercase().as_str(), "true" | "1");
        }
        if let Some(v) = map.get("default_free_ip_window_ms")
            && let Ok(n) = v.trim().parse::<i64>()
            && n > 0
        {
            out.default_free_ip_window_ms = n;
        }
        if let Some(v) = map.get("default_free_ip_max_requests") {
            let trimmed = v.trim();
            if trimmed.is_empty() {
                out.default_free_ip_max_requests = None;
            } else if let Ok(n) = trimmed.parse::<i64>() {
                out.default_free_ip_max_requests = Some(n);
            }
        }
        if let Some(v) = map.get("default_free_ip_max_tokens") {
            let trimmed = v.trim();
            if trimmed.is_empty() {
                out.default_free_ip_max_tokens = None;
            } else if let Ok(n) = trimmed.parse::<i64>() {
                out.default_free_ip_max_tokens = Some(n);
            }
        }
        if let Some(v) = map.get("session_ttl_ms")
            && let Ok(n) = v.trim().parse::<i64>()
            && n > 0
        {
            out.session_ttl_ms = n;
        }
        if let Some(v) = map.get("proxy_test_interval_sec")
            && let Ok(n) = v.trim().parse::<u64>()
        {
            out.proxy_test_interval_sec = n.clamp(5, 3600);
        }
        if let Some(v) = map.get("proxy_test_url") {
            let trimmed = v.trim();
            if !trimmed.is_empty()
                && Url::parse(trimmed).ok().is_some_and(|u| {
                    matches!(u.scheme(), "http" | "https") && u.host_str().is_some()
                })
            {
                out.proxy_test_url = trimmed.to_string();
            }
        }
        if let Some(v) = map.get("exhaustive_failover") {
            out.exhaustive_failover =
                matches!(v.trim().to_ascii_lowercase().as_str(), "true" | "1");
        }
        if let Some(v) = map.get("response_cache_enabled") {
            out.response_cache_enabled =
                matches!(v.trim().to_ascii_lowercase().as_str(), "true" | "1");
        }
        if let Some(v) = map.get("response_cache_ttl_sec")
            && let Ok(n) = v.trim().parse::<i64>()
            && n > 0
        {
            out.response_cache_ttl_sec = n.clamp(60, 2_592_000); // 1 min to 30 days
        }
        if let Some(v) = map.get("response_cache_max_entries")
            && let Ok(n) = v.trim().parse::<i64>()
            && n > 0
        {
            out.response_cache_max_entries = n.clamp(100, 100_000);
        }
        if let Some(v) = map.get("log_retention_days") {
            let trimmed = v.trim();
            if trimmed.is_empty() || trimmed == "0" {
                out.log_retention_days = None;
            } else if let Ok(n) = trimmed.parse::<i64>() {
                out.log_retention_days = Some(n.clamp(1, 365));
            }
        }
        if let Some(v) = map.get("log_max_entries") {
            let trimmed = v.trim();
            if trimmed.is_empty() || trimmed == "0" {
                out.log_max_entries = None;
            } else if let Ok(n) = trimmed.parse::<i64>() {
                out.log_max_entries = Some(n.clamp(1_000, 1_000_000));
            }
        }
        if let Some(v) = map.get("model_aliases") {
            let trimmed = v.trim();
            if !trimmed.is_empty() {
                if let Ok(parsed) = serde_json::from_str::<HashMap<String, String>>(trimmed) {
                    out.model_aliases = parsed;
                }
            }
        }
        if let Some(v) = map.get("strip_free_suffix") {
            out.strip_free_suffix = matches!(v.trim().to_ascii_lowercase().as_str(), "true" | "1");
        }
        if let Some(v) = map.get("log_file_path") {
            out.log_file_path = v.trim().to_string();
        }
        if let Some(v) = map.get("warp_enabled") {
            out.warp_enabled = matches!(v.trim().to_ascii_lowercase().as_str(), "true" | "1");
        }
        if let Some(v) = map.get("warp_pool_size")
            && let Ok(n) = v.trim().parse::<i64>()
        {
            out.warp_pool_size = n.clamp(tesie_core::MIN_WARP_POOL_SIZE, tesie_core::MAX_WARP_POOL_SIZE as i64);
        }
        if let Some(v) = map.get("warp_socks_udp_relay") {
            out.warp_socks_udp_relay = v.trim().to_string();
        }

        Ok(out)
    }


    pub async fn update_settings(&self, input: UpdateSettingsInput) -> Result<GatewaySettings> {
        let now = now_ms();
        let updates = build_settings_updates(&input)?;

        if !updates.is_empty() {
            let mut tx = self
                .pool
                .begin_with("BEGIN IMMEDIATE")
                .await
                .map_err(map_sqlx_err)?;
            for (key, value) in &updates {
                sqlx::query(
                    "INSERT INTO settings (key, value, updated_at) VALUES (?, ?, ?)
                     ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
                )
                .bind(*key)
                .bind(value)
                .bind(now)
                .execute(&mut *tx)
                .await
                .map_err(map_sqlx_err)?;
            }
            tx.commit().await.map_err(map_sqlx_err)?;
        }

        if let Ok(mut guard) = self.cache.settings.write() {
            *guard = None;
        }
        let updated = self.get_settings().await?;
        // Mirror settings updates onto `opencode` provider_configs row when proxy/quota settings changed
        if input.strict_proxy_mode.is_some()
            || input.default_free_ip_window_ms.is_some()
            || input.default_free_ip_max_requests.is_some()
            || input.default_free_ip_max_tokens.is_some()
            || input.session_ttl_ms.is_some()
        {
            let oc_mode = if updated.strict_proxy_mode {
                "pool_strict"
            } else {
                "pool_with_direct"
            };
            sqlx::query(
                "INSERT INTO provider_configs (
                    provider_id, enabled, proxy_mode, window_duration_ms,
                    max_requests_per_window, max_tokens_per_window, session_ttl_ms, updated_at
                 ) VALUES ('opencode', 1, ?, ?, ?, ?, ?, ?)
                 ON CONFLICT(provider_id) DO UPDATE SET
                    proxy_mode = ifnull(?, provider_configs.proxy_mode),
                    window_duration_ms = excluded.window_duration_ms,
                    max_requests_per_window = excluded.max_requests_per_window,
                    max_tokens_per_window = excluded.max_tokens_per_window,
                    session_ttl_ms = excluded.session_ttl_ms,
                    updated_at = excluded.updated_at",
            )
            .bind(oc_mode)
            .bind(updated.default_free_ip_window_ms)
            .bind(updated.default_free_ip_max_requests)
            .bind(updated.default_free_ip_max_tokens)
            .bind(updated.session_ttl_ms)
            .bind(now)
            .bind(input.strict_proxy_mode.map(|_| oc_mode))
            .execute(&self.pool)
            .await
            .map_err(map_sqlx_err)?;
            if let Ok(mut guard) = self.cache.provider_configs.write() {
                guard.remove("opencode");
            }
        }

        Ok(updated)
    }

    /// Returns the stored credential row verbatim. Callers that need to compare against a
    /// user-supplied secret must go through [`verify_admin_password`] instead — the value may
    /// be an Argon2id PHC string, and legacy installs may still hold a plaintext password.
    pub async fn get_admin_password(&self) -> Result<Option<String>> {
        let row = sqlx::query("SELECT value FROM settings WHERE key = 'admin_password'")
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx_err)?;
        Ok(row
            .and_then(|r| r.try_get::<String, _>("value").ok())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()))
    }

    pub async fn has_admin_password(&self) -> Result<bool> {
        if let Ok(guard) = self.cache.has_admin_password.read()
            && let Some(cached) = *guard
        {
            return Ok(cached);
        }
        let has = self.get_admin_password().await?.is_some();
        if let Ok(mut guard) = self.cache.has_admin_password.write() {
            *guard = Some(has);
        }
        Ok(has)
    }

    pub async fn set_admin_password(&self, password: Option<&str>) -> Result<()> {
        let now = now_ms();
        let clean = password.map(str::trim).filter(|s| !s.is_empty());
        match clean {
            Some(pw) => {
                self.set_raw("admin_password", &hash_admin_password(pw)?, now)
                    .await?;
            }
            None => {
                sqlx::query("DELETE FROM settings WHERE key = 'admin_password'")
                    .execute(&self.pool)
                    .await
                    .map_err(map_sqlx_err)?;
            }
        }
        if let Ok(mut guard) = self.cache.has_admin_password.write() {
            *guard = Some(clean.is_some());
        }
        if let Ok(mut guard) = self.cache.verified_admin_hash.write() {
            *guard = None;
        }
        Ok(())
    }

    /// Constant-time check of a candidate against the stored credential.
    ///
    /// Uses an in-memory `(stored_phc, sha256(verified_candidate))` fast path once verified,
    /// and offloads full Argon2id verification onto `spawn_blocking` so worker threads never stall.
    pub async fn verify_admin_password(&self, candidate: &str) -> Result<bool> {
        let Some(stored) = self.get_admin_password().await? else {
            return Ok(false);
        };

        if !stored.starts_with("$argon2") {
            if !ct_eq(stored.as_bytes(), candidate.as_bytes()) {
                return Ok(false);
            }
            let _ = self
                .set_raw("admin_password", &hash_admin_password(candidate)?, now_ms())
                .await;
            if let Ok(mut guard) = self.cache.verified_admin_hash.write() {
                *guard = None;
            }
            return Ok(true);
        }

        let cand_sha: [u8; 32] = Sha256::digest(candidate.as_bytes()).into();
        if let Ok(guard) = self.cache.verified_admin_hash.read()
            && let Some((ref cached_phc, ref cached_sha)) = *guard
            && cached_phc == &stored
            && ct_eq(cached_sha, &cand_sha)
        {
            return Ok(true);
        }

        let stored_clone = stored.clone();
        let candidate_owned = candidate.to_string();
        let ok = tokio::task::spawn_blocking(move || verify_phc(&stored_clone, &candidate_owned))
            .await
            .unwrap_or(false);
        if ok {
            if let Ok(mut guard) = self.cache.verified_admin_hash.write() {
                *guard = Some((stored, cand_sha));
            }
            if let Ok(mut guard) = self.cache.has_admin_password.write() {
                *guard = Some(true);
            }
        }
        Ok(ok)
    }

    /// Upserts one raw `settings` row. Callers persisting opaque auxiliary
    /// state (e.g. WARP egress-block cooling deadlines) use this instead of
    /// widening `UpdateSettingsInput` for every internal key.
    pub async fn set_raw_entry(&self, key: &str, value: &str) -> Result<()> {
        self.set_raw(key, value, now_ms()).await
    }

    async fn set_raw(&self, key: &str, value: &str, now: i64) -> Result<()> {
        sqlx::query(
            "INSERT INTO settings (key, value, updated_at) VALUES (?, ?, ?)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
        )
        .bind(key)
        .bind(value)
        .bind(now)
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_err)?;
        Ok(())
    }
}

/// Validates and normalizes a settings patch into the `(key, value)` rows it writes.
pub(crate) fn build_settings_updates(
    input: &UpdateSettingsInput,
) -> Result<Vec<(&'static str, String)>> {
    let mut updates: Vec<(&'static str, String)> = Vec::new();
    if let Some(strict) = input.strict_proxy_mode {
        updates.push((
            "strict_proxy_mode",
            if strict { "true" } else { "false" }.to_string(),
        ));
    }
    if let Some(win) = input.default_free_ip_window_ms
        && win > 0
    {
        updates.push(("default_free_ip_window_ms", win.to_string()));
    }
    if let Some(max_req) = input.default_free_ip_max_requests {
        let val = max_req
            .filter(|&v| v > 0)
            .map(|v| v.to_string())
            .unwrap_or_default();
        updates.push(("default_free_ip_max_requests", val));
    }
    if let Some(max_tok) = input.default_free_ip_max_tokens {
        let val = max_tok
            .filter(|&v| v > 0)
            .map(|v| v.to_string())
            .unwrap_or_default();
        updates.push(("default_free_ip_max_tokens", val));
    }
    if let Some(ttl) = input.session_ttl_ms
        && ttl > 0
    {
        updates.push(("session_ttl_ms", ttl.to_string()));
    }
    if let Some(interval_sec) = input.proxy_test_interval_sec {
        let clamped = interval_sec.clamp(5, 3600);
        updates.push(("proxy_test_interval_sec", clamped.to_string()));
    }
    if let Some(ref raw_url) = input.proxy_test_url {
        let trimmed = raw_url.trim();
        let normalized = if trimmed.is_empty() {
            DEFAULT_PROXY_TEST_URL
        } else {
            let parsed = Url::parse(trimmed).map_err(|_| {
                TesRouteError::BadRequest(
                    "proxy_test_url must be a valid http:// or https:// URL".into(),
                )
            })?;
            if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
                return Err(TesRouteError::BadRequest(
                    "proxy_test_url must use http:// or https:// with a hostname".into(),
                ));
            }
            trimmed
        };
        updates.push(("proxy_test_url", normalized.to_string()));
    }
    if let Some(failover) = input.exhaustive_failover {
        updates.push((
            "exhaustive_failover",
            if failover { "true" } else { "false" }.to_string(),
        ));
    }
    if let Some(cache_enabled) = input.response_cache_enabled {
        updates.push((
            "response_cache_enabled",
            if cache_enabled { "true" } else { "false" }.to_string(),
        ));
    }
    if let Some(ttl_sec) = input.response_cache_ttl_sec
        && ttl_sec > 0
    {
        let clamped = ttl_sec.clamp(60, 2_592_000);
        updates.push(("response_cache_ttl_sec", clamped.to_string()));
    }
    if let Some(max_entries) = input.response_cache_max_entries
        && max_entries > 0
    {
        let clamped = max_entries.clamp(100, 100_000);
        updates.push(("response_cache_max_entries", clamped.to_string()));
    }
    if let Some(retention_days) = input.log_retention_days {
        let val = retention_days
            .filter(|&v| v > 0)
            .map(|v| v.clamp(1, 365).to_string())
            .unwrap_or_default();
        updates.push(("log_retention_days", val));
    }
    if let Some(max_logs) = input.log_max_entries {
        let val = max_logs
            .filter(|&v| v > 0)
            .map(|v| v.clamp(1_000, 1_000_000).to_string())
            .unwrap_or_default();
        updates.push(("log_max_entries", val));
    }
    if let Some(ref aliases) = input.model_aliases {
        updates.push(("model_aliases", aliases.clone()));
    }
    if let Some(strip_free) = input.strip_free_suffix {
        updates.push((
            "strip_free_suffix",
            if strip_free { "true" } else { "false" }.to_string(),
        ));
    }
    if let Some(ref log_file_path) = input.log_file_path {
        updates.push(("log_file_path", log_file_path.clone()));
    }
    if let Some(warp_enabled) = input.warp_enabled {
        updates.push((
            "warp_enabled",
            if warp_enabled { "true" } else { "false" }.to_string(),
        ));
    }
    if let Some(pool_size) = input.warp_pool_size
        && pool_size > 0
    {
        updates.push((
            "warp_pool_size",
            pool_size
                .clamp(tesie_core::MIN_WARP_POOL_SIZE, tesie_core::MAX_WARP_POOL_SIZE as i64)
                .to_string(),
        ));
    }
    if let Some(ref relay) = input.warp_socks_udp_relay {
        let trimmed = relay.trim();
        if !trimmed.is_empty() && !trimmed.contains(':') {
            return Err(TesRouteError::BadRequest(
                "warp_socks_udp_relay must be host:port".into(),
            ));
        }
        updates.push(("warp_socks_udp_relay", trimmed.to_string()));
    }
    Ok(updates)
}

/// Argon2id with the crate defaults (m=19456 KiB, t=2, p=1), a fresh random salt per call.
pub fn hash_admin_password(password: &str) -> Result<String> {
    let salt = SaltString::generate(&mut OsRng);
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|e| TesRouteError::BadRequest(format!("failed to hash admin password: {e}")))
}

fn verify_phc(phc: &str, candidate: &str) -> bool {
    let Ok(parsed) = PasswordHash::new(phc) else {
        return false;
    };
    Argon2::default()
        .verify_password(candidate.as_bytes(), &parsed)
        .is_ok()
}

/// Branch-free comparison so a legacy plaintext credential cannot be recovered by timing.
fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter()
        .zip(b.iter())
        .fold(0u8, |acc, (x, y)| acc | (x ^ y))
        == 0
}
