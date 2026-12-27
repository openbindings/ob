pub(crate) mod carry;
mod challenge;
pub(crate) use invoke::document_read_status;
pub(crate) mod context;
mod covered;
mod credentials;
mod declaration;
mod entry;
mod fetch;
pub(crate) use fetch::served;
mod graph;
mod input;
mod invoke;
pub(crate) use graph::{Step, TakeOne, meetings, register as register_graphs, unknowns};
#[cfg(test)]
pub(crate) use invoke::expire_invocation;
#[cfg(test)]
pub(crate) use invoke::in_a_call;
pub(crate) use invoke::{
    ContextNeed, allow_program, answered_by_deadline, confirm_call, delivered, has_deadline,
    invocation_checkpoint, itself, refresh_preflight,
};
mod oauth;
use oauth::Renewal;
pub(crate) mod prompt;
#[cfg(any(windows, test))]
mod sealed;
pub(crate) mod store;
#[cfg(test)]
pub(crate) use sealed::seal as sealed_record;
#[cfg(windows)]
mod windows;

use crate::{
    command_id::CommandId,
    exit::Status,
    install::interfaces,
    json::quoted,
    obi::{self, Loaded, Problem},
    output::{self, Warnings},
    run::Run,
    text,
};
use clap::ArgMatches;
use openbindings::{Conformance, DocumentValidation, RuleStatus};
use std::io::{self, Write};

/// Context values live in ordinary memory while ob uses them, and a core
/// dump would write them to disk. ob never needs one, so it turns core dumps
/// off for itself.
pub(crate) fn no_core_dumps() {
    #[cfg(unix)]
    {
        use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};
        let maximum = getrlimit(Resource::Core).maximum;
        let _ = setrlimit(
            Resource::Core,
            Rlimit {
                current: Some(0),
                maximum,
            },
        );
    }
}

pub(crate) fn run(id: CommandId, m: &ArgMatches, warnings: &Warnings) -> Option<io::Result<u8>> {
    if id == CommandId::Invoke {
        return Some(finish(id, m, invoke(m, warnings), warnings));
    }
    // Only built-in providers declare choices to store per operation and
    // show in context listings.
    run_using(id, m, crate::installed_kinds::builtins, warnings)
}

/// Makes the call that ob invoke's words `m` ask for.
fn invoke(m: &ArgMatches, warnings: &Warnings) -> Result<u8> {
    // A step of a graph finds the kinds that exist only in the tests, as the graph did.
    #[cfg(test)]
    if let Some(kinds) = crate::service_cases::kinds() {
        return invoke::run(m, warnings, async |_| Ok(kinds()));
    }
    // The delegates registered for invoke are asked under the call's
    // deadline, so --timeout bounds them too.
    invoke::run(m, warnings, async |kinds: Vec<String>| {
        crate::installed_kinds::registry_within("invoke", &kinds, warnings)
            .await
            .map_err(Error::from)
    })
}

pub(crate) fn run_using(
    id: CommandId,
    m: &ArgMatches,
    registry: impl Fn() -> crate::kinds::Registry,
    warnings: &Warnings,
) -> Option<io::Result<u8>> {
    use CommandId::*;
    let result = match id {
        Invoke => invoke::run(m, warnings, async |_| Ok(registry())),
        ContextSet | ContextList | ContextRemove => context::run(id, m, registry, warnings),
        _ => return None,
    };
    Some(finish(id, m, result, warnings))
}

fn finish(
    id: CommandId,
    m: &ArgMatches,
    result: Result<u8>,
    warnings: &Warnings,
) -> io::Result<u8> {
    match result {
        Ok(status) => Ok(status),
        Err(error) => error.print(
            id == CommandId::Invoke && m.get_flag("frames"),
            id == CommandId::Invoke && arg(m, "format") == "json",
            warnings,
        ),
    }
}

