use super::{
    Error, Result,
    edit::{Change, range, splice},
    inventory::Inventory,
    resource, schema_path,
};
use crate::{
    json::{self, Json},
    text,
};
use openbindings::{Document, Edit, Evidence, JsonKind, JsonRef, JsonValue};
use std::collections::HashSet;

pub(super) fn plan(
    doc: &Document,
    requested: &[&str],
    mut fetch: impl FnMut(&str) -> Result<Vec<u8>>,
) -> Result<Change> {
    let mut inventory = Inventory::read(doc)?;
    let selected = selection(&inventory, requested)?;
    if !inventory.uris.is_empty()
        && doc
            .value()
            .get("schemas")
            .is_some_and(|map| map.members().is_none())
    {
        return Err(Error::refused(
            "cannot embed a schema: schemas is not an object",
        ));
    }
    let mut change = Change::new(doc.clone());
    let mut added = Vec::new();
    let mut fetched = HashSet::new();
    let mut summaries = Vec::new();
    loop {
        let dependencies = if requested.is_empty() {
            HashSet::new()
        } else {
            inventory.dependencies(&change.doc, &added)
        };
        let Some(uri) = inventory.uris.iter().find(|uri| {
            requested.is_empty() || selected.contains(*uri) || dependencies.contains(&uri.as_str())
        }) else {
            break;
        };
        if !fetched.insert(uri.clone()) {
            return Err(Error::refused(format!(
                "the embedded schema did not resolve the reference to {}",
                text::visible(uri)
            )));
        }
        let bytes = fetch(uri)?;
        let schema = identified(&bytes, uri)?;
        let key = unique_key(&change.doc, uri);
        embed(&mut change, &key, schema)?;
        summaries.push(format!("{} as schemas/{key}", text::visible(uri)));
        added.push(key);
        // A fetched copy can also declare other resource identities, including
        // one already on the worklist. Ask the SDK again before the next GET.
        inventory = Inventory::read(&change.doc)?;
    }
    if !added.is_empty() {
        change.summary = format!("embedded {}", summaries.join(", "));
    }
    change.fields.push((
        "added",
        Json::Array(added.into_iter().map(Json::string).collect()),
    ));
    Ok(change)
}

fn selection(inventory: &Inventory, requested: &[&str]) -> Result<HashSet<String>> {
    requested
        .iter()
        .map(|uri| {
            resource::identity(uri)
                .filter(|id| inventory.has_external(id))
                .ok_or_else(|| {
                    let label = fluent_uri::Uri::parse(*uri)
                        .ok()
                        .filter(|url| url.authority().is_none_or(|a| a.userinfo().is_none()))
                        .map(|_| json::quoted(uri))
                        .unwrap_or_else(|| "the supplied URI".into());
                    Error::trouble(format!(
                        "{label} is not an external schema the document references"
                    ))
                })
        })
        .collect()
}

fn identified(bytes: &[u8], uri: &str) -> Result<JsonValue> {
    let shown = text::visible(uri);
    let value = JsonValue::parse(bytes)
        .map_err(|e| Error::trouble(format!("cannot read schema {shown} ({})", e.code())))?;
    if value.has_duplicate_names() {
        return Err(Error::trouble(format!(
            "cannot read schema {shown}: a member name is repeated"
        )));
    }
    let result = match value.kind() {
        // Boolean resources cannot carry $id. Their identified equivalent has
        // no new reference and the same validation and annotation results.
        JsonKind::Boolean => JsonValue::parse(format!(
            r#"{{"$id":{},"allOf":[{}]}}"#,
            json::quoted(uri),
            value.text()
        ))
        .map_err(|e| Error::refused(format!("cannot embed {shown} ({})", e.code())))?,
        JsonKind::Object => object_with_id(value, uri)?,
        _ => {
            return Err(Error::trouble(format!(
                "cannot read schema {shown}: a schema must be an object or a boolean"
            )));
        }
    };
    check_embeddable(&result, uri)?;
    Ok(result)
}

fn object_with_id(value: JsonValue, uri: &str) -> Result<JsonValue> {
    let invalid_id = || {
        Error::refused(format!(
            "{} declares an $id other than its URI, so nothing was written",
            text::visible(uri)
        ))
    };
    let Some(id) = value.get("$id") else {
        let doc = Document::from_json(value);
        return Ok(insert(
            &doc,
            doc.value().view(),
            "$id",
            &json::quoted(uri),
            Position::AfterDialect,
        )?
        .value()
        .clone());
    };
    let id = id.as_str().ok_or_else(invalid_id)?;
    if let Some(absolute) = resource::identity(id) {
        return if absolute == uri {
            Ok(value)
        } else {
            Err(invalid_id())
        };
    }
    // A relative root identifier has a retrieval base only before embedding.
    if resource::resolve(uri, id).as_deref() != Some(uri) {
        return Err(invalid_id());
    }
    let absolute = JsonValue::string(uri)
        .map_err(|_| Error::refused("schema identifier exceeds the SDK limit"))?;
    Ok(Document::from_json(value)
        .set("/$id", &absolute)
        .map_err(|e| Error::refused(e.to_string()))?
        .value()
        .clone())
}

fn check_embeddable(result: &JsonValue, uri: &str) -> Result<()> {
    let shown = text::visible(uri);
    // Check the dialect at every actual schema position (and nowhere opaque),
    // even for a draft which already violates OBI-09.
    let isolated = Document::new()
        .edit(&[Edit::set(&["schemas"], empty_object())])
        .and_then(|doc| doc.edit(&[Edit::set(&["schemas", "resource"], result.clone())]))
        .map_err(|e| Error::refused(format!("cannot embed {shown}: {e}")))?;
    let checked = isolated
        .validate()
        .map_err(|_| Error::refused("cannot check the fetched schema"))?;
    if checked.report().evidence.get("OBI-01") != Some(&Evidence::Met) {
        return Err(Error::refused(format!(
            "embedding {shown} would violate OBI-01, so nothing was written"
        )));
    }
    if checked.report().evidence.get("OBI-09") == Some(&Evidence::Violated) {
        return Err(Error::refused(format!(
            "{shown} declares a $schema other than JSON Schema 2020-12 (OBI-09), so nothing was written"
        )));
    }
    Ok(())
}

