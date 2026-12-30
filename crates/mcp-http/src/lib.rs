//! Streamable HTTP for MCP 2025-11-25 and 2026-07-28, both roles.
//!
//! [`client::Client`] and [`server::Server`] decide everything a caller can see. They open no connection, start no
//! thread and read no clock. The host performs the actions they give out, and reports heads, body bytes and the time in
//! milliseconds of any clock that never goes back.
//!
//! Every host of a client has the same work around it: when to read, how to leave, what a pause of the caller means.
//! [`driver::Driver`] does that for one client, and [`host::open`] for all clients of a host, with ends for its callers
//! that can be awaited in any runtime. The `native` feature has sockets and timers for that, and a host for the server.
//!
//! The `rounds` feature is for a program that answers a client with questions and forgets the call.
//!
//! A date with a name in a comment, such as "2025-11-25, Session Management", is a section of that revision of the MCP specification.

pub mod address;
pub mod auth;
pub mod client;
pub mod driver;
pub mod fields;
pub mod host;
mod json;
pub mod message;
pub mod mirror;
#[cfg(feature = "native")]
pub mod native;
#[cfg(feature = "rounds")]
pub mod rounds;
pub mod server;
pub mod sse;

/// Milliseconds of the host's clock. Only differences matter.
pub type Millis = u64;

/// Which of the two ways of speaking a message belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Era {
    /// A version settled by `initialize`: 2025-11-25.
    Legacy,
    /// A version stated in each request: 2026-07-28.
    Modern,
}

pub(crate) const PROTOCOL_VERSION: &str = "io.modelcontextprotocol/protocolVersion";
pub(crate) const CLIENT_CAPABILITIES: &str = "io.modelcontextprotocol/clientCapabilities";
pub(crate) const SUBSCRIPTION_ID: &str = "io.modelcontextprotocol/subscriptionId";
pub(crate) const ACKNOWLEDGED: &str = "notifications/subscriptions/acknowledged";
