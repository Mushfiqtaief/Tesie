//! Tesie relay, egress probe, and health endpoints (`/tesie/*`).
//!
//! Preserves wire-accurate Bun HTTP/1.1 header ordering and BoringSSL TLS fingerprinting
//! (`JA4` cipher hash `5b57614c22b0`) over Concord's named outbound proxies.

use std::collections::{HashMap, VecDeque};
use std::convert::Infallible;
use std::fmt::Write as _;
use std::io::{self, Read as _, Write as _};
use std::net::IpAddr;
use std::pin::Pin;
use std::sync::{Arc, LazyLock, Mutex};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use bytes::Bytes;
use concord_common::{Address, BoxStream};
use concord_tls::{TlsConnector, TrustStore};
use http::header::{HeaderMap, HeaderName, HeaderValue};
use http::{Request, Response, StatusCode};
use http_body_util::{BodyExt, Limited};
use hyper::body::{Body as HyperBody, Frame, Incoming};
use regex::Regex;
use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;
use url::Url;

use crate::runtime::CoreState;
use crate::server::{Body, json_body as json_status, json_ok as json, query_param as query};

pub const OPENCODE_JA4_CIPHER_HASH: &str = "5b57614c22b0";
const DEFAULT_TRACE_URL: &str = "https://www.cloudflare.com/cdn-cgi/trace";
const MAX_RELAY_REQUEST_BODY_BYTES: usize = 64 * 1024 * 1024;
const DIAL_TIMEOUT: Duration = Duration::from_secs(14);
const TLS_TIMEOUT: Duration = Duration::from_secs(14);
const DEFAULT_RESPONSE_HEADER_TIMEOUT: Duration = Duration::from_secs(45);
const IDLE_TIMEOUT: Duration = Duration::from_secs(90);
const MAX_IDLE_PER_KEY: usize = 64;

const BUN_COMMON_HEADERS: &[&str] = &[
    "Accept",
    "Accept-Charset",
    "Accept-Encoding",
    "Accept-Language",
    "Authorization",
    "Cache-Control",
    "Connection",
    "Content-Encoding",
    "Content-Language",
    "Content-Type",
    "Cookie",
    "DNT",
    "Expect",
    "Host",
    "If-None-Match",
    "Keep-Alive",
    "Last-Event-Id",
    "Origin",
    "Pragma",
    "Proxy-Authorization",
    "Range",
    "Referer",
    "Sec-Fetch-Mode",
    "TE",
    "Upgrade-Insecure-Requests",
    "User-Agent",
];

static IPV4_FALLBACK_RE: LazyLock<Regex> =
    LazyLock::new(|| match Regex::new(r"\b(?:\d{1,3}\.){3}\d{1,3}\b") {
        Ok(re) => re,
        Err(_) => unreachable!("static IPv4 regex is valid"),
    });

trait RelayIo: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> RelayIo for T {}
type BoxRelayIo = Box<dyn RelayIo>;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct PoolKey {
    config_epoch: u64,
    proxy_name: String,
    fingerprint: String,
    skip_verify: bool,
    scheme: String,
    host: String,
    port: u16,
}

struct PooledConn {
    reader: BufReader<BoxRelayIo>,
    idle_at: Instant,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct TlsCacheKey {
    config_epoch: u64,
    fingerprint: String,
    skip_verify: bool,
}

#[derive(Default)]
pub struct TesieRelayPool {
    idle: Mutex<HashMap<PoolKey, VecDeque<PooledConn>>>,
    tls: Mutex<HashMap<TlsCacheKey, Arc<TlsConnector>>>,
}

impl TesieRelayPool {
    pub fn new() -> Self {
        Self::default()
    }

    fn take_idle(&self, key: &PoolKey) -> Option<BufReader<BoxRelayIo>> {
        let mut guard = self.idle.lock().ok()?;
        let q = guard.get_mut(key)?;
        while let Some(conn) = q.pop_back() {
            if conn.idle_at.elapsed() < IDLE_TIMEOUT {
                return Some(conn.reader);
            }
        }
        if q.is_empty() {
            guard.remove(key);
        }
        None
    }

    fn put_idle(&self, key: PoolKey, reader: BufReader<BoxRelayIo>) {
        let Ok(mut guard) = self.idle.lock() else {
            return;
        };
        let q = guard.entry(key).or_default();
        while q.len() >= MAX_IDLE_PER_KEY {
            let _ = q.pop_front();
        }
        q.push_back(PooledConn {
            reader,
            idle_at: Instant::now(),
        });
    }

    fn tls_connector(
        &self,
        epoch: u64,
        fingerprint: &str,
        skip_verify: bool,
        trust: Arc<TrustStore>,
    ) -> Result<Arc<TlsConnector>, String> {
        let key = TlsCacheKey {
            config_epoch: epoch,
            fingerprint: fingerprint.to_string(),
            skip_verify,
        };
        if let Ok(guard) = self.tls.lock()
            && let Some(cached) = guard.get(&key)
        {
            return Ok(Arc::clone(cached));
        }
        let built = if fingerprint == "standard" {
            TlsConnector::standard_http1(skip_verify, trust)
        } else {
            TlsConnector::opencode_bun(skip_verify, trust)
        }
        .map_err(|e| format!("build TLS connector: {e}"))?;
        let arc = Arc::new(built);
        if let Ok(mut guard) = self.tls.lock() {
            guard.retain(|k, _| k.config_epoch == epoch);
            guard.insert(key, Arc::clone(&arc));
        }
        Ok(arc)
    }
}

struct ChannelBody {
    rx: mpsc::Receiver<Result<Frame<Bytes>, Infallible>>,
}

impl HyperBody for ChannelBody {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        self.rx.poll_recv(cx)
    }
}

fn boxed_channel_body(rx: mpsc::Receiver<Result<Frame<Bytes>, Infallible>>) -> Body {
    Body::new(ChannelBody { rx })
}

