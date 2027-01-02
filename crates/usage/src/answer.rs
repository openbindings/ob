//! From the outcome of a run to the end of a call (US77-069 to
//! US77-082).
use crate::{
    Binding, Framing,
    data::Answers,
    value::{is_unicode, last_names},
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
        if status != 0
            && !matches!(&self.data.failure, Answers::These(xs) if xs.contains(&u64::from(status)))
        {
            return Err(self.no_answer(status));
        }
        let value = self.project(self.read(outcome, limits)?)?;
        if self.data.output.omit_empty_text && value.view().as_str().as_deref() == Some("") {
            return Ok(None);
        }
        if !self.data.output.receipt {
            return Ok(Some(value));
        }
        let text = format!(r#"{{"exit":{status},"stdout":{}}}"#, value.text());
        JsonValue::parse_owned_with_limits(text.into_bytes(), limits)
            .map(Some)
            .map_err(|why| unread("the selected exit receipt", why.to_string()))
    }

    pub(crate) fn project(&self, value: JsonValue) -> Result<JsonValue, Failure> {
        let Some(pointer) = &self.data.output.pointer else {
            return Ok(value);
        };
        value.at(pointer).map(|v| v.to_owned()).ok_or_else(|| {
            unread(
                "the required selection in decoded stdout",
                "is not available".into(),
            )
        })
    }

    pub(crate) fn status(&self, outcome: &Outcome) -> Result<u32, Failure> {
        match &outcome.status {
            Status::Exit(status) => Ok(*status),
            Status::Unknown(how) => Err(Failure {
                code: NO_STATUS,
                message: format!("{} {how}", self.command.cli().bin),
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

#[cfg(test)]
mod tests {
    use super::*;
    use ob_tool::Tail;

    #[test]
    fn select_after_decoding_and_keep_admitted_exit() {
        let cli = crate::read(b"bin \"t\"\n").unwrap();
        let data = JsonValue::parse(
            r#"{"stdoutFraming":"json","failure":[3],"output":{"pointer":"/p~1q","receipt":true}}"#,
        )
        .unwrap();
        let binding = Binding::new(&cli, Some(data.view())).unwrap();
        let run = |code, text: &str| {
            binding.answer(
                &Outcome {
                    status: Status::Exit(code),
                    output: Ok(text.as_bytes().to_vec()),
                    messages: Tail::default(),
                },
                JsonLimits::default(),
            )
        };
        let both = r#"{"p/q":"old","p/q":9007199254740993}"#;
        assert_eq!(
            run(3, both).unwrap().unwrap().text(),
            r#"{"exit":3,"stdout":9007199254740993}"#
        );
        assert_eq!(
            run(0, r#"{"p/q":null}"#).unwrap().unwrap().text(),
            r#"{"exit":0,"stdout":null}"#
        );
        assert_eq!(run(0, "{}").unwrap_err().code, OUTPUT);
        assert_eq!(run(4, both).unwrap_err().code, STATUS);
    }

    #[test]
    fn admitting_exit_one_still_needs_a_decoded_stdout() {
        let cli = crate::read(b"bin \"t\"\n").unwrap();
        let data =
            JsonValue::parse(r#"{"stdoutFraming":"json","failure":[1],"output":{"receipt":true}}"#)
                .unwrap();
        let binding = Binding::new(&cli, Some(data.view())).unwrap();
        let run = |bytes: &[u8]| {
            binding.answer(
                &Outcome {
                    status: Status::Exit(1),
                    output: Ok(bytes.to_vec()),
                    messages: Tail::default(),
                },
                JsonLimits::default(),
            )
        };
        assert_eq!(run(b"oops").unwrap_err().code, OUTPUT);
        assert_eq!(
            run(b"null").unwrap().unwrap().text(),
            r#"{"exit":1,"stdout":null}"#
        );
    }

    #[test]
    fn text_has_only_a_root_and_no_terminal_before_exit() {
        let cli = crate::read(b"bin \"t\"\n").unwrap();
        for bad in [
            r#"{"output":{"pointer":"/id"}}"#,
            r#"{"stdoutFraming":"text","output":{"pointer":"/id"}}"#,
            r#"{"stdoutFraming":"jsonl","output":{"receipt":true}}"#,
            r#"{"input":"$"}"#,
            r#"{"output":"$"}"#,
            r#"{"failure":"$"}"#,
        ] {
            let data = JsonValue::parse(bad).unwrap();
            assert!(Binding::new(&cli, Some(data.view())).is_err(), "{bad}");
        }
        let data = JsonValue::parse(r#"{"output":{"pointer":"","receipt":true}}"#).unwrap();
        let binding = Binding::new(&cli, Some(data.view())).unwrap();
        let outcome = Outcome {
            status: Status::Exit(0),
            output: Ok(vec![]),
            messages: Tail::default(),
        };
        let value = binding
            .answer(&outcome, JsonLimits::default())
            .unwrap()
            .unwrap();
        assert_eq!(value.text(), r#"{"exit":0,"stdout":""}"#);
    }
}
