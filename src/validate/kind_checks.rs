use super::*;
use crate::kinds::{BindingCheck, Registry, Unchecked};
use openbindings::{JsonRef, ValueOutcome, ValueProblem};
use openbindings_kind_description::{CancellationToken, DescribeKindRequest, KindDescriptorExt};
use std::collections::HashMap;

type Schema = Result<Option<crate::kind_data::KindSchema>, &'static str>;
struct Schemas {
    origin: Option<String>,
    source: Schema,
    binding: Schema,
}

impl Schemas {
    fn unavailable(origin: Option<&str>, reason: &'static str) -> Self {
        Self {
            origin: origin.map(str::to_owned),
            source: Err(reason),
            binding: Err(reason),
        }
    }

    fn load(kind: &str, registry: &Registry, runtime: &tokio::runtime::Runtime) -> Self {
        let Some(provider) = registry.get(kind) else {
            let reason = if registry.unasked().is_empty() {
                "kind-unsupported"
            } else {
                "delegate-unavailable"
            };
            return Self::unavailable(None, reason);
        };
        let Ok(request) = DescribeKindRequest::new(kind) else {
            return Self::unavailable(Some(provider.origin()), "kind-unsupported");
        };
        let Ok(desc) = runtime.block_on(
            provider
                .descriptor()
                .describe_kind(request, CancellationToken::new()),
        ) else {
            return Self::unavailable(Some(provider.origin()), "delegate-unavailable");
        };
        let prepare = |s: Option<openbindings::JsonValue>| {
            s.map(crate::kind_data::prepare)
                .transpose()
                .map_err(|_| "schema-unavailable")
        };
        Self {
            origin: Some(provider.origin().to_owned()),
            source: prepare(desc.source_data()),
            binding: prepare(desc.binding_data()),
        }
    }
}

#[derive(Default)]
pub(super) struct Checks {
    failed: usize,
    /// Of the entries that failed, the sources.
    failed_sources: usize,
    unchecked: usize,
    pub(super) rows: Vec<Json>,
    /// The warnings, without their prefix, held for after the document's
    /// result line, as every warning follows the report (S2).
    warnings: Vec<String>,
}

impl Checks {
    /// --kinds: checks each entry's data with what `registry` provides,
    /// printing its findings as it goes; its warnings wait for
    /// [`Checks::warn`].
    pub(super) fn run(
        argument: &str,
        doc: &ConformantDocument,
        loaded: &Loaded,
        output: &Output,
        registry: &Registry,
    ) -> io::Result<Self> {
        Self::check(argument, doc, loaded, Some(output), registry)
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
    ) -> io::Result<Self> {
        Self::check(argument, doc, loaded, None, &crate::kinds::registry())
    }

