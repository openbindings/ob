use super::*;
use openbindings::{
    Edit, ExternalSchemas, Pointer, PreparationLimits, ResolutionFailureKind, Schema,
};
use openbindings_schema_comparison as profile;
use openbindings_source_pull::{ExistingTarget, Proposal};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::atomic::AtomicBool,
};

pub(super) fn target(entry: &ExistingEntry) -> (&'static str, String) {
    match entry.target() {
        ExistingTarget::Schema(s) => ("schemas", word(s)),
        ExistingTarget::Binding(s) => ("bindings", word(s)),
        ExistingTarget::Source(s) => ("sources", word(s)),
    }
}

pub(super) struct ProposalEdit {
    pub label: String,
    pub writes: Vec<edit::Change>,
    pub uses: Vec<String>,
    /// Each operation the proposal changes, through its input or output or a
    /// schema they reach, with the other parts that rely on it.
    pub affected: Vec<Affected>,
    /// The kind's class for the change, as the report labels it.
    pub change: Option<Change>,
    pub contested: BTreeSet<String>,
    /// What the proposal changes, in one line, for an entry the kind gives
    /// no message.
    pub carries: String,
    /// What the comparison profile says of each operation the proposal
    /// changes, as ob compat would: the operation after the proposal
    /// against the operation before it.
    pub compatibility: Vec<Judged>,
}
pub(super) struct Judged {
    pub operation: String,
    pub checked_as: Vec<&'static str>,
    pub verdict: profile::Verdict,
}
pub(super) struct Affected {
    pub operation: String,
    pub bindings: Vec<String>,
    pub dependencies: Vec<String>,
    pub slots: Vec<String>,
}
impl Affected {
    pub fn shared(&self) -> bool {
        !self.bindings.is_empty() || !self.dependencies.is_empty()
    }
    pub fn note(&self) -> String {
        let mut effects = Vec::new();
        if !self.bindings.is_empty() {
            effects.push(format!(
                "{} is also realized by {}",
                self.operation,
                self.bindings.join(", ")
            ));
        }
        if !self.dependencies.is_empty() {
            effects.push(format!(
                "{} is consumed by {}",
                self.operation,
                self.dependencies.join(", ")
            ));
        }
        effects.join("; ")
    }
}
/// An author's annotation that applying a proposal could not keep: the
/// proposed schema has no schema object where it was written.
pub(super) struct Dropped {
    pub entry: String,
    pub pointer: String,
    pub keyword: String,
}
impl ProposalEdit {
    pub fn new(entry: &ExistingEntry, doc: &Document) -> Option<Self> {
        let (map, key) = target(entry);
        let label = format!("{map}/{key}");
        let mut p = Self {
            label: label.clone(),
            writes: vec![],
            uses: vec![],
            affected: vec![],
            change: entry.change(),
            contested: BTreeSet::new(),
            carries: String::new(),
            compatibility: vec![],
        };
        match entry.proposal()? {
            Proposal::Schema(s) => {
                let schema = s.schema();
                let changes =
                    describe::schema(doc.value().at(&format!("/{label}")), Some(schema.view()));
                p.carries = if changes.is_empty() {
                    "proposes a new schema".into()
                } else {
                    changes.join(", ")
                };
                p.writes.push((format!("/{label}"), Some(schema)));
            }
            Proposal::Source(s) => {
                let data = s.data();
                p.carries = if data.is_some() {
                    "new source data"
                } else {
                    "removes the source data"
                }
                .into();
                p.writes.push((format!("/{label}/data"), data));
            }
            Proposal::Binding(b) => {
                let operation = doc.value().at(&format!("/{label}/operation"))?.as_str()?;
                let removes: Vec<_> = b.remove().into_iter().flatten().map(word).collect();
                let mut slots = Vec::new();
                let mut carries = Vec::new();
                for (field, value) in [
                    ("data", b.data()),
                    ("input", b.input()),
                    ("output", b.output()),
                ] {
                    if value.is_none() && !removes.iter().any(|f| f == field) {
                        continue;
                    }
                    let path = if field == "data" {
                        carries.push(if value.is_some() {
                            "new binding data".to_owned()
                        } else {
                            "removes the binding data".to_owned()
                        });
                        format!("/{label}/data")
                    } else {
                        slots.push(field.to_string());
                        let path = format!("/operations/{}/{field}", segment(operation));
                        let old = doc.value().at(&path);
                        let changes = describe::schema(old, value.as_ref().map(JsonValue::view));
                        carries.push(match (&value, old.is_some(), changes.is_empty()) {
                            (None, _, _) => format!("removes {operation}'s {field}"),
                            (Some(_), false, _) => format!("declares {operation}'s {field}"),
                            (Some(_), true, true) => format!("a new {field} for {operation}"),
                            (Some(_), true, false) => {
                                format!("{operation}'s {field}: {}", changes.join(", "))
                            }
                        });
                        path
                    };
                    p.writes.push((path, value));
                }
                p.carries = carries.join("; ");
                p.uses = b.uses().into_iter().flatten().map(word).collect();
                if !slots.is_empty() {
                    p.affected.push(Affected {
                        operation: operation.into(),
                        bindings: vec![],
                        dependencies: vec![],
                        slots,
                    });
                }
            }
        }
        Some(p)
    }
    /// Name what relies on each operation the proposal changes. A schema
    /// proposal changes every operation whose input or output reaches the
    /// schema; its own source's bindings are its view, so they are not named.
    pub fn find_affected(
        &mut self,
        doc: &Document,
        reach: &Reach,
        source: &str,
        remaining: &mut usize,
    ) -> Result<()> {
        if let Some(schema) = self.label.strip_prefix("schemas/") {
            for (operation, slots) in reach.operations(schema) {
                self.affected.push(Affected {
                    operation,
                    bindings: vec![],
                    dependencies: vec![],
                    slots,
                });
            }
        }
        let own = self.label.strip_prefix("bindings/");
        for a in &mut self.affected {
            for (map, list) in [
                ("bindings", &mut a.bindings),
                ("dependencies", &mut a.dependencies),
            ] {
                for key in names(doc, map, "operation", &a.operation) {
                    if map == "bindings"
                        && (Some(key) == own
                            || own.is_none()
                                && doc
                                    .value()
                                    .at(&format!("{}/source", label("bindings", key)))
                                    .and_then(JsonRef::as_str)
                                    == Some(source))
                    {
                        continue;
                    }
                    reserve(remaining, size_of::<String>() + key.len())?;
                    list.push(key.to_owned());
                }
            }
        }
        Ok(())
    }
    pub fn shared(&self) -> bool {
        self.affected.iter().any(Affected::shared)
    }
    /// Compare each operation the proposal changes, after it against
    /// before it, under the comparison profile, checked as the document
    /// uses the operation: realized when bindings name it, consumed when a
    /// dependency does. The kind's class is its own judgment; this is ob
    /// compat's, shown beside it so the two scales cannot be confused.
    pub fn judge(&mut self, doc: &Document) {
        if self.affected.iter().all(|a| a.slots.is_empty()) {
            return;
        }
        let edits: Vec<_> = self
            .writes
            .iter()
            .map(|(path, value)| match value {
                Some(v) => Edit::set_at(path.as_str(), v.clone()),
                None => Edit::remove_at(path.as_str()),
            })
            .collect();
        let Ok(after) = Document::from_json(doc.value().clone()).edit(&edits) else {
            return;
        };
        let contexts = (
            profile::ComparisonContext::new(doc.value().clone()),
            profile::ComparisonContext::new(after.value().clone()),
        );
        for a in &self.affected {
            let realized = !names(doc, "bindings", "operation", &a.operation).is_empty();
            let consumed = !names(doc, "dependencies", "operation", &a.operation).is_empty();
            let roles = match (realized, consumed) {
                (true, false) => vec![profile::OperationRole::Realized],
                (false, true) => vec![profile::OperationRole::Consumed],
                _ => vec![
                    profile::OperationRole::Realized,
                    profile::OperationRole::Consumed,
                ],
            };
            let mut verdict = profile::Verdict::Compatible;
            for slot in &a.slots {
                let path = format!("/operations/{}/{slot}", segment(&a.operation));
                let (Some(old), Some(new)) = (doc.value().at(&path), after.value().at(&path))
                else {
                    continue;
                };
                let direction = if slot == "input" {
                    profile::Direction::Input
                } else {
                    profile::Direction::Output
                };
                let target = contexts.0.schema(old.to_owned());
                let candidate = contexts.1.schema(new.to_owned());
                for role in &roles {
                    let (t, c) = if *role == profile::OperationRole::Consumed {
                        (&candidate, &target)
                    } else {
                        (&target, &candidate)
                    };
                    let v =
                        profile::compare(direction, t, c, &profile::ComparisonLimits::default())
                            .map_or(profile::Verdict::Indeterminate, |c| c.verdict());
                    verdict = profile::Verdict::collapse([verdict, v]);
                }
            }
            self.compatibility.push(Judged {
                operation: a.operation.clone(),
                checked_as: roles
                    .iter()
                    .map(|r| match r {
                        profile::OperationRole::Consumed => "consumed",
                        _ => "realized",
                    })
                    .collect(),
                verdict,
            });
        }
    }
    /// The operations the profile finds incompatible after the proposal.
    pub fn incompatible(&self) -> Vec<&str> {
        self.compatibility
            .iter()
            .filter(|j| j.verdict == profile::Verdict::Incompatible)
            .map(|j| j.operation.as_str())
            .collect()
    }
    pub fn breaking(&self) -> bool {
        self.change == Some(Change::Breaking)
    }
    /// The class a plain --apply leaves the proposal for, when it changes an
    /// operation other parts rely on: breaking, or dangerous, the Source
    /// Puller's class for a change a caller may fail on, and for one the
    /// kind cannot classify (choice 59, revised in choice 74). Only
    /// --apply=<entry> applies such a proposal.
    pub fn held(&self) -> Option<&'static str> {
        match self.change {
            Some(class @ (Change::Breaking | Change::Dangerous)) if self.shared() => {
                Some(class.as_str())
            }
            _ => None,
        }
    }
    pub fn selected(&self, flags: &[&str]) -> bool {
        self.contested.is_empty()
            && (flags.contains(&self.label.as_str())
                || flags.contains(&"") && self.held().is_none())
    }
    /// The writes with the author's annotations carried into each proposed
    /// schema, and those it has no place for. Annotations are what the
    /// schema-comparison profile strips (its annotation keywords and `x-`
    /// extensions): they never make an entry stale, so they are the author's.
    pub fn carry(&self, before: &ConformantDocument) -> Result<(Vec<edit::Change>, Vec<Dropped>)> {
        let mut writes = Vec::new();
        let mut dropped = Vec::new();
        for (path, value) in &self.writes {
            let Some(old) = old_schema(before, path) else {
                writes.push((path.clone(), value.clone()));
                continue;
            };
            let mut edits = Vec::new();
            for (at, keyword, annotation, kind) in annotations(&old) {
                let place = value
                    .as_ref()
                    .and_then(|v| v.at(&at))
                    .filter(|_| kind == Place::Schema);
                if place.is_some_and(|v| v.members().is_some()) {
                    let keep = place.and_then(|v| v.get(&keyword));
                    if keep.is_none_or(|v| v.to_owned().semantic_eq(&annotation) != Some(true)) {
                        edits.push(Edit::set_at(
                            &format!("{at}/{}", segment(&keyword)),
                            annotation,
                        ));
                    }
                } else if !value
                    .as_ref()
                    .is_some_and(|v| moved(v.view(), &at, &keyword, &annotation))
                {
                    dropped.push(Dropped {
                        entry: self.label.clone(),
                        pointer: format!("{path}{at}"),
                        keyword,
                    });
                }
            }
            let value = match value {
                Some(v) if !edits.is_empty() => Some(
                    Document::from_json(v.clone())
                        .edit(&edits)
                        .map_err(|e| Error::refuse(format!("cannot keep the annotations: {e}")))?
                        .value()
                        .clone(),
                ),
                other => other.clone(),
            };
            writes.push((path.clone(), value));
        }
        Ok((writes, dropped))
    }
}

