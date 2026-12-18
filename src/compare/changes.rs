//! The changes between two documents as an RFC 6902 patch, which merge's
//! report holds (R5): documents compared as JSON values, so layout, field
//! order and the spelling of a number are not changes.
use super::*;
use crate::json::Json;
use openbindings::{JsonRef, JsonValue};
use std::{borrow::Cow, collections::HashMap};

const MAPS: [&str; 5] = [
    "operations",
    "sources",
    "bindings",
    "dependencies",
    "schemas",
];
type Pair<'a> = (Option<JsonRef<'a>>, Option<JsonRef<'a>>);

/// One value that differs: the RFC 6902 operation that makes it so, where,
/// and the value it writes, absent for a remove.
pub(super) struct Change {
    op: &'static str,
    pointer: String,
    new: Option<JsonValue>,
}
impl Change {
    fn patch(&self, depth: usize) -> Json {
        let mut object = vec![
            ("op", Json::string(self.op)),
            ("path", Json::string(&self.pointer)),
        ];
        if let Some(new) = &self.new {
            object.push(("value", value(new, depth, "value")));
        }
        Json::Object(object)
    }
}
/// A value copied from a document, laid out as every report ob prints lays
/// out its values (ob fmt's layout, two spaces a
/// level, every token as spelled), so a document's own indentation never
/// mixes with the report's (e2e4-dogfood F14, e2e4-contracts F9; STYLE
/// S12). `depth` is the depth of the member `name` it is the value of.
fn value(value: &JsonValue, depth: usize, name: &str) -> Json {
    let column = 2 * depth + name.len() + 4;
    crate::documents::report_value(value.view(), column, false)
}

/// The change as applied, as every edit's report records it: under the
/// report's `patch` member, so each operation's members are at depth 3.
pub(super) fn patch(changes: &[Change]) -> Json {
    Json::Array(changes.iter().map(|c| c.patch(3)).collect())
}

fn names(value: JsonRef<'_>) -> impl Iterator<Item = (Cow<'_, str>, JsonRef<'_>)> {
    value
        .members()
        .into_iter()
        .flatten()
        .filter_map(|m| Some((m.name.as_str()?, m.value)))
}

fn pairs<'a>(left: JsonRef<'a>, right: JsonRef<'a>) -> Vec<(Cow<'a, str>, Pair<'a>)> {
    let mut remaining: HashMap<_, _> = names(right).collect();
    let mut pairs: Vec<_> = names(left)
        .map(|(k, v)| {
            let other = remaining.remove(&*k);
            (k, (Some(v), other))
        })
        .collect();
    pairs.extend(
        names(right)
            .filter(|(k, _)| remaining.contains_key(k))
            .map(|(k, v)| (k, (None, Some(v)))),
    );
    pairs
}

/// Each value of `after` that differs from `before`, the document's own
/// fields first, then its maps in the specification's order.
pub(super) fn differences(before: &Document, after: &Document) -> Result<Vec<Change>> {
    enum Visit<'a> {
        Key(Cow<'a, str>, Pair<'a>),
        Leave,
    }
    let mut root = pairs(before.value().view(), after.value().view());
    root.sort_by_key(|(name, _)| MAPS.iter().position(|k| k == name).map_or(0, |i| i + 1));
    let mut stack: Vec<_> = root
        .into_iter()
        .rev()
        .map(|(k, v)| Visit::Key(k, v))
        .collect();
    let mut path = Vec::new();
    let mut retained = 0usize;
    let mut changes = Vec::new();
    while let Some(visit) = stack.pop() {
        let Visit::Key(key, (old, new)) = visit else {
            path.pop();
            continue;
        };
        path.push(key);
        stack.push(Visit::Leave);
        let op = match (old, new) {
            (Some(l), Some(r)) if l.text() == r.text() => continue,
            (Some(l), Some(r)) if l.members().is_some() && r.members().is_some() => {
                stack.extend(pairs(l, r).into_iter().rev().map(|(k, v)| Visit::Key(k, v)));
                continue;
            }
            (Some(l), Some(r)) if l.to_owned().semantic_eq(&r.to_owned()) == Some(true) => continue,
            (Some(_), Some(_)) => "replace",
            (Some(_), None) => "remove",
            _ => "add",
        };
        let pointer: String = path.iter().map(|s| format!("/{}", escape(s))).collect();
        retained = retained.saturating_add(pointer.len() + std::mem::size_of::<Change>());
        check_retained(retained, &pointer)?;
        changes.push(Change {
            op,
            pointer,
            new: new.map(JsonRef::to_owned),
        });
    }
    Ok(changes)
}
fn check_retained(retained: usize, pointer: &str) -> Result<()> {
    if retained > 64 * 1024 * 1024 {
        return Err(trouble(format!(
            "the differences exceed the 64 MiB report memory limit at {}. Compare fewer entries at a time",
            text::visible(pointer)
        )));
    }
    Ok(())
}
#[cfg(test)]
#[test]
fn large_difference_reports_name_the_path_and_memory_bound() {
    assert!(check_retained(64 << 20, "/schemas/A").is_ok());
    let Err(Error::Diagnostic(_, message)) = check_retained((64 << 20) + 1, "/schemas/A") else {
        panic!("expected limit")
    };
    assert!(message.contains("64 MiB report memory limit at /schemas/A. Compare fewer entries"));
}
