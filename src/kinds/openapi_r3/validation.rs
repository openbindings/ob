use super::qualified;
use crate::kinds::{BindingCheck, BindingProblem, Uncallable, Unchecked};
use openbindings::{ConformantDocument, JsonRef, JsonValue};
use openbindings_invocation::BindingRequest;
use openbindings_kind_description::{
    CancellationToken, CheckFailure, CheckSourceRequest, SourceChecker,
};
use openbindings_openapi::{OpenApi, PreRequest};
use std::{
    cell::{OnceCell, RefCell},
    collections::HashMap,
    rc::Rc,
};

pub(super) fn rule() -> super::super::provider::BindingRule {
    let checks = RefCell::new(Checks::default());
    Rc::new(move |document, key| checks.borrow_mut().binding(document, key))
}

#[derive(Default)]
struct Checks {
    document: Option<ConformantDocument>,
    sources: HashMap<String, Source>,
}

/// The adapter caches one analysis. Keep one cache per source during
/// validate, so interleaved bindings reuse their source's analysis.
struct Source {
    api: OpenApi,
    error: Option<String>,
    embedded_text: OnceCell<Option<JsonValue>>,
}

impl Source {
    fn check(kind: &str, data: Option<JsonValue>) -> Self {
        let api = OpenApi::default();
        let error = match CheckSourceRequest::new(kind, data, None) {
            Ok(request) => match api
                .handle_check_source(request, CancellationToken::new())
                .into_inner()
            {
                Ok(_) => None,
                Err(CheckFailure::Rejected(rejection)) => Some(
                    rejection
                        .code()
                        .as_str()
                        .unwrap_or("source-rejected")
                        .to_owned(),
                ),
                Err(CheckFailure::Operational(error)) => Some(qualified(error.code())),
                Err(_) => Some("source-check-incomplete".into()),
            },
            Err(_) => Some("source-check-request-limit".into()),
        };
        Self {
            api,
            error,
            embedded_text: OnceCell::new(),
        }
    }

    fn absent(&self, source: Option<&JsonValue>, binding: JsonRef<'_>) -> String {
        let path = binding
            .get("path")
            .and_then(JsonRef::as_str)
            .unwrap_or_default();
        let method = binding
            .get("method")
            .and_then(JsonRef::as_str)
            .unwrap_or_default();
        let document = source.and_then(|data| data.get("document"));
        let document = match document.and_then(JsonRef::as_str) {
            Some(text) => self
                .embedded_text
                .get_or_init(|| JsonValue::parse(text).ok())
                .as_ref()
                .map(JsonValue::view),
            None => document,
        };
        if document
            .and_then(|doc| doc.get("paths"))
            .and_then(|paths| paths.get(path))
            .is_some()
        {
            format!(
                "the embedded OpenAPI document has no {} operation at {path}",
                method.to_ascii_uppercase()
            )
        } else {
            format!("the embedded OpenAPI document has no path {path}")
        }
    }
}

impl Checks {
    fn binding(&mut self, document: &ConformantDocument, key: &str) -> BindingCheck {
        let Some(binding) = document.binding(key) else {
            return BindingCheck::Met;
        };
        // Keep the owner while using its bytes as an identity.
        if !self.document.as_ref().is_some_and(|cached| {
            std::ptr::eq(cached.document().as_bytes(), document.document().as_bytes())
        }) {
            self.document = Some(document.clone());
            self.sources.clear();
        }
        let source = binding.source();
        let prepared = self
            .sources
            .entry(source.key().to_owned())
            .or_insert_with(|| Source::check(source.kind(), source.data()));
        if let Some(code) = &prepared.error {
            return BindingCheck::NotChecked(Unchecked {
                at: "/path",
                what: "target",
                why: format!("holds a description this ob cannot read ({code})"),
                pull_checks: false,
            });
        }
        let request = BindingRequest::new(document.clone(), key);
        let Ok(PreRequest::Refused(code)) = prepared.api.pre_request(&request, None) else {
            return BindingCheck::Met;
        };
        let problem = |at, message| BindingCheck::Problem(BindingProblem { at, message });
        let warning = |at| {
            BindingCheck::Uncallable(Uncallable {
                at,
                reason: code.into(),
            })
        };
        match code {
            "target-absent" => problem(
                "/path",
                prepared.absent(
                    source.data().as_ref(),
                    binding
                        .value()
                        .get("data")
                        .expect("pre_request read the binding data"),
                ),
            ),
            "media-unmatched" => problem(
                "/media",
                "the target does not use the binding's request media".into(),
            ),
            "member-map-unusable" => problem(
                "/input",
                "the input member map does not fit the target's request".into(),
            ),
            "binding-data-invalid" => problem(
                "",
                "the binding data breaks an OpenAPI kind rule (binding-data-invalid)".into(),
            ),
            "adaptation-unimplemented" => {
                let at = ["/input", "/output", "/failure"]
                    .into_iter()
                    .find(|pointer| {
                        binding
                            .value()
                            .get("data")
                            .and_then(|data| data.at(pointer))
                            .and_then(JsonRef::as_str)
                            .is_some()
                    });
                warning(at.unwrap_or(""))
            }
            // Refusals of the pinned adapter's operation profile, before
            // input or context could make the call ready.
            "ambiguous-path-item-merge"
            | "content-parameter-unusable"
            | "cookie-parameter-unusable"
            | "header-parameter-unusable"
            | "literal-unicode-path-unimplemented"
            | "operation-description-unavailable"
            | "operation-responses-absent"
            | "parameter-name-unusable"
            | "parameter-representation-unimplemented"
            | "parameter-style-unusable"
            | "path-dot-segment-unusable"
            | "path-key-unusable"
            | "path-template-ambiguous"
            | "request-media-excluded"
            | "request-media-unimplemented"
            | "response-media-key-unusable"
            | "security-header-unusable"
            | "security-scheme-excluded"
            | "security-unimplemented"
            | "server-profile-unimplemented"
            | "server-scheme-excluded"
            | "trace-unsendable"
            | "unqualified-method" => warning("/path"),
            _ => BindingCheck::Met,
        }
    }
}
