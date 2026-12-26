use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use futures::stream::{self, StreamExt};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, AUTHORIZATION};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tesie_core::{Result, TesRouteError};
use tesie_store::{now_ms, Store};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Child;
use tokio::sync::Notify;
use tracing::{debug, info, warn};

use crate::config_gen::{
    generate_mihomo_yaml_with_test_url, DEFAULT_MIHOMO_TEST_URL, TESROUTE_POOL_GROUP,
};

#[derive(Debug, Clone)]
pub struct MihomoConfig {
    pub bin_path: PathBuf,
    pub work_dir: PathBuf,
    pub ctl_addr: String,
    pub ctl_secret: String,
    pub allow_loopback_targets: bool,
    pub insecure_skip_verify: bool,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct MihomoHealth {
    pub status: String,
    pub ja4_cipher_hash: String,
    pub proxies_loaded: usize,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct MihomoProxyState {
    pub name: String,
    pub proxy_type: String,
    pub alive: bool,
    pub delay_ms: Option<i64>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct EgressProbeResult {
    pub proxy: String,
    pub egress_ip: String,
    pub delay_ms: i64,
}

#[derive(Debug, Clone)]
pub struct RelayRequest {
    pub target_url: String,
    pub proxy_name: String,
    pub method: String,
    pub fingerprint: String,
    pub timeout_ms: u64,
    pub upstream_authorization: Option<String>,
    /// Rotating-gateway (`#pool`) proxies: force a fresh connection per
    /// request so the gateway yields a new exit IP per attempt.
    pub fresh_connection: bool,
    pub headers: Vec<(String, String)>,
    pub body: Bytes,
}

pub struct MihomoController {
    base_url: String,
    ctl_addr: String,
    ctl_secret: String,
    work_dir: PathBuf,
    bin_path: Option<PathBuf>,
    allow_loopback_targets: bool,
    insecure_skip_verify: bool,
    http: reqwest::Client,
    child: Mutex<Option<Child>>,
    quarantined_proxies: Mutex<HashMap<String, i64>>,
    reload_lock: tokio::sync::Mutex<()>,
    test_lock: tokio::sync::Mutex<()>,
    last_auto_test_at: AtomicI64,
    auto_test_interval_sec: AtomicU64,
    auto_test_notify: Arc<Notify>,
    stopped: AtomicBool,
    /// Cached `/proxies` state map. With a large pool the TesieCore payload is
    /// megabytes, and the dashboard polls it every few seconds from several
    /// endpoints at once; one shared fetch per TTL replaces all of them.
    states_cache: tokio::sync::RwLock<Option<(i64, Arc<HashMap<String, MihomoProxyState>>)>>,
    states_refresh_lock: tokio::sync::Mutex<()>,
    health_cache: tokio::sync::RwLock<Option<(i64, MihomoHealth)>>,
    reload_inflight: AtomicBool,
}

fn spawn_core_log_readers(child: &mut Child) {
    if let Some(stdout) = child.stdout.take() {
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                tesie_core::record_core_log_line("stdout", &line);
            }
        });
    }
    if let Some(stderr) = child.stderr.take() {
        tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                tesie_core::record_core_log_line("stderr", &line);
            }
        });
    }
}

/// How long a `/proxies` state snapshot stays reusable. Short enough that
/// Hard ceiling on one `/proxies` control-plane fetch. Admin reads must stay
/// fast even while TesieCore is busy sweeping a large pool.
const STATES_FETCH_TIMEOUT_MS: u64 = 5_000;

/// Hard ceiling on one whole-group delay sweep request. Mihomo returns only
/// after every member has been tested, so with thousands of 3s-latency nodes
/// this call would otherwise occupy the loop (and `test_lock`) indefinitely.
const GROUP_DELAY_BUDGET_SECS: u64 = 120;

/// Concurrency for egress-IP resolution probes. Latency-bound, so this is the
/// throughput knob for a large pool (was 12 => ~750s for 3000 nodes at 3s).
const EGRESS_RESOLVE_CONCURRENCY: usize = 128;

/// liveness still tracks the 15s auto-test sweep, long enough that concurrent
/// dashboard polls share one fetch. Dashboard routes poll at 5-10s, so a 2s TTL
/// almost always missed and every poll re-parsed the whole payload.
const STATES_CACHE_TTL_MS: i64 = 5_000;
const HEALTH_CACHE_TTL_MS: i64 = 2_500;

impl MihomoController {
    pub fn connect_external(
        base_url: impl Into<String>,
        ctl_secret: impl Into<String>,
        work_dir: PathBuf,
        allow_loopback_targets: bool,
        insecure_skip_verify: bool,
    ) -> Result<Self> {
        let base_url = base_url.into().trim_end_matches('/').to_string();
        let ctl_addr = base_url
            .strip_prefix("http://")
            .or_else(|| base_url.strip_prefix("https://"))
            .unwrap_or(&base_url)
            .to_string();
        let http = reqwest::Client::builder()
            .no_proxy()
            .pool_max_idle_per_host(512)
            .connect_timeout(Duration::from_secs(10))
            .build()
            .map_err(|e| TesRouteError::ProxyRelay(format!("build mihomo client: {e}")))?;
        Ok(Self {
            base_url,
            ctl_addr,
            ctl_secret: ctl_secret.into(),
            work_dir,
            bin_path: None,
            allow_loopback_targets,
            insecure_skip_verify,
            http,
            child: Mutex::new(None),
            quarantined_proxies: Mutex::new(HashMap::new()),
            reload_lock: tokio::sync::Mutex::new(()),
            test_lock: tokio::sync::Mutex::new(()),
            last_auto_test_at: AtomicI64::new(0),
            auto_test_interval_sec: AtomicU64::new(15),
            auto_test_notify: Arc::new(Notify::new()),
            stopped: AtomicBool::new(false),
            states_cache: tokio::sync::RwLock::new(None),
            states_refresh_lock: tokio::sync::Mutex::new(()),
            health_cache: tokio::sync::RwLock::new(None),
            reload_inflight: AtomicBool::new(false),
        })
    }

