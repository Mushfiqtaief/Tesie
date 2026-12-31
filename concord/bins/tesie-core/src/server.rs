use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use http::header::{AUTHORIZATION, CONTENT_TYPE, HeaderValue};
use http::{Method, Request, Response, StatusCode, Uri};
use http_body_util::combinators::BoxBody;
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use percent_encoding::percent_decode_str;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tracing::warn;

use crate::relay::{self, TesieRelayPool};
use crate::runtime::CoreState;

pub type Body = BoxBody<Bytes, Infallible>;

const MAX_CONFIG_BODY_BYTES: usize = 32 * 1024 * 1024;

pub fn json_body(status: StatusCode, value: &Value) -> Response<Body> {
    let bytes = serde_json::to_vec(value).unwrap_or_else(|_| b"{}".to_vec());
    let mut resp = Response::new(Full::new(Bytes::from(bytes)).boxed());
    *resp.status_mut() = status;
    resp.headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    resp
}

pub fn json_ok(value: &Value) -> Response<Body> {
    json_body(StatusCode::OK, value)
}

pub fn query_param(uri: &Uri, key: &str) -> Option<String> {
    let query = uri.query()?;
    for pair in query.split('&') {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        if k == key {
            return Some(percent_decode_str(v).decode_utf8_lossy().into_owned());
        }
    }
    None
}

