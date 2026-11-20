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
    conflicts: Vec<String>,
    // Incoming operation key to its installed key, only where its schemas
    // were taken. Kept/skipped operations do not introduce references.
    copied: BTreeMap<String, String>,
    // Operations changed in place by --onto already have destination layout.
    in_place: BTreeSet<String>,
    retained_with_bindings: Vec<(Operation, String)>,
    selected: BTreeSet<String>,
}
impl Edits {
    fn set(&mut self, map: &'static str, key: &str, v: JsonValue, previous: Option<JsonRef<'_>>) {
        if previous.is_some_and(|p| p.to_owned().semantic_eq(&v) == Some(true)) {
            return;
        }
        if self
            .maps
            .entry(map)
            .or_default()
            .insert(key.into(), v)
            .is_none()
        {
            if previous.is_some() {
                self.replaced.push(entry(map, key));
            } else {
                self.added.push(entry(map, key));
            }
        }
    }
    fn conflict(&mut self, message: String) {
        self.conflicts.push(message);
    }
    fn finish_conflicts(&self) -> Result<()> {
        if self.conflicts.is_empty() {
            Ok(())
        } else {
            Err(refused(self.conflicts.join("\nerror: ")))
        }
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
    let ours = Side::load(&mut reader, path, true)?;
    let from = Side::load(&mut reader, arg(args, "from"), true)?;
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
            edits.finish_conflicts()?;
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
    fn changed_contracts(&self, edits: &Edits, checked: &ConformantDocument) -> Vec<String> {
        if edits.copied.is_empty() || edits.retained_with_bindings.is_empty() {
            return Vec::new();
        }
        let final_side = Side {
            context: profile::ComparisonContext::new(checked.document().value().clone()),
            doc: checked.clone(),
            name: self.ours.name.clone(),
            argument: self.ours.argument.clone(),
        };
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
            return Err(refused(format!(
                "{} already identifies {}; nothing was written",
                text::visible(published),
                text::visible(existing.key())
            )));
        }
        let key = kept.key();
        let role = self.roles.get(&kept);
        let row = profile::explicit(self.from, target, self.ours, kept.clone(), role);
        let check = format!("checked as {}", profile::role_name(role));
        let op = text::visible(key);
        let alias = text::visible(published);
        let reasons = details(&row, "");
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
            let invocation = if path == "-" {
                format!("put {patch} in <patch-file> and run ob patch - <patch-file>")
            } else {
                format!(
                    "printf '%s\\n' {} | ob patch {} -",
                    text::shell(&patch),
                    text::shell(path)
                )
            };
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
                e.conflict(format!(
                    "{} identifies more than one operation: {keys}; nothing was written",
                    text::visible(&row.required)
                ));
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
                e.conflict(format!("{} would receive competing operations {}; nothing was written\nhint: select one with --operation",text::visible(key),text::visible(&sources.join(", "))));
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
                    e.conflict(format!(
                        "more than one incoming operation would replace {}; nothing was written",
                        text::visible(key)
                    ));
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
                let note = format!(
                    " ({} under {}, checked as {})",
                    row.label(),
                    profile::PROFILE,
                    row.checked_as()
                );
                e.conflict(format!("{published} conflicts with {key}{matched}; nothing was written{}\nhint: keep {key} as it is with --ours, or take {}'s version with --theirs",details(row,&note),text::visible(&self.from.name)));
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
        e.set("operations", key, replacement, Some(local.value()));
        let added = if initial == aliases.len() {
            "added no alias".into()
        } else {
            format!(
                "added {} {}",
                if aliases.len() - initial == 1 {
                    "alias"
                } else {
                    "aliases"
                },
                text::visible(&aliases[initial..].join(", "))
            )
        };
        e.messages.push(format!(
            "replaced {} with {} from {}, keeping its key and its aliases; {added}",
            text::visible(key),
            text::visible(incoming.key()),
            text::visible(&self.from.name)
        ));
        Ok(())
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
                        e.conflict(format!("binding {} conflicts; nothing was written\nhint: choose --ours or --theirs",text::visible(binding.key())));
                    }
                    Choice::Theirs => {}
                }
            }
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
                let message = format!(
                    "source {} has a different kind or data; nothing was written\nhint: ob source rename {} {} <new-key>",
                    text::visible(key),
                    text::shell(&self.from.argument),
                    text::shell(key)
                );
                if !e.conflicts.contains(&message) {
                    e.conflict(message);
                }
                return;
            }
            match self.choice {
                Choice::Ours => return,
                Choice::Neither => {
                    e.conflict(format!(
                        "source {} conflicts; nothing was written\nhint: choose --ours or --theirs",
                        text::visible(key)
                    ));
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
fn details(row: &Row, note: &str) -> String {
    row.issues
        .iter()
        .map(|i| format!("\n  {}{note}", text::visible(&i.text)))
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
    let mut error = format!(
        "the merged document is {}; nothing was written",
        if loaded.validation.report().conclusion == Conformance::NonConformant {
            "non-conformant (ERR_DOCUMENT_NON_CONFORMANT)"
        } else {
            "undetermined (ERR_DOCUMENT_UNDETERMINED)"
        }
    );
    for f in findings::shown(&loaded) {
        error.push_str(&format!("\n  {}", f.line(&loaded.name)));
        if let Some(h) = f.hint {
            error.push_str(&format!("\nhint: {h}"));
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
    for w in &e.warnings {
        writeln!(err, "warning: {w}")?;
    }
    if !dry {
        if path == "-" {
            io::stdout().lock().write_all(result.as_bytes())?;
        } else if changed {
            edit::replace(path, original.as_bytes(), result.as_bytes()).map_err(|e| match e {
                Error::Io(io) => trouble(format!(
                    "cannot write {}: {}",
                    text::visible(path),
                    obi::reason(&io)
                )),
                other => other,
            })?;
        }
    }
    if let Some(report) = report {
        report::write(report)?;
    } else if dry && changed {
        let mut opts = diffy::DiffOptions::new();
        opts.set_original_filename(text::visible(&merge.ours.name).into_owned())
            .set_modified_filename(text::visible(&merge.ours.name).into_owned());
        let before = std::str::from_utf8(original.as_bytes())
            .map_err(|_| trouble("document is not UTF-8"))?;
        let after =
            std::str::from_utf8(result.as_bytes()).map_err(|_| trouble("document is not UTF-8"))?;
        write!(io::stdout().lock(), "{}", opts.create_patch(before, after))?;
    }
    if !dry || !changed {
        writeln!(err, "{}", summary(e, changed))?;
    }
    if dry && changed && !e.bindings_skipped.is_empty() {
        writeln!(
            err,
            "skipped bindings {}",
            text::visible(&e.bindings_skipped.join(", "))
        )?;
    }
    for hint in &e.hints {
        writeln!(err, "hint: {hint}")?;
    }
    Ok(Status::Done)
}
fn summary(e: &Edits, changed: bool) -> String {
    let mut parts = e.messages.clone();
    for (action, paths) in [("added", &e.added), ("replaced", &e.replaced)] {
        for path in paths {
            let (map, key) = path
                .trim_start_matches('/')
                .split_once('/')
                .expect("entry path");
            if map == "operations" && action == "replaced" {
                continue;
            }
            let part = match map {
                "operations" => "operation",
                "sources" => "source",
                "bindings" => "binding",
                _ => "schema",
            };
            parts.push(format!(
                "{action} {part} {}",
                text::visible(&key.replace("~1", "/").replace("~0", "~"))
            ));
        }
    }
    if !changed {
        parts.insert(0, "no change".into());
    }
    if !e.skipped.is_empty() {
        parts.push(format!(
            "skipped {} as already compatible",
            text::visible(&e.skipped.join(", "))
        ));
    }
    if !e.bindings_skipped.is_empty() {
        parts.push(format!(
            "skipped bindings {}",
            text::visible(&e.bindings_skipped.join(", "))
        ));
    }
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
    Ok(Json::Object(vec![
        ("formatVersion", Json::Number(1)),
        ("document", Json::string(&merge.ours.name)),
        (
            "change",
            Json::string(if changed { "changed" } else { "no-change" }),
        ),
        ("applied", Json::Bool(applied)),
        ("patch", diff::patch(&changes)),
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
    ]))
}
