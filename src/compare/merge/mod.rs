//! Plan against immutable snapshots, then verify references and conformance
//! on the exact candidate bytes before a single atomic replacement.
mod edit;
mod references;

use super::{
    profile::{self, NotCompared, Role, Roles, Row, Side, Verdict},
    *,
};
use crate::{
    json::{Json, Members},
    output::{self, Tense},
};
use openbindings::{Binding, JsonRef, JsonValue};
use std::collections::{BTreeMap, HashSet};

/// Why a kept operation brings no binding: a slot only <obi> states, so the
/// comparison established nothing for it (choice 76).
const NOT_COMPARED: &str = "a slot not compared";

/// Why an operation --ours kept in a conflict brings no binding.
const KEPT: &str = "kept in a conflict";

#[derive(Default)]
struct Edits {
    maps: BTreeMap<&'static str, BTreeMap<String, JsonValue>>,
    added: Vec<String>,
    replaced: Vec<String>,
    aliases: Vec<String>,
    skipped: Vec<String>,
    /// The bindings of <from> not brought, each by its path, and why.
    bindings_skipped: Vec<(String, &'static str)>,
    /// Each replaced operation's sentence, by the operation's entry path.
    messages: Vec<(String, Replaced)>,
    /// The guard's, for the examples the merge makes fail, then the others.
    warnings: Vec<Warning>,
    hints: BTreeSet<String>,
    conflicts: Vec<Conflict>,
    /// The fields of a replaced entry that its replacement does not have,
    /// by entry path, for the summary (the newcomer user test).
    dropped: BTreeMap<String, Vec<String>>,
    // Incoming operation key to its installed key, only where its schemas
    // were taken. Kept/skipped operations do not introduce references.
    copied: BTreeMap<String, String>,
    retained_with_bindings: Vec<(Operation, String)>,
    selected: BTreeSet<String>,
    /// The operations of <obi> that reach each schema or operation the merge
    /// replaces, by the replaced entry's path.
    reach: BTreeMap<String, Vec<String>>,
    /// The bindings the result holds as <from> has them for an incoming
    /// operation, brought in or already identical: <from> vouches for them.
    from_bindings: BTreeSet<String>,
}
impl Edits {
    /// Record an entry's new value; whether that changes the entry.
    fn set(
        &mut self,
        map: &'static str,
        key: &str,
        v: JsonValue,
        previous: Option<JsonRef<'_>>,
    ) -> bool {
        if previous.is_some_and(|p| p.to_owned().semantic_eq(&v) == Some(true)) {
            return false;
        }
        let dropped: Vec<String> = match (previous.and_then(|p| p.members()), map) {
            (Some(members), "operations" | "sources" | "bindings") => members
                .filter_map(|m| m.name.as_str())
                .filter(|name| v.view().get(name).is_none())
                .map(str::to_owned)
                .collect(),
            _ => Vec::new(),
        };
        if self
            .maps
            .entry(map)
            .or_default()
            .insert(key.into(), v)
            .is_none()
        {
            if previous.is_some() {
                self.replaced.push(entry(map, key));
                if !dropped.is_empty() {
                    self.dropped.insert(entry(map, key), dropped);
                }
            } else {
                self.added.push(entry(map, key));
            }
        }
        true
    }
    /// Puts each list in the order of the document it locates (STYLE S12),
    /// for the summary and the report: the entries the merge added,
    /// replaced, gave aliases or skipped, as the result holds them (the
    /// entries it adds in <from>'s order), and the bindings it did not
    /// bring, as <from> holds them.
    fn in_document_order(&mut self, result: &Document, from: &Document) {
        let place = |doc: &Document, pointer: &str| {
            let pointer = pointer.parse::<openbindings::Pointer>().ok()?;
            doc.value().locate(&pointer).map(|at| at.byte_offset)
        };
        for list in [&mut self.added, &mut self.replaced, &mut self.aliases] {
            list.sort_by_cached_key(|pointer| place(result, pointer));
        }
        self.skipped
            .sort_by_cached_key(|key| place(result, &entry("operations", key)));
        self.messages
            .sort_by_cached_key(|(pointer, _)| place(result, pointer));
        self.bindings_skipped
            .sort_by_cached_key(|(pointer, _)| place(from, pointer));
    }
    fn conflict(&mut self, conflict: Conflict) {
        if !self.conflicts.iter().any(|c| c.message == conflict.message) {
            self.conflicts.push(conflict);
        }
    }
    /// Every conflict, reported once (STYLE S2: one error line per run): one
    /// conflict as its own error, several under one summary line, each with
    /// its detail lines, then each distinct hint once.
    fn finish_conflicts(&self, ours: &Side, from: &Side) -> Result<()> {
        let mut message = match self.conflicts.as_slice() {
            [] => return Ok(()),
            [one] => format!("{}; nothing was written", one.message),
            many => format!(
                "{} conflicts between {} and {}, so nothing was written",
                many.len(),
                text::visible(&ours.name),
                text::visible(&from.name)
            ),
        };
        let indent = if self.conflicts.len() == 1 { "" } else { "  " };
        let mut hints: Vec<&String> = Vec::new();
        for conflict in &self.conflicts {
            if self.conflicts.len() > 1 {
                message.push_str(&format!("\n  {}", conflict.message));
            }
            for detail in &conflict.details {
                message.push_str(&format!("\n{indent}  {detail}"));
            }
            for hint in &conflict.hints {
                if !hints.contains(&hint) {
                    hints.push(hint);
                }
            }
        }
        for hint in hints {
            message.push_str(&format!("\nhint: {hint}"));
        }
        Err(refused(message))
    }
}
/// One reason a merge cannot be written: what conflicts, the lines that
/// explain it, and the hints that resolve it.
struct Conflict {
    message: String,
    details: Vec<String>,
    hints: Vec<String>,
}
impl Conflict {
    fn new(message: String) -> Self {
        Self {
            message,
            details: Vec::new(),
            hints: Vec::new(),
        }
    }
    fn hint(mut self, hint: String) -> Self {
        self.hints.push(hint);
        self
    }
}
#[derive(Clone, Copy, PartialEq)]
enum Choice {
    Ours,
    Theirs,
    Neither,
}
struct Merge<'a> {
    from: &'a Side,
    ours: &'a Side,
    roles: Roles,
    choice: Choice,
    bindings: bool,
}
pub(super) fn run(args: &ArgMatches, warnings: &Warnings) -> Result<Status> {
    let path = arg(args, "obi");
    if obi::is_url(path) {
        // A usage error ends with the syntax hint (STYLE S4).
        return Err(trouble(
            "the document to change must be a path or -\nhint: ob merge --help shows the syntax",
        ));
    }
    let mut reader = obi::Reader::new(warnings);
    let ours = Side::load(
        &mut reader,
        path,
        true,
        Operand {
            placeholder: "<obi>",
            consequence: "nothing can be merged into it",
        },
    )?;
    let from = Side::load(
        &mut reader,
        arg(args, "from"),
        true,
        Operand {
            placeholder: "<from>",
            consequence: "its operations cannot be merged",
        },
    )?;
    let merge = Merge {
        from: &from,
        ours: &ours,
        // An operation <obi> neither realizes nor consumes is checked both
        // ways, compat's default (choice 5).
        roles: Roles::new(&ours.doc, "both"),
        choice: if args.get_flag("ours") {
            Choice::Ours
        } else if args.get_flag("theirs") {
            Choice::Theirs
        } else {
            Choice::Neither
        },
        bindings: !args.get_flag("no-bindings"),
    };
    let (mut edits, result, checked) = merge.candidate(args)?;
    merge.unskip_changed(&mut edits, &checked);
    edits.in_document_order(&result, from.doc.document());
    if !edits.maps.is_empty() {
        // Every edit warns about an example it makes fail in one form.
        edits.warnings =
            crate::documents::Guard::merge().example_warnings(&ours.doc, &checked, &ours.name);
    }
    if !edits.replaced.is_empty() {
        merge.drift_warnings(&mut edits, &checked);
    }
    finish(args, &merge, &edits, &result, warnings)
}

