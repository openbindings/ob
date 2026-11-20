//! Apply RFC 6902 operations in sequence to private SDK snapshots. Only the
//! fully applied, guarded result can reach storage.
use super::{Error, Result};
use crate::{exit::Status, json::quoted, text};
use openbindings::{Document, JsonKind, JsonRef, JsonValue, Pointer};
use std::collections::BTreeMap;

pub(super) struct Changes<'a> {
    pub doc: Document,
    pub tests: usize,
    mutations: Vec<(&'a str, &'a str)>,
}
impl Changes<'_> {
    pub fn summary(&self) -> String {
        let mut line = match self.mutations.as_slice() {
            [(op, path)] => format!("applied 1 change: {op} {}", display_path(path)),
            many => {
                let mut counts = BTreeMap::new();
                for (op, _) in many {
                    *counts.entry(*op).or_insert(0) += 1;
                }
                let counts = counts
                    .iter()
                    .map(|(op, n)| format!("{n} {op}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("applied {} changes: {counts}", many.len())
            }
        };
        if self.tests != 0 {
            line.push_str(&format!(
                " ({} test{} held)",
                self.tests,
                if self.tests == 1 { "" } else { "s" }
            ));
        }
        line
    }
}
fn display_path(path: &str) -> String {
    if path.is_empty() {
        "/".to_owned()
    } else {
        text::visible(path).into_owned()
    }
}
fn invalid(n: usize, reason: &str) -> Error {
    Error::usage(format!(
        "patch operation {n}: {reason}; nothing was written"
    ))
}
fn field<'a>(item: JsonRef<'a>, name: &str, n: usize) -> Result<JsonRef<'a>> {
    let mut matches = item
        .members()
        .into_iter()
        .flatten()
        .filter(|m| m.name.as_str() == Some(name));
    let value = matches
        .next()
        .ok_or_else(|| invalid(n, &format!("missing {name}")))?
        .value;
    if matches.next().is_some() {
        return Err(invalid(n, &format!("repeated {name}")));
    }
    Ok(value)
}
fn pointer<'a>(item: JsonRef<'a>, name: &str, n: usize) -> Result<&'a str> {
    let path = field(item, name, n)?
        .as_str()
        .ok_or_else(|| invalid(n, &format!("{name} must be a JSON Pointer string")))?;
    path.parse::<Pointer>()
        .map_err(|_| invalid(n, &format!("{name} is not a JSON Pointer")))?;
    Ok(path)
}
fn current(doc: &Option<Document>, n: usize) -> Result<&Document> {
    doc.as_ref()
        .ok_or_else(|| invalid(n, "the document root is absent"))
}
/// The SDK's raw pointer accessor selects the first repeated name. An RFC
/// 6901 evaluation at that name is undefined. Unrelated duplicates in a
/// draft do not prevent replacing their parent, including the root.
fn lookup<'a>(doc: &'a Document, path: &str, n: usize) -> Result<Option<JsonRef<'a>>> {
    if !doc.value().has_duplicate_names() {
        return Ok(doc.value().at(path));
    }
    let mut v = doc.value().view();
    for token in path.split('/').skip(1) {
        let child = if let Some(members) = v.members() {
            let key = decode(token);
            let mut found = members.filter(|m| m.name.as_str() == Some(&key));
            let first = found.next().map(|m| m.value);
            if found.next().is_some() {
                return Err(invalid(n, "the pointer addresses a repeated member name"));
            }
            first
        } else {
            v.at(&format!("/{token}"))
        };
        let Some(next) = child else { return Ok(None) };
        v = next;
    }
    Ok(Some(v))
}
fn decode(token: &str) -> String {
    token.replace("~1", "/").replace("~0", "~")
}

fn existing<'a>(doc: &'a Document, path: &str, n: usize) -> Result<JsonRef<'a>> {
    lookup(doc, path, n)?
        .ok_or_else(|| invalid(n, &format!("{} does not exist", display_path(path))))
}