fn authorized(secret: &str, req: &Request<Incoming>) -> bool {
    if secret.is_empty() {
        return true;
    }
    if let Some(auth) = req.headers().get(AUTHORIZATION).and_then(|v| v.to_str().ok())
        && let Some(token) = auth.strip_prefix("Bearer ")
        && constant_time_eq(token.as_bytes(), secret.as_bytes())
    {
        return true;
    }
    if let Some(token) = query_param(req.uri(), "token")
        && constant_time_eq(token.as_bytes(), secret.as_bytes())
    {
        return true;
    }
    false
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn decode_segment(raw: &str) -> String {
    percent_decode_str(raw).decode_utf8_lossy().into_owned()
}

#[derive(Deserialize)]
struct ConfigReloadPayload {
    payload: Option<String>,
    path: Option<String>,
}

async fn handle_request(
    state: Arc<CoreState>,
    pool: Arc<TesieRelayPool>,
    req: Request<Incoming>,
) -> Response<Body> {
    if !authorized(state.secret(), &req) {
        return json_body(StatusCode::UNAUTHORIZED, &json!({ "message": "Unauthorized" }));
    }

    let method = req.method().clone();
    let path = req.uri().path().to_string();
    let segments: Vec<&str> = path.trim_matches('/').split('/').filter(|s| !s.is_empty()).collect();

    match (method, segments.as_slice()) {
        (Method::GET, ["version"]) => json_ok(&json!({
            "version": env!("CARGO_PKG_VERSION"),
            "core": "tesie-core",
        })),

        (Method::GET, ["tesie", "health"]) => relay::health(&state),

        (Method::GET, ["tesie", "egress", name]) => {
            let decoded = decode_segment(name);
            relay::egress_probe(&state, &pool, &req, &decoded).await
        }

        (Method::POST, ["tesie", "relay"]) => relay::relay(&state, &pool, req).await,

        (Method::GET, ["proxies"]) => json_ok(&state.snapshot_proxies_json()),

        (Method::GET, ["proxies", name, "delay"]) => {
            let decoded = decode_segment(name);
            let url = query_param(req.uri(), "url");
            let timeout = query_param(req.uri(), "timeout")
                .and_then(|s| s.trim().parse::<u64>().ok())
                .filter(|&ms| ms > 0 && ms <= 60_000)
                .map_or(Duration::from_millis(5000), Duration::from_millis);
            match state.test_proxy_delay(&decoded, url.as_deref(), timeout).await {
                Err(()) => json_body(
                    StatusCode::NOT_FOUND,
                    &json!({ "message": format!("proxy {decoded:?} not found") }),
                ),
                Ok(Ok(delay)) => json_ok(&json!({ "delay": delay })),
                Ok(Err(err)) => json_body(
                    StatusCode::GATEWAY_TIMEOUT,
                    &json!({ "message": err }),
                ),
            }
        }

        (Method::GET, ["group", name, "delay"]) => {
            let decoded = decode_segment(name);
            let url = query_param(req.uri(), "url");
            let timeout = query_param(req.uri(), "timeout")
                .and_then(|s| s.trim().parse::<u64>().ok())
                .filter(|&ms| ms > 0 && ms <= 60_000)
                .map_or(Duration::from_millis(5000), Duration::from_millis);
            match state.test_group_delay(&decoded, url.as_deref(), timeout).await {
                Err(()) => json_body(
                    StatusCode::NOT_FOUND,
                    &json!({ "message": format!("group {decoded:?} not found") }),
                ),
                Ok(results) if results.is_empty() => json_body(
                    StatusCode::GATEWAY_TIMEOUT,
                    &json!({ "message": "all proxies in group timed out" }),
                ),
                Ok(results) => json_ok(&json!(results)),
            }
        }

        (Method::PUT, ["configs"]) => {
            let body_bytes = match Limited::new(req.into_body(), MAX_CONFIG_BODY_BYTES).collect().await {
                Ok(c) => c.to_bytes(),
                Err(err) => {
                    return json_body(
                        StatusCode::BAD_REQUEST,
                        &json!({ "message": format!("read body: {err}") }),
                    );
                }
            };
            let parsed: ConfigReloadPayload = match serde_json::from_slice(&body_bytes) {
                Ok(p) => p,
                Err(err) => {
                    return json_body(
                        StatusCode::BAD_REQUEST,
                        &json!({ "message": format!("invalid JSON: {err}") }),
                    );
                }
            };
            let yaml = if let Some(payload) = parsed.payload {
                payload
            } else if let Some(path) = parsed.path {
                match tokio::fs::read_to_string(&path).await {
                    Ok(s) => s,
                    Err(err) => {
                        return json_body(
                            StatusCode::BAD_REQUEST,
                            &json!({ "message": format!("read config path {path:?}: {err}") }),
                        );
                    }
                }
            } else {
                return json_body(
                    StatusCode::BAD_REQUEST,
                    &json!({ "message": "missing payload or path" }),
                );
            };

            match state.reload_yaml(&yaml) {
                Ok(()) => {
                    let mut resp = Response::new(Full::new(Bytes::new()).boxed());
                    *resp.status_mut() = StatusCode::NO_CONTENT;
                    resp
                }
                Err(err) => json_body(StatusCode::BAD_REQUEST, &json!({ "message": err })),
            }
        }

        _ => json_body(StatusCode::NOT_FOUND, &json!({ "message": "not found" })),
    }
}

pub async fn serve(listener: TcpListener, state: Arc<CoreState>, pool: Arc<TesieRelayPool>) {
    loop {
        tokio::select! {
            accepted = listener.accept() => {
                let (stream, _peer) = match accepted {
                    Ok(pair) => pair,
                    Err(err) => {
                        warn!(error = %err, "accept error");
                        continue;
                    }
                };
                let _ = stream.set_nodelay(true);
                let io = TokioIo::new(stream);
                let state = Arc::clone(&state);
                let pool = Arc::clone(&pool);
                tokio::spawn(async move {
                    let svc = service_fn(move |req| {
                        let state = Arc::clone(&state);
                        let pool = Arc::clone(&pool);
                        async move { Ok::<_, Infallible>(handle_request(state, pool, req).await) }
                    });
                    if let Err(err) = http1::Builder::new()
                        .serve_connection(io, svc)
                        .await
                    {
                        let msg = err.to_string();
                        if !msg.contains("connection closed") && !msg.contains("reset") {
                            warn!(error = %msg, "http serve error");
                        }
                    }
                });
            }
            _ = shutdown_signal() => {
                break;
            }
        }
    }
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut sigterm = signal(SignalKind::terminate()).ok();
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = async {
                if let Some(s) = sigterm.as_mut() {
                    let _ = s.recv().await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn spawn_test_server(secret: &str) -> (String, Arc<CoreState>) {
        let yaml = format!(
            "external-controller: 127.0.0.1:0\nsecret: \"{secret}\"\nproxies: []\nproxy-groups:\n  - name: TESIE_POOL\n    type: select\n    proxies: [DIRECT]\n"
        );
        let state = Arc::new(CoreState::from_yaml(&yaml, None, secret.to_string()).unwrap());
        let pool = Arc::new(TesieRelayPool::new());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let s = Arc::clone(&state);
        tokio::spawn(async move {
            serve(listener, s, pool).await;
        });
        (addr, state)
    }

    async fn raw_http(addr: &str, req: &str) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        stream.write_all(req.as_bytes()).await.unwrap();
        stream.flush().await.unwrap();
        let mut buf = Vec::new();
        stream.read_to_end(&mut buf).await.unwrap();
        String::from_utf8_lossy(&buf).into_owned()
    }

    #[tokio::test]
    async fn health_proxies_and_auth_work() {
        let (addr, _state) = spawn_test_server("topsecret").await;

        let unauth = raw_http(
            &addr,
            "GET /tesie/health HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n",
        )
        .await;
        assert!(unauth.starts_with("HTTP/1.1 401"), "{unauth}");

        let ok = raw_http(
            &addr,
            "GET /tesie/health HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer topsecret\r\nConnection: close\r\n\r\n",
        )
        .await;
        assert!(ok.starts_with("HTTP/1.1 200"), "{ok}");
        assert!(ok.contains("5b57614c22b0"), "{ok}");

        let proxies = raw_http(
            &addr,
            "GET /proxies HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer topsecret\r\nConnection: close\r\n\r\n",
        )
        .await;
        assert!(proxies.starts_with("HTTP/1.1 200"), "{proxies}");
        assert!(proxies.contains("\"DIRECT\""), "{proxies}");
    }

    #[tokio::test]
    async fn relay_egress_delay_and_hot_reload_work() {
        // Spin up a local echo/trace target server.
        let target_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let target_port = target_listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = target_listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    use tokio::io::{AsyncReadExt, AsyncWriteExt};
                    let mut buf = vec![0u8; 4096];
                    let _ = sock.read(&mut buf).await;
                    let body = "fl=local\nip=203.0.113.42\nwarp=on\n";
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                });
            }
        });

        let (addr, state) = spawn_test_server("").await;

        let egress = raw_http(
            &addr,
            &format!(
                "GET /tesie/egress/DIRECT?allow_loopback=1&url=http%3A%2F%2F127.0.0.1%3A{target_port}%2Fcdn-cgi%2Ftrace HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n"
            ),
        )
        .await;
        assert!(egress.starts_with("HTTP/1.1 200"), "{egress}");
        assert!(egress.contains("203.0.113.42"), "{egress}");

        let relay = raw_http(
            &addr,
            &format!(
                "POST /tesie/relay HTTP/1.1\r\nHost: 127.0.0.1\r\nX-Tesie-Target-URL: http://127.0.0.1:{target_port}/echo\r\nX-Tesie-Proxy: DIRECT\r\nX-Tesie-Method: GET\r\nX-Tesie-Allow-Loopback: 1\r\nConnection: close\r\n\r\n"
            ),
        )
        .await;
        assert!(relay.starts_with("HTTP/1.1 200"), "{relay}");
        assert!(relay.to_ascii_lowercase().contains("x-tesie-proxy-used: direct"), "{relay}");

        let delay = raw_http(
            &addr,
            &format!(
                "GET /proxies/DIRECT/delay?url=http%3A%2F%2F127.0.0.1%3A{target_port}%2F&timeout=3000 HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n"
            ),
        )
        .await;
        assert!(delay.starts_with("HTTP/1.1 200"), "{delay}");
        assert!(delay.contains("\"delay\":"), "{delay}");

        let new_yaml = "proxies:\n  - name: \"NODE - 1\"\n    type: http\n    server: 127.0.0.1\n    port: 18080\nproxy-groups:\n  - name: TESIE_POOL\n    type: select\n    proxies: [DIRECT, \"NODE - 1\"]\n";
        let payload = serde_json::json!({ "payload": new_yaml }).to_string();
        let reload = raw_http(
            &addr,
            &format!(
                "PUT /configs?force=true HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                payload.len()
            ),
        )
        .await;
        assert!(reload.starts_with("HTTP/1.1 204"), "{reload}");
        assert!(state.knows_proxy("NODE - 1"));
    }
}
