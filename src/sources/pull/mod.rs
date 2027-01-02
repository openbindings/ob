use super::*;
use crate::service::{
    dropped_by_signals,
    pulls::{NotAllowed, Starts},
};
use edit::{Finish, Plan};
use openbindings::{ConformantDocument, JsonStringRef};
use openbindings_context::Context;
use openbindings_source_pull::{
    AddedEntry, Change, ExistingEntry, ExistingStatus, OmittedEntry, OmittedStatus, PullError,
    PullFailure, PullLimits, PullOutcome, PullReport, PullRequest, PullResult, PullValidationError,
    RelationshipErrorKind, SourcePullerExt,
};
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet, HashSet},
    rc::Rc,
};
mod additions;
mod callbacks;
mod data;
mod describe;
mod legacy;
mod proposal;
mod report;
mod unreferenced;
use additions::Additions;
use proposal::{Dropped, ProposalEdit, Reach, Reliance, Risk};

fn word(s: JsonStringRef<'_>) -> String {
    s.as_str()
        .map(Cow::into_owned)
        .unwrap_or_else(|| s.json().text().into_owned())
}

/// Apply takes the raw entry label as one argument. A NUL cannot be
/// represented in argv, even by a shell that accepts it inside quotes.
fn apply_option(entry: &str) -> Option<String> {
    (!entry.contains('\0')).then(|| text::shell(&format!("--apply={entry}")).into_owned())
}
struct Row<'a> {
    key: String,
    kind: String,
    /// What supplies pull support for the kind: built-in, or a delegate's
    /// registration ID, as ob validate --kinds names it.
    provider: Option<&'a Provider>,
    data: Option<JsonValue>,
    file_options: std::cell::OnceCell<&'static str>,
    pulled: Option<Pulled>,
    prefix_changed: bool,
    skipped: Option<(&'static str, Error)>,
}
impl Row<'_> {
    fn explain(
        &self,
        finding: SourceFinding<'_>,
        hints: &SourceCommands<'_>,
    ) -> FindingExplanation {
        let Some(provider) = self.provider else {
            return FindingExplanation::default();
        };
        let data = self.data.as_ref().map(JsonValue::view);
        let file_options = || {
            *self
                .file_options
                .get_or_init(|| provider.file_refresh_options(data))
        };
        let commands = SourceCommands {
            file_options: matches!(
                finding,
                SourceFinding::ReAdd { .. } | SourceFinding::Pull { .. }
            )
            .then_some(&file_options),
            ..*hints
        };
        provider.explain_finding(finding, data, &commands)
    }
}

struct Pulled {
    // Separate from report.existing so an observation cannot create an
    // --apply target or affect the source's current count or drift verdict.
    supplement: Option<openbindings_source_pull::PullNotice>,
    binding_problems: BTreeMap<String, BindingProblem>,
    /// What the media type of a binding of this source does to a value.
    media_notes: Vec<(String, String)>,
    report: PullReport,
    selective_snapshot: Option<ConformantDocument>,
    additions: Additions,
    proposals: Vec<ProposalEdit>,
    applied: Vec<String>,
    dropped: Vec<Dropped>,
    pruned: Vec<String>,
    stored: Option<Context>,
    /// The context the pull ran with, for a pull run again in this command.
    used: Option<Context>,
    /// The titled form of the kind's source-data schema the source's data
    /// takes, by the kind's title, read for --check.
    form: Option<Form>,
    /// How a passing --check offers to re-add the source with other data,
    /// when it does: the document holds data for it, and this ob runs the
    /// kind's check, which ob source add needs.
    re_add: bool,
    keep_context: Option<Context>,
    /// The pull run again once the proposals a conflict waited on were applied.
    after: Option<After>,
    /// For each entry the latest report omits, in its order, what a conflict
    /// over an operation offers differently.
    differs: Vec<Option<Differs>>,
    /// For a check, for each entry the report omits, in its order, whether it
    /// is a conflict that meets what the document binds from the source,
    /// which fails the check; none for a run that writes.
    meets: Vec<bool>,
    /// Stale schemas outside the bindings this source holds or would add.
    outside_schemas: BTreeSet<String>,
    /// The kind's schemas of the data the run may write.
    schemas: data::Schemas,
}
impl Pulled {
    fn outside(&self, label: &str) -> bool {
        label
            .strip_prefix("schemas/")
            .is_some_and(|key| self.outside_schemas.contains(key))
    }

    fn outside_entry(&self, entry: &ExistingEntry) -> bool {
        !self.outside_schemas.is_empty()
            && matches!(entry.target(), openbindings_source_pull::ExistingTarget::Schema(key) if self.outside_schemas.contains(&word(key)))
    }
}

struct BindingProblem {
    code: String,
    message: String,
    cause: BindingCause,
}
enum BindingCause {
    MissingTarget,
    UnusableBinding,
}
impl BindingProblem {
    fn new(code: String, mut message: String, cause: BindingCause) -> Self {
        // The report supplies the code separately. Some kinds also end their
        // check message with the code, or its unqualified part.
        if let Some((text, suffix)) = message.strip_suffix(')').and_then(|m| m.rsplit_once(" ("))
            && code
                .strip_suffix(suffix)
                .is_some_and(|prefix| prefix.is_empty() || prefix.ends_with('.'))
        {
            message.truncate(text.len());
        }
        Self {
            code,
            message,
            cause,
        }
    }

    fn missing_target(&self) -> bool {
        matches!(self.cause, BindingCause::MissingTarget)
    }
}
/// A titled alternative of the kind's source-data schema: its title, as
/// the kind wrote it.
struct Form {
    title: String,
}
/// What a conflict over an operation of the document offers differently.
struct Differs {
    /// The operation it meets, as a label.
    entry: String,
    /// Which of the operation's schemas differ: `input`, `output` or both.
    slots: Vec<&'static str>,
}
struct After {
    report: PullReport,
    additions: Additions,
}
/// What one pull returned: its result, the document with its additions, the
/// context acquired at a terminal and the context it ran with, the form the
/// source's data takes, and the kind's schemas of it and of binding data.
struct Observed {
    result: PullResult,
    full: ConformantDocument,
    acquired: Option<Context>,
    used: Option<Context>,
    form: Option<Form>,
    re_add: bool,
    keep_context: Option<Context>,
    schemas: data::Schemas,
}
/// Why a source was not pulled: the reason a skipped row's JSON gives, and
/// the error a pull of that source alone fails with, boxed so that a result
/// carrying a skip stays small. Where that error is a refusal that
/// says what it left unwritten, `cause` is its message without that, which
/// a skipped row prints, since a pull of every source still writes what the
/// others give.
struct Skip {
    reason: &'static str,
    error: Box<Error>,
    cause: Option<String>,
    /// The hints a skipped row gives in place of the error's, when they
    /// differ: one that must name the source among the report's rows.
    row_hints: Option<Vec<String>>,
}
impl Skip {
    fn new(reason: &'static str, error: Error) -> Self {
        Self {
            reason,
            error: Box::new(error),
            cause: None,
            row_hints: None,
        }
    }
    /// A source this ob cannot pull, refused when it is named with its
    /// cause and the consequence the pull page's exit 3 row gives, joined
    /// as STYLE S2 joins one.
    fn refusal(reason: &'static str, cause: String, consequence: &str) -> Self {
        Self {
            reason,
            error: Box::new(Error::refuse(format!("{cause}{consequence}"))),
            cause: Some(cause),
            row_hints: None,
        }
    }
    fn hint(mut self, hint: impl Into<String>) -> Self {
        self.error.hints.push(hint.into());
        self
    }
    /// The error a pull of the named source fails with.
    fn error(self) -> Error {
        *self.error
    }
    /// The skipped row a pull of every source keeps: the reason, and the
    /// error with its cause alone.
    fn row(self) -> (&'static str, Error) {
        let mut error = *self.error;
        if let Some(cause) = self.cause {
            error.message = cause;
        }
        if let Some(hints) = self.row_hints {
            error.hints = hints;
        }
        (self.reason, error)
    }
}
fn unreadable(error: Error) -> Skip {
    Skip::new("unreadable", error)
}
/// A source whose pull executes and was not confirmed: refused when it is
/// named, and not run in a pull of every source, which still writes what the
/// others give.
fn unconfirmed(key: &str) -> Skip {
    Skip {
        cause: Some(format!(
            "execution was not confirmed; source {} was not run",
            text::visible(key)
        )),
        ..unreadable(prompt::unconfirmed())
    }
}

// One command retains checked results from several independent role calls. Also
// account for the lists ob expands to describe shared and contested edits.
fn reserve(remaining: &mut usize, bytes: usize) -> Result<()> {
    *remaining = remaining.checked_sub(bytes).ok_or_else(|| {
        Error::refuse(format!(
            "the combined pull report exceeds the {} MiB memory limit",
            PullLimits::default().max_relationship_allocation_bytes >> 20
        ))
        .hint("pull fewer sources at a time")
    })?;
    Ok(())
}

