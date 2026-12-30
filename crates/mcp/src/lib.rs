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

pub mod agree;
pub mod ask;
pub mod common;
pub mod data;
pub mod decode;
pub mod describe;
pub mod draft07;
pub mod expose;
pub mod invoke;
mod json;
pub mod kept;
pub mod link;
pub mod mount;
pub mod opening;
pub mod project;
pub mod request;
#[cfg(feature = "native")]
pub mod run;
pub mod schema;
#[cfg(feature = "native")]
pub mod stdio;
pub mod tasks;
mod template;
pub mod wire;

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

/// The two revisions of MCP that the kind covers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Revision {
    /// Version settled by `initialize`.
    Legacy2025,
    /// Version stated in each request. **Without its tasks extension,** which this implementation
    /// does not carry out. A binding that needs it is refused.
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
