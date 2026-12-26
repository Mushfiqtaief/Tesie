use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{Value, json};
use tesie::{AppOptions, build_app_router};
use tesie_providers::freebuff::device::verify_device_signature;
use tesie_providers::freebuff::protocol::{
    FREEBUFF_CHAT_UA, FREEBUFF_ENV_FINGERPRINT, FREEBUFF_PERSONA, FREEBUFF_RUNTIME_UA,
};
use tesie_providers::{FreebuffEngine, ModelCatalogCache, OpenCodeConfig, OpenCodeEngine};
use tesie_proxy::{IpPoolSelector, MihomoConfig, MihomoController};
use tesie_store::Store;
use tokio::net::TcpListener;

static TEST_COUNTER: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Default)]
struct MockFreebuffState {
    registered_pub_key: Arc<Mutex<Option<String>>>,
    captured_chats: Arc<Mutex<Vec<(HeaderMap, Value, String)>>>,
    captured_admissions: Arc<Mutex<Vec<HeaderMap>>>,
    captured_runs: Arc<Mutex<Vec<Value>>>,
    catalog_fetches: Arc<AtomicUsize>,
    stale_catalog_once: Arc<Mutex<bool>>,
    takeover_once: Arc<Mutex<bool>>,
    release_claim_once: Arc<Mutex<bool>>,
    transient_429_remaining: Arc<AtomicUsize>,
    exhaust_first_token: Arc<Mutex<bool>>,
    strike_warning_chat: Arc<Mutex<bool>>,
    persistent_capacity_once: Arc<Mutex<bool>>,
    fail_catalog: Arc<Mutex<bool>>,
}

fn verify_sig(headers: &HeaderMap, method: &str, path: &str, body: &[u8], pub_b64: &str) {
    let key_id = headers
        .get("x-freebuff-device-key")
        .and_then(|v| v.to_str().ok())
        .expect("missing x-freebuff-device-key");
    assert_eq!(key_id, "key-e2e-1");
    let ts: i64 = headers
        .get("x-freebuff-device-ts")
        .and_then(|v| v.to_str().ok())
        .expect("missing x-freebuff-device-ts")
        .parse()
        .expect("invalid ts");
    let sig_b64 = headers
        .get("x-freebuff-device-sig")
        .and_then(|v| v.to_str().ok())
        .expect("missing x-freebuff-device-sig");
    let fetch_id = headers
        .get("x-freebuff-catalog-fetch")
        .and_then(|v| v.to_str().ok());
    assert!(
        verify_device_signature(method, path, ts, body, fetch_id, pub_b64, sig_b64),
        "Ed25519 signature invalid for {method} {path}"
    );
}

fn header_str<'a>(headers: &'a HeaderMap, name: &str) -> &'a str {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
}

async fn mock_me(headers: HeaderMap) -> Response {
    assert_eq!(header_str(&headers, "user-agent"), FREEBUFF_RUNTIME_UA);
    let auth = header_str(&headers, "authorization");
    let id = if auth.contains("tok-acc2") {
        "user-e2e-2"
    } else {
        "user-e2e-1"
    };
    Response::builder()
        .status(StatusCode::OK)
        .header("Content-Type", "application/json")
        .body(Body::from(json!({ "id": id, "email": "dev@example.com" }).to_string()))
        .unwrap()
}

async fn mock_device_keys(
    State(st): State<MockFreebuffState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    assert_eq!(header_str(&headers, "user-agent"), FREEBUFF_RUNTIME_UA);
    assert_eq!(body["client"], "cli");
    let pub_key = body["publicKey"].as_str().unwrap().to_string();
    *st.registered_pub_key.lock().unwrap() = Some(pub_key);
    Response::builder()
        .status(StatusCode::OK)
        .header("Content-Type", "application/json")
        .body(Body::from(json!({ "keyId": "key-e2e-1" }).to_string()))
        .unwrap()
}

