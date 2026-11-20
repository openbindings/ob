//! Write a merge: the entries it copies or replaces go through the writer
//! every edit shares (documents::write), so they take the document's
//! layout and a formatted document stays formatted; an alias --onto adds
//! is spliced into the operation in place. JSON node boundaries and token
//! spellings come from the SDK. Existing layout stays in the gaps.
use super::*;
use openbindings::{JsonLimits, JsonRef, JsonValue};
use std::collections::BTreeMap;

pub(super) fn value(text: &str) -> Result<JsonValue> {
    JsonValue::parse(text).map_err(|e| refused(format!("cannot construct the merged entry: {e}")))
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
fn offset(root: &str, slice: &str) -> usize {
    // JsonRef::text returns an actual subslice of the exact parsed source.
    slice.as_ptr().addr() - root.as_ptr().addr()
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
            > JsonLimits::default().max_bytes
        {
            return Err(refused("the merged document exceeds the admission limit"));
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
    if size > JsonLimits::default().max_bytes {
        return Err(refused("the merged document exceeds the admission limit"));
    }
    let mut result = String::with_capacity(size);
    let mut cursor = 0;
    for s in edits {
        let gap = source
            .get(cursor..s.at)
            .ok_or_else(|| refused("overlapping changes in the merge"))?;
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
            let at = offset(raw, m.value.text());
            edits.push(Splice {
                at,
                end: at + m.value.text().len(),
                value: field.value,
            });
        } else {
            let i = if order.is_empty() {
                members.len()
            } else {
                members
                    .iter()
                    .position(|m| rank(m.name.as_str().unwrap_or("")) > rank(&field.key))
                    .unwrap_or(members.len())
            };
            insertions.entry(i).or_default().push(field);
        }
    }
    for (i, mut fields) in insertions {
        fields.sort_by_key(|f| rank(&f.key));
        edits.push(insertion(
            raw,
            &members,
            i,
            fields,
            depth,
            expand_empty,
            newline,
        )?);
    }
    splice(raw, edits)
}
fn insertion(
    raw: &str,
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
        .map(|m| indent_at(raw, offset(raw, m.name.text())).to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "  ".repeat(depth + 1));
    let sep = if multiline {
        format!(",{newline}{indent}")
    } else {
        ", ".to_owned()
    };
    let pairs = render_members(fields, &indent, newline, &sep)?;
    let (at, text) = if let Some(m) = members.get(i) {
        (offset(raw, m.name.text()), format!("{pairs}{sep}"))
    } else if let Some(last) = members.last() {
        (
            offset(raw, last.value.text()) + last.value.text().len(),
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
            > JsonLimits::default().max_bytes
        {
            return Err(refused("the merged document exceeds the admission limit"));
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
pub(super) fn append_names(old: Option<JsonRef<'_>>, names: &[String]) -> String {
    let extra = names
        .iter()
        .map(|s| crate::json::quoted(s))
        .collect::<Vec<_>>()
        .join(", ");
    let Some(array) = old else {
        return format!("[{extra}]");
    };
    let raw = array.text();
    let last = array.elements().into_iter().flatten().last();
    let pos = last.map_or(1, |v| offset(raw, v.text()) + v.text().len());
    let sep = if last.is_some() { ", " } else { "" };
    format!("{}{sep}{extra}{}", &raw[..pos], &raw[pos..])
}
/// The merged document. Each entry copied or replaced is written by the
/// writer every edit shares (documents::write), in <from>'s order: in the
/// document's layout, a new map where ob's field order puts it, every other
/// byte kept. An operation --onto gave an alias already has its own layout:
/// only its aliases changed, so it is spliced in place.
pub(super) fn document(original: &Document, source: &Document, edits: &Edits) -> Result<Document> {
    if edits.maps.is_empty() {
        return Ok(original.clone());
    }
    let mut doc = original.clone();
    if let Some(operations) = edits.maps.get("operations")
        && !edits.in_place.is_empty()
    {
        let mut splices = crate::documents::Splices::new(original);
        for key in &edits.in_place {
            let old = original
                .value()
                .get("operations")
                .and_then(|map| map.get(key))
                .ok_or_else(|| refused("cannot locate the operation the alias is added to"))?;
            splices.replace(old, operations[key].text().to_owned());
        }
        doc = splices.apply()?;
    }
    let mut changes = Vec::new();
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
        let mut members: Vec<_> = entries
            .iter()
            .filter(|(key, _)| !(*map == "operations" && edits.in_place.contains(*key)))
            .collect();
        if members.is_empty() {
            continue;
        }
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
    Ok(crate::documents::write(&doc, &changes)?)
}
