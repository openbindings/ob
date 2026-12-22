//! What differs between two documents, as the RFC 6902 operations that make
//! the second of the first: the changes merge's report holds (R5).
//! Documents are compared as JSON values, so layout, field order and the
//! spelling of a number are not changes, and an array changes whole. The
//! values stay the SDK's; laying them out, and wording [TooLarge], is the
//! caller's.
use openbindings::{Document, JsonRef, JsonValue};
use std::{borrow::Cow, collections::HashMap};

/// The bytes a list of changes may retain in its pointers and entries, which
/// a long name over many changes multiplies past the documents' own size.
pub const MAX_RETAINED: usize = 64 * 1024 * 1024;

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
#[derive(Clone, Debug)]
pub struct Change {
    pub op: &'static str,
    pub pointer: String,
    pub new: Option<JsonValue>,
}

/// The changes would retain more than [MAX_RETAINED], so none are given.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TooLarge {
    /// The change that passed the limit.
    pub pointer: String,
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
/// fields first, then its maps in the specification's order. The caller has
/// shown that both conform, which is not checked here: in a document that
/// does not, a member whose name is not Unicode text is not compared, and
/// members that share a name are not told apart.
pub fn differences(before: &Document, after: &Document) -> Result<Vec<Change>, TooLarge> {
    differences_within(before, after, MAX_RETAINED)
}

fn differences_within(
    before: &Document,
    after: &Document,
    max_retained: usize,
) -> Result<Vec<Change>, TooLarge> {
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
        let pointer: String = path
            .iter()
            .map(|s| format!("/{}", s.replace('~', "~0").replace('/', "~1")))
            .collect();
        retained = retained.saturating_add(pointer.len() + std::mem::size_of::<Change>());
        if retained > max_retained {
            return Err(TooLarge { pointer });
        }
        changes.push(Change {
            op,
            pointer,
            new: new.map(JsonRef::to_owned),
        });
    }
    Ok(changes)
}

#[cfg(test)]
#[test]
fn the_change_that_passes_the_limit_is_named() {
    let document = |n: u8| Document::parse(format!(r#"{{"x-a":{n},"x-b":{n}}}"#)).unwrap();
    let (before, after) = (document(1), document(2));
    let needed = 2 * ("/x-a".len() + std::mem::size_of::<Change>());
    let changes = differences_within(&before, &after, needed).unwrap();
    assert_eq!(changes.len(), 2);
    let refused = differences_within(&before, &after, needed - 1).unwrap_err();
    assert_eq!(refused.pointer, "/x-b");
}
