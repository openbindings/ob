//! Read a description once and ask the built-in readers which kind takes it.
use super::*;
use crate::kinds::{DescriptionHints, DescriptionInput, Ingested, Retrieval};
use crate::network;
use std::io::Read;

struct Hints<'a>(&'a ArgMatches);
impl DescriptionHints for Hints<'_> {
    fn piped(&self, location: &str) -> String {
        add::piped(self.0, location)
    }
    fn add(&self, options: &str) -> String {
        format!(
            "ob source add {} {}{options}",
            hint_document(one(self.0, "obi")),
            text::shell(one(self.0, "key"))
        )
    }
}
/// Bytes `--from` gave: as many as the kinds read and one more; the size
/// the file or the response said they have, if it said; and for a URL, the
/// URI that served them.
struct Bytes {
    html: bool,
    bytes: Vec<u8>,
    size: Option<u64>,
    served: Option<String>,
    moved: Option<String>,
    redirected: Option<String>,
}

pub(super) fn ingest(
    m: &ArgMatches,
    from: &str,
    warnings: &Warnings,
    builtins: &Registry,
) -> Result<Ingested> {
    let named = arg(m, "kind");
    let readers = builtins.description_readers(named);
    let shown = shown(from);
    // Input no built-in kind can read is trouble with what was given
    // (exit 2), as a document that is not an OpenAPI description was
    // before ingestion moved behind the kinds.
    let unrecognised = || {
        Error::usage(format!(
            "no built-in kind recognises {shown} as a source description; nothing was written"
        ))
    };
    if readers.is_empty() {
        let Some(kind) = named else {
            return Err(unrecognised());
        };
        let mut error = Error::usage(format!(
            "no built-in reader takes descriptions for {}; give the data of {} with --data",
            text::visible(kind),
            text::visible(kind)
        ));
        let kinds = builtins
            .iter()
            .filter(|p| p.description_reader().is_some())
            .map(Provider::kind);
        for close in crate::names::close_kinds(kind, kinds) {
            error
                .hints
                .push(format!("did you mean {}?", text::visible(close)));
        }
        return Err(error);
    }

    let hints = Hints(m);
    let local = if obi::is_url(from) {
        None
    } else {
        let limit = readers
            .iter()
            .map(|r| r.retrieval().limit)
            .max()
            .unwrap_or_default();
        Some(local(from, limit)?)
    };
    let mut fetched = std::collections::HashMap::new();
    let mut first_error = None;
    let mut redirect = None;
    let mut html_page = None;
    let chosen = arg(m, "location");
    for reader in readers {
        if let Some(location) = chosen
            && let Err(reason) = reader.check_location(location)
        {
            first_error.get_or_insert_with(|| Error::usage(reason));
            continue;
        }
        let policy = reader.retrieval();
        let bytes = if let Some(bytes) = &local {
            bytes
        } else {
            match fetched
                .entry(policy)
                .or_insert_with(|| fetch(from, policy, || reader.sign_in(from, &hints)))
            {
                Ok(bytes) => bytes,
                Err(error) => {
                    first_error.get_or_insert_with(|| error.clone());
                    continue;
                }
            }
        };
        redirect = bytes.moved.clone();
        let served = bytes.served.as_deref();
        if bytes.html {
            html_page = served.map(|url| text::public_url(url).into_owned());
        }
        let location = chosen.or(served);
        let input = DescriptionInput {
            from,
            shown: &shown,
            bytes: &bytes.bytes,
            size: bytes.size,
            location,
            served,
            moved: bytes.moved.as_deref(),
            redirected: bytes.redirected.as_deref(),
            key: one(m, "key"),
            named,
            dry_run: flag(m, "dry-run"),
            hints: &hints,
        };
        match reader.ingest(&input) {
            Ok(Some(ingested)) => return Ok(ingested),
            Ok(None) => {}
            Err(error) => {
                first_error.get_or_insert_with(|| error.into());
            }
        }
    }
    if let Some(moved) = redirect {
        warnings.warn(moved);
    }
    if let Some(url) = html_page {
        return Err(
            Error::usage(format!("{url} served an HTML page; nothing was written"))
                .hint("give --from the URL of the raw source description"),
        );
    }
    Err(first_error.unwrap_or_else(unrecognised))
}

