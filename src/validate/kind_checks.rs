use super::*;
use crate::kind_data::KindSchema;
use crate::kinds::{BindingCheck, Registry, SourceFinding, Unchecked};
use crate::sources::SourceCommands;
use ob_validate::kind_data::{
    Described, Entry, Failing, Judgement, NoVerdict as Unjudged, Prepared,
};
use openbindings::{JsonRef, JsonValue, ValueOutcome, ValueProblem};
use openbindings_kind_description::{
    CancellationToken, DESCRIBE_KIND, DescribeKindRequest, KindDescriptorExt,
};

#[cfg(test)]
mod supply;

/// Why data of a kind gets no verdict: the reason, one of section 5's, and
/// ob's sentence.
#[derive(Clone)]
struct NoVerdict {
    reason: &'static str,
    message: String,
    hint: Option<&'static str>,
}
impl NoVerdict {
    fn new(reason: &'static str, message: String) -> Self {
        Self {
            reason,
            message,
            hint: None,
        }
    }
    fn hint(mut self, hint: &'static str) -> Self {
        self.hint = Some(hint);
        self
    }
}
/// A kind's schemas of each part, as ob's one walk keeps them. Whose they
/// are is not kept: it is the provider [Registry::get] selects, which the
/// walk and --kinds' wording both ask of the same registry.
type Schemas = Described<KindSchema, NoVerdict>;

/// Only a problem counts: data this ob cannot call, or that the kind left
/// unchecked, holds (choice 74). The kinds module owns the rule
/// ([BindingCheck::breaks]), so an embedder taking this count asks the same.
fn breaks(check: &BindingCheck) -> bool {
    check.breaks()
}

/// Both parts unavailable, for the one reason.
fn unavailable(why: NoVerdict) -> Schemas {
    Described {
        source: Err(why.clone()),
        binding: Err(why),
    }
}

/// What the kind's provider describes, and a warning when the provider is a
/// delegate that could not describe it.
async fn load(kind: &str, registry: &Registry, warnings: &mut Vec<Warning>) -> Schemas {
    let shown = text::visible(kind);
    let unsupported = || {
        NoVerdict::new(
            "kind-unsupported",
            format!(
                "no provider describes {shown}"
            ),
        ).hint("run ob kind to list available kinds or register a delegate for it with ob delegate add")
    };
    let Some(provider) = registry.get(kind) else {
        let ids: Vec<_> = registry
            .unasked()
            .into_iter()
            .map(|id| text::visible(id).into_owned())
            .collect();
        // The warning about each says why it could not be asked.
        let why = match ids.len() {
            0 => unsupported(),
            n => NoVerdict::new(
                "delegate-unavailable",
                format!(
                    "nothing that could be asked describes {shown}; {} {} could not be asked",
                    if n == 1 { "delegate" } else { "delegates" },
                    text::series(&ids, "and")
                ),
            )
            .hint("restore the delegate and retry ob validate --kinds"),
        };
        return unavailable(why);
    };
    let origin = provider.origin();
    let Ok(request) = DescribeKindRequest::new(kind) else {
        return unavailable(unsupported());
    };
    let described = provider
        .descriptor()
        .describe_kind(request, CancellationToken::new())
        .await;
    let desc = match described {
        Ok(desc) => desc,
        Err(error) => {
            use crate::install::bridge;
            let (warning, hint) = bridge::undescribed(origin, kind, &error);
            warnings.push(Warning::new(warning).hints(vec![hint]));
            let why = NoVerdict::new(
                "delegate-unavailable",
                format!(
                    "delegate {} could not describe it: {}",
                    text::visible(origin),
                    bridge::unanswered(DESCRIBE_KIND, &error)
                ),
            );
            return unavailable(why);
        }
    };
    let prepare = |part: &str, schema: Option<JsonValue>| {
        schema
            .map(crate::kind_data::prepare)
            .transpose()
            .map_err(|why| {
                let giver = match origin {
                    "built-in" => "ob".into(),
                    id => format!("delegate {}", text::visible(id)),
                };
                NoVerdict::new(
                    "schema-undetermined",
                    format!(
                        "the {part}-data schema {giver} gives for {shown} is not one ob can use: {why}"
                    ),
                ).hint("ask its owner to correct that schema in describeKind")
            })
    };
    Described {
        source: prepare("source", desc.source_data()),
        binding: prepare("binding", desc.binding_data()),
    }
}

