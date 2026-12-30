//! `ob validate` (help/documents.md): each document against the rules, values
//! against an operation's schemas, or a document's examples.
mod at;
mod kind_checks;
mod native;
use crate::{
    exit::Status,
    findings::{self, Place, Shown},
    json::{self, Json, quoted},
    obi::{self, Loaded, Problem, Reader},
    output::{Warning, Warnings},
    run::Run,
    text,
    values::{self, Outcome, Side},
};
use clap::ArgMatches;
pub(crate) use externals::external;
pub(crate) use kind_checks::rejected;
use ob_validate::externals;
use openbindings::{Conformance, ConformantDocument, Operation, RuleStatus, ValidationReport};
use std::{
    borrow::Cow,
    io::{self, Write},
};

pub(crate) fn run(matches: &ArgMatches, warnings: &Warnings) -> io::Result<u8> {
    let quiet = flag(matches, "quiet");
    let json = matches
        .get_one::<String>("format")
        .is_some_and(|f| f == "json");
    let mut output = Output {
        quiet,
        report: (!quiet && json).then(|| json::Documents::new(crate::native::enabled(matches))),
        warnings,
        gone: std::cell::Cell::new(false),
    };
    let documents = strings(matches, "obi");
    if crate::native::enabled(matches) {
        let status = native::run(matches, &documents, &mut output)?;
        if let Some(report) = output.report {
            report.finish(warnings)?
        }
        return Ok(status.code());
    }
    let mut reader = Reader::new(warnings);
    let mut status = Status::Done;
    let operation = matches.get_one::<String>("operation");
    let values = ["input", "output"]
        .iter()
        .any(|side| !strings(matches, side).is_empty());
    match operation {
        Some(name) if values => {
            status = check_values(&mut reader, &documents[0], name, matches, &mut output)?;
        }
        _ => {
            // With --at, one entry per document and pointer (choice 74).
            let pointers = strings(matches, "at");
            // --kinds and --examples add to the document check (choice 67).
            let wanted = Wanted {
                kinds: flag(matches, "kinds"),
                examples: flag(matches, "examples").then_some(operation.map(String::as_str)),
                several: documents.len() * pointers.len().max(1) > 1,
            };
            for document in &documents {
                status = status.and(if pointers.is_empty() {
                    check_document(&mut reader, document, &wanted, &mut output)?
                } else {
                    at::check(&mut reader, document, &pointers, &wanted, &mut output)?
                });
            }
        }
    }
    // A reader that went away early, such as grep -q, ends the report
    // quietly and leaves the answer as it was.
    if let Some(report) = output.report {
        report.finish(warnings)?;
    }
    Ok(status.code())
}

/// `ob runtime validate-document`: the answer about the one document on
/// standard input, as the runtime's operation `validateDocument` gives it. It
/// is the entry that [`run`] reports for that document, without its name, and
/// a refused version is an answer in it. Everything it says is in the answer,
/// so it warns of nothing.
pub(crate) fn document(warnings: &Warnings) -> io::Result<u8> {
    const INPUT: &str = "-";
    let run = warnings.run();
    let (status, answer) = match Reader::new(warnings).read(INPUT) {
        Ok(loaded) => answer(INPUT, &loaded, run)?,
        Err(problem) if problem.code == "ERR_UNSUPPORTED_VERSION" => {
            let why = Json::Object(vec![
                ("code", Json::string("unsupported-version")),
                ("message", Json::string(&problem.message)),
                ("input", Json::string("document")),
            ]);
            let answer = vec![
                ("conclusion", Json::string("not-checked")),
                ("problems", Json::Array(vec![why])),
            ];
            (problem.status, answer)
        }
        Err(problem) => {
            let line = problem.line();
            let (details, hints) = (&problem.details, &problem.hints);
            let mut err = run.stderr();
            crate::output::message(&mut err, "error", text::visible(&line), details, hints)?;
            return Ok(problem.status.code());
        }
    };
    let text = json::member_text(&Json::Object(answer), 0) + "\n";
    let mut out = run.stdout();
    let written = crate::output::display(&mut out, text, warnings).and_then(|()| out.flush());
    crate::output::unless_gone(written)?;
    Ok(status.code())
}

fn answer(argument: &str, loaded: &Loaded, run: &Run) -> io::Result<(Status, json::Members)> {
    let status = concluded(loaded.validation.report());
    let Some(document) = loaded.validation.conformant() else {
        return Ok((status, verdict(loaded, &findings::shown(loaded))));
    };
    let mut members = verdict(loaded, &[]);
    let kind_data = kind_checks::Checks::built_in(argument, &document, loaded, run)?.failed();
    let examples = failing_examples(&document, run)?;
    if examples.out_of_work == 0 {
        members.push(("failingExampleValues", Json::Number(examples.failing)));
    }
    members.push(("failingKindData", Json::Number(kind_data)));
    run.going_on()?;
    // A search that did not come to its end would give too short a list.
    if let Some(externals) = externals::of(&document).filter(|found| !found.incomplete) {
        let schemas = placed(externals.schemas, loaded);
        let schemas = schemas.iter().map(external_json).collect();
        members.push(("externalSchemas", Json::Array(schemas)));
    }
    Ok((status, members))
}

/// The status of a check that came to `report`.
fn concluded(report: &ValidationReport) -> Status {
    match report.conclusion {
        Conformance::Conformant => Status::Done,
        Conformance::NonConformant => Status::No,
        Conformance::Undetermined => Status::NoVerdict,
    }
}

/// Where results, hints and the JSON report go (spine, R6): results to
/// standard output, `error:`, `warning:` and `hint:` lines to standard error;
/// `-q` keeps only errors, and `-F json` replaces the text results with one
/// report written at the end.
struct Output<'a> {
    quiet: bool,
    report: Option<json::Documents>,
    warnings: &'a Warnings,
    /// Standard output's reader went away. The check goes on, as the JSON
    /// report's does, so the exit status is the whole run's answer.
    gone: std::cell::Cell<bool>,
}

