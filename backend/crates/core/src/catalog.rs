use serde::Serialize;

use crate::models::{ProviderKind, WireFormat};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedModel {
    pub raw: String,
    pub provider_hint: Option<ProviderKind>,
    pub model_id: String,
    pub reasoning_effort: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CatalogModel {
    pub id: &'static str,
    pub name: &'static str,
    pub provider: ProviderKind,
    pub target_format: WireFormat,
    pub supported_formats: &'static [WireFormat],
}

pub fn strip_thinking_suffix(raw: &str) -> (&str, Option<String>) {
    let trimmed = raw.trim();
    if trimmed.ends_with(')')
        && let Some(open) = trimmed.rfind('(')
    {
        let inner = trimmed[open + 1..trimmed.len() - 1].trim();
        let base = trimmed[..open].trim();
        if !base.is_empty() && !inner.is_empty() && !inner.contains('(') {
            return (base, Some(inner.to_ascii_lowercase()));
        }
    }
    (trimmed, None)
}

pub fn parse_model_spec(raw: &str) -> ParsedModel {
    let (without_effort, reasoning_effort) = strip_thinking_suffix(raw);
    if let Some((prefix, rest)) = without_effort.split_once('/')
        && let Some(provider) = ProviderKind::from_prefix(prefix)
    {
        let model_id = rest.trim();
        if !model_id.is_empty() {
            return ParsedModel {
                raw: raw.trim().to_string(),
                provider_hint: Some(provider),
                model_id: model_id.to_string(),
                reasoning_effort,
            };
        }
    }

    ParsedModel {
        raw: raw.trim().to_string(),
        provider_hint: None,
        model_id: without_effort.to_string(),
        reasoning_effort,
    }
}

pub fn base_model_id(raw: &str) -> &str {
    let (without_effort, _) = strip_thinking_suffix(raw);
    if let Some((prefix, rest)) = without_effort.split_once('/')
        && ProviderKind::from_prefix(prefix).is_some()
        && !rest.trim().is_empty()
    {
        return rest.trim();
    }
    without_effort
}

pub fn is_opencode_free_tier_model(model_id: &str) -> bool {
    let base = base_model_id(model_id).to_ascii_lowercase();
    base.ends_with("-free") || base == "big-pickle" || base == "union-alpha"
}

pub fn is_muse_spark_model(model_id: &str) -> bool {
    let base = base_model_id(model_id).to_ascii_lowercase();
    base == "muse-spark"
        || base.starts_with("muse-spark-")
        || base.starts_with("muse_spark")
        || base.starts_with("musespark")
}

/// Returns `true` if an upstream/catalog Antigravity key is an internal IDE model,
/// disabled placeholder, non-chat image/sonar submodel, or retired model that must
/// never be surfaced in the Provider catalog or Quota Tracker.
pub fn is_excluded_antigravity_model_key(raw_id: &str) -> bool {
    let k = base_model_id(raw_id).trim().to_ascii_lowercase();
    if k.is_empty() {
        return true;
    }
    k.starts_with("tab_")
        || k.starts_with("chat_")
        || k.starts_with("rev")
        || k.starts_with("orchestrator-")
        || k.ends_with("-disabled")
        || k.ends_with("-sonar")
        || k.ends_with("-image")
        || k.contains("_preview")
        || k.starts_with("gemini-3.7-")
        || k.starts_with("gemini-3.6-")
        || k.starts_with("gemini-3.1-pro")
        || k.starts_with("gemini-2.5-pro")
        || k == "gemini-pro-agent"
}

pub const THINKING_LEVEL_NAMES: &[&str] = &[
    "auto", "none", "minimal", "low", "medium", "high", "xhigh", "max",
];

/// Returns `(supported_levels, default_level)` for any catalog model.
/// Uses the exact same canonical level vocabulary as the OpenCode Thinking Level control
/// (`auto`, `none`, `minimal`, `low`, `medium`, `high`, `xhigh`, `max`).
pub fn model_level_capabilities(
    provider: ProviderKind,
    model_id: &str,
    live_reasoning: Option<bool>,
    live_variants: Option<&[String]>,
) -> (Vec<String>, Option<String>) {
    let base = base_model_id(model_id).trim().to_ascii_lowercase();
    match provider {
        ProviderKind::Antigravity => {
            let (canon, _) = canonical_antigravity_model(&base);
            match canon.as_str() {
                "gemini-4-carbon" => (
                    vec!["low".into(), "medium".into(), "high".into()],
                    Some("high".into()),
                ),
                "gemini-4-neon" => (
                    vec!["low".into(), "medium".into(), "high".into(), "xhigh".into()],
                    Some("high".into()),
                ),
                "gemini-4-hydrogen" => (
                    vec!["low".into(), "medium".into(), "high".into(), "xhigh".into()],
                    Some("medium".into()),
                ),
                "gemini-4-argon" | "gemini-3.8-flash" | "claude-opus-5-5" | "claude-sonnet-5-5" => (
                    vec!["low".into(), "medium".into(), "high".into()],
                    Some("medium".into()),
                ),
                "gemini-2.5-flash" => (
                    vec!["none".into(), "high".into()],
                    Some("none".into()),
                ),
                _ => (Vec::new(), None),
            }
        }
        ProviderKind::OpenCodeFree => {
            if live_reasoning == Some(false) {
                return (Vec::new(), None);
            }
            if let Some(variants) = live_variants
                && !variants.is_empty()
            {
                let mut levels = vec!["auto".to_string()];
                for v in variants {
                    let norm = v.trim().to_ascii_lowercase();
                    if !norm.is_empty() && !levels.contains(&norm) {
                        levels.push(norm);
                    }
                }
                if levels.len() > 1 {
                    return (levels, Some("auto".to_string()));
                }
            }
            (
                THINKING_LEVEL_NAMES.iter().map(|s| (*s).to_string()).collect(),
                Some("auto".to_string()),
            )
        }
        ProviderKind::Ovh => {
            if live_reasoning == Some(false) {
                return (Vec::new(), None);
            }
            let is_reasoning = live_reasoning == Some(true)
                || {
                    let lower = base.to_ascii_lowercase();
                    lower.contains("deepseek")
                        || lower.contains("thinking")
                        || lower.contains("reason")
                        || lower.contains("r1")
                        || lower.contains("qwq")
                        || lower.contains("o1")
                        || lower.contains("o3")
                        || lower.contains("qwen3.8")
                        || lower.contains("qwen3.6")
                        || lower.contains("qwen3.5")
                        || lower.contains("gemma-4")
                        || lower.contains("gpt-oss-120b")
                };
            if is_reasoning {
                (
                    THINKING_LEVEL_NAMES.iter().map(|s| (*s).to_string()).collect(),
                    Some("auto".to_string()),
                )
            } else {
                (Vec::new(), None)
            }
        }
        ProviderKind::KiloCode => {
            if live_reasoning == Some(false) {
                return (Vec::new(), None);
            }
            let lower = base.to_ascii_lowercase();
            let is_reasoning = live_reasoning == Some(true)
                || lower.contains("deepseek")
                || lower.contains("flint")
                || lower.contains("intellect")
                || lower.contains("reason")
                || lower.contains("thinking")
                || lower.contains("nemotron")
                || lower.contains("r1")
                || lower.contains("qwq")
                || lower.contains("o1")
                || lower.contains("o3")
                || lower.contains("gemma-4");
            if is_reasoning {
                (
                    THINKING_LEVEL_NAMES.iter().map(|s| (*s).to_string()).collect(),
                    Some("auto".to_string()),
                )
            } else {
                (Vec::new(), None)
            }
        }
        ProviderKind::OpenAi => {
            if live_reasoning == Some(false) {
                return (Vec::new(), None);
            }
            let lower = base.to_ascii_lowercase();
            let is_reasoning = live_reasoning == Some(true)
                || lower.starts_with("o1")
                || lower.starts_with("o3")
                || lower.starts_with("o4")
                || lower.starts_with("gpt-5");
            if is_reasoning {
                (
                    vec!["auto".into(), "none".into(), "low".into(), "medium".into(), "high".into()],
                    Some("auto".into()),
                )
            } else {
                (Vec::new(), None)
            }
        }
        ProviderKind::Codex => {
            if live_reasoning == Some(false) || base.contains("image") || base == "transcribe" {
                return (Vec::new(), None);
            }
            if base.starts_with("gpt-6.1") || base.starts_with("gpt-6-sol") || base.starts_with("gpt-6-luna") {
                (
                    vec!["auto".into(), "low".into(), "medium".into(), "high".into(), "xhigh".into(), "max".into()],
                    Some("auto".into()),
                )
            } else {
                (
                    vec!["auto".into(), "none".into(), "low".into(), "medium".into(), "high".into()],
                    Some("auto".into()),
                )
            }
        }
        ProviderKind::Freebuff => {
            if live_reasoning == Some(false) {
                return (Vec::new(), None);
            }
            let (canon, _) = canonical_freebuff_model(&base);
            match canon.as_str() {
                "deepseek-v4-flash" => (
                    vec!["auto".into(), "low".into(), "high".into(), "max".into()],
                    Some("auto".into()),
                ),
                "fbc-deepseek-flash" => (
                    vec!["auto".into(), "low".into(), "high".into()],
                    Some("auto".into()),
                ),
                "openai-gpt-6-luna" => (
                    vec!["auto".into(), "low".into(), "medium".into(), "high".into(), "xhigh".into()],
                    Some("auto".into()),
                ),
                "openai-gpt-6.1-terra"
                | "meta-muse-spark-1.3-contributor"
                | "fbc-claude-haiku-5.5-100k"
                | "fbc-muse-ember" => (
                    vec!["auto".into(), "low".into(), "medium".into(), "high".into()],
                    Some("auto".into()),
                ),
                _ => (Vec::new(), None),
            }
        }
        ProviderKind::Freecode => {
            if live_reasoning == Some(false) {
                return (Vec::new(), None);
            }
            (Vec::new(), None)
        }
    }
}

/// Human-friendly display name for a model ID across OpenCode Free, Antigravity, OVHcloud, and OpenAI.
pub fn display_name_for_model(provider: ProviderKind, model_id: &str) -> String {
    let base = base_model_id(model_id);
    if provider == ProviderKind::Antigravity {
        let (_, name) = canonical_antigravity_model(base);
        return name;
    }
    if provider == ProviderKind::OpenAi {
        for m in OPENAI_MODELS {
            if m.id.eq_ignore_ascii_case(base) {
                return m.name.to_string();
            }
        }
    }
    if provider == ProviderKind::Codex {
        let (_, name) = canonical_codex_model(base);
        return name;
    }
    if provider == ProviderKind::Freebuff {
        let (_, name) = canonical_freebuff_model(base);
        return name;
    }
    if provider == ProviderKind::Freecode {
        let (_, name) = canonical_freecode_model(base);
        return name;
    }
    if provider == ProviderKind::Ovh {
        for m in OVH_MODELS {
            if m.id.eq_ignore_ascii_case(base) {
                return m.name.to_string();
            }
        }
    }
    if provider == ProviderKind::KiloCode {
        for m in KILOCODE_MODELS {
            if m.id.eq_ignore_ascii_case(base) {
                return m.name.to_string();
            }
        }
    }
    for m in OPENCODE_FREE_MODELS {
        if m.id.eq_ignore_ascii_case(base) {
            return m.name.to_string();
        }
    }
    base.to_string()
}

/// Merges same-model Antigravity variants (such as `-high`, `-medium`, `-low`, `-tiered`,
/// `-thinking` on base Gemini/Claude/GPT families) into a single canonical `(model_id, display_name)`.
pub fn canonical_antigravity_model(raw_id: &str) -> (String, String) {
    let clean = base_model_id(raw_id).trim().to_ascii_lowercase();
    if clean == "carbon" || clean.starts_with("gemini-4-carbon") {
        return ("gemini-4-carbon".to_string(), "Gemini 4 Carbon".to_string());
    }
    if clean == "neon" || clean.starts_with("gemini-4-neon") {
        return ("gemini-4-neon".to_string(), "Gemini 4 Neon".to_string());
    }
    if clean == "argon" || clean.starts_with("gemini-4-argon") {
        return ("gemini-4-argon".to_string(), "Gemini 4 Argon".to_string());
    }
    if clean == "hydrogen" || clean.starts_with("gemini-4-hydrogen") {
        return (
            "gemini-4-hydrogen".to_string(),
            "Gemini 4 Hydrogen".to_string(),
        );
    }
    if clean.starts_with("orchestrator-carbon") {
        return (
            "orchestrator-carbon".to_string(),
            "Orchestrator (Carbon)".to_string(),
        );
    }
    if clean.starts_with("orchestrator-argon") {
        return (
            "orchestrator-argon".to_string(),
            "Orchestrator (Argon)".to_string(),
        );
    }
    if clean.starts_with("gemini-3.8-flash") {
        return (
            "gemini-3.8-flash".to_string(),
            "Gemini 3.8 Flash".to_string(),
        );
    }
    if clean.starts_with("claude-opus-5-5") || clean.starts_with("claude-opus-5.5") {
        return (
            "claude-opus-5-5".to_string(),
            "Claude Opus 5.5".to_string(),
        );
    }
    if clean.starts_with("claude-sonnet-5-5") || clean.starts_with("claude-sonnet-5.5") {
        return (
            "claude-sonnet-5-5".to_string(),
            "Claude Sonnet 5.5".to_string(),
        );
    }
    if clean.starts_with("claude-sonnet-4-6") || clean.starts_with("claude-sonnet-4.6") {
        return (
            "claude-sonnet-4-6".to_string(),
            "Claude Sonnet 4.6".to_string(),
        );
    }
    if clean.starts_with("claude-opus-4-6") || clean.starts_with("claude-opus-4.6") {
        return (
            "claude-opus-4-6-thinking".to_string(),
            "Claude Opus 4.6".to_string(),
        );
    }
    if clean.starts_with("gpt-oss-120b") {
        return (
            "gpt-oss-120b-medium".to_string(),
            "GPT-OSS 120B".to_string(),
        );
    }
    if clean.starts_with("gemini-3.5-flash-lite") {
        return (
            "gemini-3.5-flash-lite".to_string(),
            "Gemini 3.5 Flash Lite".to_string(),
        );
    }
    if clean.starts_with("gemini-3.1-flash-lite") {
        return (
            "gemini-3.1-flash-lite".to_string(),
            "Gemini 3.1 Flash Lite".to_string(),
        );
    }
    if clean.starts_with("gemini-3-flash") {
        return ("gemini-3-flash".to_string(), "Gemini 3 Flash".to_string());
    }
    if clean.starts_with("gemini-2.5-pro") {
        return ("gemini-2.5-pro".to_string(), "Gemini 2.5 Pro".to_string());
    }
    if clean.starts_with("gemini-2.5-flash-lite") {
        return (
            "gemini-2.5-flash-lite".to_string(),
            "Gemini 2.5 Flash Lite".to_string(),
        );
    }
    if clean.starts_with("gemini-2.5-flash") {
        return (
            "gemini-2.5-flash".to_string(),
            "Gemini 2.5 Flash".to_string(),
        );
    }

    // Generic fallback: strip trailing effort/tier suffixes iteratively (handles compound suffixes)
    let mut base = clean.as_str();
    loop {
        let mut changed = false;
        for suffix in [
            "-high",
            "-medium",
            "-low",
            "-minimal",
            "-xhigh",
            "-max",
            "-tiered",
            "-thinking",
        ] {
            if let Some(stripped) = base.strip_suffix(suffix)
                && !stripped.is_empty()
            {
                base = stripped;
                changed = true;
                break;
            }
        }
        if !changed {
            break;
        }
    }
    let title = base
        .split('-')
        .map(|part| {
            let mut chars = part.chars();
            match chars.next() {
                None => String::new(),
                Some(f) => f.to_uppercase().collect::<String>() + chars.as_str(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ");
    (base.to_string(), title)
}

/// Human-friendly short model name used for fail-fast quota errors (e.g. `"No quota for Argon."`).
pub fn antigravity_quota_short_name(raw_id: &str) -> String {
    let clean = base_model_id(raw_id).trim().to_ascii_lowercase();
    if clean == "argon" || clean.starts_with("gemini-4-argon") {
        return "Argon".to_string();
    }
    if clean == "carbon" || clean.starts_with("gemini-4-carbon") {
        return "Carbon".to_string();
    }
    if clean == "hydrogen" || clean.starts_with("gemini-4-hydrogen") {
        return "Hydrogen".to_string();
    }
    if clean == "neon" || clean.starts_with("gemini-4-neon") {
        return "Neon".to_string();
    }
    let (_, display) = canonical_antigravity_model(&clean);
    display
}

pub fn is_antigravity_model(model_id: &str) -> bool {
    let base = base_model_id(model_id).to_ascii_lowercase();
    if is_opencode_free_tier_model(&base) {
        return false;
    }
    let (canon, _) = canonical_antigravity_model(&base);
    ANTIGRAVITY_MODELS.iter().any(|m| m.id == canon || m.id == base)
        || matches!(base.as_str(), "argon" | "carbon" | "hydrogen" | "neon")
        || base.starts_with("gemini-4-")
        || base.starts_with("gemini-3.")
        || base.starts_with("gemini-3-")
        || base.starts_with("gemini-2.5-")
        || base == "gemini-pro-agent"
        || base.starts_with("orchestrator-")
        || base.starts_with("claude-sonnet-4")
        || base.starts_with("claude-opus-4")
        || base.starts_with("claude-sonnet-5")
        || base.starts_with("claude-opus-5")
        || base.starts_with("gpt-oss-120b")
}

pub fn is_ovh_model(model_id: &str) -> bool {
    let base = base_model_id(model_id).to_ascii_lowercase();
    OVH_MODELS.iter().any(|m| m.id.to_ascii_lowercase() == base)
}

/// Anonymous KiloCode gateway accepts models whose id ends with `free` or starts
/// with `stealth`. Used when filtering the live `/models` response.
pub fn is_kilocode_anonymous_model_id(model_id: &str) -> bool {
    let id = model_id.trim().to_ascii_lowercase();
    id.ends_with("free") || id.starts_with("stealth")
}

pub fn is_kilocode_model(model_id: &str) -> bool {
    let base = base_model_id(model_id).to_ascii_lowercase();
    let stripped = base
        .strip_prefix("kilocode/")
        .or_else(|| base.strip_prefix("kilo/"))
        .unwrap_or(&base);
    KILOCODE_MODELS
        .iter()
        .any(|m| m.id.eq_ignore_ascii_case(stripped))
        || stripped.ends_with(":free")
        || stripped.ends_with("/free")
        || stripped.starts_with("stealth/")
        || stripped.starts_with("kilo-auto/")
}

/// Merges Codex model variants and aliases into a canonical `(model_id, display_name)`.
pub fn canonical_codex_model(raw_id: &str) -> (String, String) {
    let clean = base_model_id(raw_id).trim().to_ascii_lowercase();
    let stripped = clean.strip_prefix("codex/").unwrap_or(&clean);
    let stripped = stripped.strip_prefix("openai/").unwrap_or(stripped);

    for m in CODEX_MODELS {
        if m.id.eq_ignore_ascii_case(stripped) {
            return (m.id.to_string(), m.name.to_string());
        }
    }

    if stripped.starts_with("gpt-6.1-sol") || stripped == "gpt-6.1" {
        return ("gpt-6.1-sol".to_string(), "GPT 6.1 Sol".to_string());
    }
    if stripped.starts_with("gpt-6.1-terra") {
        return ("gpt-6.1-terra".to_string(), "GPT 6.1 Terra".to_string());
    }
    if stripped.starts_with("gpt-6-astra")
        || stripped == "gpt-6"
        || stripped == "gpt-6.0"
        || stripped == "astra"
    {
        return ("gpt-6-astra".to_string(), "GPT 6.0 Astra".to_string());
    }
    if stripped.starts_with("gpt-6-sol") || stripped == "sol" {
        return ("gpt-6.1-sol".to_string(), "GPT 6.1 Sol".to_string());
    }
    if stripped.starts_with("gpt-6-luna") || stripped == "luna" {
        return ("gpt-6-luna".to_string(), "GPT 6.0 Luna".to_string());
    }
    if stripped.starts_with("gpt-5.6-sol")
        || stripped == "gpt-5.6"
        || stripped == "gpt-5"
    {
        return ("gpt-5.6-sol".to_string(), "GPT 5.6 Sol".to_string());
    }
    if stripped.starts_with("gpt-5.6-terra") || stripped == "terra" {
        return ("gpt-5.6-terra".to_string(), "GPT 5.6 Terra".to_string());
    }
    if stripped.starts_with("gpt-5.6-luna") {
        return ("gpt-5.6-luna".to_string(), "GPT 5.6 Luna".to_string());
    }
    if stripped.contains("reserve") {
        return ("gpt-reserve".to_string(), "GPT Reserve".to_string());
    }
    if stripped.contains("review") {
        return ("codex-auto-review".to_string(), "Codex Auto Review".to_string());
    }

    (stripped.to_string(), stripped.to_string())
}

/// Freebuff model routes: `(canonical_id, upstream_model, upstream_agent_id)`.
/// Mirrors OmniRoute PR #20655's 13-model fallback catalog. At runtime the
/// executor resolves human model IDs to opaque `fbm1.*` handles via
/// `GET /api/v1/freebuff/models` (`legacyDigests`).
pub static FREEBUFF_MODEL_ROUTES: &[(&str, &str, &str)] = &[
    ("deepseek-v4-flash", "deepseek/deepseek-v4-flash", "base3-free-catalog"),
    ("fbc-deepseek-flash", "fbc/deepseek-flash", "base3-free-catalog"),
    ("fbc-deepseek-flash-slow", "fbc/deepseek-flash-slow", "base3-free-catalog"),
    ("upstage-solar-mini4", "upstage/solar-mini4", "base3-free-catalog"),
    ("upstage-solar-pro4", "upstage/solar-pro4", "base3-free-catalog"),
    ("fbc-glyph-cluster", "fbc/glyph-cluster", "base3-free-catalog"),
    ("fbc-nemotron-3.5-lightning", "fbc/nemotron-3.5-lightning", "base3-free-catalog"),
    ("fbc-beam-free", "fbc/beam-free", "base3-free-catalog"),
    ("openai-gpt-6-luna", "openai/gpt-6-luna", "base3-free-catalog"),
    ("openai-gpt-6.1-terra", "openai/gpt-6.1-terra", "base3-free-catalog"),
    ("meta-muse-spark-1.3-contributor", "meta/muse-spark-1.3-contributor", "base3-free-catalog"),
    ("fbc-claude-haiku-5.5-100k", "fbc/claude-haiku-5.5-100k", "base3-free-catalog"),
    ("fbc-muse-ember", "fbc/muse-ember", "base3-free-catalog"),
];

pub static FREEBUFF_MODELS: &[CatalogModel] = &[
    CatalogModel {
        id: "deepseek-v4-flash",
        name: "DeepSeek V4.1 Flash Fast",
        provider: ProviderKind::Freebuff,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat],
    },
    CatalogModel {
        id: "fbc-deepseek-flash",
        name: "DeepSeek V4.1 Flash",
        provider: ProviderKind::Freebuff,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat],
    },
    CatalogModel {
        id: "fbc-deepseek-flash-slow",
        name: "DeepSeek V4.1 Flash Slow",
        provider: ProviderKind::Freebuff,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat],
    },
    CatalogModel {
        id: "upstage-solar-mini4",
        name: "Solar Mini 4",
        provider: ProviderKind::Freebuff,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat],
    },
    CatalogModel {
        id: "upstage-solar-pro4",
        name: "Solar Pro 4",
        provider: ProviderKind::Freebuff,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat],
    },
    CatalogModel {
        id: "fbc-glyph-cluster",
        name: "Glyph Cluster",
        provider: ProviderKind::Freebuff,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat],
    },
    CatalogModel {
        id: "fbc-nemotron-3.5-lightning",
        name: "Nemotron 3.5 Lightning",
        provider: ProviderKind::Freebuff,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat],
    },
    CatalogModel {
        id: "fbc-beam-free",
        name: "Beam 1.0",
        provider: ProviderKind::Freebuff,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat],
    },
    CatalogModel {
        id: "openai-gpt-6-luna",
        name: "GPT-6 Luna",
        provider: ProviderKind::Freebuff,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat],
    },
    CatalogModel {
        id: "openai-gpt-6.1-terra",
        name: "GPT-6.1 Terra",
        provider: ProviderKind::Freebuff,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat],
    },
    CatalogModel {
        id: "meta-muse-spark-1.3-contributor",
        name: "Muse Spark 1.3",
        provider: ProviderKind::Freebuff,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat],
    },
    CatalogModel {
        id: "fbc-claude-haiku-5.5-100k",
        name: "Claude Haiku 5.5",
        provider: ProviderKind::Freebuff,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat],
    },
    CatalogModel {
        id: "fbc-muse-ember",
        name: "Muse Ember",
        provider: ProviderKind::Freebuff,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat],
    },
];

