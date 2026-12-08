//! Exercise the CLI with an authenticated loopback issuer in a private directory.
use std::{env, process::Command};

#[test]
fn cli() {
    let Ok(args) = env::var("OB_TEST_RENEWAL_ARGS") else {
        return;
    };
    let args: Vec<String> = serde_json::from_str(&args).unwrap();
    let status = crate::run(args.into_iter().map(Into::into).collect()).unwrap();
    crate::output::finish().unwrap();
    std::process::exit(status.into());
}

// On Linux the platform verifier reads SSL_CERT_FILE. macOS uses the Keychain,
// so give only the test process the fixture root, keeping TLS verification on.
#[cfg(target_os = "macos")]
pub(crate) fn test_root() -> Option<reqwest::Certificate> {
    env::var_os("OB_TEST_RENEWAL_ARGS")?;
    let pem = std::fs::read(env::var_os("SSL_CERT_FILE").unwrap()).unwrap();
    Some(reqwest::Certificate::from_pem(&pem).unwrap())
}

#[test]
fn browser_sign_in_and_renewal() {
    let status = Command::new("python3")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/support/oauth_renewal.py"
        ))
        .arg(env::current_exe().unwrap())
        .status()
        .unwrap();
    assert!(status.success());
}
