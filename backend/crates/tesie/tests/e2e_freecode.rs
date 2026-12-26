use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{Value, json};
use tesie::{AppOptions, build_app_router};
use tesie_providers::freecode::dpop::{Jwk, verify_proof};
use tesie_providers::{FreecodeEngine, ModelCatalogCache, OpenCodeConfig, OpenCodeEngine};
use tesie_proxy::{IpPoolSelector, MihomoConfig, MihomoController};
use tesie_store::Store;
use tokio::net::TcpListener;

static TEST_COUNTER: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Default)]
struct MockFreecodeState {
    token_calls: Arc<AtomicUsize>,
    session_calls: Arc<AtomicUsize>,
    inference_calls: Arc<AtomicUsize>,
    captured_messages: Arc<Mutex<Vec<(HeaderMap, Value)>>>,
    captured_identities: Arc<Mutex<Vec<String>>>,
    /// When true the first inference call returns 403 device_verification_required.
    device_check_once: Arc<AtomicBool>,
    /// When true the first inference call returns 401 unauthorized.
    unauthorized_once: Arc<AtomicBool>,
    device_registered: Arc<AtomicBool>,
}

fn url_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(byte) = u8::from_str_radix(&value[i + 1..i + 3], 16) {
                out.push(byte);
                i += 3;
                continue;
            }
        }
        out.push(if bytes[i] == b'+' { b' ' } else { bytes[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

fn header_str<'a>(headers: &'a HeaderMap, name: &str) -> &'a str {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
}

fn assert_dpop(headers: &HeaderMap, method: &str, url: &str, expect_ath: bool) {
    let dpop = header_str(headers, "dpop");
    assert!(!dpop.is_empty(), "missing DPoP header");
    let payload = verify_proof(dpop, method, url).expect("invalid DPoP proof");
    if expect_ath {
        assert!(payload["ath"].as_str().is_some(), "DPoP proof missing ath");
    } else {
        assert!(payload.get("ath").is_none(), "DPoP proof must not carry ath");
    }
}


async fn mock_device_code(State(st): State<MockFreecodeState>, headers: HeaderMap, Json(body): Json<Value>) -> Response {
    assert_eq!(header_str(&headers, "x-freecode-version"), "0.1.0-rc.2037");
    assert_eq!(body["client_id"], "freecode-cli");
    assert!(body["scope"].as_str().unwrap_or("").contains("freecode:inference"));
    let identity = header_str(&headers, "x-freecode-machine-identity");
    assert!(!identity.is_empty(), "device flow must send machine identity");
    st.captured_identities.lock().unwrap().push(identity.to_string());
    Response::builder()
        .status(StatusCode::OK)
        .header("Content-Type", "application/json")
        .body(Body::from(
            json!({
                "device_code": "dev-e2e-1",
                "user_code": "ABCD-EFGH",
                "verification_uri": "https://freecode.sh/activate",
                "verification_uri_complete": "https://freecode.sh/activate?user_code=ABCD-EFGH",
                "expires_in": 900,
                "interval": 1
            })
            .to_string(),
        ))
        .unwrap()
}

async fn mock_token(
    State(st): State<MockFreecodeState>,
    headers: HeaderMap,
    body: String,
) -> Response {
    st.token_calls.fetch_add(1, Ordering::SeqCst);
    let host = header_str(&headers, "host").to_string();
    assert!(!host.is_empty(), "token request missing Host header");
    assert_dpop(
        &headers,
        "POST",
        &format!("http://{host}/api/auth/oauth2/token"),
        false,
    );
    let parsed: Vec<(String, String)> = body
        .split('&')
        .filter_map(|pair| {
            pair.split_once('=')
                .map(|(k, v)| (url_decode(k), url_decode(v)))
        })
        .collect();
    let get = |k: &str| {
        parsed
            .iter()
            .find(|(key, _)| key == k)
            .map(|(_, v)| v.clone())
            .unwrap_or_default()
    };
    assert_eq!(get("client_id"), "freecode-cli");
    let grant = get("grant_type");
    let ok = if grant == "urn:ietf:params:oauth:grant-type:device_code" {
        assert_eq!(get("device_code"), "dev-e2e-1");
        true
    } else {
        assert_eq!(grant, "refresh_token");
        assert!(!get("refresh_token").is_empty());
        true
    };

    if !ok {
        return Response::builder()
            .status(StatusCode::BAD_REQUEST)
            .body(Body::from(r#"{"code":"invalid_request"}"#))
            .unwrap();
    }

    Response::builder()
        .status(StatusCode::OK)
        .header("Content-Type", "application/json")
        .body(Body::from(
            json!({
                "access_token": format!("acc-{}", st.token_calls.load(Ordering::SeqCst)),
                "refresh_token": format!("fc_rt_rotated_{}", st.token_calls.load(Ordering::SeqCst)),
                "expires_in": 3600,
                "token_type": "DPoP"
            })
            .to_string(),
        ))
        .unwrap()
}

async fn mock_session(State(st): State<MockFreecodeState>, headers: HeaderMap) -> Response {
    st.session_calls.fetch_add(1, Ordering::SeqCst);
    assert!(
        header_str(&headers, "authorization").starts_with("DPoP "),
        "get-session must use DPoP authorization"
    );
    let identity = header_str(&headers, "x-freecode-machine-identity");
    assert!(!identity.is_empty());
    st.captured_identities.lock().unwrap().push(identity.to_string());
    st.device_registered.store(true, Ordering::SeqCst);
    Response::builder()
        .status(StatusCode::OK)
        .header("Content-Type", "application/json")
        .body(Body::from(
            json!({
                "session": { "clientType": "cli" },
                "user": { "id": "user-e2e-1", "name": "Dev User", "email": "dev@example.com" }
            })
            .to_string(),
        ))
        .unwrap()
}

async fn mock_funded_models(State(_st): State<MockFreecodeState>, headers: HeaderMap) -> Response {
    assert_eq!(
        header_str(&headers, "x-freecode-desktop-funded-catalog"),
        "1"
    );
    Response::builder()
        .status(StatusCode::OK)
        .header("Content-Type", "application/json")
        .body(Body::from(
            json!({
                "models": [
                    { "id": "free", "label": "DeepSeek 4.1 Flash" },
                    { "id": "custom-live", "label": "Account Custom Model" }
                ],
                "defaultModel": "free"
            })
            .to_string(),
        ))
        .unwrap()
}

async fn mock_usage(State(st): State<MockFreecodeState>, headers: HeaderMap) -> Response {
    assert!(header_str(&headers, "authorization").starts_with("DPoP "));
    st.session_calls.fetch_add(1, Ordering::SeqCst);
    Response::builder()
        .status(StatusCode::OK)
        .header("Content-Type", "application/json")
        .body(Body::from(
            json!({
                "usage": {
                    "today": { "usedRatio": 0.25, "resetsAt": "2026-12-27T00:00:00Z" },
                    "totals": { "messages": 3, "tokens": 1200 }
                }
            })
            .to_string(),
        ))
        .unwrap()
}

async fn mock_messages(
    State(st): State<MockFreecodeState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    st.inference_calls.fetch_add(1, Ordering::SeqCst);
    assert_eq!(header_str(&headers, "x-freecode-surface"), "desktop");
    assert!(!header_str(&headers, "x-freecode-conversation").is_empty());
    assert!(!header_str(&headers, "x-freecode-conversation-created-at").is_empty());
    assert!(header_str(&headers, "authorization").starts_with("DPoP "));
    let identity = header_str(&headers, "x-freecode-machine-identity");
    assert!(!identity.is_empty());
    st.captured_identities.lock().unwrap().push(identity.to_string());
    let host = header_str(&headers, "host").to_string();
    assert!(!host.is_empty(), "inference request missing Host header");
    assert_dpop(
        &headers,
        "POST",
        &format!("http://{host}/api/workspace/inference/v1/messages"),
        true,
    );
    st.captured_messages
        .lock()
        .unwrap()
        .push((headers.clone(), body.clone()));

    if st.device_check_once.swap(false, Ordering::SeqCst) {
        return Response::builder()
            .status(StatusCode::FORBIDDEN)
            .header("Content-Type", "application/json")
            .body(Body::from(
                json!({"code": "device_verification_required", "message": "register device"})
                    .to_string(),
            ))
            .unwrap();
    }
    if st.unauthorized_once.swap(false, Ordering::SeqCst) {
        return Response::builder()
            .status(StatusCode::UNAUTHORIZED)
            .header("Content-Type", "application/json")
            .body(Body::from(json!({"message": "token expired"}).to_string()))
            .unwrap();
    }

    assert_eq!(body["stream"], true);
    let sse = concat!(
        "event: message_start\n",
        "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_1\",\"type\":\"message\",\"role\":\"assistant\",\"model\":\"free\",\"content\":[],\"stop_reason\":null,\"usage\":{\"input_tokens\":10,\"output_tokens\":0}}}\n\n",
        "event: content_block_start\n",
        "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
        "event: content_block_delta\n",
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"hi from freecode\"}}\n\n",
        "event: content_block_stop\n",
        "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
        "event: message_delta\n",
        "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\",\"stop_sequence\":null},\"usage\":{\"input_tokens\":10,\"output_tokens\":4}}\n\n",
        "event: message_stop\n",
        "data: {\"type\":\"message_stop\"}\n\n"
    );
    Response::builder()
        .status(StatusCode::OK)
        .header("Content-Type", "text/event-stream")
        .body(Body::from(sse))
        .unwrap()
}

async fn free_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    listener.local_addr().unwrap().port()
}

async fn setup_app(
    mock: MockFreecodeState,
) -> (String, String, Store, Arc<MihomoController>, PathBuf, Jwk) {
    let exe_name = if cfg!(windows) {
        "tesie-core.exe"
    } else {
        "tesie-core"
    };
    let mihomo_bin = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../../.data/bin")
        .join(exe_name);
    assert!(mihomo_bin.is_file(), "expected {}", mihomo_bin.display());

    let mock_router = Router::new()
        .route("/api/auth/device/code", post(mock_device_code))
        .route("/api/auth/oauth2/token", post(mock_token))
        .route("/api/auth/get-session", get(mock_session))
        .route("/api/workspace/usage", get(mock_usage))
        .route("/api/workspace/funded-models", get(mock_funded_models))
        .route("/api/workspace/inference/v1/messages", post(mock_messages))
        .with_state(mock);

    let mock_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mock_addr = mock_listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(mock_listener, mock_router).await;
    });

    let work_dir = std::env::temp_dir().join(format!(
        "tesie-fc-e2e-{}-{}",
        std::process::id(),
        TEST_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let store = Store::connect_in_memory().await.unwrap();
    let ctl_port = free_port().await;
    let mihomo = MihomoController::start_managed(
        MihomoConfig {
            bin_path: mihomo_bin,
            work_dir: work_dir.clone(),
            ctl_addr: format!("127.0.0.1:{ctl_port}"),
            ctl_secret: "e2e-fc-secret".into(),
            allow_loopback_targets: true,
            insecure_skip_verify: false,
        },
        &store,
    )
    .await
    .unwrap();

    let origin = format!("http://{mock_addr}");
    let fc_engine = Arc::new(FreecodeEngine::new_with_options(
        store.clone(),
        mihomo.clone(),
        origin.clone(),
        origin,
        "0.1.0-rc.2037",
    ));
    let selector = Arc::new(IpPoolSelector::new(store.clone()));
    let oc_engine = Arc::new(
        OpenCodeEngine::new(
            store.clone(),
            mihomo.clone(),
            selector,
            OpenCodeConfig::default(),
        )
        .with_freecode(fc_engine),
    );
    let catalog = Arc::new(ModelCatalogCache::new());
    let app = build_app_router(
        store.clone(),
        mihomo.clone(),
        oc_engine,
        catalog,
        AppOptions {
            admin_token: None,
            require_api_key: false,
            fetch_live_models: false,
            frontend_dir: None,
            ..Default::default()
        },
    );
    let app_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let app_addr = app_listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(app_listener, app).await;
    });

    let jwk = Jwk::generate().unwrap();
    (
        format!("http://{app_addr}"),
        format!("http://{mock_addr}"),
        store,
        mihomo,
        work_dir,
        jwk,
    )
}

