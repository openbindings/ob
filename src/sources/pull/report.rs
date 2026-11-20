use super::*;

pub(super) fn render(rows: &[Row], m: &ArgMatches, io: &mut Output) -> Result<Json> {
    let check = flag(m, "check");
    let json_mode = one(m, "format") == "json";
    let width = rows
        .iter()
        .map(|r| r.key.chars().take(100).count())
        .max()
        .unwrap_or(0);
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
                writeln!(
                    io.err(),
                    "warning: {} skipped: {}",
                    text::visible(&row.key),
                    e.message
                )?;
            }
            for hint in &e.hints {
                if *reason == "context-required" {
                    writeln!(io.err(), "hint: {hint}")?;
                }
            }
        }
        if let Some(p) = &row.pulled {
            if !json_mode {
                let mut output = if check { io.out() } else { io.err() };
                render_one(&mut output, row, p, m, width)?;
            }
            warnings(io, row, p, m)?;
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
        writeln!(
            io.err(),
            "hint: ob source pull {} {} applies the additions; --apply applies the proposals",
            text::shell(one(m, "obi")),
            hint_keys.join(" ")
        )?;
    }
    if !prune_keys.is_empty() {
        writeln!(
            io.err(),
            "hint: ob source pull {} {} --prune removes the unmatched bindings",
            text::shell(one(m, "obi")),
            prune_keys.join(" ")
        )?;
    }
    Ok(Json::Array(sources))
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
    vec![
        ("report", Json::Exact(p.report.value().value().clone())),
        ("appliedProposals", strings(&p.applied)),
        ("pruned", strings(&p.pruned)),
        ("withheld", Json::Array(withheld)),
        ("affected", Json::Array(affected)),
        ("contested", Json::Array(contested)),
        ("droppedAnnotations", Json::Array(dropped)),
    ]
}
fn completeness(p: &Pulled) -> String {
    p.report.limitation().map_or_else(
        || "read in full".into(),
        |l| format!("read in part: {}", text::visible(&word(l.message()))),
    )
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
    let counts = p.additions.counts();
    let current = existing
        .iter()
        .filter(|e| e.status() == ExistingStatus::Current && proposal::target(e).0 == "bindings")
        .count();
    let simple = existing
        .iter()
        .all(|e| e.status() == ExistingStatus::Current)
        && p.additions.withheld.is_empty()
        && many(m, "add").is_empty()
        && p.report.exhaustive();
    let reused = p.report.added().any(|a| a.reused());
    if !check && !dry && simple && !reused {
        if counts == [0, 0, 0] {
            writeln!(
                out,
                "pulled {key}: nothing to add; {} current",
                edit::count(current, "binding")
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
    if check {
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
    for a in p.report.added() {
        let b = word(a.binding());
        let op = word(a.operation());
        let value = if a.reused() {
            format!("{b} (reused {op})")
        } else {
            format!("{op}, {b}")
        };
        let label = if p.additions.withheld.iter().any(|(k, _)| k == &b) {
            "withheld"
        } else if check || dry || !p.additions.chosen.contains(&format!("bindings/{b}")) {
            "would add"
        } else {
            "added"
        };
        line(out, label, &value)?;
    }
    if check {
        return Ok(());
    }
    let left = p.proposals.len() - p.applied.len();
    let left_text = format!(
        "{} left as {}",
        edit::count(left, "proposal"),
        if left == 1 { "it is" } else { "they are" }
    );
    let hint = if counts != [0, 0, 0] && !p.proposals.is_empty() {
        writeln!(
            out,
            "{} {}; {left_text}",
            if dry { "would apply" } else { "applied" },
            counts_text(counts).join(" and "),
        )?;
        left > 0
    } else if left > 0 && many(m, "apply").is_empty() {
        writeln!(out, "nothing to add; {left_text}")?;
        true
    } else {
        false
    };
    if hint {
        writeln!(
            out,
            "hint: --apply applies every proposal, --apply=<entry> the named ones"
        )?;
    }
    if !flag(m, "prune") && p.report.is_complete() && unmatched(p) {
        writeln!(out, "hint: --prune removes unmatched bindings")?;
    }
    Ok(())
}
/// Whether a binding is unmatched and left in place.
fn unmatched(p: &Pulled) -> bool {
    p.report.existing().into_iter().flatten().any(|e| {
        let (map, key) = proposal::target(&e);
        e.status() == ExistingStatus::Unmatched && map == "bindings" && !p.pruned.contains(&key)
    })
}
fn counts_text(counts: [usize; 3]) -> Vec<String> {
    counts
        .into_iter()
        .zip(["operation", "schema", "binding"])
        .filter(|(n, _)| *n > 0)
        .map(|(n, word)| edit::count(n, word))
        .collect()
}
fn line(out: &mut impl Write, status: &str, detail: &str) -> Result<()> {
    Ok(writeln!(out, "  {status:<12}{}", text::visible(detail))?)
}
fn existing_line(out: &mut impl Write, p: &Pulled, e: &ExistingEntry, dry: bool) -> Result<()> {
    let (map, key) = proposal::target(e);
    let label = format!("{map}/{key}");
    if p.applied.contains(&label) {
        return Ok(());
    }
    if p.pruned.contains(&key) && map == "bindings" {
        return line(out, if dry { "would prune" } else { "pruned" }, &key);
    }
    if e.status() == ExistingStatus::Current {
        // A binding is named by its key, as the draft's sessions show; a
        // schema or source entry by its label, so it reads as what it is.
        return line(
            out,
            "current",
            if map == "bindings" { &key } else { &label },
        );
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
fn warnings(io: &mut Output, row: &Row, p: &Pulled, m: &ArgMatches) -> Result<()> {
    let dry = flag(m, "dry-run");
    let mut conflicts = false;
    for loss in p.report.omitted().into_iter().flatten() {
        conflicts |= loss.status() == OmittedStatus::Conflict;
        let item = loss
            .item()
            .map(|v| format!(" {}", word(v)))
            .unwrap_or_default();
        let rule = loss
            .rule()
            .map(|r| format!(" ({})", word(r)))
            .unwrap_or_default();
        writeln!(
            io.err(),
            "warning: {}: {}{}: {}{}",
            text::visible(&row.key),
            loss.status().as_str(),
            text::visible(&item),
            text::visible(&word(loss.message())),
            text::visible(&rule)
        )?;
    }
    if conflicts {
        writeln!(
            io.err(),
            "hint: ob binding add {} <binding> --operation <operation> --source {} binds a conflicting item by hand",
            text::shell(one(m, "obi")),
            text::shell(&row.key)
        )?;
    }
    for a in p.report.added() {
        for loss in a.lossy().into_iter().flatten() {
            writeln!(
                io.err(),
                "warning: {}: {}: {} ({})",
                text::visible(&row.key),
                text::visible(&word(a.binding())),
                text::visible(&word(loss.message())),
                text::visible(&word(loss.reason_code()))
            )?;
        }
    }
    for item in &p.proposals {
        if !item.contested.is_empty() {
            writeln!(
                io.err(),
                "warning: {} is contested by {}; pull one source with --apply={}",
                item.label,
                item.contested
                    .iter()
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", "),
                item.label
            )?;
        }
        let shared: Vec<_> = item.affected.iter().filter(|a| a.shared()).collect();
        if p.applied.contains(&item.label) {
            let verb = if dry { "would change" } else { "changed" };
            for a in &shared {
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
                writeln!(
                    io.err(),
                    "warning: the proposal for {} {verb} {}'s {}, which {}; check that it still does",
                    item.label,
                    a.operation,
                    a.slots.join(" and "),
                    effects.join(" and ")
                )?;
            }
        } else if !shared.is_empty() && item.breaking && many(m, "apply").contains(&"") {
            writeln!(
                io.err(),
                "hint: --apply={} applies this breaking change to {}",
                item.label,
                shared
                    .iter()
                    .map(|a| a.operation.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            )?;
        }
    }
    for d in &p.dropped {
        writeln!(
            io.err(),
            "warning: the proposal for {} has no place for the {} written at {}, so it {} kept",
            d.entry,
            text::visible(&d.keyword),
            text::visible(&d.pointer),
            if dry { "would not be" } else { "was not" }
        )?;
    }
    Ok(())
}