#[derive(Default)]
pub(super) struct Checks {
    failed: usize,
    /// Of the entries that failed, the sources.
    failed_sources: usize,
    unchecked: usize,
    pub(super) rows: Vec<Json>,
    /// Each delegate whose schemas judged an entry, with the kinds it gave
    /// them for, in the order first judged, which the summary names, as
    /// each line of an entry it judged does (choice 79).
    delegated: Vec<(String, Vec<String>)>,
    /// The warnings, held for after the document's
    /// result line, as every warning follows the report (S2).
    warnings: Vec<Warning>,
    /// Each pull that can explain a failed binding target, once per source.
    hints: Vec<String>,
}

impl Checks {
    /// Plain validate (choice 74): the same check of each entry whose kind
    /// this ob supports built in, asking no delegate, which reads only the
    /// document, so nothing is fetched. It prints nothing, not even the
    /// warnings --kinds gives: it counts what fails, for
    /// [`Checks::failing`].
    pub(super) fn built_in(
        _argument: &str,
        doc: &ConformantDocument,
        _loaded: &Loaded,
    ) -> io::Result<Self> {
        Self::plain(doc, &crate::installed_kinds::builtins())
    }

    /// The plain count: [Checks::walk] with the SDK's cheap verdict, the
    /// describe warnings and each judged entry unshown.
    fn plain(doc: &ConformantDocument, registry: &Registry) -> io::Result<Self> {
        let cheap = |valid: &KindSchema, data: &JsonValue| {
            // Qualified, not imported: `supply` takes `super::*`, and an
            // imported `Borrow` would shadow its `RefCell` borrows.
            let valid = <KindSchema as std::borrow::Borrow<Prepared>>::borrow(valid);
            valid.evaluate(data)
        };
        let failing = Self::walk(doc, registry, cheap, &mut Vec::new(), |_, _, _| {})?;
        Ok(Self {
            failed: failing.sources + failing.bindings,
            failed_sources: failing.sources,
            ..Self::default()
        })
    }

    /// ob's one walk of kind data ([ob_validate::kind_data::walk]) with what
    /// `registry` provides, awaited on this ob's runtime, for plain validate
    /// and --kinds alike: each kind's schemas as the provider
    /// [Registry::get] selects describes them ([load]), with its describe
    /// warnings put in `warnings`, and that provider's rule beyond them, of
    /// which only a problem counts ([breaks]). Never stopped: this ob takes
    /// no caller's token. `judged` is handed each entry, in document order,
    /// after every kind is described. The rule and `judged` run inside this
    /// runtime, so neither may start one of its own.
    fn walk(
        doc: &ConformantDocument,
        registry: &Registry,
        evaluate: impl FnMut(&KindSchema, &JsonValue) -> ValueOutcome,
        warnings: &mut Vec<Warning>,
        judged: impl FnMut(&Entry, Judgement<'_, NoVerdict, BindingCheck>, bool),
    ) -> io::Result<Failing> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        Ok(runtime.block_on(ob_validate::kind_data::walk(
            doc,
            async |kind: &str| load(kind, registry, warnings).await,
            evaluate,
            |entry: &Entry, _: &KindSchema| {
                let provider = registry.get(&entry.kind())?;
                Some(provider.check_binding(doc, entry.key()))
            },
            breaks,
            || None,
            judged,
        )))
    }

