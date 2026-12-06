//! Facts about the final response available to the host transport.
use crate::kinds::Exchange;
use openbindings_openapi::{Outcome, transport::PreparedRequest};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(in crate::kinds) struct ResponseFacts {
    pub(super) empty_note: Option<String>,
    pub(super) media_type: Option<String>,
}

pub fn observe_openapi_response(request: &PreparedRequest, outcome: &Outcome) {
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
    Exchange::set_response(ResponseFacts {
        media_type,
        empty_note: empty_note(request, outcome),
    });
}

fn empty_note(request: &PreparedRequest, outcome: &Outcome) -> Option<String> {
    let status = outcome.status()?;
    if request.method().as_str() == "HEAD"
        || !(200..300).contains(&status)
        || !outcome.raw()?.is_empty()
    {
        return None;
    }
    let declaration = match request.response_declaration(status) {
        Some((key, response)) => {
            let has_content = response
                .get("content")
                .is_some_and(|c| c.members().is_some_and(|mut m| m.next().is_some()));
            if !has_content {
                return None;
            }
            if key == "default" {
                "the description does not declare this status"
            } else {
                "the description declares content for this status"
            }
        }
        None => "the description does not declare this status",
    };
    Some(format!(
        "status {status} returned no content ({declaration})"
    ))
}
