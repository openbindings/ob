//! What `ob source add --from` reads: an OpenAPI description, at a URL, in a
//! file or on standard input, read as the OpenAPI kinds read one (OA31-012)
//! by the client's loader, so ob parses no description itself, and made into
//! the source data the kinds take (OA31-010): `document`, the description's
//! JSON value, which by OAS §4.2 is the description, JSON or YAML being
//! only its spelling; and `location`, the URI it was retrieved from after
//! redirects (OA31-018), or the one `--location` names. The kind is the one
//! the description's edition selects. The kind's check then takes the data
//! as `--data` gives it.
use crate::{
    kinds::{
        DescriptionError as Error, DescriptionHints, DescriptionInput, DescriptionReader,
        DescriptionText, Ingested, Recognised, Retrieval, SourceNote as Warning,
    },
    text,
};
use dynamic_openapi_client::{
    Diagnostic, Document as OpenApi,
    diagnostics::{Code, DiagnosticReason, LimitKind, VersionReason, YamlReason},
    exact::Value,
    graph::{DocumentBuilder, ReferenceKind, ResourceHandle, ResourceInput, YamlKeys},
    inspect::{Edition, ServerDescription},
};
use openbindings::{JsonRef, JsonValue};
use openbindings_openapi::{KIND_30, KIND_31};
use std::collections::{BTreeSet, HashMap};
use text::quoted;
type Result<T> = std::result::Result<T, Error>;
pub(super) struct Reader;

impl DescriptionReader for Reader {
    fn recognise(&self, text: DescriptionText<'_>) -> Option<Recognised> {
        let kind = match text {
            DescriptionText::Json(json) => openbindings_openapi::kind_for(json),
            DescriptionText::Unparsed(bytes) => {
                let options = super::options();
                openbindings_openapi::check_description_yaml(bytes, &options.limits).ok()?;
                let description = parse(bytes, None, &options).ok()?;
                openbindings_openapi::kind_for(description.root().raw())
            }
        }?;
        Some(Recognised {
            kind,
            message: "it is an OpenAPI description, which a source of an OBI can stand for",
        })
    }

    fn add_hint(&self, command: &str) -> String {
        format!(
            "{command} adds an OpenAPI 3.0 or 3.1 description, under the kind its edition selects"
        )
    }

    fn retrieval(&self) -> &'static Retrieval {
        static POLICY: std::sync::LazyLock<Retrieval> = std::sync::LazyLock::new(|| Retrieval {
            limit: super::options().limits.document_bytes,
            accept: None,
            status: 200,
            status_hint: "; ob reads a description only from a complete 200 response",
            sign_in: "fetch the description with a tool that can sign in, and give it to --from - with its URL as --location",
        });
        &POLICY
    }

    fn check_location(&self, location: &str) -> std::result::Result<(), String> {
        let absolute = fluent_uri::Uri::parse(location).is_ok_and(|uri| {
            uri.fragment().is_none() && uri.authority().is_none_or(|a| a.userinfo().is_none())
        });
        if absolute {
            Ok(())
        } else {
            Err("--location takes an absolute URI without a fragment or credentials, such as https://api.example.com/openapi.yaml".into())
        }
    }

    fn sign_in(&self, url: &str, hints: &dyn DescriptionHints) -> String {
        signed_in(url, hints)
    }

    fn missing_resources(
        &self,
        data: JsonRef<'_>,
        hints: &dyn crate::kinds::SourceHints,
    ) -> Option<Warning> {
        let location = data.get("location").and_then(JsonRef::as_str);
        References::from_data(data)?
            .warning()
            .map(|warning| warning.hints(vec![bundle(location, |opts| hints.add(opts))]))
    }

    fn may_require_credentials(&self, data: JsonRef<'_>) -> bool {
        super::declared_schemes(data).is_none_or(|schemes| !schemes.is_empty())
    }

    fn replacement_note(
        &self,
        old: JsonRef<'_>,
        new: JsonRef<'_>,
        change_verb: &str,
    ) -> Option<String> {
        server_change(old, new, change_verb)
    }

    fn ingest(&self, input: &DescriptionInput<'_>) -> Result<Option<Ingested>> {
        let what = input.shown;
        let limit = self.retrieval().limit;
        if input.bytes.len() > limit {
            return Err(too_large(what, input.size, limit));
        }
        let options = super::options();
        openbindings_openapi::check_description_yaml(input.bytes, &options.limits).map_err(
            |error| {
                let problem = Error::usage(format!(
                    "cannot read {what}: {}",
                    text::visible(&error.to_string())
                ))
                .coded(format!("openbindings.openapi.{}", error.code()));
                if error.code() == "document-limit" {
                    description_limit(problem)
                } else {
                    problem
                }
            },
        )?;
        let description = parse(input.bytes, input.location, &options)
            .map_err(|d| unreadable(what, &d, input.bytes))?;
        let root = description.root();
        let kind = match self.recognise(DescriptionText::Json(root.raw())) {
            Some(recognised) => recognised.kind,
            None if root.get("openapi").is_none() && root.get("swagger").is_none() => {
                return Ok(None);
            }
            None => kind(what, &description)?,
        };
        if let Some(named) = input.named.filter(|named| *named != kind) {
            return Err(Error::usage(format!(
                "{what} is an OpenAPI {} description, which {kind} reads, not {}",
                text::visible(&description.version().unwrap_or_default()),
                text::visible(named)
            ))
            .hint("omit --kind: --from takes the kind from the description"));
        }
        let data = data(&description, input.location)?;
        let key = input.key;
        let resources = References::read(&description);
        let mut notes: Vec<_> = redirected(input, &description, resources.relative)
            .into_iter()
            .collect();
        notes.extend(query(input));
        if input.location.is_none() && needs_base(&description) {
            notes.push(relative(key));
        }
        let hint = bundle(input.location, |opts| input.hints.add(opts));
        notes.extend(resources.warning().map(|w| w.hints(vec![hint])));
        Ok(Some(Ingested {
            kind,
            data,
            warnings: notes,
        }))
    }
}

