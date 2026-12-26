use sqlx::{Row, SqlitePool};
use tesie_core::{Result, TesRouteError};

use crate::{map_sqlx_err, now_ms};

#[derive(Clone, Debug)]
pub struct CustomModelsRepo {
    pool: SqlitePool,
}

impl CustomModelsRepo {
    pub fn new(pool: SqlitePool) -> Self {
        Self { pool }
    }

    pub async fn list_for_provider(&self, provider_id: &str) -> Result<Vec<String>> {
        let pid = normalize_provider(provider_id);
        let rows = sqlx::query(
            "SELECT model_id FROM custom_models
             WHERE provider_id = ?
             ORDER BY created_at ASC, model_id ASC",
        )
        .bind(&pid)
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx_err)?;
        rows.iter()
            .map(|r| r.try_get::<String, _>("model_id").map_err(map_sqlx_err))
            .collect()
    }

    /// All `(provider_id, model_id)` rows, ordered so a provider's models keep insertion order.
    pub async fn list_all(&self) -> Result<Vec<(String, String)>> {
        let rows = sqlx::query(
            "SELECT provider_id, model_id FROM custom_models
             ORDER BY provider_id ASC, created_at ASC, model_id ASC",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx_err)?;
        rows.iter()
            .map(|r| {
                Ok((
                    r.try_get::<String, _>("provider_id").map_err(map_sqlx_err)?,
                    r.try_get::<String, _>("model_id").map_err(map_sqlx_err)?,
                ))
            })
            .collect()
    }

    pub async fn add(&self, provider_id: &str, model_id: &str) -> Result<Vec<String>> {
        let pid = normalize_provider(provider_id);
        let mid = validate_model_id(model_id)?;
        if pid.is_empty() {
            return Err(TesRouteError::BadRequest("provider_id is required".into()));
        }
        sqlx::query(
            "INSERT INTO custom_models (provider_id, model_id, created_at)
             VALUES (?, ?, ?)
             ON CONFLICT(provider_id, model_id) DO NOTHING",
        )
        .bind(&pid)
        .bind(&mid)
        .bind(now_ms())
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_err)?;
        self.list_for_provider(&pid).await
    }

    pub async fn remove(&self, provider_id: &str, model_id: &str) -> Result<Vec<String>> {
        let pid = normalize_provider(provider_id);
        let mid = model_id.trim();
        sqlx::query("DELETE FROM custom_models WHERE provider_id = ? AND model_id = ?")
            .bind(&pid)
            .bind(mid)
            .execute(&self.pool)
            .await
            .map_err(map_sqlx_err)?;
        self.list_for_provider(&pid).await
    }

    pub async fn delete_for_provider(&self, provider_id: &str) -> Result<u64> {
        let pid = normalize_provider(provider_id);
        let res = sqlx::query("DELETE FROM custom_models WHERE provider_id = ?")
            .bind(&pid)
            .execute(&self.pool)
            .await
            .map_err(map_sqlx_err)?;
        Ok(res.rows_affected())
    }
}

fn normalize_provider(provider_id: &str) -> String {
    provider_id.trim().to_ascii_lowercase()
}

pub fn validate_model_id(model_id: &str) -> Result<String> {
    let trimmed = model_id.trim();
    if trimmed.is_empty() || trimmed.len() > 200 || trimmed.chars().any(char::is_whitespace) {
        return Err(TesRouteError::BadRequest(
            "Custom model ID must be a non-empty model slug without spaces".into(),
        ));
    }
    Ok(trimmed.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_model_ids() {
        assert_eq!(validate_model_id("  MyModel ").unwrap(), "MyModel");
        assert!(validate_model_id("").is_err());
        assert!(validate_model_id("a b").is_err());
        assert!(validate_model_id(&"x".repeat(201)).is_err());
    }
}
