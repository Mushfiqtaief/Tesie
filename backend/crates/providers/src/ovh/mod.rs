use std::sync::Arc;

use tesie_core::{ParsedModel, ProviderKind, Result};
use tesie_proxy::MihomoController;
use tesie_store::Store;

use crate::anonymous::{AnonymousEngine, AnonymousSpec};
use crate::opencode::executor::{
    ActiveRequestInfo, ProviderRequest, ProviderStreamResponse,
};

pub const OVH_CHAT_URL: &str =
    "https://oai.endpoints.kepler.ai.cloud.ovh.net/v1/chat/completions";

static OVH_SPEC: AnonymousSpec = AnonymousSpec {
    provider_kind: ProviderKind::Ovh,
    provider_id: "ovh",
    display_name: "OVHcloud",
    chat_url: OVH_CHAT_URL,
    window_duration_ms: 60_000,
    max_requests: 2,
    reset_clamp_sec: 60,
    limit_summary: "2 requests/min per IP",
    upstream_authorization: None,
    extra_headers: &[],
    model_prefixes: &["ovh/"],
};

pub struct OvhEngine {
    inner: AnonymousEngine,
}

impl OvhEngine {
    pub fn new(store: Store, mihomo: Arc<MihomoController>) -> Self {
        Self {
            inner: AnonymousEngine::new(&OVH_SPEC, store, mihomo),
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
