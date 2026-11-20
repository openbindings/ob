use super::*;
use edit::{ByteEdits, Change, remap};
use openbindings::{
    Document, Edit, Reference, ReferenceReport, ReferenceResolution, is_valid_name,
};
use percent_encoding::percent_decode_str;

fn primary<'a>(p: &Parts<'_>, m: &'a ArgMatches, action: &str) -> Result<&'a str> {
    let name = arg(m, "name");
    let key = p.operation(name)?;
    if key == name {
        return Ok(name);
    }
    Err(Error::refused(format!(
        "{} is an alias of {}; {action} takes an operation's key\nhint: {}",
        text::visible(name),
        text::visible(&key),
        again(p, m, action, &key, None)
    )))
}

/// The command a hint repeats for the operation `key`, with the options
/// given and `also`.
fn again(p: &Parts<'_>, m: &ArgMatches, action: &str, key: &str, also: Option<&str>) -> String {
    let new = m
        .try_get_one::<String>("new-name")
        .ok()
        .flatten()
        .map(|n| format!(" {}", text::shell(n)))
        .unwrap_or_default();
    let mut options = String::new();
    for option in ["keep-alias", "cascade", "dry-run"] {
        if also == Some(option)
            || m.try_get_one::<bool>(option).ok().flatten().copied() == Some(true)
        {
            options.push_str(&format!(" --{option}"));
        }
    }
    if arg(m, "format") == "json" {
        options.push_str(" -F json");
    }
    format!(
        "ob operation {action} {} {}{new}{options}",
        hint_document(p.argument),
        text::shell(key)
    )
}

fn references(d: &Document) -> Result<Vec<Reference>> {
    match d.references() {
        ReferenceReport::Complete { references } => Ok(references),
        ReferenceReport::Incomplete { limitation, .. } => Err(Error::refused(format!(
            "cannot inspect every schema reference: {}; nothing was written",
            limitation.code
        ))),
    }
}

// Only a pointer in the document resource encodes the operation key. Plain
// names and URI references to a contained $id retain their target after a move.
fn operation_segment(r: &Reference, old: &str) -> Option<std::ops::Range<usize>> {
    if r.resource_root.is_some() {
        return None;
    }
    let fragment = r.spelling.as_deref()?.strip_prefix('#')?;
    let decoded = percent_decode_str(fragment).decode_utf8().ok()?;
    let prefix = path("/operations", old);
    let suffix = decoded.strip_prefix(&prefix)?;
    if !suffix.is_empty() && !suffix.starts_with('/') {
        return None;
    }

    // Spans in the decoded pointer, URI fragment and JSON string differ.
    // Preserve even the percent and JSON escapes outside the key segment.
    let mut encoded = 0;
    let mut start = 0;
    for n in 0..prefix.len() {
        if n == "/operations/".len() {
            start = encoded;
        }
        let raw = fragment.as_bytes().get(encoded..)?;
        let triplet = raw.starts_with(b"%")
            && raw
                .get(1..3)
                .is_some_and(|v| v.iter().all(u8::is_ascii_hexdigit));
        encoded += if triplet { 3 } else { 1 };
    }
    if old.is_empty() {
        start = encoded;
    }
    Some(1 + start..1 + encoded)
}

fn token_boundary(token: &str, decoded_prefix: &str) -> usize {
    let mut pos = 1; // opening quote
    for c in decoded_prefix.chars() {
        pos += match &token.as_bytes()[pos..] {
            [b'\\', b'u', ..] => 6 * c.len_utf16(),
            [b'\\', ..] => 2,
            _ => c.len_utf8(),
        };
    }
    pos
}

