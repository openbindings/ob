//! Facts about the final response available to the host transport.
use crate::kinds::{CONTENT_SHOWN, Diagnosed, Exchange, Response};
use dynamic_openapi_client::uri;
use openbindings_openapi::{
    Outcome,
    transport::{BodyState, DispatchEvidence, HeaderDelivery, PreparedRequest},
};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(in crate::kinds) struct ResponseFacts {
    pub(super) insufficient_scope: Option<Vec<String>>,
    pub(super) empty_note: Option<EmptyNote>,
    pub(super) media_type: Option<String>,
    pub(super) unauthorized: Option<Unauthorized>,
    pub(super) authenticate: Vec<String>,
    pub(super) sent_accept: Option<(String, String)>,
    pub(super) unremoved_coding: Option<UnremovedCoding>,
    pub(super) prompt_hints: Vec<String>,
    pub(super) repeat_hint: &'static str,
    pub(super) redirect_location: Option<RedirectLocation>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct UnremovedCoding {
    pub field: String,
    pub invalid_gzip: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RedirectLocation {
    Sendable,
    Unusable,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct EmptyNote {
    pub status: u16,
    pub declared: bool,
    pub sentence: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Unauthorized {
    pub(super) response: Box<Diagnosed>,
    pub(super) invalid_token: bool,
}

impl Exchange {
    /// The native companion's defaults are known, as is any failed resend prompt.
    pub fn observe_native_openapi_response(
        request: &PreparedRequest,
        outcome: &Outcome,
        prompt_hints: Vec<String>,
    ) {
        let mut types = outcome
            .headers()
            .into_iter()
            .flatten()
            .filter(|h| h.name().eq_ignore_ascii_case("content-type"));
        let media_type = types
            .next()
            .filter(|_| types.next().is_none())
            .and_then(|h| std::str::from_utf8(h.value()).ok())
            .map(|media| Exchange::field_display()(media));
        let shown = Exchange::field_display_with_limit(CONTENT_SHOWN);
        let values = |name: &'static str| {
            outcome
                .headers()
                .into_iter()
                .flatten()
                .filter(move |h| h.name().eq_ignore_ascii_case(name))
                .map(|h| h.value())
        };
        let sent_accept = (outcome.status() == Some(406)).then(|| sent_negotiation(request));
        let unremoved_coding = (outcome.provenance()
            == Some(dynamic_openapi_client::transport::Provenance::Wire)
            && outcome.body_state() == Some(BodyState::Complete)
            && outcome.raw().is_some_and(|body| !body.is_empty())
            && super::negotiation::gzip_layers(values("content-encoding")) != Some(0))
        .then(|| {
            // The native decoder attempts a complete response with gzip layers only.
            // A mixed or unknown coding stays on the wire without a decode attempt.
            let invalid_gzip = outcome.header_delivery() == Some(HeaderDelivery::Complete)
                && request.method().as_str() != "HEAD"
                && !matches!(outcome.status(), Some(204 | 304))
                && values("content-encoding")
                    .flat_map(|field| field.split(|&b| b == b','))
                    .map(<[u8]>::trim_ascii)
                    .filter(|coding| !coding.is_empty())
                    .all(|coding| {
                        coding.eq_ignore_ascii_case(b"gzip")
                            || coding.eq_ignore_ascii_case(b"x-gzip")
                    });
            UnremovedCoding {
                field: shown(
                    &values("content-encoding")
                        .map(String::from_utf8_lossy)
                        .collect::<Vec<_>>()
                        .join(", "),
                ),
                invalid_gzip,
            }
        });
        Exchange::set_response(ResponseFacts {
            sent_accept,
            unremoved_coding,
            prompt_hints,
            authenticate: authenticate(outcome)
                .map(|value| shown(&String::from_utf8_lossy(value)))
                .collect(),
            repeat_hint: repeat_hint(request),
            redirect_location: redirect_location(request, outcome),
            media_type,
            empty_note: empty_note(request, outcome),
            insufficient_scope: (outcome.status() == Some(403)
                && bearer_error(authenticate(outcome), b"insufficient_scope"))
            .then(|| declared_scopes(request)),
            unauthorized: unauthorized(outcome),
        });
    }
}

fn sent_negotiation(request: &PreparedRequest) -> (String, String) {
    // The companion preserves prepared fields. It supplies Accept-Encoding
    // when missing, and the underlying HTTP client defaults Accept to */*.
    let mask = crate::kinds::exchange::MessageMask::for_call(None);
    let sent = |name: &str, fallback: &str| {
        let values: Vec<_> = request
            .headers()
            .iter()
            .filter(|h| h.name().eq_ignore_ascii_case(name))
            .map(|h| String::from_utf8_lossy(h.value()))
            .collect();
        if values.is_empty() {
            return mask.words(fallback);
        }
        let value = values.join(", ");
        let parameter = name == "accept-encoding"
            && request
                .operation()
                .parameters()
                .into_iter()
                .flatten()
                .any(|p| {
                    p.location() == dynamic_openapi_client::ParameterLocation::Header
                        && p.name().eq_ignore_ascii_case(name)
                });
        if parameter {
            Exchange::field_display_with_limit(CONTENT_SHOWN)(&value)
        } else {
            mask.show(&value, Some(&[]), CONTENT_SHOWN).line()
        }
    };
    (
        sent("accept", super::negotiation::DEFAULT_ACCEPT),
        sent("accept-encoding", super::negotiation::ACCEPT),
    )
}

/// Read the one complete Location to which OA31-113 applies. Keep only
/// whether it names a sendable destination. The adapter reports a stopped
/// redirect's origin when it has one, but does not expose the stop reason.
fn redirect_location(request: &PreparedRequest, outcome: &Outcome) -> Option<RedirectLocation> {
    if !matches!(outcome.status(), Some(301 | 302 | 303 | 307 | 308))
        || outcome.error().is_some()
        || outcome.dispatch() != DispatchEvidence::Dispatched
        || outcome.body_state() != Some(BodyState::Complete)
        || outcome.header_delivery() != Some(HeaderDelivery::Complete)
        || outcome.omitted_header_lines() != Some(0)
    {
        return None;
    }
    let mut locations = outcome
        .headers()?
        .iter()
        .filter(|h| h.name().eq_ignore_ascii_case("location"));
    let location = locations.next()?;
    if locations.next().is_some() {
        return None;
    }
    let origin = std::str::from_utf8(location.value())
        .ok()
        .and_then(|reference| uri::resolve(reference, request.target()).ok())
        .and_then(|resolved| url::Url::parse(resolved.split('#').next()?).ok())
        .and_then(|url| uri::origin(url.as_str()).ok());
    let sendable = origin
        .is_some_and(|to| !request.target().starts_with("https:") || to.starts_with("https:"));
    Some(if sendable {
        RedirectLocation::Sendable
    } else {
        RedirectLocation::Unusable
    })
}

fn authenticate(outcome: &Outcome) -> impl Iterator<Item = &[u8]> {
    outcome
        .headers()
        .into_iter()
        .flatten()
        .filter(|h| h.name().eq_ignore_ascii_case("www-authenticate"))
        .map(|h| h.value())
}

fn unauthorized(outcome: &Outcome) -> Option<Unauthorized> {
    if outcome.status() != Some(401) {
        return None;
    }
    let exchange = Exchange::current()?;
    let hop = exchange.hops.last()?;
    let response = Exchange::masked_response(Response {
        origin: &hop.origin,
        status: 401,
        reason: None,
        retry_after: outcome
            .header("Retry-After")
            .and_then(|v| std::str::from_utf8(v).ok()),
        content: outcome.raw(),
        proxy: None,
        credentials: Some("/credentials"),
    })?;
    Some(Unauthorized {
        response: Box::new(response),
        invalid_token: bearer_error(authenticate(outcome), b"invalid_token"),
    })
}

pub fn safe_method(method: &str) -> bool {
    matches!(method, "GET" | "HEAD" | "OPTIONS" | "TRACE")
}

/// Invoking again repeats the original operation, even if a redirect changed the method.
pub fn repeat_hint(request: &PreparedRequest) -> &'static str {
    let method = request.operation().method();
    let method = method.as_str();
    if safe_method(method) {
        "The request asked for no change and can be sent again."
    } else if matches!(method, "PUT" | "DELETE") {
        "The request may have taken effect. Sending it again has the same intended effect as sending it once."
    } else {
        "The request may have taken effect. Check the service's state before sending it again."
    }
}

fn empty_note(request: &PreparedRequest, outcome: &Outcome) -> Option<EmptyNote> {
    let status = outcome.status()?;
    if request.method().as_str() == "HEAD"
        || !(200..300).contains(&status)
        || !outcome.raw()?.is_empty()
    {
        return None;
    }
    let declared = match request.response_declaration(status) {
        Some((key, response)) => {
            let has_content = response
                .get("content")
                .is_some_and(|c| c.members().is_some_and(|mut m| m.next().is_some()));
            if !has_content {
                return None;
            }
            key != "default"
        }
        None => false,
    };
    let declaration = if declared {
        "the description declares content for this status"
    } else {
        "the description does not declare this status"
    };
    Some(EmptyNote {
        status,
        declared,
        sentence: format!(
            "status {status} returned no content ({declaration}). Check the service response or update the description if an empty response is intended"
        ),
    })
}

// Match the fixed error value only when it belongs to a Bearer challenge.
fn bearer_error<'a>(fields: impl IntoIterator<Item = &'a [u8]>, expected: &[u8]) -> bool {
    let mut bearer = false;
    for field in fields {
        let mut quoted = false;
        let mut escaped = false;
        let challenges = field.split(|&byte| {
            if escaped {
                escaped = false;
            } else if quoted && byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                quoted = !quoted;
            }
            byte == b',' && !quoted
        });
        for part in challenges {
            let part = part.trim_ascii();
            if part.is_empty() {
                continue;
            }
            let end = part
                .iter()
                .position(|b| b.is_ascii_whitespace() || *b == b'=')
                .unwrap_or(part.len());
            let (name, rest) = part.split_at(end);
            let rest = rest.trim_ascii_start();
            let param = if rest.starts_with(b"=") {
                part
            } else {
                bearer = name.eq_ignore_ascii_case(b"Bearer");
                rest
            };
            if bearer
                && let Some(eq) = param.iter().position(|b| *b == b'=')
                && param[..eq].trim_ascii_end().eq_ignore_ascii_case(b"error")
            {
                let value = param[eq + 1..].trim_ascii();
                if value == expected
                    || value
                        .strip_prefix(b"\"")
                        .and_then(|v| v.strip_suffix(b"\""))
                        == Some(expected)
                {
                    return true;
                }
            }
        }
    }
    false
}