    /// --kinds: plain validate's walk and count ([Checks::walk]), with the
    /// explained evaluation, printing each judged entry's findings as it is
    /// handed over; its warnings wait for [`Checks::notes`], the describe
    /// warnings first, as each kind is first met at a source, which warns of
    /// nothing. Once a line cannot be written, no later entry is worded and
    /// the error is returned; the walk, which this ob never stops, still
    /// judges them.
    pub(super) fn run(
        argument: &str,
        doc: &ConformantDocument,
        loaded: &Loaded,
        output: &Output<'_>,
        registry: &Registry,
    ) -> io::Result<Self> {
        let explain = |valid: &KindSchema, data: &JsonValue| valid.explain(data);
        let mut noted = Vec::new();
        let mut written: io::Result<()> = Ok(());
        let mut checks = Self::default();
        let mut unread: Vec<Unread> = Vec::new();
        let failing = Self::walk(
            doc,
            registry,
            explain,
            &mut noted,
            |item, judgement, fails| {
                if written.is_err() {
                    return;
                }
                let (part, entry, source_data) = match item {
                    Entry::Source(s) => ("source", s.value(), None),
                    Entry::Binding(b) => {
                        let source = b.source();
                        (
                            "binding",
                            b.value(),
                            Some((source.key().to_owned(), source.data())),
                        )
                    }
                };
                let (key, kind) = (item.key(), item.kind());
                // Whether the kind's schema of the part was had: nothing stops
                // this walk, so only its want leaves an entry undescribed.
                let had = !matches!(judgement, Judgement::NoVerdict(Unjudged::Undescribed(_)));
                let value = entry.get("data");
                let mut issues = Vec::new();
                let mut warnings = Vec::new();
                let mut reason = None;
                let provider = registry.get(&kind);
                if source_data.is_some()
                    && let (Some(provider), Some(data)) = (provider, value)
                {
                    for (node, message) in provider.binding_notes(data) {
                        let place = loaded.place(&node.location());
                        let pointer = place.pointer.as_ref().map_or_else(|| "/".into(), text::at);
                        checks.warnings.push(Warning::new(format!(
                            "{}: {} (at {pointer})",
                            loaded.shown(),
                            text::visible(&message)
                        )));
                        warnings.push(LocatedFinding::new(node, message));
                    }
                }
                // The walk has asked the kind's rule beyond its schema, such as
                // a target the source's embedded document must hold, and counted.
                match judgement {
                    Judgement::NoVerdict(Unjudged::Undescribed(why)) => reason = Some(why.clone()),
                    Judgement::Empty => {}
                    Judgement::Unexpected(data) => issues.push(LocatedFinding::new(
                        data,
                        format!("{part} entries of this kind carry no data"),
                    )),
                    Judgement::Missing => issues.push(LocatedFinding::new(entry, missing(part))),
                    Judgement::Satisfies(data, check) => {
                        let check = check.unwrap_or(BindingCheck::Met);
                        let at = |pointer: &str| {
                            let at = pointer.parse::<openbindings::Pointer>().ok();
                            at.and_then(|at| data.at_pointer(&at)).unwrap_or(data)
                        };
                        // Only --kinds warns of data this ob cannot call, of
                        // what the kind left unchecked or of an input no
                        // call can take; the plain check counts what fails.
                        if let BindingCheck::Problem(problem) = check {
                            let node = at(problem.at());
                            let mut message = problem.message().to_owned();
                            if loaded.within.is_none()
                                && let (Some(provider), Some((source, held))) =
                                    (provider, &source_data)
                            {
                                let explained = provider.explain_finding(
                                    SourceFinding::Check {
                                        code: &problem.code,
                                        message: &message,
                                        remedy: None,
                                    },
                                    held.as_ref().map(openbindings::JsonValue::view),
                                    &SourceCommands::new(argument, source),
                                );
                                if let Some(sentence) = explained.sentence {
                                    message = sentence;
                                }
                                for hint in explained.hints {
                                    if !checks.hints.contains(&hint) {
                                        checks.hints.push(hint);
                                    }
                                }
                            }
                            issues.push(LocatedFinding::kind(node, message, &problem));
                        } else if let BindingCheck::Uncallable(uncallable) = &check {
                            // Satisfies the kind, which allows the data; that
                            // this ob cannot call it is a warning, as another
                            // implementation may.
                            let mut warning = format!("{}: ", loaded.shown());
                            if let Some(problem) = &uncallable.problem
                                && let Some(remedy) = problem.source_remedy()
                                && let Some((source, data)) = &source_data
                            {
                                let message = format!(
                                    "this ob cannot call binding {key}: {} (at {})",
                                    problem.message(),
                                    crate::findings::source_place(remedy),
                                );
                                warning.push_str(&message);
                                let mut finding = LocatedFinding::kind(entry, message, problem);
                                finding.source_location =
                                    Some(crate::findings::source_location(remedy, source));
                                warnings.push(finding);
                                if loaded.within.is_none() {
                                    let location = data
                                        .as_ref()
                                        .and_then(|data| data.get("location")?.as_str());
                                    let hint = crate::sources::source_repair_hint(
                                        remedy,
                                        argument,
                                        source,
                                        location.as_deref(),
                                    );
                                    if !checks.hints.contains(&hint) {
                                        checks.hints.push(hint);
                                    }
                                }
                                checks.warnings.push(Warning::new(text::visible(&warning)));
                            } else if let Some(problem) = &uncallable.problem {
                                warning.push_str(
                                    &uncallable.sentence(&format!("binding {key}'s data")),
                                );
                                let node = at(problem.at());
                                let place = loaded.place(&node.location());
                                let pointer =
                                    place.pointer.as_ref().map_or_else(|| "/".into(), text::at);
                                warning.push_str(&format!(" (at {pointer})"));
                                warnings.push(LocatedFinding::kind(
                                    node,
                                    uncallable.sentence("the data"),
                                    problem,
                                ));
                                if loaded.within.is_none()
                                    && let Some((source, _)) = &source_data
                                {
                                    let hint = problem.hint.clone().unwrap_or_else(|| {
                                        crate::sources::check_source_hint(argument, source)
                                    });
                                    if !checks.hints.contains(&hint) {
                                        checks.hints.push(hint);
                                    }
                                }
                                checks.warnings.push(Warning::new(text::visible(&warning)));
                            } else {
                                warning.push_str(
                                    &uncallable.sentence(&format!("binding {key}'s data")),
                                );
                                warnings.push(LocatedFinding::new(
                                    at(uncallable.at),
                                    uncallable.sentence("the data"),
                                ));
                                checks
                                    .warnings
                                    .push(Warning::new(text::visible(&warning)).hints(vec![
                                    "use a supported binding mapping or choose another invoker"
                                        .into(),
                                ]));
                            }
                        } else if let (BindingCheck::NotChecked(unchecked), Some((source, held))) =
                            (check, &source_data)
                        {
                            // Satisfies, as far as the kind could check: one
                            // warning per source names what it left unchecked.
                            let node = at(unchecked.at);
                            let place = loaded.place(&node.location());
                            let pointer =
                                place.pointer.as_ref().map_or_else(|| "/".into(), text::at);
                            warnings.push(LocatedFinding::new(
                                node,
                                unchecked.sentence(
                                    &format!("the {}", unchecked.what),
                                    &text::visible(source),
                                ),
                            ));
                            // ob source pull reads a whole document, so an
                            // OBI inside a file gets no command (choice 74).
                            let pulls = unchecked.pull_checks
                                && loaded.within.is_none()
                                && provider.is_some_and(|p| p.puller().is_some());
                            // A source that holds only a location gets the
                            // add that embeds its description, as ob source
                            // add and pull give it, where ob can write it.
                            let writes = loaded.within.is_none() && !obi::is_url(argument);
                            let hints = match (writes, provider, unchecked.code.as_deref()) {
                                (true, Some(p), Some(code)) => {
                                    p.explain_finding(
                                        SourceFinding::Check {
                                            code,
                                            message: &unchecked.why,
                                            remedy: None,
                                        },
                                        held.as_ref().map(openbindings::JsonValue::view),
                                        &SourceCommands::new(argument, source),
                                    )
                                    .hints
                                }
                                _ => vec![],
                            };
                            match unread.iter_mut().find(|u| u.source == *source) {
                                Some(group) => group.bindings.push((key.to_owned(), pointer)),
                                None => unread.push(Unread {
                                    source: source.clone(),
                                    unchecked,
                                    pulls,
                                    hints,
                                    bindings: vec![(key.to_owned(), pointer)],
                                }),
                            }
                        } else if let Some(mismatch) = source_data.and_then(|(_, source)| {
                            let operation = entry.get("operation")?.as_str()?;
                            provider?.input_mismatch(
                                source.as_ref(),
                                &data.to_owned(),
                                doc.document().value().view(),
                                &operation,
                            )
                        }) {
                            // No call can succeed, but the data satisfies
                            // the kind: a warning, as the kind's input
                            // mapping may change.
                            let warning = format!(
                                "{}: {}",
                                loaded.shown(),
                                mismatch.sentence(&format!("binding {key}'s target")),
                            );
                            checks.warnings.push(Warning::new(text::visible(&warning)).hints(vec![
                            format!("correct the binding input mapping or the operation input schema. ob kind {} shows the input mapping", text::shell(&kind)),
                        ]));
                            warnings
                                .push(LocatedFinding::new(data, mismatch.sentence("the target")));
                        }
                    }
                    Judgement::Fails(data, problems) => {
                        issues.extend(
                            failures(data, &problems)
                                .into_iter()
                                .map(|(node, message)| LocatedFinding::new(node, message)),
                        );
                        // A descriptor can reject the data before the kind's check runs.
                        // Prefer the kind's explanation at the same invalid member.
                        if source_data.is_some()
                            && let Some(provider) = provider
                            && let BindingCheck::Problem(problem) = provider.check_binding(doc, key)
                            && problem.remedy().is_some()
                            && let Some(node) = data.at(problem.at())
                        {
                            let location = node.location();
                            issues.retain(|issue| issue.node.location() != location);
                            issues.insert(
                                0,
                                LocatedFinding::kind(node, problem.message().to_owned(), &problem),
                            );
                        }
                    }
                    Judgement::NoVerdict(Unjudged::Undecided(outcome)) => {
                        let (cause, location) = match &outcome {
                            ValueOutcome::NoVerdict { detail, .. } => {
                                (detail.message.as_ref(), detail.location.as_ref())
                            }
                            ValueOutcome::Undefined { detail, .. } => {
                                (detail.message.as_str(), detail.location.as_ref())
                            }
                            _ => ("the evaluator gave no verdict", None),
                        };
                        let at = location
                            .map(|l| format!(" at {}", text::at(&l.pointer)))
                            .unwrap_or_default();
                        reason = Some(NoVerdict::new(
                        "schema-undetermined",
                        format!(
                            "the descriptor schema for {kind} could not decide{at}: {}",
                            text::visible(cause)
                        ),
                    ).hint("ask the provider to correct the schema or supply the referenced resource"));
                    }
                }
                if loaded.within.is_none()
                    && issues.iter().any(|issue| issue.remedy.is_some())
                    && let Some(source) = entry.get("source").and_then(JsonRef::as_str)
                {
                    let hint = crate::sources::check_source_hint(argument, &source);
                    if !checks.hints.contains(&hint) {
                        checks.hints.push(hint);
                    }
                }
                let mut fields = vec![
                    ("part", Json::string(part)),
                    ("key", Json::string(key)),
                    ("kind", Json::string(&kind)),
                ];
                // The provider that described the kind, the one load asked.
                let origin = provider.map(|provider| provider.origin());
                if let Some(id) = origin {
                    fields.push(("provider", Json::string(id)));
                }
                // A delegate's schema judged the entry when ob could use it; a
                // no verdict for want of one says whose in its message.
                let judge = origin.filter(|id| *id != "built-in" && had);
                let data = match judge {
                    Some(id) => format!("{part} data, checked by delegate {}", text::visible(id)),
                    None => format!("{part} data"),
                };
                if let Some(id) = judge {
                    match checks.delegated.iter_mut().find(|(d, _)| d == id) {
                        Some((_, kinds)) if kinds.contains(&kind) => {}
                        Some((_, kinds)) => kinds.push(kind.clone()),
                        None => checks.delegated.push((id.to_owned(), vec![kind.clone()])),
                    }
                }
                // Members in section 5's order: outcome, then what explains it.
                if let Some(NoVerdict {
                    reason,
                    message,
                    hint,
                }) = reason
                {
                    checks.unchecked += 1;
                    if let Some(hint) = hint
                        && !checks.hints.iter().any(|held| held == hint)
                    {
                        checks.hints.push(hint.into());
                    }
                    // The finding shape (R7), so every --kinds line locates its
                    // entry: no verdict in prose, its reason in parentheses.
                    let at = loaded.place(&entry.location());
                    let pointer = at.pointer.as_ref().map_or_else(|| "/".into(), text::at);
                    let line = output.line(&format!(
                        "{}:{}:{}: {kind}: {data}: no verdict ({reason}): {message} (at {pointer})",
                        text::name(&loaded.name),
                        at.line,
                        at.column
                    ));
                    if let Err(error) = line {
                        written = Err(error);
                        return;
                    }
                    fields.push(("outcome", Json::string("no-verdict")));
                    fields.push(("reason", Json::string(reason)));
                    fields.push(("message", Json::string(message)));
                    // The entry's place, as its line gives it (choice 79).
                    fields.push(("location", location(&at)));
                } else if !fails {
                    fields.push(("outcome", Json::string("satisfies")));
                } else {
                    let problems = match report_problems(loaded, output, &data, &kind, issues) {
                        Ok(problems) => problems,
                        Err(error) => {
                            written = Err(error);
                            return;
                        }
                    };
                    fields.push(("outcome", Json::string("fails")));
                    fields.push(("problems", problems));
                }
                if !warnings.is_empty() {
                    fields.push(("warnings", located(loaded, warnings)));
                }
                if output.report.is_some() {
                    checks.rows.push(Json::Object(fields));
                }
            },
        )?;
        written?;
        checks.failed = failing.sources + failing.bindings;
        checks.failed_sources = failing.sources;
        // Every kind was described before any entry was worded.
        noted.append(&mut checks.warnings);
        checks.warnings = noted;
        for group in unread {
            checks
                .warnings
                .push(group.warning(argument, &loaded.shown()));
        }
        Ok(checks)
    }