pub(crate) struct Error {
    pub status: u8,
    pub code: String,
    pub message: String,
    pub details: Vec<String>,
    pub hints: Vec<String>,
    frame: Box<ErrorFrame>,
    report: Box<ReportFacts>,
}
#[derive(Default)]
struct ErrorFrame {
    ended: bool,
    data: Option<openbindings::JsonValue>,
    binding: Option<String>,
}
/// Local facts for ob's stderr report, independent of the portable frame.
#[derive(Default)]
struct ReportFacts {
    terminal_eof: bool,
    text_details: Vec<String>,
    /// That a refused call was not sent or run, in words that text output adds.
    undone: Option<&'static str>,
    code: Option<&'static str>,
    binding: Option<String>,
    source: Option<String>,
    may_have_taken_effect: Option<bool>,
    diagnostic: Option<serde_json::Map<String, serde_json::Value>>,
    context_rejected: bool,
    challenge: Option<openbindings::JsonValue>,
    /// It is ob that lets nothing begin, and not the binding.
    not_begun: bool,
    /// What a graph says of a run that did not end in success.
    graph: Option<openbindings::JsonValue>,
    problems: Vec<crate::json::Json>,
    candidates: Vec<String>,
    suggestion: Option<String>,
    pub(crate) unread: Option<Box<obi::ReadFailure>>,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct InvokeErrorReport<'a> {
    format_version: u8,
    code: &'a str,
    message: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    binding: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    source: Option<&'a str>,
    #[serde(skip_serializing_if = "<[String]>::is_empty")]
    details: &'a [String],
    #[serde(skip_serializing_if = "<[String]>::is_empty")]
    hints: &'a [String],
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    context_rejected: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    challenge: Option<Box<serde_json::value::RawValue>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    graph: Option<Box<serde_json::value::RawValue>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    problems: Option<Box<serde_json::value::RawValue>>,
    #[serde(skip_serializing_if = "<[String]>::is_empty")]
    candidates: &'a [String],
    #[serde(skip_serializing_if = "Option::is_none")]
    suggestion: Option<&'a str>,
    may_have_taken_effect: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    diagnostic: Option<&'a serde_json::Map<String, serde_json::Value>>,
    #[serde(flatten)]
    unread: Option<&'a obi::ReadFailure>,
}

pub(crate) fn invoke_usage(
    usage: crate::syntax::Usage,
    frames: bool,
    json: bool,
) -> io::Result<u8> {
    let mut error = Error::usage(usage.message);
    error.hints.extend(usage.hint);
    error.print(frames, json, &Warnings::default())
}
fn binding_member(key: Option<&str>) -> String {
    key.map(|key| format!(",\"binding\":{}", quoted(key)))
        .unwrap_or_default()
}
type Result<T> = std::result::Result<T, Error>;
impl Error {
    pub(crate) fn terminal_input_ended(&self) -> bool {
        self.report.terminal_eof
    }