impl Output<'_> {
    fn line(&self, line: &str) -> io::Result<()> {
        if self.quiet || self.report.is_some() || self.gone.get() {
            return Ok(());
        }
        match writeln!(self.warnings.run().stdout(), "{}", text::visible(line)) {
            Err(error) if crate::output::gone(&error) => {
                self.gone.set(true);
                Ok(())
            }
            written => written,
        }
    }

    /// A hint, which speaks of results a reader that went away never read,
    /// so it is left out then.
    fn note(&self, label: &str, text: &str) -> io::Result<()> {
        let unread = self.gone.get() || self.report.as_ref().is_some_and(json::Documents::gone);
        if self.quiet || unread {
            return Ok(());
        }
        crate::output::diagnostic(&mut self.warnings.run().stderr(), label, text)
    }

    fn error(&self, line: &str, details: &[String], hints: &[String]) -> io::Result<()> {
        let hints = if self.quiet { &[] } else { hints };
        let mut err = self.warnings.run().stderr();
        crate::output::message(&mut err, "error", text::visible(line), details, hints)
    }

    /// A document not checked: its error and hints, and its report entry.
    fn problem(
        &mut self,
        entry: Vec<(&'static str, Json)>,
        problem: &Problem,
    ) -> io::Result<Status> {
        self.fail(problem)?;
        self.not_checked(entry, problem)?;
        Ok(problem.status)
    }

    /// A problem's error, detail lines and hints.
    fn fail(&self, problem: &Problem) -> io::Result<()> {
        self.error(&problem.line(), &problem.details, &problem.hints)
    }

    /// The report entry of a document not checked for `problem`.
    fn not_checked(
        &mut self,
        mut entry: Vec<(&'static str, Json)>,
        problem: &Problem,
    ) -> io::Result<()> {
        // Every mode marks a document whose check was not made alike
        // (e2e3-ci C8).
        if !entry.iter().any(|(name, _)| *name == "conclusion") {
            entry.push(("conclusion", Json::string("not-checked")));
        }
        entry.push(("error", problem.json()));
        self.entry(|| Json::Object(entry))
    }

    fn entry(&mut self, make: impl FnOnce() -> Json) -> io::Result<()> {
        match &mut self.report {
            Some(report) => report.entry(make(), self.warnings),
            None => Ok(()),
        }
    }
}

// ---- Documents

/// What the document check adds once a document conforms (choice 67): its
/// kind data, and its examples, of every operation or of the one named.
struct Wanted<'a> {
    kinds: bool,
    examples: Option<Option<&'a str>>,
    /// The run checks several documents, so example lines name theirs.
    several: bool,
}

impl Wanted<'_> {
    /// What a document that does not conform leaves unchecked.
    fn skipped(&self) -> Option<&'static str> {
        match (self.kinds, self.examples.is_some()) {
            (true, true) => Some("kind data and examples not checked"),
            (true, false) => Some("kind data not checked"),
            (false, true) => Some("examples not checked"),
            (false, false) => None,
        }
    }
}

fn check_document(
    reader: &mut Reader<'_>,
    argument: &str,
    wanted: &Wanted<'_>,
    output: &mut Output<'_>,
) -> io::Result<Status> {
    match reader.read(argument) {
        Ok(loaded) => check_loaded(argument, &loaded, wanted, output),
        Err(problem) => output.problem(
            vec![(
                "document",
                Json::string(obi::reported(argument).into_owned()),
            )],
            &problem,
        ),
    }
}

/// The check of a document read: its own, or with --at the OBI selected in
/// it (choice 74), which is checked alike.
fn check_loaded(
    argument: &str,
    loaded: &Loaded,
    wanted: &Wanted<'_>,
    output: &mut Output<'_>,
) -> io::Result<Status> {
    let not_checked = || first_members(argument, loaded);
    // Kind data and examples rest on what the document means, so they are
    // checked once it conforms (§10); a document that does not conform gets
    // its findings, and its result line says what was not checked.
    let Some(document) = loaded.validation.conformant() else {
        return check_rules(argument, loaded, wanted, output);
    };
    if let Some(barred) = crate::installed_kinds::barred(&document, loaded.by.as_ref(), argument) {
        output.warnings.add(barred);
    }
    let operations = match wanted.examples {
        None => None,
        Some(None) => Some(in_order(&document)),
        Some(Some(name)) => match identified(&document, name, argument) {
            Ok(operation) => Some(vec![operation]),
            Err(problem) => {
                // ob show reads a whole file, so it lists no operations of
                // an OBI inside one.
                let problem = match loaded.within {
                    Some(_) => listed_by(problem, &document, None),
                    None => listed(problem, &document, argument, "<obi>"),
                };
                return output.problem(not_checked(), &problem);
            }
        },
    };
    let mut status = Status::Done;
    let mut summaries = Vec::new();
    let mut checks = None;
    if wanted.kinds {
        let kinds = crate::installed_kinds::source_kinds(&document);
        let registry =
            match crate::installed_kinds::registry_for_kinds(None, &kinds, output.warnings) {
                Ok(registry) => registry,
                Err(problem) => return output.problem(not_checked(), &problem),
            };
        let run = kind_checks::Checks::run(argument, &document, loaded, output, &registry)?;
        summaries.push(run.summary(
            document.sources().map_or(0, |s| s.len()),
            document.bindings().map_or(0, |s| s.len()),
        ));
        status = status.and(run.status());
        checks = Some(run);
    }
    let listed = operations.map(|operations| {
        let named = wanted.examples.is_some_and(|name| name.is_some());
        check_examples(&document, loaded, &operations, named)
    });
    if let Some(listed) = &listed {
        listed.print(output, wanted.several)?;
        summaries.push(listed.summary());
        status = status.and(listed.status());
    }
    let summary = (!summaries.is_empty()).then(|| summaries.join("; "));
    output.line(&result(
        &loaded.shown(),
        loaded.validation.report(),
        0,
        summary.as_deref(),
    ))?;
    // Every warning follows the result line (S2): the kind check's first,
    // as its clause leads the summary, then the examples' and the external
    // schemas'. Without --kinds, the kind data warning takes its place.
    // --kinds and --examples list every entry and value, so only the plain
    // check counts those that fail and warns of them; with the option the
    // count is not taken, which is not the same as 0 (choices 72, 74).
    let failing_kind_data = match &mut checks {
        Some(checks) => {
            checks.notes(output)?;
            None
        }
        None => warn_about_kind_data(argument, &document, loaded, output)?,
    };
    let failing = match &listed {
        None => warn_about_examples(argument, loaded, &document, output)?,
        Some(listed) => {
            for (operation, values) in &listed.groups {
                for hint in values
                    .iter()
                    .filter_map(|value| value_step(&value.outcome, operation, value.side))
                    .collect::<std::collections::BTreeSet<_>>()
                {
                    output.note("hint", &hint)?;
                }
            }
            None
        }
    };
    output.warnings.run().going_on()?;
    let external = external_schemas(&document, loaded, output.warnings);
    warn_about_external_schemas(argument, loaded, &external, output)?;
    output.entry(|| {
        let mut entry = document_entry(argument, loaded, &[]);
        entry.push((
            "externalSchemas",
            Json::Array(external.iter().map(external_json).collect()),
        ));
        if let Some(failing) = failing {
            entry.push(("failingExampleValues", Json::Number(failing)));
        }
        if let Some(failing) = failing_kind_data {
            entry.push(("failingKindData", Json::Number(failing)));
        }
        if let Some(checks) = checks {
            entry.push(("kinds", Json::Array(checks.rows)));
        }
        if let Some(listed) = &listed {
            entry.push(("examples", results(listed.checked())));
        }
        Json::Object(entry)
    })?;
    Ok(status)
}