    /// Warnings and next steps follow the result line.
    pub(super) fn notes(&mut self, output: &Output<'_>) -> io::Result<()> {
        for warning in self.warnings.drain(..) {
            output.warnings.warn(warning);
        }
        for hint in &self.hints {
            output.note("hint", hint)?;
        }
        Ok(())
    }

    /// The number of sources and bindings whose data failed.
    pub(super) fn failed(&self) -> usize {
        self.failed
    }

    /// Plain validate's warning, without its prefix, in the examples
    /// warning's form (choice 72, S5): the sources and bindings whose data
    /// fails, and the command that lists them, given as the validate command
    /// for this entry (with its `--at`). None when nothing fails.
    pub(super) fn failing(&self, validate: &str) -> Option<String> {
        let count = |n: usize, noun: &str| format!("{n} {noun}{}", if n == 1 { "" } else { "s" });
        let subject = match (self.failed_sources, self.failed - self.failed_sources) {
            (0, 0) => return None,
            (sources, 0) => count(sources, "source"),
            (0, bindings) => count(bindings, "binding"),
            (sources, bindings) => {
                format!(
                    "{} and {}",
                    count(sources, "source"),
                    count(bindings, "binding")
                )
            }
        };
        let (check, pronoun) = if self.failed == 1 {
            ("its kind's check", "it")
        } else {
            ("their kinds' checks", "them")
        };
        Some(format!(
            "the data of {subject} fails {check}; {validate} --kinds lists {pronoun}"
        ))
    }

