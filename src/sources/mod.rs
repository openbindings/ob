//! Source commands own document editing policy. Only add and pull execute under a kind.
mod add;
mod context;
mod document;
mod edit;
mod from;
mod prompt;
mod pull;
mod refresh;
use crate::kinds::{FindingExplanation, SourceFinding, SourceHints};

use crate::{
    command_id::CommandId,
    exit::Status,
    findings,
    json::{self, Json},
    kinds::{Provider, Registry},
    obi::{self, Loaded},
    output::{Warning, Warnings},
    text::{self, hint_document},
};
use clap::ArgMatches;
use openbindings::{Conformance, Document, JsonRef, JsonValue, RuleStatus};
use openbindings_kind_description::{
    CancellationToken, DescribeKindRequest, KindDescription, KindDescriptorExt, KindError,
    KindSummary,
};
use std::io::{self, Write};

/// Quoting alone cannot keep a leading hyphen from being read as a flag.
fn prefix_option(prefix: &str) -> String {
    if prefix.starts_with('-') {
        format!(" {}", text::shell(&format!("--prefix={prefix}")))
    } else {
        format!(" --prefix {}", text::shell(prefix))
    }
}

type Result<T> = std::result::Result<T, Error>;

/// The hint that names the kinds this ob supports (STYLE S6).
const SHOWS_KINDS: &str = "ob kind shows the kinds this ob supports, and for what";
/// The hint for support ob could not establish (STYLE S4).
const SHOWS_REGISTRATIONS: &str = "ob provider list shows the registrations";

/// The commands available to a kind explaining a source finding.
pub(crate) struct SourceCommands<'a> {
    document: &'a str,
    key: &'a str,
    attempt: Option<&'a ArgMatches>,
    prior: &'a [Warning],
    file_options: Option<&'a dyn Fn() -> &'static str>,
    keep_context: Option<&'a openbindings_context::Context>,
}

pub(crate) fn source_repair_hint(
    remedy: &crate::kinds::BindingRemedy,
    doc: &str,
    key: &str,
    location: Option<&str>,
) -> String {
    let step = if remedy.kind == "resource" {
        "supply the missing resource or obtain a bundled description"
    } else {
        "correct the source description"
    };
    let replace = SourceCommands::new(doc, key).replace_from_file(location);
    format!("{step}, then replace the source with {replace}")
}
impl<'a> SourceCommands<'a> {
    pub(crate) fn new(document: &'a str, key: &'a str) -> Self {
        Self {
            document,
            key,
            attempt: None,
            prior: &[],
            file_options: None,
            keep_context: None,
        }
    }
    fn add_command(&self, options: &str, file_options: &str) -> String {
        format!(
            "ob source add {} {}{options}{file_options}",
            hint_document(self.document),
            text::shell(self.key)
        )
    }
    /// A location whose query messages hide prints as the placeholder `'<url>'`.
    fn replace_from_file(&self, location: Option<&str>) -> String {
        let location = location
            .map(|url| format!(" --location {}", text::hint_url(url)))
            .unwrap_or_default();
        self.add_command(&format!(" --from FILE{location} --replace"), "")
    }
}
impl SourceHints for SourceCommands<'_> {
    fn source(&self) -> &str {
        self.key
    }
    fn show_source(&self) -> Option<String> {
        (self.document != "-" && self.attempt.is_none()).then(|| {
            let part = format!("sources/{}", self.key);
            format!(
                "ob show {} {}",
                hint_document(self.document),
                text::shell(&part)
            )
        })
    }
    fn check(&self) -> String {
        check_source_hint(self.document, self.key)
    }
    fn add(&self, options: &str) -> String {
        // Pull uses the original add command to look up an ingestion warning.
        // With no prior warning there is no file hint to reconstruct.
        let file_options = self
            .file_options
            .filter(|_| !self.prior.is_empty())
            .map_or("", |options| options());
        self.add_command(options, file_options)
    }
    fn readd(&self, options: &str) -> String {
        let file_options = self.file_options.map_or("", |options| options());
        readd_command(
            &self.add_command(options, file_options),
            "",
            self.keep_context.is_some(),
        )
    }
    fn readd_note(&self) -> &'static str {
        readd_note(self.keep_context.is_some())
    }
    fn retry_add(&self, options: &str) -> String {
        match self.attempt {
            Some(m) => add::retry(m, options),
            None => self.add(&format!("{options} --replace")),
        }
    }
    fn pull(&self, options: &str) -> String {
        let document = if obi::read_only(self.document) {
            "-"
        } else {
            self.document
        };
        format!(
            "ob source pull {} {}{options}",
            hint_document(document),
            text::shell(self.key)
        )
    }
    fn set_context(&self) -> String {
        let command = context::set_command(self.document, self.key, None, "-");
        if let Some(name) = context::preview_profile() {
            let replaced = self
                .keep_context
                .map(|stored| {
                    format!(
                        ". Saving {}",
                        context::replacement_note(stored.value().value().view())
                    )
                })
                .unwrap_or_default();
            return format!("OB_PROFILE set to {name}. Preview with {command}{replaced}");
        }
        if let Some(stored) = self.keep_context {
            format!(
                "{command} {}",
                context::replacement_note(stored.value().value().view())
            )
        } else {
            command
        }
    }
    fn prior_details(&self, hint: &str) -> &[String] {
        self.prior
            .iter()
            .find_map(|w| w.details_for_hint(hint))
            .unwrap_or_default()
    }
}

