use super::*;
use crate::json::Json;
use openbindings::{JsonRef, JsonValue};
use std::collections::HashMap;

const MAPS: [&str; 5] = [
    "operations",
    "sources",
    "bindings",
    "dependencies",
    "schemas",
];
type Pair<'a> = (Option<JsonRef<'a>>, Option<JsonRef<'a>>);

pub(super) fn run(args: &ArgMatches) -> Result<Status> {
    let (before, after) = (arg(args, "before"), arg(args, "after"));
    let mut reader = obi::Reader::default();
    let left = read(&mut reader, before)?;
    let left_doc = readable(&left, before, "<before>")?;
    let right = read(&mut reader, after)?;
    let right_doc = readable(&right, after, "<after>")?;
    let changes = differences(left_doc, right_doc)?;
    let differs = changes.iter().any(|c| c.change != "reordered");
    if args.get_flag("patch") {
        report::write(guarded(&changes))?;
    } else {
        let changes = entries(changes);
        list(args, &left, &right, &changes)?;
        compat_hint(
            (before, &left.name),
            (after, &right.name),
            right_doc,
            &changes,
        )?;
    }
    Ok(if args.get_flag("exit-code") && differs {
        Status::No
    } else {
        Status::Done
    })
}

fn list(
    args: &ArgMatches,
    left: &obi::Loaded,
    right: &obi::Loaded,
    changes: &[Change],
) -> io::Result<()> {
    let unreadable = draft_shapes(left, right, changes);
    if arg(args, "format") == "json" {
        let mut fields = vec![
            ("formatVersion", Json::Number(1)),
            ("before", Json::string(&left.name)),
            ("after", Json::string(&right.name)),
            (
                "changes",
                Json::Array(changes.iter().map(Change::json).collect()),
            ),
        ];
        if !unreadable.is_empty() {
            fields.push((
                "unreadable",
                Json::Array(unreadable.iter().map(Shape::json).collect()),
            ));
        }
        return report::write(Json::Object(fields));
    }
    show(changes)?;
    let mut out = io::stdout().lock();
    for shape in unreadable {
        writeln!(
            out,
            "  unreadable in {}:{}:{} (at {})",
            text::visible(&shape.doc.name),
            shape.at.line,
            text::column(&shape.doc.text, shape.at),
            text::visible(&shape.pointer)
        )?;
    }
    Ok(())
}

/// Whether a change reaches what compat checks: an operation's names or
/// schemas, the operation itself, or a named schema.
fn reaches_callers(c: &Change) -> bool {
    match c.part {
        _ if c.change == "reordered" => false,
        "schema" => true,
        "operation" => matches!(
            c.pointer.split('/').nth(3),
            None | Some("input" | "output" | "aliases")
        ),
        _ => false,
    }
}

/// diff reports differences, not whether they matter to callers. When one
/// may, point to the check that answers that. compat takes the new document
/// first and the old one as the shared contract, the reverse of diff's
/// order, so the hint says which document serves which. compat checks an
/// operation with neither bindings nor a dependency both ways unless told:
/// whether <after> serves the callers of <before>, and whether an
/// implementation of <before> serves the callers of <after>. The hint gives
/// that default, so it hides neither break (a narrowed output breaks only
/// the second, e2e3-dogfood); compat itself says whose callers each row
/// breaks, and when --check-as realized asks the narrower question.
fn compat_hint(
    before: (&str, &str),
    after: (&str, &str),
    document: &Document,
    changes: &[Change],
) -> io::Result<()> {
    if !changes.iter().any(reaches_callers) {
        return Ok(());
    }
    let (old, new) = (text::visible(before.1), text::visible(after.1));
    let both = if unbound(document, changes) {
        format!(", and an implementation of {old} the callers of {new}")
    } else {
        String::new()
    };
    writeln!(
        io::stderr().lock(),
        "hint: ob compat {} {} checks whether {new} still serves the callers of {old}{both}",
        validate::operand(after.0, "<after>"),
        validate::operand(before.0, "<before>"),
    )
}

/// Whether a change compat would see reaches an operation of <after> that
/// no binding and no dependency names, which --check-as decides how to
/// check. A named schema may serve any operation.
fn unbound(after: &Document, changes: &[Change]) -> bool {
    let root = after.value().view();
    let named: BTreeSet<&str> = ["bindings", "dependencies"]
        .into_iter()
        .filter_map(|map| root.get(map))
        .flat_map(names)
        .filter_map(|(_, entry)| entry.get("operation")?.as_str())
        .collect();
    let operations = root.get("operations");
    let free = |key: &str| operations.and_then(|o| o.get(key)).is_some() && !named.contains(key);
    changes
        .iter()
        .filter(|c| reaches_callers(c))
        .any(|c| match (c.part, c.key.as_deref()) {
            ("operation", Some(key)) => free(key),
            _ => operations
                .into_iter()
                .flat_map(names)
                .any(|(key, _)| free(key)),
        })
}

