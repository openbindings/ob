//! Source commands own document editing policy. Only add and pull execute under a kind.
mod add;
mod context;
mod display;
mod document;
mod edit;
mod prompt;
mod pull;

use crate::{
    command_id::CommandId,
    exit::Status,
    findings,
    json::{self, Json},
    kinds::{Provider, Registry},
    obi::{self, Loaded},
    text::{self, hint_document},
};
use clap::ArgMatches;
use openbindings::{Conformance, Document, Evidence, JsonRef, JsonValue};
use openbindings_kind_description::{
    CancellationToken, DescribeKindRequest, KindDescription, KindDescriptorExt, KindError,
    KindSummary,
};
use std::io::{self, Write};

type Result<T> = std::result::Result<T, Error>;

#[derive(Debug)]
struct Error {
    status: Status,
    message: String,
    hints: Vec<String>,
}
impl Error {
    fn new(status: Status, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
            hints: vec![],
        }
    }
    fn usage(message: impl Into<String>) -> Self {
        Self::new(Status::Trouble, message)
    }
    fn refuse(message: impl Into<String>) -> Self {
        Self::new(Status::Refused, message)
    }
    fn cancelled() -> Self {
        Self::new(Status::Cancelled, "cancelled")
    }
    fn hint(mut self, hint: impl Into<String>) -> Self {
        self.hints.push(hint.into());
        self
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
            message: e.message,
            hints: e.hints,
        }
    }
}
impl From<crate::error::Error> for Error {
    fn from(error: crate::error::Error) -> Self {
        match error {
            crate::error::Error::Command(status, message) => Self::new(status, message),
            crate::error::Error::Output(e) => e.into(),
        }
    }
}
impl From<Error> for crate::error::Error {
    fn from(e: Error) -> Self {
        let mut message = e.message;
        for hint in e.hints {
            message.push_str("\nhint: ");
            message.push_str(&hint);
        }
        Self::Command(e.status, message)
    }
}

/// A dry run's warnings about the context stored for the source entries an
/// edit that is not a source command, such as ob patch, would end: those it
/// changes the kind or data of, renames or removes (choice 49), in the words
/// the source edits use. A document on standard input has no stored context.
pub(crate) fn context_warnings(
    path: &str,
    old: &Document,
    next: &Document,
) -> crate::error::Result<Vec<String>> {
    if path == "-" {
        return Ok(vec![]);
    }
    Ok(context::would_remove(
        path,
        old,
        &context::ended(old, next),
    )?)
}

/// Write such an edit through `publish`, removing the context stored for
/// each source entry it ends in the same store publication, as the source
/// edits do (context::commit); whether stored context was removed.
pub(crate) fn commit_edit(
    path: &str,
    old: &Document,
    next: &Document,
    publish: impl FnOnce() -> crate::error::Result<()>,
) -> crate::error::Result<bool> {
    if path == "-" {
        publish()?;
        return Ok(false);
    }
    let forgotten = context::ended(old, next);
    let edit = context::Changes {
        forgotten: &forgotten,
        moved: None,
        stored: &[],
    };
    Ok(context::commit(path, old, next, edit, publish)?.removed)
}

/// What a command prints, kept in the order it was written, so a terminal
/// shows standard output and standard error interleaved as if each line had
/// been written directly. Standard output is withheld when the command fails.
#[derive(Default)]
pub(crate) struct Output(Vec<(Fd, Vec<u8>)>);
#[derive(Clone, Copy, PartialEq, Eq)]
enum Fd {
    Out,
    Err,
}
pub(crate) struct Stream<'a>(&'a mut Output, Fd);
impl Write for Stream<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        match (self.0).0.last_mut() {
            Some((fd, chunk)) if *fd == self.1 => chunk.extend_from_slice(bytes),
            _ => (self.0).0.push((self.1, bytes.to_vec())),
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
    fn discard_out(&mut self) {
        self.0.retain(|(fd, _)| *fd == Fd::Err);
    }
    /// What was written to standard output, and what to standard error,
    /// each in its own order.
    fn split(self) -> (Output, Output) {
        let (out, err) = self.0.into_iter().partition(|(fd, _)| *fd == Fd::Out);
        (Output(out), Output(err))
    }
    fn append(&mut self, other: Output) {
        for (fd, bytes) in other.0 {
            // Stream writes coalesce runs of one descriptor.
            let _ = Stream(self, fd).write_all(&bytes);
        }
    }
    /// Write everything in order, flushing at each change of descriptor.
    pub(crate) fn emit(self, out: &mut impl Write, err: &mut impl Write) -> io::Result<()> {
        for (fd, bytes) in self.0 {
            let target: &mut dyn Write = if fd == Fd::Out { &mut *out } else { &mut *err };
            target.write_all(&bytes)?;
            target.flush()?;
        }
        Ok(())
    }
}
pub(crate) fn handles(id: CommandId) -> bool {
    use CommandId::*;
    matches!(
        id,
        SourceList | SourceShow | SourceRename | SourceRemove | SourceAdd | SourcePull
    )
}

