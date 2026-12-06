//! Facts about the final response available to the host transport.
use crate::kinds::Exchange;
use openbindings_openapi::Outcome;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(in crate::kinds) struct ResponseFacts {
    pub(super) media_type: Option<String>,
}

pub fn observe_openapi_response(outcome: &Outcome) {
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
    Exchange::set_response(ResponseFacts { media_type });
}
