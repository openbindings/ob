use super::*;
use crate::output::{ADD, APPLY, PRUNE, Tense};
use std::collections::{BTreeMap, BTreeSet};

/// What a pull prints after its report and summary, in STYLE S2's order:
/// the warnings, then the next-step hints.
#[derive(Default)]
pub(super) struct Notes {
    pub warnings: Vec<Warning>,
    pub(super) replaces: Vec<String>,
    hints: Vec<String>,
}
impl Notes {
    pub fn warn(&mut self, warning: impl Into<Warning>) {
        self.warnings.push(warning.into());
    }
    /// A next step, once: sources skipped for one cause share its hint.
    pub fn hint(&mut self, text: String) {
        let line = format!("hint: {text}");
        if !self.hints.contains(&line) {
            self.hints.push(line);
        }
    }
    pub fn write(self, io: &mut Output) -> Result<()> {
        for line in &self.hints {
            writeln!(io.err(), "{line}")?;
        }
        Ok(())
    }
}

/// What a run of pull does with what it reads: writes it, shows it
/// (--dry-run), or judges it (--check). The report has one shape in all
/// three; only its verbs say which.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    Applied,
    Dry,
    Check,
}
impl Mode {
    fn of(m: &ArgMatches) -> Self {
        if flag(m, "check") {
            Self::Check
        } else if flag(m, "dry-run") {
            Self::Dry
        } else {
            Self::Applied
        }
    }
    fn written(self) -> bool {
        self == Self::Applied
    }
}

/// Where the report's lines go: for --check, standard output, since they
/// are the check's result (item 30), and with -F json the caller prints the
/// JSON report there in their place; otherwise standard error, where every
/// edit's summary goes, so standard output carries what an edit's does: the
/// diff of a dry run, the JSON report, or the document filtered from
/// standard input.
pub(super) fn report<'a>(io: &'a mut Output, m: &ArgMatches) -> Stream<'a> {
    if flag(m, "check") { io.out() } else { io.err() }
}

/// The report, in the same text in every mode: for each source a line with
/// its key, its kind and how it was read (or why it was skipped), then a row
/// for each entry; and the one line that closes it. Returns the JSON
/// `sources`, the warnings and hints, and that closing line. `doc` is the
/// document the run writes, or the one a check leaves. An add with --pull passes
/// the files its loader could not read so one warning can name them all.
pub(super) fn render(
    rows: &[Row],
    doc: &Document,
    m: &ArgMatches,
    io: &mut Output,
    prior: Option<&[Warning]>,
) -> Result<(Json, Notes, String)> {
    let mode = Mode::of(m);
    let replacement_preview = prior.is_some() && mode == Mode::Dry && flag(m, "replace");
    let bare_apply = many(m, "apply").contains(&"");
    let selected_adds = !many(m, "add").is_empty();
    let selected_applies = many(m, "apply").iter().any(|entry| !entry.is_empty());
    let selective = selected_adds || selected_applies;
    let width = rows
        .iter()
        .map(|r| r.key.chars().take(100).count())
        .max()
        .unwrap_or(0);
    // Each source's entry rows, the label column measured over them all.
    let reports: Vec<_> = rows
        .iter()
        .map(|row| {
            let p = row.pulled.as_ref()?;
            let hints = SourceCommands {
                prior: prior.unwrap_or_default(),
                keep_context: p.keep_context.as_ref(),
                ..SourceCommands::new(one(m, "obi"), &row.key)
            };
            let explained = row.explain(
                SourceFinding::Pull {
                    report: &p.report,
                    can_add: p.re_add,
                },
                &hints,
            );
            let entries = entries(
                p,
                mode,
                bare_apply,
                selected_adds,
                selective,
                &explained,
                |entry| {
                    row.explain(SourceFinding::KeptObservation(entry), &hints)
                        .sentence
                },
            );
            Some((entries, hints, explained))
        })
        .collect();
    let labels = label_width(reports.iter().flatten().flat_map(|(entries, _, _)| entries));
    let mut notes = Notes::default();
    let mut sources = Vec::new();
    let mut totals = Totals::default();
    for label in many(m, "apply")
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<BTreeSet<_>>()
    {
        let writers: Vec<_> = rows
            .iter()
            .filter_map(|r| {
                let proposal = r
                    .pulled
                    .as_ref()?
                    .proposals
                    .iter()
                    .find(|p| p.label == label)?;
                Some((&r.key, proposal.outside_conflict))
            })
            .collect();
        if !writers.is_empty() && writers.iter().all(|(_, outside)| *outside) {
            let names: Vec<_> = writers.into_iter().map(|(key, _)| key).collect();
            let why = match names.as_slice() {
                [source] => format!("the proposal from {source} is"),
                _ => format!("the proposals from {} are", text::series(&names, "and")),
            };
            notes.warn(format!(
                "{label} was left as it is because {why} outside what the document binds"
            ));
        }
    }
    let mut contests = contests(rows);
    let mut steps = Steps {
        contested: Contested::find(rows, &contests, doc, mode),
        refresh: prior.is_none(),
        ..Steps::default()
    };
    // Offer the operation repair before any source's keep hints, and say how
    // to retarget a binding before any hint that prunes it.
    for (row, rendered) in rows.iter().zip(&reports) {
        let (Some(p), Some((_, commands, _))) = (&row.pulled, rendered) else {
            continue;
        };
        let mut moved = moved(p);
        if let Some(first) = moved.next() {
            let key = moved.next().map_or(first.as_str(), |_| "<key>");
            let write = if replacement_preview {
                "write the replacement first. Then "
            } else {
                ""
            };
            for hint in retarget_hints(row, key, commands) {
                notes.hint(format!("{write}{hint}"));
            }
        }
        if shared_contract_hints(latest(p), doc, &row.key, commands, &mut notes)
            && mode == Mode::Check
            && p.re_add
        {
            steps.repair_refresh.extend(
                row.explain(SourceFinding::ReAdd { check: true }, commands)
                    .hints,
            );
        }
    }
    let mut prefix_reach = None;
    for (row, report_rows) in rows.iter().zip(reports) {
        for (entry, key) in &row.records.orphaned {
            if mode.written()
                && doc
                    .value()
                    .get("sources")
                    .and_then(|s| s.get(&row.key))
                    .and_then(|s| s.get(PULL_SETTINGS)?.get(entry.namespace())?.get(key))
                    .is_none()
            {
                continue;
            }
            let missing = match entry {
                kept::Entry::Binding => "no binding of that source",
                kept::Entry::Schema => "no schema in the document",
            };
            notes.warn(format!(
                "source {} has a kept record for {}, which is {missing}; a writing pull clears the record",
                text::visible(&row.key),
                text::visible(key)
            ));
        }
        if !mode.written() {
            for key in &row.records.unreported_schemas {
                notes.warn(format!(
                    "source {} no longer reports schemas/{}; a writing pull clears its kept record",
                    text::visible(&row.key),
                    text::visible(key)
                ));
            }
            for (entry, key) in &row.records.current {
                notes.warn(format!(
                    "{}/{} is current. Its kept record for source {} is no longer needed. A writing pull clears it",
                    entry.map(), text::visible(key), text::visible(&row.key)
                ));
            }
        }
        totals.cleared += row.records.cleared;
        let mut fields = vec![
            ("source", Json::string(&row.key)),
            ("kind", Json::string(&row.kind)),
        ];
        if let Some(provider) = &row.provider {
            fields.push(("provider", Json::string(provider.origin())));
        }
        let key = text::visible(&row.key);
        let kind = text::visible(&row.kind);
        if let Some((reason, e)) = &row.skipped {
            fields.extend([
                ("skipped", Json::string(*reason)),
                ("message", Json::string(&e.message)),
            ]);
            // The failure's code ends the row as it ends an error line, and
            // JSON carries it apart (R7, choice 79).
            if !e.code.is_empty() {
                fields.push(("code", Json::string(&e.code)));
            }
            writeln!(
                report(io, m),
                "{key:<width$}   {kind}   skipped: {}",
                crate::output::error_line(&e.message, &e.code)
            )?;
            totals.skipped += 1;
            if matches!(
                *reason,
                "context-required" | "delegate-unavailable" | "unsupported-kind"
            ) {
                for hint in &e.hints {
                    notes.hint(hint.clone());
                }
            }
        }
        if let (Some(p), Some((entries, hints, explained))) = (&row.pulled, report_rows) {
            fields.extend(details(p, mode));
            notes.replaces.extend(explained.replaces_hint);
            for hint in explained.hints {
                notes.hint(hint);
            }
            // A delegate's pull says so on the source's line; the built-in
            // kind's line is the draft's (J11, J16).
            let through = match row.provider.map(Provider::origin) {
                Some(id) if id != "built-in" => format!(", through delegate {}", text::visible(id)),
                _ => String::new(),
            };
            writeln!(
                report(io, m),
                "{key:<width$}   {kind}   {}",
                completeness(&p.report, &through, explained.sentence.as_deref())
            )?;
            for (status, detail) in &entries {
                writeln!(
                    report(io, m),
                    "  {status:<labels$}{}",
                    text::visible(detail)
                )?;
            }
            totals.add(p, mode, bare_apply);
            if mode == Mode::Check {
                let repairs = prefixed_binding_hints(
                    doc,
                    &row.key,
                    latest(p),
                    &explained.ambiguous_schemas,
                    &steps.contested,
                    &mut prefix_reach,
                    &hints,
                );
                if !repairs.is_empty() && p.re_add {
                    steps.repair_refresh.extend(
                        row.explain(SourceFinding::ReAdd { check: true }, &hints)
                            .hints,
                    );
                }
                for hint in repairs {
                    notes.hint(hint);
                }
            }
            let has_bundle = explained.warning.is_some();
            for (label, comparison) in &p.kept {
                if matches!(comparison, Comparison::Observation(false))
                    && let Some(name) = label.strip_prefix("bindings/")
                    && let Some(operation) = doc
                        .value()
                        .get("bindings")
                        .and_then(|b| b.get(name)?.get("operation")?.as_str())
                {
                    notes.warn(format!(
                        "review operations/{} through {}. The observation differs from the one kept. Pull cannot assess this binding or verify its mapping",
                        text::visible(&operation), text::visible(label)
                    ));
                }
            }
            warnings(
                &mut notes,
                row,
                p,
                explained.warning,
                &mut contests,
                m,
                selective,
            );
            let renames = rename_hints(doc, row, p, m, mode, None);
            if replacement_preview && !renames.is_empty() {
                notes.hint("write the replacement first without --pull to review each possible rename before adding operations".into());
            }
            for hint in renames {
                notes.hint(hint);
            }
            steps.collect(doc, row, p, m, mode, has_bundle);
            if many(m, "apply").is_empty() && many(m, "add").is_empty() && !flag(m, "prune") {
                let mut bindings = p
                    .proposals
                    .iter()
                    .map(|q| q.label.as_str())
                    .filter(|label| {
                        label.starts_with("bindings/")
                            && !p.kept.contains_key(*label)
                            && !p.keep_problems.contains_key(*label)
                    });
                if let Some(first) = bindings.next() {
                    let entry = if bindings.next().is_some() {
                        "bindings/<key>"
                    } else {
                        first
                    };
                    notes.hint(format!(
                        "if you adapted the binding by hand, ob source pull {} {} --keep={entry} keeps it as it is",
                        hint_document(one(m, "obi")),
                        text::shell(&row.key),
                    ));
                }
                let mut schemas = p
                    .proposals
                    .iter()
                    .map(|q| q.label.as_str())
                    .filter(|label| {
                        label.starts_with("schemas/")
                            && (mode != Mode::Check || !p.outside(label))
                            && !p.kept.contains_key(*label)
                    });
                if let Some(first) = schemas.next() {
                    let entry = if schemas.next().is_some() {
                        "schemas/<key>"
                    } else {
                        first
                    };
                    notes.hint(format!(
                        "if you adapted the schema by hand, ob source pull {} {} --keep={entry} keeps it as it is",
                        hint_document(one(m, "obi")),
                        text::shell(&row.key),
                    ));
                }
                let unassessed: Vec<_> = p
                    .report
                    .existing()
                    .into_iter()
                    .flatten()
                    .filter(|e| e.status() == ExistingStatus::Unassessed)
                    .filter_map(|e| {
                        let (map, key) = proposal::target(&e);
                        let needs_review = match kept_match(p, &e) {
                            Some(Comparison::Observation(matches)) => !matches,
                            _ => !binding_judged_parts_current(&e),
                        };
                        if !matches!(map, "bindings" | "schemas")
                            || keep_problem(p, &e).is_some()
                            || !needs_review
                        {
                            return None;
                        }
                        Some((map, key))
                    })
                    .collect();
                for map in ["bindings", "schemas"] {
                    let mut names = unassessed.iter().filter(|(kind, _)| *kind == map);
                    let Some((_, first)) = names.next() else {
                        continue;
                    };
                    let key = if names.next().is_some() {
                        "<key>"
                    } else {
                        first
                    };
                    let entry = format!("{map}/{key}");
                    let command = hints.pull(&format!(" --keep={entry}"));
                    let noun = if map == "bindings" {
                        "binding"
                    } else {
                        "schema"
                    };
                    notes.hint(format!(
                        "after reviewing an unassessed {noun}, {command} records the pull's observation for later checks"
                    ));
                }
            }
            let mut key_collision = false;
            let mut shown_remedies = BTreeSet::new();
            for loss in latest(p).omitted().into_iter().flatten() {
                if shown_remedies.len() < crate::output::SHOWN {
                    let explanation = row.explain(SourceFinding::Omission(&loss), &hints);
                    if !has_bundle || explanation.bundled_omission_cause.is_none() {
                        for hint in explanation.hints {
                            let group = explanation.omission_group.as_deref().unwrap_or(&hint);
                            if shown_remedies.insert(group.to_owned()) {
                                notes.hint(hint);
                            }
                        }
                    }
                }
                key_collision |= loss.status() == OmittedStatus::Conflict
                    && !p
                        .proposals
                        .iter()
                        .any(|q| q.outside_conflict && resolves(&loss, q))
                    && loss
                        .existing()
                        .and_then(|name| name.as_str())
                        .is_some_and(|label| {
                            label.starts_with("operations/") || label.starts_with("schemas/")
                        });
            }
            if key_collision {
                let command = hints.pull(" --prefix '<prefix>'");
                let scope = remaining_operations(p, mode, doc);
                notes.hint(format!(
                    "a pull with --prefix writes every remaining addition of source {key} under prefixed keys{scope}:\n    {command}\n  with --dry-run it lists the prefixed keys. With --add '<binding>' it takes only the additions you name"
                ));
            }
            let shared: BTreeSet<_> = p
                .proposals
                .iter()
                .filter(|q| q.label.starts_with("schemas/"))
                .flat_map(|q| &q.affected)
                .filter(|a| a.through.iter().any(|s| s != &row.key))
                .map(|a| a.operation.as_str())
                .collect();
            if !key_collision
                && stored_prefix(doc, &row.key).is_none()
                && !shared.is_empty()
                && added(p).iter().any(|(a, _)| {
                    a.reused()
                        && a.operation()
                            .as_str()
                            .is_some_and(|op| shared.contains(&*op))
                })
            {
                notes.hint(format!("use --prefix when first pulling source {} to give its operations and schemas their own names",
                    text::shell(&row.key)));
            }
            shared_prefix_hints(doc, row, p, &mut prefix_reach, &mut notes)?;
        }
        sources.push(Json::Object(fields));
    }
    if rows.is_empty() {
        writeln!(
            report(io, m),
            "no sources to pull in {}",
            obi::label(one(m, "obi"))
        )?;
        notes.hint(format!(
            "add a source with ob source add {} <source> --from FILE",
            hint_document(one(m, "obi"))
        ));
    }
    steps.write(&mut notes, m, replacement_preview);
    // With nothing to check, a check says no more than that.
    let mut summary = if rows.is_empty() && mode == Mode::Check {
        String::new()
    } else {
        totals.line(mode, bare_apply)
    };
    for row in rows.iter().filter(|row| row.prefix_changed) {
        let verb = Tense::of(mode == Mode::Dry).verb(("store", "stored"));
        let saved = format!(
            "{verb} prefix {} for source {}",
            one(m, "prefix"),
            text::visible(&row.key)
        );
        if summary == "no change" || summary.is_empty() {
            summary = saved;
        } else if let Some(rest) = summary.strip_prefix("no change; ") {
            summary = format!("{saved}; {rest}");
        } else {
            summary.push_str("; ");
            summary.push_str(&saved);
        }
    }
    Ok((Json::Array(sources), notes, summary))
}
/// Remedies for an explicitly named binding that has no proposal.
pub(super) fn unmatched_remedies(
    doc: &Document,
    row: &Row,
    p: &Pulled,
    m: &ArgMatches,
    key: &str,
) -> Vec<String> {
    let unmatched = p.report.existing().into_iter().flatten().any(|e| {
        e.status() == ExistingStatus::Unmatched
            && matches!(e.target(),
            openbindings_source_pull::ExistingTarget::Binding(b) if b.as_str().as_deref() == Some(key))
    });
    if !unmatched {
        return vec![];
    }
    let commands = SourceCommands::new(one(m, "obi"), &row.key);
    let mut hints = retarget_hints(row, key, &commands);
    hints.extend(rename_hints(doc, row, p, m, Mode::Check, Some(key)));
    hints
}

