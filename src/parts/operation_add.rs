//! Author operations and their named examples with the same guarded edit as binding add.
use super::*;
use add::{answer, read_value};
use clap::parser::ValueSource;
use edit::{ByteEdits, Change};
use json::quoted;
use openbindings::{Document, JsonValue};
use std::io::IsTerminal;

fn name(m: &ArgMatches, id: &str, option: &str, label: &str) -> Result<String> {
    if let Some(value) = m.get_one::<String>(id) {
        return Ok(value.clone());
    }
    // syntax::validate already rejects missing names with --yes or a stdin operand.
    if !io::stdin().is_terminal() || !io::stderr().is_terminal() {
        return Err(Error::usage(format!(
            "{option} is required without a terminal"
        )));
    }
    answer(
        &mut io::stdin().lock(),
        &mut io::stderr().lock(),
        label,
        "name",
    )
}

pub(super) fn operation(parts: &Parts<'_>, m: &ArgMatches) -> Result<Change> {
    let key = name(m, "key", "<key>", "Operation key")?;
    let mut fields = description(m);
    if m.value_source("deprecated") == Some(ValueSource::CommandLine) {
        fields.push(("deprecated", m.get_flag("deprecated").to_string()));
    }
    for (flag, field) in [("tag", "tags"), ("alias", "aliases")] {
        if let Some(items) = m.get_many::<String>(flag) {
            let items = items.map(|s| quoted(s)).collect::<Vec<_>>();
            fields.push((field, format!("[{}]", items.join(","))));
        }
    }
    for option in ["input", "output", "examples"] {
        if let Some(arg) = m.get_one::<String>(option) {
            let raw = if option != "examples" && arg.starts_with("#/schemas/") {
                format!("{{\"$ref\":{}}}", quoted(arg))
            } else {
                read_value(arg, &format!("--{option}"))?.text().to_owned()
            };
            fields.push((option, raw));
        }
    }
    let mut change = add_entry(parts, &["operations"], &key, object(&fields)?, "operation")?;
    if !change.patch.is_empty() {
        change.summary.push_str(&format!(
            "\nhint: ob binding add {} <binding-key> --operation {} --source <source-key>",
            hint_document(parts.argument),
            text::shell(&key)
        ));
    }
    Ok(change)
}

pub(super) fn example(parts: &Parts<'_>, m: &ArgMatches) -> Result<Change> {
    let key = name(m, "key", "<key>", "Example key")?;
    let operation = name(m, "operation", "--operation", "Operation key or alias")?;
    let op = parts.operation(&operation)?;
    let mut fields = description(m);
    for side in ["input", "output"] {
        if let Some(arg) = m.get_one::<String>(side) {
            fields.push((
                side,
                read_value(arg, &format!("--{side}"))?.text().to_owned(),
            ));
        }
    }
    let mut change = add_entry(
        parts,
        &["operations", &op, "examples"],
        &key,
        object(&fields)?,
        "example",
    )?;
    if !change.patch.is_empty() {
        change
            .summary
            .push_str(&format!(" to {}", text::visible(&op)));
    }
    Ok(change)
}

fn description(m: &ArgMatches) -> Vec<(&'static str, String)> {
    m.get_one::<String>("description")
        .map(|text| ("description", quoted(text)))
        .into_iter()
        .collect()
}

fn object(fields: &[(&str, String)]) -> Result<JsonValue> {
    let mut raw = String::from("{");
    for (i, (name, value)) in fields.iter().enumerate() {
        if i > 0 {
            raw.push(',');
        }
        raw.push_str(&quoted(name));
        raw.push(':');
        raw.push_str(value);
    }
    raw.push('}');
    JsonValue::parse_owned_with_limits(raw.into_bytes(), openbindings::JsonLimits::default())
        .map_err(|error| Error::usage(format!("cannot admit the requested entry: {error}")))
}

