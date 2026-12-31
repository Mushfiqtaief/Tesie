use std::collections::{HashMap, VecDeque};
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use arc_swap::ArcSwap;
use async_trait::async_trait;
use concord_common::{
    Address, BoxStream, DialCx, DialEnv, HostResolver, Initiator, IpVersion, LookupIps,
    NodeDialer, NullSink, Outbound, OutboundKind, PacketSession, Tasks,
};
use concord_config::yaml::parse_document_plain;
use concord_config::{Capabilities, Map, parse_proxy};
use concord_net::Sockets;
use concord_platform::{HomeDir, NativePlatform};
use concord_proxy::{BuildCtx, build_outbound, builtin};
use concord_tls::{SystemRoots, TlsConnector, TrustStore};
use serde_json::{Value, json};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;
use url::Url;

const MAX_DELAY_HISTORY: usize = 10;
const GROUP_DELAY_CONCURRENCY: usize = 128;
const DEFAULT_DELAY_URL: &str = "http://www.gstatic.com/generate_204";
const DEFAULT_CONTROLLER_ADDR: &str = "127.0.0.1:9090";

pub struct ParsedConfig {
    pub external_controller: String,
    pub secret: String,
    pub log_level: String,
    pub ipv6: bool,
    pub proxies: Vec<Map>,
    pub groups: HashMap<String, GroupSpec>,
}

#[derive(Clone, Debug)]
pub struct GroupSpec {
    pub name: String,
    pub url: Option<String>,
    pub members: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct DelaySample {
    pub time: String,
    pub delay: u16,
}

#[derive(Debug)]
pub struct ProxyHealth {
    pub alive: bool,
    pub history: VecDeque<DelaySample>,
}

impl Default for ProxyHealth {
    fn default() -> Self {
        Self {
            alive: true,
            history: VecDeque::new(),
        }
    }
}

pub struct ProxySlot {
    pub outbound: Arc<dyn Outbound>,
    pub type_name: String,
    pub health: Mutex<ProxyHealth>,
}

impl ProxySlot {
    fn new(outbound: Arc<dyn Outbound>) -> Self {
        let type_name = outbound.info().kind.wire_name().to_string();
        Self {
            outbound,
            type_name,
            health: Mutex::new(ProxyHealth::default()),
        }
    }

    fn record_delay(&self, delay_ms: Option<u16>) {
        let now_rfc3339 = OffsetDateTime::now_utc()
            .format(&Rfc3339)
            .unwrap_or_default();
        if let Ok(mut guard) = self.health.lock() {
            match delay_ms {
                Some(ms) => {
                    guard.alive = true;
                    guard.history.push_back(DelaySample {
                        time: now_rfc3339,
                        delay: ms,
                    });
                }
                None => {
                    guard.alive = false;
                    guard.history.push_back(DelaySample {
                        time: now_rfc3339,
                        delay: 0,
                    });
                }
            }
            while guard.history.len() > MAX_DELAY_HISTORY {
                let _ = guard.history.pop_front();
            }
        }
    }

