//! Native MCP client sessions, server dispatch, task lifecycle and stdio.
//! Hosts choose transports and control access to tools and resources.
//! No schema registry, process, socket, or runtime is needed to build a message.
#![forbid(unsafe_code)]
pub use exact_json_value::{JsonKind, JsonLimits, JsonObject, JsonRef, JsonValue};
pub mod agree;
pub mod ask;
pub mod client;
pub mod common;
pub mod data;
pub mod json;
pub mod kept;
pub mod link;
pub mod opening;
pub mod output;
pub mod request;
pub mod response;
#[cfg(feature = "native")]
pub mod run;
pub mod schema;
pub mod server;
#[cfg(feature = "native")]
pub mod stdio;
pub mod tasks;
pub mod wire;
/// The two revisions of MCP supported here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Revision {
    /// Version settled by `initialize`.
    Legacy2025,
    /// Version stated in each request. **Without its tasks extension,** which this implementation
    /// does not carry out. Do not advertise that extension.
    Modern2026,
}
impl Revision {
    pub const ALL: [Self; 2] = [Self::Legacy2025, Self::Modern2026];
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Legacy2025 => "2025-11-25",
            Self::Modern2026 => "2026-07-28",
        }
    }
    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|revision| revision.as_str() == text)
    }
}
