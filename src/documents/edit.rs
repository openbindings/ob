//! Apply RFC 6902 operations in sequence to private SDK snapshots. Only the
//! fully applied, guarded result can reach storage.
//!
//! Each operation becomes byte splices against one snapshot, and the splices
//! are parsed together: one parse for a patch of independent changes, not
//! one per operation. An operation that reads, encloses or reshapes the value
//! a waiting splice changes settles the batch first, so every operation
//! still applies to the result of the ones before it.
use super::{Error, Result, Style, layout};
use crate::{exit::Status, json::quoted, text};
use openbindings::{Document, JsonKind, JsonLimits, JsonRef, JsonValue, Pointer};
use std::{
    collections::{BTreeMap, HashSet},
    ops::Range,
};

pub(super) struct Changes<'a> {
    pub doc: Document,
    pub tests: usize,
    /// The op of each operation that changed the document, in patch order.
    mutations: Vec<&'a str>,
    /// Each operation that wrote over a different value where it added one,
    /// by its number, its op, its path and the value it replaced, shown:
    /// RFC 6902 lets an add replace a member, and tests nothing, so the
    /// patch may not have expected it.
    replaced: Vec<(usize, &'a str, &'a str, String)>,
}
impl Changes<'_> {
    /// One warning for each value an add, copy or move replaced that nothing
    /// before it in the patch required (e2e-contracts): what it replaced,
    /// and what would have guarded it (e2e4-newcomer F6, e2e4-contracts F6).
    pub fn warnings(&self) -> impl Iterator<Item = String> + '_ {
        self.replaced.iter().map(|(n, op, path, old)| {
            format!(
                "warning: the {op} in patch operation {n} replaced {old} at {}; a test operation before it would make the patch require that value",
                display_path(path)
            )
        })
    }
    /// One shape for one change or several (e2e2-contracts, e2e2-provider):
    /// the count, then how many of each operation, `applied 1 change: 1
    /// replace`, `applied 5 changes: 3 add, 2 replace`. The patch itself is
    /// what --dry-run and -F json show.
    pub fn summary(&self) -> String {
        let mut counts = BTreeMap::new();
        for op in &self.mutations {
            *counts.entry(*op).or_insert(0) += 1;
        }
        let counts = counts
            .iter()
            .map(|(op, n)| format!("{n} {op}"))
            .collect::<Vec<_>>()
            .join(", ");
        let n = self.mutations.len();
        let mut line = format!(
            "applied {n} change{}: {counts}",
            if n == 1 { "" } else { "s" }
        );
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
    lookup(doc, path, n)?.ok_or_else(|| {
        let mut message = format!(
            "patch operation {n}: {} does not exist; nothing was written",
            display_path(path)
        );
        if let Some(hint) = alias_hint(doc, path) {
            message.push_str(&format!("\nhint: {hint}"));
        }
        Error::usage(message)
    })
}

/// For a path through an operation's alias, which names nothing in the
/// operations map, the path through its key, in the words the OBI-06
/// refusal's hint uses (R3, e2e3-contracts F8).
fn alias_hint(doc: &Document, path: &str) -> Option<String> {
    let rest = path.strip_prefix("/operations/")?;
    let (token, below) = match rest.split_once('/') {
        Some((token, below)) => (token, Some(below)),
        None => (rest, None),
    };
    let name = decode(token);
    let operations = doc.value().get("operations")?;
    if operations.get(&name).is_some() {
        return None;
    }
    let key = operations.members()?.find_map(|m| {
        let aliases = m.value.get("aliases")?.elements()?;
        aliases
            .into_iter()
            .any(|a| a.as_str() == Some(&name))
            .then(|| m.name.as_str())
            .flatten()
    })?;
    let mut fixed = format!("/operations/{}", key.replace('~', "~0").replace('/', "~1"));
    if let Some(below) = below {
        fixed.push('/');
        fixed.push_str(below);
    }
    Some(format!(
        "{} is an alias of {}; patch paths name operations by key: {}",
        text::visible(&name),
        text::visible(key),
        display_path(&fixed)
    ))
}

