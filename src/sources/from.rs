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
    inspect::Edition,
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
    let read = if obi::is_url(from) {
        fetch(from, m, warnings)?
    } else {
        local(from)?
    };
    let limit = network::description_limit();
    if read.bytes.len() > limit {
        return Err(too_large(&what, read.size, limit));
    }
    let location = read
        .location
        .or_else(|| arg(m, "location").map(str::to_owned));
    let options = openbindings_openapi::Options::default();
    let description = OpenApi::parse(&read.bytes, location.as_deref(), options.limits)
        .map_err(|d| unreadable(&what, &d, &read.bytes))?;
    let kind = kind(&what, &description, arg(m, "kind"))?;
    let data = data(&description, location.as_deref())?;
    let key = one(m, "key");
    let document = data.view().get("document");
    let mut notes: Vec<Warning> = query(key, location.as_deref()).into_iter().collect();
    if location.is_none() && document.is_some_and(needs_base) {
        notes.push(relative(key));
    }
    notes.extend(unheld(&description));
    Ok(Some(Ingested {
        kind,
        data,
        warnings: notes,
    }))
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
/// OA31-015). One behind sign-in is fetched by a tool that can sign in and
/// given on standard input with its URL as its location.
fn fetch(url: &str, m: &ArgMatches, warnings: &Warnings) -> Result<Bytes> {
    let read = network::Session::default()
        .description(url)
        .map_err(|failure| match &failure.reason {
            network::Reason::Gated { status, place } => {
                obi::gated_with_hint(place, *status, signed_in(url, m)).into()
            }
            _ => Error::from(obi::Problem::from(failure)),
        })?;
    if let Some(moved) = read.moved {
        warnings.warn(moved);
    }
    Ok(Bytes {
        bytes: read.fetched.bytes,
        size: read.length,
        location: Some(read.fetched.uri),
    })
}

/// The hint after a description URL that asks for sign-in: the pipeline that
/// fetches it with a tool that can sign in and adds it from standard input,
/// with its URL as its location. A URL whose query messages hide is a
/// placeholder, as every hint that repeats one has it.
fn signed_in(url: &str, m: &ArgMatches) -> String {
    let url = if text::public_url(url) == url {
        text::shell(url).into_owned()
    } else {
        "'<url>'".into()
    };
    let add = add::piped(m, &url);
    format!(
        "fetch it with a tool that can sign in, and give it on standard input with its URL:\n    curl -fsS -H \"Authorization: Bearer $TOKEN\" {url} |\n      {add}"
    )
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

/// Why the loader could not read the description, in ob's words (STYLE
/// S4), where it is: the line and column of the text read, counted in
/// characters.
fn unreadable(what: &str, diagnostic: &Diagnostic, read: &[u8]) -> Error {
    use YamlReason as Y;
    if let Some(refusal) = unquoted_key(what, diagnostic, read) {
        return refusal;
    }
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
            format!("a mapping repeats a key{first}")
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

/// The refusal of a mapping key that is not a string, such as a status code
/// written `200:` unquoted, at its line, with the fix: OAS §4.8.16.2 asks
/// for the quotes, and the loader reads no other key (Decision 7). None for
/// another failure.
fn unquoted_key(what: &str, diagnostic: &Diagnostic, read: &[u8]) -> Option<Error> {
    let reason = Some(&DiagnosticReason::Yaml(YamlReason::NonStringKey));
    (diagnostic.reason() == reason).then(|| {
        Error::usage(format!(
            "cannot read {what}: {}a mapping key is not a string",
            at(diagnostic, read)
        ))
        .hint("quote it, as '200'")
    })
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
    let version = description
        .version()
        .map(|v| json::quoted(&v))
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
/// stores: a query can hold a secret (Decision 4).
fn query(key: &str, location: Option<&str>) -> Option<Warning> {
    let location = location?;
    fluent_uri::Uri::parse(location).ok()?.query()?;
    Some(Warning::new(format!(
        "the location of source {}, {}, holds a query, which the document stores with it; a query can hold a secret such as a key",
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

/// The methods an OAS 3.0 or 3.1 Path Item declares operations under.
const METHODS: [&str; 8] = [
    "get", "put", "post", "delete", "options", "head", "patch", "trace",
];

/// Whether a call through an operation of `document` needs a base: an
/// operation whose effective servers (its own, else its path's, else the
/// document's, else `/`) hold a URL that is relative once its variables
/// take their defaults. A Path Item held by reference is not looked into.
fn needs_base(document: JsonRef<'_>) -> bool {
    fn declared(holder: JsonRef<'_>) -> Option<Vec<JsonRef<'_>>> {
        let servers: Vec<_> = holder.get("servers")?.elements()?.collect();
        (!servers.is_empty()).then_some(servers)
    }
    let root = declared(document);
    entries(document, "paths").any(|(_, item)| {
        let path = declared(item);
        METHODS
            .iter()
            .filter_map(|method| item.get(method))
            .any(|operation| {
                declared(operation)
                    .or_else(|| path.clone())
                    .or_else(|| root.clone())
                    .is_none_or(|servers| servers.into_iter().any(relative_server))
            })
    })
}

/// Whether a Server Object's URL, its variables at their defaults, names no
/// scheme: a relative reference, resolved against the description's base.
fn relative_server(server: JsonRef<'_>) -> bool {
    let Some(url) = server.get("url").and_then(JsonRef::as_str) else {
        return false;
    };
    let mut expanded = url.to_owned();
    for (name, variable) in entries(server, "variables") {
        if let Some(default) = variable.get("default").and_then(JsonRef::as_str) {
            expanded = expanded.replace(&format!("{{{name}}}"), default);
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
    ))
    .hints(vec![
        "bundle the description into one document, then add it again".into(),
    ]);
    for uri in named {
        warning.detail(uri);
    }
    Some(warning)
}