/// A document that does not conform: its findings and its result, which
/// say what was not checked.
fn check_rules(
    argument: &str,
    loaded: &Loaded,
    wanted: &Wanted<'_>,
    output: &mut Output<'_>,
) -> io::Result<Status> {
    let report = loaded.validation.report();
    let shown = findings::shown(loaded);
    let mut has_repair = false;
    for (line, hint) in findings::lines(&shown, &text::name(&loaded.name)) {
        output.line(&line)?;
        if let Some(hint) = hint {
            has_repair = true;
            output.note("hint", hint)?;
        }
    }
    if let Some(hint) = loaded.limit_hint() {
        output.note("hint", &hint)?;
    }
    if !report.observations.is_empty() {
        for observation in &report.observations {
            let status = if observation.status == RuleStatus::Inconclusive {
                "incomplete"
            } else {
                "contradiction"
            };
            let place = observation.location.as_ref().map(|at| loaded.place(at));
            let position = place
                .as_ref()
                .map_or_else(String::new, |at| format!(":{}:{}", at.line, at.column));
            let pointer = place
                .as_ref()
                .and_then(|at| at.pointer.as_ref())
                .map_or_else(String::new, |p| format!(" (at {})", text::at(p)));
            output.line(&format!(
                "{}{position}: {status} [{}] {}{pointer}",
                text::name(&loaded.name),
                observation.code,
                observation.message
            ))?;
        }
        if loaded.within.is_none() && !obi::is_url(argument) {
            output.note(
                "hint",
                "use --native -F json for reference chains and assessment details",
            )?;
        }
    }
    let count = findings::runs(&shown).count() + report.observations.len();
    output.line(&result(&loaded.shown(), report, count, wanted.skipped()))?;
    // The route adds the whole file as a source, so an OBI inside one gets
    // none.
    let route = (loaded.within.is_none())
        .then(|| crate::documents::description_hint(loaded, argument))
        .flatten();
    if let Some(route) = &route {
        output.note("hint", route)?;
    }
    let repair =
        "replace the reported schema with a JSON object or boolean and run ob validate again";
    let needs_repair = report.conclusion == Conformance::NonConformant
        && shown.iter().any(|item| {
            item.message
                .contains("a schema must be a JSON object or boolean")
        })
        && !has_repair
        && route.is_none();
    if needs_repair {
        output.note("hint", repair)?;
    } else if report.conclusion == Conformance::NonConformant
        && !has_repair
        && route.is_none()
        && let Some(first) = shown.first()
    {
        let place = first.place.as_ref().and_then(|p| p.pointer.as_ref());
        let here = place.map_or_else(String::new, |p| format!(" at {}", text::at(p)));
        output.note(
            "hint",
            &format!(
                "correct the reported {} violation{here} and run ob validate again",
                first.finding.rule
            ),
        )?;
    }
    output.entry(|| Json::Object(document_entry(argument, loaded, &shown)))?;
    Ok(concluded(report))
}

/// An external schema's entry in a conformant document's report.
fn external_json(schema: &externals::ExternalSchema<Place>) -> Json {
    Json::Object(vec![
        ("uri", Json::string(&schema.resource)),
        (
            "references",
            Json::Array(
                schema
                    .references
                    .iter()
                    .map(|(_, at)| location(at))
                    .collect(),
            ),
        ),
    ])
}

/// The external schemas a conformant document references ([externals::of]),
/// each reference placed as ob shows it ([Loaded::place]), after the warning
/// that the list may be short. Where ob's reference limits stop the SDK's
/// reference report, which schemas are external is unknown: ob lists none
/// then and warns of nothing.
fn external_schemas(
    document: &ConformantDocument,
    loaded: &Loaded,
    warnings: &Warnings,
) -> Vec<externals::ExternalSchema<Place>> {
    let Some(externals::Externals {
        schemas,
        incomplete,
    }) = externals::of(document)
    else {
        return vec![];
    };
    if incomplete {
        warnings.warn(Warning::new(format!(
            "{}: could not inspect every referenced operation schema, so some external schemas may be missing from this report",
            loaded.shown()
        )));
    }
    placed(schemas, loaded)
}

/// `schemas` with each reference placed as ob shows it.
fn placed(
    schemas: Vec<externals::ExternalSchema>,
    loaded: &Loaded,
) -> Vec<externals::ExternalSchema<Place>> {
    schemas
        .into_iter()
        .map(|schema| externals::ExternalSchema {
            resource: schema.resource,
            references: (schema.references.into_iter())
                .map(|(uri, at)| (uri, loaded.place(&at)))
                .collect(),
        })
        .collect()
}

/// One warning for each external schema, naming it and its references,
/// then the command that embeds them (R3, choice 66). Like the examples
/// warning, it changes neither the result nor the exit status. ob bundle
/// changes whole documents, so an OBI inside a file gets the warning alone
/// (choice 74).
fn warn_about_external_schemas(
    argument: &str,
    loaded: &Loaded,
    schemas: &[externals::ExternalSchema<Place>],
    output: &Output<'_>,
) -> io::Result<()> {
    for schema in schemas {
        let mut warning = Warning::new(format!(
            "{} references a schema it does not contain",
            loaded.shown()
        ));
        for (uri, at) in &schema.references {
            let pointer = at.pointer.as_ref().map_or_else(|| "/".into(), text::at);
            warning.detail(format!(
                "{} (at {pointer})",
                text::visible(&text::without_userinfo(uri))
            ));
        }
        output.warnings.warn(warning);
    }
    if loaded.within.is_some() {
        return Ok(());
    }
    if !schemas.is_empty()
        && loaded.validation.conformant().is_some_and(|doc| {
            doc.operations().iter().any(|op| {
                doc.native_chain(openbindings::native_references::Entry::Operation(op.key()))
                    .is_some_and(|path| path.sites().len() > 1)
            })
        })
    {
        return output.note(
            "hint",
            "inspect referenced operation schemas at their original owner before bundling",
        );
    }
    let pronoun = match schemas.len() {
        0 => return Ok(()),
        1 => "it",
        _ => "them",
    };
    output.note("hint", &embedding_command(argument, "<obi>", pronoun))
}

