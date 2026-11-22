//! `ob validate` (help/documents.md): each document against the rules, values
//! against an operation's schemas, or a document's examples.
mod kind_checks;
use crate::{
    exit::Status,
    findings::{self, Place, Shown},
    json::{self, Json, quoted},
    obi::{self, Loaded, Problem, Reader},
    text,
    values::{self, Outcome, Side},
};
use clap::ArgMatches;
pub(crate) use kind_checks::unchecked_binding;
use openbindings::{Conformance, ConformantDocument, Evidence, Operation, ValidationReport};
use std::{
    borrow::Cow,
    io::{self, Write},
};

pub(crate) fn run(matches: &ArgMatches) -> io::Result<u8> {
    let quiet = flag(matches, "quiet");
    let json = matches
        .get_one::<String>("format")
        .is_some_and(|f| f == "json");
    let mut output = Output {
        quiet,
        report: (!quiet && json).then(json::Documents::default),
    };
    let kinds = flag(matches, "kinds");
    let documents = strings(matches, "obi");
    let mut reader = Reader::default().quiet(quiet);
    let mut status = Status::Done;
    match (
        matches.get_one::<String>("operation"),
        flag(matches, "examples"),
    ) {
        (Some(name), false) => {
            status = check_values(&mut reader, &documents[0], name, matches, &mut output)?;
        }
        (name, true) => {
            // Results print once every document is checked, so their
            // words share one column across the run (e2e3-dogfood C9).
            let mut listed = Vec::new();
            for document in &documents {
                let (checked, list) = check_examples(&mut reader, document, name, &mut output)?;
                status = status.and(checked);
                listed.extend(list);
            }
            let several = documents.len() > 1;
            let width = width(listed.iter().flat_map(|list| list.checked()));
            for list in &listed {
                list.print(&output, several, width)?;
            }
        }
        (None, false) => {
            for document in &documents {
                status = status.and(check_document(&mut reader, document, kinds, &mut output)?);
            }
        }
    }
    if let Some(report) = output.report
        && !report.finish()?
    {
        return Ok(Status::Done.code());
    }
    Ok(status.code())
}

/// Where results, hints and the JSON report go (spine, R6): results to
/// standard output, `error:`, `warning:` and `hint:` lines to standard error;
/// `-q` keeps only errors, and `-F json` replaces the text results with one
/// report written at the end.
struct Output {
    quiet: bool,
    report: Option<json::Documents>,
}

impl Output {
    fn line(&self, line: &str) -> io::Result<()> {
        if self.quiet || self.report.is_some() {
            return Ok(());
        }
        writeln!(io::stdout(), "{}", text::visible(line))
    }

    fn note(&self, label: &str, text: &str) -> io::Result<()> {
        if self.quiet {
            return Ok(());
        }
        crate::output::diagnostic(&mut io::stderr(), label, text)
    }

    fn error(&self, text: &str) -> io::Result<()> {
        crate::output::diagnostic(&mut io::stderr(), "error", text::visible(text))
    }

