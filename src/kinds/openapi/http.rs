use super::*;
use dynamic_openapi_client::{
    Cancellation, Document, Outcome, ParameterLocation,
    inspect::Method,
    transport::{BodyState, DispatchEvidence, HeaderDelivery, PreparedRequest},
};
use serde_json::json;
use std::cell::OnceCell;

pub(super) trait Transport {
    async fn send(&self, request: &PreparedRequest, cancel: Cancellation) -> Result<Outcome>;
}

#[derive(Default)]
pub(super) struct Native(OnceCell<dynamic_openapi_client_reqwest::Client>);

impl Transport for Native {
    async fn send(&self, request: &PreparedRequest, cancel: Cancellation) -> Result<Outcome> {
        if self.0.get().is_none() {
            let client = dynamic_openapi_client_reqwest::Client::new().map_err(|_| HTTP)?;
            self.0.set(client).map_err(|_| HTTP)?;
        }
        Ok(dynamic_openapi_client_reqwest::advanced::execute(
            self.0.get().ok_or(HTTP)?,
            request,
            cancel,
        )
        .await)
    }
}

#[derive(Default)]
pub(super) struct Attempt(pub Cancellation);
impl Drop for Attempt {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

/// Why an exchange gave no complete response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Gap {
    /// The transport refused the request before sending any of it.
    NotSent,
    /// No connection or TLS session could be made, so nothing was sent.
    NoConnection,
    /// No answer within the native transport's deadline.
    Timeout,
    /// Sending began, and the exchange failed before a response arrived.
    Failed,
    /// The body passed the byte limit.
    TooLarge,
    /// The response arrived without all of its headers or body.
    Incomplete,
    /// The body has a content coding, which this kind does not decode.
    Coding,
}

impl Gap {
    /// Whether any of the request may have reached the server.
    pub(super) fn sent(self) -> bool {
        !matches!(self, Self::NotSent | Self::NoConnection)
    }
}

// The fixed failure details of the native transport, the openapi-client
// reqwest adapter. An unknown detail is a failure after sending began.
const CONNECT_FAILED: &str = "connection or TLS establishment failed";
const DEADLINES: [&str; 2] = [
    "request deadline exceeded",
    "response body deadline exceeded",
];
/// The native transport's deadlines, which a timed-out exchange does not
/// tell apart: a connection, and the whole request.
pub(super) const DEADLINES_IN_WORDS: &str =
    "the limits are 10 seconds to connect and 30 seconds in all";

/// None for a complete response, or why there is none.
pub(super) fn gap(outcome: &Outcome) -> Option<Gap> {
    if outcome.dispatch() == DispatchEvidence::NotDispatched {
        return Some(Gap::NotSent);
    }
    if outcome.body_state() == Some(BodyState::Truncated) {
        return Some(Gap::TooLarge);
    }
    let deadline = outcome
        .host_error_detail()
        .is_some_and(|d| DEADLINES.contains(&d));
    if outcome.status().is_none() {
        return Some(if outcome.host_error_detail() == Some(CONNECT_FAILED) {
            Gap::NoConnection
        } else if deadline {
            Gap::Timeout
        } else {
            Gap::Failed
        });
    }
    if deadline {
        return Some(Gap::Timeout);
    }
    if outcome.cancelled()
        || outcome.error().is_some()
        || outcome.body_state() != Some(BodyState::Complete)
        || outcome.header_delivery() != Some(HeaderDelivery::Complete)
        || outcome.omitted_header_lines() != Some(0)
    {
        return Some(Gap::Incomplete);
    }
    if outcome.headers().into_iter().flatten().any(|h| {
        h.name().eq_ignore_ascii_case("content-encoding")
            && !h.value().eq_ignore_ascii_case(b"identity")
    }) {
        return Some(Gap::Coding);
    }
    None
}

/// The response's Content-Type for a message.
pub(super) enum ContentType {
    Missing,
    Several,
    /// Not a plain `type/subtype` token pair.
    Unreadable,
    /// The media type, lowercase, without parameters.
    Media(String),
}

impl ContentType {
    pub(super) fn of(outcome: &Outcome) -> Self {
        let mut types = outcome
            .headers()
            .into_iter()
            .flatten()
            .filter(|h| h.name().eq_ignore_ascii_case("content-type"));
        let Some(first) = types.next() else {
            return Self::Missing;
        };
        if types.next().is_some() {
            return Self::Several;
        }
        let token = |s: &str| {
            !s.is_empty()
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
        };
        std::str::from_utf8(first.value())
            .ok()
            .and_then(|v| v.split(';').next())
            .map(str::trim)
            .filter(|v| {
                v.len() <= 100 && v.split_once('/').is_some_and(|(t, s)| token(t) && token(s))
            })
            .map_or(Self::Unreadable, |v| Self::Media(v.to_ascii_lowercase()))
    }
}

impl std::fmt::Display for ContentType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Missing => f.write_str("no content type"),
            Self::Several => f.write_str("more than one content type"),
            Self::Unreadable => f.write_str("an unreadable content type"),
            Self::Media(media) => write!(f, "content type {media}"),
        }
    }
}

/// At most this many characters of a server's problem text in a message.
const EXCERPT: usize = 200;

/// The words of a problem body, for an error message: the RFC 9457 `title`
/// and `detail` of a JSON object (or its `message` or `error`), or the first
/// line of `text/plain`. None for any other body, or when the words repeat
/// one of `withheld` (credentials, query values), in any form a response
/// repeats one in, Base64 included, so a message never carries them.
pub(super) fn excerpt(outcome: &Outcome, withheld: &[&str]) -> Option<String> {
    let raw = outcome.raw()?;
    let ContentType::Media(ty) = ContentType::of(outcome) else {
        return None;
    };
    let ty = ty.as_str();
    let words = if super::projection::text_media(ty) {
        std::str::from_utf8(raw)
            .ok()?
            .lines()
            .find(|l| !l.trim().is_empty())?
            .to_owned()
    } else if super::projection::media_essence(ty).is_some() {
        let value: serde_json::Value = serde_json::from_slice(raw).ok()?;
        let text = |name: &str| {
            value
                .get(name)
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        };
        let problem = [text("title"), text("detail")]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>();
        if problem.is_empty() {
            text("message").or_else(|| text("error"))?.to_owned()
        } else {
            problem.join(": ")
        }
    } else {
        return None;
    };
    // Controls and bidirectional formatting would change how the line reads.
    let hidden = |c: char| {
        c.is_control()
            || matches!(c, '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}')
    };
    let mut words = words
        .chars()
        .map(|c| if hidden(c) { ' ' } else { c })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if words.is_empty()
        || withheld
            .iter()
            .filter(|secret| secret.chars().count() >= 4)
            .flat_map(|secret| crate::kinds::diagnosed::forms(secret))
            .any(|form| words.contains(&form))
    {
        return None;
    }
    if words.chars().count() > EXCERPT {
        words = words.chars().take(EXCERPT).collect::<String>() + "...";
    }
    Some(words)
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
