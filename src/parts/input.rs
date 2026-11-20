//! Read one exact JSON value or one terminal answer with SDK admission limits.
use super::*;
use openbindings::{JsonLimits, JsonValue};
use std::{
    borrow::Cow,
    fs::File,
    io::{BufRead, IsTerminal},
};

pub(super) fn value(arg: &str, label: &str) -> Result<JsonValue> {
    let invalid = |e| Error::usage(format!("{label} needs one JSON value: {e}"));
    let bytes = if arg == "-" {
        obi::admitted(io::stdin().lock())?
    } else if let Some(file) = arg.strip_prefix('@') {
        let file = File::open(file)
            .map_err(|e| Error::usage(format!("cannot read {label} file: {}", obi::reason(&e))))?;
        obi::admitted(file)?
    } else {
        return JsonValue::parse(arg).map_err(invalid);
    };
    JsonValue::parse_owned_with_limits(bytes, JsonLimits::default()).map_err(invalid)
}

pub(super) fn required<'a>(
    m: &'a ArgMatches,
    id: &str,
    label: &str,
    question: &str,
) -> Result<Cow<'a, str>> {
    if let Some(value) = m.get_one::<String>(id) {
        return Ok(Cow::Borrowed(value));
    }
    // Clap requires the argument up front for --yes and stdin documents.
    if !io::stdin().is_terminal() || !io::stderr().is_terminal() {
        return Err(Error::usage(format!(
            "{label} is required when running without prompts"
        )));
    }
    answer(
        &mut io::stdin().lock(),
        &mut io::stderr().lock(),
        question,
        label,
    )
    .map(Cow::Owned)
}

pub(super) fn answer(
    input: &mut impl BufRead,
    out: &mut impl Write,
    label: &str,
    subject: &str,
) -> Result<String> {
    write!(out, "{label}: ")?;
    out.flush()?;
    let mut line = String::new();
    let limit = JsonLimits::default().max_bytes;
    let n = io::Read::take(input, limit as u64 + 1).read_line(&mut line)?;
    if n == 0 {
        return Err(Error::usage(format!(
            "{subject} input ended before the answer"
        )));
    }
    if n > limit {
        return Err(Error::usage(format!("{subject} exceeds the byte limit")));
    }
    Ok(line.trim_end_matches(['\r', '\n']).to_owned())
}