    pub async fn start_managed(cfg: MihomoConfig, store: &Store) -> Result<Arc<Self>> {
        let work_dir_cfg = cfg.work_dir.clone();
        tokio::task::spawn_blocking(move || std::fs::create_dir_all(&work_dir_cfg))
            .await
            .map_err(|e| TesRouteError::ProxyRelay(format!("create mihomo work_dir: {e}")))?
            .map_err(|e| TesRouteError::ProxyRelay(format!("create mihomo work_dir: {e}")))?;

        let abs_work_dir = std::path::absolute(&cfg.work_dir)
            .map_err(|e| TesRouteError::ProxyRelay(format!("resolve work_dir: {e}")))?;
        let config_path = abs_work_dir.join("config.yaml");

        // Register/warm the WARP pool before reading nodes so the generated config
        // contains every endpoint that the selector can pick from the store.
        crate::unlimited::sync_warp_pool(store).await;
        let nodes = store.proxies().list_proxies().await?;
        let configured_url = store
            .settings()
            .get_settings()
            .await
            .ok()
            .map(|s| s.proxy_test_url);
        let yaml = generate_mihomo_yaml_with_test_url(
            &cfg.ctl_addr,
            &cfg.ctl_secret,
            &nodes,
            configured_url.as_deref(),
        )?;
        let write_path = config_path.clone();
        tokio::task::spawn_blocking(move || std::fs::write(&write_path, yaml))
            .await
            .map_err(|e| TesRouteError::ProxyRelay(format!("write mihomo config.yaml: {e}")))?
            .map_err(|e| TesRouteError::ProxyRelay(format!("write mihomo config.yaml: {e}")))?;

        // Reclaim only orphans tied to this work_dir. A by-image kill also took out the
        // production daemon, so start_managed in tests killed the live app.
        let orphans_dir = abs_work_dir.clone();
        let orphans = tokio::task::spawn_blocking(move || kill_orphans_for_work_dir(&orphans_dir))
            .await
            .map_err(|e| TesRouteError::ProxyRelay(format!("reclaim orphan TesieCore: {e}")))?;
        let _ = orphans;
        tokio::time::sleep(Duration::from_millis(200)).await;

        let mut cmd = tokio::process::Command::new(&cfg.bin_path);
        cmd.arg("-d")
            .arg(&abs_work_dir)
            .arg("-f")
            .arg(&config_path)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(windows)]
        {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = cmd.spawn().map_err(|e| {
            TesRouteError::ProxyRelay(format!(
                "failed to spawn TesieCore at {}: {e}",
                cfg.bin_path.display()
            ))
        })?;
        spawn_core_log_readers(&mut child);

        let base_url = format!("http://{}", cfg.ctl_addr);
        let controller = Arc::new(Self {
            base_url,
            ctl_addr: cfg.ctl_addr,
            ctl_secret: cfg.ctl_secret,
            work_dir: abs_work_dir,
            bin_path: Some(cfg.bin_path),
            allow_loopback_targets: cfg.allow_loopback_targets,
            insecure_skip_verify: cfg.insecure_skip_verify,
            http: reqwest::Client::builder()
                .no_proxy()
                .pool_max_idle_per_host(512)
                .connect_timeout(Duration::from_secs(10))
                .build()
                .map_err(|e| TesRouteError::ProxyRelay(format!("build mihomo client: {e}")))?,
            child: Mutex::new(Some(child)),
            quarantined_proxies: Mutex::new(HashMap::new()),
            reload_lock: tokio::sync::Mutex::new(()),
            test_lock: tokio::sync::Mutex::new(()),
            last_auto_test_at: AtomicI64::new(0),
            auto_test_interval_sec: AtomicU64::new(15),
            auto_test_notify: Arc::new(Notify::new()),
            stopped: AtomicBool::new(false),
            states_cache: tokio::sync::RwLock::new(None),
            states_refresh_lock: tokio::sync::Mutex::new(()),
            health_cache: tokio::sync::RwLock::new(None),
            reload_inflight: AtomicBool::new(false),
        });

        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        #[allow(unused_assignments)]
        let mut last_err: Option<String> = None;
        loop {
            if let Some(status) = controller.try_wait_child()? {
                return Err(TesRouteError::ProxyRelay(format!(
                    "TesieCore exited prematurely with status {status}"
                )));
            }
            match controller.health().await {
                Ok(h) => {
                    info!(
                        ja4 = %h.ja4_cipher_hash,
                        proxies = h.proxies_loaded,
                        "TesieCore controller ready"
                    );
                    return Ok(controller);
                }
                Err(e) => {
                    last_err = Some(e.to_string());
                }
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(TesRouteError::ProxyRelay(format!(
                    "timed out waiting for TesieCore /tesie/health ({})",
                    last_err.as_deref().unwrap_or("no response")
                )));
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    fn try_wait_child(&self) -> Result<Option<std::process::ExitStatus>> {
        let mut guard = self.child.lock().unwrap();
        if let Some(child) = guard.as_mut() {
            return child
                .try_wait()
                .map_err(|e| TesRouteError::ProxyRelay(format!("check mihomo process: {e}")));
        }
        Ok(None)
    }

    pub fn shutdown(&self) {
        self.stopped.store(true, Ordering::Relaxed);
        self.auto_test_notify.notify_one();
        if let Ok(mut guard) = self.health_cache.try_write() {
            *guard = None;
        }
        if let Some(mut child) = self.child.lock().unwrap().take() {
            let _ = child.start_kill();
        }
    }

    pub fn set_auto_test_interval_sec(&self, secs: u64) {
        let clamped = secs.clamp(5, 3600);
        self.auto_test_interval_sec.store(clamped, Ordering::Relaxed);
        self.auto_test_notify.notify_one();
    }

    pub fn work_dir(&self) -> &Path {
        &self.work_dir
    }

    pub fn last_auto_test_at(&self) -> Option<i64> {
        let ts = self.last_auto_test_at.load(Ordering::Relaxed);
        (ts > 0).then_some(ts)
    }

    /// Automatically checks if the managed TesieCore child process is running,
    /// respawning it immediately if it exited or crashed so the proxy relay never stays offline.
    pub async fn ensure_child_running(&self, store: &Store) -> Result<()> {
        if self.stopped.load(Ordering::Relaxed) {
            return Ok(());
        }
        let Some(bin_path) = &self.bin_path else {
            return Ok(());
        };

        let is_dead = {
            let mut guard = self.child.lock().unwrap();
            match guard.as_mut() {
                Some(child) => child.try_wait().map(|st| st.is_some()).unwrap_or(true),
                None => true,
            }
        };

        if is_dead {
            warn!("TesieCore child process is not running; regenerating config and respawning");
            // A failed query must abort the respawn: writing an empty config.yaml here
            // silently drops the whole proxy pool.
            crate::unlimited::sync_warp_pool(store).await;
            let nodes = store.proxies().list_proxies().await?;
            let configured_url = store
                .settings()
                .get_settings()
                .await
                .ok()
                .map(|s| s.proxy_test_url);
            let yaml = generate_mihomo_yaml_with_test_url(
                &self.ctl_addr,
                &self.ctl_secret,
                &nodes,
                configured_url.as_deref(),
            )?;
            let config_path = self.work_dir.join("config.yaml");
            let write_path = config_path.clone();
            tokio::task::spawn_blocking(move || std::fs::write(&write_path, yaml))
                .await
                .map_err(|e| TesRouteError::ProxyRelay(format!("write config.yaml: {e}")))?
                .map_err(|e| TesRouteError::ProxyRelay(format!("write config.yaml: {e}")))?;

            let mut cmd = tokio::process::Command::new(bin_path);
            cmd.arg("-d")
                .arg(&self.work_dir)
                .arg("-f")
                .arg(&config_path)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true);
            #[cfg(windows)]
            {
                const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                cmd.creation_flags(CREATE_NO_WINDOW);
            }

            match cmd.spawn() {
                Ok(mut child) => {
                    spawn_core_log_readers(&mut child);
                    {
                        let mut guard = self.child.lock().unwrap();
                        *guard = Some(child);
                    }
                    info!("respawned TesieCore process successfully");
                    *self.health_cache.write().await = None;
                    self.invalidate_proxy_states_cache().await;
                    tokio::time::sleep(Duration::from_millis(600)).await;
                }
                Err(err) => {
                    warn!(error = %err, "failed to respawn TesieCore");
                }
            }
        }

        Ok(())
    }

    /// Immediately marks a proxy unhealthy/idle after an upstream dial/EOF/TLS failure so
    /// OpenCode Round-Robin skips it right away until a future Mihomo latency check succeeds.
    pub fn mark_proxy_unhealthy(&self, proxy_name: &str, now_ms: i64) {
        if proxy_name.trim().is_empty() || proxy_name.eq_ignore_ascii_case("DIRECT") {
            return;
        }
        if let Ok(mut guard) = self.quarantined_proxies.lock() {
            guard.insert(proxy_name.to_string(), now_ms);
        }
    }

    fn clear_proxy_quarantine(&self, proxy_name: &str) {
        if let Ok(mut guard) = self.quarantined_proxies.lock() {
            guard.remove(proxy_name);
        }
    }

    pub async fn health(&self) -> Result<MihomoHealth> {
        let now = now_ms();
        {
            let guard = self.health_cache.read().await;
            if let Some((fetched_at, cached)) = guard.as_ref()
                && now.saturating_sub(*fetched_at) < HEALTH_CACHE_TTL_MS
            {
                return Ok(cached.clone());
            }
        }

        let mut req = self.http.get(format!("{}/tesie/health", self.base_url));
        if !self.ctl_secret.is_empty() {
            req = req.bearer_auth(&self.ctl_secret);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| TesRouteError::ProxyRelay(format!("health check failed: {e}")))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(TesRouteError::ProxyRelay(format!(
                "TesieCore health status {status}: {text}"
            )));
        }
        let health = resp
            .json::<MihomoHealth>()
            .await
            .map_err(|e| TesRouteError::ProxyRelay(format!("parse health JSON: {e}")))?;
        *self.health_cache.write().await = Some((now_ms(), health.clone()));
        Ok(health)
    }

    /// Reads Mihomo's authoritative live proxy health & delay state via `GET /proxies`,
    /// combined with immediate live dial-failure quarantine until the next successful delay check.
    pub async fn fetch_proxy_states(&self) -> Result<Arc<HashMap<String, MihomoProxyState>>> {
        let now = now_ms();
        {
            let guard = self.states_cache.read().await;
            if let Some((fetched_at, states)) = guard.as_ref()
                && now.saturating_sub(*fetched_at) < STATES_CACHE_TTL_MS
            {
                return Ok(Arc::clone(states));
            }
        }

        // Singleflight refresh: only one task fetches/parses `/proxies` on TTL expiry.
        let _refresh_guard = self.states_refresh_lock.lock().await;
        let now = now_ms();
        {
            let guard = self.states_cache.read().await;
            if let Some((fetched_at, states)) = guard.as_ref()
                && now.saturating_sub(*fetched_at) < STATES_CACHE_TTL_MS
            {
                return Ok(Arc::clone(states));
            }
        }

        // A hung or overloaded TesieCore (e.g. mid way through sweeping a
        // multi-thousand-proxy pool) must never stall an admin request: bound
        // the fetch and fall back to the last good snapshot.
        let fetched = tokio::time::timeout(
            Duration::from_millis(STATES_FETCH_TIMEOUT_MS),
            self.fetch_proxy_states_internal(true),
        )
        .await;
        match fetched {
            Ok(Ok(states)) => {
                let states = Arc::new(states);
                *self.states_cache.write().await = Some((now_ms(), Arc::clone(&states)));
                Ok(states)
            }
            Ok(Err(err)) => {
                if let Some((fetched_at, stale)) = self.states_cache.read().await.as_ref() {
                    warn!(
                        error = %err,
                        age_ms = now_ms().saturating_sub(*fetched_at),
                        "mihomo /proxies failed; serving the previous snapshot"
                    );
                    return Ok(Arc::clone(stale));
                }
                Err(err)
            }
            Err(_) => {
                if let Some((fetched_at, stale)) = self.states_cache.read().await.as_ref() {
                    warn!(
                        age_ms = now_ms().saturating_sub(*fetched_at),
                        timeout_ms = STATES_FETCH_TIMEOUT_MS,
                        "mihomo /proxies timed out; serving the previous snapshot"
                    );
                    return Ok(Arc::clone(stale));
                }
                Err(TesRouteError::ProxyRelay(format!(
                    "mihomo /proxies timed out after {STATES_FETCH_TIMEOUT_MS}ms"
                )))
            }
        }
    }

    /// Drops the cached snapshot, so the next read reflects a pool change
    /// immediately instead of waiting out the TTL.
    pub async fn invalidate_proxy_states_cache(&self) {
        *self.states_cache.write().await = None;
    }

    async fn fetch_proxy_states_internal(
        &self,
        apply_quarantine: bool,
    ) -> Result<HashMap<String, MihomoProxyState>> {
        let mut req = self.http.get(format!("{}/proxies", self.base_url));
        if !self.ctl_secret.is_empty() {
            req = req.bearer_auth(&self.ctl_secret);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| TesRouteError::ProxyRelay(format!("mihomo /proxies failed: {e}")))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(TesRouteError::ProxyRelay(format!(
                "mihomo /proxies status {status}: {text}"
            )));
        }

        let payload: Value = resp
            .json()
            .await
            .map_err(|e| TesRouteError::ProxyRelay(format!("parse mihomo /proxies JSON: {e}")))?;

        let quarantined: HashMap<String, i64> = if apply_quarantine {
            self.quarantined_proxies
                .lock()
                .map(|g| g.clone())
                .unwrap_or_default()
        } else {
            HashMap::new()
        };

        let mut states = HashMap::new();
        if let Some(map) = payload.get("proxies").and_then(Value::as_object) {
            for (name, item) in map {
                let proxy_type = item
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or("Unknown")
                    .to_string();
                let is_quarantined = quarantined.contains_key(name);
                let alive = !is_quarantined
                    && item.get("alive").and_then(Value::as_bool).unwrap_or(true);
                let delay_ms = if is_quarantined {
                    None
                } else {
                    item.get("history")
                        .and_then(Value::as_array)
                        .and_then(|arr| arr.last())
                        .and_then(|h| h.get("delay"))
                        .and_then(Value::as_i64)
                        .filter(|&d| d > 0)
                };
                states.insert(
                    name.clone(),
                    MihomoProxyState {
                        name: name.clone(),
                        proxy_type,
                        alive,
                        delay_ms,
                    },
                );
            }
        }

        Ok(states)
    }