pub fn health(control: &CoreState) -> Response<Body> {
    json(&json!({
        "status": "ok",
        "engine": "TesieCore (Concord-Lean)",
        "ja4_cipher_hash": OPENCODE_JA4_CIPHER_HASH,
        "proxies_loaded": control.proxy_count(),
    }))
}

fn tesie_header(headers: &HeaderMap, tesie_key: &str) -> Option<String> {
    headers
        .get(tesie_key)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
}

fn is_hop_by_hop(lower: &str) -> bool {
    matches!(
        lower,
        "connection"
            | "proxy-connection"
            | "keep-alive"
            | "proxy-authenticate"
            | "proxy-authorization"
            | "te"
            | "trailer"
            | "transfer-encoding"
            | "upgrade"
    )
}

fn should_strip_request_header(lower: &str) -> bool {
    lower == "authorization"
        || lower == "host"
        || lower == "content-length"
        || lower.starts_with("x-tesie-")
        || is_hop_by_hop(lower)
}

pub fn validate_target_url(raw: &str, allow_loopback: bool) -> Result<Url, String> {
    let trimmed = raw.trim();
    let u = Url::parse(trimmed).map_err(|e| format!("invalid target URL: {e}"))?;
    if u.scheme() != "http" && u.scheme() != "https" {
        return Err(format!(
            "unsupported scheme {:?} (must be http or https)",
            u.scheme()
        ));
    }
    let host = u
        .host_str()
        .filter(|h| !h.is_empty())
        .ok_or_else(|| "missing target host".to_string())?;
    let host_unbracketed = host.trim_matches(['[', ']']);
    if !allow_loopback {
        if host_unbracketed.eq_ignore_ascii_case("localhost") {
            return Err("loopback target host is disallowed".to_string());
        }
        if let Ok(ip) = host_unbracketed.parse::<IpAddr>() {
            let disallowed = match ip {
                IpAddr::V4(v4) => {
                    v4.is_loopback() || v4.is_unspecified() || v4.is_link_local()
                }
                IpAddr::V6(v6) => {
                    v6.is_loopback()
                        || v6.is_unspecified()
                        || (v6.segments()[0] & 0xffc0) == 0xfe80
                }
            };
            if disallowed {
                return Err(format!("disallowed target address {ip}"));
            }
        }
    }
    Ok(u)
}

pub fn classify_dial_failure_phase(err: &str) -> &'static str {
    let msg = err.to_ascii_lowercase();
    if msg.contains("timeout") || msg.contains("timed out") || msg.contains("deadline exceeded") {
        "timeout"
    } else if msg.contains("x509:")
        || msg.contains("certificate")
        || msg.contains("tls:")
        || msg.contains("invalid peer certificate")
    {
        "tls_verify_failed"
    } else if msg.contains(": eof")
        || msg.ends_with("eof")
        || msg.contains("unexpected eof")
        || msg.contains("early eof")
    {
        "eof"
    } else if msg.contains("socks")
        || msg.contains("proxyconnect")
        || msg.contains("authentication failed")
    {
        "proxy_connect_failed"
    } else if msg.contains("connection refused")
        || msg.contains("forcibly closed")
        || msg.contains("connection reset")
        || msg.contains("broken pipe")
        || msg.contains("unreachable")
    {
        "connection_reset"
    } else {
        "dial_failed"
    }
}

fn valid_bun_header_field(name: &str, value: &str) -> bool {
    if name.is_empty() {
        return false;
    }
    for b in name.bytes() {
        if b <= b' '
            || b >= 0x7f
            || matches!(
                b,
                b'"' | b'('
                    | b')'
                    | b','
                    | b'/'
                    | b':'
                    | b';'
                    | b'<'
                    | b'='
                    | b'>'
                    | b'?'
                    | b'@'
                    | b'['
                    | b'\\'
                    | b']'
                    | b'{'
                    | b'}'
            )
        {
            return false;
        }
    }
    for b in value.bytes() {
        if (b < b' ' && b != b'\t') || b == 0x7f {
            return false;
        }
    }
    true
}

fn request_uri(u: &Url) -> String {
    let path = if u.path().is_empty() { "/" } else { u.path() };
    match u.query() {
        Some(q) => format!("{path}?{q}"),
        None => path.to_string(),
    }
}

fn target_host_header(u: &Url) -> (String, u16, String) {
    let host_raw = u.host_str().unwrap_or("");
    let default_port = if u.scheme() == "https" { 443 } else { 80 };
    let port = u.port().unwrap_or(default_port);
    let authority = match u.port() {
        Some(p) if p != default_port => format!("{host_raw}:{p}"),
        _ => host_raw.to_string(),
    };
    (host_raw.trim_matches(['[', ']']).to_string(), port, authority)
}

