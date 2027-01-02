//! A kind for the Model Context Protocol: one operation is one MCP request, such as a tool call.
//!
//! It carries out less than the kind describes. Valid data beyond it is refused with the reason
//! `implementation`, before anything is started or contacted.
//!
//! Limits of this implementation are named where they apply and are not rules of the kind. In
//! comments, upstream is the MCP specification, and `basic/lifecycle` or `client/elicitation` is
//! one of its pages.
//!
//! Without the feature `native` nothing here starts a process or thread or reads a clock. The host
//! then supplies the [`link::Connector`], and with it every wait.
#![forbid(unsafe_code)]

use mcp_protocol::json;
pub use mcp_protocol::{Revision, agree, ask, common, kept, link, wire};
#[cfg(feature = "native")]
pub use mcp_protocol::{run, stdio};
pub mod tasks {
    pub use mcp_protocol::tasks::*;
    pub type Called<'a> =
        mcp_protocol::tasks::Called<'a, crate::expose::Exposed, crate::expose::Given>;
}
pub mod opening {
    pub use mcp_protocol::opening::*;
    pub type Sees<'a> = mcp_protocol::opening::Sees<'a, crate::expose::Exposed>;
}
pub mod data;
pub mod decode;
pub mod describe;
pub mod draft07;
pub mod expose;
pub mod invoke;
pub mod mount;
mod output;
pub mod project;
pub mod request;
pub mod schema;
mod template;

/// The kind's name, and the names that begin with it. **The one place where it is written.**
/// `local` says that it is no public name.
macro_rules! named {
    ($($rest:literal)?) => {
        concat!("local.mcp.r1" $(, ".", $rest)?)
    };
}

pub const KIND: &str = named!();
/// The server answered that the call failed. The tool may or may not have run.
pub const TOOL_ERROR: &str = named!("tool-error");
/// The server reported success and the output choice cannot express it.
pub const RESULT_MISMATCH: &str = named!("result-mismatch");
/// The server needs something from the client that this client does not supply.
pub const NEEDS_CLIENT_SUPPORT: &str = named!("needs-client-support");
/// HTTP 401, or 403 for a missing scope, and the host obtained nothing new.
pub const AUTHORIZATION_REQUIRED: &str = named!("authorization-required");
/// A server agreed to less than a listen asked for, and the author does not read what.
pub const PARTLY_ACCEPTED: &str = named!("partly-accepted");
/// A JSON-RPC error that the author chose to include.
pub const PROTOCOL_ERROR: &str = named!("protocol-error");
/// A 2025-11-25 task may go on without this invocation, or its result was not had.
pub const TASK_LEFT: &str = named!("task-left");
/// A question for a client goes out when the request that is being served ends, and only its
/// repetition can bring the answer. Not a failure: the program ends that request.
pub const ANSWER_PENDING: &str = named!("answer-pending");
/// A source check found unusable source data. An answer, not an invocation error.
pub const SOURCE_DATA: &str = named!("source-data");

/// Deliberately wrong behaviors, so that the tests can show that they notice them. Production code
/// uses `None` only.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Deviation {
    #[default]
    None,
    /// WRONG: every progress message becomes an operation output.
    ProgressIsOutput,
    /// WRONG: text that happens to be JSON is parsed.
    TextIsParsed,
    /// WRONG: any cursor is sent.
    AnyCursorIsSent,
    /// WRONG: a question about a task that finds no room gets an error at once.
    TaskResultIsRefused,
    /// WRONG: the error `-32042` counts as proof that the tool did nothing.
    ElicitationProvesNothingRan,
}