// Spend only the space left after all mandatory source reads, checks and
// edits. Keep at most one MiB of optional encoded notices across sources.
fn supplement(rows: &mut [Row], remaining: usize, control: &CancellationToken) -> Result<()> {
    let mut room = remaining.min(1 << 20);
    for row in rows {
        let (Some(p), Some(provider), Some(data)) = (&mut row.pulled, row.provider, &row.data)
        else {
            continue;
        };
        if control.is_cancelled() {
            return Err(Error::cancelled(&row.kind, "source discovery"));
        }
        if room == 0 {
            break;
        }
        // The evidence refers to the input snapshot. Do not present it for
        // a different description after an edit.
        if p.applied.iter().any(|key| key.starts_with("sources/")) {
            continue;
        }
        let notice = provider.pull_notice(data, room, control);
        if control.is_cancelled() {
            return Err(Error::cancelled(&row.kind, "source discovery"));
        }
        if let Some(note) = notice
            && let Some(left) = room.checked_sub(note.value().value().text().len())
        {
            room = left;
            p.supplement = Some(note);
        }
    }
    Ok(())
}

pub(super) fn run(
    loaded: &Loaded,
    doc: &Document,
    m: &ArgMatches,
    registry: &Registry,
    io: &mut Output,
    warnings: &Warnings,
) -> Result<Status> {
    let keys = source_keys(doc, m)?;
    let all = !m.contains_id("key");
    let explicit = context::supplied(m)?;
    let mut result = Finish::new(vec![], String::new());
    let Pulling {
        mut rows,
        mut plan,
        mut status,
        remaining,
    } = pulling(
        Pull {
            loaded,
            keys,
            all,
            explicit: explicit.as_ref(),
            m,
            registry,
            warnings,
        },
        Plan::new(doc),
        &mut result,
    )?;
    // -q, which only a check takes, answers through the exit status (R11).
    if flag(m, "quiet") {
        return Ok(status);
    }
    supplement(&mut rows, remaining, &CancellationToken::new())?;
    // Buffer text until validation and publication succeed. The report is
    // the same text in every mode, on standard error as every edit's
    // summary is, or for --check, whose result it is, on standard output
    // (report::report), where -F json prints the JSON report in its place:
    // -F json changes standard output only, so the warnings and hints stay
    // on standard error (STYLE S1).
    let mut rendered = Output::default();
    let mut callback_count = 0;
    if flag(m, "describe-service") {
        let [row] = rows.as_slice() else {
            return Err(Error::usage("identify one service source"));
        };
        let (complete, added) = callbacks::apply(
            row,
            doc,
            &mut plan,
            &mut result,
            &mut rendered,
            m,
            remaining,
        )?;
        callback_count = added;
        if !complete {
            status = status.and(Status::NoVerdict);
        }
    }
    let (fields, mut notes, mut summary) =
        report::render(&rows, &plan.doc, m, &mut rendered, None)?;
    if callback_count > 0 {
        let verb = if preview(m) { "would add" } else { "added" };
        let what = if callback_count == 1 {
            "callback operation and dependency"
        } else {
            "callback operations and dependencies"
        };
        let note = format!("{verb} {callback_count} {what}");
        summary = match summary.strip_prefix("no change; ") {
            Some(rest) => format!("{note}; {rest}"),
            None if summary == "no change" || summary.is_empty() => note,
            _ => format!("{summary}; {note}"),
        };
    }
    if flag(m, "check") {
        for warning in std::mem::take(&mut notes.warnings) {
            warnings.add(warning);
        }
        if one(m, "format") == "json" {
            // A check writes nothing, so a change, which says what was or
            // would be written, does not apply: the exit status is its
            // answer (section 5, choice 79).
            json::report(
                &mut io.out(),
                vec![
                    ("document", Json::string(one(m, "obi"))),
                    ("applied", Json::Bool(false)),
                    ("sources", fields),
                ],
                warnings,
            )?;
        } else {
            io.append(rendered);
            if !summary.is_empty() {
                crate::output::summary(&mut report::report(io, m), &summary)?;
            }
        }
        warnings.print(&mut io.warnings())?;
    } else {
        if flag(m, "prune") {
            warn_pruned_fields(doc, &plan.doc, &rows, flag(m, "dry-run"), &mut notes);
            let unbound = unbound_after_prune(doc, &plan.doc, &rows);
            let verb = if flag(m, "dry-run") {
                "would have"
            } else {
                "has"
            };
            for op in &unbound {
                writeln!(
                    rendered.err(),
                    "{} {verb} no bindings left",
                    text::visible(op)
                )?;
            }
            result.fields.push(("unboundOperations", strings(unbound)));
        }
        unreferenced::warn(doc, &plan.doc, &rows, m, &mut notes);
        data::warn(&rows, &plan.doc, loaded, m, &mut notes);
        result.fields.push(("sources", fields));
        result.summary = summary;
        result.warnings = std::mem::take(&mut notes.warnings);
        let mut edit = Output::default();
        edit::finish(
            "pull", loaded, m, plan, result, &mut edit, warnings, registry,
        )?;
        io.append_edit(rendered, edit, m);
    }
    notes.write(io)?;
    Ok(status)
}
/// What a pull of some sources is made with: the document as it reads it,
/// the sources, whether they are every source of it, the --context given,
/// and the command's options, providers and warnings.
struct Pull<'a> {
    loaded: &'a Loaded,
    keys: Vec<&'a str>,
    all: bool,
    explicit: Option<&'a Context>,
    m: &'a ArgMatches,
    registry: &'a Registry,
    warnings: &'a Warnings,
}
/// What a pull made of the document: a row for each source, the plan with
/// its changes, and the exit status.
struct Pulling<'a> {
    remaining: usize,
    rows: Vec<Row<'a>>,
    plan: Plan,
    status: Status,
}
/// Pull the sources into `plan`, whose document is the one `loaded` reads,
/// and apply what the options ask for, recording in `result` the context
/// the run forgets or stores.
fn pulling<'a>(pull: Pull<'a>, mut plan: Plan, result: &mut Finish) -> Result<Pulling<'a>> {
    let Pull {
        loaded,
        keys,
        all,
        explicit,
        m,
        registry,
        warnings,
    } = pull;
    let doc = plan.doc.clone();
    // The delegates a warning has said --context is not sent to.
    let mut unsent = HashSet::new();
    let mut remaining = PullLimits::default().max_relationship_allocation_bytes;
    let mut rows = Vec::new();
    let mut status = Status::Done;
    let original = if crate::native::enabled(m) {
        by_value(&doc)?
    } else {
        loaded
            .validation
            .conformant()
            .ok_or_else(|| Error::refuse("source pull requires a conformant document"))?
    };
    let mut proof = original.clone();
    let rt = runtime()?;
    let command = Command {
        loaded,
        registry,
        m,
        rt: &rt,
        starts: &Starts::new(flag(m, "yes"), flag(m, "quiet")),
        warnings,
    };
    let check = flag(m, "check");
    for key in keys {
        let source = entry(&doc, m, key)?;
        let stored = prefix(source, key)?;
        let requested = arg(m, "prefix");
        let kind = source
            .get("kind")
            .and_then(JsonRef::as_str)
            .ok_or_else(|| Error::refuse("source has no kind"))?;
        let mut row = Row {
            key: key.into(),
            kind: (*kind).to_owned(),
            provider: registry.get(&kind).filter(|p| p.puller().is_some()),
            file_options: Default::default(),
            data: source.get("data").map(|v| v.to_owned()),
            pulled: None,
            skipped: None,
            prefix_changed: false,
        };
        if explicit.is_some()
            && let Some(id) = row
                .provider
                .map(Provider::origin)
                .filter(|id| *id != "built-in")
            && unsent.insert(id.to_owned())
        {
            warnings.warn(crate::install::bridge::context_unsent(id));
        }
        match command.observe(&kind, key, &proof, Run::First(explicit)) {
            Ok(observed) => {
                let mut pulled = stage(&mut row, observed, m, &rows, &mut remaining)?;
                if !check {
                    if let Some(value) = requested.filter(|value| Some(*value) != stored.as_deref())
                    {
                        store_prefix(&mut plan, key, value)?;
                        row.prefix_changed = true;
                    }
                    pulled.additions.apply(&mut plan)?;
                    if row.prefix_changed || pulled.additions.counts(false) != [0, 0, 0] {
                        proof = selected_proof(&plan.doc, command.m)?;
                    }
                }
                row.pulled = Some(pulled);
            }
            Err(skip)
                if all && skip.error.status != Status::Cancelled && skip.reason != "refused" =>
            {
                row.skipped = Some(skip.row());
                status = status.and(Status::NoVerdict);
            }
            Err(skip) => return Err(skip.error()),
        }
        rows.push(row);
    }
    // A later source may have added another realizer of an earlier proposal's
    // operation, or another operation that reaches what a proposal writes.
    let mut reach = None;
    let allowance = proposal::Allowance::new();
    for row in &mut rows {
        let Some(pull) = row.pulled.as_mut() else {
            continue;
        };
        let conflicts = check && has_conflict(&pull.report);
        if pull.proposals.is_empty() && !conflicts {
            continue;
        }
        let mut operations = binding_operations(&plan.doc, &row.key)
            .map(|(_, op)| op)
            .peekable();
        if pull.proposals.is_empty() && operations.peek().is_none() {
            let omitted = pull.report.omitted().map_or(0, |items| items.len());
            pull.meets.resize(omitted, false);
            continue;
        }
        let graph = match &mut reach {
            Some(graph) => graph,
            None => reach.insert(Reach::of(&plan.doc)?),
        };
        if conflicts
            || pull
                .proposals
                .iter()
                .any(|p| p.label.starts_with("schemas/"))
        {
            let bindings = SourceBindings::new(&pull.report, operations);
            scope_entries(pull, &bindings, graph, check);
        }
        if pull.proposals.is_empty() {
            continue;
        }
        let pulled = pull.additions.read_into(&plan.doc);
        for p in &mut pull.proposals {
            p.find_affected(
                &plan.doc,
                original.document(),
                graph,
                &row.key,
                &mut remaining,
            )?;
            p.judge(&plan.doc, &pulled, &allowance);
        }
    }
    if let Some(graph) = reach.as_ref() {
        proposal::contests(&mut rows, &plan.doc, graph, check, &mut remaining)?;
        proposal::guard_combinations(
            &mut rows,
            &plan.doc,
            &original,
            graph,
            many(m, "apply"),
            &mut remaining,
            &allowance,
        )?;
        // Legacy records are opaque author data. Never let retiring their
        // old suppression rule turn a plain --apply into an overwrite. Its
        // bulk plan is hypothetical, so it charges nothing a later step needs.
        legacy::guard(&mut rows, &doc, &plan.doc, &original, graph, m, remaining)?;
    }
    if proposals(&rows).any(|p| !p.unassessed.is_empty()) {
        status = status.and(Status::NoVerdict);
    }
    apply(&mut rows, &mut plan, &original, m, result)?;
    repull(&mut rows, &mut plan, command, &mut remaining)?;
    if check {
        for pull in rows.iter().filter_map(|row| row.pulled.as_ref()) {
            status = status.and(verdict(pull));
        }
    }
    Ok(Pulling {
        rows,
        plan,
        status,
        remaining,
    })
}
fn proposals<'a>(rows: &'a [Row<'_>]) -> impl Iterator<Item = &'a ProposalEdit> {
    rows.iter()
        .filter_map(|row| row.pulled.as_ref())
        .flat_map(|pull| &pull.proposals)
}
/// The plain pull ob source add --pull runs once source `key` is checked
/// (Decision 8): of that one source, against `plan`'s document, the one the
/// add writes, in the same write. Its additions are written, its conflicts
/// left out and reported, its proposals listed; a refused pull fails the add,
/// which writes nothing. `context` is what the add's --context gave, or the
/// context the add kept or acquired for the new entry.
pub(super) struct AfterAdd {
    /// The plan with the add's change and the pull's.
    pub plan: Plan,
    /// The pull's report, which the add prints before its summary.
    pub rendered: Output,
    /// The pull's JSON report: its sources, as ob source pull reports them.
    pub report: Json,
    /// The pull's closing line.
    pub summary: String,
    /// The pull's warnings, after the add's.
    pub warnings: Vec<Warning>,
    /// The pull's hints, after everything the add prints.
    pub hints: Hints,
    /// What the pull ends with, and so the add.
    pub status: Status,
}
/// The next steps a pull leaves.
pub(super) struct Hints(report::Notes);
impl Hints {
    pub fn write(self, io: &mut Output) -> Result<()> {
        self.0.write(io)
    }
}
#[allow(clippy::too_many_arguments)]
pub(super) fn after_add(
    loaded: &Loaded,
    plan: Plan,
    key: &str,
    context: Option<&Context>,
    kept: Option<&Context>,
    m: &ArgMatches,
    registry: &Registry,
    warnings: &Warnings,
    result: &mut Finish,
) -> Result<AfterAdd> {
    // The document as the add leaves it, which the pull reads.
    let validation = plan.doc.validate().map_err(|e| {
        Error::refuse(format!(
            "after adding source {}, the document declares unsupported version {}",
            text::visible(key),
            text::visible(e.declared())
        ))
        .hint("restore its supported openbindings version")
    })?;
    let added = Loaded {
        name: loaded.name.clone(),
        text: plan.doc.as_bytes().into(),
        validation,
        within: None,
        origin: None,
        by: None,
    };
    let doc = plan.doc.clone();
    let Pulling {
        mut rows,
        plan,
        status,
        ..
    } = pulling(
        Pull {
            loaded: &added,
            keys: vec![key],
            all: false,
            explicit: context,
            m,
            registry,
            warnings,
        },
        plan,
        result,
    )?;
    if let Some(stored) = result
        .stored
        .iter()
        .rev()
        .find(|(source, _)| source == key)
        .map(|(_, ctx)| ctx)
        .or(kept)
        && let Some(pull) = rows
            .iter_mut()
            .find(|row| row.key == key)
            .and_then(|r| r.pulled.as_mut())
    {
        pull.keep_context = Some(stored.clone());
    }
    let mut rendered = Output::default();
    let (fields, mut notes, summary) =
        report::render(&rows, &plan.doc, m, &mut rendered, Some(&result.warnings))?;
    unreferenced::warn(&doc, &plan.doc, &rows, m, &mut notes);
    data::warn(&rows, &plan.doc, &added, m, &mut notes);
    result.warnings.retain(|w| {
        !notes
            .replaces
            .iter()
            .any(|hint| w.details_for_hint(hint).is_some())
    });
    Ok(AfterAdd {
        plan,
        rendered,
        report: Json::Object(vec![("sources", fields)]),
        summary,
        warnings: std::mem::take(&mut notes.warnings),
        hints: Hints(notes),
        status,
    })
}
/// The refusal of --pull on ob source add for a kind this ob cannot pull,
/// given before anything runs, in the words a pull of the source gives.
pub(super) fn unpullable(
    registry: &Registry,
    provider: &Provider,
    key: &str,
    described: &KindDescription,
) -> Error {
    let no_data = keeps_no_data(provider, described);
    unsupported(registry, provider.kind(), key, no_data).error()
}
/// Whether a source of this kind has no data that a pull could read. A delegate can pull
/// one without data all the same, so ob knows this of its own kinds alone.
fn keeps_no_data(provider: &Provider, described: &KindDescription) -> bool {
    provider.origin() == "built-in" && described.source_data().is_none()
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
const PULL_SETTINGS: &str = "x-ob-pull";

fn prefix<'a>(source: JsonRef<'a>, key: &str) -> Result<Option<Cow<'a, str>>> {
    let Some(settings) = source.get(PULL_SETTINGS) else {
        return Ok(None);
    };
    let path = format!("{}/{PULL_SETTINGS}", label("sources", key));
    if settings.members().is_none() {
        return Err(Error::usage(format!(
            "{path} must be an object holding pull settings"
        )));
    }
    if settings.get("prefix").is_none() {
        return Ok(None);
    }
    settings
        .get("prefix")
        .and_then(JsonRef::as_str)
        .filter(|s| openbindings::is_valid_name(s))
        .map(Some)
        .ok_or_else(|| {
            Error::usage(format!(
                "{path}/prefix must be a string containing a nonempty OpenBindings name (OBI-04)"
            ))
        })
}