/// Whether the proposed schema itself supplies an annotation whose place it
/// removed: the place was a member of a map of schemas (`properties`,
/// `$defs`, ...) or an item of an array of them (`prefixItems`, `allOf`,
/// ...), and another member there carries the same keyword with the same
/// value at the same place within it, as a member the source renamed
/// carries what the source wrote on it (`dueDate` becoming `due`, both
/// `"format": "date"`). Such a value is the source's, never one of the
/// author's that applying the proposal loses.
fn moved(proposed: JsonRef<'_>, at: &str, keyword: &str, annotation: &JsonValue) -> bool {
    let tokens: Vec<String> = at.split('/').skip(1).map(decode).collect();
    let pointer = |tokens: &[String]| {
        tokens
            .iter()
            .map(|t| format!("/{}", segment(t)))
            .collect::<String>()
    };
    // The first token the proposal lacks, with the map or array above it.
    let Some(gone) = (1..tokens.len()).find(|&i| proposed.at(&pointer(&tokens[..=i])).is_none())
    else {
        return false;
    };
    let Some(container) = proposed.at(&pointer(&tokens[..gone])) else {
        return false;
    };
    let within = pointer(&tokens[gone + 1..]);
    let carries = |member: JsonRef<'_>| {
        member
            .at(&within)
            .and_then(|place| place.get(keyword))
            .is_some_and(|v| v.to_owned().semantic_eq(annotation) == Some(true))
    };
    match tokens[gone - 1].as_str() {
        "properties" | "patternProperties" | "$defs" | "definitions" | "dependentSchemas" => {
            container
                .members()
                .into_iter()
                .flatten()
                .any(|m| m.name.as_str() != Some(tokens[gone].as_str()) && carries(m.value))
        }
        "prefixItems" | "allOf" | "anyOf" | "oneOf" => {
            container.elements().into_iter().flatten().any(carries)
        }
        _ => false,
    }
}
/// The schema a write replaces: a schemas entry, or an operation's input or output.
fn old_schema(doc: &ConformantDocument, path: &str) -> Option<Schema> {
    let mut parts = path.strip_prefix('/')?.split('/').map(decode);
    match (
        parts.next()?.as_str(),
        parts.next()?,
        parts.next(),
        parts.next(),
    ) {
        ("schemas", key, None, None) => doc.schema(&key),
        ("operations", key, Some(slot), None) => {
            let operation = doc.operation(&key)?;
            match slot.as_str() {
                "input" => operation.input(),
                "output" => operation.output(),
                _ => None,
            }
        }
        _ => None,
    }
}
fn decode(token: &str) -> String {
    token.replace("~1", "/").replace("~0", "~")
}
pub(super) fn is_annotation(keyword: &str) -> bool {
    keyword.starts_with("x-")
        || matches!(
            keyword,
            "title"
                | "description"
                | "examples"
                | "default"
                | "deprecated"
                | "readOnly"
                | "writeOnly"
                | "$comment"
                | "$schema"
                | "format"
                | "discriminator"
        )
}
/// Where an annotation was written: a schema position, or one the SDK's
/// inventory could not place, whose annotation is reported, never carried.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Place {
    Schema,
    Unplaced,
}
/// Annotations at the schema's own schema positions, as (pointer relative to
/// the schema, keyword, value, place). The SDK's inventory decides which
/// objects are schemas, so literal values such as a const are never read.
fn annotations(schema: &Schema) -> Vec<(String, String, JsonValue, Place)> {
    let value = schema.json();
    let inventory = schema
        .environment(
            &ExternalSchemas::default(),
            &PreparationLimits::default(),
            &AtomicBool::new(false),
        )
        .map(|environment| environment.root());
    let mut found = Vec::new();
    let mut pending = vec![(String::new(), value.view())];
    while let Some((at, node)) = pending.pop() {
        if let Some(members) = node.members() {
            let here: Vec<_> = members
                .filter_map(|m| Some((m.name.as_str()?, m.value)))
                .filter(|(k, _)| is_annotation(k))
                .collect();
            let place = if here.is_empty() {
                None
            } else if at.is_empty() {
                Some(Place::Schema)
            } else {
                let located = at
                    .parse::<Pointer>()
                    .ok()
                    .zip(inventory.as_ref().ok())
                    .map(|(p, root)| root.subschema_at(&p));
                match located {
                    Some(Ok(_)) => Some(Place::Schema),
                    Some(Err(e)) if matches!(e.kind, ResolutionFailureKind::NotSchemaLocation) => {
                        None
                    }
                    _ => Some(Place::Unplaced),
                }
            };
            if let Some(place) = place {
                found.extend(
                    here.into_iter()
                        .map(|(k, v)| (at.clone(), k.to_owned(), v.to_owned(), place)),
                );
            }
            for m in node.members().into_iter().flatten() {
                if let Some(name) = m.name.as_str() {
                    pending.push((format!("{at}/{}", segment(name)), m.value));
                }
            }
        } else if let Some(items) = node.elements() {
            for (i, item) in items.enumerate() {
                pending.push((format!("{at}/{i}"), item));
            }
        }
    }
    found.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
    found
}

