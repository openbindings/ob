//! What `ob source add --from` reads: an OpenAPI description, at a URL, in a
//! file or on standard input, read as the OpenAPI kinds read one (OA31-012)
//! by the client's loader, so ob parses no description itself, and made into
//! the source data the kinds take (OA31-010): `document`, the description's
//! JSON value, which by OAS §4.2 is the description, JSON or YAML being
//! only its spelling; and `location`, the URI it was retrieved from after
//! redirects (OA31-018), or the one `--location` names. The kind is the one
//! the description's edition selects. The kind's check then takes the data
//! as `--data` gives it.
use super::*;
use crate::network;
use dynamic_openapi_client::{
    Diagnostic, Document as OpenApi,
    diagnostics::{Code, DiagnosticReason, LimitKind, VersionReason, YamlReason},
    graph::{DocumentBuilder, ResourceInput, YamlKeys},
    inspect::{Edition, ServerDescription},
};
use openbindings_openapi::{KIND_30, KIND_31};
use std::io::Read;

/// The kinds a description `--from` reads is added under: the OpenAPI kinds
/// built into this ob, which alone have ingestion.
pub(super) const KINDS: [&str; 2] = [KIND_31, KIND_30];

/// A description read for a source: the kind its edition selects, the
/// source data, and what ob warns of, which will affect calls.
pub(super) struct Ingested {
    pub kind: &'static str,
    pub data: JsonValue,
    pub warnings: Vec<Warning>,
}

/// Bytes `--from` gave: as many as the kinds read and one more; the size
/// the file or the response said they have, if it said; and for a URL, the
/// URI that served them.
struct Bytes {
    bytes: Vec<u8>,
    size: Option<u64>,
    location: Option<String>,
}

/// The description `--from` gives, read and made into source data; none
/// without `--from`. Nothing is read for a `--kind` that has no ingestion.
pub(super) fn ingest(m: &ArgMatches, warnings: &Warnings) -> Result<Option<Ingested>> {
    let Some(from) = arg(m, "from") else {
        return Ok(None);
    };
    if let Some(kind) = arg(m, "kind").filter(|kind| !KINDS.contains(kind)) {
        return Err(not_ingested(kind));
    }
    let what = shown(from);
    let (read, moved) = if obi::is_url(from) {
        fetch(from, m)?
    } else {
        (local(from)?, None)
    };
    let read = match read_description(&what, read, m) {
        Ok(read) => read,
        Err(error) => {
            // Where the description came from still explains why it could
            // not be read.
            if let Some(moved) = moved {
                warnings.warn(moved);
            }
            return Err(error);
        }
    };
    let Described {
        kind,
        data,
        description,
        location,
    } = read;
    let key = one(m, "key");
    let mut notes: Vec<Warning> = moved
        .map(|moved| redirected(moved, from, location.as_deref(), &description, m))
        .into_iter()
        .collect();
    notes.extend(query(key, location.as_deref()));
    if location.is_none() && needs_base(&description) {
        notes.push(relative(key));
    }
    let hint = bundle(one(m, "obi"), key, location.as_deref());
    notes.extend(unheld(&description).map(|warning| warning.hints(vec![hint])));
    Ok(Some(Ingested {
        kind,
        data,
        warnings: notes,
    }))
}

/// A description read: the kind its edition selects, the source data, the
/// description itself and its location.
struct Described {
    kind: &'static str,
    data: JsonValue,
    description: OpenApi,
    location: Option<String>,
}