fn store_prefix(plan: &mut Plan, key: &str, value: &str) -> Result<()> {
    let path = format!("{}/{PULL_SETTINGS}", label("sources", key));
    let edit = if plan.doc.value().at(&path).is_some() {
        (format!("{path}/prefix"), string(value)?)
    } else {
        (
            path,
            JsonValue::from_serializable(&std::collections::BTreeMap::from([("prefix", value)]))
                .map_err(|e| Error::usage(e.to_string()))?,
        )
    };
    plan.batch(vec![(edit.0, Some(edit.1))])
}

/// The command whose rows list what the sources this run pulls offer.
fn offers(m: &ArgMatches) -> String {
    let mut command = format!("ob source pull {}", hint_document(one(m, "obi")));
    for key in many(m, "key") {
        command.push(' ');
        command.push_str(&text::shell(key));
    }
    command + " --check"
}
/// What the run keeps of one pull.
fn stage(
    row: &mut Row,
    observed: Observed,
    m: &ArgMatches,
    prior: &[Row],
    remaining: &mut usize,
) -> Result<Pulled> {
    let Observed {
        result,
        full,
        acquired: stored,
        used,
        form,
        re_add,
        keep_context,
        schemas,
    } = observed;
    reserve(remaining, result.value().value().text().len())?;
    reserve(remaining, schemas.bytes())?;
    let report = result.report();
    let commands = SourceCommands {
        keep_context: keep_context.as_ref(),
        ..SourceCommands::new(one(m, "obi"), &row.key)
    };
    if flag(m, "prune") && !can_prune(row, &report, &commands) {
        let error = prune_refusal(row, &report, re_add, &commands);
        // The hint describes the command with --prune omitted. Only a pull
        // without --add can name several sources.
        let mut without_prune = m.clone();
        without_prune.remove_one::<bool>("prune");
        let earlier = many(m, "apply").iter().all(|entry| entry.is_empty())
            && prior
                .iter()
                .filter_map(|row| row.pulled.as_ref())
                .any(|p| p.report.added().len() > 0);
        let adds = earlier
            || Additions::select(&result, full.document(), &without_prune)
                .is_ok_and(|additions| additions.counts(true) != [0, 0, 0]);
        return Err(if adds {
            error.hint("omit --prune to keep the additions")
        } else {
            error
        });
    }
    let differs = differing(&report, full.document());
    let mut additions = Additions::select(&result, full.document(), m)?;
    let proposals = proposal::offered(&report, full.document());
    additions.find_unneeded(&report, full.document(), &proposals);
    let binding_problems = binding_problems(row, &report, &full, one(m, "obi"));
    let media_notes = media_notes(row, &full);
    let mut pull = Pulled {
        supplement: None,
        binding_problems,
        media_notes,
        report,
        selective_snapshot: None,
        additions,
        proposals,
        stored,
        used,
        form,
        re_add,
        keep_context,
        after: None,
        differs,
        meets: vec![],
        outside_schemas: BTreeSet::new(),
        schemas,
        applied: vec![],
        dropped: vec![],
        pruned: vec![],
    };
    if !pull.proposals.is_empty() && !many(m, "apply").is_empty() && pull.additions.has_unselected()
    {
        reserve(remaining, full.document().as_bytes().len())?;
        pull.selective_snapshot = Some(full);
    }
    Ok(pull)
}

