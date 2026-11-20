use super::*;
use edit::{Finish, Plan};
use openbindings::{ConformantDocument, JsonStringRef};
use openbindings_context::Context;
use openbindings_source_pull::{
    Change, ExistingEntry, ExistingStatus, OmittedStatus, PullError, PullFailure, PullLimits,
    PullReport, PullRequest, PullResult, SourcePullerExt,
};
use std::collections::HashSet;
mod additions;
mod proposal;
mod report;
use additions::Additions;
use proposal::{Dropped, ProposalEdit, Reach};

fn word(s: JsonStringRef<'_>) -> String {
    s.as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| s.json().text().to_owned())
}
struct Row {
    key: String,
    kind: String,
    pulled: Option<Pulled>,
    skipped: Option<(&'static str, Error)>,
}
struct Pulled {
    report: PullReport,
    selective_snapshot: Option<ConformantDocument>,
    description: Option<String>,
    additions: Additions,
    proposals: Vec<ProposalEdit>,
    applied: Vec<String>,
    dropped: Vec<Dropped>,
    pruned: Vec<String>,
    stored: Option<Context>,
}
struct Skip(&'static str, Error);
fn unreadable(error: Error) -> Skip {
    Skip("unreadable", error)
}

// One command retains checked results from several independent role calls. Also
// account for the lists ob expands to describe shared and contested edits.
fn reserve(remaining: &mut usize, bytes: usize) -> Result<()> {
    *remaining = remaining.checked_sub(bytes).ok_or_else(|| {
        Error::refuse("the combined pull report exceeds the memory limit")
            .hint("pull fewer sources at a time")
    })?;
    Ok(())
}

pub(super) fn run(
    loaded: &Loaded,
    doc: &Document,
    m: &ArgMatches,
    registry: &Registry,
    io: &mut Output,
) -> Result<Status> {
    let keys = source_keys(doc, m)?;
    let all = !m.contains_id("key");
    let explicit = context::supplied(m)?;
    let mut remaining = PullLimits::default().max_relationship_allocation_bytes;
    let mut rows = Vec::new();
    let mut plan = Plan::new(doc);
    let mut status = Status::Done;
    let original = loaded
        .validation
        .conformant()
        .ok_or_else(|| Error::refuse("source pull requires a conformant document"))?;
    let mut proof = original.clone();
    let rt = runtime()?;
    for key in keys {
        let source = entry(doc, m, key)?;
        let kind = source
            .get("kind")
            .and_then(JsonRef::as_str)
            .ok_or_else(|| Error::refuse("source has no kind"))?;
        let mut row = Row {
            key: key.into(),
            kind: kind.into(),
            pulled: None,
            skipped: None,
        };
        match observe(registry, kind, key, &proof, explicit.as_ref(), m, &rt) {
            Ok(observed) => {
                let mut pulled = stage(key, source, observed, m, &mut remaining)?;
                if flag(m, "check") {
                    status = status.and(verdict(&pulled.report));
                } else {
                    pulled.additions.apply(&mut plan)?;
                    if pulled.additions.counts() != [0, 0, 0] {
                        proof = conformant(&plan.doc)?;
                    }
                }
                row.pulled = Some(pulled);
            }
            Err(Skip(reason, e))
                if all && reason != "invalid-result" && e.status != Status::Cancelled =>
            {
                row.skipped = Some((reason, e));
                status = status.and(Status::NoVerdict);
            }
            Err(Skip(_, e)) => return Err(e),
        }
        rows.push(row);
    }
    // A later source may have added another realizer of an earlier proposal's operation.
    let schemas = rows
        .iter()
        .filter_map(|row| row.pulled.as_ref())
        .flat_map(|pull| &pull.proposals)
        .any(|p| p.label.starts_with("schemas/"));
    let reach = if schemas {
        Reach::of(&plan.doc)?
    } else {
        Reach::default()
    };
    for row in &mut rows {
        let Some(pull) = row.pulled.as_mut() else {
            continue;
        };
        for p in &mut pull.proposals {
            p.find_affected(&plan.doc, &reach, &row.key, &mut remaining)?;
        }
    }
    proposal::contests(&mut rows, &plan.doc, &mut remaining)?;
    let mut result = Finish::new(vec![], String::new());
    apply(&mut rows, &mut plan, &original, m, &mut result)?;
    // Buffer text until validation and publication succeed.
    let mut rendered = Output::default();
    let fields = report::render(&rows, m, &mut rendered)?;
    orphan_hints(doc, &plan.doc, &rows, m, &mut rendered)?;
    if flag(m, "check") {
        if one(m, "format") == "json" {
            json::write(
                &mut io.out(),
                &Json::Object(vec![
                    ("formatVersion", Json::Number(1)),
                    ("document", Json::string(one(m, "obi"))),
                    ("change", Json::string("no-change")),
                    ("applied", Json::Bool(false)),
                    ("sources", fields),
                ]),
            )?;
        }
    } else {
        result.fields.push(("sources", fields));
        edit::finish(loaded, m, plan, result, io)?;
    }
    io.append(rendered);
    Ok(status)
}
fn source_keys<'a>(doc: &'a Document, m: &'a ArgMatches) -> Result<Vec<&'a str>> {
    let keys = many(m, "key");
    if keys.is_empty() {
        return Ok(entries(doc.value().view(), "sources")
            .map(|(k, _)| k)
            .collect());
    }
    let mut seen = HashSet::new();
    let mut selected = Vec::new();
    for key in keys {
        if seen.insert(key) {
            entry(doc, m, key)?;
            selected.push(key);
        }
    }
    Ok(selected)
}
fn stage(
    key: &str,
    source: JsonRef<'_>,
    observed: (PullResult, ConformantDocument, Option<Context>),
    m: &ArgMatches,
    remaining: &mut usize,
) -> Result<Pulled> {
    let (result, full, stored) = observed;
    reserve(remaining, result.value().value().text().len())?;
    let report = result.report();
    if flag(m, "prune") && !report.is_complete() {
        return Err(incomplete(key, &report));
    }
    let additions = Additions::select(&result, full.document(), m)?;
    let proposals: Vec<_> = report
        .existing()
        .into_iter()
        .flatten()
        .filter_map(|entry| ProposalEdit::new(&entry, full.document()))
        .collect();
    let selective_snapshot =
        if !proposals.is_empty() && !many(m, "apply").is_empty() && additions.has_unselected() {
            reserve(remaining, full.document().as_bytes().len())?;
            Some(full)
        } else {
            None
        };
    Ok(Pulled {
        report,
        selective_snapshot,
        additions,
        proposals,
        stored,
        description: source
            .get("description")
            .and_then(JsonRef::as_str)
            .map(str::to_owned),
        applied: vec![],
        dropped: vec![],
        pruned: vec![],
    })
}
fn orphan_hints(
    doc: &Document,
    edited: &Document,
    rows: &[Row],
    m: &ArgMatches,
    output: &mut Output,
) -> Result<()> {
    let mut orphans = std::collections::BTreeSet::new();
    for row in rows.iter().filter_map(|r| r.pulled.as_ref()) {
        for key in &row.pruned {
            if let Some(op) = doc
                .value()
                .at(&format!("/bindings/{key}/operation"))
                .and_then(JsonRef::as_str)
                && names(edited, "bindings", "operation", op).is_empty()
            {
                orphans.insert(op);
            }
        }
    }
    let verb = if flag(m, "dry-run") {
        "would have"
    } else {
        "has"
    };
    for op in orphans {
        writeln!(
            output.err(),
            "hint: {op} {verb} no bindings left; ob operation remove {} {op} removes it",
            text::shell(one(m, "obi"))
        )?;
    }
    Ok(())
}
fn conformant(doc: &Document) -> Result<ConformantDocument> {
    doc.validate()
        .ok()
        .and_then(|v| v.conformant())
        .ok_or_else(|| Error::refuse("the selected changes do not produce a conformant document"))
}

fn observe(
    registry: &Registry,
    kind: &str,
    key: &str,
    doc: &ConformantDocument,
    explicit: Option<&Context>,
    m: &ArgMatches,
    rt: &tokio::runtime::Runtime,
) -> std::result::Result<(PullResult, ConformantDocument, Option<Context>), Skip> {
    let no = || Skip("unsupported-kind", unsupported(kind, "pull"));
    let provider = registry.get(kind).ok_or_else(no)?;
    let puller = provider.puller().ok_or_else(no)?;
    let description = describe(provider, rt)
        .map_err(unreadable)?
        .pull()
        .ok_or_else(no)?;
    prompt::consent(
        description.executes(),
        description
            .description()
            .as_str()
            .unwrap_or("the pull executes"),
        flag(m, "yes"),
    )
    .map_err(unreadable)?;
    let path = one(m, "obi");
    let source = doc
        .source(key)
        .ok_or_else(|| unreadable(Error::usage("missing source")))?;
    let builtin = provider.origin() == "built-in";
    let mut ctx = if !builtin {
        None
    } else if explicit.is_some() {
        explicit.cloned()
    } else {
        context::load(path, key, source.value()).map_err(unreadable)?
    };
    let mut acquired = None;
    loop {
        let mut request = PullRequest::new(doc.clone(), key);
        let answer =
            crate::install::answer::Answer::pull(provider.origin(), &request, ctx.as_ref())
                .map_err(|e| unreadable(Error::refuse(e.to_string())))?;
        if let Some(value) = ctx.take() {
            request = request.with_context(value);
        }
        match rt.block_on(crate::install::answer::run(
            answer,
            puller.pull_source(request, CancellationToken::new()),
        )) {
            Ok((r, full)) => return Ok((r, full, acquired)),
            Err(PullError::Provider(PullFailure::ContextRequired(c))) => {
                let hint = if builtin {
                    format!(
                        "ob context set {} {} @FILE supplies context for this source",
                        text::shell(path),
                        text::shell(key)
                    )
                } else {
                    format!(
                        "configure context on delegate {}",
                        text::visible(provider.origin())
                    )
                };
                let v = prompt::challenge(&c, provider, key, hint)
                    .map_err(|e| Skip("context-required", e))?;
                if builtin {
                    acquired = Some(v.clone());
                }
                ctx = Some(v);
            }
            Err(PullError::Cancelled) => return Err(Skip("cancelled", Error::cancelled())),
            Err(PullError::Validation(e)) => {
                return Err(Skip(
                    "invalid-result",
                    Error::refuse(format!(
                        "the puller returned an invalid result for {key}: {e}"
                    )),
                ));
            }
            Err(PullError::Provider(PullFailure::Operational(e))) => {
                return Err(unreadable(failed(
                    format!("{} could not read source {key}", text::visible(kind)),
                    &e,
                    kind,
                )));
            }
            Err(_) => {
                return Err(unreadable(Error::usage(format!(
                    "{} could not read source {key}",
                    text::visible(kind)
                ))));
            }
        }
    }
}
fn incomplete(key: &str, report: &PullReport) -> Error {
    let reason = if let Some(l) = report.limitation() {
        word(l.message())
    } else if let Some(row) = report
        .existing()
        .into_iter()
        .flatten()
        .find(|r| r.status() == ExistingStatus::Unassessed)
    {
        row.message()
            .map(word)
            .unwrap_or_else(|| "an entry was unassessed".into())
    } else {
        report
            .omitted()
            .into_iter()
            .flatten()
            .find(|r| r.status() == OmittedStatus::ImplementationUnsupported)
            .map_or("an item is unsupported".into(), |r| word(r.message()))
    };
    Error::refuse(format!("cannot prune {key}: {}", text::visible(&reason)))
        .hint("omit --prune to keep the additions")
}
fn verdict(report: &PullReport) -> Status {
    let complete = report.is_complete();
    report
        .existing()
        .into_iter()
        .flatten()
        .fold(Status::Done, |status, row| {
            status.and(match row.status() {
                ExistingStatus::Stale => Status::No,
                ExistingStatus::Unmatched if complete => Status::No,
                ExistingStatus::Unmatched | ExistingStatus::Unassessed => Status::NoVerdict,
                ExistingStatus::Current => Status::Done,
            })
        })
}
fn apply(
    rows: &mut [Row],
    plan: &mut Plan,
    original: &ConformantDocument,
    m: &ArgMatches,
    result: &mut Finish,
) -> Result<()> {
    let flags = many(m, "apply");
    let offered: HashSet<_> = rows
        .iter()
        .filter_map(|r| r.pulled.as_ref())
        .flat_map(|p| p.proposals.iter().map(|e| e.label.as_str()))
        .collect();
    if let Some(s) = flags
        .iter()
        .find(|s| !s.is_empty() && !offered.contains(**s))
    {
        return Err(Error::usage(format!(
            "no proposal named {}",
            json::quoted(s)
        )));
    }
    for row in rows {
        let Some(p) = &mut row.pulled else { continue };
        for proposal in &p.proposals {
            if !proposal.selected(&flags) {
                continue;
            }
            if let Some(full) = &p.selective_snapshot {
                p.additions.for_proposal(full.document(), proposal)?;
                p.additions.apply(plan)?;
            }
            if proposal.label.starts_with("sources/")
                && proposal.writes.iter().any(|(path, value)| {
                    !context::same(
                        plan.doc.value().at(path),
                        value.as_ref().map(JsonValue::view),
                    )
                })
            {
                result.forgotten.push(row.key.clone());
            }
            let (writes, dropped) = proposal.carry(original)?;
            plan.batch(writes)?;
            p.dropped.extend(dropped);
            p.applied.push(proposal.label.clone());
        }
        if flag(m, "prune") {
            let mut removals = Vec::new();
            for e in p
                .report
                .existing()
                .into_iter()
                .flatten()
                .filter(|e| e.status() == ExistingStatus::Unmatched)
            {
                let (map, key) = proposal::target(&e);
                if map == "bindings" {
                    removals.push((label(map, &key), None));
                    p.pruned.push(key);
                }
            }
            plan.batch(removals)?;
        }
        if let Some(ctx) = p.stored.take()
            && one(m, "obi") != "-"
            && !flag(m, "dry-run")
            && !flag(m, "check")
            && prompt::yes(&format!("Store context for {}?", row.key))?
        {
            result.stored.push((row.key.clone(), ctx));
        }
    }
    Ok(())
}
