use super::qualified;
use crate::kinds::{
    BindingCheck, BindingExplanation, BindingProblem, BindingRemedy, InvocationBindingCheck,
    Uncallable, Unchecked,
};
use dynamic_openapi_client::exact::Value;
use openbindings::{ConformantDocument, JsonRef, JsonValue};
use openbindings_context::Context;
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

pub fn invocation_problem_message(problem: &BindingProblem) -> std::borrow::Cow<'_, str> {
    if problem.code == "openbindings.openapi.target-absent" {
        format!("{} (OA31-026)", problem.message()).into()
    } else {
        problem.message().into()
    }
}

pub(super) fn invocation_rule<T: 'static>(
    api: Rc<OpenApi<T>>,
    check: super::super::provider::BindingRule,
) -> super::super::provider::InvocationBindingRule {
    use InvocationBindingCheck::{Checked, NeedsContext};
    Rc::new(move |document, binding, context| {
        // Use the analysis the invocation will need. The full binding check
        // distinguishes an invalid binding from other preflight refusals.
        let mut request = BindingRequest::new(document.clone(), binding);
        let control = CancellationToken::new();
        let Ok(Preflight::Refused(refusal)) = api.preflight_details(&request, &control) else {
            return Checked(BindingCheck::Met);
        };
        if let Some(check) = binding_data_check(document, binding, &refusal) {
            return Checked(check);
        }
        if refusal.code() == "target-absent"
            && let BindingCheck::Problem(problem) = check(document, binding)
        {
            return Checked(BindingCheck::Problem(problem));
        }
        if !matches!(
            refusal.code(),
            "server-url-unusable" | "server-scheme-excluded" | "server-profile-unimplemented"
        ) || !super::options().caller_base_url
        {
            return profile_refusal(&refusal).map_or_else(
                || Checked(check(document, binding)),
                InvocationBindingCheck::Refused,
            );
        }
        let server_context = context
            .filter(|context| context.value().value().at(super::BASE_URL_AT).is_some())
            .and_then(|context| context.value().value().get("server"))
            .and_then(|server| JsonValue::parse(format!(r#"{{"server":{}}}"#, server.text())).ok())
            .and_then(|value| Context::try_from(value).ok());
        if let Some(server_context) = server_context {
            // Check the server choice independently of any credentials the call holds.
            request.context = Some(server_context);
            match api.preflight_details(&request, &control) {
                Ok(Preflight::Ready | Preflight::Challenge(_)) => {
                    return Checked(BindingCheck::Met);
                }
                Ok(Preflight::Refused(reason))
                    if !matches!(reason.code(), "base-url-invalid" | "context-server-invalid") =>
                {
                    return profile_refusal(&reason).map_or_else(
                        || Checked(BindingCheck::Problem(invocation_problem(&reason))),
                        InvocationBindingCheck::Refused,
                    );
                }
                _ => {}
            }
        }
        NeedsContext(invocation_problem(&refusal))
    })
}

fn invocation_problem(refusal: &openbindings_openapi::Refusal) -> BindingProblem {
    let code = refusal.code();
    refusal_problem(
        refusal,
        format!("{code}: {}", refusal.message().unwrap_or(code)),
    )
}

/// Refusals of the source or operation profile, before input or context can
/// make the call ready. The invoker can relay them itself for a sole binding.
fn profile_refusal(refusal: &openbindings_openapi::Refusal) -> Option<Uncallable> {
    let code = refusal.code();
    // A location without embedded bytes already has its own source check
    // and embedding advice. No operation profile was available to check.
    if code == "document-retrieval-unimplemented" {
        return None;
    }
    let remedy = refusal.remedy();
    if !matches!(remedy.kind(), "description" | "resource")
        && !matches!(
            code,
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
                | "unqualified-method"
        )
    {
        return None;
    }
    Some(Uncallable {
        at: "",
        reason: code.into(),
        problem: Some(refusal_problem(
            refusal,
            refusal.message().unwrap_or(code).into(),
        )),
    })
}

fn refusal_problem(refusal: &openbindings_openapi::Refusal, message: String) -> BindingProblem {
    let remedy = refusal.remedy();
    let target = remedy.target();
    let at = if remedy.kind() == "bindingData" {
        target
    } else {
        ""
    };
    BindingProblem {
        at: "",
        message: message.clone(),
        code: qualified(refusal.code()),
        hint: (remedy.kind() == "context").then(|| {
            let target = crate::text::visible(target);
            let member = if target == "/server/baseUrl" { "server.baseUrl" } else { &target };
            format!("supply context member {member} with --context @FILE or store it with ob context set")
        }),
        explanation: Some(BindingExplanation {
            at: at.into(),
            message,
            remedy: BindingRemedy {
                kind: remedy.kind(),
                target: target.into(),
            },
        }),
    }
}

fn binding_data_check(
    document: &ConformantDocument,
    key: &str,
    refusal: &openbindings_openapi::Refusal,
) -> Option<BindingCheck> {
    let code = refusal.code();
    if !matches!(code, "binding-data-invalid" | "adaptation-unimplemented") {
        return None;
    }
    let remedy = refusal.remedy();
    let at = if remedy.kind() == "bindingData" {
        remedy.target()
    } else if code == "adaptation-unimplemented" {
        // When several expressions share a remedy, locate the binding data.
        let data = document.binding(key)?.data()?;
        let mut expressions = ["/input", "/output", "/failure"]
            .into_iter()
            .filter(|pointer| data.view().at(pointer).and_then(JsonRef::as_str).is_some());
        match (expressions.next(), expressions.next()) {
            (Some(pointer), None) => pointer,
            _ => "",
        }
    } else {
        return None;
    };
    let message = refusal.message().unwrap_or(code);
    let summary = if code == "binding-data-invalid" {
        "the binding data breaks an OpenAPI kind rule (binding-data-invalid)"
    } else {
        code
    };
    let problem = BindingProblem {
        at: "",
        message: summary.into(),
        code: qualified(code),
        hint: None,
        explanation: Some(BindingExplanation {
            at: at.into(),
            message: message.into(),
            remedy: BindingRemedy {
                kind: remedy.kind(),
                target: remedy.target().into(),
            },
        }),
    };
    Some(if code == "adaptation-unimplemented" {
        BindingCheck::Uncallable(Uncallable {
            at: "",
            reason: code.into(),
            problem: Some(problem),
        })
    } else {
        BindingCheck::Problem(problem)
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
    unreadable: OnceCell<Option<(String, Option<String>)>>,
    embedded_paths: OnceCell<Option<Value>>,
}

impl Source {
    fn new() -> Self {
        Self {
            api: super::adapter(),
            unreadable: OnceCell::new(),
            embedded_paths: OnceCell::new(),
        }
    }

    // Successful preflight has already admitted the source. Read it alone
    // only to distinguish an unreadable source from a refusal of this binding.
    fn unreadable(&self, kind: &str, data: Option<JsonValue>) -> Option<&(String, Option<String>)> {
        let why = |code: Option<&str>| match code {
            Some(code) => (
                format!("holds a description this ob cannot read ({code})"),
                Some(code.to_owned()),
            ),
            None => ("holds a description this ob cannot read".to_owned(), None),
        };
        self.unreadable
            .get_or_init(|| {
                match CheckSourceRequest::new_with_limits(
                    kind,
                    data,
                    None,
                    crate::document_limits::json(),
                ) {
                    Ok(request) => match self
                        .api
                        .handle_check_source(request, CancellationToken::new())
                        .into_inner()
                    {
                        Ok(CheckResult::Checked(_)) => None,
                        Ok(CheckResult::Rejected(rejection)) => {
                            Some(why(rejection.code().as_str()))
                        }
                        Err(CheckFailure::Operational(error)) => {
                            Some(why(Some(&qualified(error.code()))))
                        }
                        // No context, no cancellation: neither occurs for this check.
                        _ => Some(why(None)),
                    },
                    // The data exceeds what ob can carry to the kind.
                    Err(_) => Some(why(None)),
                }
            })
            .as_ref()
    }

    fn absent(&self, source: Option<&JsonValue>, binding: JsonRef<'_>) -> (&'static str, String) {
        let path = binding
            .get("path")
            .and_then(JsonRef::as_str)
            .unwrap_or_default();
        let method = super::description::binding_method(binding);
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
                            super::description::parse(text.as_bytes(), location, &super::options())
                                .ok()?;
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
        if has_path && let Some((at, method)) = method {
            (
                at,
                format!(
                    "the embedded OpenAPI document has no {} operation at {path}",
                    method.as_str()
                ),
            )
        } else {
            (
                "/path",
                format!("the embedded OpenAPI document has no path {path}"),
            )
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
            .or_insert_with(Source::new);
        let request = BindingRequest::new(document.clone(), key);
        let result = prepared
            .api
            .preflight_details(&request, &CancellationToken::new());
        if matches!(result, Ok(Preflight::Ready | Preflight::Challenge(_))) {
            return BindingCheck::Met;
        }
        if let Ok(Preflight::Refused(refusal)) = &result
            && let Some(why) = profile_refusal(refusal)
        {
            return BindingCheck::Uncallable(why);
        }
        if let Some((why, code)) = prepared.unreadable(source.kind(), source.data()) {
            return BindingCheck::NotChecked(Unchecked {
                at: "/path",
                what: "target",
                why: why.clone(),
                pull_checks: false,
                code: code.clone(),
            });
        }
        let Ok(Preflight::Refused(refusal)) = result else {
            return BindingCheck::Met;
        };
        let code = refusal.code();
        if let Some(check) = binding_data_check(document, key, &refusal) {
            return check;
        }
        let problem = |at, message| {
            BindingCheck::Problem(BindingProblem {
                at,
                message,
                code: qualified(code),
                hint: None,
                explanation: None,
            })
        };
        match code {
            "target-absent" => {
                let (at, message) = prepared.absent(
                    source.data().as_ref(),
                    binding
                        .value()
                        .get("data")
                        .expect("preflight read the binding data"),
                );
                problem(at, message)
            }
            "media-unmatched" => problem(
                "/media",
                "the target does not use the binding's request media".into(),
            ),
            "response-media-unmatched" => {
                problem("/responseMedia", refusal.message().unwrap_or(code).into())
            }
            "member-map-unusable" => problem("/input", refusal.message().unwrap_or(code).into()),
            _ => BindingCheck::Met,
        }
    }
}