/// A map added or removed whole is one patch operation, but the listing
/// names each of its entries, as it names every other change.
fn entries(changes: Vec<Change>) -> Vec<Change> {
    let mut listed = Vec::with_capacity(changes.len());
    for change in changes {
        let members = change.whole_map_entries();
        if members.is_empty() {
            listed.push(change);
            continue;
        }
        for (key, value) in members {
            let (old, new) = if change.old.is_some() {
                (Some(value), None)
            } else {
                (None, Some(value))
            };
            listed.push(Change {
                pointer: format!("{}/{}", change.pointer, escape(&key)),
                change: change.change,
                part: change.part,
                key: Some(key),
                old,
                new,
            });
        }
    }
    listed
}

struct Shape<'a> {
    side: &'static str,
    doc: &'a obi::Loaded,
    pointer: String,
    at: &'a openbindings::SourceLocation,
}
impl Shape<'_> {
    fn json(&self) -> Json {
        Json::Object(vec![
            ("side", Json::string(self.side)),
            ("unreadable", Json::Bool(true)),
            (
                "location",
                report::location(&self.pointer, self.at, &self.doc.text),
            ),
        ])
    }
}
/// Even an ill-shaped part has an exact JSON value. Keep its value in the
/// patch, and locate the SDK's type finding wherever the diff displays it.
fn draft_shapes<'a>(
    left: &'a obi::Loaded,
    right: &'a obi::Loaded,
    changes: &[Change],
) -> Vec<Shape<'a>> {
    if [left, right]
        .iter()
        .all(|doc| doc.validation.report().conclusion == Conformance::Conformant)
    {
        return vec![];
    }
    let paths: BTreeSet<_> = changes.iter().map(|c| c.pointer.as_str()).collect();
    let mut shapes = Vec::new();
    for (side, doc) in [("before", left), ("after", right)] {
        for finding in &doc.validation.report().findings {
            if finding.rule != "OBI-02" || finding.keyword != Some("type") {
                continue;
            }
            let Some(at) = &finding.location else {
                continue;
            };
            let Some(pointer) = at.pointer.as_ref().and_then(|p| p.as_str()) else {
                continue;
            };
            let prefix = format!("{pointer}/");
            let below = paths
                .range(prefix.as_str()..)
                .next()
                .is_some_and(|p| p.starts_with(&prefix));
            let above = std::iter::successors(Some(pointer), |p| {
                p.rsplit_once('/').map(|(ancestor, _)| ancestor)
            })
            .any(|p| paths.contains(p));
            if above || below {
                shapes.push(Shape {
                    side,
                    doc,
                    pointer: pointer.into(),
                    at,
                });
            }
        }
    }
    shapes
}

pub(super) struct Change {
    pub pointer: String,
    change: &'static str,
    part: &'static str,
    key: Option<String>,
    old: Option<JsonValue>,
    new: Option<JsonValue>,
}
impl Change {
    /// The entries of one of the document's maps, added or removed whole.
    fn whole_map_entries(&self) -> Vec<(String, JsonValue)> {
        let value = match self.change {
            "added" => self.new.as_ref(),
            "removed" => self.old.as_ref(),
            _ => None,
        };
        match value {
            Some(map) if self.key.is_none() && self.part != "document" => names(map.view())
                .map(|(key, value)| (key.to_owned(), value.to_owned()))
                .collect(),
            _ => vec![],
        }
    }
    fn json(&self) -> Json {
        let mut object = vec![
            ("pointer", Json::string(&self.pointer)),
            ("change", Json::string(self.change)),
            ("part", Json::string(self.part)),
        ];
        if let Some(key) = &self.key {
            object.push(("key", Json::string(key)));
        }
        // In the report's changes array, each change's members at depth 3.
        if let Some(old) = &self.old {
            object.push(("oldValue", value(old, 3, "oldValue")));
        }
        if let Some(new) = &self.new {
            object.push(("newValue", value(new, 3, "newValue")));
        }
        Json::Object(object)
    }
    fn patch(&self, depth: usize) -> Json {
        let op = match self.change {
            "added" => "add",
            "removed" => "remove",
            _ => "replace",
        };
        let mut object = vec![
            ("op", Json::string(op)),
            ("path", Json::string(&self.pointer)),
        ];
        if let Some(new) = &self.new {
            object.push(("value", value(new, depth, "value")));
        }
        Json::Object(object)
    }
    /// RFC 6902 test of the value a replace or remove expects to find.
    fn test(&self, depth: usize) -> Option<Json> {
        let old = self.old.as_ref()?;
        Some(Json::Object(vec![
            ("op", Json::string("test")),
            ("path", Json::string(&self.pointer)),
            ("value", value(old, depth, "value")),
        ]))
    }
}
/// A value copied from a document, laid out as every report ob prints lays
/// out its values, ob patch's patch included (ob fmt's layout, two spaces a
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
/// The change to carry elsewhere, a patch on its own, so each operation's
/// members are at depth 2: each replace and remove first tests the value
/// <before> holds there, so a copy that has diverged there fails the patch
/// instead of being overwritten (RFC 6902 §4.6).
fn guarded(changes: &[Change]) -> Json {
    Json::Array(
        changes
            .iter()
            .flat_map(|c| c.test(2).into_iter().chain([c.patch(2)]))
            .collect(),
    )
}

