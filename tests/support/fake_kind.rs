//! Linked only into the unit-test binary, through the seat-local registry.
use crate::kinds::{Provider, Registry};
use openbindings::JsonValue;
use openbindings_kind_description as kd;
use std::future::{Ready, ready};
use std::{io, rc::Rc};

pub(super) struct FakeKind(Option<&'static str>);
pub(super) fn registry() -> Registry {
    let mut registry = Registry::default();
    for (kind, schema) in [
        (
            "example.openapi@1",
            Some(
                r#"{"type":"object","properties":{"target":{"type":"string"}},"required":["target"],"additionalProperties":false}"#,
            ),
        ),
        (
            "example.mcp@1",
            Some(
                r#"{"type":"object","properties":{"tool":{"type":"string"}},"required":["tool"],"additionalProperties":false}"#,
            ),
        ),
        ("test.empty", None),
        ("test.null", Some(r#"{"type":"null"}"#)),
        (
            "test.ref",
            Some(r##"{"$defs":{"x":{"type":"integer"}},"$ref":"#/$defs/x"}"##),
        ),
    ] {
        registry.register(Provider::new(kind, "built-in", Rc::new(FakeKind(schema))));
    }
    registry
}

impl kd::KindDescriptor for FakeKind {
    type Error = io::Error;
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
        ready(
            kd::KindDescription::from_json(JsonValue::parse(value).expect("test descriptor JSON"))
                .map_err(io::Error::other),
        )
    }
}
