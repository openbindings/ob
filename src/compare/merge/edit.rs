//! Write a merge: the entries it copies or replaces go through the writer
//! every edit shares (documents::write), so they take the document's
//! layout and a formatted document stays formatted. JSON node boundaries
//! and token spellings come from the SDK. Existing layout stays in the
//! gaps.
use super::*;
use openbindings::{JsonRef, JsonValue};
use std::collections::BTreeMap;

pub(super) fn value(text: &str) -> Result<JsonValue> {
    crate::document_limits::value(text).map_err(|e| {
        refused(format!(
            "cannot construct the merged entry: {e}\nhint: merge that entry in your editor"
        ))
    })
}

const OP_ORDER: [&str; 7] = [
    "description",
    "deprecated",
    "tags",
    "aliases",
    "input",
    "output",
    "examples",
];

/// A member to set in an object: an existing one keeps its place and is
/// replaced verbatim, a new one goes where its field order puts it.
struct Member {
    key: String,
    value: String,
}
fn indentation(line: &str) -> &str {
    &line[..line.len() - line.trim_start_matches([' ', '\t']).len()]
}
fn indent_at(source: &str, at: usize) -> &str {
    indentation(source[..at].rsplit('\n').next().unwrap_or(""))
}
/// Rebase layout of an imported token without changing any JSON spelling.
fn reindent(value: &str, indent: &str, newline: &str) -> Result<String> {
    let Some((first, rest)) = value.split_once('\n') else {
        return Ok(value.into());
    };
    let lines = rest.split('\n');
    let base = lines
        .clone()
        .filter(|l| !l.trim().is_empty())
        .map(|l| indentation(l).len())
        .min()
        .unwrap_or(0);
    let mut out = first.trim_end_matches('\r').to_owned();
    for line in lines {
        if out
            .len()
            .saturating_add(newline.len() + line.len() + indent.len())
            > crate::document_limits::BYTES
        {
            return Err(crate::documents::past_limit().into());
        }
        out.push_str(newline);
        if !line.trim().is_empty() {
            out.push_str(indent);
            out.push_str(line.get(base..).unwrap_or(line).trim_end_matches('\r'));
        }
    }
    Ok(out)
}
struct Splice {
    at: usize,
    end: usize,
    value: String,
}
fn splice(source: &str, mut edits: Vec<Splice>) -> Result<String> {
    edits.sort_by_key(|s| (s.at, s.end));
    let size = edits.iter().fold(source.len(), |n, s| {
        n.saturating_sub(s.end - s.at).saturating_add(s.value.len())
    });
    if size > crate::document_limits::BYTES {
        return Err(crate::documents::past_limit().into());
    }
    let mut result = String::with_capacity(size);
    let mut cursor = 0;
    for s in edits {
        let gap = source
            .get(cursor..s.at)
            .ok_or_else(|| refused(format!("overlapping changes in the merge at bytes {} to {cursor}\nhint: apply the entries separately", s.at)))?;
        result.push_str(gap);
        result.push_str(&s.value);
        cursor = s.end;
    }
    result.push_str(&source[cursor..]);
    Ok(result)
}
/// Insert before the next specified field, append map entries, and replace
/// existing values in place. A new nonempty top-level map is expanded.
fn object(
    obj: JsonRef<'_>,
    fields: Vec<Member>,
    order: &[&str],
    depth: usize,
    expand_empty: bool,
) -> Result<String> {
    let raw = obj.text();
    // Offsets into `raw`, from the SDK's locations rather than its address.
    let start = obj.location().byte_offset;
    let members: Vec<_> = obj
        .members()
        .ok_or_else(|| refused("merge expected an object"))?
        .collect();
    let by_name: BTreeMap<_, _> = members
        .iter()
        .filter_map(|m| Some((m.name.as_str()?, m)))
        .collect();
    let mut edits = Vec::new();
    let mut insertions: BTreeMap<usize, Vec<Member>> = BTreeMap::new();
    let rank = |name: &str| order.iter().position(|f| *f == name).unwrap_or(order.len());
    let newline = if raw.contains("\r\n") { "\r\n" } else { "\n" };
    for field in fields {
        if let Some(m) = by_name.get(field.key.as_str()) {
            let at = m.value.location().byte_offset - start;
            edits.push(Splice {
                at,
                end: at + m.value.encoded_len(),
                value: field.value,
            });
        } else {
            let i = if order.is_empty() {
                members.len()
            } else {
                members
                    .iter()
                    .position(|m| rank(m.name.as_str().as_deref().unwrap_or("")) > rank(&field.key))
                    .unwrap_or(members.len())
            };
            insertions.entry(i).or_default().push(field);
        }
    }
    for (i, mut fields) in insertions {
        fields.sort_by_key(|f| rank(&f.key));
        edits.push(insertion(
            (&*raw, start),
            &members,
            i,
            fields,
            depth,
            expand_empty,
            newline,
        )?);
    }
    splice(&raw, edits)
}
/// `raw` is the object's text, and `start` its byte offset in its source.
fn insertion(
    (raw, start): (&str, usize),
    members: &[openbindings::JsonMember<'_>],
    i: usize,
    fields: Vec<Member>,
    depth: usize,
    expand_empty: bool,
    newline: &str,
) -> Result<Splice> {
    let multiline = raw.contains('\n') || (members.is_empty() && expand_empty);
    let indent = members
        .first()
        .map(|m| indent_at(raw, m.name.location().byte_offset - start).to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "  ".repeat(depth + 1));
    let sep = if multiline {
        format!(",{newline}{indent}")
    } else {
        ", ".to_owned()
    };
    let pairs = render_members(fields, &indent, newline, &sep)?;
    let (at, text) = if let Some(m) = members.get(i) {
        (
            m.name.location().byte_offset - start,
            format!("{pairs}{sep}"),
        )
    } else if let Some(last) = members.last() {
        (
            last.value.location().byte_offset - start + last.value.encoded_len(),
            format!("{sep}{pairs}"),
        )
    } else if multiline {
        (
            1,
            format!(
                "{newline}{indent}{pairs}{}",
                if raw[1..].contains('\n') {
                    String::new()
                } else {
                    format!("{newline}{}", "  ".repeat(depth))
                }
            ),
        )
    } else {
        (1, pairs)
    };
    Ok(Splice {
        at,
        end: at,
        value: text,
    })
}
fn render_members(fields: Vec<Member>, indent: &str, newline: &str, sep: &str) -> Result<String> {
    let mut pairs = String::new();
    for field in fields {
        let value = reindent(&field.value, indent, newline)?;
        let key = crate::json::quoted(&field.key);
        if pairs
            .len()
            .saturating_add(key.len() + value.len() + sep.len() + 2)
            > crate::document_limits::BYTES
        {
            return Err(crate::documents::past_limit().into());
        }
        if !pairs.is_empty() {
            pairs.push_str(sep);
        }
        pairs.push_str(&key);
        pairs.push_str(": ");
        pairs.push_str(&value);
    }
    Ok(pairs)
}
pub(super) fn with_field(obj: JsonRef<'_>, field: &str, new: String) -> Result<JsonValue> {
    let member = Member {
        key: field.into(),
        value: new,
    };
    value(&object(obj, vec![member], &OP_ORDER, 2, false)?)
}
/// Bring records for the incoming bindings and retain the destination's records
/// for bindings outside the selection. Other source settings merge normally.
pub(super) fn source_records(
    source: JsonRef<'_>,
    local: Option<JsonRef<'_>>,
    bindings: &BTreeSet<String>,
) -> Result<JsonValue> {
    use openbindings::Edit;
    let settings = source.get("x-ob-pull");
    let incoming = settings.and_then(|v| v.get("kept"));
    let prior = local.and_then(|v| v.get("x-ob-pull")?.get("kept"));
    if incoming.is_none() && prior.is_none()
        || settings.is_some_and(|s| s.members().is_none())
        || incoming.is_some_and(|v| v.members().is_none())
    {
        return Ok(source.to_owned());
    }
    let mut records = Vec::new();
    for (map, selected) in [(incoming, true), (prior, false)] {
        for m in map.and_then(|v| v.members()).into_iter().flatten() {
            if m.name
                .as_str()
                .is_some_and(|key| bindings.contains(&*key) == selected)
            {
                records.push(format!("{}:{}", m.name.text(), m.value.text()));
            }
        }
    }
    let change = if records.is_empty() {
        if incoming.is_none() {
            return Ok(source.to_owned());
        }
        if settings
            .and_then(|s| s.members())
            .is_some_and(|m| m.len() == 1)
        {
            Edit::remove(&["x-ob-pull"])
        } else {
            Edit::remove(&["x-ob-pull", "kept"])
        }
    } else {
        let kept = format!("{{{}}}", records.join(","));
        if settings.is_some() {
            Edit::set(&["x-ob-pull", "kept"], value(&kept)?)
        } else {
            Edit::set(&["x-ob-pull"], value(&format!(r#"{{"kept":{kept}}}"#))?)
        }
    };
    let document = crate::document_limits::document(source.text().as_bytes())
        .map_err(refused)?
        .edit(&[change])
        .map_err(refused)?;
    Ok(document.value().clone())
}

/// The merged document. Each entry copied or replaced is written by the
/// writer every edit shares (documents::write), in <from>'s order: in the
/// document's layout, a new map where ob's field order puts it, every other
/// byte kept.
pub(super) fn document(original: &Document, source: &Document, edits: &Edits) -> Result<Document> {
    if edits.maps.is_empty() && edits.identifiers.is_empty() {
        return Ok(original.clone());
    }
    let doc = original;
    let mut changes = Vec::new();
    // The operation's other bytes stay: only its aliases are written.
    for (path, gained) in &edits.identifiers {
        let path = format!("{path}/aliases");
        let held = doc.value().at(&path).and_then(|a| a.elements());
        let aliases: Vec<String> = held
            .into_iter()
            .flatten()
            .map(|alias| alias.text().into_owned())
            .chain(gained.iter().map(|alias| crate::json::quoted(alias)))
            .collect();
        changes.push((path, Some(value(&format!("[{}]", aliases.join(", ")))?)));
    }
    for (map, entries) in &edits.maps {
        let order: BTreeMap<_, _> = source
            .value()
            .get(map)
            .and_then(|v| v.members())
            .into_iter()
            .flatten()
            .enumerate()
            .filter_map(|(i, m)| Some((m.name.as_str()?, i)))
            .collect();
        let mut members: Vec<_> = entries.iter().collect();
        members.sort_by_key(|(key, _)| order.get(key.as_str()).copied().unwrap_or(usize::MAX));
        if doc.value().get(map).is_some() {
            changes.extend(
                members
                    .into_iter()
                    .map(|(key, v)| (entry(map, key), Some(v.clone()))),
            );
        } else {
            let whole = members
                .iter()
                .map(|(key, v)| format!("{}:{}", crate::json::quoted(key), v.text()))
                .collect::<Vec<_>>()
                .join(",");
            changes.push((format!("/{map}"), Some(value(&format!("{{{whole}}}"))?)));
        }
    }
    Ok(crate::documents::write(doc, &changes)?)
}

#[cfg(test)]
#[test]
fn overlapping_splices_name_both_ends_and_the_separate_edit() {
    let change = |at, end| Splice {
        at,
        end,
        value: String::new(),
    };
    let Err(Error::Diagnostic(_, message)) = splice("1234", vec![change(0, 3), change(1, 2)])
    else {
        panic!("accepted overlapping edits")
    };
    assert!(message.contains("bytes 1 to 3"), "{message}");
    assert!(
        message.contains("\nhint: apply the entries separately"),
        "{message}"
    );
}

#[cfg(test)]
#[test]
fn unreadable_merged_value_names_the_editor_step() {
    let Err(Error::Diagnostic(_, message)) = value("{") else {
        panic!("accepted an incomplete merge entry")
    };
    assert!(message.contains("cannot construct the merged entry:"));
    assert!(message.contains("\nhint: merge that entry in your editor"));
}