pub(super) fn apply<'a>(original: &Document, patch: &'a JsonValue) -> Result<Changes<'a>> {
    let items = patch
        .view()
        .elements()
        .ok_or_else(|| Error::usage("a JSON Patch must be an array of operations"))?;
    let mut doc = Some(original.clone());
    let mut changes = Changes {
        doc: original.clone(),
        tests: 0,
        mutations: Vec::new(),
    };
    for (i, item) in items.enumerate() {
        let n = i + 1;
        let path = pointer(item, "path", n)?;
        let op = field(item, "op", n)?
            .as_str()
            .ok_or_else(|| invalid(n, "op must be a string"))?;
        match op {
            "test" => {
                test(doc.as_ref(), path, field(item, "value", n)?, n)?;
                changes.tests += 1;
                continue;
            }
            "add" => {
                doc = Some(add(doc.as_ref(), path, field(item, "value", n)?, n)?);
            }
            "replace" => {
                let snapshot = current(&doc, n)?;
                existing(snapshot, path, n)?;
                doc = Some(set(snapshot, path, field(item, "value", n)?, n)?);
            }
            "remove" => doc = remove(current(&doc, n)?, path, n)?,
            "copy" | "move" => {
                let from = pointer(item, "from", n)?;
                let value = existing(current(&doc, n)?, from, n)?.to_owned();
                if op == "move" {
                    if path == from {
                        continue;
                    }
                    if path
                        .strip_prefix(from)
                        .is_some_and(|rest| rest.starts_with('/'))
                    {
                        return Err(invalid(n, "cannot move a value inside itself"));
                    }
                    doc = remove(current(&doc, n)?, from, n)?;
                }
                doc = Some(add(doc.as_ref(), path, value.view(), n)?);
            }
            _ => {
                return Err(invalid(
                    n,
                    "unknown operation (expected add, remove, replace, move, copy or test)",
                ));
            }
        }
        changes.mutations.push((op, path));
    }
    changes.doc = doc.ok_or_else(|| {
        Error::refused("the patch removes the document root, so nothing was written")
    })?;
    Ok(changes)
}
fn test(doc: Option<&Document>, path: &str, expected: JsonRef<'_>, n: usize) -> Result<()> {
    let actual = doc.map(|d| lookup(d, path, n)).transpose()?.flatten();
    if let Some(a) = actual {
        match a.to_owned().semantic_eq(&expected.to_owned()) {
            Some(true) => return Ok(()),
            Some(false) => {}
            None => {
                return Err(invalid(
                    n,
                    "test equality is undefined for an object with repeated member names",
                ));
            }
        }
    }
    // Both values are the author's own: a document holds no secrets (R10),
    // and the patch supplied the other. Show each as spelled, as J14 does.
    let detail = match actual {
        Some(v) => {
            const SHOWN: usize = 40;
            let has = text::excerpt(v.text(), SHOWN);
            let expects = text::excerpt(expected.text(), SHOWN);
            if has == expects {
                format!(
                    "the values differ after their first {} characters",
                    SHOWN - 1
                )
            } else {
                format!("the document has {has}, the patch expects {expects}")
            }
        }
        None => "the path does not exist".to_owned(),
    };
    Err(Error::Command(
        Status::No,
        format!(
            "test failed at {}: {detail}; nothing was written",
            display_path(path)
        ),
    ))
}
fn remove(doc: &Document, path: &str, n: usize) -> Result<Option<Document>> {
    if path.is_empty() {
        return Ok(None);
    }
    if doc.value().has_duplicate_names() {
        let target = existing(doc, path, n)?;
        let (parent, _) = path.rsplit_once('/').expect("nonroot pointer");
        let parent = existing(doc, parent, n)?;
        let children = parent
            .members()
            .into_iter()
            .flatten()
            .map(|m| (m.name, m.value))
            .chain(parent.elements().into_iter().flatten().map(|v| (v, v)));
        let mut items = children.peekable();
        let mut previous_end = None;
        while let Some((first, last)) = items.next() {
            let end = end_of(last);
            if last.text().as_ptr() == target.text().as_ptr() {
                let start = first.location().byte_offset;
                let range = match items.peek() {
                    Some((next, _)) => start..next.location().byte_offset,
                    None => previous_end.unwrap_or(start)..end,
                };
                return splice(doc, range, "", n).map(Some);
            }
            previous_end = Some(end);
        }
        return Err(invalid(n, "the target could not be located"));
    }
    doc.remove(path).map(Some).map_err(|e| {
        invalid(
            n,
            &format!("cannot remove {} ({})", display_path(path), e.code()),
        )
    })
}
fn set(doc: &Document, path: &str, v: JsonRef<'_>, n: usize) -> Result<Document> {
    if doc.value().has_duplicate_names() || v.to_owned().has_duplicate_names() {
        let old = existing(doc, path, n)?;
        return splice(doc, old.location().byte_offset..end_of(old), v.text(), n);
    }
    doc.set(path, &v.to_owned()).map_err(|e| {
        invalid(
            n,
            &format!("cannot set {} ({})", display_path(path), e.code()),
        )
    })
}
fn add(doc: Option<&Document>, path: &str, v: JsonRef<'_>, n: usize) -> Result<Document> {
    if path.is_empty() {
        return match doc {
            Some(doc) => set(doc, path, v, n),
            None => Ok(Document::from_json(v.to_owned())),
        };
    }
    let doc = doc.ok_or_else(|| invalid(n, "the document root is absent"))?;
    let (parent, token) = path.rsplit_once('/').expect("nonempty valid pointer");
    let parent = existing(doc, parent, n)?;
    match parent.kind() {
        JsonKind::Object if lookup(doc, path, n)?.is_some() => set(doc, path, v, n),
        JsonKind::Object => {
            let key = decode(token);
            insert(doc, parent, None, Some(&key), v, n)
        }
        JsonKind::Array => {
            let len = parent.len().unwrap_or(0);
            let i = match token {
                "-" => len,
                "0" => 0,
                s if s.starts_with(['1', '2', '3', '4', '5', '6', '7', '8', '9'])
                    && s.bytes().all(|b| b.is_ascii_digit()) =>
                {
                    s.parse::<usize>()
                        .map_err(|_| invalid(n, "array index is out of bounds"))?
                }
                _ => return Err(invalid(n, "invalid array index")),
            };
            if i > len {
                return Err(invalid(n, "array index is out of bounds"));
            }
            insert(doc, parent, parent.element(i), None, v, n)
        }
        _ => Err(invalid(n, "the target parent is not an object or an array")),
    }
}

