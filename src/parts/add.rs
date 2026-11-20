//! Plan a one-entry add, including the absent-map case where a patch adding
//! just the leaf would have no parent. The shared edit finisher runs the guard.
use super::*;
use crate::{documents, json::quoted};
use edit::{ByteEdits, Change};
use openbindings::JsonValue;

pub(super) fn target_map<'a>(root: JsonRef<'a>, name: &str) -> Result<Option<JsonRef<'a>>> {
    let map = root.get(name);
    if map.is_some_and(|value| value.members().is_none()) {
        return Err(Error::refused(format!("{name} is not an object")));
    }
    Ok(map)
}

/// A retry succeeds on an identical entry and cannot overwrite a different one.
pub(super) fn already_present(
    map: Option<JsonRef<'_>>,
    key: &str,
    noun: &str,
    value: &JsonValue,
) -> Result<bool> {
    let Some(existing) = map.and_then(|m| m.get(key)) else {
        return Ok(false);
    };
    if existing.to_owned().semantic_eq(value) == Some(true) {
        return Ok(true);
    }
    Err(Error::refused(format!(
        "{} already names a different {noun}; nothing was written",
        quoted(key)
    )))
}

pub(super) fn entry(
    parts: &Parts<'_>,
    map: &'static str,
    noun: &str,
    key: &str,
    value: &JsonValue,
) -> Result<Change> {
    let parent = target_map(parts.root(), map)?;
    let mut change = Change::new(parts.doc);
    if already_present(parent, key, noun, value)? {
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
