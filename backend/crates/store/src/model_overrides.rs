use serde::{Deserialize, Serialize};
use sqlx::{Row, SqlitePool};
use tesie_core::{ModelOverride, Result, TesRouteError};

use crate::{map_sqlx_err, now_ms};

#[derive(Clone, Debug)]
pub struct ModelOverridesRepo {
    pool: SqlitePool,
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
pub struct UpsertModelOverrideInput {
    pub model_id: String,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub context_length: Option<i64>,
    #[serde(default)]
    pub max_input_tokens: Option<i64>,
    #[serde(default)]
    pub max_output_tokens: Option<i64>,
    #[serde(default)]
    pub vision: Option<bool>,
    #[serde(default)]
    pub reasoning: Option<bool>,
    #[serde(default)]
    pub audio: Option<bool>,
    #[serde(default)]
    pub tool_call: Option<bool>,
}

fn row_to_override(row: &sqlx::sqlite::SqliteRow) -> Result<ModelOverride> {
    Ok(ModelOverride {
        provider_id: row.try_get("provider_id").map_err(map_sqlx_err)?,
        model_id: row.try_get("model_id").map_err(map_sqlx_err)?,
        display_name: row.try_get("display_name").map_err(map_sqlx_err)?,
        context_length: row.try_get("context_length").map_err(map_sqlx_err)?,
        max_input_tokens: row.try_get("max_input_tokens").map_err(map_sqlx_err)?,
        max_output_tokens: row.try_get("max_output_tokens").map_err(map_sqlx_err)?,
        vision: row
            .try_get::<Option<i64>, _>("vision")
            .map_err(map_sqlx_err)?
            .map(|v| v != 0),
        reasoning: row
            .try_get::<Option<i64>, _>("reasoning")
            .map_err(map_sqlx_err)?
            .map(|v| v != 0),
        audio: row
            .try_get::<Option<i64>, _>("audio")
            .map_err(map_sqlx_err)?
            .map(|v| v != 0),
        tool_call: row
            .try_get::<Option<i64>, _>("tool_call")
            .map_err(map_sqlx_err)?
            .map(|v| v != 0),
        updated_at: row.try_get("updated_at").map_err(map_sqlx_err)?,
    })
}

impl ModelOverridesRepo {
    pub fn new(pool: SqlitePool) -> Self {
        Self { pool }
    }

    pub async fn list_all(&self) -> Result<Vec<ModelOverride>> {
        let rows = sqlx::query(
            "SELECT provider_id, model_id, display_name, context_length, max_input_tokens,
                    max_output_tokens, vision, reasoning, audio, tool_call, updated_at
             FROM model_overrides
             ORDER BY provider_id ASC, model_id ASC",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx_err)?;

        rows.iter().map(row_to_override).collect()
    }

    pub async fn list_for_provider(&self, provider_id: &str) -> Result<Vec<ModelOverride>> {
        let pid = provider_id.trim().to_ascii_lowercase();
        let rows = sqlx::query(
            "SELECT provider_id, model_id, display_name, context_length, max_input_tokens,
                    max_output_tokens, vision, reasoning, audio, tool_call, updated_at
             FROM model_overrides
             WHERE LOWER(provider_id) = ?
             ORDER BY model_id ASC",
        )
        .bind(&pid)
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx_err)?;

        rows.iter().map(row_to_override).collect()
    }

    pub async fn upsert(
        &self,
        provider_id: &str,
        input: UpsertModelOverrideInput,
    ) -> Result<ModelOverride> {
        let pid = provider_id.trim().to_ascii_lowercase();
        let mid = input.model_id.trim().to_string();
        if pid.is_empty() || mid.is_empty() {
            return Err(TesRouteError::BadRequest(
                "provider_id and model_id are required".into(),
            ));
        }

        let clean_display_name = input
            .display_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let ctx = input.context_length.filter(|&v| v > 0);
        let max_in = input.max_input_tokens.filter(|&v| v > 0);
        let max_out = input.max_output_tokens.filter(|&v| v > 0);
        let now = now_ms();

        sqlx::query(
            "INSERT INTO model_overrides (
                provider_id, model_id, display_name, context_length, max_input_tokens,
                max_output_tokens, vision, reasoning, audio, tool_call, updated_at
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(provider_id, model_id) DO UPDATE SET
                display_name = excluded.display_name,
                context_length = excluded.context_length,
                max_input_tokens = excluded.max_input_tokens,
                max_output_tokens = excluded.max_output_tokens,
                vision = excluded.vision,
                reasoning = excluded.reasoning,
                audio = excluded.audio,
                tool_call = excluded.tool_call,
                updated_at = excluded.updated_at",
        )
        .bind(&pid)
        .bind(&mid)
        .bind(&clean_display_name)
        .bind(ctx)
        .bind(max_in)
        .bind(max_out)
        .bind(input.vision.map(|b| if b { 1i64 } else { 0i64 }))
        .bind(input.reasoning.map(|b| if b { 1i64 } else { 0i64 }))
        .bind(input.audio.map(|b| if b { 1i64 } else { 0i64 }))
        .bind(input.tool_call.map(|b| if b { 1i64 } else { 0i64 }))
        .bind(now)
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_err)?;

        Ok(ModelOverride {
            provider_id: pid,
            model_id: mid,
            display_name: clean_display_name,
            context_length: ctx,
            max_input_tokens: max_in,
            max_output_tokens: max_out,
            vision: input.vision,
            reasoning: input.reasoning,
            audio: input.audio,
            tool_call: input.tool_call,
            updated_at: now,
        })
    }

    pub async fn delete(&self, provider_id: &str, model_id: &str) -> Result<bool> {
        let pid = provider_id.trim().to_ascii_lowercase();
        let mid = model_id.trim();
        let res = sqlx::query(
            "DELETE FROM model_overrides WHERE LOWER(provider_id) = ? AND LOWER(model_id) = LOWER(?)",
        )
        .bind(&pid)
        .bind(mid)
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_err)?;

        Ok(res.rows_affected() > 0)
    }

    pub async fn delete_for_provider(&self, provider_id: &str) -> Result<u64> {
        let pid = provider_id.trim().to_ascii_lowercase();
        let res = sqlx::query("DELETE FROM model_overrides WHERE LOWER(provider_id) = ?")
            .bind(&pid)
            .execute(&self.pool)
            .await
            .map_err(map_sqlx_err)?;

        Ok(res.rows_affected())
    }
}