pub(super) fn apply<'a>(original: &Document, patch: &'a JsonValue) -> Result<Changes<'a>> {
    let items = patch
        .view()
        .elements()
        .ok_or_else(|| Error::usage("a JSON Patch must be an array of operations"))?;
    let mut batch = Batch::new(original.clone());
    let mut changes = Changes {
        doc: original.clone(),
        tests: 0,
        mutations: Vec::new(),
        replaced: Vec::new(),
    };
    // The places whose values the patch knew before writing over them: a
    // test that held there or around them, or an operation before that wrote
    // them. An add over one of those replaced what the patch expected.
    let mut known: Vec<&str> = Vec::new();
    for (i, item) in items.enumerate() {
        let n = i + 1;
        let path = pointer(item, "path", n)?;
        let op = field(item, "op", n)?
            .as_str()
            .ok_or_else(|| invalid(n, "op must be a string"))?;
        let unexpected = |old: Option<String>| old.filter(|_| !within(&known, path));
        match op {
            "test" => {
                test(batch.view(path)?, path, field(item, "value", n)?, n)?;
                changes.tests += 1;
                known.push(path);
                continue;
            }
            "add" => {
                if let Some(old) = unexpected(batch.add(path, field(item, "value", n)?, n)?) {
                    changes.replaced.push((n, op, path, old));
                }
            }
            "replace" => batch.replace(path, field(item, "value", n)?, n)?,
            "remove" => batch.remove(path, n)?,
            "copy" | "move" => {
                let from = pointer(item, "from", n)?;
                let value = existing(batch.at(from, n)?, from, n)?.to_owned();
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
                    // A member moved to a new name in the same object is
                    // renamed where it stands, its bytes kept, as a binding
                    // key renamed with a patch is (e2e2-provider).
                    if batch.rename(from, path, n)? {
                        changes.mutations.push(op);
                        known.push(path);
                        continue;
                    }
                    batch.remove(from, n)?;
                }
                // The document's own text of a value moved or copied to
                // the same depth stays as it is; elsewhere it is laid out.
                let keep = from.matches('/').count() == path.matches('/').count();
                if let Some(old) = unexpected(batch.add_value(path, value.view(), keep, n)?) {
                    changes.replaced.push((n, op, path, old));
                }
            }
            _ => {
                return Err(invalid(
                    n,
                    "unknown operation (expected add, remove, replace, move, copy or test)",
                ));
            }
        }
        changes.mutations.push(op);
        known.push(path);
    }
    changes.doc = batch.finish()?.ok_or_else(|| {
        Error::refused("the patch removes the document root, so nothing was written")
    })?;
    Ok(changes)
}

/// Whether `path` is one of `places` or inside one of them.
fn within(places: &[&str], path: &str) -> bool {
    places.iter().any(|place| {
        path.strip_prefix(place)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    })
}

/// Bytes waiting to replace a range of the snapshot.
struct Splice {
    range: Range<usize>,
    text: String,
}

/// The patched document so far: a snapshot and the changes waiting on it.
struct Batch {
    doc: Option<Document>,
    splices: Vec<Splice>,
    /// Object members waiting for removal, by the object's pointer: the
    /// offsets of their values. They are planned together when settled.
    removed: BTreeMap<String, HashSet<usize>>,
    /// Objects, by pointer, that gain a member in the waiting splices.
    grown: HashSet<String>,
    /// The pointers whose values waiting changes replace, add or remove, and
    /// every pointer that encloses one of them.
    scopes: HashSet<String>,
    enclosing: HashSet<String>,
    /// At least the snapshot's length with every waiting change applied: a
    /// removal counts only its value until it is planned.
    length: usize,
    /// The document's indent unit and line ending, which every value the
    /// patch writes is laid out in.
    style: Style,
}

impl Batch {
    fn new(doc: Document) -> Self {
        Self {
            style: Style::of(&doc),
            length: doc.as_bytes().len(),
            doc: Some(doc),
            splices: Vec::new(),
            removed: BTreeMap::new(),
            grown: HashSet::new(),
            scopes: HashSet::new(),
            enclosing: HashSet::new(),
        }
    }

    /// Settle the changes `path` reads, encloses or lies inside.
    fn reach(&mut self, path: &str) -> Result<()> {
        let inside = ancestors(path).any(|p| self.scopes.contains(p));
        if inside || self.scopes.contains(path) || self.enclosing.contains(path) {
            self.settle()?;
        }
        Ok(())
    }

    /// The document as every earlier operation left it at `path`.
    fn view(&mut self, path: &str) -> Result<Option<&Document>> {
        self.reach(path)?;
        Ok(self.doc.as_ref())
    }