/// The number of sources and bindings whose data fails the check of a kind
/// this ob supports built in, after one warning when there are any (choice
/// 74): the check --kinds makes, asking no delegate and fetching nothing.
/// Like the examples warning, it changes neither the result nor the exit
/// status, and -q, which prints neither, checks nothing.
fn warn_about_kind_data(
    argument: &str,
    doc: &ConformantDocument,
    loaded: &Loaded,
    output: &Output<'_>,
) -> io::Result<Option<usize>> {
    if output.quiet {
        return Ok(None);
    }
    let run = output.warnings.run();
    let checks = kind_checks::Checks::built_in(argument, doc, loaded, run)?;
    if let Some(warning) = checks.failing(&command(argument, loaded)) {
        output.warnings.warn(warning);
    }
    Ok(Some(checks.failed()))
}

/// [warn_about_kind_data]'s warning of a document another command reads,
/// without its prefix, `validate` being the command that checks it. Only
/// the check itself runs in memory, so this one is always a process's.
pub(crate) fn kind_data_warning(
    argument: &str,
    doc: &ConformantDocument,
    loaded: &Loaded,
    validate: &str,
) -> io::Result<Option<String>> {
    let checks = kind_checks::Checks::built_in(argument, doc, loaded, &Run::here())?;
    Ok(checks.failing(validate))
}

/// What the cheap check of all the document's example values came to, under
/// ob's one limit on the work.
fn failing_examples(
    document: &ConformantDocument,
    run: &Run,
) -> io::Result<ob_validate::verdict::Examples> {
    let operations: Vec<_> = document.operations().into_iter().collect();
    let values = ob_validate::verdict::example_values(&operations);
    let work = crate::document_limits::value_work(values);
    ob_validate::verdict::failing_examples(document, work, || run.going_on())
}

/// The number of example values whose outcome is `fails`, after one warning
/// when there are any. A value with no verdict or an undefined result is not
/// counted. Where the limit on the work left values without a verdict, a
/// warning says how many, and there is no number: it would read as all of
/// them. -q prints neither the warnings nor a report, so nothing is counted
/// then.
fn warn_about_examples(
    argument: &str,
    loaded: &Loaded,
    doc: &ConformantDocument,
    output: &Output<'_>,
) -> io::Result<Option<usize>> {
    if output.quiet {
        return Ok(None);
    }
    let examples = failing_examples(doc, output.warnings.run())?;
    let failing = examples.failing;
    let command = format!("{} --examples", command(argument, loaded));
    if examples.out_of_work > 0 {
        let (values, them) = match examples.out_of_work {
            1 => ("an example value has".to_owned(), "it"),
            many => (format!("{many} example values have"), "them"),
        };
        output.warnings.warn(format!(
            "{values} no verdict: {}; {command} lists {them}",
            values::VALUE_WORK_REACHED
        ));
    }
    let counted = (examples.out_of_work == 0).then_some(failing);
    if failing == 0 {
        return Ok(counted);
    }
    let warning = if failing == 1 {
        format!("an example value fails its schema; {command} lists it")
    } else {
        format!("{failing} example values fail their schemas; {command} lists them")
    };
    output.warnings.warn(warning);
    Ok(counted)
}

/// The last line for a document: its result, with the number of findings
/// shown, with --kinds what the kind check found, and the specification
/// applied.
fn result(name: &str, report: &ValidationReport, count: usize, kinds: Option<&str>) -> String {
    // The revision is named as ob --version and the JSON report name it
    // (e2e3-newcomer step 1).
    let applied = format!(
        "OpenBindings {}, revision {}",
        report.release,
        short(report.revision)
    );
    let findings = format!(
        "{count} finding{}{}",
        if count == 1 { "" } else { "s" },
        if report.findings_truncated {
            ", more not shown"
        } else {
            ""
        }
    );
    let state = match report.conclusion {
        Conformance::Conformant => "conformant".to_owned(),
        Conformance::NonConformant => format!("non-conformant, {findings}"),
        Conformance::Undetermined => format!("conformance undetermined, {findings}"),
    };
    let kinds = kinds.map(|kinds| format!("; {kinds}")).unwrap_or_default();
    format!("{name}: {state}{kinds} ({applied})")
}

/// The specification that ob applied.
pub(crate) fn specification(release: &str, revision: &str) -> Json {
    Json::Line(vec![
        ("release", Json::string(release)),
        ("revision", Json::string(short(revision))),
    ])
}

fn short(revision: &str) -> &str {
    revision.get(..7).unwrap_or(revision)
}

