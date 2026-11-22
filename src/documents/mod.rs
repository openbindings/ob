//! Document command entry points and common diagnostics.
mod canonical;
mod edit;
mod fmt;
mod guard;
pub(crate) use guard::{Guard, schema_reference};

mod layout;
#[cfg(test)]
pub(crate) use layout::format;
pub(crate) use layout::{next_operation_field, next_root_field};
mod patch;
mod show;
mod write;
use crate::{
    error::{Error, Result},
    storage,
};
pub(crate) use write::{Splices, Style, write};

use crate::{
    command_id::CommandId,
    exit::Status,
    findings,
    obi::{self, Loaded},
    text,
};
use clap::ArgMatches;
use openbindings::{Document, Edit, Evidence, JsonKind, JsonValue};
use std::io::{self, Write};

fn finish(result: Result<Status>) -> io::Result<Status> {
    match result {
        Ok(status) => Ok(status),
        Err(Error::Command(status, message)) => {
            crate::output::diagnostic(&mut io::stderr().lock(), "error", message)?;
            Ok(status)
        }
        Err(Error::Output(error)) => Err(error),
    }
}
pub(crate) fn run(id: CommandId, m: &ArgMatches) -> io::Result<u8> {
    finish(match id {
        CommandId::Init => init(m),
        CommandId::Fmt => fmt::run(m),
        CommandId::Show => show::run(m),
        CommandId::Patch => patch::run(m),
        _ => unreachable!("document command dispatch"),
    })
    .map(Status::code)
}

