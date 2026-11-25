use super::{
    Error, Result,
    edit::{Change, range, splice},
    inventory::Inventory,
    resource, schema_path,
};
use crate::{
    json::{self, Json},
    network::Fetched,
    text,
};
use openbindings::{Document, Edit, Evidence, JsonKind, JsonRef, JsonValue};
use std::collections::{HashMap, HashSet};

/// The most external schemas one run fetches. A closure is finite only when
/// its servers are; this stops an endless chain of references early.
pub(super) const MAX_FETCHES: usize = 100;

pub(super) fn plan(
    doc: &Document,
    obi: &str,
    requested: &[&str],
    mut fetch: impl FnMut(&str) -> Result<Fetched>,
) -> Result<Change> {
    let mut inventory = Inventory::read(doc)?;
    let selected = selection(&inventory, requested)?;
    let named: Vec<String> = inventory
        .uris
        .iter()
        .filter(|uri| requested.is_empty() || selected.contains(*uri))
        .cloned()
        .collect();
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
    let mut aliases = Vec::new();
    let mut keys = HashMap::<String, Vec<String>>::new();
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
        let uri = uri.clone();
        if fetched.len() == MAX_FETCHES {
            return Err(Error::refused(format!(
                "bundling stops at {MAX_FETCHES} external schemas, the most one run fetches, so nothing was written"
            ))
            .hint(format!(
                "name some of them to bundle fewer at a time: ob bundle {} '<uri>'...",
                text::document_argument(obi)
            )));
        }
        if !fetched.insert(uri.clone()) {
            return Err(Error::refused(format!(
                "the embedded schema did not resolve the reference to {}",
                text::visible(&uri)
            )));
        }
        let acquired = fetch(&uri).and_then(|response| {
            let served = resource::identity(&response.uri).unwrap_or(response.uri);
            identified(&response.bytes, &uri, &served)
        });
        let (schema, base) = match acquired {
            Ok(acquired) => acquired,
            Err(error) => {
                // Those whose copies reach the failed URI would fail again.
                let rest = named.iter().filter(|other| {
                    **other != uri
                        && !keys.get(*other).is_some_and(|keys| {
                            inventory
                                .dependencies(&change.doc, keys)
                                .contains(uri.as_str())
                        })
                });
                return Err(naming_the_rest(error, obi, rest));
            }
        };
        let Named { key, note } = unique_key(&change.doc, &uri);
        let first = added.len();
        if base == uri {
            embed(&mut change, &key, schema)?;
            summaries.push(format!("{} as schemas/{key}{note}", text::visible(&uri)));
            change.fetched.push((key.clone(), uri.clone()));
            added.push(key);
        } else {
            // The schema's base is the URI that served it. Embed it there, and
            // make the requested URI an alias that evaluates exactly as it does.
            embed(&mut change, &key, alias(&uri, &base)?)?;
            change.fetched.push((key.clone(), uri.clone()));
            added.push(key.clone());
            inventory = Inventory::read(&change.doc)?;
            let copy = if inventory.has_external(&base) {
                let Named { key: copy, note } = unique_key(&change.doc, &base);
                embed(&mut change, &copy, schema)?;
                change.fetched.push((copy.clone(), base.clone()));
                added.push(copy.clone());
                format!("as schemas/{copy}{note}")
            } else {
                "which the document contains".to_owned()
            };
            summaries.push(format!(
                "{} as schemas/{key}{note} (served from {}, {copy})",
                text::visible(&uri),
                text::visible(&base)
            ));
            aliases.push((key, uri.clone(), base));
        }
        keys.insert(uri, added[first..].to_vec());
        // A fetched copy can also declare other resource identities, including
        // one already on the worklist. Ask the SDK again before the next GET.
        inventory = Inventory::read(&change.doc)?;
    }
    for (key, uri, base) in &aliases {
        unaliased(&inventory, key, uri, base)?;
    }
    change.embedded = summaries;
    change.fields.push((
        "added",
        Json::Array(added.into_iter().map(Json::string).collect()),
    ));
    Ok(change)
}