fn declared_scopes(request: &PreparedRequest) -> Vec<String> {
    use dynamic_openapi_client::inspect::SecurityScheme;
    let Ok(description) = request.operation().describe() else {
        return vec![];
    };
    let carried = request.credential_schemes();
    // OA31-097 takes the first alternative with this set of scheme names.
    let elected = description.security.into_iter().find(|a| {
        a.undefined_schemes.is_empty()
            && a.requirements.len() == carried.len()
            && a.requirements
                .iter()
                .all(|r| carried.binary_search(&r.name).is_ok())
    });
    elected
        .into_iter()
        .flat_map(|a| a.requirements)
        .filter(|r| {
            matches!(
                r.scheme,
                SecurityScheme::OAuth2 { .. } | SecurityScheme::OpenIdConnect { .. }
            )
        })
        .flat_map(|r| r.scopes)
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn a_prepared_encoding_header_parameter_uses_sent_value_masking() {
        use dynamic_openapi_client::{Document, ParameterLocation};
        let doc = Document::parse(
            br#"{"openapi":"3.1.2","info":{"title":"test","version":"1"} ,"servers":[{"url":"https://api.test"}],
            "paths":{"/":{"get":{"operationId":"read",
            "parameters":[{"in":"header","name":"Accept-Encoding","schema":{"type":"string"}}],
            "responses":{"204":{"description":"done"}}}}}}"#, None, Default::default()).unwrap();
        let request = doc
            .operation_id("read")
            .unwrap()
            .request()
            .parameter(
                ParameterLocation::Header,
                "Accept-Encoding",
                &"sample-coding",
            )
            .prepare()
            .unwrap();
        Exchange::observe(false, async {
            Exchange::sent(["sample-coding".into()]);
            assert_eq!(sent_negotiation(&request).1, "<masked>");
        })
        .await;
    }
    #[test]
    fn the_error_belongs_to_its_authentication_scheme() {
        for (fields, matched) in [
            (vec![r#"bEaReR error="insufficient_scope""#], true),
            (
                vec![
                    r#"Basic realm="one", Bearer realm="two,three""#,
                    "error = insufficient_scope",
                ],
                true,
            ),
            (vec![r#"Basic error="insufficient_scope""#], false),
            (
                vec![r#"Bearer realm="one", Basic error="insufficient_scope""#],
                false,
            ),
            (
                vec![
                    r#"Bearer realm="quoted \"text, error=insufficient_scope", error="invalid_token""#,
                ],
                false,
            ),
            (vec!["Bearer error_description=insufficient_scope"], false),
            (vec!["Bearer error=INSUFFICIENT_SCOPE"], false),
        ] {
            assert_eq!(
                bearer_error(fields.iter().map(|s| s.as_bytes()), b"insufficient_scope"),
                matched,
                "{fields:?}"
            );
        }
    }
}
