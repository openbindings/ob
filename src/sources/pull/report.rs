use super::*;

/// What a pull prints after its report lines, in STYLE S2's order: each
/// warning, with the hint that explains it right after it, then the
/// next-step hints.
#[derive(Default)]
pub(super) struct Notes {
    warnings: Vec<String>,
    hints: Vec<String>,
}
impl Notes {
    fn warn(&mut self, text: String) {
        self.warnings.push(format!("warning: {text}"));
    }
    /// A hint that explains the warning before it.
    fn explain(&mut self, text: String) {
        self.warnings.push(format!("hint: {text}"));
    }
    pub fn hint(&mut self, text: String) {
        self.hints.push(format!("hint: {text}"));
    }
    pub fn write(self, io: &mut Output) -> Result<()> {
        for line in self.warnings.iter().chain(&self.hints) {
            writeln!(io.err(), "{line}")?;
        }
        Ok(())
    }
}

pub(super) fn render(rows: &[Row], m: &ArgMatches, io: &mut Output) -> Result<(Json, Notes)> {
    let check = flag(m, "check");
    let json_mode = one(m, "format") == "json";
    let width = rows
        .iter()
        .map(|r| r.key.chars().take(100).count())
        .max()
        .unwrap_or(0);
    let mut notes = Notes::default();
    let mut sources = Vec::new();
    let mut hint_keys = Vec::new();
    let mut prune_keys = Vec::new();
    for row in rows {
        if json_mode {
            let mut fields = vec![
                ("source", Json::string(&row.key)),
                ("kind", Json::string(&row.kind)),
            ];
            if let Some((reason, e)) = &row.skipped {
                fields.extend([
                    ("skipped", Json::string(*reason)),
                    ("message", Json::string(&e.message)),
                ]);
            }
            if let Some(p) = &row.pulled {
                fields.extend(details(p));
            }
            sources.push(Json::Object(fields));
        }
        if let Some((reason, e)) = &row.skipped {
            if !json_mode {
                let mut output = if check { io.out() } else { io.err() };
                writeln!(
                    output,
                    "{:<width$}   {}   skipped: {}",
                    text::visible(&row.key),
                    text::visible(&row.kind),
                    e.message,
                    width = width
                )?;
            } else {
                notes.warn(format!(
                    "{} skipped: {}",
                    text::visible(&row.key),
                    e.message
                ));
            }
            for hint in &e.hints {
                if *reason == "context-required" {
                    notes.hint(hint.clone());
                }
            }
        }
        if let Some(p) = &row.pulled {
            if !json_mode {
                let mut output = if check { io.out() } else { io.err() };
                render_one(&mut output, row, p, m, width)?;
            }
            warnings(&mut notes, row, p, m);
            next_steps(&mut notes, row, p, m);
            if check && (!p.proposals.is_empty() || p.report.added().len() > 0) {
                hint_keys.push(text::shell(&row.key));
            }
            if check && p.report.is_complete() && unmatched(p) {
                prune_keys.push(text::shell(&row.key));
            }
        }
    }
    if rows.is_empty() && !json_mode {
        let mut out = if check { io.out() } else { io.err() };
        writeln!(out, "no sources to pull")?;
    }
    if check && !hint_keys.is_empty() {
        notes.hint(format!(
            "ob source pull {} {} applies the additions; --apply applies the proposals",
            hint_document(one(m, "obi")),
            hint_keys.join(" ")
        ));
    }
    if !prune_keys.is_empty() {
        notes.hint(format!(
            "ob source pull {} {} --prune removes the unmatched bindings",
            hint_document(one(m, "obi")),
            prune_keys.join(" ")
        ));
    }
    Ok((Json::Array(sources), notes))
}
fn details(p: &Pulled) -> edit::Fields {
    let mut affected = Vec::new();
    let mut contested = Vec::new();
    for item in &p.proposals {
        for a in &item.affected {
            affected.push(Json::Object(vec![
                ("entry", Json::string(&item.label)),
                ("operation", Json::string(&a.operation)),
                ("bindings", strings(&a.bindings)),
                ("dependencies", strings(&a.dependencies)),
            ]));
        }
        if !item.contested.is_empty() {
            contested.push(Json::Object(vec![
                ("entry", Json::string(&item.label)),
                ("sources", strings(&item.contested)),
            ]));
        }
    }
    let withheld = p
        .additions
        .withheld
        .iter()
        .chain(p.after.iter().flat_map(|a| &a.additions.withheld))
        .map(|(b, op)| {
            Json::Object(vec![
                ("binding", Json::string(b)),
                ("operation", Json::string(op)),
                ("reason", Json::string("no-reuse")),
            ])
        })
        .collect();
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
    // The role's report, every token as returned, laid out as the report
    // lays out its own members (STYLE S12).
    let mut fields = vec![
        ("report", Json::Laid(p.report.value().value().clone())),
        ("appliedProposals", strings(&p.applied)),
        ("pruned", strings(&p.pruned)),
        ("withheld", Json::Array(withheld)),
        ("affected", Json::Array(affected)),
        ("contested", Json::Array(contested)),
        ("droppedAnnotations", Json::Array(dropped)),
    ];
    if let Some(after) = &p.after {
        fields.push((
            "reportAfterApply",
            Json::Laid(after.report.value().value().clone()),
        ));
    }
    fields
}
fn completeness(p: &Pulled) -> String {
    p.report.limitation().map_or_else(
        || "read in full".into(),
        |l| format!("read in part: {}", text::visible(&word(l.message()))),
    )
}
/// The additions of the pull and of a pull run again after applying, each
/// set with its report rows.
fn added(p: &Pulled) -> impl Iterator<Item = (&PullReport, &Additions)> {
    std::iter::once((&p.report, &p.additions))
        .chain(p.after.iter().map(|a| (&a.report, &a.additions)))
}
fn counts(p: &Pulled) -> [usize; 3] {
    added(p).fold([0; 3], |mut sum, (_, additions)| {
        for (total, n) in sum.iter_mut().zip(additions.counts()) {
            *total += n;
        }
        sum
    })
}
fn render_one(
    out: &mut impl Write,
    row: &Row,
    p: &Pulled,
    m: &ArgMatches,
    width: usize,
) -> Result<()> {
    let check = flag(m, "check");
    let dry = flag(m, "dry-run");
    let key = text::visible(&row.key);
    let existing: Vec<_> = p.report.existing().into_iter().flatten().collect();
    let counts = counts(p);
    let current = existing
        .iter()
        .filter(|e| e.status() == ExistingStatus::Current && proposal::target(e).0 == "bindings")
        .count();
    let simple = existing
        .iter()
        .all(|e| e.status() == ExistingStatus::Current)
        && p.additions.withheld.is_empty()
        && many(m, "add").is_empty()
        && p.report.exhaustive()
        && p.after.is_none();
    let reused = p.report.added().any(|a| a.reused());
    if !check && !dry && simple && !reused {
        if counts == [0, 0, 0] {
            writeln!(
                out,
                "pulled {key}: nothing to add; {} current",
                crate::documents::count(current, "binding")
            )?;
        } else {
            writeln!(
                out,
                "pulled {key}: {} added",
                counts_text(counts).join(", ")
            )?;
        }
        return Ok(());
    }
    if check || dry {
        // Nothing was written: the source and how it was read, as --check
        // heads it, never "pulled".
        writeln!(
            out,
            "{key:<width$}   {}   {}",
            text::visible(&row.kind),
            completeness(p)
        )?;
    } else {
        // The stored description can predate what this pull read, so the
        // header names only the source and how it was read.
        writeln!(out, "pulled {key} ({})", completeness(p))?;
    }
    for label in &p.applied {
        line(out, if dry { "would apply" } else { "applied" }, label)?;
    }
    let focus = !p.applied.is_empty();
    for status in [
        ExistingStatus::Stale,
        ExistingStatus::Unmatched,
        ExistingStatus::Unassessed,
        ExistingStatus::Current,
    ] {
        if status == ExistingStatus::Current && focus {
            continue;
        }
        for entry in existing.iter().filter(|e| e.status() == status) {
            existing_line(out, p, entry, dry)?;
        }
    }
    for (report, additions) in added(p) {
        for a in report.added() {
            let b = word(a.binding());
            let op = word(a.operation());
            let value = if a.reused() {
                format!("bindings/{b} (reused operations/{op})")
            } else {
                format!("operations/{op}, bindings/{b}")
            };
            let label = if additions.withheld.iter().any(|(k, _)| k == &b) {
                "withheld"
            } else if check || dry || !additions.chosen.contains(&format!("bindings/{b}")) {
                "would add"
            } else {
                "added"
            };
            line(out, label, &value)?;
        }
    }
    // Every schema the pull writes is named, so nothing is applied unsaid.
    let schemas: Vec<_> = added(p).flat_map(|(_, a)| a.schemas()).collect();
    if !check && !schemas.is_empty() {
        line(
            out,
            if dry { "would add" } else { "added" },
            &schemas.join(", "),
        )?;
    }
    if check {
        return Ok(());
    }
    let left = p.proposals.len() - p.applied.len();
    let left_text = format!(
        "{} left as {}",
        crate::documents::count(left, "proposal"),
        if left == 1 { "it is" } else { "they are" }
    );
    if counts != [0, 0, 0] && !p.proposals.is_empty() {
        writeln!(
            out,
            "{} {}{}",
            if dry { "would apply" } else { "applied" },
            series(&counts_text(counts)),
            if left > 0 {
                format!("; {left_text}")
            } else {
                String::new()
            }
        )?;
    } else if left > 0 && many(m, "apply").is_empty() {
        writeln!(out, "nothing to add; {left_text}")?;
    }
    Ok(())
}
/// A next step's command. After the command just typed, the option alone,
/// since that command is the one to run again (J16); after a run that wrote
/// nothing on purpose (--check, --dry-run), the whole command (STYLE S6).
fn again(m: &ArgMatches, key: &str, option: &str) -> String {
    if flag(m, "check") || flag(m, "dry-run") {
        format!(
            "ob source pull {} {} {option}",
            hint_document(one(m, "obi")),
            text::shell(key)
        )
    } else {
        option.to_owned()
    }
}
/// The next steps a pull of one source leaves: a breaking proposal --apply
/// left, the proposals left, the unmatched bindings left, and, after a
/// --check that found nothing, what the check compared.
fn next_steps(notes: &mut Notes, row: &Row, p: &Pulled, m: &ArgMatches) {
    let check = flag(m, "check");
    let applying = many(m, "apply");
    for item in &p.proposals {
        let shared: Vec<_> = item.affected.iter().filter(|a| a.shared()).collect();
        if !p.applied.contains(&item.label)
            && !shared.is_empty()
            && item.breaking
            && applying.contains(&"")
        {
            notes.hint(format!(
                "{} applies this breaking change to {}",
                again(m, &row.key, &format!("--apply={}", item.label)),
                shared
                    .iter()
                    .map(|a| a.operation.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
    }
    if check {
        if super::verdict(&p.report) == Status::Done
            && let Some(form) = &p.form
        {
            checked_as_held(notes, row, form, m);
        }
        return;
    }
    let left = p.proposals.len() - p.applied.len();
    if left > 0 && (counts(p) != [0, 0, 0] || applying.is_empty()) {
        notes.hint(format!(
            "{} applies every proposal, --apply=<entry> the named ones",
            again(m, &row.key, "--apply")
        ));
    }
    if !flag(m, "prune") && p.report.is_complete() && unmatched(p) {
        notes.hint(format!(
            "{} removes unmatched bindings",
            again(m, &row.key, "--prune")
        ));
    }
}
/// What a --check that found nothing compared: the source as the document
/// holds it, in the form its kind's schema names, in the kind's words. ob
/// cannot tell whether that form is read afresh; the kind's words say so.
/// A newer description is checked by adding it first, without writing.
fn checked_as_held(notes: &mut Notes, row: &Row, form: &Form, m: &ArgMatches) {
    let mut words = text::visible(&form.title).into_owned();
    if let Some(description) = &form.description {
        words.push_str(&format!(" ({})", text::visible(description)));
    }
    notes.hint(format!(
        "{} holds its data in its kind's form: {words}",
        text::visible(&row.key)
    ));
    let key = text::shell(&row.key);
    notes.hint(format!(
        "to check it against another description, without writing:\n    ob source add - {key} --kind {} --data <data> --replace < {} | ob source pull - {key} --check",
        text::shell(&row.kind),
        hint_document(one(m, "obi"))
    ));
}
/// Whether a binding is unmatched and left in place.
fn unmatched(p: &Pulled) -> bool {
    p.report.existing().into_iter().flatten().any(|e| {
        let (map, key) = proposal::target(&e);
        e.status() == ExistingStatus::Unmatched && map == "bindings" && !p.pruned.contains(&key)
    })
}
/// Items joined as a sentence lists them: `a`, `a and b`, `a, b and c`.
fn series(items: &[String]) -> String {
    match items.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        Some((last, _)) => last.clone(),
        None => String::new(),
    }
}
fn counts_text(counts: [usize; 3]) -> Vec<String> {
    counts
        .into_iter()
        .zip(["operation", "schema", "binding"])
        .filter(|(n, _)| *n > 0)
        .map(|(n, word)| crate::documents::count(n, word))
        .collect()
}
fn line(out: &mut impl Write, status: &str, detail: &str) -> Result<()> {
    Ok(writeln!(out, "  {status:<12}{}", text::visible(detail))?)
}
/// Each entry is named by its label, `<map>/<key>`, the name --apply takes.
fn existing_line(out: &mut impl Write, p: &Pulled, e: &ExistingEntry, dry: bool) -> Result<()> {
    let (map, key) = proposal::target(e);
    let label = format!("{map}/{key}");
    if p.applied.contains(&label) {
        return Ok(());
    }
    if p.pruned.contains(&key) && map == "bindings" {
        return line(out, if dry { "would prune" } else { "pruned" }, &label);
    }
    if e.status() == ExistingStatus::Current {
        return line(out, "current", &label);
    }
    let proposal = p.proposals.iter().find(|p| p.label == label);
    let mut detail = label.clone();
    if let Some(message) = e.message() {
        detail.push_str(": ");
        detail.push_str(&word(message));
    } else if let Some(proposal) = proposal {
        detail.push_str(": ");
        detail.push_str(&proposal.carries);
    }
    if let Some(class) = e.change() {
        detail.push_str(&format!("  (proposal, {}", class.as_str()));
        for a in proposal
            .into_iter()
            .flat_map(|p| &p.affected)
            .filter(|a| a.shared())
        {
            detail.push_str("; ");
            detail.push_str(&a.note());
        }
        detail.push(')');
    }
    if let Some(code) = e.reason_code()
        && matches!(
            e.status(),
            ExistingStatus::Unassessed | ExistingStatus::Unmatched
        )
    {
        detail.push_str(&format!(" ({})", word(code)));
    }
    line(out, e.status().as_str(), &detail)
}
/// The report an omission is read from: the pull run again after applying,
/// when there was one, so a conflict that applying resolved is not repeated.
fn latest(p: &Pulled) -> &PullReport {
    p.after.as_ref().map_or(&p.report, |a| &a.report)
}
fn warnings(notes: &mut Notes, row: &Row, p: &Pulled, m: &ArgMatches) {
    let dry = flag(m, "dry-run");
    let key = text::visible(&row.key);
    for loss in latest(p).omitted().into_iter().flatten() {
        let item = loss.item().map(word);
        let rule = loss
            .rule()
            .map(|r| format!(" ({})", word(r)))
            .unwrap_or_default();
        let mut what = loss.status().as_str().to_owned();
        if let Some(item) = &item {
            what.push(' ');
            what.push_str(item);
        }
        if loss.status() == OmittedStatus::Conflict {
            // Name what the document holds that the item conflicts with.
            if let Some(existing) = loss.existing().map(word)
                && Some(&existing) != item.as_ref()
            {
                what.push_str(" with ");
                what.push_str(&existing);
            }
            let through: Vec<_> = loss.through().into_iter().flatten().map(word).collect();
            if !through.is_empty() {
                what.push_str(" through ");
                what.push_str(&through.join(", "));
            }
        }
        notes.warn(format!(
            "{key}: {}: {}{}",
            text::visible(&what),
            text::visible(&word(loss.message())),
            text::visible(&rule)
        ));
        if loss.status() == OmittedStatus::Conflict {
            conflict_remedy(notes, row, p, &loss, m);
        }
    }
    for (report, _) in added(p) {
        for a in report.added() {
            for loss in a.lossy().into_iter().flatten() {
                notes.warn(format!(
                    "{key}: bindings/{}: {} ({})",
                    text::visible(&word(a.binding())),
                    text::visible(&word(loss.message())),
                    text::visible(&word(loss.reason_code()))
                ));
            }
        }
    }
    for item in &p.proposals {
        if !item.contested.is_empty() {
            notes.warn(format!(
                "{} is contested by {}; pull one source with --apply={}",
                item.label,
                item.contested
                    .iter()
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", "),
                item.label
            ));
        }
        if !p.applied.contains(&item.label) {
            continue;
        }
        let verb = if dry { "would change" } else { "changed" };
        for a in item.affected.iter().filter(|a| a.shared()) {
            let mut effects = Vec::new();
            let agree = |list: &[String], one: &str, many: &str| match list.len() {
                1 => format!("{} {one}", list[0]),
                _ => format!("{} {many}", list.join(", ")),
            };
            if !a.bindings.is_empty() {
                effects.push(agree(&a.bindings, "also realizes", "also realize"));
            }
            if !a.dependencies.is_empty() {
                effects.push(agree(&a.dependencies, "consumes", "consume"));
            }
            notes.warn(format!(
                "the proposal for {} {verb} {}'s {}, which {}; check that it still does",
                item.label,
                a.operation,
                a.slots.join(" and "),
                effects.join(" and ")
            ));
        }
    }
    for d in &p.dropped {
        notes.warn(format!(
            "the proposal for {} has no place for the {} written at {}, so it {} kept",
            d.entry,
            text::visible(&d.keyword),
            text::visible(&d.pointer),
            if dry { "would not be" } else { "was not" }
        ));
    }
}
/// The remedy for a conflict. When a proposal of the same pull writes what
/// the item conflicts with, applying it lets the pull add the item, in the
/// same run. An operation already under the item's name is bound by hand
/// (draft, ob source pull). A schema with no proposal is the author's to
/// change; the report's offered member shows the source's.
fn conflict_remedy(
    notes: &mut Notes,
    row: &Row,
    p: &Pulled,
    loss: &openbindings_source_pull::OmittedEntry,
    m: &ArgMatches,
) {
    let item = loss.item().map(word).unwrap_or_else(|| "it".into());
    let proposal = p.proposals.iter().find(|q| super::resolves(loss, q));
    if let Some(proposal) = proposal {
        if proposal.contested.is_empty() && !p.applied.contains(&proposal.label) {
            notes.explain(format!(
                "{} applies the proposal {} needs, then adds it",
                again(m, &row.key, &format!("--apply={}", proposal.label)),
                text::visible(&item)
            ));
        }
        return;
    }
    let existing = loss.existing().map(word).unwrap_or_default();
    if let Some(operation) = existing.strip_prefix("operations/").map(|rest| {
        rest.strip_suffix("/input")
            .or_else(|| rest.strip_suffix("/output"))
            .unwrap_or(rest)
    }) {
        notes.explain(format!(
            "ob binding add {} <binding> --operation {} --source {} binds it by hand",
            hint_document(one(m, "obi")),
            text::shell(operation),
            text::shell(&row.key)
        ));
    } else {
        notes.explain(format!(
            "ob source pull {} {} --check -F json shows the schema the source offers, as offered",
            hint_document(one(m, "obi")),
            text::shell(&row.key)
        ));
    }
}
