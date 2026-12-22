//! [SHARED] What both designs take as given and reuse unchanged: the
//! application OBI, explicit configuration, the conversions out of the native
//! outcome, and the CLI and HTTP plumbing. Neither design selects an
//! application: the OBI is compiled in and handed to it.
pub mod cli;
pub mod config;
pub mod http;
pub mod render;

/// The already-selected application OBI.
pub const APP_OBI: &[u8] = include_bytes!("../../app.obi.json");

/// A host-level failure, before or around the operation: a code for
/// programs and a sentence for people. The codes are this trial's, except
/// `ERR_OPERATION_NOT_FOUND`, the Operation Invoker's, which ob also uses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    pub code: &'static str,
    pub message: String,
}

impl Failure {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}