pub(super) fn rename(parts: &Parts<'_>, m: &ArgMatches) -> Result<Change> {
    let old = primary(parts, m, "rename")?;
    let new = arg(m, "new-name");
    let keep = m.get_flag("keep-alias");
    let mut change = Change::new(parts.doc);
    if old == new {
        for name in ["renamed", "updated"] {
            change.fields.push((name, Json::Array(vec![])));
        }
        if keep {
            change.fields.push(("aliasesAdded", Json::Array(vec![])));
        }
        return Ok(change);
    }
    if !is_valid_name(new) {
        return Err(Error::refused(format!(
            "{} is not a valid operation key (OBI-04)\nhint: a key starts with an ASCII letter, digit or underscore, then uses only letters, digits, underscores, dots or hyphens",
            json::quoted(new)
        )));
    }
    if let Some(key) = parts.identifying(new).next() {
        let mut message = if key == new {
            format!(
                "{} is already an operation's key (OBI-05)",
                json::quoted(new)
            )
        } else {
            format!(
                "{} is already an alias of {} (OBI-05)",
                json::quoted(new),
                text::visible(key)
            )
        };
        if key == old {
            message.push_str(&format!(
                "\nhint: to make it the key, remove it from {}'s aliases first, in your editor or with ob patch",
                text::visible(old)
            ));
        }
        return Err(Error::refused(message));
    }
    let member = parts
        .root()
        .get("operations")
        .and_then(|v| v.members())
        .and_then(|mut it| it.find(|e| e.name.as_str() == Some(old)))
        .ok_or_else(|| Error::usage("operation has no key to rename"))?;
    let mut splices = ByteEdits::new(parts.doc);
    splices.replace(member.name, json::quoted(new))?;
    change.renamed = Some((old.into(), new.into()));
    let new_path = path("/operations", new);
    change.patch.push(Json::Object(vec![
        ("op", Json::string("move")),
        ("from", Json::string(path("/operations", old))),
        ("path", Json::string(&new_path)),
    ]));
    let mut updated = Vec::new();
    let mut counts = update_relations(parts, old, new, &mut change, &mut splices, &mut updated)?;
    let nrefs = update_references(parts, old, new, &mut change, &mut splices, &mut updated)?;
    if nrefs != 0 {
        counts.push(count(nrefs, "reference"));
    }
    let alias = keep
        .then(|| add_alias(&mut change, &mut splices, member.value, &new_path, old))
        .transpose()?;
    change.doc = splices.apply()?;
    change.fields.push(("renamed", array([old, new])));
    change
        .fields
        .push(("updated", edit::locations(&change.doc, &updated)?));
    if let Some(alias) = alias {
        change
            .fields
            .push(("aliasesAdded", edit::locations(&change.doc, &[alias])?));
    }
    change.summary = format!(
        "renamed operation {} to {}",
        text::visible(old),
        text::visible(new)
    );
    if !counts.is_empty() {
        change
            .summary
            .push_str(&format!("; updated {}", counts.join(", ")));
    }
    if keep {
        change
            .summary
            .push_str(&format!("; added alias {}", text::visible(old)));
    }
    // A binding key is a name, not a reference, so one that spells the old
    // key keeps it; say so, since a search for the old name still finds it.
    let stale: Vec<_> = parts
        .related("bindings", old)
        .iter()
        .copied()
        .filter(|k| k.contains(old))
        .collect();
    if !stale.is_empty() {
        change.summary.push_str(&format!(
            "\nhint: binding keys are names, so {} still {} {}; change {} in your editor or with ob patch",
            words(stale.iter().copied(), "-"),
            if stale.len() == 1 { "says" } else { "say" },
            text::visible(old),
            if stale.len() == 1 { "it" } else { "them" },
        ));
    }
    Ok(change)
}
fn update_relations(
    parts: &Parts<'_>,
    old: &str,
    new: &str,
    change: &mut Change,
    splices: &mut ByteEdits<'_>,
    updated: &mut Vec<String>,
) -> Result<Vec<String>> {
    let mut counts = Vec::new();
    for (map, noun) in [("bindings", "binding"), ("dependencies", "dependency")] {
        // One that names the operation by an alias still does after the rename.
        let mut named = Vec::new();
        for key in parts.related(map, old) {
            let at = format!("{}/operation", path(&format!("/{map}"), key));
            let v = parts
                .root()
                .at(&at)
                .ok_or_else(|| Error::refused("cannot locate an operation field"))?;
            if v.as_str() == Some(old) {
                named.push((at, v));
            }
        }
        if !named.is_empty() {
            counts.push(count(named.len(), noun));
        }
        for (at, v) in named {
            splices.replace(v, json::quoted(new))?;
            change.record("replace", &at, Some(Json::string(new)));
            updated.push(at);
        }
    }
    Ok(counts)
}

fn update_references(
    parts: &Parts<'_>,
    old: &str,
    new: &str,
    change: &mut Change,
    splices: &mut ByteEdits<'_>,
    updated: &mut Vec<String>,
) -> Result<usize> {
    let previous = updated.len();
    for reference in references(parts.doc)? {
        let Some(span) = operation_segment(&reference, old) else {
            continue;
        };
        let site = &reference.location.pointer;
        let value = parts
            .root()
            .at_pointer(site)
            .ok_or_else(|| Error::refused("cannot locate schema reference"))?;
        let decoded = value
            .as_str()
            .ok_or_else(|| Error::refused("cannot read schema reference"))?;
        let token = value.text();
        let mut raw = token.to_owned();
        raw.replace_range(
            token_boundary(token, &decoded[..span.start])
                ..token_boundary(token, &decoded[..span.end]),
            new,
        );
        let at = site.to_string();
        let at = remap(&at, old, new).unwrap_or(at);
        change.record("replace", &at, Some(edit::exact(&raw)?));
        splices.replace(value, raw)?;
        updated.push(at);
    }
    Ok(updated.len() - previous)
}

