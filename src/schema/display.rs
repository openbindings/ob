use super::{Result, schema_member};
use crate::{
    obi::Loaded,
    output::{Warnings, display},
    text,
};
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

/// Where the document references the named schema `key`, in document order,
/// for its `Referenced at` row, which says where those known may not be all;
/// and the warning that says why (R3).
fn referenced_at(doc: &Document, key: &str) -> (Vec<String>, Option<crate::output::Warning>) {
    let (references, warning) = super::known_references(doc);
    let mut sites: Vec<_> = references
        .iter()
        .filter(|reference| super::reached(reference).as_deref() == Some(key))
        .map(|reference| &reference.location.pointer)
        .collect();
    // Ordering needs only the start of each token in the same document.
    sites.sort_by_cached_key(|pointer| {
        doc.value()
            .at_pointer(pointer)
            .map(|node| text::offset(doc.as_bytes(), node.text()))
    });
    let mut rows: Vec<String> = sites.into_iter().map(text::at).collect();
    if warning.is_some() {
        let unknown = if rows.is_empty() {
            "not known"
        } else {
            "others not known"
        };
        rows.push(unknown.to_owned());
    }
    (rows, warning)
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
    warnings: &Warnings,
) -> Result<()> {
    let schema = schema_member(loaded, doc, key)?.value;
    if !as_json {
        let referenced = schema_shape(schema).then(|| referenced_at(doc, key));
        if let Some((_, Some(warning))) = &referenced {
            warnings.warn(warning.clone());
        }
        writeln!(out, "{}\n", text::visible(key))?;
        let Some((referenced, _)) = referenced else {
            writeln!(out, "{}", unreadable_text(loaded, schema))?;
            return Ok(());
        };
        if let Some(id) = schema.get("$id").and_then(|v| v.as_str()) {
            writeln!(out, "{:16}{}", "$id", text::visible(id))?;
        }
        field(&mut out, "Referenced at", &referenced, 16)?;
        writeln!(out)?;
        // Shown as every show view shows a JSON value (STYLE S9); -F json
        // prints it as stored.
        writeln!(out, "{}", crate::documents::show_value(schema, 0, 0))?;
        return Ok(());
    }
    let value = stored(doc, schema) + "\n";
    Ok(display(&mut out, value, warnings)?)
}
