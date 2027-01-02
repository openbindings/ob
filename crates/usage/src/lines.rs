//! An output in JSON Lines: one output value for each line, while the tool
//! still runs (US77-072 to US77-082).
use crate::{
    Binding, Failure, Framing,
    answer::{MARK, json, unread},
    data::Answers,
};
use ob_tool::{NotWhole, Outcome};
use openbindings::{JsonLimits, JsonValue};

/// The lines of one run. It keeps no more than the start of one line.
#[derive(Debug)]
pub struct Lines<'a> {
    binding: &'a Binding<'a>,
    limits: JsonLimits,
    /// The start of a line whose end has not come.
    line: Vec<u8>,
    /// How many lines have ended.
    ended: u64,
    decoded: bool,
}

impl Binding<'_> {
    /// The reader of an output in JSON Lines, or nothing if the binding reads
    /// its output as a whole, with [`Binding::answer`]. `limits` hold for each
    /// line.
    pub fn lines(&self, limits: JsonLimits) -> Option<Lines<'_>> {
        (self.framing() == Framing::Jsonl).then(|| Lines {
            binding: self,
            limits,
            line: Vec::new(),
            ended: 0,
            decoded: false,
        })
    }
}

impl Lines<'_> {
    /// Take one line, or the start of one, from the start of `piece`, and give
    /// its output value if it has one. The rest is for the next calls, until the
    /// piece is empty. It is one line at a time because `output` runs for each,
    /// and a piece can hold thousands: the caller lets others have a turn. After
    /// a failure the call has ended, and the tool is to be stopped.
    pub fn next(&mut self, piece: &mut &[u8]) -> Result<Option<JsonValue>, Failure> {
        let Some(end) = piece.iter().position(|&byte| byte == b'\n') else {
            self.add(std::mem::take(piece))?;
            return Ok(None);
        };
        let line = &piece[..end];
        *piece = &piece[end + 1..];
        self.add(line)?;
        self.value()
    }

    /// How the call ends, once the tool has: with one more value if the last line
    /// has no line end, or with a failure. The exit status decides first. A tool
    /// that failed may have written only a part of that line.
    pub fn end(self, outcome: &Outcome) -> Result<Option<JsonValue>, Failure> {
        self.finish(outcome).map(|(last, _)| last)
    }

    /// As in [Self::end], also reporting whether any record reached the
    /// binding, including a final one without a newline. Blank lines do not.
    pub fn finish(mut self, outcome: &Outcome) -> Result<(Option<JsonValue>, bool), Failure> {
        let status = self.binding.status(outcome)?;
        let answers = match &self.binding.data.failure {
            Answers::These(statuses) => statuses.contains(&status.into()),
            _ => false,
        };
        if status != 0 && !answers {
            return Err(self.binding.no_answer(status));
        }
        let output = format!("the output of {}", self.binding.command());
        match &outcome.output {
            Ok(_) => Ok((self.value()?, self.decoded)),
            Err(NotWhole::Open) => Err(unread(output, "did not end".into())),
            Err(NotWhole::TooLong) => Err(unread(output, "is too long".into())),
        }
    }

    fn add(&mut self, more: &[u8]) -> Result<(), Failure> {
        if more.len() > self.limits.max_bytes - self.line.len() {
            self.ended += 1;
            return Err(unread(self.named(), "is too long".into()));
        }
        self.line.extend_from_slice(more);
        Ok(())
    }

    /// The output value of the line that has just ended, if it gives one.
    fn value(&mut self) -> Result<Option<JsonValue>, Failure> {
        let line = std::mem::take(&mut self.line);
        self.ended += 1;
        let line = match self.ended {
            1 => line.strip_prefix(MARK).unwrap_or(&line),
            _ => &line,
        };
        // A line of nothing but JSON's white space, a CR before the LF included.
        if line.iter().all(|byte| matches!(byte, b' ' | b'\t' | b'\r')) {
            return Ok(None);
        }
        let text = str::from_utf8(line);
        let text = text.map_err(|_| unread(self.named(), "is not UTF-8 text".into()))?;
        let value = json(text, self.limits).map_err(|why| unread(self.named(), why))?;
        self.decoded = true;
        self.binding
            .project(value)
            .map(Some)
            .map_err(|failure| unread(self.named(), failure.message))
    }

    /// The line that ended last, for a message.
    fn named(&self) -> String {
        let said = self.binding.command();
        format!("line {} of the output of {said}", self.ended)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ob_tool::{Status, Tail};

    #[test]
    fn split_mark_and_blank_lines_are_not_records() {
        let cli = crate::read(b"bin \"t\"\n").unwrap();
        let data = JsonValue::parse(r#"{"stdoutFraming":"jsonl"}"#).unwrap();
        let binding = Binding::new(&cli, Some(data.view())).unwrap();
        let outcome = Outcome {
            status: Status::Exit(0),
            output: Ok(vec![]),
            messages: Tail::default(),
        };
        for (text, decoded) in [
            ("\u{feff} \r\n", false),
            ("\u{feff}\nnull", true),
            ("{}\n  ", true),
        ] {
            let mut lines = binding.lines(JsonLimits::default()).unwrap();
            let mut records = Vec::new();
            for byte in text.as_bytes().chunks(1) {
                let mut piece = byte;
                records.extend(lines.next(&mut piece).unwrap());
                assert!(piece.is_empty());
            }
            let (last, read) = lines.finish(&outcome).unwrap();
            records.extend(last);
            assert_eq!(records.len(), usize::from(decoded));
            assert_eq!(read, decoded);
        }
    }

    #[test]
    fn prior_line_survives_missing_location_and_failed_tail() {
        let cli = crate::read(b"bin \"t\"\n").unwrap();
        let data =
            JsonValue::parse(r#"{"stdoutFraming":"jsonl","output":{"pointer":"/id"}}"#).unwrap();
        let binding = Binding::new(&cli, Some(data.view())).unwrap();
        for (status, expected) in [(0, crate::answer::OUTPUT), (2, crate::answer::STATUS)] {
            let mut lines = binding.lines(JsonLimits::default()).unwrap();
            let mut piece = &b"{\"id\":9,\"\\u0069d\":null}\n{}"[..];
            assert_eq!(lines.next(&mut piece).unwrap().unwrap().text(), "null");
            assert!(lines.next(&mut piece).unwrap().is_none());
            let outcome = Outcome {
                status: Status::Exit(status),
                output: Ok(vec![]),
                messages: Tail::default(),
            };
            let failure = lines.end(&outcome).unwrap_err();
            assert_eq!(failure.code, expected);
            if status == 0 {
                assert!(failure.message.starts_with("line 2 of the output of "));
            }
        }
    }
}