/// Returns `(context_length, supports_vision)` for a canonical Freebuff model ID,
/// mirroring OmniRoute PR #20655's registry metadata.
pub fn freebuff_model_metadata(canonical_id: &str) -> Option<(u64, bool)> {
    let (canon, _) = canonical_freebuff_model(canonical_id);
    match canon.as_str() {
        "deepseek-v4-flash" => Some((1_048_576, false)),
        "fbc-deepseek-flash" => Some((1_048_576, false)),
        "fbc-deepseek-flash-slow" => Some((131_072, false)),
        "upstage-solar-mini4" => Some((500_000, false)),
        "upstage-solar-pro4" => Some((500_000, false)),
        "fbc-glyph-cluster" => Some((256_000, false)),
        "fbc-nemotron-3.5-lightning" => Some((256_000, false)),
        "fbc-beam-free" => Some((256_000, false)),
        "openai-gpt-6-luna" => Some((1_000_000, true)),
        "openai-gpt-6.1-terra" => Some((1_000_000, true)),
        "meta-muse-spark-1.3-contributor" => Some((1_000_000, false)),
        "fbc-claude-haiku-5.5-100k" => Some((100_000, true)),
        "fbc-muse-ember" => Some((100_000, false)),
        _ => None,
    }
}

/// Merges Freebuff model aliases into a canonical `(model_id, display_name)`.
pub fn canonical_freebuff_model(raw_id: &str) -> (String, String) {
    let clean = base_model_id(raw_id).trim().to_ascii_lowercase();
    let stripped = clean
        .strip_prefix("freebuff/")
        .or_else(|| clean.strip_prefix("fb/"))
        .unwrap_or(&clean);
    for m in FREEBUFF_MODELS {
        if m.id.eq_ignore_ascii_case(stripped) {
            return (m.id.to_string(), m.name.to_string());
        }
    }
    for (canonical, upstream, _) in FREEBUFF_MODEL_ROUTES {
        if upstream.eq_ignore_ascii_case(stripped) {
            if let Some(m) = FREEBUFF_MODELS.iter().find(|m| m.id == *canonical) {
                return (m.id.to_string(), m.name.to_string());
            }
        }
    }
    let short_alias = match stripped {
        "deepseek-flash" => Some("fbc-deepseek-flash"),
        "deepseek-flash-slow" => Some("fbc-deepseek-flash-slow"),
        "solar-mini4" => Some("upstage-solar-mini4"),
        "solar-pro4" => Some("upstage-solar-pro4"),
        "glyph-cluster" => Some("fbc-glyph-cluster"),
        "nemotron-3.5-lightning" => Some("fbc-nemotron-3.5-lightning"),
        "beam-free" => Some("fbc-beam-free"),
        "gpt-6-luna" => Some("openai-gpt-6-luna"),
        "gpt-6.1-terra" => Some("openai-gpt-6.1-terra"),
        "muse-spark-1.3-contributor" => Some("meta-muse-spark-1.3-contributor"),
        "claude-haiku-5.5-100k" => Some("fbc-claude-haiku-5.5-100k"),
        "muse-ember" => Some("fbc-muse-ember"),
        _ => None,
    };
    if let Some(canonical) = short_alias {
        if let Some(m) = FREEBUFF_MODELS.iter().find(|m| m.id == canonical) {
            return (m.id.to_string(), m.name.to_string());
        }
    }
    (stripped.to_string(), stripped.to_string())
}