pub(super) fn retarget_hints(row: &Row, key: &str, commands: &SourceCommands) -> Vec<String> {
    let mut hints = row
        .explain(SourceFinding::UnmatchedBinding { key }, commands)
        .hints;
    if hints.is_empty() {
        hints.push(format!(
            "if the target moved, edit the data of bindings/{} to name its new target, then run {}",
            text::visible(key),
            commands.pull(" --check")
        ));
    }
    hints
}

/// An added binding supplies its published operation key. An omitted
/// operation is identified by its item label in the same report.
pub(super) fn rename_hints(
    doc: &Document,
    row: &Row,
    p: &Pulled,
    m: &ArgMatches,
    mode: Mode,
    only: Option<&str>,
) -> Vec<String> {
    let mut alternatives = BTreeMap::<String, BTreeSet<(String, String)>>::new();
    let mut omitted = BTreeMap::<String, BTreeSet<String>>::new();
    let mut pull = format!(
        "ob source pull {} {}",
        hint_document(one(m, "obi")),
        text::shell(&row.key)
    );
    if !mode.written()
        && let Some(prefix) = arg(m, "prefix")
    {
        pull.push_str(&format!(" --prefix {}", text::shell(prefix)));
    }
    let offers = std::cell::LazyCell::new(|| {
        added(p)
            .into_iter()
            .filter(|(a, _)| !a.reused())
            .map(|(a, _)| (word(a.binding()), word(a.operation())))
            .collect::<BTreeMap<_, _>>()
    });
    // After a second pull, only additions taken on the first pull still
    // use its evidence. The new report judges the outstanding offers.
    let first = (&p.report, p.after.as_ref().map(|_| &p.additions.chosen));
    let reports = std::iter::once(first).chain(p.after.iter().map(|a| (&a.report, None)));
    for (report, selected) in reports {
        let omissions = std::cell::LazyCell::new(|| {
            report
                .omitted()
                .into_iter()
                .flatten()
                .filter_map(|loss| {
                    let item = word(loss.item()?);
                    Some((item, loss))
                })
                .collect::<BTreeMap<_, _>>()
        });
        for e in report
            .existing()
            .into_iter()
            .flatten()
            .filter(|e| e.status() == ExistingStatus::Unmatched)
        {
            let openbindings_source_pull::ExistingTarget::Binding(key) = e.target() else {
                continue;
            };
            if only.is_some_and(|wanted| key.as_str().as_deref() != Some(wanted)) {
                continue;
            }
            for label in
                (candidates(&e).iter()).filter(|l| selected.is_none_or(|s| s.contains(l.as_str())))
            {
                if let Some(binding) = label.strip_prefix("bindings/")
                    && let Some(new) = offers.get(binding)
                {
                    alternatives
                        .entry(word(key))
                        .or_default()
                        .insert((new.clone(), binding.to_owned()));
                } else if let Some(loss) = omissions.get(label) {
                    let existing = loss
                        .existing()
                        .map(|entry| format!(" at {}", word(entry)))
                        .unwrap_or_default();
                    let reason = format!(
                        "{label} was omitted{existing}: {} ({})",
                        word(loss.message()),
                        word(loss.reason_code())
                    );
                    omitted
                        .entry(word(key))
                        .or_default()
                        .insert(text::visible(&reason).into_owned());
                }
            }
        }
    }
    let blocked = omitted.into_iter().map(|(key, reasons)| {
        let reasons: Vec<_> = reasons.into_iter().collect();
        let shown = crate::output::capped(&reasons, |n| format!("and {n} more"));
        format!("for bindings/{}, resolve the omitted target before adding the proposed replacement binding:\n    {}", text::visible(&key), shown.join("\n    "))
    });
    alternatives
        .into_iter()
        .filter_map(|(key, candidates)| {
            let old = doc
                .value()
                .at(&format!("{}/operation", label("bindings", &key)))?
                .as_str()?;
            let candidates: Vec<_> = candidates.into_iter().collect();
            Some(rename_hint(
                &pull,
                mode.written().then_some(doc),
                &key,
                &old,
                &candidates,
            ))
        })
        .chain(blocked)
        .collect()
}

/// A candidate is evidence for review. Adding a replacement and pruning
/// would discard this binding's edits and every other unmatched binding.
fn rename_hint(
    pull: &str,
    written: Option<&Document>,
    key: &str,
    old: &str,
    candidates: &[(String, String)],
) -> String {
    let old = json::quoted(old);
    let mut hint = format!("for bindings/{key}, the source may have renamed {old} to ");
    if let [(new, binding)] = candidates {
        hint.push_str(&format!("{} (bindings/{binding}).", json::quoted(new)));
    } else {
        let (shown, more) = crate::output::shown_items(candidates);
        hint.push_str("one of these operations:");
        for (operation, binding) in shown {
            hint.push_str(&format!(
                "\n    {} (bindings/{binding})",
                json::quoted(operation)
            ));
        }
        if more > 0 {
            hint.push_str(&format!("\n    and {more} more"));
        }
        hint.push_str("\n ");
    }
    if let Some(operations) = written.and_then(|doc| doc.value().get("operations"))
        && candidates
            .iter()
            .any(|(op, _)| operations.get(op).is_some())
    {
        hint.push_str(
            " Review any operation already added and its callers before reusing its name.",
        );
    }
    hint.push_str(&format!(" If you confirm a move, update the target in bindings/{key}/data to keep your edits. Add the new name to the aliases of {old} only if callers should use it and the name is free. Then run {pull} --check"));
    hint
}

pub(super) fn stored_prefix<'a>(doc: &'a Document, key: &str) -> Option<Cow<'a, str>> {
    doc.value()
        .get("sources")?
        .get(key)?
        .get(PULL_SETTINGS)?
        .get("prefix")?
        .as_str()
        .filter(|p| !p.is_empty())
}

/// A puller can report that changing the operation would affect other bindings.
/// The stored prefix separates the operations unless the shared key already
/// carries it, since the pull would then offer that same key.
fn shared_contract_hints(
    report: &PullReport,
    doc: &Document,
    source: &str,
    commands: &SourceCommands<'_>,
    notes: &mut Notes,
) -> bool {
    let prefix = stored_prefix(doc, source);
    let mut found = false;
    for entry in report.existing().into_iter().flatten() {
        if entry.status() != ExistingStatus::Unassessed
            || entry
                .reason_code()
                .and_then(|code| code.as_str())
                .as_deref()
                != Some("openbindings.openapi.operation-contract-shared")
        {
            continue;
        }
        let (map, key) = proposal::target(&entry);
        if map != "bindings" {
            continue;
        }
        let separates = prefix.as_deref().is_some_and(|prefix| {
            super::binding_operations(doc, source)
                .all(|(binding, operation)| binding != key || !operation.starts_with(prefix))
        });
        let (options, choice) = if separates {
            ("", "")
        } else {
            (" --prefix '<prefix>'", " with an unused prefix you choose")
        };
        found = true;
        notes.hint(format!(
            "to give bindings/{} its own operation, remove that binding in your editor and run {}{choice}",
            text::visible(&key),
            commands.pull(options),
        ));
    }
    found
}

