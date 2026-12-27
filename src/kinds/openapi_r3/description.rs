//! What `ob source add --from` reads: an OpenAPI description, at a URL, in a
//! file or on standard input, read as the OpenAPI kinds read one (OA31-012)
//! by the client's loader, so ob parses no description itself, and made into
//! the source data the kinds take (OA31-010): `document`, the description's
//! JSON value, which by OAS §4.2 is the description, JSON or YAML being
//! only its spelling; and `location`, the URI it was retrieved from after
//! redirects (OA31-018), or the one `--location` names. The kind is the one
//! the description's edition selects. The kind's check then takes the data
//! as `--data` gives it.
mod split;

use crate::{
    kinds::{
        DESCRIPTION, DescriptionError as Error, DescriptionHints, DescriptionInput,
        DescriptionReader, DescriptionText, Ingested, Recognised, Retrieval, SourceNote as Warning,
        names,
    },
    text,
};
use dynamic_openapi_client::{
    Diagnostic, Document as OpenApi,
    diagnostics::{Code, DiagnosticReason, LimitKind, VersionReason, YamlReason},
    exact::Value,
    graph::{DocumentBuilder, ReferenceKind, ResourceHandle, ResourceInput, YamlKeys},
    inspect::{Edition, Method, ServerDescription},
};
use openbindings::{JsonRef, JsonValue};
use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap};
use text::quoted;
type Result<T> = std::result::Result<T, Error>;
pub(super) struct Reader;

pub(super) mod forms;
mod kept_server;
mod reach;
pub(super) use kept_server::{left_out, logins_of, unused_choice, without_login};
pub(super) use reach::{held, reach};
mod review;
mod series;
mod servers;
pub(super) use series::several_outputs;

impl crate::kinds::Provider {
    /// Options to add to a file refresh command for this source's description.
    pub fn file_refresh_options(&self, data: Option<JsonRef<'_>>) -> &'static str {
        if self.description_reader().is_none() || !super::supports(self.kind()) {
            return "";
        }
        let Some(data) = data.filter(|d| d.get("location").is_none()) else {
            return "";
        };
        let Some(description) = embedded(data) else {
            return "";
        };
        file_location(&description, || References::read(&description).relative)
    }
}

fn file_location(description: &OpenApi, relative_refs: impl FnOnce() -> bool) -> &'static str {
    if offers_relative(description)
        || relative_refs()
        || description.operations().any(|op| {
            // A publisher's bundled copy can also supply an omitted Operation Object.
            op.value()
                .get("$ref")
                .is_some_and(|v| v.as_str().is_some_and(relative_reference))
        })
    {
        " --location '<url>'"
    } else {
        ""
    }
}

impl DescriptionReader for Reader {
    fn recognise(&self, text: DescriptionText<'_>) -> Option<Recognised> {
        let kind = match text {
            DescriptionText::Json(json) => openbindings_openapi::kind_for_value(json),
            DescriptionText::Unparsed(bytes) => {
                let options = super::options();
                openbindings_openapi::check_description_yaml(bytes, &options.description_limits())
                    .ok()?;
                let description = parse(bytes, None, &options).ok()?;
                kind("description", &description).ok()
            }
        }?;
        Some(Recognised {
            kind,
            message: "it is an OpenAPI description, which a source of an OBI can stand for",
        })
    }

    fn add_hint(&self, command: &str) -> String {
        format!(
            "{command} adds an OpenAPI {} description, under the kind its edition selects",
            super::edition_names("or")
        )
    }