    /// Uses Mihomo's built-in single-proxy latency check: `GET /proxies/{name}/delay`.
    /// Returns `Ok(Some(ms))` when healthy, or `Ok(None)` when Mihomo marks the proxy timed out / failed.
    pub async fn test_proxy_delay(
        &self,
        proxy_name: &str,
        test_url: Option<&str>,
        timeout_ms: u16,
    ) -> Result<Option<i64>> {
        let encoded_name = encode_uri_path_segment(proxy_name);
        let url = test_url
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_MIHOMO_TEST_URL);
        let timeout_clamped = timeout_ms.clamp(500, 30_000);

        let mut req = self
            .http
            .get(format!("{}/proxies/{}/delay", self.base_url, encoded_name))
            .query(&[
                ("url", url),
                ("timeout", &timeout_clamped.to_string()),
            ]);
        if !self.ctl_secret.is_empty() {
            req = req.bearer_auth(&self.ctl_secret);
        }

        let resp = req
            .send()
            .await
            .map_err(|e| TesRouteError::ProxyRelay(format!("mihomo delay test {proxy_name}: {e}")))?;

        if resp.status().is_success() {
            let body: Value = resp.json().await.map_err(|e| {
                TesRouteError::ProxyRelay(format!("parse mihomo delay JSON: {e}"))
            })?;
            let delay = body
                .get("delay")
                .and_then(Value::as_i64)
                .filter(|&d| d > 0);
            if delay.is_some() {
                self.clear_proxy_quarantine(proxy_name);
            } else {
                self.mark_proxy_unhealthy(proxy_name, now_ms());
            }
            return Ok(delay);
        }