/// Builds the exact Bun HTTP/1.1 wire request head (and returns `decompress = true`
/// when the transport supplied its own `Accept-Encoding`).
pub fn bun_request_head(
    method: &str,
    target: &Url,
    headers: &[(String, String)],
    body_len: Option<usize>,
    fresh_conn: bool,
) -> Result<(Vec<u8>, bool), String> {
    let mut values: HashMap<String, String> = HashMap::new();
    for (name, value) in headers {
        if !valid_bun_header_field(name, value) {
            return Err(format!("bun transport: invalid header field {name:?}"));
        }
        let lower = name.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "host" | "connection" | "content-length" | "transfer-encoding"
        ) {
            continue;
        }
        values
            .entry(lower)
            .and_modify(|prev| {
                prev.push_str(", ");
                prev.push_str(value);
            })
            .or_insert_with(|| value.clone());
    }
    if values.get("accept").is_some_and(|v| v == "*/*") {
        values.remove("accept");
    }
    let has_ua = values.contains_key("user-agent");
    let has_accept = values.contains_key("accept");
    let has_encoding = values.contains_key("accept-encoding");

    let m = if method.is_empty() { "GET" } else { method };
    if !valid_bun_header_field(m, "") {
        return Err("bun transport: invalid request method".to_string());
    }
    let uri = request_uri(target);
    if uri.bytes().any(|b| b <= b' ' || b == 0x7f) {
        return Err("bun transport: invalid request URI".to_string());
    }
    let (_, _, host_hdr) = target_host_header(target);
    if host_hdr.is_empty()
        || !valid_bun_header_field("Host", &host_hdr)
        || host_hdr.contains([' ', '\t', '/', '\\', '#', '?', '@'])
    {
        return Err("bun transport: invalid request host".to_string());
    }

    let mut head = String::with_capacity(256);
    let _ = write!(head, "{m} {uri} HTTP/1.1\r\n");

    for name in BUN_COMMON_HEADERS {
        let lower = name.to_ascii_lowercase();
        if lower == "content-length" {
            values.remove(&lower);
            continue;
        }
        if let Some(value) = values.remove(&lower) {
            let _ = write!(head, "{name}: {value}\r\n");
        }
    }

    let mut extras: Vec<String> = values.keys().cloned().collect();
    extras.sort();
    for key in extras {
        if let Some(value) = values.get(&key) {
            let _ = write!(head, "{key}: {value}\r\n");
        }
    }

    if fresh_conn {
        head.push_str("Connection: close\r\n");
    } else {
        head.push_str("Connection: keep-alive\r\n");
    }
    if !has_ua {
        head.push_str("User-Agent: Bun/1.4.3\r\n");
    }
    if !has_accept {
        head.push_str("Accept: */*\r\n");
    }
    let _ = write!(head, "Host: {host_hdr}\r\n");
    if !has_encoding {
        head.push_str("Accept-Encoding: gzip, deflate, br, zstd\r\n");
    }
    if let Some(len) = body_len {
        let _ = write!(head, "Content-Length: {len}\r\n");
    }
    head.push_str("\r\n");
    Ok((head.into_bytes(), !has_encoding))
}

fn is_replayable(method: &str, headers: &[(String, String)]) -> bool {
    if matches!(method, "" | "GET" | "HEAD" | "OPTIONS") {
        return true;
    }
    headers
        .iter()
        .any(|(k, v)| k.eq_ignore_ascii_case("idempotency-key") && !v.trim().is_empty())
}

fn is_drop_error(err: &str) -> bool {
    let msg = err.to_ascii_lowercase();
    msg.contains("eof")
        || msg.contains("connection reset")
        || msg.contains("forcibly closed")
        || msg.contains("broken pipe")
        || msg.contains("aborted")
}

struct ParsedResponseHead {
    status: u16,
    headers: Vec<(String, String)>,
    chunked: bool,
    content_length: Option<u64>,
    close: bool,
    content_encoding: Option<String>,
}

async fn read_response_head(
    reader: &mut BufReader<BoxRelayIo>,
    method: &str,
    timeout_dur: Duration,
) -> Result<ParsedResponseHead, String> {
    let deadline = Instant::now() + timeout_dur;
    loop {
        let mut lines = Vec::new();
        loop {
            let rem = deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                return Err("timeout awaiting upstream response headers".to_string());
            }
            let mut line = String::new();
            let n = tokio::time::timeout(rem, reader.read_line(&mut line))
                .await
                .map_err(|_| "timeout awaiting upstream response headers".to_string())?
                .map_err(|e| format!("read upstream response head: {e}"))?;
            if n == 0 {
                return Err("unexpected EOF reading upstream response headers".to_string());
            }
            if line == "\r\n" || line == "\n" {
                break;
            }
            let trimmed = line.trim_end_matches(['\r', '\n']);
            lines.push(trimmed.to_string());
            if lines.len() > 256 {
                return Err("upstream response has too many headers".to_string());
            }
        }

        let status_line = lines
            .first()
            .ok_or_else(|| "empty upstream HTTP response".to_string())?;
        let mut parts = status_line.split_whitespace();
        let _proto = parts
            .next()
            .ok_or_else(|| format!("malformed status line: {status_line}"))?;
        let status: u16 = parts
            .next()
            .ok_or_else(|| format!("missing status code in: {status_line}"))?
            .parse()
            .map_err(|_| format!("invalid status code in: {status_line}"))?;

        if status < 200 && status != 101 {
            continue;
        }

        let mut headers = Vec::with_capacity(lines.len().saturating_sub(1));
        let mut chunked = false;
        let mut content_length: Option<u64> = None;
        let mut close = status_line.starts_with("HTTP/1.0");
        let mut content_encoding: Option<String> = None;

        for raw in lines.iter().skip(1) {
            let Some((k, v)) = raw.split_once(':') else {
                continue;
            };
            let key = k.trim().to_string();
            let val = v.trim().to_string();
            let kl = key.to_ascii_lowercase();
            if kl == "transfer-encoding" && val.to_ascii_lowercase().contains("chunked") {
                chunked = true;
            } else if kl == "content-length" {
                if let Ok(len) = val.parse::<u64>() {
                    content_length = Some(len);
                }
            } else if kl == "connection" {
                let vl = val.to_ascii_lowercase();
                if vl.contains("close") {
                    close = true;
                } else if vl.contains("keep-alive") {
                    close = false;
                }
            } else if kl == "content-encoding" {
                content_encoding = Some(val.to_ascii_lowercase());
            }
            headers.push((key, val));
        }

        let no_body = method == "HEAD" || (100..200).contains(&status) || status == 204 || status == 304;
        if no_body {
            chunked = false;
            content_length = Some(0);
        }

        return Ok(ParsedResponseHead {
            status,
            headers,
            chunked,
            content_length,
            close,
            content_encoding,
        });
    }
}

fn is_supported_encoding(enc: &str) -> bool {
    matches!(enc, "gzip" | "x-gzip" | "deflate" | "br" | "zstd")
}

