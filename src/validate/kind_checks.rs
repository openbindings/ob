use super::*;
use crate::kind_data::KindSchema;
use crate::kinds::{BindingCheck, Registry, SourceFinding, Uncallable, Unchecked};
use crate::run::Run;
use crate::sources::SourceCommands;
use ob_validate::kind_data::{self, Described, Entry, Failing, Judgement};
use openbindings::{JsonRef, ValueOutcome, ValueProblem};
use openbindings_kind_description::{
    CancellationToken, DESCRIBE_KIND, DescribeKindRequest, KindDescriptorExt,
};
use std::collections::HashMap;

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
struct Schemas {
    origin: Option<String>,
    described: Described<KindSchema, NoVerdict>,
}

impl Schemas {
    fn unavailable(origin: Option<&str>, why: NoVerdict) -> Self {
        Self {
            origin: origin.map(str::to_owned),
            described: Described {
                source: Err(why.clone()),
                binding: Err(why),
            },
        }
    }

    /// What the kind's provider describes, and a warning when the provider
    /// is a delegate that could not describe it.
    fn load(
        kind: &str,
        registry: &Registry,
        runtime: &tokio::runtime::Runtime,
        warnings: &mut Vec<Warning>,
    ) -> Self {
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
            return Self::unavailable(None, why);
        };
        let origin = provider.origin();
        let Ok(request) = DescribeKindRequest::new(kind) else {
            return Self::unavailable(Some(origin), unsupported());
        };
        let described = runtime.block_on(
            provider
                .descriptor()
                .describe_kind(request, CancellationToken::new()),
        );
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
                return Self::unavailable(Some(origin), why);
            }
        };
        let prepare = |part: &str, schema: Option<openbindings::JsonValue>| {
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
        Self {
            origin: Some(origin.to_owned()),
            described: Described {
                source: prepare("source", desc.source_data()),
                binding: prepare("binding", desc.binding_data()),
            },
        }
    }
}

#[derive(Default)]
pub(super) struct Checks {
    failed: Failing,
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
    /// --kinds: checks each entry's data with what `registry` provides,
    /// printing its findings as it goes; its warnings wait for
    /// [`Checks::notes`].
    pub(super) fn run(
        argument: &str,
        doc: &ConformantDocument,
        loaded: &Loaded,
        output: &Output<'_>,
        registry: &Registry,
    ) -> io::Result<Self> {
        Self::check(
            argument,
            doc,
            loaded,
            output.warnings.run(),
            Some(output),
            registry,
        )
    }

    /// Plain validate (choice 74): the same check of each entry whose kind
    /// this ob supports built in, asking no delegate, which reads only the
    /// document, so nothing is fetched. It prints nothing, not even the
    /// warnings --kinds gives: it counts what fails, for
    /// [`Checks::failing`].
    pub(super) fn built_in(
        argument: &str,
        doc: &ConformantDocument,
        loaded: &Loaded,
        run: &Run,
    ) -> io::Result<Self> {
        Self::check(
            argument,
            doc,
            loaded,
            run,
            None,
            &crate::installed_kinds::builtins(),
        )
    }