async fn mock_models(State(st): State<MockFreebuffState>, headers: HeaderMap) -> Response {
    if *st.fail_catalog.lock().unwrap() {
        return Response::builder()
            .status(StatusCode::SERVICE_UNAVAILABLE)
            .header("Content-Type", "application/json")
            .body(Body::from(json!({ "error": "catalog_down" }).to_string()))
            .unwrap();
    }
    assert_eq!(header_str(&headers, "user-agent"), FREEBUFF_RUNTIME_UA);
    assert_eq!(header_str(&headers, "x-freebuff-catalog-protocol"), "1");
    assert_eq!(header_str(&headers, "x-freebuff-client"), "cli");
    if let Some(pub_b64) = st.registered_pub_key.lock().unwrap().clone() {
        verify_sig(&headers, "GET", "/api/v1/freebuff/models", b"", &pub_b64);
    }
    let n = st.catalog_fetches.fetch_add(1, Ordering::SeqCst) + 1;
    let payload = json!({
        "fetchId": format!("fbf1.fetch-{n}"),
        "rows": [
            {
                "key": "m-096e75164d",
                "handle": "fbm1.flash-fast",
                "displayName": "DeepSeek V4.1 Flash Fast",
                "access": "open",
                "legacyDigests": ["1e303ac563a6f9cc"],
                "contextWindow": 1048576
            },
            {
                "key": "m-61c26317cc",
                "handle": "fbm1.flash-slow",
                "displayName": "DeepSeek V4.1 Flash Slow",
                "access": "open",
                "legacyDigests": ["85e88c27c998a67e"],
                "contextWindow": 131072
            }
        ]
    });
    Response::builder()
        .status(StatusCode::OK)
        .header("Content-Type", "application/json")
        .body(Body::from(payload.to_string()))
        .unwrap()
}

async fn mock_admission(State(st): State<MockFreebuffState>, headers: HeaderMap) -> Response {
    assert_eq!(header_str(&headers, "user-agent"), FREEBUFF_RUNTIME_UA);
    assert_eq!(header_str(&headers, "x-freebuff-env"), FREEBUFF_ENV_FINGERPRINT);
    assert_eq!(header_str(&headers, "x-freebuff-multi-session"), "1");
    assert_eq!(header_str(&headers, "x-freebuff-purchase-continuity"), "1");
    assert_eq!(header_str(&headers, "x-freebuff-wallet-spend-limit"), "session");
    assert_eq!(header_str(&headers, "x-freebuff-catalog-protocol"), "1");
    if let Some(pub_b64) = st.registered_pub_key.lock().unwrap().clone() {
        verify_sig(&headers, "POST", "/api/v1/freebuff/session/admission", b"", &pub_b64);
    }
    st.captured_admissions.lock().unwrap().push(headers.clone());

    {
        let mut stale = st.stale_catalog_once.lock().unwrap();
        if *stale {
            *stale = false;
            return Response::builder()
                .status(StatusCode::CONFLICT)
                .header("Content-Type", "application/json")
                .body(Body::from(json!({ "error": "freebuff_catalog_stale" }).to_string()))
                .unwrap();
        }
    }
    {
        let mut takeover = st.takeover_once.lock().unwrap();
        if *takeover {
            *takeover = false;
            return Response::builder()
                .status(StatusCode::CONFLICT)
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "status": "premium_slot_taken",
                        "currentInstanceId": "cli:other-holder-123"
                    })
                    .to_string(),
                ))
                .unwrap();
        }
    }
    {
        let mut cap = st.persistent_capacity_once.lock().unwrap();
        if *cap {
            let inst = header_str(&headers, "x-freebuff-instance-id");
            if inst != "cli:slot-bound-holder" {
                return Response::builder()
                    .status(StatusCode::CONFLICT)
                    .header("Content-Type", "application/json")
                    .body(Body::from(
                        json!({
                            "status": "purchase_capacity",
                            "concurrency": "slot-bound",
                            "slotLimit": 1,
                            "currentInstanceId": "cli:slot-bound-holder"
                        })
                        .to_string(),
                    ))
                    .unwrap();
            }
            *cap = false;
        }
    }
    {
        let mut rel = st.release_claim_once.lock().unwrap();
        if *rel {
            *rel = false;
            return Response::builder()
                .status(StatusCode::CONFLICT)
                .header("Content-Type", "application/json")
                .body(Body::from(json!({ "status": "purchase_claim_released" }).to_string()))
                .unwrap();
        }
    }

    let auth = header_str(&headers, "authorization").to_string();
    {
        let mut exhaust = st.exhaust_first_token.lock().unwrap();
        if *exhaust && auth.contains("tok-acc1") {
            *exhaust = false;
            return Response::builder()
                .status(StatusCode::TOO_MANY_REQUESTS)
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({
                        "status": "rate_limited",
                        "pool": "freebucks",
                        "freebucksShortfall": 15,
                        "retryAfterMs": 3600000
                    })
                    .to_string(),
                ))
                .unwrap();
        }
    }

    if st.transient_429_remaining.load(Ordering::SeqCst) > 0 {
        st.transient_429_remaining.fetch_sub(1, Ordering::SeqCst);
        return Response::builder()
            .status(StatusCode::TOO_MANY_REQUESTS)
            .header("Content-Type", "application/json")
            .body(Body::from(
                json!({
                    "status": "rate_limited",
                    "message": "temporary throttle"
                })
                .to_string(),
            ))
            .unwrap();
    }

    // Grant m-61c26317cc (fbm1.flash-slow) even when fast was requested, verifying swap
    let inst = header_str(&headers, "x-freebuff-instance-id").to_string();
    Response::builder()
        .status(StatusCode::OK)
        .header("Content-Type", "application/json")
        .body(Body::from(
            json!({
                "status": "active",
                "instanceId": inst,
                "model": "m-61c26317cc"
            })
            .to_string(),
        ))
        .unwrap()
}