impl From<crate::kinds::DescriptionError> for Error {
    fn from(e: crate::kinds::DescriptionError) -> Self {
        Self {
            status: if e.refused {
                Status::Refused
            } else {
                Status::Trouble
            },
            code: e.code,
            message: e.message,
            hints: e.hints,
            details: vec![],
        }
    }
}

/// How messages name what `--from` gives (STYLE S4): a URL without its
/// query or fragment, which can hold a secret, a file by its name, and
/// standard input.
fn shown(from: &str) -> String {
    if obi::is_url(from) {
        text::public_url(from).into_owned()
    } else if from == "-" {
        "standard input".into()
    } else {
        text::name(from).into_owned()
    }
}

/// Read a URL with the response policy and sign-in hint supplied by its reader.
fn fetch(url: &str, policy: &'static Retrieval, sign_in: impl FnOnce() -> String) -> Result<Bytes> {
    let read = network::Session::default()
        .description(url, policy)
        .map_err(|failure| match &failure.reason {
            network::Reason::Gated { status, place } => {
                obi::gated_with_hint(place, *status, sign_in()).into()
            }
            network::Reason::Other(obi::Unread::NotFound) => {
                Error::from(obi::Problem::from(failure))
                    .hint("check the URL, or give a file with --from FILE --location URL")
            }
            _ => Error::from(obi::Problem::from(failure)),
        })?;
    Ok(Bytes {
        html: read.media_type == "text/html" && looks_like_html(&read.fetched.bytes),
        moved: read.moved,
        redirected: read.redirected,
        bytes: read.fetched.bytes,
        size: read.length,
        served: Some(read.fetched.uri),
    })
}

fn looks_like_html(bytes: &[u8]) -> bool {
    let mut body = bytes
        .strip_prefix(b"\xef\xbb\xbf")
        .unwrap_or(bytes)
        .trim_ascii_start();
    while let Some(comment) = body.strip_prefix(b"<!--") {
        let Some(end) = comment.windows(3).position(|bytes| bytes == b"-->") else {
            return false;
        };
        body = comment[end + 3..].trim_ascii_start();
    }
    [
        "<!doctype html",
        "<html",
        "<head",
        "<body",
        "<frameset",
        "<title",
        "<meta",
        "<script",
        "<style",
        "<div",
        "<h1",
        "<p",
    ]
    .iter()
    .any(|tag| {
        body.get(..tag.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(tag.as_bytes()))
            && body
                .get(tag.len())
                .is_some_and(|b| b.is_ascii_whitespace() || matches!(b, b'>' | b'/'))
    })
}