    fn retrieval(&self) -> &'static Retrieval {
        &DESCRIPTION
    }

    fn sign_in(&self, url: &str, hints: &dyn DescriptionHints) -> String {
        signed_in(url, hints)
    }

    fn missing_resources(
        &self,
        data: JsonRef<'_>,
        hints: &dyn crate::kinds::SourceHints,
    ) -> Vec<Warning> {
        let Some(description) = embedded(data) else {
            return Vec::new();
        };
        let location = data.get("location").and_then(JsonRef::as_str);
        References::read(&description).warnings(
            &description,
            location.as_deref(),
            |opts| hints.add(opts),
            |opts| hints.pull(opts),
        )
    }

    fn may_require_context(&self, data: JsonRef<'_>) -> bool {
        let Some(document) = data.get("document").filter(|d| d.members().is_some()) else {
            return true;
        };
        // A Swagger 2.0 call's destination depends on schemes, host, basePath
        // and the retrieval base, which only the provider's preflight judges.
        if document.get("swagger").is_some() || self.may_require_credentials(data) {
            return true;
        }
        let base = data
            .get("location")
            .and_then(JsonRef::as_str)
            .and_then(|location| reqwest::Url::parse(&location).ok());
        let root = std::cell::LazyCell::new(|| {
            server_may_require_context(declared_servers(document), base.as_ref())
        });
        document
            .get("paths")
            .and_then(JsonRef::members)
            .is_none_or(|mut paths| {
                paths.any(|path| {
                    let item = path.value;
                    // A Path Item reference can declare another server list.
                    if item.get("$ref").is_some() {
                        return true;
                    }
                    let inherited = std::cell::LazyCell::new(|| {
                        declared_servers(item)
                            .map(|list| server_may_require_context(Some(list), base.as_ref()))
                            .unwrap_or_else(|| *root)
                    });
                    METHODS.iter().filter_map(|name| item.get(name)).any(|op| {
                        declared_servers(op)
                            .map(|list| server_may_require_context(Some(list), base.as_ref()))
                            .unwrap_or_else(|| *inherited)
                    })
                })
            })
    }

    fn kept_context_check<'a>(
        &self,
        old: JsonRef<'a>,
        new: JsonRef<'a>,
    ) -> Option<crate::kinds::KeptContextCheck<'a>> {
        Some(kept_server::check(old, new))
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
        openbindings_openapi::check_description_yaml(input.bytes, &options.description_limits())
            .map_err(|error| {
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
            })?;
        let description = parse(input.bytes, input.location, &options)
            .map_err(|d| unreadable(what, &d, input.bytes))?;
        let root = description.root();
        if root.get("openapi").is_none() && root.get("swagger").is_none() {
            return Ok(None);
        }
        let selected = kind(what, &description)?;
        let edition = super::known(selected).map(|(edition, _)| edition);
        // The supported kind spelled `kind`, if it reads this edition.
        let reading = |kind: &str| {
            super::known(kind)
                .filter(|(reads, _)| Some(reads) == edition.as_ref())
                .map(|(_, kind)| kind)
        };
        let version = description.version().unwrap_or_default();
        let version = text::visible(&version);
        let swagger = matches!(edition, Some(Edition::Swagger20));
        let described = if swagger {
            "a Swagger 2.0 description".to_owned()
        } else {
            format!("an OpenAPI {version} description")
        };
        let key = text::visible(input.key);
        let kind = match (input.named, input.kept) {
            (Some(named), _) => reading(named).ok_or_else(|| {
                Error::usage(format!(
                    "{what} is {described}, which {selected} reads, not {}",
                    text::visible(named)
                ))
                .hint("omit --kind: --from takes the kind from the description")
            })?,
            // Only --kind moves a source from the retired 3.2 kind.
            (None, Some(kept)) if kept == super::RETIRED_32 => {
                return Err(Error::refuse(format!(
                    "source {key} has kind {kept}, which this ob does not support, and keeps it unless --kind names another; nothing was written"
                ))
                .hint(format!(
                    "review every binding on source {key}, then give --kind {selected} --replace to change its kind deliberately"
                )));
            }
            // Only --kind moves a 3.2 source to another edition's kind, or any
            // source, whatever its kind, to or from the Swagger 2.0 kind.
            (None, Some(kept))
                if kept == openbindings_openapi::KIND_32
                    || kept == openbindings_openapi::KIND_20
                    || swagger =>
            {
                reading(kept).ok_or_else(|| {
                    Error::refuse(format!(
                        "{what} is {described}, which {} does not read, and source {key} keeps its kind unless --kind names another; nothing was written",
                        text::visible(kept)
                    ))
                    .hint(format!(
                        "review every binding on source {key}, then give --kind {selected} to change its kind deliberately"
                    ))
                })?
            }
            _ => selected,
        };
        let description = if input.resources.is_empty() {
            description
        } else {
            split::bundle(description, input, &options)?
        };
        let data = data(&description, input.location)?;
        let key = input.key;
        let resources = References::read(&description);
        let mut notes: Vec<_> = redirected(input, &description, resources.relative)
            .into_iter()
            .collect();
        notes.extend(query(input));
        if input.location.is_none() && needs_base(&description) {
            notes.push(relative(key, swagger));
        }
        notes.extend(resources.warnings(
            &description,
            input.location,
            |opts| input.hints.add(opts),
            |opts| input.hints.pull(opts),
        ));
        Ok(Some(Ingested {
            kind,
            data,
            warnings: notes,
        }))
    }
}

pub(super) const METHODS: [&str; 8] = [
    "get", "put", "post", "delete", "options", "head", "patch", "trace",
];

/// Swagger 2.0 declares no Server Objects. The client derives each
/// operation's servers from its schemes, or the document's, with host and
/// basePath, against the retrieval base.
fn swagger(description: &OpenApi) -> bool {
    matches!(description.edition(), Ok(Edition::Swagger20))
}