pub fn is_freebuff_model(model_id: &str) -> bool {
    let clean = base_model_id(model_id).trim().to_ascii_lowercase();
    if clean.starts_with("fbc/")
        || clean.starts_with("upstage/")
        || clean.starts_with("fbm1.")
    {
        return true;
    }
    FREEBUFF_MODEL_ROUTES
        .iter()
        .any(|(canonical, upstream, _)| {
            clean.eq_ignore_ascii_case(canonical) || clean.eq_ignore_ascii_case(upstream)
        })
}

/// Resolves a model id (canonical or upstream form) to `(canonical, upstream_model, agent_id)`.
pub fn freebuff_route(model_id: &str) -> Option<(&'static str, &'static str, &'static str)> {
    let (canonical, _) = canonical_freebuff_model(model_id);
    FREEBUFF_MODEL_ROUTES
        .iter()
        .find(|(c, _, _)| canonical.eq_ignore_ascii_case(c))
        .copied()
}

/// FreeCode (`freecode.sh` desktop upstream) curated catalog. The upstream
/// `/api/workspace/funded-models` endpoint currently publishes `free` and
/// `gemini-neon`; `muse-ember`, `gpt-astra`, and `ergo` are known desktop
/// model names that pass through when an account's catalog exposes them.
pub static FREECODE_MODELS: &[CatalogModel] = &[
    CatalogModel {
        id: "free",
        name: "Free",
        provider: ProviderKind::Freecode,
        target_format: WireFormat::AnthropicMessages,
        supported_formats: &[
            WireFormat::OpenAiChat,
            WireFormat::OpenAiResponses,
            WireFormat::AnthropicMessages,
        ],
    },
    CatalogModel {
        id: "gemini-neon",
        name: "Gemini Neon",
        provider: ProviderKind::Freecode,
        target_format: WireFormat::AnthropicMessages,
        supported_formats: &[
            WireFormat::OpenAiChat,
            WireFormat::OpenAiResponses,
            WireFormat::AnthropicMessages,
        ],
    },
    CatalogModel {
        id: "muse-ember",
        name: "Muse Ember",
        provider: ProviderKind::Freecode,
        target_format: WireFormat::AnthropicMessages,
        supported_formats: &[
            WireFormat::OpenAiChat,
            WireFormat::OpenAiResponses,
            WireFormat::AnthropicMessages,
        ],
    },
    CatalogModel {
        id: "gpt-astra",
        name: "GPT Astra",
        provider: ProviderKind::Freecode,
        target_format: WireFormat::AnthropicMessages,
        supported_formats: &[
            WireFormat::OpenAiChat,
            WireFormat::OpenAiResponses,
            WireFormat::AnthropicMessages,
        ],
    },
    CatalogModel {
        id: "ergo",
        name: "Ergo",
        provider: ProviderKind::Freecode,
        target_format: WireFormat::AnthropicMessages,
        supported_formats: &[
            WireFormat::OpenAiChat,
            WireFormat::OpenAiResponses,
            WireFormat::AnthropicMessages,
        ],
    },
];