    /// A document not checked: its error and hints, and its report entry.
    fn problem(
        &mut self,
        mut entry: Vec<(&'static str, Json)>,
        problem: &Problem,
    ) -> io::Result<Status> {
        self.error(&problem.text())?;
        for hint in &problem.hints {
            self.note("hint", hint)?;
        }
        // Every mode marks a document whose check was not made alike
        // (e2e3-ci C8).
        if !entry.iter().any(|(name, _)| *name == "conclusion") {
            entry.push(("conclusion", Json::string("not-checked")));
        }
        entry.push((
            "error",
            Json::Line(vec![
                ("code", Json::string(problem.code)),
                ("message", Json::string(&problem.message)),
            ]),
        ));
        self.entry(|| Json::Object(entry))?;
        Ok(problem.status)
    }

    fn entry(&mut self, make: impl FnOnce() -> Json) -> io::Result<()> {
        match &mut self.report {
            Some(report) => report.entry(make()),
            None => Ok(()),
        }
    }
}

// ---- Documents

fn check_document(
    reader: &mut Reader,
    argument: &str,
    kinds: bool,
    output: &mut Output,
) -> io::Result<Status> {
    let loaded = match reader.read(argument) {
        Ok(loaded) => loaded,
        Err(problem) => {
            let entry = vec![
                ("document", Json::string(argument)),
                ("conclusion", Json::string("not-checked")),
            ];
            return output.problem(entry, &problem);
        }
    };
    // Kind data is checked once the document conforms (choice 60); a
    // document that does not still gets its findings, and the result line
    // says its kind data was not checked.
    if kinds && let Some(document) = loaded.validation.conformant() {
        return check_kind_data(argument, &loaded, &document, output);
    }
    let report = loaded.validation.report();
    let shown = findings::shown(&loaded);
    for (line, hint) in findings::lines(&shown, &text::name(&loaded.name)) {
        output.line(&line)?;
        if let Some(hint) = hint {
            output.note("hint", &hint.message)?;
        }
    }
    let skipped = kinds.then_some("kind data not checked");
    let count = findings::runs(&shown).count();
    output.line(&result(&text::name(&loaded.name), report, count, skipped))?;
    if let Some(route) = crate::documents::openapi_hint(&loaded, argument) {
        output.note("hint", &route)?;
    }
    let failing = match loaded.validation.conformant() {
        Some(document) => warn_about_examples(argument, &document, output)?,
        None => 0,
    };
    output.entry(|| Json::Object(document_entry(argument, &loaded, &shown, failing)))?;
    Ok(match report.conclusion {
        Conformance::Conformant => Status::Done,
        Conformance::NonConformant => Status::No,
        Conformance::Undetermined => Status::NoVerdict,
    })
}

fn check_kind_data(
    argument: &str,
    loaded: &Loaded,
    document: &ConformantDocument,
    output: &mut Output,
) -> io::Result<Status> {
    let kinds = crate::installed_kinds::source_kinds(document.value());
    let registry = match crate::installed_kinds::registry_for_kinds(None, &kinds) {
        Ok(registry) => registry,
        Err(e) => {
            return output.problem(
                vec![
                    ("document", Json::string(argument)),
                    ("conclusion", Json::string("not-checked")),
                ],
                &e,
            );
        }
    };
    let checks = kind_checks::Checks::run(argument, document, loaded, output, &registry)?;
    let summary = checks.summary(
        document.sources().map_or(0, |s| s.len()),
        document.bindings().map_or(0, |s| s.len()),
    );
    let status = checks.status();
    output.line(&result(
        &text::name(&loaded.name),
        loaded.validation.report(),
        0,
        Some(&summary),
    ))?;
    let failing = warn_about_examples(argument, document, output)?;
    output.entry(|| {
        let mut entry = document_entry(argument, loaded, &[], failing);
        entry.push(("kinds", Json::Array(checks.rows)));
        Json::Object(entry)
    })?;
    Ok(status)
}

fn warn_about_examples(
    argument: &str,
    doc: &ConformantDocument,
    output: &Output,
) -> io::Result<usize> {
    if output.quiet {
        return Ok(0);
    }
    let failing = values::failing_examples(doc);
    if failing == 0 {
        return Ok(0);
    }
    let command = format!("ob validate {} --examples", operand(argument, "<obi>"));
    let warning = if failing == 1 {
        format!("an example value fails its schema; {command} lists it")
    } else {
        format!("{failing} example values fail their schemas; {command} lists them")
    };
    output.note("warning", &warning)?;
    Ok(failing)
}

/// The last line for a document: its result, with the number of findings
/// shown, with --kinds what the kind check found, and the specification
/// applied.
fn result(name: &str, report: &ValidationReport, count: usize, kinds: Option<&str>) -> String {
    // The revision is named as ob describe and the JSON report name it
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

fn short(revision: &str) -> &str {
    revision.get(..7).unwrap_or(revision)
}

fn document_entry(
    argument: &str,
    loaded: &Loaded,
    shown: &[Shown<'_>],
    failing_examples: usize,
) -> Vec<(&'static str, Json)> {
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
        }
        Json::Object(members)
    });
    let mut entry = vec![
        ("document", Json::string(argument)),
        (
            "specification",
            Json::Line(vec![
                ("release", Json::string(report.release)),
                ("revision", Json::string(short(report.revision))),
            ]),
        ),
        ("conclusion", Json::string(conclusion)),
        (
            "rules",
            Json::Object(
                report
                    .evidence
                    .iter()
                    .map(|(rule, status)| (*rule, Json::string(evidence(*status))))
                    .collect(),
            ),
        ),
        ("findings", Json::Array(findings.collect())),
        ("findingsTruncated", Json::Bool(report.findings_truncated)),
    ];
    if failing_examples > 0 {
        entry.push(("failingExampleValues", Json::Number(failing_examples)));
    }
    entry
}

