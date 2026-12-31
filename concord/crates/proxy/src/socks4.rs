use std::io;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;

use async_trait::async_trait;
use concord_common::{
    Address, BoxStream, CoreError, DialCx, IpVersion, Outbound, OutboundInfo, PacketSession,
};
use concord_config::proxy::{ProxyDef, Socks4Opts};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::ctx::{BuildCtx, BuildError};
use crate::link::simple_link;
use crate::node::Link;
use crate::tlsmap::check_identity;

const VERSION: u8 = 4;
const CMD_CONNECT: u8 = 1;
const REPLY_GRANTED: u8 = 0x5A;

fn fail(message: impl Into<String>) -> io::Error {
    io::Error::other(message.into())
}

fn encode_request(
    ip: Ipv4Addr,
    port: u16,
    user: &str,
    domain: Option<&str>,
) -> io::Result<Vec<u8>> {
    let mut buf = Vec::with_capacity(
        9 + user.len() + domain.map_or(0, |host| host.len() + 1),
    );
    buf.push(VERSION);
    buf.push(CMD_CONNECT);
    buf.extend_from_slice(&port.to_be_bytes());
    buf.extend_from_slice(&ip.octets());
    buf.extend_from_slice(user.as_bytes());
    buf.push(0);
    if let Some(host) = domain {
        buf.extend_from_slice(host.as_bytes());
        buf.push(0);
    }
    Ok(buf)
}

pub(crate) async fn client_handshake_v4<S: AsyncRead + AsyncWrite + Unpin>(
    io: &mut S,
    ip: Ipv4Addr,
    port: u16,
    user: &str,
    domain: Option<&str>,
) -> io::Result<()> {
    let req = encode_request(ip, port, user, domain)?;
    io.write_all(&req).await?;
    io.flush().await?;
    let mut reply = [0u8; 8];
    io.read_exact(&mut reply).await?;
    if reply[0] != 0 {
        return Err(fail(format!("SOCKS4 invalid reply version {}", reply[0])));
    }
    if reply[1] != REPLY_GRANTED {
        return Err(CoreError::TargetRefused(format!(
            "SOCKS4 request rejected, reply code 0x{:02x}",
            reply[1]
        ))
        .into());
    }
    Ok(())
}

async fn resolve_ipv4(cx: &DialCx<'_>, host: &str) -> io::Result<Ipv4Addr> {
    if let Ok(ip) = host.parse::<IpAddr>() {
        return match ip.to_canonical() {
            IpAddr::V4(v4) => Ok(v4),
            IpAddr::V6(_) => Err(fail(format!("socks4 does not support IPv6 target {host}"))),
        };
    }
    let found = cx
        .env
        .resolver
        .lookup(host, IpVersion::Ipv4, cx.initiator)
        .await?;
    if let Some(ip) = found.v4.iter().chain(found.v6.iter()).find_map(|addr| {
        match addr.to_canonical() {
            IpAddr::V4(v4) => Some(v4),
            IpAddr::V6(_) => None,
        }
    }) {
        return Ok(ip);
    }
    Err(fail(format!("no IPv4 address found for {host}")))
}

struct Socks4 {
    info: OutboundInfo,
    link: Link,
    user: String,
    remote_dns: bool,
}

#[async_trait]
impl Outbound for Socks4 {
    fn info(&self) -> &OutboundInfo {
        &self.info
    }

    fn underlay(&self) -> concord_common::Underlay<'_> {
        self.link.egress.underlay()
    }

    async fn connect(&self, cx: &DialCx<'_>, dst: &Address) -> io::Result<BoxStream> {
        let mut stream = self.link.open(cx).await?;
        let port = dst.port();
        match dst {
            Address::Socket(addr) => {
                let v4 = match addr.ip().to_canonical() {
                    IpAddr::V4(v4) => v4,
                    IpAddr::V6(_) => {
                        return Err(fail(format!("socks4 does not support IPv6 target {addr}")));
                    }
                };
                client_handshake_v4(&mut stream, v4, port, &self.user, None).await?;
                Ok(stream)
            }
            Address::Domain(host, _) if !self.remote_dns => {
                let v4 = resolve_ipv4(cx, host).await?;
                client_handshake_v4(&mut stream, v4, port, &self.user, None).await?;
                Ok(stream)
            }
            Address::Domain(host, _) => {
                let err = match client_handshake_v4(
                    &mut stream,
                    Ipv4Addr::new(0, 0, 0, 1),
                    port,
                    &self.user,
                    Some(host.as_str()),
                )
                .await
                {
                    Ok(()) => return Ok(stream),
                    Err(err) => err,
                };
                // If a strict SOCKS4 server rejects SOCKS4a remote-dns, retry once with resolved IPv4.
                if matches!(CoreError::of(&err), Some(CoreError::TargetRefused(_))) {
                    drop(stream);
                    let mut retry_stream = self.link.open(cx).await?;
                    let v4 = resolve_ipv4(cx, host).await?;
                    client_handshake_v4(&mut retry_stream, v4, port, &self.user, None).await?;
                    return Ok(retry_stream);
                }
                Err(err)
            }
        }
    }

    async fn associate(
        &self,
        _cx: &DialCx<'_>,
        _hint: &Address,
    ) -> io::Result<Arc<dyn PacketSession>> {
        Err(CoreError::UdpUnsupported(self.info.name.to_string()).into())
    }
}