/// The members every checked document's entry has; a conformant document's
/// check adds what it found beyond the rules.
fn document_entry(argument: &str, loaded: &Loaded, shown: &[Shown<'_>]) -> json::Members {
    let mut members = first_members(argument, loaded);
    members.extend(verdict(loaded, shown));
    members
}

/// What the rules' check found, without the document's name.
fn verdict(loaded: &Loaded, shown: &[Shown<'_>]) -> json::Members {
    let report = loaded.validation.report();
    let conclusion = match report.conclusion {
        Conformance::Conformant => "conformant",
        Conformance::NonConformant => "non-conformant",
        Conformance::Undetermined => "undetermined",
    };
    // One finding for each run (findings::runs), under its first rule.
    let findings = findings::runs(shown).map(|run| {
        let shown = &run[0];
        let finding = shown.finding;
        let mut members = vec![
            ("rule", Json::string(finding.rule)),
            ("status", Json::string(evidence(finding.status))),
            ("code", Json::string(finding.code)),
        ];
        if let Some(place) = &shown.place {
            members.push(("location", location(place)));
        }
        members.push(("message", Json::string(findings::run_message(run))));
        if let Some(hint) = &shown.hint {
            members.push(("operation", Json::string(&hint.operation)));
        } else if let Some(suggestion) = &shown.suggestion {
            members.push(("suggestion", Json::string(&suggestion.name)));
        }
        Json::Object(members)
    });
    vec![
        (
            "specification",
            specification(report.release, report.revision),
        ),
        ("conclusion", Json::string(conclusion)),
        (
            "rules",
            Json::Object(
                report
                    .rules
                    .iter()
                    .map(|(rule, status)| (*rule, Json::string(evidence(*status))))
                    .collect(),
            ),
        ),
        ("findings", Json::Array(findings.collect())),
        ("findingsTruncated", Json::Bool(report.findings_truncated)),
    ]
}

/// The members every entry starts with: the document as given, and with
/// --at the pointer as given (section 5).
fn first_members(argument: &str, loaded: &Loaded) -> Vec<(&'static str, Json)> {
    match &loaded.within {
        Some(within) => at::entry(argument, &within.pointer.to_string()),
        None => vec![(
            "document",
            Json::string(obi::reported(argument).into_owned()),
        )],
    }
}

/// The ob validate command for an entry, as a hint or warning gives it
/// (STYLE S6): the document, and with --at its pointer, quoted for the
/// shell (choice 74).
fn command(argument: &str, loaded: &Loaded) -> String {
    let mut command = format!("ob validate {}", operand(argument, "<obi>"));
    if let Some(within) = &loaded.within {
        command.push_str(" --at ");
        command.push_str(&text::shell(&within.pointer.to_string()));
    }
    command
}

fn evidence(status: RuleStatus) -> &'static str {
    match status {
        RuleStatus::Met => "met",
        RuleStatus::Violated => "violated",
        RuleStatus::Inconclusive => "inconclusive",
        RuleStatus::NotApplicable => "not-applicable",
    }
}

pub(crate) fn location(place: &Place) -> Json {
    let mut members = Vec::new();
    if let Some(pointer) = &place.pointer {
        members.push(("pointer", Json::Pointer(pointer.clone())));
    }
    members.extend([
        ("line", Json::Number(place.line)),
        ("column", Json::Number(place.column)),
        ("offset", Json::Number(place.offset)),
    ]);
    Json::Line(members)
}

// ---- Values and examples

/// A conformant document, which values and examples need (spine, R3): a
/// non-conformant one is refused, an undetermined one gets no verdict.
fn conformant(
    reader: &mut Reader<'_>,
    argument: &str,
    what: &str,
    name: Option<&str>,
) -> Result<ConformantDocument, Problem> {
    let loaded = reader.read(argument)?;
    require_conformant(&loaded, argument, what).map_err(|mut problem| {
        if let Some(name) = name
            && let Some(keys) = ambiguous_keys(&loaded, name)
        {
            problem.message.push_str("; ");
            problem
                .message
                .push_str(&crate::names::ambiguous(name, &keys));
            problem.hints.push(crate::names::AMBIGUOUS_OPERATION.into());
        }
        problem
    })
}

/// The keys of the operations `name` identifies, in document order, when a
/// violation of OBI-05 gives it more than one.
fn ambiguous_keys<'a>(loaded: &'a Loaded, name: &str) -> Option<Vec<&'a str>> {
    if loaded.validation.report().rules.get("OBI-05") != Some(&RuleStatus::Violated) {
        return None;
    }
    let entries = loaded
        .validation
        .document()?
        .value()
        .get("operations")?
        .members()?;
    let keys: Vec<_> = entries
        .filter_map(|entry| {
            let key = member_name(entry.name.as_str())?;
            let aliases = entry.value.get("aliases").and_then(|v| v.elements());
            (key == name
                || aliases.is_some_and(|mut aliases| {
                    aliases.any(|a| a.as_str().as_deref() == Some(name))
                }))
            .then_some(key)
        })
        .collect();
    (keys.len() > 1).then_some(keys)
}

fn require_conformant(
    loaded: &Loaded,
    argument: &str,
    what: &str,
) -> Result<ConformantDocument, Problem> {
    if let Some(document) = loaded.validation.conformant() {
        return Ok(document);
    }
    let report = loaded.validation.report();
    let (status, code, state, named) = match report.conclusion {
        Conformance::NonConformant => (
            Status::Refused,
            "ERR_DOCUMENT_NON_CONFORMANT",
            format!("{} is non-conformant", text::name(&loaded.name)),
            RuleStatus::Violated,
        ),
        _ => (
            Status::NoVerdict,
            "ERR_DOCUMENT_UNDETERMINED",
            format!("{} is undetermined", text::name(&loaded.name)),
            RuleStatus::Inconclusive,
        ),
    };
    let rules = findings::reasons(report, named);
    let mut problem =
        Problem::new(status, code, format!("{state} ({rules}), so {what}")).hint(format!(
            "ob validate {} lists the findings",
            operand(argument, "<obi>")
        ));
    problem.details = crate::findings::first(loaded);
    problem.hints.extend(loaded.limit_hint());
    Err(problem)
}

/// A document argument in a copyable command (STYLE S6): quoted for the
/// shell, or for standard input, whose bytes cannot be read twice, the
/// placeholder of the argument it was given as.
pub(crate) fn operand<'a>(argument: &'a str, placeholder: &'a str) -> Cow<'a, str> {
    if argument == "-" {
        text::shell(placeholder)
    } else {
        text::document_argument(argument)
    }
}

/// The command that embeds a document's external schemas. A document ob only
/// reads, as from a URL, is bundled through standard input into a file of
/// the user's own (choice 64).
pub(crate) fn embedding_command(argument: &str, placeholder: &str, pronoun: &str) -> String {
    if obi::read_only(argument) {
        format!(
            "ob show {} -F json | ob bundle - > <file> embeds {pronoun}",
            text::document_argument(argument)
        )
    } else {
        format!(
            "ob bundle {} embeds {pronoun}",
            operand(argument, placeholder)
        )
    }
}

/// Identify an operation by its key or alias (spine, R4). Every command that
/// takes an operation name reports ERR_OPERATION_NOT_FOUND when it identifies
/// no operation (choice 75; STYLE S4).
pub(crate) fn identified(
    document: &ConformantDocument,
    name: &str,
    argument: &str,
) -> Result<Operation, Problem> {
    if let Some(operation) = document.operation_identified_by(name) {
        return Ok(operation);
    }
    let mut problem = not_found(name, &obi::shown_name(argument));
    Err(match suggestion(document, name) {
        Some((words, name)) => {
            problem.suggestion = name.map(String::into_boxed_str);
            problem.hint(format!("did you mean {words}?"))
        }
        None => problem,
    })
}

/// The refusal of `name`, which identifies no operation of `document`, a
/// document as prose names it: its sentence and code, before any hint.
pub(crate) fn not_found(name: &str, document: &str) -> Problem {
    Problem::new(
        Status::Trouble,
        "ERR_OPERATION_NOT_FOUND",
        format!(
            "no operation named {} in {}",
            quoted(name),
            text::name(document)
        ),
    )
}

/// [identified]'s refusal, when no identifier is close, with what there is:
/// the document's operation keys in document order, in the form every name
/// that identifies nothing takes (crate::names). A refusal with a
/// did-you-mean is returned as it is.
pub(crate) fn listed(
    problem: Problem,
    document: &ConformantDocument,
    argument: &str,
    placeholder: &str,
) -> Problem {
    let show = format!("ob show {}", operand(argument, placeholder));
    listed_by(problem, document, Some(show))
}