/// What gives the installed kinds once the document is read: for the
/// kinds named, or every kind when given none.
pub(crate) type Installed<'a> =
    &'a dyn Fn(Option<&[String]>) -> std::result::Result<Registry, crate::obi::Problem>;

pub(crate) fn run(id: CommandId, m: &ArgMatches) -> io::Result<u8> {
    let mut output = Output::default();
    // Asked once the document is read, only the delegates that could decide
    // which provider serves the kinds the command consults are asked.
    let installed = |kinds: Option<&[String]>| {
        let job = (id == CommandId::SourcePull).then_some("pull");
        match kinds {
            Some(kinds) => crate::installed_kinds::registry_for_kinds(job, kinds),
            None if id == CommandId::SourcePull => crate::installed_kinds::registry_for("pull"),
            None => crate::installed_kinds::registry(),
        }
    };
    let status = execute(id, m, &installed, &mut output);
    output.emit(&mut io::stdout().lock(), &mut io::stderr().lock())?;
    Ok(status.code())
}

pub(crate) fn execute(
    id: CommandId,
    m: &ArgMatches,
    installed: Installed<'_>,
    io: &mut Output,
) -> Status {
    match dispatch(id, m, installed, io) {
        Ok(s) => s,
        Err(e) => {
            io.discard_out();
            let _ = crate::output::diagnostic(&mut io.err(), "error", e.message);
            for h in e.hints {
                let _ = crate::output::diagnostic(&mut io.err(), "hint", h);
            }
            e.status
        }
    }
}