fn media_notes(row: &Row, document: &ConformantDocument) -> Vec<(String, String)> {
    let Some(provider) = row.provider else {
        return Vec::new();
    };
    (document.bindings().into_iter().flatten())
        .filter(|binding| binding.source_key() == row.key)
        .filter_map(|binding| {
            let note = provider.media_note(&binding)?;
            Some((format!("bindings/{}", binding.key()), note))
        })
        .collect()
}

/// A kind can identify a binding that refuses every call even in a partial
/// inventory. Confirming a missing target still requires an exhaustive pull.
fn binding_problems(
    row: &Row,
    report: &PullReport,
    document: &ConformantDocument,
    path: &str,
) -> BTreeMap<String, BindingProblem> {
    let Some(provider) = row.provider else {
        return BTreeMap::new();
    };
    let hints = SourceCommands::new(path, &row.key);
    let absent = |code: &str, message: &str| {
        row.explain(
            SourceFinding::Check {
                code,
                message,
                remedy: None,
            },
            &hints,
        )
        .target_absent
    };
    report
        .existing()
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let ("bindings", key) = proposal::target(&entry) else {
                return None;
            };
            // Pull has already judged this entry current.
            if entry.status() == ExistingStatus::Current {
                return None;
            }
            let label = format!("bindings/{key}");
            let notice = entry.notices().into_iter().flatten().find_map(|notice| {
                let message = row
                    .explain(SourceFinding::BindingNotice(&notice), &hints)
                    .unusable_binding?;
                Some((word(notice.code()), message))
            });
            let (code, message, cause) = if let Some((code, message)) = notice {
                (code, message, BindingCause::UnusableBinding)
            } else if let crate::kinds::BindingCheck::Problem(problem) =
                provider.check_binding(document, &key)
            {
                let cause = if absent(&problem.code, &problem.message) {
                    if !report.exhaustive() {
                        return None;
                    }
                    BindingCause::MissingTarget
                } else {
                    BindingCause::UnusableBinding
                };
                (problem.code, problem.message, cause)
            } else {
                let code = word(entry.reason_code()?);
                let message = word(entry.message()?);
                if !report.exhaustive() || !absent(&code, &message) {
                    return None;
                }
                (code, message, BindingCause::MissingTarget)
            };
            Some((label, BindingProblem::new(code, message, cause)))
        })
        .collect()
}

#[test]
fn legacy_records_do_not_change_kind_checks() {
    use std::{cell::RefCell, rc::Rc};

    let doc = Document::parse(
        r#"{
        "openbindings":"0.2.0", "operations":{"op":{}},
        "sources":{"s":{"kind":"test@1","x-ob-pull":{"kept":{"saved":"digest"}}}},
        "bindings":{
            "ordinary":{"operation":"op","source":"s"}, "named":{"operation":"op","source":"s"},
            "saved":{"operation":"op","source":"s"}, "gone":{"operation":"op","source":"s"}
        }
    }"#,
    )
    .unwrap();
    let report = PullReport::from_json(JsonValue::parse(r#"{
        "added":[], "exhaustive":true, "existing":[
            {"binding":"ordinary","status":"current"}, {"binding":"named","status":"current"},
            {"binding":"saved","status":"current"},
            {"binding":"gone","status":"unmatched","reasonCode":"absent","message":"Target removed."}
        ]
    }"#).unwrap()).unwrap();
    let checked = Rc::new(RefCell::new(Vec::new()));
    let calls = checked.clone();
    let provider = crate::source_cases::test_registry()
        .get("test@1")
        .unwrap()
        .clone()
        .with_binding_check(Rc::new(move |_, key| {
            calls.borrow_mut().push(key.to_owned());
            crate::kinds::BindingCheck::Met
        }));
    let row = Row {
        key: "s".into(),
        kind: "test@1".into(),
        provider: Some(&provider),
        data: None,
        file_options: Default::default(),
        pulled: None,
        prefix_changed: false,
        skipped: None,
    };
    binding_problems(&row, &report, &conformant(&doc).unwrap(), "doc");
    assert_eq!(*checked.borrow(), ["gone"]);
}

/// For each entry `report` omits, in its order, which schemas of the
/// operation a conflict meets (`existing`, `operations/<key>`) the item
/// offers differently, so the conflict's row and the report say what differs;
/// none for one that is no conflict over an operation. ob judges as the Source Puller judges an entry
/// unchanged: the comparison profile's identity, each reference spelled the
/// same on both sides a leaf, whose target the report accounts for apart.
/// Both read in `full`, the document with the pull's additions, where the
/// item's references resolve. A side ob cannot show identical differs.
fn differing(report: &PullReport, full: &Document) -> Vec<Option<Differs>> {
    use openbindings_schema_comparison as profile;
    let context = profile::ComparisonContext::new(full.value().clone());
    let schema = |value: Option<JsonRef<'_>>| value.map(|v| context.schema(v.to_owned()));
    // An offered schema is the provider's value, never a schema the document
    // contains, even when a provider hands back part of its own source data:
    // compare a detached copy, whose pointer references still start at `full`.
    let offered_schema = |value: Option<JsonRef<'_>>| {
        value.and_then(|v| {
            crate::document_limits::value(v.text().as_bytes())
                .ok()
                .map(|v| context.schema(v))
        })
    };
    report
        .omitted()
        .into_iter()
        .flatten()
        .map(|o| {
            let entry = o.existing().map(word)?;
            let key = entry
                .strip_prefix("operations/")
                .filter(|key| o.status() == OmittedStatus::Conflict && !key.contains('/'))?;
            let operation = full.value().at(&format!("/operations/{key}"))?;
            let offered = o.offered()?;
            let slots = ["input", "output"]
                .into_iter()
                .filter(|slot| {
                    let identical = profile::identical_with_references(
                        schema(operation.get(slot)).as_ref(),
                        offered_schema(offered.get(slot)).as_ref(),
                        &|_| true,
                        &crate::compare::limits(),
                    );
                    !matches!(identical, Ok(true))
                })
                .collect();
            Some(Differs { entry, slots })
        })
        .collect()
}
/// The label of what a conflict touches, as a pointer: `schemas/<key>`,
/// `operations/<key>` or `operations/<key>/input|output`.
fn conflict_pointer(label: &str) -> Option<String> {
    // These labels are validated by the SDK and already escape each token.
    Some(format!("/{label}"))
}
/// Whether a proposal writes what a conflict touches, or within it.
fn resolves(conflict: &OmittedEntry, proposal: &ProposalEdit) -> bool {
    let labels = conflict
        .existing()
        .map(word)
        .into_iter()
        .chain(conflict.through().into_iter().flatten().map(word));
    labels.filter_map(|l| conflict_pointer(&l)).any(|at| {
        proposal.writes.iter().any(|(path, _)| {
            let within = |a: &str, b: &str| {
                a == b || a.strip_prefix(b).is_some_and(|rest| rest.starts_with('/'))
            };
            within(path, &at) || within(&at, path)
        })
    })
}
/// Pull a source again when this run applied a proposal one of its
/// conflicts waited on, so the run can report the newly offered item and
/// add it if selected. Additions never resolve a conflict
/// (they add keys the document lacked), so one more pull is enough.
fn repull(
    rows: &mut [Row],
    plan: &mut Plan,
    command: Command<'_>,
    remaining: &mut usize,
) -> Result<()> {
    for row in rows {
        let Some(p) = row.pulled.as_mut() else {
            continue;
        };
        let waited = p
            .report
            .omitted()
            .into_iter()
            .flatten()
            .filter(|o| o.status() == OmittedStatus::Conflict)
            .any(|o| {
                p.proposals
                    .iter()
                    .any(|q| p.applied.contains(&q.label) && resolves(&o, q))
            });
        if !waited {
            continue;
        }
        let proof = selected_proof(&plan.doc, command.m)?;
        let observed = command
            .observe(&row.kind, &row.key, &proof, Run::Again(p.used.as_ref()))
            .map_err(Skip::error)?;
        reserve(remaining, observed.result.value().value().text().len())?;
        let mut additions =
            Additions::after_apply(&observed.result, observed.full.document(), command.m)?;
        additions.apply(plan)?;
        let report = observed.result.report();
        let proposals = proposal::offered(&report, observed.full.document());
        additions.find_unneeded(&report, observed.full.document(), &proposals);
        p.differs = differing(&report, observed.full.document());
        p.after = Some(After { report, additions });
    }
    Ok(())
}
fn warn_pruned_fields(
    before: &Document,
    after: &Document,
    rows: &[Row],
    dry: bool,
    notes: &mut report::Notes,
) {
    let old = before.value().get("bindings");
    let mut added = BTreeMap::<_, Vec<_>>::new();
    for (key, binding) in entries(after.value().view(), "bindings") {
        if old.is_none_or(|bindings| bindings.get(key).is_none())
            && let Some(operation) = binding.get("operation").and_then(JsonRef::as_str)
        {
            added.entry(operation).or_default().push(text::visible(key));
        }
    }
    for key in rows
        .iter()
        .filter_map(|row| row.pulled.as_ref())
        .flat_map(|p| &p.pruned)
    {
        let Some(binding) = old.and_then(|bindings| bindings.get(key)) else {
            continue;
        };
        let fields: Vec<_> = binding
            .members()
            .into_iter()
            .flatten()
            .filter_map(|member| {
                let name = member.name.as_str()?;
                (matches!(&*name, "description" | "preference" | "idempotent")
                    || name.starts_with("x-"))
                .then(|| match name {
                    Cow::Borrowed(name) => text::visible(name),
                    Cow::Owned(name) => Cow::Owned(text::visible(&name).into_owned()),
                })
            })
            .collect();
        if !fields.is_empty() {
            let verb = if dry { "would discard" } else { "discarded" };
            let (field, those) = if fields.len() == 1 {
                ("field", "that field")
            } else {
                ("fields", "those fields")
            };
            let fields = text::series(&fields, "and");
            let mut warning = format!(
                "pruning binding {} {verb} its authored {field} {fields}",
                text::visible(key)
            );
            if let Some(operation) = binding.get("operation").and_then(JsonRef::as_str)
                && let Some(replacements) = added.get(&*operation)
            {
                let replacements = text::series(replacements, "and");
                warning.push_str(&format!(
                    ". Pull adds {replacements} for operation {} without carrying {those} over",
                    text::visible(&operation)
                ));
            }
            notes.warn(warning);
        }
    }
}