fn evidence(status: Evidence) -> &'static str {
    match status {
        Evidence::Met => "met",
        Evidence::Violated => "violated",
        Evidence::Inconclusive => "inconclusive",
        Evidence::NotApplicable => "not-applicable",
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
    reader: &mut Reader,
    argument: &str,
    what: &str,
    name: Option<&str>,
) -> Result<ConformantDocument, Problem> {
    let loaded = reader.read(argument)?;
    require_conformant(&loaded, argument, what).map_err(|mut problem| {
        if let Some(name) = name
            && let Some(keys) = ambiguous_keys(&loaded, name)
        {
            problem.message.push_str(&format!(
                "; {} identifies {}",
                quoted(name),
                keys.join(", ")
            ));
        }
        problem
    })
}

fn ambiguous_keys(loaded: &Loaded, name: &str) -> Option<Vec<String>> {
    if loaded.validation.report().evidence.get("OBI-05") != Some(&Evidence::Violated) {
        return None;
    }
    let entries = loaded
        .validation
        .document()?
        .value()
        .get("operations")?
        .members()?;
    let mut keys: Vec<_> = entries
        .filter_map(|entry| {
            let key = entry.name.as_str()?;
            let aliases = entry.value.get("aliases").and_then(|v| v.elements());
            (key == name
                || aliases.is_some_and(|mut aliases| aliases.any(|a| a.as_str() == Some(name))))
            .then(|| quoted(key))
        })
        .collect();
    keys.sort_unstable();
    keys.dedup();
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
            Evidence::Violated,
        ),
        _ => (
            Status::NoVerdict,
            "ERR_DOCUMENT_UNDETERMINED",
            format!("{} is undetermined", text::name(&loaded.name)),
            Evidence::Inconclusive,
        ),
    };
    let rules: Vec<_> = report
        .evidence
        .iter()
        .filter(|(_, status)| **status == named)
        .map(|(rule, _)| *rule)
        .collect();
    Err(Problem::new(
        status,
        code,
        format!("{state} ({}), so {what}", rules.join(", ")),
    )
    .hint(format!(
        "ob validate {} lists the findings",
        operand(argument, "<obi>")
    )))
}

/// A document argument in a copyable command (STYLE S6): quoted for the
/// shell, or for standard input, whose bytes cannot be read twice, the
/// placeholder of the argument it was given as.
pub(crate) fn operand<'a>(argument: &'a str, placeholder: &'a str) -> Cow<'a, str> {
    if argument == "-" {
        Cow::Borrowed(placeholder)
    } else {
        text::document_argument(argument)
    }
}