pub(crate) fn readd_command(add: &str, options: &str, keep_context: bool) -> String {
    let keep = if keep_context { " --keep-context" } else { "" };
    format!("{add}{options}{keep}")
}

pub(crate) fn readd_note(keep_context: bool) -> &'static str {
    if keep_context {
        "\n    --keep-context carries the stored context to the new source entry. Replacing the entry without it removes the record unless you confirm keeping it at a terminal."
    } else {
        ""
    }
}

pub(crate) fn check_source_hint(document: &str, source: &str) -> String {
    format!(
        "{} shows proposals and unmatched bindings",
        source_check_command(document, source)
    )
}

pub(crate) fn source_check_command(document: &str, source: &str) -> String {
    let (local, document) = if obi::read_only(document) {
        ("with a local copy, ", "-")
    } else {
        ("", document)
    };
    format!(
        "{local}ob source pull {} {} --check",
        hint_document(document),
        text::shell(source)
    )
}

#[derive(Clone, Debug)]
struct Error {
    status: Status,
    /// The failure's code, an interface's, a kind's or ob's, which the
    /// error line ends with (R7); empty for a failure that has none.
    code: String,
    message: String,
    /// Detail lines under the error line (STYLE S2).
    details: Vec<String>,
    hints: Vec<String>,
    unread: Option<Box<obi::ReadFailure>>,
}
impl From<crate::values::Unread> for Error {
    fn from(unread: crate::values::Unread) -> Self {
        let mut error = Self::usage(unread.message);
        error.hints.extend(unread.hint);
        error
    }
}

impl Error {
    fn new(status: Status, message: impl Into<String>) -> Self {
        Self {
            status,
            code: String::new(),
            message: message.into(),
            details: vec![],
            hints: vec![],
            unread: None,
        }
    }
    /// The failure's code, from the kind, the interface or ob's class.
    fn coded(mut self, code: impl Into<String>) -> Self {
        self.code = code.into();
        self
    }
    fn detail(mut self, detail: impl Into<String>) -> Self {
        self.details.push(detail.into());
        self
    }
    /// The error line and its detail lines (STYLE S2, S4).
    fn text(&self) -> String {
        let mut text = crate::output::error_line(&self.message, &self.code);
        for detail in &self.details {
            text.push_str("\n  ");
            text.push_str(detail);
        }
        text
    }
    fn usage(message: impl Into<String>) -> Self {
        Self::new(Status::Trouble, message)
    }
    fn refuse(message: impl Into<String>) -> Self {
        Self::new(Status::Refused, message)
    }
    fn cancelled(provider: &str, task: &str) -> Self {
        Self::new(
            Status::Cancelled,
            format!("{} cancelled {task}", text::visible(provider)),
        )
        .hint("run the command again when the provider is ready")
    }
    fn hint(mut self, hint: impl Into<String>) -> Self {
        self.hints.push(hint.into());
        self
    }

    fn write_report(
        &self,
        err: &mut impl Write,
        source: Option<&str>,
        quiet: bool,
        may_have_taken_effect: bool,
    ) -> io::Result<()> {
        let code = if self.code.is_empty() {
            match self.status {
                Status::Trouble => "ERR_USAGE",
                Status::Refused => "ERR_REFUSED",
                Status::Cancelled => "ERR_CANCELLED",
                _ => "ERR_SOURCE_FAILED",
            }
        } else {
            &self.code
        };
        // The shared document guard supplies some errors already laid out for
        // text. Keep those detail and hint lines in their own report members.
        let mut lines = self.message.split('\n');
        let mut message = lines.next().unwrap_or_default().to_owned();
        let mut details = Vec::new();
        let mut hints = Vec::<String>::new();
        let mut in_hint = false;
        for line in lines {
            if let Some(hint) = line.strip_prefix("hint: ") {
                hints.push(hint.to_owned());
                in_hint = true;
                continue;
            }
            if in_hint && line.starts_with("    ") {
                let hint = hints.last_mut().expect("a continued hint");
                hint.push('\n');
                hint.push_str(line);
                continue;
            }
            in_hint = false;
            if let Some(detail) = line.strip_prefix("  ") {
                details.push(detail);
            } else {
                message.push('\n');
                message.push_str(line);
            }
        }
        details.extend(self.details.iter().map(String::as_str));
        hints.extend_from_slice(&self.hints);
        let mut fields = vec![
            ("formatVersion", Json::Number(1)),
            ("code", Json::string(code)),
            ("message", Json::string(message)),
            ("mayHaveTakenEffect", Json::Bool(may_have_taken_effect)),
        ];
        if let Some(key) = source {
            fields.push(("source", Json::string(key)));
        }
        if !details.is_empty() {
            fields.push(("details", strings(details)));
        }
        fields.push(("hints", strings(&hints)));
        if let Some(unread) = &self.unread {
            fields.extend(unread.fields());
        }
        if !quiet {
            for hint in hints {
                crate::output::diagnostic(err, "hint", hint)?;
            }
        }
        writeln!(err, "{}", Json::Object(fields).compact())
    }
}
impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Self::usage(obi::reason(&e))
    }
}
impl From<crate::service::Error> for Error {
    fn from(e: crate::service::Error) -> Self {
        let status = match e.status {
            3 => Status::Refused,
            4 => Status::NoVerdict,
            130 => Status::Cancelled,
            _ => Status::Trouble,
        };
        Self {
            status,
            code: e.code,
            message: e.message,
            details: e.details,
            hints: e.hints,
            unread: None,
        }
    }
}
impl From<obi::Problem> for Error {
    fn from(p: obi::Problem) -> Self {
        Self {
            status: p.status,
            code: p.code.to_owned(),
            message: p.message,
            details: p.details,
            hints: p.hints,
            unread: p.unread,
        }
    }
}
impl From<crate::error::Error> for Error {
    fn from(error: crate::error::Error) -> Self {
        match error {
            crate::error::Error::Command(status, message) => Self::new(status, message),
            crate::error::Error::Problem(problem) => problem.into(),
            crate::error::Error::Output(e) => e.into(),
        }
    }
}
impl From<Error> for crate::error::Error {
    fn from(e: Error) -> Self {
        let mut message = e.text();
        for hint in e.hints {
            message.push_str("\nhint: ");
            message.push_str(&hint);
        }
        Self::Command(e.status, message)
    }
}