fn names(value: JsonRef<'_>) -> impl Iterator<Item = (&str, JsonRef<'_>)> {
    value
        .members()
        .into_iter()
        .flatten()
        .filter_map(|m| Some((m.name.as_str()?, m.value)))
}
fn pairs<'a>(left: JsonRef<'a>, right: JsonRef<'a>) -> Vec<(&'a str, Pair<'a>)> {
    let mut remaining: HashMap<_, _> = names(right).collect();
    let mut pairs: Vec<_> = names(left)
        .map(|(k, v)| (k, (Some(v), remaining.remove(k))))
        .collect();
    pairs.extend(
        names(right)
            .filter(|(k, _)| remaining.contains_key(k))
            .map(|(k, v)| (k, (None, Some(v)))),
    );
    pairs
}
fn reorder(left: JsonRef<'_>, right: JsonRef<'_>, at: &[&str]) -> bool {
    let field = match at {
        ["operations", _, field @ ("aliases" | "tags")] | ["dependencies", _, field @ "kinds"] => {
            *field
        }
        _ => return false,
    };
    fn strings(value: JsonRef<'_>, unique: bool) -> Option<Vec<&str>> {
        let mut out: Vec<_> = value
            .elements()?
            .map(|v| v.as_str())
            .collect::<Option<_>>()?;
        out.sort_unstable();
        if unique {
            out.dedup();
        }
        Some(out)
    }
    strings(left, field == "tags").is_some_and(|old| Some(old) == strings(right, field == "tags"))
}
pub(super) fn differences(before: &Document, after: &Document) -> Result<Vec<Change>> {
    enum Visit<'a> {
        Key(&'a str, Pair<'a>),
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
        let change = match (old, new) {
            (Some(l), Some(r)) if l.text() == r.text() => continue,
            (Some(l), Some(r)) if l.members().is_some() && r.members().is_some() => {
                stack.extend(pairs(l, r).into_iter().rev().map(|(k, v)| Visit::Key(k, v)));
                continue;
            }
            (Some(l), Some(r)) if l.to_owned().semantic_eq(&r.to_owned()) == Some(true) => continue,
            (Some(l), Some(r)) if reorder(l, r, &path) => "reordered",
            (Some(_), Some(_)) => "changed",
            (Some(_), None) => "removed",
            _ => "added",
        };
        let part = MAPS
            .iter()
            .find(|m| **m == path[0])
            .map_or("document", |m| match *m {
                "operations" => "operation",
                "sources" => "source",
                "bindings" => "binding",
                "dependencies" => "dependency",
                _ => "schema",
            });
        let pointer: String = path.iter().map(|s| format!("/{}", escape(s))).collect();
        let key = (part != "document").then(|| path.get(1).copied()).flatten();
        retained = retained.saturating_add(
            pointer.len() + key.map_or(0, str::len) + std::mem::size_of::<Change>(),
        );
        if retained > 64 * 1024 * 1024 {
            return Err(trouble("the differences exceed the report memory limit"));
        }
        changes.push(Change {
            pointer,
            change,
            part,
            key: key.map(str::to_owned),
            old: old.map(JsonRef::to_owned),
            new: new.map(JsonRef::to_owned),
        });
    }
    Ok(changes)
}
fn show(changes: &[Change]) -> io::Result<()> {
    let mut out = io::stdout().lock();
    let width = changes
        .iter()
        .map(|c| text::visible(&c.pointer).chars().count())
        .max()
        .unwrap_or(0);
    let mut last = None;
    for change in changes {
        let group = (change.part, change.key.as_deref());
        if last != Some(group) {
            write!(out, "{}", group.0)?;
            if let Some(key) = group.1 {
                write!(out, " {}", text::visible(key))?;
            }
            writeln!(out)?;
            last = Some(group);
        }
        let pointer = text::visible(&change.pointer);
        write!(out, "  {:<10}", change.change)?;
        if let (Some(old), Some(new)) = (&change.old, &change.new) {
            writeln!(
                out,
                "{pointer:<width$}   {} -> {}",
                text::visible(&text::compact(old.text())),
                text::visible(&text::compact(new.text()))
            )?;
        } else {
            writeln!(out, "{pointer}")?;
        }
    }
    Ok(())
}