/// An empty server list defers to the enclosing one during preflight.
fn declared_servers(object: JsonRef<'_>) -> Option<JsonRef<'_>> {
    object
        .get("servers")
        .filter(|s| s.elements().is_none_or(|items| items.len() != 0))
}

fn server_may_require_context(list: Option<JsonRef<'_>>, base: Option<&reqwest::Url>) -> bool {
    let url = match list {
        None => Cow::Borrowed("/"),
        Some(list) => {
            let Some(mut servers) = list.elements().filter(|servers| servers.len() == 1) else {
                return true;
            };
            let Some(server) = servers.next() else {
                return true;
            };
            let Some(url) = server.get("url").and_then(JsonRef::as_str) else {
                return true;
            };
            // A fixed HTTP scheme and defaults for the variables let
            // preflight elect this server without a base URL from the caller.
            if url.contains(['{', '}']) {
                return !(url.starts_with("https://") || url.starts_with("http://"))
                    || url.split('{').skip(1).any(|part| {
                        part.split_once('}').is_none_or(|(name, _)| {
                            server
                                .get("variables")
                                .and_then(|vars| vars.get(name)?.get("default")?.as_str())
                                .is_none()
                        })
                    });
            }
            url
        }
    };
    reqwest::Url::parse(&url)
        .ok()
        .or_else(|| base.and_then(|base| base.join(&url).ok()))
        .is_none_or(|url| !matches!(url.scheme(), "http" | "https"))
}

#[test]
fn context_can_be_ruled_out_only_when_every_operation_has_a_server_and_no_schemes() {
    use serde_json::json;
    let one = json!([{"url":"https://kiln.example"}]);
    let two = json!([{"url":"https://first.example"},{"url":"https://next.example"}]);
    let template =
        json!([{"url":"https://{region}.example","variables":{"region":{"enum":["one","two"]}}}]);
    let with_default =
        json!([{"url":"https://{region}.example","variables":{"region":{"default":"one"}}}]);
    for (root, path, operation, location, expected) in [
        (one.clone(), json!([]), json!([]), None, false),
        (two.clone(), one.clone(), json!([]), None, false),
        (one.clone(), two.clone(), json!([]), None, true),
        (one.clone(), json!([]), two, None, true),
        (one.clone(), json!([]), template, None, true),
        (one, json!([]), with_default, None, false),
        (json!([]), json!([]), json!([]), None, true),
        (
            json!([]),
            json!([]),
            json!([]),
            Some("https://kiln.example/api.json"),
            false,
        ),
    ] {
        let mut data = json!({"document":{"openapi":"3.1.1","servers":root,
            "paths":{"/read":{"servers":path,"get":{"servers":operation}}}}});
        if let Some(location) = location {
            data["location"] = json!(location);
        }
        let data = JsonValue::parse(data.to_string()).unwrap();
        assert_eq!(
            Reader.may_require_context(data.view()),
            expected,
            "{}",
            data.text()
        );
    }
}

/// A Swagger 2.0 description declares no Server Objects, so a servers
/// member, which 3.x would read, never rules out context: preflight judges.
/// A replacement names a destination that moved with host or schemes,
/// including one operation's own schemes.
#[test]
fn a_swagger_destination_is_the_clients_to_derive() {
    use serde_json::json;
    let data = |host: &str, write: &str| {
        let data = json!({"location":"https://spec.example/swagger.json",
            "document":{"swagger":"2.0","info":{"title":"t","version":"1"},
            "host":host,"basePath":"/v1","schemes":["https"],
            "servers":[{"url":"https://decoy.example"}],
            "paths":{"/read":{"get":{"responses":{"200":{"description":"ok"}}}},
                "/write":{"post":{"schemes":[write],"responses":{"200":{"description":"ok"}}}}}}});
        JsonValue::parse(data.to_string()).unwrap()
    };
    let before = data("a.example", "https");
    assert!(Reader.may_require_context(before.view()));
    let note = |after: &JsonValue| Reader.replacement_note(before.view(), after.view(), "changed");
    assert_eq!(note(&data("a.example", "https")), None);
    let moved = note(&data("b.example", "https")).unwrap();
    assert!(
        moved.contains("a.example") && moved.contains("b.example") && !moved.contains("decoy"),
        "{moved}"
    );
    let one = note(&data("a.example", "http")).unwrap();
    assert!(one.ends_with(" for 1 operation (POST /write)"), "{one}");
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

#[cfg(test)]
thread_local! {
    /// How many descriptions this thread has read with [`parse`].
    pub(super) static READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The description read as the kind reads it (OA31-012): JSON as JSON, else
/// one YAML document, each scalar mapping key as its text, so a status code
/// written `200:` is the key "200", the tolerance the kind names (adoption
/// round, ruling 3). `location` is its retrieval URI and base.
pub(super) fn parse(
    bytes: &[u8],
    location: Option<&str>,
    options: &openbindings_openapi::Options,
) -> std::result::Result<OpenApi, Diagnostic> {
    #[cfg(test)]
    READS.set(READS.get() + 1);
    let input = match location {
        Some(uri) => ResourceInput::at(uri, bytes.to_vec())?,
        None => ResourceInput::anonymous(bytes.to_vec()),
    }
    .yaml_keys(YamlKeys::ScalarText);
    let mut builder =
        DocumentBuilder::new(options.description_limits(), options.graph_limits.clone());
    let entry = builder.add(input)?;
    builder.build(entry)
}

pub(super) fn embedded(data: JsonRef<'_>) -> Option<OpenApi> {
    let document = data.get("document")?;
    let location = data.get("location").and_then(JsonRef::as_str);
    let text = document.as_str().unwrap_or_else(|| document.text());
    parse(text.as_bytes(), location.as_deref(), &super::options()).ok()
}

pub(super) fn bound_operation(
    binding: &openbindings::Binding,
) -> Option<dynamic_openapi_client::Operation> {
    Some(bound(binding)?.1)
}

/// The operation `binding` names, where it holds a `$ref` itself. A preflight
/// has already read the whole description once. In one embedded as an object,
/// this looks only at the operation, and reads the rest again only for an
/// operation that holds a `$ref` or whose Path Item does.
pub(super) fn operation_beside_reference(
    binding: &openbindings::Binding,
) -> Option<dynamic_openapi_client::Operation> {
    let data = binding.data()?;
    let source = binding.source();
    let paths = source.value().at("/data/document/paths");
    if let Some(item) = paths.and_then(|paths| paths.get(&data.get("path")?.as_str()?))
        && item.get("$ref").is_none()
    {
        let named = match data.get("additionalMethod") {
            Some(token) => item.get("additionalOperations")?.get(&token.as_str()?)?,
            None => item.get(&data.get("method")?.as_str()?)?,
        };
        named.get("$ref")?;
    }
    bound_operation(binding).filter(|operation| operation.value().get("$ref").is_some())
}

/// How many logins the operation of `binding` lists, its own or the document's,
/// where a description embedded as an object says so without a `$ref` to it.
/// Reading the whole description again takes seconds for a large one.
pub(super) fn listed_logins(binding: &openbindings::Binding) -> Option<usize> {
    let data = binding.data()?;
    let source = binding.source();
    let document = source.value().at("/data/document")?;
    let item = document.get("paths")?.get(&data.get("path")?.as_str()?)?;
    let operation = match data.get("additionalMethod") {
        Some(token) => item.get("additionalOperations")?.get(&token.as_str()?)?,
        None => item.get(&data.get("method")?.as_str()?)?,
    };
    if item.get("$ref").or_else(|| operation.get("$ref")).is_some() {
        return None;
    }
    let listed = operation
        .get("security")
        .or_else(|| document.get("security"))?;
    Some(listed.elements()?.len())
}

/// The description of `binding`'s source, and the operation it names there.
fn bound(binding: &openbindings::Binding) -> Option<(OpenApi, dynamic_openapi_client::Operation)> {
    let data = binding.data()?;
    let path = data.get("path")?.as_str()?;
    let method = binding_method(data.view())?.1;
    let description = embedded(binding.source().value().get("data")?)?;
    let operation = description.operation(&path, method).ok()?;
    Some((description, operation))
}

pub(super) fn binding_method(data: JsonRef<'_>) -> Option<(&'static str, Method)> {
    match (data.get("method"), data.get("additionalMethod")) {
        (Some(method), None) if !method.as_str()?.bytes().any(|b| b.is_ascii_uppercase()) => {
            Some(("/method", Method::parse(&method.as_str()?)?))
        }
        (None, Some(method)) => Some((
            "/additionalMethod",
            Method::from_token(&method.as_str()?).ok()?,
        )),
        _ => None,
    }
}

/// What to say of names in the binding's data that no schema has.
pub(super) fn name_notes(
    binding: &openbindings::Binding,
    meant: names::Meant<'_>,
) -> Vec<(&'static str, String)> {
    let source = binding.source();
    let document = source.value().at("/data/document");
    let data = binding.value().get("data");
    let takes = data.and_then(openbindings_openapi::input_members);
    let takes = takes.into_iter().flat_map(|members| members.names);
    let answers = document.and_then(|document| answers(document, data?));
    names::notes(
        binding,
        takes.map(Cow::into_owned).collect(),
        &answers.unwrap_or_default(),
        meant,
    )
}

/// The schemas of everything that a successful answer can hold, if a description that
/// is embedded as an object says it for JSON alone.
fn answers<'a>(document: JsonRef<'a>, data: JsonRef<'_>) -> Option<Vec<names::Schema<'a>>> {
    let item = document.get("paths")?.get(&data.get("path")?.as_str()?)?;
    let operation = match data.get("additionalMethod") {
        Some(token) => item.get("additionalOperations")?.get(&token.as_str()?)?,
        None => item.get(&data.get("method")?.as_str()?)?,
    };
    if item.get("$ref").or_else(|| operation.get("$ref")).is_some() {
        return None;
    }
    let swagger = document.get("swagger").is_some();
    let edition = document.get("openapi").and_then(JsonRef::as_str);
    let only_reference = swagger || edition?.starts_with("3.0");
    let responses = operation.get("responses")?;
    let mut good: Vec<_> = (responses.members()?)
        .filter(|it| it.name.as_str().is_some_and(|it| it.starts_with('2')))
        .map(|it| it.value)
        .collect();
    if good.is_empty() {
        good.push(responses.get("default")?);
    }
    let mut schemas = Vec::new();
    for response in good {
        let response = match response.get("$ref") {
            Some(reference) => names::local(document, reference)?,
            None => response,
        };
        let mut add = |value| {
            schemas.push(names::Schema {
                document,
                value,
                only_reference,
            });
        };
        if swagger {
            add(response.get("schema")?);
            continue;
        }
        // One without content gives no value to read.
        for media in response
            .get("content")
            .and_then(JsonRef::members)
            .into_iter()
            .flatten()
        {
            let name = media.name.as_str()?.to_ascii_lowercase();
            let name = name.split(';').next()?.trim();
            if name != "application/json" && !name.ends_with("+json") {
                return None;
            }
            add(media.value.get("schema")?);
        }
    }
    Some(schemas)
}

/// The method and path of a binding's request, such as `GET /orders`. A path
/// that could pass for words of this ob, since it has a space, is in quotes.
pub(super) fn call_name(data: JsonRef<'_>) -> Option<String> {
    let path = data.get("path")?.as_str()?;
    let (_, method) = binding_method(data)?;
    let is_plain = |c: char| c.is_ascii_graphic() && !matches!(c, '"' | '\\');
    let path = match path.chars().all(is_plain) {
        true => text::cut(&path),
        false => text::excerpt(&path),
    };
    Some(format!("{} {path}", text::cut(method.as_str())))
}

fn server_change(old: JsonRef<'_>, new: JsonRef<'_>, verb: &str) -> Option<String> {
    let old_base = old.get("location").and_then(JsonRef::as_str);
    let new_base = new.get("location").and_then(JsonRef::as_str);
    let bases = (old_base.as_deref(), new_base.as_deref());
    if let Some(note) =
        direct_server_change(old.get("document")?, new.get("document")?, bases, verb)
    {
        return note;
    }

    // Text entered directly as source data and Path Item references still
    // need the client to read the description and resolve its operations.
    let before = embedded(old)?;
    let after = embedded(new)?;
    let operations = before
        .operations()
        .map(|op| ((op.path().to_owned(), op.method()), op))
        .collect::<HashMap<_, _>>();
    let mut changes = OperationServers::default();
    for op in after.operations() {
        let Some(prior) = operations.get(&(op.path().to_owned(), op.method())) else {
            continue;
        };
        let (Ok(prior_servers), Ok(now)) = (prior.servers(), op.servers()) else {
            continue;
        };
        fn choice(server: &ServerDescription) -> ServerChoice<'_> {
            (
                Cow::Borrowed(&*server.url),
                server.variables.as_ref().map(|v| Cow::Borrowed(v.raw())),
            )
        }
        let old_choices = prior_servers.iter().map(choice).collect::<Vec<_>>();
        let now = now.iter().map(choice).collect::<Vec<_>>();
        if let Some(note) = server_choices_changed(&old_choices, &now, bases, verb) {
            let inherits_root = |op: &dynamic_openapi_client::Operation, swagger: bool| {
                if swagger {
                    // An operation's own schemes replace the document's.
                    return op.value().get("schemes").is_none();
                }
                op.inspect()
                    .servers
                    .is_none_or(|s| s.location().pointer == "/servers")
            };
            if inherits_root(prior, swagger(&before)) && inherits_root(&op, swagger(&after)) {
                return Some(note);
            }
            changes.record(note, op.method().as_str(), op.path());
        }
    }
    if let Some(note) = changes.note(verb) {
        return Some(note);
    }
    // Swagger 2.0 declares its destination in schemes, host and basePath.
    let members: &[&str] = if swagger(&before) || swagger(&after) {
        &["servers", "schemes", "host", "basePath"]
    } else {
        &["servers"]
    };
    let same = members.iter().all(
        |name| match (before.root().get(name), after.root().get(name)) {
            (None, None) => true,
            (Some(a), Some(b)) => same_json(a.raw(), b.raw()),
            _ => false,
        },
    );
    (!same).then(|| format!("server declarations {verb}"))
}

/// Compare server lists directly in the already indexed source data when
/// operations are written inline, in the client's authored path/method order.
/// The outer option is absent when the client needs to resolve the paths.
fn direct_server_change(
    before: JsonRef<'_>,
    after: JsonRef<'_>,
    bases: (Option<&str>, Option<&str>),
    verb: &str,
) -> Option<Option<String>> {
    // A Swagger 2.0 destination is the client's to derive, never these lists.
    if before.get("swagger").is_some() || after.get("swagger").is_some() {
        return None;
    }
    let old_paths = before.get("paths")?;
    let new_paths = after.get("paths")?;
    if old_paths
        .members()?
        .chain(new_paths.members()?)
        .any(|path| path.value.get("$ref").is_some())
    {
        return None;
    }
    let old_root = before.get("servers");
    let new_root = after.get("servers");
    let same_root = same_member(old_root, new_root);
    let mut changes = OperationServers::default();
    // Compare only operations present in both descriptions.
    for path in new_paths.members()? {
        let Some(name) = path.name.as_str().filter(|name| name.starts_with('/')) else {
            continue;
        };
        let Some(old_item) = old_paths.get(&name) else {
            continue;
        };
        let new_item = path.value;
        let new_ops = new_item.members().into_iter().flatten();
        let old_path_servers = old_item.get("servers");
        let new_path_servers = new_item.get("servers");
        for op in new_ops {
            let Some(method) = op.name.as_str().filter(|name| METHODS.contains(&&**name)) else {
                continue;
            };
            let Some(prior) = old_item.get(&method).filter(|op| op.members().is_some()) else {
                continue;
            };
            if op.value.members().is_none() {
                continue;
            }
            let old_servers = prior.get("servers").or(old_path_servers);
            let new_servers = op.value.get("servers").or(new_path_servers);
            let inherits_root = old_servers.is_none() && new_servers.is_none();
            if bases.0 == bases.1 && inherits_root && same_root {
                continue;
            }
            let old_servers = old_servers.or(old_root);
            let new_servers = new_servers.or(new_root);
            if bases.0 == bases.1 && same_member(old_servers, new_servers) {
                continue;
            }
            let (Some(prior), Some(now)) =
                (server_choices(old_servers), server_choices(new_servers))
            else {
                continue;
            };
            if let Some(note) = server_choices_changed(&prior, &now, bases, verb) {
                if inherits_root {
                    return Some(Some(note));
                }
                changes.record(note, &method, &name);
            }
        }
    }
    Some(
        changes
            .note(verb)
            .or_else(|| (!same_root).then(|| format!("server declarations {verb}"))),
    )
}

#[derive(Default)]
struct OperationServers {
    count: usize,
    first: String,
}
impl OperationServers {
    fn record(&mut self, note: String, method: &str, path: &str) {
        if self.count == 0 {
            self.first = format!(
                "{note} for 1 operation ({} {})",
                method.to_ascii_uppercase(),
                text::visible(path)
            );
        }
        self.count += 1;
    }
    fn note(self, verb: &str) -> Option<String> {
        match self.count {
            0 => None,
            1 => Some(self.first),
            n => Some(format!("servers {verb} for {n} operations")),
        }
    }
}

fn same_member(a: Option<JsonRef<'_>>, b: Option<JsonRef<'_>>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => {
            a.text() == b.text() || a.to_owned().semantic_eq(&b.to_owned()) == Some(true)
        }
        _ => false,
    }
}

type ServerChoice<'a> = (Cow<'a, str>, Option<Cow<'a, str>>);

fn server_choices(list: Option<JsonRef<'_>>) -> Option<Vec<ServerChoice<'_>>> {
    if let Some(list) = list {
        let choices = list
            .elements()?
            .map(|server| {
                Some((
                    server.get("url")?.as_str()?,
                    server.get("variables").map(JsonRef::text),
                ))
            })
            .collect::<Option<Vec<_>>>()?;
        if !choices.is_empty() {
            return Some(choices);
        }
    }
    Some(vec![(Cow::Borrowed("/"), None)])
}

fn server_choices_changed(
    prior: &[ServerChoice<'_>],
    now: &[ServerChoice<'_>],
    (old_base, new_base): (Option<&str>, Option<&str>),
    verb: &str,
) -> Option<String> {
    if prior.len() != now.len() {
        return Some(format!("server choices {verb}"));
    }
    let effective = |url: &str, base: Option<&str>| {
        reqwest::Url::parse(url)
            .ok()
            .or_else(|| base.and_then(|base| reqwest::Url::parse(base).ok()?.join(url).ok()))
            .map(|url| url.to_string())
            .unwrap_or_else(|| url.to_owned())
    };
    let shown = |authored: &str, resolved: &str, base: Option<&str>| {
        if !authored.contains(['{', '}']) {
            return text::public_url(resolved).into_owned();
        }
        let Some(base) = base.filter(|_| reqwest::Url::parse(authored).is_err()) else {
            return text::public_url(authored).into_owned();
        };
        // Resolve the template without the URL parser escaping its braces or
        // lowercasing a host variable. Substitute the whole variable so its
        // authored name never goes through URL normalization.
        let mut marker = "ob-server-template-".to_owned();
        let resolved = resolved.to_ascii_lowercase();
        let authored_lower = authored.to_ascii_lowercase();
        let base_lower = base.to_ascii_lowercase();
        while resolved.contains(&marker)
            || authored_lower.contains(&marker)
            || base_lower.contains(&marker)
        {
            marker.push('-');
        }
        let mut escaped = String::with_capacity(authored.len());
        let mut variables = Vec::new();
        let mut rest = authored;
        while let Some((before, variable)) = rest.split_once('{') {
            let Some((name, after)) = variable.split_once('}') else {
                break;
            };
            escaped.push_str(before);
            let token = format!("{marker}{}-end", variables.len());
            escaped.push_str(&token);
            variables.push((token, name));
            rest = after;
        }
        escaped.push_str(rest);
        let url = effective(&escaped, Some(base));
        let mut shown = text::public_url(&url).into_owned();
        for (token, name) in variables {
            shown = shown.replace(&token, &format!("{{{}}}", text::visible(name)));
        }
        shown
    };
    for ((old, a_variables), (new, b_variables)) in prior.iter().zip(now) {
        let a = effective(old, old_base);
        let b = effective(new, new_base);
        let same_variables = a_variables == b_variables
            || matches!((a_variables, b_variables), (Some(a), Some(b)) if same_json(a, b));
        if a != b || !same_variables {
            if prior.len() == 1 && text::public_url(&a) != text::public_url(&b) {
                return Some(format!(
                    "server {verb} from {} to {}",
                    shown(old, &a, old_base),
                    shown(new, &b, new_base)
                ));
            }
            return Some(format!("server choices {verb}"));
        }
    }
    None
}

fn same_json(a: &str, b: &str) -> bool {
    match (
        crate::document_limits::value(a),
        crate::document_limits::value(b),
    ) {
        (Ok(a), Ok(b)) => a.semantic_eq(&b) == Some(true),
        _ => false,
    }
}

/// Why the loader could not read the description, in ob's words (STYLE
/// S4), where it is: the line and column of the text read, counted in
/// characters.
fn unreadable(what: &str, diagnostic: &Diagnostic, read: &[u8]) -> Error {
    use YamlReason as Y;
    let mut offset = diagnostic.location().map(|at| at.start);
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
        (Code::InvalidJson, _) => invalid_json(read, &mut offset),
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
            let mib = maximum >> 20;
            let maximum = text::grouped(*maximum);
            match kind {
                LimitKind::DocumentBytes | LimitKind::NormalizedBytes => {
                    format!("as JSON it takes more than {maximum} bytes")
                }
                LimitKind::Depth => format!("it nests more than {maximum} levels deep"),
                LimitKind::Nodes => format!("it holds more than {maximum} values"),
                LimitKind::GraphRetainedBytes => {
                    format!(
                        "preparing the OpenAPI description exceeds ob's {mib} MiB memory allowance for its source graph"
                    )
                }
                LimitKind::GraphReferenceEdges => {
                    format!("the OpenAPI source graph has more than {maximum} references")
                }
                LimitKind::AliasSteps => {
                    format!("its YAML aliases chain more than {maximum} steps")
                }
                _ => "it is larger than the OpenAPI kinds read".into(),
            }
        }
        _ => "it is not an OpenAPI description ob can read".into(),
    };
    let at = offset
        .map(|at| format!("at {}, ", position(diagnostic, read, at)))
        .unwrap_or_default();
    let error = Error::usage(format!("cannot read {what}: {at}{why}"));
    if diagnostic.code() == Code::UnsupportedString {
        return error.hint("replace the invalid character in the description");
    }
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
        Some(DiagnosticReason::Limit {
            kind: LimitKind::GraphRetainedBytes | LimitKind::GraphReferenceEdges,
            ..
        }) => error.hint("extract the operations you need with their references and components"),
        _ => error,
    }
}

fn invalid_json(bytes: &[u8], offset: &mut Option<usize>) -> String {
    let error = serde_json::from_slice::<&serde_json::value::RawValue>(bytes).err();
    if let Some(error) = error {
        if error.is_eof() {
            return "the JSON text ends before its value is complete".into();
        }
        if error.to_string().starts_with("invalid escape at line ") {
            if let Some((start, escape)) = offset.and_then(|at| malformed_escape(bytes, at)) {
                *offset = Some(start);
                return format!("invalid JSON escape {escape}");
            }
            return "invalid JSON string escape".into();
        }
    }
    "the text is not valid JSON".into()
}

fn malformed_escape(bytes: &[u8], at: usize) -> Option<(usize, String)> {
    // The parser points at the fourth byte following \u, even if the
    // string ended before then. The backslash itself must be unescaped.
    if let Some(start) = at.checked_sub(5)
        && let Some(raw) = bytes.get(start..=at)
        && raw.starts_with(b"\\u")
        && bytes[..start]
            .iter()
            .rev()
            .take_while(|&&b| b == b'\\')
            .count()
            .is_multiple_of(2)
    {
        let end = raw.iter().position(|&b| b == b'"').unwrap_or(raw.len());
        return Some((
            start,
            text::visible(&String::from_utf8_lossy(&raw[..end])).into_owned(),
        ));
    }
    let start = at.checked_sub(1)?;
    if bytes.get(start) != Some(&b'\\') {
        return None;
    }
    let prefix = bytes.get(at..at.saturating_add(4).min(bytes.len()))?;
    let ch = prefix.utf8_chunks().next()?.valid().chars().next()?;
    let mut shown = String::new();
    if text::needs_escape(ch) {
        text::escape(&mut shown, ch);
    } else {
        shown.push('\\');
        shown.push(ch);
    }
    Some((start, shown))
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

/// The kind the description's edition selects. A `--kind` must agree with it.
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
    match description.edition() {
        Ok(edition) => super::EDITIONS
            .iter()
            .find_map(|(supported, kind)| (*supported == edition).then_some(*kind))
            .ok_or_else(|| {
                none("an OpenAPI").hint("ob kind shows the kinds this ob supports, and for what")
            }),
        Err(d) => {
            Err(match d.reason() {
                Some(DiagnosticReason::Version(VersionReason::Missing)) => Error::usage(format!(
                    "{what} is not an OpenAPI description: it has no openapi member"
                )).hint("give --from an OpenAPI 3 description with an openapi version"),
                Some(DiagnosticReason::Version(VersionReason::Conflicting)) => Error::usage(
                    format!("{what} declares both a swagger and an openapi version"),
                ).hint("for an OpenAPI 3 description, keep openapi and remove swagger"),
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
            })
        }
    }
}

/// The source data: the document's JSON value, every member in its order
/// and every number as written, and the location, if there is one.
fn data(description: &OpenApi, location: Option<&str>) -> Result<JsonValue> {
    source_data(
        description.root().raw(),
        location,
        crate::document_limits::json(),
    )
}
fn source_data(
    raw: &str,
    location: Option<&str>,
    limits: openbindings::JsonLimits,
) -> Result<JsonValue> {
    let mut text = String::with_capacity(raw.len() + 64);
    text.push_str("{\"document\":");
    text.push_str(raw);
    if let Some(location) = location {
        text.push_str(",\"location\":");
        text.push_str(
            &JsonValue::string(location)
                .map_err(|e| Error::usage(e.to_string()))?
                .text(),
        );
    }
    text.push('}');
    JsonValue::parse_owned_with_limits(text.into_bytes(), limits)
        .map_err(|e| {
            let resource = match e.code() {
                "byte-limit" => format!("{} bytes", limits.max_bytes),
                "depth-limit" => format!("{} levels", limits.max_depth),
                "node-limit" => format!("{} JSON values", limits.max_nodes),
                _ => return Error::usage(format!("cannot hold the description as source data: {e}")),
            };
            let error = Error::usage(format!("cannot hold the description as source data: {e}. The wrapper must fit within {resource}"));
            description_limit(error)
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
fn relative(key: &str, swagger: bool) -> Warning {
    let servers = if swagger {
        "its Swagger 2.0 description lacks a host or scheme for some operation (Swagger 2.0 takes them from the URL it was read from)"
    } else {
        "its description's servers are relative or absent (OpenAPI reads none as /)"
    };
    Warning::new(format!(
        "source {} has no location, and {servers}, so calls through it ask for a base URL",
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
/// Without a retrieval base, the client may not derive a Swagger 2.0
/// operation's servers at all, which also asks for one.
fn needs_base(description: &OpenApi) -> bool {
    let swagger = swagger(description);
    description
        .operations()
        .any(|operation| match servers::of(description, &operation) {
            Some(servers) => servers.iter().all(relative_server),
            None => swagger,
        })
}

/// Whether an operation of the description offers a relative server, which
/// its location is the base of (OA31-090).
fn offers_relative(description: &OpenApi) -> bool {
    description.operations().any(|operation| {
        servers::of(description, &operation)
            .is_some_and(|servers| servers.iter().any(relative_server))
    })
}

/// Whether a server's URL, its variables at their defaults, names no scheme:
/// a relative reference, resolved against the description's base.
fn relative_server(server: &ServerDescription) -> bool {
    let expanded = default_server_url(server.url.clone(), server.variables.as_ref());
    let scheme = expanded.split_once(':').map(|(scheme, _)| scheme);
    !scheme.is_some_and(|scheme| {
        scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
    })
}

fn default_server_url(mut expanded: String, variables: Option<&Value>) -> String {
    let variables = variables.and_then(Value::members);
    for (name, variable) in variables.into_iter().flatten() {
        if let Some(default) = variable
            .get("default")
            .and_then(|d| d.as_str().map(str::to_owned))
        {
            expanded = expanded.replace(&format!("{{{name}}}"), &default);
        }
    }
    expanded
}

/// The warning for the resources the description refers to that it does not
/// hold, as the loader names them: operations that use them cannot be
/// called until they can be resolved (OA31-021, OA31-023; Decision 5).
#[derive(Default)]
pub(super) struct References {
    pub(super) files: BTreeSet<String>,
    relative: bool,
    /// References other than Path Items, which the file list already covers.
    other_sites: BTreeSet<String>,
}

impl References {
    pub(super) fn read(description: &OpenApi) -> Self {
        let mut found = Self::default();
        let resource = description.entry_resource();
        for issue in description.graph_issues() {
            let reference = issue
                .resource_need()
                .map(|need| need.source())
                .or_else(|| description.root().pointer(&issue.location()?.pointer).ok());
            if let Some(reference) = reference
                && let Some(raw) = reference.as_str()
                && found.record(raw, &issue, false)
            {
                found.relative |= relative_reference(raw);
            }
        }
        // The graph issues cover discovery of paths. Schema edges are resolved
        // on demand. Ask the loader only at its indexed schema positions: an
        // example or extension can hold an ordinary object named "$ref".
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
                        && self.record(raw, &issue, schema.effective_base().is_none())
                    {
                        self.other_sites.insert(authored.location().pointer);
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
                    && self.record(raw, &issue, false)
                    && site.kind() != PathItem
                {
                    self.other_sites.insert(reference.location().pointer);
                }
            }
        }
    }

    fn record(&mut self, raw: &str, issue: &Diagnostic, private_base: bool) -> bool {
        use dynamic_openapi_client::graph::ResourceNeedKind;
        let need = issue.resource_need();
        let uri = match need {
            Some(need) if need.kind() == ResourceNeedKind::Bytes => {
                need.requested_uri().unwrap_or(raw)
            }
            None if private_base
                && issue.code() == Code::MissingReference
                && fluent_uri::UriRef::parse(raw)
                    .is_ok_and(|uri| uri.scheme().is_none() && !uri.path().as_str().is_empty()) =>
            {
                raw
            }
            None if issue.code() == Code::MissingResourceBase => raw,
            _ => return false,
        };
        self.files
            .insert(uri.split('#').next().unwrap_or(uri).into());
        true
    }

    fn warnings(
        self,
        description: &OpenApi,
        location: Option<&str>,
        add: impl FnOnce(&str) -> String,
        pull: impl Fn(&str) -> String,
    ) -> Vec<Warning> {
        let noun = match self.files.len() {
            0 => return Vec::new(),
            1 => "a resource",
            _ => "resources",
        };
        let file_options = if location.is_none() {
            file_location(description, || self.relative)
        } else {
            ""
        };
        let hint = bundle(location, |opts| add(&format!("{opts}{file_options}")), pull);
        let mut message = format!("the description refers to {noun} it does not hold");
        let single_site = self.files.len() == 1 && self.other_sites.len() == 1;
        if single_site && let Some(pointer) = self.other_sites.first() {
            message.push_str(&format!(", at {}", text::visible(pointer)));
        } else if self.other_sites.is_empty() {
            message.push_str(if self.files.len() == 1 {
                ", so the operations that use it cannot be called"
            } else {
                ", so the operations that use them cannot be called"
            });
        }
        let mut warning = Warning::new(message);
        warning.details = self
            .files
            .iter()
            .map(|uri| text::resource_url(uri).into_owned())
            .collect();
        warning.details.sort_unstable();
        let mut warnings = vec![warning.hints(vec![hint])];
        if !single_site && !self.other_sites.is_empty() {
            let mut sites = Warning::new(match self.other_sites.len() {
                1 => "1 reference names a resource the description does not hold".into(),
                n => format!("{n} references name resources the description does not hold"),
            });
            sites.details.extend(
                self.other_sites
                    .iter()
                    .map(|site| text::visible(site).into_owned()),
            );
            warnings.push(sites);
        }
        warnings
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
pub(super) fn bundle(
    location: Option<&str>,
    add: impl FnOnce(&str) -> String,
    pull: impl Fn(&str) -> String,
) -> String {
    let (same, location) = match location {
        Some(location) => (
            " with the same location",
            format!(" --location {}", text::hint_url(location)),
        ),
        None => ("", String::new()),
    };
    let command = add(&format!(" --from '<file>'{location} --replace --pull"));
    format!(
        "bundle the description and the files ob needs into one file, with a tool such as Redocly CLI (redocly bundle), then add that file{same}:\n    {command}{}",
        curated_pull_note(pull)
    )
}

pub(super) fn curated_pull_note(pull: impl Fn(&str) -> String) -> String {
    let review = pull(" --check");
    format!(
        "\n    --pull adds every operation the pull offers. To choose, omit --pull, then run {review} and take entries with --apply=<entry> or --add=<binding>."
    )
}

#[cfg(test)]
#[test]
fn the_description_wrapper_counts_towards_the_source_data_bound() {
    let raw = r#"{"openapi":"3.1.0"}"#;
    let mut limits = openbindings::JsonLimits::default();
    limits.max_bytes = raw.len();
    assert!(JsonValue::parse_with_limits(raw, limits).is_ok());
    let error = source_data(raw, None, limits).unwrap_err();
    assert!(
        error
            .message
            .contains(&format!("wrapper must fit within {} bytes", raw.len()))
    );
    assert!(
        error
            .hints
            .iter()
            .any(|h| h.contains("extract the operations you need"))
    );
}
