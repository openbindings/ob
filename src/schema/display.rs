use super::{
    Result,
    inventory::{Inventory, Site, location, original_location},
    schema_member,
};
use crate::{
    json::{self, Json},
    obi::Loaded,
    text,
};
use openbindings::{Document, JsonKind, JsonRef};
use std::io::{self, Write};

fn schema_shape(value: JsonRef<'_>) -> bool {
    matches!(value.kind(), JsonKind::Object | JsonKind::Boolean)
        && value.get("$id").is_none_or(|id| id.as_str().is_some())
}

fn unreadable(doc: &Document, value: JsonRef<'_>, key: Option<JsonRef<'_>>) -> Json {
    let mut row = Vec::new();
    if let Some(key) = key {
        row.push(("key", Json::Exact(key.to_owned())));
    }
    row.push(("unreadable", Json::Bool(true)));
    row.push(("location", original_location(doc, value.location())));
    Json::Object(row)
}

fn unreadable_text(loaded: &Loaded, value: JsonRef<'_>) -> String {
    let at = value.location();
    let path = at.pointer.as_ref().map(text::at).unwrap_or_default();
    format!(
        "unreadable: {}:{}:{} (at {path})",
        text::visible(&loaded.name),
        at.line,
        text::column(&loaded.text, &at)
    )
}

fn locations<'a>(sites: impl Iterator<Item = &'a Site>) -> Json {
    Json::Array(sites.map(|s| location(&s.place)).collect())
}

fn list_json(doc: &Document, refs: &Inventory) -> Json {
    let schemas = match doc.value().get("schemas") {
        None => Json::Array(vec![]),
        Some(map) => match map.members() {
            None => unreadable(doc, map, None),
            Some(members) => Json::Array(
                members
                    .map(|m| {
                        let key = m.name.as_str().unwrap_or_default();
                        if !schema_shape(m.value) {
                            return unreadable(doc, m.value, Some(m.name));
                        }
                        let mut row = vec![("key", Json::Exact(m.name.to_owned()))];
                        if let Some(id) = m.value.get("$id") {
                            row.push(("id", Json::Exact(id.to_owned())));
                        }
                        row.push(("references", locations(refs.named(key))));
                        Json::Object(row)
                    })
                    .collect(),
            ),
        },
    };
    let external = refs
        .uris
        .iter()
        .map(|uri| {
            Json::Object(vec![
                ("uri", Json::string(uri)),
                ("references", locations(refs.external(uri))),
            ])
        })
        .collect();
    Json::Object(vec![
        ("formatVersion", Json::Number(1)),
        ("schemas", schemas),
        ("external", Json::Array(external)),
    ])
}

pub(super) fn list(loaded: &Loaded, doc: &Document, as_json: bool) -> Result<()> {
    let refs = Inventory::read(doc)?;
    let mut out = io::stdout().lock();
    if as_json {
        return Ok(json::write(&mut out, &list_json(doc, &refs))?);
    }
    let mut schemas = Vec::new();
    if let Some(map) = doc.value().get("schemas") {
        if let Some(members) = map.members() {
            for member in members {
                let key = member.name.as_str().unwrap_or_default();
                let mut name = text::visible(key).into_owned();
                let lines = if schema_shape(member.value) {
                    if let Some(id) = member.value.get("$id").and_then(|v| v.as_str()) {
                        name.push_str(&format!(" ($id: {})", text::visible(id)));
                    }
                    pointers(refs.named(key))
                } else {
                    vec![unreadable_text(loaded, member.value)]
                };
                schemas.push((name, lines));
            }
        } else {
            schemas.push(("schemas".to_owned(), vec![unreadable_text(loaded, map)]));
        }
    }
    // An empty list is its header row alone, as every list prints it; the
    // header uses the report's word, key, as every part list does (STYLE S8).
    table(&mut out, "KEY", &schemas)?;
    if !refs.uris.is_empty() {
        writeln!(out)?;
        let rows = refs
            .uris
            .iter()
            .map(|uri| {
                (
                    text::visible(uri).into_owned(),
                    pointers(refs.external(uri)),
                )
            })
            .collect::<Vec<_>>();
        table(&mut out, "EXTERNAL", &rows)?;
    }
    Ok(())
}