/// Returns `(context_length, supports_vision)` for a canonical FreeCode model ID.
pub fn freecode_model_metadata(canonical_id: &str) -> Option<(u64, bool)> {
    let (canon, _) = canonical_freecode_model(canonical_id);
    match canon.as_str() {
        "free" => Some((262_144, false)),
        "gemini-neon" => Some((1_000_000, true)),
        "muse-ember" => Some((200_000, false)),
        "gpt-astra" => Some((400_000, true)),
        "ergo" => Some((200_000, false)),
        _ => None,
    }
}

/// Normalizes a FreeCode model id (strips `freecode/` / `fc/` prefixes and
/// maps known aliases) into `(canonical_id, display_name)`.
pub fn canonical_freecode_model(raw_id: &str) -> (String, String) {
    let base = base_model_id(raw_id).trim();
    let lower = base.to_ascii_lowercase();
    let cut = if lower.starts_with("freecode/") {
        "freecode/".len()
    } else if lower.starts_with("fc/") {
        3
    } else {
        0
    };
    let stripped = &base[cut..];
    if let Some(m) = FREECODE_MODELS
        .iter()
        .find(|m| m.id.eq_ignore_ascii_case(stripped))
    {
        return (m.id.to_string(), m.name.to_string());
    }
    // Unknown / custom model IDs pass through verbatim to the upstream catalog.
    (stripped.to_string(), stripped.to_string())
}

pub fn is_freecode_model(model_id: &str) -> bool {
    let clean = base_model_id(model_id).trim().to_ascii_lowercase();
    let stripped = clean
        .strip_prefix("freecode/")
        .or_else(|| clean.strip_prefix("fc/"))
        .unwrap_or(&clean);
    FREECODE_MODELS
        .iter()
        .any(|m| m.id.eq_ignore_ascii_case(stripped))
}

pub fn is_codex_model(model_id: &str) -> bool {
    let base = base_model_id(model_id).to_ascii_lowercase();
    let stripped = base.strip_prefix("codex/").unwrap_or(&base);
    let stripped = stripped.strip_prefix("openai/").unwrap_or(stripped);
    CODEX_MODELS.iter().any(|m| m.id.to_ascii_lowercase() == stripped)
        || stripped.starts_with("gpt-6")
        || stripped.starts_with("gpt-5.6")
        || stripped == "gpt-5"
        || stripped == "gpt-reserve"
        || stripped.starts_with("codex-")
        || stripped == "astra"
        || stripped == "sol"
        || stripped == "terra"
        || stripped == "luna"
}

pub fn is_openai_model(model_id: &str) -> bool {
    let base = base_model_id(model_id).to_ascii_lowercase();
    if base.starts_with("gpt-oss-120b") || is_codex_model(&base) {
        return false;
    }
    OPENAI_MODELS.iter().any(|m| m.id.to_ascii_lowercase() == base)
        || base.starts_with("gpt-")
        || base.starts_with("chatgpt-")
        || base.starts_with("o1")
        || base.starts_with("o3")
        || base.starts_with("o4")
        || base.starts_with("text-embedding-")
        || base.starts_with("whisper-")
        || base.starts_with("tts-")
        || base.starts_with("dall-e-")
}

pub fn resolve_provider_for_model(parsed: &ParsedModel) -> ProviderKind {
    if let Some(p) = parsed.provider_hint {
        // If the provider hint is OpenCodeFree, but the target model is actually a Codex,
        // Antigravity, OVH, or OpenAI model (for example, from a combo or tool that used
        // generic "oc/" prefixing by mistake), re-route to the true provider because
        // OpenCode Free cannot serve those models without API keys.
        if p == ProviderKind::OpenCodeFree {
            if is_codex_model(&parsed.model_id) {
                return ProviderKind::Codex;
            }
            if is_freecode_model(&parsed.model_id) {
                return ProviderKind::Freecode;
            }
            if is_antigravity_model(&parsed.model_id) {
                return ProviderKind::Antigravity;
            }
            if is_ovh_model(&parsed.model_id) {
                return ProviderKind::Ovh;
            }
            if is_kilocode_model(&parsed.model_id) {
                return ProviderKind::KiloCode;
            }
            if is_openai_model(&parsed.model_id) {
                return ProviderKind::OpenAi;
            }
        }
        return p;
    }
    if is_codex_model(&parsed.model_id) {
        return ProviderKind::Codex;
    }
    if is_freecode_model(&parsed.model_id) {
        return ProviderKind::Freecode;
    }
    if is_freebuff_model(&parsed.model_id) {
        return ProviderKind::Freebuff;
    }
    if is_openai_model(&parsed.model_id) {
        return ProviderKind::OpenAi;
    }
    if is_antigravity_model(&parsed.model_id) {
        return ProviderKind::Antigravity;
    }
    if is_ovh_model(&parsed.model_id) {
        return ProviderKind::Ovh;
    }
    if is_kilocode_model(&parsed.model_id) {
        return ProviderKind::KiloCode;
    }
    ProviderKind::OpenCodeFree
}

pub fn target_format(provider: ProviderKind, model_id: &str) -> WireFormat {
    if provider == ProviderKind::Codex {
        return WireFormat::OpenAiResponses;
    }
    if provider == ProviderKind::Freebuff {
        return WireFormat::OpenAiChat;
    }
    if provider == ProviderKind::Freecode {
        return WireFormat::AnthropicMessages;
    }
    if provider == ProviderKind::Antigravity
        || provider == ProviderKind::Ovh
        || provider == ProviderKind::KiloCode
        || provider == ProviderKind::OpenAi
    {
        return WireFormat::OpenAiChat;
    }
    let base = base_model_id(model_id).to_ascii_lowercase();

    if is_muse_spark_model(&base) || base.starts_with("gpt-") || base.starts_with("grok-") {
        return WireFormat::OpenAiResponses;
    }

    if base == "union-alpha" || base.starts_with("claude-") {
        return WireFormat::AnthropicMessages;
    }

    WireFormat::OpenAiChat
}

pub fn supported_formats(provider: ProviderKind, model_id: &str) -> &'static [WireFormat] {
    if provider == ProviderKind::Codex {
        return &[
            WireFormat::OpenAiResponses,
            WireFormat::OpenAiChat,
            WireFormat::AnthropicMessages,
        ];
    }
    if provider == ProviderKind::OpenAi {
        return &[WireFormat::OpenAiChat, WireFormat::AnthropicMessages];
    }
    if provider == ProviderKind::Freebuff {
        return &[
            WireFormat::OpenAiChat,
            WireFormat::OpenAiResponses,
            WireFormat::AnthropicMessages,
        ];
    }
    if provider == ProviderKind::Freecode {
        return &[
            WireFormat::OpenAiChat,
            WireFormat::OpenAiResponses,
            WireFormat::AnthropicMessages,
        ];
    }
    match target_format(provider, model_id) {
        WireFormat::OpenAiResponses => &[WireFormat::OpenAiResponses],
        WireFormat::AnthropicMessages => &[WireFormat::AnthropicMessages],
        WireFormat::OpenAiChat => &[WireFormat::OpenAiChat],
    }
}