/// An old binding on an unprefixed operation can keep a schema shared
/// between sources, or make its prefixed and unprefixed names ambiguous.
fn prefixed_binding_hints(
    doc: &Document,
    source: &str,
    report: &PullReport,
    schemas: &[String],
    contested: &Contested,
    reach: &mut Option<Reach>,
    commands: &SourceCommands<'_>,
) -> Vec<String> {
    let root = doc.value().view();
    let Some(prefix) = stored_prefix(doc, source) else {
        return vec![];
    };
    let mut corresponding: BTreeSet<_> = schemas.iter().cloned().collect();
    if !schemas.is_empty() {
        // A matching schema can be current even while its other name is ambiguous.
        corresponding.extend(
            report
                .existing()
                .into_iter()
                .flatten()
                .filter(|entry| entry.status() == ExistingStatus::Current)
                .filter_map(|entry| {
                    let openbindings_source_pull::ExistingTarget::Schema(key) = entry.target()
                    else {
                        return None;
                    };
                    key.as_str().map(Cow::into_owned)
                }),
        );
    }
    let old: Vec<_> = schemas
        .iter()
        .filter(|key| corresponding.contains(&format!("{prefix}{key}")))
        .map(|key| label("schemas", key))
        .collect();
    let mut ops: BTreeSet<_> = contested
        .split
        .iter()
        .filter(|(_, sources)| sources.contains(source))
        .map(|(op, _)| op.clone())
        .collect();
    if !old.is_empty() {
        if reach.is_none() {
            *reach = Reach::of(doc).ok();
        }
        if let Some(reach) = reach {
            ops.extend(
                reach
                    .operations(&old.iter().map(String::as_str).collect::<Vec<_>>())
                    .into_iter()
                    .map(|(op, _)| op),
            );
        }
    }
    if ops.is_empty() {
        return vec![];
    }
    let mut hints = Vec::new();
    for (binding, entry) in super::entries(root, "bindings") {
        if entry.get("source").and_then(JsonRef::as_str).as_deref() == Some(source)
            && entry
                .get("operation")
                .and_then(JsonRef::as_str)
                .is_some_and(|op| !op.starts_with(&*prefix) && ops.contains(&*op))
        {
            hints.push(format!("to use the prefixed schemas of source {}, remove bindings/{} in your editor and run {} to pull its prefixed binding",
                text::visible(source), text::visible(binding), commands.pull("")));
        }
    }
    hints
}

/// Attribute a conflicting entry to the sources whose bindings reach it.
fn shared_prefix_hints(
    doc: &Document,
    row: &Row,
    pull: &Pulled,
    reach: &mut Option<Reach>,
    notes: &mut Notes,
) -> Result<()> {
    let root = doc.value().view();
    let Some(prefix) = stored_prefix(doc, &row.key) else {
        return Ok(());
    };
    for loss in latest(pull)
        .omitted()
        .into_iter()
        .flatten()
        .filter(|loss| loss.status() == OmittedStatus::Conflict)
    {
        let Some(existing) = loss.existing().and_then(|s| s.as_str()) else {
            continue;
        };
        let Some((map, key)) = existing.split_once('/') else {
            continue;
        };
        let mut operations = BTreeSet::new();
        match map {
            "schemas" => {
                if reach.is_none() {
                    *reach = Some(Reach::of(doc)?);
                }
                operations.extend(
                    reach
                        .as_ref()
                        .unwrap()
                        .operations(&[&label(map, key)])
                        .into_iter()
                        .map(|(k, _)| k),
                );
            }
            "operations" => {
                operations.insert(key.to_owned());
            }
            "bindings" => {}
            _ => continue,
        }
        for (binding, entry) in super::entries(root, "bindings") {
            let Some(owner) = entry.get("source").and_then(JsonRef::as_str) else {
                continue;
            };
            if owner != row.key
                && stored_prefix(doc, &owner).as_deref() == Some(&*prefix)
                && ((map == "bindings" && binding == key)
                    || entry
                        .get("operation")
                        .and_then(JsonRef::as_str)
                        .is_some_and(|op| operations.contains(&*op)))
            {
                let mut keys = [row.key.as_str(), &*owner];
                keys.sort_unstable();
                notes.hint(format!("sources {} and {} both pull with the prefix {prefix}; use --prefix to give one of them another prefix",text::visible(keys[0]),text::visible(keys[1])));
            }
        }
    }
    Ok(())
}

#[derive(Default)]
struct Contest {
    sources: BTreeSet<String>,
    /// Sources with an actionable proposal for this label. A source that
    /// vouches for the current shape has no proposal to apply.
    apply: BTreeSet<String>,
}

impl Contest {
    fn warning(self, label: &str) -> String {
        let sources: Vec<_> = self.sources.into_iter().collect();
        let mut warning = match sources.as_slice() {
            [source] => format!("{label} is contested by another proposal of {source}"),
            _ => format!("{label} is contested by {}", sources.join(", ")),
        };
        if sources.len() == 1 {
            return format!("{warning}; make the change you choose in your editor");
        }
        let route = if label.starts_with("schemas/") {
            if self.apply.is_empty() {
                return warning;
            }
            self.apply.into_iter().collect::<Vec<_>>().join(" or ")
        } else {
            "one source".to_owned()
        };
        let stale = if sources.len() == 2 {
            "the other"
        } else {
            "each that differs"
        };
        warning.push_str(&format!(
            "; pull {route} with --apply={label}, which leaves {stale} stale"
        ));
        warning
    }
}

/// Each contested entry is warned of once, with every contesting source.
fn contests(rows: &[Row]) -> BTreeMap<String, Contest> {
    let mut contests: BTreeMap<_, Contest> = BTreeMap::new();
    for row in rows {
        let Some(p) = &row.pulled else { continue };
        for item in &p.proposals {
            if item.contested.is_empty()
                || matches!(p.kept.get(&item.label), Some(Comparison::Known(true)))
            {
                continue;
            }
            let contest = contests.entry(item.label.clone()).or_default();
            contest.sources.extend(item.contested.iter().cloned());
            if item.label.starts_with("schemas/") && !p.outside(&item.label) {
                contest.apply.insert(row.key.clone());
            }
        }
    }
    contests
}
fn details(p: &Pulled, mode: Mode) -> edit::Fields {
    let mut affected = Vec::new();
    let mut contested = Vec::new();
    let mut compatibility = Vec::new();
    let mut review = Vec::new();
    for item in &p.proposals {
        for a in &item.affected {
            let mut fields = vec![
                ("entry", Json::string(&item.label)),
                ("operation", Json::string(&a.operation)),
                ("bindings", strings(&a.bindings)),
                ("dependencies", strings(&a.dependencies)),
            ];
            if !a.aliases.is_empty() {
                fields.push(("aliases", strings(&a.aliases)));
            }
            if a.unbound.is_some() {
                fields.push(("bound", Json::Bool(false)));
            }
            affected.push(Json::Object(fields));
        }
        if !item.contested.is_empty() {
            contested.push(Json::Object(vec![
                ("entry", Json::string(&item.label)),
                ("sources", strings(&item.contested)),
            ]));
        }
        // Preserve the individual verdicts. A finding about the proposed
        // document can differ even when each edit alone was compatible.
        if let Some(hold) = &item.joint {
            let mut row = vec![("entry", Json::string(&item.label))];
            match hold {
                proposal::JointHold::Breaking(op) => {
                    row.push(("operation", Json::string(op)));
                    row.push(("reason", Json::string("breaking")));
                }
                proposal::JointHold::Output(op, verdict) => {
                    row.push(("operation", Json::string(op)));
                    row.push(("reason", Json::string(verdict_name(*verdict))));
                }
                proposal::JointHold::PreviewUnavailable => {
                    row.push(("reason", Json::string("preview-unavailable")));
                }
            }
            review.push(Json::Object(row));
        }
        for j in &item.compatibility {
            compatibility.push(Json::Object(vec![
                ("entry", Json::string(&item.label)),
                ("operation", Json::string(&j.operation)),
                ("checkedAs", strings(&j.checked_as)),
                ("verdict", Json::string(verdict_name(j.verdict))),
            ]));
        }
    }
    let dropped = p
        .dropped
        .iter()
        .map(|d| {
            Json::Object(vec![
                ("entry", Json::string(&d.entry)),
                ("pointer", Json::string(&d.pointer)),
                ("keyword", Json::string(&d.keyword)),
            ])
        })
        .collect();
    let differs = p.differs.iter().flatten().map(|d| {
        Json::Object(vec![
            ("entry", Json::string(&d.entry)),
            ("slots", strings(&d.slots)),
        ])
    });
    // The role's report, every token as returned, laid out as the report
    // lays out its own members (STYLE S12).
    // The added bindings this run wrote, by key, with those the pull made
    // again after --apply wrote (choice 79): with --add, the ones it named
    // and the ones their closure needs; for a check, which writes nothing,
    // none.
    let written: Vec<&str> = additions(p)
        .flat_map(Additions::bindings)
        .filter_map(|label| label.strip_prefix("bindings/"))
        .collect();
    let mut fields = vec![
        ("report", Json::Laid(p.report.value().value().clone())),
        ("appliedProposals", strings(&p.applied)),
        ("appliedAdditions", strings(written)),
        ("pruned", strings(&p.pruned)),
        ("affected", Json::Array(affected)),
        ("contested", Json::Array(contested)),
        ("compatibility", Json::Array(compatibility)),
        ("droppedAnnotations", Json::Array(dropped)),
        ("differs", Json::Array(differs.collect())),
    ];
    if let Some(note) = &p.supplement {
        fields.push((
            "supplementaryNotices",
            Json::Array(vec![Json::Laid(note.value().value().clone())]),
        ));
    }
    if !review.is_empty() {
        fields.push(("jointReview", Json::Array(review)));
    }
    if mode == Mode::Check {
        let passed: Vec<_> = p
            .report
            .existing()
            .into_iter()
            .flatten()
            .filter(|e| {
                binding_judged_parts_current(e)
                    && kept_match(p, e).is_none()
                    && keep_problem(p, e).is_none()
            })
            .map(|entry| format!("bindings/{}", proposal::target(&entry).1))
            .collect();
        if !passed.is_empty() {
            fields.push(("passedUnassessed", strings(passed)));
        }
        // An omitted item can be unnamed or appear in several conflicts.
        // Point to the exact row in the puller's report in either case.
        let mut outside = Vec::new();
        for (i, entry) in p.report.existing().into_iter().flatten().enumerate() {
            if p.outside_entry(&entry) {
                outside.push(format!("/report/existing/{i}"));
            }
        }
        for (i, (loss, meets)) in p
            .report
            .omitted()
            .into_iter()
            .flatten()
            .zip(&p.meets)
            .enumerate()
        {
            if loss.status() == OmittedStatus::Conflict && !meets {
                outside.push(format!("/report/omitted/{i}"));
            }
        }
        if !outside.is_empty() {
            fields.push(("outsideBindings", strings(outside)));
        }
    }
    for (member, missing_target) in [("missingTargets", true), ("unusableBindings", false)] {
        if missing_target && mode != Mode::Check {
            continue;
        }
        let problems: Vec<_> = p
            .keep_problems
            .iter()
            .filter(|(_, problem)| problem.missing_target() == missing_target)
            .map(|(entry, problem)| {
                Json::Object(vec![
                    ("entry", Json::string(entry)),
                    ("code", Json::string(&problem.code)),
                    ("message", Json::string(&problem.message)),
                ])
            })
            .collect();
        if !problems.is_empty() {
            fields.push((member, Json::Array(problems)));
        }
    }
    let kept: Vec<_> = kept_proposals(p)
        .map(|(label, matches)| {
            let mut fields = vec![("entry", Json::string(label))];
            fields.push(match matches {
                Comparison::Known(value) | Comparison::Observation(value) => {
                    ("matches", Json::Bool(*value))
                }
                Comparison::Unknown(reason) => ("reason", Json::string(reason)),
            });
            if let Comparison::Observation(true) = matches {
                fields.push(("note", Json::string("kept, not assessed")));
            }
            Json::Object(fields)
        })
        .collect();
    if !kept.is_empty() {
        fields.push(("kept", Json::Array(kept)));
    }
    if let Some(after) = &p.after {
        fields.push((
            "reportAfterApply",
            Json::Laid(after.report.value().value().clone()),
        ));
    }
    fields
}
/// The keep records still in force after any named proposals were applied.
fn kept_proposals(p: &Pulled) -> impl Iterator<Item = (&String, &Comparison)> {
    p.kept
        .iter()
        .filter(|(label, _)| !p.applied.contains(label))
}
pub(super) fn verdict_name(verdict: openbindings_schema_comparison::Verdict) -> &'static str {
    use openbindings_schema_comparison::Verdict;
    match verdict {
        Verdict::Compatible => "compatible",
        Verdict::Incompatible => "incompatible",
        Verdict::Indeterminate => "indeterminate",
    }
}
/// How a source was read: in full, or in part; through which delegate, if
/// one pulled it; and the kind's words for what may be missing, which follow
/// ob's after a colon (STYLE S4), or ob's own for files the description
/// refers to that the source does not hold.
pub(super) fn completeness(report: &PullReport, through: &str, sentence: Option<&str>) -> String {
    let Some(l) = report.limitation() else {
        if let Some(why) = sentence {
            return format!("inventory read{through}: {}", text::visible(why));
        }
        return format!("read in full{through}");
    };
    let message = word(l.message());
    let why = text::visible(sentence.unwrap_or(&message));
    format!("read in part{through}: {why}")
}
/// A prefixed pull still offers targets whose bindings were left out. A
/// preview leaves every target available, including any its plan selected.
fn remaining_operations(p: &Pulled, mode: Mode, doc: &Document) -> String {
    let report = if mode.written() { latest(p) } else { &p.report };
    let bindings = doc.value().get("bindings");
    let mut operations = BTreeSet::new();
    let mut offers = 0;
    let mut exact = report.exhaustive();
    for entry in report.added() {
        if mode.written()
            && bindings
                .and_then(|b| b.get(&word(entry.binding())))
                .is_some()
        {
            continue;
        }
        // A reused operation may have been found by an alias. Its stored
        // key does not tell us the key the source would give the new target.
        offers += 1;
        exact &= !entry.reused();
        operations.insert(word(entry.operation()));
    }
    let mut conflicts = BTreeSet::new();
    for loss in report.omitted().into_iter().flatten() {
        let item = loss.item().and_then(|item| item.as_str());
        let op = item
            .as_deref()
            .and_then(|item| item.strip_prefix("operations/"));
        if let Some(op) = op.filter(|_| loss.status() == OmittedStatus::Conflict) {
            conflicts.insert(op.to_owned());
        } else {
            exact = false;
        }
    }
    if exact {
        operations.extend(conflicts);
        match operations.len() {
            1 => " (1 operation and the schemas it needs)".into(),
            n => format!(" ({n} operations and the schemas they need)"),
        }
    } else {
        format!(
            " (this report has {} and {})",
            crate::documents::count(offers, "remaining binding addition"),
            crate::documents::count(conflicts.len(), "named operation conflict")
        )
    }
}

