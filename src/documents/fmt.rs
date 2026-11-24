use super::*;
use crate::{
    json::{self, Json},
    output::{self, Tense},
};

pub(super) fn run(m: &ArgMatches) -> Result<Status> {
    let paths: Vec<_> = m
        .get_many::<String>("obi")
        .expect("one or more document arguments")
        .collect();
    // A URL is a bad argument, not a document fmt failed on: refuse it
    // before any document is formatted, as every usage error is refused.
    if let Some(url) = paths.iter().find(|path| obi::is_url(path)) {
        return Err(url_refusal(url, m.get_flag("canonical")));
    }
    let mut report = (arg(m, "format") == "json").then(json::Documents::default);
    let several = paths.len() > 1;
    let mut result = Status::Done;
    let mut listed = false;
    for path in paths {
        let status = match one(path, several, m, report.is_some()) {
            Ok(done) => {
                listed |= done.listed;
                if let Some(report) = &mut report {
                    let changed = done.changes.any();
                    report.entry(Json::Object(vec![
                        ("document", Json::string(path.as_str())),
                        (
                            "change",
                            Json::string(if changed { "changed" } else { "no-change" }),
                        ),
                        (
                            "formatChanges",
                            Json::Array(done.changes.tokens().map(Json::string).collect()),
                        ),
                        ("applied", Json::Bool(done.applied)),
                    ]))?;
                }
                done.status
            }
            Err(Error::Output(e)) => return Err(Error::Output(e)),
            Err(failure) => {
                // The JSON entry holds the error's sentence and, where it
                // has one, its code; the text, its whole error.
                let (status, code, message, printed) = match failure {
                    Error::Problem(problem) => {
                        let printed = problem.printed();
                        (problem.status, problem.code, problem.message, printed)
                    }
                    Error::Command(status, message) => {
                        let first = message.lines().next().unwrap_or_default().to_owned();
                        (status, "", first, message)
                    }
                    Error::Output(_) => unreachable!("an output error ends the run"),
                };
                crate::output::diagnostic(&mut io::stderr().lock(), "error", printed)?;
                if let Some(report) = &mut report {
                    let mut error = Vec::new();
                    if !code.is_empty() {
                        error.push(("code", Json::string(code)));
                    }
                    error.push(("message", Json::string(message)));
                    report.entry(Json::Object(vec![
                        ("document", Json::string(path.as_str())),
                        ("error", Json::Line(error)),
                    ]))?;
                }
                status
            }
        };
        result = result.and(status);
    }
    if let Some(report) = report {
        report.finish()?;
    }
    if listed {
        // --check lists names; the change itself is one option away.
        crate::output::diagnostic(
            &mut io::stderr().lock(),
            "hint",
            "--dry-run shows each change",
        )?;
    }
    Ok(result)
}

/// What fmt did with one document.
struct Done {
    status: Status,
    changes: Changes,
    applied: bool,
    /// Whether --check listed the document in text.
    listed: bool,
}

fn url_refusal(path: &str, canonical: bool) -> Error {
    if canonical {
        // --canonical writes nothing, but reads a file as every fmt does;
        // ob show reads the URL and gives it the bytes as stored.
        let url = text::public_url(path);
        let shown = if url == path {
            text::shell(path).into_owned()
        } else {
            "<url>".to_owned()
        };
        return Error::usage(format!(
            "ob fmt --canonical reads a path or -, not a URL\nhint: ob show {shown} -F json | ob fmt --canonical -"
        ));
    }
    match local(CommandId::Fmt, path) {
        Err(error) => error,
        Ok(()) => unreachable!("a URL is not local"),
    }
}

fn one(path: &str, several: bool, m: &ArgMatches, json: bool) -> Result<Done> {
    let writing = !m.get_flag("canonical") && !m.get_flag("check") && !m.get_flag("dry-run");
    let (loaded, _lock) = storage::read(path, writing)?;
    let doc = loaded
        .validation
        .document()
        .ok_or_else(|| unreadable_document(&loaded, path))?;
    require_version(&loaded, path, "ob does not format it")?;
    if m.get_flag("canonical") {
        let rendered = canonical::render(doc.value(), &loaded)?;
        io::stdout().lock().write_all(rendered.as_bytes())?;
        return Ok(Done {
            status: Status::Done,
            changes: Changes::default(),
            applied: false,
            listed: false,
        });
    }
    // A layout ob declines names its document, as each of several
    // documents' errors does (STYLE S2).
    let after = format(doc).map_err(|error| match error {
        Error::Command(status, cause) => Error::Command(
            status,
            format!("cannot format {}: {cause}", text::name(&loaded.name)),
        ),
        error => error,
    })?;
    let before = std::str::from_utf8(doc.as_bytes()).expect("admitted JSON is UTF-8");
    let changes = Changes::of(doc, before, &after)?;
    let changed = changes.any();
    let dry = m.get_flag("dry-run");
    let check = m.get_flag("check");
    let listed = changed && check && !dry && !json;
    if changed && dry && !json {
        storage::diff(&loaded.name, before, &after)?;
    } else if listed {
        // One file a line, its name escaped as validate escapes it, so a
        // name holding a newline cannot read as two files (e2e2-ci); -F json
        // gives each name exactly.
        writeln!(io::stdout().lock(), "{}", text::name(&loaded.name))?;
    } else if writing && (changed || path == "-") {
        storage::write(path, after.as_bytes(), true)?;
    }
    // Every edit says what it did, or with --dry-run what it would do, as
    // fmt does when it formats (R5, STYLE S7 and S10), the document named
    // last as an edit names its part, then what changed. --check is a
    // predicate: it answers by the files it lists.
    if !check {
        let name = text::name(&loaded.name);
        let summary = match (changed, several) {
            (true, _) => format!(
                "{} {name} ({})",
                Tense::of(dry).verb(output::FORMAT),
                changes.words()
            ),
            (false, true) => format!("no change to {name}"),
            (false, false) => "no change".to_owned(),
        };
        output::summary(&mut io::stderr().lock(), summary)?;
    }
    Ok(Done {
        status: if check && changed {
            Status::No
        } else {
            Status::Done
        },
        changes,
        applied: writing && changed,
        listed,
    })
}

/// What ob fmt changed in a document (choice 74): its field order when it
/// moved a member, its whitespace when it changed any byte outside the
/// members' order (indentation, line endings, where a line breaks). Laying
/// the document out with its members where they are tells the two apart.
#[derive(Default)]
struct Changes {
    field_order: bool,
    whitespace: bool,
}
impl Changes {
    fn of(doc: &Document, before: &str, after: &str) -> Result<Self> {
        if before == after {
            return Ok(Self::default());
        }
        let kept = layout::laid_out(doc, &Style::of(doc))?;
        Ok(Self {
            field_order: kept != after,
            whitespace: kept != before,
        })
    }
    fn any(&self) -> bool {
        self.field_order || self.whitespace
    }
    /// The summary's words: `field order`, `whitespace`, or both.
    fn words(&self) -> &'static str {
        match (self.field_order, self.whitespace) {
            (true, true) => "field order and whitespace",
            (true, false) => "field order",
            _ => "whitespace",
        }
    }
    /// The report's `formatChanges`: `field-order`, `whitespace`, both or
    /// neither.
    fn tokens(&self) -> impl Iterator<Item = &'static str> {
        [
            (self.field_order, "field-order"),
            (self.whitespace, "whitespace"),
        ]
        .into_iter()
        .filter_map(|(changed, token)| changed.then_some(token))
    }
}