/// The bytes `--from` gave, read as the kind reads a description: what `what`
/// names, within the kinds' document limit, of an edition this ob has a kind
/// for, and made into source data with its location: the URL that served
/// it, or `--location`.
fn read_description(what: &str, read: Bytes, m: &ArgMatches) -> Result<Described> {
    let limit = network::description_limit();
    if read.bytes.len() > limit {
        return Err(too_large(what, read.size, limit));
    }
    let location = read
        .location
        .or_else(|| arg(m, "location").map(str::to_owned));
    let options = crate::kinds::openapi_options();
    openbindings_openapi::check_description_yaml(&read.bytes, &options.limits).map_err(
        |error| {
            Error::usage(format!(
                "cannot read {what}: {}",
                text::visible(&error.to_string())
            ))
            .coded(format!("openbindings.openapi.{}", error.code()))
        },
    )?;
    let description = parse(&read.bytes, location.as_deref(), &options)
        .map_err(|d| unreadable(what, &d, &read.bytes))?;
    let kind = kind(what, &description, arg(m, "kind"))?;
    let data = data(&description, location.as_deref())?;
    Ok(Described {
        kind,
        data,
        description,
        location,
    })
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

/// Older documents carry no pull history. For an embedded OpenAPI source,
/// the client's inventory can still identify a description read in part.
pub(crate) fn partial_inventory(doc: &openbindings::Document) -> bool {
    let options = crate::kinds::openapi_options();
    super::entries(doc.value().view(), "sources").any(|(_, source)| {
        if source
            .get("x-ob-pull")
            .and_then(|p| p.get("partial"))
            .and_then(JsonRef::as_bool)
            == Some(true)
        {
            return true;
        }
        let Some(data) = source.get("data").filter(|_| {
            source
                .get("kind")
                .and_then(JsonRef::as_str)
                .is_some_and(|k| KINDS.contains(&k))
        }) else {
            return false;
        };
        let Some(document) = data.get("document") else {
            return false;
        };
        let bytes = document
            .as_str()
            .unwrap_or_else(|| document.text())
            .as_bytes();
        let location = data.get("location").and_then(JsonRef::as_str);
        parse(bytes, location, &options).is_ok_and(|d| !d.discovery_complete())
    })
}

/// The code the built-in OpenAPI kinds refuse a source with whose data holds
/// a `location` and no `document`: the kinds read such a source by
/// dereferencing the location (OA31-011), which the adapter never does.
const UNFETCHED: &str = "openbindings.openapi.document-retrieval-unimplemented";

/// The way on after the OpenAPI kinds refuse a source that holds only a
/// location: `--from` fetches the description there and embeds it, with
/// the URL that served it as its location. `add` makes the `ob source add`
/// command from the `--from` it is given. None for another kind or
/// failure, or a location `--from` would not fetch.
pub(crate) fn unfetched(
    kind: &str,
    code: &str,
    data: Option<JsonRef<'_>>,
    add: impl FnOnce(&str) -> String,
) -> Option<String> {
    if !KINDS.contains(&kind) || code != UNFETCHED {
        return None;
    }
    let location = data?.get("location")?.as_str()?;
    if !obi::is_url(location) {
        return None;
    }
    let command = add(&format!(" --from {}", text::hint_url(location)));
    Some(format!(
        "--from fetches the description at the location and embeds it:\n    {command}"
    ))
}

/// The refusal of `--from` for a kind without ingestion, before anything is
/// read: the kind's data is given as `--data`.
fn not_ingested(kind: &str) -> Error {
    let close = crate::names::close_kinds(kind, KINDS);
    let mut error = Error::usage(format!(
        "--from reads an OpenAPI description, which only {} and {} take; give the data of {} with --data",
        KINDS[0],
        KINDS[1],
        text::visible(kind)
    ));
    error.hints.extend(
        close
            .into_iter()
            .map(|name| format!("did you mean {}?", text::visible(name))),
    );
    error
}

/// A description by URL, read as the OpenAPI kinds retrieve one (OA31-014,
/// OA31-015), and the warning that another host or port served it, which
/// waits for the description: its servers say what that moves. One behind
/// sign-in is fetched by a tool that can sign in and given on standard
/// input with its URL as its location.
fn fetch(url: &str, m: &ArgMatches) -> Result<(Bytes, Option<String>)> {
    let read = network::Session::default()
        .description(url)
        .map_err(|failure| match &failure.reason {
            network::Reason::Gated { status, place } => {
                obi::gated_with_hint(place, *status, signed_in(url, m)).into()
            }
            _ => Error::from(obi::Problem::from(failure)),
        })?;
    let bytes = Bytes {
        bytes: read.fetched.bytes,
        size: read.length,
        location: Some(read.fetched.uri),
    };
    Ok((bytes, read.moved))
}

/// The hint after a description URL that asks for sign-in: the pipeline that
/// fetches it with a tool that can sign in and adds it from standard input,
/// with its URL as its location.
fn signed_in(url: &str, m: &ArgMatches) -> String {
    // A token in the environment is $env:TOKEN in PowerShell.
    let token = if cfg!(windows) {
        "$env:TOKEN"
    } else {
        "$TOKEN"
    };
    let header = format!(" -H \"Authorization: Bearer {token}\"");
    format!(
        "fetch it with a tool that can sign in, and give it on standard input with its URL:\n    {}",
        piped(url, &header, m)
    )
}

/// The pipeline that fetches the description at `url` with curl, `header`
/// added to its options, and adds it from standard input with `url` as its
/// location. A URL whose query messages hide is a placeholder, as every
/// hint that repeats one has it.
fn piped(url: &str, header: &str, m: &ArgMatches) -> String {
    let url = text::hint_url(url);
    let add = add::piped(m, &url);
    // curl follows redirects with -L. On Windows the shell is PowerShell,
    // where curl.exe is curl itself and not Windows PowerShell's alias.
    let curl = if cfg!(windows) { "curl.exe" } else { "curl" };
    format!("{curl} -fsSL{header} {url} |\n      {add}")
}

/// The warning that another host or port served the description `asked`
/// for, `moved` as ob's network policy words it. The URL that served it is
/// the source's location (OA31-018), which relative servers resolve
/// against (OA31-090), so calls through them go to its origin, and so do
/// the credentials ob holds for that origin, the destination's own
/// (OA31-128): no redirect happens during those calls, so OA31-115 keeps
/// nothing from it. A source with only a location would keep the origin
/// as written (OA31-094); the embedded description has no such guard, so
/// the warning names the origin, and the hint keeps the URL asked for as
/// the location: --location, with the description on standard input.
fn redirected(
    moved: String,
    asked: &str,
    location: Option<&str>,
    description: &OpenApi,
    m: &ArgMatches,
) -> Warning {
    let origin = location
        .filter(|_| offers_relative(description))
        .and_then(|location| reqwest::Url::parse(location).ok())
        .map(|url| url.origin().ascii_serialization());
    let Some(origin) = origin else {
        return Warning::new(moved);
    };
    Warning::new(format!(
        "{moved}; that URL is source {}'s location, which its relative servers resolve against, so calls through them, and their credentials, go to {}",
        text::visible(one(m, "key")),
        text::visible(&origin)
    ))
    .hints(vec![format!(
        "to keep the URL given as the location, give the description on standard input with it as --location:\n    {}",
        piped(asked, "", m)
    )])
}

/// A description in a file, or on standard input, read to one byte past the
/// kinds' document limit; a file says its size.
fn local(from: &str) -> Result<Bytes> {
    let limit = network::description_limit() as u64 + 1;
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
        location: None,
    })
}

