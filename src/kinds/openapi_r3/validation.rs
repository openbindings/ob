use super::qualified;
use crate::kinds::{BindingCheck, BindingProblem, Uncallable, Unchecked};
use dynamic_openapi_client::{Document, exact::Value};
use openbindings::{ConformantDocument, JsonRef, JsonValue};
use openbindings_invocation::BindingRequest;
use openbindings_kind_description::{
    CancellationToken, CheckFailure, CheckResult, CheckSourceRequest, SourceChecker,
};
use openbindings_openapi::{OpenApi, Preflight};
use std::{
    cell::{OnceCell, RefCell},
    collections::HashMap,
    rc::Rc,
};

pub(super) fn notes(data: JsonRef<'_>) -> Vec<(JsonRef<'_>, String)> {
    let headers = data.get("output").and_then(|output| output.get("header"));
    openbindings_openapi::unexposed_output_headers(data)
        .filter_map(|(name, message)| Some((headers?.get(name)?, message)))
        .collect()
}

pub(super) fn rule() -> super::super::provider::BindingRule {
    let checks = RefCell::new(Checks::default());
    Rc::new(move |document, key| checks.borrow_mut().binding(document, key))
}

pub(super) fn invocation_rule<T: 'static>(
    api: Rc<OpenApi<T>>,
    check: super::super::provider::BindingRule,
) -> super::super::provider::BindingRule {
    Rc::new(move |document, binding| {
        // Use the analysis the invocation will need. The full binding check
        // distinguishes an invalid binding from other preflight refusals.
        let request = BindingRequest::new(document.clone(), binding);
        if let Ok(Preflight::Refused(refusal)) =
            api.preflight_details(&request, &CancellationToken::new())
            // The supplied invocation context can replace unusable servers.
            && refusal.code() != "server-url-unusable"
        {
            check(document, binding)
        } else {
            BindingCheck::Met
        }
    })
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
    /// Why the source cannot be read, naming the adapter's code when it
    /// gave one, and the code; `None` when the source check passed.
    unreadable: Option<(String, Option<String>)>,
    embedded_paths: OnceCell<Option<Value>>,
}

impl Source {
    fn check(kind: &str, data: Option<JsonValue>) -> Self {
        let api = super::adapter();
        let why = |code: Option<&str>| match code {
            Some(code) => (
                format!("holds a description this ob cannot read ({code})"),
                Some(code.to_owned()),
            ),
            None => ("holds a description this ob cannot read".to_owned(), None),
        };
        let unreadable = match CheckSourceRequest::new(kind, data, None) {
            Ok(request) => match api
                .handle_check_source(request, CancellationToken::new())
                .into_inner()
            {
                Ok(CheckResult::Checked(_)) => None,
                Ok(CheckResult::Rejected(rejection)) => Some(why(rejection.code().as_str())),
                Err(CheckFailure::Operational(error)) => Some(why(Some(&qualified(error.code())))),
                // No context, no cancellation: neither occurs for this check.
                _ => Some(why(None)),
            },
            // The data exceeds what ob can carry to the kind.
            Err(_) => Some(why(None)),
        };
        Self {
            api,
            unreadable,
            embedded_paths: OnceCell::new(),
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
        let has_path = source.is_some_and(|data| {
            let Some(document) = data.get("document") else {
                return false;
            };
            match document.as_str() {
                Some(text) => self
                    .embedded_paths
                    .get_or_init(|| {
                        // The source check already applied the kind's YAML admission rules.
                        let location = data.get("location").and_then(JsonRef::as_str);
                        let document =
                            Document::parse(text, location, super::options().limits).ok()?;
                        document.root().get("paths")
                    })
                    .as_ref()
                    .is_some_and(|paths| paths.get(path).is_some()),
                None => document
                    .get("paths")
                    .and_then(|paths| paths.get(path))
                    .is_some(),
            }
        });
        if has_path {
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
        if let Some((why, code)) = &prepared.unreadable {
            return BindingCheck::NotChecked(Unchecked {
                at: "/path",
                what: "target",
                why: why.clone(),
                pull_checks: false,
                code: code.clone(),
            });
        }
        let request = BindingRequest::new(document.clone(), key);
        let Ok(Preflight::Refused(refusal)) = prepared
            .api
            .preflight_details(&request, &CancellationToken::new())
        else {
            return BindingCheck::Met;
        };
        let code = refusal.code();
        let problem = |at, message| {
            BindingCheck::Problem(BindingProblem {
                at,
                message,
                code: qualified(code),
            })
        };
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
                        .expect("preflight read the binding data"),
                ),
            ),
            "media-unmatched" => problem(
                "/media",
                "the target does not use the binding's request media".into(),
            ),
            "response-media-unmatched" => {
                problem("/responseMedia", refusal.message().unwrap_or(code).into())
            }
            "member-map-unusable" => problem("/input", refusal.message().unwrap_or(code).into()),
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
            | "parameter-declaration-unusable"
            | "parameter-list-unusable"
            | "parameter-name-unusable"
            | "parameter-representation-unimplemented"
            | "parameter-style-unusable"
            | "path-dot-segment-unusable"
            | "path-key-unusable"
            | "path-template-ambiguous"
            | "request-media-excluded"
            | "request-media-unimplemented"
            | "response-declaration-unusable"
            | "response-media-key-unusable"
            | "security-alternative-unusable"
            | "security-scheme-excluded"
            | "security-unimplemented"
            | "server-profile-unimplemented"
            | "server-url-unusable"
            | "trace-unsendable"
            | "unqualified-method" => warning("/path"),
            _ => BindingCheck::Met,
        }
    }
}