    pub(super) fn status(&self) -> Status {
        if self.failed > 0 {
            Status::No
        } else if self.unchecked > 0 {
            Status::NoVerdict
        } else {
            Status::Done
        }
    }

    pub(super) fn summary(&self, sources: usize, bindings: usize) -> String {
        let subjects = format!(
            "{sources} source{} and {bindings} binding{}",
            if sources == 1 { "" } else { "s" },
            if bindings == 1 { "" } else { "s" }
        );
        // The count leads its own clause, so "N of" never reads as N of the
        // sources alone (STYLE S7). An entry fails its kind's check, the
        // schema or a rule beyond it, such as a target the source's
        // document must hold (choice 74).
        let failures = match self.failed {
            0 => None,
            1 => Some(format!("of {subjects}, 1 fails its kind's check")),
            n => Some(format!("of {subjects}, {n} fail their kinds' checks")),
        };
        let mut line = match (failures, self.unchecked) {
            (Some(failed), 0) => failed,
            (Some(failed), n) => format!("{failed}; {n} without a verdict"),
            (None, 0) if sources + bindings == 0 => "no kind data to check".into(),
            (None, 0) => format!("{subjects} satisfy their kinds' schemas"),
            (None, n) => format!(
                "{n} kind check{} without a verdict",
                if n == 1 { "" } else { "s" }
            ),
        };
        // Whose schemas judged, where a delegate's did (choice 79).
        for (id, kinds) in &self.delegated {
            let kinds: Vec<String> = kinds
                .iter()
                .map(|k| text::visible(k).into_owned())
                .collect();
            line.push_str(&format!(
                "; delegate {} gave the schemas of {}",
                text::visible(id),
                text::series(&kinds, "and")
            ));
        }
        line
    }
}

