use super::*;
use openbindings::{Edit, ExternalSchemas, Pointer, ResolutionFailureKind, Schema};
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
    pub retargeted: Vec<String>,
    pub writes: Vec<edit::Change>,
    pub uses: Vec<String>,
    /// Each operation the proposal changes, through its input or output or a
    /// schema they reach, with what relies on it.
    pub affected: Vec<Affected>,
    /// The kind's class for the change, as the report labels it.
    pub change: Option<Change>,
    pub contested: BTreeSet<String>,
    /// An unreachable schema proposal must also yield to overlapping writes.
    pub outside_conflict: bool,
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
/// An operation a proposal changes, with what relies on it.
pub(super) struct Affected {
    pub operation: String,
    pub bindings: Vec<String>,
    /// The sources those bindings name, each once, in their order.
    pub through: Vec<String>,
    pub dependencies: Vec<String>,
    pub aliases: Vec<String>,
    /// The pulled source, when no binding through it realizes the operation.
    pub unbound: Option<String>,
    pub slots: Vec<String>,
    /// Those of `slots` the document holds and the proposal removes.
    pub removed: Vec<String>,
}
impl Affected {
    fn new(operation: impl Into<String>, slots: Vec<String>) -> Self {
        Self {
            operation: operation.into(),
            bindings: vec![],
            through: vec![],
            dependencies: vec![],
            aliases: vec![],
            unbound: None,
            slots,
            removed: vec![],
        }
    }
    /// Each reason the operation counts as shared.
    fn reliance(&self) -> Vec<Reliance<'_>> {
        let mut reasons = Vec::new();
        if !self.bindings.is_empty() {
            reasons.push(Reliance::Realized(&self.bindings, &self.through));
        }
        if !self.dependencies.is_empty() {
            reasons.push(Reliance::Consumed(&self.dependencies));
        }
        if !self.aliases.is_empty() {
            reasons.push(Reliance::Named(&self.aliases));
        }
        reasons.extend(self.unbound.as_deref().map(Reliance::Unbound));
        reasons
    }
}
/// Why an operation a proposal changes counts as shared (choice 59, revised
/// in choice 75), as a proposal's row and the warning of an applied one say.
pub(super) enum Reliance<'a> {
    /// Other bindings realize it, through these sources.
    Realized(&'a [String], &'a [String]),
    /// Dependencies consume it.
    Consumed(&'a [String]),
    /// It carries aliases, each a name others may know it by.
    Named(&'a [String]),
    /// No binding through the pulled source, this one, realizes it, so the
    /// source does not speak for it.
    Unbound(&'a str),
}
impl Reliance<'_> {
    /// Whether the reason names other parts of the document that use the
    /// operation, which the report names beside a proposal of any class
    /// (choice 59; J11). The other reasons are why --apply leaves a proposal
    /// ([Risk]), and are given for one it leaves.
    fn uses(&self) -> bool {
        matches!(self, Self::Realized(..) | Self::Consumed(_))
    }
    /// What the row says of the operations that share the reason, after
    /// naming them: the bindings that also realize one operation, and for
    /// several, whose bindings are each its own, the sources those name.
    /// Two operations share it when this is the same for both.
    fn predicate(&self, several: bool) -> String {
        let verb = |one: &'static str, many: &'static str| if several { many } else { one };
        match self {
            Self::Realized(_, through) if several => {
                format!("are also realized through {}", edit::series(through))
            }
            Self::Realized(keys, _) => format!("is also realized by {}", keys.join(", ")),
            Self::Consumed(keys) => {
                format!("{} consumed by {}", verb("is", "are"), keys.join(", "))
            }
            Self::Named(aliases) => format!(
                "{} the {} {}",
                verb("carries", "carry"),
                if aliases.len() == 1 {
                    "alias"
                } else {
                    "aliases"
                },
                aliases.join(", ")
            ),
            Self::Unbound(source) => {
                format!("{} no binding through {source}", verb("has", "have"))
            }
        }
    }
    /// Whether two operations share this reason: the same predicate.
    fn shared_with(&self, other: &Self) -> bool {
        self.predicate(true) == other.predicate(true)
    }
    /// The warning's words, after "which".
    fn clause(&self) -> String {
        let agree = |list: &[String], one: &str, many: &str| {
            format!(
                "{} {}",
                list.join(", "),
                if list.len() == 1 { one } else { many }
            )
        };
        match self {
            Self::Realized(keys, _) => agree(keys, "also realizes", "also realize"),
            Self::Consumed(keys) => agree(keys, "consumes", "consume"),
            Self::Named(aliases) => format!(
                "the {} {}",
                if aliases.len() == 1 {
                    "alias"
                } else {
                    "aliases"
                },
                agree(aliases, "names", "name")
            ),
            Self::Unbound(source) => format!("no binding through {source} realizes"),
        }
    }
    /// What an applied proposal's warning says of these reasons: what relies
    /// on the operation, then what to check, whether what uses it still does,
    /// and otherwise whether the change is right for an operation that is
    /// not the source's alone.
    pub fn warning(reasons: &[Self], operation: &str) -> String {
        let clauses: Vec<_> = reasons.iter().map(Self::clause).collect();
        let check = if reasons.iter().all(Self::uses) {
            "it still does".to_owned()
        } else {
            format!("the change is right for {operation}")
        };
        format!("which {}; check that {check}", edit::series(&clauses))
    }
}
/// Why a plain --apply leaves a proposal on an operation others rely on
/// (choice 59, revised in choices 74, 75 and 77).
pub(super) enum Risk {
    /// The kind judges it breaking, or dangerous, the Source Puller's class
    /// for a change a caller may fail on, and for one the kind cannot
    /// classify.
    Class(&'static str),
    /// The comparison profile finds the operation as proposed incompatible
    /// with the operation as it is, whatever the kind judges.
    Incompatible,
    /// It removes the operation's input or output, which the profile, with
    /// nothing to compare, gives no verdict on.
    Removes(Vec<String>),
    /// It replaces or removes a source's data, which every binding of the
    /// source is read against and the next pull reads, so it waits for its
    /// own --apply=sources/<key>, whatever its class (choice 79).
    Source { key: String, removes: bool },
}
impl Risk {
    /// What applying the proposal does, as a hint's command does it.
    pub fn does(&self, operations: &[String]) -> String {
        match self {
            Self::Source { key, removes } => format!(
                "{} the data of source {}",
                if *removes { "removes" } else { "replaces" },
                text::visible(key)
            ),
            _ => format!("applies {}", self.change(operations)),
        }
    }
    /// The change it makes to `operations`, as a hint's command applies it.
    pub fn change(&self, operations: &[String]) -> String {
        let operations = operations.join(", ");
        match self {
            Self::Class(class) => format!("this {class} change to {operations}"),
            Self::Incompatible => format!("this incompatible change to {operations}"),
            Self::Removes(slots) => {
                format!("this removal of {operations}'s {}", slots.join(" and "))
            }
            Self::Source { .. } => "this change to source data".into(),
        }
    }
}
/// An annotation or content declaration lost when applying a proposal.
pub(super) struct Dropped {
    pub entry: String,
    pub pointer: String,
    pub keyword: String,
}
impl ProposalEdit {
    pub fn new(entry: &ExistingEntry, doc: &Document) -> Option<Self> {
        let proposal = entry.proposal()?;
        let (map, key) = target(entry);
        let pointer = label(map, &key);
        let label = format!("{map}/{key}");
        let mut p = Self {
            label: label.clone(),
            retargeted: vec![],
            writes: vec![],
            uses: vec![],
            affected: vec![],
            change: entry.change(),
            contested: BTreeSet::new(),
            outside_conflict: false,
            carries: String::new(),
            compatibility: vec![],
        };
        match proposal {
            Proposal::Schema(s) => {
                let schema = s.schema();
                let changes = describe::schema(doc.value().at(&pointer), Some(schema.view()));
                p.carries = if changes.is_empty() {
                    "proposes a new schema".into()
                } else {
                    changes.join(", ")
                };
                p.writes.push((pointer, Some(schema)));
            }
            Proposal::Source(s) => {
                let data = s.data();
                p.carries = if data.is_some() {
                    "new source data"
                } else {
                    "removes the source data"
                }
                .into();
                p.writes.push((format!("{pointer}/data"), data));
            }
            Proposal::Binding(b) => {
                let operation = doc.value().at(&format!("{pointer}/operation"))?.as_str()?;
                let removes: Vec<_> = b.remove().into_iter().flatten().map(word).collect();
                let mut slots = Vec::new();
                let mut removed = Vec::new();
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
                        format!("{pointer}/data")
                    } else {
                        slots.push(field.to_string());
                        let path = format!("/operations/{}/{field}", segment(operation));
                        let old = doc.value().at(&path);
                        if value.is_none() && old.is_some() {
                            removed.push(field.to_string());
                        }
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
                        removed,
                        ..Affected::new(operation, slots)
                    });
                }
            }
        }
        Some(p)
    }
    /// Name what relies on each operation the proposal changes. A proposal
    /// changes every operation whose input or output reaches what it writes,
    /// through a reference to a schema or to another operation's input or
    /// output, besides a binding's own operation; for an operation it reaches,
    /// its own source's bindings are its view, so they are not named.
    pub fn find_affected(
        &mut self,
        doc: &Document,
        original: &Document,
        reach: &Reach,
        source: &str,
        remaining: &mut usize,
    ) -> Result<()> {
        fn merge(list: &mut Vec<String>, slots: Vec<String>) {
            for slot in slots {
                if !list.contains(&slot) {
                    list.push(slot);
                }
            }
            list.sort();
        }
        let written: Vec<&str> = self.writes.iter().map(|(path, _)| path.as_str()).collect();
        // Equivalent schemas can still have distinct public identities. Only
        // inspect references located by the SDK, never examples or map data.
        for (path, value) in &self.writes {
            let Some(sites) = reach.schema_sites.get(path) else {
                continue;
            };
            for site in sites {
                let held_name = |s: &&str| {
                    s.starts_with("#/schemas/") && original.value().at(&s[1..]).is_some()
                };
                if let Some(old) = doc
                    .value()
                    .at(site)
                    .and_then(JsonRef::as_str)
                    .filter(held_name)
                    && let Some(new) = value
                        .as_ref()
                        .and_then(|v| v.at(site.strip_prefix(path)?))
                        .and_then(JsonRef::as_str)
                        .filter(held_name)
                    && old != new
                {
                    let detail = format!(
                        "{} from {} to {}",
                        text::visible(site),
                        text::visible(old),
                        text::visible(new)
                    );
                    reserve(remaining, size_of::<String>() + detail.len())?;
                    self.retargeted.push(detail);
                }
            }
        }
        for (operation, slots) in reach.operations(&written) {
            match self.affected.iter_mut().find(|a| a.operation == operation) {
                Some(a) => merge(&mut a.slots, slots),
                None => self.affected.push(Affected::new(operation, slots)),
            }
        }
        // A slot that refers to what the proposal removes loses its schema.
        let removes: Vec<&str> = self
            .writes
            .iter()
            .filter(|(_, value)| value.is_none())
            .map(|(path, _)| path.as_str())
            .collect();
        for (operation, slots) in reach.operations(&removes) {
            if let Some(a) = self.affected.iter_mut().find(|a| a.operation == operation) {
                merge(&mut a.removed, slots);
            }
        }
        let own = self.label.strip_prefix("bindings/");
        let own_operation = own.and_then(|key| {
            let at = format!("{}/operation", label("bindings", key));
            doc.value().at(&at).and_then(JsonRef::as_str)
        });
        for a in &mut self.affected {
            let mut named = |list: &mut Vec<String>, name: &str| -> Result<()> {
                reserve(remaining, size_of::<String>() + name.len())?;
                list.push(name.to_owned());
                Ok(())
            };
            let reached = own_operation != Some(a.operation.as_str());
            let mut bound = false;
            for key in names(doc, "bindings", "operation", &a.operation) {
                let named_source = doc
                    .value()
                    .at(&format!("{}/source", label("bindings", key)))
                    .and_then(JsonRef::as_str);
                let through = named_source == Some(source);
                bound |= through;
                if Some(key) != own && !(reached && through) {
                    named(&mut a.bindings, key)?;
                    if let Some(other) = named_source.filter(|s| !a.through.iter().any(|t| t == s))
                    {
                        named(&mut a.through, other)?;
                    }
                }
            }
            for key in names(doc, "dependencies", "operation", &a.operation) {
                named(&mut a.dependencies, key)?;
            }
            let aliases = doc
                .value()
                .at(&format!("{}/aliases", label("operations", &a.operation)))
                .and_then(JsonRef::elements);
            // Count only additional identifiers, preserving first-seen order.
            let mut seen = HashSet::new();
            for alias in aliases.into_iter().flatten().filter_map(JsonRef::as_str) {
                if alias != a.operation && seen.insert(alias) {
                    named(&mut a.aliases, alias)?;
                }
            }
            if !bound {
                reserve(remaining, source.len())?;
                a.unbound = Some(source.to_owned());
            }
        }
        Ok(())
    }
    /// Why a plain --apply leaves the proposal if others rely on the
    /// operation, once the proposal is judged: the kind's class, then what
    /// ob's own comparison found, whatever the class.
    fn risk(&self, a: &Affected) -> Option<Risk> {
        match self.change {
            Some(class @ (Change::Breaking | Change::Dangerous)) => {
                Some(Risk::Class(class.as_str()))
            }
            _ if self.incompatible().contains(&a.operation.as_str()) => Some(Risk::Incompatible),
            _ if !a.removed.is_empty() => Some(Risk::Removes(a.removed.clone())),
            _ => None,
        }
    }
    /// Each operation the proposal changes that others rely on, with the
    /// reasons its row and its warning give.
    pub fn shared(&self) -> impl Iterator<Item = (&Affected, Vec<Reliance<'_>>)> {
        self.affected
            .iter()
            .map(|a| {
                let mut reasons = a.reliance();
                let risk = self.risk(a).is_some();
                reasons.retain(|r| risk || r.uses());
                (a, reasons)
            })
            .filter(|(_, reasons)| !reasons.is_empty())
    }
    /// What the proposal's row says of the operations others rely on, as
    /// clauses: operations that share a reason share one clause, naming the
    /// first three and how many more, and a clause names each reason its
    /// operations share, so a schema many operations reach is one clause and
    /// not one per operation (choice 79). JSON `affected` keeps each.
    pub fn notes(&self) -> Vec<String> {
        // Each reason, with the operations that share it, in first order.
        let mut reasons: Vec<(Reliance<'_>, Vec<String>)> = Vec::new();
        for (a, held) in self.shared() {
            for reason in held {
                match reasons.iter_mut().find(|(r, _)| r.shared_with(&reason)) {
                    Some((_, operations)) => operations.push(a.operation.clone()),
                    None => reasons.push((reason, vec![a.operation.clone()])),
                }
            }
        }
        // The reasons of one set of operations, said once of it.
        let mut clauses: Vec<(Vec<String>, Vec<String>)> = Vec::new();
        for (reason, operations) in reasons {
            let predicate = reason.predicate(operations.len() > 1);
            match clauses.iter_mut().find(|(ops, _)| *ops == operations) {
                Some((_, predicates)) => predicates.push(predicate),
                None => clauses.push((operations, vec![predicate])),
            }
        }
        clauses
            .into_iter()
            .map(|(operations, predicates)| {
                format!(
                    "{} {}",
                    super::report::few(&operations),
                    predicates.join(" and ")
                )
            })
            .collect()
    }
    /// Compare each operation the proposal changes, after it against
    /// before it, under the comparison profile, checked as the document
    /// uses the operation: realized when bindings name it, consumed when a
    /// dependency does. The kind's class is its own judgment; this is ob
    /// compat's, shown beside it so the two scales cannot be confused.
    /// `pulled` is `doc` with what the pull adds, as the document with the
    /// proposal applied holds what the proposal refers to.
    pub fn judge(&mut self, doc: &Document, pulled: &Document) {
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
        let Ok(after) = pulled.edit(&edits) else {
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
                    let v = profile::compare(direction, t, c, &crate::compare::limits())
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
    /// Why a plain --apply leaves the proposal, with the operations others
    /// rely on that it leaves it for. Only --apply=<entry> applies such a
    /// proposal.
    pub fn held(&self) -> Option<(Risk, Vec<String>)> {
        if let Some(key) = self.label.strip_prefix("sources/") {
            let removes = self.writes.iter().all(|(_, value)| value.is_none());
            let key = key.to_owned();
            return Some((Risk::Source { key, removes }, vec![]));
        }
        let mut held = self
            .shared()
            .filter_map(|(a, _)| Some((self.risk(a)?, a.operation.clone())));
        let (risk, first) = held.next()?;
        let mut operations = vec![first];
        operations.extend(held.map(|(_, operation)| operation));
        Some((risk, operations))
    }
    pub fn selected(&self, flags: &[&str], kept: &BTreeMap<String, Comparison>) -> bool {
        !self.outside_conflict
            && self.contested.is_empty()
            && (flags.contains(&self.label.as_str())
                || flags.contains(&"") && !kept.contains_key(&self.label) && self.held().is_none())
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
            let old_value = old.json();
            for (at, keyword, annotation, kind) in annotations(&old) {
                let place = value
                    .as_ref()
                    .and_then(|v| v.at(&at))
                    .filter(|_| kind == Place::Schema);
                // Content declarations participate in comparison. Report
                // losses, but never overwrite the proposal with the old value.
                if is_content(&keyword)
                    && place
                        .and_then(|v| v.get(&keyword))
                        .is_some_and(|v| v.to_owned().semantic_eq(&annotation) == Some(true))
                {
                    continue;
                }
                if let Some(place) = place.filter(|v| {
                    !is_content(&keyword)
                        && v.members().is_some()
                        && (keyword != "format" || format_fits(old_value.at(&at), *v))
                }) {
                    let keep = place.get(&keyword);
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
                    crate::document_limits::document(v.text())
                        .map_err(openbindings::EditError::from)
                        .and_then(|doc| doc.edit(&edits))
                        .map_err(|e| annotation_failure(path, &e))?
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

/// The proposals `report` gives of entries in `doc`, the document with the
/// pull's additions, in the report's order.
pub(super) fn offered(report: &PullReport, doc: &Document) -> Vec<ProposalEdit> {
    report
        .existing()
        .into_iter()
        .flatten()
        .filter_map(|entry| ProposalEdit::new(&entry, doc))
        .collect()
}

/// Preserve the puller's evidence, reconciling proposals with the author's
/// annotations before any consumer of the report sees their status.
pub(super) fn settle(
    result: PullResult,
    doc: &ConformantDocument,
) -> std::result::Result<PullResult, String> {
    let mut edits = Vec::new();
    let same = |writes: &[edit::Change]| {
        writes.iter().all(|(path, value)| {
            context::same(doc.value().at(path), value.as_ref().map(JsonValue::view))
        })
    };
    for (i, entry) in result.report().existing().into_iter().flatten().enumerate() {
        let Some(proposal) = ProposalEdit::new(&entry, doc.document()) else {
            continue;
        };
        if same(&proposal.writes) {
            return Err(format!(
                "proposes for {} what the document already holds (at /report/existing/{i})",
                text::visible(&proposal.label)
            ));
        }
        if proposal.carry(doc).is_ok_and(|(writes, _)| same(&writes)) {
            let path = format!("/report/existing/{i}");
            for name in ["proposal", "change", "message", "details", "reasonCode"] {
                if entry.value().value().get(name).is_some() {
                    edits.push(Edit::remove_at(&format!("{path}/{name}")));
                }
            }
            edits.push(Edit::set_at(
                &format!("{path}/status"),
                JsonValue::string("current").expect("literal status"),
            ));
        }
    }
    if edits.is_empty() {
        return Ok(result);
    }
    let document = crate::document_limits::document(result.value().value().text())
        .map_err(|e| e.to_string())?;
    let settled = document.edit(&edits).map_err(|e| e.to_string())?;
    PullResult::from_json(settled.value().clone()).map_err(|e| e.to_string())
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
fn annotation_failure(path: &str, error: &openbindings::EditError) -> Error {
    Error::refuse(format!(
        "cannot keep the annotations at {}: {error} ({})",
        text::visible(path),
        error.code()
    ))
    .hint("save the annotations in your editor before applying the proposal")
}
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
fn format_fits(old: Option<JsonRef<'_>>, new: JsonRef<'_>) -> bool {
    fn types(value: JsonRef<'_>) -> Option<std::collections::BTreeSet<&str>> {
        let ty = value.get("type")?;
        Some(
            ty.elements()
                .into_iter()
                .flatten()
                .chain([ty])
                .filter_map(JsonRef::as_str)
                .filter(|name| *name != "null")
                .map(|name| if name == "integer" { "number" } else { name })
                .collect(),
        )
    }
    old.and_then(types)
        .zip(types(new))
        .is_none_or(|(old, new)| !old.is_disjoint(&new))
}

pub(super) fn is_annotation(keyword: &str) -> bool {
    keyword.starts_with("x-")
        || matches!(
            keyword,
            "format"
                | "title"
                | "description"
                | "examples"
                | "default"
                | "deprecated"
                | "readOnly"
                | "writeOnly"
                | "$comment"
                | "$schema"
                | "discriminator"
        )
}
pub(super) fn is_content(keyword: &str) -> bool {
    matches!(
        keyword,
        "contentEncoding" | "contentMediaType" | "contentSchema"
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
            &crate::document_limits::preparation(),
            &AtomicBool::new(false),
        )
        .map(|environment| environment.root());
    let mut found = Vec::new();
    let mut pending = vec![(String::new(), value.view())];
    while let Some((at, node)) = pending.pop() {
        if let Some(members) = node.members() {
            let here: Vec<_> = members
                .filter_map(|m| Some((m.name.as_str()?, m.value)))
                .filter(|(k, _)| is_annotation(k) || is_content(k))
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

/// What reaches each part of the document through references: every
/// reference from a schema or from an operation's input or output, from the
/// SDK's resolved references, by the entry its target lies in.
#[derive(Default)]
pub(super) struct Reach {
    /// Resolved schema reference sites by operation slot or named schema.
    schema_sites: HashMap<String, Vec<String>>,
    /// By the entry the target lies in (`/schemas/<key>`, `/operations/<key>`):
    /// the target and what refers to it.
    within: HashMap<String, Vec<(String, Referrer)>>,
    /// Those whose target holds whole entries, such as `#/schemas` or `#`.
    wider: Vec<(String, Referrer)>,
}
/// What holds a reference: a schema, or an operation's input or output.
enum Referrer {
    Schema(String),
    Slot(String, String),
}
impl Referrer {
    fn pointer(&self) -> String {
        match self {
            Self::Schema(key) => label("schemas", key),
            Self::Slot(operation, slot) => format!("{}/{slot}", label("operations", operation)),
        }
    }
}
/// The entry a pointer lies in, `/<map>/<key>`, when it lies in one.
fn entry_of(pointer: &str) -> Option<&str> {
    let mut slashes = pointer.match_indices('/').map(|(i, _)| i);
    if slashes.next() != Some(0) {
        return None;
    }
    slashes.next()?;
    Some(slashes.next().map_or(pointer, |end| &pointer[..end]))
}
/// Whether one pointer lies within the other, or they are the same.
pub(super) fn overlaps(a: &str, b: &str) -> bool {
    let within = |a: &str, b: &str| {
        a.strip_prefix(b)
            .is_some_and(|r| r.is_empty() || r.starts_with('/'))
    };
    within(a, b) || within(b, a)
}
impl Reach {
    pub fn of(doc: &Document) -> Result<Self> {
        let mut reach = Self::default();
        for (site, target) in additions::references(doc)? {
            let mut from = site.split('/').skip(1).map(decode);
            let referrer = match (from.next().as_deref(), from.next(), from.next()) {
                (Some("schemas"), Some(key), _) => Referrer::Schema(key),
                (Some("operations"), Some(key), Some(slot))
                    if slot == "input" || slot == "output" =>
                {
                    Referrer::Slot(key, slot)
                }
                _ => continue,
            };
            if target.starts_with("/schemas/") && site.ends_with("/$ref") {
                reach
                    .schema_sites
                    .entry(referrer.pointer())
                    .or_default()
                    .push(site);
            }
            match entry_of(&target).map(str::to_owned) {
                Some(entry) => reach
                    .within
                    .entry(entry)
                    .or_default()
                    .push((target, referrer)),
                None => reach.wider.push((target, referrer)),
            }
        }
        Ok(reach)
    }
    /// Each operation whose input or output reaches one of `written` (JSON
    /// Pointers), directly or through schemas and other operations' input or
    /// output, at or within the written place, with those of its slots.
    pub fn operations(&self, written: &[&str]) -> Vec<(String, Vec<String>)> {
        let mut operations: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        self.walk(written, |referrer, _| {
            if let Referrer::Slot(operation, slot) = referrer {
                operations
                    .entry(operation.clone())
                    .or_default()
                    .insert(slot.clone());
            }
            false
        });
        operations
            .into_iter()
            .map(|(operation, slots)| (operation, slots.into_iter().collect()))
            .collect()
    }

    /// Does an existing binding reach this entry, through its operation or
    /// a reference the puller read from its binding data?
    pub fn bound(
        &self,
        at: &str,
        operations: &HashSet<&str>,
        references: &HashSet<String>,
    ) -> bool {
        references.contains(at)
            || self.walk(&[at], |referrer, pointer| {
                references.contains(pointer)
                    || matches!(referrer, Referrer::Slot(op, _) if operations.contains(op.as_str()))
            })
    }

    fn walk(&self, written: &[&str], mut visit: impl FnMut(&Referrer, &str) -> bool) -> bool {
        let mut seen: BTreeSet<String> = written.iter().map(|w| (*w).to_owned()).collect();
        let mut queue: Vec<String> = seen.iter().cloned().collect();
        while let Some(at) = queue.pop() {
            let near = entry_of(&at).and_then(|e| self.within.get(e));
            for (target, referrer) in near.into_iter().flatten().chain(&self.wider) {
                if !overlaps(target, &at) {
                    continue;
                }
                let next = referrer.pointer();
                if visit(referrer, &next) {
                    return true;
                }
                if seen.insert(next.clone()) {
                    queue.push(next);
                }
            }
        }
        false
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
/// The operations that the additions of the run bind through the source.
fn binds(pull: &Pulled) -> impl Iterator<Item = String> {
    pull.report
        .added()
        .filter(|a| {
            pull.additions
                .chosen
                .contains(&format!("bindings/{}", word(a.binding())))
        })
        .map(|a| word(a.operation()))
}
fn vouched(pull: &Pulled, doc: &Document, source: &str, check: Option<&Reach>) -> Vouched {
    let bindings = std::cell::LazyCell::new(|| {
        SourceBindings::new(
            &pull.report,
            binding_operations(doc, source).map(|(_, op)| op),
        )
    });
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
                if check.is_none_or(|reach| bindings.reaches(&format!("schemas/{key}"), reach)) {
                    v.schemas.insert(key);
                }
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
    if check.is_some() {
        return v;
    }
    v.operations.extend(binds(pull));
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
pub(super) fn contests(
    rows: &mut [Row],
    doc: &Document,
    check: Option<&Reach>,
    remaining: &mut usize,
) -> Result<()> {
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
    let mut outside = Vec::new();
    for (path, at) in owners {
        if at.len() < 2 {
            continue;
        }
        let mut writes: Vec<_> = at
            .into_iter()
            .filter_map(|(i, j)| {
                let p = rows[i].pulled.as_ref()?;
                let value = &p.proposals[j]
                    .writes
                    .iter()
                    .find(|(key, _)| key == &path)?
                    .1;
                Some((i, j, value.as_ref().map(JsonValue::view)))
            })
            .collect();
        let differ = |writes: &[(usize, usize, Option<JsonRef<'_>>)]| {
            writes.split_first().is_some_and(|(first, rest)| {
                rest.iter().any(|(_, _, v)| !context::same(first.2, *v))
            })
        };
        if !differ(&writes) {
            continue;
        }
        writes.retain(|&(i, j, _)| {
            let p = rows[i].pulled.as_ref().unwrap();
            if p.outside(&p.proposals[j].label) {
                outside.push((i, j));
                return false;
            }
            true
        });
        if differ(&writes) {
            let sources: BTreeSet<_> = writes
                .iter()
                .map(|(i, _, _)| rows[*i].key.clone())
                .collect();
            contests.extend(
                writes
                    .into_iter()
                    .map(|(i, j, _)| ((i, j), sources.clone())),
            );
        }
    }
    let stands: Vec<_> = rows
        .iter()
        .map(|row| {
            row.pulled
                .as_ref()
                .map(|p| vouched(p, doc, &row.key, check))
        })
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
                if p.outside(&proposal.label) {
                    outside.push((i, j));
                    continue;
                }
                let mut sources = others;
                sources.insert(row.key.clone());
                contests.push(((i, j), sources));
            }
        }
    }
    for (i, j) in outside {
        rows[i].pulled.as_mut().unwrap().proposals[j].outside_conflict = true;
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
            retargeted: vec![],
            writes: vec![],
            uses: vec![],
            affected: vec![Affected::new("op", vec!["input".into()])],
            change: Some(Change::Breaking),
            contested: BTreeSet::new(),
            outside_conflict: false,
            carries: String::new(),
            compatibility: vec![],
        };
        let mut budget = size_of::<String>() + 1;
        let reach = Reach::default();
        let error = proposal
            .find_affected(&doc, &doc, &reach, "s", &mut budget)
            .unwrap_err();
        assert_eq!(budget, 0);
        assert!(error.message.contains("combined pull report"));
        assert_eq!(error.status, Status::Refused);
    }
}

#[cfg(test)]
#[test]
fn failed_annotation_edits_name_the_entry_and_how_to_preserve_it() {
    let error = Document::new()
        .set("/absent/title", &JsonValue::null())
        .err()
        .unwrap();
    let refusal = annotation_failure("/schemas/Task", &error);
    assert!(
        refusal.message.contains("annotations at /schemas/Task")
            && refusal.message.contains(error.code())
    );
    assert!(refusal.hints.iter().any(|hint| {
        hint.contains("save the annotations in your editor before applying the proposal")
    }));
}