async fn dial_and_handshake(
    control: &CoreState,
    pool: &TesieRelayPool,
    proxy_name: &str,
    target: &Url,
    fingerprint: &str,
    skip_verify: bool,
) -> Result<BufReader<BoxRelayIo>, String> {
    let (host, port, _) = target_host_header(target);
    let target_addr = match host.parse::<IpAddr>() {
        Ok(ip) => Address::Socket(std::net::SocketAddr::new(ip, port)),
        Err(_) => Address::Domain(host.clone().into(), port),
    };
    let raw: BoxStream = tokio::time::timeout(DIAL_TIMEOUT, control.dial_named_proxy(proxy_name, &target_addr))
        .await
        .map_err(|_| format!("timeout dialing {host}:{port} via {proxy_name}"))?
        .map_err(|e| format!("{proxy_name} dial {host}:{port}: {e}"))?;

    if target.scheme() == "https" {
        let trust = control.trust_store();
        let epoch = control.config_epoch();
        let connector = pool.tls_connector(epoch, fingerprint, skip_verify, trust)?;
        let tls_conn = tokio::time::timeout(TLS_TIMEOUT, connector.connect_unaligned(raw, &host))
            .await
            .map_err(|_| format!("timeout during TLS handshake with {host}"))?
            .map_err(|e| format!("tls: {e}"))?;
        Ok(BufReader::with_capacity(32 * 1024, Box::new(tls_conn)))
    } else {
        Ok(BufReader::with_capacity(32 * 1024, Box::new(raw)))
    }
}

async fn send_and_read_head(
    control: &CoreState,
    pool: &TesieRelayPool,
    proxy_name: &str,
    method: &str,
    target: &Url,
    headers: &[(String, String)],
    body: &Bytes,
    fingerprint: &str,
    skip_verify: bool,
    fresh_conn: bool,
    header_timeout: Duration,
) -> Result<(BufReader<BoxRelayIo>, ParsedResponseHead, bool, PoolKey), String> {
    let (host, port, _) = target_host_header(target);
    let pool_key = PoolKey {
        config_epoch: control.config_epoch(),
        proxy_name: proxy_name.to_string(),
        fingerprint: fingerprint.to_string(),
        skip_verify,
        scheme: target.scheme().to_string(),
        host,
        port,
    };

    let body_len = if method == "GET" || method == "HEAD" {
        None
    } else {
        Some(body.len())
    };
    let (head_bytes, decompress) = bun_request_head(method, target, headers, body_len, fresh_conn)?;
    let replayable = is_replayable(method, headers);

    for attempt in 0..2 {
        let pooled = if !fresh_conn && attempt == 0 {
            pool.take_idle(&pool_key)
        } else {
            None
        };
        let was_reused = pooled.is_some();
        let mut reader = match pooled {
            Some(r) => r,
            None => dial_and_handshake(control, pool, proxy_name, target, fingerprint, skip_verify).await?,
        };

        let write_res = async {
            reader.get_mut().write_all(&head_bytes).await?;
            if let Some(len) = body_len
                && len > 0
            {
                reader.get_mut().write_all(body).await?;
            }
            reader.get_mut().flush().await
        }
        .await;

        if let Err(err) = write_res {
            let msg = format!("write request: {err}");
            if was_reused && attempt == 0 && replayable && is_drop_error(&msg) {
                continue;
            }
            return Err(msg);
        }

        match read_response_head(&mut reader, method, header_timeout).await {
            Ok(resp_head) => return Ok((reader, resp_head, decompress, pool_key)),
            Err(msg) => {
                if was_reused && attempt == 0 && replayable && is_drop_error(&msg) {
                    continue;
                }
                return Err(msg);
            }
        }
    }

    Err("relay retry exhausted".to_string())
}

enum StreamDecoder {
    None,
    Gzip(flate2::write::GzDecoder<Vec<u8>>),
    Zlib(flate2::write::ZlibDecoder<Vec<u8>>),
    RawDeflate(flate2::write::DeflateDecoder<Vec<u8>>),
    Brotli(brotli_decompressor::DecompressorWriter<Vec<u8>>),
    Zstd {
        tx: std::sync::mpsc::SyncSender<Vec<u8>>,
        out_rx: mpsc::Receiver<Result<Frame<Bytes>, Infallible>>,
    },
}

impl StreamDecoder {
    fn new(
        encoding: Option<&str>,
        out_tx: mpsc::Sender<Result<Frame<Bytes>, Infallible>>,
    ) -> Self {
        match encoding {
            Some("gzip" | "x-gzip") => Self::Gzip(flate2::write::GzDecoder::new(Vec::new())),
            Some("deflate") => Self::RawDeflate(flate2::write::DeflateDecoder::new(Vec::new())),
            Some("br") => Self::Brotli(brotli_decompressor::DecompressorWriter::new(
                Vec::new(),
                4096,
            )),
            Some("zstd") => {
                let (in_tx, in_rx) = std::sync::mpsc::sync_channel::<Vec<u8>>(16);
                let (z_tx, z_rx) = mpsc::channel::<Result<Frame<Bytes>, Infallible>>(16);
                let _ = out_tx;
                tokio::task::spawn_blocking(move || {
                    struct ChanReader {
                        rx: std::sync::mpsc::Receiver<Vec<u8>>,
                        buf: VecDeque<u8>,
                    }
                    impl std::io::Read for ChanReader {
                        fn read(&mut self, dst: &mut [u8]) -> io::Result<usize> {
                            while self.buf.is_empty() {
                                match self.rx.recv() {
                                    Ok(chunk) if chunk.is_empty() => return Ok(0),
                                    Ok(chunk) => self.buf.extend(chunk),
                                    Err(_) => return Ok(0),
                                }
                            }
                            let n = self.buf.len().min(dst.len());
                            for slot in dst.iter_mut().take(n) {
                                if let Some(b) = self.buf.pop_front() {
                                    *slot = b;
                                }
                            }
                            Ok(n)
                        }
                    }
                    let reader = ChanReader {
                        rx: in_rx,
                        buf: VecDeque::new(),
                    };
                    if let Ok(mut dec) = ruzstd::decoding::StreamingDecoder::new(reader) {
                        let mut tmp = [0u8; 16 * 1024];
                        loop {
                            match dec.read(&mut tmp) {
                                Ok(0) => break,
                                Ok(n) => {
                                    let bytes = Bytes::copy_from_slice(tmp.get(..n).unwrap_or_default());
                                    if z_tx.blocking_send(Ok(Frame::data(bytes))).is_err() {
                                        break;
                                    }
                                }
                                Err(_) => break,
                            }
                        }
                    }
                });
                Self::Zstd { tx: in_tx, out_rx: z_rx }
            }
            _ => Self::None,
        }
    }
}