pub fn resolve_wire_target(
    provider: ProviderKind,
    model_id: &str,
    source_format: WireFormat,
) -> WireFormat {
    let supported = supported_formats(provider, model_id);
    if supported.contains(&source_format) {
        source_format
    } else {
        target_format(provider, model_id)
    }
}

/// Active verified OpenCode Free models matching `https://models.opencode.ai/api.json` (`status != "deprecated"`).
static OPENCODE_FREE_MODELS: &[CatalogModel] = &[
    CatalogModel {
        id: "deepseek-v4.1-flash-free",
        name: "DeepSeek V4.1 Flash Free",
        provider: ProviderKind::OpenCodeFree,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat],
    },
    CatalogModel {
        id: "mimo-v2.6-flash-free",
        name: "MiMo V2.6 Flash Free",
        provider: ProviderKind::OpenCodeFree,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat],
    },
    CatalogModel {
        id: "glm-5.3-flash-free",
        name: "GLM 5.3 Flash Free",
        provider: ProviderKind::OpenCodeFree,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat],
    },
    CatalogModel {
        id: "big-pickle",
        name: "Big Pickle",
        provider: ProviderKind::OpenCodeFree,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat],
    },
    CatalogModel {
        id: "nemotron-3.5-lightning-free",
        name: "Nemotron 3.5 Lightning Free",
        provider: ProviderKind::OpenCodeFree,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat],
    },
    CatalogModel {
        id: "nemotron-3.5-super-vl-free",
        name: "Nemotron 3.5 Super VL Free",
        provider: ProviderKind::OpenCodeFree,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat],
    },
    CatalogModel {
        id: "longcat-2.5-free",
        name: "LongCat 2.5 Free",
        provider: ProviderKind::OpenCodeFree,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat],
    },
    CatalogModel {
        id: "hy4-flash-free",
        name: "HY4 Flash Free",
        provider: ProviderKind::OpenCodeFree,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat],
    },
    CatalogModel {
        id: "flint-40b-free",
        name: "Flint 40B Free",
        provider: ProviderKind::OpenCodeFree,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat],
    },
    CatalogModel {
        id: "beam-free",
        name: "Beam Free",
        provider: ProviderKind::OpenCodeFree,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat],
    },
    CatalogModel {
        id: "iceman-free",
        name: "Iceman Free",
        provider: ProviderKind::OpenCodeFree,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat],
    },
    CatalogModel {
        id: "inkling-2-small-free",
        name: "Inkling 2 Small Free",
        provider: ProviderKind::OpenCodeFree,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat],
    },
];

/// Merged canonical Antigravity models (variants like `-high`, `-medium`, `-low` collapse into one entry).
static ANTIGRAVITY_MODELS: &[CatalogModel] = &[
    CatalogModel {
        id: "gemini-4-carbon",
        name: "Gemini 4 Carbon",
        provider: ProviderKind::Antigravity,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[
            WireFormat::OpenAiChat,
            WireFormat::OpenAiResponses,
            WireFormat::AnthropicMessages,
        ],
    },
    CatalogModel {
        id: "gemini-4-neon",
        name: "Gemini 4 Neon",
        provider: ProviderKind::Antigravity,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[
            WireFormat::OpenAiChat,
            WireFormat::OpenAiResponses,
            WireFormat::AnthropicMessages,
        ],
    },
    CatalogModel {
        id: "claude-opus-5-5",
        name: "Claude Opus 5.5",
        provider: ProviderKind::Antigravity,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[
            WireFormat::OpenAiChat,
            WireFormat::OpenAiResponses,
            WireFormat::AnthropicMessages,
        ],
    },
    CatalogModel {
        id: "claude-sonnet-5-5",
        name: "Claude Sonnet 5.5",
        provider: ProviderKind::Antigravity,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[
            WireFormat::OpenAiChat,
            WireFormat::OpenAiResponses,
            WireFormat::AnthropicMessages,
        ],
    },
    CatalogModel {
        id: "gemini-4-argon",
        name: "Gemini 4 Argon",
        provider: ProviderKind::Antigravity,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[
            WireFormat::OpenAiChat,
            WireFormat::OpenAiResponses,
            WireFormat::AnthropicMessages,
        ],
    },
    CatalogModel {
        id: "gemini-4-hydrogen",
        name: "Gemini 4 Hydrogen",
        provider: ProviderKind::Antigravity,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[
            WireFormat::OpenAiChat,
            WireFormat::OpenAiResponses,
            WireFormat::AnthropicMessages,
        ],
    },
    CatalogModel {
        id: "gemini-3.8-flash",
        name: "Gemini 3.8 Flash",
        provider: ProviderKind::Antigravity,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[
            WireFormat::OpenAiChat,
            WireFormat::OpenAiResponses,
            WireFormat::AnthropicMessages,
        ],
    },
    CatalogModel {
        id: "claude-opus-4-6-thinking",
        name: "Claude Opus 4.6",
        provider: ProviderKind::Antigravity,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[
            WireFormat::OpenAiChat,
            WireFormat::OpenAiResponses,
            WireFormat::AnthropicMessages,
        ],
    },
    CatalogModel {
        id: "claude-sonnet-4-6",
        name: "Claude Sonnet 4.6",
        provider: ProviderKind::Antigravity,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[
            WireFormat::OpenAiChat,
            WireFormat::OpenAiResponses,
            WireFormat::AnthropicMessages,
        ],
    },
    CatalogModel {
        id: "gpt-oss-120b-medium",
        name: "GPT-OSS 120B",
        provider: ProviderKind::Antigravity,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[
            WireFormat::OpenAiChat,
            WireFormat::OpenAiResponses,
            WireFormat::AnthropicMessages,
        ],
    },
    CatalogModel {
        id: "gemini-3-flash",
        name: "Gemini 3 Flash",
        provider: ProviderKind::Antigravity,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[
            WireFormat::OpenAiChat,
            WireFormat::OpenAiResponses,
            WireFormat::AnthropicMessages,
        ],
    },
    CatalogModel {
        id: "gemini-3.5-flash-lite",
        name: "Gemini 3.5 Flash Lite",
        provider: ProviderKind::Antigravity,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[
            WireFormat::OpenAiChat,
            WireFormat::OpenAiResponses,
            WireFormat::AnthropicMessages,
        ],
    },
    CatalogModel {
        id: "gemini-3.1-flash-lite",
        name: "Gemini 3.1 Flash Lite",
        provider: ProviderKind::Antigravity,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[
            WireFormat::OpenAiChat,
            WireFormat::OpenAiResponses,
            WireFormat::AnthropicMessages,
        ],
    },
    CatalogModel {
        id: "gemini-2.5-flash",
        name: "Gemini 2.5 Flash",
        provider: ProviderKind::Antigravity,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[
            WireFormat::OpenAiChat,
            WireFormat::OpenAiResponses,
            WireFormat::AnthropicMessages,
        ],
    },
    CatalogModel {
        id: "gemini-2.5-flash-lite",
        name: "Gemini 2.5 Flash Lite",
        provider: ProviderKind::Antigravity,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[
            WireFormat::OpenAiChat,
            WireFormat::OpenAiResponses,
            WireFormat::AnthropicMessages,
        ],
    },
];

