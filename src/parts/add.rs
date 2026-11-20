//! Shared inputs and duplicate-key checks for adding named parts.
use super::*;
use crate::{documents, json::quoted};
use edit::{ByteEdits, Change};
use openbindings::{JsonLimits, JsonValue};
use std::{
    borrow::Cow,
    fs::File,
    io::{BufRead, IsTerminal},
};

pub(super) fn read_value(argument: &str, option: &str) -> Result<JsonValue> {
    let parsed = if argument == "-" {
        let text = obi::admitted(io::stdin().lock()).map_err(|error| {
            Error::usage(format!(
                "cannot read {option} from standard input: {}",
                obi::reason(&error)
            ))
        })?;
        JsonValue::parse_owned_with_limits(text, JsonLimits::default())
    } else if let Some(path) = argument.strip_prefix('@') {
        let text = File::open(path).and_then(obi::admitted).map_err(|error| {
            Error::usage(format!(
                "cannot read {option} file {}: {}",
                text::visible(path),
                obi::reason(&error)
            ))
        })?;
        JsonValue::parse_owned_with_limits(text, JsonLimits::default())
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

/// An exact-JSON retry is a no-op. A different value never replaces a named
/// part; the refusal hints `show`, the command that shows the one there.
pub(super) fn already_present(
    map: Option<JsonRef<'_>>,
    key: &str,
    value: &JsonValue,
    noun: &str,
    show: &str,
) -> Result<bool> {
    let Some(existing) = map.and_then(|map| map.get(key)) else {
        return Ok(false);
    };
    if existing.to_owned().semantic_eq(value) == Some(true) {
        return Ok(true);
    }
    Err(Error::refused(format!(
        "{} already names a different {noun}; nothing was written\nhint: {show}",
        json::quoted(key)
    )))
}

/// `ob <group> show <obi> <key>`, for a hint.
pub(super) fn show(parts: &Parts<'_>, group: &str, key: &str) -> String {
    format!(
        "ob {group} show {} {}",
        hint_document(parts.argument),
        text::shell(key)
    )
}

pub(super) fn entry(
    parts: &Parts<'_>,
    map: &'static str,
    noun: &str,
    key: &str,
    value: &JsonValue,
) -> Result<Change> {
    let parent = entry_map(parts.root(), map)?;
    let mut change = Change::new(parts.doc);
    if already_present(parent, key, value, noun, &show(parts, noun, key))? {
        change.fields.push(("added", Json::Array(vec![])));
        change.fields.push(("locations", Json::Array(vec![])));
        return Ok(change);
    }
    let map_path = path("", map);
    let entry_path = path(&map_path, key);
    change.doc = insert(parts, parent, map, key, value)?;
    let target = if parent.is_some() {
        &entry_path
    } else {
        &map_path
    };
    let added = change
        .doc
        .value()
        .at(target)
        .ok_or_else(|| Error::refused("cannot locate the added value"))?;
    change.record("add", target, Some(edit::exact_value(added)?));
    change.fields.push(("added", array([key])));
    change
        .fields
        .push(("locations", edit::locations(&change.doc, &[entry_path])?));
    change.summary = format!("added {noun} {}", text::visible(key));
    Ok(change)
}

fn insert(
    parts: &Parts<'_>,
    parent: Option<JsonRef<'_>>,
    map: &'static str,
    key: &str,
    value: &JsonValue,
) -> Result<openbindings::Document> {
    let mut edits = ByteEdits::new(parts.doc);
    let (indent, newline) = edit::whitespace(parts.root());
    let raw = documents::entry_layout(map, key, value.view(), indent, newline)?;
    if let Some(entries) = parent.filter(|v| v.is_empty() != Some(true)) {
        edits.append(entries, Some(key), &raw)?;
    } else {
        let whole_map = format!(
            "{{{newline}{indent}{indent}{}: {raw}{newline}{indent}}}",
            quoted(key)
        );
        if let Some(empty) = parent {
            edits.replace(empty, whole_map)?;
        } else if let Some(next) = documents::next_root_field(parts.root(), map) {
            edits.before_member(parts.root(), next, map, &whole_map)?;
        } else {
            edits.append(parts.root(), Some(map), &whole_map)?;
        }
    }
    edits.apply()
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
