use super::*;
use dynamic_openapi_client::{
    Cancellation, Document, Outcome, ParameterLocation,
    inspect::Method,
    transport::{BodyState, HeaderDelivery, PreparedRequest},
};
use serde_json::json;
use std::cell::OnceCell;

pub(super) trait Transport {
    async fn send(&self, request: &PreparedRequest, cancel: Cancellation) -> Result<Outcome>;
}

#[derive(Default)]
pub(super) struct Native(OnceCell<ob_openapi_native::Client>);

impl Transport for Native {
    async fn send(&self, request: &PreparedRequest, cancel: Cancellation) -> Result<Outcome> {
        if self.0.get().is_none() {
            let client = ob_openapi_native::Client::new().map_err(|_| HTTP)?;
            self.0.set(client).map_err(|_| HTTP)?;
        }
        Ok(ob_openapi_native::advanced::execute(self.0.get().ok_or(HTTP)?, request, cancel).await)
    }
}

#[derive(Default)]
pub(super) struct Attempt(pub Cancellation);
impl Drop for Attempt {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

/// A complete response, or `too_large` when its body passed the byte limit.
pub(super) fn complete(outcome: &Outcome, too_large: Problem) -> Result<()> {
    if outcome.body_state() == Some(BodyState::Truncated) {
        return Err(too_large);
    }
    if outcome.cancelled()
        || outcome.error().is_some()
        || outcome.body_state() != Some(BodyState::Complete)
        || outcome.header_delivery() != Some(HeaderDelivery::Complete)
        || outcome.omitted_header_lines() != Some(0)
    {
        return Err(HTTP);
    }
    if outcome.headers().into_iter().flatten().any(|h| {
        h.name().eq_ignore_ascii_case("content-encoding")
            && !h.value().eq_ignore_ascii_case(b"identity")
    }) {
        return Err(HTTP);
    }
    Ok(())
}

/// The problem an engine parse refusal stands for: a byte or depth limit,
/// or else `other`.
pub(super) fn limit(
    e: &dynamic_openapi_client::Diagnostic,
    too_large: Problem,
    too_deep: Problem,
    other: Problem,
) -> Problem {
    use dynamic_openapi_client::diagnostics::{DiagnosticReason::Limit, LimitKind};
    match e.reason() {
        Some(Limit {
            kind: LimitKind::Depth,
            ..
        }) => too_deep,
        Some(Limit {
            kind: LimitKind::DocumentBytes | LimitKind::NormalizedBytes | LimitKind::BodyBytes,
            ..
        }) => too_large,
        _ => other,
    }
}

const URL: Problem = Problem(
    "example.openapi.url",
    "The source URL must be an HTTP(S) URL without user information or fragment, representable exactly by the transport.",
);

// The engine has no artifact acquisition API. Describe the single GET that
// this kind owns so artifact reads use the very same finite, no-replay HTTP
// transport, response bounds and cancellation path as operation calls.
pub(super) fn artifact_request(
    raw: &str,
    token: Option<&str>,
    cancel: Cancellation,
) -> Result<PreparedRequest> {
    let limits = engine_limits();
    if raw.len() > limits.target_bytes {
        return Err(URL);
    }
    let original_origin = dynamic_openapi_client::uri::origin(raw).map_err(|_| URL)?;
    let url = reqwest::Url::parse(raw).map_err(|_| URL)?;
    let server = &url.origin().ascii_serialization();
    let path = url.path();
    // An exploded OpenAPI parameter preserves a consecutive group of values.
    // A repeated name in separate groups cannot be represented in that order.
    let mut query: Vec<(String, Vec<String>)> = Vec::new();
    for (name, value) in url.query_pairs() {
        if let Some((previous, values)) = query.last_mut()
            && previous == &name
        {
            values.push(value.into_owned());
        } else {
            query.push((name.into_owned(), vec![value.into_owned()]));
        }
    }
    let parameters = query
        .iter()
        .map(|(name, _)| {
            json!({
                "in":"query", "name":name, "style":"form", "explode":true,
                "schema":{"type":"array", "items":{"type":"string"}}
            })
        })
        .collect::<Vec<_>>();
    let mut get =
        json!({"parameters":parameters,"responses":{"200":{"description":"OpenAPI document"}}});
    let mut doc = json!({"openapi":"3.1.0","info":{"title":"Read an OpenAPI document","version":"1"},
        "servers":[{"url":server}],"paths":{}});
    if token.is_some() {
        get["security"] = json!([{"documentToken":[]}]);
        doc["components"] =
            json!({"securitySchemes":{"documentToken":{"type":"http","scheme":"bearer"}}});
    }
    doc["paths"][path] = json!({"get":get});
    let read = Document::parse(doc.to_string(), None, limits).map_err(|_| URL)?;
    let op = read.operation(path, Method::Get).map_err(|_| URL)?;
    let mut request = op
        .request()
        .cancellation(cancel)
        .header(dynamic_openapi_client::Header::new("User-Agent", AGENT));
    for (name, values) in &query {
        request = request.parameter(ParameterLocation::Query, name, values);
    }
    if let Some(secret) = token {
        request = request.credential(
            "documentToken",
            dynamic_openapi_client::Credential::bearer(secret, vec![server.to_owned()]),
        );
    }
    let request = request.prepare().map_err(|_| URL)?;
    // Normalizing the case/port or adding '/' to an empty path is safe only
    // when the authored path and query survive. Never silently send a
    // different path or re-encoded query.
    let (_, authority_and_path) = raw.split_once("://").ok_or(URL)?;
    let suffix = authority_and_path
        .find(['/', '?'])
        .map(|i| &authority_and_path[i..])
        .unwrap_or("");
    let expected = if suffix.starts_with('/') {
        suffix.to_owned()
    } else {
        format!("/{suffix}")
    };
    if request.target() != url.as_str()
        || url.as_str().strip_prefix(server) != Some(expected.as_str())
        || dynamic_openapi_client::uri::origin(request.target()).map_err(|_| URL)?
            != original_origin
    {
        return Err(URL);
    }
    Ok(request)
}
