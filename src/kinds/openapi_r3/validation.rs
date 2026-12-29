use super::qualified;
use crate::kinds::{
    BindingCheck, BindingExplanation, BindingProblem, BindingRemedy, InvocationBindingCheck,
    Uncallable, Unchecked,
};
use dynamic_openapi_client::exact::Value;
use openbindings::{ConformantDocument, JsonRef, JsonValue};
use openbindings_context::Context;
use openbindings_invocation::BindingRequest;
use openbindings_kind_description::CancellationToken;
use openbindings_openapi::{OpenApi, Preflight, PreparedSource};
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

// A local limit prevented assessment. The binding stays eligible for selection,
// which neither predicts readiness nor grants permission to send the request
// through an alternative binding.
fn retain_for_selection(refusal: &openbindings_openapi::Refusal) -> bool {
    refusal.remedy().kind() == "implementationLimit"
}

// A refusal whose remedy is the binding's `media`. No base URL a caller
// supplies changes it, unlike a refusal of the server choice.
fn binding_media(refusal: &openbindings_openapi::Refusal) -> bool {
    let remedy = refusal.remedy();
    remedy.kind() == "bindingData" && remedy.target() == "/media"
}

pub(super) fn invocation_rule<T: 'static>(
    api: Rc<OpenApi<T>>,
    check: super::super::provider::BindingRule,
) -> super::super::provider::InvocationBindingRule {
    use InvocationBindingCheck::{Checked, NeedsContext};
    let refused = |why| InvocationBindingCheck::Refused(BindingCheck::Uncallable(why));
    Rc::new(move |document, binding, context| {
        // Use the analysis the invocation will need. The full binding check
        // distinguishes an invalid binding from other preflight refusals.
        let mut request = BindingRequest::new(document.clone(), binding);
        let control = CancellationToken::new();
        let Ok(Preflight::Refused(refusal)) = api.preflight_details(&request, &control) else {
            return Checked(BindingCheck::Met);
        };
        if retain_for_selection(&refusal) {
            return Checked(BindingCheck::Met);
        }
        if let Some(check) = binding_data_check(&refusal) {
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
            return profile_refusal(&refusal)
                .map_or_else(|| Checked(check(document, binding)), refused);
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
                Ok(Preflight::Refused(reason)) if retain_for_selection(&reason) => {
                    // A local limit can prevent checking the base at all. The
                    // selected binding still checks the entire context before use.
                    return Checked(BindingCheck::Met);
                }
                Ok(Preflight::Refused(reason)) if binding_media(&reason) => {
                    // No server answers the binding's own media choice. Weigh it
                    // as the check without context weighs it.
                    return profile_refusal(&reason)
                        .map_or_else(|| Checked(bound_refusal(&reason)), refused);
                }
                Ok(Preflight::Refused(reason))
                    if !matches!(reason.code(), "base-url-invalid" | "context-server-invalid") =>
                {
                    return profile_refusal(&reason).map_or_else(
                        || Checked(BindingCheck::Problem(invocation_problem(&reason))),
                        refused,
                    );
                }
                _ => {}
            }
        }
        NeedsContext {
            problem: invocation_problem(&refusal),
            relayed: refusal.code() == "server-scheme-excluded"
                || refusal.remedy().kind() != "context",
        }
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
                | "server-scheme-excluded"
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
        at: None,
        message: message.clone(),
        code: qualified(refusal.code()),
        hint: if super::explanation::generated_header_conflict(refusal) {
            Some("check which declared media types satisfy the Content-Type pattern for the intended body".into())
        } else if remedy.kind() == "context" {
            let note = super::explanation::context_note(target);
            let target = super::explanation::context_target(target);
            let target = crate::text::visible(&target);
            let member = if target == "/server/baseUrl" {
                "server.baseUrl"
            } else {
                &target
            };
            Some(format!(
                "supply context member {member} with --context @FILE or store it with ob context set{note}"
            ))
        } else {
            None
        },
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

fn binding_data_check(refusal: &openbindings_openapi::Refusal) -> Option<BindingCheck> {
    let code = refusal.code();
    let remedy = refusal.remedy();
    if remedy.kind() != "bindingData" {
        return None;
    }
    let summary = match code {
        "binding-data-invalid" => {
            "the binding data breaks an OpenAPI kind rule (binding-data-invalid)"
        }
        // A syntax check can run out of resources or decline a valid expression.
        // Keep these distinct from malformed data. Runtime errors bypass preflight.
        "expression-limit" | "expression-declined" | "expression-failed" => code,
        _ => return None,
    };
    let at = remedy.target();
    let message = refusal.message().unwrap_or(code);
    let problem = BindingProblem {
        at: None,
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
    Some(if code != "binding-data-invalid" {
        BindingCheck::Uncallable(Uncallable {
            at: "",
            reason: code.into(),
            problem: Some(problem),
        })
    } else {
        BindingCheck::Problem(problem)
    })
}

/// How a refusal of the bound binding weighs once its target is found, with or
/// without the context a recheck adds.
fn bound_refusal(refusal: &openbindings_openapi::Refusal) -> BindingCheck {
    if let Some(check) = binding_data_check(refusal) {
        return check;
    }
    let code = refusal.code();
    let problem = |at: &'static str, message| {
        BindingCheck::Problem(BindingProblem {
            at: Some(at.into()),
            message,
            code: qualified(code),
            hint: None,
            explanation: None,
        })
    };
    match code {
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

#[derive(Default)]
struct Checks {
    document: Option<ConformantDocument>,
    sources: HashMap<String, Source>,
}

/// One source as the adapter read it, kept so interleaved bindings reuse it.
struct Source {
    prepared: PreparedSource,
    embedded_paths: OnceCell<Option<Value>>,
}

impl Source {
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
                        let document = super::description::parse(
                            text.as_bytes(),
                            location.as_deref(),
                            &super::options(),
                        )
                        .ok()?;
                        document.root().get("paths")
                    })
                    .as_ref()
                    .is_some_and(|paths| paths.get(&path).is_some()),
                None => document
                    .get("paths")
                    .and_then(|paths| paths.get(&path))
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
            crate::kinds::declared::same_bytes(
                cached.document().as_bytes(),
                document.document().as_bytes(),
            )
        }) {
            self.document = Some(document.clone());
            self.sources.clear();
        }
        let source = binding.source();
        let held = self
            .sources
            .entry(source.key().to_owned())
            .or_insert_with(|| Source {
                prepared: super::adapter()
                    .prepare_source(source.clone(), &CancellationToken::new()),
                embedded_paths: OnceCell::new(),
            });
        let result = held
            .prepared
            .preflight_details(key, &CancellationToken::new());
        if let Ok(Preflight::Refused(refusal)) = &result
            && let Some(why) = profile_refusal(refusal)
        {
            return BindingCheck::Uncallable(why);
        }
        if let Some(error) = held.prepared.error() {
            let code = qualified(error.code());
            return BindingCheck::NotChecked(Unchecked {
                at: "/path",
                what: "target",
                why: format!("holds a description this ob cannot read ({code})"),
                pull_checks: false,
                code: Some(code),
            });
        }
        let Ok(Preflight::Refused(refusal)) = result else {
            return BindingCheck::Met;
        };
        if refusal.code() != "target-absent" {
            return bound_refusal(&refusal);
        }
        let (at, message) = held.absent(
            source.data().as_ref(),
            binding
                .value()
                .get("data")
                .expect("preflight read the binding data"),
        );
        BindingCheck::Problem(BindingProblem {
            at: Some(at.into()),
            message,
            code: qualified(refusal.code()),
            hint: None,
            explanation: None,
        })
    }
}
