//! Exercise the CLI with an authenticated loopback issuer in a private directory.
use std::{env, process::Command};

pub(crate) static RECORD_LIMIT: std::sync::OnceLock<u64> = std::sync::OnceLock::new();

#[test]
fn cli() {
    let Ok(args) = env::var("OB_TEST_RENEWAL_ARGS") else {
        return;
    };
    let args: Vec<String> = serde_json::from_str(&args).unwrap();
    if let Ok(limit) = env::var("OB_TEST_RECORD_LIMIT") {
        RECORD_LIMIT.set(limit.parse().unwrap()).unwrap();
    }
    let kinds: Option<fn() -> crate::kinds::Registry> =
        if env::var_os("OB_TEST_NO_LOCAL_PREFLIGHT").is_some() {
            Some(without_local_preflight)
        } else if env::var_os("OB_TEST_APPROVAL").is_some() {
            Some(with_approval)
        } else {
            None
        };
    let status = if let Some(kinds) = kinds {
        let matches = crate::commands::root().try_get_matches_from(args).unwrap();
        let invoke = matches.subcommand_matches("invoke").unwrap();
        crate::service::run_using(
            crate::CommandId::Invoke,
            invoke,
            kinds,
            &crate::output::Warnings::default(),
        )
        .unwrap()
        .unwrap()
    } else {
        crate::command(
            args.into_iter().map(Into::into).collect(),
            &Default::default(),
        )
        .unwrap()
    };
    crate::output::finish().unwrap();
    std::process::exit(status.into());
}

// Use the loopback invoker and its rejection, without declaring local preflight.
fn without_local_preflight() -> crate::kinds::Registry {
    use crate::kinds::{Provider, Registry};
    use std::rc::Rc;

    let mut registry = Registry::default();
    for provider in crate::installed_kinds::builtins().iter() {
        let inner = Rc::new(provider.clone());
        registry.register(
            Provider::new(provider.kind(), "built-in", inner.clone())
                .marked_reporting()
                .with_invoker(inner.clone(), 0)
                .with_explanation(Rc::new(move |end, hints| inner.explain(end, hints))),
        );
    }
    registry
}

// Ask for an approval once a credential is supplied, before any request.
fn with_approval() -> crate::kinds::Registry {
    use crate::kinds::{Provider, Registry};
    use std::rc::Rc;

    let mut registry = Registry::default();
    for provider in crate::installed_kinds::builtins().iter() {
        let inner = Rc::new(provider.clone());
        registry.register(
            Provider::new(provider.kind(), "built-in", inner.clone())
                .marked_reporting()
                .with_invoker(Rc::new(Approval(provider.clone())), 0)
                .with_explanation(Rc::new(move |end, hints| inner.explain(end, hints))),
        );
    }
    registry
}

struct Approval(crate::kinds::Provider);
impl openbindings_invocation::BindingInvoker for Approval {
    type Invoke<'a> = std::pin::Pin<
        Box<dyn Future<Output = Result<(), openbindings_invocation::InvocationError>> + 'a>,
    >;
    type Preflight<'a> = std::future::Ready<
        Result<
            Option<openbindings_context::ContextChallenge>,
            openbindings_invocation::InvocationError,
        >,
    >;
    fn handle_invoke(
        &self,
        request: openbindings_invocation::BindingRequest,
        io: openbindings_invocation::ProviderIo,
        control: openbindings_invocation::CancellationToken,
    ) -> Self::Invoke<'_> {
        Box::pin(async move {
            if let Some(context) = &request.context
                && context.value().value().get("approval").is_none()
            {
                let whole: serde_json::Value =
                    serde_json::from_str(&context.value().value().text()).unwrap();
                // What the call holds answers the login and its credentials,
                // and a person the approval.
                let challenge = serde_json::json!({
                    "message": "This call needs an approval.",
                    "schema": {"type": "object", "required": ["security", "credentials", "approval"],
                        "properties": {
                            "security": {"type": "array", "items": {"enum": whole["security"]},
                                "minItems": 1, "maxItems": 1},
                            "credentials": shape(&whole["credentials"]),
                            "approval": {"type": "string"}}}});
                let challenge = openbindings::JsonValue::parse(challenge.to_string()).unwrap();
                return Err(openbindings_invocation::InvocationError::challenge(
                    openbindings_context::ContextChallenge::try_from(challenge).unwrap(),
                ));
            }
            self.0.handle_invoke(request, io, control).await
        })
    }
    fn handle_preflight(
        &self,
        _: openbindings_invocation::BindingRequest,
        _: openbindings_invocation::CancellationToken,
    ) -> Self::Preflight<'_> {
        std::future::ready(Ok(None))
    }
}

