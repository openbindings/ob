mod context;
mod description;
mod http;
mod invoke;
mod projection;
mod pull;
mod source;

use super::Provider;
use dynamic_openapi_client::Limits;
use openbindings::JsonValue;
use std::{future::Future, io, pin::Pin, rc::Rc};

pub(super) const KIND: &str = "example.openapi@1";

type Job<'a, T> = Pin<Box<dyn Future<Output = T> + 'a>>;

pub(super) fn provider() -> Provider {
    let api = Rc::new(OpenApi(http::Native::default(), source::Kept::default()));
    let embedded = Rc::new(source::Embedded::default());
    let shared = embedded.clone();
    // A preview: how its operations take input, report error responses and
    // use credentials may change (the owner's ruling of 2026-11-20).
    Provider::new(KIND, "built-in", api.clone())
        .marked_preview()
        .with_checker(api.clone())
        .with_puller(api.clone(), 0)
        .with_invoker(api, 0)
        .with_binding_check(Rc::new(move |document, key| {
            // This kind's rule reads the binding's data and its source's.
            let Some(binding) = document.binding(key) else {
                return super::BindingCheck::Met;
            };
            let Some(data) = binding.data() else {
                return super::BindingCheck::Met;
            };
            binding_problem(&embedded, binding.source().data().as_ref(), &data)
        }))
        .with_target_input(Rc::new(move |source, data| {
            target_takes(&shared, source, data)
        }))
}

/// What a binding's target takes as input, from the embedded document:
/// the input mapping of section 2 of the kind document. None for a
/// document at a URL, which is not read for it, or a target the kind
/// cannot project.
fn target_takes(
    embedded: &source::Embedded,
    source: Option<&JsonValue>,
    data: &JsonValue,
) -> Option<super::Takes> {
    use projection::InputShape;
    let (path, method) = invoke::address(Some(data)).ok()?;
    let path = path.replace("~1", "/").replace("~0", "~");
    let source = source?;
    let artifact = source.get("artifact")?;
    embedded.with(source, |doc| {
        let d = projection::describe(&doc.operation(&path, method).ok()?).ok()?;
        let input = projection::input_schema(&d, &mut Default::default()).ok()?;
        // Projected schemas name components as #/schemas/Name.
        let component = |r: &str| {
            r.strip_prefix("#/schemas/")
                .map(|name| format!("/components/schemas/{name}"))
        };
        let types = super::input::declared_types(input.view(), artifact, &component)?;
        let what = match projection::shape(&d) {
            InputShape::Path => format!("the path parameter {} itself", d.parameters[0].name()),
            InputShape::Body => "the request body itself".to_owned(),
            InputShape::Fields if d.parameters.is_empty() && d.request_body.is_none() => {
                "with no members, or no input".to_owned()
            }
            InputShape::Fields if d.request_body.is_some() => {
                "each parameter under its own name, and the body under body".to_owned()
            }
            InputShape::Fields => "each parameter under its own name".to_owned(),
        };
        Some(super::Takes { types, what })
    })?
}

/// The binding-data rule the descriptor's schema cannot state: a binding
/// whose source embeds its document targets an operation of that document.
/// A document at a URL is not read for it, so its target is not checked.
fn binding_problem(
    embedded: &source::Embedded,
    source: Option<&JsonValue>,
    data: &JsonValue,
) -> super::BindingCheck {
    use super::BindingCheck::{Met, NotChecked, Problem};
    let Ok((path, method)) = invoke::address(Some(data)) else {
        return Met;
    };
    let path = path.replace("~1", "/").replace("~0", "~");
    let Some(absent) =
        source.and_then(|s| embedded.with(s, |doc| invoke::absent(doc, &path, method)))
    else {
        let why = match source {
            Some(s) if s.get("artifact").is_some() => {
                "embeds an OpenAPI document this kind does not admit"
            }
            Some(_) => "references its OpenAPI document instead of embedding it",
            None => "has no data",
        };
        return NotChecked(super::Unchecked {
            at: "/target",
            what: "target",
            why: why.into(),
            pull_checks: true,
            code: None,
        });
    };
    absent.map_or(Met, |what| {
        Problem(super::BindingProblem {
            at: "/target",
            message: format!("the embedded OpenAPI document {what}"),
        })
    })
}

struct OpenApi<T>(T, source::Kept);

const MAX_BYTES: usize = 4 * 1024 * 1024;

/// The User-Agent every request of the kind sends; some APIs refuse requests
/// without one.
const AGENT: &str = concat!("ob/", env!("CARGO_PKG_VERSION"));

fn engine_limits() -> Limits {
    Limits {
        document_bytes: MAX_BYTES,
        body_bytes: MAX_BYTES,
        depth: 64,
        ..Limits::default()
    }
}

// Messages are built from fixed text and the facts section 4 of the kind
// document lists: a host and port, a status number, a content type, a body
// length, a name from the document, or a problem excerpt that repeats no
// credential or query value. Engine diagnostics can have pointers into
// either the artifact or the request, and native errors can contain URLs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Problem(&'static str, &'static str);