    fn new(status: u8, code: &str, message: impl Into<String>) -> Self {
        Self {
            status,
            code: code.into(),
            message: message.into(),
            details: vec![],
            hints: vec![],
            frame: Box::default(),
            report: Box::default(),
        }
    }
    fn usage(message: impl Into<String>) -> Self {
        Self::new(2, "", message)
    }
    /// ob lets the call not begin, by what a person decided.
    fn not_begun(message: impl Into<String>) -> Self {
        let mut error = Self::new(3, "ERR_REFUSED", message);
        error.report.not_begun = true;
        error
    }
    fn hint(mut self, hint: impl Into<String>) -> Self {
        self.hints.push(hint.into());
        self
    }
    fn print(self, frames: bool, json: bool, warnings: &Warnings) -> io::Result<u8> {
        let code = if self.code.is_empty() {
            self.report.code.unwrap_or(if self.status == 2 {
                "ERR_USAGE"
            } else {
                "ERR_INVOKE_FAILED"
            })
        } else {
            &self.code
        };
        // Made first, as a warning may be about it.
        let mut frame = Vec::new();
        if frames && !self.frame.ended && self.status != 0 {
            let data = self
                .frame
                .data
                .as_ref()
                .map(|v| format!(",\"data\":{}", carrier(&v.text())))
                .unwrap_or_default();
            let binding = binding_member(self.frame.binding.as_deref());
            let error = format!(
                "{{\"kind\":\"error\"{binding},\"error\":{{\"code\":{}{data}}}}}\n",
                quoted(code)
            );
            output::display(&mut frame, error, warnings)?;
        }
        let shown = if frame.is_empty() {
            Ok(())
        } else {
            output::stdout().write_all(&frame)
        };
        let mut err = output::stderr();
        warnings.print(&mut err)?;
        let mut details = self.details;
        // A kind's message, a JSON string, is already in the error line.
        if !frames
            && self.code != "CONTEXT_REQUIRED"
            && self.report.graph.is_none()
            && let Some(value) = &self.frame.data
            && value.view().as_str().is_none()
        {
            // Relayed text, escaped as JSON escapes (STYLE S4), not only where
            // the output is a terminal: standard error is a person's.
            details.push(text::displayed(&carrier(&value.text())).0);
        }
        // The call's own error is the run's, its frame unwritten or not.
        if let Err(error) = &shown
            && !output::gone(error)
        {
            details.push(obi::reason(error));
        }
        if json && self.status != 0 {
            for hint in &self.hints {
                output::diagnostic(&mut err, "hint", hint)?;
            }
            let raw =
                |text: &str| serde_json::value::RawValue::from_string(carrier(text).into_owned());
            let problems = if self.report.problems.is_empty() {
                None
            } else {
                let problems = crate::json::Json::Array(self.report.problems);
                Some(serde_json::value::RawValue::from_string(
                    problems.compact(),
                )?)
            };
            let report = InvokeErrorReport {
                context_rejected: self.report.context_rejected,
                challenge: self
                    .report
                    .challenge
                    .as_ref()
                    .map(|ch| raw(&ch.text()))
                    .transpose()?,
                graph: (self.report.graph.as_ref())
                    .map(|report| raw(&report.text()))
                    .transpose()?,
                problems,
                candidates: &self.report.candidates,
                suggestion: self.report.suggestion.as_deref(),
                format_version: 1,
                details: &details,
                hints: &self.hints,
                code,
                message: if self.message.is_empty() {
                    "The call's output could not be delivered."
                } else {
                    &self.message
                },
                binding: self.report.binding.as_deref(),
                source: self.report.source.as_deref(),
                may_have_taken_effect: self.report.may_have_taken_effect.unwrap_or(false),
                diagnostic: self.report.diagnostic.as_ref(),
                unread: self.report.unread.as_deref(),
            };
            let line = serde_json::to_string(&report)?;
            writeln!(err, "{}", text::displayed(&line).0)?;
        } else if !self.message.is_empty() {
            details.extend(
                self.report
                    .text_details
                    .iter()
                    .map(|line| text::visible(line).into_owned()),
            );
            details.extend(self.report.undone.map(Into::into));
            let line = output::error_line(&self.message, &self.code);
            output::message(&mut err, "error", line, &details, &self.hints)?;
        }
        // A reader that went away leaves the run's status, as it leaves
        // its error line.
        Ok(self.status)
    }
}
impl From<crate::error::Error> for Error {
    fn from(error: crate::error::Error) -> Self {
        match error {
            crate::error::Error::Command(status, message) => Self::new(status.code(), "", message),
            crate::error::Error::Problem(problem) => problem.into(),
            crate::error::Error::Output(e) => Self::output(e),
        }
    }
}
/// A problem keeps its code, whatever its status: every error line ends
/// with its failure's code (R7) and, under ob invoke --frames, its error
/// frame carries it, so a document ob cannot read is
/// ERR_DOCUMENT_UNREADABLE there, as in validate's report.
impl From<Problem> for Error {
    fn from(p: Problem) -> Self {
        let mut error = Self {
            details: p.details,
            hints: p.hints,
            ..Self::new(p.status.code(), p.code, p.message)
        };
        error.report.suggestion = p.suggestion.map(String::from);
        error.report.unread = p.unread;
        error
    }
}
impl From<crate::values::Unread> for Error {
    fn from(unread: crate::values::Unread) -> Self {
        let mut error = Self::usage(unread.message);
        error.hints.extend(unread.hint);
        error
    }
}
impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Self::usage(obi::reason(&error))
    }
}
impl Error {
    fn output(error: io::Error) -> Self {
        if output::gone(&error) {
            Self::new(0, "", "")
        } else {
            error.into()
        }
    }
    /// Output of a call that has opened, which could not be written (STYLE
    /// S4). A reader that went away is not said, but ob stops the call
    /// before its end, so the run fails all the same: it reached no
    /// answer, and the call may have taken effect.
    fn undelivered(error: io::Error) -> Self {
        let mut error = Self::output(error);
        error.status = 1;
        if error.message.is_empty() {
            error.message = "the output reader closed before ob could deliver the result".into();
        }
        error.report.may_have_taken_effect = Some(true);
        error.message.push_str("; the call may have taken effect");
        error.hint("keep the output reader open and check the service before retrying")
    }
}
/// A document argument in a command ob prints for copying: standard input,
/// which cannot be read twice, as its placeholder, and a path that starts
/// with - spelled so it is not read as an option (STYLE S6).
fn copyable(doc: &str) -> std::borrow::Cow<'_, str> {
    if doc == "-" {
        "'<obi>'".into()
    } else {
        text::document_argument(doc)
    }
}
fn arg<'a>(m: &'a ArgMatches, key: &str) -> &'a str {
    m.get_one::<String>(key)
        .map(String::as_str)
        .unwrap_or_default()
}
fn runtime() -> Result<tokio::runtime::Runtime> {
    Ok(tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?)
}
fn load(name: &str, warnings: &Warnings) -> Result<Loaded> {
    let loaded = obi::Reader::new(warnings).read(name)?;
    admit(name, loaded)
}
/// Read a document within what remains of a deadline, as ob invoke does,
/// keeping each failure's code. A local file or standard
/// input is read on a worker, so Ctrl-C and the deadline still end a read
/// that blocks.
async fn load_within(
    name: &str,
    timeout: Option<std::time::Duration>,
    warnings: &Warnings,
) -> Result<Loaded> {
    let loaded = if obi::is_url(name) {
        fetch::load(name, timeout, warnings).await?
    } else {
        let path = name.to_owned();
        read_on_worker(move || Ok(obi::local(&path)?.loaded(&path)?)).await?
    };
    admit(name, loaded)
}
fn admit(name: &str, loaded: Loaded) -> Result<Loaded> {
    if loaded.validation.document().is_none()
        && let Some(version) = declaration::from_document(&loaded.validation, &loaded.text)
        && openbindings::check_version(&version) == openbindings::VersionDecision::Unsupported
    {
        return Err(fetch::unsupported(name, &version));
    }
    Ok(loaded)
}
fn rules(validation: &DocumentValidation) -> String {
    let evidence = match validation.report().conclusion {
        Conformance::NonConformant => RuleStatus::Violated,
        _ => RuleStatus::Inconclusive,
    };
    crate::findings::reasons(validation.report(), evidence)
}
fn carrier(raw: &str) -> std::borrow::Cow<'_, str> {
    if raw.contains(['\n', '\r']) {
        text::compact(raw).into()
    } else {
        raw.into()
    }
}