fn add_alias(
    change: &mut Change,
    edits: &mut ByteEdits<'_>,
    entry: JsonRef<'_>,
    target: &str,
    old: &str,
) -> Result<String> {
    let at = format!("{target}/aliases");
    let quoted = json::quoted(old);
    if let Some(a) = entry.get("aliases") {
        let size = a
            .elements()
            .ok_or_else(|| Error::refused("cannot append an alias: aliases is not an array"))?
            .len();
        edits.append(a, None, &quoted)?;
        change.record("add", &format!("{at}/-"), Some(Json::string(old)));
        Ok(format!("{at}/{size}"))
    } else {
        edits.append(entry, Some("aliases"), &format!("[{quoted}]"))?;
        change.record("add", &at, Some(array([old])));
        Ok(format!("{at}/0"))
    }
}
fn count(n: usize, noun: &str) -> String {
    let plural = match (n, noun) {
        (1, _) => noun.to_owned(),
        (_, "dependency") => "dependencies".into(),
        _ => format!("{noun}s"),
    };
    format!("{n} {plural}")
}

pub(super) fn remove(parts: &Parts<'_>, m: &ArgMatches) -> Result<Change> {
    let key = primary(parts, m, "remove")?;
    let cascade = m.get_flag("cascade");
    let target = path("/operations", key);
    let refs = references(parts.doc)?;
    // What blocks the removal: relations, which --cascade removes, and
    // references from outside the operation, which it does not.
    let (mut relations, mut reaching, mut named) = (Vec::new(), Vec::new(), Vec::new());
    for r in &refs {
        if inside(&r.location.pointer, &target) {
            continue;
        }
        let reaches = match &r.resolution {
            ReferenceResolution::Located { target: t, .. } => {
                t.retrieval_uri.is_none() && inside(&t.pointer, &target)
            }
            _ => operation_segment(r, key).is_some(),
        };
        if reaches {
            reaching.push(format_reference(parts, r));
        }
    }
    let mut change = Change::new(parts.doc);
    let mut edits = vec![Edit::remove_at(&target)];
    let mut cascaded = Vec::new();
    let mut counts = Vec::new();
    for (map, noun) in [("bindings", "binding"), ("dependencies", "dependency")] {
        let keys = parts.related(map, key);
        if !keys.is_empty() {
            counts.push(format!(
                "{}: {}",
                count(keys.len(), noun),
                words(keys.iter().copied(), "-")
            ));
            if !cascade {
                named.push(if keys.len() == 1 { noun } else { map });
            }
        }
        for k in keys {
            let at = path(&format!("/{map}"), k);
            if !cascade {
                relations.push(format!("  {}", text::visible(&at)));
            }
            edits.push(Edit::remove_at(&at));
            change.record("remove", &at, None);
            cascaded.push(at);
        }
    }
    change.doc = parts
        .doc
        .edit(&edits)
        .map_err(|e| Error::refused(format!("cannot remove the operation: {e}")))?;
    // A reference with a missing anchor or subschema can still name a resource
    // inside the operation. Ask the SDK whether deleting it lost the resource.
    let unresolved: std::collections::HashSet<_> = refs.iter().filter(|r| !inside(&r.location.pointer,&target) && matches!(&r.resolution,ReferenceResolution::Unresolved { detail } if detail.resource_uri.is_none())).map(|r|&r.location.pointer).collect();
    if !unresolved.is_empty() {
        for r in references(&change.doc)? {
            if unresolved.contains(&r.location.pointer)
                && matches!(&r.resolution,ReferenceResolution::Unresolved { detail } if detail.resource_uri.is_some())
            {
                reaching.push(format_reference(parts, &r));
            }
        }
    }
    if !relations.is_empty() || !reaching.is_empty() {
        let mut message = format!(
            "cannot remove operation {}; it is still referenced",
            text::visible(key)
        );
        for line in relations.iter().chain(&reaching) {
            message.push('\n');
            message.push_str(line);
        }
        if !named.is_empty() {
            message.push_str(&format!(
                "\nhint: to remove the {} with it: {}",
                named.join(" and "),
                again(parts, m, "remove", key, Some("cascade"))
            ));
        }
        if !reaching.is_empty() {
            message.push_str(
                "\nhint: --cascade leaves references; change them first, in your editor or with ob patch",
            );
        }
        return Err(Error::refused(message));
    }
    change.record("remove", &target, None);
    change.fields.push(("removed", array([key])));
    if cascade {
        change
            .fields
            .push(("cascaded", edit::locations(parts.doc, &cascaded)?));
    }
    change.summary = format!("removed operation {}", text::visible(key));
    if !counts.is_empty() {
        change
            .summary
            .push_str(&format!("; cascaded {}", counts.join("; ")));
    }
    Ok(change)
}
fn inside(pointer: &openbindings::Pointer, path: &str) -> bool {
    pointer
        .as_str()
        .and_then(|p| p.strip_prefix(path))
        .is_some_and(|s| s.is_empty() || s.starts_with('/'))
}
fn format_reference(parts: &Parts<'_>, r: &Reference) -> String {
    let pointer = &r.location.pointer;
    let place = parts
        .doc
        .value()
        .locate(pointer)
        .map(|l| {
            format!(
                "{}:{}:{}",
                text::visible(&parts.loaded.name),
                l.line,
                text::column(&parts.loaded.text, &l)
            )
        })
        .unwrap_or_else(|| parts.loaded.name.clone());
    format!("  {place}: reference at {}", text::at(pointer))
}