/// Which operations reach each schema through their input or output,
/// directly or through other schemas, from the SDK's resolved references.
#[derive(Default)]
pub(super) struct Reach(HashMap<String, Vec<(Option<String>, String)>>);
impl Reach {
    pub fn of(doc: &Document) -> Result<Self> {
        let mut referrers: HashMap<String, Vec<(Option<String>, String)>> = HashMap::new();
        for (site, target) in additions::references(doc)? {
            let mut to = target.split('/').skip(1).map(decode);
            let (Some(map), Some(schema)) = (to.next(), to.next()) else {
                continue;
            };
            if map != "schemas" {
                continue;
            }
            let mut from = site.split('/').skip(1).map(decode);
            let referrer = match (from.next().as_deref(), from.next(), from.next()) {
                (Some("schemas"), Some(key), _) => (None, key),
                (Some("operations"), Some(key), Some(slot))
                    if slot == "input" || slot == "output" =>
                {
                    (Some(slot), key)
                }
                _ => continue,
            };
            let list = referrers.entry(schema).or_default();
            if !list.contains(&referrer) {
                list.push(referrer);
            }
        }
        Ok(Self(referrers))
    }
    pub fn operations(&self, schema: &str) -> Vec<(String, Vec<String>)> {
        let mut operations: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut seen = BTreeSet::from([schema.to_owned()]);
        let mut queue = vec![schema.to_owned()];
        while let Some(s) = queue.pop() {
            for (slot, key) in self.0.get(&s).into_iter().flatten() {
                match slot {
                    Some(slot) => {
                        let slots = operations.entry(key.clone()).or_default();
                        if !slots.contains(slot) {
                            slots.push(slot.clone());
                            slots.sort();
                        }
                    }
                    None if seen.insert(key.clone()) => queue.push(key.clone()),
                    None => {}
                }
            }
        }
        operations.into_iter().collect()
    }
}

