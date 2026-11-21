use super::*;
use crate::network::{self, Failure, Reason, Served};
use openbindings::{VersionDecision, check_version};
use reqwest::Url;
use std::time::{Duration, Instant};

/// One spelling for each document a URL reads: an origin as its serialization
/// (lowercase scheme and host, no default port, no trailing slash), and any
/// other URL as it is requested, without the fragment no request carries.
pub(super) fn document_key(name: &str) -> Result<String> {
    let mut url = parse_url(name)?;
    if network::is_origin(name) {
        return Ok(url.origin().ascii_serialization());
    }
    url.set_fragment(None);
    Ok(url.into())
}

pub(super) fn parse_url(s: &str) -> Result<Url> {
    let bad = || Error::usage("expected an absolute http:// or https:// URL without credentials");
    let url = Url::parse(s).map_err(|_| bad())?;
    let rest = s.split_once("://").map_or("", |(_, rest)| rest);
    let authority = &rest[..rest.find(['/', '?', '#']).unwrap_or(rest.len())];
    if !obi::is_url(s)
        || authority.is_empty()
        || authority.contains('@')
        || authority.ends_with(':')
        || !url.has_host()
        || !url.username().is_empty()
        || url.password().is_some()
        || s.contains('\\')
        || s.bytes().any(|b| b <= 32 || b == 127)
    {
        return Err(bad());
    }
    Ok(url)
}

/// Read a document by URL within what remains of a deadline, if one is set.
pub(super) async fn load(name: &str, timeout: Option<Duration>) -> Result<Loaded> {
    let started = Instant::now();
    let served = read(name, timeout)
        .await
        .map_err(|failure| match failure.reason {
            Reason::TimedOut if timeout.is_some_and(|t| started.elapsed() >= t) => {
                deadline_while_reading(name)
            }
            _ => Problem::from(failure).into(),
        })?;
    Ok(obi::Versioned {
        text: served.bytes,
        validation: served.validation,
    }
    .loaded(name)?)
}
/// A document URL, read by ob's network policy within the deadline, if any.
async fn read(name: &str, timeout: Option<Duration>) -> std::result::Result<Served, Failure> {
    let limit = timeout.map_or(network::DEADLINE, |t| t.min(network::DEADLINE));
    network::document(&network::client()?, name, limit).await
}
/// The deadline passed after the call opened: it may have taken effect.
pub(super) fn timed_out() -> Error {
    Error::new(1, "ERR_CANCELLED", "the deadline for the call passed")
}
/// The deadline passed while ob was still reading the document, before any
/// call opened: a read failure (STYLE S4), and nothing was sent.
pub(super) fn deadline_while_reading(name: &str) -> Error {
    Error::usage(format!(
        "cannot read {}: the --timeout deadline passed while ob was reading it; nothing was sent",
        document_label(name)
    ))
}
/// A document argument as a message names it (STYLE S3): a URL without its
/// query or fragment, standard input as `<stdin>`.
fn document_label(name: &str) -> std::borrow::Cow<'_, str> {
    if obi::is_url(name) {
        text::public_url(name)
    } else {
        text::visible(obi::name(name))
    }
}

pub(super) fn unsupported(name: &str, version: &str) -> Error {
    Error::new(
        3,
        "ERR_UNSUPPORTED_VERSION",
        format!(
            "{} declares OpenBindings {}, outside the 0.2 line this ob reads",
            document_label(name),
            text::visible(version)
        ),
    )
}
pub(super) fn run(m: &ArgMatches) -> Result<u8> {
    let name = arg(m, "url");
    // -o - is standard output, as - is for every document filter (R5).
    let out = m
        .get_one::<String>("out")
        .map(String::as_str)
        .filter(|path| *path != "-");
    let force = m.get_flag("force");
    if !obi::is_url(name) {
        return Err(Error::usage(format!(
            "{} is not an http or https URL",
            text::visible(name)
        ))
        .hint("ob fetch --help shows the syntax"));
    }
    network::checked_url(name).map_err(Problem::from)?;
    if let Some(path) = out
        && !force
        && std::fs::symlink_metadata(path).is_ok()
    {
        return Err(exists(path));
    }
    // A sign-in refusal gets the hint every command gives (R1).
    let served = runtime()?.block_on(async {
        tokio::select! { biased;
            signal = tokio::signal::ctrl_c() => {
                signal?;
                Err(cancelled(out))
            }
            served = read(name, None) => served.map_err(|f| Error::from(Problem::from(f))),
        }
    })?;
    save(served, name, out, force)
}
/// Ctrl-C while the document was being read: nothing was saved or printed.
fn cancelled(out: Option<&str>) -> Error {
    let consequence = match out {
        Some(path) => format!("; {} was not written", text::visible(path)),
        None => String::new(),
    };
    Error::new(130, "", format!("cancelled{consequence}"))
}
fn exists(path: &str) -> Error {
    Error::new(
        3,
        "",
        format!(
            "{} already exists; give --force to replace it",
            text::visible(path)
        ),
    )
}
fn summary(d: &Served, name: &str, out: Option<&str>) -> Result<Option<String>> {
    let unsupported = |version: &str| -> Result<Option<String>> {
        writeln!(
            io::stderr(),
            "warning: {name} declares OpenBindings {}; this ob reads 0.2",
            text::visible(version)
        )?;
        Ok(None)
    };
    let v = match &d.validation {
        Ok(v) => v,
        Err(r) => return unsupported(r.declared()),
    };
    let missing = || Error::usage(format!("{name} declares no OpenBindings version"));
    let version = declaration::from_document(v, &d.bytes).ok_or_else(missing)?;
    match check_version(&version) {
        VersionDecision::Supported => (),
        VersionDecision::Unsupported => return unsupported(&version),
        VersionDecision::Malformed => return Err(missing()),
    }
    if v.report().conclusion != Conformance::Conformant {
        let state = if v.report().conclusion == Conformance::NonConformant {
            "document is non-conformant"
        } else {
            "document conformance is undetermined"
        };
        writeln!(
            io::stderr(),
            "warning: {state} ({}); ob validate {} lists the findings",
            rules(v),
            text::shell(out.unwrap_or(name))
        )?;
    }
    Ok(v.conformant()
        .map(|doc| {
            [doc.name(), doc.version()]
                .into_iter()
                .flatten()
                .map(text::visible)
                .collect::<Vec<_>>()
                .join(" ")
        })
        .filter(|label| !label.is_empty()))
}
fn save(d: Served, name: &str, out: Option<&str>, force: bool) -> Result<u8> {
    let mut labels: Vec<_> = summary(&d, &text::public_url(name), out)?
        .into_iter()
        .collect();
    if let Some(path) = out {
        crate::storage::create(path, &d.bytes, force).map_err(|e| match e {
            crate::error::Error::Command(Status::Refused, _) if !force => exists(path),
            other => Error::from(other),
        })?;
        if let Some(endpoint) = d.endpoint {
            labels.push(format!("from {endpoint}"));
        }
        let suffix = if labels.is_empty() {
            String::new()
        } else {
            format!(" ({})", labels.join(", "))
        };
        crate::output::summary(
            &mut io::stderr().lock(),
            format_args!("wrote {}{suffix}", text::visible(path)),
        )?;
    } else {
        io::stdout()
            .lock()
            .write_all(&d.bytes)
            .map_err(Error::output)?;
    }
    Ok(0)
}