fn dispatch(
    id: CommandId,
    m: &ArgMatches,
    installed: Installed<'_>,
    io: &mut Output,
) -> Result<Status> {
    use CommandId::*;
    let arg = one(m, "obi");
    let display = matches!(id, SourceList | SourceShow);
    let lower = arg.get(..8).unwrap_or(arg).to_ascii_lowercase();
    if !display && (lower.starts_with("http://") || lower.starts_with("https://")) {
        return Err(Error::usage("a URL cannot be edited; give a file or -").hint(syntax(id)));
    }
    let loaded = document::read(arg)?;
    let diagnosis = diagnosis(&loaded);
    if let Some(reason) = diagnosis {
        let hint = format!("ob validate {} lists the findings", hint_document(arg));
        if id == SourcePull {
            let code = if loaded.validation.report().conclusion == Conformance::Undetermined {
                "ERR_DOCUMENT_UNDETERMINED"
            } else {
                "ERR_DOCUMENT_NON_CONFORMANT"
            };
            return Err(Error::refuse(format!(
                "{reason}, so its sources cannot be pulled ({code})"
            ))
            .hint(hint));
        }
        if display {
            readable(&loaded, arg)?;
            writeln!(io.err(), "warning: {reason}; {hint}")?;
        }
    }
    let doc = readable(&loaded, arg)?;
    // source add consults the kind it names, or offers every kind at a
    // terminal; list and pull consult the kinds the document's sources name.
    let kinds = match id {
        SourceAdd => self::arg(m, "kind").map(|kind| vec![kind.to_owned()]),
        _ => Some(crate::installed_kinds::source_kinds(doc.value().view())),
    };
    let registry = || {
        installed(kinds.as_deref()).map_err(|problem| {
            let mut e = Error::new(problem.status, problem.text());
            e.hints = problem.hints;
            e
        })
    };
    match id {
        SourceList => display::list(doc, m, &registry()?, io),
        SourceShow => display::show(doc, m, io),
        SourceRename | SourceRemove => edit::simple(id, &loaded, doc, m, io),
        SourceAdd => add::run(&loaded, doc, m, &registry()?, io),
        SourcePull => pull::run(&loaded, doc, m, &registry()?, io),
        _ => Err(Error::usage("unknown source command")),
    }
}
fn readable<'a>(loaded: &'a Loaded, arg: &str) -> Result<&'a Document> {
    if let Some(doc) = loaded.validation.document()
        && doc.value().view().members().is_some()
        && loaded.validation.report().evidence.get("OBI-01") == Some(&Evidence::Met)
    {
        return Ok(doc);
    }
    Err(Error::usage(findings::unreadable(
        loaded,
        &hint_document(arg),
    )))
}
/// The usage hint every source command's command-line errors end with.
fn syntax(id: CommandId) -> String {
    let name = match id {
        CommandId::SourceList => "list",
        CommandId::SourceShow => "show",
        CommandId::SourceRename => "rename",
        CommandId::SourceRemove => "remove",
        CommandId::SourceAdd => "add",
        _ => "pull",
    };
    format!("ob source {name} --help shows the syntax")
}
/// The closest of `names` to a name that identifies nothing, if close.
fn closest<'a>(name: &str, names: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    names
        .into_iter()
        .filter(|k| k.len() <= 128 && name.len() <= 128 && strsim::levenshtein(k, name) <= 2)
        .min_by_key(|k| strsim::levenshtein(k, name))
}
fn diagnosis(loaded: &Loaded) -> Option<String> {
    let report = loaded.validation.report();
    let label = match report.conclusion {
        Conformance::Conformant => return None,
        Conformance::NonConformant => "non-conformant",
        Conformance::Undetermined => "undetermined",
    };
    let rules = report
        .evidence
        .iter()
        .filter(|(_, e)| matches!(e, Evidence::Violated | Evidence::Inconclusive))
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
fn many<'a>(m: &'a ArgMatches, k: &str) -> Vec<&'a str> {
    m.get_many::<String>(k)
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
        .filter_map(|m| Some((m.name.as_str()?, m.value)))
}
fn names<'a>(doc: &'a Document, map: &str, field: &str, value: &str) -> Vec<&'a str> {
    entries(doc.value().view(), map)
        .filter(|(_, v)| v.get(field).and_then(JsonRef::as_str) == Some(value))
        .map(|(k, _)| k)
        .collect()
}
fn entry<'a>(doc: &'a Document, m: &ArgMatches, key: &str) -> Result<JsonRef<'a>> {
    doc.value()
        .get("sources")
        .and_then(|v| v.get(key))
        .ok_or_else(|| {
            let name = text::visible(obi::name(one(m, "obi")));
            let keys: Vec<_> = entries(doc.value().view(), "sources")
                .map(|(k, _)| k)
                .collect();
            let list = format!("ob source list {}", hint_document(one(m, "obi")));
            let there = crate::names::There {
                holder: "it",
                noun: ("source", "sources"),
                names: &keys,
                list: Some(list),
            };
            unknown(
                &format!("no source named {} in {name}", json::quoted(key)),
                key,
                &there,
            )
        })
}
/// A name that identifies nothing, in the form every such name takes
/// (crate::names): a did-you-mean when one name there is close; otherwise
/// how many there are and each of them.
fn unknown(message: &str, name: &str, there: &crate::names::There<'_>) -> Error {
    Error::usage(crate::names::unknown(
        message,
        name,
        there.names.iter().copied(),
        there,
    ))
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
/// look at, as for a kind a delegate could not describe.
fn failed(message: String, error: &io::Error, provider: &Provider, op: &'static str) -> Error {
    if let Some(call) = crate::kinds::invocation_error(error) {
        let id = provider.origin();
        return Error::usage(format!(
            "{message} through delegate {}: {}",
            text::visible(id),
            crate::install::bridge::call_failed(op, call)
        ))
        .hint(format!("ob delegate show {}", text::shell(id)));
    }
    let reason = error.to_string();
    let mut message = if reason.trim().is_empty() {
        message
    } else {
        format!("{message}: {}", text::visible(&reason))
    };
    if let Some(code) = crate::kinds::kind_code(error) {
        message.push_str(&format!(" ({})", text::visible(code)));
    }
    Error::usage(message).hint(format!(
        "ob kind describe {} shows what the kind reads",
        text::shell(provider.kind())
    ))
}
fn runtime() -> Result<tokio::runtime::Runtime> {
    Ok(tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?)
}
fn listed(provider: &Provider, rt: &tokio::runtime::Runtime) -> Result<KindSummary> {
    let kind = provider.kind();
    let summaries = rt
        .block_on(provider.descriptor().list_kinds(CancellationToken::new()))
        .map_err(|err| match err {
            KindError::Cancelled => Error::cancelled(),
            _ => Error::refuse(format!(
                "could not list support for {}",
                text::visible(kind)
            )),
        })?;
    summaries
        .into_iter()
        .find(|s| s.kind().eq_str(kind))
        .ok_or_else(|| {
            Error::refuse(format!(
                "the provider does not list {}",
                text::visible(kind)
            ))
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
        KindError::Cancelled => Error::cancelled(),
        // A delegate's failure names its cause and the registration (S4).
        err if provider.origin() != "built-in" => {
            let (message, hint) =
                crate::install::bridge::undescribed(provider.origin(), provider.kind(), &err);
            Error::refuse(message).hint(hint)
        }
        _ => Error::refuse(format!(
            "could not describe kind {}",
            text::visible(provider.kind())
        )),
    })
}