    fn to_json(&self) -> Value {
        let (alive, history_json) = match self.health.lock() {
            Ok(g) => {
                let h: Vec<Value> = g
                    .history
                    .iter()
                    .map(|s| json!({ "time": s.time, "delay": s.delay }))
                    .collect();
                (g.alive, h)
            }
            Err(_) => (true, Vec::new()),
        };
        json!({
            "type": self.type_name,
            "alive": alive,
            "history": history_json,
        })
    }
}

struct Snapshot {
    epoch: u64,
    proxies: HashMap<String, Arc<ProxySlot>>,
    groups: HashMap<String, GroupSpec>,
    env: DialEnv,
    trust: Arc<TrustStore>,
    stop: CancellationToken,
}

struct SystemHostResolver {
    ipv6: bool,
}

#[async_trait]
impl HostResolver for SystemHostResolver {
    async fn lookup(
        &self,
        host: &str,
        version: IpVersion,
        _initiator: Initiator,
    ) -> io::Result<LookupIps> {
        let trimmed = host.trim().trim_matches(['[', ']']);
        if let Ok(ip) = trimmed.parse::<IpAddr>() {
            return match ip {
                IpAddr::V4(v4) => Ok(LookupIps {
                    v4: vec![IpAddr::V4(v4)],
                    v6: Vec::new(),
                }),
                IpAddr::V6(v6) => Ok(LookupIps {
                    v4: Vec::new(),
                    v6: vec![IpAddr::V6(v6)],
                }),
            };
        }

        let addrs = tokio::net::lookup_host((trimmed, 0)).await?;
        let mut v4 = Vec::new();
        let mut v6 = Vec::new();
        for addr in addrs {
            match addr.ip() {
                IpAddr::V4(ip) => {
                    let ip = IpAddr::V4(ip);
                    if !v4.contains(&ip) {
                        v4.push(ip);
                    }
                }
                IpAddr::V6(ip) => {
                    if self.ipv6 || matches!(version, IpVersion::Ipv6 | IpVersion::Ipv6Prefer) {
                        let ip = IpAddr::V6(ip);
                        if !v6.contains(&ip) {
                            v6.push(ip);
                        }
                    }
                }
            }
        }
        let ips = LookupIps { v4, v6 };
        if ips.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("no addresses resolved for {trimmed}"),
            ));
        }
        Ok(ips)
    }
}

struct MapNodeDialer {
    proxies: Arc<std::sync::OnceLock<HashMap<String, Arc<ProxySlot>>>>,
}

#[async_trait]
impl NodeDialer for MapNodeDialer {
    async fn dial_via(&self, name: &str, cx: &DialCx<'_>, dst: &Address) -> io::Result<BoxStream> {
        let slot = self
            .proxies
            .get()
            .and_then(|m| m.get(name))
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("proxy {name:?} not found")))?;
        let inner = cx.enter(&slot.outbound.info().name)?;
        slot.outbound.connect(&inner, dst).await
    }

    async fn associate_via(
        &self,
        name: &str,
        cx: &DialCx<'_>,
        hint: &Address,
    ) -> io::Result<Arc<dyn PacketSession>> {
        let slot = self
            .proxies
            .get()
            .and_then(|m| m.get(name))
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("proxy {name:?} not found")))?;
        let inner = cx.enter(&slot.outbound.info().name)?;
        slot.outbound.associate(&inner, hint).await
    }
}

pub fn parse_config_yaml(yaml: &str) -> Result<ParsedConfig, String> {
    let doc = parse_document_plain(yaml).map_err(|e| format!("parse YAML: {e}"))?;
    let root = doc.root;

    let external_controller = root
        .get("external-controller")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_CONTROLLER_ADDR)
        .to_string();

    let secret = root
        .get("secret")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();

    let log_level = root
        .get("log-level")
        .and_then(Value::as_str)
        .unwrap_or("info")
        .to_string();

    let ipv6 = root.get("ipv6").and_then(Value::as_bool).unwrap_or(false);

    let mut proxies = Vec::new();
    if let Some(Value::Array(items)) = root.get("proxies") {
        for (idx, item) in items.iter().enumerate() {
            let Some(map) = item.as_object() else {
                return Err(format!("proxies[{idx}] must be a mapping"));
            };
            proxies.push(map.clone());
        }
    }

    let mut groups = HashMap::new();
    if let Some(Value::Array(items)) = root.get("proxy-groups") {
        for item in items {
            let Some(map) = item.as_object() else {
                continue;
            };
            let Some(name) = map
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let url = map
                .get("url")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let members = map
                .get("proxies")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                        .collect()
                })
                .unwrap_or_default();
            groups.insert(
                name.to_string(),
                GroupSpec {
                    name: name.to_string(),
                    url,
                    members,
                },
            );
        }
    }

    Ok(ParsedConfig {
        external_controller,
        secret,
        log_level,
        ipv6,
        proxies,
        groups,
    })
}

