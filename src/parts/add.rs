//! Shared inputs and duplicate-key checks for adding named parts.
use super::*;
use openbindings::{JsonLimits, JsonValue};
use std::{fs::File, io::BufRead};

pub(super) fn read_value(argument: &str, option: &str) -> Result<JsonValue> {
    let parsed = if argument == "-" {
        JsonValue::parse_owned_with_limits(
            obi::admitted(io::stdin().lock())?,
            JsonLimits::default(),
        )
    } else if let Some(path) = argument.strip_prefix('@') {
        let file = File::open(path).map_err(|error| {
            Error::usage(format!(
                "cannot read {option} file: {}",
                obi::reason(&error)
            ))
        })?;
        JsonValue::parse_owned_with_limits(obi::admitted(file)?, JsonLimits::default())
    } else {
        JsonValue::parse(argument)
    };
    parsed.map_err(|error| Error::usage(format!("{option} needs one JSON value: {error}")))
}

pub(super) fn answer(
    input: &mut impl BufRead,
    out: &mut impl Write,
    label: &str,
    subject: &str,
) -> Result<String> {
    use std::io::Read;
    write!(out, "{label}: ")?;
    out.flush()?;
    let mut line = String::new();
    let limit = JsonLimits::default().max_bytes;
    let n = input.take(limit as u64 + 1).read_line(&mut line)?;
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

pub(super) fn entry_map<'a>(parent: JsonRef<'a>, name: &str) -> Result<Option<JsonRef<'a>>> {
    let map = parent.get(name);
    if map.is_some_and(|value| value.members().is_none()) {
        return Err(Error::refused(format!("{name} is not an object")));
    }
    Ok(map)
}

/// An exact-JSON retry is a no-op. A different value never replaces a named part.
pub(super) fn already_present(
    map: Option<JsonRef<'_>>,
    key: &str,
    value: &JsonValue,
    noun: &str,
) -> Result<bool> {
    let Some(existing) = map.and_then(|map| map.get(key)) else {
        return Ok(false);
    };
    if existing.to_owned().semantic_eq(value) == Some(true) {
        return Ok(true);
    }
    Err(Error::refused(format!(
        "{} already names a different {noun}; nothing was written",
        json::quoted(key)
    )))
}
