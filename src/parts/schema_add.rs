//! Named schemas are checked in their destination document, under the R5 guard.
use super::*;
use crate::json::quoted;
use openbindings::JsonValue;
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};

const FRAGMENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'/')
    .remove(b'~')
    .remove(b'.')
    .remove(b'_')
    .remove(b'-');

pub(super) fn plan(parts: &Parts<'_>, m: &ArgMatches) -> Result<edit::Change> {
    let name = arg(m, "name");
    let source = add::required(
        m,
        "schema",
        "<schema>",
        "Schema (JSON, @FILE, or #/schemas/name)",
    )?;
    let schema = if source.starts_with("#/schemas/") {
        JsonValue::parse(format!("{{\"$ref\":{}}}", quoted(&source)))
            .map_err(|e| Error::usage(format!("cannot read the schema reference: {e}")))?
    } else {
        add::read_value(&source, "<schema>")?
    };
    let mut change = add::entry(parts, "schemas", "schema", name, &schema)?;
    if !change.patch.is_empty() {
        change
            .summary
            .push_str(&format!(" (reference: {})", reference(name, "")));
    }
    Ok(change)
}

/// The same-document reference to the named schema, then `rest` of a
/// pointer inside it.
pub(super) fn reference(name: &str, rest: &str) -> String {
    // Escape the JSON Pointer token before URI encoding its fragment (§7.3).
    let pointer = format!("{}{rest}", path("/schemas", name));
    format!("#{}", utf8_percent_encode(&pointer, FRAGMENT))
}
