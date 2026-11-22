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
/// The summary's label for a saved document, its name and version, and the
/// warnings about what was served, which follow the summary (STYLE S2).
fn summary(d: &Served, name: &str, out: Option<&str>) -> Result<(Option<String>, Vec<String>)> {
    let mut warnings = vec![];
    // HTTP Discovery names the media types for the well-known path; no rule
    // names one for a document at a URL of its own.
    if let (Some(media), Some(endpoint)) = (&d.unnamed_media_type, &d.endpoint) {
        let served = if media.is_empty() {
            "with no media type".to_owned()
        } else {
            format!("as {media}")
        };
        warnings.push(format!(
            "{endpoint} served the OBI {served}; HTTP Discovery (DISC-S-02) asks for application/vnd.openbindings+json, or application/json"
        ));
    }
    let unsupported = |version: &str, mut warnings: Vec<String>| {
        warnings.push(format!(
            "{name} declares OpenBindings {}; this ob reads 0.2",
            text::visible(version)
        ));
        Ok((None, warnings))
    };
    let v = match &d.validation {
        Ok(v) => v,
        Err(r) => return unsupported(r.declared(), warnings),
    };
    let missing = || {
        let mut err = Error::usage(format!("{name} declares no OpenBindings version"));
        err.hints.extend(openapi_route(v, name));
        err
    };
    let version = declaration::from_document(v, &d.bytes).ok_or_else(missing)?;
    match check_version(&version) {
        VersionDecision::Supported => (),
        VersionDecision::Unsupported => return unsupported(&version, warnings),
        VersionDecision::Malformed => return Err(missing()),
    }
    if v.report().conclusion != Conformance::Conformant {
        let state = if v.report().conclusion == Conformance::NonConformant {
            "document is non-conformant"
        } else {
            "document conformance is undetermined"
        };
        warnings.push(format!(
            "{state} ({}); ob validate {} lists the findings",
            rules(v),
            text::shell(out.unwrap_or(name))
        ));
    }
    let label = v
        .conformant()
        .map(|doc| {
            [doc.name(), doc.version()]
                .into_iter()
                .flatten()
                .map(text::visible)
                .collect::<Vec<_>>()
                .join(" ")
        })
        .filter(|label| !label.is_empty());
    Ok((label, warnings))
}
/// For a response that is an OpenAPI description rather than an OBI, the
/// route that describes it in an OBI: a source of the built-in kind, which
/// reads OpenAPI descriptions (docs/kinds/example.openapi@1.md). `name` is
/// the document as given: the kind fetches a URL, and a file or standard
/// input is embedded as ob source add's help embeds one, so ob show and
/// ob validate give the same route for what they read (e2e4-newcomer F4).
pub(crate) fn openapi_route(v: &openbindings::DocumentValidation, name: &str) -> Option<String> {
    let root = v.document()?;
    root.value().get("openapi")?.as_str()?;
    let add = "ob source add <obi> <key> --kind example.openapi@1 --data";
    let command = if obi::is_url(name) {
        // A URL whose query was left out of messages is a placeholder here.
        let url = if text::public_url(name) == name {
            quoted(name)
        } else {
            "\"<url>\"".into()
        };
        format!("{add} {}", text::shell(&format!("{{\"fetch\":{url}}}")))
    } else {
        // Standard input cannot be read again: the file's placeholder.
        let file = match name {
            "-" => "<file>".into(),
            path => text::document_argument(path),
        };
        format!("jq '{{artifact: .}}' {file} | {add} -")
    };
    Some(format!(
        "it is an OpenAPI description, which a source of an OBI can stand for:\n    {command}"
    ))
}
/// The sources of the document at `path` whose stored context applies to it
/// now and would not apply to `next` (ob help context: the record is for
/// the source's exact entry), each with whether `next` still has the
/// source. A file ob cannot read as a document, or a store it cannot read,
/// has no context that applies to it.
fn unapplied(path: &str, next: &openbindings::DocumentValidation) -> Vec<(String, bool)> {
    let readable = |v: &openbindings::DocumentValidation| {
        v.report().evidence.get("OBI-01") == Some(&openbindings::Evidence::Met)
    };
    let (Ok(old), Some(next)) = (
        obi::Reader::default().read(path),
        next.document().filter(|_| readable(next)),
    ) else {
        return vec![];
    };
    let (Some(old_root), Ok(store)) = (
        old.validation
            .document()
            .filter(|_| readable(&old.validation)),
        store::Store::configured(),
    ) else {
        return vec![];
    };
    let entry = |root: &openbindings::JsonValue, id: &str| {
        let source = root.get("sources")?.get(id)?;
        store::Key::new(path, id, source.get("kind")?.as_str()?, source.get("data")).ok()
    };
    let old_sources = old_root.value().get("sources");
    let mut lost = vec![];
    for member in old_sources
        .and_then(openbindings::JsonRef::members)
        .into_iter()
        .flatten()
    {
        let Some(id) = member.name.as_str() else {
            continue;
        };
        let Some(key) = entry(old_root.value(), id) else {
            continue;
        };
        if !matches!(store.lookup(&key), Ok(store::Lookup::Found(_))) {
            continue;
        }
        match entry(next.value(), id) {
            Some(now) if now.same_entry(&key) => {}
            now => lost.push((id.to_owned(), now.is_some())),
        }
    }
    lost
}
fn save(d: Served, name: &str, out: Option<&str>, force: bool) -> Result<u8> {
    let (label, warnings) = summary(&d, &text::public_url(name), out)?;
    let mut labels: Vec<_> = label.into_iter().collect();
    if let Some(path) = out {
        // Read before the copy it replaces is gone.
        let lost = match &d.validation {
            Ok(next) if force => unapplied(path, next),
            _ => vec![],
        };
        crate::storage::create(path, &d.bytes, force).map_err(|e| match e {
            crate::error::Error::Command(Status::Refused, _) if !force => exists(path),
            other => Error::from(other),
        })?;
        if let Some(endpoint) = d.endpoint {
            labels.push(format!("from {endpoint}"));
        }
        let mut line = format!("wrote {}", text::visible(path));
        if !labels.is_empty() {
            line.push_str(&format!(" ({})", labels.join(", ")));
        }
        let mut err = io::stderr().lock();
        crate::output::summary(&mut err, line)?;
        for warning in &warnings {
            crate::output::diagnostic(&mut err, "warning", warning)?;
        }
        // Each source says it once: the warning states what happened, and
        // the hint after it the next step (STYLE S2, S6).
        for (id, kept) in &lost {
            let (why, next) = if *kept {
                (
                    "the new copy gives the source another kind or data",
                    format!(
                        "ob context set {} {} - stores context for it again",
                        copyable(path),
                        text::shell(id)
                    ),
                )
            } else {
                (
                    "the new copy has no such source",
                    format!(
                        "ob context remove {} {} removes it",
                        copyable(path),
                        text::shell(id)
                    ),
                )
            };
            crate::output::diagnostic(
                &mut err,
                "warning",
                format_args!(
                    "the context stored for source {} no longer applies, since {why}",
                    text::visible(id)
                ),
            )?;
            crate::output::diagnostic(&mut err, "hint", next)?;
        }
    } else {
        io::stdout()
            .lock()
            .write_all(&d.bytes)
            .map_err(Error::output)?;
        for warning in &warnings {
            crate::output::diagnostic(&mut io::stderr().lock(), "warning", warning)?;
        }
    }
    Ok(0)
}