/// [listed], with `show`, the command that lists the operations, if there
/// is one.
fn listed_by(mut problem: Problem, document: &ConformantDocument, show: Option<String>) -> Problem {
    if !problem.hints.is_empty() {
        return problem;
    }
    let keys = crate::names::keys(document.document().value().view(), "operations");
    let there = crate::names::There {
        holder: "it",
        noun: ("operation", "operations"),
        names: &keys,
        list: show,
    };
    let fallback = there.fallback();
    problem.message.push_str(&fallback.clause);
    problem.details.extend(fallback.details);
    problem.hints.extend(fallback.hint);
    problem
}

/// The identifier closest to a mistyped name, when one is close: within a
/// third of its length in edits, and never more than R4's three
/// (crate::names::MOST_EDITS).
pub(crate) fn suggest_key<'a>(name: &str, keys: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    let len = name.chars().count();
    let threshold = (len / 3).min(crate::names::MOST_EDITS);
    keys.filter(|key| key.chars().count().abs_diff(len) <= threshold)
        .map(|key| (distance(name, key), key))
        .filter(|(d, _)| *d <= threshold)
        .min_by_key(|(d, _)| *d)
        .map(|(_, key)| key)
}

fn suggestion(document: &ConformantDocument, name: &str) -> Option<(String, Option<String>)> {
    // Every identifier, key or alias, with the key an alias identifies.
    let operations: Vec<_> = document.operations().into_iter().collect();
    let identifiers: Vec<(Cow<'_, str>, Option<&str>)> = operations
        .iter()
        .flat_map(|operation| {
            let key = operation.key();
            let aliases = operation.aliases().into_iter().flatten();
            std::iter::once((Cow::Borrowed(key), None)).chain(aliases.map(move |a| (a, Some(key))))
        })
        .collect();
    let sources = document.document().value().get("sources");
    let prefixed: std::collections::BTreeSet<_> = sources
        .and_then(|s| s.members())
        .into_iter()
        .flatten()
        .filter_map(|s| s.value.get("x-ob-pull")?.get("prefix")?.as_str())
        .filter(|prefix| openbindings::is_valid_name(prefix))
        .filter_map(|prefix| document.operation(&format!("{prefix}{name}")))
        .map(|op| op.key().to_owned())
        .collect();
    if !prefixed.is_empty() {
        let name = (prefixed.len() == 1).then(|| prefixed.first().unwrap().clone());
        let words: Vec<_> = prefixed
            .iter()
            .map(|k| text::visible(k).into_owned())
            .collect();
        return Some((text::series(&words, "or"), name));
    }
    let ids = || identifiers.iter().map(|(id, _)| &**id);
    // A name in a part's or a reference's shape means the operation it names
    // (`health` for `operations/health`), before any typo's match (R4).
    let close = crate::names::operation_meant(name)
        .and_then(|meant| ids().find(|id| *id == meant))
        .or_else(|| {
            let mut suffix = operations
                .iter()
                .map(|operation| operation.key())
                .filter(|key| {
                    !name.is_empty()
                        && key
                            .strip_suffix(name)
                            .is_some_and(|prefix| prefix.ends_with(['.', '-', '_']))
                });
            let first = suffix.next()?;
            suffix.next().is_none().then_some(first)
        })
        .or_else(|| crate::names::closest(name, ids()));
    let matches: Vec<_> = identifiers
        .iter()
        .filter(|(id, _)| match close {
            Some(close) => *id == close,
            None => !name.is_empty() && id.starts_with(name),
        })
        .take(crate::names::LISTED + 1)
        .collect();
    if matches.is_empty() || matches.len() > crate::names::LISTED {
        return None;
    }
    let single = (matches.len() == 1).then(|| (*matches[0].0).to_owned());
    let words: Vec<_> = matches
        .iter()
        .map(|(id, of)| match of {
            None => text::visible(id).into_owned(),
            Some(key) => format!("{}, an alias of {}", text::visible(id), text::visible(key)),
        })
        .collect();
    Some((text::series(&words, "or"), single))
}

/// The edit distance names are suggested by (crate::names).
pub(crate) use crate::names::distance;

/// The conclusion of an entry whose values or examples were checked, which
/// only a conformant document allows: every validate entry carries one, as
/// a document that was not checked carries not-checked (e2e4-ci C2).
fn conformant_entry() -> (&'static str, Json) {
    ("conclusion", Json::string("conformant"))
}

/// One value checked: what labels it, and its result.
struct Checked {
    members: Vec<(&'static str, Json)>,
    label: String,
    /// The label's width with its side spelled `output`, so `input` and
    /// `output` results line up.
    width: usize,
    outcome: Outcome,
    side: &'static str,
}

fn value_step(outcome: &Outcome, operation: &str, side: &str) -> Option<String> {
    let key = text::visible(operation);
    Some(match outcome {
        Outcome::NoSchema => {
            format!("add the {side} schema to operation {key} before checking {side} values")
        }
        Outcome::Fails { problems, .. } if problems.iter().any(|p| p.keyword == "false") => {
            format!("change the {side} schema of {key} if it should admit a value")
        }
        Outcome::Fails { .. } => {
            format!("correct the {side} value at the reported location to meet the schema of {key}")
        }
        Outcome::NoVerdict { reason, .. } if reason == "limit-exceeded" => return None,
        Outcome::Undefined(_)
        | Outcome::NoVerdict {
            reference: None, ..
        } => format!("correct the reported {side} schema of {key} and check the value again"),
        _ => return None,
    })
}

fn check_values(
    reader: &mut Reader<'_>,
    argument: &str,
    name: &str,
    matches: &ArgMatches,
    output: &mut Output<'_>,
) -> io::Result<Status> {
    // The values are arguments: read them all before anything is checked.
    let mut sides = Vec::new();
    for side in ["input", "output"] {
        let mut values = Vec::new();
        let arguments = strings(matches, side);
        for (index, value) in arguments.iter().enumerate() {
            let position = values::position(index, arguments.len());
            match values::read(value, &format!("--{side}"), position, output.warnings.run()) {
                Ok(read) => values.extend(read),
                Err(unread) => {
                    // A bad argument, before any document was read: the run
                    // prints no report (STYLE S12), as for a usage error.
                    output.error(&unread.message, &[], unread.hint.as_slice())?;
                    output.report = None;
                    return Ok(Status::Trouble);
                }
            }
        }
        sides.push((side, values));
    }
    let entry = vec![(
        "document",
        Json::string(obi::reported(argument).into_owned()),
    )];
    let document = match conformant(
        reader,
        argument,
        "values cannot be checked against it",
        Some(name),
    ) {
        Ok(document) => document,
        Err(problem) => return output.problem(entry, &problem),
    };
    let operation = match identified(&document, name, argument) {
        Ok(operation) => operation,
        Err(problem) => {
            let problem = listed(problem, &document, argument, "<obi>");
            return output.problem(entry, &problem);
        }
    };
    let count = sides.iter().map(|(_, values)| values.len()).sum();
    let mut checked = Vec::new();
    for (side, values) in &sides {
        if values.is_empty() {
            continue;
        }
        let schema = if *side == "input" {
            Side::input(&operation, count)
        } else {
            Side::output(&operation, count)
        };
        for (index, value) in values.iter().enumerate() {
            let outcome = schema.check(value, &document);
            let members = vec![
                ("side", Json::string(*side)),
                ("index", Json::Number(index)),
            ];
            checked.push(Checked {
                side,
                members,
                label: format!("{side} {}", index + 1),
                width: format!("output {}", index + 1).len(),
                outcome,
            });
        }
    }
    let key = operation.key();
    if key == name {
        output.line(key)?;
    } else {
        output.line(&format!("{key} (identified by its alias {name})"))?;
    }
    print(output, &checked, width(&checked), None)?;
    bundle_hint(output, &checked, argument)?;
    // A whole value given as an object where the schema takes the value
    // itself: one hint per side, after the results.
    for side in ["input", "output"] {
        let mut seen = std::collections::BTreeSet::new();
        for step in checked
            .iter()
            .filter(|c| c.label.starts_with(side))
            .filter_map(|c| value_step(&c.outcome, key, side))
        {
            if seen.insert(step.clone()) {
                output.note("hint", &step)?;
            }
        }
        let hint = checked
            .iter()
            .filter(|c| c.label.starts_with(side))
            .find_map(|c| values::scalar_hint(&c.outcome, side, key));
        if let Some(hint) = hint {
            output.note("hint", &hint)?;
        }
    }
    let identified = if key == name { "key" } else { "alias" };
    output.entry(|| {
        Json::Object(vec![
            (
                "document",
                Json::string(obi::reported(argument).into_owned()),
            ),
            conformant_entry(),
            ("operation", Json::string(key)),
            ("identifiedBy", Json::string(identified)),
            ("results", results(checked.iter())),
        ])
    })?;
    // Values need a schema to check against: no-schema answers nothing.
    Ok(checked
        .iter()
        .map(|c| match c.outcome {
            Outcome::Satisfies => Status::Done,
            Outcome::Fails { .. } => Status::No,
            _ => Status::NoVerdict,
        })
        .fold(Status::Done, Status::and))
}

/// One document's examples, checked and waiting to print.
struct Listed {
    /// The file, as a problem's line names it.
    name: String,
    /// The entry, as an operation's line names it among several: the
    /// document, or with --at the OBI in it ([`Loaded::shown`]).
    label: String,
    /// Each operation listed, with its results; an operation with none is
    /// listed only when --operation named it.
    groups: Vec<(String, Vec<Checked>)>,
    /// What there is none of: examples, or example values.
    empty: &'static str,
}

impl Listed {
    fn checked(&self) -> impl Iterator<Item = &Checked> {
        self.groups.iter().flat_map(|(_, checked)| checked)
    }

    /// The document's lines, before its result line, each operation naming
    /// the document when the run checks several, as fmt names each document
    /// then (e2e3-newcomer C3). A failing value's problem is located in the
    /// document as a finding is (e2e4-ci F9, e2e4-contracts C5).
    fn print(&self, output: &Output<'_>, several: bool) -> io::Result<()> {
        let prefix = if several {
            format!("{}: ", self.label)
        } else {
            String::new()
        };
        let width = width(self.checked());
        for (key, checked) in &self.groups {
            output.line(&format!("{prefix}{}", text::visible(key)))?;
            if checked.is_empty() {
                output.line(&format!("  {}", self.empty))?;
            }
            print(output, checked, width, Some(&self.name))?;
        }
        Ok(())
    }

    /// What the examples came to, for the document's result line (J7, J14),
    /// in the words the --kinds summary uses.
    fn summary(&self) -> String {
        let (mut total, mut failed, mut undecided, mut unschematic) = (0, 0, 0, 0);
        for checked in self.checked() {
            total += 1;
            match checked.outcome {
                Outcome::Fails { .. } => failed += 1,
                Outcome::Undefined(_) | Outcome::NoVerdict { .. } => undecided += 1,
                Outcome::NoSchema => unschematic += 1,
                Outcome::Satisfies => {}
            }
        }
        if total == 0 {
            return self.empty.to_owned();
        }
        let values = |n: usize| {
            if n == 1 {
                "1 example value".to_owned()
            } else {
                format!("{n} example values")
            }
        };
        let of = if total == 1 {
            "1 example value".to_owned()
        } else {
            format!("{total} example values")
        };
        let failures = match failed {
            0 => None,
            1 => Some(format!("1 of {of} fails its schema")),
            n => Some(format!("{n} of {of} fail their schemas")),
        };
        let satisfied = total - failed - undecided - unschematic;
        match (failures, undecided) {
            (Some(failed), 0) => failed,
            (Some(failed), n) => format!("{failed}; {n} without a verdict"),
            (None, n) if n > 0 => format!("{} without a verdict", values(n)),
            _ => {
                let mut parts = Vec::new();
                if satisfied > 0 {
                    parts.push(if satisfied == 1 {
                        "1 example value satisfies its schema".to_owned()
                    } else {
                        format!("{satisfied} example values satisfy their schemas")
                    });
                }
                if unschematic > 0 {
                    let verb = if unschematic == 1 { "has" } else { "have" };
                    parts.push(format!("{} {verb} no schema", values(unschematic)));
                }
                parts.join("; ")
            }
        }
    }

    /// An example makes no claim where its side has no schema (choice 29).
    fn status(&self) -> Status {
        self.checked()
            .map(|c| match c.outcome {
                Outcome::Fails { .. } => Status::No,
                Outcome::Undefined(_) | Outcome::NoVerdict { .. } => Status::NoVerdict,
                _ => Status::Done,
            })
            .fold(Status::Done, Status::and)
    }
}

/// The examples of `operations`, each value checked against its side's
/// schema. `named` says --operation named the one operation, which is
/// listed even when it has no example values.
fn check_examples(
    document: &ConformantDocument,
    loaded: &Loaded,
    operations: &[Operation],
    named: bool,
) -> Listed {
    let mut groups = Vec::new();
    let mut has_examples = false;
    let count = ob_validate::verdict::example_values(operations);
    for operation in operations {
        let (mut inputs, mut outputs) = (None, None);
        let mut checked = Vec::new();
        for example in examples_in_order(operation) {
            has_examples = true;
            let given = [
                ("input", example.input(), &mut inputs),
                ("output", example.output(), &mut outputs),
            ];
            for (side, value, prepared) in given {
                let Some(value) = value else { continue };
                let schema = prepared.get_or_insert_with(|| {
                    if side == "input" {
                        Side::input(operation, count)
                    } else {
                        Side::output(operation, count)
                    }
                });
                let key = example.key();
                checked.push(Checked {
                    side,
                    members: vec![
                        ("operation", Json::string(operation.key())),
                        ("example", Json::string(key)),
                        ("side", Json::string(side)),
                    ],
                    label: format!("example {}, {side}", text::visible(key)),
                    width: format!("example {}, output", text::visible(key))
                        .chars()
                        .count(),
                    outcome: in_file(schema.check(&value, document), loaded),
                });
            }
        }
        if !checked.is_empty() || named {
            groups.push((operation.key().to_owned(), checked));
        }
    }
    Listed {
        label: loaded.shown(),
        name: text::name(&loaded.name).into_owned(),
        groups,
        empty: if has_examples {
            "no example values"
        } else {
            "no examples"
        },
    }
}

/// An example value's result, its problems placed in the file for an OBI
/// inside one; their pointers stay within the value (`ob help output`).
fn in_file(outcome: Outcome, loaded: &Loaded) -> Outcome {
    match (&loaded.within, outcome) {
        (
            Some(within),
            Outcome::Fails {
                mut problems,
                complete,
            },
        ) => {
            for problem in &mut problems {
                problem.place = problem.place.take().map(|place| within.position(place));
            }
            Outcome::Fails { problems, complete }
        }
        (_, outcome) => outcome,
    }
}

/// The operations in document order, as ob show gives them (the SDK's list
/// is sorted by key).
fn in_order(document: &ConformantDocument) -> Vec<Operation> {
    names(document.document().value().get("operations"))
        .filter_map(|key| document.operation(&key))
        .collect()
}

/// An operation's examples in document order.
fn examples_in_order(operation: &Operation) -> Vec<openbindings::Example> {
    names(operation.value().get("examples"))
        .filter_map(|key| operation.example(&key))
        .collect()
}

fn names(map: Option<openbindings::JsonRef<'_>>) -> impl Iterator<Item = Cow<'_, str>> {
    map.and_then(|m| m.members())
        .into_iter()
        .flatten()
        .filter_map(|m| m.name.as_str())
}

/// A member's name as the document spells it, for a reference that outlives
/// the member: a name never has native byte backing, so the SDK lends it.
pub(crate) fn member_name(name: Option<Cow<'_, str>>) -> Option<&str> {
    match name? {
        Cow::Borrowed(name) => Some(name),
        Cow::Owned(_) => unreachable!("member names have no native byte backing"),
    }
}

fn width<'a>(checked: impl IntoIterator<Item = &'a Checked>) -> usize {
    checked.into_iter().map(|c| c.width).max().unwrap_or(0) + 3
}

/// Each result on a line, label then word, with a failing value's problems
/// beneath its word, each as [`Problem::line`](crate::values::Problem::line)
/// gives it: located in `document` for a value the document holds.
fn print<'a>(
    output: &Output<'_>,
    checked: impl IntoIterator<Item = &'a Checked>,
    width: usize,
    document: Option<&str>,
) -> io::Result<()> {
    for c in checked {
        let pad = width - c.label.chars().count();
        let mut line = format!("  {}{:pad$}{}", c.label, "", c.outcome.word());
        match &c.outcome {
            Outcome::Undefined(detail) => line.push_str(&format!(
                " ({}): {}",
                detail.code,
                crate::values::undefined_message(detail)
            )),
            Outcome::NoVerdict {
                reason,
                code,
                message,
                ..
            } => {
                let why = if code == reason {
                    reason.clone()
                } else {
                    format!("{reason}, {code}")
                };
                line.push_str(&format!(" ({why}): {}", text::visible(message)));
            }
            _ => {}
        }
        output.line(&line)?;
        if let Outcome::Fails { problems, .. } = &c.outcome {
            for problem in problems {
                let detail = problem.line(document);
                output.line(&format!("{:indent$}{detail}", "", indent = 2 + width))?;
            }
        }
    }
    Ok(())
}

/// When the evaluator could not reach a schema the document does not contain, the
/// command that embeds it (choice 33).
fn bundle_hint<'a>(
    output: &Output<'_>,
    checked: impl IntoIterator<Item = &'a Checked>,
    argument: &str,
) -> io::Result<()> {
    let mut references: Vec<&str> = checked
        .into_iter()
        .filter_map(|c| match &c.outcome {
            Outcome::NoVerdict {
                reference: Some(reference),
                ..
            } => Some(reference.as_str()),
            _ => None,
        })
        .collect();
    references.sort_unstable();
    references.dedup();
    let pronoun = match references.len() {
        0 => return Ok(()),
        1 => "it",
        _ => "them",
    };
    output.note("hint", &embedding_command(argument, "<obi>", pronoun))
}

