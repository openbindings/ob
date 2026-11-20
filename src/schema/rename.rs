use super::{
    Error, Result,
    edit::{Change, range, splice},
    inventory::{Inventory, location},
    schema_member, schema_path,
};
use crate::{
    json::{self, Json},
    obi::Loaded,
    text,
};
use openbindings::{Document, JsonValue, is_valid_name};
use std::ops::Range;

pub(super) fn plan(loaded: &Loaded, doc: &Document, old: &str, new: &str) -> Result<Change> {
    let member = schema_member(loaded, doc, old)?;
    let mut change = Change::new(doc.clone());
    if old == new {
        change.fields.extend([
            ("renamed", Json::Array(vec![])),
            ("updated", Json::Array(vec![])),
        ]);
        return Ok(change);
    }
    if !is_valid_name(new) {
        return Err(Error::refused(format!(
            "{} is not a valid schema key (OBI-04)",
            json::quoted(new)
        )));
    }
    if doc
        .value()
        .get("schemas")
        .and_then(|m| m.get(new))
        .is_some()
    {
        return Err(Error::refused(format!(
            "schema {} already exists",
            json::quoted(new)
        )));
    }

    let refs = Inventory::read(doc)?;
    let mut edits = vec![(range(member.name), json::quoted(new))];
    let mut updated = Vec::new();
    for site in refs
        .named(old)
        .filter(|s| s.reference.resource_root.is_none())
    {
        let spelling = site.reference.spelling.as_deref().unwrap_or_default();
        // The SDK has already identified the target. Only a pointer actually
        // spells the map key. Anchors and absolute URIs survive the rename.
        let Some(key) = key_span(spelling) else {
            continue;
        };
        let token = doc
            .value()
            .at_pointer(&site.reference.location.pointer)
            .ok_or_else(|| Error::refused("cannot locate a reference to rename"))?;
        let raw = raw_span(token.text(), spelling, key)
            .ok_or_else(|| Error::refused("cannot locate the schema key in its reference token"))?;
        let start = site.place.offset;
        edits.push((start + raw.start..start + raw.end, new.to_owned()));
        let mut replacement = token.text().to_owned();
        replacement.replace_range(raw, new);
        let value = JsonValue::parse(replacement).map_err(|e| {
            Error::refused(format!("cannot admit the updated reference ({})", e.code()))
        })?;
        change.patch.push(Json::Object(vec![
            ("op", Json::string("replace")),
            ("path", Json::string(site.pointer())),
            ("value", Json::Exact(value)),
        ]));
        updated.push(location(&site.place));
    }
    // Reference operations precede move, including those inside the renamed
    // schema. Their paths and locations therefore use the original snapshot.
    change.patch.push(Json::Object(vec![
        ("op", Json::string("move")),
        ("from", Json::string(schema_path(old))),
        ("path", Json::string(schema_path(new))),
    ]));
    change.doc = splice(doc, edits)?;
    let n = updated.len();
    change.summary = format!(
        "renamed schema {} to {}; updated {n} reference{}",
        text::visible(old),
        text::visible(new),
        if n == 1 { "" } else { "s" }
    );
    change.fields.extend([
        (
            "renamed",
            Json::Array(vec![Json::string(old), Json::string(new)]),
        ),
        ("updated", Json::Array(updated)),
    ]);
    change.renamed = Some((old.into(), new.into()));
    Ok(change)
}

/// Locate the second pointer token in a *resolved* document-fragment spelling.
/// Both literal and percent-encoded slashes delimit tokens after URI decoding.
fn key_span(spelling: &str) -> Option<Range<usize>> {
    let fragment = spelling.strip_prefix('#')?.as_bytes();
    let mut slash = 0;
    let mut start = None;
    let mut i = 0;
    while i < fragment.len() {
        let (byte, width) = if fragment[i] == b'%' {
            let hex = std::str::from_utf8(fragment.get(i + 1..i + 3)?).ok()?;
            (u8::from_str_radix(hex, 16).ok()?, 3)
        } else {
            (fragment[i], 1)
        };
        if i == 0 && byte != b'/' {
            return None;
        }
        if byte == b'/' {
            slash += 1;
            if slash == 2 {
                start = Some(1 + i + width);
            }
            if slash == 3 {
                return Some(start?..1 + i);
            }
        }
        i += width;
    }
    Some(start?..spelling.len())
}

/// Translate decoded string offsets into the original JSON token. Unchanged
/// JSON escapes and percent escapes outside the key must remain byte-exact.
fn raw_span(token: &str, decoded: &str, span: Range<usize>) -> Option<Range<usize>> {
    let mut raw = 1;
    let mut start = None;
    for (i, c) in decoded
        .char_indices()
        .chain(std::iter::once((decoded.len(), '\0')))
    {
        if i == span.start {
            start = Some(raw);
        }
        if i == span.end {
            return Some(start?..raw);
        }
        raw += match token.as_bytes().get(raw)? {
            b'\\' if token.as_bytes().get(raw + 1) == Some(&b'u') => 6 * c.len_utf16(),
            b'\\' => 2,
            _ => c.len_utf8(),
        };
    }
    None
}
