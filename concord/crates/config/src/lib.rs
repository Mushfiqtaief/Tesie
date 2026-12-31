#![deny(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

pub mod congestion;
pub mod domain;
pub mod error;
pub mod lenient;
pub mod net;
pub mod protocol;
pub mod proxy;
pub mod report;
pub mod tls;
pub mod yaml;

pub type Map = serde_json::Map<String, serde_json::Value>;

pub use error::{ConfigError, Result};
pub use proxy::{Capabilities, ProxyDef, ProxyKind, parse_proxy};
pub use report::{Cause, Kind, Level, LoadReport, Notice, Platform, Reach, Subject, SubjectKind, Warning};
pub use yaml::{ParsedDocument, parse_document_plain};