impl Problem {
    fn operational(self) -> io::Error {
        self.failed(self.1)
    }
    /// This code with a message naming what happened, as an operational
    /// failure that carries the code along.
    fn failed(self, message: impl Into<String>) -> io::Error {
        io::Error::other(super::KindFailure::new(self.0, message))
    }
    fn invocation(self) -> openbindings_invocation::InvocationError {
        self.detailed(self.1)
    }
    /// This code with a message naming what happened.
    fn detailed(self, message: &str) -> openbindings_invocation::InvocationError {
        coded(self.0, message)
    }
}

fn coded(code: &str, message: &str) -> openbindings_invocation::InvocationError {
    openbindings_invocation::InvocationError::new(
        code,
        Some(JsonValue::string(message).unwrap_or_else(|_| JsonValue::null())),
    )
    .unwrap_or_else(|_| openbindings_invocation::InvocationError::execution_failed())
}

/// Binding Invoker's code for a call that had no effect: this kind uses it
/// exactly when the operation request was not sent.
const REFUSED: &str = "ERR_REFUSED";

/// A connection or TLS session that could not be made, to the API or to a
/// document's host: nothing was sent, so the call had no effect. The kind's
/// own code rather than `ERR_REFUSED`, so a caller can tell an unreachable
/// host from a refusal (section 4 of the kind document); ob shows it as a
/// network failure. Its message begins with [CONNECT], then `host:port`.
const UNREACHABLE: Problem = Problem(
    "example.openapi.unreachable",
    "Could not connect to the server, so nothing was sent.",
);
const CONNECT: &str = "Could not connect to";

/// Whether `code`, from a failure of `kind`, is [UNREACHABLE].
pub(super) fn unreachable(kind: &str, code: &str) -> bool {
    (kind, code) == (KIND, UNREACHABLE.0)
}

/// Whether `code` is this kind's for a complete response the operation does
/// not declare.
pub(super) fn responded(code: &str) -> bool {
    code == invoke::STATUS.0
}

/// Where a request goes, as `host:port`, for messages: never the scheme's
/// user information, path, query or fragment.
fn authority(url: &str) -> String {
    reqwest::Url::parse(url)
        .ok()
        .and_then(|u| Some(format!("{}:{}", u.host_str()?, u.port_or_known_default()?)))
        .unwrap_or_else(|| "the server".into())
}
type Result<T> = std::result::Result<T, Problem>;
const DATA: Problem = Problem(
    "example.openapi.source-data",
    "Source data must contain exactly one origin, fetch or artifact.",
);
const ARTIFACT: Problem = Problem(
    "example.openapi.document",
    "Expected a self-contained OpenAPI 3.1 JSON or YAML document with info and paths, components or webhooks.",
);
// Size-limit hits have their own code, for documents and responses alike.
const DOCUMENT_TOO_LARGE: Problem = Problem(
    "example.openapi.too-large",
    "The OpenAPI document exceeds the 4 MiB limit.",
);
const RESPONSE_TOO_LARGE: Problem = Problem(
    "example.openapi.too-large",
    "The response body exceeds the 4 MiB limit.",
);
const DOCUMENT_TOO_DEEP: Problem = Problem(
    "example.openapi.too-deep",
    "The OpenAPI document nests values more than 64 levels deep.",
);
const RESPONSE_TOO_DEEP: Problem = Problem(
    "example.openapi.too-deep",
    "The response body nests values more than 64 levels deep.",
);
const REDIRECTED: Problem = Problem(
    "example.openapi.redirected",
    "The URL redirects, and this kind does not follow redirects. Use the URL it redirects to.",
);
const ACQUISITION: Problem = Problem(
    "example.openapi.acquisition",
    "The source did not serve an OpenAPI document successfully.",
);
const MALFORMED: Problem = Problem(
    "example.openapi.malformed",
    "The response body is not well-formed for its content type.",
);
const TARGET: Problem = Problem(
    "example.openapi.target",
    "The binding must point to an OpenAPI path item and method.",
);
const HTTP: Problem = Problem(
    "example.openapi.http",
    "The HTTP request did not return a complete usable response.",
);
const INPUT: Problem = Problem(
    "example.openapi.input",
    "The input cannot be sent to this HTTP operation.",
);
const PROFILE: Problem = Problem(
    "example.openapi.unsupported",
    "The operation uses a feature this OpenAPI client cannot represent.",
);
const CARRIER: Problem = Problem(
    "example.openapi.limit",
    "The generated result exceeds the supported JSON limits.",
);

fn exact<T: serde::Serialize>(value: &T) -> Result<JsonValue> {
    JsonValue::from_serializable(value).map_err(|_| CARRIER)
}

fn object<const N: usize>(fields: [(&str, JsonValue); N]) -> Result<JsonValue> {
    exact(&std::collections::BTreeMap::from(fields))
}

fn target(op: &dynamic_openapi_client::Operation) -> String {
    format!(
        "#/paths/{}/{}",
        op.path().replace('~', "~0").replace('/', "~1"),
        op.method().as_str().to_ascii_lowercase()
    )
}

#[cfg(test)]
#[path = "../../../tests/support/openapi_transport.rs"]
mod transport_tests;