/// The bindings of one source whose data the kind left partly unchecked,
/// in document order, each with the JSON Pointer to what it left.
struct Unread {
    source: String,
    unchecked: Unchecked,
    pulls: bool,
    /// The add that embeds the source's description, for one that holds
    /// only a location.
    hints: Vec<String>,
    bindings: Vec<(String, String)>,
}

impl Unread {
    /// For several bindings, one line for the source, then a detail line
    /// locating each (S2).
    fn warning(&self, argument: &str, name: &str) -> Warning {
        let keys: Vec<&str> = self.bindings.iter().map(|(key, _)| key.as_str()).collect();
        let mut warning = Warning::new(unchecked_binding(
            argument,
            name,
            &self.source,
            &keys,
            &self.unchecked,
            self.pulls,
        ));
        if keys.len() > 1 {
            for (key, pointer) in &self.bindings {
                warning.detail(format!("binding {} (at {pointer})", text::visible(key)));
            }
        }
        warning.hints(self.hints.clone())
    }
}

/// The warning, without its prefix, that what the kind reads in the data
/// of `bindings` was not checked against their source `source` in document
/// `argument`, which text names `name` ([`Loaded::shown`]), with the
/// command that checks it when the kind supports pull (S5): pull --check
/// reads the source and reports each binding it does not match. The
/// document is named in the subject, as a
/// warning names what it is about first (S5).
pub(crate) fn unchecked_binding(
    argument: &str,
    name: &str,
    source: &str,
    bindings: &[&str],
    unchecked: &Unchecked,
    pulls: bool,
) -> String {
    let (subject, pronoun) = match bindings {
        [one] => (
            format!(
                "binding {}'s {} in {name}",
                text::visible(one),
                unchecked.what
            ),
            "it",
        ),
        many => (
            format!(
                "the {} of each of {} bindings in {name}",
                unchecked.what,
                many.len()
            ),
            "them",
        ),
    };
    let sentence = unchecked.sentence(&subject, &text::visible(source));
    if !pulls {
        return sentence;
    }
    // ob source pull reads a path or -, never a URL (R1), so ob show reads
    // a document from a URL for it, as the bundle hints do (choice 64).
    let pull = if obi::is_url(argument) {
        format!(
            "ob show {} -F json | ob source pull -",
            text::shell(argument)
        )
    } else {
        format!("ob source pull {}", text::hint_document(argument))
    };
    format!(
        "{sentence}; {pull} {} --check checks {pronoun}",
        text::shell(source)
    )
}