/// A description past the kinds' document limit, refused before it is
/// parsed, naming its size where the file or the response gave it.
fn too_large(what: &str, size: Option<u64>, limit: usize) -> Error {
    let size = match size.filter(|size| *size > limit as u64) {
        Some(size) => format!(
            "{} bytes",
            crate::findings::grouped(usize::try_from(size).unwrap_or(usize::MAX))
        ),
        None => format!("more than {} bytes", crate::findings::grouped(limit)),
    };
    Error::usage(format!(
        "{what} is {size}, over the {} bytes the OpenAPI kinds read; nothing was written",
        crate::findings::grouped(limit)
    ))
}

/// The description read as the kind reads it (OA31-012): JSON as JSON, else
/// one YAML document, each scalar mapping key as its text, so a status code
/// written `200:` is the key "200", the tolerance the kind names (adoption
/// round, ruling 3). `location` is its retrieval URI and base.
fn parse(
    bytes: &[u8],
    location: Option<&str>,
    options: &openbindings_openapi::Options,
) -> std::result::Result<OpenApi, Diagnostic> {
    let input = match location {
        Some(uri) => ResourceInput::at(uri, bytes.to_vec())?,
        None => ResourceInput::anonymous(bytes.to_vec()),
    }
    .yaml_keys(YamlKeys::ScalarText);
    let mut builder = DocumentBuilder::new(options.limits.clone(), options.graph_limits.clone());
    let entry = builder.add(input)?;
    builder.build(entry)
}