async fn mock_session_get() -> Response {
    Response::builder()
        .status(StatusCode::OK)
        .header("Content-Type", "application/json")
        .body(Body::from(
            json!({
                "status": "active",
                "accessTier": "limited",
                "instanceId": "cli:live-1",
                "model": "m-096e75164d",
                "remainingMs": 1_800_000,
                "freebucks": {
                    "balance": 10,
                    "daily": { "limit": 25, "spent": 15, "remaining": 10, "resetAt": "2026-12-20T00:00:00.000Z" },
                    "wallet": { "balance": 5 }
                },
                "rateLimitsByModel": {
                    "m-096e75164d": { "model": "m-096e75164d", "limit": 6, "pool": "limited", "poolLabel": "Daily", "recentCount": 2 }
                }
            })
            .to_string(),
        ))
        .unwrap()
}

async fn mock_agent_runs(State(st): State<MockFreebuffState>, Json(body): Json<Value>) -> Response {
    st.captured_runs.lock().unwrap().push(body.clone());
    if body["action"] == "START" {
        assert_eq!(body["agentId"], "base3-free-catalog");
        return Response::builder()
            .status(StatusCode::OK)
            .header("Content-Type", "application/json")
            .body(Body::from(json!({ "runId": "run-e2e-abc" }).to_string()))
            .unwrap();
    }
    Response::builder()
        .status(StatusCode::OK)
        .header("Content-Type", "application/json")
        .body(Body::from(json!({ "ok": true }).to_string()))
        .unwrap()
}