#[tokio::test]
async fn e2e_freecode_device_oauth_and_inference() {
    let mock = MockFreecodeState::default();
    let (base, _mock_base, store, _mihomo, _work_dir, _jwk) = setup_app(mock.clone()).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();

    // 1) Device flow start + poll to completion.
    let started: Value = client
        .post(format!("{base}/api/admin/freecode/oauth/start"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let state = started["state"].as_str().expect("state").to_string();
    assert_eq!(
        started["auth_url"].as_str(),
        Some("https://freecode.sh/activate?user_code=ABCD-EFGH")
    );

    let mut status = "pending";
    for _ in 0..40 {
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        let polled: Value = client
            .get(format!("{base}/api/admin/freecode/oauth/poll/{state}"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        if let Some(s) = polled["status"].as_str() {
            status = if s == "completed" { "completed" } else { "pending" };
            if s == "completed" || s == "error" {
                assert_eq!(s, "completed", "device flow failed: {polled}");
                break;
            }
        }
    }
    assert_eq!(status, "completed", "device flow did not complete in time");
    assert!(mock.session_calls.load(Ordering::SeqCst) >= 1);

    let accounts_json: Value = client
        .get(format!("{base}/api/admin/freecode/accounts"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let accounts = accounts_json["accounts"].as_array().unwrap();
    assert_eq!(accounts.len(), 1);
    assert_eq!(accounts[0]["email"], "dev@example.com");
    assert_eq!(accounts[0]["status"], "ready");

    // Store the credential + refresh token rotation happened.
    let conns = store
        .connections()
        .list_for_provider("freecode")
        .await
        .unwrap();
    assert_eq!(conns.len(), 1);
    let auth_json = conns[0].auth_data_json.clone().unwrap();
    assert!(auth_json.contains("fc_rt_rotated"));

    // 2) Model list includes FreeCode models.
    let models: Value = client
        .get(format!("{base}/v1/models"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let ids: Vec<&str> = models["data"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|m| m["id"].as_str())
        .collect();
    // Live funded-models catalog drives /v1/models once an account is connected.
    assert!(ids.contains(&"free"), "expected free model, got {ids:?}");
    assert!(ids.contains(&"custom-live"), "expected live catalog model, got {ids:?}");
    assert!(!ids.contains(&"gemini-neon"), "unfunded curated model should not be advertised");

    // 3) Inference: 403 device_verification_required -> get-session -> retry.
    mock.device_check_once.store(true, Ordering::SeqCst);
    let r1: Value = client
        .post(format!("{base}/v1/chat/completions"))
        .json(&json!({
            "model": "freecode/free",
            "stream": false,
            "messages": [{ "role": "user", "content": "hi" }]
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(r1["choices"][0]["message"]["content"], "hi from freecode");
    let sessions_before_unauth = mock.session_calls.load(Ordering::SeqCst);

    // 4) Inference across a 401 -> token refresh -> retry, bare model name routes to freecode.
    mock.unauthorized_once.store(true, Ordering::SeqCst);
    let tokens_before = mock.token_calls.load(Ordering::SeqCst);
    let r2: Value = client
        .post(format!("{base}/v1/chat/completions"))
        .json(&json!({
            "model": "free",
            "stream": false,
            "messages": [{ "role": "user", "content": "again" }]
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(r2["choices"][0]["message"]["content"], "hi from freecode");
    assert_eq!(
        mock.token_calls.load(Ordering::SeqCst),
        tokens_before + 1,
        "401 must trigger exactly one token refresh"
    );
    assert_eq!(
        mock.session_calls.load(Ordering::SeqCst),
        sessions_before_unauth,
        "401 path must not need device registration"
    );
    let rotated = store
        .connections()
        .list_for_provider("freecode")
        .await
        .unwrap()[0]
        .auth_data_json
        .clone()
        .unwrap();
    assert!(
        rotated.contains("fc_rt_rotated_2"),
        "rotated refresh token should be persisted: {rotated}"
    );

    // Anthropic upstream received our translated body with surface/conversation headers.
    let messages = mock.captured_messages.lock().unwrap().clone();
    // Two logical requests: 403 -> device register retry, then 401 -> refresh retry.
    assert_eq!(messages.len(), 4);
    for (_, body) in &messages {
        assert_eq!(body["model"], "free");
        assert_eq!(body["stream"], true);
        assert!(body["max_tokens"].as_i64().is_some());
    }

    // 5) Quota refresh round-trips /api/workspace/usage.
    let quotas: Value = client
        .post(format!("{base}/api/admin/freecode/quotas/refresh"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(quotas["refreshed"], 1);
    assert_eq!(quotas["accounts"][0]["quota"]["used_ratio"], 0.25);
    assert_eq!(quotas["accounts"][0]["quota"]["total_tokens"], 1200);
}

#[tokio::test]
async fn e2e_freecode_import_fcv3_credential_and_stream() {
    let mock = MockFreecodeState::default();
    let (base, _mock_base, store, _mihomo, _work_dir, jwk) = setup_app(mock.clone()).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();

    // Import a desktop-style plaintext fcv3 credential.
    let cred = format!(
        "fcv3:{}",
        json!({
            "refreshToken": "fc_rt_imported",
            "dpopPrivateJwk": jwk
        })
    );
    let imported: Value = client
        .post(format!("{base}/api/admin/freecode/accounts/import"))
        .json(&json!({ "label": "Imported", "auth_token": cred }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(imported["accounts"][0]["email"], "dev@example.com");

    // Streaming request: SSE chunks should carry the translated Anthropic text.
    let resp = client
        .post(format!("{base}/v1/chat/completions"))
        .json(&json!({
            "model": "fc/free",
            "stream": true,
            "messages": [{ "role": "user", "content": "hi" }]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let text = resp.text().await.unwrap();
    assert!(text.contains("hi from freecode"), "stream body: {text}");
    assert!(text.contains("data: [DONE]"));

    let conns = store
        .connections()
        .list_for_provider("freecode")
        .await
        .unwrap();
    assert_eq!(conns.len(), 1);
    assert!(conns[0].name.contains("Imported") || conns[0].email.as_deref() == Some("dev@example.com"));
}


#[tokio::test]
async fn e2e_freecode_live_catalog_and_custom_models() {
    let mock = MockFreecodeState::default();
    let (base, _mock_base, _store, _mihomo, _work_dir, jwk) = setup_app(mock).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();

    // Seed one account so funded-models can be fetched.
    let cred = format!(
        "fcv3:{}",
        json!({
            "refreshToken": "fc_rt_catalog",
            "dpopPrivateJwk": jwk
        })
    );
    client
        .post(format!("{base}/api/admin/freecode/accounts/import"))
        .json(&json!({ "label": "Cat", "auth_token": cred }))
        .send()
        .await
        .unwrap();

    // Force live model fetch via admin endpoint.
    let fetched: Value = client
        .post(format!("{base}/api/admin/providers/freecode/fetch-models"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(fetched["count"], 2, "{fetched}");

    // /v1/models reflects live upstream catalog, not the static curated guesses.
    let models: Value = client
        .get(format!("{base}/v1/models"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let ids: Vec<String> = models["data"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["owned_by"] == "freecode")
        .filter_map(|m| m["id"].as_str().map(str::to_string))
        .collect();
    assert!(ids.contains(&"free".to_string()));
    assert!(ids.contains(&"custom-live".to_string()));
    assert!(!ids.contains(&"gemini-neon".to_string()), "stale curated id should not be listed: {ids:?}");

    // Add a custom model ID and verify it appears and passes through verbatim.
    let added: Value = client
        .post(format!("{base}/api/admin/providers/freecode/custom-models"))
        .json(&json!({ "model_id": "MyCustom-Slug" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(added["custom_models"].as_array().unwrap().contains(&json!("MyCustom-Slug")));

    let models: Value = client
        .get(format!("{base}/v1/models"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let has_custom = models["data"]
        .as_array()
        .unwrap()
        .iter()
        .any(|m| m["owned_by"] == "freecode" && m["id"] == "MyCustom-Slug");
    assert!(has_custom, "custom model missing from /v1/models");

    let resp = client
        .post(format!("{base}/v1/chat/completions"))
        .json(&json!({
            "model": "freecode/MyCustom-Slug",
            "stream": false,
            "messages": [{ "role": "user", "content": "hi" }]
        }))
        .send()
        .await
        .unwrap();
    assert!(resp.status().is_success());
    let text = resp.text().await.unwrap();
    assert!(text.contains("hi from freecode"), "{text}");

    // Remove custom model.
    let removed: Value = client
        .delete(format!("{base}/api/admin/providers/freecode/custom-models"))
        .json(&json!({ "model_id": "MyCustom-Slug" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(removed["custom_models"].as_array().unwrap().is_empty());
}

/// Custom model IDs work for every built-in provider, and the provider listing exposes them.
#[tokio::test]
async fn e2e_custom_models_work_for_any_provider() {
    let mock = MockFreecodeState::default();
    let (base, _mock_base, _store, _mihomo, _work_dir, _jwk) = setup_app(mock).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();

    for provider in ["opencode", "antigravity", "ovh", "openai", "freebuff"] {
        let added: Value = client
            .post(format!("{base}/api/admin/providers/{provider}/custom-models"))
            .json(&json!({ "model_id": "My-Custom-Model" }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(
            added["custom_models"]
                .as_array()
                .unwrap()
                .contains(&json!("My-Custom-Model")),
            "{provider}: {added}"
        );

        let listed: Value = client
            .get(format!("{base}/api/admin/providers/{provider}/custom-models"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(listed["custom_models"], json!(["My-Custom-Model"]), "{provider}");

        let models: Value = client
            .get(format!("{base}/v1/models"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let published = models["data"].as_array().unwrap().iter().any(|m| {
            m["owned_by"] == provider && m["id"] == "My-Custom-Model"
        });
        assert!(published, "{provider}: custom model missing from /v1/models");

        let removed: Value = client
            .delete(format!("{base}/api/admin/providers/{provider}/custom-models"))
            .json(&json!({ "model_id": "My-Custom-Model" }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(removed["custom_models"].as_array().unwrap().is_empty(), "{provider}");
    }

    // The provider listing carries each provider's own custom models.
    let providers: Value = client
        .get(format!("{base}/api/admin/providers"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let ovh = providers["providers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == "ovh")
        .unwrap();
    assert!(ovh["custom_models"].is_array(), "{ovh}");

    // Unknown providers are rejected.
    let res = client
        .post(format!("{base}/api/admin/providers/nope/custom-models"))
        .json(&json!({ "model_id": "x" }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status().as_u16(), 404);

    // Custom providers own their model list, so the registry rejects them.
    let created: Value = client
        .post(format!("{base}/api/admin/custom-providers"))
        .json(&json!({
            "name": "MyUpstream",
            "prefix": "myup",
            "protocol": "openai",
            "api_type": "chat",
            "base_url": "https://example.test/v1",
            "models": ["m1"]
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let cp_id = created["custom_provider"]["id"].as_str().unwrap().to_string();
    let res = client
        .post(format!("{base}/api/admin/providers/{cp_id}/custom-models"))
        .json(&json!({ "model_id": "x" }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status().as_u16(), 400);
    // A bare custom ID routes to the provider that registered it, not to the default lane.
    client
        .post(format!("{base}/api/admin/providers/openai/custom-models"))
        .json(&json!({ "model_id": "my-bare-model" }))
        .send()
        .await
        .unwrap();
    let resp = client
        .post(format!("{base}/v1/chat/completions"))
        .json(&json!({
            "model": "my-bare-model",
            "stream": false,
            "messages": [{ "role": "user", "content": "hi" }]
        }))
        .send()
        .await
        .unwrap();
    let body = resp.text().await.unwrap();
    assert!(
        body.contains("No OpenAI API keys configured"),
        "bare custom id should route to openai: {body}"
    );
}
