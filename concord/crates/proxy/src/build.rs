use std::sync::Arc;

use concord_common::{Outbound, Unavailable};
use concord_config::proxy::{ProxyDef, ProxyKind};

use crate::ctx::{BuildCtx, BuildError};
use crate::direct::{self, Direct};
use crate::node::Egress;
use crate::reject::Reject;
use crate::unavailable::unavailable;

pub fn build_outbound(def: &ProxyDef, ctx: &BuildCtx) -> Result<Arc<dyn Outbound>, BuildError> {
    match build_usable(def, ctx) {
        Err(BuildError::Unavailable(reason)) => Ok(unavailable(
            &def.name,
            Unavailable {
                type_name: def.kind.outbound_kind().wire_name().into(),
                reason: reason.into(),
            },
        )),
        built => built,
    }
}

pub(crate) fn build_usable(
    def: &ProxyDef,
    ctx: &BuildCtx,
) -> Result<Arc<dyn Outbound>, BuildError> {
    let outbound = build_kind(def, ctx)?;
    match def.smux.as_ref().filter(|smux| smux.enabled) {
        Some(smux) => crate::smux::wrap(outbound, smux, &ctx.tasks, ctx.h2_windows),
        None => Ok(outbound),
    }
}

fn build_kind(def: &ProxyDef, ctx: &BuildCtx) -> Result<Arc<dyn Outbound>, BuildError> {
    let kind = def.kind.outbound_kind();
    match &def.kind {
        ProxyKind::Direct(_) => {
            let egress = Egress::new(&def.name, &def.common);
            Ok(Arc::new(Direct::new(
                direct::info_of(&egress, kind),
                Some(egress),
                ctx.loopback.clone(),
                ctx.tasks.clone(),
            )))
        }
        ProxyKind::Reject(_) => Ok(Arc::new(Reject::new(&def.name, kind))),
        ProxyKind::Socks4(opts) => crate::socks4::build(def, opts, ctx),
        ProxyKind::Socks5(opts) => crate::socks5::build(def, opts, ctx),
        ProxyKind::Http(opts) => crate::http::build(def, opts, ctx),
        ProxyKind::Ss(opts) => crate::ss::build(def, opts, ctx),
        ProxyKind::Vmess(opts) => crate::vmess::build(def, opts, ctx),
        ProxyKind::Vless(opts) => crate::vless::build(def, opts, ctx),
        ProxyKind::Trojan(opts) => crate::trojan::build(def, opts, ctx),
        ProxyKind::Hysteria2(opts) => crate::hysteria2::build(def, opts, ctx),
        ProxyKind::Tuic(opts) => crate::tuic::build(def, opts, ctx),
        ProxyKind::AnyTls(opts) => crate::anytls::build(def, opts, ctx),
        ProxyKind::WireGuard(opts) => crate::wireguard::build(def, opts, ctx),
        ProxyKind::Unavailable(why) => Ok(unavailable(&def.name, why.clone())),
    }
}