fn arg<'a>(m: &'a ArgMatches, name: &str) -> &'a str {
    m.get_one::<String>(name)
        .expect("required or defaulted argument")
}
/// A URL where the command writes a document: bad arguments, with the
/// syntax hint every usage error gives (STYLE S4).
fn local(id: CommandId, path: &str) -> Result<()> {
    if obi::is_url(path) {
        let verb = match id {
            CommandId::Init => "write",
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
    let compact = text::compact(value.text());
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
    layout::fragment_in(value, role, column, false, "  ", "\n")
        .ok()
        .and_then(|laid| JsonValue::parse(laid).ok())
        .map_or_else(
            || crate::json::Json::Exact(value.to_owned()),
            crate::json::Json::Indented,
        )
}
/// The refusal of a new key that breaks the name grammar (OBI-04), with the
/// grammar, as every command that writes a key words it (STYLE S4).
pub(crate) fn bad_name(key: &str) -> Option<String> {
    (!openbindings::is_valid_name(key)).then(|| {
        format!(
            "{} breaks the name grammar (OBI-04); nothing was written\nhint: a key starts with an ASCII letter, digit or underscore, then uses only letters, digits, underscores, dots or hyphens",
            crate::json::quoted(key)
        )
    })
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

/// The refusal of a remove that other parts still name, one shape for every
/// part (STYLE S4): `<part> is still named by <n> <things>, so nothing was
/// written`, then a detail line for each, `<thing> <key> (at <pointer>)`.
/// The caller adds the hint for its next step.
pub(crate) fn still_named(part: &str, namers: &[(&str, usize)], details: &[String]) -> String {
    let counts: Vec<_> = namers
        .iter()
        .filter(|(_, n)| *n != 0)
        .map(|(noun, n)| count(*n, noun))
        .collect();
    let counts = match counts.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        _ => counts.concat(),
    };
    let mut message = format!("{part} is still named by {counts}, so nothing was written");
    for line in details {
        message.push_str("\n  ");
        message.push_str(line);
    }
    message
}

fn hint(path: &str) -> String {
    format!(
        "ob validate {} lists the findings",
        text::hint_document(path)
    )
}

/// Whether a text declares a version, by §8.1's test: an object with exactly
/// one `openbindings` member, a string that is a SemVer version. One that
/// declares a version outside the 0.2 line was refused when it was read (R2).
fn declares_version(doc: &Document) -> bool {
    let Some(members) = doc.value().view().members() else {
        return false;
    };
    let mut declared = members.filter(|m| m.name.as_str() == Some("openbindings"));
    match (declared.next(), declared.next()) {
        (Some(member), None) => member.value.as_str().is_some_and(|version| {
            openbindings::check_version(version) != openbindings::VersionDecision::Malformed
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
    let mut message = format!(
        "{} declares no OpenBindings version ({}), so {consequence} (ERR_DOCUMENT_NON_CONFORMANT)",
        text::visible(&input.name),
        detail.map_or("OBI-03", |item| item.finding.rule)
    );
    if let Some(item) = detail {
        message.push_str("\n  ");
        message.push_str(&item.line(&input.name));
    }
    message.push_str(&format!(
        "\nhint: an OBI declares its version, such as \"openbindings\": \"{}\"; ob init <file> writes a new one",
        openbindings::AUTHORING_VERSION
    ));
    Err(Error::refused(message))
}
fn readable<'a>(input: &'a Loaded, path: &str) -> Result<&'a Document> {
    if let Some(doc) = input.validation.document()
        && doc.value().view().kind() == JsonKind::Object
        && input.validation.report().evidence["OBI-01"] == Evidence::Met
    {
        return Ok(doc);
    }
    Err(unreadable_document(input, path))
}

fn unreadable_document(input: &Loaded, path: &str) -> Error {
    let mut message = format!("cannot read {} as an OpenBindings document", input.name);
    // A limit the text exceeds is one fact the SDK reports under every
    // rule: show each place and message once (e2e2-ci).
    let shown = findings::shown(input);
    let mut seen = Vec::new();
    for item in shown
        .iter()
        .filter(|item| {
            let fact = (item.place.as_ref().map(|p| p.offset), item.message.as_str());
            let new = !seen.contains(&fact);
            if new {
                seen.push(fact);
            }
            new
        })
        .take(3)
    {
        message.push_str("\n  ");
        message.push_str(&item.line(&input.name));
    }
    message.push_str(&format!("\nhint: {}", hint(path)));
    Error::usage(message)
}
fn init(m: &ArgMatches) -> Result<Status> {
    let path = arg(m, "obi");
    local(CommandId::Init, path)?;
    let mut edits = Vec::new();
    for (flag, field) in [
        ("name", "name"),
        ("interface-version", "version"),
        ("description", "description"),
    ] {
        if let Some(s) = m.get_one::<String>(flag) {
            if field == "version" && s.is_empty() {
                return Err(syntax(
                    CommandId::Init,
                    "--interface-version must not be empty",
                ));
            }
            let value = JsonValue::string(s).map_err(|e| Error::usage(e.to_string()))?;
            edits.push(Edit::set(&[field], value));
        }
    }
    let doc = Document::new()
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
    let bytes = layout::format(&doc)?;
    storage::create(path, bytes.as_bytes(), m.get_flag("force"))?;
    if path != "-" {
        crate::output::summary(&mut io::stderr().lock(), format_args!("wrote {path}"))?;
    }
    if arg(m, "format") == "json" {
        report(path, &doc)?;
    }
    Ok(Status::Done)
}

/// R5's edit report. RFC 6902 writes a whole document as an add at the root;
/// the patch is laid out as every edit report lays out its patch (S12-2).
fn report(path: &str, written: &Document) -> Result<()> {
    use crate::json::Json;
    // The value starts after `      "value": `, inside the patch's one operation.
    let value = report_value(written.value().view(), 15, true);
    let patch = Json::Array(vec![Json::Object(vec![
        ("op", Json::string("add")),
        ("path", Json::string("")),
        ("value", value),
    ])]);
    let report = crate::json::edit_report(path, true, true, patch, []);
    crate::json::write(&mut io::stdout().lock(), &report)?;
    Ok(())
}
