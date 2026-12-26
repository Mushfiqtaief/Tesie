use std::sync::Mutex;

use serde_json::Value;

const DEFAULT_CATALOG_TTL_MS: i64 = 5 * 60 * 1000;

#[derive(Debug, Clone)]
pub struct FreebuffCatalogRow {
    pub key: String,
    pub handle: String,
    pub display_name: String,
    pub access: Option<String>,
    pub legacy_digests: Vec<String>,
    pub context_window: Option<u64>,
    pub multimodal: Option<bool>,
    pub premium: Option<bool>,
    pub opens_at: Option<i64>,
}

#[derive(Debug, Clone)]
pub struct FreebuffCatalog {
    pub fetch_id: String,
    pub rows: Vec<FreebuffCatalogRow>,
    pub recommended_key: Option<String>,
    pub fallback_key: Option<String>,
    pub refresh_at: Option<i64>,
}

/// Exact port of OmniRoute/Freebuff CLI `ABH()` FNV-1a-style dual digest of
/// `freebuff-legacy-model:<id>`.
pub fn freebuff_legacy_digest(model_id: &str) -> String {
    let input = format!("freebuff-legacy-model:{model_id}");
    let mut h1: u32 = 2_166_136_261;
    let mut h2: u32 = 1_523_705_862;
    for unit in input.encode_utf16() {
        let code = u32::from(unit);
        h1 = (h1 ^ code).wrapping_mul(16_777_619);
        h2 = (h2 ^ code).wrapping_mul(1_540_483_477);
    }
    format!("{h1:08x}{h2:08x}")
}

pub fn parse_freebuff_catalog(value: &Value) -> Option<FreebuffCatalog> {
    let fetch_id = value
        .get("fetchId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_string();

    let raw_rows = value.get("rows").and_then(Value::as_array)?;
    let mut rows = Vec::with_capacity(raw_rows.len());
    for raw in raw_rows {
        let Some(key) = raw
            .get("key")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let Some(handle) = raw
            .get("handle")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let display_name = raw
            .get("displayName")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(key)
            .to_string();
        let legacy_digests = raw
            .get("legacyDigests")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let access = raw
            .get("access")
            .and_then(Value::as_str)
            .filter(|a| *a == "open" || *a == "locked")
            .map(str::to_string);
        rows.push(FreebuffCatalogRow {
            key: key.to_string(),
            handle: handle.to_string(),
            display_name,
            access,
            legacy_digests,
            context_window: raw.get("contextWindow").and_then(Value::as_u64),
            multimodal: raw.get("multimodal").and_then(Value::as_bool),
            premium: raw.get("premium").and_then(Value::as_bool),
            opens_at: raw.get("opensAt").and_then(Value::as_i64),
        });
    }

    if rows.is_empty() {
        return None;
    }

    Some(FreebuffCatalog {
        fetch_id,
        rows,
        recommended_key: value
            .get("recommendedKey")
            .and_then(Value::as_str)
            .map(str::to_string),
        fallback_key: value
            .get("fallbackKey")
            .and_then(Value::as_str)
            .map(str::to_string),
        refresh_at: value.get("refreshAt").and_then(Value::as_i64),
    })
}

pub fn selectable_rows(catalog: &FreebuffCatalog, now_ms: i64) -> Vec<&FreebuffCatalogRow> {
    catalog
        .rows
        .iter()
        .filter(|row| row.opens_at.is_none_or(|t| t <= now_ms))
        .collect()
}

pub fn resolve_catalog_handle(
    catalog: &FreebuffCatalog,
    requested_model: &str,
    now_ms: i64,
) -> Option<String> {
    let model = requested_model.trim();
    if model.is_empty() {
        return None;
    }
    if model.starts_with("fbm1.") {
        return Some(model.to_string());
    }

    let rows = selectable_rows(catalog, now_ms);
    if let Some(by_key) = rows.iter().find(|row| row.key == model) {
        return Some(by_key.handle.clone());
    }

    let digest = freebuff_legacy_digest(model);
    if let Some(by_digest) = rows
        .iter()
        .find(|row| row.legacy_digests.iter().any(|d| d == &digest))
    {
        return Some(by_digest.handle.clone());
    }

    None
}

pub fn handle_for_key(catalog: &FreebuffCatalog, key: Option<&str>) -> Option<String> {
    let key = key?.trim();
    if key.is_empty() {
        return None;
    }
    catalog
        .rows
        .iter()
        .find(|row| row.key == key)
        .map(|row| row.handle.clone())
}

pub fn row_for_handle<'a>(
    catalog: &'a FreebuffCatalog,
    handle: &str,
) -> Option<&'a FreebuffCatalogRow> {
    catalog.rows.iter().find(|row| row.handle == handle)
}