/// All sources contribute to the final set of bindings for an operation.
fn unbound_after_prune<'a>(
    doc: &'a Document,
    edited: &Document,
    rows: &[Row],
) -> BTreeSet<Cow<'a, str>> {
    let pruned: HashSet<_> = rows
        .iter()
        .filter_map(|r| r.pulled.as_ref())
        .flat_map(|p| p.pruned.iter().map(String::as_str))
        .collect();
    if pruned.is_empty() {
        return BTreeSet::new();
    }
    let mut unbound: BTreeSet<_> = entries(doc.value().view(), "bindings")
        .filter(|(key, _)| pruned.contains(key))
        .filter_map(|(_, binding)| binding.get("operation")?.as_str())
        .collect();
    for (_, binding) in entries(edited.value().view(), "bindings") {
        if let Some(op) = binding.get("operation").and_then(JsonRef::as_str) {
            unbound.remove(&*op);
        }
    }
    unbound
}
fn pull_request(doc: &ConformantDocument, key: &str, prefix: Option<&str>) -> Result<PullRequest> {
    let request = PullRequest::new(doc.clone(), key);
    match prefix {
        Some(value) => request.with_key_prefix(value).map_err(|e| {
            Error::usage(format!(
                "cannot set the prefix for source {}: {e}",
                text::visible(key)
            ))
            .hint("correct --prefix or the stored source prefix")
        }),
        None => Ok(request),
    }
}
pub(super) fn by_value(doc: &Document) -> Result<ConformantDocument> {
    let proof = doc
        .assess(Vec::new(), Default::default())
        .ok()
        .and_then(|a| a.conformant())
        .ok_or_else(|| Error::refuse("source pull requires a conformant by-value document"))?;
    if proof.uses_native_references() {
        return Err(Error::refuse(
            "source pull cannot edit through native references",
        ));
    }
    Ok(proof)
}

fn selected_proof(doc: &Document, m: &ArgMatches) -> Result<ConformantDocument> {
    if crate::native::enabled(m) {
        by_value(doc)
    } else {
        conformant(doc)
    }
}

fn conformant(doc: &Document) -> Result<ConformantDocument> {
    let checked = doc.validate().map_err(|e| {
        Error::refuse(format!(
            "the selected changes declare OpenBindings {}",
            text::visible(e.declared())
        ))
        .hint("keep the document on the supported line")
    })?;
    checked.conformant().ok_or_else(|| {
        let mut problem =
            Error::refuse("the selected changes do not produce a conformant document");
        if let Some(finding) = checked.report().findings.first() {
            let at = finding
                .location
                .as_ref()
                .and_then(|l| l.pointer.as_ref())
                .map(text::at)
                .unwrap_or_else(|| "/".into());
            problem.details.push(format!(
                "{} at {at}: {}",
                finding.rule,
                text::visible(&finding.message)
            ));
        }
        problem.hint("inspect the entries with --check -F json and select compatible changes")
    })
}

/// How a pull gets its context: the first pull of a source in a command
/// takes --context or the stored context, and asks first when it executes;
/// a pull run again takes the context the first ran with, and asks nothing that
/// was answered.
#[derive(Clone, Copy)]
enum Run<'a> {
    First(Option<&'a Context>),
    Again(Option<&'a Context>),
}
/// What every pull of one command is made with.
#[derive(Clone, Copy)]
struct Command<'a> {
    loaded: &'a Loaded,
    registry: &'a Registry,
    m: &'a ArgMatches,
    rt: &'a tokio::runtime::Runtime,
    starts: &'a Rc<Starts>,
    warnings: &'a Warnings,
}
impl Command<'_> {
    fn observe(
        self,
        kind: &str,
        key: &str,
        doc: &ConformantDocument,
        run: Run<'_>,
    ) -> std::result::Result<Observed, Skip> {
        let Self {
            loaded,
            registry,
            m,
            rt,
            starts,
            warnings,
        } = self;
        let (explicit, again) = match run {
            Run::First(context) => (context, false),
            Run::Again(context) => (context, true),
        };
        let no = |no_data| unsupported(registry, kind, key, no_data);
        let provider = registry.get(kind).ok_or_else(|| no(false))?;
        let Some(puller) = provider.puller() else {
            // Nobody asks a delegate again for this.
            let no_data = provider.origin() == "built-in"
                && describe(provider, rt).is_ok_and(|it| keeps_no_data(provider, &it));
            return Err(no(no_data));
        };
        let kind_description = describe(provider, rt).map_err(unreadable)?;
        let description = kind_description
            .pull()
            .ok_or_else(|| no(keeps_no_data(provider, &kind_description)))?;
        // Some sources of a kind can run a program and others not. Where the kind tells
        // ob of its programs, ob asks about each one, just before its start.
        let asked_at_its_start = provider.runs_programs();
        // A pull run again in the same command was already consented to.
        if !again && description.executes() && !asked_at_its_start {
            let sentence = description.description().as_str();
            let execution = prompt::Execution {
                provider,
                job: "pull",
                source: key,
                sentence: sentence.as_deref().unwrap_or("the pull executes"),
            };
            if !prompt::confirmed(&execution, m).map_err(unreadable)? {
                return Err(unconfirmed(key));
            }
        }
        let path = one(m, "obi");
        let source = doc
            .source(key)
            .ok_or_else(|| unreadable(Error::usage("missing source")))?;
        // ob source add refuses a kind whose description, from the provider
        // pull uses too, has no check.
        let data = source.value().get("data");
        let re_add = data.is_some() && kind_description.check().is_some();
        // A check reads the form the source's data takes; a run that writes
        // keeps the schemas of what it writes.
        let (form, schemas) = if flag(m, "check") {
            let form = form(kind_description.source_data(), source.value().get("data"));
            (form, data::Schemas::default())
        } else {
            (None, data::Schemas::of(&kind_description))
        };
        let builtin = provider.origin() == "built-in";
        let stored = if !builtin || again {
            None
        } else if explicit.is_none() {
            context::load(path, key, source.value()).map_err(unreadable)?
        } else if re_add && provider.credentials_stay_bound() {
            // With explicit context the store is only consulted for advice.
            context::load(path, key, source.value()).ok().flatten()
        } else {
            None
        };
        let keep_context = stored
            .as_ref()
            .filter(|_| re_add && provider.credentials_stay_bound())
            .cloned();
        let mut ctx = if builtin {
            explicit.cloned().or(stored)
        } else {
            None
        };
        let source_prefix = prefix(source.value(), key).map_err(unreadable)?;
        let prefix = arg(m, "prefix").or(source_prefix.as_deref());
        let request = pull_request(doc, key, prefix).map_err(unreadable)?;
        let mut acquired = None;
        loop {
            let used = ctx.clone();
            let mut request = request.clone();
            let answer =
                crate::install::answer::Answer::pull(provider.origin(), &request, ctx.as_ref())
                    .map_err(|e| {
                        unreadable(
                            Error::refuse(format!(
                                "cannot prepare the pull for source {}: {e}",
                                text::visible(key)
                            ))
                            .hint("reduce the source input and retry"),
                        )
                    })?;
            if let Some(value) = ctx.take() {
                request = request.with_context(value);
            }
            let limits = pull_limits(&request);
            let pull = crate::install::answer::run(
                answer,
                puller.pull_source_with_limits(request, CancellationToken::new(), limits),
            );
            let pulled = rt.block_on(async {
                if asked_at_its_start {
                    dropped_by_signals(starts.during(key, pull), |line| warnings.warn(line)).await
                } else {
                    Ok(Ok(pull.await))
                }
            });
            for line in starts.noticed() {
                warnings.warn(line);
            }
            let pulled = pulled.map_err(|error| unreadable(error.into()))?;
            let pulled = pulled.map_err(|why| match why {
                NotAllowed::Refused => unconfirmed(key),
                NotAllowed::Unasked(error) => unreadable(Error::from(error).coded("")),
            })?;
            match pulled {
                Ok(PullOutcome::Pulled((result, full))) => {
                    let result = proposal::settle(result, &full)
                        .map_err(|why| unusable(kind, key, provider, &why))?;
                    return Ok(Observed {
                        result,
                        full,
                        acquired,
                        used,
                        form,
                        re_add,
                        keep_context,
                        schemas,
                    });
                }
                Ok(PullOutcome::Challenge(c)) => {
                    let hint = if builtin {
                        context::set_hint(path, key, false)
                    } else {
                        format!(
                            "configure context on delegate {}",
                            text::visible(provider.origin())
                        )
                    };
                    let v = prompt::challenge(c.challenge(), provider, key, hint)
                        .map_err(|e| Skip::new("context-required", e))?;
                    if builtin {
                        acquired = Some(v.clone());
                    }
                    ctx = Some(v);
                }
                Err(PullError::Cancelled | PullError::Provider(PullFailure::Cancelled)) => {
                    return Err(Skip::new(
                        "cancelled",
                        Error::cancelled(
                            kind,
                            &format!("the pull of source {}", text::visible(key)),
                        ),
                    ));
                }
                Err(PullError::Validation(PullValidationError::Prospective(after))) => {
                    return Err(refused_result(key, provider, loaded, after, m));
                }
                Err(PullError::Validation(e)) => {
                    return Err(invalid(kind, key, provider, e, limits));
                }
                Err(PullError::Provider(PullFailure::Operational(e))) => {
                    if let Some(error) = unasked(&e, provider) {
                        return Err(Skip::new("delegate-unavailable", error));
                    }
                    let subject = format!(
                        "{} could not read source {}",
                        text::visible(kind),
                        text::visible(key)
                    );
                    let mut error = failed(
                        subject.clone(),
                        &e,
                        provider,
                        openbindings_source_pull::PULL_SOURCE,
                    );
                    let code = crate::kinds::kind_code(&e).unwrap_or_default();
                    let explained = provider.explain_finding(
                        SourceFinding::Check {
                            code,
                            message: &e.to_string(),
                            remedy: crate::kinds::kind_remedy(&e),
                        },
                        data,
                        &SourceCommands::new(path, key),
                    );
                    if let Some(sentence) = explained.sentence {
                        error.message = format!("{subject}: {}", text::visible(&sentence));
                    }
                    if !explained.hints.is_empty() {
                        error.hints = explained.hints;
                    }
                    return Err(unreadable(error));
                }
                _ => {
                    return Err(unreadable(Error::usage(format!(
                        "{} could not read source {}",
                        text::visible(kind),
                        text::visible(key)
                    )).hint("check its data with ob validate --kinds and ask the provider to check the pull")));
                }
            }
        }
    }
}
fn pull_limits(request: &PullRequest) -> PullLimits {
    // The SDK charges the interface and the rest of the request together.
    // Allow the JSON object punctuation and field names, up to six bytes per
    // escaped source-name byte, and the already admitted prefix and context.
    let overhead = 64usize
        .saturating_add(request.source().len().saturating_mul(6))
        .saturating_add(request.key_prefix().map_or(0, |p| p.json().text().len()))
        .saturating_add(
            request
                .context()
                .map_or(0, |c| c.value().value().bytes().len()),
        );
    let mut limits = PullLimits::default();
    limits.max_request_bytes = crate::document_limits::BYTES.saturating_add(overhead);
    limits.max_response_bytes = crate::document_limits::BYTES;
    limits
}

