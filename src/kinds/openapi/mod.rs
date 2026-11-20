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

const KIND: &str = "example.openapi@1";

type Job<'a, T> = Pin<Box<dyn Future<Output = T> + 'a>>;

pub(super) fn provider() -> Provider {
    let api = Rc::new(OpenApi(http::Native::default()));
    Provider::new(KIND, "built-in", api.clone())
        .with_checker(api.clone())
        .with_puller(api.clone(), 0)
        .with_invoker(api, 0)
}

struct OpenApi<T>(T);

const MAX_BYTES: usize = 4 * 1024 * 1024;

fn engine_limits() -> Limits {
    Limits {
        document_bytes: MAX_BYTES,
        body_bytes: MAX_BYTES,
        depth: 64,
        ..Limits::default()
    }
}

// Only fixed codes/messages enter errors. Engine diagnostics can have pointers
// into either the artifact or the request, and native errors can contain URLs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Problem(&'static str, &'static str);

impl Problem {
    fn operational(self) -> io::Error {
        io::Error::other(self.1)
    }
    fn invocation(self) -> openbindings_invocation::InvocationError {
        openbindings_invocation::InvocationError::new(
            self.0,
            Some(JsonValue::string(self.1).unwrap_or_else(|_| JsonValue::null())),
        )
        .unwrap_or_else(|_| openbindings_invocation::InvocationError::execution_failed())
    }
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