/// The hint after a description URL that asks for sign-in: the pipeline that
/// fetches it with a tool that can sign in and adds it from standard input,
/// with its URL as its location.
fn signed_in(url: &str, hints: &dyn DescriptionHints) -> String {
    // A token in the environment is $env:TOKEN in PowerShell.
    let token = if cfg!(windows) {
        "$env:TOKEN"
    } else {
        "$TOKEN"
    };
    let header = format!(" -H \"Authorization: Bearer {token}\"");
    format!(
        "fetch it with a tool that can sign in, and give it on standard input with its URL:\n    {}",
        piped(url, &header, hints)
    )
}

/// The pipeline that fetches the description at `url` with curl, `header`
/// added to its options, and adds it from standard input with `url` as its
/// location. A URL whose query messages hide is a placeholder, as every
/// hint that repeats one has it.
fn piped(url: &str, header: &str, hints: &dyn DescriptionHints) -> String {
    let url = text::hint_url(url);
    let add = hints.piped(&url);
    // curl follows redirects with -L. On Windows the shell is PowerShell,
    // where curl.exe is curl itself and not Windows PowerShell's alias.
    let curl = if cfg!(windows) { "curl.exe" } else { "curl" };
    format!("{curl} -fsSL{header} {url} |\n      {add}")
}

/// After a redirect, name the location and what the kind reads against it.
fn redirected(
    input: &DescriptionInput<'_>,
    description: &OpenApi,
    relative_refs: bool,
) -> Option<Warning> {
    let served = input.moved.or(input.redirected)?;
    let location = input.location?;
    let changed = input.location != input.served;
    let servers = offers_relative(description);
    let key = text::visible(input.key);
    let record = if input.dry_run {
        "ob would record"
    } else {
        "ob recorded"
    };
    let mut message = if changed {
        format!(
            "{served}; {record} {} as source {key}'s location",
            text::public_url(location)
        )
    } else {
        format!("{served}; {record} that URL as source {key}'s location")
    };
    message.push_str(", which refresh hints read from");
    if changed && (servers || relative_refs) {
        let subjects = match (servers, relative_refs) {
            (true, true) => "relative references and servers",
            (false, true) => "relative references",
            _ => "relative servers",
        };
        message.push_str(&format!(
            "; {subjects} resolve against the location given with --location"
        ));
    } else if servers && let Ok(url) = reqwest::Url::parse(location) {
        message.push_str(&format!(
            "; relative servers resolve against it, so calls through them, and their credentials, go to {}",
            text::visible(&url.origin().ascii_serialization())
        ));
    }
    let warning = Warning::new(message);
    Some(if changed {
        warning
    } else {
        warning.hints(vec![location_remedy(input)])
    })
}

pub(super) fn shell_variable(name: &str) -> String {
    if cfg!(windows) {
        format!("\"$env:{name}\"")
    } else {
        format!("\"${name}\"")
    }
}