    fn at(&mut self, path: &str, n: usize) -> Result<&Document> {
        self.reach(path)?;
        current(&self.doc, n)
    }

    /// Record a change to the value at `scope`; every operation before it has
    /// already been reached at that pointer.
    fn wait(&mut self, scope: &str, removed: usize, added: usize, n: usize) -> Result<()> {
        let limit = self.doc.as_ref().map_or(0, |d| d.limits().max_bytes);
        self.length = self.length - removed + added;
        if self.length > limit {
            return Err(invalid(
                n,
                &format!("the result exceeds the SDK's limit of {limit} bytes"),
            ));
        }
        self.scopes.insert(scope.to_owned());
        for p in ancestors(scope) {
            if !self.enclosing.insert(p.to_owned()) {
                break;
            }
        }
        Ok(())
    }

    fn splice(&mut self, scope: &str, range: Range<usize>, text: String, n: usize) -> Result<()> {
        self.wait(scope, range.len(), text.len(), n)?;
        self.splices.push(Splice { range, text });
        Ok(())
    }

    /// Parse the snapshot with every waiting change applied. Splices at one
    /// offset are insertions into one object, kept in patch order.
    fn settle(&mut self) -> Result<()> {
        if self.scopes.is_empty() {
            return Ok(());
        }
        let doc = self.doc.as_ref().expect("changes address a document");
        let mut splices = std::mem::take(&mut self.splices);
        for (object, values) in std::mem::take(&mut self.removed) {
            let object = lookup(doc, &object, 0)?.expect("a waiting removal's object exists");
            splices.extend(removals(object, &values));
        }
        splices.sort_by_key(|s| s.range.start);
        let source = doc.as_bytes();
        let mut bytes = Vec::with_capacity(self.length);
        let mut from = 0;
        for s in &splices {
            bytes.extend_from_slice(&source[from..s.range.start]);
            bytes.extend_from_slice(s.text.as_bytes());
            from = s.range.end;
        }
        bytes.extend_from_slice(&source[from..]);
        let limits = doc.limits();
        let next = Document::parse_owned_with_limits(bytes, limits)
            .map_err(|e| beyond_limits(e.code(), limits))?;
        self.length = next.as_bytes().len();
        self.doc = Some(next);
        self.grown.clear();
        self.scopes.clear();
        self.enclosing.clear();
        Ok(())
    }

    fn finish(mut self) -> Result<Option<Document>> {
        self.settle()?;
        Ok(self.doc)
    }

    fn replace(&mut self, path: &str, v: JsonRef<'_>, n: usize) -> Result<()> {
        self.replace_value(path, v, false, n)
    }

    /// Replace the value at `path` with `v`, laid out as ob fmt lays it out
    /// there unless `keep` says to keep its text.
    fn replace_value(&mut self, path: &str, v: JsonRef<'_>, keep: bool, n: usize) -> Result<()> {
        let doc = existing(self.at(path, n)?, path, n)?;
        let range = span(doc);
        let source = current(&self.doc, n)?.as_bytes();
        let text = if keep {
            v.text().to_owned()
        } else {
            let comma = source[range.end..]
                .iter()
                .find(|c| !c.is_ascii_whitespace())
                == Some(&b',');
            self.lay(v, path, column_at(source, range.start), comma)
        };
        self.splice(path, range, text, n)
    }

    /// `v` as ob fmt lays it out at `path`, its first line starting at
    /// `column`, in the document's own indent unit and line ending: inserts
    /// follow the document, not the patch's own whitespace (e2e2-contracts).
    /// A value whose layout would pass the SDK's byte limit, such as one
    /// nested thousands deep, keeps its text, and the result's admission
    /// decides it.
    fn lay(&self, v: JsonRef<'_>, path: &str, column: usize, comma: bool) -> String {
        let segments: Vec<String> = path.split('/').skip(1).map(decode).collect();
        let segments: Vec<&str> = segments.iter().map(String::as_str).collect();
        layout::fragment_in(v, &segments, column, comma, &self.style)
            .unwrap_or_else(|_| v.text().to_owned())
    }

