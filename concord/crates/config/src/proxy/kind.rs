use concord_common::{OutboundKind, Unavailable};

use super::types::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProxyKind {
    Direct(DirectOpts),
    Reject(RejectOpts),
    Ss(SsOpts),
    Vmess(Box<VmessOpts>),
    Vless(Box<VlessOpts>),
    Trojan(Box<TrojanOpts>),
    Hysteria2(Box<Hysteria2Opts>),
    Tuic(Box<TuicOpts>),
    AnyTls(Box<AnyTlsOpts>),
    Socks4(Socks4Opts),
    Socks5(Socks5Opts),
    Http(HttpProxyOpts),
    WireGuard(Box<WireGuardOpts>),
    Unavailable(Unavailable),
}

impl ProxyKind {
    /// Of the node the core builds from it.
    pub fn outbound_kind(&self) -> OutboundKind {
        match self {
            ProxyKind::Direct(_) => OutboundKind::Direct,
            ProxyKind::Reject(_) => OutboundKind::Reject,
            ProxyKind::Ss(_) => OutboundKind::Shadowsocks,
            ProxyKind::Vmess(_) => OutboundKind::Vmess,
            ProxyKind::Vless(_) => OutboundKind::Vless,
            ProxyKind::Trojan(_) => OutboundKind::Trojan,
            ProxyKind::Hysteria2(_) => OutboundKind::Hysteria2,
            ProxyKind::Tuic(_) => OutboundKind::Tuic,
            ProxyKind::AnyTls(_) => OutboundKind::AnyTls,
            ProxyKind::Socks4(_) => OutboundKind::Socks4,
            ProxyKind::Socks5(_) => OutboundKind::Socks5,
            ProxyKind::Http(_) => OutboundKind::Http,
            ProxyKind::WireGuard(_) => OutboundKind::WireGuard,
            ProxyKind::Unavailable(_) => OutboundKind::Unavailable,
        }
    }

    pub fn server(&self) -> Option<(&str, u16)> {
        match self {
            ProxyKind::Direct(_)
            | ProxyKind::Reject(_)
            | ProxyKind::WireGuard(_)
            | ProxyKind::Unavailable(_) => None,
            ProxyKind::Ss(o) => Some((&o.server, o.port)),
            ProxyKind::Vmess(o) => Some((&o.server, o.port)),
            ProxyKind::Vless(o) => Some((&o.server, o.port)),
            ProxyKind::Trojan(o) => Some((&o.server, o.port)),
            ProxyKind::Hysteria2(o) => Some((&o.server, o.port)),
            ProxyKind::Tuic(o) => Some((&o.server, o.port)),
            ProxyKind::AnyTls(o) => Some((&o.server, o.port)),
            ProxyKind::Socks4(o) => Some((&o.server, o.port)),
            ProxyKind::Socks5(o) => Some((&o.server, o.port)),
            ProxyKind::Http(o) => Some((&o.server, o.port)),
        }
    }
}

/// How the type a profile spells `type_name` maps to its wire name.
pub fn wire_type(type_name: &str) -> Option<&'static str> {
    let kind = match type_name {
        "direct" => OutboundKind::Direct,
        "reject" => OutboundKind::Reject,
        "ss" => OutboundKind::Shadowsocks,
        "vmess" => OutboundKind::Vmess,
        "vless" => OutboundKind::Vless,
        "trojan" => OutboundKind::Trojan,
        "hysteria2" => OutboundKind::Hysteria2,
        "tuic" => OutboundKind::Tuic,
        "anytls" => OutboundKind::AnyTls,
        "socks4" | "socks4a" => OutboundKind::Socks4,
        "socks5" => OutboundKind::Socks5,
        "http" => OutboundKind::Http,
        "wireguard" => OutboundKind::WireGuard,
        _ => return None,
    };
    Some(kind.wire_name())
}