fn location_remedy(input: &DescriptionInput<'_>) -> String {
    let (from, location, setup) = if input.served.is_none() {
        (
            text::shell(input.from).into_owned(),
            shell_variable("LOCATION"),
            "set LOCATION to the URL to record, without a query, then ",
        )
    } else if text::public_url(input.from) == input.from {
        let url = text::shell(input.from).into_owned();
        (url.clone(), url, "")
    } else {
        (
            shell_variable("DESCRIPTION_URL"),
            shell_variable("LOCATION"),
            "set DESCRIPTION_URL to the URL to read and LOCATION to the URL to record, without a query, then ",
        )
    };
    let add = input
        .hints
        .add(&format!(" --from {from} --location {location} --replace"));
    format!("to record a different URL, {setup}use --location:\n    {add}")
}

fn description_limit(error: Error) -> Error {
    error.hint(text::DOCUMENT_LIMIT_HINT)
        .hint("to reduce the description's size, use another tool to extract the operations you need with their references and components")
}

/// A description past the kinds' document limit, refused before it is
/// parsed, naming its size where the file or the response gave it.
fn too_large(what: &str, size: Option<u64>, limit: usize) -> Error {
    let size = match size.filter(|size| *size > limit as u64) {
        Some(size) => format!(
            "{} bytes",
            text::grouped(usize::try_from(size).unwrap_or(usize::MAX))
        ),
        None => format!("more than {} bytes", text::grouped(limit)),
    };
    description_limit(Error::usage(format!(
        "{what} is {size}, over the {} bytes the OpenAPI kinds read; nothing was written",
        text::grouped(limit)
    )))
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

pub(super) fn embedded(data: JsonRef<'_>) -> Option<OpenApi> {
    let document = data.get("document")?;
    let location = data.get("location").and_then(JsonRef::as_str);
    let bytes = document
        .as_str()
        .unwrap_or_else(|| document.text())
        .as_bytes();
    parse(bytes, location, &super::options()).ok()
}

fn server_change(old: JsonRef<'_>, new: JsonRef<'_>, verb: &str) -> Option<String> {
    let old_base = old.get("location").and_then(JsonRef::as_str);
    let new_base = new.get("location").and_then(JsonRef::as_str);
    let before = embedded(old)?;
    let after = embedded(new)?;
    let operations = before
        .operations()
        .map(|op| ((op.path().to_owned(), op.method()), op))
        .collect::<HashMap<_, _>>();
    // Compare effective choices on operations present in both descriptions.
    // Adding or removing an operation does not change its peers' servers.
    for op in after.operations() {
        let Some(prior) = operations.get(&(op.path().to_owned(), op.method())) else {
            continue;
        };
        let (Ok(prior), Ok(now)) = (prior.servers(), op.servers()) else {
            continue;
        };
        let effective = |server: &ServerDescription, base: Option<&str>| {
            base.and_then(|base| reqwest::Url::parse(base).ok()?.join(&server.url).ok())
                .map(|url| url.to_string())
                .unwrap_or_else(|| server.url.clone())
        };
        let changed = |a: &ServerDescription, b: &ServerDescription| {
            let a_variables = a.variables.as_ref().map(|v| v.raw());
            let b_variables = b.variables.as_ref().map(|v| v.raw());
            let same_variables = a_variables == b_variables
                || match (a_variables, b_variables) {
                    (Some(a), Some(b)) => same_json(a, b),
                    _ => false,
                };
            effective(a, old_base) != effective(b, new_base) || !same_variables
        };
        if let ([a], [b]) = (prior.as_slice(), now.as_slice())
            && changed(a, b)
        {
            let a = effective(a, old_base);
            let b = effective(b, new_base);
            if a != b && text::public_url(&a) != text::public_url(&b) {
                return Some(format!(
                    "server {verb} from {} to {}",
                    text::public_url(&a),
                    text::public_url(&b)
                ));
            }
            return Some(format!("server choices {verb}"));
        }
        if prior.len() != now.len() || prior.iter().zip(&now).any(|(a, b)| changed(a, b)) {
            return Some(format!("server choices {verb}"));
        }
    }
    match (before.root().get("servers"), after.root().get("servers")) {
        (None, None) => None,
        (Some(a), Some(b)) if same_json(a.raw(), b.raw()) => None,
        _ => Some(format!("server declarations {verb}")),
    }
}

fn same_json(a: &str, b: &str) -> bool {
    match (JsonValue::parse(a), JsonValue::parse(b)) {
        (Ok(a), Ok(b)) => a.semantic_eq(&b) == Some(true),
        _ => false,
    }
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
        (Code::InvalidYaml, Some(DiagnosticReason::Yaml(Y::TabIndentation))) => {
            "a line is indented with a tab, which YAML forbids".into()
        }
        (Code::InvalidYaml, Some(DiagnosticReason::Yaml(Y::EmptyInput))) => {
            "the input is empty".into()
        }
        (Code::InvalidYaml, Some(DiagnosticReason::Yaml(Y::QuotedScalarIndentation))) => {
            "a continuation line in a quoted YAML scalar is under-indented".into()
        }
        (Code::InvalidYaml, Some(DiagnosticReason::YamlSyntax { message })) => {
            format!("invalid YAML: {}", text::visible(message))
        }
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
                            .map(|s| quoted(&s))
                            .unwrap_or_else(|_| raw.to_owned())
                    } else {
                        quoted(raw)
                    };
                    format!(" {}", text::visible(&key))
                })
                .unwrap_or_default();
            format!("{object} repeats a key{key}{first}")
        }
        (Code::UnsupportedString, _) => "a string holds text JSON cannot carry".into(),
        (Code::Limit, Some(DiagnosticReason::Limit { kind, maximum, .. })) => {
            let maximum = text::grouped(*maximum);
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
    let error = Error::usage(format!("cannot read {what}: {}{why}", at(diagnostic, read)));
    match diagnostic.reason() {
        Some(DiagnosticReason::Limit {
            kind: LimitKind::Depth,
            ..
        }) => error
            .hint("reduce the nesting in the description. ob help openapi gives the depth limit"),
        Some(DiagnosticReason::Limit {
            kind: LimitKind::Nodes | LimitKind::DocumentBytes | LimitKind::NormalizedBytes,
            ..
        }) => description_limit(error),
        _ => error,
    }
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
fn kind(what: &str, description: &OpenApi) -> Result<&'static str> {
    // A version written as a number, as YAML reads `openapi: 3.0`, is shown
    // as written.
    let version = description
        .version()
        .map(|v| quoted(&v))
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
        Ok(Edition::OpenApi32) => {
            return Err(none("an OpenAPI 3.2")
                .hint("ob kind shows the kinds this ob supports, and for what"));
        }
        Ok(_) => {
            return Err(
                none("an OpenAPI").hint("ob kind shows the kinds this ob supports, and for what")
            );
        }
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
                    .hint("ob kind shows the kinds this ob supports, and for what")
                }
                _ => Error::usage(format!(
                    "{what} declares the version {version}, which is not an OpenAPI version"
                ))
                .hint("an OpenAPI version is three numbers, such as 3.1.0"),
            });
        }
    };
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
        text.push_str(
            JsonValue::string(location)
                .map_err(|e| Error::usage(e.to_string()))?
                .text(),
        );
    }
    text.push('}');
    JsonValue::parse_owned_with_limits(text.into_bytes(), openbindings::JsonLimits::default())
        .map_err(|e| {
            let error = Error::usage(format!("cannot hold the description as source data: {e}"));
            if matches!(e.code(), "node-limit" | "byte-limit" | "depth-limit") {
                description_limit(error)
            } else {
                error
            }
        })
}

