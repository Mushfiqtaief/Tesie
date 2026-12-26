use serde::{Deserialize, Serialize};
use serde_json::Value;

/// One entry from `/api/workspace/funded-models`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FundedModel {
    pub id: String,
    pub label: String,
}

/// Parses `{models:[{id,label}], defaultModel}` into `(models, default_model_id)`.
pub fn parse_funded_models(payload: &Value) -> (Vec<FundedModel>, Option<String>) {
    let mut models = Vec::new();
    if let Some(arr) = payload.get("models").and_then(Value::as_array) {
        for item in arr {
            let id = item
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            if let Some(id) = id {
                let label = item
                    .get("label")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&id)
                    .to_string();
                models.push(FundedModel { id, label });
            }
        }
    }
    let default_model = payload
        .get("defaultModel")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    (models, default_model)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_funded_models_payload() {
        let v = json!({
            "models": [
                { "id": "free", "label": "DeepSeek 4.1 Flash 12-14" },
                { "id": "gemini-neon", "label": "Gemini Helium" },
                { "id": "  ", "label": "skip" }
            ],
            "defaultModel": "free"
        });
        let (models, def) = parse_funded_models(&v);
        assert_eq!(models.len(), 2);
        assert_eq!(models[1].label, "Gemini Helium");
        assert_eq!(def.as_deref(), Some("free"));
    }
}