    fn remove(&mut self, path: &str, n: usize) -> Result<()> {
        if path.is_empty() {
            self.at(path, n)?;
            self.doc = None;
            return Ok(());
        }
        let (parent_path, token) = path.rsplit_once('/').expect("nonroot pointer");
        if self.grown.contains(parent_path) {
            self.settle()?;
        }
        self.reach(path)?;
        let parent = existing(current(&self.doc, n)?, parent_path, n)?;
        if parent.kind() == JsonKind::Array {
            // Removing an element renumbers the ones after it.
            self.reach(parent_path)?;
        }
        let doc = current(&self.doc, n)?;
        let target = span(existing(doc, path, n)?);
        let parent = existing(doc, parent_path, n)?;
        if parent.kind() == JsonKind::Object {
            self.removed
                .entry(parent_path.to_owned())
                .or_default()
                .insert(target.start);
            return self.wait(path, target.len(), 0, n);
        }
        let i: usize = token.parse().expect("an existing element's index");
        let element = |i| parent.element(i).map(span);
        let range = match (element(i + 1), i.checked_sub(1).and_then(element)) {
            (Some(next), _) => target.start..next.start,
            (None, Some(previous)) => previous.end..target.end,
            // The last element: the array closes up to [].
            (None, None) => inside(parent),
        };
        self.splice(parent_path, range, String::new(), n)
    }

    /// Rename the member at `from` to the last token of `path` where it
    /// stands, when both name members of one object and `path` names none
    /// yet; false, changing nothing, otherwise.
    fn rename(&mut self, from: &str, path: &str, n: usize) -> Result<bool> {
        let (Some((parent_path, _)), Some((same, token))) =
            (from.rsplit_once('/'), path.rsplit_once('/'))
        else {
            return Ok(false);
        };
        if parent_path != same {
            return Ok(false);
        }
        if self.removed.contains_key(parent_path) || self.grown.contains(parent_path) {
            self.settle()?;
        }
        self.reach(from)?;
        self.reach(path)?;
        let doc = current(&self.doc, n)?;
        let parent = existing(doc, parent_path, n)?;
        if parent.kind() != JsonKind::Object || lookup(doc, path, n)?.is_some() {
            return Ok(false);
        }
        let value = existing(doc, from, n)?.location().byte_offset;
        let name = parent
            .members()
            .into_iter()
            .flatten()
            .find(|m| m.value.location().byte_offset == value)
            .map(|m| span(m.name))
            .expect("the member at an existing pointer");
        self.splice(parent_path, name, quoted(&decode(token)), n)?;
        Ok(true)
    }

    /// Add `v`, a value the patch supplies, at `path`; the different value
    /// it replaced there, shown, if any.
    fn add(&mut self, path: &str, v: JsonRef<'_>, n: usize) -> Result<Option<String>> {
        self.add_value(path, v, false, n)
    }

    /// Add `v` at `path`, laid out as ob fmt lays it out there unless `keep`
    /// says to keep its text; the different value it replaced, shown, if any.
    fn add_value(
        &mut self,
        path: &str,
        v: JsonRef<'_>,
        keep: bool,
        n: usize,
    ) -> Result<Option<String>> {
        if path.is_empty() {
            let Some(doc) = self.view(path)? else {
                self.doc = Some(Document::from_json(v.to_owned()));
                return Ok(None);
            };
            let old = doc.value().view();
            let different = differs(old, v).then(|| shown(old));
            self.replace_value(path, v, keep, n)?;
            return Ok(different);
        }
        let (parent_path, token) = path.rsplit_once('/').expect("nonempty valid pointer");
        if self.removed.contains_key(parent_path) {
            self.settle()?;
        }
        self.reach(path)?;
        let kind = existing(current(&self.doc, n)?, parent_path, n)?.kind();
        match kind {
            JsonKind::Object => {
                let doc = current(&self.doc, n)?;
                if let Some(old) = lookup(doc, path, n)? {
                    let different = differs(old, v).then(|| shown(old));
                    self.replace_value(path, v, keep, n)?;
                    return Ok(different);
                }
                // An object that was empty took its first member in this
                // batch, laid out with it: add the next one to the result.
                if self.grown.contains(parent_path)
                    && existing(doc, parent_path, n)?.is_empty() == Some(true)
                {
                    self.settle()?;
                }
            }
            // An insertion renumbers the elements after it.
            JsonKind::Array => self.reach(parent_path)?,
            _ => return Err(invalid(n, "the target parent is not an object or an array")),
        }
        let doc = current(&self.doc, n)?;
        let parent = existing(doc, parent_path, n)?;
        let source = doc.as_bytes();
        let lay = |v: JsonRef<'_>, at: &str, column: usize, comma: bool| {
            if keep {
                v.text().to_owned()
            } else {
                self.lay(v, at, column, comma)
            }
        };
        let (scope, range, text) = if kind == JsonKind::Object {
            let key = decode(token);
            if parent.is_empty() == Some(true) {
                // The object and its first member, laid out together.
                let whole = JsonValue::parse(format!("{{{}:{}}}", quoted(&key), v.text()))
                    .map_err(|e| invalid(n, &format!("cannot compose the value: {e}")))?;
                let all = span(parent);
                let comma =
                    source[all.end..].iter().find(|c| !c.is_ascii_whitespace()) == Some(&b',');
                let text = lay(
                    whole.view(),
                    parent_path,
                    column_at(source, all.start),
                    comma,
                );
                (path, all, text)
            } else {
                let (at, text) = insert(source, parent, None, Some(&key), &|column| {
                    lay(v, path, column, false)
                });
                (path, at..at, text)
            }
        } else {
            let i = index(token, parent.len().unwrap_or(0), n)?;
            let before = parent.element(i);
            let (at, text) = if parent.is_empty() == Some(true) {
                let all = inside(parent);
                (all.start, lay(v, path, column_at(source, all.start), false))
            } else {
                insert(source, parent, before, None, &|column| {
                    lay(v, path, column, before.is_some())
                })
            };
            (parent_path, at..at, text)
        };
        if kind == JsonKind::Object {
            self.grown.insert(parent_path.to_owned());
        }
        self.splice(scope, range, text, n)?;
        Ok(None)
    }
}

