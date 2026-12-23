use super::*;
use crate::{
    json::{self, Json},
    output::{self, Tense},
};

pub(super) fn run(m: &ArgMatches, warnings: &Warnings) -> Result<Status> {
    let paths: Vec<_> = m
        .get_many::<String>("obi")
        .expect("one or more document arguments")
        .collect();
    // A URL is a bad argument, not a document fmt failed on: refuse it
    // before any document is formatted, as every usage error is refused. So
    // is a registered application.
    if let Some(path) = paths.iter().find(|path| obi::read_only(path)) {
        return Err(read_only_refusal(path, m.get_flag("canonical")));
    }
    // With --check, -q answers through the exit status alone: no list, diff,
    // report or hint, and an error's line and details (R11, STYLE S11).
    let quiet = m.get_flag("quiet");
    let mut report = (arg(m, "format") == "json" && !quiet).then(json::Documents::default);
    let shown = !quiet && report.is_none();
    let several = paths.len() > 1;
    let mut result = Status::Done;
    let mut listed = false;
    // What the run wrote, should standard output fail after it.
    let mut written = Vec::new();
    for path in paths {
        let done =
            storage::read(path).and_then(|loaded| one(path, loaded, several, m, shown, warnings));
        let status = match done {
            Ok(done) => {
                listed |= done.listed;
                if done.applied && path != "-" {
                    written.push(text::name(path));
                }
                if let Some(report) = &mut report {
                    let changed = done.changes.any();
                    let fields = vec![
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
                    ];
                    let entered = report.entry(Json::Object(fields), warnings);
                    entered.map_err(|e| output::after(e, output::written(&written)))?;
                }
                done.status
            }
            Err(Error::Output(e)) => return Err(output::after(e, output::written(&written)).into()),
            Err(failure) => {
                let failed = Failed::of(failure);
                let hints = if quiet { &[] } else { &failed.hints[..] };
                output::message(&mut output::stderr(), "error", &failed.text, &[], hints)?;
                if let Some(report) = &mut report {
                    let entered = report.entry(failed.json(path), warnings);
                    entered.map_err(|e| output::after(e, output::written(&written)))?;
                }
                failed.status
            }
        };
        result = result.and(status);
    }
    if let Some(report) = report {
        let finished = report.finish(warnings);
        finished.map_err(|e| output::after(e, output::written(&written)))?;
    }
    if listed && !quiet {
        // --check lists names; the change itself is one option away.
        let mut stderr = output::stderr();
        output::summary(&mut stderr, "formatting would change the listed documents")?;
        output::diagnostic(&mut stderr, "hint", "--dry-run shows each change")?;
    }
    Ok(result)
}

/// A document fmt could not format: its error's line with its details, its
/// hints, and the JSON entry's error.
struct Failed {
    status: Status,
    error: Json,
    text: String,
    hints: Vec<String>,
}
impl Failed {
    fn of(failure: Error) -> Self {
        match failure {
            Error::Problem(problem) => Self {
                status: problem.status,
                error: problem.json(),
                text: problem.text(),
                hints: problem.hints,
            },
            Error::Command(status, message) => {
                // The line, then its detail lines, indented, before any hint
                // (STYLE S2), each without its indent (section 5).
                let mut lines = message.lines();
                let line = lines.next().unwrap_or_default();
                let mut text = line.to_owned();
                let mut details = Vec::new();
                let mut hints = Vec::new();
                for line in lines {
                    if let Some(hint) = line.strip_prefix("hint: ") {
                        hints.push(hint.to_owned());
                    } else {
                        text.push('\n');
                        text.push_str(line);
                        details.push(Json::string(line.strip_prefix("  ").unwrap_or(line)));
                    }
                }
                Self {
                    status,
                    error: Json::Line(vec![
                        ("message", Json::string(line)),
                        ("details", Json::Array(details)),
                    ]),
                    text,
                    hints,
                }
            }
            Error::Output(_) => unreachable!("an output error ends the run"),
        }
    }
    fn json(&self, path: &str) -> Json {
        Json::Object(vec![
            ("document", Json::string(path)),
            ("error", self.error.clone()),
        ])
    }
}

/// What fmt did with one document.
struct Done {
    status: Status,
    changes: Changes,
    applied: bool,
    /// Whether --check listed the document in text.
    listed: bool,
}

fn read_only_refusal(path: &str, canonical: bool) -> Error {
    if canonical {
        // --canonical writes nothing, but reads a file as every fmt does;
        // ob show reads the document and gives it the bytes as stored.
        let url = text::public_url(path);
        let shown = if url == path {
            text::shell(path).into_owned()
        } else {
            "'<url>'".to_owned()
        };
        let what = if obi::is_url(path) {
            "a URL"
        } else {
            "a registered application"
        };
        return Error::usage(format!(
            "ob fmt --canonical reads a path or -, not {what}\nhint: ob show {shown} -F json | ob fmt --canonical -"
        ));
    }
    match local(CommandId::Fmt, path) {
        Err(error) => error,
        Ok(()) => unreachable!("a read-only document is not local"),
    }
}

