use std::sync::Arc;

use sqlx::{Row, SqlitePool};
use tesie_core::{MultimodalBridgeConfig, Result};

use crate::{map_sqlx_err, StoreRuntimeCache};

const BRIDGE_CONFIG_KEY: &str = "multimodal_bridge_config";

#[derive(Clone, Debug)]
pub struct BridgeRepo {
    pool: SqlitePool,
    cache: Arc<StoreRuntimeCache>,
}

impl BridgeRepo {
    pub fn new(pool: SqlitePool) -> Self {
        Self::with_cache(pool, Arc::new(StoreRuntimeCache::default()))
    }

    pub fn with_cache(pool: SqlitePool, cache: Arc<StoreRuntimeCache>) -> Self {
        Self { pool, cache }
    }

    pub async fn get_config(&self) -> Result<MultimodalBridgeConfig> {
        if let Ok(guard) = self.cache.bridge_config.read()
            && let Some(cached) = guard.as_ref()
        {
            return Ok(cached.clone());
        }

        let row = sqlx::query("SELECT value FROM settings WHERE key = ?")
            .bind(BRIDGE_CONFIG_KEY)
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx_err)?;

        let cfg = row
            .and_then(|r| r.try_get::<String, _>("value").ok())
            .and_then(|raw| serde_json::from_str::<MultimodalBridgeConfig>(&raw).ok())
            .unwrap_or_default();

        if let Ok(mut guard) = self.cache.bridge_config.write() {
            *guard = Some(cfg.clone());
        }
        Ok(cfg)
    }

    pub async fn save_config(&self, cfg: &MultimodalBridgeConfig) -> Result<()> {
        let now = crate::now_ms();
        let raw = serde_json::to_string(cfg)
            .map_err(|e| tesie_core::TesRouteError::Store(e.to_string()))?;
        sqlx::query(
            "INSERT INTO settings (key, value, updated_at) VALUES (?, ?, ?)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
        )
        .bind(BRIDGE_CONFIG_KEY)
        .bind(raw)
        .bind(now)
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_err)?;
        if let Ok(mut guard) = self.cache.bridge_config.write() {
            *guard = Some(cfg.clone());
        }
        Ok(())
    }
}