/// A pull result ob cannot use, which the SDK found when it checked the
/// result against the document. As an answer that fails the operation's
/// output schema is worded (choice 73, STYLE S4): the kind, the source and
/// the delegate that answered, then what is wrong, located in the answer
/// where the SDK locates it; the source could not be read.
fn invalid(
    kind: &str,
    key: &str,
    provider: &Provider,
    error: PullValidationError,
    limits: PullLimits,
) -> Skip {
    let mut next_step = None;
    let why = match error {
        PullValidationError::Cancelled => {
            return Skip::new(
                "cancelled",
                Error::cancelled(kind, &format!("the pull of source {}", text::visible(key))),
            );
        }
        PullValidationError::Relationship(e) => {
            let mut why = contradiction(e.kind(), &text::visible(key));
            if let Some(pointer) = e.pointer() {
                why.push_str(&format!(" (at {})", text::at(pointer)));
            }
            why
        }
        PullValidationError::LimitExceeded(resource) => {
            let bound = match resource {
                "request-bytes" => Some(limits.max_request_bytes),
                "response-bytes" => Some(limits.max_response_bytes),
                "relationship-allocation-bytes" => Some(limits.max_relationship_allocation_bytes),
                "entries" => Some(limits.max_entries),
                "relationship-work" => limits.max_relationship_work,
                _ => None,
            };
            next_step = Some(if resource == "request-bytes" {
                "reduce the source data and interface ob sends before pulling again".into()
            } else if provider.origin() == "built-in" {
                "split the source into smaller descriptions before pulling again".into()
            } else {
                crate::install::bridge::owner_step(
                    provider.origin(),
                    "supply a smaller pull report",
                )
            });
            match bound {
                Some(bound) => format!("exceeds ob's {resource} limit of {bound}"),
                None => format!("exceeds ob's {resource} limit"),
            }
        }
        PullValidationError::MissingSource => {
            format!("names missing source {}", text::visible(key))
        }
        PullValidationError::Edit(e) => {
            format!("cannot apply the proposed edit: {e}")
        }
        PullValidationError::Version(e) => {
            format!("produces an unsupported document version: {e}")
        }
        _ => "is not a pull result ob can use".into(),
    };
    let mut skip = unusable(kind, key, provider, &why);
    if let Some(step) = next_step {
        skip.error.hints = vec![step];
    }
    skip
}
/// The source could not be read: the kind answered with a pull result ob
/// cannot use, `why` said after the answer.
fn unusable(kind: &str, key: &str, provider: &Provider, why: &str) -> Skip {
    let message = format!(
        "{} could not read source {}",
        text::visible(kind),
        text::visible(key)
    );
    let op = openbindings_source_pull::PULL_SOURCE;
    unreadable(super::unusable(&message, provider, op, "pull result", why))
}
/// A pull result whose additions would break a rule the document met: a
/// refusal (exit 3, never skipped), worded as ob's guard words any change
/// that would break a rule (STYLE S4), since writing it would break one, and
/// with the findings that caused it (R7), each located as the guard's are.
fn refused_result(
    key: &str,
    provider: &Provider,
    before: &Loaded,
    after: openbindings::DocumentValidation,
    m: &ArgMatches,
) -> Skip {
    let report = after.report();
    let named = |evidence: RuleStatus| {
        report
            .rules
            .iter()
            .filter(|(_, e)| **e == evidence)
            .map(|(rule, _)| *rule)
            .collect::<Vec<_>>()
    };
    let (violated, undecided) = (named(RuleStatus::Violated), named(RuleStatus::Inconclusive));
    let mut effects = Vec::new();
    match violated.as_slice() {
        [] => {}
        [rule] => effects.push(format!("introduces a violation of {rule}")),
        rules => effects.push(format!("introduces violations of {}", rules.join(", "))),
    }
    if !undecided.is_empty() {
        effects.push(format!("leaves {} undecided", undecided.join(", ")));
    }
    let met = if violated.len() + undecided.len() == 1 {
        "a rule the document met"
    } else {
        "rules the document met"
    };
    let mut error = Error::refuse(format!(
        "the pull of source {} {}, {met}, so nothing was written",
        text::visible(key),
        effects.join(" and ")
    ));
    let text = after
        .document()
        .map_or_else(|| (&b""[..]).into(), |doc| (&*doc.as_bytes()).into());
    let after = Loaded {
        name: before.name.clone(),
        text,
        validation: after,
        within: None,
        origin: None,
        by: None,
    };
    // In text a hint follows the finding it explains (STYLE S11). The
    // JSON error report carries these separately, even in quiet mode.
    for (mut line, hints) in crate::documents::Guard::named("pull").refused(before, &after) {
        if one(m, "format") == "json" {
            error.hints.extend(hints);
        } else if !flag(m, "quiet") {
            for hint in hints {
                line.push_str(&format!("\nhint: {hint}"));
            }
        }
        error = error.detail(line);
    }
    let id = provider.origin();
    if id != "built-in" {
        error = error.hint(crate::install::bridge::registration_hint(id));
    }
    Skip::new("refused", error)
}
/// The document relationship a pull result contradicts, in the Source
/// Puller's terms, said after "its <op> answer ". `key` is the source.
fn contradiction(kind: RelationshipErrorKind, key: &str) -> String {
    use RelationshipErrorKind as K;
    match kind {
        K::Identifier => "names an entry by a key no document can hold".into(),
        K::KeyCollision => "adds an entry under a key or alias the document already has".into(),
        K::BindingSource => format!("adds a binding that does not name source {key}"),
        K::AddedCoverage => "does not report each binding it adds exactly once".into(),
        K::BindingOperation => {
            "reports an added binding with an operation other than the binding's".into()
        }
        K::Reuse => "reports as reused an operation the document lacks, \
                     or as added one it does not add"
            .into(),
        K::ExistingCoverage => {
            format!("does not report each binding of source {key} that the document has")
        }
        K::ExistingTarget => {
            format!(
                "reports as existing an entry the document lacks or source {key} does not account for"
            )
        }
        K::ReferenceTarget => "lists a reference to no schema, operation input or \
                               operation output the document has"
            .into(),
        K::OmittedTarget => "reports an omitted item against an entry the document lacks".into(),
        K::DuplicateTarget => "reports the same existing entry twice".into(),
        K::Uses => "lists a uses label that names no other addition, or repeats one".into(),
        _ => "contradicts the document".into(),
    }
}
/// A source whose kind nothing this ob asked supports for pull. When a
/// delegate registered for pull could not be asked, that is the cause the
/// row names, as ob kind does: the delegate may support it. With `no_data`
/// there is nothing to support ([`keeps_no_data`]).
fn unsupported(registry: &Registry, kind: &str, key: &str, no_data: bool) -> Skip {
    match unestablished(registry, kind, "pull") {
        None if no_data => Skip::refusal(
            "unsupported-kind",
            format!(
                "sources of {} carry no data, so there is nothing to pull",
                text::visible(kind)
            ),
            "; nothing was written",
        ),
        None => {
            let skip = Skip::refusal(
                "unsupported-kind",
                format!("this ob does not support {} for pull", text::visible(kind)),
                "; nothing was written",
            );
            // A kind close to one this ob supports gets ob kind's
            // did-you-mean (choice 79); a skipped row's names its source,
            // as the report lists several.
            // The kind itself, supported for something else, is no other.
            let others = registry.iter().map(|p| p.kind()).filter(|k| *k != kind);
            let close = crate::names::close_kinds(kind, others);
            if close.is_empty() {
                return Skip {
                    row_hints: Some(vec![]),
                    ..skip.hint(SHOWS_KINDS)
                };
            }
            let mut skip = skip;
            skip.row_hints = Some(
                close
                    .iter()
                    .map(|name| {
                        format!(
                            "did you mean {} for source {}?",
                            text::visible(name),
                            text::visible(key)
                        )
                    })
                    .collect(),
            );
            skip.error.hints.extend(
                close
                    .into_iter()
                    .map(|name| format!("did you mean {}?", text::visible(name))),
            );
            skip
        }
        Some(cause) => Skip::refusal("delegate-unavailable", cause, ", so nothing was written")
            .hint(format!(
                "{SHOWS_REGISTRATIONS}. Restore the unavailable delegate before retrying the pull"
            )),
    }
}
/// The one titled alternative of the kind's source-data schema (`oneOf` or
/// `anyOf`) that the source's data satisfies, in the kind's own words. ob
/// reads the kind's schema here as it does for a prompt, never the data's
/// meaning.
fn form(schema: Option<JsonValue>, data: Option<JsonRef<'_>>) -> Option<Form> {
    let schema = schema?;
    let data = data?.to_owned();
    let view = schema.view();
    let branches = view
        .get("oneOf")
        .or_else(|| view.get("anyOf"))?
        .elements()?;
    let mut found = None;
    for branch in branches {
        let Some(title) = branch.get("title").and_then(JsonRef::as_str) else {
            continue;
        };
        let satisfied = crate::kind_data::prepare(branch.to_owned())
            .is_ok_and(|p| matches!(p.explain(&data), openbindings::ValueOutcome::Satisfies));
        if satisfied {
            if found.is_some() {
                return None;
            }
            found = Some(Form {
                title: title.into_owned(),
            });
        }
    }
    found
}
/// Whether the pull could read every place where the operation of an unmatched
/// binding could be. An unassessed entry corresponds to something the source
/// offers. It cannot account for an unmatched binding, even when the kind could
/// not judge it.
fn can_prune(row: &Row, report: &PullReport, commands: &SourceCommands<'_>) -> bool {
    report.exhaustive() && unread(row, report, commands).is_empty()
}
/// The omissions an unmatched binding may have moved to: any the kind's
/// implementation does not support, and any whose declaration is at fault,
/// whatever their names. An author may give an operation any name, so a name
/// shared with another binding's operation rules nothing out. A conflict, and an
/// exclusion of a declaration that is right, was read.
fn unread(row: &Row, report: &PullReport, commands: &SourceCommands<'_>) -> Vec<OmittedEntry> {
    let unmatched = (report.existing().into_iter().flatten())
        .any(|entry| entry.status() == ExistingStatus::Unmatched);
    (report.omitted().into_iter().flatten())
        .filter(|loss| match loss.status() {
            OmittedStatus::ImplementationUnsupported => true,
            OmittedStatus::Invalid => unmatched,
            OmittedStatus::Excluded => {
                unmatched
                    && row
                        .explain(SourceFinding::Omission(loss), commands)
                        .omission_at_fault
            }
            OmittedStatus::Conflict => false,
        })
        .collect()
}
fn prune_refusal(
    row: &Row,
    report: &PullReport,
    can_add: bool,
    commands: &SourceCommands<'_>,
) -> Error {
    let check = commands.pull(" --check -F json");
    let explained = row.explain(SourceFinding::Pull { report, can_add }, commands);
    let resource_names = match &explained.warning {
        Some(warning)
            if warning
                .details
                .iter()
                .any(|uri| text::resource_url(uri) != uri.as_str()) =>
        {
            "the exact resource URIs"
        }
        _ => "missing resource",
    };
    let mut error = Error::refuse(format!(
        "cannot prune {}: pruning needs an exhaustive pull that can read every operation an unmatched binding may have moved to; nothing was written",
        text::visible(&row.key)
    )).hint(format!(
        "{check} lists every omission and {resource_names} before you remove bindings in your editor"
    ));
    if report.limitation().is_some() {
        error = error.detail(report::completeness(
            report,
            "",
            explained.sentence.as_deref(),
        ));
    }
    let has_bundle = explained.warning.is_some();
    if let Some(warning) = explained.warning {
        error.details.extend(text::resource_lines(
            &warning.details,
            Some((crate::output::SHOWN, "")),
        ));
        error.hints.extend(warning.hints);
    }
    error.hints.extend(explained.hints);
    let mut remedies: HashSet<_> = error.hints.iter().cloned().collect();
    let losses = unread(row, report, commands);
    let (shown, more) = crate::output::shown_items(&losses);
    for (index, loss) in losses.iter().enumerate() {
        let explanation = row.explain(SourceFinding::Omission(loss), commands);
        let shared_cause = explanation.bundled_omission_cause.filter(|_| has_bundle);
        if index < shown.len() {
            error.details.push(report::omitted(
                loss,
                explanation.omission_at.as_deref(),
                shared_cause.as_deref(),
            ));
        }
        if shared_cause.is_none() {
            for hint in explanation.hints {
                if remedies.insert(hint.clone()) {
                    error.hints.push(hint);
                }
            }
        }
    }
    if more > 0 {
        error.details.push(format!("and {more} more omissions"));
    }
    error
}