pub static OVH_MODELS: &[CatalogModel] = &[
    CatalogModel {
        id: "DeepSeek-V4.1-Flash-1017",
        name: "DeepSeek V4.1 Flash",
        provider: ProviderKind::Ovh,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat],
    },
    CatalogModel {
        id: "Qwen2.5-VL-72B-Instruct",
        name: "Qwen 2.5 VL 72B (Vision)",
        provider: ProviderKind::Ovh,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat],
    },
    CatalogModel {
        id: "qwen3-vl-30b-a3b",
        name: "Qwen 3 VL 30B (Vision)",
        provider: ProviderKind::Ovh,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat],
    },
    CatalogModel {
        id: "Qwen3.8-27B",
        name: "Qwen 3.8 27B",
        provider: ProviderKind::Ovh,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat],
    },
    CatalogModel {
        id: "Qwen3.6-27B",
        name: "Qwen 3.6 27B",
        provider: ProviderKind::Ovh,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat],
    },
    CatalogModel {
        id: "qwen3.6-35b-a3b",
        name: "Qwen 3.6 35B",
        provider: ProviderKind::Ovh,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat],
    },
    CatalogModel {
        id: "Qwen3.5-397B-A17B",
        name: "Qwen 3.5 397B",
        provider: ProviderKind::Ovh,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat],
    },
    CatalogModel {
        id: "Qwen3.5-9B",
        name: "Qwen 3.5 9B",
        provider: ProviderKind::Ovh,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat],
    },
    CatalogModel {
        id: "gemma-4-26b-a4b",
        name: "Gemma 4 26B",
        provider: ProviderKind::Ovh,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat],
    },
    CatalogModel {
        id: "gpt-oss-120b",
        name: "GPT-OSS 120B",
        provider: ProviderKind::Ovh,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat],
    },
    CatalogModel {
        id: "gpt-oss-20b",
        name: "GPT-OSS 20B",
        provider: ProviderKind::Ovh,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat],
    },
    CatalogModel {
        id: "Meta-Llama-3_3-70B-Instruct",
        name: "Llama 3.3 70B Instruct",
        provider: ProviderKind::Ovh,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat],
    },
    CatalogModel {
        id: "Mistral-Small-3.2-24B-Instruct-2506",
        name: "Mistral Small 3.2 24B",
        provider: ProviderKind::Ovh,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat],
    },
    CatalogModel {
        id: "nemotron3-nano-30b",
        name: "Nemotron 3 Nano 30B",
        provider: ProviderKind::Ovh,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat],
    },
    CatalogModel {
        id: "nemotron3-omni-30b",
        name: "Nemotron 3 Omni 30B",
        provider: ProviderKind::Ovh,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat],
    },
    CatalogModel {
        id: "laguna-xs-2.1",
        name: "Laguna XS 2.1 (Coding)",
        provider: ProviderKind::Ovh,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat],
    },
    CatalogModel {
        id: "Olala-v1.0-mini-7A1B",
        name: "Olala V1.0 Mini",
        provider: ProviderKind::Ovh,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat],
    },
    CatalogModel {
        id: "Olala-v1.0-summarize",
        name: "Olala V1.0 Summarize",
        provider: ProviderKind::Ovh,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat],
    },
    CatalogModel {
        id: "Olala-v1.0-translate",
        name: "Olala V1.0 Translate",
        provider: ProviderKind::Ovh,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat],
    },
    CatalogModel {
        id: "Qwen3Guard-Gen-8B",
        name: "Qwen 3 Guard 8B",
        provider: ProviderKind::Ovh,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat],
    },
    CatalogModel {
        id: "Qwen3Guard-Gen-0.6B",
        name: "Qwen 3 Guard 0.6B",
        provider: ProviderKind::Ovh,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat],
    },
    CatalogModel {
        id: "whisper-large-v3-turbo",
        name: "Whisper Large V3 Turbo",
        provider: ProviderKind::Ovh,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat],
    },
    CatalogModel {
        id: "whisper-large-v3",
        name: "Whisper Large V3",
        provider: ProviderKind::Ovh,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat],
    },
];

pub static KILOCODE_MODELS: &[CatalogModel] = &[
    CatalogModel {
        id: "kilo-auto/free",
        name: "Auto Free",
        provider: ProviderKind::KiloCode,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat],
    },
    CatalogModel {
        id: "recursive/flint-v1.1:free",
        name: "Recursive: Flint 1.1 (free)",
        provider: ProviderKind::KiloCode,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat],
    },
    CatalogModel {
        id: "~recursive/flint-latest:free",
        name: "Recursive: Flint Latest (free)",
        provider: ProviderKind::KiloCode,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat],
    },
    CatalogModel {
        id: "upstage/solar-mini-4-5-free",
        name: "Upstage: Solar Mini 4.5 (free)",
        provider: ProviderKind::KiloCode,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat],
    },
    CatalogModel {
        id: "prime-intellect/intellect-4:free",
        name: "Prime Intellect: INTELLECT-4 (free)",
        provider: ProviderKind::KiloCode,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat],
    },
    CatalogModel {
        id: "scaledown/toolcall-fast:free",
        name: "ScaleDown: Toolcall Fast (free)",
        provider: ProviderKind::KiloCode,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat],
    },
    CatalogModel {
        id: "scaledown/toolcall:free",
        name: "ScaleDown: Toolcall (free)",
        provider: ProviderKind::KiloCode,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat],
    },
    CatalogModel {
        id: "liquid/lfm-3-1.7b:free",
        name: "LiquidAI: LFM3-1.7B (free)",
        provider: ProviderKind::KiloCode,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat],
    },
    CatalogModel {
        id: "nvidia/nemotron-3.5-super-vl:free",
        name: "NVIDIA: Nemotron 3.5 Super VL (free)",
        provider: ProviderKind::KiloCode,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat],
    },
    CatalogModel {
        id: "nvidia/nemotron-3.5-lightning:free",
        name: "NVIDIA: Nemotron 3.5 Lightning (free)",
        provider: ProviderKind::KiloCode,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat],
    },
    CatalogModel {
        id: "nvidia/nemotron-3-ultra-550b-a55b:free",
        name: "NVIDIA: Nemotron 3 Ultra (free)",
        provider: ProviderKind::KiloCode,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat],
    },
    CatalogModel {
        id: "nvidia/nemotron-3-nano-omni-30b-a3b-reasoning:free",
        name: "NVIDIA: Nemotron 3 Nano Omni (free)",
        provider: ProviderKind::KiloCode,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat],
    },
    CatalogModel {
        id: "openrouter/free",
        name: "OpenRouter Free Models Router",
        provider: ProviderKind::KiloCode,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat],
    },
    CatalogModel {
        id: "stealth/glyph-cluster",
        name: "Glyph Cluster",
        provider: ProviderKind::KiloCode,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat],
    },
];

pub static OPENAI_MODELS: &[CatalogModel] = &[
    CatalogModel {
        id: "gpt-5.5",
        name: "GPT-5.5",
        provider: ProviderKind::OpenAi,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat, WireFormat::AnthropicMessages],
    },
    CatalogModel {
        id: "gpt-5.4",
        name: "GPT-5.4",
        provider: ProviderKind::OpenAi,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat, WireFormat::AnthropicMessages],
    },
    CatalogModel {
        id: "gpt-5.4-mini",
        name: "GPT-5.4 Mini",
        provider: ProviderKind::OpenAi,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat, WireFormat::AnthropicMessages],
    },
    CatalogModel {
        id: "gpt-5.4-nano",
        name: "GPT-5.4 Nano",
        provider: ProviderKind::OpenAi,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat, WireFormat::AnthropicMessages],
    },
    CatalogModel {
        id: "gpt-5.2",
        name: "GPT-5.2",
        provider: ProviderKind::OpenAi,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat, WireFormat::AnthropicMessages],
    },
    CatalogModel {
        id: "gpt-5.1",
        name: "GPT-5.1",
        provider: ProviderKind::OpenAi,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat, WireFormat::AnthropicMessages],
    },
    CatalogModel {
        id: "gpt-5",
        name: "GPT-5",
        provider: ProviderKind::OpenAi,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat, WireFormat::AnthropicMessages],
    },
    CatalogModel {
        id: "gpt-5-mini",
        name: "GPT-5 Mini",
        provider: ProviderKind::OpenAi,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat, WireFormat::AnthropicMessages],
    },
    CatalogModel {
        id: "gpt-5-nano",
        name: "GPT-5 Nano",
        provider: ProviderKind::OpenAi,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat, WireFormat::AnthropicMessages],
    },
    CatalogModel {
        id: "gpt-4o",
        name: "GPT-4o",
        provider: ProviderKind::OpenAi,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat, WireFormat::AnthropicMessages],
    },
    CatalogModel {
        id: "gpt-4o-mini",
        name: "GPT-4o Mini",
        provider: ProviderKind::OpenAi,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat, WireFormat::AnthropicMessages],
    },
    CatalogModel {
        id: "gpt-4-turbo",
        name: "GPT-4 Turbo",
        provider: ProviderKind::OpenAi,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat, WireFormat::AnthropicMessages],
    },
    CatalogModel {
        id: "gpt-4.1",
        name: "GPT-4.1",
        provider: ProviderKind::OpenAi,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat, WireFormat::AnthropicMessages],
    },
    CatalogModel {
        id: "gpt-4.1-mini",
        name: "GPT-4.1 Mini",
        provider: ProviderKind::OpenAi,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat, WireFormat::AnthropicMessages],
    },
    CatalogModel {
        id: "gpt-4.1-nano",
        name: "GPT-4.1 Nano",
        provider: ProviderKind::OpenAi,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat, WireFormat::AnthropicMessages],
    },
    CatalogModel {
        id: "o3",
        name: "O3",
        provider: ProviderKind::OpenAi,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat, WireFormat::AnthropicMessages],
    },
    CatalogModel {
        id: "o3-mini",
        name: "O3 Mini",
        provider: ProviderKind::OpenAi,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat, WireFormat::AnthropicMessages],
    },
    CatalogModel {
        id: "o3-pro",
        name: "O3 Pro",
        provider: ProviderKind::OpenAi,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat, WireFormat::AnthropicMessages],
    },
    CatalogModel {
        id: "o4-mini",
        name: "O4 Mini",
        provider: ProviderKind::OpenAi,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat, WireFormat::AnthropicMessages],
    },
    CatalogModel {
        id: "o1",
        name: "O1",
        provider: ProviderKind::OpenAi,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat, WireFormat::AnthropicMessages],
    },
    CatalogModel {
        id: "o1-mini",
        name: "O1 Mini",
        provider: ProviderKind::OpenAi,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat, WireFormat::AnthropicMessages],
    },
    CatalogModel {
        id: "text-embedding-3-large",
        name: "Text Embedding 3 Large",
        provider: ProviderKind::OpenAi,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat],
    },
    CatalogModel {
        id: "text-embedding-3-small",
        name: "Text Embedding 3 Small",
        provider: ProviderKind::OpenAi,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat],
    },
    CatalogModel {
        id: "text-embedding-ada-002",
        name: "Text Embedding Ada 002",
        provider: ProviderKind::OpenAi,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat],
    },
    CatalogModel {
        id: "tts-1",
        name: "TTS-1",
        provider: ProviderKind::OpenAi,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat],
    },
    CatalogModel {
        id: "tts-1-hd",
        name: "TTS-1 HD",
        provider: ProviderKind::OpenAi,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat],
    },
    CatalogModel {
        id: "whisper-1",
        name: "Whisper 1",
        provider: ProviderKind::OpenAi,
        target_format: WireFormat::OpenAiChat,
        supported_formats: &[WireFormat::OpenAiChat],
    },
];