/// Each value of the data of `entry`, a `part` (`source` or `binding`), that
/// its kind's schema of it rejects, and why, in the words ob validate --kinds
/// gives: the entry itself where it holds no data. None where the schema
/// accepts the data or gives no verdict.
pub(crate) fn rejected<'a>(
    part: &str,
    schema: &crate::kind_data::KindSchema,
    entry: JsonRef<'a>,
) -> Vec<(JsonRef<'a>, String)> {
    let Some(data) = entry.get("data") else {
        return vec![(entry, missing(part))];
    };
    match schema.explain(&data.to_owned()) {
        ValueOutcome::Fails { problems, .. } => failures(data, &problems),
        _ => vec![],
    }
}

/// Why an entry without data fails a kind that gives a schema of it.
fn missing(part: &str) -> String {
    format!("{part} data is missing")
}

fn failures<'a>(data: JsonRef<'a>, problems: &[ValueProblem]) -> Vec<(JsonRef<'a>, String)> {
    if problems.is_empty() {
        return vec![(data, "value fails its kind's schema".to_owned())];
    }
    problems
        .iter()
        .map(|p| {
            let at = data.at_pointer(&p.instance).unwrap_or(data);
            (at, crate::kind_data::detail(p))
        })
        .collect()
}

/// A located kind check or descriptor schema finding.
struct LocatedFinding<'a> {
    node: JsonRef<'a>,
    source_location: Option<Json>,
    message: String,
    code: Option<String>,
    remedy: Option<crate::kinds::BindingRemedy>,
}

impl<'a> LocatedFinding<'a> {
    fn new(node: JsonRef<'a>, message: String) -> Self {
        Self {
            node,
            source_location: None,
            message,
            code: None,
            remedy: None,
        }
    }

    fn kind(node: JsonRef<'a>, message: String, problem: &crate::kinds::BindingProblem) -> Self {
        Self {
            node,
            source_location: None,
            message,
            code: Some(problem.code.clone()),
            remedy: problem.remedy().cloned(),
        }
    }

    fn report(self, at: &crate::findings::Place) -> Json {
        let mut fields = vec![
            (
                "location",
                self.source_location.unwrap_or_else(|| location(at)),
            ),
            ("message", Json::string(self.message)),
        ];
        if let Some(code) = self.code {
            fields.push(("code", Json::string(code)));
        }
        if let Some(remedy) = self.remedy {
            fields.push(("remedy", Json::from(&remedy)));
        }
        Json::Object(fields)
    }
}

/// Each warning as a report row.
fn located(loaded: &Loaded, warnings: Vec<LocatedFinding<'_>>) -> Json {
    Json::Array(
        warnings
            .into_iter()
            .map(|finding| {
                let at = loaded.place(&finding.node.location());
                finding.report(&at)
            })
            .collect(),
    )
}

