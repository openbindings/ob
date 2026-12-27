//! Document command entry points and common diagnostics.
mod canonical;
mod fmt;
mod get;
mod guard;
pub(crate) use guard::Guard;

mod layout;
mod show;
mod write;
use crate::{
    error::{Error, Result},
    storage,
};
pub(crate) use write::{Splices, Style, source_data_layout, write};

use crate::{
    command_id::CommandId,
    exit::Status,
    findings,
    obi::{self, Loaded},
    output::{Warning, Warnings},
    text,
};
use clap::ArgMatches;
use openbindings::{Document, Edit, JsonKind, JsonValue, RuleStatus};
use std::io::{self, Write};

/// The refusal of a change whose result would pass an admission limit, by
/// the SDK's code (exit 3), in every command that changes a document
/// (STYLE S4).
pub(crate) fn beyond_limit(code: &str) -> Option<String> {
    let passed = findings::admission_limit(code)?;
    Some(format!(
        "the result {} {}; nothing was written",
        passed.would, passed.limit
    ))
}

/// A document as ob fmt lays it out: in its own whitespace (Style::of),
/// its fields in ob's order, every value as written.
pub(crate) fn format(doc: &Document) -> Result<String> {
    layout::format(doc, &Style::of(doc))
}

pub(crate) const REDUCE_EDIT_HINT: &str =
    "reduce the size of the document before applying the edit";

/// [beyond_limit] for the byte limit, which ob's own writers measure.
pub(crate) fn edit_byte_limit() -> String {
    beyond_limit("byte-limit").expect("the byte limit's code")
}

pub(crate) fn past_limit() -> Error {
    Error::refused(edit_byte_limit()).hint(REDUCE_EDIT_HINT)
}

fn finish(result: Result<Status>) -> io::Result<Status> {
    match result {
        Ok(status) => Ok(status),
        Err(Error::Command(status, message)) => {
            crate::output::diagnostic(&mut crate::output::stderr(), "error", message)?;
            Ok(status)
        }
        Err(Error::Problem(problem)) => {
            crate::output::diagnostic(&mut crate::output::stderr(), "error", problem.printed())?;
            Ok(problem.status)
        }
        Err(Error::Output(error)) => Err(error),
    }
}
pub(crate) fn run(id: CommandId, m: &ArgMatches, warnings: &Warnings) -> io::Result<u8> {
    finish(match id {
        CommandId::Init => init(m, warnings),
        CommandId::Fmt => fmt::run(m, warnings),
        CommandId::Get => get::run(m, warnings),
        CommandId::Show => show::run(m, warnings),
        _ => unreachable!("document command dispatch"),
    })
    .map(Status::code)
}

fn arg<'a>(m: &'a ArgMatches, name: &str) -> &'a str {
    m.get_one::<String>(name)
        .expect("required or defaulted argument")
}
/// A URL or a registered interface where the command writes a document: bad
/// arguments, with the syntax hint every usage error gives (STYLE S4).
fn local(id: CommandId, path: &str) -> Result<()> {
    if obi::read_only(path) {
        let verb = match id {
            CommandId::Init | CommandId::Get => "write",
            CommandId::Fmt => "format",
            _ => "change",
        };
        return Err(syntax(
            id,
            format!("the document to {verb} must be a path or -"),
        ));
    }
    Ok(())
}

/// A usage error followed by the hint to the command's syntax (STYLE S4).
fn syntax(id: CommandId, message: impl std::fmt::Display) -> Error {
    Error::usage(format!(
        "{message}\nhint: {} --help shows the syntax",
        id.path()
    ))
}

/// A JSON value shown in a text view, one way in every view (STYLE S9): on
/// one line, compact, up to this many characters, as the draft's show views
/// print schemas, data and example values (J3, the widest 91); a longer value
/// as ob fmt lays it out, as a schema of more is shown (J3, the narrowest 112).
const SHOWN_ON_ONE_LINE: usize = 100;