/// The column, in characters from 0, where byte `offset` of `source` stands.
fn column_at(source: &[u8], offset: usize) -> usize {
    let start = source[..offset]
        .iter()
        .rposition(|&b| b == b'\n')
        .map_or(0, |i| i + 1);
    String::from_utf8_lossy(&source[start..offset])
        .chars()
        .count()
}

/// Whether a value an add replaces is not the one it adds.
fn differs(old: JsonRef<'_>, new: JsonRef<'_>) -> bool {
    old.to_owned().semantic_eq(&new.to_owned()) != Some(true)
}

/// Every pointer that encloses `path`, nearest first: `/a/b` gives `/a`, then
/// the root, the empty pointer.
fn ancestors(path: &str) -> impl Iterator<Item = &str> {
    let mut rest = Some(path);
    std::iter::from_fn(move || {
        let (parent, _) = rest?.rsplit_once('/')?;
        rest = Some(parent);
        Some(parent)
    })
}

/// Remove members of one object together, as the SDK plans a batch: each run
/// of adjacent members takes the separator after it, a run that ends the
/// object takes the one before it, and an object left empty closes up to
/// `{}`, as every edit command's writer closes it (documents::write).
fn removals(object: JsonRef<'_>, values: &HashSet<usize>) -> Vec<Splice> {
    let members: Vec<_> = object
        .members()
        .into_iter()
        .flatten()
        .map(|m| {
            let range = m.name.location().byte_offset..span(m.value).end;
            (range, values.contains(&m.value.location().byte_offset))
        })
        .collect();
    let last = members.len().saturating_sub(1);
    let mut splices = Vec::new();
    let mut i = 0;
    while i < members.len() {
        if !members[i].1 {
            i += 1;
            continue;
        }
        let first = i;
        while i < last && members[i + 1].1 {
            i += 1;
        }
        let range = if i < last {
            members[first].0.start..members[i + 1].0.start
        } else if first > 0 {
            members[first - 1].0.end..members[i].0.end
        } else {
            inside(object)
        };
        splices.push(Splice {
            range,
            text: String::new(),
        });
        i += 1;
    }
    splices
}

/// An array index for add: an element's index, or the length to append.
fn index(token: &str, len: usize, n: usize) -> Result<usize> {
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
    Ok(i)
}