/// What a pulled source stands behind in this run: the schemas it reports
/// current or adds, and the operations its current or added bindings realize.
/// A schema its report accounts for (any existing entry, or an addition) is a
/// leaf of those bindings' comparisons (the Source Puller's reference rule);
/// one it does not account for was compared through the reference.
#[derive(Default)]
struct Vouched {
    schemas: BTreeSet<String>,
    accounted: BTreeSet<String>,
    operations: BTreeSet<String>,
}
impl Vouched {
    fn contests(&self, proposal: &ProposalEdit) -> bool {
        let realized = proposal
            .affected
            .iter()
            .any(|a| self.operations.contains(&a.operation));
        match proposal.label.strip_prefix("schemas/") {
            Some(s) => self.schemas.contains(s) || !self.accounted.contains(s) && realized,
            None => realized,
        }
    }
}
fn vouched(pull: &Pulled, doc: &Document) -> Vouched {
    let mut v = Vouched::default();
    for e in pull.report.existing().into_iter().flatten() {
        if let ("schemas", key) = target(&e) {
            v.accounted.insert(key);
        }
        if e.status() != ExistingStatus::Current {
            continue;
        }
        match target(&e) {
            ("schemas", key) => {
                v.schemas.insert(key);
            }
            ("bindings", key) => {
                if let Some(op) = doc
                    .value()
                    .at(&format!("{}/operation", label("bindings", &key)))
                    .and_then(JsonRef::as_str)
                {
                    v.operations.insert(op.to_owned());
                }
            }
            _ => {}
        }
    }
    for a in pull.report.added() {
        if pull
            .additions
            .chosen
            .contains(&format!("bindings/{}", word(a.binding())))
        {
            v.operations.insert(word(a.operation()));
        }
    }
    let added: Vec<_> = pull
        .additions
        .chosen
        .iter()
        .filter_map(|id| id.strip_prefix("schemas/"))
        .map(str::to_owned)
        .collect();
    v.accounted.extend(added.iter().cloned());
    v.schemas.extend(added);
    v
}