pub static CODEX_MODELS: &[CatalogModel] = &[
    CatalogModel {
        id: "gpt-6.1-sol",
        name: "GPT 6.1 Sol",
        provider: ProviderKind::Codex,
        target_format: WireFormat::OpenAiResponses,
        supported_formats: &[
            WireFormat::OpenAiResponses,
            WireFormat::OpenAiChat,
            WireFormat::AnthropicMessages,
        ],
    },
    CatalogModel {
        id: "gpt-6.1-terra",
        name: "GPT 6.1 Terra",
        provider: ProviderKind::Codex,
        target_format: WireFormat::OpenAiResponses,
        supported_formats: &[
            WireFormat::OpenAiResponses,
            WireFormat::OpenAiChat,
            WireFormat::AnthropicMessages,
        ],
    },
    CatalogModel {
        id: "gpt-6-astra",
        name: "GPT 6.0 Astra",
        provider: ProviderKind::Codex,
        target_format: WireFormat::OpenAiResponses,
        supported_formats: &[
            WireFormat::OpenAiResponses,
            WireFormat::OpenAiChat,
            WireFormat::AnthropicMessages,
        ],
    },
    CatalogModel {
        id: "gpt-6-sol",
        name: "GPT 6.0 Sol",
        provider: ProviderKind::Codex,
        target_format: WireFormat::OpenAiResponses,
        supported_formats: &[
            WireFormat::OpenAiResponses,
            WireFormat::OpenAiChat,
            WireFormat::AnthropicMessages,
        ],
    },
    CatalogModel {
        id: "gpt-6-luna",
        name: "GPT 6.0 Luna",
        provider: ProviderKind::Codex,
        target_format: WireFormat::OpenAiResponses,
        supported_formats: &[
            WireFormat::OpenAiResponses,
            WireFormat::OpenAiChat,
            WireFormat::AnthropicMessages,
        ],
    },
    CatalogModel {
        id: "gpt-5.6-sol",
        name: "GPT 5.6 Sol",
        provider: ProviderKind::Codex,
        target_format: WireFormat::OpenAiResponses,
        supported_formats: &[
            WireFormat::OpenAiResponses,
            WireFormat::OpenAiChat,
            WireFormat::AnthropicMessages,
        ],
    },
    CatalogModel {
        id: "gpt-5.6-terra",
        name: "GPT 5.6 Terra",
        provider: ProviderKind::Codex,
        target_format: WireFormat::OpenAiResponses,
        supported_formats: &[
            WireFormat::OpenAiResponses,
            WireFormat::OpenAiChat,
            WireFormat::AnthropicMessages,
        ],
    },
    CatalogModel {
        id: "gpt-5.6-luna",
        name: "GPT 5.6 Luna",
        provider: ProviderKind::Codex,
        target_format: WireFormat::OpenAiResponses,
        supported_formats: &[
            WireFormat::OpenAiResponses,
            WireFormat::OpenAiChat,
            WireFormat::AnthropicMessages,
        ],
    },
    CatalogModel {
        id: "gpt-reserve",
        name: "GPT Reserve",
        provider: ProviderKind::Codex,
        target_format: WireFormat::OpenAiResponses,
        supported_formats: &[
            WireFormat::OpenAiResponses,
            WireFormat::OpenAiChat,
            WireFormat::AnthropicMessages,
        ],
    },
    CatalogModel {
        id: "codex-auto-review",
        name: "Codex Auto Review",
        provider: ProviderKind::Codex,
        target_format: WireFormat::OpenAiResponses,
        supported_formats: &[
            WireFormat::OpenAiResponses,
            WireFormat::OpenAiChat,
            WireFormat::AnthropicMessages,
        ],
    },
];

