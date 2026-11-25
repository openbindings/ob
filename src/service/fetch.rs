use super::*;
use crate::network::{self, Failure, Reason, Served};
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

/// Read a document by URL within what remains of a deadline, if one is set,
/// for ob invoke, keeping each failure's code.
pub(super) async fn load(
    name: &str,
    timeout: Option<Duration>,
    warnings: &Warnings,
) -> Result<Loaded> {
    let started = Instant::now();
    let served = read(name, timeout)
        .await
        .map_err(|failure| match failure.reason {
            Reason::TimedOut if timeout.is_some_and(|t| started.elapsed() >= t) => {
                deadline_while_reading(name)
            }
            _ => Problem::from(failure).into(),
        })?;
    if let Some(warning) = served.media_warning() {
        warnings.warn(warning);
    }
    obi::Versioned {
        text: served.bytes,
        validation: served.validation,
    }
    .loaded(name)
    .map_err(Error::from)
}
/// A document URL, read by ob's network policy within the deadline, if any.
async fn read(name: &str, timeout: Option<Duration>) -> std::result::Result<Served, Failure> {
    let limit = timeout.map_or(network::DEADLINE, |t| t.min(network::DEADLINE));
    network::document(&network::client()?, name, limit).await
}
/// The deadline passed while ob was still reading the document, before any
/// call opened: a read failure (STYLE S4), and nothing was sent.
pub(super) fn deadline_while_reading(name: &str) -> Error {
    Error::new(
        2,
        "ERR_DOCUMENT_UNREADABLE",
        format!(
            "cannot read {}: the --timeout deadline passed while ob was reading it; nothing was sent",
            obi::label(name)
        ),
    )
}

pub(super) fn unsupported(name: &str, version: &str) -> Error {
    Error::new(
        3,
        "ERR_UNSUPPORTED_VERSION",
        format!(
            "{} declares OpenBindings {}, outside the 0.2 line this ob reads",
            obi::label(name),
            text::visible(version)
        ),
    )
}
/// For a response that is an OpenAPI description rather than an OBI, the
/// route that describes it in an OBI: a source of the built-in kind, which
/// reads OpenAPI descriptions (docs/kinds/example.openapi@1.md). `name` is
/// the document as given: the kind fetches a URL, and a file or standard
/// input is embedded as ob source add's help embeds one, so ob show and
/// ob validate give the same route for what they read (e2e4-newcomer F4).
pub(crate) fn openapi_route(v: &openbindings::DocumentValidation, name: &str) -> Option<String> {
    let root = v.document()?.value().view();
    let kind = crate::kinds::OPENAPI;
    let add = format!("ob source add '<obi>' '<key>' --kind {kind} --data");
    if !obi::is_url(name) {
        let file = (name != "-").then_some(name);
        return openapi_embedding(root, file, &format!("{add} -"));
    }
    is_openapi(root).then(|| {
        // A URL whose query was left out of messages is a placeholder here.
        let url = if text::public_url(name) == name {
            quoted(name)
        } else {
            "\"<url>\"".into()
        };
        stands_for(&format!(
            "{add} {}",
            text::shell(&format!("{{\"fetch\":{url}}}"))
        ))
    })
}
/// For `value`, the content of `file`, that is an OpenAPI description, the
/// route that embeds it: `add`, the ob source add command that takes the data
/// from standard input. A description with no file to read again is read from
/// the placeholder.
pub(crate) fn openapi_embedding(
    value: openbindings::JsonRef<'_>,
    file: Option<&str>,
    add: &str,
) -> Option<String> {
    let file = file.map_or("'<file>'".into(), text::document_argument);
    is_openapi(value).then(|| stands_for(&format!("jq '{{artifact: .}}' {file} | {add}")))
}
fn is_openapi(value: openbindings::JsonRef<'_>) -> bool {
    let version = value.get("openapi");
    version.is_some_and(|version| version.as_str().is_some())
}
fn stands_for(command: &str) -> String {
    format!("it is an OpenAPI description, which a source of an OBI can stand for:\n    {command}")
}
