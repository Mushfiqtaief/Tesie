use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use bytes::Bytes;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tesie_core::catalog::base_model_id;
use tesie_core::{
    AntigravityQuotaSnapshot, ProviderKind, canonical_antigravity_model,
    curated_models_for_provider, display_name_for_model, freebuff_model_metadata,
    freecode_model_metadata,
    is_excluded_antigravity_model_key, is_kilocode_anonymous_model_id, model_level_capabilities,
};
use tesie_proxy::{MihomoController, RelayRequest};
use tesie_store::{Store, now_ms};

const CACHE_TTL_MS: i64 = 10 * 60 * 1000;
const CAPABILITIES_URL: &str = "https://models.opencode.ai/api.json";
pub const OVH_MODELS_URL: &str = "https://oai.endpoints.kepler.ai.cloud.ovh.net/v1/models";
pub const KILOCODE_MODELS_URL: &str = "https://api.kilo.ai/api/gateway/models";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelLimitInfo {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct OpenAiModelEntry {
    pub id: String,
    pub object: &'static str,
    pub created: i64,
    pub owned_by: String,
    pub display_name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub supported_levels: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_level: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attachment: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modalities: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<ModelLimitInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_length: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<i64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_overridden: bool,
}

fn infer_model_limits(
    id: &str,
    live_limit: Option<ModelLimitInfo>,
) -> (Option<ModelLimitInfo>, Option<i64>, Option<i64>) {
    let lower = id.to_ascii_lowercase();

    // Verified hardware limit override: deepseek-v4.1-flash-free supports 338,000 context tokens.
    // Intercept upstream api.json's inaccurate 200,000 limit.
    if lower.contains("deepseek-v4.1-flash") && (lower.contains("free") || !lower.contains("1017")) {
        let lim = ModelLimitInfo {
            context: Some(338_000),
            input: None,
            output: Some(32_000),
        };
        return (Some(lim), Some(338_000), Some(32_000));
    }

    if let Some(lim) = live_limit {
        let ctx = lim.context.or(lim.input);
        let out = lim.output;
        return (Some(lim), ctx, out);
    }

    let lower = id.to_ascii_lowercase();
    let (ctx, inp, out) = if lower.contains("gemini-4-neon")
        || lower.contains("gemini-4-hydrogen")
        || lower.contains("gemini-4-carbon")
    {
        (Some(1_048_576), None, Some(262_144))
    } else if lower.contains("gemini") {
        (Some(1_048_576), None, Some(65_536))
    } else if (lower.contains("claude") || lower.contains("sonnet") || lower.contains("opus"))
        && (lower.contains("5-5") || lower.contains("5.5"))
    {
        (Some(1_000_000), None, Some(128_000))
    } else if (lower.contains("claude") || lower.contains("sonnet") || lower.contains("opus"))
        && (lower.contains("4-6") || lower.contains("4.6"))
    {
        (Some(250_000), None, Some(64_000))
    } else if lower.contains("claude") || lower.contains("sonnet") || lower.contains("opus") {
        (Some(200_000), None, Some(64_000))
    } else if lower.contains("gpt-5") || lower.contains("gpt-6") {
        (Some(1_050_000), None, Some(128_000))
    } else if lower.contains("gpt-4o") {
        (Some(128_000), None, Some(16_384))
    } else if lower.contains("o1") || lower.contains("o3") {
        (Some(200_000), None, Some(100_000))
    } else if lower.contains("1017") || lower.contains("deepseek-v4.1-flash-1017") {
        (Some(1_048_576), None, Some(262_144))
    } else if lower.contains("deepseek-v4.1-flash") {
        if lower.contains("free") {
            (Some(338_000), None, Some(32_000))
        } else {
            (Some(1_000_000), None, Some(384_000))
        }
    } else if lower.contains("glm-5.3") || lower.contains("mimo-v2.6") || lower.contains("mimo-v2.5") {
        (Some(200_000), None, Some(32_000))
    } else if lower.contains("hy4-flash") {
        (Some(1_048_576), Some(983_040), Some(65_536))
    } else if lower.contains("longcat-2.5") {
        (Some(1_000_000), None, Some(262_144))
    } else if lower.contains("inkling-2")
        || lower.contains("beam-free")
        || lower.contains("muse-spark")
        || lower.contains("nemotron-3.5-super-vl")
    {
        (Some(1_048_576), None, Some(131_072))
    } else if lower.contains("flint-40b") || lower.contains("nemotron-3.5-lightning") {
        (Some(262_144), None, Some(if lower.contains("lightning") { 262_144 } else { 65_536 }))
    } else if lower.contains("kimi-k2") {
        (Some(262_144), None, Some(262_144))
    } else if lower.contains("qwen3.8") || lower.contains("qwen3.6-27b") || lower.contains("qwen3.5-397b") {
        (Some(262_144), None, Some(262_144))
    } else if lower.contains("qwen3.6-35b") || lower.contains("qwen3.5-9b") || lower.contains("gemma-4") || lower.contains("nemotron3-nano") {
        (Some(262_144), None, Some(65_536))
    } else if lower.contains("qwen2.5-vl") {
        (Some(32_768), None, Some(32_768))
    } else if lower.contains("qwen3-vl") {
        (Some(32_768), None, Some(16_384))
    } else if lower.contains("gpt-oss-120b-medium") {
        (Some(131_072), None, Some(32_768))
    } else if lower.contains("gpt-oss-120b") || lower.contains("llama-3_3-70b") || lower.contains("llama-3.3-70b") {
        (Some(131_072), None, Some(131_072))
    } else if lower.contains("gpt-oss-20b") || lower.contains("nemotron3-omni") || lower.contains("laguna-xs") {
        (Some(131_072), None, Some(65_536))
    } else if lower.contains("olala-v1.0-translate") {
        (Some(8_192), None, Some(8_192))
    } else if lower.contains("olala") || lower.contains("qwen3guard") {
        (Some(32_768), None, Some(16_384))
    } else if lower.contains("deepseek") || lower.contains("r1") {
        (Some(64_000), None, Some(8_192))
    } else if lower.contains("whisper") {
        (Some(32_768), None, Some(4_096))
    } else if lower.contains("mistral") {
        (Some(131_072), None, Some(32_768))
    } else if lower.contains("qwen") || lower.contains("llama") {
        (Some(131_072), None, Some(8_192))
    } else {
        (Some(128_000), None, Some(4_096))
    };

    let lim = ModelLimitInfo {
        context: ctx,
        input: inp,
        output: out,
    };
    (Some(lim), ctx, out)
}

fn resolve_member_limits(
    entries: &[OpenAiModelEntry],
    spec: &str,
) -> Option<(Option<i64>, Option<i64>)> {
    let base = base_model_id(spec);
    let entry = entries
        .iter()
        .find(|e| e.id.eq_ignore_ascii_case(spec) || e.id.eq_ignore_ascii_case(base))?;
    Some((
        entry
            .limit
            .as_ref()
            .and_then(|l| l.context)
            .or(entry.context_length),
        entry
            .limit
            .as_ref()
            .and_then(|l| l.output)
            .or(entry.max_output_tokens),
    ))
}

pub fn infer_model_capabilities(
    id: &str,
    live_attachment: Option<bool>,
    live_reasoning: Option<bool>,
    live_modalities: Option<Vec<String>>,
    live_tool_call: Option<bool>,
) -> (Option<bool>, Option<bool>, Option<Vec<String>>, Option<bool>) {
    let lower = id.to_ascii_lowercase();
    let is_gemini = lower.contains("gemini");
    let is_claude = lower.contains("claude")
        || lower.contains("sonnet")
        || lower.contains("opus")
        || lower.contains("haiku");
    let is_gpt_vis = lower.contains("gpt-4o")
        || lower.contains("gpt-4-turbo")
        || lower.contains("o1")
        || lower.contains("o3")
        || lower.contains("o4")
        || lower.contains("gpt-4.5")
        || lower.contains("gpt-5");
    let is_vl = lower.contains("-vl")
        || lower.contains("_vl")
        || lower.contains("vision")
        || lower.contains("-vlm")
        || lower.contains("_vlm")
        || lower.contains("internvl")
        || lower.contains("llava")
        || lower.contains("pixtral")
        || lower.contains("molmo")
        || lower.contains("cogvlm")
        || lower.contains("florence")
        || (lower.contains("qwen") && (lower.contains("vl") || lower.contains("vision")));
    let is_opencode_vision = lower.contains("deepseek-v4")
        || lower.contains("deepseek-vl")
        || lower.contains("glm-4v")
        || lower.contains("glm-5v")
        || lower.contains("glm-5.3")
        || lower.contains("mimo-v2.6")
        || lower.contains("mimo-v2.5")
        || lower.contains("mimo-v2-omni")
        || lower.contains("longcat-2.5")
        || lower.contains("hy4-flash")
        || lower.contains("inkling-2")
        || lower.contains("super-vl")
        || lower.contains("kimi-k2")
        || lower.contains("minimax-m3")
        || lower.contains("step-5")
        || lower.contains("crouton")
        || lower.contains("exo-free")
        || lower.contains("pulse-alpha")
        || lower.contains("muse-spark");

    let attachment = live_attachment.or_else(|| {
        if is_gemini || is_claude || is_gpt_vis || is_vl || is_opencode_vision {
            Some(true)
        } else {
            None
        }
    });

    let reasoning = live_reasoning.or_else(|| {
        if lower.contains("thinking")
            || lower.contains("reasoning")
            || lower.contains("reasoner")
            || lower.contains("r1")
            || lower.contains("qwq")
            || lower.contains("o1")
            || lower.contains("o3")
            || lower.contains("beam")
            || lower.contains("deepseek")
            || lower.contains("flash-free")
            || lower.contains("glm-5")
            || lower.contains("gemma-4")
            || lower.contains("gpt-oss-120b")
            || lower.contains("qwen3.8")
            || lower.contains("qwen3.6")
            || lower.contains("qwen3.5")
        {
            Some(true)
        } else if is_gemini
            && (lower.contains("gemini-4")
                || lower.contains("gemini-3")
                || lower.contains("gemini-2.5")
                || lower.contains("3.8"))
        {
            Some(true)
        } else if is_claude
            && (lower.contains("5-5")
                || lower.contains("5.5")
                || lower.contains("4-6")
                || lower.contains("4.6")
                || lower.contains("3.7")
                || lower.contains("3-7"))
        {
            Some(true)
        } else {
            None
        }
    });

    let modalities = live_modalities.or_else(|| {
        let mut mods = vec!["text".to_string()];
        if attachment == Some(true) {
            mods.push("image".to_string());
        }
        if is_gemini || lower.contains("audio") || lower.contains("whisper") || lower.contains("mimo") || lower.contains("muse") {
            mods.push("audio".to_string());
        }
        Some(mods)
    });

    let tool_call = live_tool_call.or(Some(true));

    (attachment, reasoning, modalities, tool_call)
}

#[derive(Debug, Default)]
pub struct ModelCatalogCache {
    live_free: Mutex<Option<(i64, Vec<OpenAiModelEntry>)>>,
    live_ovh: Mutex<Option<(i64, Vec<OpenAiModelEntry>)>>,
    live_kilocode: Mutex<Option<(i64, Vec<OpenAiModelEntry>)>>,
    live_freecode: Mutex<Option<Vec<(String, String)>>>,
}

impl ModelCatalogCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_live_freecode(&self, models: Vec<(String, String)>) {
        if let Ok(mut guard) = self.live_freecode.lock() {
            *guard = Some(models);
        }
    }

    pub async fn force_fetch_live_free(
        &self,
        mihomo: Option<&Arc<MihomoController>>,
        zen_base_url: &str,
    ) -> Vec<OpenAiModelEntry> {
        {
            let mut guard = self.live_free.lock().unwrap();
            *guard = None;
        }
        let now = now_ms();
        self.get_or_fetch_live_free(mihomo, zen_base_url, now).await
    }

    pub async fn force_fetch_live_ovh(
        &self,
        mihomo: Option<&Arc<MihomoController>>,
    ) -> Vec<OpenAiModelEntry> {
        {
            let mut guard = self.live_ovh.lock().unwrap();
            *guard = None;
        }
        let now = now_ms();
        self.get_or_fetch_live_ovh(mihomo, now).await
    }

    pub async fn force_fetch_live_kilocode(
        &self,
        mihomo: Option<&Arc<MihomoController>>,
    ) -> Vec<OpenAiModelEntry> {
        {
            let mut guard = self.live_kilocode.lock().unwrap();
            *guard = None;
        }
        let now = now_ms();
        self.get_or_fetch_live_kilocode(mihomo, now).await
    }

    pub async fn list_models(
        &self,
        store: &Store,
        mihomo: Option<&Arc<MihomoController>>,
        zen_base_url: &str,
        fetch_live: bool,
    ) -> Vec<OpenAiModelEntry> {
        let now = now_ms();
        let created_sec = now / 1000;
        let mut seen = HashSet::new();
        let mut out = Vec::new();

        let combos = store.combos().list_enabled().await.unwrap_or_default();
        for c in &combos {
            seen.insert(c.name.clone());
        }

        let oc_enabled = store
            .provider_configs()
            .get_or_default("opencode")
            .await
            .map(|c| c.enabled)
            .unwrap_or(true);

        if oc_enabled {
            let mut pushed_live = false;
            if fetch_live {
                let live = self.get_or_fetch_live_free(mihomo, zen_base_url, now).await;
                if !live.is_empty() {
                    pushed_live = true;
                    for entry in live {
                        if seen.insert(entry.id.clone()) {
                            out.push(entry);
                        }
                    }
                }
            }
            if !pushed_live {
                for m in curated_models_for_provider(ProviderKind::OpenCodeFree) {
                    if seen.insert(m.id.to_string()) {
                        let (supported_levels, default_level) = model_level_capabilities(
                            ProviderKind::OpenCodeFree,
                            m.id,
                            Some(true),
                            None,
                        );
                        let (attachment, reasoning, modalities, tool_call) =
                            infer_model_capabilities(m.id, None, None, None, None);
                        let (limit, context_length, max_output_tokens) =
                            infer_model_limits(m.id, None);
                        out.push(OpenAiModelEntry {
                            id: m.id.to_string(),
                            object: "model",
                            created: created_sec,
                            owned_by: "opencode".to_string(),
                            display_name: m.name.to_string(),
                            supported_levels,
                            default_level,
                            attachment,
                            reasoning,
                            modalities,
                            tool_call,
                            limit,
                            context_length,
                            max_output_tokens,
                            is_overridden: false,
                        });
                    }
                }
            }
        }

        // Include ONLY unlocked/available merged Antigravity models when at least 1 enabled account exists
        let ag_enabled = store
            .provider_configs()
            .get_or_default("antigravity")
            .await
            .map(|c| c.enabled)
            .unwrap_or(true);
        if ag_enabled
            && let Ok(conns) = store.connections().list_for_provider("antigravity").await
        {
            let enabled_conns: Vec<_> = conns
                .into_iter()
                .filter(|c| {
                    c.enabled
                        && !(c.cooldown_until.is_some_and(|u| u > now)
                            && c.last_error.as_deref().is_some_and(|e| {
                                let l = e.to_ascii_lowercase();
                                l.contains("service disabled") || l.contains("terms of service")
                            }))
                })
                .collect();
            if !enabled_conns.is_empty() {
                let mut unlocked_ids = Vec::new();
                let mut any_snapshot_loaded = false;
                for conn in &enabled_conns {
                    if let Some(raw) = conn.quota_json.as_deref()
                        && let Ok(snap) = serde_json::from_str::<AntigravityQuotaSnapshot>(raw)
                        && snap.fetched_at > 0
                    {
                        any_snapshot_loaded = true;
                        for entry in snap.models {
                            if !entry.unlocked || is_excluded_antigravity_model_key(&entry.model) {
                                continue;
                            }
                            let (canon_id, _) = canonical_antigravity_model(&entry.model);
                            if !is_excluded_antigravity_model_key(&canon_id)
                                && !unlocked_ids.contains(&canon_id)
                            {
                                unlocked_ids.push(canon_id);
                            }
                        }
                    }
                }

                if any_snapshot_loaded {
                    for id in unlocked_ids {
                        if seen.insert(id.clone()) {
                            let (supported_levels, default_level) = model_level_capabilities(
                                ProviderKind::Antigravity,
                                &id,
                                None,
                                None,
                            );
                            let (attachment, reasoning, modalities, tool_call) =
                                infer_model_capabilities(&id, None, None, None, None);
                            let (limit, context_length, max_output_tokens) =
                                infer_model_limits(&id, None);
                            out.push(OpenAiModelEntry {
                                display_name: display_name_for_model(ProviderKind::Antigravity, &id),
                                id,
                                object: "model",
                                created: created_sec,
                                owned_by: "antigravity".to_string(),
                                supported_levels,
                                default_level,
                                attachment,
                                reasoning,
                                modalities,
                                tool_call,
                                limit,
                                context_length,
                                max_output_tokens,
                                is_overridden: false,
                            });
                        }
                    }
                } else {
                    for m in curated_models_for_provider(ProviderKind::Antigravity) {
                        if seen.insert(m.id.to_string()) {
                            let (supported_levels, default_level) = model_level_capabilities(
                                ProviderKind::Antigravity,
                                m.id,
                                None,
                                None,
                            );
                            let (attachment, reasoning, modalities, tool_call) =
                                infer_model_capabilities(m.id, None, None, None, None);
                            let (limit, context_length, max_output_tokens) =
                                infer_model_limits(m.id, None);
                            out.push(OpenAiModelEntry {
                                id: m.id.to_string(),
                                object: "model",
                                created: created_sec,
                                owned_by: "antigravity".to_string(),
                                display_name: m.name.to_string(),
                                supported_levels,
                                default_level,
                                attachment,
                                reasoning,
                                modalities,
                                tool_call,
                                limit,
                                context_length,
                                max_output_tokens,
                                is_overridden: false,
                            });
                        }
                    }
                }
            }
        }

        // Include OVHcloud AI Endpoints models if ovh provider is enabled
        let ovh_enabled = store
            .provider_configs()
            .get_or_default("ovh")
            .await
            .map(|c| c.enabled)
            .unwrap_or(true);

        if ovh_enabled {
            let live_ovh = if fetch_live {
                self.get_or_fetch_live_ovh(mihomo, now).await
            } else {
                Vec::new()
            };

            if !live_ovh.is_empty() {
                for m in live_ovh {
                    if seen.insert(m.id.clone()) {
                        out.push(m);
                    }
                }
            } else {
                for m in curated_models_for_provider(ProviderKind::Ovh) {
                    let prefixed_id = format!("ovh/{}", m.id);
                    if seen.insert(prefixed_id.clone()) {
                        let (supported_levels, default_level) = model_level_capabilities(
                            ProviderKind::Ovh,
                            m.id,
                            Some(true),
                            None,
                        );
                        let (attachment, reasoning, modalities, tool_call) =
                            infer_model_capabilities(&prefixed_id, None, None, None, None);
                        let (limit, context_length, max_output_tokens) =
                            infer_model_limits(&prefixed_id, None);
                        out.push(OpenAiModelEntry {
                            id: prefixed_id,
                            object: "model",
                            created: created_sec,
                            owned_by: "ovh".to_string(),
                            display_name: m.name.to_string(),
                            supported_levels,
                            default_level,
                            attachment,
                            reasoning,
                            modalities,
                            tool_call,
                            limit,
                            context_length,
                            max_output_tokens,
                            is_overridden: false,
                        });
                    }
                }
            }
        }

        // Include KiloCode anonymous models if kilocode provider is enabled
        let kilocode_enabled = store
            .provider_configs()
            .get_or_default("kilocode")
            .await
            .map(|c| c.enabled)
            .unwrap_or(true);

        if kilocode_enabled {
            let live_kilocode = if fetch_live {
                self.get_or_fetch_live_kilocode(mihomo, now).await
            } else {
                Vec::new()
            };

            if !live_kilocode.is_empty() {
                for m in live_kilocode {
                    if seen.insert(m.id.clone()) {
                        out.push(m);
                    }
                }
            } else {
                for m in curated_models_for_provider(ProviderKind::KiloCode) {
                    let prefixed_id = format!("kilocode/{}", m.id);
                    if seen.insert(prefixed_id.clone()) {
                        let (supported_levels, default_level) = model_level_capabilities(
                            ProviderKind::KiloCode,
                            m.id,
                            None,
                            None,
                        );
                        let (attachment, reasoning, modalities, tool_call) =
                            infer_model_capabilities(&prefixed_id, None, None, None, None);
                        let (limit, context_length, max_output_tokens) =
                            infer_model_limits(&prefixed_id, None);
                        out.push(OpenAiModelEntry {
                            id: prefixed_id,
                            object: "model",
                            created: created_sec,
                            owned_by: "kilocode".to_string(),
                            display_name: m.name.to_string(),
                            supported_levels,
                            default_level,
                            attachment,
                            reasoning,
                            modalities,
                            tool_call,
                            limit,
                            context_length,
                            max_output_tokens,
                            is_overridden: false,
                        });
                    }
                }
            }
        }

        // Include OpenAI models if openai provider is enabled
        let openai_enabled = store
            .provider_configs()
            .get_or_default("openai")
            .await
            .map(|c| c.enabled)
            .unwrap_or(true);

        if openai_enabled {
            for m in curated_models_for_provider(ProviderKind::OpenAi) {
                if seen.insert(m.id.to_string()) {
                    let (supported_levels, default_level) = model_level_capabilities(
                        ProviderKind::OpenAi,
                        m.id,
                        None,
                        None,
                    );
                    let (attachment, reasoning, modalities, tool_call) =
                        infer_model_capabilities(m.id, None, None, None, None);
                    let (limit, context_length, max_output_tokens) =
                        infer_model_limits(m.id, None);
                    out.push(OpenAiModelEntry {
                        id: m.id.to_string(),
                        object: "model",
                        created: created_sec,
                        owned_by: "openai".to_string(),
                        display_name: m.name.to_string(),
                        supported_levels,
                        default_level,
                        attachment,
                        reasoning,
                        modalities,
                        tool_call,
                        limit,
                        context_length,
                        max_output_tokens,
                        is_overridden: false,
                    });
                }
            }
        }

        // Include OpenAI Codex models if codex provider is enabled
        let codex_enabled = store
            .provider_configs()
            .get_or_default("codex")
            .await
            .map(|c| c.enabled)
            .unwrap_or(true);

        if codex_enabled {
            for m in curated_models_for_provider(ProviderKind::Codex) {
                if seen.insert(m.id.to_string()) {
                    let (supported_levels, default_level) = model_level_capabilities(
                        ProviderKind::Codex,
                        m.id,
                        None,
                        None,
                    );
                    let (attachment, reasoning, modalities, tool_call) =
                        infer_model_capabilities(m.id, None, None, None, None);
                    let (limit, context_length, max_output_tokens) =
                        infer_model_limits(m.id, None);
                    out.push(OpenAiModelEntry {
                        id: m.id.to_string(),
                        object: "model",
                        created: created_sec,
                        owned_by: "codex".to_string(),
                        display_name: m.name.to_string(),
                        supported_levels,
                        default_level,
                        attachment,
                        reasoning,
                        modalities,
                        tool_call,
                        limit,
                        context_length,
                        max_output_tokens,
                        is_overridden: false,
                    });
                }
            }
        }

        // Include Freebuff models if freebuff provider is enabled
        let freebuff_enabled = store
            .provider_configs()
            .get_or_default("freebuff")
            .await
            .map(|c| c.enabled)
            .unwrap_or(true);

        if freebuff_enabled {
            for m in curated_models_for_provider(ProviderKind::Freebuff) {
                if seen.insert(m.id.to_string()) {
                    let (supported_levels, default_level) = model_level_capabilities(
                        ProviderKind::Freebuff,
                        m.id,
                        None,
                        None,
                    );
                    let meta = freebuff_model_metadata(m.id);
                    let supports_vision = meta.map(|(_, v)| v).unwrap_or(false);
                    let live_limit = meta.map(|(ctx, _)| ModelLimitInfo {
                        context: Some(ctx as i64),
                        input: None,
                        output: None,
                    });
                    let live_modalities = if supports_vision {
                        Some(vec!["text".to_string(), "image".to_string()])
                    } else {
                        Some(vec!["text".to_string()])
                    };
                    let reasoning_hint = Some(!supported_levels.is_empty());
                    let (attachment, reasoning, modalities, tool_call) =
                        infer_model_capabilities(
                            m.id,
                            Some(supports_vision),
                            reasoning_hint,
                            live_modalities,
                            None,
                        );
                    let (limit, context_length, max_output_tokens) =
                        infer_model_limits(m.id, live_limit);
                    out.push(OpenAiModelEntry {
                        id: m.id.to_string(),
                        object: "model",
                        created: created_sec,
                        owned_by: "freebuff".to_string(),
                        display_name: m.name.to_string(),
                        supported_levels,
                        default_level,
                        attachment,
                        reasoning,
                        modalities,
                        tool_call,
                        limit,
                        context_length,
                        max_output_tokens,
                        is_overridden: false,
                    });
                }
            }
        }

        // Include Freecode models (live funded-models catalog when available, plus custom IDs).
        let freecode_enabled = store
            .provider_configs()
            .get_or_default("freecode")
            .await
            .map(|c| c.enabled)
            .unwrap_or(true);

        if freecode_enabled {
            let live = self
                .live_freecode
                .lock()
                .ok()
                .and_then(|g| g.clone())
                .filter(|list| !list.is_empty());
            let mut source: Vec<(String, String)> = match live {
                Some(list) => list,
                None => curated_models_for_provider(ProviderKind::Freecode)
                    .iter()
                    .map(|m| (m.id.to_string(), m.name.to_string()))
                    .collect(),
            };
            if let Ok(custom) = store.custom_models().list_for_provider("freecode").await {
                for id in custom {
                    if !source.iter().any(|(existing, _)| existing.eq_ignore_ascii_case(&id)) {
                        source.push((id.clone(), id));
                    }
                }
            }

            for (model_id, label) in source {
                if seen.insert(model_id.clone()) {
                    let (supported_levels, default_level) = model_level_capabilities(
                        ProviderKind::Freecode,
                        &model_id,
                        None,
                        None,
                    );
                    let meta = freecode_model_metadata(&model_id);
                    let supports_vision = meta.map(|(_, v)| v).unwrap_or(false);
                    let live_limit = meta.map(|(ctx, _)| ModelLimitInfo {
                        context: Some(ctx as i64),
                        input: None,
                        output: None,
                    });
                    let live_modalities = if supports_vision {
                        Some(vec!["text".to_string(), "image".to_string()])
                    } else {
                        Some(vec!["text".to_string()])
                    };
                    let reasoning_hint = Some(!supported_levels.is_empty());
                    let (attachment, reasoning, modalities, tool_call) =
                        infer_model_capabilities(
                            &model_id,
                            Some(supports_vision),
                            reasoning_hint,
                            live_modalities,
                            None,
                        );
                    let (limit, context_length, max_output_tokens) =
                        infer_model_limits(&model_id, live_limit);
                    out.push(OpenAiModelEntry {
                        id: model_id,
                        object: "model",
                        created: created_sec,
                        owned_by: "freecode".to_string(),
                        display_name: label,
                        supported_levels,
                        default_level,
                        attachment,
                        reasoning,
                        modalities,
                        tool_call,
                        limit,
                        context_length,
                        max_output_tokens,
                        is_overridden: false,
                    });
                }
            }
        }

        // Include configured Custom Providers (OpenAI/Anthropic compatible)
        if let Ok(custom_list) = store.custom_providers().list_enabled().await {
            for cp in custom_list {
                let cfg_enabled = store
                    .provider_configs()
                    .get_or_default(&cp.id)
                    .await
                    .map(|c| c.enabled)
                    .unwrap_or(true);
                if !cfg_enabled {
                    continue;
                }
                let levels = vec![
                    "auto".to_string(),
                    "none".to_string(),
                    "low".to_string(),
                    "medium".to_string(),
                    "high".to_string(),
                ];
                for m in cp.models {
                    let full_id = if m.contains('/') && m.starts_with(&format!("{}/", cp.prefix)) {
                        m.clone()
                    } else {
                        format!("{}/{}", cp.prefix, m)
                    };
                    if seen.insert(full_id.clone()) {
                        let (attachment, reasoning, modalities, tool_call) =
                            infer_model_capabilities(&m, None, None, None, None);
                        let (limit, context_length, max_output_tokens) =
                            infer_model_limits(&m, None);
                        out.push(OpenAiModelEntry {
                            id: full_id,
                            object: "model",
                            created: created_sec,
                            owned_by: cp.id.clone(),
                            display_name: m,
                            supported_levels: levels.clone(),
                            default_level: Some("auto".to_string()),
                            attachment,
                            reasoning,
                            modalities,
                            tool_call,
                            limit,
                            context_length,
                            max_output_tokens,
                            is_overridden: false,
                        });
                    }
                }
            }
        }

        let mut combo_entries = Vec::new();
        for c in &combos {
            let mut combo_has_vision = false;
            let mut combo_has_reasoning = false;
            let mut combo_has_tools = false;
            let mut combo_modalities = HashSet::new();
            let mut min_ctx: Option<i64> = None;
            let mut min_out: Option<i64> = None;

            for m in &c.models {
                let (att, reas, mods, tc) =
                    infer_model_capabilities(m, None, None, None, None);
                if att == Some(true) {
                    combo_has_vision = true;
                }
                if reas == Some(true) {
                    combo_has_reasoning = true;
                }
                if tc != Some(false) {
                    combo_has_tools = true;
                }
                if let Some(list) = mods {
                    for mod_item in list {
                        combo_modalities.insert(mod_item);
                    }
                }
                let (ctx, member_out) = resolve_member_limits(&out, m).unwrap_or_else(|| {
                    let (_, ctx, member_out) = infer_model_limits(m, None);
                    (ctx, member_out)
                });
                if let Some(c_val) = ctx {
                    min_ctx = Some(min_ctx.map_or(c_val, |cur| cur.min(c_val)));
                }
                if let Some(o_val) = member_out {
                    min_out = Some(min_out.map_or(o_val, |cur| cur.min(o_val)));
                }
            }

            let (attachment, reasoning, modalities, tool_call) = if c.models.is_empty() {
                infer_model_capabilities(&c.name, None, None, None, None)
            } else {
                (
                    if combo_has_vision { Some(true) } else { None },
                    if combo_has_reasoning { Some(true) } else { None },
                    if !combo_modalities.is_empty() {
                        Some(combo_modalities.into_iter().collect())
                    } else {
                        None
                    },
                    if combo_has_tools { Some(true) } else { None },
                )
            };

            let (limit, context_length, max_output_tokens) = if min_ctx.is_some() || min_out.is_some()
            {
                (
                    Some(ModelLimitInfo {
                        context: min_ctx,
                        input: min_ctx,
                        output: min_out,
                    }),
                    min_ctx,
                    min_out,
                )
            } else {
                infer_model_limits(&c.name, None)
            };

            combo_entries.push(OpenAiModelEntry {
                display_name: c.name.clone(),
                id: c.name.clone(),
                object: "model",
                created: created_sec,
                owned_by: "combo".to_string(),
                supported_levels: Vec::new(),
                default_level: None,
                attachment,
                reasoning,
                modalities,
                tool_call,
                limit,
                context_length,
                max_output_tokens,
                is_overridden: false,
            });
        }
        if !combo_entries.is_empty() {
            combo_entries.extend(out);
            out = combo_entries;
        }

        // Custom upstream model IDs are user-declared, so they are published for whichever
        // built-in provider they belong to, whether or not that provider's live catalog lists
        // them. Custom providers keep their own model list, so they are skipped here.
        if let Ok(custom) = store.custom_models().list_all().await {
            for (provider_id, model_id) in custom {
                let Some(provider) = ProviderKind::from_id(&provider_id) else {
                    continue;
                };
                let enabled = store
                    .provider_configs()
                    .get_or_default(provider.id())
                    .await
                    .map(|c| c.enabled)
                    .unwrap_or(true);
                if !enabled {
                    continue;
                }
                if out.iter().any(|e| {
                    e.owned_by.eq_ignore_ascii_case(&provider_id)
                        && e.id.eq_ignore_ascii_case(&model_id)
                }) {
                    continue;
                }
                let (supported_levels, default_level) =
                    model_level_capabilities(provider, &model_id, None, None);
                let (attachment, reasoning, modalities, tool_call) =
                    infer_model_capabilities(&model_id, None, None, None, None);
                let (limit, context_length, max_output_tokens) =
                    infer_model_limits(&model_id, None);
                out.push(OpenAiModelEntry {
                    id: model_id.clone(),
                    object: "model",
                    created: created_sec,
                    owned_by: provider_id,
                    display_name: model_id,
                    supported_levels,
                    default_level,
                    attachment,
                    reasoning,
                    modalities,
                    tool_call,
                    limit,
                    context_length,
                    max_output_tokens,
                    is_overridden: false,
                });
            }
        }

        if let Ok(overrides) = store.model_overrides().list_all().await
            && !overrides.is_empty()
        {
            for entry in &mut out {
                let slug = entry
                    .id
                    .split_once('/')
                    .map(|(_, s)| s)
                    .unwrap_or(&entry.id);
                let matched = overrides.iter().find(|ov| {
                    entry.owned_by.eq_ignore_ascii_case(&ov.provider_id)
                        && (entry.id.eq_ignore_ascii_case(&ov.model_id)
                            || slug.eq_ignore_ascii_case(&ov.model_id)
                            || ov
                                .model_id
                                .split_once('/')
                                .is_some_and(|(_, ov_slug)| ov_slug.eq_ignore_ascii_case(slug)))
                });
                let Some(ov) = matched else {
                    continue;
                };
                entry.is_overridden = true;
                if let Some(ref dn) = ov.display_name {
                    let trimmed = dn.trim();
                    if !trimmed.is_empty() {
                        entry.display_name = trimmed.to_string();
                    }
                }
                if ov.context_length.is_some()
                    || ov.max_input_tokens.is_some()
                    || ov.max_output_tokens.is_some()
                {
                    let prev_ctx = entry
                        .limit
                        .as_ref()
                        .and_then(|l| l.context)
                        .or(entry.context_length);
                    let prev_in = entry.limit.as_ref().and_then(|l| l.input);
                    let prev_out = entry
                        .limit
                        .as_ref()
                        .and_then(|l| l.output)
                        .or(entry.max_output_tokens);
                    let next_ctx = ov.context_length.or(prev_ctx);
                    let next_in = ov.max_input_tokens.or(prev_in);
                    let next_out = ov.max_output_tokens.or(prev_out);
                    if ov.context_length.is_some() {
                        entry.context_length = next_ctx;
                    }
                    if ov.max_output_tokens.is_some() {
                        entry.max_output_tokens = next_out;
                    }
                    entry.limit = Some(ModelLimitInfo {
                        context: next_ctx,
                        input: next_in,
                        output: next_out,
                    });
                }
                if let Some(v) = ov.vision {
                    entry.attachment = Some(v);
                    let mods = entry
                        .modalities
                        .get_or_insert_with(|| vec!["text".to_string()]);
                    if !mods.iter().any(|m| m == "text") {
                        mods.insert(0, "text".to_string());
                    }
                    if v {
                        if !mods.iter().any(|m| m == "image") {
                            mods.push("image".to_string());
                        }
                    } else {
                        mods.retain(|m| m != "image");
                    }
                }
                if let Some(a) = ov.audio {
                    let mods = entry
                        .modalities
                        .get_or_insert_with(|| vec!["text".to_string()]);
                    if !mods.iter().any(|m| m == "text") {
                        mods.insert(0, "text".to_string());
                    }
                    if a {
                        if !mods.iter().any(|m| m == "audio") {
                            mods.push("audio".to_string());
                        }
                    } else {
                        mods.retain(|m| m != "audio");
                    }
                }
                if let Some(r) = ov.reasoning {
                    entry.reasoning = Some(r);
                    if !r {
                        entry.supported_levels.clear();
                        entry.default_level = None;
                    }
                }
                if let Some(t) = ov.tool_call {
                    entry.tool_call = Some(t);
                }
            }
        }

        out
    }

    async fn get_or_fetch_live_free(
        &self,
        mihomo: Option<&Arc<MihomoController>>,
        _zen_base_url: &str,
        now: i64,
    ) -> Vec<OpenAiModelEntry> {
        {
            let guard = self.live_free.lock().unwrap();
            if let Some((expires_at, cached)) = guard.as_ref()
                && now < *expires_at
            {
                return cached.clone();
            }
        }

        let Some(ctl) = mihomo else {
            return Vec::new();
        };

        // Query OpenCode's authoritative capability & deprecation catalog (models.opencode.ai/api.json)
        let resp = ctl
            .relay(RelayRequest {
                target_url: CAPABILITIES_URL.to_string(),
                proxy_name: "DIRECT".to_string(),
                method: "GET".to_string(),
                fingerprint: "opencode".to_string(),
                timeout_ms: 8000,
                upstream_authorization: None,
                fresh_connection: false,
                headers: vec![
                    ("Accept".into(), "application/json".into()),
                    ("User-Agent".into(), "opencode/latest/2.1.1/cli".into()),
                ],
                body: Bytes::new(),
            })
            .await;

        let Ok(r) = resp else {
            return Vec::new();
        };
        if !r.status().is_success() {
            return Vec::new();
        }
        let Ok(json) = r.json::<Value>().await else {
            return Vec::new();
        };

        let created_sec = now / 1000;
        let mut filtered = Vec::new();
        if let Some(models_map) = json
            .get("opencode")
            .and_then(|p| p.get("models"))
            .and_then(Value::as_object)
        {
            let mut ids: Vec<&String> = models_map.keys().collect();
            ids.sort();
            for key in ids {
                let Some(m) = models_map.get(key) else {
                    continue;
                };
                let status = m.get("status").and_then(Value::as_str).unwrap_or("active");
                if status == "deprecated" || status == "disabled" || status == "retired" {
                    continue;
                }
                let id = m
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or(key.as_str())
                    .trim()
                    .to_string();
                let cost = m.get("cost");
                let zero_cost = cost.is_some_and(|c| {
                    c.get("input").and_then(Value::as_f64) == Some(0.0)
                        && c.get("output").and_then(Value::as_f64) == Some(0.0)
                });
                let is_free = id.to_ascii_lowercase().contains("free") || zero_cost;
                if is_free && !id.is_empty() {
                    let live_reasoning = m.get("reasoning").and_then(Value::as_bool);
                    let live_attachment = m.get("attachment").and_then(Value::as_bool);
                    let live_tool_call = m.get("tool_call").and_then(Value::as_bool);
                    let live_modalities: Option<Vec<String>> = m
                        .get("modalities")
                        .and_then(|mod_val| mod_val.get("input"))
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(Value::as_str)
                                .map(str::to_string)
                                .collect()
                        });
                    let live_variants: Vec<String> = m
                        .get("variants")
                        .and_then(Value::as_object)
                        .map(|obj| obj.keys().cloned().collect())
                        .unwrap_or_default();
                    let (supported_levels, default_level) = model_level_capabilities(
                        ProviderKind::OpenCodeFree,
                        &id,
                        live_reasoning,
                        (!live_variants.is_empty()).then_some(live_variants.as_slice()),
                    );
                    let (attachment, reasoning, modalities, tool_call) = infer_model_capabilities(
                        &id,
                        live_attachment,
                        live_reasoning,
                        live_modalities,
                        live_tool_call,
                    );
                    let live_limit: Option<ModelLimitInfo> = m
                        .get("limit")
                        .and_then(|lim_val| serde_json::from_value(lim_val.clone()).ok());
                    let (limit, context_length, max_output_tokens) =
                        infer_model_limits(&id, live_limit);
                    let display_name = m
                        .get("name")
                        .and_then(Value::as_str)
                        .filter(|s| !s.trim().is_empty())
                        .map(str::to_string)
                        .unwrap_or_else(|| display_name_for_model(ProviderKind::OpenCodeFree, &id));
                    filtered.push(OpenAiModelEntry {
                        id,
                        object: "model",
                        created: created_sec,
                        owned_by: "opencode".to_string(),
                        display_name,
                        supported_levels,
                        default_level,
                        attachment,
                        reasoning,
                        modalities,
                        tool_call,
                        limit,
                        context_length,
                        max_output_tokens,
                        is_overridden: false,
                    });
                }
            }
        }

        if !filtered.is_empty() {
            let mut guard = self.live_free.lock().unwrap();
            *guard = Some((now + CACHE_TTL_MS, filtered.clone()));
        }
        filtered
    }

    async fn get_or_fetch_live_ovh(
        &self,
        mihomo: Option<&Arc<MihomoController>>,
        now: i64,
    ) -> Vec<OpenAiModelEntry> {
        {
            let guard = self.live_ovh.lock().unwrap();
            if let Some((expires_at, cached)) = guard.as_ref()
                && now < *expires_at
            {
                return cached.clone();
            }
        }

        // Try via mihomo relay first, then fall back to reqwest direct
        let mut json_opt: Option<Value> = None;
        if let Some(ctl) = mihomo {
            let resp = ctl
                .relay(RelayRequest {
                    target_url: OVH_MODELS_URL.to_string(),
                    proxy_name: "DIRECT".to_string(),
                    method: "GET".to_string(),
                    fingerprint: "opencode".to_string(),
                    timeout_ms: 8000,
                    upstream_authorization: None,
                    fresh_connection: false,
                    headers: vec![("Accept".into(), "application/json".into())],
                    body: Bytes::new(),
                })
                .await;
            if let Ok(r) = resp && r.status().is_success() {
                json_opt = r.json::<Value>().await.ok();
            }
        }

        if json_opt.is_none() {
            static OVH_CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
            let client = OVH_CLIENT.get_or_init(|| {
                reqwest::Client::builder()
                    .timeout(std::time::Duration::from_millis(6000))
                    .build()
                    .expect("build ovh catalog reqwest client")
            });
            if let Ok(r) = client.get(OVH_MODELS_URL).send().await
                && r.status().is_success()
            {
                json_opt = r.json::<Value>().await.ok();
            }
        }

        let Some(json) = json_opt else {
            return Vec::new();
        };

        let created_sec = now / 1000;
        let mut entries = Vec::new();
        if let Some(arr) = json.get("data").and_then(Value::as_array) {
            for m in arr {
                let id = m.get("id").and_then(Value::as_str).unwrap_or("").trim();
                if id.is_empty() {
                    continue;
                }
                let max_completion_tokens = m
                    .get("max_completion_tokens")
                    .and_then(Value::as_i64)
                    .unwrap_or(0);
                let context_length = m
                    .get("context_length")
                    .and_then(Value::as_i64)
                    .unwrap_or(0);
                let is_whisper = id.to_ascii_lowercase().contains("whisper");

                // Only include chat completion models and speech-to-text models
                if max_completion_tokens == 0 && !is_whisper {
                    continue;
                }

                let prefixed_id = format!("ovh/{}", id);
                let (attachment, reasoning, modalities, tool_call) =
                    infer_model_capabilities(&prefixed_id, None, None, None, None);
                let (supported_levels, default_level) = model_level_capabilities(
                    ProviderKind::Ovh,
                    id,
                    reasoning,
                    None,
                );

                let live_limit = if context_length > 0 || max_completion_tokens > 0 {
                    Some(ModelLimitInfo {
                        context: (context_length > 0).then_some(context_length),
                        input: None,
                        output: (max_completion_tokens > 0).then_some(max_completion_tokens),
                    })
                } else {
                    None
                };

                let (limit, ctx, out) = infer_model_limits(&prefixed_id, live_limit);
                let display_name = display_name_for_model(ProviderKind::Ovh, id);

                entries.push(OpenAiModelEntry {
                    id: prefixed_id,
                    object: "model",
                    created: created_sec,
                    owned_by: "ovh".to_string(),
                    display_name,
                    supported_levels,
                    default_level,
                    attachment,
                    reasoning,
                    modalities,
                    tool_call,
                    limit,
                    context_length: ctx,
                    max_output_tokens: out,
                    is_overridden: false,
                });
            }
        }

        if !entries.is_empty() {
            let mut guard = self.live_ovh.lock().unwrap();
            *guard = Some((now + CACHE_TTL_MS, entries.clone()));
        }

        entries
    }

    async fn get_or_fetch_live_kilocode(
        &self,
        mihomo: Option<&Arc<MihomoController>>,
        now: i64,
    ) -> Vec<OpenAiModelEntry> {
        {
            let guard = self.live_kilocode.lock().unwrap();
            if let Some((expires_at, cached)) = guard.as_ref()
                && now < *expires_at
            {
                return cached.clone();
            }
        }

        let mut json_opt: Option<Value> = None;
        if let Some(ctl) = mihomo {
            let resp = ctl
                .relay(RelayRequest {
                    target_url: KILOCODE_MODELS_URL.to_string(),
                    proxy_name: "DIRECT".to_string(),
                    method: "GET".to_string(),
                    fingerprint: "opencode".to_string(),
                    timeout_ms: 8000,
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
            if let Ok(r) = resp
                && r.status().is_success()
            {
                json_opt = r.json::<Value>().await.ok();
            }
        }

        if json_opt.is_none() {
            static KILOCODE_CLIENT: std::sync::OnceLock<reqwest::Client> =
                std::sync::OnceLock::new();
            let client = KILOCODE_CLIENT.get_or_init(|| {
                reqwest::Client::builder()
                    .timeout(std::time::Duration::from_millis(6000))
                    .build()
                    .expect("build kilocode catalog reqwest client")
            });
            if let Ok(r) = client
                .get(KILOCODE_MODELS_URL)
                .header("Authorization", "Bearer anonymous")
                .header("User-Agent", "opencode-kilo-provider")
                .header("X-KILOCODE-EDITORNAME", "Kilo CLI")
                .header("Accept", "application/json")
                .send()
                .await
                && r.status().is_success()
            {
                json_opt = r.json::<Value>().await.ok();
            }
        }

        let Some(json) = json_opt else {
            return Vec::new();
        };

        let created_sec = now / 1000;
        let mut entries = Vec::new();
        if let Some(arr) = json.get("data").and_then(Value::as_array) {
            for m in arr {
                let id = m.get("id").and_then(Value::as_str).unwrap_or("").trim();
                if id.is_empty() || !is_kilocode_anonymous_model_id(id) {
                    continue;
                }
                let context_length = m
                    .get("context_length")
                    .and_then(Value::as_i64)
                    .unwrap_or(0);
                let max_completion_tokens = m
                    .get("top_provider")
                    .and_then(|t| t.get("max_completion_tokens"))
                    .and_then(Value::as_i64)
                    .or_else(|| m.get("max_completion_tokens").and_then(Value::as_i64))
                    .unwrap_or(0);

                let prefixed_id = format!("kilocode/{id}");
                let (attachment, reasoning, modalities, tool_call) =
                    infer_model_capabilities(&prefixed_id, None, None, None, None);
                let (supported_levels, default_level) =
                    model_level_capabilities(ProviderKind::KiloCode, id, reasoning, None);

                let live_limit = if context_length > 0 || max_completion_tokens > 0 {
                    Some(ModelLimitInfo {
                        context: (context_length > 0).then_some(context_length),
                        input: None,
                        output: (max_completion_tokens > 0).then_some(max_completion_tokens),
                    })
                } else {
                    None
                };

                let (limit, ctx, out) = infer_model_limits(&prefixed_id, live_limit);
                let display_name = m
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| display_name_for_model(ProviderKind::KiloCode, id));

                entries.push(OpenAiModelEntry {
                    id: prefixed_id,
                    object: "model",
                    created: created_sec,
                    owned_by: "kilocode".to_string(),
                    display_name,
                    supported_levels,
                    default_level,
                    attachment,
                    reasoning,
                    modalities,
                    tool_call,
                    limit,
                    context_length: ctx,
                    max_output_tokens: out,
                    is_overridden: false,
                });
            }
        }

        if !entries.is_empty() {
            let mut guard = self.live_kilocode.lock().unwrap();
            *guard = Some((now + CACHE_TTL_MS, entries.clone()));
        }

        entries
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str, ctx: i64, out: i64) -> OpenAiModelEntry {
        OpenAiModelEntry {
            id: id.to_string(),
            object: "model",
            created: 0,
            owned_by: "opencode".to_string(),
            display_name: id.to_string(),
            supported_levels: Vec::new(),
            default_level: None,
            attachment: None,
            reasoning: None,
            tool_call: None,
            modalities: None,
            limit: Some(ModelLimitInfo {
                context: Some(ctx),
                input: Some(ctx),
                output: Some(out),
            }),
            context_length: Some(ctx),
            max_output_tokens: Some(out),
            is_overridden: false,
        }
    }

    #[test]
    fn combo_member_limits_resolve_prefixed_and_thinking_suffixed_specs() {
        let entries = vec![
            entry("subq-savant-1.4-free", 4_194_304, 4_194_304),
            entry("deepseek-v4.1-flash-free", 338_000, 32_000),
        ];

        assert_eq!(
            resolve_member_limits(&entries, "oc/subq-savant-1.4-free(max)"),
            Some((Some(4_194_304), Some(4_194_304)))
        );
        assert_eq!(
            resolve_member_limits(&entries, "oc/deepseek-v4.1-flash-free(max)"),
            Some((Some(338_000), Some(32_000)))
        );
        assert_eq!(resolve_member_limits(&entries, "oc/unknown-model(max)"), None);

        let combo_ctx = [
            "oc/deepseek-v4.1-flash-free(max)",
            "oc/subq-savant-1.4-free(max)",
        ]
        .iter()
        .filter_map(|spec| resolve_member_limits(&entries, spec).and_then(|(ctx, _)| ctx))
        .min();
        assert_eq!(combo_ctx, Some(338_000));
    }
}
