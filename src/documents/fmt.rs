use super::*;
use crate::json::{self, Json};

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
                    report.entry(Json::Object(vec![
                        ("document", Json::string(path.as_str())),
                        (
                            "change",
                            Json::string(if done.changed { "changed" } else { "no-change" }),
                        ),
                        ("applied", Json::Bool(done.applied)),
                    ]))?;
                }
                done.status
            }
            Err(Failure {
                error: Error::Output(e),
                ..
            }) => return Err(Error::Output(e)),
            Err(Failure {
                code,
                error: Error::Command(status, message),
            }) => {
                crate::output::diagnostic(&mut io::stderr().lock(), "error", &message)?;
                if let Some(report) = &mut report {
                    // The error line alone, without its detail and hint lines.
                    let first = message.lines().next().unwrap_or_default();
                    let mut error = Vec::new();
                    if let Some(code) = code {
                        error.push(("code", Json::string(code)));
                    }
                    error.push(("message", Json::string(without_code(first, code))));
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
    changed: bool,
    applied: bool,
    /// Whether --check listed the document in text.
    listed: bool,
}

/// Why one document was not formatted, with ob's code for the class where
/// it has one (the JSON report omits a code that does not apply).
struct Failure {
    code: Option<&'static str>,
    error: Error,
}

fn failing(code: Option<&'static str>) -> impl FnOnce(Error) -> Failure {
    move |error| Failure { code, error }
}

/// A message without the code its text ends with, which JSON gives apart.
fn without_code<'a>(message: &'a str, code: Option<&str>) -> &'a str {
    code.and_then(|code| message.strip_suffix(&format!(" ({code})")))
        .unwrap_or(message)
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

fn one(
    path: &str,
    several: bool,
    m: &ArgMatches,
    json: bool,
) -> std::result::Result<Done, Failure> {
    let writing = !m.get_flag("canonical") && !m.get_flag("check") && !m.get_flag("dry-run");
    let (loaded, _lock) = storage::read(path, writing).map_err(|error| {
        // Reading refuses only a version outside the 0.2 line (R2).
        let code = match &error {
            Error::Command(Status::Refused, _) => "ERR_UNSUPPORTED_VERSION",
            _ => "ERR_DOCUMENT_UNREADABLE",
        };
        Failure {
            code: Some(code),
            error,
        }
    })?;
    let doc = loaded
        .validation
        .document()
        .ok_or_else(|| unreadable_document(&loaded, path))
        .map_err(failing(Some("ERR_DOCUMENT_UNREADABLE")))?;
    require_version(&loaded, path, "ob does not format it").map_err(|error| {
        let code = match &error {
            Error::Command(Status::Refused, _) => "ERR_DOCUMENT_NON_CONFORMANT",
            _ => "ERR_DOCUMENT_UNREADABLE",
        };
        Failure {
            code: Some(code),
            error,
        }
    })?;
    if m.get_flag("canonical") {
        let rendered = canonical::render(doc.value(), &loaded).map_err(failing(None))?;
        io::stdout()
            .lock()
            .write_all(rendered.as_bytes())
            .map_err(|e| failing(None)(e.into()))?;
        return Ok(Done {
            status: Status::Done,
            changed: false,
            applied: false,
            listed: false,
        });
    }
    // A layout ob declines names its document, as each of several
    // documents' errors does (STYLE S2).
    let after = layout::format(doc)
        .map_err(|error| match error {
            Error::Command(status, cause) => Error::Command(
                status,
                format!("cannot format {}: {cause}", text::name(&loaded.name)),
            ),
            error => error,
        })
        .map_err(failing(None))?;
    let before = std::str::from_utf8(doc.as_bytes()).expect("admitted JSON is UTF-8");
    let changed = before != after;
    let dry = m.get_flag("dry-run");
    let check = m.get_flag("check");
    let listed = changed && check && !dry && !json;
    if changed && dry && !json {
        storage::diff(&loaded.name, before, &after).map_err(failing(None))?;
    } else if listed {
        // One file a line, its name escaped as validate escapes it, so a
        // name holding a newline cannot read as two files (e2e2-ci); -F json
        // gives each name exactly.
        writeln!(io::stdout().lock(), "{}", text::name(&loaded.name))
            .map_err(|e| failing(None)(e.into()))?;
    } else if writing && (changed || path == "-") {
        storage::write(path, after.as_bytes(), true).map_err(failing(None))?;
    }
    // Every edit says what it did, as fmt does when it formats (R5, STYLE
    // S7 and S10), the document named last as an edit names its part.
    // --check is a predicate: it answers by the files it lists.
    if !check && (!changed || !dry) {
        let name = text::name(&loaded.name);
        let summary = match (changed, several) {
            (true, _) => format!("formatted {name}"),
            (false, true) => format!("no change to {name}"),
            (false, false) => "no change".to_owned(),
        };
        crate::output::summary(&mut io::stderr().lock(), summary)
            .map_err(|e| failing(None)(e.into()))?;
    }
    Ok(Done {
        status: if check && changed {
            Status::No
        } else {
            Status::Done
        },
        changed,
        applied: writing && changed,
        listed,
    })
}