/// A schema for a value of nested objects and strings, without its strings.
fn shape(value: &serde_json::Value) -> serde_json::Value {
    let Some(members) = value.as_object() else {
        return serde_json::json!({"type": "string", "writeOnly": true});
    };
    let properties: serde_json::Map<_, _> = (members
        .iter()
        .map(|(name, value)| (name.clone(), shape(value))))
    .collect();
    let required: Vec<_> = members.keys().collect();
    serde_json::json!({"type": "object", "properties": properties, "required": required})
}

// On Linux the platform verifier reads SSL_CERT_FILE. macOS and Windows have
// their own store, so give only the test process the fixture root, keeping TLS
// verification on.
#[cfg(any(target_os = "macos", windows))]
pub(crate) fn test_root() -> Option<reqwest::Certificate> {
    env::var_os("OB_TEST_RENEWAL_ARGS")?;
    let pem = std::fs::read(env::var_os("SSL_CERT_FILE").unwrap()).unwrap();
    Some(reqwest::Certificate::from_pem(&pem).unwrap())
}

fn scenario(name: &str) {
    let status = Command::new(crate::loopback::programs::python())
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/support/oauth_renewal.py"
        ))
        .arg(env::current_exe().unwrap())
        .arg(name)
        .status()
        .unwrap();
    assert!(status.success());
}

#[test]
fn browser_sign_in_and_renewal() {
    scenario("browser_sign_in_and_renewal");
}

/// macOS and Windows read neither variable.
#[cfg(target_os = "linux")]
#[test]
fn a_folder_of_roots() {
    scenario("a_folder_of_roots");
}

#[test]
fn rejected_concurrent_retry() {
    scenario("rejected_concurrent_retry");
}

#[test]
fn calls_through_a_shortcut() {
    scenario("calls_through_a_shortcut");
}

#[test]
fn two_steps_of_a_graph() {
    scenario("two_steps_of_a_graph");
}

#[test]
fn a_rejected_step_of_a_graph() {
    scenario("a_rejected_step_of_a_graph");
}

#[test]
fn no_renewal_after_a_graph_has_stopped() {
    scenario("no_renewal_after_a_graph_has_stopped");
}

#[test]
fn hand_set_during_call() {
    scenario("hand_set_during_call");
}

#[test]
fn sign_in_during_call() {
    scenario("sign_in_during_call");
}

#[test]
fn timeout_during_renewal() {
    scenario("timeout_during_renewal");
}

#[test]
fn interrupt_during_renewal() {
    scenario("interrupt_during_renewal");
}

#[test]
fn oversized_sign_in() {
    scenario("oversized_sign_in");
}

#[test]
fn oversized_rotation() {
    scenario("oversized_rotation");
}

#[test]
fn source_choice_not_offered() {
    scenario("source_choice_not_offered");
}

#[test]
fn source_choice_beside_a_missing_login() {
    scenario("source_choice_beside_a_missing_login");
}

#[test]
fn renewal_without_local_preflight() {
    scenario("renewal_without_local_preflight");
}

#[test]
fn sign_in_before_another_question() {
    scenario("sign_in_before_another_question");
}

#[test]
fn one_grant_for_two_scheme_names() {
    scenario("one_grant_for_two_scheme_names");
}

#[test]
fn combined_scopes_without_sign_in() {
    scenario("combined_scopes_without_sign_in");
}

#[test]
fn refused_login_alias_replaced() {
    scenario("refused_alias_replaced_login");
}

#[test]
fn refused_zebra_alias_replaced() {
    scenario("refused_alias_replaced_zebra");
}