/// Format the document read from `path`; `shown`, with the change as text, a
/// diff or a listed name.
fn one(
    path: &str,
    loaded: obi::Loaded,
    several: bool,
    m: &ArgMatches,
    shown: bool,
    warnings: &Warnings,
) -> Result<Done> {
    let writing = !m.get_flag("canonical") && !m.get_flag("check") && !m.get_flag("dry-run");
    let doc = loaded
        .validation
        .document()
        .ok_or_else(|| unreadable_document(&loaded, path))?;
    require_version(&loaded, path, "ob does not format it")?;
    if m.get_flag("canonical") {
        let rendered = canonical::render(doc.value(), &loaded)?;
        output::result(rendered, warnings)?;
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
    let bytes = doc.as_bytes();
    let before = std::str::from_utf8(&bytes).expect("admitted JSON is UTF-8");
    let changes = Changes::of(doc, before, &after)?;
    let changed = changes.any();
    let dry = m.get_flag("dry-run");
    let check = m.get_flag("check");
    let mut listed = changed && check && !dry && shown;
    // A reader that went away leaves the rest to check, so the exit status
    // is the whole run's answer, as with -F json.
    if listed {
        // One file a line, its name escaped as validate escapes it, so a
        // name holding a newline cannot read as two files (e2e2-ci); -F json
        // gives each name exactly.
        match writeln!(output::stdout(), "{}", text::name(&loaded.name)) {
            // Unread, so no hint speaks of the list.
            Err(error) if output::gone(&error) => listed = false,
            written => written?,
        }
    } else if writing && path == "-" {
        output::result(&after, warnings)?;
    } else if writing && changed {
        // Only if the file still holds what was read, as every edit
        // publishes: an editor's save made meanwhile is kept, and the
        // format refused (R5, STYLE S4).
        storage::replace(path, &loaded.text, after.as_bytes())?;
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
        output::summary(&mut output::stderr(), summary)?;
    }
    if changed && dry && shown {
        match storage::diff(&loaded.name, before, &after, warnings) {
            Err(Error::Output(error)) if output::gone(&error) => {}
            diffed => diffed?,
        }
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    const READ: &[u8] = b"{\n  \"operations\": {},\n  \"openbindings\": \"0.2.0\"\n}\n";
    const SAVED: &[u8] =
        b"{\n  \"operations\": {},\n  \"openbindings\": \"0.2.0\",\n  \"name\": \"Saved\"\n}\n";

    /// An editor saves the document while ob fmt formats what it read,
    /// in place or by renaming a new file over it, and takes no lock to
    /// do so. fmt refuses, as every edit refuses that race (STYLE S4),
    /// and the save survives (R5; e2e8-ci F1).
    #[test]
    fn a_save_made_while_fmt_runs_is_kept_and_the_format_refused() {
        let temp = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
        let file = temp.path().join("doc.obi.json");
        let path = file.to_str().unwrap();
        let mut command = crate::commands::root();
        let mut m = command
            .try_get_matches_from_mut(["ob", "fmt", path])
            .unwrap();
        let (_, m) = m.remove_subcommand().unwrap();
        for rename in [false, true] {
            fs::write(&file, READ).unwrap();
            let loaded = storage::read(path).unwrap();
            if rename {
                let new = temp.path().join("new");
                fs::write(&new, SAVED).unwrap();
                fs::rename(&new, &file).unwrap();
            } else {
                fs::write(&file, SAVED).unwrap();
            }
            let Err(failure) = one(path, loaded, false, &m, true, &Warnings::default()) else {
                panic!("fmt published over a save made while it ran");
            };
            let failed = Failed::of(failure);
            assert_eq!(failed.status, Status::Refused);
            assert_eq!(
                failed.text,
                format!(
                    "{path} changed after ob read it; nothing was written (ERR_DOCUMENT_CHANGED)"
                )
            );
            assert_eq!(
                failed.hints,
                ["run the same command again to start from the file as it is now"]
            );
            // The JSON entry carries the code apart (choice 76).
            let mut entry = Vec::new();
            json::write(&mut entry, &failed.json(path)).unwrap();
            let entry: serde_json::Value = serde_json::from_slice(&entry).unwrap();
            assert_eq!(
                entry["error"],
                serde_json::json!({
                    "code": "ERR_DOCUMENT_CHANGED",
                    "message": format!("{path} changed after ob read it; nothing was written"),
                    "details": [],
                })
            );
            assert_eq!(fs::read(&file).unwrap(), SAVED);
            assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);
        }
    }
}