/// What a command prints, kept in the order it was written, so a terminal
/// shows standard output and standard error interleaved as if each line had
/// been written directly. Standard output is withheld when the command fails.
#[derive(Default)]
pub(crate) struct Output {
    written: Vec<Chunk>,
    committed: bool,
    /// What the command did all the same, should standard output fail
    /// (STYLE S4).
    done: Option<String>,
}
enum Chunk {
    Text(Fd, Vec<u8>),
    Diff {
        name: String,
        before: Document,
        after: Document,
    },
    Warnings,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Fd {
    Out,
    Err,
    /// Standard error's warnings, which a failed standard output leaves.
    Warnings,
}
pub(crate) struct Stream<'a>(&'a mut Output, Fd);
impl Write for Stream<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        match self.0.written.last_mut() {
            Some(Chunk::Text(fd, chunk)) if *fd == self.1 => chunk.extend_from_slice(bytes),
            _ => self.0.written.push(Chunk::Text(self.1, bytes.to_vec())),
        }
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
impl Output {
    pub(crate) fn out(&mut self) -> Stream<'_> {
        Stream(self, Fd::Out)
    }
    pub(crate) fn err(&mut self) -> Stream<'_> {
        Stream(self, Fd::Err)
    }
    fn warnings(&mut self) -> Stream<'_> {
        Stream(self, Fd::Warnings)
    }
    fn discard_out(&mut self) {
        self.written
            .retain(|chunk| !matches!(chunk, Chunk::Text(Fd::Out, _) | Chunk::Diff { .. }));
    }
    /// What was written to standard output, and what to standard error,
    /// each in its own order.
    fn split(self) -> (Output, Output) {
        let (out, err) = self
            .written
            .into_iter()
            .partition(|chunk| matches!(chunk, Chunk::Text(Fd::Out, _) | Chunk::Diff { .. }));
        (
            Output {
                written: out,
                committed: self.committed,
                done: self.done,
            },
            Output {
                written: err,
                ..Output::default()
            },
        )
    }
    fn append(&mut self, other: Output) {
        self.committed |= other.committed;
        self.done = other.done.or(self.done.take());
        self.written.extend(other.written);
    }
    fn append_edit(&mut self, rendered: Output, edit: Output, m: &ArgMatches) {
        if flag(m, "dry-run") && one(m, "format") == "text" {
            self.append(rendered);
            self.append(edit);
        } else {
            let (out, err) = edit.split();
            self.append(out);
            self.append(rendered);
            self.append(err);
        }
    }
    fn diff(&mut self, name: String, before: Document, after: Document) {
        self.written.push(Chunk::Diff {
            name,
            before,
            after,
        });
    }
    fn defer_warnings(&mut self) {
        self.written.push(Chunk::Warnings);
    }
    /// Write everything in order, flushing at each change of descriptor,
    /// until standard output fails: then only the warnings, as a command
    /// that writes directly prints them.
    pub(crate) fn emit(
        self,
        out: &mut impl Write,
        err: &mut impl Write,
        warnings: &Warnings,
    ) -> io::Result<()> {
        let mut shown = Ok(());
        for chunk in self.written {
            match chunk {
                Chunk::Text(fd, bytes) if fd == Fd::Warnings || fd == Fd::Err && shown.is_ok() => {
                    err.write_all(&bytes)?;
                    err.flush()?;
                }
                Chunk::Text(Fd::Out, bytes) if shown.is_ok() => {
                    shown = out.write_all(&bytes).and_then(|()| out.flush());
                }
                Chunk::Diff {
                    name,
                    before,
                    after,
                } if shown.is_ok() => {
                    let (old, new) = (before.as_bytes(), after.as_bytes());
                    let before = std::str::from_utf8(&old).expect("admitted JSON is UTF-8");
                    let after = std::str::from_utf8(&new).expect("admitted JSON is UTF-8");
                    shown = crate::storage::diff_to(out, &name, before, after, warnings)
                        .and_then(|()| out.flush());
                }
                Chunk::Warnings => {
                    warnings.print(err)?;
                    err.flush()?;
                }
                _ => {}
            }
            if shown
                .as_ref()
                .is_err_and(|e| e.kind() == io::ErrorKind::BrokenPipe)
            {
                return shown;
            }
        }
        shown.map_err(|e| crate::output::after(e, self.done))
    }
}
pub(crate) fn handles(id: CommandId) -> bool {
    use CommandId::*;
    matches!(id, SourceAdd | SourcePull)
}