/// The additions of the pull and of a pull run again after applying.
fn additions(p: &Pulled) -> impl Iterator<Item = &Additions> {
    std::iter::once(&p.additions).chain(p.after.iter().map(|a| &a.additions))
}
/// Each addition the source offers, once, and whether this run makes it: what
/// --add left out of the pull is offered again by the pull run again after
/// applying, or is a conflict there.
fn added(p: &Pulled) -> Vec<(AddedEntry, bool)> {
    let chosen = |report: &PullReport, additions: &Additions| {
        let entries = report.added().map(|a| {
            let binding = format!("bindings/{}", word(a.binding()));
            let chosen = additions.chosen.contains(&binding);
            (a, chosen)
        });
        entries.collect::<Vec<_>>()
    };
    let mut entries = chosen(&p.report, &p.additions);
    if let Some(after) = &p.after {
        entries.retain(|(_, chosen)| *chosen);
        entries.extend(chosen(&after.report, &after.additions));
    }
    entries
}
fn counts(p: &Pulled, mode: Mode) -> [usize; 3] {
    additions(p).fold([0; 3], |mut sum, additions| {
        for (total, n) in sum.iter_mut().zip(additions.counts(mode == Mode::Check)) {
            *total += n;
        }
        sum
    })
}
/// A row of a source's entries: its status label and the entry it labels.
type Entry = (&'static str, String);
/// The width of the label column: three spaces past the longest label the
/// report prints (STYLE S8), and never narrower than the draft's reports
/// set it (J11, J16), three spaces past `would add` and `unmatched`.
fn label_width<'a>(entries: impl IntoIterator<Item = &'a Entry>) -> usize {
    entries
        .into_iter()
        .map(|(status, _)| status.chars().count() + 3)
        .fold(12, usize::max)
}
/// One row for each entry of the source, the same in every mode: what was
/// applied, pruned, then each existing entry by status, then each addition.
fn entries(
    p: &Pulled,
    mode: Mode,
    bare_apply: bool,
    selective_add: bool,
    selective: bool,
    explanation: &FindingExplanation,
    kept_observation: impl Fn(&ExistingEntry) -> Option<String>,
) -> Vec<Entry> {
    let mut rows = Vec::new();
    let existing: Vec<_> = p.report.existing().into_iter().flatten().collect();
    let mut grouped = Vec::new();
    let mut summaries = Vec::new();
    if !selective && let Some(note) = &p.supplement {
        rows.push((
            "notice",
            format!("{} ({})", word(note.message()), word(note.code())),
        ));
    }
    if mode == Mode::Check {
        for &code in explanation.counted_binding_notices {
            if let Some(notices) = counted_notices(&existing, code) {
                grouped.push(code);
                summaries.extend(notices);
            }
        }
    }

    for label in &p.applied {
        let verb = if mode.written() {
            "applied"
        } else {
            "would apply"
        };
        // The row keeps the kind's class and compat's verdict, so a change
        // --check labelled breaking is still labelled so once it is written.
        let prior = existing.iter().find(|entry| {
            let (map, key) = proposal::target(entry);
            format!("{map}/{key}") == *label
        });
        let detail = prior
            .map(|e| {
                let mut detail = what_changed(p, e, label);
                let proposal = p.proposals.iter().find(|q| &q.label == label);
                if let Some(judged) = judgment(e, proposal) {
                    detail.push_str(&format!(" ({judged})"));
                }
                detail
            })
            .unwrap_or_default();
        rows.push((verb, format!("{label}{detail}")));
        let after = p.after.as_ref().and_then(|after| {
            after.report.existing().into_iter().flatten().find(|entry| {
                let (map, key) = proposal::target(entry);
                format!("{map}/{key}") == *label
            })
        });
        if let Some(entry) = &after {
            entry_notices(
                &mut rows,
                entry.notices(),
                || proposal::target(entry),
                "notice after apply",
                &[],
            );
        }
        if let Some(entry) = prior {
            let repeated: std::collections::HashSet<_> = after
                .as_ref()
                .and_then(ExistingEntry::notices)
                .into_iter()
                .flatten()
                .map(|n| (word(n.code()), word(n.message())))
                .collect();
            entry_notices(
                &mut rows,
                entry.notices().map(|notices| {
                    notices.filter(|n| {
                        !n.code().as_str().as_deref().is_some_and(|code| {
                            explanation.obsolete_binding_notices.contains(&code)
                        }) && !repeated.contains(&(word(n.code()), word(n.message())))
                    })
                }),
                || proposal::target(entry),
                "notice",
                &[],
            );
        }
    }
    let mut current = 0usize;
    let mut hidden_with_notices = 0usize;
    for status in [
        ExistingStatus::Stale,
        ExistingStatus::Unmatched,
        ExistingStatus::Unassessed,
        ExistingStatus::Current,
    ] {
        // An item left out as a conflict is drift as a stale entry is, so it
        // has its row with them, before what is current.
        if status == ExistingStatus::Current {
            let omitted = latest(p).omitted().into_iter().flatten();
            for (i, (loss, differs)) in omitted.zip(&p.differs).enumerate() {
                if loss.status() == OmittedStatus::Conflict {
                    let slots = differs.as_ref().map_or(&[][..], |d| &d.slots);
                    let mut row = omission(&loss, slots);
                    // A check says which conflicts it counts apart, so a
                    // failing one is told from those that fail nothing
                    // (Decision panel 2026-12-02, item 68).
                    if mode == Mode::Check && p.meets.get(i) == Some(&false) {
                        row.push_str("; outside what the document binds");
                    }
                    rows.push(("conflict", row));
                }
            }
        }
        for entry in existing.iter().filter(|e| e.status() == status) {
            // Applied entries already have a row above. Their old notices
            // describe the binding before the change.
            let Some(row) = existing_entry(p, entry, mode, bare_apply, &kept_observation) else {
                continue;
            };
            if row.0 == "current" {
                current += 1;
            }
            if row.0 != "current" || current <= crate::output::SHOWN {
                let show_notice = !selective || row.0 == "pruned" || row.0 == "would prune";
                rows.push(row);
                if show_notice {
                    entry_notices(
                        &mut rows,
                        entry.notices(),
                        || proposal::target(entry),
                        "notice",
                        &grouped,
                    );
                }
            } else if !selective
                && entry.notices().is_some_and(|mut notices| {
                    notices.any(|notice| {
                        notice
                            .code()
                            .as_str()
                            .as_deref()
                            .is_none_or(|code| !grouped.contains(&code))
                    })
                })
            {
                hidden_with_notices += 1;
                if matches!(
                    entry.target(),
                    openbindings_source_pull::ExistingTarget::Source(_)
                ) {
                    // One source per report. Do not expand arbitrary provider
                    // notices or repeat the source key past the display cap.
                    rows.push((
                        "notice",
                        "Source notices are available with -F json".to_owned(),
                    ));
                }
            }
        }
    }
    if current > crate::output::SHOWN {
        let more = current - crate::output::SHOWN;
        let notices = if hidden_with_notices > 0 {
            format!(", including {hidden_with_notices} with notices")
        } else {
            String::new()
        };
        rows.push((
            "",
            format!("and {more} more current entries{notices}; -F json lists them all"),
        ));
    }
    rows.extend(summaries);
    let makes = if mode.written() { "added" } else { "would add" };
    let (selected, offers): (Vec<_>, Vec<_>) = added(p)
        .into_iter()
        .partition(|(_, chosen)| selective_add && *chosen);
    for (a, _) in selected {
        rows.push((makes, addition_label(&a)));
        added_notices(&mut rows, &a);
    }
    let schemas_at = rows.len();
    let more = offers.len().saturating_sub(crate::output::SHOWN);
    for (i, (a, chosen)) in offers.into_iter().enumerate() {
        if i < crate::output::SHOWN {
            rows.push((
                if chosen { makes } else { "a pull would add" },
                addition_label(&a),
            ));
            if chosen || !selective {
                added_notices(&mut rows, &a);
            }
        }
    }
    if more > 0 {
        rows.push((
            "",
            format!("and {more} more binding additions; -F json lists them all"),
        ));
    }
    // Every schema the pull writes is named, so nothing is applied unsaid:
    // in text the first of them on the row, which a description with
    // hundreds would otherwise make one line of thousands of characters,
    // and every one in JSON, as a capped warning does.
    let check = mode == Mode::Check;
    let schemas: Vec<String> = (additions(p).flat_map(|a| a.schemas(check)))
        .map(str::to_owned)
        .collect();
    let shown = crate::output::capped(&schemas, |n| {
        format!("and {n} more; -F json lists them all")
    });
    let schema_row = match shown.split_last() {
        Some((rest, first)) if shown.len() < schemas.len() => {
            format!("{} {rest}", first.join(", "))
        }
        Some(_) => schemas.join(", "),
        None => return rows,
    };
    let at = if selective_add {
        schemas_at
    } else {
        rows.len()
    };
    rows.insert(at, (makes, schema_row));
    rows
}
fn added_notices(rows: &mut Vec<Entry>, entry: &AddedEntry) {
    entry_notices(
        rows,
        entry.notices(),
        || ("bindings", word(entry.binding())),
        "notice",
        &[],
    );
}

fn addition_label(entry: &AddedEntry) -> String {
    let binding = word(entry.binding());
    let op = word(entry.operation());
    if entry.reused() {
        format!("bindings/{binding} (reused operations/{op})")
    } else {
        format!("operations/{op}, bindings/{binding}")
    }
}