pub(crate) fn build(
    def: &ProxyDef,
    opts: &Socks4Opts,
    ctx: &BuildCtx,
) -> Result<Arc<dyn Outbound>, BuildError> {
    let mut tls = opts.tls.clone();
    if tls.server_name.is_empty() {
        tls.server_name.clone_from(&opts.server);
    }
    if tls.enabled {
        check_identity(&tls, ctx)?;
    }
    let link = simple_link(def, &opts.server, opts.port, &tls, ctx)?;
    Ok(Arc::new(Socks4 {
        info: link.egress.info(def, &opts.server, opts.port),
        link,
        user: opts.username.clone(),
        remote_dns: opts.remote_dns,
    }))
}

#[cfg(test)]
mod tests {
    use tokio::io::duplex;

    use super::*;

    #[tokio::test]
    async fn socks4_ipv4_connect_encodes_userid_and_accepts_grant() {
        let (mut near, mut far) = duplex(1024);
        let server = tokio::spawn(async move {
            let mut buf = [0u8; 64];
            let n = far.read(&mut buf).await.ok()?;
            far.write_all(&[0x00, 0x5A, 0x00, 0x50, 1, 2, 3, 4])
                .await
                .ok()?;
            Some(buf.get(..n)?.to_vec())
        });
        let res = client_handshake_v4(
            &mut near,
            Ipv4Addr::new(93, 184, 216, 34),
            443,
            "alice",
            None,
        )
        .await;
        assert!(res.is_ok(), "{res:?}");
        let got = server.await.ok().flatten().unwrap_or_default();
        assert_eq!(
            got,
            vec![4, 1, 0x01, 0xbb, 93, 184, 216, 34, b'a', b'l', b'i', b'c', b'e', 0]
        );
    }

    #[tokio::test]
    async fn socks4a_connect_sends_sentinel_ip_and_domain() {
        let (mut near, mut far) = duplex(1024);
        let server = tokio::spawn(async move {
            let mut buf = [0u8; 64];
            let n = far.read(&mut buf).await.ok()?;
            far.write_all(&[0x00, 0x5A, 0x00, 0x00, 0, 0, 0, 0])
                .await
                .ok()?;
            Some(buf.get(..n)?.to_vec())
        });
        let res = client_handshake_v4(
            &mut near,
            Ipv4Addr::new(0, 0, 0, 1),
            80,
            "",
            Some("example.com"),
        )
        .await;
        assert!(res.is_ok(), "{res:?}");
        let got = server.await.ok().flatten().unwrap_or_default();
        let mut expected = vec![4, 1, 0x00, 0x50, 0, 0, 0, 1, 0];
        expected.extend_from_slice(b"example.com");
        expected.push(0);
        assert_eq!(got, expected);
    }

    #[tokio::test]
    async fn socks4_rejection_maps_to_target_refused() {
        let (mut near, mut far) = duplex(1024);
        tokio::spawn(async move {
            let mut buf = [0u8; 64];
            let _ = far.read(&mut buf).await;
            let _ = far.write_all(&[0x00, 0x5B, 0x00, 0x00, 0, 0, 0, 0]).await;
        });
        let err = client_handshake_v4(&mut near, Ipv4Addr::new(1, 2, 3, 4), 443, "", None)
            .await
            .err();
        assert!(err.is_some());
        let err = err.unwrap_or_else(|| io::Error::other("missing"));
        assert!(matches!(
            CoreError::of(&err),
            Some(CoreError::TargetRefused(_))
        ));
    }

    #[tokio::test]
    #[allow(clippy::disallowed_methods, reason = "loopback SOCKS4a mock server")]
    async fn socks4a_rejection_falls_back_to_resolved_ipv4() {
        use concord_common::{HostResolver, Initiator, LookupIps};
        use tokio::net::TcpListener;

        struct FixedResolver;
        #[async_trait]
        impl HostResolver for FixedResolver {
            async fn lookup(
                &self,
                _host: &str,
                _version: IpVersion,
                _initiator: Initiator,
            ) -> io::Result<LookupIps> {
                Ok(LookupIps {
                    v4: vec![IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34))],
                    v6: Vec::new(),
                })
            }
        }

        let Ok(listener) = TcpListener::bind("127.0.0.1:0").await else {
            panic!("bind failed");
        };
        let Ok(addr) = listener.local_addr() else {
            panic!("local_addr failed");
        };
        let server = tokio::spawn(async move {
            // First attempt: SOCKS4a with 0.0.0.1 -> reject with 0x5B
            let (mut s1, _) = listener.accept().await.ok()?;
            let mut b1 = [0u8; 128];
            let n1 = s1.read(&mut b1).await.ok()?;
            let _ = s1.write_all(&[0x00, 0x5B, 0, 0, 0, 0, 0, 0]).await;
            // Second attempt: resolved IPv4 -> grant with 0x5A
            let (mut s2, _) = listener.accept().await.ok()?;
            let mut b2 = [0u8; 128];
            let n2 = s2.read(&mut b2).await.ok()?;
            let _ = s2.write_all(&[0x00, 0x5A, 0, 0, 0, 0, 0, 0]).await;
            Some((b1.get(..n1)?.to_vec(), b2.get(..n2)?.to_vec()))
        });

        let outbound = crate::testing::outbound(&serde_json::json!({
            "name": "s4a", "type": "socks4a", "server": "127.0.0.1", "port": addr.port(),
        }));
        let mut env = crate::testing::test_env();
        env.resolver = Arc::new(FixedResolver);
        let cx = DialCx::new(&env, Initiator::Direct, None);
        let res = outbound.connect(&cx, &Address::new("example.com", 443)).await;
        assert!(res.is_ok(), "fallback failed: {:?}", res.err());
        let Some((first, second)) = server.await.ok().flatten() else {
            panic!("mock server did not see both handshakes");
        };
        assert_eq!(first.get(4..8), Some(&[0, 0, 0, 1][..]));
        assert_eq!(second.get(4..8), Some(&[93, 184, 216, 34][..]));
    }
}
