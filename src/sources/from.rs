//! Read a description once and ask the built-in readers which kind takes it.
use super::*;
use crate::install::interfaces;
use crate::kinds::{DescriptionHints, DescriptionInput, DescriptionText, Ingested, Retrieval};
use crate::network;
use std::io::Read;

/// How to hear from one kind, as without `--kind` the first reader's reason counts.
const LEARN: &str = "run ob kind to choose a supported kind, and give it with --kind to learn why it does not take this description";

struct Hints<'a>(&'a ArgMatches);
impl DescriptionHints for Hints<'_> {
    fn piped(&self, location: &str) -> String {
        add::piped(self.0, location)
    }
    fn add(&self, options: &str) -> String {
        SourceCommands::new(one(self.0, "obi"), one(self.0, "key")).add(options)
    }
    fn pull(&self, options: &str) -> String {
        SourceCommands::new(one(self.0, "obi"), one(self.0, "key")).pull(options)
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

impl Bytes {
    fn parse_hint(&self, from: &str, location: Option<&str>) -> String {
        if let Some(url) = self.served.as_deref() {
            let body = self
                .bytes
                .strip_prefix(b"\xef\xbb\xbf")
                .unwrap_or(&self.bytes);
            if body.trim_ascii().is_empty() {
                return format!(
                    "check that {} serves the source description",
                    text::public_url(url)
                );
            }
            return format!(
                "correct a copy of the description and add it with --from FILE --location {}",
                text::hint_url(location.unwrap_or(url))
            );
        }
        if from == "-" {
            "correct the text, or save a corrected copy and add it with --from FILE --location URL"
                .into()
        } else {
            "correct the description file and add it again".into()
        }
    }
}

pub(super) struct Source {
    pub kind: String,
    pub data: Option<JsonValue>,
    pub warnings: Vec<crate::kinds::SourceNote>,
    /// How ob names the OBI it was copied from before it runs one of its
    /// programs, if it asks.
    pub asked_about: Option<String>,
}

fn copied(m: &ArgMatches, from: &str) -> Result<Option<Source>> {
    let Some((path, fragment)) = from.rsplit_once('#') else {
        return Ok(None);
    };
    if obi::is_url(from) || path.is_empty() || path == "-" || std::path::Path::new(from).is_file() {
        return Ok(None);
    }
    let invalid = || Error::usage("--from takes a source selector of the form FILE#/sources/KEY");
    let decoded = percent_encoding::percent_decode_str(fragment)
        .decode_utf8()
        .unwrap_or_default();
    let Some(pointer) = decoded.strip_prefix("/sources/") else {
        return if std::path::Path::new(path).is_file() {
            Err(invalid())
        } else {
            Ok(None)
        };
    };
    if pointer.is_empty()
        || pointer.contains('/')
        || fluent_uri::UriRef::parse(format!("#{fragment}")).is_err()
        || decoded.parse::<openbindings::Pointer>().is_err()
    {
        return Err(invalid());
    }
    if m.contains_id("resource") {
        return Err(Error::usage(
            "--resource applies to a description, not a copied source",
        ));
    }
    if arg(m, "location").is_some() {
        return Err(Error::usage(
            "--location applies to a description; a copied source keeps its stored data",
        ));
    }
    let key = pointer.replace("~1", "/").replace("~0", "~");
    let loaded = document::read(path)?;
    let doc = readable(&loaded, path)?;
    let entry = doc
        .value()
        .get("sources")
        .and_then(|s| s.get(&key))
        .ok_or_else(|| {
            Error::usage(format!(
                "no source named {} in {}",
                json::quoted(&key),
                text::name(path)
            ))
            .hint("use ob show to list its sources and give --from FILE#/sources/KEY")
        })?;
    let kind = entry.get("kind").and_then(JsonRef::as_str).ok_or_else(|| {
        Error::usage(format!(
            "source {} in {} lacks a kind name of its own",
            json::quoted(&key),
            text::name(path)
        ))
        .hint("set its kind to a name listed by ob kind")
    })?;
    if arg(m, "kind").is_some_and(|named| named != kind) {
        return Err(Error::usage(format!(
            "the selected source has kind {}; omit --kind to use it",
            text::visible(&kind)
        )));
    }
    Ok(Some(Source {
        kind: kind.into_owned(),
        data: entry.get("data").map(|v| v.to_owned()),
        warnings: vec![],
        asked_about: interfaces::asked_about(path, loaded.origin.as_ref()),
    }))
}

pub(super) fn ingest(
    m: &ArgMatches,
    from: &str,
    warnings: &Warnings,
    builtins: &Registry,
    prior: Option<JsonRef<'_>>,
) -> Result<Source> {
    if let Some(source) = copied(m, from)? {
        return Ok(source);
    }
    let named = arg(m, "kind");
    let readers = builtins.description_readers(named);
    let shown = shown(from);
    // Input no built-in kind can read is trouble with what was given
    // (exit 2), as a document that is not an OpenAPI description was
    // before ingestion moved behind the kinds.
    let unrecognised = || {
        let Some(kind) = named.map(text::visible) else {
            return Error::usage(format!(
                "no built-in kind recognises {shown} as a source description; nothing was written"
            ))
            .hint(LEARN);
        };
        Error::usage(format!(
            "{shown} is not a description that {kind} reads; nothing was written"
        ))
        .hint(format!(
            "ob kind {kind} shows the data that its sources take"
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
    let entry = if obi::is_url(from) {
        None
    } else {
        let limit = readers
            .iter()
            .map(|r| r.retrieval().limit)
            .max()
            .unwrap_or_default();
        Some(local(from, limit)?)
    };
    // The only paths opened here come from argv. Never use a description's
    // reference as a path, even when it names a sibling of the entry.
    let mut resources = Vec::new();
    if let Some(files) = m.get_many::<String>("resource") {
        let mut remaining = crate::document_limits::BYTES
            .saturating_sub(entry.as_ref().map_or(0, |b| b.bytes.len()));
        for file in files {
            let (uri, path) = file
                .split_once('=')
                .filter(|(uri, path)| {
                    !uri.is_empty()
                        && !uri.contains(['?', '#', '@'])
                        && !path.is_empty()
                        && *path != "-"
                        && !obi::is_url(path)
                        && !path.starts_with("//")
                        && !path.starts_with('\\')
                })
                .ok_or_else(|| Error::usage("--resource takes URI=FILE with a local file"))?;
            if !std::fs::symlink_metadata(path).is_ok_and(|m| m.is_file()) {
                return Err(Error::usage(format!(
                    "--resource needs a regular local file: {}",
                    text::name(path)
                )));
            }
            let file = obi::open(path)
                .map_err(|e| Error::from(crate::values::unreadable("--resource", path, &e)))?;
            let mut bytes = Vec::new();
            file.take(remaining as u64 + 1)
                .read_to_end(&mut bytes)
                .map_err(|e| Error::from(crate::values::unreadable("--resource", path, &e)))?;
            remaining = remaining.checked_sub(bytes.len()).ok_or_else(|| {
                Error::usage("the description and its resources exceed the document byte limit")
            })?;
            resources.push((uri, bytes));
        }
    }
    let mut fetched = std::collections::HashMap::new();
    let mut first_error = None;
    let mut redirect = None;
    let mut html_page = None;
    let chosen = arg(m, "location");
    let kept = prior.and_then(|source| source.get("kind")?.as_str());
    for reader in readers {
        if let Some(location) = chosen
            && let Err(reason) = reader.check_location(location)
        {
            first_error.get_or_insert_with(|| Error::usage(reason));
            continue;
        }
        let policy = reader.retrieval();
        let bytes = if let Some(bytes) = &entry {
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
            resources: &resources,
            shown: &shown,
            bytes: &bytes.bytes,
            size: bytes.size,
            location,
            served,
            moved: bytes.moved.as_deref(),
            redirected: bytes.redirected.as_deref(),
            key: one(m, "key"),
            named,
            kept: kept.as_deref(),
            dry_run: preview(m),
            hints: &hints,
        };
        match reader.ingest(&input) {
            Ok(Some(Ingested {
                kind,
                data,
                mut warnings,
            })) => {
                if entry.is_some()
                    && chosen.is_none()
                    && let Some(old_url) = prior
                        .filter(|source| {
                            source
                                .get("kind")
                                .and_then(JsonRef::as_str)
                                .and_then(|kind| builtins.get(&kind))
                                .and_then(Provider::description_reader)
                                .is_some_and(|old| std::rc::Rc::ptr_eq(old, &reader))
                        })
                        .and_then(|source| source.get("data")?.get("location")?.as_str())
                        .filter(|url| obi::is_url(url))
                {
                    let origin = if from == "-" {
                        "standard input"
                    } else {
                        "a file"
                    };
                    let action = if preview(m) { "would drop" } else { "drops" };
                    warnings.push(
                        crate::kinds::SourceNote::new(format!(
                            "replacing source {} from {origin} {action} its recorded location {}",
                            text::visible(input.key),
                            text::public_url(&old_url)
                        ))
                        .hints(vec![format!(
                            "to retain that location, give --location {}",
                            text::hint_url(&old_url)
                        )]),
                    );
                }
                return Ok(Source {
                    kind: kind.to_owned(),
                    data: Some(data),
                    warnings,
                    asked_about: None,
                });
            }
            Ok(None) => {
                #[derive(serde::Deserialize)]
                struct Obi {
                    openbindings: String,
                }
                if serde_json::from_slice::<Obi>(&bytes.bytes)
                    .is_ok_and(|doc| !doc.openbindings.is_empty())
                {
                    return Err(unrecognised()
                        .hint("to copy a source from an OBI file, use --from FILE#/sources/KEY"));
                }
            }
            Err(error) => {
                // Why the kind of this text refuses it counts for more than
                // why another kind could not read it.
                let text = DescriptionText::Unparsed(&bytes.bytes);
                let recognised = reader.recognise(text).is_some();
                if recognised {
                    first_error = None;
                }
                first_error.get_or_insert_with(|| {
                    let mut error = Error::from(error);
                    // Keep the reader's more specific remedies, such as reducing a
                    // description that exceeded its limits. Read and fetch failures
                    // before ingestion already have their own recovery paths.
                    if error.status == Status::Trouble
                        && error.code.is_empty()
                        && error.hints.is_empty()
                        && error.message.starts_with(&format!("cannot read {shown}: "))
                    {
                        error.hints.push(bytes.parse_hint(from, arg(m, "location")));
                        if named.is_none() && !recognised {
                            error.hints.push(LEARN.into());
                        }
                    }
                    error
                });
                if recognised {
                    break;
                }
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
            unread: None,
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
            network::Reason::Gated {
                status,
                place,
                bearer: true,
            } => obi::gated_with_hint(place, *status, sign_in()).into(),
            network::Reason::Gated {
                status,
                place,
                bearer: false,
            } => obi::gated_with_hint(place, *status, policy.sign_in.to_owned()).into(),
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
                    .hint("give --from a readable description file")
            })?;
        None
    } else {
        let unread = |e: std::io::Error| Error::from(crate::values::unreadable("--from", from, &e));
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
            resources: &[],
            shown: asked,
            bytes: bytes.as_bytes(),
            size: None,
            location: arg(m, "location").or(Some(served)),
            served: Some(served),
            moved: Some(&moved),
            redirected: Some(&moved),
            key: "ledger",
            named: None,
            kept: None,
            dry_run: preview(m),
            hints: &Hints(m),
        };
        let reader = crate::installed_kinds::builtins()
            .description_readers(None)
            .swap_remove(0);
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

    /// A description gets its edition's kind, and --kind names a kind for a
    /// description of its edition alone. A refresh without --kind moves a
    /// 3.0 or 3.1 source to the new edition's kind, but refuses to move a
    /// 3.2 source to another edition's, or a source of the retired 3.2
    /// kind to any. A --kind given is deliberate.
    #[test]
    fn a_refresh_moves_a_3_2_or_retired_source_only_by_name() {
        use openbindings_openapi::{KIND_30, KIND_31, KIND_32};
        const RETIRED: &str = "local.openapi-3.2.r3";
        assert_eq!(KIND_32, "local.openapi-3.2.r5");
        let m = add(&["doc", "api", "--from", "api.json"]);
        let reader = crate::installed_kinds::builtins()
            .description_readers(None)
            .swap_remove(0);
        let ingest = |version: &str, named, kept| {
            let bytes = format!(
                r#"{{"openapi":"{version}","info":{{"title":"Ledger","version":"1"}},"servers":[{{"url":"https://ledger.example"}}],"paths":{{}}}}"#
            );
            let input = DescriptionInput {
                from: "api.json",
                resources: &[],
                shown: "api.json",
                bytes: bytes.as_bytes(),
                size: None,
                location: None,
                served: None,
                moved: None,
                redirected: None,
                key: "api",
                named,
                kept,
                dry_run: false,
                hints: &Hints(&m),
            };
            reader
                .ingest(&input)
                .map(|ingested| ingested.expect("an OpenAPI description").kind)
        };
        for (version, named, kept, kind) in [
            ("3.2.0", None, None, KIND_32),
            ("3.2.0", Some(KIND_32), None, KIND_32),
            ("3.2.0", None, Some(KIND_32), KIND_32),
            ("3.2.0", None, Some(KIND_31), KIND_32),
            ("3.2.0", Some(KIND_32), Some(RETIRED), KIND_32),
            ("3.1.0", Some(KIND_31), Some(KIND_32), KIND_31),
            ("3.1.0", Some(KIND_31), Some(RETIRED), KIND_31),
            ("3.1.0", None, Some(KIND_30), KIND_31),
            ("3.0.3", None, Some(KIND_31), KIND_30),
        ] {
            assert_eq!(
                ingest(version, named, kept).unwrap(),
                kind,
                "{version} {named:?} {kept:?}"
            );
        }
        let named = ingest("3.1.0", Some(KIND_32), None).unwrap_err();
        assert!(!named.refused);
        assert_eq!(
            named.message,
            "api.json is an OpenAPI 3.1.0 description, which local.openapi-3.1.r4 reads, not local.openapi-3.2.r5"
        );
        let old = ingest("3.2.0", Some(RETIRED), None).unwrap_err();
        assert!(!old.refused);
        assert_eq!(
            old.message,
            "api.json is an OpenAPI 3.2.0 description, which local.openapi-3.2.r5 reads, not local.openapi-3.2.r3"
        );
        let kept = ingest("3.1.0", None, Some(KIND_32)).unwrap_err();
        assert!(kept.refused);
        assert_eq!(
            kept.message,
            "api.json is an OpenAPI 3.1.0 description, which local.openapi-3.2.r5 does not read, and source api keeps its kind unless --kind names another; nothing was written"
        );
        assert_eq!(
            kept.hints,
            [
                "review every binding on source api, then give --kind local.openapi-3.1.r4 to change its kind deliberately"
            ]
        );
        for (version, kind) in [("3.2.0", KIND_32), ("3.1.0", KIND_31)] {
            let retired = ingest(version, None, Some(RETIRED)).unwrap_err();
            assert!(retired.refused);
            assert_eq!(
                retired.message,
                "source api has kind local.openapi-3.2.r3, which this ob does not support, and keeps it unless --kind names another; nothing was written"
            );
            assert_eq!(
                retired.hints,
                [format!(
                    "review every binding on source api, then give --kind {kind} --replace to change its kind deliberately"
                )]
            );
        }
    }

    /// A Swagger 2.0 description gets its own kind, which --kind alone moves
    /// a source to or from: a refresh never infers the move from a 3.x
    /// source, or one of another kind, nor from a 2.0 source to 3.x. The
    /// retired 3.2 kind keeps its own refusal.
    #[test]
    fn a_refresh_moves_a_source_to_or_from_swagger_only_by_name() {
        use openbindings_openapi::{KIND_20, KIND_30, KIND_31, KIND_32};
        const RETIRED: &str = "local.openapi-3.2.r3";
        assert_eq!(KIND_20, "local.openapi-2.0.r4");
        let m = add(&["doc", "api", "--from", "api.json"]);
        let reader = crate::installed_kinds::builtins()
            .description_readers(None)
            .swap_remove(0);
        let ingest = |bytes: &str, named: Option<&str>, kept: Option<&str>| {
            let input = DescriptionInput {
                from: "api.json",
                resources: &[],
                shown: "api.json",
                bytes: bytes.as_bytes(),
                size: None,
                location: None,
                served: None,
                moved: None,
                redirected: None,
                key: "api",
                named,
                kept,
                dry_run: false,
                hints: &Hints(&m),
            };
            reader
                .ingest(&input)
                .map(|ingested| ingested.expect("an OpenAPI description").kind)
        };
        let swagger = r#"{"swagger":"2.0","info":{"title":"Ledger","version":"1"},"host":"ledger.example","schemes":["https"],"paths":{}}"#;
        let openapi = |version: &str| {
            format!(
                r#"{{"openapi":"{version}","info":{{"title":"Ledger","version":"1"}},"servers":[{{"url":"https://ledger.example"}}],"paths":{{}}}}"#
            )
        };
        for (named, kept) in [
            (None, None),
            (Some(KIND_20), None),
            (None, Some(KIND_20)),
            (Some(KIND_20), Some(KIND_31)),
            (Some(KIND_20), Some(RETIRED)),
        ] {
            assert_eq!(
                ingest(swagger, named, kept).unwrap(),
                KIND_20,
                "{named:?} {kept:?}"
            );
        }
        let deliberately = |kind: &str| {
            [format!(
                "review every binding on source api, then give --kind {kind} to change its kind deliberately"
            )]
        };
        for kept in [KIND_30, KIND_31, KIND_32, "example.text@1"] {
            let refused = ingest(swagger, None, Some(kept)).unwrap_err();
            assert!(refused.refused, "{kept}");
            assert_eq!(
                refused.message,
                format!(
                    "api.json is a Swagger 2.0 description, which {kept} does not read, and source api keeps its kind unless --kind names another; nothing was written"
                )
            );
            assert_eq!(refused.hints, deliberately(KIND_20));
        }
        for (version, kind) in [("3.0.3", KIND_30), ("3.1.0", KIND_31), ("3.2.0", KIND_32)] {
            let refused = ingest(&openapi(version), None, Some(KIND_20)).unwrap_err();
            assert!(refused.refused, "{version}");
            assert_eq!(
                refused.message,
                format!(
                    "api.json is an OpenAPI {version} description, which local.openapi-2.0.r4 does not read, and source api keeps its kind unless --kind names another; nothing was written"
                )
            );
            assert_eq!(refused.hints, deliberately(kind));
            assert_eq!(
                ingest(&openapi(version), Some(kind), Some(KIND_20)).unwrap(),
                kind
            );
        }
        // Another kind than 2.0's, without --kind, still takes a 3.x edition's.
        assert_eq!(
            ingest(&openapi("3.1.0"), None, Some("example.text@1")).unwrap(),
            KIND_31
        );
        let retired = ingest(swagger, None, Some(RETIRED)).unwrap_err();
        assert!(retired.refused);
        assert_eq!(
            retired.message,
            "source api has kind local.openapi-3.2.r3, which this ob does not support, and keeps it unless --kind names another; nothing was written"
        );
        assert_eq!(
            retired.hints,
            [
                "review every binding on source api, then give --kind local.openapi-2.0.r4 --replace to change its kind deliberately"
            ]
        );
        // --kind must read the description's edition, either way.
        let named = ingest(swagger, Some(KIND_30), None).unwrap_err();
        assert!(!named.refused);
        assert_eq!(
            named.message,
            "api.json is a Swagger 2.0 description, which local.openapi-2.0.r4 reads, not local.openapi-3.0.r4"
        );
        let named = ingest(&openapi("3.0.3"), Some(KIND_20), None).unwrap_err();
        assert_eq!(
            named.message,
            "api.json is an OpenAPI 3.0.3 description, which local.openapi-3.0.r4 reads, not local.openapi-2.0.r4"
        );
    }

    #[test]
    fn from_without_a_builtin_reader_refuses_before_reading() {
        let m = add(&["doc", "s", "--from", "missing"]);
        let registry = crate::source_cases::test_registry();
        let error = ingest(&m, "missing", &Warnings::default(), &registry, None)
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
                None,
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
