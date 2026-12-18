//! A bearer scheme's role names never become scopes that browser sign-in
//! requests, even when an OAuth scheme shares its security requirement.
//!
//! Sign-in requests the keys of the challenge's `oauth2.scopes` annotation
//! (`Server::resolve` in src/service/oauth.rs), so the challenge a preflight
//! prints is the requested set. Each annotation must give the fixture's code
//! flow endpoints, so the set checked is one a sign-in would be offered with.
//! A preflight sends nothing, and `--no-input` offers no sign-in, so no
//! browser, credential or OAuth server is involved.
use openbindings_openapi::KIND_31;
use serde_json::{Value, json};
use std::process::Command;

const SCOPE: &str = "items:read";
const ROLE: &str = "auditor";
const AUTHORIZE: &str = "https://auth.example.test/authorize";
const TOKEN: &str = "https://auth.example.test/token";

fn document() -> Value {
    let description = json!({
        "openapi": "3.1.0", "info": {"title": "Fixture API", "version": "1"},
        "servers": [{"url": "https://api.example.test"}],
        "paths": {"/items": {"get": {
            "operationId": "read",
            // One alternative grouping both schemes, which both send an
            // Authorization bearer credential.
            "security": [{"bearerAuth": [ROLE], "login": [SCOPE]}],
            "responses": {"204": {"description": "Done"}}
        }}},
        "components": {"securitySchemes": {
            "bearerAuth": {"type": "http", "scheme": "bearer"},
            "login": {"type": "oauth2", "flows": {"authorizationCode": {
                "authorizationUrl": AUTHORIZE,
                "tokenUrl": TOKEN,
                "scopes": {(SCOPE): "Read items"}
            }}}
        }}
    });
    json!({
        "openbindings": "0.2.0",
        "operations": {"read": {}},
        "sources": {"api": {"kind": KIND_31, "data": {"document": description}}},
        "bindings": {"read.http": {"operation": "read", "source": "api",
            "data": {"method": "get", "path": "/items"}}}
    })
}

/// Each `oauth2` annotation object in the challenge.
fn oauth_annotations<'a>(value: &'a Value, found: &mut Vec<&'a Value>) {
    match value {
        Value::Object(members) => {
            if let Some(annotation) = members.get("oauth2").filter(|a| a.is_object()) {
                found.push(annotation);
            }
            members.values().for_each(|v| oauth_annotations(v, found));
        }
        Value::Array(items) => items.iter().for_each(|v| oauth_annotations(v, found)),
        _ => {}
    }
}

#[test]
fn grouped_bearer_roles_are_not_requested_as_oauth_scopes() {
    let work = tempfile::tempdir().unwrap();
    std::fs::write(work.path().join("doc"), document().to_string()).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_ob"));
    command
        .current_dir(work.path())
        .env("OB_CONFIG_DIR", "config")
        .args(["invoke", "doc", "read", "--preflight", "--no-input"]);
    for key in [
        "HTTP_PROXY",
        "http_proxy",
        "HTTPS_PROXY",
        "https_proxy",
        "ALL_PROXY",
        "all_proxy",
        "NO_PROXY",
        "no_proxy",
        "REQUEST_METHOD",
    ] {
        command.env_remove(key);
    }
    let output = command.output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        output.status.code(),
        Some(3),
        "stdout: {stdout}\nstderr: {stderr}"
    );

    let answer: Value = serde_json::from_str(&stdout)
        .unwrap_or_else(|e| panic!("{e}\nstdout: {stdout}\nstderr: {stderr}"));
    let challenge = &answer["challenge"];
    assert!(challenge.is_object(), "{answer}");
    let mut annotations = Vec::new();
    oauth_annotations(challenge, &mut annotations);
    assert!(!annotations.is_empty(), "no oauth2 annotation: {challenge}");
    for annotation in annotations {
        assert_eq!(annotation["authorizationUrl"], AUTHORIZE, "{challenge}");
        assert_eq!(annotation["tokenUrl"], TOKEN, "{challenge}");
        // Sign-in requests the keys of `scopes`.
        let scopes: Vec<&String> = annotation["scopes"]
            .as_object()
            .into_iter()
            .flat_map(|s| s.keys())
            .collect();
        assert!(
            scopes.iter().any(|s| *s == SCOPE),
            "{scopes:?} in {challenge}"
        );
        assert!(
            !scopes.iter().any(|s| *s == ROLE),
            "{scopes:?} in {challenge}"
        );
    }
}