/// Why the loader could not read the description, in ob's words (STYLE
/// S4), where it is: the line and column of the text read, counted in
/// characters.
fn unreadable(what: &str, diagnostic: &Diagnostic, read: &[u8]) -> Error {
    use YamlReason as Y;
    let why: String = match (diagnostic.code(), diagnostic.reason()) {
        (Code::UnsupportedYaml, Some(DiagnosticReason::Yaml(reason))) => match reason {
            Y::MultipleDocuments => "the text holds more than one YAML document".into(),
            Y::UnsupportedVersion => "the text declares a YAML version other than 1.2".into(),
            Y::UnsupportedTag => "a YAML tag names no JSON type".into(),
            Y::InvalidTaggedScalar => "a value does not match its YAML tag".into(),
            Y::NonFiniteNumber => {
                "a number is infinite or not a number, which JSON cannot hold".into()
            }
            Y::AliasCycle => "a YAML alias refers to the node that holds it".into(),
            Y::UnknownAlias => "a YAML alias names no anchor before it".into(),
            // Scalar keys are read as their text; a sequence or mapping is
            // no name.
            Y::NonStringKey => "a mapping key is a sequence or a mapping".into(),
            _ => "it uses YAML that has no JSON value".into(),
        },
        (Code::InvalidUtf8, _) => "the text is not UTF-8".into(),
        (Code::InvalidJson, _) => "the text is not valid JSON".into(),
        (Code::InvalidYaml, _) => "the text is neither JSON nor valid YAML".into(),
        (Code::DuplicateMember, _) => {
            let first = diagnostic
                .related()
                .first()
                .map(|at| format!(", first at {}", position(diagnostic, read, at.start)))
                .unwrap_or_default();
            let bytes = match diagnostic.source_bytes() {
                [] => read,
                source => source,
            };
            let object = if serde_json::from_slice::<&serde_json::value::RawValue>(bytes).is_ok() {
                "an object"
            } else {
                "a mapping"
            };
            let key = diagnostic
                .location()
                .and_then(|at| bytes.get(at.start..at.end))
                .and_then(|raw| std::str::from_utf8(raw).ok())
                .map(|raw| {
                    // Keep a YAML scalar's source spelling when it already
                    // has quotes, including any YAML-specific escapes.
                    let key = if raw.starts_with(['\'', '"']) {
                        serde_json::from_str::<String>(raw)
                            .map(|s| json::quoted(&s))
                            .unwrap_or_else(|_| raw.to_owned())
                    } else {
                        json::quoted(raw)
                    };
                    format!(" {}", text::visible(&key))
                })
                .unwrap_or_default();
            format!("{object} repeats a key{key}{first}")
        }
        (Code::UnsupportedString, _) => "a string holds text JSON cannot carry".into(),
        (Code::Limit, Some(DiagnosticReason::Limit { kind, maximum, .. })) => {
            let maximum = crate::findings::grouped(*maximum);
            match kind {
                LimitKind::DocumentBytes | LimitKind::NormalizedBytes => {
                    format!("as JSON it takes more than {maximum} bytes")
                }
                LimitKind::Depth => format!("it nests more than {maximum} levels deep"),
                LimitKind::Nodes => format!("it holds more than {maximum} values"),
                LimitKind::AliasSteps => {
                    format!("its YAML aliases chain more than {maximum} steps")
                }
                _ => "it is larger than the OpenAPI kinds read".into(),
            }
        }
        _ => "it is not an OpenAPI description ob can read".into(),
    };
    Error::usage(format!("cannot read {what}: {}{why}", at(diagnostic, read)))
}