#[cfg(test)]
#[test]
fn prune_keeps_other_remedies_after_the_omission_cap() {
    use serde_json::json;
    let omitted: Vec<_> = (0..12)
        .map(|n| {
            let target = if n < 10 {
                "/paths/first"
            } else {
                "/paths/last"
            };
            json!({
                "status": "implementation-unsupported",
                "item": format!("operations/read{n}"),
                "reasonCode": "fixture.unsupported",
                "message": format!("Could not read target {n}."),
                "details": {"remedy": {"kind": "description", "target": target}}
            })
        })
        .collect();
    let report = PullReport::from_json(
        JsonValue::from_serializable(&json!({"added":[],"exhaustive":true,"omitted":omitted}))
            .unwrap(),
    )
    .unwrap();
    let registry = crate::installed_kinds::builtins();
    let kind = "local.openapi-3.1.r4";
    let row = Row {
        key: "api".into(),
        kind: kind.into(),
        provider: registry.get(kind),
        data: None,
        file_options: Default::default(),
        pulled: None,
        prefix_changed: false,
        skipped: None,
    };
    let error = prune_refusal(&row, &report, true, &SourceCommands::new("doc.obi", "api"));
    assert_eq!(error.details.last().unwrap(), "and 2 more omissions");
    assert!(!error.details.iter().any(|line| line.contains("read11")));
    assert!(
        error.hints.iter().any(|hint| hint
            .starts_with("correct the OpenAPI description at /paths/last and update the source")),
        "{error:?}"
    );
    assert!(
        !error
            .hints
            .iter()
            .any(|hint| hint.contains("redocly bundle"))
    );
}

fn binding_problem<'a>(pull: &'a Pulled, e: &ExistingEntry) -> Option<&'a BindingProblem> {
    if pull.binding_problems.is_empty() {
        return None;
    }
    let openbindings_source_pull::ExistingTarget::Binding(key) = e.target() else {
        return None;
    };
    pull.binding_problems
        .get(&format!("bindings/{}", key.as_str()?))
}
fn binding_judged_parts_current(entry: &ExistingEntry) -> bool {
    entry.judged_parts_current()
        && matches!(
            entry.target(),
            openbindings_source_pull::ExistingTarget::Binding(_)
        )
}
/// What --check answers for one source: a stale entry, an unmatched one in
/// a complete pull, or an item left out as a conflict that meets what the
/// document binds from the source (`meets`) is a definite no. Such a
/// conflict is drift too: the source offers, against what the document's
/// bindings of it rest on, something the document holds differently, and no
/// pull brings it in until the author decides. A conflict outside that is an
/// offer the document never took, as an addition is, and fails nothing
/// (Decision panel 2026-12-02, item 68).
fn verdict(pull: &Pulled) -> Status {
    let report = &pull.report;
    let complete = report.is_complete();
    let conflict = pull.meets.contains(&true);
    report.existing().into_iter().flatten().fold(
        if conflict { Status::No } else { Status::Done },
        |status, row| {
            if binding_problem(pull, &row).is_some() {
                return status.and(Status::No);
            }
            status.and(match row.status() {
                ExistingStatus::Stale if pull.outside_entry(&row) => Status::Done,
                ExistingStatus::Stale => Status::No,
                ExistingStatus::Unmatched if complete => Status::No,
                ExistingStatus::Unassessed if binding_judged_parts_current(&row) => Status::Done,
                ExistingStatus::Unassessed => Status::NoVerdict,
                ExistingStatus::Unmatched => Status::NoVerdict,
                ExistingStatus::Current => Status::Done,
            })
        },
    )
}
fn has_conflict(report: &PullReport) -> bool {
    report
        .omitted()
        .into_iter()
        .flatten()
        .any(|o| o.status() == OmittedStatus::Conflict)
}