async fn mock_chat(
    State(st): State<MockFreebuffState>,
    headers: HeaderMap,
    raw_body: axum::body::Bytes,
) -> Response {
    assert_eq!(header_str(&headers, "user-agent"), FREEBUFF_CHAT_UA);
    assert_eq!(header_str(&headers, "x-freebuff-sse-gzip-recovery"), "1");
    assert_eq!(header_str(&headers, "x-freebuff-catalog-protocol"), "1");
    assert!(
        !header_str(&headers, "x-freebuff-catalog-fetch").is_empty(),
        "missing x-freebuff-catalog-fetch on chat"
    );
    assert!(
        header_str(&headers, "content-encoding").is_empty(),
        "chat body must not be gzip-compressed after signing"
    );

    if let Some(pub_b64) = st.registered_pub_key.lock().unwrap().clone() {
        verify_sig(&headers, "POST", "/api/v1/chat/completions", &raw_body, &pub_b64);
    }

    let body: Value = serde_json::from_slice(&raw_body).unwrap();
    let auth = header_str(&headers, "authorization").to_string();
    st.captured_chats.lock().unwrap().push((headers, body, auth));

    if *st.strike_warning_chat.lock().unwrap() {
        return Response::builder()
            .status(StatusCode::FORBIDDEN)
            .header("Content-Type", "application/json")
            .body(Body::from(
                json!({
                    "error": "third_party_client_warning",
                    "message": "Freebuff free mode only works through official clients. Strike 3 of 5."
                })
                .to_string(),
            ))
            .unwrap();
    }

    let sse = concat!(
        "data: {\"id\":\"chatcmpl-fb\",\"object\":\"chat.completion.chunk\",\"created\":1760000000,\"model\":\"fbm1.flash-slow\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"hello from freebuff\"},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":3,\"total_tokens\":13}}\n\n",
        "data: [DONE]\n\n"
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
    mock: MockFreebuffState,
    accounts: &[(&str, &str)],
) -> (String, Store, Arc<MihomoController>, PathBuf) {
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
        .route("/api/v1/me", get(mock_me))
        .route("/api/v1/freebuff/device-keys", post(mock_device_keys))
        .route("/api/v1/freebuff/models", get(mock_models))
        .route("/api/v1/freebuff/session/admission", post(mock_admission))
        .route("/api/v1/freebuff/session", get(mock_session_get))
        .route("/api/v1/agent-runs", post(mock_agent_runs))
        .route("/api/v1/chat/completions", post(mock_chat))
        .with_state(mock);

    let mock_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mock_addr = mock_listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(mock_listener, mock_router).await;
    });

    let work_dir = std::env::temp_dir().join(format!(
        "tesie-fb-e2e-{}-{}",
        std::process::id(),
        TEST_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let key_path = work_dir.join("freebuff-device-key.json");
    let store = Store::connect_in_memory().await.unwrap();
    let ctl_port = free_port().await;
    let mihomo = MihomoController::start_managed(
        MihomoConfig {
            bin_path: mihomo_bin,
            work_dir: work_dir.clone(),
            ctl_addr: format!("127.0.0.1:{ctl_port}"),
            ctl_secret: "e2e-fb-secret".into(),
            allow_loopback_targets: true,
            insecure_skip_verify: false,
        },
        &store,
    )
    .await
    .unwrap();

    for (label, token) in accounts {
        tesie_providers::freebuff::oauth::import_freebuff_token(
            &store,
            Some(label),
            Some(&format!("{label}@example.com")),
            token,
        )
        .await
        .unwrap();
    }

    let fb_engine = Arc::new(FreebuffEngine::new_with_options(
        store.clone(),
        mihomo.clone(),
        format!("http://{mock_addr}/api/v1"),
        Some(key_path),
        Some(5),
    ));
    let selector = Arc::new(IpPoolSelector::new(store.clone()));
    let oc_engine = Arc::new(
        OpenCodeEngine::new(
            store.clone(),
            mihomo.clone(),
            selector,
            OpenCodeConfig::default(),
        )
        .with_freebuff(fb_engine),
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

    (format!("http://{app_addr}"), store, mihomo, work_dir)
}

#[tokio::test]
async fn e2e_freebuff_har_replay_conversation_and_quota() {
    let mock = MockFreebuffState {
        stale_catalog_once: Arc::new(Mutex::new(true)),
        takeover_once: Arc::new(Mutex::new(true)),
        release_claim_once: Arc::new(Mutex::new(true)),
        ..Default::default()
    };
    let (base, _store, mihomo, work_dir) = setup_app(mock.clone(), &[("acc1", "tok-acc1")]).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();

    // /v1/models includes updated Freebuff catalog without Codex collisions
    let models_json: Value = client
        .get(format!("{base}/v1/models"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let model_ids: Vec<&str> = models_json["data"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|m| m["id"].as_str())
        .collect();
    assert!(model_ids.contains(&"deepseek-v4-flash"));
    assert!(model_ids.contains(&"fbc-deepseek-flash-slow"));
    assert!(model_ids.contains(&"openai-gpt-6-luna"));
    assert!(!model_ids.contains(&"minimax-m3"));

    // Turn 1: exercises stale catalog refresh, slot takeover, claim release, Ed25519 sig, Buffy prompt, and granted handle swap
    let r1: Value = client
        .post(format!("{base}/v1/chat/completions"))
        .header("x-session-id", "conv-e2e-1")
        .json(&json!({
            "model": "freebuff/deepseek-v4-flash",
            "stream": false,
            "messages": [
                { "role": "developer", "content": "You are Claude Code, Anthropic's official CLI." },
                { "role": "user", "content": "hi" }
            ]
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(r1["choices"][0]["message"]["content"], "hello from freebuff");

    // Verify catalog refresh happened due to 409 freebuff_catalog_stale
    assert_eq!(mock.catalog_fetches.load(Ordering::SeqCst), 2);
    // Verify takeover header was sent
    let admissions = mock.captured_admissions.lock().unwrap().clone();
    assert!(
        admissions
            .iter()
            .any(|h| header_str(h, "x-freebuff-takeover-instance-id") == "cli:other-holder-123"),
        "expected slot takeover header"
    );

    // Turn 2: reuses instanceId, trace_session_id, client_id, run_id without re-starting agent run
    let r2: Value = client
        .post(format!("{base}/v1/chat/completions"))
        .header("x-session-id", "conv-e2e-1")
        .json(&json!({
            "model": "freebuff/deepseek-v4-flash",
            "stream": false,
            "messages": [{ "role": "user", "content": "follow-up" }]
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(r2["choices"][0]["message"]["content"], "hello from freebuff");

    let chats = mock.captured_chats.lock().unwrap().clone();
    assert_eq!(chats.len(), 2);
    let (h1, b1, _) = &chats[0];
    let (_, b2, _) = &chats[1];

    // Exact granted handle swap from admission.model (m-61c26317cc -> fbm1.flash-slow)
    assert_eq!(b1["model"], "fbm1.flash-slow");
    assert_eq!(b1["stream"], true);
    assert_eq!(b1["provider"]["data_collection"], "deny");
    assert_eq!(header_str(h1, "x-freebuff-acting-user-id"), "user-e2e-1");
    let sys_content = b1["messages"][0]["content"].as_str().unwrap();
    assert!(sys_content.starts_with(FREEBUFF_PERSONA));
    assert!(!sys_content.contains("Claude Code"));

    // Conversation continuity across turns
    assert_eq!(b1["codebuff_metadata"]["run_id"], "run-e2e-abc");
    assert_eq!(b2["codebuff_metadata"]["run_id"], "run-e2e-abc");
    assert_eq!(
        b1["codebuff_metadata"]["freebuff_instance_id"],
        b2["codebuff_metadata"]["freebuff_instance_id"]
    );
    assert_eq!(
        b1["codebuff_metadata"]["trace_session_id"],
        b2["codebuff_metadata"]["trace_session_id"]
    );
    assert_eq!(
        b1["codebuff_metadata"]["client_id"],
        b2["codebuff_metadata"]["client_id"]
    );
    assert_eq!(mock.captured_runs.lock().unwrap().len(), 1);

    // Live quota refresh
    let quota_res: Value = client
        .post(format!("{base}/api/admin/freebuff/quotas/refresh"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(quota_res["refreshed"], 1);
    let accts: Value = client
        .get(format!("{base}/api/admin/freebuff/accounts"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let q = &accts["accounts"][0]["quota"];
    assert_eq!(q["freebucks_daily_limit"], 25.0);
    assert_eq!(q["freebucks_daily_remaining"], 10.0);
    assert_eq!(q["freebucks_wallet_balance"], 5.0);
    assert_eq!(q["limited_sessions_total"], 6);
    assert_eq!(q["limited_sessions_used_today"], 2);

    mihomo.shutdown();
    let _ = std::fs::remove_dir_all(&work_dir);
}

#[tokio::test]
async fn e2e_freebuff_session_preserving_fallback() {
    let mock = MockFreebuffState {
        transient_429_remaining: Arc::new(AtomicUsize::new(1)),
        ..Default::default()
    };
    let (base, store, mihomo, work_dir) =
        setup_app(mock.clone(), &[("acc1", "tok-acc1"), ("acc2", "tok-acc2")]).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();

    // Pin strategy to fallback so acc1 is always tried first
    let cfg_res = client
        .put(format!("{base}/api/admin/providers/freebuff/config"))
        .json(&json!({ "routing_strategy": "fallback" }))
        .send()
        .await
        .unwrap();
    assert_eq!(cfg_res.status(), 200);

    // Transient 429 stays on acc1 and retries without cooling or touching acc2
    let r1 = client
        .post(format!("{base}/v1/chat/completions"))
        .json(&json!({
            "model": "freebuff/deepseek-v4-flash",
            "stream": false,
            "messages": [{ "role": "user", "content": "transient check" }]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(r1.status(), 200);
    {
        let chats = mock.captured_chats.lock().unwrap();
        assert_eq!(chats.len(), 1);
        assert!(chats[0].2.contains("tok-acc1"), "expected transient 429 to stay on acc1");
    }
    let conns = store.connections().list_for_provider("freebuff").await.unwrap();
    let acc1 = conns.iter().find(|c| c.name == "acc1").unwrap();
    assert!(acc1.cooldown_until.is_none(), "transient 429 must not cool down acc1");

    // Exhausted Freebucks 429 cools down acc1 and rotates to acc2
    *mock.exhaust_first_token.lock().unwrap() = true;
    let r2 = client
        .post(format!("{base}/v1/chat/completions"))
        .json(&json!({
            "model": "freebuff/deepseek-v4-flash",
            "stream": false,
            "messages": [{ "role": "user", "content": "exhaustion check" }]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(r2.status(), 200);
    {
        let chats = mock.captured_chats.lock().unwrap();
        assert_eq!(chats.len(), 2);
        assert!(chats[1].2.contains("tok-acc2"), "expected exhaustion to rotate to acc2");
    }
    let conns_after = store.connections().list_for_provider("freebuff").await.unwrap();
    let acc1_after = conns_after.iter().find(|c| c.name == "acc1").unwrap();
    assert!(acc1_after.cooldown_until.is_some(), "exhausted Freebucks must cool down acc1");

    mihomo.shutdown();
    let _ = std::fs::remove_dir_all(&work_dir);
}

#[tokio::test]
async fn e2e_freebuff_strike_guard_catalog_guard_and_slot_sharing() {
    // 1. Strike guard: 403 third_party_client_warning auto-pauses acc1, returns HTTP 403 (not 502), never rotates to acc2
    let mock = MockFreebuffState {
        strike_warning_chat: Arc::new(Mutex::new(true)),
        ..Default::default()
    };
    let (base, store, mihomo, work_dir) =
        setup_app(mock.clone(), &[("acc1", "tok-acc1"), ("acc2", "tok-acc2")]).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    client
        .put(format!("{base}/api/admin/providers/freebuff/config"))
        .json(&json!({ "routing_strategy": "fallback" }))
        .send()
        .await
        .unwrap();

    let resp = client
        .post(format!("{base}/v1/chat/completions"))
        .json(&json!({
            "model": "freebuff/deepseek-v4-flash",
            "stream": false,
            "messages": [{ "role": "user", "content": "hi" }]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 403, "strike warning must return non-retryable HTTP 403");
    let body: Value = resp.json().await.unwrap();
    assert!(
        body["error"]["message"].as_str().unwrap_or("").contains("Auto-paused"),
        "expected auto-pause warning in error message: {body}"
    );
    let conns = store.connections().list_for_provider("freebuff").await.unwrap();
    let acc1 = conns.iter().find(|c| c.name == "acc1").unwrap();
    let acc2 = conns.iter().find(|c| c.name == "acc2").unwrap();
    assert!(!acc1.enabled, "acc1 must be auto-paused on strike warning");
    assert!(acc2.enabled, "acc2 must remain untouched");
    assert_eq!(mock.captured_chats.lock().unwrap().len(), 1, "must not rotate to acc2");

    // 2. Single-slot purchase_capacity adopts currentInstanceId and shares slot across different x-session-ids
    *mock.strike_warning_chat.lock().unwrap() = false;
    *mock.persistent_capacity_once.lock().unwrap() = true;
    let r_slot1 = client
        .post(format!("{base}/v1/chat/completions"))
        .header("x-session-id", "playground-tab")
        .json(&json!({
            "model": "freebuff/deepseek-v4-flash",
            "stream": false,
            "messages": [{ "role": "user", "content": "slot test 1" }]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(r_slot1.status(), 200);
    let r_slot2 = client
        .post(format!("{base}/v1/chat/completions"))
        .header("x-session-id", "cli-tab")
        .json(&json!({
            "model": "freebuff/deepseek-v4-flash",
            "stream": false,
            "messages": [{ "role": "user", "content": "slot test 2" }]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(r_slot2.status(), 200);
    {
        let chats = mock.captured_chats.lock().unwrap();
        assert_eq!(chats[1].1["codebuff_metadata"]["freebuff_instance_id"], "cli:slot-bound-holder");
        assert_eq!(chats[2].1["codebuff_metadata"]["freebuff_instance_id"], "cli:slot-bound-holder");
    }

    // 3. Catalog outage refuses to send raw model string to /session/admission
    let admissions_before = mock.captured_admissions.lock().unwrap().len();
    *mock.fail_catalog.lock().unwrap() = true;
    let (base2, _store2, mihomo2, work_dir2) = setup_app(mock.clone(), &[("acc3", "tok-acc3")]).await;
    let r_cat = client
        .post(format!("{base2}/v1/chat/completions"))
        .json(&json!({
            "model": "freebuff/openai-gpt-6.1-terra",
            "stream": false,
            "messages": [{ "role": "user", "content": "catalog down" }]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(r_cat.status(), 503);
    assert_eq!(
        mock.captured_admissions.lock().unwrap().len(),
        admissions_before,
        "must not hit /session/admission with raw model string when catalog is unavailable"
    );

    mihomo.shutdown();
    mihomo2.shutdown();
    let _ = std::fs::remove_dir_all(&work_dir);
    let _ = std::fs::remove_dir_all(&work_dir2);
}