/// New siblings inherit local separators. A splice before an indexed array
/// element implements insertion, which Document::set deliberately does not.
fn insert(
    doc: &Document,
    parent: JsonRef<'_>,
    before: Option<JsonRef<'_>>,
    key: Option<&str>,
    v: JsonRef<'_>,
    n: usize,
) -> Result<Document> {
    let source = std::str::from_utf8(doc.as_bytes()).expect("admitted UTF-8");
    let open = parent.location().byte_offset + 1;
    let first = parent
        .members()
        .and_then(|mut items| items.next().map(|m| m.name))
        .or_else(|| parent.element(0));
    let last = parent
        .members()
        .and_then(|items| items.last().map(|m| m.value))
        .or_else(|| {
            parent
                .len()
                .and_then(|len| len.checked_sub(1))
                .and_then(|i| parent.element(i))
        });
    let sep = first
        .map(|first| &source[open..first.location().byte_offset])
        .unwrap_or("");
    let gap = if sep.is_empty()
        && let Some(second) = parent.element(1)
    {
        let first = parent.element(0).expect("array has two elements");
        let end = first.location().byte_offset + first.text().len();
        source[end..second.location().byte_offset]
            .split_once(',')
            .map_or("", |(_, ws)| ws)
    } else {
        sep
    };
    let mut inserted = String::new();
    let at = match (before, last) {
        (Some(item), _) => item.location().byte_offset,
        (None, Some(item)) => {
            inserted.push(',');
            inserted.push_str(gap);
            item.location().byte_offset + item.text().len()
        }
        (None, None) => open,
    };
    if let Some(key) = key {
        inserted.push_str(&quoted(key));
        let colon = parent
            .members()
            .and_then(|mut m| m.next())
            .map(|m| {
                &source[m.name.location().byte_offset + m.name.text().len()
                    ..m.value.location().byte_offset]
            })
            .unwrap_or(":");
        inserted.push_str(colon);
    }
    inserted.push_str(v.text());
    if before.is_some() {
        inserted.push(',');
        inserted.push_str(gap);
    }
    splice(doc, at..at, &inserted, n)
}
fn end_of(v: JsonRef<'_>) -> usize {
    v.location().byte_offset + v.text().len()
}
fn splice(
    doc: &Document,
    range: std::ops::Range<usize>,
    inserted: &str,
    n: usize,
) -> Result<Document> {
    let source = doc.as_bytes();
    let length = source.len() - range.len() + inserted.len();
    if length > doc.limits().max_bytes {
        return Err(invalid(n, "the edited document exceeds the SDK byte limit"));
    }
    let mut bytes = Vec::with_capacity(length);
    bytes.extend_from_slice(&source[..range.start]);
    bytes.extend_from_slice(inserted.as_bytes());
    bytes.extend_from_slice(&source[range.end..]);
    Document::parse_owned(bytes).map_err(|e| invalid(n, e.code()))
}
