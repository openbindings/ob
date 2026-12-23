//! From the outcome of a run to the end of a call (rules 8.4, 8.5 and 9).
use crate::{
    Binding, Framing,
    data::Answers,
    value::{is_unicode, last_names},
};
use ob_tool::{NotWhole, Outcome, Status};
use openbindings::{JsonLimits, JsonValue};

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
        let status = match &outcome.status {
            Status::Exit(status) => *status,
            Status::Unknown(how) => {
                return Err(Failure {
                    code: NO_STATUS,
                    message: format!("{} {how}", self.command.cli.bin),
                });
            }
        };
        let read = || self.read(outcome, limits);
        if status == 0 {
            let value = read()?;
            return match &self.data.output {
                None => Ok(Some(value)),
                Some(text) => evaluate("output", text, Some(&value), status),
            };
        }
        match &self.data.failure {
            Answers::These(statuses) if statuses.contains(&status.into()) => read().map(Some),
            Answers::Expression(text) => {
                // The status can still be an answer without an output to read.
                let value = read().ok();
                match evaluate("failure", text, value.as_ref(), status)? {
                    Some(value) => Ok(Some(value)),
                    None => Err(self.no_answer(status)),
                }
            }
            _ => Err(self.no_answer(status)),
        }
    }

    fn no_answer(&self, status: u32) -> Failure {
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

    /// Everything the tool wrote, as one value (8.5).
    fn read(&self, outcome: &Outcome, mut limits: JsonLimits) -> Result<JsonValue, Failure> {
        let unread = |why: String| Failure {
            code: OUTPUT,
            message: format!("the output of {} {why}", self.command.said()),
        };
        let bytes = match &outcome.output {
            Ok(bytes) => bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes),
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
            Framing::Json => {
                let not_json = |why| unread(format!("is not JSON: {why}"));
                let value = JsonValue::parse_with_limits(text, limits);
                let value = value.map_err(|error| not_json(error.to_string()))?;
                if !is_unicode(value.view()) {
                    return Err(not_json("it has an escape for half a character".into()));
                }
                Ok(last_names(value))
            }
        }
    }
}

fn evaluate(
    member: &str,
    text: &str,
    value: Option<&JsonValue>,
    status: u32,
) -> Result<Option<JsonValue>, Failure> {
    let status = JsonValue::integer(status.into());
    openbindings_jsonata::evaluate(text, value, &[("status", &status)]).map_err(|error| Failure {
        code: OUTPUT,
        message: format!("{member} failed: {error}"),
    })
}