        let code = resp.status().as_u16();
        if code == 502 || code == 503 || code == 504 || code == 408 {
            self.mark_proxy_unhealthy(proxy_name, now_ms());
            return Ok(None);
        }

        let text = resp.text().await.unwrap_or_default();
        Err(TesRouteError::ProxyRelay(format!(
            "mihomo delay test {proxy_name} returned {code}: {text}"
        )))
    }

    /// Uses Mihomo's built-in group latency test (`GET /group/TESROUTE_POOL/delay`) to test
    /// all proxies in the global pool concurrently, then syncs Mihomo's authoritative `alive`
    /// and `delay` states into SQLite.
    pub async fn test_all_delays(
        &self,
        store: &Store,
        test_url: Option<&str>,
    ) -> Result<Vec<MihomoProxyState>> {
        let _guard = self.test_lock.lock().await;
        let configured_url = if test_url.map(str::trim).is_some_and(|s| !s.is_empty()) {
            None
        } else {
            store
                .settings()
                .get_settings()
                .await
                .ok()
                .map(|s| s.proxy_test_url)
        };
        let url = test_url
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| configured_url.as_deref().map(str::trim).filter(|s| !s.is_empty()))
            .unwrap_or(DEFAULT_MIHOMO_TEST_URL);

        let encoded_group = encode_uri_path_segment(TESROUTE_POOL_GROUP);
        let mut req = self
            .http
            .get(format!("{}/group/{}/delay", self.base_url, encoded_group))
            .query(&[("url", url), ("timeout", "5000")]);
        if !self.ctl_secret.is_empty() {
            req = req.bearer_auth(&self.ctl_secret);
        }

        // Even if all proxies time out (504), Mihomo's GroupBase.URLTest finishes updating
        // `alive` and `history` on every member before returning. Bound it anyway: a pool
        // of thousands of slow nodes must not hold `test_lock` indefinitely.
        let _ = tokio::time::timeout(
            Duration::from_secs(GROUP_DELAY_BUDGET_SECS),
            req.send(),
        )
        .await;

        // Refresh the shared snapshot instead of fetching behind the cache's
        // back: this is the authoritative liveness sweep, so priming the cache
        // here means the dashboard polls reuse it rather than competing with it.
        let fetched = Arc::new(self.fetch_proxy_states_internal(false).await?);
        *self.states_cache.write().await = Some((now_ms(), Arc::clone(&fetched)));
        let states_map = fetched;
        let tested_at = now_ms();
        self.last_auto_test_at.store(tested_at, Ordering::Relaxed);

        // Probe sweep only touches name/id/egress_ip; skip the heavy raw JSON column.
        let proxies = store.proxies().list_proxies_lean().await?;
        let mut out = Vec::with_capacity(proxies.len());
        let mut need_egress_resolution = Vec::new();
        let mut alive_updates: Vec<(String, Option<i64>)> = Vec::new();
        let mut dead_updates: Vec<String> = Vec::new();

        for node in proxies {
            if let Some(st) = states_map.get(&node.name) {
                if st.alive {
                    self.clear_proxy_quarantine(&node.name);
                    alive_updates.push((node.name.clone(), st.delay_ms));
                } else {
                    self.mark_proxy_unhealthy(&node.name, tested_at);
                    dead_updates.push(node.name.clone());
                }
                if st.alive && node.egress_ip.is_none() && !self.allow_loopback_targets {
                    need_egress_resolution.push(node);
                }
                out.push(st.clone());
            }
        }

        // One transaction for the whole sweep instead of a round-trip per node.
        store
            .proxies()
            .sync_mihomo_delays_bulk(&alive_updates, &dead_updates, tested_at)
            .await?;

        // Endpoint-memory write-off: a WARP node that fails its FIRST delay
        // sweep (never passed one — no stored delay, no probe) was registered
        // against a peer block that does not answer from here; mark that
        // stored block dead so later registrations/repairs stop re-picking it.
        // Established nodes (a prior passing delay/probe) keep their block —
        // one transient failure says nothing about the peer. The lean sweep
        // rows above omit `raw_outbound_json`, so fetch each candidate by name.
        let mut warp_dead_blocks: Vec<String> = Vec::new();
        for node_name in &dead_updates {
            if node_name.strip_prefix("WARP_IPV6_").and_then(|s| s.parse::<usize>().ok()).is_none() {
                continue;
            }
            let Ok(Some(stored)) = store.proxies().get_proxy(node_name).await else {
                continue;
            };
            if stored.last_delay_ms.is_some()
                || stored.last_probed_at.is_some()
                || stored.egress_ip.is_some()
            {
                continue;
            }
            let Some(server) = stored
                .raw_outbound_json
                .as_deref()
                .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
                .and_then(|v| v.get("server").and_then(Value::as_str).map(str::to_string))
                .filter(|s| !s.trim().is_empty())
            else {
                continue;
            };
            warp_dead_blocks.push(crate::unlimited::endpoint_block_key(&server));
        }
        for block in warp_dead_blocks {
            tracing::debug!(
                block = %block,
                "WARP node failed its first delay sweep; peer block written off in endpoint memory"
            );
            crate::unlimited::forget_endpoint_block(&block);
        }

        // Resolve real egress IP once for newly added healthy proxies that do not have an IP yet
        let mut resolved_count = 0usize;
        if !need_egress_resolution.is_empty() {
            let mut egress_stream = stream::iter(need_egress_resolution)
                .map(|node| async move {
                    let res = self.probe_proxy(&node.name, None).await;
                    (node, now_ms(), res)
                })
                .buffer_unordered(EGRESS_RESOLVE_CONCURRENCY);

            let mut resolved: Vec<(String, String, String, i64)> = Vec::new();
            while let Some((node, _ts, Ok(probe))) = egress_stream.next().await {
                let current_delay = states_map
                    .get(&node.name)
                    .and_then(|s| s.delay_ms)
                    .unwrap_or(probe.delay_ms);
                resolved.push((node.id.clone(), node.name.clone(), probe.egress_ip, current_delay));
            }
            resolved_count = resolved.len();
            store
                .proxies()
                .apply_probe_results_bulk(&resolved, tested_at)
                .await?;
        }

        info!(
            target: "tesie_proxy::sweep",
            test_url = %url,
            total = out.len(),
            healthy = alive_updates.len(),
            timeout = dead_updates.len(),
            resolved_ips = resolved_count,
            "TesieCore proxy delay sweep completed"
        );

        Ok(out)
    }

    /// Starts the background automatic Mihomo proxy pool latency tester.
    /// Wakes cleanly on `auto_test_notify` when `proxy_test_interval_sec` changes.
    pub fn start_auto_test_loop(self: &Arc<Self>, store: Store) {
        let ctl = Arc::clone(self);
        tokio::spawn(async move {
            if let Ok(settings) = store.settings().get_settings().await {
                ctl.auto_test_interval_sec
                    .store(settings.proxy_test_interval_sec.clamp(5, 3600), Ordering::Relaxed);
            }

            // Initial test right after startup
            if let Err(err) = ctl.test_all_delays(&store, None).await {
                warn!(error = %err, "initial mihomo pool delay test failed");
            }
            ctl.last_auto_test_at.store(now_ms(), Ordering::Relaxed);

            loop {
                if ctl.stopped.load(Ordering::Relaxed) {
                    break;
                }

                let interval_sec = ctl
                    .auto_test_interval_sec
                    .load(Ordering::Relaxed)
                    .clamp(5, 3600);
                let interval_ms = (interval_sec as i64) * 1000;
                let last_ts = ctl.last_auto_test_at.load(Ordering::Relaxed);
                let now = now_ms();
                let elapsed_ms = now.saturating_sub(last_ts);

                if elapsed_ms >= interval_ms {
                    debug!(interval_sec, "running scheduled mihomo proxy pool latency test");
                    ctl.last_auto_test_at.store(now, Ordering::Relaxed);
                    if let Err(err) = ctl.test_all_delays(&store, None).await {
                        warn!(error = %err, "scheduled mihomo pool delay test failed");
                        let _ = ctl.ensure_child_running(&store).await;
                    }
                    // Self-healing pool: retire WARP nodes that stayed dial-dead
                    // for several consecutive sweeps and mint replacements. The
                    // pass is rate-limited internally; nothing to do when it
                    // finds nothing.
                    let retired = crate::unlimited::auto_retire_dead_warp_nodes(&store).await;
                    if retired > 0 {
                        ctl.request_background_reload(&store);
                    }
                    ctl.reconcile_core_with_store(&store).await;
                    continue;
                }

                let wait_ms = (interval_ms - elapsed_ms).max(100) as u64;
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_millis(wait_ms)) => {}
                    _ = ctl.auto_test_notify.notified() => {}
                }
            }
        });
    }

    /// Spawns a coalesced background config reload so a request path can heal
    /// store/core drift without blocking on the reload lock or WARP registration.
    pub fn request_background_reload(self: &Arc<Self>, store: &Store) {
        if self.reload_inflight.swap(true, Ordering::AcqRel) {
            return;
        }
        let ctl = Arc::clone(self);
        let store = store.clone();
        tokio::spawn(async move {
            let result = ctl.reload_from_store(&store).await;
            ctl.reload_inflight.store(false, Ordering::Release);
            if let Err(err) = result {
                warn!(error = %err, "background TesieCore reload failed");
            }
        });
    }

    /// Detects store-enabled proxies that the running TesieCore does not know about
    /// (the source of `proxy "X" not found in TesieCore` 404s), reloads the config,
    /// and disables any node the core still rejects so the drift converges.
    pub async fn reconcile_core_with_store(self: &Arc<Self>, store: &Store) {
        let Ok(states) = self.fetch_proxy_states_internal(false).await else {
            return;
        };
        let Ok(nodes) = store.proxies().list_proxies_lean().await else {
            return;
        };
        let missing: Vec<String> = nodes
            .iter()
            .filter(|n| !n.is_direct && n.enabled && !states.contains_key(&n.name))
            .map(|n| n.name.clone())
            .collect();
        if missing.is_empty() {
            return;
        }
        warn!(
            missing = missing.len(),
            sample = %missing.iter().take(5).cloned().collect::<Vec<_>>().join(", "),
            "TesieCore is missing store-enabled proxies; reloading configuration"
        );
        if let Err(err) = self.reload_from_store(store).await {
            warn!(error = %err, "reconcile reload failed");
            return;
        }
        let Ok(states_after) = self.fetch_proxy_states_internal(false).await else {
            return;
        };
        let rejected: Vec<String> = missing
            .iter()
            .filter(|name| !states_after.contains_key(*name))
            .cloned()
            .collect();
        if !rejected.is_empty()
            && store
                .proxies()
                .set_proxies_enabled_by_name(&rejected, false)
                .await
                .is_ok()
        {
            for name in &rejected {
                warn!(
                    proxy = %name,
                    "TesieCore rejected this proxy node; disabled it in the store to avoid relay 404s"
                );
            }
        }
    }

    pub async fn reload_from_store(&self, store: &Store) -> Result<()> {
        let _guard = self.reload_lock.lock().await;
        // Sync the WARP pool BEFORE reading nodes: newly registered endpoints must
        // land in the same config we are about to push to TesieCore. The cached
        // variant reuses the last completed sync when the WARP settings are
        // unchanged and the pool is still complete (full sync otherwise).
        crate::unlimited::sync_warp_pool_cached(store).await;
        let nodes = store.proxies().list_proxies().await?;
        let configured_url = store
            .settings()
            .get_settings()
            .await
            .ok()
            .map(|s| s.proxy_test_url);
        let yaml = generate_mihomo_yaml_with_test_url(
            &self.ctl_addr,
            &self.ctl_secret,
            &nodes,
            configured_url.as_deref(),
        )?;
        let config_path = self.work_dir.join("config.yaml");
        if let Some(parent) = config_path.parent() {
            let parent = parent.to_path_buf();
            tokio::task::spawn_blocking(move || std::fs::create_dir_all(parent))
                .await
                .map_err(|e| TesRouteError::ProxyRelay(format!("create config dir: {e}")))?
                .map_err(|e| TesRouteError::ProxyRelay(format!("create config dir: {e}")))?;
        }
        let write_path = config_path.clone();
        let yaml_for_disk = yaml.clone();
        tokio::task::spawn_blocking(move || std::fs::write(&write_path, &yaml_for_disk))
            .await
            .map_err(|e| TesRouteError::ProxyRelay(format!("write config.yaml: {e}")))?
            .map_err(|e| TesRouteError::ProxyRelay(format!("write config.yaml: {e}")))?;

        let mut req = self
            .http
            .put(format!("{}/configs?force=true", self.base_url))
            .json(&serde_json::json!({ "payload": yaml }));
        if !self.ctl_secret.is_empty() {
            req = req.bearer_auth(&self.ctl_secret);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| TesRouteError::ProxyRelay(format!("reload mihomo configs: {e}")))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            return Err(TesRouteError::ProxyRelay(format!(
                "mihomo /configs reload returned {status}: {body}"
            )));
        }
        *self.health_cache.write().await = None;
        self.invalidate_proxy_states_cache().await;
        info!(
            target: "tesie_proxy::reload",
            proxies = nodes.len(),
            test_url = %configured_url.as_deref().unwrap_or(DEFAULT_MIHOMO_TEST_URL),
            "Reloaded TesieCore configuration"
        );
        Ok(())
    }

    pub async fn probe_proxy(
        &self,
        proxy_name: &str,
        probe_url: Option<&str>,
    ) -> Result<EgressProbeResult> {
        let encoded_name = encode_uri_path_segment(proxy_name);
        let mut req = self
            .http
            .get(format!("{}/tesie/egress/{}", self.base_url, encoded_name));
        if !self.ctl_secret.is_empty() {
            req = req.bearer_auth(&self.ctl_secret);
        }
        let mut query: Vec<(&str, &str)> = vec![("timeout", "6000")];
        if let Some(url) = probe_url
            && !url.trim().is_empty()
        {
            query.push(("url", url.trim()));
        }
        if self.allow_loopback_targets {
            query.push(("allow_loopback", "1"));
        }
        if self.insecure_skip_verify && self.allow_loopback_targets {
            query.push(("insecure_skip_verify", "1"));
        }
        req = req.query(&query);

        let resp = req
            .send()
            .await
            .map_err(|e| TesRouteError::ProxyRelay(format!("probe {proxy_name}: {e}")))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(TesRouteError::ProxyRelay(format!(
                "probe {proxy_name} failed ({status}): {text}"
            )));
        }

        resp.json::<EgressProbeResult>()
            .await
            .map_err(|e| TesRouteError::ProxyRelay(format!("parse probe JSON: {e}")))
    }

    pub async fn probe_all_enabled(
        &self,
        store: &Store,
        probe_url: Option<&str>,
    ) -> Result<Vec<EgressProbeResult>> {
        let settings = store.settings().get_settings().await?;
        let proxies = store
            .proxies()
            .list_enabled(settings.strict_proxy_mode)
            .await?;

        let probe_url_owned = probe_url.map(str::to_string);
        let mut probe_stream = stream::iter(proxies)
            .map(|node| {
                let url_ref = probe_url_owned.clone();
                async move {
                    let res = self.probe_proxy(&node.name, url_ref.as_deref()).await;
                    (node, now_ms(), res)
                }
            })
            .buffer_unordered(24);

        let mut probe_results: Vec<(String, String, String, i64)> = Vec::new();
        let mut failed_ids: Vec<String> = Vec::new();
        let mut results = Vec::new();
        while let Some((node, probed_at, outcome)) = probe_stream.next().await {
            match outcome {
                Ok(res) => {
                    probe_results.push((
                        node.id.clone(),
                        node.name.clone(),
                        res.egress_ip.clone(),
                        res.delay_ms,
                    ));
                    results.push(res);
                }
                Err(err) => {
                    warn!(proxy = %node.name, error = %err, "egress probe failed");
                    failed_ids.push(node.id.clone());
                    let _ = probed_at;
                }
            }
        }

        // One transaction for all successes/failures instead of a round-trip per proxy.
        let now = now_ms();
        store
            .proxies()
            .apply_probe_results_bulk(&probe_results, now)
            .await?;
        let _ = store
            .proxies()
            .record_proxy_failures_bulk(&failed_ids, now)
            .await;
        Ok(results)
    }

    pub async fn relay(&self, req: RelayRequest) -> Result<reqwest::Response> {
        let mut headers = HeaderMap::new();
        if !self.ctl_secret.is_empty() {
            let val = HeaderValue::from_str(&format!("Bearer {}", self.ctl_secret))
                .map_err(|e| TesRouteError::Internal(format!("invalid ctl secret header: {e}")))?;
            headers.insert(AUTHORIZATION, val);
        }

        insert_header(&mut headers, "x-tesie-target-url", &req.target_url)?;
        insert_header(&mut headers, "x-tesie-proxy", &req.proxy_name)?;
        insert_header(&mut headers, "x-tesie-method", &req.method)?;
        insert_header(&mut headers, "x-tesie-fingerprint", &req.fingerprint)?;
        insert_header(
            &mut headers,
            "x-tesie-timeout-ms",
            &req.timeout_ms.to_string(),
        )?;
        if req.fresh_connection {
            insert_header(&mut headers, "x-tesie-fresh-connection", "1")?;
        }
        if let Some(auth) = &req.upstream_authorization
            && !auth.is_empty()
        {
            insert_header(&mut headers, "x-tesie-upstream-authorization", auth)?;
        }
        if self.allow_loopback_targets {
            insert_header(&mut headers, "x-tesie-allow-loopback", "1")?;
        }
        if self.insecure_skip_verify && self.allow_loopback_targets {
            insert_header(&mut headers, "x-tesie-insecure-skip-verify", "1")?;
        }

        for (k, v) in &req.headers {
            let kl = k.to_ascii_lowercase();
            if kl == "authorization" || kl.starts_with("x-tesie-") || kl.starts_with("x-tesroute-")
            {
                continue;
            }
            if let (Ok(name), Ok(val)) = (
                HeaderName::from_bytes(k.as_bytes()),
                HeaderValue::from_str(v),
            ) {
                headers.insert(name, val);
            }
        }

        let resp = self
            .http
            .post(format!("{}/tesie/relay", self.base_url))
            .headers(headers)
            .body(req.body)
            .send()
            .await
            .map_err(|e| TesRouteError::ProxyRelay(format!("relay request failed: {e}")))?;

        Ok(resp)
    }
}