async fn pump_deflate_header_check(
    reader: &mut BufReader<BoxRelayIo>,
    chunked: bool,
    content_length: Option<u64>,
    encoding: Option<&str>,
    out_tx: mpsc::Sender<Result<Frame<Bytes>, Infallible>>,
    total_deadline: Instant,
) -> bool {
    let mut decoder = match encoding {
        Some("gzip" | "x-gzip") => Some(StreamDecoder::Gzip(flate2::write::GzDecoder::new(Vec::new()))),
        Some("deflate") => Some(StreamDecoder::None),
        Some("br") => Some(StreamDecoder::Brotli(brotli_decompressor::DecompressorWriter::new(
            Vec::new(),
            4096,
        ))),
        _ => None,
    };

    let mut deflate_decided = !matches!(encoding, Some("deflate"));
    let mut clean_eof = false;
    let mut remaining = content_length;
    let mut tmp = vec![0u8; 16 * 1024];

    let emit = |out_tx: &mpsc::Sender<Result<Frame<Bytes>, Infallible>>,
                dec: &mut Option<StreamDecoder>,
                data: &[u8],
                deflate_decided: &mut bool|
     -> Option<Vec<u8>> {
        if !*deflate_decided && data.len() >= 2 {
            *deflate_decided = true;
            let b0 = data.first().copied().unwrap_or(0);
            let b1 = data.get(1).copied().unwrap_or(0);
            if (b0 & 0x0f) == 8 && ((u16::from(b0) << 8) | u16::from(b1)).is_multiple_of(31) {
                *dec = Some(StreamDecoder::Zlib(flate2::write::ZlibDecoder::new(Vec::new())));
            } else {
                *dec = Some(StreamDecoder::RawDeflate(flate2::write::DeflateDecoder::new(
                    Vec::new(),
                )));
            }
        }
        let _ = out_tx;
        match dec.as_mut() {
            Some(StreamDecoder::Gzip(w)) => {
                w.write_all(data).ok()?;
                w.flush().ok()?;
                Some(std::mem::take(w.get_mut()))
            }
            Some(StreamDecoder::Zlib(w)) => {
                w.write_all(data).ok()?;
                w.flush().ok()?;
                Some(std::mem::take(w.get_mut()))
            }
            Some(StreamDecoder::RawDeflate(w)) => {
                w.write_all(data).ok()?;
                w.flush().ok()?;
                Some(std::mem::take(w.get_mut()))
            }
            Some(StreamDecoder::Brotli(w)) => {
                w.write_all(data).ok()?;
                w.flush().ok()?;
                Some(std::mem::take(w.get_mut()))
            }
            _ => Some(data.to_vec()),
        }
    };

    let finish = |dec: Option<StreamDecoder>| -> Vec<u8> {
        match dec {
            Some(StreamDecoder::Gzip(w)) => w.finish().unwrap_or_default(),
            Some(StreamDecoder::Zlib(w)) => w.finish().unwrap_or_default(),
            Some(StreamDecoder::RawDeflate(w)) => w.finish().unwrap_or_default(),
            Some(StreamDecoder::Brotli(mut w)) => {
                let _ = w.flush();
                w.into_inner().unwrap_or_default()
            }
            _ => Vec::new(),
        }
    };

    if chunked {
        loop {
            let rem = total_deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                break;
            }
            let mut size_line = String::new();
            let Ok(Ok(n)) = tokio::time::timeout(rem, reader.read_line(&mut size_line)).await else {
                break;
            };
            if n == 0 {
                break;
            }
            let hex_part = size_line
                .split(';')
                .next()
                .unwrap_or("")
                .trim();
            let Ok(chunk_size) = usize::from_str_radix(hex_part, 16) else {
                break;
            };
            if chunk_size == 0 {
                // Consume trailing headers up to empty line.
                let mut trailer = String::new();
                while let Ok(Ok(tn)) = tokio::time::timeout(
                    Duration::from_secs(2),
                    reader.read_line(&mut trailer),
                )
                .await
                {
                    if tn == 0 || trailer == "\r\n" || trailer == "\n" {
                        clean_eof = true;
                        break;
                    }
                    trailer.clear();
                }
                break;
            }
            let mut left = chunk_size;
            while left > 0 {
                let to_read = left.min(tmp.len());
                let rem = total_deadline.saturating_duration_since(Instant::now());
                if rem.is_zero() {
                    return false;
                }
                let slice = tmp.get_mut(..to_read).unwrap_or(&mut []);
                let Ok(Ok(rn)) = tokio::time::timeout(rem, reader.read(slice)).await else {
                    return false;
                };
                if rn == 0 {
                    return false;
                }
                left -= rn;
                let data = tmp.get(..rn).unwrap_or_default();
                let Some(decoded) = emit(&out_tx, &mut decoder, data, &mut deflate_decided) else {
                    return false;
                };
                if !decoded.is_empty()
                    && out_tx.send(Ok(Frame::data(Bytes::from(decoded)))).await.is_err()
                {
                    return false;
                }
            }
            let mut crlf = [0u8; 2];
            if tokio::time::timeout(Duration::from_secs(5), reader.read_exact(&mut crlf))
                .await
                .is_err()
            {
                return false;
            }
        }
    } else if let Some(mut rem_len) = remaining.take() {
        while rem_len > 0 {
            let to_read = (rem_len as usize).min(tmp.len());
            let rem = total_deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                return false;
            }
            let slice = tmp.get_mut(..to_read).unwrap_or(&mut []);
            let Ok(Ok(rn)) = tokio::time::timeout(rem, reader.read(slice)).await else {
                return false;
            };
            if rn == 0 {
                return false;
            }
            rem_len -= rn as u64;
            let data = tmp.get(..rn).unwrap_or_default();
            let Some(decoded) = emit(&out_tx, &mut decoder, data, &mut deflate_decided) else {
                return false;
            };
            if !decoded.is_empty()
                && out_tx.send(Ok(Frame::data(Bytes::from(decoded)))).await.is_err()
            {
                return false;
            }
        }
        clean_eof = true;
    } else {
        loop {
            let rem = total_deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                break;
            }
            let Ok(Ok(rn)) = tokio::time::timeout(rem, reader.read(&mut tmp)).await else {
                break;
            };
            if rn == 0 {
                break;
            }
            let data = tmp.get(..rn).unwrap_or_default();
            let Some(decoded) = emit(&out_tx, &mut decoder, data, &mut deflate_decided) else {
                return false;
            };
            if !decoded.is_empty()
                && out_tx.send(Ok(Frame::data(Bytes::from(decoded)))).await.is_err()
            {
                return false;
            }
        }
    }

    let tail = finish(decoder);
    if !tail.is_empty() {
        let _ = out_tx.send(Ok(Frame::data(Bytes::from(tail)))).await;
    }
    clean_eof
}

