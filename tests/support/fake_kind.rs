//! Linked only into the unit-test binary, through the seat-local registry.
use super::{Provider, kd};
use openbindings::JsonValue;
use std::future::{Ready, ready};

pub(super) struct FakeKind(Option<&'static str>);
pub(super) fn providers() -> Vec<Provider> {
    [
        ("example.openapi@1", Some(r#"{"type":"object","properties":{"target":{"type":"string"}},"required":["target"],"additionalProperties":false}"#)),
        ("example.mcp@1", Some(r#"{"type":"object","properties":{"tool":{"type":"string"}},"required":["tool"],"additionalProperties":false}"#)),
        ("test.empty",None),
        ("test.null",Some(r#"{"type":"null"}"#)),
        ("test.ref",Some(r##"{"$defs":{"x":{"type":"integer"}},"$ref":"#/$defs/x"}"##)),
    ].into_iter().map(|(kind,s)|Provider{kind,descriptor:FakeKind(s)}).collect()
}

impl kd::KindDescriptor for FakeKind {
    type Error = kd::CarrierError;
    type List<'a> = Ready<Result<Vec<kd::KindSummary>, Self::Error>>;
    type Describe<'a> = Ready<Result<kd::KindDescription, Self::Error>>;
    fn handle_list_kinds(&self, _: kd::CancellationToken) -> Self::List<'_> {
        ready(Ok(Vec::new()))
    }
    fn handle_describe_kind(
        &self,
        req: kd::DescribeKindRequest,
        _: kd::CancellationToken,
    ) -> Self::Describe<'_> {
        let schema = self
            .0
            .map(|s| format!(",\"bindingData\":{s}"))
            .unwrap_or_default();
        let value = format!(
            r#"{{"kind":{},"description":"Test kind","supports":[]{schema}}}"#,
            req.kind().json().text()
        );
        ready(kd::KindDescription::from_json(
            JsonValue::parse(value).expect("test descriptor JSON"),
        ))
    }
}