/// Terminates only TesieCore processes whose `-d` working directory matches `work_dir`.
/// Scoping by command line keeps a test-spawned controller from killing the live daemon.
fn kill_orphans_for_work_dir(work_dir: &Path) {
    let needle = work_dir.to_string_lossy().to_lowercase();

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let script = format!(
            "Get-CimInstance Win32_Process -Filter \"Name='tesie-core.exe'\" | \
             Where-Object {{ $_.CommandLine -and $_.CommandLine.ToLower().Contains('{needle}') }} | \
             ForEach-Object {{ Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }}"
        );
        let _ = std::process::Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", &script])
            .creation_flags(CREATE_NO_WINDOW)
            .output();
    }

    #[cfg(unix)]
    {
        // Match the -d argument so only this work_dir's orphans are reaped.
        let pattern = format!("tesie-core.*{needle}");
        let _ = std::process::Command::new("pkill")
            .args(["-9", "-f", &pattern])
            .output();
    }

    #[cfg(not(any(windows, unix)))]
    {
        let _ = &needle;
    }
}

fn insert_header(map: &mut HeaderMap, name: &'static str, value: &str) -> Result<()> {
    let hname = HeaderName::from_static(name);
    let hval = HeaderValue::from_str(value)
        .map_err(|e| TesRouteError::BadRequest(format!("invalid header {name}: {e}")))?;
    map.insert(hname, hval);
    Ok(())
}

/// Percent-encodes a URL path segment strictly according to RFC 3986 (`%20` for spaces, NEVER `+`)
/// so Mihomo's chi router resolves proxy names containing spaces like `NODE - 150`.
pub fn encode_uri_path_segment(input: &str) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(input.len());
    for byte in input.as_bytes() {
        let is_unreserved = byte.is_ascii_alphanumeric()
            || matches!(*byte, b'-' | b'_' | b'.' | b'~');
        if is_unreserved {
            out.push(*byte as char);
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_proxy_names_with_spaces_using_percent20() {
        assert_eq!(encode_uri_path_segment("NODE - 150"), "NODE%20-%20150");
        assert_eq!(
            encode_uri_path_segment("proxy/alpha #1"),
            "proxy%2Falpha%20%231"
        );
    }
}