fn pointer(segments: &[&str]) -> String {
    segments
        .iter()
        .fold(String::new(), |parent, key| path(&parent, key))
}

fn add_entry(
    parts: &Parts<'_>,
    map_path: &[&str],
    key: &str,
    entry: JsonValue,
    noun: &str,
) -> Result<Change> {
    let (map_name, parent_path) = map_path.split_last().expect("a part map has a name");
    let parent = parts
        .doc
        .value()
        .at(&pointer(parent_path))
        .filter(|value| value.members().is_some())
        .ok_or_else(|| Error::refused("the operation is not an object"))?;
    let map = add::entry_map(parent, map_name)?;
    let mut change = Change::new(parts.doc);
    let show = match parent_path {
        ["operations", op] => format!(
            "{} --example {}",
            add::show(parts, "operation", op),
            text::shell(key)
        ),
        _ => add::show(parts, noun, key),
    };
    if add::already_present(map, key, &entry, noun, &show)? {
        change.fields.push(("added", Json::Array(vec![])));
        change.fields.push(("locations", Json::Array(vec![])));
        return Ok(change);
    }

    let entry_path = [map_path, &[key]].concat();
    let (container, member, value, added_path) = if let Some(map) = map {
        (map, key, entry, entry_path.as_slice())
    } else {
        (
            parent,
            *map_name,
            object(&[(key, entry.text().into())])?,
            map_path,
        )
    };
    let crlf = parts
        .root()
        .text()
        .split_once('\n')
        .is_some_and(|(line, _)| line.ends_with('\r'));
    // As an operation's examples grow, reflow an operation already in ob's
    // layout. Preserve custom layout around the insertion in other documents.
    let format_path = if !parent_path.is_empty()
        && formatted(parts.doc, parent_path, parent, crlf).is_ok_and(|raw| raw == parent.text())
    {
        parent_path
    } else if container.is_empty() == Some(true) {
        // Expand the first member of an empty map in the same way as ob fmt.
        &added_path[..added_path.len() - 1]
    } else {
        added_path
    };
    let mut edits = ByteEdits::new(parts.doc);
    edits.append(container, Some(member), value.text())?;
    change.doc = layout_inserted(&edits.apply()?, format_path, crlf)?;
    let added = change
        .doc
        .value()
        .at(&pointer(&entry_path))
        .ok_or_else(|| Error::refused("cannot locate the new entry"))?;
    change.fields.push(("added", array([key])));
    change.fields.push((
        "locations",
        Json::Array(vec![location(change.doc.as_bytes(), added)]),
    ));
    let patch_path = pointer(added_path);
    let written = change
        .doc
        .value()
        .at(&patch_path)
        .ok_or_else(|| Error::refused("cannot locate the patch value"))?;
    change.record("add", &patch_path, Some(edit::exact_value(written)?));
    change.summary = format!("added {noun} {}", text::visible(key));
    Ok(change)
}

fn formatted(doc: &Document, segments: &[&str], value: JsonRef<'_>, crlf: bool) -> Result<String> {
    let loc = value.location();
    let bytes = doc.as_bytes();
    let column = text::column(bytes, &loc) - 1;
    let end = loc.byte_offset + value.text().len();
    let comma = bytes[end..].iter().find(|c| !c.is_ascii_whitespace()) == Some(&b',');
    let raw = crate::documents::fragment(value, segments, column, comma)?;
    Ok(if crlf { raw.replace('\n', "\r\n") } else { raw })
}

fn layout_inserted(doc: &Document, segments: &[&str], crlf: bool) -> Result<Document> {
    let value = doc
        .value()
        .at(&pointer(segments))
        .ok_or_else(|| Error::refused("cannot locate the inserted value"))?;
    let raw = formatted(doc, segments, value, crlf)?;
    if raw == value.text() {
        return Ok(doc.clone());
    }
    let mut edits = ByteEdits::new(doc);
    edits.replace(value, raw)?;
    edits.apply()
}