/// A yes to a question at a terminal. No other answer is one.
pub(crate) fn ask(question: &str) -> std::result::Result<bool, Problem> {
    let answer =
        runtime().and_then(|runtime| runtime.block_on(prompt::confirm(question, false, "")));
    answer.map_err(|error| Problem::new(Status::Trouble, "", error.message))
}

/// What a person types at a terminal after `question`, which hides it if asked
/// to. An error is also where they end the input.
pub(crate) fn typed(question: &str, hide: bool) -> std::result::Result<String, Problem> {
    runtime()
        .and_then(|runtime| runtime.block_on(prompt::line(question, hide, "")))
        .map_err(|error| Problem::new(Status::Refused, "", error.message))
}

/// Removes a registered interface by `save` and what is stored for it, for its
/// `sources` and for any other: how many records that were, and why some are
/// left. `document` is the store's key for it.
pub(crate) fn forget(
    document: &str,
    sources: Vec<String>,
    save: impl FnOnce() -> std::result::Result<(), Problem>,
) -> std::result::Result<(usize, Option<Problem>), Problem> {
    let store = store::Store::configured().map_err(told)?;
    let mut sources: std::collections::BTreeSet<_> = sources.into_iter().collect();
    sources.extend(store.sources_of(document).map_err(told)?);
    let (count, left) = saving(save, |save| store.leave(document, &sources, save))?;
    Ok((count, left.err().map(told)))
}
/// Does `change` with a `save` whose own problem is the answer where it fails.
fn saving<T>(
    save: impl FnOnce() -> std::result::Result<(), Problem>,
    change: impl FnOnce(Box<dyn FnOnce() -> crate::error::Result<()> + '_>) -> Result<T>,
) -> std::result::Result<T, Problem> {
    let mut unsaved = None;
    let changed = change(Box::new(|| {
        save().map_err(|problem| {
            let message = problem.message.clone();
            unsaved = Some(problem);
            crate::error::Error::Command(Status::Trouble, message)
        })
    }));
    changed.map_err(|error| unsaved.unwrap_or_else(|| told(error)))
}
fn told(error: Error) -> Problem {
    let mut problem = Problem::new(Status::Trouble, "", error.message);
    problem.details = error.details;
    problem.hints = error.hints;
    problem
}

/// The source as it was and as it is, and what goes on from one to the other.
pub(crate) type Passed = (openbindings::Source, openbindings::Source, carry::Passage);

/// Saves another version of the document that `document` is the store's key
/// for. Of what is stored for the first source of each in `passed`, what passes
/// the check is for the second from then on. For each key in `empty`, nothing is
/// stored any more, whichever earlier version of that source it was for. Where
/// `save` fails, all stays as it was. `version` is the fingerprint of what it
/// saves, and `sources` are those of the version before.
pub(crate) fn follow(
    document: &str,
    sources: &[String],
    version: &str,
    passed: &[Passed],
    empty: &[openbindings::Source],
    save: impl FnOnce() -> std::result::Result<(), Problem>,
) -> std::result::Result<(), Problem> {
    let builtins = crate::installed_kinds::builtins();
    let mut changes = checked(&builtins, document, passed).map_err(told)?;
    for source in empty {
        let key = store::Key::from_source(document, source).map_err(told)?;
        changes.push((key, store::Next::Nothing));
    }
    let store = store::Store::configured().map_err(told)?;
    saving(save, |save| {
        store.pass_on((document, sources), version, &changes, save)
    })
}

/// The same for a document in a file, which has no record of its version: what
/// goes on is stored for the new one just before `save`, and is as it was where
/// that fails.
pub(crate) fn follow_file(
    file: &str,
    passed: &[Passed],
    save: impl FnOnce() -> crate::error::Result<()>,
) -> crate::error::Result<()> {
    let builtins = crate::installed_kinds::builtins();
    let mut unsaved = None;
    let publish = || {
        save().map_err(|error| {
            unsaved = Some(error);
            crate::error::Error::usage("")
        })
    };
    let published = checked(&builtins, file, passed)
        .and_then(|changes| store::Store::configured()?.publish(&changes, publish));
    match published {
        Ok(_) => Ok(()),
        // Any other message is of what is stored.
        Err(error) if error.message.is_empty() => Err(unsaved.unwrap_or(told(error).into())),
        Err(error) => Err(told(error).into()),
    }
}
/// What goes on to the second source of each, by the rule of its passage.
fn checked<'a>(
    builtins: &'a crate::kinds::Registry,
    document: &str,
    passed: &'a [Passed],
) -> Result<Vec<(store::Key, store::Next<'a>)>> {
    use store::{Key, Next};
    let one = |(was, is, passage): &'a Passed| {
        let provider = builtins.for_invoke(&was.kind());
        let rule = move |found: &store::Found| {
            let data = was.value().get("data");
            passage.keep(&carry::Stored::read(provider, found, data))
        };
        let (from, to) = (
            Key::from_source(document, was)?,
            Key::from_source(document, is)?,
        );
        Ok((to, Next::Checked(from, Box::new(rule))))
    };
    passed.iter().map(one).collect()
}

