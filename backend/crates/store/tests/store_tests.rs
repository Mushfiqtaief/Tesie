use tesie_core::{IpQuotaStatus, TesRouteError};
use tesie_store::keys::CreateApiKeyInput;
use tesie_store::proxies::CreateProxyInput;
use tesie_store::quotas::UpdateIpQuotaLimitsInput;
use tesie_store::settings::UpdateSettingsInput;
use tesie_store::{now_ms, Store};

#[tokio::test]
async fn shared_exit_ip_shares_quota_bucket_and_rotates_on_cooldown() {
    let store = Store::connect_in_memory().await.unwrap();
    store
        .settings()
        .update_settings(UpdateSettingsInput {
            strict_proxy_mode: Some(true),
            ..Default::default()
        })
        .await
        .unwrap();

    let p1 = store
        .proxies()
        .upsert_proxy(CreateProxyInput {
            name: "p1".into(),
            proxy_url: Some("http://127.0.0.1:8001".into()),
            enabled: Some(true),
            ..Default::default()
        })
        .await
        .unwrap();
    let p2 = store
        .proxies()
        .upsert_proxy(CreateProxyInput {
            name: "p2".into(),
            proxy_url: Some("socks5://127.0.0.1:8002".into()),
            enabled: Some(true),
            ..Default::default()
        })
        .await
        .unwrap();
    let p3 = store
        .proxies()
        .upsert_proxy(CreateProxyInput {
            name: "p3".into(),
            proxy_url: Some("http://127.0.0.1:8003".into()),
            enabled: Some(true),
            ..Default::default()
        })
        .await
        .unwrap();

    assert_eq!(p1.proxy_type, "http");
    assert_eq!(p2.proxy_type, "socks5");

    let t0 = now_ms();
    // p1 and p2 share exit IP 103.35.111.126; p3 has 198.51.100.77
    store
        .proxies()
        .update_proxy_probe(&p1.id, "103.35.111.126", 45, t0)
        .await
        .unwrap();
    store
        .proxies()
        .update_proxy_probe(&p2.id, "103.35.111.126", 55, t0)
        .await
        .unwrap();
    store
        .proxies()
        .update_proxy_probe(&p3.id, "198.51.100.77", 80, t0)
        .await
        .unwrap();

    // Candidates deduplicate by egress IP -> p1 (for 103.35.111.126) and p3 (for 198.51.100.77)
    let candidates = store.quotas().select_candidates(t0, true).await.unwrap();
    assert_eq!(candidates.len(), 2);
    assert_eq!(candidates[0].proxy.name, "p1");
    assert_eq!(candidates[1].proxy.name, "p3");

    // If p1 fails Mihomo delay test (`alive = false`), p2 (healthy on same IP) takes over!
    store
        .proxies()
        .sync_mihomo_delay("p1", false, None, t0 + 500)
        .await
        .unwrap();
    let failover_same_ip = store
        .quotas()
        .select_candidates(t0 + 500, true)
        .await
        .unwrap();
    assert_eq!(failover_same_ip.len(), 2);
    assert_eq!(failover_same_ip[0].proxy.name, "p2");

    // Rate-limit 103.35.111.126 -> both p1 and p2 are excluded because they share the ip_key!
    store
        .quotas()
        .record_rate_limit("103.35.111.126", None, "429 FreeUsageLimitError", t0)
        .await
        .unwrap();

    let after_rl = store
        .quotas()
        .select_candidates(t0 + 1_000, true)
        .await
        .unwrap();
    assert_eq!(after_rl.len(), 1);
    assert_eq!(after_rl[0].proxy.name, "p3");
    assert_eq!(after_rl[0].quota.ip_key, "198.51.100.77");

    // Default queued re-probe delay is 30 seconds (30_000 ms) when explicit_cooldown_ms is None
    let earliest = store
        .quotas()
        .earliest_cooldown_until(t0 + 1_000, true)
        .await
        .unwrap();
    assert_eq!(earliest, Some(t0 + 30_000));

    // At 29 minutes, queued node is still skipped
    let still_cooling = store
        .quotas()
        .select_candidates(t0 + 29 * 60_000, true)
        .await
        .unwrap();
    assert_eq!(still_cooling.len(), 1);

    // Even after 30+ minutes, queued node MUST NOT auto-promote to live without a successful probe!
    let still_queued_until_verified = store
        .quotas()
        .select_candidates(t0 + 30 * 60_000 + 1_000, true)
        .await
        .unwrap();
    assert_eq!(still_queued_until_verified.len(), 1);

    // Only once live probe/reset confirms availability does the IP return to the live pool
    let t_recover = t0 + 30 * 60_000 + 2_000;
    store
        .quotas()
        .reset_ip_quota("103.35.111.126", t_recover)
        .await
        .unwrap();
    store
        .quotas()
        .record_probe_available("103.35.111.126", t_recover)
        .await
        .unwrap();
    let recovered = store
        .quotas()
        .select_candidates(t_recover, true)
        .await
        .unwrap();
    assert_eq!(recovered.len(), 2);
    assert_eq!(recovered[0].quota.status, IpQuotaStatus::Active);
}

