use std::time::Instant;
use tesie_store::Store;

#[tokio::test]
#[ignore = "manual benchmark"]
async fn bench_12k_pool() {
    let dir = std::env::temp_dir().join(format!("tesie-bench-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let store = Store::connect_file(&dir.join("bench.db")).await.unwrap();

    // Seed 12k proxies with realistic raw JSON blobs, mirroring a large import.
    let start = Instant::now();
    for i in 0..12_000u32 {
        let host = format!("10.{}.{}.{}", (i >> 16) & 255, (i >> 8) & 255, i & 255);
        let port = 1080 + (i % 100) as u16;
        store
            .proxies()
            .upsert_proxy(tesie_store::proxies::CreateProxyInput {
                name: format!("NODE - {}", i + 1),
                proxy_type: Some("ss".into()),
                host: Some(host.clone()),
                port: Some(port),
                username: None,
                password: None,
                proxy_url: Some(format!("socks5://{host}:{port}")),
                raw_outbound_json: Some(format!(
                    r#"{{"type":"ss","server":"{host}","port":{port},"cipher":"aes-256-gcm","password":"pw-{i}"}}"#
                )),
                enabled: Some(true),
            })
            .await
            .unwrap();
    }
    println!("seed 12k: {:?}", start.elapsed());

    let t = Instant::now();
    let full = store.proxies().list_proxies().await.unwrap();
    println!("list_proxies (full): {:?} ({} rows)", t.elapsed(), full.len());

    let t = Instant::now();
    let lean = store.proxies().list_proxies_lean().await.unwrap();
    println!("list_proxies_lean:   {:?} ({} rows)", t.elapsed(), lean.len());

    let t = Instant::now();
    let cfg = store.provider_configs().get_or_default("opencode").await.unwrap();
    let routed = store.proxies().list_for_provider_config(&cfg).await.unwrap();
    println!("list_for_provider_config: {:?} ({} rows)", t.elapsed(), routed.len());

    let t = Instant::now();
    let quotas = store.quotas().list_ip_quotas().await.unwrap();
    println!("list_ip_quotas:      {:?} ({} rows)", t.elapsed(), quotas.len());

    let t = Instant::now();
    let n = store.proxies().count_proxies().await.unwrap();
    println!("count_proxies:       {:?} ({} rows)", t.elapsed(), n);
}
#[tokio::test]
#[ignore = "manual benchmark"]
async fn bench_ensure_bulk_12k() {
    let dir = std::env::temp_dir().join(format!("tesie-bench-ensure-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let store = Store::connect_file(&dir.join("bench.db")).await.unwrap();
    let settings = store.settings().get_settings().await.unwrap();
    let keys: Vec<String> = (0..12_000).map(|i| format!("203.0.{}.{}", (i>>8)&255, i&255)).collect();

    let t = Instant::now();
    // old path: one statement per key
    for k in &keys {
        store.quotas().ensure_ip_quota_row(k, &settings, std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64).await.unwrap();
    }
    println!("ensure per-row x12k:      {:?}", t.elapsed());

    let t = Instant::now();
    store.quotas().ensure_ip_quota_rows_bulk(&keys, &settings, std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64).await.unwrap();
    println!("ensure bulk (idempotent): {:?}", t.elapsed());

    let fresh: Vec<String> = (12_000..24_000).map(|i| format!("203.0.{}.{}", (i>>8)&255, i&255)).collect();
    let t = Instant::now();
    store.quotas().ensure_ip_quota_rows_bulk(&fresh, &settings, std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64).await.unwrap();
    println!("ensure bulk (12k new):    {:?}", t.elapsed());
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
#[ignore = "manual benchmark"]
async fn bench_payload_size_12k() {
    let dir = std::env::temp_dir().join(format!("tesie-bench-payload-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let store = Store::connect_file(&dir.join("bench.db")).await.unwrap();

    for i in 0..12_000u32 {
        let host = format!("10.{}.{}.{}", (i >> 16) & 255, (i >> 8) & 255, i & 255);
        store
            .proxies()
            .upsert_proxy(tesie_store::proxies::CreateProxyInput {
                name: format!("NODE - {}", i + 1),
                proxy_type: Some("socks5".into()),
                host: Some(host.clone()),
                port: Some(1080),
                username: Some(format!("user{i}")),
                password: Some(format!("pass{i}")),
                proxy_url: Some(format!("socks5://user{i}:pass{i}@{host}:1080")),
                raw_outbound_json: None,
                enabled: Some(true),
            })
            .await
            .unwrap();
    }

    let proxies = store.proxies().list_proxies_lean().await.unwrap();

    // Approximate the real /api/admin/proxies row: ProxyNode + quota fields.
    let t = Instant::now();
    let mut total = 0usize;
    for p in &proxies {
        let quota = serde_json::json!({
            "ip_key": p.ip_key(),
            "quota_status": "active",
            "window_started_at": 1764000000000i64,
            "window_duration_ms": 3600000,
            "requests_in_window": 0,
            "max_requests_per_window": null,
            "tokens_in_window": 0,
            "max_tokens_per_window": null,
            "total_requests": 0,
            "total_prompt_tokens": 0,
            "total_completion_tokens": 0,
            "total_rate_limits": 0,
            "cooldown_until": null,
            "backoff_level": 0,
            "canonical_session_id": null,
            "last_error": null,
            "last_used_at": null
        });
        let mut row = serde_json::to_value(p).unwrap();
        if let Some(obj) = row.as_object_mut() {
            for (k, v) in quota.as_object().unwrap() {
                obj.insert(k.clone(), v.clone());
            }
        }
        total += serde_json::to_string(&row).unwrap().len();
    }
    println!("full list payload: {:.2} MB ({} rows)", total as f64 / 1_048_576.0, proxies.len());
    println!("serialize 12k rows: {:?}", t.elapsed());

    let brief: Vec<serde_json::Value> = proxies
        .iter()
        .map(|p| serde_json::json!({"id": p.id, "name": p.name, "ip": p.ip, "alive": p.alive, "is_direct": p.is_direct}))
        .collect();
    let brief_len = serde_json::to_string(&brief).unwrap().len();
    println!("brief list payload: {:.2} MB", brief_len as f64 / 1_048_576.0);

    let page: Vec<serde_json::Value> = brief.iter().take(100).cloned().collect();
    println!("100-row page: {:.1} KB", serde_json::to_string(&page).unwrap().len() as f64 / 1024.0);

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
#[ignore = "manual benchmark"]
async fn bench_quota_endpoint_12k() {
    use std::time::Instant;
    let dir = std::env::temp_dir().join(format!("tesie-bench-quota-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let store = Store::connect_file(&dir.join("bench.db")).await.unwrap();

    for i in 0..12_000u32 {
        let host = format!("10.{}.{}.{}", (i >> 16) & 255, (i >> 8) & 255, i & 255);
        store
            .proxies()
            .upsert_proxy(tesie_store::proxies::CreateProxyInput {
                name: format!("NODE - {}", i + 1),
                proxy_type: Some("socks5".into()),
                host: Some(host.clone()),
                port: Some(1080),
                username: Some(format!("user{i}")),
                password: Some(format!("pass{i}")),
                proxy_url: Some(format!("socks5://user{i}:pass{i}@{host}:1080")),
                raw_outbound_json: None,
                enabled: Some(true),
            })
            .await
            .unwrap();
    }

    let cfg = store.provider_configs().get_or_default("opencode").await.unwrap();
    let t = Instant::now();
    let quotas = store.quotas().list_ip_quotas_for_config(&cfg).await.unwrap();
    println!("list_ip_quotas_for_config (one provider): {:?} ({} rows)", t.elapsed(), quotas.len());

    let body = serde_json::to_string(&quotas).unwrap();
    println!("  -> JSON body: {:.2} MB", body.len() as f64 / 1_048_576.0);
    println!("  -> two providers (oc+ovh) approx: {:.2} MB", (body.len() * 2) as f64 / 1_048_576.0);

    let t = Instant::now();
    let active = store.quotas().count_ip_quotas_by_status("active").await.unwrap();
    let cooling = store.quotas().count_ip_quotas_by_status("cooldown").await.unwrap();
    println!("count by status (what /status now does): {:?} (active={active} cooling={cooling})", t.elapsed());

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
#[ignore = "manual benchmark"]
async fn bench_status_and_ovh_paths_12k() {
    use std::time::Instant;
    let dir = std::env::temp_dir().join(format!("tesie-bench-status-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let store = Store::connect_file(&dir.join("bench.db")).await.unwrap();

    for i in 0..12_000u32 {
        let host = format!("10.{}.{}.{}", (i >> 16) & 255, (i >> 8) & 255, i & 255);
        store
            .proxies()
            .upsert_proxy(tesie_store::proxies::CreateProxyInput {
                name: format!("NODE - {}", i + 1),
                proxy_type: Some("socks5".into()),
                host: Some(host.clone()),
                port: Some(1080),
                username: None,
                password: None,
                proxy_url: Some(format!("socks5://{host}:1080")),
                raw_outbound_json: None,
                enabled: Some(true),
            })
            .await
            .unwrap();
    }

    // Warm the quota table once, as production would be.
    let cfg = store.provider_configs().get_or_default("opencode").await.unwrap();
    let _ = store.quotas().list_ip_quotas_for_config(&cfg).await.unwrap();
    let ovh_cfg = store.provider_configs().get_or_default("ovh").await.unwrap();

    // OLD /status: build the whole list to count two numbers.
    let t = Instant::now();
    let list = store.quotas().list_ip_quotas_for_config(&cfg).await.unwrap();
    let _ = list.iter().filter(|q| q.quota.status == tesie_core::IpQuotaStatus::Active).count();
    let _ = list.iter().filter(|q| q.quota.status == tesie_core::IpQuotaStatus::Cooldown).count();
    println!("/status OLD (list_ip_quotas_for_config): {:?}", t.elapsed());

    // NEW /status: two pool-scoped aggregate counts.
    let t = Instant::now();
    let _ = store.proxies().list_proxies_lean().await.unwrap();
    println!("  [new] list_proxies_lean alone:        {:?}", t.elapsed());
    let t = Instant::now();
    let k = store.proxies().list_ip_keys().await.unwrap();
    println!("  [new] list_ip_keys alone:             {:?} ({} keys)", t.elapsed(), k.len());
    let t = Instant::now();
    let _ = store
        .quotas()
        .count_live_ip_quotas_by_statuses(&["active", "cooldown"], false)
        .await
        .unwrap();
    println!("/status NEW (single-load counts):       {:?}", t.elapsed());
    let t = Instant::now();
    let _ = store.quotas().count_ip_quotas_by_status("active").await.unwrap();
    let _ = store.quotas().count_ip_quotas_by_status("cooldown").await.unwrap();
    println!("  [new] unscoped counts only:           {:?}", t.elapsed());

    // OVH selection path (the former 12k-sequential-INSERT N+1).
    let t = Instant::now();
    let cands = store
        .quotas()
        .select_healthy_ovh_candidates(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64, &ovh_cfg, |_| true)
        .await
        .unwrap();
    println!("ovh select_healthy_ovh_candidates:      {:?} ({} cands)", t.elapsed(), cands.len());

    let _ = std::fs::remove_dir_all(&dir);
}