/// An operation named by key or alias (spine, R4).
pub(crate) fn operation(
    document: &ConformantDocument,
    name: &str,
    argument: &str,
) -> Result<Operation, Problem> {
    if let Some(operation) = document.resolve_operation(name) {
        return Ok(operation);
    }
    let problem = Problem::new(
        Status::Trouble,
        "ERR_UNKNOWN_OPERATION",
        format!(
            "no operation named {} in {}",
            quoted(name),
            text::name(obi::name(argument))
        ),
    );
    Err(match suggestion(document, name) {
        Some(suggestion) => problem.hint(format!("did you mean {suggestion}?")),
        None => problem,
    })
}

/// [operation]'s refusal, when no identifier is close, with what there is:
/// the document's operation keys in document order, in the form every name
/// that identifies nothing takes (crate::names). A refusal with a
/// did-you-mean is returned as it is.
pub(crate) fn listed(
    mut problem: Problem,
    document: &ConformantDocument,
    argument: &str,
    placeholder: &str,
) -> Problem {
    if !problem.hints.is_empty() {
        return problem;
    }
    let keys = crate::names::keys(document.document().value().view(), "operations");
    let there = crate::names::There {
        holder: "it",
        noun: ("operation", "operations"),
        names: &keys,
        list: Some(format!(
            "ob operation list {}",
            operand(argument, placeholder)
        )),
    };
    let fallback = there.fallback();
    problem.message.push_str(&fallback.clause);
    for line in fallback.details {
        problem.message.push_str("\n  ");
        problem.message.push_str(&line);
    }
    problem.hints.extend(fallback.hint);
    problem
}

/// The identifier closest to a mistyped name, when one is close.
pub(crate) fn suggest_key<'a>(name: &str, keys: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    let len = name.chars().count();
    let threshold = len / 3;
    keys.filter(|key| key.chars().count().abs_diff(len) <= threshold)
        .map(|key| (distance(name, key), key))
        .filter(|(d, _)| *d <= threshold)
        .min_by_key(|(d, _)| *d)
        .map(|(_, key)| key)
}

fn suggestion(document: &ConformantDocument, name: &str) -> Option<String> {
    // Every identifier, key or alias, with the key an alias identifies.
    let operations: Vec<_> = document.operations().into_iter().collect();
    let identifiers: Vec<(&str, Option<&str>)> = operations
        .iter()
        .flat_map(|operation| {
            let key = operation.key();
            let aliases = operation.aliases().into_iter().flatten();
            std::iter::once((key, None)).chain(aliases.map(move |a| (a, Some(key))))
        })
        .collect();
    let close = crate::names::closest(name, identifiers.iter().map(|(id, _)| *id))?;
    let (identifier, of) = identifiers.iter().find(|(id, _)| *id == close)?;
    Some(match of {
        None => text::visible(identifier).into_owned(),
        Some(key) => format!(
            "{}, an alias of {}",
            text::visible(identifier),
            text::visible(key)
        ),
    })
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
}