#[tokio::test]
async fn soft_cap_and_window_rollover_and_api_key_quota() {
    let store = Store::connect_in_memory().await.unwrap();
    let settings = store.settings().get_settings().await.unwrap();
    assert_eq!(settings.proxy_test_interval_sec, 15);

    let p = store
        .proxies()
        .upsert_proxy(CreateProxyInput {
            name: "alpha".into(),
            proxy_url: Some("socks5://127.0.0.1:9001".into()),
            enabled: Some(true),
            ..Default::default()
        })
        .await
        .unwrap();
    let t0 = 1_700_000_000_000_i64;
    store
        .proxies()
        .update_proxy_probe(&p.id, "203.0.113.10", 20, t0)
        .await
        .unwrap();
    store
        .quotas()
        .update_ip_quota_limits(
            "203.0.113.10",
            UpdateIpQuotaLimitsInput {
                window_duration_ms: Some(10_000),
                max_requests_per_window: Some(Some(1)),
                max_tokens_per_window: None,
            },
            t0,
        )
        .await
        .unwrap();

    // First selection succeeds
    let c1 = store.quotas().select_candidates(t0, true).await.unwrap();
    assert_eq!(c1.len(), 1);
    store
        .quotas()
        .record_success("203.0.113.10", 50, 25, t0 + 100)
        .await
        .unwrap();

    // Soft cap of 1 request reached -> excluded until window rolls over
    let c2 = store
        .quotas()
        .select_candidates(t0 + 5_000, true)
        .await
        .unwrap();
    assert!(c2.is_empty());

    // After window_duration_ms elapses -> resets and returns
    let c3 = store
        .quotas()
        .select_candidates(t0 + 12_000, true)
        .await
        .unwrap();
    assert_eq!(c3.len(), 1);
    assert_eq!(c3[0].quota.requests_in_window, 0);
    assert_eq!(c3[0].quota.total_requests, 1);

    // API key quota verification
    let created = store
        .keys()
        .create_key(CreateApiKeyInput {
            name: "test-key".into(),
            quota_tokens_limit: Some(100),
            quota_requests_limit: Some(2),
        })
        .await
        .unwrap();
    let rec = store
        .keys()
        .verify_and_check_quota(&created.raw_key)
        .await
        .unwrap();
    assert_eq!(rec.id, created.record.id);

    store.keys().add_usage(&rec.id, 100, t0).await.unwrap();
    let err = store
        .keys()
        .verify_and_check_quota(&created.raw_key)
        .await
        .unwrap_err();
    assert!(matches!(err, TesRouteError::ApiKeyQuotaExceeded(_)));
}