/// Read on a worker outside the Tokio blocking pool. Dropping a pending
/// terminal/pipe read must not keep the CLI alive at runtime shutdown.
fn reader_job<T: Send + 'static>(
    read: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<tokio::sync::oneshot::Receiver<Result<T>>> {
    let (reply, receive) = tokio::sync::oneshot::channel();
    let (run, waiting) = (Run::here(), invoke::waiting());
    std::thread::Builder::new()
        .name("ob read".into())
        .spawn(move || {
            waiting.tell_here();
            let _ = reply.send(run.within(read));
        })?;
    Ok(receive)
}
async fn read_on_worker<T: Send + 'static>(
    read: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    reader_job(read)?.await.map_err(|_| {
        Error::usage("input reader stopped before returning a value")
            .hint("give a readable file or stream")
    })?
}

#[cfg(all(test, unix))]
mod tests {
    #[test]
    fn core_dumps_are_off() {
        use rustix::process::{Resource, getrlimit};
        super::no_core_dumps();
        assert_eq!(getrlimit(Resource::Core).current, Some(0));
    }
}

#[cfg(test)]
#[test]
fn failed_input_worker_offers_a_readable_file() {
    let result = runtime()
        .unwrap_or_else(|_| panic!("runtime"))
        .block_on(read_on_worker::<()>(|| panic!("fixture worker stopped")));
    let error = result.unwrap_err();
    assert!(
        error
            .message
            .contains("input reader stopped before returning a value")
    );
    assert!(
        error
            .hints
            .iter()
            .any(|hint| hint.contains("give a readable file or stream"))
    );
}