async fn pump_zstd(
    reader: &mut BufReader<BoxRelayIo>,
    chunked: bool,
    content_length: Option<u64>,
    out_tx: mpsc::Sender<Result<Frame<Bytes>, Infallible>>,
    total_deadline: Instant,
) -> bool {
    let StreamDecoder::Zstd { tx, mut out_rx } = StreamDecoder::new(Some("zstd"), out_tx.clone())
    else {
        return false;
    };
    let forward = tokio::spawn(async move {
        while let Some(frame) = out_rx.recv().await {
            if out_tx.send(frame).await.is_err() {
                break;
            }
        }
    });

    let (raw_tx, mut raw_rx) = mpsc::channel::<Result<Frame<Bytes>, Infallible>>(16);
    let bridge = tokio::spawn(async move {
        while let Some(Ok(frame)) = raw_rx.recv().await {
            if let Ok(bytes) = frame.into_data()
                && tx.send(bytes.to_vec()).is_err()
            {
                break;
            }
        }
        let _ = tx.send(Vec::new());
    });
    let clean = pump_deflate_header_check(reader, chunked, content_length, None, raw_tx, total_deadline).await;
    let _ = bridge.await;
    let _ = forward.await;
    clean
}

pub async fn relay(
    control: &CoreState,
    pool: &Arc<TesieRelayPool>,
    request: Request<Incoming>,
) -> Response<Body> {
    let (parts, body) = request.into_parts();
    let Some(target_raw) = tesie_header(&parts.headers, "x-tesie-target-url")
        .filter(|s| !s.trim().is_empty())
    else {
        return json_status(
            StatusCode::BAD_REQUEST,
            &json!({ "error": "missing X-Tesie-Target-URL" }),
        );
    };

    let allow_loopback =
        tesie_header(&parts.headers, "x-tesie-allow-loopback")
            .as_deref()
            == Some("1");
    let skip_verify = allow_loopback
        && tesie_header(
            &parts.headers,
            "x-tesie-insecure-skip-verify",
        )
        .as_deref()
            == Some("1");

    let target = match validate_target_url(&target_raw, allow_loopback) {
        Ok(u) => u,
        Err(msg) => {
            return json_status(StatusCode::BAD_REQUEST, &json!({ "error": msg }));
        }
    };

    let proxy_name = tesie_header(&parts.headers, "x-tesie-proxy")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "DIRECT".to_string());

    if !control.knows_proxy(&proxy_name) {
        return json_status(
            StatusCode::NOT_FOUND,
            &json!({ "error": format!("proxy {proxy_name:?} not found in TesieCore") }),
        );
    }

    let method = tesie_header(&parts.headers, "x-tesie-method")
        .map(|s| s.trim().to_ascii_uppercase())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "POST".to_string());

    let fingerprint = tesie_header(&parts.headers, "x-tesie-fingerprint")
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "opencode".to_string());

    let timeout = tesie_header(&parts.headers, "x-tesie-timeout-ms")
        .and_then(|s| s.trim().parse::<u64>().ok())
        .filter(|&ms| ms > 0 && ms <= 600_000)
        .map_or(Duration::from_secs(120), Duration::from_millis);

    let fresh_conn = tesie_header(
        &parts.headers,
        "x-tesie-fresh-connection",
    )
    .as_deref()
        == Some("1");

    let req_body = if method == "GET" || method == "HEAD" {
        Bytes::new()
    } else {
        match Limited::new(body, MAX_RELAY_REQUEST_BODY_BYTES).collect().await {
            Ok(collected) => collected.to_bytes(),
            Err(err) => {
                return json_status(
                    StatusCode::BAD_REQUEST,
                    &json!({ "error": format!("read relay request body: {err}") }),
                );
            }
        }
    };

    let mut out_headers = Vec::new();
    for (k, v) in &parts.headers {
        let lower = k.as_str().to_ascii_lowercase();
        if should_strip_request_header(&lower) {
            continue;
        }
        if let Ok(val) = v.to_str() {
            out_headers.push((k.as_str().to_string(), val.to_string()));
        }
    }
    if let Some(up_auth) = tesie_header(
        &parts.headers,
        "x-tesie-upstream-authorization",
    )
    .filter(|s| !s.is_empty())
    {
        out_headers.push(("Authorization".to_string(), up_auth));
    }

    let total_deadline = Instant::now() + timeout;
    let header_timeout = DEFAULT_RESPONSE_HEADER_TIMEOUT.min(timeout);

    let (mut reader, resp_head, transport_decompress, pool_key) = match send_and_read_head(
        control,
        pool,
        &proxy_name,
        &method,
        &target,
        &out_headers,
        &req_body,
        &fingerprint,
        skip_verify,
        fresh_conn,
        header_timeout,
    )
    .await
    {
        Ok(res) => res,
        Err(err) => {
            let phase = classify_dial_failure_phase(&err);
            return json_status(
                StatusCode::BAD_GATEWAY,
                &json!({
                    "error": "upstream_dial_failed",
                    "phase": phase,
                    "proxy": proxy_name,
                    "detail": format!("{method} {:?}: {err}", target.as_str()),
                }),
            );
        }
    };

    let will_decompress = transport_decompress
        && resp_head
            .content_encoding
            .as_deref()
            .is_some_and(is_supported_encoding);

    let mut resp_headers = HeaderMap::new();
    for (k, v) in &resp_head.headers {
        let lower = k.to_ascii_lowercase();
        if is_hop_by_hop(&lower) {
            continue;
        }
        if will_decompress && (lower == "content-encoding" || lower == "content-length") {
            continue;
        }
        if let (Ok(name), Ok(val)) = (HeaderName::from_bytes(k.as_bytes()), HeaderValue::from_str(v))
        {
            resp_headers.append(name, val);
        }
    }
    if let Ok(val) = HeaderValue::from_str(&proxy_name) {
        resp_headers.insert(HeaderName::from_static("x-tesie-proxy-used"), val);
    }

    let (tx, rx) = mpsc::channel::<Result<Frame<Bytes>, Infallible>>(16);
    let pool_clone = Arc::clone(pool);
    let enc_owned = if will_decompress {
        resp_head.content_encoding.clone()
    } else {
        None
    };
    let can_reuse = !fresh_conn && !resp_head.close && (resp_head.chunked || resp_head.content_length.is_some());

    tokio::spawn(async move {
        let clean = if enc_owned.as_deref() == Some("zstd") {
            pump_zstd(
                &mut reader,
                resp_head.chunked,
                resp_head.content_length,
                tx,
                total_deadline,
            )
            .await
        } else {
            pump_deflate_header_check(
                &mut reader,
                resp_head.chunked,
                resp_head.content_length,
                enc_owned.as_deref(),
                tx,
                total_deadline,
            )
            .await
        };
        if clean && can_reuse {
            pool_clone.put_idle(pool_key, reader);
        }
    });

    let status = StatusCode::from_u16(resp_head.status).unwrap_or(StatusCode::BAD_GATEWAY);
    let mut response = Response::new(boxed_channel_body(rx));
    *response.status_mut() = status;
    *response.headers_mut() = resp_headers;
    response
}