fn results<'a>(checked: impl Iterator<Item = &'a Checked>) -> Json {
    Json::Array(
        checked
            .map(|c| {
                let mut members = c.members.clone();
                members.push(("outcome", Json::string(c.outcome.word())));
                match &c.outcome {
                    Outcome::Fails { problems, .. } => {
                        let problems = problems.iter().map(crate::values::Problem::report);
                        members.push(("problems", Json::Array(problems.collect())));
                    }
                    Outcome::Undefined(detail) => {
                        members.push(("code", Json::string(&detail.code)));
                        members.push((
                            "message",
                            Json::string(crate::values::undefined_message(detail)),
                        ));
                    }
                    Outcome::NoVerdict {
                        reason,
                        code,
                        message,
                        ..
                    } => {
                        members.push(("reason", Json::string(reason)));
                        members.push(("code", Json::string(code)));
                        members.push(("message", Json::string(message)));
                    }
                    Outcome::Satisfies | Outcome::NoSchema => {}
                }
                Json::Object(members)
            })
            .collect(),
    )
}

// ---- Arguments

fn flag(matches: &ArgMatches, name: &str) -> bool {
    matches.get_one::<bool>(name).copied().unwrap_or(false)
}

fn strings(matches: &ArgMatches, name: &str) -> Vec<String> {
    matches
        .get_many::<String>(name)
        .into_iter()
        .flatten()
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn operation_distance_trims_equal_unicode_edges() {
        let prefix = "窓/".repeat(10_000);
        let suffix = "/🍎".repeat(10_000);
        let name = format!("{prefix}get{suffix}");
        let mistyped = format!("{prefix}got{suffix}");
        assert_eq!(distance(&name, &mistyped), 1);
        assert_eq!(distance("é", "é🍎"), 1);
        assert_eq!(distance("xé", "yé"), 1);
    }
}