#[derive(Default)]
pub struct FreebuffCatalogCache {
    inner: Mutex<Option<(FreebuffCatalog, i64)>>,
}

impl FreebuffCatalogCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn invalidate(&self) {
        if let Ok(mut g) = self.inner.lock() {
            *g = None;
        }
    }

    pub fn peek(&self, now_ms: i64) -> Option<FreebuffCatalog> {
        let g = self.inner.lock().ok()?;
        let (catalog, expires_at) = g.as_ref()?;
        if *expires_at <= now_ms {
            return None;
        }
        if let Some(refresh_at) = catalog.refresh_at
            && refresh_at <= now_ms
        {
            return None;
        }
        Some(catalog.clone())
    }

    pub fn set(&self, catalog: FreebuffCatalog, now_ms: i64) {
        let ttl = match catalog.refresh_at {
            Some(refresh_at) => DEFAULT_CATALOG_TTL_MS.min(refresh_at - now_ms),
            None => DEFAULT_CATALOG_TTL_MS,
        };
        let expires_at = now_ms + ttl.max(0);
        if let Ok(mut g) = self.inner.lock() {
            *g = Some((catalog, expires_at));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn legacy_digest_matches_omniroute_vectors() {
        assert_eq!(
            freebuff_legacy_digest("deepseek/deepseek-v4-flash"),
            "1e303ac563a6f9cc"
        );
        assert_eq!(
            freebuff_legacy_digest("fbc/deepseek-flash-slow"),
            "85e88c27c998a67e"
        );
    }

    #[test]
    fn resolves_handle_by_passthrough_key_and_digest() {
        let cat = parse_freebuff_catalog(&json!({
            "fetchId": "fbf1.test",
            "rows": [
                {
                    "key": "m-096e75164d",
                    "handle": "fbm1.flash",
                    "displayName": "DeepSeek Flash",
                    "access": "open",
                    "legacyDigests": ["1e303ac563a6f9cc"]
                },
                {
                    "key": "m-61c26317cc",
                    "handle": "fbm1.slow",
                    "displayName": "DeepSeek Slow",
                    "access": "open",
                    "legacyDigests": ["85e88c27c998a67e"]
                },
                {
                    "key": "m-future",
                    "handle": "fbm1.future",
                    "opensAt": 9_999_999_999_999i64
                }
            ]
        }))
        .unwrap();

        assert_eq!(
            resolve_catalog_handle(&cat, "fbm1.direct", 1000).as_deref(),
            Some("fbm1.direct")
        );
        assert_eq!(
            resolve_catalog_handle(&cat, "m-61c26317cc", 1000).as_deref(),
            Some("fbm1.slow")
        );
        assert_eq!(
            resolve_catalog_handle(&cat, "deepseek/deepseek-v4-flash", 1000).as_deref(),
            Some("fbm1.flash")
        );
        assert_eq!(resolve_catalog_handle(&cat, "m-future", 1000), None);
        assert_eq!(
            handle_for_key(&cat, Some("m-61c26317cc")).as_deref(),
            Some("fbm1.slow")
        );
    }
}