/// What gives the installed kinds once the document is read: for the
/// kinds named, or every kind when given none.
pub(crate) type Installed<'a> =
    &'a dyn Fn(Option<&[String]>) -> std::result::Result<Registry, crate::obi::Problem>;

pub(crate) fn usage(
    usage: crate::syntax::Usage,
    quiet: bool,
    matches: Option<&ArgMatches>,
) -> io::Result<u8> {
    let mut error = Error::usage(usage.message);
    error.hints.extend(usage.hint);
    error.write_report(
        &mut crate::output::stderr(),
        matches.and_then(report_source),
        quiet,
        false,
    )?;
    Ok(error.status.code())
}

fn report_source(m: &ArgMatches) -> Option<&str> {
    match many(m, "key").as_slice() {
        [key] => Some(*key),
        _ => None,
    }
}

pub(crate) fn run(id: CommandId, m: &ArgMatches, warnings: &Warnings) -> io::Result<u8> {
    let mut output = Output::default();
    // Asked once the document is read, only the delegates that could decide
    // which provider serves the kinds the command consults are asked.
    let installed = |kinds: Option<&[String]>| {
        // ob source add --pull pulls through the provider ob source pull
        // would use, so both rank providers for the pull job.
        let pulls = id == CommandId::SourcePull || (id == CommandId::SourceAdd && flag(m, "pull"));
        let job = pulls.then_some("pull");
        match kinds {
            Some(kinds) => crate::installed_kinds::registry_for_kinds(job, kinds, warnings),
            None if pulls => crate::installed_kinds::registry_for("pull", warnings),
            None => crate::installed_kinds::registry(warnings),
        }
    };
    let status = execute(id, m, &installed, &mut output, warnings);
    let committed = output.committed;
    // A reader that went away leaves the answer, such as --check's.
    let emitted = output.emit(
        &mut crate::output::stdout(),
        &mut crate::output::stderr(),
        warnings,
    );
    if let Err(err) = crate::output::unless_gone(emitted) {
        if one(m, "format") != "json" {
            return Err(err);
        }
        let mut stderr = crate::output::stderr();
        warnings.print(&mut stderr)?;
        let error = Error::from(err)
            .coded("ERR_OUTPUT")
            .hint("give standard output a writable destination");
        error.write_report(&mut stderr, report_source(m), flag(m, "quiet"), committed)?;
        return Ok(error.status.code());
    }
    Ok(status.code())
}

pub(crate) fn execute(
    id: CommandId,
    m: &ArgMatches,
    installed: Installed<'_>,
    io: &mut Output,
    warnings: &Warnings,
) -> Status {
    match dispatch(id, m, installed, io, warnings) {
        Ok(s) => s,
        Err(e) => {
            io.discard_out();
            // -q keeps the error line, which is no answer, and its details,
            // and no hint, as validate's does (STYLE S11).
            let hints = if flag(m, "quiet") { &[] } else { &e.hints[..] };
            if one(m, "format") == "json" {
                io.defer_warnings();
                let committed = io.committed;
                let _ =
                    e.write_report(&mut io.err(), report_source(m), flag(m, "quiet"), committed);
            } else {
                let _ = crate::output::message(&mut io.err(), "error", e.text(), &[], hints);
            }
            e.status
        }
    }
}

// source add can repair an invalid document. Without a proof, check
// authored native positions only. Schema and opaque data refs are unrelated.
fn has_reference_site(root: JsonRef<'_>) -> bool {
    ["sources", "bindings", "dependencies", "operations"]
        .iter()
        .any(|map| {
            entries(root, map).any(|(_, entry)| {
                entry.get("$ref").is_some()
                    || (*map == "operations"
                        && entries(entry, "examples")
                            .any(|(_, example)| example.get("$ref").is_some()))
            })
        })
}

fn require_by_value(references: bool) -> Result<()> {
    if references {
        return Err(crate::native::unsupported(
            "source commands cannot assign edits across native references. No provider was asked and nothing was written.".into(),
        )
        .hint("replace each $ref that stands for a source, binding, dependency, operation or example with what it names. References to schemas can stay".into())
        .into());
    }
    Ok(())
}

