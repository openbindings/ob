//! [SHARED] Explicit configuration, passed to every host; nothing is read
//! from the environment or a file.
use crate::native::DocumentLimits;
use std::{
    net::{Ipv4Addr, SocketAddr},
    time::Duration,
};

#[derive(Clone, Debug)]
pub struct Config {
    pub limits: DocumentLimits,
    pub http: HttpPolicy,
}

impl Config {
    /// ob's document limits and the loopback HTTP policy over them.
    pub fn ob_default() -> Self {
        Self::with_limits(DocumentLimits::ob_default())
    }

    pub fn with_limits(limits: DocumentLimits) -> Self {
        Self {
            limits,
            http: HttpPolicy::loopback(&limits),
        }
    }
}

/// The one-shot HTTP host's policy. `bind` must be a loopback address with
/// port 0, an ephemeral port ([`crate::shared::http::bind`] refuses others).
#[derive(Clone, Debug)]
pub struct HttpPolicy {
    pub bind: SocketAddr,
    /// How long to wait for the one connection.
    pub accept_timeout: Duration,
    /// How long the request may take to arrive, and a response to be written.
    pub io_timeout: Duration,
    /// How often a wait looks at the cancellation token; must not be zero.
    pub poll: Duration,
    pub max_head_bytes: usize,
    pub max_body_bytes: usize,
}

impl HttpPolicy {
    pub fn loopback(limits: &DocumentLimits) -> Self {
        Self {
            bind: SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
            accept_timeout: Duration::from_secs(10),
            io_timeout: Duration::from_secs(5),
            poll: Duration::from_millis(10),
            max_head_bytes: 8 * 1024,
            max_body_bytes: limits.read_bound(),
        }
    }
}