pub fn validate_yaml(yaml: &str, home_dir: Option<&Path>) -> Result<Vec<String>, String> {
    let parsed = parse_config_yaml(yaml)?;
    let caps = Capabilities::default();
    let mut warnings = Vec::new();
    let system_roots = Arc::new(SystemRoots::default());
    let trust = TrustStore::with_system_roots(Arc::default(), system_roots, b"", Vec::new());
    let stop = CancellationToken::new();
    let tasks = Tasks::new(
        TaskTracker::new(),
        stop.clone(),
        tokio::runtime::Builder::new_current_thread()
            .build()
            .map_err(|e| e.to_string())?
            .handle()
            .clone(),
    );
    let mut ctx = BuildCtx::new(trust, tasks);
    if let Some(dir) = home_dir {
        ctx = ctx.with_home(Arc::new(HomeDir::new(dir)));
    }
    for (idx, map) in parsed.proxies.iter().enumerate() {
        let def = parse_proxy(map, &caps)
            .map_err(|e| format!("proxies[{idx}]: {e}"))?;
        let built = build_outbound(&def, &ctx)
            .map_err(|e| format!("proxies[{idx}] ({}): {e}", def.name))?;
        if let Some(why) = built.unavailable() {
            warnings.push(format!("proxy {:?} unavailable: {}", def.name, why.reason));
        }
    }
    stop.cancel();
    Ok(warnings)
}

pub struct CoreState {
    secret: String,
    home_dir: Option<PathBuf>,
    system_roots: Arc<SystemRoots>,
    epoch: AtomicU64,
    snapshot: ArcSwap<Snapshot>,
}

impl CoreState {
    pub fn from_yaml(
        yaml: &str,
        home_dir: Option<PathBuf>,
        secret: String,
    ) -> Result<Self, String> {
        let system_roots = Arc::new(SystemRoots::default());
        system_roots.preload();
        let snap = build_snapshot(yaml, 1, home_dir.as_deref(), &system_roots)?;
        Ok(Self {
            secret,
            home_dir,
            system_roots,
            epoch: AtomicU64::new(1),
            snapshot: ArcSwap::from_pointee(snap),
        })
    }

    pub fn secret(&self) -> &str {
        &self.secret
    }

    pub fn proxy_count(&self) -> usize {
        self.snapshot.load().proxies.len()
    }

    pub fn knows_proxy(&self, name: &str) -> bool {
        self.snapshot.load().proxies.contains_key(name)
    }

    pub fn trust_store(&self) -> Arc<TrustStore> {
        Arc::clone(&self.snapshot.load().trust)
    }

    pub fn config_epoch(&self) -> u64 {
        self.epoch.load(Ordering::Acquire)
    }

    pub fn reload_yaml(&self, yaml: &str) -> Result<(), String> {
        let next_epoch = self.epoch.load(Ordering::Acquire).saturating_add(1);
        let new_snap = build_snapshot(yaml, next_epoch, self.home_dir.as_deref(), &self.system_roots)?;
        let old = self.snapshot.swap(Arc::new(new_snap));
        self.epoch.store(next_epoch, Ordering::Release);
        old.stop.cancel();
        Ok(())
    }