fn dispatch(
    id: CommandId,
    m: &ArgMatches,
    installed: Installed<'_>,
    io: &mut Output,
    warnings: &Warnings,
) -> Result<Status> {
    use CommandId::*;
    let arg = one(m, "obi");
    // A URL is refused in the sentence every command that
    // changes a document gives it (STYLE S4).
    if obi::read_only(arg) {
        return Err(Error::usage("the document to change must be a path or -").hint(syntax(id)));
    }
    let loaded = if crate::native::enabled(m) {
        let (proof, _) = crate::native::proof(m, arg, false)?;
        require_by_value(proof.uses_native_references())?;
        // Feed the existing by-value edit guards exactly the admitted bytes.
        obi::Versioned::from_bytes(proof.as_bytes().to_vec()).loaded(arg)
    } else {
        document::read(arg)
    }
    .map_err(|mut problem| {
        if id == SourceAdd
            && problem
                .unread
                .as_ref()
                .is_some_and(|read| read.reason == obi::Unread::NotFound && read.status.is_none())
            && let Some(parent) = std::path::Path::new(arg).parent()
        {
            problem.hints.clear();
            if parent.as_os_str().is_empty() || parent.is_dir() {
                return problem.hint(format!(
                    "ob init {} starts one; then run this command again",
                    hint_document(arg)
                ));
            }
            if matches!(parent.try_exists(), Ok(false)) {
                problem.message = format!(
                    "directory {} does not exist",
                    text::visible(&parent.to_string_lossy())
                );
                return problem
                    .hint("create the directory before initializing the document".into());
            }
        }
        problem
    })?;
    if !crate::native::enabled(m) {
        if let Some(proof) = loaded.validation.conformant() {
            require_by_value(proof.uses_native_references())?;
        } else if id == SourceAdd
            && let Some(doc) = loaded.validation.document()
        {
            require_by_value(has_reference_site(doc.value().view()))?;
        }
    }
    if id == SourcePull
        && !crate::native::enabled(m)
        && let Some(refusal) = unpulled(&loaded, arg)
    {
        return Err(refusal);
    }
    let doc = readable(&loaded, arg)?;
    // source add consults the kind it names, or offers every kind at a
    // terminal; pull consults the kinds of the sources it pulls.
    let kinds = match id {
        SourceAdd => self::arg(m, "kind").map(|kind| vec![kind.to_owned()]),
        _ => {
            let keys = many(m, "key");
            Some(crate::installed_kinds::kinds_of(doc.value().view(), &keys))
        }
    };
    let registry = || installed(kinds.as_deref()).map_err(Error::from);
    match id {
        // The kind a description --from gives selects is known only once it
        // is read, after the key is checked.
        SourceAdd => add::run(&loaded, doc, m, installed, io, warnings),
        SourcePull => pull::run(&loaded, doc, m, &registry()?, io, warnings),
        _ => Err(Error::usage("unknown source command")),
    }
}
fn readable<'a>(loaded: &'a Loaded, arg: &str) -> Result<&'a Document> {
    if let Some(doc) = loaded.validation.document()
        && doc.value().view().members().is_some()
        && loaded.validation.report().rules.get("OBI-01") == Some(&RuleStatus::Met)
    {
        return Ok(doc);
    }
    Err(findings::unreadable(loaded, &hint_document(arg)).into())
}
/// The usage hint every source command's command-line errors end with.
fn syntax(id: CommandId) -> String {
    let name = match id {
        CommandId::SourceAdd => "add",
        _ => "pull",
    };
    format!("ob source {name} --help shows the syntax")
}
/// The refusal to pull the sources of a document that does not conform,
/// `arg` as given: ob source pull's, and ob source add --pull's.
fn unpulled(loaded: &Loaded, arg: &str) -> Option<Error> {
    let reason = diagnosis(loaded)?;
    let hint = format!("ob validate {} lists the findings", hint_document(arg));
    let code = if loaded.validation.report().conclusion == Conformance::Undetermined {
        "ERR_DOCUMENT_UNDETERMINED"
    } else {
        "ERR_DOCUMENT_NON_CONFORMANT"
    };
    let mut error = Error::refuse(format!("{reason}, so its sources cannot be pulled"))
        .coded(code)
        .hint(hint);
    error.details = crate::findings::first(loaded);
    error.hints.extend(loaded.limit_hint());
    Some(error)
}
fn diagnosis(loaded: &Loaded) -> Option<String> {
    let report = loaded.validation.report();
    let label = match report.conclusion {
        Conformance::Conformant => return None,
        Conformance::NonConformant => "non-conformant",
        Conformance::Undetermined => "undetermined",
    };
    let rules = report
        .rules
        .iter()
        .filter(|(_, e)| matches!(e, RuleStatus::Violated | RuleStatus::Inconclusive))
        .map(|(r, _)| *r)
        .collect::<Vec<_>>()
        .join(", ");
    Some(format!(
        "{} is {label} ({rules})",
        text::visible(&loaded.name)
    ))
}
fn arg<'a>(m: &'a ArgMatches, k: &str) -> Option<&'a str> {
    m.try_get_one::<String>(k)
        .ok()
        .flatten()
        .map(String::as_str)
}
fn one<'a>(m: &'a ArgMatches, k: &str) -> &'a str {
    arg(m, k).unwrap_or_default()
}
fn flag(m: &ArgMatches, k: &str) -> bool {
    m.try_get_one::<bool>(k).ok().flatten() == Some(&true)
}
fn preview(m: &ArgMatches) -> bool {
    flag(m, "dry-run") || flag(m, "check")
}
/// The values of `k`, none when the command has no such option: ob source
/// add --pull reads its options as ob source pull does.
fn many<'a>(m: &'a ArgMatches, k: &str) -> Vec<&'a str> {
    m.try_get_many::<String>(k)
        .ok()
        .flatten()
        .into_iter()
        .flatten()
        .map(String::as_str)
        .collect()
}
fn string(v: &str) -> Result<JsonValue> {
    JsonValue::string(v).map_err(|e| Error::usage(e.to_string()))
}
fn entries<'a>(root: JsonRef<'a>, map: &str) -> impl Iterator<Item = (&'a str, JsonRef<'a>)> {
    root.get(map)
        .and_then(JsonRef::members)
        .into_iter()
        .flatten()
        .filter_map(|m| match m.name.as_str()? {
            std::borrow::Cow::Borrowed(name) => Some((name, m.value)),
            // A member name has no byte backing, so its text is borrowed.
            std::borrow::Cow::Owned(_) => unreachable!("a member name is never byte-backed"),
        })
}
fn names<'a>(doc: &'a Document, map: &str, field: &str, value: &str) -> Vec<&'a str> {
    entries(doc.value().view(), map)
        .filter(|(_, v)| v.get(field).and_then(JsonRef::as_str).as_deref() == Some(value))
        .map(|(k, _)| k)
        .collect()
}
fn entry<'a>(doc: &'a Document, m: &ArgMatches, key: &str) -> Result<JsonRef<'a>> {
    doc.value()
        .get("sources")
        .and_then(|v| v.get(key))
        .ok_or_else(|| {
            let name = text::visible(obi::name(one(m, "obi")));
            let message = format!("no source named {} in {name}", json::quoted(key));
            // --apply takes an entry only after =, so one typed as the next
            // word may have been mistaken for an absent source key.
            let entry = key
                .split_once('/')
                .is_some_and(|(map, _)| matches!(map, "bindings" | "schemas" | "sources"));
            if entry && many(m, "apply").contains(&"") {
                let option = format!("--apply={key}");
                return Error::usage(message)
                    .hint(format!("did you mean {}?", text::shell(&option)));
            }
            let keys: Vec<_> = entries(doc.value().view(), "sources")
                .map(|(k, _)| k)
                .collect();
            let list = format!("ob show {}", hint_document(one(m, "obi")));
            let there = crate::names::There {
                holder: "it",
                noun: ("source", "sources"),
                names: &keys,
                list: Some(list),
            };
            unknown(&message, key, &there)
        })
}
/// A name that identifies nothing, in the form every such name takes
/// (crate::names): a did-you-mean when one name there is close; otherwise
/// how many there are and each of them.
fn unknown(message: &str, name: &str, there: &crate::names::There<'_>) -> Error {
    unnamed(crate::names::unknown(
        message,
        name,
        there.names.iter().copied(),
        there,
    ))
}
/// The error crate::names composed, its hint apart from the error's lines,
/// as every error keeps them.
fn unnamed(composed: String) -> Error {
    match composed.split_once("\nhint: ") {
        Some((message, hint)) => Error::usage(message).hint(hint),
        None => Error::usage(composed),
    }
}
fn segment(s: &str) -> String {
    s.replace('~', "~0").replace('/', "~1")
}
fn label(map: &str, key: &str) -> String {
    format!("/{map}/{}", segment(key))
}
fn strings<I: IntoIterator<Item = impl AsRef<str>>>(items: I) -> Json {
    Json::Array(
        items
            .into_iter()
            .map(|s| Json::string(s.as_ref()))
            .collect(),
    )
}
/// A provider's operational failure of its `op` call, after ob's sentence
/// `message` (S4). A built-in kind's: its own reason, which kinds keep
/// fixed and free of credentials, then its code. A delegate's: the failure
/// as the binding carrying the call reported it, with the registration to
/// look at, as for a kind a delegate could not describe, unless the delegate
/// itself answered with an error, or that the delegate could not be asked
/// ([unasked]). What the kind reads is the next step.
fn failed(message: String, error: &io::Error, provider: &Provider, op: &'static str) -> Error {
    if let Some(error) = unasked(error, provider) {
        return error;
    }
    if let Some(cause) = crate::install::bridge::call_failed(op, error) {
        let id = provider.origin();
        let mut failed = Error::usage(format!(
            "{message} through provider {}: {cause}",
            text::visible(id),
        ));
        failed.details = crate::install::bridge::answer_details(error);
        let step = if failed.details.is_empty() {
            "check the service before you retry the command"
        } else {
            "correct the operation's answer"
        };
        return failed.hint(crate::install::bridge::owner_step(id, step));
    }
    let reason = error.to_string();
    let message = if reason.trim().is_empty() {
        message
    } else {
        format!("{message}: {}", text::visible(&reason))
    };
    let kind = provider.kind();
    let code = crate::kinds::kind_code(error).unwrap_or_default();
    Error::usage(message).coded(code).hint(format!(
        "ob kind {} shows what the kind reads. Correct the source data or contact its publisher",
        text::shell(kind)
    ))
}
/// The refusal when ob could not ask a delegate for its `op`, because the
/// kind carrying the call asked for context, which ob never sends a
/// delegate; None when `error` is another failure.
fn unasked(error: &io::Error, provider: &Provider) -> Option<Error> {
    use crate::install::bridge;
    let id = provider.origin();
    if let Some(why) = error
        .get_ref()
        .and_then(|cause| cause.downcast_ref::<bridge::ExcludedCheck>())
    {
        return Some(Error::refuse(why.to_string()).hint(bridge::owner_step(
            id,
            "check the provider's input schema before sending source data",
        )));
    }
    let cause = bridge::never_asked(id, error)?;
    Some(
        Error::refuse(cause.message())
            .coded(cause.code().unwrap_or_default())
            .hint(bridge::owner_step(
                id,
                "provide a binding ob can call without context",
            )),
    )
}
/// A failure of `provider`'s `op` call in an answer ob cannot use, after
/// ob's sentence `message` (choice 73, STYLE S4): the delegate that gave it,
/// and what is wrong with it, `why` said after the answer. A built-in kind's
/// is its `result`.
fn unusable(
    message: &str,
    provider: &Provider,
    op: &'static str,
    result: &str,
    why: &str,
) -> Error {
    let id = provider.origin();
    if id == "built-in" {
        return Error::usage(format!("{message}: its {result} {why}")).hint(
            "check the source with ob validate --kinds and report the result to the kind provider",
        );
    }
    Error::usage(format!(
        "{message} through provider {}: its {op} answer {why}",
        text::visible(id)
    ))
    .hint(crate::install::bridge::owner_step(
        id,
        &format!("correct its {op} answer"),
    ))
}
/// The warning that the data `written` holds at `entry`, a label, which
/// `command` writes, fails `schema`, its kind's schema of it, with each
/// problem where the written document holds it (choice 76), as data it does
/// not hold fails one; none when the data satisfies the schema, or the schema
/// gives no verdict on it.
fn rejected_data(
    written: &Document,
    loaded: &Loaded,
    m: &ArgMatches,
    entry: &str,
    kind: &str,
    schema: &crate::kind_data::KindSchema,
    command: &str,
) -> Option<Warning> {
    let (map, key) = entry.split_once('/')?;
    let part = if map == "bindings" {
        "binding"
    } else {
        "source"
    };
    let held = written.value().at(&label(map, key))?;
    let rejected = crate::validate::rejected(part, schema, held);
    if rejected.is_empty() {
        return None;
    }
    let dry = preview(m);
    let kind = text::visible(kind);
    let what = if held.get("data").is_some() {
        format!("{part} data that fails {kind}'s schema")
    } else {
        format!("no {part} data, which {kind}'s schema asks for")
    };
    let mut warning = Warning::new(format!(
        "{}: the {command} {} {what}",
        text::visible(entry),
        if dry { "would write" } else { "wrote" },
    ));
    let bytes = written.as_bytes();
    for (value, message) in rejected {
        let place = findings::Place::new(&bytes, &value.location());
        let pointer = place.pointer.as_ref().map_or_else(|| "/".into(), text::at);
        // A preview only has pointers into the proposed document.
        let within = if dry {
            String::new()
        } else {
            let name = text::name(&loaded.name);
            format!("{name}:{}:{}: ", place.line, place.column)
        };
        warning.detail(format!(
            "{within}{} (at {pointer})",
            text::visible(&message)
        ));
    }
    Some(warning)
}
/// That nothing ob could ask supports `kind` for `what`, when a delegate
/// could not be asked, which may support it; none when every one was.
fn unestablished(registry: &Registry, kind: &str, what: &str) -> Option<String> {
    let unasked = registry.unasked();
    let ids: Vec<String> = unasked
        .iter()
        .map(|id| text::visible(id).into_owned())
        .collect();
    let noun = if ids.len() == 1 {
        "provider"
    } else {
        "providers"
    };
    (!ids.is_empty()).then(|| {
        format!(
            "nothing that could be asked supports {} for {what}; {noun} {} could not be asked",
            text::visible(kind),
            edit::series(&ids)
        )
    })
}
fn runtime() -> Result<crate::network::Runtime> {
    Ok(crate::network::Runtime::new()?)
}
fn descriptor_reason(error: &KindError<io::Error>) -> String {
    match error {
        KindError::Provider(cause) => cause.to_string(),
        other => other.to_string(),
    }
}
fn listed(provider: &Provider, rt: &tokio::runtime::Runtime) -> Result<KindSummary> {
    let kind = provider.kind();
    let summaries = rt
        .block_on(provider.descriptor().list_kinds(CancellationToken::new()))
        .map_err(|err| match err {
            KindError::Cancelled => Error::cancelled(provider.kind(), "the kind listing"),
            _ => Error::refuse(format!(
                "could not list support for {} through {}: {}",
                text::visible(kind),
                text::visible(provider.origin()),
                text::visible(&descriptor_reason(&err))
            ))
            .hint("check the provider and retry"),
        })?;
    summaries
        .into_iter()
        .find(|s| s.kind().eq_str(kind))
        .ok_or_else(|| {
            Error::refuse(format!(
                "provider {} does not list {}",
                text::visible(provider.origin()),
                text::visible(kind)
            ))
            .hint("ask its owner to correct its kind list")
        })
}
fn describe(provider: &Provider, rt: &tokio::runtime::Runtime) -> Result<KindDescription> {
    let request =
        DescribeKindRequest::new(provider.kind()).map_err(|e| Error::usage(e.to_string()))?;
    rt.block_on(
        provider
            .descriptor()
            .describe_kind(request, CancellationToken::new()),
    )
    .map_err(|err| match err {
        KindError::Cancelled => Error::cancelled(provider.kind(), "the kind description"),
        // A delegate's failure names its cause and the registration (S4).
        err if provider.origin() != "built-in" => {
            let (message, hint) =
                crate::install::bridge::undescribed(provider.origin(), provider.kind(), &err);
            let mut error = Error::refuse(message).hint(hint);
            error.details = crate::install::bridge::undescribed_details(&err);
            error
        }
        _ => Error::refuse(format!(
            "could not describe kind {}: {}",
            text::visible(provider.kind()),
            text::visible(&descriptor_reason(&err))
        ))
        .hint("run ob kind to select an available kind"),
    })
}

