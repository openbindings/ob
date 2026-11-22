//! Author operations and their named examples with the same guarded edit as binding add.
use super::*;
use add::{answer, read_operation_value, read_value};
use clap::parser::ValueSource;
use edit::Change;
use json::quoted;
use openbindings::JsonValue;
use std::io::IsTerminal;

fn name(parts: &Parts<'_>, m: &ArgMatches, id: &str, option: &str, label: &str) -> Result<String> {
    if let Some(value) = m.get_one::<String>(id) {
        return Ok(value.clone());
    }
    // syntax::validate already rejects missing names with --yes or a stdin operand.
    if !io::stdin().is_terminal() || !io::stderr().is_terminal() {
        return Err(add::without_terminal(parts, option));
    }
    answer(
        &mut io::stdin().lock(),
        &mut io::stderr().lock(),
        label,
        "name",
    )
}

pub(super) fn operation(parts: &Parts<'_>, m: &ArgMatches) -> Result<Change> {
    let key = name(parts, m, "key", "<key>", "Operation key")?;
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
    collisions(parts, &key, m)?;
    let mut change = add_entry(parts, &["operations"], &key, object(&fields)?, "operation")?;
    if !change.patch.is_empty() {
        change.hints = next_steps(parts, &change, &key, m);
    }
    Ok(change)
}

/// A new name another operation already has, refused before anything is
/// written in the words rename uses, naming whose it is (e2e2-newcomer),
/// where the guard would refuse it: in a document that meets OBI-05.
fn collisions(parts: &Parts<'_>, key: &str, m: &ArgMatches) -> Result<()> {
    if parts.loaded.validation.report().evidence.get("OBI-05") != Some(&openbindings::Evidence::Met)
    {
        return Ok(());
    }
    let aliases = m.get_many::<String>("alias").into_iter().flatten();
    for name in std::iter::once(key).chain(aliases.map(String::as_str)) {
        let Some(other) = parts.identifying(name).find(|other| *other != key) else {
            continue;
        };
        return Err(Error::refused(if other == name {
            format!(
                "{} already names another operation (OBI-05); nothing was written",
                text::visible(name)
            )
        } else {
            format!(
                "{} is already an alias of {} (OBI-05); nothing was written",
                text::visible(name),
                text::visible(other)
            )
        }));
    }
    Ok(())
}

/// The next steps after an operation is added (STYLE S6), unless the
/// document already binds it, or a dependency already consumes it, which
/// needs no binding (e2e2-provider). A document uses an operation in two
/// ways (§5.3, §5.4), so both are given, as J8 gives two remedies: a
/// binding realizes it, through the document's only source when it has
/// one, and once it has a source at all; a dependency consumes it
/// (e2e3-provider F9, e2e3-newcomer F6, e2e3-dogfood F9). Each command runs
/// as printed once its placeholders are filled, without a terminal too:
/// `--kind` and `--data` are what source add and binding add would
/// otherwise ask for (STYLE S6).
fn next_steps(parts: &Parts<'_>, change: &Change, key: &str, m: &ArgMatches) -> Vec<String> {
    let names: Vec<&str> = std::iter::once(key)
        .chain(
            m.get_many::<String>("alias")
                .into_iter()
                .flatten()
                .map(String::as_str),
        )
        .collect();
    let naming = |map: &str| {
        members(change.doc.value().view().get(map))
            .find(|(_, entry)| field(*entry, "operation").is_some_and(|name| names.contains(&name)))
            .map(|(entry, _)| entry)
    };
    if naming("bindings").is_some() {
        return vec![];
    }
    if let Some(dependency) = naming("dependencies") {
        return vec![format!(
            "dependency {} consumes {}, so it needs no binding unless this document serves it too",
            text::visible(dependency),
            text::visible(key)
        )];
    }
    let document = hint_document(parts.argument);
    let operation = text::shell(key);
    let sources: Vec<_> = parts.entries("sources").map(|(source, _)| source).collect();
    let realize = match sources.as_slice() {
        [] => format!(
            "add a source to realize it through: ob source add {document} <source-key> --kind <kind> --data <data>"
        ),
        [source] => format!(
            "realize it: ob binding add {document} <binding-key> --operation {operation} --source {} --data <data>",
            text::shell(source)
        ),
        _ => format!(
            "realize it: ob binding add {document} <binding-key> --operation {operation} --source <source-key> --data <data>"
        ),
    };
    vec![
        realize,
        format!(
            "or consume it: ob dependency add {document} <dependency-key> --operation {operation}"
        ),
    ]
}

pub(super) fn example(parts: &Parts<'_>, m: &ArgMatches) -> Result<Change> {
    let key = name(parts, m, "key", "<key>", "Example key")?;
    let operation = name(
        parts,
        m,
        "operation",
        "--operation",
        "Operation key or alias",
    )?;
    let op = parts.operation(&operation)?;
    let mut fields = description(m);
    for side in ["input", "output"] {
        if let Some(arg) = m.get_one::<String>(side) {
            fields.push((
                side,
                read_operation_value(arg, &format!("--{side}"))?
                    .text()
                    .to_owned(),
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
    add::grammar(parts, key)?;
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
    // The writer every edit command shares (documents::write) lays the entry
    // out where it goes, adds a missing map holding it, and lays an operation
    // already in ob's layout out again as its examples grow.
    let (added_path, value) = if map.is_some() {
        (entry_path.as_slice(), entry)
    } else {
        (map_path, object(&[(key, entry.text().into())])?)
    };
    change.doc = crate::documents::write(parts.doc, &[(pointer(added_path), Some(value))])?;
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
