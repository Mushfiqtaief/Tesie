use std::sync::Arc;

use tesie_core::{ParsedModel, ProviderKind, Result};
use tesie_proxy::MihomoController;
use tesie_store::Store;

use crate::anonymous::{AnonymousEngine, AnonymousSpec};
use crate::opencode::executor::{
    ActiveRequestInfo, ProviderRequest, ProviderStreamResponse,
};

pub const KILOCODE_CHAT_URL: &str = "https://api.kilo.ai/api/gateway/chat/completions";
pub const KILOCODE_MODELS_URL: &str = "https://api.kilo.ai/api/gateway/models";

static KILOCODE_SPEC: AnonymousSpec = AnonymousSpec {
    provider_kind: ProviderKind::KiloCode,
    provider_id: "kilocode",
    display_name: "KiloCode",
    chat_url: KILOCODE_CHAT_URL,
    window_duration_ms: 3_600_000,
    max_requests: 200,
    reset_clamp_sec: 3600,
    limit_summary: "200 requests/hour per IP",
    upstream_authorization: Some("Bearer anonymous"),
    extra_headers: &[
        ("User-Agent", "opencode-kilo-provider"),
        ("X-KILOCODE-EDITORNAME", "Kilo CLI"),
    ],
    model_prefixes: &["kilocode/", "kilo/", "kc/"],
};

pub struct KiloCodeEngine {
    inner: AnonymousEngine,
}

impl KiloCodeEngine {
    pub fn new(store: Store, mihomo: Arc<MihomoController>) -> Self {
        Self {
            inner: AnonymousEngine::new(&KILOCODE_SPEC, store, mihomo),
        }
    }

    pub fn active_requests_snapshot(&self) -> Vec<ActiveRequestInfo> {
        self.inner.active_requests_snapshot()
    }

    pub fn recent_signals(&self) -> (Option<(String, i64)>, Option<(String, i64)>) {
        self.inner.recent_signals()
    }

    pub async fn execute_chat(
        &self,
        req: ProviderRequest,
        parsed: ParsedModel,
    ) -> Result<ProviderStreamResponse> {
        self.inner.execute_chat(req, parsed).await
    }
}