/// `value` for a text view, its first line starting at `column` and each
/// further line under it, after `pad` spaces the view does not add itself.
/// Every token keeps its spelling; controls are escaped (text::visible).
pub(crate) fn show_value(value: openbindings::JsonRef<'_>, column: usize, pad: usize) -> String {
    let compact = text::compact(&value.text());
    let text = if compact.chars().count() <= SHOWN_ON_ONE_LINE {
        compact
    } else {
        layout::shown(value, column, pad).unwrap_or(compact)
    };
    // The layout's own line breaks stay; a string never holds a raw one.
    text.split('\n')
        .map(text::visible)
        .collect::<Vec<_>>()
        .join("\n")
}

/// A description in a show view, one line for each line it has, every one
/// indented two spaces, the first too, so no line of a document passes for
/// one of ob's (STYLE S9, choice 79). An empty line stays empty; every other
/// control character stays escaped (text::visible).
pub(crate) fn description(text: &str) -> impl Iterator<Item = String> + '_ {
    text.split('\n')
        .map(|line| text::visible(line.strip_suffix('\r').unwrap_or(line)))
        .map(|line| {
            if line.is_empty() {
                String::new()
            } else {
                format!("  {line}")
            }
        })
}

/// A value for a JSON report: every token as spelled, laid out as ob fmt
/// lays out a value (a whole document as it lays out a document) from the
/// report column it starts in, and indented with the report (STYLE S12,
/// inventory S12-3).
pub(crate) fn report_value(
    value: openbindings::JsonRef<'_>,
    column: usize,
    document: bool,
) -> crate::json::Json {
    // A role with no field order keeps the value's members as written.
    let role: &[&str] = if document { &[] } else { &["x-value"] };
    layout::fragment_in(value, role, column, false, &Style::default())
        .ok()
        .and_then(|laid| crate::document_limits::value(laid).ok())
        .map_or_else(
            || crate::json::Json::Exact(value.to_owned()),
            crate::json::Json::Indented,
        )
}
/// `n` of `noun`, in agreement: `1 binding`, `2 dependencies`.
pub(crate) fn count(n: usize, noun: &str) -> String {
    let plural = match (n, noun) {
        (1, _) => noun.to_owned(),
        (_, "dependency") => "dependencies".to_owned(),
        _ => format!("{noun}s"),
    };
    format!("{n} {plural}")
}

fn hint(path: &str) -> String {
    format!(
        "ob validate {} lists the findings",
        text::hint_document(path)
    )
}

/// The recognised description's hint when the input declares no OBI version.
pub(crate) fn description_hint(input: &Loaded, argument: &str) -> Option<String> {
    use crate::kinds::DescriptionText;
    let text = match input.validation.document() {
        Some(doc) if declares_version(doc) => return None,
        Some(doc) => DescriptionText::Json(doc.value().view()),
        None => DescriptionText::Unparsed(&input.text),
    };
    let recognised = crate::installed_kinds::builtins().recognise(text)?;
    // --from takes no shortcut, so the address is not named by one here.
    let from = if crate::obi::is_url(argument) {
        text::hint_url(argument)
    } else {
        text::document_argument(argument)
    };
    Some(recognised.hint(&format!("ob source add '<obi>' '<key>' --from {from}")))
}

/// `error`, with [description_hint] where the input is a description.
fn described(error: Error, input: &Loaded, argument: &str) -> Error {
    match description_hint(input, argument) {
        Some(hint) => error.hint(hint),
        None => error,
    }
}

/// Whether a text declares a version, by §8.1's test: an object with exactly
/// one `openbindings` member, a string that is a SemVer version. One that
/// declares a version outside the 0.2 line was refused when it was read (R2).
fn declares_version(doc: &Document) -> bool {
    let Some(members) = doc.value().view().members() else {
        return false;
    };
    let mut declared = members.filter(|m| m.name.as_str().as_deref() == Some("openbindings"));
    match (declared.next(), declared.next()) {
        (Some(member), None) => member.value.as_str().is_some_and(|version| {
            openbindings::check_version(&version) != openbindings::VersionDecision::Malformed
        }),
        _ => false,
    }
}