fn binding_operations<'a>(
    doc: &'a Document,
    source: &'a str,
) -> impl Iterator<Item = (&'a str, Cow<'a, str>)> {
    entries(doc.value().view(), "bindings")
        .filter(move |(_, b)| b.get("source").and_then(JsonRef::as_str).as_deref() == Some(source))
        .filter_map(|(name, b)| Some((name, b.get("operation")?.as_str()?)))
}

/// The operations bound through one source and the references its puller read
/// from binding data, which can also reach an entry.
struct SourceBindings<'a> {
    operations: HashSet<Cow<'a, str>>,
    references: HashSet<String>,
}
impl<'a> SourceBindings<'a> {
    fn new(report: &PullReport, operations: impl Iterator<Item = Cow<'a, str>>) -> Self {
        let mut references = HashSet::new();
        for entry in report.existing().into_iter().flatten() {
            references.extend(
                entry
                    .references()
                    .into_iter()
                    .flatten()
                    .map(|label| format!("/{}", word(label))),
            );
        }
        Self {
            operations: operations.collect(),
            references,
        }
    }
    /// Proposals and existing entries carry raw schema keys. Only conflict
    /// labels arrive with their JSON Pointer tokens already escaped.
    fn reaches_schema(&self, key: &str, reach: &Reach) -> bool {
        !self.operations.is_empty()
            && reach.bound(&label("schemas", key), &self.operations, &self.references)
    }
    fn reaches_conflict(&self, label: &str, reach: &Reach) -> bool {
        if self.operations.is_empty() {
            return false;
        }
        if let Some(rest) = label.strip_prefix("operations/") {
            let operation = match rest.rsplit_once('/') {
                Some((operation, "input" | "output")) => operation,
                _ => rest,
            };
            if self
                .operations
                .contains(operation.replace("~1", "/").replace("~0", "~").as_str())
            {
                return true;
            }
        }
        conflict_pointer(label)
            .is_some_and(|at| reach.bound(&at, &self.operations, &self.references))
    }
}

fn scope_entries(pull: &mut Pulled, bindings: &SourceBindings<'_>, reach: &Reach, check: bool) {
    for p in &pull.proposals {
        if let Some(key) = p.label.strip_prefix("schemas/")
            && !bindings.reaches_schema(key, reach)
        {
            pull.outside_schemas.insert(key.to_owned());
        }
    }
    if !check {
        return;
    }
    pull.meets = pull
        .report
        .omitted()
        .into_iter()
        .flatten()
        .map(|o| {
            o.status() == OmittedStatus::Conflict && {
                let mut labels = o
                    .existing()
                    .map(word)
                    .into_iter()
                    .chain(o.also_identifies().into_iter().flatten().map(word))
                    .chain(o.through().into_iter().flatten().map(word));
                labels.any(|label| bindings.reaches_conflict(&label, reach))
            }
        })
        .collect();
}
fn apply(
    rows: &mut [Row],
    plan: &mut Plan,
    original: &ConformantDocument,
    m: &ArgMatches,
    result: &mut Finish,
) -> Result<()> {
    let flags = many(m, "apply");
    // In report order, each once, so an error can list them.
    let mut seen = HashSet::new();
    let offered: Vec<&str> = rows
        .iter()
        .filter_map(|r| r.pulled.as_ref())
        .flat_map(|p| &p.proposals)
        .map(|e| e.label.as_str())
        .filter(|label| seen.insert(*label))
        .collect();
    // An entry a pulled source's report finds current is as the source offers
    // it, so naming it applies nothing and is no error (R5; as for --add).
    let current: HashSet<String> = rows
        .iter()
        .filter_map(|r| r.pulled.as_ref())
        .flat_map(|p| p.report.existing().into_iter().flatten())
        .filter(|e| e.status() == ExistingStatus::Current)
        .map(|e| {
            let (map, key) = proposal::target(&e);
            format!("{map}/{key}")
        })
        .collect();
    if let Some(s) = flags
        .iter()
        .find(|s| !s.is_empty() && !seen.contains(**s) && !current.contains(**s))
    {
        let there = crate::names::There {
            holder: "the pull",
            noun: ("proposal", "proposals"),
            names: &offered,
            list: Some(offers(m)),
        };
        // --apply takes any entry, and a bare name names an operation (R4).
        let operations: Vec<_> = offered
            .iter()
            .filter_map(|entry| entry.split_once('/'))
            .map(|(map, key)| {
                let operation = (map == "bindings")
                    .then(|| {
                        plan.doc
                            .value()
                            .at(&format!("{}/operation", label(map, key)))
                    })
                    .flatten()
                    .and_then(JsonRef::as_str);
                (map, key, operation)
            })
            .collect();
        let parts: Vec<_> = operations
            .iter()
            .map(|(map, key, operation)| crate::names::Part {
                map,
                key,
                operation: operation.as_deref(),
            })
            .collect();
        let mut error = unnamed(crate::names::unknown_part(
            &format!("no proposal named {}", json::quoted(s)),
            s,
            "operations",
            &parts,
            &there,
        ));
        if let Some(key) = s.strip_prefix("bindings/") {
            for row in rows.iter() {
                let Some(p) = &row.pulled else { continue };
                error.hints.extend(report::unmatched_remedies(
                    original.document(),
                    row,
                    p,
                    m,
                    key,
                ));
            }
        }
        if error.hints.is_empty() && offered.is_empty() {
            error = error.hint(format!(
                "run {} to inspect the pull before selecting an entry",
                offers(m)
            ));
        }
        return Err(error);
    }
    for row in rows {
        let Some(p) = &mut row.pulled else { continue };
        for proposal in &p.proposals {
            if !proposal.selected(&flags) {
                continue;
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
            let dropped = proposal.stage(
                plan,
                original,
                p.selective_snapshot
                    .as_ref()
                    .map(|full| (full, &mut p.additions)),
            )?;
            p.dropped.extend(dropped);
            if let Some(key) = proposal.label.strip_prefix("bindings/") {
                result.applied_bindings.insert(key.to_owned());
            }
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
        if !flag(m, "dry-run") && result.forgotten.contains(&row.key) {
            p.keep_context = None;
        }
        if let Some(ctx) = p.stored.take()
            && one(m, "obi") != "-"
            && !flag(m, "dry-run")
            && !flag(m, "check")
            && let Some(source) = plan
                .doc
                .value()
                .get("sources")
                .and_then(|s| s.get(&row.key))
            && prompt::yes(
                &format!(
                    "Store this for {} in {}?",
                    text::visible(&row.key),
                    context::destination(one(m, "obi"), &row.key, source)?
                ),
                crate::service::prompt::CONTEXT_HINT,
            )?
        {
            p.keep_context = (p.re_add
                && row.provider.is_some_and(Provider::credentials_stay_bound))
            .then(|| ctx.clone());
            result.stored.push((row.key.clone(), ctx));
        }
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn only_a_kind_of_ob_s_own_without_data_has_nothing_to_pull() {
    let description = r#"{"kind":"fixture.kind","description":"fixture","supports":[]}"#;
    let description = KindDescription::from_json(JsonValue::parse(description).unwrap()).unwrap();
    for (origin, said, hints) in [
        (
            "built-in",
            "sources of fixture.kind carry no data, so there is nothing to pull",
            &[][..],
        ),
        (
            "d_test",
            "this ob does not support fixture.kind for pull",
            &[SHOWS_KINDS][..],
        ),
    ] {
        let local = std::rc::Rc::new(crate::install_fake::Local::default());
        let provider = Provider::new("fixture.kind", origin, local);
        let error = unpullable(&Registry::default(), &provider, "source", &description);
        assert_eq!(error.message, format!("{said}; nothing was written"));
        assert_eq!(error.hints, hints);
    }
}

#[cfg(test)]
#[test]
fn combined_reports_name_the_limit_and_how_to_split_the_pull() {
    let mut left = 0;
    let error = reserve(&mut left, 1).unwrap_err();
    let mib = PullLimits::default().max_relationship_allocation_bytes >> 20;
    assert!(
        error
            .message
            .contains(&format!("combined pull report exceeds the {mib} MiB"))
    );
    assert_eq!(error.hints, ["pull fewer sources at a time"]);
}

#[cfg(test)]
#[test]
fn incompatible_selected_changes_name_the_rule_and_review_command() {
    let doc =
        Document::parse(r#"{"openbindings":"0.2.0","operations":{"op":{"input":{"type":123}}}}"#)
            .unwrap();
    let error = conformant(&doc).err().unwrap();
    assert!(
        error
            .details
            .iter()
            .any(|d| d.contains("OBI-10") && d.contains("/operations/op/input/type"))
    );
    assert!(
        error.hints[0].contains("--check -F json")
            && error.hints[0].contains("select compatible changes")
    );
}

#[cfg(test)]
#[test]
fn invalid_source_prefix_names_its_key_and_both_places_to_correct_it() {
    let doc = Document::new().validate().unwrap().conformant().unwrap();
    let error = pull_request(&doc, "origin", Some("")).err().unwrap();
    assert!(
        error.message.contains("prefix for source origin")
            && error
                .hints
                .iter()
                .any(|hint| hint.contains("correct --prefix or the stored source prefix"))
    );
}
