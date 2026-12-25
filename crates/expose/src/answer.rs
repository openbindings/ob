//! What a described command does besides reading its words: take its input, and write its output.
use crate::Input;
use openbindings::{JsonLimits, JsonValue};
use std::io;

impl Input {
    /// The one input value, or none. `--input` holds JSON, and `-` stands for all of `stdin`,
    /// which is read for nothing else. The error says why nothing can be called.
    ///
    /// A host that offers more forms of `--input`, or reads without blocking, can do this itself.
    pub fn value(
        self,
        stdin: &mut dyn io::Read,
        limits: JsonLimits,
    ) -> Result<Option<JsonValue>, String> {
        let words = match self {
            Self::None => return Ok(None),
            Self::Value(value) => return Ok(Some(value)),
            Self::Structured(words) => words,
        };
        let [word] = &words[..] else {
            return Err("--input can be given only once".into());
        };
        let mut read = vec![];
        let bytes = if word == "-" {
            // One byte more than is allowed tells too much from just enough.
            let most = u64::try_from(limits.max_bytes).unwrap_or(u64::MAX);
            let mut some = io::Read::take(stdin, most.saturating_add(1));
            io::Read::read_to_end(&mut some, &mut read)
                .map_err(|why| format!("--input: standard input cannot be read: {why}"))?;
            &read[..]
        } else {
            word.as_bytes()
        };
        let value = JsonValue::parse_with_limits(bytes, limits);
        value.map(Some).map_err(|why| format!("--input: {why}"))
    }
}

/// JSON text on one line: without the white space between its parts, and otherwise as it is, so
/// that every number keeps its digits.
pub fn compact(json: &str) -> String {
    let (mut quoted, mut escaped) = (false, false);
    json.chars()
        .filter(|&c| {
            let keep = quoted || !c.is_ascii_whitespace();
            if escaped {
                escaped = false;
            } else if quoted && c == '\\' {
                escaped = true;
            } else if c == '"' {
                quoted = !quoted;
            }
            keep
        })
        .collect()
}