    pub async fn dial_named_proxy(
        &self,
        name: &str,
        dst: &Address,
    ) -> io::Result<BoxStream> {
        let snap = self.snapshot.load_full();
        let slot = snap
            .proxies
            .get(name)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("proxy {name:?} not found")))?;
        let cx = DialCx::new(&snap.env, Initiator::Proxy, None);
        slot.outbound.connect(&cx, dst).await
    }

    pub fn snapshot_proxies_json(&self) -> Value {
        let snap = self.snapshot.load();
        let mut map = serde_json::Map::new();
        for (name, slot) in &snap.proxies {
            map.insert(name.clone(), slot.to_json());
        }
        json!({ "proxies": map })
    }

    pub async fn test_proxy_delay(
        &self,
        name: &str,
        url_override: Option<&str>,
        timeout: Duration,
    ) -> Result<Result<u16, String>, ()> {
        let snap = self.snapshot.load_full();
        let Some(slot) = snap.proxies.get(name).cloned() else {
            return Err(());
        };
        let test_url = url_override
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_DELAY_URL);
        let result = run_delay_probe(&slot, &snap, test_url, timeout).await;
        match &result {
            Ok(ms) => slot.record_delay(Some(*ms)),
            Err(_) => slot.record_delay(None),
        }
        Ok(result)
    }

    pub async fn test_group_delay(
        &self,
        group_name: &str,
        url_override: Option<&str>,
        timeout: Duration,
    ) -> Result<HashMap<String, u16>, ()> {
        let snap = self.snapshot.load_full();
        let (members, group_url): (Vec<String>, Option<String>) = if let Some(g) = snap.groups.get(group_name) {
            (g.members.clone(), g.url.clone())
        } else if group_name.eq_ignore_ascii_case("TESIE_POOL") {
            (snap.proxies.keys().cloned().collect(), None)
        } else {
            return Err(());
        };

        let test_url = url_override
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| group_url.as_deref().map(str::trim).filter(|s| !s.is_empty()))
            .unwrap_or(DEFAULT_DELAY_URL)
            .to_string();

        let sem = Arc::new(Semaphore::new(GROUP_DELAY_CONCURRENCY));
        let mut tasks = Vec::with_capacity(members.len());
        for member in members {
            let Some(slot) = snap.proxies.get(&member).cloned() else {
                continue;
            };
            let snap_clone = Arc::clone(&snap);
            let url_clone = test_url.clone();
            let sem_clone = Arc::clone(&sem);
            tasks.push(tokio::spawn(async move {
                let Ok(_permit) = sem_clone.acquire_owned().await else {
                    return (member, Err("semaphore closed".to_string()));
                };
                let res = run_delay_probe(&slot, &snap_clone, &url_clone, timeout).await;
                match &res {
                    Ok(ms) => slot.record_delay(Some(*ms)),
                    Err(_) => slot.record_delay(None),
                }
                (member, res)
            }));
        }

        let mut results = HashMap::new();
        for task in tasks {
            if let Ok((name, Ok(ms))) = task.await {
                results.insert(name, ms);
            }
        }
        Ok(results)
    }
}

fn build_snapshot(
    yaml: &str,
    epoch: u64,
    home_dir: Option<&Path>,
    system_roots: &Arc<SystemRoots>,
) -> Result<Snapshot, String> {
    let parsed = parse_config_yaml(yaml)?;
    let stop = CancellationToken::new();
    let tasks = Tasks::new(
        TaskTracker::new(),
        stop.clone(),
        tokio::runtime::Handle::current(),
    );
    let trust = TrustStore::with_system_roots(
        Arc::default(),
        Arc::clone(system_roots),
        b"",
        Vec::new(),
    );
    let mut ctx = BuildCtx::new(Arc::clone(&trust), tasks.clone());
    if let Some(dir) = home_dir {
        ctx = ctx.with_home(Arc::new(HomeDir::new(dir)));
    }

    let mut proxies: HashMap<String, Arc<ProxySlot>> = HashMap::new();
    let caps = Capabilities::default();
    for (idx, map) in parsed.proxies.iter().enumerate() {
        let def = parse_proxy(map, &caps)
            .map_err(|e| format!("proxies[{idx}]: {e}"))?;
        let outbound = build_outbound(&def, &ctx)
            .map_err(|e| format!("proxies[{idx}] ({}): {e}", def.name))?;
        proxies.insert(def.name.clone(), Arc::new(ProxySlot::new(outbound)));
    }

    proxies
        .entry("DIRECT".to_string())
        .or_insert_with(|| Arc::new(ProxySlot::new(builtin::direct("DIRECT", OutboundKind::Direct, None, tasks))));
    proxies
        .entry("REJECT".to_string())
        .or_insert_with(|| Arc::new(ProxySlot::new(builtin::reject("REJECT", OutboundKind::Reject))));

    let node_map_cell = Arc::new(std::sync::OnceLock::new());
    let _ = node_map_cell.set(proxies.clone());

    let platform = Arc::new(NativePlatform::new());
    let env = DialEnv {
        sockets: Arc::new(Sockets::new(platform)),
        resolver: Arc::new(SystemHostResolver { ipv6: parsed.ipv6 }),
        nodes: Arc::new(MapNodeDialer {
            proxies: node_map_cell,
        }),
        events: Arc::new(NullSink),
        sock_opts: Default::default(),
        tcp_concurrent: true,
        ipv6: parsed.ipv6,
        mesh: None,
    };

    // Required so stateful outbounds (e.g. WireGuard/WARP) can dial their underlay sockets.
    ctx.underlay.bind(&env);

    Ok(Snapshot {
        epoch,
        proxies,
        groups: parsed.groups,
        env,
        trust,
        stop,
    })
}