    /// The check, listing each result on `listing` when given.
    fn check(
        argument: &str,
        doc: &ConformantDocument,
        loaded: &Loaded,
        listing: Option<&Output>,
        registry: &Registry,
    ) -> io::Result<Self> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        // In document order, as every list ob prints (the SDK's are sorted).
        let sources: Vec<_> = keys(doc, "sources")
            .filter_map(|key| doc.source(key))
            .collect();
        let bindings: Vec<_> = keys(doc, "bindings")
            .filter_map(|key| doc.binding(key))
            .collect();
        let entries = sources
            .iter()
            .map(|s| ("source", s.key(), s.kind().to_owned(), s.value(), None))
            .chain(bindings.iter().map(|b| {
                let source = b.source();
                (
                    "binding",
                    b.key(),
                    source.kind().to_owned(),
                    b.value(),
                    Some((source.key().to_owned(), source.data())),
                )
            }));
        let mut cache = HashMap::new();
        let mut checks = Self::default();
        let mut unread: Vec<Unread> = Vec::new();
        for (part, key, kind, entry, source_data) in entries {
            let schemas = cache
                .entry(kind.clone())
                .or_insert_with(|| Schemas::load(&kind, registry, &runtime));
            let schema = if part == "source" {
                &schemas.source
            } else {
                &schemas.binding
            };
            let value = entry.get("data");
            let mut issues = Vec::new();
            let mut warnings = Vec::new();
            let mut reason = None;
            match (schema, value) {
                (Err(why), _) => reason = Some(*why),
                (Ok(None), None) => {}
                (Ok(None), Some(data)) => {
                    issues.push((data, format!("{part} entries of this kind carry no data")))
                }
                (Ok(Some(_)), None) => issues.push((entry, format!("{part} data is missing"))),
                (Ok(Some(valid)), Some(data)) => match valid.explain(&data.to_owned()) {
                    // The kind's rule beyond its schema, such as a target the
                    // source's embedded document must hold.
                    ValueOutcome::Satisfies => {
                        let provider = registry.get(&kind);
                        let check = match (provider, &source_data) {
                            (Some(provider), Some((_, source))) => {
                                provider.check_binding(source.as_ref(), &data.to_owned())
                            }
                            _ => BindingCheck::Met,
                        };
                        let at = |pointer: &str| {
                            let at = pointer.parse::<openbindings::Pointer>().ok();
                            at.and_then(|at| data.at_pointer(&at)).unwrap_or(data)
                        };
                        // Only --kinds warns of what the kind left unchecked
                        // or of an input no call can take; the plain check
                        // counts what fails.
                        if let BindingCheck::Problem(problem) = check {
                            issues.push((at(problem.at), problem.message));
                        } else if listing.is_some()
                            && let (BindingCheck::NotChecked(unchecked), Some((source, _))) =
                                (check, &source_data)
                        {
                            // Satisfies, as far as the kind could check: one
                            // warning per source names what it left unchecked.
                            let node = at(unchecked.at);
                            let place = loaded.place(&node.location());
                            let pointer =
                                place.pointer.as_ref().map_or_else(|| "/".into(), text::at);
                            warnings.push((
                                node,
                                unchecked.sentence(
                                    &format!("the {}", unchecked.what),
                                    &text::visible(source),
                                ),
                            ));
                            // ob source pull reads a whole document, so an
                            // OBI inside a file gets no command (choice 74).
                            let pulls = loaded.within.is_none()
                                && provider.is_some_and(|p| p.puller().is_some());
                            match unread.iter_mut().find(|u| u.source == *source) {
                                Some(group) => group.bindings.push((key.to_owned(), pointer)),
                                None => unread.push(Unread {
                                    source: source.clone(),
                                    unchecked,
                                    pulls,
                                    bindings: vec![(key.to_owned(), pointer)],
                                }),
                            }
                        } else if listing.is_some()
                            && let Some(mismatch) = source_data.and_then(|(_, source)| {
                                let operation = entry.get("operation")?.as_str()?;
                                provider?.input_mismatch(
                                    source.as_ref(),
                                    &data.to_owned(),
                                    doc.document().value().view(),
                                    operation,
                                )
                            })
                        {
                            // No call can succeed, but the data satisfies
                            // the kind: a warning, as the kind's input
                            // mapping may change.
                            let warning = format!(
                                "{}: {}; ob kind {} shows the input mapping",
                                loaded.shown(),
                                mismatch.sentence(&format!("binding {key}'s target")),
                                text::shell(&kind)
                            );
                            checks.warnings.push(text::visible(&warning).into_owned());
                            warnings.push((data, mismatch.sentence("the target")));
                        }
                    }
                    ValueOutcome::Fails { problems, .. } => {
                        issues.extend(failures(data, &problems))
                    }
                    _ => reason = Some("schema-undetermined"),
                },
            }
            let mut fields = vec![
                ("part", Json::string(part)),
                ("key", Json::string(key)),
                ("kind", Json::string(&kind)),
            ];
            if let Some(id) = &schemas.origin {
                fields.push(("provider", Json::string(id)));
            }
            // Members in section 5's order: outcome, then what explains it.
            if let Some(reason) = reason {
                checks.unchecked += 1;
                let message = match reason {
                    "kind-unsupported" => format!("no provider describes {kind}"),
                    "delegate-unavailable" => {
                        format!("a descriptor for {kind} could not be reached")
                    }
                    _ => format!("the descriptor schema for {kind} could not decide"),
                };
                // The finding shape (R7), so every --kinds line locates its
                // entry: no verdict in prose, its reason in parentheses.
                if let Some(output) = listing {
                    let at = loaded.place(&entry.location());
                    let pointer = at.pointer.as_ref().map_or_else(|| "/".into(), text::at);
                    output.line(&format!(
                        "{}:{}:{}: {kind}: {part} data: no verdict ({reason}): {message} (at {pointer})",
                        text::name(&loaded.name), at.line, at.column
                    ))?;
                }
                fields.push(("outcome", Json::string("no-verdict")));
                fields.push(("reason", Json::string(reason)));
                fields.push(("message", Json::string(message)));
            } else if issues.is_empty() {
                fields.push(("outcome", Json::string("satisfies")));
                if !warnings.is_empty() {
                    fields.push(("warnings", located(loaded, warnings)));
                }
            } else {
                checks.failed += 1;
                if part == "source" {
                    checks.failed_sources += 1;
                }
                if let Some(output) = listing {
                    let problems = report_problems(loaded, output, part, &kind, issues)?;
                    fields.push(("outcome", Json::string("fails")));
                    fields.push(("problems", problems));
                }
            }
            if listing.is_some_and(|output| output.report.is_some()) {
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

    /// The warnings the check found, in the order it found them.
    pub(super) fn warn(&self, output: &Output) -> io::Result<()> {
        for warning in &self.warnings {
            output.note("warning", warning)?;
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
        match (failures, self.unchecked) {
            (Some(failed), 0) => failed,
            (Some(failed), n) => format!("{failed}; {n} without a verdict"),
            (None, 0) if sources + bindings == 0 => "no kind data to check".into(),
            (None, 0) => format!("{subjects} satisfy their kinds' schemas"),
            (None, n) => format!(
                "{n} kind check{} without a verdict",
                if n == 1 { "" } else { "s" }
            ),
        }
    }
}

/// The bindings of one source whose data the kind left partly unchecked,
/// in document order, each with the JSON Pointer to what it left.
struct Unread {
    source: String,
    unchecked: Unchecked,
    pulls: bool,
    bindings: Vec<(String, String)>,
}

impl Unread {
    /// The warning, without its prefix: for several bindings, one line for
    /// the source, then a detail line locating each (S2).
    fn warning(&self, argument: &str, name: &str) -> String {
        let keys: Vec<&str> = self.bindings.iter().map(|(key, _)| key.as_str()).collect();
        let mut warning = unchecked_binding(
            argument,
            name,
            &self.source,
            &keys,
            &self.unchecked,
            self.pulls,
        );
        if keys.len() > 1 {
            for (key, pointer) in &self.bindings {
                warning.push_str(&format!(
                    "\n  binding {} (at {pointer})",
                    text::visible(key)
                ));
            }
        }
        warning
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

/// Each value of `data` that a kind's schema rejects, and why, in the words
/// ob validate --kinds gives; none where the schema accepts the data or
/// gives no verdict.
pub(crate) fn rejected<'a>(
    schema: &crate::kind_data::KindSchema,
    data: JsonRef<'a>,
) -> Vec<(JsonRef<'a>, String)> {
    match schema.explain(&data.to_owned()) {
        ValueOutcome::Fails { problems, .. } => failures(data, &problems),
        _ => vec![],
    }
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

/// The keys of one of the document's maps, in document order.
fn keys<'a>(doc: &'a ConformantDocument, map: &str) -> impl Iterator<Item = &'a str> {
    doc.document()
        .value()
        .get(map)
        .and_then(|v| v.members())
        .into_iter()
        .flatten()
        .filter_map(|m| m.name.as_str())
}

/// Each warning as a report row: where it is, and what it says.
fn located(loaded: &Loaded, warnings: Vec<(JsonRef<'_>, String)>) -> Json {
    Json::Array(
        warnings
            .into_iter()
            .map(|(node, message)| {
                let at = loaded.place(&node.location());
                Json::Object(vec![
                    ("location", location(&at)),
                    ("message", Json::string(message)),
                ])
            })
            .collect(),
    )
}

fn report_problems(
    loaded: &Loaded,
    output: &Output,
    part: &str,
    kind: &str,
    issues: Vec<(JsonRef<'_>, String)>,
) -> io::Result<Json> {
    let mut rows = Vec::new();
    for (node, message) in issues {
        let at = loaded.place(&node.location());
        let pointer = at.pointer.as_ref().map_or_else(|| "/".into(), text::at);
        output.line(&format!(
            "{}:{}:{}: {kind}: {part} data: {message} (at {pointer})",
            text::name(&loaded.name),
            at.line,
            at.column
        ))?;
        if output.report.is_some() {
            rows.push(Json::Object(vec![
                ("location", location(&at)),
                ("message", Json::string(message)),
            ]));
        }
    }
    Ok(Json::Array(rows))
}