/// List each distinct adapter message once, keeping its binding names underneath.
fn counted_notices(entries: &[ExistingEntry], code: &str) -> Option<Vec<Entry>> {
    let mut bindings = BTreeSet::new();
    let mut messages = Alike::default();
    for entry in entries {
        let Some(notices) = entry.notices() else {
            continue;
        };
        let openbindings_source_pull::ExistingTarget::Binding(key) = entry.target() else {
            continue;
        };
        for notice in notices.filter(|n| n.code().as_str().as_deref() == Some(code)) {
            let label = format!("bindings/{}", word(key));
            bindings.insert(label.clone());
            messages.add(word(notice.message()), label);
        }
    }
    if bindings.len() < 2 {
        return None;
    }
    let mut rows = vec![("notice", format!("{} bindings ({code})", bindings.len()))];
    for (message, labels) in messages.0 {
        rows.push(("", message));
        let shown =
            crate::output::capped(&labels, |n| format!("and {n} more; -F json lists them all"));
        rows.extend(shown.iter().map(|label| ("", format!("  {label}"))));
    }
    Some(rows)
}
/// Keep notices with their source and entry, in the puller's words and order.
fn entry_notices(
    rows: &mut Vec<Entry>,
    notices: Option<impl Iterator<Item = openbindings_source_pull::PullNotice>>,
    target: impl FnOnce() -> (&'static str, String),
    label: &'static str,
    counted: &[&str],
) {
    let Some(notices) = notices else { return };
    let (map, key) = target();
    for notice in notices {
        let code = word(notice.code());
        if map == "bindings" && counted.contains(&code.as_str()) {
            continue;
        }
        let message = word(notice.message());
        rows.push((label, format!("{map}/{key}: {message} ({code})")));
    }
}
/// What a proposal changes: the kind's message for the entry when it gives
/// one, otherwise what ob reads from the two values (describe).
fn what_changed(p: &Pulled, e: &ExistingEntry, label: &str) -> String {
    if let Some(message) = e.message() {
        return format!(": {}", word(message));
    }
    p.proposals
        .iter()
        .find(|q| q.label == label)
        .map(|q| format!(": {}", q.carries))
        .unwrap_or_default()
}
/// Each entry is named by its label, `<map>/<key>`, the name --apply takes.
fn existing_entry(
    p: &Pulled,
    e: &ExistingEntry,
    mode: Mode,
    bare_apply: bool,
    kept_observation: impl FnOnce(&ExistingEntry) -> Option<String>,
) -> Option<Entry> {
    let (map, key) = proposal::target(e);
    let label = format!("{map}/{key}");
    if p.applied.contains(&label) {
        return None;
    }
    if p.pruned.contains(&key) && map == "bindings" {
        let verb = if mode.written() {
            "pruned"
        } else {
            "would prune"
        };
        return Some((verb, label));
    }
    if e.status() == ExistingStatus::Current && keep_problem(p, e).is_none() {
        return Some(("current", label));
    }
    let proposal = p.proposals.iter().find(|p| p.label == label);
    let kept = p.kept.get(&label);
    let change = if matches!(kept, Some(Comparison::Observation(true)))
        && let Some(message) = kept_observation(e)
    {
        format!(": {}", text::visible(&message))
    } else {
        what_changed(p, e, &label)
    };
    let mut detail = format!("{label}{change}");
    if let Some(judged) = judgment(e, proposal) {
        detail.push_str(&format!(" (proposal, {judged}"));
        for note in proposal.map(ProposalEdit::notes).unwrap_or_default() {
            detail.push_str("; ");
            detail.push_str(&note);
        }
        // A source entry's proposal waits for its own --apply=<entry>
        // whatever its class, and its row says so (choice 79).
        if let Some((Risk::Source { .. }, _)) = proposal.and_then(ProposalEdit::held) {
            detail.push_str(&format!("; only --apply={label} applies it"));
        }
        detail.push(')');
    }
    if mode == Mode::Check && p.outside(&label) {
        detail.push_str("; outside what the document binds");
    }
    if let Some(code) = e.reason_code()
        && matches!(
            e.status(),
            ExistingStatus::Unassessed | ExistingStatus::Unmatched
        )
    {
        detail.push_str(&format!(" ({})", word(code)));
    }
    if let Some(problem) = p.keep_problems.get(&label) {
        if e.reason_code().and_then(|code| code.as_str()).as_deref() != Some(&problem.code)
            && !e
                .notices()
                .into_iter()
                .flatten()
                .any(|n| n.code().as_str().as_deref() == Some(&problem.code))
        {
            detail.push_str(&format!("; {} ({})", problem.message, problem.code));
        }
        if !problem.missing_target() {
            return Some(("unusable", detail));
        }
    } else if mode == Mode::Check && binding_judged_parts_current(e) && !p.kept.contains_key(&label)
    {
        detail.push_str("; check passes for this binding");
    }
    let Some(matches) = kept else {
        return Some((e.status().as_str(), detail));
    };
    let status = match matches {
        Comparison::Observation(true) => return Some(("kept, not assessed", detail)),
        Comparison::Observation(false) => {
            detail.push_str("; the pull's observation differs from the one kept");
            return Some(("stale", detail));
        }
        Comparison::Known(true) => {
            detail.push_str("; the proposal matches the one kept");
            "kept"
        }
        Comparison::Known(false) => {
            let noun = if map == "bindings" {
                "binding"
            } else {
                "schema"
            };
            detail.push_str(&format!(
                "; the source proposes something else since the {noun} was kept"
            ));
            "stale"
        }
        Comparison::Unknown(reason) => {
            detail.push_str(&format!("; no verdict on the kept proposal: {reason}"));
            "no verdict"
        }
    };
    let status = match (bare_apply, mode) {
        (true, Mode::Dry) => "would leave as kept",
        (true, _) => "left as kept",
        _ => status,
    };
    Some((status, detail))
}
/// The kind's class for a proposal and, when ob compat's profile finds an
/// operation it changes incompatible, that verdict beside it, so the two
/// scales never seem to disagree unsaid. The verdict compares the
/// operation as proposed with the operation as the document holds it, not
/// with any shared contract, and says so: `breaking; compat: incompatible
/// with the current getTask`. A removal --apply leaves the proposal for is
/// named where the kind's message stands in place of ob's words for it.
fn judgment(e: &ExistingEntry, proposal: Option<&ProposalEdit>) -> Option<String> {
    let mut judged = e.change()?.as_str().to_owned();
    let incompatible: Vec<String> = proposal
        .map(ProposalEdit::incompatible)
        .unwrap_or_default()
        .into_iter()
        .map(str::to_owned)
        .collect();
    if !incompatible.is_empty() {
        judged.push_str(&format!(
            "; compat: incompatible with the current {}",
            series(&incompatible)
        ));
    }
    if let Some(proposal) = proposal {
        match &proposal.joint {
            Some(proposal::JointHold::Breaking(op)) => judged.push_str(&format!(
                "; a source classifies this change affecting {}'s output as breaking",
                text::visible(op)
            )),
            Some(proposal::JointHold::Output(op, verdict)) => judged.push_str(&format!(
                "; resulting output compatibility for {} is {}",
                text::visible(op),
                verdict_name(*verdict)
            )),
            Some(proposal::JointHold::PreviewUnavailable) => {
                judged.push_str("; resulting output compatibility could not be assessed")
            }
            None => {}
        }
        let uncertain: Vec<_> = proposal
            .unverified_outputs()
            .map(|a| a.operation.clone())
            .collect();
        if !uncertain.is_empty() {
            judged.push_str(&format!(
                "; output compatibility is indeterminate for {}",
                series(&uncertain)
            ));
            if proposal.unverified_outputs().any(|a| a.drops_unique_items) {
                judged.push_str(". The proposal drops the uniqueness rule. Check whether callers could receive duplicate items");
            } else {
                judged.push_str(". The comparison could not establish that the new output satisfies the current contract");
            }
        }
    }
    if e.message().is_some()
        && let Some((Risk::Removes(slots), operations)) = proposal.and_then(ProposalEdit::held)
    {
        judged.push_str(&format!(
            "; removes {}'s {}",
            series(&operations),
            slots.join(" and ")
        ));
    }
    Some(judged)
}

/// The counts the closing line gives, summed over every source of the run.
#[derive(Default)]
struct Totals {
    added: [usize; 3],
    applied: usize,
    /// Applied proposals the kind judges breaking, and those it judges
    /// dangerous.
    breaking: usize,
    dangerous: usize,
    pruned: usize,
    /// Proposals not applied.
    left: usize,
    stale: usize,
    kept_bindings: usize,
    kept_schemas: usize,
    matched_observations: usize,
    kept_without_verdict: usize,
    kept_schema_without_verdict: bool,
    cleared: usize,
    unmatched: usize,
    /// Whether an unmatched entry is something other than a binding.
    unmatched_other: bool,
    unassessed: usize,
    missing_targets: usize,
    unusable: usize,
    conflicts: usize,
    /// For a check, the conflicts outside what the document binds, which
    /// fail nothing and are counted apart.
    outside: usize,
    outside_schemas: usize,
    /// What the pulls could not represent, conflicts apart.
    omitted: usize,
    /// Sources read, and sources skipped.
    read: usize,
    skipped: usize,
}
impl Totals {
    fn count_kept(&mut self, schema: bool) {
        if schema {
            self.kept_schemas += 1;
        } else {
            self.kept_bindings += 1;
        }
    }

    fn add(&mut self, p: &Pulled, mode: Mode, bare_apply: bool) {
        self.read += 1;
        for (total, n) in self.added.iter_mut().zip(counts(p, mode)) {
            *total += n;
        }
        self.applied += p.applied.len();
        for q in &p.proposals {
            if p.applied.contains(&q.label) {
                match q.change {
                    Some(Change::Breaking) => self.breaking += 1,
                    Some(Change::Dangerous) => self.dangerous += 1,
                    _ => {}
                }
            }
        }
        self.pruned += p.pruned.len();
        let mut kept = 0;
        for (label, matches) in kept_proposals(p) {
            if (mode != Mode::Check || !p.outside(label))
                && !matches!(matches, Comparison::Observation(_))
                && (bare_apply || matches!(matches, Comparison::Known(true)))
            {
                self.count_kept(label.starts_with("schemas/"));
                kept += 1;
            }
        }
        self.left += p.proposals.len() - p.applied.len() - kept;
        self.outside_schemas += p.outside_schemas.len();
        for e in p.report.existing().into_iter().flatten() {
            let (map, key) = proposal::target(&e);
            if let Some(problem) = keep_problem(p, &e) {
                if !problem.missing_target() {
                    if !p.pruned.contains(&key) && !p.applied.contains(&format!("bindings/{key}")) {
                        self.unusable += 1;
                    }
                    continue;
                }
                if mode == Mode::Check
                    && matches!(
                        e.status(),
                        ExistingStatus::Current | ExistingStatus::Unassessed
                    )
                {
                    self.missing_targets += 1;
                    continue;
                }
            }
            match e.status() {
                ExistingStatus::Stale
                    if mode == Mode::Check
                        && map == "schemas"
                        && p.outside_schemas.contains(&key) => {}
                ExistingStatus::Stale => match super::kept_match(p, &e) {
                    Some(Comparison::Known(true)) => {}
                    Some(Comparison::Unknown(_)) => {
                        self.kept_without_verdict += 1;
                        self.kept_schema_without_verdict |= map == "schemas";
                    }
                    _ => self.stale += 1,
                },
                ExistingStatus::Unmatched if !(map == "bindings" && p.pruned.contains(&key)) => {
                    self.unmatched += 1;
                    self.unmatched_other |= map != "bindings";
                }
                ExistingStatus::Unassessed => match super::kept_match(p, &e) {
                    Some(Comparison::Observation(true)) => {
                        self.matched_observations += 1;
                        self.count_kept(map == "schemas");
                    }
                    Some(Comparison::Observation(false)) => self.stale += 1,
                    _ => self.unassessed += 1,
                },
                _ => {}
            }
        }
        for (i, loss) in latest(p).omitted().into_iter().flatten().enumerate() {
            if loss.status() != OmittedStatus::Conflict {
                self.omitted += 1;
            } else if mode == Mode::Check && p.meets.get(i) == Some(&false) {
                self.outside += 1;
            } else {
                self.conflicts += 1;
            }
        }
    }
    /// The line that closes the report (STYLE S7): what was written, or
    /// would be, then what is left and what the pulls could not represent,
    /// so nothing left is hidden behind a "no change". What a bare --apply leaves it held back, shared or
    /// contested, for --apply=<entry>. A check says what it found and what a
    /// pull would add.
    fn line(&self, mode: Mode, bare_apply: bool) -> String {
        let count = crate::documents::count;
        let kept = self.kept_bindings + self.kept_schemas;
        let mut left = Vec::new();
        if mode != Mode::Check && self.left > 0 {
            let why = match self.left {
                _ if bare_apply => "for --apply=<entry>",
                1 => "as it is",
                _ => "as they are",
            };
            left.push(format!("{} left {why}", count(self.left, "proposal")));
        }
        let entries = |n: usize, what: &str| {
            format!("{n} {what} {}", if n == 1 { "entry" } else { "entries" })
        };
        let mut found = Vec::new();
        if self.unusable > 0 {
            let unusable = count(self.unusable, "unusable binding");
            if mode == Mode::Check {
                found.push(unusable);
            } else {
                left.push(format!("{unusable} left"));
            }
        }
        if mode == Mode::Check && self.stale > 0 {
            found.push(entries(self.stale, "stale"));
        }
        if mode == Mode::Check && self.missing_targets > 0 {
            found.push(format!(
                "{} with a missing target",
                count(self.missing_targets, "binding")
            ));
        }
        let unmatched = (self.unmatched > 0).then(|| {
            if self.unmatched_other {
                entries(self.unmatched, "unmatched")
            } else {
                count(self.unmatched, "unmatched binding")
            }
        });
        let unassessed = (self.unassessed > 0).then(|| entries(self.unassessed, "unassessed"));
        let conflicts = (self.conflicts > 0).then(|| count(self.conflicts, "conflict"));
        if mode == Mode::Check {
            if self.kept_without_verdict > 0 {
                let noun = if self.kept_schema_without_verdict {
                    "kept entry"
                } else {
                    "kept binding"
                };
                found.push(format!(
                    "{} without a verdict",
                    count(self.kept_without_verdict, noun)
                ));
            }
            found.extend(unmatched.into_iter().chain(unassessed).chain(conflicts));
        } else {
            left.extend(unmatched.map(|u| format!("{u} left")));
            left.extend(unassessed.map(|u| {
                let were = if self.unassessed == 1 {
                    "it was"
                } else {
                    "they were"
                };
                format!("{u} left as {were}")
            }));
            left.extend(conflicts.map(|c| format!("{c} left out")));
        }
        let additions = counts_text(self.added);
        let mut parts = Vec::new();
        match mode {
            Mode::Check => {
                // A check that read no source found nothing out (STYLE S7).
                parts.push(if self.read == 0 {
                    "checked nothing".to_owned()
                } else if found.is_empty() && kept > 0 {
                    // A matching proposal or observation can still carry a conflict notice.
                    let mut matched = Vec::new();
                    if self.matched_observations > 0 {
                        matched.push(count(self.matched_observations, "saved observation"));
                    }
                    if kept > self.matched_observations {
                        matched.push(count(kept - self.matched_observations, "saved proposal"));
                    }
                    format!("{} matched", series(&matched))
                } else if found.is_empty() {
                    "found nothing stale, unmatched or in conflict".to_owned()
                } else {
                    format!("found {}", series(&found))
                });
                if !additions.is_empty() {
                    parts.push(format!("a pull would add {}", series(&additions)));
                }
                if self.outside_schemas > 0 {
                    parts.push(format!(
                        "{} outside what the document binds",
                        count(self.outside_schemas, "stale schema")
                    ));
                }
                if self.outside > 0 {
                    parts.push(format!(
                        "{} outside what the document binds",
                        count(self.outside, "conflict")
                    ));
                }
            }
            _ => {
                // A dry run's line says what the pull would do (STYLE S10).
                let tense = Tense::of(!mode.written());
                if !additions.is_empty() {
                    parts.push(format!("{} {}", tense.verb(ADD), series(&additions)));
                }
                if self.applied > 0 {
                    let mut applied =
                        format!("{} {}", tense.verb(APPLY), count(self.applied, "proposal"));
                    let classes: Vec<_> =
                        [(self.breaking, "breaking"), (self.dangerous, "dangerous")]
                            .into_iter()
                            .filter(|(n, _)| *n > 0)
                            .map(|(n, class)| format!("{n} {class}"))
                            .collect();
                    if !classes.is_empty() {
                        applied.push_str(&format!(" ({})", classes.join(", ")));
                    }
                    parts.push(applied);
                }
                if self.pruned > 0 {
                    parts.push(format!(
                        "{} {}",
                        tense.verb(PRUNE),
                        count(self.pruned, "binding")
                    ));
                }
                if parts.is_empty() && kept == 0 && self.cleared == 0 {
                    parts.push("no change".into());
                }
                parts.extend(left);
            }
        }
        if kept > 0 {
            parts.push(if bare_apply {
                let verb = Tense::of(!mode.written()).verb(("leave", "left"));
                let kinds: Vec<_> = [
                    (self.kept_bindings, "binding"),
                    (self.kept_schemas, "schema"),
                ]
                .into_iter()
                .filter(|(n, _)| *n > 0)
                .map(|(n, noun)| count(n, noun))
                .collect();
                format!("{verb} {} as kept", series(&kinds))
            } else {
                entries(kept, "kept")
            });
        }
        if self.cleared > 0 {
            let tense = Tense::of(!mode.written());
            parts.push(format!(
                "{} {}",
                tense.verb(("clear", "cleared")),
                count(self.cleared, "kept record")
            ));
        }
        if self.omitted > 0 {
            parts.push(format!("{} omitted", self.omitted));
        }
        if self.skipped > 0 {
            parts.push(format!("{} skipped", count(self.skipped, "source")));
        }
        parts.join("; ")
    }
}

/// The next steps a run leaves, each one hint with its whole command
/// (STYLE S6), for every source it applies to: each proposal that a conflict
/// waits on or that a plain --apply leaves, what else settles a conflict, the
/// additions a pull would apply, what settles a contested schema, the other
/// proposals left, the unmatched bindings left, and, after a --check that
/// found nothing, what it compared.
#[derive(Default)]
struct Steps {
    /// Each source read, with every source that contests a proposal of its.
    read: Vec<(String, BTreeSet<String>)>,
    named: Vec<Named>,
    /// Whether a conflict is over an operation the author settles in the
    /// editor.
    operation: bool,
    /// Each source with such conflicts, and whether more than one schema of
    /// what it offers is in them.
    offered: Vec<(String, bool)>,
    additions: Vec<String>,
    contested: Contested,
    /// Whether a plain --apply would leave a kept proposal or one named in a dry run.
    held_back: bool,
    /// A bulk command must preserve the set of sources that made an
    /// output hold necessary, even when one has no eligible changes.
    joint_review: bool,
    reviewed: Vec<usize>,
    proposals: Vec<String>,
    prune: Vec<String>,
    prune_count: usize,
    compared: Vec<String>,
    passed: Vec<String>,
    repair_refresh: Vec<String>,
    /// Whether a pull that writes says how to take the description at a
    /// source's location (ob source pull's own run).
    refresh: bool,
}
/// A proposal whose own `--apply=<entry>` is a next step: one a conflict
/// waits on, one a plain --apply leaves, or both, which is one step.
struct Named {
    source: String,
    entry: String,
    /// Why a plain --apply leaves it, and the operations others rely on, for
    /// one it leaves.
    held: Option<(Risk, Vec<String>)>,
    /// The items left out until it is applied.
    waiting: Vec<String>,
}
impl Named {
    /// What its command does, said after the command.
    fn does(&self) -> String {
        let waiting = few(&self.waiting);
        let need = if self.waiting.len() == 1 {
            "needs"
        } else {
            "need"
        };
        match &self.held {
            None => format!(
                "applies the proposal {waiting} {need}; run a second pull for any additions (plain --apply applies eligible proposals and additions in one run)"
            ),
            Some((risk, operations)) => {
                let change = risk.does(operations);
                if self.waiting.is_empty() {
                    change
                } else {
                    format!(
                        "{change}, which {waiting} {need}; run a second pull for any additions (plain --apply applies eligible proposals and additions in one run)"
                    )
                }
            }
        }
    }
}
/// The contested schemas, and what settles them.
#[derive(Default)]
struct Contested {
    /// Each as a label.
    schemas: Vec<String>,
    /// Every source that contests one.
    sources: BTreeSet<String>,
    /// Each operation that reaches one and is bound through two or more of
    /// the sources that contest it: under names of their own it can hold the
    /// schema of only one.
    split: BTreeMap<String, BTreeSet<String>>,
    offered: BTreeSet<String>,
    has_prefix: bool,
}
impl Contested {
    fn find(
        rows: &[Row],
        contests: &BTreeMap<String, Contest>,
        doc: &Document,
        mode: Mode,
    ) -> Self {
        let mut found = Self::default();
        let pulls = || {
            rows.iter()
                .filter_map(|row| Some((row, row.pulled.as_ref()?)))
        };
        let contested: Vec<_> = pulls()
            .flat_map(|(_, p)| &p.proposals)
            .filter(|item| !item.contested.is_empty() && item.label.starts_with("schemas/"))
            .filter_map(|item| Some((item, &contests.get(&item.label)?.sources)))
            .collect();
        if contested.is_empty() {
            return found;
        }
        // A preview includes proposed bindings in its plan. Distinguish
        // those additions from the bindings already stored.
        let mut offered = BTreeMap::<_, Vec<_>>::new();
        let mut planned = BTreeSet::new();
        if !mode.written() {
            for (row, pull) in pulls() {
                for entry in pull.report.added().filter(|entry| entry.reused()) {
                    let binding = word(entry.binding());
                    if mode == Mode::Dry
                        && pull
                            .additions
                            .chosen
                            .contains(&format!("bindings/{binding}"))
                    {
                        planned.insert(binding.clone());
                    }
                    offered
                        .entry(word(entry.operation()))
                        .or_default()
                        .push((row.key.as_str(), binding));
                }
            }
        }
        let mut bound: BTreeMap<String, BTreeSet<Cow<'_, str>>> = BTreeMap::new();
        for (key, binding) in super::entries(doc.value().view(), "bindings") {
            if planned.contains(key) {
                continue;
            }
            let field = |name: &str| binding.get(name).and_then(JsonRef::as_str);
            if let (Some(operation), Some(source)) = (field("operation"), field("source")) {
                bound
                    .entry(operation.into_owned())
                    .or_default()
                    .insert(source);
            }
        }
        for (item, sources) in contested {
            if !found.schemas.contains(&item.label) {
                found.schemas.push(item.label.clone());
            }
            found.sources.extend(sources.iter().cloned());
            for operation in item.affected.iter().map(|a| &a.operation) {
                for (source, binding) in offered.get(operation).into_iter().flatten() {
                    if sources.contains(*source) {
                        found.offered.insert(format!(
                            "bindings/{binding} would reuse operations/{operation}"
                        ));
                    }
                }
                let through = bound.get(operation).into_iter().flatten();
                let contesting = through.filter(|source| sources.contains(&***source));
                if contesting.clone().count() > 1 {
                    found
                        .split
                        .entry(operation.clone())
                        .or_default()
                        .extend(contesting.map(|s| (**s).to_owned()));
                }
            }
        }
        found.has_prefix = found
            .sources
            .iter()
            .any(|s| stored_prefix(doc, s).is_some());
        found
    }
    /// A pull of one source takes its shape of a contested schema and leaves
    /// the others stale; under names of their own, every source's shape stays distinct
    /// (choice 77, item 23; choice 78).
    fn hint(&self) -> Option<String> {
        if self.schemas.is_empty() {
            return None;
        }
        let mut split = String::new();
        if !self.split.is_empty() {
            let operations: Vec<_> = self.split.keys().cloned().collect();
            let bind = if self.sources.len() == 2 {
                "both"
            } else {
                "several sources"
            };
            split = format!(", and split {}, which {bind} bind", few(&operations));
            if !self.has_prefix {
                split.push_str(
                    ". Use --prefix when first pulling a source to keep its names separate",
                );
            }
        }
        if !self.offered.is_empty() {
            split.push_str(&format!(
                ". Offered additions: {}",
                few(&self.offered.iter().cloned().collect::<Vec<_>>())
            ));
        }
        Some(format!(
            "to settle {}, give each source's schema a name of its own in your editor{split}",
            few(&self.schemas)
        ))
    }
}
/// Items as a sentence lists them, the first three and how many more.
pub(super) fn few(items: &[String]) -> String {
    const FEW: usize = 3;
    let mut shown: Vec<String> = items.iter().take(FEW).cloned().collect();
    if items.len() > FEW {
        shown.push(format!("{} more", items.len() - FEW));
    }
    series(&shown)
}
impl Steps {
    fn named(&mut self, source: &str, entry: &str) -> &mut Named {
        let found = self
            .named
            .iter()
            .position(|n| n.source == source && n.entry == entry);
        let index = found.unwrap_or_else(|| {
            self.named.push(Named {
                source: source.to_owned(),
                entry: entry.to_owned(),
                held: None,
                waiting: vec![],
            });
            self.named.len() - 1
        });
        &mut self.named[index]
    }
    fn collect(
        &mut self,
        doc: &Document,
        row: &Row,
        p: &Pulled,
        m: &ArgMatches,
        mode: Mode,
        has_bundle: bool,
    ) {
        let key = row.key.clone();
        let applying = many(m, "apply");
        // A plain pull applies its additions; one that names some with --add
        // leaves the rest, and a check applies none.
        let unwritten = added(p).iter().any(|(_, chosen)| !chosen);
        let offered = p.report.added().len() > 0;
        if (mode == Mode::Check && offered) || (mode == Mode::Applied && unwritten) {
            self.additions.push(key.clone());
        }
        for loss in latest(p).omitted().into_iter().flatten() {
            if loss.status() == OmittedStatus::Conflict {
                self.conflict(row, p, &loss);
            }
        }
        // A plain --apply leaves a proposal it holds back (choices 59, 74,
        // 75 and 77); each gets its own --apply=<entry>, and the hint for
        // --apply then speaks of the other proposals.
        if !p.proposals.is_empty() {
            self.reviewed.push(self.read.len());
        }
        let mut left = false;
        for item in &p.proposals {
            if !item.contested.is_empty() {
                continue;
            }
            self.joint_review |= item.joint.is_some();
            if p.outside(&item.label) && item.joint.is_none() {
                self.held_back |= p.kept.contains_key(&item.label) || item.held().is_some();
                continue;
            }
            if p.applied.contains(&item.label) {
                self.held_back |= mode == Mode::Dry
                    && (p.kept.contains_key(&item.label) || item.held().is_some());
                continue;
            }
            let kept = p.kept.contains_key(&item.label);
            self.held_back |= kept;
            if let Some(held) = item.held() {
                self.named(&key, &item.label).held = Some(held);
            } else if !kept {
                left = true;
            }
        }
        if left && !applying.contains(&"") {
            self.proposals.push(key.clone());
        }
        let remaining = unmatched(p).count();
        if !flag(m, "prune") && remaining > 0 && can_prune(latest(p), doc) {
            self.prune.push(key.clone());
            self.prune_count += remaining;
        }
        let contesting = p.proposals.iter().flat_map(|q| q.contested.iter().cloned());
        self.read.push((key, contesting.collect()));
        // A check that passes says what it compared: the source data the
        // document holds, in the form the kind titles, the title quoted as
        // the form's name so no capitalized phrase of the kind's runs inside
        // ob's sentence. Then, in the same hint (one per next step), the way
        // to learn whether data the document does not hold changes the
        // source: a re-add's dry run, which compares the whole entry, where
        // the check compares only what the bindings rest on, so a server
        // that moved passes it (panel g16, Opus 2). Whether the data follows
        // the service or holds a copy is the kind's to say, and the Kind
        // Descriptor says it only in words, so the route is a purpose the
        // reader takes or leaves. The kind can use the stored source data to
        // give the command. Otherwise <data> stands for the data.
        // The hint is the re-add's, so it is given
        // only where ob source add can run, for a kind whose check this ob
        // runs (e2e8-ci F3).
        if mode == Mode::Check && super::verdict(p) == Status::Done && p.re_add {
            let mut what = format!(
                "the check compared {}'s bindings with the source data the document holds",
                text::visible(&row.key)
            );
            if let Some(form) = &p.form {
                what.push_str(&format!(
                    ", in the kind's form {}",
                    json::quoted(&form.title)
                ));
            }
            let commands = SourceCommands {
                keep_context: p.keep_context.as_ref(),
                ..SourceCommands::new(one(m, "obi"), &row.key)
            };
            let mut hints = row
                .explain(SourceFinding::ReAdd { check: true }, &commands)
                .hints;
            if hints.is_empty() {
                let add = commands.readd(&format!(
                    " --kind {} --replace --data '<data>' --dry-run",
                    text::shell(&row.kind)
                ));
                hints.push(format!("to see whether other data, such as a newer copy of a description, changes the source, re-add it with --dry-run:\n    {add}{}", commands.readd_note()));
            }
            self.passed.push(text::visible(&row.key).into_owned());
            self.compared.push(format!("{what}; {}", hints.join("\n")));
        }
        // The bundle advice already gives the replacement command when
        // missing files are what the pull needs.
        if mode != Mode::Check && self.refresh && p.re_add && !has_bundle {
            let commands = SourceCommands {
                keep_context: p.keep_context.as_ref(),
                ..SourceCommands::new(one(m, "obi"), &row.key)
            };
            self.compared.extend(
                row.explain(SourceFinding::ReAdd { check: false }, &commands)
                    .hints,
            );
        }
    }
    /// The remedy for a conflict, as the pull page lists them (item 27). When
    /// a proposal of the same pull writes what the item conflicts with,
    /// applying it lets the same run pull again, which adds the item or names
    /// the next entry it meets: the conflict names one. An operation the
    /// item's identifiers identify is the author's to settle in the editor:
    /// the same operation takes the source's schemas, and the pull then
    /// reuses it; one that is not the source's takes another key. A binding
    /// written by hand is never offered, since it would claim a realization
    /// the schemas contradict (§5.3). Otherwise what the item meets, a
    /// schema, another operation's schema or an identifier's place, is the
    /// author's to change. Either way the report's offered member shows the
    /// source's, as offered.
    fn conflict(&mut self, row: &Row, p: &Pulled, loss: &openbindings_source_pull::OmittedEntry) {
        if let Some(proposal) = p.proposals.iter().find(|q| super::resolves(loss, q)) {
            if !p.outside(&proposal.label)
                && proposal.contested.is_empty()
                && !p.applied.contains(&proposal.label)
            {
                let item = loss.item().map_or_else(|| "it".into(), word);
                let item = text::visible(&item).into_owned();
                let waiting = &mut self.named(&row.key, &proposal.label).waiting;
                if !waiting.contains(&item) {
                    waiting.push(item);
                }
            }
            return;
        }
        let existing = loss.existing().map(word).unwrap_or_default();
        let operation = existing
            .strip_prefix("operations/")
            .is_some_and(|key| !key.contains('/'));
        self.operation |= operation;
        match self.offered.iter_mut().find(|(key, _)| *key == row.key) {
            Some((_, several)) => *several = true,
            None => self.offered.push((row.key.clone(), operation)),
        }
    }
    /// The sources a plain --apply is hinted for: each with a proposal it
    /// would apply, and each that contests a proposal of one of them, so the
    /// command leaves what this run left and takes no side (the pull page).
    fn apply_to(&self) -> Vec<String> {
        // Preserve providers of held proposals and any contesting sources.
        // Do not widen a proposal hint to unrelated additions-only sources.
        let mut named: BTreeSet<&str> = self.proposals.iter().map(String::as_str).collect();
        if self.joint_review {
            named.extend(
                self.reviewed
                    .iter()
                    .map(|&index| self.read[index].0.as_str()),
            );
        }
        let mut pending: Vec<&str> = named.iter().copied().collect();
        while let Some(key) = pending.pop() {
            let contesting = self.read.iter().filter(|(read, _)| read == key);
            for other in contesting.flat_map(|(_, sources)| sources) {
                if named.insert(other) {
                    pending.push(other);
                }
            }
        }
        let read = self.read.iter().map(|(key, _)| key);
        read.filter(|key| named.contains(key.as_str()))
            .cloned()
            .collect()
    }
    fn write(self, notes: &mut Notes, m: &ArgMatches, replacement_preview: bool) {
        let doc = hint_document(one(m, "obi"));
        let command = |keys: &[String], option: &str| {
            let mut c = format!("ob source pull {doc}");
            for key in keys {
                c.push(' ');
                c.push_str(&text::shell(key));
            }
            if !option.is_empty() {
                c.push(' ');
                c.push_str(option);
            }
            c
        };
        // Until a previewed replacement is written, pull reads the old copy.
        let first = if replacement_preview {
            "write the replacement first. Then "
        } else {
            ""
        };
        let apply = |step: &Named| {
            let keys = std::slice::from_ref(&step.source);
            let command = command(keys, &format!("--apply={}", step.entry));
            if replacement_preview {
                format!(
                    "write the replacement first, then run {command}. It {}",
                    step.does()
                )
            } else {
                format!("{command} {}", step.does())
            }
        };
        let (waited, held): (Vec<_>, Vec<_>) =
            self.named.iter().partition(|step| !step.waiting.is_empty());
        for step in waited {
            notes.hint(apply(step));
        }
        if self.operation {
            notes.hint("if it is the same operation, make its schemas equal to the source's in your editor and pull again; if not, give yours another key".into());
        }
        for (key, several) in &self.offered {
            notes.hint(format!(
                "{first}{} shows the {} the source offers, as offered",
                command(std::slice::from_ref(key), "--check -F json"),
                if *several { "schemas" } else { "schema" }
            ));
        }
        if !self.additions.is_empty() {
            notes.hint(format!(
                "{} applies the additions",
                command(&self.additions, "")
            ));
        }
        for step in held {
            notes.hint(apply(step));
        }
        if let Some(hint) = self.contested.hint() {
            notes.hint(hint);
        }
        // What --apply leaves is named above it: each proposal it holds back
        // by its own hint, each contested one by its warning. One that a dry
        // run named needs no hint: it is the command just typed.
        let leaves = self.held_back
            || self.named.iter().any(|step| step.held.is_some())
            || self.read.iter().any(|(_, sources)| !sources.is_empty());
        if !self.proposals.is_empty() {
            let keys = self.apply_to();
            let command = command(&keys, "--apply");
            let proposals =
                if self.joint_review && self.additions.iter().any(|key| keys.contains(key)) {
                    "eligible proposals and additions from these sources"
                } else if leaves {
                    "the other proposals"
                } else {
                    "every proposal"
                };
            let step = if replacement_preview {
                format!(
                    "write the replacement first, then run {command} to apply {proposals}, or use --apply=<entry> for the named ones"
                )
            } else {
                format!("{command} applies {proposals}, --apply=<entry> the named ones")
            };
            notes.hint(step);
        }
        if !self.prune.is_empty() {
            notes.hint(format!(
                "{first}{} previews removal of {}{}",
                command(&self.prune, "--dry-run --prune"),
                if self.prune_count > 1 { "all " } else { "" },
                crate::documents::count(self.prune_count, "unmatched binding")
            ));
        }
        let compared = if self.passed.len() > 1 {
            notes.hint(format!(
                "the check passed for {}; ob source pull {doc} '<source>' --check prints the re-add command for one source",
                series(&self.passed)
            ));
            self.repair_refresh
        } else if self.repair_refresh.is_empty() {
            self.compared
        } else {
            self.repair_refresh
        };
        for compared in compared {
            notes.hint(compared);
        }
    }
}
/// Each binding unmatched and left in place.
fn unmatched(p: &Pulled) -> impl Iterator<Item = ExistingEntry> {
    (p.report.existing().into_iter().flatten()).filter(|e| {
        let (map, key) = proposal::target(e);
        e.status() == ExistingStatus::Unmatched && map == "bindings" && !p.pruned.contains(&key)
    })
}
/// The entries the kind names as what an unmatched binding may have become.
fn candidates(e: &ExistingEntry) -> Vec<String> {
    let details = e.details();
    let names = (details.as_ref()).and_then(|d| d.get("renameCandidates")?.elements());
    (names.into_iter().flatten())
        .filter_map(|v| v.as_str().map(Cow::into_owned))
        .collect()
}
/// Each unmatched binding to point at a new target by hand: the kind names no
/// candidate for it and recognises its data, and the source may hold a target
/// it can use. Where the pull offers none and leaves something out, the
/// description comes first. An exclusion that names no item, such as a
/// webhook, never was a target.
fn moved(p: &Pulled) -> impl Iterator<Item = String> {
    let taken: BTreeSet<_> = unmatched(p).flat_map(|e| candidates(&e)).collect();
    let offered =
        (p.report.added()).any(|a| !taken.contains(&format!("bindings/{}", word(a.binding()))));
    let whole = p.report.exhaustive()
        && (p.report.omitted().into_iter().flatten()).all(|loss| match loss.status() {
            OmittedStatus::Conflict => true,
            OmittedStatus::Excluded => loss.item().is_none(),
            _ => false,
        });
    unmatched(p)
        .filter(move |e| {
            (offered || whole)
                && candidates(e).is_empty()
                && keep_problem(p, e).is_none_or(KeepProblem::missing_target)
        })
        .map(|e| proposal::target(&e).1)
}
/// Items joined as a sentence lists them: `a`, `a and b`, `a, b and c`.
fn series(items: &[String]) -> String {
    edit::series(items)
}
fn counts_text(counts: [usize; 3]) -> Vec<String> {
    counts
        .into_iter()
        .zip(["operation", "schema", "binding"])
        .filter(|(n, _)| *n > 0)
        .map(|(n, word)| crate::documents::count(n, word))
        .collect()
}
/// The report an omission is read from: the pull run again after applying,
/// when there was one, so a conflict that applying resolved is not repeated.
pub(super) fn latest(p: &Pulled) -> &PullReport {
    p.after.as_ref().map_or(&p.report, |a| &a.report)
}
/// An item the pull left out, other than as a conflict: what it is, and the
/// kind's message. The rule comes before the message: a final parenthesis
/// would hold only a code (STYLE S4).
pub(super) fn omitted(
    loss: &openbindings_source_pull::OmittedEntry,
    at: Option<&str>,
    sentence: Option<&str>,
) -> String {
    let mut what = loss.status().as_str().to_owned();
    if let Some(item) = loss.item() {
        what.push_str(&format!(" {}", word(item)));
    }
    if let Some(at) = at {
        what.push_str(&format!(" at {at}"));
    }
    if let Some(rule) = loss.rule() {
        what.push_str(&format!(" under {}", word(rule)));
    }
    let sentence = match sentence {
        Some(sentence) => Cow::Borrowed(sentence),
        None => loss.message().as_str().unwrap_or_default(),
    };
    format!("{}: {}", text::visible(&what), text::visible(&sentence))
}
fn warnings(
    notes: &mut Notes,
    row: &Row,
    p: &Pulled,
    warning: Option<crate::kinds::SourceNote>,
    contests: &mut BTreeMap<String, Contest>,
    m: &ArgMatches,
    selective: bool,
) {
    let dry = flag(m, "dry-run");
    let key = text::visible(&row.key);
    let commands = SourceCommands {
        keep_context: p.keep_context.as_ref(),
        ..SourceCommands::new(one(m, "obi"), &row.key)
    };
    // What the pull left out, other than as a conflict, which is a row of
    // the report whose remedy is a next step; and what the additions lose.
    // Count one cause once, retaining each item's own explanation.
    let has_bundle = warning.is_some();
    let mut omissions = Alike::default();
    for loss in latest(p).omitted().into_iter().flatten() {
        if loss.status() == OmittedStatus::Conflict {
            continue;
        }
        let rule = loss
            .rule()
            .map(|rule| format!(" under {}", text::visible(&word(rule))))
            .unwrap_or_default();
        let explained = row.explain(SourceFinding::Omission(&loss), &commands);
        let bundled_cause = explained.bundled_omission_cause.filter(|_| has_bundle);
        let sentence = bundled_cause
            .clone()
            .or(explained.sentence)
            .unwrap_or_else(|| word(loss.message()));
        let message = text::visible(&sentence).into_owned();
        let item = loss
            .item()
            .map(word)
            .or(explained.omission_label)
            .map(|label| text::visible(&label).into_owned());
        let cause = (loss.status().as_str(), word(loss.reason_code()), rule);
        let at = explained.omission_at.as_deref();
        let item = match (item, at) {
            (Some(label), Some(at)) => Some(format!("{label} at {}", text::visible(at))),
            (None, Some(at)) => Some(text::visible(at).into_owned()),
            (item, None) => item,
        };
        let group = explained.omission_group.unwrap_or_else(|| message.clone());
        omissions.add(
            cause,
            (
                (loss, explained.omission_at, bundled_cause),
                item,
                message,
                group,
            ),
        );
    }
    for ((status, _, rule), items) in omissions.0 {
        if let [((loss, at, cause), _, _, _)] = items.as_slice() {
            notes.warn(format!(
                "{key}: {}",
                omitted(loss, at.as_deref(), cause.as_deref())
            ));
            continue;
        }
        let heading = format!("{key}: {status} {} items{rule}", items.len());
        let message = &items[0].2;
        if items.iter().all(|(_, _, _, group)| group == &items[0].3) {
            let cause = &items[0].3;
            if let Some(pointer) = message
                .strip_prefix(cause)
                .and_then(|repair| repair.strip_prefix(" Correct the description at "))
            {
                let repair = if items.iter().all(|(_, _, sentence, _)| sentence == message) {
                    format!("Correct the description at {pointer}")
                } else {
                    format!("Correct the description at the representative location {pointer}")
                };
                let labels: Vec<_> = items
                    .iter()
                    .filter_map(|(_, label, _, _)| label.clone())
                    .collect();
                let mut shown = crate::output::capped(&labels, |n| {
                    format!("and {n} more omissions; -F json lists them all")
                })
                .into_owned();
                shown.insert(0, repair);
                let mut warning =
                    Warning::new(format!("{heading}: {cause}")).with_text_details(shown);
                for (_, label, sentence, _) in items {
                    warning.detail(match label {
                        Some(label) => format!("{label}: {sentence}"),
                        None => sentence,
                    });
                }
                notes.warn(warning);
                continue;
            }
            let message = format!("{heading}: {message}");
            let labels: Vec<_> = items
                .into_iter()
                .filter_map(|(_, label, _, _)| label)
                .collect();
            let shown = crate::output::capped(&labels, |n| {
                format!("and {n} more omissions; -F json lists them all")
            });
            let mut warning = Warning::new(message).with_text_details(shown.into_owned());
            for label in labels {
                warning.detail(label);
            }
            notes.warn(warning);
            continue;
        }
        let details: Vec<_> = items
            .iter()
            .map(|(_, label, message, _)| match label {
                Some(label) => format!("{label}: {message}"),
                None => message.clone(),
            })
            .collect();
        let mut groups = BTreeMap::<_, (usize, Vec<_>)>::new();
        for (_, label, _, group) in &items {
            let (count, labels) = groups.entry(group.as_str()).or_default();
            *count += 1;
            labels.extend(label.as_deref());
        }
        // Give each distinct sentence a line before repeated targets fill the text cap.
        let target_lines: usize = groups
            .values()
            .filter(|(count, _)| *count > 1)
            .map(|(_, labels)| labels.len())
            .sum();
        let mut extra = if groups.len() + target_lines > crate::output::SHOWN + 1 {
            crate::output::SHOWN.saturating_sub(groups.len())
        } else {
            target_lines
        };
        let mut lines = Vec::new();
        let mut overflow = Vec::new();
        for (_, _, sentence, group) in &items {
            let Some((count, labels)) = groups.remove(group.as_str()) else {
                continue;
            };
            let repair = sentence
                .strip_prefix(group)
                .and_then(|repair| repair.strip_prefix(" Correct the description at "));
            let sentence = if repair.is_some() { group } else { sentence };
            let repair_line = repair.map(|pointer| {
                if count == 1 {
                    format!("Correct the description at {pointer}")
                } else {
                    format!("Correct the description at the representative location {pointer}")
                }
            });
            match (labels.as_slice(), count - labels.len()) {
                ([only], 0) => lines.push((format!("{only}: {sentence}"), repair_line, 1)),
                ([], 1) => lines.push((sentence.clone(), repair_line, 1)),
                (labels, unlabelled) => {
                    let description = if unlabelled == 0 {
                        sentence.clone()
                    } else {
                        format!(
                            "{sentence} ({})",
                            crate::documents::count(unlabelled, "item")
                        )
                    };
                    lines.push((description, repair_line, unlabelled));
                    let (shown, hidden) = labels.split_at(extra.min(labels.len()));
                    extra -= shown.len();
                    lines.extend(shown.iter().map(|label| (format!("  {label}"), None, 1)));
                    overflow.extend(hidden.iter().map(|label| (format!("  {label}"), None, 1)));
                }
            }
        }
        lines.extend(overflow);
        let (shown, _) = crate::output::shown_items(&lines);
        let mut text = Vec::new();
        let mut more = items.len();
        for (line, repair, represented) in shown {
            text.push(line.clone());
            text.extend(repair.iter().cloned());
            more -= represented;
        }
        if more > 0 {
            text.push(format!("and {more} more omissions; -F json lists them all"));
        }
        let mut warning = Warning::new(heading).with_text_details(text);
        for detail in details {
            warning.detail(detail);
        }
        notes.warn(warning);
    }
    if let Some(mut warning) = warning {
        let shown = text::resource_lines(
            &warning.details,
            Some((crate::output::SHOWN, "; -F json lists them all")),
        );
        warning.details = text::resource_lines(&warning.details, None);
        notes.warn(Warning::from(warning).with_text_details(shown));
    }
    let mut losses: Vec<(String, Vec<(String, String)>)> = Vec::new();
    for (a, _) in added(p)
        .into_iter()
        .filter(|(_, chosen)| !selective || *chosen)
    {
        for loss in a.lossy().into_iter().flatten() {
            let code = word(loss.reason_code());
            let message = text::visible(&word(loss.message())).into_owned();
            let binding = format!("bindings/{}", text::visible(&word(a.binding())));
            let item = (binding, message);
            if let Some((_, items)) = losses.iter_mut().find(|(c, _)| *c == code) {
                items.push(item);
            } else {
                losses.push((code, vec![item]));
            }
        }
    }
    for (code, items) in losses {
        let n = items
            .iter()
            .map(|(binding, _)| binding)
            .collect::<BTreeSet<_>>()
            .len();
        let binding_count = if n == 1 {
            "1 binding".into()
        } else {
            format!("{n} bindings")
        };
        let explained = row.explain(
            SourceFinding::Loss {
                code: &code,
                message: &items[0].1,
            },
            &commands,
        );
        let code = text::visible(&code);
        let message = &items[0].1;
        let warning = if items.len() == 1 {
            Warning::new(format!("{key}: {}: {message} ({code})", items[0].0))
        } else if explained.sentence.is_none() && items.iter().all(|(_, m)| m == message) {
            alike(
                format!("{key}: {binding_count}: {message} ({code})"),
                items.into_iter().map(|(binding, _)| binding).collect(),
            )
        } else {
            let heading = match explained.sentence {
                Some(s) if n > 1 => format!("{key}: {binding_count} {s} ({code})"),
                _ if n > 1 => {
                    format!("{key}: {binding_count} have notices, including: {message} ({code})")
                }
                _ => format!("{key}: {binding_count} has notices, including: {message} ({code})"),
            };
            alike(
                heading,
                items
                    .into_iter()
                    .map(|(binding, message)| format!("{binding}: {message}"))
                    .collect(),
            )
        };
        notes.warn(warning.hints(explained.hints));
    }
    // An addition is brought in by what needs it, so one nothing needs is
    // left, and the pull says so (choice 77, item 25). One --add left, or a
    // proposal not applied needs, is no such one.
    let additions = p.after.as_ref().map_or(&p.additions, |a| &a.additions);
    for label in &additions.unneeded {
        notes.warn(
            Warning::new(format!(
                "{key} returned {}, which no added binding or proposal needs; it {} written",
                text::visible(label),
                if dry || flag(m, "check") {
                    "would not be"
                } else {
                    "was not"
                }
            ))
            .hints(vec![format!(
                "add {} in your editor if you need to keep it",
                text::visible(label)
            )]),
        );
    }
    for item in &p.proposals {
        if let Some(contest) = contests.remove(&item.label) {
            notes.warn(contest.warning(&item.label));
        }
        if !item.retargeted.is_empty() {
            let verb = if dry || !p.applied.contains(&item.label) {
                "would switch"
            } else {
                "switched"
            };
            notes.warn(alike(
                format!("the proposal for {} {verb} schema references. Review which schema each operation should use", text::visible(&item.label)),
                item.retargeted.clone(),
            ));
        }
        if !p.applied.contains(&item.label) {
            continue;
        }
        let verb = if dry { "would change" } else { "changed" };
        for (a, reasons) in item.shared() {
            notes.warn(format!(
                "the proposal for {} {verb} {}'s {}, {}",
                item.label,
                a.operation,
                a.slots.join(" and "),
                Reliance::warning(&reasons, &a.operation)
            ));
        }
    }
    for d in &p.dropped {
        if proposal::is_content(&d.keyword) {
            notes.warn(format!(
                "the proposal for {} {} the {} at {}. Review the original value before relying on the new schema",
                d.entry, if dry { "would remove or replace" } else { "removed or replaced" },
                d.keyword, text::visible(&d.pointer)
            ));
            continue;
        }
        notes.warn(
            Warning::new(format!(
                "the proposal for {} has no place for the {} written at {}, so it {} kept",
                d.entry,
                text::visible(&d.keyword),
                text::visible(&d.pointer),
                if dry { "would not be" } else { "was not" }
            ))
            .hints(vec![
                "copy the annotation from the original document if it still applies".into(),
            ]),
        );
    }
}
/// Items a warning says the same of, by what it says, in the order first
/// met: each way it is said, and the items in their order.
struct Alike<S, T>(Vec<(S, Vec<T>)>);
impl<S, T> Default for Alike<S, T> {
    fn default() -> Self {
        Self(Vec::new())
    }
}
impl<S: PartialEq, T> Alike<S, T> {
    fn add(&mut self, said: S, item: T) {
        match self.0.iter_mut().find(|(alike, _)| *alike == said) {
            Some((_, items)) => items.push(item),
            None => self.0.push((said, vec![item])),
        }
    }
}

/// One warning for items it says the same of: `message`, then each item,
/// as many as text shows.
fn alike(message: String, items: Vec<String>) -> Warning {
    let mut warning = Warning::new(message).capped();
    for item in items {
        warning.detail(item);
    }
    warning
}
/// A conflict's row: the item, what the document holds that it meets and
/// through what, and which of an operation's schemas differ (item 27),
/// then the kind's message and rule.
fn omission(loss: &openbindings_source_pull::OmittedEntry, differs: &[&str]) -> String {
    let item = loss.item().map(word);
    let mut what = item.clone().unwrap_or_default();
    if let Some(existing) = loss.existing().map(word)
        && Some(&existing) != item.as_ref()
    {
        if !what.is_empty() {
            what.push(' ');
        }
        what.push_str("with ");
        what.push_str(&existing);
    }
    let through: Vec<_> = loss.through().into_iter().flatten().map(word).collect();
    if !through.is_empty() {
        what.push_str(" through ");
        what.push_str(&through.join(", "));
    }
    match differs {
        [] => {}
        [slot] => what.push_str(&format!(" ({slot} schema differs)")),
        slots => what.push_str(&format!(" ({} schemas differ)", slots.join(" and "))),
    }
    let rule = loss
        .rule()
        .map(|r| format!(" ({})", word(r)))
        .unwrap_or_default();
    format!("{what}: {}{rule}", word(loss.message()))
}