#[tokio::test]
async fn node_sequential_naming_structured_edit_and_batch_delete() {
    use tesie_store::proxies::UpdateProxyInput;

    let store = Store::connect_in_memory().await.unwrap();

    // Auto-name single proxy -> NODE - 1
    let n1 = store
        .proxies()
        .upsert_proxy(CreateProxyInput {
            proxy_type: Some("socks5".into()),
            host: Some("10.0.0.1".into()),
            port: Some(1080),
            username: Some("alice".into()),
            password: Some("s3cr3t".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(n1.name, "NODE - 1");
    assert_eq!(n1.host.as_deref(), Some("10.0.0.1"));
    assert_eq!(n1.port, Some(1080));
    assert_eq!(n1.username.as_deref(), Some("alice"));
    assert_eq!(n1.password.as_deref(), Some("s3cr3t"));

    // Batch import maintains sequential NODE - 2, NODE - 3
    let imported = store
        .proxies()
        .bulk_import_proxy_urls("socks5://10.0.0.2:1081#custom\nhttp://bob:pw@10.0.0.3:8080\n")
        .await
        .unwrap();
    assert_eq!(imported.len(), 2);
    assert_eq!(imported[0].name, "NODE - 2");
    assert_eq!(imported[1].name, "NODE - 3");
    assert_eq!(imported[1].username.as_deref(), Some("bob"));

    // Structured edit updates host, port, type, user, password
    let edited = store
        .proxies()
        .update_proxy(
            &n1.id,
            UpdateProxyInput {
                name: Some("NODE - 1".into()),
                proxy_type: Some("http".into()),
                host: Some("10.0.0.99".into()),
                port: Some(3128),
                username: Some(Some("charlie".into())),
                password: Some(Some("newpw".into())),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(edited.proxy_type, "http");
    assert_eq!(edited.host.as_deref(), Some("10.0.0.99"));
    assert_eq!(edited.port, Some(3128));
    assert_eq!(edited.username.as_deref(), Some("charlie"));
    assert_eq!(edited.password.as_deref(), Some("newpw"));

    // Batch delete removes selected external proxies
    let deleted = store
        .proxies()
        .delete_proxies_batch(&[imported[0].id.clone(), imported[1].id.clone()])
        .await
        .unwrap();
    assert_eq!(deleted, 2);
}

#[tokio::test]
async fn quotas_respect_selected_proxy_config() {
    use tesie_store::provider_configs::UpdateProviderConfigInput;

    let store = Store::connect_in_memory().await.unwrap();
    let p1 = store
        .proxies()
        .upsert_proxy(CreateProxyInput {
            proxy_type: Some("socks5".into()),
            host: Some("10.10.0.1".into()),
            port: Some(1080),
            ..Default::default()
        })
        .await
        .unwrap();
    let p2 = store
        .proxies()
        .upsert_proxy(CreateProxyInput {
            proxy_type: Some("socks5".into()),
            host: Some("10.10.0.2".into()),
            port: Some(1080),
            ..Default::default()
        })
        .await
        .unwrap();

    let cfg = store
        .provider_configs()
        .update_config(
            "opencode",
            UpdateProviderConfigInput {
                proxy_mode: Some("selected".into()),
                selected_proxy_ids: Some(vec![p1.id.clone()]),
                ..Default::default()
            },
        )
        .await
        .unwrap();

    let scoped = store.quotas().list_ip_quotas_for_config(&cfg).await.unwrap();
    assert_eq!(scoped.len(), 1);
    assert_eq!(scoped[0].proxies, vec![p1.name]);
    assert_ne!(scoped[0].quota.ip_key, p2.ip_key());
}

#[tokio::test]
async fn admin_password_is_hashed_and_verifiable() {
    let store = Store::connect_in_memory().await.unwrap();
    store
        .settings()
        .set_admin_password(Some("correct horse battery staple"))
        .await
        .unwrap();

    let stored = store.settings().get_admin_password().await.unwrap().unwrap();
    assert!(
        stored.starts_with("$argon2id$"),
        "password must be stored as an Argon2id PHC string, got {stored}"
    );
    assert!(!stored.contains("correct horse"));

    assert!(
        store
            .settings()
            .verify_admin_password("correct horse battery staple")
            .await
            .unwrap()
    );
    assert!(
        !store
            .settings()
            .verify_admin_password("wrong password")
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn legacy_plaintext_password_verifies_and_is_upgraded_in_place() {
    let store = Store::connect_in_memory().await.unwrap();
    sqlx::query(
        "INSERT INTO settings (key, value, updated_at) VALUES ('admin_password', ?, ?)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
    )
    .bind("hunter2")
    .bind(now_ms())
    .execute(store.pool())
    .await
    .unwrap();

    assert!(
        store
            .settings()
            .verify_admin_password("hunter2")
            .await
            .unwrap()
    );

    let stored = store.settings().get_admin_password().await.unwrap().unwrap();
    assert!(
        stored.starts_with("$argon2id$"),
        "plaintext row should be re-hashed after a successful unlock, got {stored}"
    );
    assert!(
        store
            .settings()
            .verify_admin_password("hunter2")
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn verify_admin_password_is_false_when_unset() {
    let store = Store::connect_in_memory().await.unwrap();
    assert!(
        !store
            .settings()
            .verify_admin_password("")
            .await
            .unwrap()
    );
    assert!(!store.settings().has_admin_password().await.unwrap());
}

#[tokio::test]
async fn backup_never_contains_the_admin_credential() {
    let store = Store::connect_in_memory().await.unwrap();
    store
        .settings()
        .set_admin_password(Some("super-secret-dashboard-pw"))
        .await
        .unwrap();

    let full = store.backup().export_backup(true).await.unwrap();
    let full_text = full.to_string();
    assert!(
        full["settings"]["admin_password"].is_null(),
        "full backup must not carry the admin credential"
    );
    assert!(!full_text.contains("super-secret-dashboard-pw"));
    assert!(!full_text.contains("$argon2"));

    let sanitized = store.backup().export_backup(false).await.unwrap();
    assert!(sanitized["settings"]["admin_password"].is_null());
}

#[tokio::test]
async fn response_cache_and_pruning_roundtrip() {
    let store = Store::connect_in_memory().await.unwrap();
    let cache = store.response_cache();

    // 1. Initial state
    let stats = cache.get_stats().await.unwrap();
    assert_eq!(stats.total_entries, 0);

    // 2. Set an entry
    let record = tesie_core::ResponseCacheRecord {
        cache_key: "hash-123".into(),
        model: "deepseek-v4.1-flash".into(),
        source_format: "openai-chat".into(),
        response_payload: r#"{"id":"chatcmpl-1","choices":[{"message":{"content":"Hello world"}}]}"#.into(),
        prompt_tokens: 10,
        completion_tokens: 5,
        total_tokens: 15,
        created_at: now_ms(),
        expires_at: now_ms() + 3600_000,
        hit_count: 0,
        last_hit_at: None,
    };
    cache.set(&record, 100).await.unwrap();

    // 3. Get entry -> hit
    let hit = cache.get("hash-123").await.unwrap();
    assert!(hit.is_some());
    let hit_record = hit.unwrap();
    assert_eq!(hit_record.model, "deepseek-v4.1-flash");
    assert_eq!(hit_record.prompt_tokens, 10);

    // 4. Record miss
    cache.record_miss().await.unwrap();

    // 5. Check stats
    let stats = cache.get_stats().await.unwrap();
    assert_eq!(stats.total_entries, 1);
    assert_eq!(stats.hit_count, 1);
    assert_eq!(stats.miss_count, 1);
    assert_eq!(stats.tokens_saved, 15);

    // 6. Purge
    let deleted = cache.purge_all().await.unwrap();
    assert_eq!(deleted, 1);
    assert_eq!(cache.count().await.unwrap(), 0);
}

#[tokio::test]
async fn prune_logs_respects_time_and_max_entries() {
    let store = Store::connect_in_memory().await.unwrap();
    let usage = store.usage();

    // Insert 10 sample logs directly with custom timestamps
    let now = now_ms();
    for i in 0..10 {
        let ts = if i < 3 {
            now - (40 * 86_400 * 1000) // 40 days old
        } else {
            now - (i * 1000)
        };
        sqlx::query(
            "INSERT INTO usage_logs (
                request_id, provider_id, model, proxy_name,
                status_code, prompt_tokens, cached_tokens, completion_tokens, total_tokens,
                latency_ms, created_at
             ) VALUES (?, 'test', 'test-model', 'direct', 200, 10, 0, 5, 15, 100, ?)",
        )
        .bind(format!("req-{i}"))
        .bind(ts)
        .execute(store.pool())
        .await
        .unwrap();
    }

    assert_eq!(usage.count_logs().await.unwrap(), 10);

    // Prune logs older than 30 days -> should delete 3
    let deleted_days = usage.prune_logs(Some(30), None).await.unwrap();
    assert_eq!(deleted_days, 3);
    assert_eq!(usage.count_logs().await.unwrap(), 7);

    // Prune logs exceeding max 4 -> should delete 3
    let deleted_capacity = usage.prune_logs(None, Some(4)).await.unwrap();
    assert_eq!(deleted_capacity, 3);
    assert_eq!(usage.count_logs().await.unwrap(), 4);
}

/// The dashboard `/status` endpoint counts active/cooling IPs with SQL
/// aggregates instead of materializing the quota list. This pins the cheap path
/// to the same numbers the list-based path produced, so the optimization cannot
/// silently drift from the old semantics.
#[tokio::test]
async fn status_counts_match_the_materialized_quota_list() {
    let store = Store::connect_in_memory().await.unwrap();
    let now = now_ms();

    // Three distinct exit IPs.
    for (i, ip) in ["203.0.113.11", "203.0.113.12", "203.0.113.13"]
        .iter()
        .enumerate()
    {
        let p = store
            .proxies()
            .upsert_proxy(CreateProxyInput {
                name: format!("NODE - {}", i + 1),
                proxy_type: Some("socks5".into()),
                host: Some(format!("10.0.0.{}", i + 1)),
                port: Some(1080),
                username: None,
                password: None,
                proxy_url: Some(format!("socks5://10.0.0.{}:1080", i + 1)),
                raw_outbound_json: None,
                enabled: Some(true),
            })
            .await
            .unwrap();
        store
            .proxies()
            .update_proxy_probe(&p.id, ip, 10, now)
            .await
            .unwrap();
    }

    let cfg = store
        .provider_configs()
        .get_or_default("opencode")
        .await
        .unwrap();

    // Put one IP into cooldown so both counters are non-trivial.
    store
        .quotas()
        .record_rate_limit("203.0.113.12", Some(now + 600_000), "test", now)
        .await
        .unwrap();

    let listed = store.quotas().list_ip_quotas_for_config(&cfg).await.unwrap();
    let listed_active = listed
        .iter()
        .filter(|q| q.quota.status == IpQuotaStatus::Active)
        .count() as i64;
    let listed_cooling = listed
        .iter()
        .filter(|q| q.quota.status == IpQuotaStatus::Cooldown)
        .count() as i64;

    let counted_active = store
        .quotas()
        .count_live_ip_quotas_by_status("active", false)
        .await
        .unwrap();
    let counted_cooling = store
        .quotas()
        .count_live_ip_quotas_by_status("cooldown", false)
        .await
        .unwrap();

    assert!(listed_cooling >= 1, "expected at least one cooling IP");
    assert_eq!(
        counted_active, listed_active,
        "active count must match the materialized list"
    );
    assert_eq!(
        counted_cooling, listed_cooling,
        "cooling count must match the materialized list"
    );
}

#[tokio::test]
async fn model_overrides_crud_and_provider_isolation() {
    let store = Store::connect_in_memory().await.unwrap();

    let saved = store
        .model_overrides()
        .upsert(
            "opencode",
            tesie_store::UpsertModelOverrideInput {
                model_id: "oc/deepseek-v4.1-flash-free".into(),
                display_name: Some("DeepSeek Custom".into()),
                context_length: Some(500_000),
                max_input_tokens: Some(450_000),
                max_output_tokens: Some(64_000),
                vision: Some(true),
                reasoning: Some(false),
                audio: Some(false),
                tool_call: Some(true),
            },
        )
        .await
        .unwrap();

    assert_eq!(saved.provider_id, "opencode");
    assert_eq!(saved.context_length, Some(500_000));
    assert_eq!(saved.reasoning, Some(false));

    // Another provider's overrides remain isolated
    store
        .model_overrides()
        .upsert(
            "ovh",
            tesie_store::UpsertModelOverrideInput {
                model_id: "ovh/llama-3.3-70b".into(),
                context_length: Some(262_144),
                ..Default::default()
            },
        )
        .await
        .unwrap();

    let oc_list = store
        .model_overrides()
        .list_for_provider("opencode")
        .await
        .unwrap();
    assert_eq!(oc_list.len(), 1);
    assert_eq!(oc_list[0].display_name.as_deref(), Some("DeepSeek Custom"));

    let deleted = store
        .model_overrides()
        .delete("opencode", "oc/deepseek-v4.1-flash-free")
        .await
        .unwrap();
    assert!(deleted);
    assert!(
        store
            .model_overrides()
            .list_for_provider("opencode")
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        store
            .model_overrides()
            .list_for_provider("ovh")
            .await
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn factory_reset_wipes_data_but_keeps_the_admin_password() {
    let store = Store::connect_in_memory().await.unwrap();
    store
        .settings()
        .set_admin_password(Some("super-secret-dashboard-pw"))
        .await
        .unwrap();
    store
        .settings()
        .update_settings(UpdateSettingsInput {
            strict_proxy_mode: Some(true),
            log_retention_days: Some(Some(90)),
            ..Default::default()
        })
        .await
        .unwrap();
    store
        .proxies()
        .upsert_proxy(CreateProxyInput {
            name: "p1".into(),
            proxy_url: Some("http://127.0.0.1:8001".into()),
            enabled: Some(true),
            ..Default::default()
        })
        .await
        .unwrap();
    store
        .keys()
        .create_key(CreateApiKeyInput {
            name: "k1".into(),
            quota_tokens_limit: None,
            quota_requests_limit: None,
        })
        .await
        .unwrap();
    store
        .usage()
        .insert_log(tesie_core::UsageLogInput {
            request_id: "req-1".into(),
            api_key_id: None,
            provider_id: "opencode".into(),
            model: "m".into(),
            proxy_name: "direct".into(),
            egress_ip: None,
            status_code: 200,
            prompt_tokens: 1,
            cached_tokens: 0,
            completion_tokens: 1,
            total_tokens: 2,
            latency_ms: 10,
            ttft_ms: None,
            tokens_per_sec: None,
            error_kind: None,
            error_detail: None,
            upstream_url: None,
            attempt_count: 1,
            attempt_trace: None,
            session_id: None,
            wire_format: None,
        })
        .await
        .unwrap();

    let summary = store.factory_reset().await.unwrap();

    assert_eq!(summary.proxy_nodes, 1);
    assert_eq!(summary.api_keys, 1);
    assert_eq!(summary.usage_logs, 1);
    assert!(summary.settings_reset >= 1);

    let remaining_proxies = store.proxies().list_proxies().await.unwrap();
    assert!(
        remaining_proxies.iter().all(|p| p.is_direct),
        "only the structural direct node may survive"
    );
    assert_eq!(store.keys().list_keys().await.unwrap().len(), 0);
    assert_eq!(store.usage().count_logs().await.unwrap(), 0);

    let settings = store.settings().get_settings().await.unwrap();
    let defaults = tesie_core::GatewaySettings::default();
    assert_eq!(settings.strict_proxy_mode, defaults.strict_proxy_mode);
    assert_eq!(settings.log_retention_days, defaults.log_retention_days);

    assert!(
        store.settings().verify_admin_password("super-secret-dashboard-pw").await.unwrap(),
        "factory reset must not lock the user out of the dashboard"
    );

    // Provider defaults are re-seeded so the gateway still has a usable config.
    assert!(
        store
            .provider_configs()
            .get_or_default("opencode")
            .await
            .unwrap()
            .enabled
    );
}

#[tokio::test]
async fn proxy_test_url_defaults_validates_and_resets() {
    let store = Store::connect_in_memory().await.unwrap();
    let initial = store.settings().get_settings().await.unwrap();
    assert_eq!(initial.proxy_test_url, "https://www.gstatic.com/generate_204");

    let updated = store
        .settings()
        .update_settings(UpdateSettingsInput {
            proxy_test_url: Some("https://cp.cloudflare.com/generate_204".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(updated.proxy_test_url, "https://cp.cloudflare.com/generate_204");

    let err = store
        .settings()
        .update_settings(UpdateSettingsInput {
            proxy_test_url: Some("ftp://invalid.example.com".into()),
            ..Default::default()
        })
        .await
        .unwrap_err();
    assert!(err.to_string().contains("http:// or https://"));

    let reset = store
        .settings()
        .update_settings(UpdateSettingsInput {
            proxy_test_url: Some("   ".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(reset.proxy_test_url, "https://www.gstatic.com/generate_204");
}

#[tokio::test]
async fn warp_settings_roundtrip_clamp_and_validate_relay() {
    let store = Store::connect_in_memory().await.unwrap();
    let initial = store.settings().get_settings().await.unwrap();
    assert!(!initial.warp_enabled);
    assert_eq!(initial.warp_pool_size, 4);
    assert_eq!(initial.warp_socks_udp_relay, "");

    let updated = store
        .settings()
        .update_settings(UpdateSettingsInput {
            warp_enabled: Some(true),
            warp_pool_size: Some(9999),
            warp_socks_udp_relay: Some("relay.internal:1080".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert!(updated.warp_enabled);
    // Ceiling raised to 4096: each registration gets its own IPv6 /64 and
    // therefore its own quota bucket, so the pool scales with registration
    // egress paths.
    assert_eq!(updated.warp_pool_size, tesie_core::MAX_WARP_POOL_SIZE as i64);
    assert_eq!(updated.warp_socks_udp_relay, "relay.internal:1080");
    assert_eq!(
        store.settings().get_raw("warp_enabled").await.unwrap().as_deref(),
        Some("true")
    );

    let err = store
        .settings()
        .update_settings(UpdateSettingsInput {
            warp_socks_udp_relay: Some("relay-without-port".into()),
            ..Default::default()
        })
        .await
        .unwrap_err();
    assert!(err.to_string().contains("host:port"));
}

#[tokio::test]
async fn warp_and_pool_excluding_warp_modes_resolve_dynamically() {
    use tesie_store::provider_configs::UpdateProviderConfigInput;

    let store = Store::connect_in_memory().await.unwrap();

    let node = store
        .proxies()
        .upsert_proxy(CreateProxyInput {
            name: "NODE - 1".into(),
            proxy_url: Some("http://127.0.0.1:8001".into()),
            enabled: Some(true),
            ..Default::default()
        })
        .await
        .unwrap();
    let warp1 = store
        .proxies()
        .upsert_proxy(CreateProxyInput {
            name: "WARP_IPV6_1".into(),
            proxy_type: Some("wireguard".into()),
            raw_outbound_json: Some(r#"{"name":"WARP_IPV6_1","type":"wireguard"}"#.into()),
            enabled: Some(true),
            ..Default::default()
        })
        .await
        .unwrap();
    let relay = store
        .proxies()
        .upsert_proxy(CreateProxyInput {
            name: "WARP_UDP_RELAY".into(),
            proxy_type: Some("socks5".into()),
            raw_outbound_json: Some(r#"{"name":"WARP_UDP_RELAY","type":"socks5"}"#.into()),
            enabled: Some(true),
            ..Default::default()
        })
        .await
        .unwrap();

    // warp_only: only WARP_IPV6_* egress — never the manual node, the relay
    // hop, or DIRECT.
    let cfg = store
        .provider_configs()
        .update_config(
            "opencode",
            UpdateProviderConfigInput {
                proxy_mode: Some("warp_only".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(cfg.proxy_mode, "warp_only");
    let names: Vec<String> = store
        .proxies()
        .list_for_provider_config(&cfg)
        .await
        .unwrap()
        .into_iter()
        .map(|p| p.name)
        .collect();
    assert_eq!(names, vec!["WARP_IPV6_1".to_string()]);

    // A newly registered WARP node is picked up automatically (no stored
    // ID snapshot to go stale).
    let warp2 = store
        .proxies()
        .upsert_proxy(CreateProxyInput {
            name: "WARP_IPV6_2".into(),
            proxy_type: Some("wireguard".into()),
            raw_outbound_json: Some(r#"{"name":"WARP_IPV6_2","type":"wireguard"}"#.into()),
            enabled: Some(true),
            ..Default::default()
        })
        .await
        .unwrap();
    let mut names: Vec<String> = store
        .proxies()
        .list_for_provider_config(&cfg)
        .await
        .unwrap()
        .into_iter()
        .map(|p| p.name)
        .collect();
    names.sort();
    assert_eq!(names, vec!["WARP_IPV6_1".to_string(), "WARP_IPV6_2".to_string()]);

    // pool_excluding_warp: manual pool + relay hop, no WARP egress.
    let cfg = store
        .provider_configs()
        .update_config(
            "ovh",
            UpdateProviderConfigInput {
                proxy_mode: Some("pool_excluding_warp".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let mut names: Vec<String> = store
        .proxies()
        .list_for_provider_config(&cfg)
        .await
        .unwrap()
        .into_iter()
        .map(|p| p.name)
        .collect();
    names.sort();
    assert_eq!(names, vec!["NODE - 1".to_string(), "WARP_UDP_RELAY".to_string()]);

    // warp_with_direct: WARP egress first, DIRECT outbound last.
    let cfg = store
        .provider_configs()
        .update_config(
            "kilocode",
            UpdateProviderConfigInput {
                proxy_mode: Some("warp_with_direct".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let nodes = store
        .proxies()
        .list_for_provider_config(&cfg)
        .await
        .unwrap();
    assert_eq!(nodes.len(), 3);
    assert!(nodes[..2].iter().all(|p| p.is_warp_egress()));
    assert!(nodes[2].is_direct);

    // Per-provider WARP slice: provider uses only WARP_IPV6_1..=N, so the
    // shared pool can be divided between providers.
    let cfg = store
        .provider_configs()
        .update_config(
            "opencode",
            UpdateProviderConfigInput {
                proxy_mode: Some("warp_only".into()),
                warp_pool_size: Some(1),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(cfg.warp_pool_slice, Some(1));
    let names: Vec<String> = store
        .proxies()
        .list_for_provider_config(&cfg)
        .await
        .unwrap()
        .into_iter()
        .map(|p| p.name)
        .collect();
    assert_eq!(names, vec!["WARP_IPV6_1".to_string()]);

    // 0 clears the slice back to the whole pool.
    let cfg = store
        .provider_configs()
        .update_config(
            "opencode",
            UpdateProviderConfigInput {
                warp_pool_size: Some(0),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(cfg.warp_pool_slice, None);
    assert_eq!(
        store
            .proxies()
            .list_for_provider_config(&cfg)
            .await
            .unwrap()
            .len(),
        2
    );

    // The slice bounds the provider's share in "all" mode too, without
    // hiding non-WARP pool members.
    let cfg = store
        .provider_configs()
        .update_config(
            "opencode",
            UpdateProviderConfigInput {
                proxy_mode: Some("all".into()),
                warp_pool_size: Some(1),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let mut names: Vec<String> = store
        .proxies()
        .list_for_provider_config(&cfg)
        .await
        .unwrap()
        .into_iter()
        .map(|p| p.name)
        .collect();
    names.sort();
    assert_eq!(
        names,
        vec![
            "NODE - 1".to_string(),
            "WARP_IPV6_1".to_string(),
            "WARP_UDP_RELAY".to_string()
        ]
    );

    // Aliases normalize to the canonical mode names.
    let cfg = store
        .provider_configs()
        .update_config(
            "openai",
            UpdateProviderConfigInput {
                proxy_mode: Some("warp".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(cfg.proxy_mode, "warp_only");

    // Unknown modes still degrade to "all".
    let cfg = store
        .provider_configs()
        .update_config(
            "codex",
            UpdateProviderConfigInput {
                proxy_mode: Some("nonsense".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(cfg.proxy_mode, "all");

    let _ = (node, warp1, warp2, relay);
}

#[tokio::test]
async fn custom_models_are_scoped_per_provider_and_adopt_the_legacy_freecode_list() {
    let dir = std::env::temp_dir().join(format!("tesie-custom-models-{}", now_ms()));
    std::fs::create_dir_all(&dir).unwrap();
    let db_path = dir.join("store.db");

    {
        let store = Store::connect_file(&db_path).await.unwrap();
        // Legacy single-provider storage from the FreeCode-only release.
        store
            .settings()
            .set_raw_entry("freecode_custom_models", r#"["Legacy-A","Legacy-B"]"#)
            .await
            .unwrap();
    }

    let store = Store::connect_file(&db_path).await.unwrap();
    let adopted = store
        .custom_models()
        .list_for_provider("freecode")
        .await
        .unwrap();
    assert_eq!(adopted, vec!["Legacy-A", "Legacy-B"]);
    assert!(
        store
            .settings()
            .get_raw("freecode_custom_models")
            .await
            .unwrap()
            .is_none(),
        "legacy key should be consumed once"
    );

    let ovh = store
        .custom_models()
        .add("ovh", "llama-3.3-70b")
        .await
        .unwrap();
    assert_eq!(ovh, vec!["llama-3.3-70b"]);
    assert_eq!(
        store
            .custom_models()
            .list_for_provider("freecode")
            .await
            .unwrap()
            .len(),
        2,
        "other providers keep their own list"
    );

    // Duplicates collapse and ids are validated.
    let again = store
        .custom_models()
        .add("ovh", "llama-3.3-70b")
        .await
        .unwrap();
    assert_eq!(again, vec!["llama-3.3-70b"]);
    assert!(store.custom_models().add("ovh", "has space").await.is_err());

    let rest = store
        .custom_models()
        .remove("ovh", "llama-3.3-70b")
        .await
        .unwrap();
    assert!(rest.is_empty());
    assert_eq!(
        store
            .custom_models()
            .list_for_provider("freecode")
            .await
            .unwrap()
            .len(),
        2
    );

    let _ = std::fs::remove_dir_all(&dir);
}