/// Where the loader found what it reports, before what it found: `at line
/// 12, column 3, `; nothing where it gives no place.
fn at(diagnostic: &Diagnostic, read: &[u8]) -> String {
    diagnostic
        .location()
        .map(|at| format!("at {}, ", position(diagnostic, read, at.start)))
        .unwrap_or_default()
}

/// The line and column of byte `offset` of the text the diagnostic
/// retains, or else of the text read: `line 12, column 3`.
fn position(diagnostic: &Diagnostic, read: &[u8], offset: usize) -> String {
    let text = match diagnostic.source_bytes() {
        [] => read,
        retained => retained,
    };
    let before = &text[..offset.min(text.len())];
    let start = before
        .iter()
        .rposition(|b| *b == b'\n')
        .map_or(0, |i| i + 1);
    let line = before.iter().filter(|b| **b == b'\n').count() + 1;
    let column = String::from_utf8_lossy(&before[start..]).chars().count() + 1;
    format!("line {line}, column {column}")
}

/// The kind the description's edition selects: 3.1 for local.openapi-3.1.r3,
/// 3.0 for local.openapi-3.0.r3. A `--kind` must agree with it. Swagger 2.0
/// and 3.2 have no kind in this ob.
fn kind(what: &str, description: &OpenApi, named: Option<&str>) -> Result<&'static str> {
    // A version written as a number, as YAML reads `openapi: 3.0`, is shown
    // as written.
    let version = description
        .version()
        .map(|v| json::quoted(&v))
        .or_else(|| {
            description
                .root()
                .get("openapi")
                .map(|v| v.raw().to_owned())
        })
        .unwrap_or_default();
    let none = |edition: &str| {
        Error::refuse(format!(
            "{what} is {edition} description, which this ob has no kind for; nothing was written"
        ))
    };
    let kind = match description.edition() {
        Ok(Edition::OpenApi31) => KIND_31,
        Ok(Edition::OpenApi30) => KIND_30,
        Ok(Edition::Swagger20) => {
            return Err(none("a Swagger 2.0").hint("convert it to OpenAPI 3.0 first"));
        }
        Ok(Edition::OpenApi32) => return Err(none("an OpenAPI 3.2").hint(SHOWS_KINDS)),
        Ok(_) => return Err(none("an OpenAPI").hint(SHOWS_KINDS)),
        Err(d) => {
            return Err(match d.reason() {
                Some(DiagnosticReason::Version(VersionReason::Missing)) => Error::usage(format!(
                    "{what} is not an OpenAPI description: it has no openapi member"
                )),
                Some(DiagnosticReason::Version(VersionReason::Conflicting)) => Error::usage(
                    format!("{what} declares both a swagger and an openapi version"),
                ),
                Some(DiagnosticReason::Version(VersionReason::UnsupportedFamily)) => {
                    Error::refuse(format!(
                        "{what} declares the version {version}, which this ob has no kind for; nothing was written"
                    ))
                    .hint(SHOWS_KINDS)
                }
                _ => Error::usage(format!(
                    "{what} declares the version {version}, which is not an OpenAPI version"
                ))
                .hint("an OpenAPI version is three numbers, such as 3.1.0"),
            });
        }
    };
    if let Some(named) = named.filter(|named| *named != kind) {
        return Err(Error::usage(format!(
            "{what} is an OpenAPI {} description, which {kind} reads, not {}",
            text::visible(&description.version().unwrap_or_default()),
            text::visible(named)
        ))
        .hint("omit --kind: --from takes the kind from the description"));
    }
    Ok(kind)
}

/// The source data: the document's JSON value, every member in its order
/// and every number as written, and the location, if there is one.
fn data(description: &OpenApi, location: Option<&str>) -> Result<JsonValue> {
    let root = description.root();
    let raw = root.raw();
    let mut text = String::with_capacity(raw.len() + 64);
    text.push_str("{\"document\":");
    text.push_str(raw);
    if let Some(location) = location {
        text.push_str(",\"location\":");
        text.push_str(string(location)?.text());
    }
    text.push('}');
    JsonValue::parse_owned_with_limits(text.into_bytes(), openbindings::JsonLimits::default())
        .map_err(|e| Error::usage(format!("cannot hold the description as source data: {e}")))
}