/// A proposal is contested when another source pulled in the same run
/// proposes a different value for one of its writes, or stands behind what
/// it changes: reports the entry current, adds it, or realizes an operation
/// it changes through a current or added binding. Applying either would
/// leave a document that some source's report in this run does not describe.
pub(super) fn contests(rows: &mut [Row], doc: &Document, remaining: &mut usize) -> Result<()> {
    let mut owners: BTreeMap<String, Vec<(usize, usize)>> = BTreeMap::new();
    for (i, row) in rows.iter().enumerate() {
        if let Some(p) = &row.pulled {
            for (j, proposal) in p.proposals.iter().enumerate() {
                for (path, _) in &proposal.writes {
                    owners.entry(path.clone()).or_default().push((i, j));
                }
            }
        }
    }
    let mut contests: Vec<((usize, usize), BTreeSet<String>)> = Vec::new();
    for (path, at) in owners {
        if at.len() < 2 {
            continue;
        }
        let values: Vec<_> = at
            .iter()
            .filter_map(|&(i, j)| {
                let p = &rows[i].pulled.as_ref()?.proposals[j];
                Some((i, p.writes.iter().find(|(key, _)| key == &path)?.1.clone()))
            })
            .collect();
        let Some((_, first)) = values.first() else {
            continue;
        };
        if values.iter().all(|(_, v)| {
            context::same(
                first.as_ref().map(JsonValue::view),
                v.as_ref().map(JsonValue::view),
            )
        }) {
            continue;
        }
        let sources: BTreeSet<_> = values.iter().map(|(i, _)| rows[*i].key.clone()).collect();
        contests.extend(at.into_iter().map(|at| (at, sources.clone())));
    }
    let stands: Vec<_> = rows
        .iter()
        .map(|row| row.pulled.as_ref().map(|p| vouched(p, doc)))
        .collect();
    for (i, row) in rows.iter().enumerate() {
        let Some(p) = &row.pulled else { continue };
        for (j, proposal) in p.proposals.iter().enumerate() {
            let others: BTreeSet<_> = stands
                .iter()
                .enumerate()
                .filter(|(k, _)| *k != i)
                .filter_map(|(k, v)| Some((k, v.as_ref()?)))
                .filter(|(_, v)| v.contests(proposal))
                .map(|(k, _)| rows[k].key.clone())
                .collect();
            if !others.is_empty() {
                let mut sources = others;
                sources.insert(row.key.clone());
                contests.push(((i, j), sources));
            }
        }
    }
    for ((i, j), sources) in contests {
        let per_entry = sources
            .iter()
            .map(|s| size_of::<String>() + s.len())
            .sum::<usize>();
        reserve(remaining, per_entry)?;
        if let Some(p) = &mut rows[i].pulled {
            p.proposals[j].contested.extend(sources);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expanded_relationships_share_one_memory_budget() {
        let doc = Document::parse(r#"{"bindings":{"a":{"operation":"op"},"b":{"operation":"op"}},"dependencies":{"calls":{"operation":"op"}}}"#).unwrap();
        let mut proposal = ProposalEdit {
            label: "bindings/a".into(),
            writes: vec![],
            uses: vec![],
            affected: vec![Affected {
                operation: "op".into(),
                bindings: vec![],
                dependencies: vec![],
                slots: vec!["input".into()],
            }],
            change: Some(Change::Breaking),
            contested: BTreeSet::new(),
            carries: String::new(),
            compatibility: vec![],
        };
        let mut budget = size_of::<String>() + 1;
        let reach = Reach(HashMap::new());
        let error = proposal
            .find_affected(&doc, &reach, "s", &mut budget)
            .unwrap_err();
        assert_eq!(budget, 0);
        assert!(error.message.contains("combined pull report"));
        assert_eq!(error.status, Status::Refused);
    }
}
