#![deny(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

pub(crate) use concord_common::addr_codec;
mod anytls;
mod build;
pub mod builtin;
#[cfg(test)]
mod capabilities;
mod ctx;
mod dgram;
mod direct;
mod http;
mod hysteria2;
mod lazy;
mod link;
mod node;
#[cfg(test)]
mod outcome_tests;
mod quic;
mod reject;
mod reply_head;
mod smux;
mod socks4;
mod socks5;
mod ss;
pub mod stack;
mod tlsmap;
mod trojan;
mod tuic;
mod unavailable;
mod uot;
mod util;
mod v2ray;
mod vless;
mod vmess;
mod wireguard;

#[cfg(test)]
mod testing;

pub use build::build_outbound;
pub use ctx::{BuildCtx, BuildError, Clock};