/// The warning for a location that holds a query, which the document
/// stores: a query can hold a secret (Decision 4). The location is shown
/// as messages show a URL, without its query, and `?...` marks where the
/// query was left out, so the URL shown is not taken for the whole.
fn query(key: &str, location: Option<&str>) -> Option<Warning> {
    let location = location?;
    fluent_uri::Uri::parse(location).ok()?.query()?;
    Some(Warning::new(format!(
        "the location of source {}, {}?..., holds a query, which the document stores with it; a query can hold a secret such as a key",
        text::visible(key),
        text::public_url(location)
    )))
}

/// The warning for a source with no location whose description has relative
/// servers, or none, which OAS reads as one server at `/` (Decision 4).
fn relative(key: &str) -> Warning {
    Warning::new(format!(
        "source {} has no location, and its description's servers are relative or absent (OpenAPI reads none as /), so calls through it ask for a base URL",
        text::visible(key)
    ))
    .hints(vec![
        "--location records the URL the description is served from, which relative servers resolve against".into(),
    ])
}

/// Whether a call through an operation of the description needs a base: one
/// whose every effective server, as the client elects them (OAS: its own,
/// else its Path Item's, else the document's, else `/`, through any Path
/// Item reference), is a URL that names no scheme once its variables take
/// their defaults. An operation that offers an absolute server can be called
/// at it.
fn needs_base(description: &OpenApi) -> bool {
    description.operations().any(|operation| {
        operation
            .servers()
            .is_ok_and(|servers| servers.iter().all(relative_server))
    })
}

/// Whether an operation of the description offers a relative server, which
/// its location is the base of (OA31-090).
fn offers_relative(description: &OpenApi) -> bool {
    description.operations().any(|operation| {
        operation
            .servers()
            .is_ok_and(|servers| servers.iter().any(relative_server))
    })
}

/// Whether a server's URL, its variables at their defaults, names no scheme:
/// a relative reference, resolved against the description's base.
fn relative_server(server: &ServerDescription) -> bool {
    let mut expanded = server.url.clone();
    let variables = server.variables.as_ref().and_then(|v| v.members());
    for (name, variable) in variables.into_iter().flatten() {
        if let Some(default) = variable
            .get("default")
            .and_then(|d| d.as_str().map(str::to_owned))
        {
            expanded = expanded.replace(&format!("{{{name}}}"), &default);
        }
    }
    let scheme = expanded.split_once(':').map(|(scheme, _)| scheme);
    !scheme.is_some_and(|scheme| {
        scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
    })
}

/// The warning for the resources the description refers to that it does not
/// hold, as the loader names them: operations that use them cannot be
/// called until they can be resolved (OA31-021, OA31-023; Decision 5).
fn unheld(description: &OpenApi) -> Option<Warning> {
    let mut named: Vec<String> = Vec::new();
    for issue in description.graph_issues() {
        // A resource the loader asks for by its URI; or, in a description
        // with no base, a relative reference it cannot resolve, as written.
        let uri = match issue.resource_need() {
            Some(need) => need
                .requested_uri()
                .map(str::to_owned)
                .or_else(|| need.source().as_str().map(str::to_owned)),
            None if issue.code() == Code::MissingResourceBase => issue
                .location()
                .and_then(|at| description.root().pointer(&at.pointer).ok())
                .and_then(|reference| reference.as_str().map(str::to_owned)),
            None => None,
        };
        let Some(uri) = uri.map(|uri| text::public_url(&uri).into_owned()) else {
            continue;
        };
        if !named.contains(&uri) {
            named.push(uri);
        }
    }
    if named.is_empty() {
        return None;
    }
    let noun = if named.len() == 1 {
        "a resource"
    } else {
        "resources"
    };
    let mut warning = Warning::new(format!(
        "the description refers to {noun} it does not hold, so the operations that use {} cannot be called",
        if named.len() == 1 { "it" } else { "them" }
    ));
    for uri in named {
        warning.detail(uri);
    }
    Some(warning)
}