fn pointers<'a>(sites: impl Iterator<Item = &'a Site>) -> Vec<String> {
    sites
        .map(|s| text::at(&s.reference.location.pointer))
        .collect()
}

fn table(out: &mut impl Write, header: &str, rows: &[(String, Vec<String>)]) -> io::Result<()> {
    let header = [header.to_owned(), "REFERENCED AT".to_owned()];
    let mut widths = vec![header[0].len(), 0];
    for (name, _) in rows {
        crate::output::measure(&mut widths, std::slice::from_ref(name));
    }
    writeln!(out, "{}", crate::output::row(&header, &widths))?;
    for (name, pointers) in rows {
        field(out, name, pointers, widths[0] + 3, "-")?;
    }
    Ok(())
}

/// A label and its values, stacked under the value column; `empty` when it
/// has none: `-` in a table, `none` in a show view (STYLE S8, S9).
fn field(
    out: &mut impl Write,
    name: &str,
    rows: &[String],
    width: usize,
    empty: &str,
) -> io::Result<()> {
    let Some((first, rest)) = rows.split_first() else {
        return writeln!(out, "{name:width$}{empty}");
    };
    writeln!(out, "{name:width$}{first}")?;
    for line in rest {
        writeln!(out, "{:width$}{line}", "")?;
    }
    Ok(())
}

/// Remove only the surrounding document's indentation. All tokens, internal
/// whitespace, line endings and escapes retain their authored spelling.
fn stored(doc: &Document, value: JsonRef<'_>) -> String {
    let offset = value.location().byte_offset;
    let prefix = &doc.as_bytes()[..offset];
    let line = prefix.rsplit(|&b| b == b'\n').next().unwrap_or_default();
    let n = line
        .iter()
        .take_while(|&&b| b == b' ' || b == b'\t')
        .count();
    let mut common = n;
    for part in value
        .text()
        .lines()
        .skip(1)
        .filter(|part| !part.trim().is_empty())
    {
        common = line[..common]
            .iter()
            .zip(part.as_bytes())
            .take_while(|(a, b)| a == b)
            .count();
        if common == 0 {
            break;
        }
    }
    let indent = std::str::from_utf8(&line[..common]).unwrap_or("");
    let mut lines = value.text().split_inclusive('\n');
    let mut result = String::from(lines.next().unwrap_or(""));
    for line in lines {
        result.push_str(line.strip_prefix(indent).unwrap_or(line));
    }
    result
}

pub(super) fn show(
    loaded: &Loaded,
    doc: &Document,
    key: &str,
    as_json: bool,
    mut out: impl Write,
) -> Result<()> {
    let schema = schema_member(loaded, doc, key)?.value;
    if !as_json {
        // Read before the first line, so a run that fails prints nothing on
        // standard output (STYLE S1).
        let refs = schema_shape(schema)
            .then(|| Inventory::read(doc))
            .transpose()?;
        writeln!(out, "{}\n", text::visible(key))?;
        let Some(refs) = refs else {
            writeln!(out, "{}", unreadable_text(loaded, schema))?;
            return Ok(());
        };
        if let Some(id) = schema.get("$id").and_then(|v| v.as_str()) {
            writeln!(out, "{:16}{}", "$id", text::visible(id))?;
        }
        field(
            &mut out,
            "Referenced at",
            &pointers(refs.named(key)),
            16,
            "none",
        )?;
        writeln!(out)?;
        // Shown as every show view shows a JSON value (STYLE S9); -F json
        // prints it as stored.
        writeln!(out, "{}", crate::documents::show_value(schema, 0, 0))?;
        return Ok(());
    }
    writeln!(out, "{}", stored(doc, schema))?;
    Ok(())
}