impl Merge<'_> {
    fn candidate(&self, args: &ArgMatches) -> Result<(Edits, Document, ConformantDocument)> {
        let keys = selected(args, self.from)?;
        let original = self.ours.doc.document();
        let same = original
            .value()
            .semantic_eq(self.from.doc.document().value())
            == Some(true);
        let mut affected = BTreeSet::new();
        loop {
            let mut edits = Edits::default();
            if !same {
                self.plan(&mut edits, &keys, &affected)?;
            }
            edits.finish_conflicts(self.ours, self.from)?;
            let result = edit::document(original, self.from.doc.document(), &edits)?;
            if !edits.copied.is_empty() {
                references::verify(self, &edits, &result)?;
            }
            let checked = guard(&self.ours.argument, &result)?;
            // An edit to another operation or named schema can change a
            // kept operation's effective input or output through a reference.
            // Replan each affected binding group at most once.
            let previous = affected.len();
            affected.extend(self.changed_contracts(&edits, &checked));
            if affected.len() == previous {
                return Ok((edits, result, checked));
            }
        }
    }
    /// The merge's result as a comparison side, named as <obi> is.
    fn result_side(&self, checked: &ConformantDocument) -> Side {
        Side::new(
            checked.clone(),
            self.ours.name.clone(),
            self.ours.argument.clone(),
            self.ours.placeholder,
        )
    }
    /// The slots of <obi>'s operation `key` whose schemas the merge changes,
    /// or that a comparison cannot say it leaves as they are.
    fn changed_slots(
        &self,
        after: &Side,
        checked: &ConformantDocument,
        key: &str,
    ) -> Vec<&'static str> {
        let (Some(old), Some(new)) = (self.ours.doc.operation(key), checked.operation(key)) else {
            return Vec::new();
        };
        ["input", "output"]
            .into_iter()
            .filter(
                |slot| match (old.value().get(slot), new.value().get(slot)) {
                    (None, None) => false,
                    (Some(o), Some(n)) => {
                        !matches!(profile::identity(self.ours, o, after, n), Ok(true))
                    }
                    _ => true,
                },
            )
            .collect()
    }
    /// An operation is skipped as already compatible only where the merge
    /// leaves its schemas as they are: one that reaches what --theirs
    /// replaces takes part of what <from> has (e2e9-steward 1).
    fn unskip_changed(&self, e: &mut Edits, checked: &ConformantDocument) {
        let reach: BTreeSet<&String> = e.reach.values().flatten().collect();
        if reach.is_empty() {
            return;
        }
        let after = self.result_side(checked);
        e.skipped.retain(|key| {
            !reach.contains(key) || self.changed_slots(&after, checked, key).is_empty()
        });
    }
    /// A binding <obi> keeps declares a realization of its operation as
    /// that operation was (spec §5.3). Where --theirs changed what the
    /// operation takes or returns, by replacing it or a schema it reaches,
    /// the binding's data may no longer carry it out: warn once per source,
    /// with the pull check that compares them (e2e4-contracts F4).
    fn drift_warnings(&self, e: &mut Edits, checked: &ConformantDocument) {
        let after = self.result_side(checked);
        let mut by_source = BTreeMap::<String, (Vec<String>, Vec<String>)>::new();
        for binding in self.ours.doc.bindings().into_iter().flatten() {
            if e.from_bindings.contains(binding.key()) {
                continue;
            }
            let key = binding.operation_key();
            let slots = self.changed_slots(&after, checked, key);
            if slots.is_empty() {
                continue;
            }
            let (bindings, changes) = by_source
                .entry(binding.source().key().to_owned())
                .or_default();
            bindings.push(binding.key().to_owned());
            let change = format!("{}'s {}", key, slots.join(" and "));
            if !changes.contains(&change) {
                changes.push(change);
            }
        }
        let document = validate::operand(&self.ours.argument, "<obi>");
        for (source, (bindings, changes)) in by_source {
            let (noun, pronoun, verb) = if bindings.len() == 1 {
                ("binding", "it", "does")
            } else {
                ("bindings", "they", "do")
            };
            e.warnings.push(Warning::new(format!(
                "{noun} {} may no longer match source {}, because --theirs changed {}; ob source pull {document} {} --check shows whether {pronoun} {verb}",
                text::visible(&bindings.join(", ")),
                text::visible(&source),
                text::visible(&changes.join(", ")),
                text::visible(&text::shell(&source))
            )));
        }
    }
    fn changed_contracts(&self, edits: &Edits, checked: &ConformantDocument) -> Vec<String> {
        if edits.copied.is_empty() || edits.retained_with_bindings.is_empty() {
            return Vec::new();
        }
        let final_side = self.result_side(checked);
        edits
            .retained_with_bindings
            .iter()
            .filter_map(|(incoming, key)| {
                let kept = checked
                    .operation(key)
                    .expect("kept operation in validated result");
                let check =
                    profile::explicit(self.from, incoming.clone(), &final_side, kept, Role::Both);
                (check.verdict != Verdict::Compatible).then(|| incoming.key().to_owned())
            })
            .collect()
    }
    fn plan(
        &self,
        e: &mut Edits,
        keys: &BTreeSet<String>,
        affected: &BTreeSet<String>,
    ) -> Result<()> {
        let rows =
            profile::interface(self.from, self.ours, keys, &self.roles, false).map_err(|err| {
                match err {
                    Error::Diagnostic(_, message) => Error::Diagnostic(Status::Refused, message),
                    other => other,
                }
            })?;
        for group in rows.chunk_by(|a, b| a.required == b.required) {
            let row = &group[0];
            if group.len() > 1 {
                let keys: Vec<_> = group.iter().filter_map(|r| r.provided.clone()).collect();
                // Each is in the merge, which the conflict stops.
                e.selected.extend(keys.iter().cloned());
                let keys = keys
                    .iter()
                    .map(|key| text::visible(key))
                    .collect::<Vec<_>>()
                    .join(", ");
                e.conflict(Conflict::new(format!(
                    "{} in {} identifies more than one operation of {}: {keys}",
                    text::visible(&row.required),
                    text::visible(&self.from.name),
                    text::visible(&self.ours.name)
                )));
                continue;
            }
            self.plan_op(e, row, affected.contains(&row.required))?;
        }
        // Two incoming operations may each match the same local operation.
        // A replacement must not silently replace the contract just used
        // to attach the other one's bindings.
        let destinations: BTreeSet<_> = e.copied.values().collect();
        let mut matches = BTreeMap::<&str, Vec<&str>>::new();
        for row in &rows {
            if let Some(key) = &row.provided
                && destinations.contains(key)
            {
                matches.entry(key).or_default().push(&row.required);
            }
        }
        for (key, sources) in matches {
            if sources.len() > 1 {
                e.conflict(
                    Conflict::new(format!(
                        "{} in {} would receive competing operations of {}: {}",
                        text::visible(key),
                        text::visible(&self.ours.name),
                        text::visible(&self.from.name),
                        text::visible(&sources.join(", "))
                    ))
                    .hint("select one with --operation".into()),
                );
            }
        }
        if !e.copied.is_empty() {
            references::plan(self, e)?;
        }
        Ok(())
    }
    fn plan_op(&self, e: &mut Edits, row: &Row, affected: bool) -> Result<()> {
        let incoming = self
            .from
            .doc
            .operation(&row.required)
            .expect("SDK required operation");
        let Some(key) = row.provided.as_deref() else {
            e.copied.insert(row.required.clone(), row.required.clone());
            e.set(
                "operations",
                incoming.key(),
                incoming.value().to_owned(),
                None,
            );
            return self.bind(e, &incoming, incoming.key());
        };
        e.selected.insert(key.into());
        let local = self.ours.doc.operation(key).expect("SDK matched operation");
        if self.keep_compatible(e, &incoming, &local, row, affected)? {
            return Ok(());
        }
        self.resolve_conflict(e, &incoming, &local, row)
    }
    fn keep_compatible(
        &self,
        e: &mut Edits,
        incoming: &Operation,
        local: &Operation,
        row: &Row,
        affected: bool,
    ) -> Result<bool> {
        let key = local.key();
        let same = local
            .value()
            .to_owned()
            .semantic_eq(&incoming.value().to_owned())
            == Some(true);
        // Skipped only where it states each schema the incoming one states:
        // a schema only <from> states was compared with nothing, and skipping
        // it would lose it (choice 76).
        if row.verdict != Verdict::Compatible || row.not_compared.iter().any(|n| n.by_provided) {
            return Ok(false);
        }
        let has_bindings = self.bindings && !incoming.bindings().is_empty();
        let kept_out = if has_bindings {
            self.unbindable(incoming, local, row, affected)
        } else {
            None
        };
        if kept_out.is_some() && self.choice == Choice::Theirs {
            return Ok(false);
        }
        if !same {
            e.skipped.push(key.into());
        }
        if let Some(why) = kept_out {
            self.leave_bindings(e, incoming, local, why)?;
            return Ok(true);
        }
        if has_bindings {
            e.retained_with_bindings
                .push((incoming.clone(), key.into()));
        }
        self.bind(e, incoming, key)?;
        Ok(true)
    }
    /// List the bindings of `incoming` as not brought to `local`, the operation
    /// the merge keeps, for `why`, with the way on. A binding <obi> already
    /// has is not one left out.
    fn leave_bindings(
        &self,
        e: &mut Edits,
        incoming: &Operation,
        local: &Operation,
        why: &'static str,
    ) -> Result<()> {
        if !self.bindings {
            return Ok(());
        }
        let before = e.bindings_skipped.len();
        for binding in incoming.bindings() {
            let new = attached(&binding, local.key())?;
            let old = self.ours.doc.binding(binding.key());
            if old.is_some_and(|old| old.value().to_owned().semantic_eq(&new) == Some(true)) {
                continue;
            }
            e.bindings_skipped
                .push((entry("bindings", binding.key()), why));
        }
        if e.bindings_skipped.len() == before {
            return Ok(());
        }
        // --theirs takes what <from> states, so it is a way on only where
        // the two state a slot differently: where <obi> alone states it,
        // --theirs would drop the schema (choice 76).
        e.hints.insert(
            if why == NOT_COMPARED {
                "write the binding in your editor"
            } else {
                "take the incoming schemas with --theirs, or write the binding in your editor"
            }
            .into(),
        );
        Ok(())
    }
    /// Why `incoming`'s bindings cannot come with `local`, an operation the
    /// merge keeps: a binding of <from>'s operation must take <obi>'s inputs
    /// and stay inside <obi>'s outputs, which only a comparison both ways
    /// establishes, and only for a slot both state or neither does (choices
    /// 40, 76). `None` when they can.
    fn unbindable(
        &self,
        incoming: &Operation,
        local: &Operation,
        row: &Row,
        affected: bool,
    ) -> Option<&'static str> {
        let both = !affected
            && (row.roles.len() == 2
                || profile::explicit(
                    self.from,
                    incoming.clone(),
                    self.ours,
                    local.clone(),
                    Role::Both,
                )
                .verdict
                    == Verdict::Compatible);
        if !both {
            Some("compatible one way only")
        } else if !row.not_compared.is_empty() {
            Some(NOT_COMPARED)
        } else {
            None
        }
    }
    fn resolve_conflict(
        &self,
        e: &mut Edits,
        incoming: &Operation,
        local: &Operation,
        row: &Row,
    ) -> Result<()> {
        let key = local.key();
        match self.choice {
            Choice::Ours => self.leave_bindings(e, incoming, local, KEPT)?,
            Choice::Theirs => {
                if e.copied.values().any(|kept| kept == key) {
                    e.conflict(Conflict::new(format!(
                        "more than one operation of {} would replace {} in {}",
                        text::visible(&self.from.name),
                        text::visible(key),
                        text::visible(&self.ours.name)
                    )));
                    return Ok(());
                }
                e.copied.insert(row.required.clone(), key.into());
                self.replace_op(e, incoming, local)?;
                self.bind(e, incoming, key)?;
            }
            Choice::Neither => {
                let key = text::visible(key);
                let published = text::visible(&row.required);
                let matched = if local.key() == incoming.key() {
                    String::new()
                } else if local
                    .aliases()
                    .into_iter()
                    .flatten()
                    .any(|a| a == incoming.key())
                {
                    ", which carries it as an alias".into()
                } else {
                    ", identified by a published name".into()
                };
                // Name both documents: the two operations often share a key
                // (the newcomer user test read "createTask conflicts with
                // createTask").
                let mut conflict = Conflict::new(format!(
                    "{published} in {} conflicts with {key} in {}{matched}",
                    text::visible(&self.from.name),
                    text::visible(&self.ours.name)
                ));
                // The lines compat prints for the pair, where they are why it
                // conflicts: each schema only <from> states, then whose
                // callers each side breaks, with that side's issues.
                conflict.details = row
                    .not_compared
                    .iter()
                    .filter(|n| n.by_provided)
                    .map(NotCompared::line)
                    .chain(row.lines(self.from, self.ours))
                    .collect();
                conflict.hints = row
                    .hints
                    .iter()
                    .collect::<BTreeSet<_>>()
                    .into_iter()
                    .cloned()
                    .collect();
                conflict.hints.push(self.sides_hint());
                e.conflict(conflict);
            }
        }
        Ok(())
    }
    fn replace_op(&self, e: &mut Edits, incoming: &Operation, local: &Operation) -> Result<()> {
        let key = local.key();
        let mut aliases: Vec<_> = local
            .aliases()
            .into_iter()
            .flatten()
            .map(str::to_owned)
            .collect();
        let mut known: HashSet<String> = aliases.iter().cloned().collect();
        known.insert(key.into());
        let initial = aliases.len();
        for name in std::iter::once(incoming.key()).chain(incoming.aliases().into_iter().flatten())
        {
            if known.insert(name.into()) {
                e.aliases.push(format!(
                    "{}/aliases/{}",
                    entry("operations", key),
                    aliases.len()
                ));
                aliases.push(name.into());
            }
        }
        let replacement =
            if aliases.is_empty() && incoming.aliases().is_none() && local.aliases().is_none() {
                incoming.value().to_owned()
            } else {
                edit::with_field(
                    incoming.value(),
                    "aliases",
                    format!(
                        "[{}]",
                        aliases
                            .iter()
                            .map(|s| crate::json::quoted(s))
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                )?
            };
        if !e.set("operations", key, replacement, Some(local.value())) {
            // The operation is already what <from> has: what conflicted was
            // a schema it reaches, which the summary names as replaced.
            return Ok(());
        }
        // Only what happened (STYLE S7): the key kept where <from>'s
        // differs, the aliases kept where there were some, and the aliases
        // added where any were (e2e4-contracts C6).
        let kept = match (key != incoming.key(), initial > 0) {
            (true, true) => ", keeping its key and its aliases",
            (true, false) => ", keeping its key",
            (false, true) => ", keeping its aliases",
            (false, false) => "",
        };
        e.messages.push((
            entry("operations", key),
            Replaced {
                key: key.to_owned(),
                with: incoming.key().to_owned(),
                from: self.from.name.clone(),
                kept,
                aliases: aliases[initial..].to_vec(),
            },
        ));
        Ok(())
    }
    /// The two ways through a conflict, in the help's words for the options.
    fn sides_hint(&self) -> String {
        format!(
            "keep what {} has with --ours, or take what {} has with --theirs",
            text::visible(&self.ours.name),
            text::visible(&self.from.name)
        )
    }
    fn bind(&self, e: &mut Edits, incoming: &Operation, key: &str) -> Result<()> {
        if !self.bindings {
            return Ok(());
        }
        for binding in incoming.bindings() {
            let new = attached(&binding, key)?;
            let existing = self.ours.doc.binding(binding.key());
            if let Some(old) = &existing
                && old.value().to_owned().semantic_eq(&new) != Some(true)
            {
                match self.choice {
                    Choice::Ours => continue,
                    Choice::Neither => {
                        e.conflict(
                            Conflict::new(format!(
                                "binding {} differs between {} and {}",
                                text::visible(binding.key()),
                                text::visible(&self.ours.name),
                                text::visible(&self.from.name)
                            ))
                            .hint(self.sides_hint()),
                        );
                    }
                    Choice::Theirs => {}
                }
            }
            e.from_bindings.insert(binding.key().to_owned());
            e.set(
                "bindings",
                binding.key(),
                new,
                existing.as_ref().map(Binding::value),
            );
            self.source(e, &binding);
        }
        Ok(())
    }
    fn source(&self, e: &mut Edits, b: &Binding) {
        let source = b.source();
        let key = source.key();
        let existing = self.ours.doc.source(key);
        if let Some(old) = &existing {
            if old
                .value()
                .to_owned()
                .semantic_eq(&source.value().to_owned())
                == Some(true)
            {
                return;
            }
            let same_data = match (old.data(), source.data()) {
                (None, None) => true,
                (Some(a), Some(b)) => a.semantic_eq(&b) == Some(true),
                _ => false,
            };
            if !same_data || old.kind() != source.kind() {
                e.conflict(
                    Conflict::new(format!(
                        "source {} has a different kind or data in {} than in {}",
                        text::visible(key),
                        text::visible(&self.from.name),
                        text::visible(&self.ours.name)
                    ))
                    .hint(
                        "rename one of the two sources in your editor, with the bindings that name it, to make room"
                            .into(),
                    ),
                );
                return;
            }
            match self.choice {
                Choice::Ours => return,
                Choice::Neither => {
                    e.conflict(
                        Conflict::new(format!(
                            "source {} differs between {} and {}",
                            text::visible(key),
                            text::visible(&self.ours.name),
                            text::visible(&self.from.name)
                        ))
                        .hint(self.sides_hint()),
                    );
                    return;
                }
                Choice::Theirs => {}
            }
        }
        e.set(
            "sources",
            key,
            source.value().to_owned(),
            existing.as_ref().map(|s| s.value()),
        );
    }
}
/// A binding of <from>, written to name <obi>'s operation `key`.
fn attached(binding: &Binding, key: &str) -> Result<JsonValue> {
    if binding.operation_key() == key {
        return Ok(binding.value().to_owned());
    }
    edit::with_field(binding.value(), "operation", crate::json::quoted(key))
}
fn guard(path: &str, doc: &Document) -> Result<ConformantDocument> {
    let validation = doc
        .validate()
        .map_err(|_| refused("the result declares an unsupported version"))?;
    if let Some(proof) = validation.conformant() {
        return Ok(proof);
    }
    let loaded = obi::Loaded {
        name: obi::name(path).into(),
        text: doc.as_bytes().into(),
        validation,
        within: None,
    };
    // Both documents conform, so any rule the result does not meet is one
    // the merge broke: the guard's sentence (STYLE S4), without a code.
    let report = loaded.validation.report();
    let rules = |evidence: Evidence| {
        report
            .evidence
            .iter()
            .filter(move |(_, e)| **e == evidence)
            .map(|(rule, _)| *rule)
            .collect::<Vec<_>>()
    };
    let mut effects = Vec::new();
    match rules(Evidence::Violated).as_slice() {
        [] => {}
        [rule] => effects.push(format!("introduces a violation of {rule}")),
        many => effects.push(format!("introduces violations of {}", many.join(", "))),
    }
    let undecided = rules(Evidence::Inconclusive);
    if !undecided.is_empty() {
        effects.push(format!("leaves {} undecided", undecided.join(", ")));
    }
    let mut error = format!(
        "the merge {}, so nothing was written",
        effects.join(" and ")
    );
    let shown = findings::shown(&loaded);
    for (line, hint) in findings::lines(&shown, &loaded.name) {
        error.push_str(&format!("\n  {line}"));
        if let Some(hint) = hint {
            error.push_str(&format!("\nhint: {hint}"));
        }
    }
    Err(refused(error))
}
fn finish(
    args: &ArgMatches,
    merge: &Merge<'_>,
    e: &Edits,
    result: &Document,
    warnings: &Warnings,
) -> Result<Status> {
    let path = arg(args, "obi");
    let dry = args.get_flag("dry-run");
    let json = arg(args, "format") == "json";
    let original = merge.ours.doc.document();
    let changed = original.as_bytes() != result.as_bytes();
    // Finish building the report before touching the file.
    let report = if json {
        Some(edit_report(e, merge, result, changed, !dry && changed)?)
    } else {
        None
    };
    let mut err = io::stderr().lock();
    if !dry {
        if path == "-" {
            output::display(&mut io::stdout().lock(), result.as_bytes(), warnings)?;
        } else if changed {
            crate::storage::replace(path, original.as_bytes(), result.as_bytes())?;
        }
    }
    for warning in &e.warnings {
        warnings.add(warning.clone());
    }
    if let Some(report) = report {
        report::write(report, warnings)?;
    } else if dry && changed {
        let before = std::str::from_utf8(original.as_bytes())
            .map_err(|_| trouble("document is not UTF-8"))?;
        let after =
            std::str::from_utf8(result.as_bytes()).map_err(|_| trouble("document is not UTF-8"))?;
        crate::storage::diff(&text::visible(&merge.ours.name), before, after, warnings)?;
    }
    // A dry run says what the merge would do, as the merge says what it did.
    crate::output::summary(&mut err, summary(e, changed, Tense::of(dry)))?;
    // Summary lines, then warnings, then hints (STYLE S2).
    warnings.print(&mut err)?;
    for hint in &e.hints {
        crate::output::diagnostic(&mut err, "hint", hint)?;
    }
    Ok(Status::Done)
}
/// A replaced operation, for its sentence in the summary: what replaced
/// it, from which document, what it kept and the aliases it gained.
struct Replaced {
    key: String,
    with: String,
    from: String,
    kept: &'static str,
    aliases: Vec<String>,
}
impl Replaced {
    fn sentence(&self, e: &Edits, tense: Tense) -> String {
        let added = match self.aliases.len() {
            0 => String::new(),
            n => format!(
                "; {} {} {}",
                tense.verb(output::ADD),
                if n == 1 { "alias" } else { "aliases" },
                text::visible(&self.aliases.join(", "))
            ),
        };
        let dropped = dropped(e, "operations", &self.key, tense);
        format!(
            "{} {} with {} from {}{}{added}{dropped}",
            tense.verb(output::REPLACE),
            text::visible(&self.key),
            text::visible(&self.with),
            text::visible(&self.from),
            self.kept
        )
    }
}
/// The summary clause for the fields --theirs dropped from an entry it
/// replaced, which its replacement does not have; empty when none.
fn dropped(e: &Edits, map: &str, key: &str, tense: Tense) -> String {
    let Some(fields) = e.dropped.get(&entry(map, key)) else {
        return String::new();
    };
    format!(
        "; {} {} field{} of {}: {}",
        tense.verb(output::DROP),
        fields.len(),
        if fields.len() == 1 { "" } else { "s" },
        text::visible(key),
        text::visible(&fields.join(", "))
    )
}
/// One line in STYLE S7's form: each kind of change once, `<verb> <part>
/// <key>` for one entry or `<verb> <n> <parts>: <keys>` for several, so a
/// merge of twenty entries does not print twenty clauses. A dry run's says
/// the same in the conditional (STYLE S10).
fn summary(e: &Edits, changed: bool, tense: Tense) -> String {
    let mut parts: Vec<String> = e
        .messages
        .iter()
        .map(|(_, m)| m.sentence(e, tense))
        .collect();
    if !changed {
        parts.insert(0, "no change".into());
    }
    // Entries of one part, one verb and one fact share a clause.
    let mut groups: Vec<(output::Verb, &str, String, Vec<String>)> = Vec::new();
    let mut dropped_clauses = Vec::new();
    let added = e
        .added
        .iter()
        .map(|path| (output::ADD, path, String::new()));
    let replaced = e
        .replaced
        .iter()
        .map(|path| (output::REPLACE, path, reached_by(e, path)));
    let left = e
        .bindings_skipped
        .iter()
        .map(|(path, why)| (output::SKIP, path, format!(" ({why})")));
    for (action, path, fact) in added.chain(replaced).chain(left) {
        let (map, key) = path
            .trim_start_matches('/')
            .split_once('/')
            .expect("entry path");
        // A replaced operation has its own sentence among the messages.
        if map == "operations" && action == output::REPLACE {
            continue;
        }
        let key = key.replace("~1", "/").replace("~0", "~");
        dropped_clauses.push(
            dropped(e, map, &key, tense)
                .trim_start_matches("; ")
                .to_owned(),
        );
        match groups
            .iter_mut()
            .find(|(a, m, f, _)| *a == action && *m == map && *f == fact)
        {
            Some((_, _, _, keys)) => keys.push(key),
            None => groups.push((action, map, fact, vec![key])),
        }
    }
    let skipped = (
        output::SKIP,
        "operations",
        " as already compatible".to_owned(),
        e.skipped.clone(),
    );
    for (action, map, fact, keys) in groups.into_iter().chain([skipped]) {
        if keys.is_empty() {
            continue;
        }
        let part = match map {
            "operations" => "operation",
            "sources" => "source",
            "bindings" => "binding",
            _ => "schema",
        };
        let keys_text = text::visible(&keys.join(", ")).into_owned();
        let action = tense.verb(action);
        parts.push(match keys.len() {
            1 => format!("{action} {part} {keys_text}{fact}"),
            n => format!("{action} {n} {part}s{fact}: {keys_text}"),
        });
    }
    parts.extend(dropped_clauses.into_iter().filter(|c| !c.is_empty()));
    parts.join("; ")
}
/// The operations of <obi> that reach a replaced schema, so whose schemas
/// the replacement may change: `, which get and list reach`. Empty for an
/// entry none reaches, and for a part no operation reaches through schemas.
fn reached_by(e: &Edits, path: &str) -> String {
    let ops = match e.reach.get(path) {
        Some(ops) if path.starts_with("/schemas/") => ops,
        _ => return String::new(),
    };
    format!(
        ", which {} {}",
        text::visible(&text::series(ops, "and")),
        if ops.len() == 1 { "reaches" } else { "reach" }
    )
}
fn locations<'a>(doc: &Document, pointers: impl IntoIterator<Item = &'a String>) -> Result<Json> {
    let mut values = Vec::new();
    for p in pointers {
        let pointer = p
            .parse()
            .map_err(|_| refused("cannot locate a merge entry"))?;
        let at = doc
            .value()
            .locate(&pointer)
            .ok_or_else(|| refused("cannot locate a merge entry"))?;
        values.push(report::location(p, &at, doc.as_bytes()));
    }
    Ok(Json::Array(values))
}
fn edit_report(
    e: &Edits,
    merge: &Merge<'_>,
    result: &Document,
    changed: bool,
    applied: bool,
) -> Result<Members> {
    let changes = changes::differences(merge.ours.doc.document(), result)?;
    Ok(crate::json::edit_report(
        &merge.ours.name,
        changed,
        applied,
        changes::patch(&changes),
        [
            ("added", locations(result, &e.added)?),
            (
                "skipped",
                report::strings(e.skipped.iter().map(String::as_str)),
            ),
            (
                "bindingsSkipped",
                locations(
                    merge.from.doc.document(),
                    e.bindings_skipped.iter().map(|(path, _)| path),
                )?,
            ),
            ("replaced", locations(result, &e.replaced)?),
            ("aliasesAdded", locations(result, &e.aliases)?),
        ],
    ))
}