/// The warning for a location that holds a query, which the document
/// stores: a query can hold a secret (Decision 4). The location is shown
/// as messages show a URL, without its query, and `?...` marks where the
/// query was left out, so the URL shown is not taken for the whole.
fn query(input: &DescriptionInput<'_>) -> Option<Warning> {
    let location = input.location?;
    fluent_uri::Uri::parse(location).ok()?.query()?;
    Some(Warning::new(format!(
        "the location of source {}, {}?..., holds a query, which the document stores with it; a query can hold a secret such as a key",
        text::visible(input.key),
        text::public_url(location)
    )).hints(vec![location_remedy(input)]))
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
#[derive(Default)]
pub(super) struct References {
    pub(super) files: BTreeSet<String>,
    relative: bool,
    /// A reference outside path discovery, whose absence can limit a schema
    /// projection without making its operation uncallable.
    other_reference: Option<String>,
}

impl References {
    pub(super) fn from_data(data: JsonRef<'_>) -> Option<Self> {
        let description = embedded(data)?;
        Some(Self::read(&description))
    }

    fn read(description: &OpenApi) -> Self {
        let mut found = Self::default();
        for issue in description.graph_issues() {
            let reference = issue
                .resource_need()
                .map(|need| need.source())
                .or_else(|| description.root().pointer(&issue.location()?.pointer).ok());
            if let Some(raw) = reference.as_ref().and_then(|v| v.as_str())
                && found.record(raw, &issue)
            {
                found.relative |= relative_reference(raw);
            }
        }
        // The graph issues cover discovery of paths. Schema edges are resolved
        // on demand. Ask the loader only at its indexed schema positions: an
        // example or extension can hold an ordinary object named "$ref".
        let resource = description.entry_resource();
        let mut pending = vec![description.root()];
        while let Some(value) = pending.pop() {
            if let Some(members) = value.members() {
                if ["$ref", "$dynamicRef"].into_iter().any(|name| {
                    value
                        .get(name)
                        .is_some_and(|v| v.as_str().is_some_and(external_reference))
                }) {
                    found.inspect(description, &resource, &value);
                }
                pending.extend(members.map(|(_, child)| child));
            } else if let Some(items) = value.elements() {
                pending.extend(items);
            }
        }
        found
    }

    fn inspect(&mut self, doc: &OpenApi, resource: &ResourceHandle, value: &Value) {
        let at = value.location().pointer;
        if let Ok(schema) = resource.schema_at(&at) {
            if let Ok(edges) = schema.references() {
                for edge in edges {
                    let authored = edge.authored();
                    let Some(raw) = authored.as_str().filter(|s| external_reference(s)) else {
                        continue;
                    };
                    self.relative |= schema.effective_base() == resource.description_base()
                        && relative_reference(raw);
                    if let Err(issue) = edge.resolve_static()
                        && self.record(raw, &issue)
                        && self.other_reference.is_none()
                    {
                        self.other_reference = Some(authored.location().pointer);
                    }
                }
            }
        } else if let Some(reference) = value.get("$ref")
            && let Some(raw) = reference.as_str().filter(|s| external_reference(s))
        {
            // The loader distinguishes a Reference Object from an instance
            // value. Passing the wrong kind cannot create a reference.
            use ReferenceKind::*;
            if let Some(site) = [
                PathItem,
                Response,
                Parameter,
                RequestBody,
                Header,
                SecurityScheme,
                Example,
                Link,
                Callback,
                MediaType,
            ]
            .into_iter()
            .find_map(|kind| resource.protocol_at(&at, kind).ok())
            {
                self.relative |= relative_reference(raw);
                if let Err(issue) = doc.resolve_protocol(&site)
                    && self.record(raw, &issue)
                    && site.kind() != PathItem
                    && self.other_reference.is_none()
                {
                    self.other_reference = Some(reference.location().pointer);
                }
            }
        }
    }

    fn record(&mut self, raw: &str, issue: &Diagnostic) -> bool {
        use dynamic_openapi_client::graph::ResourceNeedKind;
        let uri = match issue.resource_need() {
            Some(need) if need.kind() == ResourceNeedKind::Bytes => {
                need.requested_uri().unwrap_or(raw)
            }
            None if issue.code() == Code::MissingResourceBase => raw,
            _ => return false,
        };
        self.files.insert(text::public_url(uri).into_owned());
        true
    }

    fn warning(self) -> Option<Warning> {
        let noun = match self.files.len() {
            0 => return None,
            1 => "a resource",
            _ => "resources",
        };
        let mut message = format!("the description refers to {noun} it does not hold");
        if let Some(pointer) = self.other_reference {
            message.push_str(&format!(", at {}", text::visible(&pointer)));
        } else {
            message.push_str(if self.files.len() == 1 {
                ", so the operations that use it cannot be called"
            } else {
                ", so the operations that use them cannot be called"
            });
        }
        let mut warning = Warning::new(message);
        warning.details.extend(self.files);
        Some(warning)
    }
}

fn external_reference(raw: &str) -> bool {
    !raw.is_empty() && !raw.starts_with('#')
}

fn relative_reference(raw: &str) -> bool {
    external_reference(raw) && fluent_uri::UriRef::parse(raw).is_ok_and(|u| u.scheme().is_none())
}

/// The hint after a description that refers to files a source does not
/// hold, which the OpenAPI kinds leave out and the adapter never fetches
/// (OA31-021): bundle them into one file with a widely used OpenAPI tool,
/// Redocly CLI, which publishers of split descriptions bundle them with
/// (Lichess's, in the adoption round), then add that file with the same
/// location, where relative servers still resolve. The location is shown
/// as a hint repeats a URL.
pub(super) fn bundle(location: Option<&str>, add: impl FnOnce(&str) -> String) -> String {
    let (same, location) = match location {
        Some(location) => (
            " with the same location",
            format!(" --location {}", text::hint_url(location)),
        ),
        None => ("", String::new()),
    };
    let command = add(&format!(" --from '<file>'{location} --replace --pull"));
    format!(
        "bundle the description and the files it refers to into one file, with a tool such as Redocly CLI (redocly bundle), then add that file{same}:\n    {command}"
    )
}