fn empty_object() -> JsonValue {
    JsonValue::parse("{}").expect("constant JSON object")
}

fn unique_key(doc: &Document, uri: &str) -> String {
    let url = fluent_uri::Uri::parse(uri).ok();
    let segment = url
        .as_ref()
        .and_then(|u| u.path().as_str().rsplit('/').next())
        .unwrap_or("");
    let stem = segment.strip_suffix(".json").unwrap_or(segment);
    let mut base: String = stem
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || "_.-".contains(c) {
                c
            } else {
                '-'
            }
        })
        .collect();
    if base.is_empty() {
        base.push_str("schema");
    }
    if !openbindings::is_valid_name(&base) {
        base.insert_str(0, "schema-");
    }
    let schemas = doc.value().get("schemas");
    let mut key = base.clone();
    let mut n = 2;
    while schemas.and_then(|map| map.get(&key)).is_some() {
        key = format!("{base}-{n}");
        n += 1;
    }
    key
}

fn embed(change: &mut Change, key: &str, value: JsonValue) -> Result<()> {
    if change.doc.value().get("schemas").is_none() {
        change.doc = insert(
            &change.doc,
            change.doc.value().view(),
            "schemas",
            "{}",
            Position::Last,
        )?;
        change.patch.push(Json::Object(vec![
            ("op", Json::string("add")),
            ("path", Json::string("/schemas")),
            ("value", Json::Object(vec![])),
        ]));
    }
    let map = change
        .doc
        .value()
        .get("schemas")
        .ok_or_else(|| Error::refused("cannot locate the schemas map"))?;
    change.doc = insert(&change.doc, map, key, value.text(), Position::Last)?;
    change.patch.push(Json::Object(vec![
        ("op", Json::string("add")),
        ("path", Json::string(schema_path(key))),
        ("value", Json::Exact(value)),
    ]));
    Ok(())
}

enum Position {
    Last,
    AfterDialect,
}

/// Insert next to a sibling, leaving every existing token in place. Match
/// the object's line convention and indent each line of the supplied value.
fn insert(
    doc: &Document,
    map: JsonRef<'_>,
    key: &str,
    value: &str,
    position: Position,
) -> Result<Document> {
    let members = map
        .members()
        .ok_or_else(|| Error::refused("cannot embed a schema: schemas is not an object"))?;
    let sibling = match position {
        Position::Last => members.last(),
        Position::AfterDialect => members
            .into_iter()
            .find(|m| m.name.as_str() == Some("$schema")),
    };
    let first = map.members().and_then(|mut m| m.next());
    let src = std::str::from_utf8(doc.as_bytes())
        .map_err(|_| Error::trouble("cannot read schema text"))?;
    let offset = sibling.map_or_else(|| range(map).start + 1, |m| range(m.value).end);
    let map_indent = line_indent(src, range(map).start);
    let first_line = first.map(|m| range(m.name).start);
    let multiline = first_line.map_or_else(
        || src.contains('\n'),
        |start| src[range(map).start..start].contains('\n'),
    );
    let newline = if src.contains("\r\n") { "\r\n" } else { "\n" };
    let indent = if !multiline {
        String::new()
    } else if let Some(start) = first_line {
        line_indent(src, start).to_owned()
    } else {
        format!("{map_indent}  ")
    };
    let colon = first
        .map(|m| &src[range(m.name).end..range(m.value).start])
        .filter(|s| !s.contains(['\n', '\r']))
        .unwrap_or(if multiline { ": " } else { ":" });
    let sep = if multiline {
        format!("{newline}{indent}")
    } else {
        String::new()
    };
    let mut added = String::new();
    if sibling.is_some() {
        added.push(',');
    }
    added.push_str(&sep);
    added.push_str(&json::quoted(key));
    added.push_str(colon);
    append_value(
        &mut added,
        value,
        &indent,
        doc.limits().max_bytes.saturating_sub(doc.as_bytes().len()),
    )?;
    if sibling.is_none() && first.is_some() {
        added.push(',');
    }
    if first.is_none() && multiline && !map.text().contains('\n') {
        added.push_str(newline);
        added.push_str(map_indent);
    }
    splice(doc, vec![(offset..offset, added)])
}

/// Bound the added indentation before allocating it, especially for large
/// schemas inserted into a deeply indented or unusually spaced document.
fn append_value(added: &mut String, value: &str, indent: &str, budget: usize) -> Result<()> {
    let extra = value
        .bytes()
        .filter(|&b| b == b'\n')
        .count()
        .saturating_mul(indent.len());
    if added
        .len()
        .saturating_add(extra)
        .saturating_add(value.len())
        > budget
    {
        return Err(Error::refused(
            "the embedded schema would exceed the document byte limit",
        ));
    }
    let mut lines = value.split_inclusive('\n');
    added.push_str(lines.next().unwrap_or_default());
    for line in lines {
        added.push_str(indent);
        added.push_str(line);
    }
    Ok(())
}

fn line_indent(src: &str, offset: usize) -> &str {
    let line = src[..offset].rsplit('\n').next().unwrap_or_default();
    &line[..line.len() - line.trim_start_matches([' ', '\t']).len()]
}

#[cfg(test)]
mod tests;