/// Nothing is written, so every schema stays external. The hint names the
/// others, which bundle without the one that failed: those at a URL ob
/// fetches, since one at any other fails as it did (STYLE S6).
fn naming_the_rest<'a>(error: Error, obi: &str, rest: impl Iterator<Item = &'a String>) -> Error {
    let all: Vec<_> = rest.collect();
    let rest: Vec<_> = all
        .iter()
        .filter(|uri| crate::network::checked_url(uri).is_ok())
        .collect();
    if rest.is_empty() {
        return error;
    }
    let others = if rest.len() == all.len() {
        "the others without it"
    } else {
        "the others that ob fetches"
    };
    // A query can hold a secret; such a command is left for you to complete.
    let uris = if rest.iter().any(|uri| uri.contains('?')) {
        "'<uri>'...".to_owned()
    } else {
        rest.iter()
            .map(|uri| text::shell(uri))
            .collect::<Vec<_>>()
            .join(" ")
    };
    error.hint(format!(
        "ob bundle {} {uris} bundles {others}",
        text::document_argument(obi)
    ))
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

/// The fetched schema, identified, and its base URI: `uri` itself, or after a
/// redirect the URI that served it when the root declares no absolute `$id`
/// (RFC 3986 §5.1, which JSON Schema 2020-12 §9.1.1 follows).
fn identified(bytes: &[u8], uri: &str, served: &str) -> Result<(JsonValue, String)> {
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
        .map(|value| (value, uri.to_owned()))
        .map_err(|e| Error::refused(format!("cannot embed {shown} ({})", e.code())))?,
        JsonKind::Object => object_with_id(value, uri, served)?,
        _ => {
            return Err(Error::trouble(format!(
                "cannot read schema {shown}: a schema must be an object or a boolean"
            )));
        }
    };
    check_embeddable(&result.0, uri)?;
    Ok(result)
}

fn object_with_id(value: JsonValue, uri: &str, served: &str) -> Result<(JsonValue, String)> {
    let invalid_id = || {
        let from = if served == uri {
            String::new()
        } else {
            format!(" (served from {})", text::visible(served))
        };
        Error::refused(format!(
            "{}{from} declares an $id other than its URI, so nothing was written",
            text::visible(uri)
        ))
    };
    let Some(id) = value.get("$id") else {
        let doc = Document::from_json(value);
        let identified = insert(&doc, doc.value().view(), "$id", &json::quoted(served))?;
        return Ok((identified.value().clone(), served.to_owned()));
    };
    let id = id.as_str().ok_or_else(invalid_id)?;
    if let Some(absolute) = resource::identity(id) {
        return if absolute == uri {
            Ok((value, absolute))
        } else {
            Err(invalid_id())
        };
    }
    // A relative root identifier has a retrieval base only before embedding:
    // the URI that served it.
    let base = resource::resolve(served, id)
        .filter(|base| base == uri || base == served)
        .ok_or_else(invalid_id)?;
    let absolute = JsonValue::string(&base)
        .map_err(|_| Error::refused("schema identifier exceeds the SDK limit"))?;
    let identified = Document::from_json(value)
        .set("/$id", &absolute)
        .map_err(|e| Error::refused(e.to_string()))?;
    Ok((identified.value().clone(), base))
}

/// A resource that identifies `uri` and evaluates as `served` does: `$ref`
/// adds no validation or annotation result of its own, and no `$dynamicAnchor`.
fn alias(uri: &str, served: &str) -> Result<JsonValue> {
    JsonValue::parse(format!(
        r#"{{"$id":{},"$ref":{}}}"#,
        json::quoted(uri),
        json::quoted(served)
    ))
    .map_err(|e| {
        Error::refused(format!(
            "cannot embed {} ({})",
            text::visible(uri),
            e.code()
        ))
    })
}