    /// The check, listing each result on `listing` when given. It ends
    /// before the next entry once `run` is stopped.
    fn check(
        argument: &str,
        doc: &ConformantDocument,
        loaded: &Loaded,
        run: &Run,
        listing: Option<&Output<'_>>,
        registry: &Registry,
    ) -> io::Result<Self> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let mut cache = HashMap::new();
        let mut checks = Self::default();
        let mut unread: Vec<Unread> = Vec::new();
        let mut take_one = crate::service::TakeOne::new();
        for item in kind_data::entries(doc) {
            run.going_on()?;
            let (key, kind) = (item.key(), item.kind());
            let schemas = cache
                .entry(kind.clone())
                .or_insert_with(|| Schemas::load(&kind, registry, &runtime, &mut checks.warnings));
            let provider = registry.get(&kind);
            let judgement = kind_data::judge(
                &item,
                &schemas.described,
                |valid, data| match listing {
                    Some(_) => valid.explain(data),
                    None => valid.evaluate(data),
                },
                // The kind's rule beyond its schema, such as a target the
                // source's embedded document must hold.
                || provider.map_or(BindingCheck::Met, |p| p.check_binding(doc, key)),
            );
            // Only a problem fails the binding: data this ob cannot call, or
            // that the kind left unchecked, holds (choice 74).
            let fails = (checks.failed).count(&item, &judgement, |check| {
                matches!(check, BindingCheck::Problem(_))
            });
            // The plain check counts what fails, and lists nothing.
            let Some(output) = listing else { continue };
            let entry = item.value();
            let (part, source_data) = match &item {
                Entry::Source(_) => ("source", None),
                Entry::Binding(binding) => {
                    let source = binding.source();
                    ("binding", Some((source.key().to_owned(), source.data())))
                }
            };
            let described = !matches!(judgement, Judgement::Undescribed(_));
            let mut issues = Vec::new();
            let mut warnings = Vec::new();
            let mut reason = None;
            if let Entry::Binding(binding) = &item
                && let (Some(provider), Some(data)) = (provider, entry.get("data"))
            {
                let mut notes = provider.binding_notes(binding, data);
                if (registry.for_invoke(&kind)).is_some_and(|it| it.makes_calls()) {
                    let found = crate::service::meetings(binding, data, registry, &mut take_one);
                    notes.extend(found);
                    notes.extend(crate::service::unknowns(binding, data, registry));
                }
                for (node, message) in notes {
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
            match judgement {
                Judgement::Undescribed(why) => reason = Some(why.clone()),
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
                    if let BindingCheck::Problem(problem) = check {
                        let node = at(problem.at());
                        let mut message = problem.message().to_owned();
                        if loaded.within.is_none()
                            && let (Some(provider), Some((source, held))) = (provider, &source_data)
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
                                let hint = problem.hint.clone().unwrap_or_else(|| {
                                    crate::sources::source_repair_hint(
                                        remedy,
                                        argument,
                                        source,
                                        location.as_deref(),
                                    )
                                });
                                if !checks.hints.contains(&hint) {
                                    checks.hints.push(hint);
                                }
                            }
                            checks.warnings.push(Warning::new(text::visible(&warning)));
                        } else if let Some(problem) = &uncallable.problem {
                            warning
                                .push_str(&uncallable.sentence(&format!("binding {key}'s data")));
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
                            warning
                                .push_str(&uncallable.sentence(&format!("binding {key}'s data")));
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
                        let pointer = place.pointer.as_ref().map_or_else(|| "/".into(), text::at);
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
                        let writes = loaded.within.is_none() && !obi::read_only(argument);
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
                        warnings.push(LocatedFinding::new(data, mismatch.sentence("the target")));
                    }
                }
                Judgement::Fails(data, problems) => {
                    issues.extend(
                        failures(data, &problems)
                            .into_iter()
                            .map(|(node, message)| LocatedFinding::new(node, message)),
                    );
                    // A descriptor can reject the data before the kind's check runs.
                    // Prefer the kind's explanation at the same invalid member. Of the
                    // data as a whole, the schema says more exactly what is wrong.
                    if source_data.is_some()
                        && let Some(provider) = provider
                        && let BindingCheck::Problem(problem)
                        | BindingCheck::Uncallable(Uncallable {
                            problem: Some(problem),
                            ..
                        }) = provider.check_binding(doc, key)
                        && let Some(at) = problem.in_data()
                        && let Some(node) = data.at(at)
                        && let location = node.location()
                        && (problem.remedy().is_some()
                            || !at.is_empty()
                                && issues.iter().any(|issue| issue.node.location() == location))
                    {
                        issues.retain(|issue| issue.node.location() != location);
                        issues.insert(
                            0,
                            LocatedFinding::kind(node, problem.message().to_owned(), &problem),
                        );
                    }
                }
                Judgement::Undecided(outcome) => {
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
            if let Some(id) = &schemas.origin {
                fields.push(("provider", Json::string(id)));
            }
            // A delegate's schema judged the entry when ob could use it; a
            // no verdict for want of one says whose in its message.
            let judge = schemas
                .origin
                .as_deref()
                .filter(|id| *id != "built-in" && described);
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
                output.line(&format!(
                    "{}:{}:{}: {kind}: {data}: no verdict ({reason}): {message} (at {pointer})",
                    text::name(&loaded.name),
                    at.line,
                    at.column
                ))?;
                fields.push(("outcome", Json::string("no-verdict")));
                fields.push(("reason", Json::string(reason)));
                fields.push(("message", Json::string(message)));
                // The entry's place, as its line gives it (choice 79).
                fields.push(("location", location(&at)));
            } else if !fails {
                fields.push(("outcome", Json::string("satisfies")));
            } else {
                let problems = report_problems(loaded, output, &data, &kind, issues)?;
                fields.push(("outcome", Json::string("fails")));
                fields.push(("problems", problems));
            }
            if !warnings.is_empty() {
                fields.push(("warnings", located(loaded, warnings)));
            }
            if output.report.is_some() {
                checks.rows.push(Json::Object(fields));
            }
        }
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
        self.failed.total()
    }