async fn run_delay_probe(
    slot: &ProxySlot,
    snap: &Snapshot,
    url_str: &str,
    timeout: Duration,
) -> Result<u16, String> {
    let url = Url::parse(url_str).map_err(|e| format!("invalid delay URL: {e}"))?;
    let scheme = url.scheme();
    if scheme != "http" && scheme != "https" {
        return Err(format!("unsupported delay URL scheme: {scheme}"));
    }
    let host = url
        .host_str()
        .filter(|h| !h.is_empty())
        .ok_or_else(|| "delay URL missing host".to_string())?;
    let default_port = if scheme == "https" { 443 } else { 80 };
    let port = url.port().unwrap_or(default_port);
    let host_clean = host.trim_matches(['[', ']']);
    let addr = match host_clean.parse::<IpAddr>() {
        Ok(ip) => Address::Socket(SocketAddr::new(ip, port)),
        Err(_) => Address::Domain(host_clean.to_string().into(), port),
    };
    let authority = match url.port() {
        Some(p) if p != default_port => format!("{host}:{p}"),
        _ => host.to_string(),
    };
    let path = if url.path().is_empty() { "/" } else { url.path() };
    let uri = match url.query() {
        Some(q) => format!("{path}?{q}"),
        None => path.to_string(),
    };

    let start = Instant::now();
    let deadline = tokio::time::Instant::now() + timeout;
    let cx = DialCx::new(&snap.env, Initiator::Proxy, Some(deadline));

    let res = tokio::time::timeout(timeout, async {
        let raw = slot
            .outbound
            .connect(&cx, &addr)
            .await
            .map_err(|e| format!("dial failed: {e}"))?;

        let req = format!(
            "GET {uri} HTTP/1.1\r\nHost: {authority}\r\nUser-Agent: tesie-core/0.1\r\nConnection: close\r\n\r\n"
        );

        if scheme == "https" {
            let connector = TlsConnector::standard_http1(false, Arc::clone(&snap.trust))
                .map_err(|e| format!("tls config: {e}"))?;
            let mut tls = connector
                .connect_unaligned(raw, host_clean)
                .await
                .map_err(|e| format!("tls handshake: {e}"))?;
            tls.write_all(req.as_bytes())
                .await
                .map_err(|e| format!("write request: {e}"))?;
            tls.flush().await.map_err(|e| format!("flush: {e}"))?;
            let mut reader = BufReader::new(tls);
            let mut line = String::new();
            let n = reader
                .read_line(&mut line)
                .await
                .map_err(|e| format!("read response: {e}"))?;
            if n == 0 || !line.starts_with("HTTP/") {
                return Err("empty or invalid HTTP response".to_string());
            }
        } else {
            let mut raw = raw;
            raw.write_all(req.as_bytes())
                .await
                .map_err(|e| format!("write request: {e}"))?;
            raw.flush().await.map_err(|e| format!("flush: {e}"))?;
            let mut reader = BufReader::new(raw);
            let mut line = String::new();
            let n = reader
                .read_line(&mut line)
                .await
                .map_err(|e| format!("read response: {e}"))?;
            if n == 0 || !line.starts_with("HTTP/") {
                return Err("empty or invalid HTTP response".to_string());
            }
        }
        Ok::<(), String>(())
    })
    .await
    .map_err(|_| "timeout".to_string())?;

    res?;
    let elapsed_ms = start.elapsed().as_millis();
    Ok(u16::try_from(elapsed_ms.max(1)).unwrap_or(u16::MAX))
}