fn check_values(
    reader: &mut Reader,
    argument: &str,
    name: &str,
    matches: &ArgMatches,
    output: &mut Output,
) -> io::Result<Status> {
    // The values are arguments: read them all before anything is checked.
    let mut sides = Vec::new();
    for side in ["input", "output"] {
        let mut values = Vec::new();
        let arguments = strings(matches, side);
        for (index, value) in arguments.iter().enumerate() {
            let position = values::position(index, arguments.len());
            match values::read(value, &format!("--{side}"), position) {
                Ok(read) => values.extend(read),
                Err(unread) => {
                    // A bad argument, before any document was read: the run
                    // prints no report (STYLE S12), as for a usage error.
                    output.error(&unread.message)?;
                    if let Some(hint) = &unread.hint {
                        output.note("hint", hint)?;
                    }
                    output.report = None;
                    return Ok(Status::Trouble);
                }
            }
        }
        sides.push((side, values));
    }
    let entry = vec![("document", Json::string(argument))];
    let document = match conformant(
        reader,
        argument,
        "values cannot be checked against it",
        Some(name),
    ) {
        Ok(document) => document,
        Err(problem) => return output.problem(entry, &problem),
    };
    let operation = match operation(&document, name, argument) {
        Ok(operation) => operation,
        Err(problem) => return output.problem(entry, &problem),
    };
    let mut checked = Vec::new();
    for (side, values) in &sides {
        if values.is_empty() {
            continue;
        }
        let schema = if *side == "input" {
            Side::input(&operation)
        } else {
            Side::output(&operation)
        };
        for (index, value) in values.iter().enumerate() {
            checked.push(Checked {
                members: vec![
                    ("side", Json::string(*side)),
                    ("index", Json::Number(index)),
                ],
                label: format!("{side} {}", index + 1),
                width: format!("output {}", index + 1).len(),
                outcome: schema.check(value, &document),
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
            ("document", Json::string(argument)),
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
            Outcome::Fails(_) => Status::No,
            _ => Status::NoVerdict,
        })
        .fold(Status::Done, Status::and))
}

/// One document's examples, checked and waiting to print.
struct Listed {
    argument: String,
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

    /// The document's lines, each operation naming the document when the
    /// run checks several, as fmt names each document then (e2e3-newcomer
    /// C3), and its hint. A line about the whole document, that it has no
    /// examples, names it as the document check's result line does, and a
    /// failing value's problem is located in it as a finding is (e2e4-ci F9,
    /// e2e4-contracts C5).
    fn print(&self, output: &Output, several: bool, width: usize) -> io::Result<()> {
        let name = text::name(obi::name(&self.argument));
        let prefix = if several {
            format!("{name}: ")
        } else {
            String::new()
        };
        if self.groups.is_empty() {
            output.line(&format!("{name}: {}", self.empty))?;
        }
        for (key, checked) in &self.groups {
            output.line(&format!("{prefix}{}", text::visible(key)))?;
            if checked.is_empty() {
                output.line(&format!("  {}", self.empty))?;
            }
            print(output, checked, width, Some(&name))?;
        }
        bundle_hint(output, self.checked(), &self.argument)
    }
}

fn check_examples(
    reader: &mut Reader,
    argument: &str,
    name: Option<&String>,
    output: &mut Output,
) -> io::Result<(Status, Option<Listed>)> {
    let entry = vec![("document", Json::string(argument))];
    let document = match conformant(
        reader,
        argument,
        "its examples cannot be checked",
        name.map(String::as_str),
    ) {
        Ok(document) => document,
        Err(problem) => return Ok((output.problem(entry, &problem)?, None)),
    };
    let operations = match name {
        None => in_order(&document),
        Some(name) => match operation(&document, name, argument) {
            Ok(operation) => vec![operation],
            Err(problem) => return Ok((output.problem(entry, &problem)?, None)),
        },
    };
    let mut groups = Vec::new();
    let mut has_examples = false;
    for operation in &operations {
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
                        Side::input(operation)
                    } else {
                        Side::output(operation)
                    }
                });
                let key = example.key();
                checked.push(Checked {
                    members: vec![
                        ("operation", Json::string(operation.key())),
                        ("example", Json::string(key)),
                        ("side", Json::string(side)),
                    ],
                    label: format!("example {}, {side}", text::visible(key)),
                    width: format!("example {}, output", text::visible(key))
                        .chars()
                        .count(),
                    outcome: schema.check(&value, &document),
                });
            }
        }
        if !checked.is_empty() || name.is_some() {
            groups.push((operation.key().to_owned(), checked));
        }
    }
    let listed = Listed {
        argument: argument.to_owned(),
        groups,
        empty: if has_examples {
            "no example values"
        } else {
            "no examples"
        },
    };
    output.entry(|| {
        Json::Object(vec![
            ("document", Json::string(argument)),
            conformant_entry(),
            ("results", results(listed.checked())),
        ])
    })?;
    // An example makes no claim where its side has no schema (choice 29).
    let status = listed
        .checked()
        .map(|c| match c.outcome {
            Outcome::Fails(_) => Status::No,
            Outcome::Undefined { .. } | Outcome::NoVerdict { .. } => Status::NoVerdict,
            _ => Status::Done,
        })
        .fold(Status::Done, Status::and);
    Ok((status, Some(listed)))
}