    /// Plain validate's warning, without its prefix, in the examples
    /// warning's form (choice 72, S5): the sources and bindings whose data
    /// fails, and the command that lists them, given as the validate command
    /// for this entry (with its `--at`). None when nothing fails.
    pub(super) fn failing(&self, validate: &str) -> Option<String> {
        let count = |n: usize, noun: &str| format!("{n} {noun}{}", if n == 1 { "" } else { "s" });
        let subject = match (self.failed.sources, self.failed.bindings) {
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
        let (check, pronoun) = if self.failed() == 1 {
            ("its kind's check", "it")
        } else {
            ("their kinds' checks", "them")
        };
        Some(format!(
            "the data of {subject} fails {check}; {validate} --kinds lists {pronoun}"
        ))
    }

    pub(super) fn status(&self) -> Status {
        if self.failed() > 0 {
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
        let failures = match self.failed() {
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
    // ob source pull reads a path or -, never a URL (R1) nor a registered
    // interface, so ob show reads such a document for it, as the bundle hints do
    // (choice 64).
    let pull = if obi::read_only(argument) {
        format!(
            "ob show {} -F json | ob source pull -",
            text::document_argument(argument)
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
    use crate::kinds::{BindingProblem, Provider};
    use openbindings_kind_description::{KindDescription, KindDescriptor, KindSummary};
    use std::{
        cell::{Cell, RefCell},
        future::{Ready, ready},
        rc::Rc,
    };

    /// One source and three bindings: data both schemas below accept, data
    /// only [LENIENT] accepts, and none.
    const DOCUMENT: &str = r#"{"openbindings":"0.2.0","operations":{"op":{}},
"sources":{"s":{"kind":"test.supplied@1","data":{"root":"/"}}},
"bindings":{"op.ok":{"operation":"op","source":"s","data":{"path":"/a"}},
"op.bad":{"operation":"op","source":"s","data":{"path":1}},
"op.bare":{"operation":"op","source":"s"}}}"#;
    const KIND: &str = "test.supplied@1";
    /// The source holds; op.bad fails the schema and op.bare holds no data.
    const STRICT: &str = r#""sourceData":{"type":"object"},"bindingData":{"type":"object","properties":{"path":{"type":"string"}}}"#;
    /// The source holds data the kind carries none of; op.bare holds none.
    const LENIENT: &str = r#""bindingData":{"type":"object"}"#;

    /// No built-in kind has a check that only a pull makes, so this says what
    /// one would get: a command that can run for each form of an argument.
    #[test]
    fn a_check_that_a_pull_makes_names_a_command_that_can_run() {
        let unchecked = Unchecked {
            at: "",
            what: "target",
            why: "is elsewhere".into(),
            pull_checks: true,
            code: None,
        };
        for (argument, pull) in [
            ("doc.obi", "ob source pull doc.obi"),
            (
                "interface:acme",
                "ob show interface:acme -F json | ob source pull -",
            ),
            (
                "https://a.test/obi",
                "ob show https://a.test/obi -F json | ob source pull -",
            ),
        ] {
            let said = unchecked_binding(argument, "it", "api", &["b"], &unchecked, true);
            assert!(
                said.ends_with(&format!("; {pull} api --check checks it")),
                "{said}"
            );
        }
    }

    /// Describes `named` with `schemas`, counting how often it is asked.
    struct Supplier {
        named: &'static str,
        schemas: &'static str,
        asked: Cell<usize>,
    }
    impl Supplier {
        fn new(named: &'static str, schemas: &'static str) -> Rc<Self> {
            Rc::new(Self {
                named,
                schemas,
                asked: Cell::new(0),
            })
        }
    }
    impl KindDescriptor for Supplier {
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
            self.asked.set(self.asked.get() + 1);
            let text = format!(
                r#"{{"kind":"{}","description":"Test kind","supports":[],{}}}"#,
                self.named, self.schemas
            );
            let description = openbindings::JsonValue::parse(text).unwrap();
            ready(Ok(KindDescription::from_json(description).unwrap()))
        }
    }

    fn read(text: &str) -> (Loaded, ConformantDocument) {
        let loaded = obi::Versioned::from_bytes(text.into())
            .loaded("t.obi.json")
            .ok()
            .unwrap();
        let doc = loaded.validation.conformant().unwrap();
        (loaded, doc)
    }

    /// [DOCUMENT] checked with `registry`: what fails on both paths, and of
    /// --kinds its status and how many entries it gave no verdict.
    fn checked(registry: &Registry) -> (Failing, Status, usize) {
        let (loaded, doc) = read(DOCUMENT);
        let warned = Warnings::default();
        let output = Output {
            quiet: false,
            report: Some(json::Documents::default()),
            warnings: &warned,
            gone: Default::default(),
        };
        let plain =
            Checks::check("t.obi.json", &doc, &loaded, &Run::default(), None, registry).unwrap();
        let kinds = Checks::run("t.obi.json", &doc, &loaded, &output, registry).unwrap();
        assert_eq!(plain.failed, kinds.failed);
        assert!(plain.rows.is_empty() && plain.hints.is_empty());
        assert_eq!(kinds.rows.len(), 4);
        (kinds.failed, kinds.status(), kinds.unchecked)
    }
    const fn failing(sources: usize, bindings: usize) -> Failing {
        Failing { sources, bindings }
    }

    /// Where no provider describes the kind, or the one that answers
    /// describes another, no entry has a verdict and none counts as failing.
    #[test]
    fn a_missing_or_mismatched_provider_gives_no_verdict_not_a_failure() {
        let none = (failing(0, 0), Status::NoVerdict, 4);
        assert_eq!(checked(&Registry::default()), none);
        let other = Supplier::new("test.other@1", STRICT);
        let mut registry = Registry::default();
        registry.register(Provider::new(KIND, "d_0001", other.clone()));
        assert_eq!(checked(&registry), none);
        assert_eq!(other.asked.get(), 2, "once a run, whatever its entries");
    }

    /// The count is of the provider the registry selects, and moves with it.
    #[test]
    fn a_replaced_provider_moves_the_count() {
        let (lenient, strict) = (Supplier::new(KIND, LENIENT), Supplier::new(KIND, STRICT));
        let mut registry = Registry::default();
        registry.register(Provider::new(KIND, "d_0001", lenient.clone()));
        registry.register(Provider::new(KIND, "d_0002", strict.clone()));
        assert_eq!(checked(&registry), (failing(1, 1), Status::No, 0));
        assert_eq!((lenient.asked.get(), strict.asked.get()), (2, 0));
        registry.pass_over(KIND, "d_0001", None);
        assert_eq!(checked(&registry), (failing(0, 2), Status::No, 0));
        assert_eq!((lenient.asked.get(), strict.asked.get()), (2, 2));
    }

    /// ob's own graphs are looked through although another provider comes first for a pull
    /// of their kind, because ob still makes the call.
    #[test]
    fn a_graph_that_ob_runs_is_looked_through_whoever_pulls_its_kind() {
        let kind = "local.operation-graph.r1";
        let text = serde_json::json!({
            "openbindings": "0.2.0",
            "operations": {"order": {}, "a": {}, "b": {}},
            "sources": {"graph": {"kind": kind}, "api": {"kind": "local.openapi-3.1.r3"}},
            "bindings": {"order.graph": {"operation": "order", "source": "graph", "data": {
                "nodes": {"a": "a", "b": "b"},
                "edges": [["$input", "a"], ["$input", "b"], ["b", "a"]]
            }}, "a.graph": {"operation": "a", "source": "graph", "data": {
                "nodes": {"b": "b"}, "edges": [["$input", "b"], ["b", "$output"]]
            }}, "b.api": {"operation": "b", "source": "api"}}
        });
        let (loaded, doc) = read(&text.to_string());
        for job in ["", "pull"] {
            let mut registry = crate::installed_kinds::shipped();
            if !job.is_empty() {
                crate::service_cases::elsewhere(&mut registry, kind, job);
            }
            let warned = Warnings::default();
            let output = Output {
                quiet: false,
                report: Some(json::Documents::default()),
                warnings: &warned,
                gone: Default::default(),
            };
            let run = Checks::run("t.obi.json", &doc, &loaded, &output, &registry).unwrap();
            let warnings = format!("{:?}", run.warnings);
            assert!(
                warnings.contains("2 edges lead to step"),
                "{job}: {warnings}"
            );
        }
    }

    /// A kind's rule beyond its schema counts on both paths, and is asked for
    /// the count only of data the schema accepts. --kinds asks it again of a
    /// binding whose data fails, for its wording alone.
    #[test]
    fn a_rule_beyond_the_schema_counts_where_the_schema_holds() {
        let asked = Rc::new(RefCell::new(Vec::new()));
        let seen = asked.clone();
        let mut registry = Registry::default();
        registry.register(
            Provider::new(KIND, "built-in", Supplier::new(KIND, STRICT)).with_binding_check(
                Rc::new(move |_, key| {
                    seen.borrow_mut().push(key.to_owned());
                    BindingCheck::Problem(BindingProblem {
                        code: "test.rule".into(),
                        at: None,
                        message: "breaks the kind's rule".into(),
                        hint: None,
                        explanation: None,
                    })
                }),
            ),
        );
        assert_eq!(checked(&registry), (failing(0, 3), Status::No, 0));
        assert_eq!(*asked.borrow(), ["op.ok", "op.ok", "op.bad"]);
    }

    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    /// An output whose flush fails with `with` once an entry was `asked` about.
    struct StopsAfterOne {
        asked: Arc<AtomicUsize>,
        with: io::ErrorKind,
    }
    impl io::Write for StopsAfterOne {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            match self.asked.load(Ordering::Relaxed) {
                0 => Ok(()),
                _ => Err(self.with.into()),
            }
        }
    }

    /// A run stopped while an entry is checked checks no entry after it,
    /// though it writes nothing between them. A reader that left stops
    /// nothing.
    #[test]
    fn a_stopped_run_checks_no_further_entry() {
        let bindings: Vec<_> = (0..20)
            .map(|n| format!(r#""b{n}":{{"operation":"op","source":"s","data":{{}}}}"#))
            .collect();
        let (loaded, doc) = read(&format!(
            r#"{{"openbindings":"0.2.0","operations":{{"op":{{}}}},
"sources":{{"s":{{"kind":"{KIND}","data":{{}}}}}},"bindings":{{{}}}}}"#,
            bindings.join(",")
        ));
        for (with, entries) in [
            (io::ErrorKind::Other, 1),
            (io::ErrorKind::BrokenPipe, bindings.len()),
        ] {
            let asked = Arc::new(AtomicUsize::new(0));
            let seen = asked.clone();
            let mut registry = Registry::default();
            registry.register(
                Provider::new(KIND, "built-in", Supplier::new(KIND, STRICT)).with_binding_check(
                    Rc::new(move |_, _| {
                        seen.fetch_add(1, Ordering::Relaxed);
                        BindingCheck::Met
                    }),
                ),
            );
            let stdout = StopsAfterOne {
                asked: asked.clone(),
                with,
            };
            let run = Run::given(".".into(), io::empty(), stdout, io::sink());
            let checks = Checks::check("t.obi.json", &doc, &loaded, &run, None, &registry);
            assert_eq!(asked.load(Ordering::Relaxed), entries, "{with:?}");
            assert_eq!(checks.is_ok(), entries > 1, "{with:?}");
        }
    }

    /// A line that cannot be written, as on a full volume, ends the check
    /// there: the next entry's kind is never described. The test runs itself
    /// again, in a process whose standard output it can replace.
    #[cfg(unix)]
    #[test]
    fn a_line_that_cannot_be_written_ends_the_check() {
        use std::{
            io::{Seek, SeekFrom},
            os::fd::{AsFd, AsRawFd},
        };
        if std::env::var_os("OB_TEST_FULL_OUTPUT").is_none() {
            let limited = r#"trap "" XFSZ; ulimit -f 4096; exec "$@""#;
            let output = std::process::Command::new("/bin/sh")
                .args(["-c", limited, "sh"])
                .arg(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "validate::kind_checks::tests::a_line_that_cannot_be_written_ends_the_check",
                ])
                .env("OB_TEST_FULL_OUTPUT", "1")
                .output()
                .unwrap();
            let said = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success() && said.contains("1 passed"),
                "{output:?}"
            );
            return;
        }
        let (loaded, doc) = read(
            r#"{"openbindings":"0.2.0","operations":{},"sources":{
"a":{"kind":"test.first@1","data":1},"b":{"kind":"test.second@1","data":2}}}"#,
        );
        let mut registry = Registry::default();
        let [first, second] = ["test.first@1", "test.second@1"].map(|kind| {
            let supplier = Supplier::new(kind, LENIENT);
            registry.register(Provider::new(kind, "built-in", supplier.clone()));
            supplier
        });
        let warned = Warnings::default();
        let output = Output {
            quiet: false,
            report: None,
            warnings: &warned,
            gone: Default::default(),
        };
        let run = || Checks::run("t.obi.json", &doc, &loaded, &output, &registry);
        // A file already as long as a file may be here: a shell counts the
        // limit in blocks of 512 or 1,024 bytes.
        let mut full = tempfile::tempfile().unwrap();
        full.seek(SeekFrom::Start(4 << 20)).unwrap();
        let own = io::stdout().as_fd().try_clone_to_owned().unwrap();
        // SAFETY: both descriptors are open, and no other thread of this
        // process writes standard output.
        let put = |fd| assert_ne!(unsafe { libc::dup2(fd, 1) }, -1);
        put(full.as_raw_fd());
        let ended = run();
        put(own.as_raw_fd());
        assert!(ended.is_err_and(|error| crate::output::unwritten(&error)));
        assert_eq!((first.asked.get(), second.asked.get()), (1, 0));
        // Written, the same check reaches both.
        assert_eq!(run().unwrap().failed, failing(2, 0));
        assert_eq!((first.asked.get(), second.asked.get()), (2, 1));
    }

    /// Data the kind's schema accepts but this ob cannot call satisfies the
    /// kind, with a warning that names why and never changes the result.
    #[test]
    fn data_this_ob_cannot_call_satisfies_its_kind_with_a_warning() {
        let text = r#"{"openbindings":"0.2.0","operations":{"op":{}},
"sources":{"s":{"kind":"test.calls@1"}},
"bindings":{"op.s":{"operation":"op","source":"s","data":{"input":"$x"}},
"op.t":{"operation":"op","source":"s","data":{}}}}"#;
        let (loaded, doc) = read(text);
        let mut registry = Registry::default();
        registry.register(
            Provider::new(
                "test.calls@1",
                "built-in",
                Supplier::new("test.calls@1", LENIENT),
            )
            .with_binding_check(Rc::new(|doc, key| {
                match doc.binding(key).and_then(|b| b.data()) {
                    Some(data) if data.view().get("input").is_some() => {
                        BindingCheck::Uncallable(Uncallable {
                            at: "/input",
                            reason: "test.unsupported-profile".into(),
                            problem: None,
                        })
                    }
                    _ => BindingCheck::Met,
                }
            })),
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
