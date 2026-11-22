//! Shared inputs and duplicate-key checks for adding named parts.
use super::*;
use crate::{documents, json::quoted, values::Takes};
use edit::Change;
use openbindings::{JsonLimits, JsonValue};
use std::{
    borrow::Cow,
    fs::File,
    io::{BufRead, IsTerminal},
};

/// A value option's JSON: inline, `@FILE` or `-` (spine, R5), each failure
/// in the words every value option uses (STYLE S4).
pub(super) fn read_value(argument: &str, option: &str) -> Result<JsonValue> {
    read(argument, option, Takes::Object)
}

/// An option that takes an operation's input or output value, which may be
/// a string, read as [read_value] reads JSON.
pub(super) fn read_operation_value(argument: &str, option: &str) -> Result<JsonValue> {
    read(argument, option, Takes::Value)
}

fn read(argument: &str, option: &str, takes: Takes) -> Result<JsonValue> {
    let (parsed, from) = if argument == "-" {
        let text = obi::admitted(io::stdin().lock()).map_err(|error| {
            Error::usage(format!(
                "cannot read {option} from standard input: {}",
                obi::reason(&error)
            ))
        })?;
        (
            JsonValue::parse_owned_with_limits(text, JsonLimits::default()),
            String::new(),
        )
    } else if let Some(path) = argument.strip_prefix('@') {
        let file = text::visible(path);
        let text = File::open(path).and_then(obi::admitted).map_err(|error| {
            Error::usage(if error.kind() == io::ErrorKind::NotFound {
                format!("{option} file {file} does not exist")
            } else {
                format!("cannot read {option} file {file}: {}", obi::reason(&error))
            })
        })?;
        (
            JsonValue::parse_owned_with_limits(text, JsonLimits::default()),
            format!(" file {file}"),
        )
    } else {
        (JsonValue::parse(argument), String::new())
    };
    parsed.map_err(|error| {
        let mut message = crate::values::not_json(&format!("{option}{from}"), &error, 0);
        if from.is_empty()
            && argument != "-"
            && let Some(hint) = crate::values::hint(option, argument, takes)
        {
            message.push_str(&format!("\nhint: {hint}"));
        }
        Error::usage(message)
    })
}

/// A value ob would prompt for, missing where it cannot prompt.
pub(super) fn without_terminal(parts: &Parts<'_>, label: &str) -> Error {
    Error::usage(format!(
        "{label} is required without a terminal\nhint: {} --help shows the syntax",
        parts.command.path()
    ))
}

/// A new key that breaks the name grammar, refused before anything else is
/// asked, in the words rename uses, where the guard would refuse it: in a
/// document that meets OBI-04. A draft that already breaks it may take another
/// such key, written with the guard's warning (R3).
pub(super) fn grammar(parts: &Parts<'_>, key: &str) -> Result<()> {
    let met = parts.loaded.validation.report().evidence.get("OBI-04")
        == Some(&openbindings::Evidence::Met);
    match crate::documents::bad_name(key).filter(|_| met) {
        Some(message) => Err(Error::refused(message)),
        None => Ok(()),
    }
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
        text::visible(key)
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
    grammar(parts, key)?;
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

/// The entry under `map`, written in the document's layout by the writer
/// every edit command shares (documents::write); a missing map is added
/// holding it, where ob's field order puts it.
fn insert(
    parts: &Parts<'_>,
    parent: Option<JsonRef<'_>>,
    map: &'static str,
    key: &str,
    value: &JsonValue,
) -> Result<openbindings::Document> {
    let change = if parent.is_some() {
        (path(&path("", map), key), Some(value.clone()))
    } else {
        let whole = JsonValue::parse(format!("{{{}:{}}}", quoted(key), value.text()))
            .map_err(|e| Error::refused(format!("cannot compose the edit: {e}")))?;
        (path("", map), Some(whole))
    };
    Ok(documents::write(parts.doc, &[change])?)
}

pub(super) fn required<'a>(
    parts: &Parts<'_>,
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
        return Err(without_terminal(parts, label));
    }
    answer(
        &mut io::stdin().lock(),
        &mut io::stderr().lock(),
        question,
        label,
    )
    .map(Cow::Owned)
}
