//! From the outcome of a run to the end of a call (US77-069 to
//! US77-082).
use crate::{
    Binding, Framing,
    data::Answers,
    value::{failed, is_unicode, last_names},
};
use ob_tool::{NotWhole, Outcome, Status};
use openbindings::{JsonLimits, JsonValue};
use std::fmt;

pub const NO_STATUS: &str = "openbindings.usage.noStatus";
pub const STATUS: &str = "openbindings.usage.status";
pub const OUTPUT: &str = "openbindings.usage.output";

/// A run that started and gave no answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    /// The outcome that a caller gets: [`NO_STATUS`], [`STATUS`] or [`OUTPUT`].
    pub code: &'static str,
    /// For the person who made the call. A caller does not get it.
    pub message: String,
}

impl Binding<'_> {
    /// The output value, or none where `output` gives none. `limits` hold for
    /// the JSON that the tool wrote.
    pub fn answer(
        &self,
        outcome: &Outcome,
        limits: JsonLimits,
    ) -> Result<Option<JsonValue>, Failure> {
        let status = self.status(outcome)?;
        let read = || self.read(outcome, limits);
        if status == 0 {
            let value = read()?;
            return match &self.data.output {
                None => Ok(Some(value)),
                Some(text) => evaluate("output", text, Some(&value), Some(status)),
            };
        }
        match &self.data.failure {
            Answers::These(statuses) if statuses.contains(&status.into()) => read().map(Some),
            Answers::Expression(text) => {
                // The status can still be an answer without an output to read.
                let value = read().ok();
                match evaluate("failure", text, value.as_ref(), Some(status))? {
                    Some(value) => Ok(Some(value)),
                    None => Err(self.no_answer(status)),
                }
            }
            _ => Err(self.no_answer(status)),
        }
    }

    pub(crate) fn status(&self, outcome: &Outcome) -> Result<u32, Failure> {
        match &outcome.status {
            Status::Exit(status) => Ok(*status),
            Status::Unknown(how) => Err(Failure {
                code: NO_STATUS,
                message: format!("{} {how}", self.command.cli.bin),
            }),
        }
    }

    pub(crate) fn no_answer(&self, status: u32) -> Failure {
        let mut message = format!("{} ended with exit status {status}", self.command.said());
        let mut said = self.command.me().exit_codes.iter();
        if let Some(said) = said.find(|said| said.code == i64::from(status))
            && !said.help.is_empty()
        {
            message = format!("{message}: {}", said.help);
        }
        Failure {
            code: STATUS,
            message,
        }
    }

    /// Everything the tool wrote, as one value (US77-070).
    fn read(&self, outcome: &Outcome, mut limits: JsonLimits) -> Result<JsonValue, Failure> {
        let unread = |why| unread(format_args!("the output of {}", self.command.said()), why);
        let bytes = match &outcome.output {
            Ok(bytes) => bytes.strip_prefix(MARK).unwrap_or(bytes),
            Err(NotWhole::Open) => return Err(unread("did not end".into())),
            Err(NotWhole::TooLong) => return Err(unread("is too long".into())),
        };
        let text = str::from_utf8(bytes).map_err(|_| unread("is not UTF-8 text".into()))?;
        match self.reading.framing {
            Framing::Text => {
                // The limits are for JSON. Its text can be longer than what it says.
                limits.max_bytes = usize::MAX;
                let value = JsonValue::string_with_limits(text, limits);
                value.map_err(|error| unread(format!("cannot be read: {error}")))
            }
            Framing::Json => json(text, limits).map_err(unread),
            Framing::Jsonl => Err(unread("is read line by line".into())),
        }
    }
}

/// A byte order mark, which is not part of a text that it starts (US77-070).
pub const MARK: &[u8] = b"\xef\xbb\xbf";

/// The failure of `what`, which cannot become a value.
pub fn unread(what: impl fmt::Display, why: String) -> Failure {
    Failure {
        code: OUTPUT,
        message: format!("{what} {why}"),
    }
}

/// The value of one JSON text, or why it has none (US77-070).
pub fn json(text: &str, limits: JsonLimits) -> Result<JsonValue, String> {
    let value = JsonValue::parse_with_limits(text, limits);
    let value = value.map_err(|error| format!("is not JSON: {error}"))?;
    if !is_unicode(value.view()) {
        return Err("is not JSON: it has an escape for half a character".into());
    }
    Ok(last_names(value))
}

/// The result of an expression. While the tool runs there is no `status`.
pub fn evaluate(
    member: &str,
    text: &str,
    value: Option<&JsonValue>,
    status: Option<u32>,
) -> Result<Option<JsonValue>, Failure> {
    let status = status.map(|status| JsonValue::integer(status.into()));
    let variables: Vec<_> = status.iter().map(|status| ("status", status)).collect();
    openbindings_jsonata::evaluate(text, value, &variables).map_err(|error| Failure {
        code: OUTPUT,
        message: failed(member, text, value, &error),
    })
}