/// A description in a file, or on standard input, read to one byte past the
/// kinds' document limit; a file says its size.
fn local(from: &str, limit: usize) -> Result<Bytes> {
    let limit = limit as u64 + 1;
    let mut bytes = Vec::new();
    let size = if from == "-" {
        std::io::stdin()
            .lock()
            .take(limit)
            .read_to_end(&mut bytes)
            .map_err(|e| {
                Error::usage(format!("cannot read standard input: {}", obi::reason(&e)))
            })?;
        None
    } else {
        let unread =
            |e: std::io::Error| Error::usage(crate::values::unreadable("--from", from, &e));
        let file = obi::open(from).map_err(unread)?;
        let size = file
            .metadata()
            .ok()
            .filter(|meta| meta.is_file())
            .map(|meta| meta.len());
        file.take(limit).read_to_end(&mut bytes).map_err(unread)?;
        size
    };
    Ok(Bytes {
        bytes,
        size,
        html: false,
        served: None,
        moved: None,
        redirected: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The matches of `ob source add` with `args`.
    fn add(args: &[&str]) -> ArgMatches {
        let words = ["ob", "source", "add"].iter().chain(args);
        let mut matches = crate::commands::root().try_get_matches_from(words).unwrap();
        while let Some((_, nested)) = matches.remove_subcommand() {
            matches = nested;
        }
        matches
    }

    fn redirected(
        moved: String,
        asked: &str,
        served: &str,
        server: &str,
        m: &ArgMatches,
    ) -> Warning {
        let bytes = format!(
            r#"{{"openapi":"3.1.0","info":{{"title":"Ledger","version":"1"}},"servers":[{{"url":"{server}"}}],"paths":{{"/ping":{{"get":{{"responses":{{"204":{{"description":"Done"}}}}}}}}}}}}"#
        );
        let input = DescriptionInput {
            from: asked,
            shown: asked,
            bytes: bytes.as_bytes(),
            size: None,
            location: arg(m, "location").or(Some(served)),
            served: Some(served),
            moved: Some(&moved),
            redirected: Some(&moved),
            key: "ledger",
            named: None,
            dry_run: flag(m, "dry-run"),
            hints: &Hints(m),
        };
        let reader = crate::installed_kinds::builtins()
            .description_readers(None)
            .pop()
            .unwrap();
        reader
            .ingest(&input)
            .unwrap()
            .unwrap()
            .warnings
            .into_iter()
            .next()
            .unwrap()
            .into()
    }

    #[test]
    fn from_without_a_builtin_reader_refuses_before_reading() {
        let m = add(&["doc", "s", "--from", "missing"]);
        let registry = crate::source_cases::test_registry();
        let error = ingest(&m, "missing", &Warnings::default(), &registry)
            .err()
            .unwrap();
        assert_eq!(
            error.message,
            "no built-in kind recognises missing as a source description; nothing was written"
        );
    }
    #[test]
    fn unrelated_documents_get_a_kind_neutral_refusal() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("service.yaml");
        let name = path.to_str().unwrap();
        let m = add(&["doc", "s", "--from", name]);
        for contents in [r#"{"asyncapi":"3.0.0"}"#, "asyncapi: 3.0.0\n"] {
            std::fs::write(&path, contents).unwrap();
            let error = ingest(
                &m,
                name,
                &Warnings::default(),
                &crate::installed_kinds::builtins(),
            )
            .err()
            .unwrap();
            assert_eq!(error.status, Status::Trouble);
            assert_eq!(
                error.message,
                format!(
                    "no built-in kind recognises {} as a source description; nothing was written",
                    text::name(name)
                )
            );
        }
    }
    /// A description served by another origin moves the base its relative
    /// servers resolve against: the warning names the origin calls and
    /// their credentials go to, and the hint keeps the URL given as the
    /// location. Absolute servers still report the location used for refreshes.
    #[test]
    fn a_redirect_that_moves_relative_servers_names_where_calls_go() {
        let moved = || {
            "http://a.test/docs was served by http://cdn.test/ledger.json, after a redirect"
                .to_owned()
        };
        let served = "http://cdn.test/ledger.json";
        let m = add(&["cdn.obi.json", "ledger", "--from", "http://a.test/docs"]);
        let warning = redirected(moved(), "http://a.test/docs", served, "/v1", &m);
        assert_eq!(
            crate::output::lines(&[warning]),
            [
                "warning: http://a.test/docs was served by http://cdn.test/ledger.json, after a redirect; ob recorded that URL as source ledger's location, which refresh hints read from; relative servers resolve against it, so calls through them, and their credentials, go to http://cdn.test",
                "hint: to record a different URL, use --location:",
                "    ob source add cdn.obi.json ledger --from http://a.test/docs --location http://a.test/docs --replace",
            ]
        );
        let m = add(&[
            "cdn.obi.json",
            "ledger",
            "--from",
            "http://a.test/docs?key=k",
        ]);
        let warning = redirected(moved(), "http://a.test/docs?key=k", served, "/v1", &m);
        let lines = crate::output::lines(&[warning]).join("\n");
        assert!(
            lines.contains("set DESCRIPTION_URL to the URL to read"),
            "{lines}"
        );
        assert!(!lines.contains("key=k"), "{lines}");
        let m = add(&[
            "cdn.obi.json",
            "ledger",
            "--from",
            "http://a.test/docs",
            "--location",
            "http://a.test/docs",
        ]);
        let warning = redirected(moved(), "http://a.test/docs", served, "/v1", &m);
        let lines = crate::output::lines(&[warning]);
        assert_eq!(
            lines,
            [
                "warning: http://a.test/docs was served by http://cdn.test/ledger.json, after a redirect; ob recorded http://a.test/docs as source ledger's location, which refresh hints read from; relative servers resolve against the location given with --location"
            ]
        );
        let warning = redirected(
            moved(),
            "http://a.test/docs",
            served,
            "https://api.test/v1",
            &m,
        );
        assert_eq!(
            crate::output::lines(&[warning]),
            [
                "warning: http://a.test/docs was served by http://cdn.test/ledger.json, after a redirect; ob recorded http://a.test/docs as source ledger's location, which refresh hints read from"
            ]
        );
    }
}
