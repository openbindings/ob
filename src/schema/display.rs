use super::{
    Result,
    inventory::{Inventory, Site},
    schema_member,
};
use crate::{obi::Loaded, text};
use openbindings::{Document, JsonKind, JsonRef};
use std::io::{self, Write};

fn schema_shape(value: JsonRef<'_>) -> bool {
    matches!(value.kind(), JsonKind::Object | JsonKind::Boolean)
        && value.get("$id").is_none_or(|id| id.as_str().is_some())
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

fn pointers<'a>(sites: impl Iterator<Item = &'a Site>) -> Vec<String> {
    sites
        .map(|s| text::at(&s.reference.location.pointer))
        .collect()
}

/// A label and its values, stacked under the value column; `none` when it
/// has none (STYLE S9).
fn field(out: &mut impl Write, name: &str, rows: &[String], width: usize) -> io::Result<()> {
    let Some((first, rest)) = rows.split_first() else {
        return writeln!(out, "{name:width$}none");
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
        field(&mut out, "Referenced at", &pointers(refs.named(key)), 16)?;
        writeln!(out)?;
        // Shown as every show view shows a JSON value (STYLE S9); -F json
        // prints it as stored.
        writeln!(out, "{}", crate::documents::show_value(schema, 0, 0))?;
        return Ok(());
    }
    writeln!(out, "{}", stored(doc, schema))?;
    Ok(())
}
