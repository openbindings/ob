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
    let status = if env::var_os("OB_TEST_NO_LOCAL_PREFLIGHT").is_some() {
        let matches = crate::commands::root().try_get_matches_from(args).unwrap();
        let invoke = matches.subcommand_matches("invoke").unwrap();
        crate::service::run_using(
            crate::CommandId::Invoke,
            invoke,
            without_local_preflight,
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
                .with_invoker(inner.clone(), 0)
                .with_explanation(Rc::new(move |end, hints| inner.explain(end, hints))),
        );
    }
    registry
}

// On Linux the platform verifier reads SSL_CERT_FILE. macOS uses the Keychain,
// so give only the test process the fixture root, keeping TLS verification on.
#[cfg(target_os = "macos")]
pub(crate) fn test_root() -> Option<reqwest::Certificate> {
    env::var_os("OB_TEST_RENEWAL_ARGS")?;
    let pem = std::fs::read(env::var_os("SSL_CERT_FILE").unwrap()).unwrap();
    Some(reqwest::Certificate::from_pem(&pem).unwrap())
}

fn scenario(name: &str) {
    let status = Command::new("python3")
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

#[test]
fn rejected_concurrent_retry() {
    scenario("rejected_concurrent_retry");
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