pub async fn egress_probe(
    control: &CoreState,
    pool: &Arc<TesieRelayPool>,
    request: &Request<Incoming>,
    proxy_name: &str,
) -> Response<Body> {
    let proxy_name = proxy_name.trim();
    if !control.knows_proxy(proxy_name) {
        return json_status(
            StatusCode::NOT_FOUND,
            &json!({ "error": format!("proxy {proxy_name:?} not found") }),
        );
    }

    let probe_raw = query(request.uri(), "url")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_TRACE_URL.to_string());
    let allow_loopback = query(request.uri(), "allow_loopback").as_deref() == Some("1");
    let skip_verify = allow_loopback
        && query(request.uri(), "insecure_skip_verify").as_deref() == Some("1");

    let target = match validate_target_url(&probe_raw, allow_loopback) {
        Ok(u) => u,
        Err(msg) => return json_status(StatusCode::BAD_REQUEST, &json!({ "error": msg })),
    };

    let timeout = query(request.uri(), "timeout")
        .and_then(|s| s.trim().parse::<u64>().ok())
        .filter(|&ms| ms > 0 && ms <= 60_000)
        .map_or(Duration::from_secs(12), Duration::from_millis);

    let start = Instant::now();
    let probe_headers = vec![
        ("User-Agent".to_string(), "opencode/latest/2.1.1/cli".to_string()),
        ("Accept".to_string(), "*/*".to_string()),
    ];
    let empty_body = Bytes::new();
    let (mut reader, resp_head, transport_decompress, pool_key) = match send_and_read_head(
        control,
        pool,
        proxy_name,
        "GET",
        &target,
        &probe_headers,
        &empty_body,
        "opencode",
        skip_verify,
        false,
        timeout,
    )
    .await
    {
        Ok(res) => res,
        Err(err) => {
            return json_status(
                StatusCode::BAD_GATEWAY,
                &json!({
                    "error": "probe_failed",
                    "phase": classify_dial_failure_phase(&err),
                    "proxy": proxy_name,
                    "detail": err,
                }),
            );
        }
    };

    let will_decompress = transport_decompress
        && resp_head
            .content_encoding
            .as_deref()
            .is_some_and(is_supported_encoding);
    let enc_owned = if will_decompress {
        resp_head.content_encoding.clone()
    } else {
        None
    };

    let (tx, mut rx) = mpsc::channel::<Result<Frame<Bytes>, Infallible>>(16);
    let total_deadline = start + timeout;
    let pool_clone = Arc::clone(pool);
    let can_reuse = !resp_head.close && (resp_head.chunked || resp_head.content_length.is_some());
    let pump = tokio::spawn(async move {
        let clean = if enc_owned.as_deref() == Some("zstd") {
            pump_zstd(
                &mut reader,
                resp_head.chunked,
                resp_head.content_length,
                tx,
                total_deadline,
            )
            .await
        } else {
            pump_deflate_header_check(
                &mut reader,
                resp_head.chunked,
                resp_head.content_length,
                enc_owned.as_deref(),
                tx,
                total_deadline,
            )
            .await
        };
        if clean && can_reuse {
            pool_clone.put_idle(pool_key, reader);
        }
    });

    let mut body = Vec::new();
    while body.len() < 8192 {
        let Some(Ok(frame)) = rx.recv().await else {
            break;
        };
        if let Ok(chunk) = frame.into_data() {
            let room = 8192 - body.len();
            let take = chunk.len().min(room);
            body.extend_from_slice(chunk.get(..take).unwrap_or_default());
        }
    }
    pump.abort();
    let delay_ms = i64::try_from(start.elapsed().as_millis()).unwrap_or(i64::MAX);

    if let Some(warp) = parse_warp_field(&body)
        && !warp.eq_ignore_ascii_case("on")
    {
        return json_status(
            StatusCode::BAD_GATEWAY,
            &json!({
                "error": "probe_warp_off",
                "phase": "warp_off",
                "proxy": proxy_name,
                "status": resp_head.status,
                "detail": format!("egress probe reports warp={warp} (egress is not behind WARP)"),
            }),
        );
    }

    match parse_egress_ip(&body) {
        Ok(ip) => json(&json!({
            "proxy": proxy_name,
            "egress_ip": ip,
            "delay_ms": delay_ms,
        })),
        Err(err) => json_status(
            StatusCode::BAD_GATEWAY,
            &json!({
                "error": "probe_parse_failed",
                "proxy": proxy_name,
                "status": resp_head.status,
                "detail": err,
            }),
        ),
    }
}