/// The hint after a description that refers to files a source does not
/// hold, which the OpenAPI kinds leave out and the adapter never fetches
/// (OA31-021): bundle them into one file with a widely used OpenAPI tool,
/// Redocly CLI, which publishers of split descriptions bundle them with
/// (Lichess's, in the adoption round), then add that file with the same
/// location, where relative servers still resolve. The location is shown
/// as a hint repeats a URL.
pub(super) fn bundle(obi: &str, key: &str, location: Option<&str>) -> String {
    let (same, location) = match location {
        Some(location) => (
            " with the same location",
            format!(" --location {}", text::hint_url(location)),
        ),
        None => ("", String::new()),
    };
    format!(
        "bundle the description and the files it refers to into one file, with a tool such as Redocly CLI (redocly bundle), then add that file{same}:\n    ob source add {} {} --from '<file>'{location} --replace",
        hint_document(obi),
        text::shell(key)
    )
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

    /// A description at `location` whose one server is `server`.
    fn described(server: &str, location: &str) -> OpenApi {
        let text = format!(
            r#"{{"openapi":"3.1.0","info":{{"title":"Ledger","version":"1"}},"servers":[{{"url":"{server}"}}],"paths":{{"/ping":{{"get":{{"responses":{{"204":{{"description":"Done"}}}}}}}}}}}}"#
        );
        parse(
            text.as_bytes(),
            Some(location),
            &crate::kinds::openapi_options(),
        )
        .unwrap()
    }

    /// A description served by another origin moves the base its relative
    /// servers resolve against: the warning names the origin calls and
    /// their credentials go to, and the hint keeps the URL given as the
    /// location. Absolute servers move nothing, and keep the one sentence.
    #[test]
    fn a_redirect_that_moves_relative_servers_names_where_calls_go() {
        let moved = || {
            "http://a.test/docs was served by http://cdn.test/ledger.json, after a redirect"
                .to_owned()
        };
        let served = "http://cdn.test/ledger.json";
        let m = add(&["cdn.obi.json", "ledger", "--from", "http://a.test/docs"]);
        let warning = redirected(
            moved(),
            "http://a.test/docs",
            Some(served),
            &described("/v1", served),
            &m,
        );
        assert_eq!(
            crate::output::lines(&[warning]),
            [
                "warning: http://a.test/docs was served by http://cdn.test/ledger.json, after a redirect; that URL is source ledger's location, which its relative servers resolve against, so calls through them, and their credentials, go to http://cdn.test",
                "hint: to keep the URL given as the location, give the description on standard input with it as --location:",
                if cfg!(windows) {
                    "    curl.exe -fsSL http://a.test/docs |"
                } else {
                    "    curl -fsSL http://a.test/docs |"
                },
                "      ob source add cdn.obi.json ledger --from - --location http://a.test/docs",
            ]
        );
        // A URL given with a query is the placeholder, in both places.
        let m = add(&[
            "cdn.obi.json",
            "ledger",
            "--from",
            "http://a.test/docs?key=k",
            "--replace",
        ]);
        let warning = redirected(
            moved(),
            "http://a.test/docs?key=k",
            Some(served),
            &described("/v1", served),
            &m,
        );
        let lines = crate::output::lines(&[warning]).join("\n");
        assert!(lines.contains(" '<url>' |\n"), "{lines}");
        assert!(
            lines.ends_with("--from - --location '<url>' --replace"),
            "{lines}"
        );
        assert!(!lines.contains("key=k"), "{lines}");
        let warning = redirected(
            moved(),
            "http://a.test/docs",
            Some(served),
            &described("https://api.test/v1", served),
            &m,
        );
        assert_eq!(
            crate::output::lines(&[warning]),
            [
                "warning: http://a.test/docs was served by http://cdn.test/ledger.json, after a redirect"
            ]
        );
    }
}