/// Why a patched document cannot be admitted, in the limit's own terms.
fn beyond_limits(code: &str, limits: JsonLimits) -> Error {
    let reason = match code {
        "byte-limit" => format!("exceeds the SDK's limit of {} bytes", limits.max_bytes),
        "node-limit" => format!(
            "holds more than the {} values the SDK admits",
            limits.max_nodes
        ),
        "depth-limit" => format!(
            "nests deeper than the {} levels the SDK admits",
            limits.max_depth
        ),
        _ => "is not valid JSON".to_owned(),
    };
    Error::usage(format!(
        "the patched document {reason}; nothing was written"
    ))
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
    // and the patch supplied the other. Show each as spelled, as J14 does;
    // in values too long to show whole, the place they first differ, so an
    // operation that differs in its description names /description
    // (e2e3-contracts F3).
    let detail = match actual {
        Some(v) => {
            let (at, has, expects) = first_difference(v, expected, path);
            let has = has.map_or_else(|| "no value".to_owned(), shown);
            let expects = expects.map_or_else(|| "no value".to_owned(), shown);
            if at == path {
                if has == expects {
                    format!(
                        "the values differ after their first {} characters",
                        SHOWN - 1
                    )
                } else {
                    format!("the document has {has}, the patch expects {expects}")
                }
            } else if has == expects {
                format!(
                    "the values first differ at {}, after the first {} characters there",
                    display_path(&at),
                    SHOWN - 1
                )
            } else {
                format!(
                    "the values first differ at {}, where the document has {has} and the patch expects {expects}",
                    display_path(&at)
                )
            }
        }
        None => "the path does not exist".to_owned(),
    };
    let mut message = format!(
        "test failed at {}: {detail}; nothing was written",
        display_path(path)
    );
    if actual.is_none()
        && let Some(hint) = doc.and_then(|d| alias_hint(d, path))
    {
        message.push_str(&format!("\nhint: {hint}"));
    }
    Err(Error::Command(Status::No, message))
}

/// How many characters of a value a message shows (text::excerpt).
const SHOWN: usize = 40;

fn shown(v: JsonRef<'_>) -> String {
    text::excerpt(v.text(), SHOWN)
}

/// Where two values that are not equal first differ, by RFC 6902's test
/// equality: from `path`, into the first member (in the document's order,
/// then the patch's) or element that differs, for as long as both are
/// objects or both arrays and either is too long to show whole. Each side
/// is its value there, or `None` where it has none.
fn first_difference<'a>(
    mut has: JsonRef<'a>,
    mut expects: JsonRef<'a>,
    path: &str,
) -> (String, Option<JsonRef<'a>>, Option<JsonRef<'a>>) {
    let equal =
        |a: JsonRef<'_>, b: JsonRef<'_>| a.to_owned().semantic_eq(&b.to_owned()) == Some(true);
    let whole = |v: JsonRef<'_>| text::excerpt(v.text(), usize::MAX).chars().count() <= SHOWN;
    let mut at = path.to_owned();
    loop {
        if whole(has) && whole(expects) {
            return (at, Some(has), Some(expects));
        }
        // The first place below this one where the two differ.
        let next = match (has.kind(), expects.kind()) {
            (JsonKind::Object, JsonKind::Object) => {
                let name = |m: &openbindings::JsonMember<'a>| m.name.as_str().map(str::to_owned);
                let mine = has.members().into_iter().flatten().find_map(|m| {
                    let key = name(&m)?;
                    match expects.get(&key) {
                        Some(theirs) if equal(m.value, theirs) => None,
                        theirs => Some((key, Some(m.value), theirs)),
                    }
                });
                mine.or_else(|| {
                    expects.members().into_iter().flatten().find_map(|m| {
                        let key = name(&m)?;
                        has.get(&key)
                            .is_none()
                            .then_some((key, None, Some(m.value)))
                    })
                })
            }
            (JsonKind::Array, JsonKind::Array) => {
                let n = has.len().unwrap_or(0).max(expects.len().unwrap_or(0));
                (0..n).find_map(|i| match (has.element(i), expects.element(i)) {
                    (Some(a), Some(b)) if equal(a, b) => None,
                    (a, b) => Some((i.to_string(), a, b)),
                })
            }
            _ => None,
        };
        let Some((token, a, b)) = next else {
            return (at, Some(has), Some(expects));
        };
        at = format!("{at}/{}", token.replace('~', "~0").replace('/', "~1"));
        match (a, b) {
            (Some(a), Some(b)) => (has, expects) = (a, b),
            (a, b) => return (at, a, b),
        }
    }
}
/// Where a new member or element goes and its text. New siblings inherit
/// local separators; one before an indexed array element is an insertion,
/// which Document::set deliberately does not offer. `value` lays the value
/// out from the column it starts in. Only the parent's own text is read,
/// and the document's bytes for that column.
fn insert(
    source_bytes: &[u8],
    parent: JsonRef<'_>,
    before: Option<JsonRef<'_>>,
    key: Option<&str>,
    value: &dyn Fn(usize) -> String,
) -> (usize, String) {
    let base = parent.location().byte_offset;
    let source = parent.text();
    let at = |v: JsonRef<'_>| v.location().byte_offset - base;
    let after = |v: JsonRef<'_>| at(v) + v.text().len();
    let first = parent
        .members()
        .and_then(|mut items| items.next().map(|m| m.name))
        .or_else(|| parent.element(0));
    let sep = first.map_or("", |first| &source[1..at(first)]);
    let gap = if sep.is_empty()
        && let (Some(first), Some(second)) = (parent.element(0), parent.element(1))
    {
        source[after(first)..at(second)]
            .split_once(',')
            .map_or("", |(_, ws)| ws)
    } else {
        sep
    };
    let mut inserted = String::new();
    let offset = match before {
        Some(item) => at(item),
        None => {
            inserted.push(',');
            inserted.push_str(gap);
            // Only JSON whitespace follows the last member or element.
            source[..source.len() - 1]
                .trim_end_matches([' ', '\t', '\n', '\r'])
                .len()
        }
    };
    if let Some(key) = key {
        inserted.push_str(&quoted(key));
        let colon = parent
            .members()
            .and_then(|mut m| m.next())
            .map_or(":", |m| &source[after(m.name)..at(m.value)]);
        inserted.push_str(colon);
    }
    let column = match inserted.rsplit_once('\n') {
        Some((_, tail)) => tail.chars().count(),
        None => column_at(source_bytes, base + offset) + inserted.chars().count(),
    };
    inserted.push_str(&value(column));
    if before.is_some() {
        inserted.push(',');
        inserted.push_str(gap);
    }
    (base + offset, inserted)
}