/// The refusal of a document an edit or ob fmt would change though it
/// declares no OpenBindings version (§8.1): a package.json or tsconfig.json
/// is JSON, not an OBI, so ob writes no part into it and does not reformat
/// it (e2e2-newcomer). A draft that declares a version is changed under the
/// guard however many rules it breaks (R3). Text ob cannot parse is left to
/// the caller's "cannot read", which shows where the JSON breaks; JSON that
/// is not an object is input ob cannot read, as R3 says of every command
/// (exit 2). `argument` is the document as given; `consequence` ends the
/// sentence: `nothing was written`, `ob does not format it`.
pub(crate) fn require_version(input: &Loaded, argument: &str, consequence: &str) -> Result<()> {
    let Some(doc) = input.validation.document() else {
        return Ok(());
    };
    if doc.value().kind() != JsonKind::Object {
        return Err(unreadable_document(input, argument));
    }
    if declares_version(doc) {
        return Ok(());
    }
    // A member that is there but declares nothing: the finding of the rule
    // it breaks says why, OBI-03 for its value, OBI-01 for a repeat. An
    // absent member breaks OBI-03 (§8.1), so the text is non-conformant, and
    // the refusal carries that class's code (R7, STYLE S4).
    let shown = findings::shown(input);
    let at_member = |rule: &str| {
        shown.iter().find(move |s| {
            s.finding.rule == rule
                && s.place
                    .as_ref()
                    .and_then(|p| p.pointer.as_ref())
                    .and_then(|p| p.as_str())
                    == Some("/openbindings")
        })
    };
    let detail = at_member("OBI-03").or_else(|| at_member("OBI-01"));
    let mut problem = obi::Problem::new(
        Status::Refused,
        "ERR_DOCUMENT_NON_CONFORMANT",
        format!(
            "{} declares no OpenBindings version ({}), so {consequence}",
            text::name(&input.name),
            detail.map_or("OBI-03", |item| item.finding.rule)
        ),
    )
    .hint(format!(
        "an OBI declares its version, such as \"openbindings\": \"{}\"; ob init '<file>' writes a new one",
        openbindings::AUTHORING_VERSION
    ));
    problem.details = findings::first_prefer(input, &shown, detail);
    problem.hints.push(format!(
        "ob validate {} lists the findings",
        text::hint_document(argument)
    ));
    Err(problem.into())
}
fn readable<'a>(input: &'a Loaded, path: &str) -> Result<&'a Document> {
    if let Some(doc) = input.validation.document()
        && doc.value().view().kind() == JsonKind::Object
        // Missing native resources can leave OBI-01 incomplete even
        // when the admitted consumer has no encoding violations.
        && input.validation.report().rules["OBI-01"] != RuleStatus::Violated
    {
        return Ok(doc);
    }
    Err(unreadable_document(input, path))
}

fn unreadable_document(input: &Loaded, path: &str) -> Error {
    findings::unreadable(input, &text::hint_document(path)).into()
}
/// A new document: the version declaration, the name if given, and an
/// empty operations map. Every other field is written in the editor
/// (choice 69).
fn init(m: &ArgMatches, warnings: &Warnings) -> Result<Status> {
    let path = arg(m, "obi");
    local(CommandId::Init, path)?;
    let mut edits = Vec::new();
    if let Some(name) = m.get_one::<String>("name") {
        let value = JsonValue::string(name).map_err(|e| Error::usage(e.to_string()))?;
        edits.push(Edit::set(&["name"], value));
    }
    let doc = crate::document_limits::empty_document()
        .edit(&edits)
        .map_err(|e| Error::usage(e.to_string()))?;
    let validation = doc
        .validate()
        .map_err(|_| Error::usage("cannot create this document"))?;
    if validation.conformant().is_none() {
        return Err(Error::usage(
            "the supplied fields do not form a conformant document",
        ));
    }
    let bytes = layout::format(&doc, &Style::default())?;
    if path == "-" {
        crate::output::result(bytes, warnings)?;
    } else {
        storage::create(path, bytes.as_bytes(), m.get_flag("force"))?;
        crate::output::summary(
            &mut crate::output::stderr(),
            format_args!("wrote {}", text::name(path)),
        )?;
    }
    Ok(Status::Done)
}
