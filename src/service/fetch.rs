use super::*;
use crate::network::{self, Failure, Served};
use reqwest::Url;
use std::time::Duration;

/// One spelling for each document a URL reads: an origin as its serialization
/// (lowercase scheme and host, no default port, no trailing slash), and any
/// other URL as it is requested, without the fragment no request carries.
pub(crate) fn document_key(name: &str) -> Result<String> {
    let mut url = parse_url(name)?;
    if network::is_origin(name) {
        return Ok(url.origin().ascii_serialization());
    }
    url.set_fragment(None);
    Ok(url.into())
}

pub(super) fn parse_url(s: &str) -> Result<Url> {
    let rest = s.split_once("://").map_or("", |(_, rest)| rest);
    let authority = &rest[..rest.find(['/', '?', '#']).unwrap_or(rest.len())];
    let bad = || {
        let why = if authority.contains('@') {
            "carries a user name or password"
        } else {
            "needs a valid host and port in an absolute URL"
        };
        Error::usage(format!("document URL {} {why}", text::public_url(s)))
            .hint("give an absolute http:// or https:// URL without credentials")
    };
    let url = Url::parse(s).map_err(|_| bad())?;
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

/// Read a document by URL within what remains of a deadline, if one is set,
/// for ob invoke, keeping each failure's code.
pub(super) async fn load(
    name: &str,
    timeout: Option<Duration>,
    warnings: &Warnings,
) -> Result<Loaded> {
    let served = match interfaces::of_an_address(name) {
        Some(read) => read?,
        None => read(name, timeout).await.map_err(Problem::from)?,
    };
    for warning in served.warnings() {
        warnings.warn(warning);
    }
    obi::Versioned {
        origin: Some(interfaces::served(name, served.redirected.as_deref())),
        text: served.bytes,
        validation: served.validation,
        by: served.by,
    }
    .loaded(name)
    .map_err(Error::from)
}
/// The same document for the words of a call, which are read before it begins.
pub(crate) fn served(
    name: &str,
    timeout: Option<Duration>,
) -> std::result::Result<Served, Problem> {
    let served = runtime().map(|runtime| runtime.block_on(read(name, timeout)));
    served.map_err(told)?.map_err(Problem::from)
}
/// A document URL, read by ob's network policy within the deadline, if any.
async fn read(name: &str, timeout: Option<Duration>) -> std::result::Result<Served, Failure> {
    let limit = timeout.map_or(network::DEADLINE, |t| t.min(network::DEADLINE));
    network::document(&network::Client::default(), name, limit).await
}
/// The deadline passed while ob was still reading the document, before any
/// call opened: a read failure (STYLE S4), and the call was not sent.
pub(super) fn deadline_while_reading(name: &str) -> Error {
    Error::new(
        2,
        "ERR_DOCUMENT_UNREADABLE",
        format!(
            "cannot read {}: the --timeout deadline passed while ob was reading it; the call was not sent",
            obi::label(name)
        ),
    ).hint("give a longer --timeout or a local document")
}

pub(super) fn unsupported(name: &str, version: &str) -> Error {
    Error::new(
        3,
        "ERR_UNSUPPORTED_VERSION",
        format!(
            "{} declares OpenBindings {}, outside the {} line this ob reads",
            obi::label(name),
            text::visible(version),
            openbindings::SUPPORTED_LINE
        ),
    )
}