pub fn parse_warp_field(body: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(body);
    for line in text.trim().lines() {
        let line = line.trim();
        if let Some(val) = line.strip_prefix("warp=") {
            return Some(val.trim().to_string());
        }
    }
    None
}

pub fn parse_egress_ip(body: &[u8]) -> Result<String, String> {
    let text = String::from_utf8_lossy(body);
    let text = text.trim();
    if text.is_empty() {
        return Err("empty probe response".to_string());
    }

    for line in text.lines() {
        let line = line.trim();
        if let Some(candidate) = line.strip_prefix("ip=")
            && let Ok(addr) = candidate.trim().parse::<IpAddr>()
        {
            return Ok(addr.to_string());
        }
    }

    if text.starts_with('{')
        && let Ok(serde_json::Value::Object(obj)) = serde_json::from_slice::<serde_json::Value>(body)
    {
        for key in ["ip", "origin", "address", "query"] {
            if let Some(raw) = obj.get(key).and_then(serde_json::Value::as_str)
                && let Some(first) = raw.split(',').next()
                && let Ok(addr) = first.trim().parse::<IpAddr>()
            {
                return Ok(addr.to_string());
            }
        }
    }

    if let Some(first) = text.split_whitespace().next()
        && let Ok(addr) = first.trim().parse::<IpAddr>()
    {
        return Ok(addr.to_string());
    }

    if let Some(m) = IPV4_FALLBACK_RE.find(text)
        && let Ok(addr) = m.as_str().parse::<IpAddr>()
    {
        return Ok(addr.to_string());
    }

    Err("unable to extract valid IP from probe payload".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bun_request_head_emits_expected_wire_order() {
        let u = Url::parse("https://opencode.ai/inference/openai/v1/chat/completions").unwrap();
        let headers = vec![
            ("x-opencode-session".into(), "ses_123".into()),
            ("authorization".into(), "Bearer public".into()),
            ("content-type".into(), "application/json".into()),
            ("x-opencode-project".into(), "abc".into()),
            ("user-agent".into(), "opencode/latest/2.1.1/cli".into()),
        ];
        let (bytes, decompress) = bun_request_head("POST", &u, &headers, Some(42), false).unwrap();
        let head = String::from_utf8(bytes).unwrap();
        assert!(decompress);
        assert_eq!(
            head,
            concat!(
                "POST /inference/openai/v1/chat/completions HTTP/1.1\r\n",
                "Authorization: Bearer public\r\n",
                "Content-Type: application/json\r\n",
                "User-Agent: opencode/latest/2.1.1/cli\r\n",
                "x-opencode-project: abc\r\n",
                "x-opencode-session: ses_123\r\n",
                "Connection: keep-alive\r\n",
                "Accept: */*\r\n",
                "Host: opencode.ai\r\n",
                "Accept-Encoding: gzip, deflate, br, zstd\r\n",
                "Content-Length: 42\r\n",
                "\r\n"
            )
        );
    }

    #[test]
    fn parses_warp_and_egress_ip_formats() {
        let cf = b"fl=test\nip=203.0.113.7\nwarp=on\n";
        assert_eq!(parse_warp_field(cf).as_deref(), Some("on"));
        assert_eq!(parse_egress_ip(cf).unwrap(), "203.0.113.7");

        let json_ip = br#"{"origin":"198.51.100.4, 10.0.0.1"}"#;
        assert_eq!(parse_egress_ip(json_ip).unwrap(), "198.51.100.4");

        assert_eq!(parse_egress_ip(b"2001:db8::1\n").unwrap(), "2001:db8::1");
        assert_eq!(parse_egress_ip(b"Your IP is 192.0.2.55 ok").unwrap(), "192.0.2.55");
    }

    #[test]
    fn validates_loopback_and_classifies_failures() {
        assert!(validate_target_url("http://127.0.0.1:8080/x", false).is_err());
        assert!(validate_target_url("http://localhost:8080/x", false).is_err());
        assert!(validate_target_url("http://127.0.0.1:8080/x", true).is_ok());
        assert_eq!(classify_dial_failure_phase("SOCKS5 auth failed"), "proxy_connect_failed");
        assert_eq!(classify_dial_failure_phase("tls: bad cert"), "tls_verify_failed");
        assert_eq!(classify_dial_failure_phase("timeout awaiting headers"), "timeout");
        assert_eq!(classify_dial_failure_phase("unexpected EOF"), "eof");
        assert_eq!(classify_dial_failure_phase("connection reset by peer"), "connection_reset");
    }
}