#[cfg(test)]
#[test]
fn provider_failures_identify_the_task_and_the_source_repair() {
    let cancelled = Error::cancelled("fixture.kind", "the pull of source origin");
    assert_eq!(
        cancelled.message,
        "fixture.kind cancelled the pull of source origin"
    );
    assert!(cancelled.hints[0].contains("when the provider is ready"));
    let builtins = crate::installed_kinds::builtins();
    let kind = builtins.iter().next().unwrap();
    let error = failed(
        "could not check source origin".into(),
        &std::io::Error::other("bad description"),
        kind,
        "checkSource",
    );
    assert!(error.message.contains("source origin") && error.message.contains("bad description"));
    assert!(
        error
            .hints
            .iter()
            .any(|hint| hint.contains("Correct the source data"))
    );
    let error = unusable(
        "could not read source origin",
        kind,
        "pullSource",
        "pull result",
        "does not match the source",
    );
    assert!(
        error.message.contains("source origin")
            && error.message.contains("does not match the source")
    );
    assert!(
        error
            .hints
            .iter()
            .any(|hint| hint.contains("ob validate --kinds"))
    );
}

/// A lookup of a name blocks a thread, and a command that gave up on a source or on a
/// delegate does not wait for it.
#[cfg(test)]
#[test]
fn a_command_that_gave_up_waits_for_no_name_lookup() {
    use std::{
        sync::mpsc,
        time::{Duration, Instant},
    };
    for rt in [runtime().ok(), crate::install::runtime().ok()] {
        let rt = rt.unwrap();
        let (begins, begun) = mpsc::channel();
        let (_answer, never) = mpsc::channel::<()>();
        rt.block_on(async {
            tokio::task::spawn_blocking(move || {
                begins.send(()).unwrap();
                // Whoever does wait for it comes to an end as well.
                let _ = never.recv_timeout(Duration::from_secs(60));
            });
        });
        begun.recv().unwrap();
        let gave_up = Instant::now();
        drop(rt);
        assert!(gave_up.elapsed() < Duration::from_secs(30));
    }
}

