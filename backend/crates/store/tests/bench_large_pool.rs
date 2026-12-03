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