fn span(v: JsonRef<'_>) -> Range<usize> {
    let start = v.location().byte_offset;
    start..start + v.text().len()
}

/// Everything between a container's brackets.
fn inside(container: JsonRef<'_>) -> Range<usize> {
    let all = span(container);
    all.start + 1..all.end - 1
}

#[cfg(test)]
mod tests {
    use super::*;

    fn value(text: &str) -> JsonValue {
        JsonValue::parse(text).unwrap()
    }

    #[test]
    fn independent_operations_wait_for_one_parse() {
        let original = Document::parse(
            r#"{"openbindings":"0.2.0","operations":{"a":{},"b":{"description":"x"}},"x-l":[1,2,3],"x-o":{"k":1,"m":2}}"#,
        )
        .unwrap();
        let mut batch = Batch::new(original.clone());
        let yes = value("true");
        batch
            .replace("/operations/b/description", value(r#""y""#).view(), 1)
            .unwrap();
        batch.add("/operations/c", yes.view(), 2).unwrap();
        batch.add("/operations/d", yes.view(), 3).unwrap();
        batch.remove("/x-o/k", 4).unwrap();
        batch.remove("/x-o/m", 5).unwrap();
        batch.add("/x-l/1", yes.view(), 6).unwrap();
        let snapshot = batch.doc.as_ref().unwrap().as_bytes();
        assert_eq!(
            snapshot,
            original.as_bytes(),
            "no operation was parsed alone"
        );
        assert_eq!(
            std::str::from_utf8(batch.finish().unwrap().unwrap().as_bytes()).unwrap(),
            r#"{"openbindings":"0.2.0","operations":{"a":{},"b":{"description":"y"},"c":true,"d":true},"x-l":[1,true,2,3],"x-o":{}}"#
        );
    }

    #[test]
    fn an_operation_on_a_waiting_value_applies_to_the_earlier_result() {
        let mut batch = Batch::new(Document::parse(r#"{"x":[1,2,3],"y":{"a":1}}"#).unwrap());
        batch.remove("/x/0", 1).unwrap();
        batch.remove("/x/0", 2).unwrap();
        batch.replace("/y/a", value("5").view(), 3).unwrap();
        let five = batch.view("/y/a").unwrap().unwrap().value().at("/y/a");
        assert_eq!(five.map(|v| v.text()), Some("5"));
        batch.add("/y/b", value("6").view(), 4).unwrap();
        batch.remove("/y/a", 5).unwrap();
        let result = batch.finish().unwrap().unwrap();
        assert_eq!(result.as_bytes(), br#"{"x":[3],"y":{"b":6}}"#);
    }
}