/// An alias carries no fragment of the schema it refers to. A reference that
/// addresses part of the requested URI by pointer or plain name resolved
/// against the served copy before, and would identify nothing now.
fn unaliased(inventory: &Inventory, key: &str, uri: &str, served: &str) -> Result<()> {
    let sites: Vec<_> = inventory.failed_into(key).collect();
    if sites.is_empty() {
        return Ok(());
    }
    let mut error = Error::refused(format!(
        "{} redirects to {}, and an alias cannot carry a fragment to it, so nothing was written",
        text::visible(uri),
        text::visible(served)
    ));
    for site in sites {
        error.lines.push(format!(
            "  {} (at {})",
            json::quoted(site.reference.spelling.as_deref().unwrap_or("")),
            text::at(&site.reference.location.pointer)
        ));
    }
    Err(error.hint(format!(
        "point those references at {} instead, then bundle again",
        text::visible(served)
    )))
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

fn unique_key(doc: &Document, uri: &str) -> Named {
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
    let keys: Vec<&str> = doc
        .value()
        .get("schemas")
        .and_then(|map| map.members())
        .into_iter()
        .flatten()
        .filter_map(|m| m.name.as_str())
        .collect();
    // A key differing only in case from one the document has would read as
    // the same name to a person, and as the same symbol to many generators.
    let taken = |key: &str| keys.iter().any(|k| k.eq_ignore_ascii_case(key));
    let mut key = base.clone();
    let mut n = 2;
    while taken(&key) {
        key = format!("{base}-{n}");
        n += 1;
    }
    let cased = keys
        .iter()
        .find(|k| **k != base && k.eq_ignore_ascii_case(&base))
        .map(|k| (*k).to_owned());
    match cased {
        Some(other) => Named {
            key,
            note: format!(
                " (not {}, which differs only in case from {})",
                text::visible(&base),
                text::visible(&other)
            ),
        },
        None => Named {
            key,
            note: String::new(),
        },
    }
}

/// A key bundle chose, and why it is not the natural one when the reason is
/// one the summary should give.
struct Named {
    key: String,
    note: String,
}

/// Embed `value` under `key` through the writer every edit shares
/// (documents::write): the schema is written in ob's layout for its place,
/// every token as fetched, and a missing schemas map goes where ob's field
/// order puts it, so a formatted document stays formatted (e2e-newcomer).
fn embed(change: &mut Change, key: &str, value: JsonValue) -> Result<()> {
    if change.doc.value().get("schemas").is_none() {
        change.doc = crate::documents::write(
            &change.doc,
            &[("/schemas".to_owned(), Some(empty_object()))],
        )?;
        change.patch.push(Json::Object(vec![
            ("op", Json::string("add")),
            ("path", Json::string("/schemas")),
            ("value", Json::Object(vec![])),
        ]));
    }
    if change
        .doc
        .value()
        .get("schemas")
        .is_none_or(|map| map.members().is_none())
    {
        return Err(Error::refused(
            "cannot embed a schema: schemas is not an object",
        ));
    }
    change.doc = crate::documents::write(&change.doc, &[(schema_path(key), Some(value.clone()))])?;
    change.patch.push(Json::Object(vec![
        ("op", Json::string("add")),
        ("path", Json::string(schema_path(key))),
        ("value", Json::Indented(value)),
    ]));
    Ok(())
}

/// Insert a member after the schema's `$schema`, or first, leaving every
/// existing token in place. Match the object's line convention and indent
/// each line of the supplied value.
fn insert(doc: &Document, map: JsonRef<'_>, key: &str, value: &str) -> Result<Document> {
    let members = map
        .members()
        .ok_or_else(|| Error::refused("cannot embed a schema: schemas is not an object"))?;
    let sibling = members
        .into_iter()
        .find(|m| m.name.as_str() == Some("$schema"));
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
        return Err(Error::refused(crate::documents::past_limit()));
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
