pub(crate) mod context;
mod credentials;
mod declaration;
mod fetch;
pub(crate) use fetch::openapi_route;
mod input;
mod invoke;
mod oauth;
mod prompt;
mod references;
pub(crate) mod store;
#[cfg(windows)]
mod windows;

use crate::{
    command_id::CommandId,
    exit::Status,
    json::quoted,
    obi::{self, Loaded, Problem},
    text,
};
use clap::ArgMatches;
use openbindings::{Conformance, DocumentValidation, Evidence};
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

pub(crate) fn run(id: CommandId, m: &ArgMatches) -> Option<io::Result<u8>> {
    if id == CommandId::Invoke {
        // The delegates registered for invoke are asked under the call's
        // deadline, so --timeout bounds them too.
        let result = invoke::run(m, async |kinds: Vec<String>| {
            crate::installed_kinds::registry_within("invoke", &kinds)
                .await
                .map_err(Error::coded)
        });
        return Some(finish(id, m, result));
    }
    run_using(id, m, crate::kinds::Registry::default)
}

pub(crate) fn run_using(
    id: CommandId,
    m: &ArgMatches,
    registry: impl FnOnce() -> crate::kinds::Registry,
) -> Option<io::Result<u8>> {
    use CommandId::*;
    let result = match id {
        Fetch => fetch::run(m),
        Invoke => invoke::run(m, async |_| Ok(registry())),
        ContextSet | ContextList | ContextShow | ContextRemove => context::run(id, m),
        _ => return None,
    };
    Some(finish(id, m, result))
}

fn finish(id: CommandId, m: &ArgMatches, result: Result<u8>) -> io::Result<u8> {
    match result {
        Ok(status) => Ok(status),
        Err(error) => error.print(id == CommandId::Invoke && m.get_flag("frames")),
    }
}

pub(crate) struct Error {
    pub status: u8,
    pub code: String,
    pub message: String,
    pub details: Vec<String>,
    pub hints: Vec<String>,
    pub data: Option<openbindings::JsonValue>,
}
type Result<T> = std::result::Result<T, Error>;
impl Error {
    fn new(status: u8, code: &str, message: impl Into<String>) -> Self {
        Self {
            status,
            code: code.into(),
            message: message.into(),
            details: vec![],
            hints: vec![],
            data: None,
        }
    }
    fn usage(message: impl Into<String>) -> Self {
        Self::new(2, "", message)
    }
    fn hint(mut self, hint: impl Into<String>) -> Self {
        self.hints.push(hint.into());
        self
    }
    fn print(self, frames: bool) -> io::Result<u8> {
        let mut err = io::stderr().lock();
        if !self.message.is_empty() {
            let code = if self.code.is_empty() {
                String::new()
            } else {
                format!(" ({})", text::visible(&self.code))
            };
            crate::output::diagnostic(&mut err, "error", format_args!("{}{code}", self.message))?;
        }
        for detail in self.details {
            writeln!(err, "  {detail}")?;
        }
        // A kind's message, a JSON string, is already in the error line.
        if !frames
            && self.code != "CONTEXT_REQUIRED"
            && let Some(value) = &self.data
            && value.view().as_str().is_none()
        {
            writeln!(err, "  {}", carrier(value.text()))?;
        }
        for hint in self.hints {
            writeln!(err, "hint: {hint}")?;
        }
        if frames && !self.code.is_empty() {
            let data = self
                .data
                .as_ref()
                .map(|v| format!(",\"data\":{}", carrier(v.text())))
                .unwrap_or_default();
            writeln!(
                io::stdout(),
                "{{\"kind\":\"error\",\"error\":{{\"code\":{}{data}}}}}",
                quoted(&self.code)
            )?;
        }
        Ok(self.status)
    }
}
impl From<crate::error::Error> for Error {
    fn from(error: crate::error::Error) -> Self {
        match error {
            crate::error::Error::Command(status, message) => Self::new(status.code(), "", message),
            crate::error::Error::Output(e) => Self::output(e),
        }
    }
}
/// A problem keeps its code only when it is a refusal (STYLE S4), except
/// in ob invoke, which reads through [Error::coded].
impl From<Problem> for Error {
    fn from(p: Problem) -> Self {
        let refused = p.status == Status::Refused;
        let mut error = Self::coded(p);
        if !refused {
            error.code.clear();
        }
        error
    }
}
impl Error {
    /// A problem with its code, whatever its status. Every failure ob
    /// invoke reports with a code ends its error line with that code and,
    /// under --frames, its error frame carries it (ob invoke --help,
    /// Errors), so a document ob cannot read is ERR_DOCUMENT_UNREADABLE
    /// there, as in validate's report.
    fn coded(p: Problem) -> Self {
        Self {
            hints: p.hints,
            ..Self::new(p.status.code(), p.code, p.message)
        }
    }
}
impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Self::usage(obi::reason(&error))
    }
}
impl Error {
    fn output(error: io::Error) -> Self {
        if error.kind() == io::ErrorKind::BrokenPipe {
            Self::new(0, "", "")
        } else {
            error.into()
        }
    }
}
/// A document argument in a command ob prints for copying: standard input,
/// which cannot be read twice, as its placeholder, and a path that starts
/// with - spelled so it is not read as an option (STYLE S6).
fn copyable(doc: &str) -> std::borrow::Cow<'_, str> {
    if doc == "-" {
        "<obi>".into()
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
fn load(name: &str) -> Result<Loaded> {
    let loaded = obi::Reader::default().read(name)?;
    admit(name, loaded)
}
/// Read a document within what remains of a deadline, as ob invoke does,
/// keeping each failure's code ([Error::coded]). A local file or standard
/// input is read on a worker, so Ctrl-C and the deadline still end a read
/// that blocks.
async fn load_within(name: &str, timeout: Option<std::time::Duration>) -> Result<Loaded> {
    let loaded = if obi::is_url(name) {
        fetch::load(name, timeout).await?
    } else {
        let path = name.to_owned();
        read_on_worker(move || obi::Reader::default().read(&path).map_err(Error::coded)).await?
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
fn suggestion<'a>(given: &str, names: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    let length = given.chars().count();
    let max = length / 3;
    names
        .filter(|name| name.chars().count().abs_diff(length) <= max)
        .map(|name| (crate::validate::distance(given, name), name))
        .filter(|(distance, _)| *distance <= max)
        .min_by_key(|(distance, _)| *distance)
        .map(|(_, name)| name)
}
fn rules(validation: &DocumentValidation) -> String {
    let evidence = match validation.report().conclusion {
        Conformance::NonConformant => Evidence::Violated,
        _ => Evidence::Inconclusive,
    };
    validation
        .report()
        .evidence
        .iter()
        .filter(|(_, v)| **v == evidence)
        .map(|(k, _)| *k)
        .collect::<Vec<_>>()
        .join(", ")
}
fn carrier(raw: &str) -> std::borrow::Cow<'_, str> {
    if raw.contains(['\n', '\r']) {
        text::compact(raw).into()
    } else {
        raw.into()
    }
}

/// Read on a worker outside the Tokio blocking pool. Dropping a pending
/// terminal/pipe read must not keep the CLI alive at runtime shutdown.
fn reader_job<T: Send + 'static>(
    read: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<tokio::sync::oneshot::Receiver<Result<T>>> {
    let (reply, receive) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .name("ob read".into())
        .spawn(move || {
            let _ = reply.send(read());
        })?;
    Ok(receive)
}
async fn read_on_worker<T: Send + 'static>(
    read: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    reader_job(read)?
        .await
        .map_err(|_| Error::usage("input reader stopped"))?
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