#[cfg(test)]
#[test]
fn inconsistent_source_descriptors_identify_the_kind_origin_and_repair() {
    use crate::install_fake::RefusingDescriptor;
    use std::rc::Rc;
    let rt = runtime().ok().unwrap();
    let provider = Provider::new(
        "fixture.kind",
        "built-in",
        Rc::new(RefusingDescriptor(None)),
    );
    let missing = listed(&provider, &rt).err().unwrap();
    assert!(
        missing
            .message
            .contains("fixture.kind through built-in: fixture list unavailable")
    );
    let description = describe(&provider, &rt).err().unwrap();
    assert!(
        description
            .message
            .contains("fixture.kind: fixture descriptor unavailable")
    );
    let provider = Provider::new(
        "fixture.kind",
        "d_test",
        Rc::new(RefusingDescriptor(Some(vec![]))),
    );
    let omitted = listed(&provider, &rt).err().unwrap();
    assert!(
        omitted
            .message
            .contains("d_test does not list fixture.kind")
    );
}

#[cfg(test)]
#[tokio::test]
async fn missing_source_handlers_name_the_kind_and_its_supported_operations() {
    use crate::install_fake::RefusingDescriptor;
    use openbindings_kind_description::{CheckSourceRequest, SourceChecker};
    use openbindings_source_pull::{PullRequest, SourcePuller};
    let provider = Provider::new(
        "fixture.kind",
        "d_test",
        std::rc::Rc::new(RefusingDescriptor(None)),
    );
    let request = CheckSourceRequest::new("fixture.kind", None, None).unwrap();
    let Err(openbindings_kind_description::CheckFailure::Operational(check)) = provider
        .handle_check_source(request, CancellationToken::new())
        .await
    else {
        panic!("expected missing check")
    };
    let request = PullRequest::new(
        Document::new().validate().unwrap().conformant().unwrap(),
        "source",
    );
    let Err(openbindings_source_pull::PullFailure::Operational(pull)) = provider
        .handle_pull_source(request, CancellationToken::new())
        .await
    else {
        panic!("expected missing pull")
    };
    for (error, job) in [(check, "check"), (pull, "pull")] {
        let message = error.to_string();
        assert!(
            message.contains(&format!("fixture.kind has no source {job} implementation"))
                && message.contains("\nhint: ob kind fixture.kind shows its supported operations")
        );
    }
}