/// The operations in document order, as ob show and ob operation list give
/// them (the SDK's list is sorted by key).
fn in_order(document: &ConformantDocument) -> Vec<Operation> {
    names(document.document().value().get("operations"))
        .filter_map(|key| document.operation(key))
        .collect()
}

/// An operation's examples in document order.
fn examples_in_order(operation: &Operation) -> Vec<openbindings::Example> {
    names(operation.value().get("examples"))
        .filter_map(|key| operation.example(key))
        .collect()
}

fn names(map: Option<openbindings::JsonRef<'_>>) -> impl Iterator<Item = &str> {
    map.and_then(|m| m.members())
        .into_iter()
        .flatten()
        .filter_map(|m| m.name.as_str())
}

fn width<'a>(checked: impl IntoIterator<Item = &'a Checked>) -> usize {
    checked.into_iter().map(|c| c.width).max().unwrap_or(0) + 3
}

/// Each result on a line, label then word, with a failing value's problems
/// beneath its word: at a JSON Pointer into the value (J6), and for a value
/// the document holds, an example's, at its line and column in `document`
/// first, in the finding form (STYLE S3), so an editor or a CI annotation
/// finds it as it finds the document check's.
fn print<'a>(
    output: &Output,
    checked: impl IntoIterator<Item = &'a Checked>,
    width: usize,
    document: Option<&str>,
) -> io::Result<()> {
    for c in checked {
        let pad = width - c.label.chars().count();
        let mut line = format!("  {}{:pad$}{}", c.label, "", c.outcome.word());
        match &c.outcome {
            Outcome::Undefined { code, message } => line.push_str(&format!(" ({code}): {message}")),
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
        if let Outcome::Fails(problems) = &c.outcome {
            for problem in problems {
                let (at, code) = (text::at(&problem.pointer), text::visible(&problem.code));
                let detail = match (document, &problem.place) {
                    (Some(document), Some(place)) => format!(
                        "{document}:{}:{}: {code}: {} (at {at})",
                        place.line, place.column, problem.message
                    ),
                    _ => format!("at {at}: {code}: {}", problem.message),
                };
                output.line(&format!("{:indent$}{detail}", "", indent = 2 + width))?;
            }
        }
    }
    Ok(())
}

/// When an answer rests on a schema the document does not contain, the
/// command that embeds it (choice 33).
fn bundle_hint<'a>(
    output: &Output,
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
    output.note(
        "hint",
        &format!(
            "ob schema bundle {} embeds {pronoun}",
            operand(argument, "<obi>")
        ),
    )
}

fn results<'a>(checked: impl Iterator<Item = &'a Checked>) -> Json {
    Json::Array(
        checked
            .map(|c| {
                let mut members = c.members.clone();
                members.push(("outcome", Json::string(c.outcome.word())));
                match &c.outcome {
                    Outcome::Fails(problems) => {
                        let problems = problems.iter().map(|problem| {
                            let location = match &problem.place {
                                Some(place) => location(place),
                                None => Json::Line(vec![(
                                    "pointer",
                                    Json::Pointer(problem.pointer.clone()),
                                )]),
                            };
                            Json::Object(vec![
                                ("location", location),
                                ("code", Json::string(&problem.code)),
                                ("message", Json::string(&problem.message)),
                            ])
                        });
                        members.push(("problems", Json::Array(problems.collect())));
                    }
                    Outcome::Undefined { code, message } => {
                        members.push(("code", Json::string(code)));
                        members.push(("message", Json::string(message)));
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
