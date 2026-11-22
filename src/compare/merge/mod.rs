//! Plan against immutable snapshots, then verify references and conformance
//! on the exact candidate bytes before a single atomic replacement.
mod edit;
mod references;

use super::{
    profile::{self, Role, Roles, Row, Side, Verdict},
    *,
};
use crate::json::Json;
use openbindings::{Binding, JsonRef, JsonValue};
use std::collections::{BTreeMap, HashSet};

#[derive(Default)]
struct Edits {
    maps: BTreeMap<&'static str, BTreeMap<String, JsonValue>>,
    added: Vec<String>,
    replaced: Vec<String>,
    aliases: Vec<String>,
    skipped: Vec<String>,
    bindings_skipped: Vec<String>,
    messages: Vec<String>,
    warnings: Vec<String>,
    hints: BTreeSet<String>,
    conflicts: Vec<Conflict>,
    /// The fields of a replaced entry that its replacement does not have,
    /// by entry path, for the summary (the newcomer user test).
    dropped: BTreeMap<String, Vec<String>>,
    // Incoming operation key to its installed key, only where its schemas
    // were taken. Kept/skipped operations do not introduce references.
    copied: BTreeMap<String, String>,
    // Operations changed in place by --onto already have destination layout.
    in_place: BTreeSet<String>,
    retained_with_bindings: Vec<(Operation, String)>,
    selected: BTreeSet<String>,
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
pub(super) fn run(args: &ArgMatches) -> Result<Status> {
    let path = arg(args, "obi");
    if obi::is_url(path) {
        return Err(trouble("the document to change must be a path or -"));
    }
    let mut reader = obi::Reader::default();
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
        roles: Roles::new(&ours.doc, arg(args, "check-as")),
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
    if !edits.maps.is_empty() {
        example_warnings(&ours.doc, &checked, &mut edits.warnings);
    }
    if !edits.replaced.is_empty() {
        merge.drift_warnings(&mut edits, &checked);
    }
    finish(args, &merge, &edits, &result)
}

impl Merge<'_> {
    fn candidate(&self, args: &ArgMatches) -> Result<(Edits, Document, ConformantDocument)> {
        let keys = selected(args, &self.from.doc, &self.from.argument)?;
        let original = self.ours.doc.document();
        let same = original
            .value()
            .semantic_eq(self.from.doc.document().value())
            == Some(true);
        let mut affected = BTreeSet::new();
        loop {
            let mut edits = Edits::default();
            if let Some(onto) = args.get_one::<String>("onto") {
                self.onto(
                    &mut edits,
                    arg(args, "operation"),
                    onto,
                    &self.ours.argument,
                )?;
            } else if !same {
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
        Side {
            context: profile::ComparisonContext::new(checked.document().value().clone()),
            doc: checked.clone(),
            name: self.ours.name.clone(),
            argument: self.ours.argument.clone(),
            placeholder: self.ours.placeholder,
            references: Default::default(),
        }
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
            let (Some(old), Some(new)) = (self.ours.doc.operation(key), checked.operation(key))
            else {
                continue;
            };
            let slots: Vec<&str> = ["input", "output"]
                .into_iter()
                .filter(
                    |slot| match (old.value().get(slot), new.value().get(slot)) {
                        (None, None) => false,
                        (Some(o), Some(n)) => {
                            !matches!(profile::identity(self.ours, o, &after, n), Ok(true))
                        }
                        _ => true,
                    },
                )
                .collect();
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
            e.warnings.push(format!(
                "{noun} {} may no longer match source {}, because --theirs changed {}; ob source pull {document} {} --check shows whether {pronoun} {verb}",
                text::visible(&bindings.join(", ")),
                text::visible(&source),
                text::visible(&changes.join(", ")),
                text::visible(&text::shell(&source))
            ));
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
    fn onto(&self, e: &mut Edits, published: &str, onto: &str, path: &str) -> Result<()> {
        let target = operation(&self.from.doc, published, &self.from.name)?;
        let kept = operation(&self.ours.doc, onto, path)?;
        let existing = self.ours.doc.resolve_operation(published);
        if let Some(existing) = &existing
            && existing.key() != kept.key()
        {
            return Err(refused(self.taken(published, existing, &kept, path)));
        }
        let key = kept.key();
        let role = self.roles.get(&kept);
        let row = profile::explicit(self.from, target, self.ours, kept.clone(), role);
        let check = format!("checked as {}", profile::role_name(role));
        let op = text::visible(key);
        let alias = text::visible(published);
        let reasons = details(&row, self.from, self.ours);
        if row.verdict == Verdict::Incompatible {
            let aliases = kept.aliases().is_some();
            let pointer = format!(
                "{}/aliases{}",
                entry("operations", key),
                if aliases { "/-" } else { "" }
            );
            let value = if aliases {
                serde_json::json!(published)
            } else {
                serde_json::json!([published])
            };
            let patch = serde_json::json!([{"op":"add","path":pointer,"value":value}]).to_string();
            if existing.is_some() {
                return Err(refused(format!(
                    "{op} already carries {alias}, but the comparison is incompatible ({check}); nothing was written{reasons}"
                )));
            }
            // The patch inline, as ob patch takes one, so the command runs
            // as copied; <obi> for a document read from standard input.
            let invocation = format!(
                "ob patch {} {}",
                text::hint_document(path),
                text::shell(&patch)
            );
            return Err(refused(format!(
                "{op} is incompatible with {alias} ({check}); nothing was written{reasons}\nhint: to add the alias as your own claim: {invocation}"
            )));
        }
        if row.verdict == Verdict::Indeterminate {
            e.warnings.push(format!("whether {op} can claim {alias} is {} under {} ({check}); an indeterminate comparison does not stop the claim{reasons}",
                if row.label()=="error" {"undetermined after a comparison error"} else {"indeterminate"},profile::PROFILE));
        }
        if existing.is_some() {
            return Ok(());
        }
        let existing = kept.value().get("aliases");
        let n = existing.and_then(|v| v.len()).unwrap_or(0);
        let aliases = edit::append_names(existing, &[published.into()]);
        let updated = edit::with_field(kept.value(), "aliases", aliases)?;
        // Adding an alias has its own summary; it does not replace the operation.
        e.maps
            .entry("operations")
            .or_default()
            .insert(key.into(), updated);
        e.in_place.insert(key.into());
        e.aliases
            .push(format!("{}/aliases/{n}", entry("operations", key)));
        e.messages.push(format!(
            "added alias {alias} to {op}; {} ({check})",
            row.label()
        ));
        Ok(())
    }
    /// The refusal of a --onto claim whose name already identifies another
    /// operation of <obi>, since no name may identify two (OBI-05): what the
    /// name is there, its key or an alias, then the ways on as commands
    /// (e2e4-contracts F1). Freeing the name for the claim removes an
    /// operation nothing names, and renames one that a binding or
    /// dependency names, so those stay; an operation with no binding can
    /// instead be bound, where the claim would have gone.
    fn taken(&self, published: &str, existing: &Operation, kept: &Operation, path: &str) -> String {
        let document = validate::operand(path, "<obi>");
        let (name, other) = (text::visible(published), text::visible(existing.key()));
        let onto = text::visible(kept.key());
        let again = "then run this merge again";
        let (what, free) = if existing.key() == published {
            let free = if self.roles.defaulted(existing) {
                format!(
                    "to claim it for {onto}, remove that operation, {again}: ob operation remove {document} {}",
                    text::visible(&text::shell(published))
                )
            } else {
                format!(
                    "to claim it for {onto}, give that operation another key, {again}: ob operation rename {document} {} <new-key>",
                    text::visible(&text::shell(published))
                )
            };
            ("the key of another operation".to_owned(), free)
        } else {
            (
                format!("an alias of {other}"),
                format!(
                    "to claim it for {onto}, remove it from {other}'s aliases in your editor or with ob patch, {again}"
                ),
            )
        };
        let mut message = format!(
            "{name} is already {what} in {}; nothing was written\nhint: {free}",
            text::visible(&self.ours.name)
        );
        // A document with sources can realize the other operation instead.
        let sources: Vec<String> = self
            .ours
            .doc
            .sources()
            .into_iter()
            .flatten()
            .map(|s| s.key().to_owned())
            .collect();
        if existing.bindings().is_empty() && !sources.is_empty() {
            // The source the claim's operation is bound through, or the
            // document's one source, is where the other would be bound.
            let through: BTreeSet<String> = kept
                .bindings()
                .iter()
                .map(|b| b.source().key().to_owned())
                .collect();
            let source = match (through.len(), sources.as_slice()) {
                (1, _) => through.first(),
                (0, [only]) => Some(only),
                _ => None,
            }
            .map_or_else(
                || "<source-key>".to_owned(),
                |key| text::visible(&text::shell(key)).into_owned(),
            );
            message.push_str(&format!(
                "\nhint: or bind {other} instead: ob binding add {document} <binding-key> --operation {} --source {source}",
                text::visible(&text::shell(existing.key()))
            ));
        }
        message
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
                let keys = group
                    .iter()
                    .filter_map(|r| r.provided.as_deref())
                    .map(text::visible)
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
        let has_bindings = self.bindings && !incoming.bindings().is_empty();
        if row.verdict == Verdict::Compatible {
            let both = !affected
                && (!has_bindings
                    || row.roles.len() == 2
                    || profile::explicit(
                        self.from,
                        incoming.clone(),
                        self.ours,
                        local.clone(),
                        Role::Both,
                    )
                    .verdict
                        == Verdict::Compatible);
            if both || self.choice != Choice::Theirs {
                if !same {
                    e.skipped.push(key.into());
                }
                if both {
                    if has_bindings {
                        e.retained_with_bindings
                            .push((incoming.clone(), key.into()));
                    }
                    self.bind(e, incoming, key)?;
                    return Ok(true);
                }
                e.bindings_skipped.extend(
                    incoming
                        .bindings()
                        .iter()
                        .map(|b| entry("bindings", b.key())),
                );
                e.hints.insert(
                    "take the incoming schemas with --theirs, or add a binding with ob binding add"
                        .into(),
                );
                return Ok(true);
            }
        }
        Ok(false)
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
            Choice::Ours => {}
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
                // The lines compat prints for the pair: whose callers each
                // side breaks, then that side's issues.
                conflict.details = row.lines(self.from, self.ours);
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
        let added = match aliases.len() - initial {
            0 => String::new(),
            n => format!(
                "; added {} {}",
                if n == 1 { "alias" } else { "aliases" },
                text::visible(&aliases[initial..].join(", "))
            ),
        };
        let dropped = dropped(e, "operations", key);
        e.messages.push(format!(
            "replaced {} with {} from {}{kept}{added}{dropped}",
            text::visible(key),
            text::visible(incoming.key()),
            text::visible(&self.from.name)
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
            let new = if binding.operation_key() == key {
                binding.value().to_owned()
            } else {
                edit::with_field(binding.value(), "operation", crate::json::quoted(key))?
            };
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
                    .hint(format!(
                        "ob source rename {} {} <new-key>",
                        validate::operand(&self.from.argument, "<from>"),
                        text::shell(key)
                    )),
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
/// A comparison's detail lines, as compat shows them, then its hints.
fn details(row: &Row, from: &Side, ours: &Side) -> String {
    let lines = row
        .lines(from, ours)
        .into_iter()
        .map(|line| format!("\n  {line}"));
    let hints = row.hints.iter().collect::<BTreeSet<_>>();
    lines
        .chain(hints.into_iter().map(|h| format!("\nhint: {h}")))
        .collect()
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
        if let Some(h) = hint {
            error.push_str(&format!("\nhint: {}", h.message));
        }
    }
    Err(refused(error))
}
fn example_warnings(
    old: &ConformantDocument,
    new: &ConformantDocument,
    warnings: &mut Vec<String>,
) {
    use crate::values::{Outcome, Side};
    for op in new.operations() {
        let Some(examples) = op.examples() else {
            continue;
        };
        let old_op = old.operation(op.key());
        for (side, prepare) in [
            ("input", Side::input as fn(&Operation) -> Side),
            ("output", Side::output),
        ] {
            let checked = prepare(&op);
            let before = old_op.as_ref().map(prepare);
            for ex in &examples {
                let v = if side == "input" {
                    ex.input()
                } else {
                    ex.output()
                };
                let Some(v) = v else { continue };
                if let Outcome::Fails(problems) = checked.check(&v, new) {
                    let old_value =
                        old_op
                            .as_ref()
                            .and_then(|o| o.example(ex.key()))
                            .and_then(|x| {
                                if side == "input" {
                                    x.input()
                                } else {
                                    x.output()
                                }
                            });
                    if let (Some(s), Some(v)) = (&before, old_value)
                        && !matches!(s.check(&v, old), Outcome::Satisfies)
                    {
                        continue;
                    }
                    for p in problems {
                        warnings.push(format!(
                            "example {} of {} now fails its {side} schema: {} (at {})",
                            text::visible(ex.key()),
                            text::visible(op.key()),
                            p.message,
                            text::at(&p.pointer)
                        ));
                    }
                }
            }
        }
    }
}

fn finish(args: &ArgMatches, merge: &Merge<'_>, e: &Edits, result: &Document) -> Result<Status> {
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
            io::stdout().lock().write_all(result.as_bytes())?;
        } else if changed {
            crate::storage::replace(path, original.as_bytes(), result.as_bytes())?;
        }
    }
    if let Some(report) = report {
        report::write(report)?;
    } else if dry && changed {
        let before = std::str::from_utf8(original.as_bytes())
            .map_err(|_| trouble("document is not UTF-8"))?;
        let after =
            std::str::from_utf8(result.as_bytes()).map_err(|_| trouble("document is not UTF-8"))?;
        crate::storage::diff(&text::visible(&merge.ours.name), before, after)?;
    }
    if !dry || !changed {
        crate::output::summary(&mut err, summary(e, changed))?;
    }
    if dry && changed && !e.bindings_skipped.is_empty() {
        let keys: Vec<_> = e
            .bindings_skipped
            .iter()
            .filter_map(|path| path.strip_prefix("/bindings/"))
            .map(|key| key.replace("~1", "/").replace("~0", "~"))
            .collect();
        let line = match keys.as_slice() {
            [one] => format!("skipped binding {one}"),
            many => format!("skipped {} bindings: {}", many.len(), many.join(", ")),
        };
        writeln!(err, "{}", text::visible(&line))?;
    }
    // Summary lines, then warnings, then hints (STYLE S2).
    for w in &e.warnings {
        crate::output::diagnostic(&mut err, "warning", w)?;
    }
    for hint in &e.hints {
        crate::output::diagnostic(&mut err, "hint", hint)?;
    }
    Ok(Status::Done)
}
/// The summary clause for the fields --theirs dropped from an entry it
/// replaced, which its replacement does not have; empty when none.
fn dropped(e: &Edits, map: &str, key: &str) -> String {
    let Some(fields) = e.dropped.get(&entry(map, key)) else {
        return String::new();
    };
    format!(
        "; dropped {} field{} of {}: {}",
        fields.len(),
        if fields.len() == 1 { "" } else { "s" },
        text::visible(key),
        text::visible(&fields.join(", "))
    )
}
/// One line in STYLE S7's form: each kind of change once, `<verb> <part>
/// <key>` for one entry or `<verb> <n> <parts>: <keys>` for several, so a
/// merge of twenty entries does not print twenty clauses.
fn summary(e: &Edits, changed: bool) -> String {
    let mut parts = e.messages.clone();
    if !changed {
        parts.insert(0, "no change".into());
    }
    let mut groups: Vec<(&str, &str, Vec<String>)> = Vec::new();
    let mut dropped_clauses = Vec::new();
    for (action, paths) in [
        ("added", &e.added),
        ("replaced", &e.replaced),
        ("skipped", &e.bindings_skipped),
    ] {
        for path in paths {
            let (map, key) = path
                .trim_start_matches('/')
                .split_once('/')
                .expect("entry path");
            // A replaced operation has its own sentence among the messages.
            if map == "operations" && action == "replaced" {
                continue;
            }
            let key = key.replace("~1", "/").replace("~0", "~");
            dropped_clauses.push(dropped(e, map, &key).trim_start_matches("; ").to_owned());
            match groups
                .iter_mut()
                .find(|(a, m, _)| *a == action && *m == map)
            {
                Some((_, _, keys)) => keys.push(key),
                None => groups.push((action, map, vec![key])),
            }
        }
    }
    let skipped = ("skipped", "operations", e.skipped.clone());
    for (action, map, keys) in groups.into_iter().chain([skipped]) {
        if keys.is_empty() {
            continue;
        }
        let part = match map {
            "operations" => "operation",
            "sources" => "source",
            "bindings" => "binding",
            _ => "schema",
        };
        let compatible = if map == "operations" && action == "skipped" {
            " as already compatible"
        } else {
            ""
        };
        let keys_text = text::visible(&keys.join(", ")).into_owned();
        parts.push(match keys.len() {
            1 => format!("{action} {part} {keys_text}{compatible}"),
            n => format!("{action} {n} {part}s{compatible}: {keys_text}"),
        });
    }
    parts.extend(dropped_clauses.into_iter().filter(|c| !c.is_empty()));
    parts.join("; ")
}
fn locations(doc: &Document, pointers: &[String]) -> Result<Json> {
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
) -> Result<Json> {
    let changes = diff::differences(merge.ours.doc.document(), result)?;
    Ok(crate::json::edit_report(
        &merge.ours.name,
        changed,
        applied,
        diff::patch(&changes),
        [
            ("added", locations(result, &e.added)?),
            (
                "skipped",
                report::strings(e.skipped.iter().map(String::as_str)),
            ),
            (
                "bindingsSkipped",
                locations(merge.from.doc.document(), &e.bindings_skipped)?,
            ),
            ("replaced", locations(result, &e.replaced)?),
            ("aliasesAdded", locations(result, &e.aliases)?),
        ],
    ))
}