/// Each problem of an entry's data as a finding line, `data` naming the
/// part's data and the delegate whose schema judged it, if one did.
fn report_problems(
    loaded: &Loaded,
    output: &Output<'_>,
    data: &str,
    kind: &str,
    issues: Vec<LocatedFinding<'_>>,
) -> io::Result<Json> {
    let mut rows = Vec::new();
    for finding in issues {
        let at = loaded.place(&finding.node.location());
        let pointer = at.pointer.as_ref().map_or_else(|| "/".into(), text::at);
        output.line(&format!(
            "{}:{}:{}: {kind}: {data}: {} (at {pointer})",
            text::name(&loaded.name),
            at.line,
            at.column,
            text::visible(&finding.message),
        ))?;
        if output.report.is_some() {
            rows.push(finding.report(&at));
        }
    }
    Ok(Json::Array(rows))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kinds::{Provider, Uncallable};
    use openbindings_kind_description::{KindDescription, KindDescriptor, KindSummary};
    use std::{
        future::{Ready, ready},
        rc::Rc,
    };

    /// A built-in kind that describes binding data as any object.
    struct Calls;
    impl KindDescriptor for Calls {
        type Error = io::Error;
        type List<'a> = Ready<io::Result<Vec<KindSummary>>>;
        type Describe<'a> = Ready<io::Result<KindDescription>>;
        fn handle_list_kinds(&self, _: CancellationToken) -> Self::List<'_> {
            ready(Ok(vec![]))
        }
        fn handle_describe_kind(
            &self,
            _: DescribeKindRequest,
            _: CancellationToken,
        ) -> Self::Describe<'_> {
            let text = r#"{"kind":"test.calls@1","description":"Test kind","supports":[],"bindingData":{"type":"object"}}"#;
            let description = openbindings::JsonValue::parse(text).unwrap();
            ready(Ok(KindDescription::from_json(description).unwrap()))
        }
    }

    /// Data the kind's schema accepts but this ob cannot call satisfies the
    /// kind, with a warning that names why and never changes the result.
    #[test]
    fn data_this_ob_cannot_call_satisfies_its_kind_with_a_warning() {
        let text = r#"{"openbindings":"0.2.0","operations":{"op":{}},
"sources":{"s":{"kind":"test.calls@1"}},
"bindings":{"op.s":{"operation":"op","source":"s","data":{"input":"$x"}},
"op.t":{"operation":"op","source":"s","data":{}}}}"#;
        let loaded = obi::Versioned::from_bytes(text.into())
            .loaded("t.obi.json")
            .ok()
            .unwrap();
        let doc = loaded.validation.conformant().unwrap();
        let mut registry = Registry::default();
        registry.register(
            Provider::new("test.calls@1", "built-in", Rc::new(Calls)).with_binding_check(Rc::new(
                |doc, key| match doc.binding(key).and_then(|b| b.data()) {
                    Some(data) if data.view().get("input").is_some() => {
                        BindingCheck::Uncallable(Uncallable {
                            at: "/input",
                            reason: "test.unsupported-profile".into(),
                            problem: None,
                        })
                    }
                    _ => BindingCheck::Met,
                },
            )),
        );
        let warned = Warnings::default();
        let output = Output {
            quiet: false,
            report: Some(json::Documents::default()),
            warnings: &warned,
            gone: Default::default(),
        };
        let checks = Checks::run("t.obi.json", &doc, &loaded, &output, &registry).unwrap();
        assert_eq!((checks.status(), checks.failed()), (Status::Done, 0));
        assert_eq!(
            checks.summary(1, 2),
            "1 source and 2 bindings satisfy their kinds' schemas"
        );
        assert_eq!(
            crate::output::lines(&checks.warnings),
            [
                "warning: t.obi.json: binding op.s's data satisfies its kind's schema, but this ob cannot call it (test.unsupported-profile)",
                "hint: use a supported binding mapping or choose another invoker"
            ]
        );
        let rows: Vec<serde_json::Value> = (checks.rows.iter())
            .map(|row| {
                let mut text = Vec::new();
                crate::json::write(&mut text, row).unwrap();
                serde_json::from_slice(&text).unwrap()
            })
            .collect();
        let warned = &rows[1]["warnings"];
        assert_eq!(rows[1]["outcome"], "satisfies");
        assert_eq!(
            (&warned[0]["message"], &warned[0]["location"]["pointer"]),
            (
                &serde_json::json!(
                    "the data satisfies its kind's schema, but this ob cannot call it (test.unsupported-profile)"
                ),
                &serde_json::json!("/bindings/op.s/data/input")
            )
        );
        assert_eq!(rows[2]["outcome"], "satisfies");
        assert!(rows[2].get("warnings").is_none());
    }
}