pub fn curated_models_for_provider(provider: ProviderKind) -> &'static [CatalogModel] {
    match provider {
        ProviderKind::OpenCodeFree => OPENCODE_FREE_MODELS,
        ProviderKind::Antigravity => ANTIGRAVITY_MODELS,
        ProviderKind::Ovh => OVH_MODELS,
        ProviderKind::KiloCode => KILOCODE_MODELS,
        ProviderKind::OpenAi => OPENAI_MODELS,
        ProviderKind::Codex => CODEX_MODELS,
        ProviderKind::Freebuff => FREEBUFF_MODELS,
        ProviderKind::Freecode => FREECODE_MODELS,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_prefix_and_reasoning_effort() {
        let p = parse_model_spec("oc/deepseek-v4.1-flash-free(high)");
        assert_eq!(p.provider_hint, Some(ProviderKind::OpenCodeFree));
        assert_eq!(p.model_id, "deepseek-v4.1-flash-free");
        assert_eq!(p.reasoning_effort.as_deref(), Some("high"));

        let unprefixed = parse_model_spec("iceman-free");
        assert_eq!(unprefixed.provider_hint, None);
        assert_eq!(unprefixed.model_id, "iceman-free");
        assert_eq!(unprefixed.reasoning_effort, None);
    }

    #[test]
    fn merges_antigravity_variants_and_formats_fail_fast_names() {
        assert_eq!(
            canonical_antigravity_model("gemini-4-carbon-high"),
            ("gemini-4-carbon".into(), "Gemini 4 Carbon".into())
        );
        assert_eq!(
            canonical_antigravity_model("gemini-4-carbon-low"),
            ("gemini-4-carbon".into(), "Gemini 4 Carbon".into())
        );
        assert_eq!(
            canonical_antigravity_model("gemini-3.8-flash-tiered"),
            ("gemini-3.8-flash".into(), "Gemini 3.8 Flash".into())
        );
        assert_eq!(antigravity_quota_short_name("gemini-4-argon-high"), "Argon");
        assert_eq!(antigravity_quota_short_name("argon"), "Argon");
        assert!(is_excluded_antigravity_model_key("tab_jump_flash_lite_preview"));
        assert!(is_excluded_antigravity_model_key("gemini-4-argon-disabled"));
        assert!(is_excluded_antigravity_model_key("gemini-4-hydrogen-sonar"));
        assert!(is_excluded_antigravity_model_key("orchestrator-carbon"));
        assert!(is_excluded_antigravity_model_key("orchestrator-argon"));
        assert!(!is_excluded_antigravity_model_key("claude-opus-5-5-high"));
        assert!(!is_excluded_antigravity_model_key("claude-sonnet-5-5-medium"));
        assert!(!is_excluded_antigravity_model_key("claude-opus-5.5"));
        assert!(!is_excluded_antigravity_model_key("claude-sonnet-5.5"));

        assert_eq!(
            canonical_antigravity_model("claude-opus-5-5-high"),
            ("claude-opus-5-5".into(), "Claude Opus 5.5".into())
        );
        assert_eq!(
            canonical_antigravity_model("claude-opus-5.5"),
            ("claude-opus-5-5".into(), "Claude Opus 5.5".into())
        );
        assert_eq!(
            canonical_antigravity_model("claude-sonnet-5-5-low"),
            ("claude-sonnet-5-5".into(), "Claude Sonnet 5.5".into())
        );
        assert_eq!(
            canonical_antigravity_model("claude-sonnet-5.5"),
            ("claude-sonnet-5-5".into(), "Claude Sonnet 5.5".into())
        );
        assert_eq!(
            canonical_antigravity_model("gemini-4-neon-xhigh"),
            ("gemini-4-neon".into(), "Gemini 4 Neon".into())
        );
        assert_eq!(
            canonical_antigravity_model("gemini-4-hydrogen-tiered-xhigh"),
            ("gemini-4-hydrogen".into(), "Gemini 4 Hydrogen".into())
        );

        let (flash_levels, flash_def) =
            model_level_capabilities(ProviderKind::Antigravity, "gemini-3.8-flash", None, None);
        assert_eq!(flash_levels, vec!["low", "medium", "high"]);
        assert_eq!(flash_def.as_deref(), Some("medium"));

        let (carbon_levels, carbon_def) =
            model_level_capabilities(ProviderKind::Antigravity, "gemini-4-carbon", None, None);
        assert_eq!(carbon_levels, vec!["low", "medium", "high"]);
        assert_eq!(carbon_def.as_deref(), Some("high"));

        let (neon_levels, neon_def) =
            model_level_capabilities(ProviderKind::Antigravity, "gemini-4-neon", None, None);
        assert_eq!(neon_levels, vec!["low", "medium", "high", "xhigh"]);
        assert_eq!(neon_def.as_deref(), Some("high"));

        let (hydrogen_levels, hydrogen_def) =
            model_level_capabilities(ProviderKind::Antigravity, "gemini-4-hydrogen", None, None);
        assert_eq!(hydrogen_levels, vec!["low", "medium", "high", "xhigh"]);
        assert_eq!(hydrogen_def.as_deref(), Some("medium"));

        let (opus55_levels, opus55_def) =
            model_level_capabilities(ProviderKind::Antigravity, "claude-opus-5-5", None, None);
        assert_eq!(opus55_levels, vec!["low", "medium", "high"]);
        assert_eq!(opus55_def.as_deref(), Some("medium"));

        let (sonnet55_levels, sonnet55_def) =
            model_level_capabilities(ProviderKind::Antigravity, "claude-sonnet-5-5", None, None);
        assert_eq!(sonnet55_levels, vec!["low", "medium", "high"]);
        assert_eq!(sonnet55_def.as_deref(), Some("medium"));

        let (sonnet_levels, sonnet_def) =
            model_level_capabilities(ProviderKind::Antigravity, "claude-sonnet-4-6", None, None);
        assert!(sonnet_levels.is_empty());
        assert_eq!(sonnet_def, None);

        let (oc_levels, oc_def) =
            model_level_capabilities(ProviderKind::OpenCodeFree, "deepseek-v4.1-flash-free", Some(true), None);
        assert_eq!(oc_levels[0], "auto");
        assert!(oc_levels.contains(&"xhigh".to_string()));
        assert_eq!(oc_def.as_deref(), Some("auto"));
    }

    #[test]
    fn resolves_target_wire_formats() {
        assert_eq!(
            target_format(ProviderKind::OpenCodeFree, "deepseek-v4.1-flash-free"),
            WireFormat::OpenAiChat
        );
        assert_eq!(
            target_format(ProviderKind::OpenCodeFree, "oc/muse-spark-1.3-contributor-free"),
            WireFormat::OpenAiResponses
        );
        assert_eq!(
            target_format(ProviderKind::OpenCodeFree, "union-alpha"),
            WireFormat::AnthropicMessages
        );
        assert_eq!(
            target_format(ProviderKind::OpenAi, "gpt-4o"),
            WireFormat::OpenAiChat
        );
    }

    #[test]
    fn parses_and_resolves_openai_models() {
        let p1 = parse_model_spec("openai/gpt-4o");
        assert_eq!(p1.provider_hint, Some(ProviderKind::OpenAi));
        assert_eq!(p1.model_id, "gpt-4o");
        assert_eq!(resolve_provider_for_model(&p1), ProviderKind::OpenAi);

        let p2 = parse_model_spec("oa/o3-mini(medium)");
        assert_eq!(p2.provider_hint, Some(ProviderKind::OpenAi));
        assert_eq!(p2.model_id, "o3-mini");
        assert_eq!(p2.reasoning_effort.as_deref(), Some("medium"));
        assert_eq!(resolve_provider_for_model(&p2), ProviderKind::OpenAi);

        let p3 = parse_model_spec("oa/gpt-5.4");
        assert_eq!(p3.provider_hint, Some(ProviderKind::OpenAi));
        assert_eq!(p3.model_id, "gpt-5.4");
        assert_eq!(resolve_provider_for_model(&p3), ProviderKind::OpenAi);

        let p_codex = parse_model_spec("cx/gpt-6.1-sol(high)");
        assert_eq!(p_codex.provider_hint, Some(ProviderKind::Codex));
        assert_eq!(p_codex.model_id, "gpt-6.1-sol");
        assert_eq!(p_codex.reasoning_effort.as_deref(), Some("high"));
        assert_eq!(resolve_provider_for_model(&p_codex), ProviderKind::Codex);

        let p_bare = parse_model_spec("gpt-4o-mini");
        assert_eq!(p_bare.provider_hint, None);
        assert_eq!(resolve_provider_for_model(&p_bare), ProviderKind::OpenAi);
        assert!(is_openai_model("gpt-4o-mini"));
        assert!(is_openai_model("o1"));
        assert!(is_openai_model("o3-mini"));
        assert!(!is_openai_model("gpt-oss-120b"));
        assert!(is_codex_model("gpt-6.1-sol"));
        assert!(is_codex_model("gpt-5.6-sol"));
        assert!(is_codex_model("gpt-6"));
        assert!(is_codex_model("astra"));
        assert!(is_codex_model("sol"));

        assert_eq!(canonical_codex_model("gpt-6").0, "gpt-6-astra");
        assert_eq!(canonical_codex_model("gpt-6.1").0, "gpt-6.1-sol");
        assert_eq!(canonical_codex_model("sol").0, "gpt-6.1-sol");
        assert_eq!(canonical_codex_model("gpt-5").0, "gpt-5.6-sol");
        assert_eq!(canonical_codex_model("codex/gpt-6.1-terra").0, "gpt-6.1-terra");

        // Verify oc/ prefixed codex model correctly routes to Codex provider
        let p_oc_codex = parse_model_spec("oc/gpt-6.1-sol(auto)");
        assert_eq!(p_oc_codex.provider_hint, Some(ProviderKind::OpenCodeFree));
        assert_eq!(resolve_provider_for_model(&p_oc_codex), ProviderKind::Codex);

        // Verify oc/ prefixed antigravity model correctly routes to Antigravity provider
        let p_oc_ag = parse_model_spec("oc/claude-opus-4-6-thinking");
        assert_eq!(p_oc_ag.provider_hint, Some(ProviderKind::OpenCodeFree));
        assert_eq!(resolve_provider_for_model(&p_oc_ag), ProviderKind::Antigravity);
    }

    #[test]
    fn resolves_freebuff_catalog_without_codex_collisions() {
        assert_eq!(FREEBUFF_MODELS.len(), 13);
        assert_eq!(FREEBUFF_MODEL_ROUTES.len(), 13);

        // Prefix stripping bug fix
        assert_eq!(canonical_freebuff_model("fb/deepseek-v4-flash").0, "deepseek-v4-flash");
        assert_eq!(canonical_freebuff_model("freebuff/fbc/deepseek-flash").0, "fbc-deepseek-flash");
        assert_eq!(canonical_freebuff_model("freebuff/openai/gpt-6-luna").0, "openai-gpt-6-luna");
        assert_eq!(canonical_freebuff_model("fb/solar-mini4").0, "upstage-solar-mini4");

        // Bare Codex names still route to Codex
        let bare_luna = parse_model_spec("gpt-6-luna");
        assert_eq!(resolve_provider_for_model(&bare_luna), ProviderKind::Codex);
        assert!(!is_freebuff_model("gpt-6-luna"));
        assert!(!is_freebuff_model("gpt-6.1-terra"));

        // Explicit Freebuff prefix routes to Freebuff
        let fb_luna = parse_model_spec("fb/gpt-6-luna");
        assert_eq!(resolve_provider_for_model(&fb_luna), ProviderKind::Freebuff);

        // Collision-free canonical IDs and slash forms route to Freebuff
        assert!(is_freebuff_model("deepseek-v4-flash"));
        assert!(is_freebuff_model("fbc-deepseek-flash-slow"));
        assert!(is_freebuff_model("fbc/deepseek-flash-slow"));
        assert!(is_freebuff_model("openai-gpt-6-luna"));
        assert!(is_freebuff_model("fbm1.opaque"));
        assert_eq!(
            freebuff_route("fbc/deepseek-flash-slow"),
            Some(("fbc-deepseek-flash-slow", "fbc/deepseek-flash-slow", "base3-free-catalog"))
        );

        // Metadata & reasoning capabilities
        assert_eq!(freebuff_model_metadata("deepseek-v4-flash"), Some((1_048_576, false)));
        assert_eq!(freebuff_model_metadata("openai-gpt-6-luna"), Some((1_000_000, true)));
        assert_eq!(freebuff_model_metadata("fbc-claude-haiku-5.5-100k"), Some((100_000, true)));

        let (flash_levels, flash_def) =
            model_level_capabilities(ProviderKind::Freebuff, "deepseek-v4-flash", None, None);
        assert_eq!(flash_levels, vec!["auto", "low", "high", "max"]);
        assert_eq!(flash_def.as_deref(), Some("auto"));

        let (slow_levels, slow_def) =
            model_level_capabilities(ProviderKind::Freebuff, "fbc-deepseek-flash-slow", None, None);
        assert!(slow_levels.is_empty());
        assert_eq!(slow_def, None);
    }

    #[test]
    fn resolves_freecode_catalog_and_prefixes() {
        assert_eq!(FREECODE_MODELS.len(), 5);
        assert_eq!(
            canonical_freecode_model("fc/free"),
            ("free".to_string(), "Free".to_string())
        );
        assert_eq!(
            canonical_freecode_model("freecode/gemini-neon"),
            ("gemini-neon".to_string(), "Gemini Neon".to_string())
        );
        assert_eq!(
            canonical_freecode_model("fc/muse-ember"),
            ("muse-ember".to_string(), "Muse Ember".to_string())
        );

        // Explicit prefixes route to Freecode even when a bare name collides with another provider.
        let fc_free = parse_model_spec("fc/free");
        assert_eq!(fc_free.provider_hint, Some(ProviderKind::Freecode));
        assert_eq!(resolve_provider_for_model(&fc_free), ProviderKind::Freecode);

        let fc_astra = parse_model_spec("freecode/gpt-astra");
        assert_eq!(resolve_provider_for_model(&fc_astra), ProviderKind::Freecode);

        // Bare known FreeCode ids resolve to FreeCode.
        assert!(is_freecode_model("free"));
        assert!(is_freecode_model("gemini-neon"));
        assert!(is_freecode_model("muse-ember"));
        assert!(is_freecode_model("gpt-astra"));
        assert_eq!(
            resolve_provider_for_model(&parse_model_spec("free")),
            ProviderKind::Freecode
        );
        // oc/ hint on a FreeCode model re-routes to FreeCode.
        assert_eq!(
            resolve_provider_for_model(&parse_model_spec("oc/free")),
            ProviderKind::Freecode
        );

        assert_eq!(target_format(ProviderKind::Freecode, "free"), WireFormat::AnthropicMessages);
        assert!(supported_formats(ProviderKind::Freecode, "free").contains(&WireFormat::OpenAiChat));
        let (levels, def) =
            model_level_capabilities(ProviderKind::Freecode, "free", Some(true), None);
        assert!(levels.is_empty());
        assert_eq!(def, None);
        assert_eq!(freecode_model_metadata("free"), Some((262_144, false)));
        assert_eq!(curated_models_for_provider(ProviderKind::Freecode).len(), 5);
    }
}
