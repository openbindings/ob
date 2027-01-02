//! Browser sign-in is offered only where one authorization server can grant
//! everything a security alternative asks for.
//!
//! An alternative grouping OAuth schemes at different authorization and
//! token endpoints keeps its `oauth2` annotations and scopes but gives no
//! endpoint, so `sign_in` (src/service/oauth.rs) offers no browser, and says
//! why in a description the prompt relays. Schemes sharing one authorization
//! server, and schemes in separate alternatives, keep their endpoints. A
//! preflight sends nothing, and `--no-input` offers no sign-in, so no
//! browser, credential or OAuth server is involved; any request ob made
//! would reach the loopback listener named as its proxy.
use openbindings_openapi::KIND_31;
use serde_json::{Value, json};
use std::{collections::BTreeSet, io::ErrorKind, net::TcpListener, process::Command};

const REASON: &str = "No single sign-in is established for these permissions. Use a credential that covers them all or contact the service administrator.";
const LOGIN: &str = "https://login.example.test";
const ENDPOINTS: [&str; 3] = ["authorizationUrl", "tokenUrl", "metadataUrl"];

struct Tenant {
    path: &'static str,
    scope: &'static str,
}
const TENANT_A: Tenant = Tenant {
    path: "tenant-a",
    scope: "a.read",
};
const TENANT_B: Tenant = Tenant {
    path: "tenant-b",
    scope: "b.write",
};
impl Tenant {
    fn authorize(&self) -> String {
        format!("{LOGIN}/{}/authorize", self.path)
    }
    fn token(&self) -> String {
        format!("{LOGIN}/{}/token", self.path)
    }
    fn scheme(&self) -> Value {
        json!({"type": "oauth2", "flows": {"authorizationCode": {
            "authorizationUrl": self.authorize(),
            "tokenUrl": self.token(),
            "scopes": {(self.scope): "Fixture permission"}
        }}})
    }
}

fn document(schemes: Value, security: Value) -> Value {
    let description = json!({
        "openapi": "3.1.0", "info": {"title": "Fixture API", "version": "1"},
        "servers": [{"url": "https://api.example.test"}],
        "paths": {"/items": {"get": {
            "operationId": "read",
            "security": security,
            "responses": {"204": {"description": "Done"}}
        }}},
        "components": {"securitySchemes": schemes}
    });
    json!({
        "openbindings": "0.2.0",
        "operations": {"read": {}},
        "sources": {"api": {"kind": KIND_31, "data": {"document": description}}},
        "bindings": {"read.http": {"operation": "read", "source": "api",
            "data": {"method": "get", "path": "/items"}}}
    })
}

/// The challenge a preflight of `document` prints, which must still ask for
/// context and must have sent nothing.
fn preflight(document: &Value) -> Value {
    let work = tempfile::tempdir().unwrap();
    std::fs::write(work.path().join("doc"), document.to_string()).unwrap();
    let trap = TcpListener::bind("127.0.0.1:0").unwrap();
    trap.set_nonblocking(true).unwrap();
    let proxy = format!("http://{}", trap.local_addr().unwrap());
    let mut command = Command::new(env!("CARGO_BIN_EXE_ob"));
    command
        .current_dir(work.path())
        .env("OB_CONFIG_DIR", "config")
        .args(["invoke", "doc", "read", "--preflight", "--no-input"]);
    for key in [
        "http_proxy",
        "https_proxy",
        "all_proxy",
        "NO_PROXY",
        "no_proxy",
        "REQUEST_METHOD",
    ] {
        command.env_remove(key);
    }
    for key in ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY"] {
        command.env(key, &proxy);
    }
    let output = command.output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        matches!(trap.accept(), Err(e) if e.kind() == ErrorKind::WouldBlock),
        "the preflight reached the network\nstderr: {stderr}"
    );
    assert_eq!(
        output.status.code(),
        Some(3),
        "stdout: {stdout}\nstderr: {stderr}"
    );
    let answer: Value = serde_json::from_str(&stdout)
        .unwrap_or_else(|e| panic!("{e}\nstdout: {stdout}\nstderr: {stderr}"));
    let challenge = answer["challenge"].clone();
    assert!(challenge.is_object(), "{answer}");
    challenge
}

/// Each `oauth2` annotation object in the challenge, with whether the
/// schema carrying it, or one enclosing that, is described by [REASON].
fn annotations<'a>(value: &'a Value, reasoned: bool, found: &mut Vec<(&'a Value, bool)>) {
    match value {
        Value::Object(members) => {
            let reasoned = reasoned || members.get("description") == Some(&json!(REASON));
            if let Some(annotation) = members.get("oauth2").filter(|a| a.is_object()) {
                found.push((annotation, reasoned));
            }
            members
                .values()
                .for_each(|v| annotations(v, reasoned, found));
        }
        Value::Array(items) => items.iter().for_each(|v| annotations(v, reasoned, found)),
        _ => {}
    }
}
fn annotated(challenge: &Value) -> Vec<(&Value, bool)> {
    let mut found = Vec::new();
    annotations(challenge, false, &mut found);
    assert!(!found.is_empty(), "no oauth2 annotation: {challenge}");
    found
}
/// The scopes sign-in would request under `annotation`: the keys of `scopes`.
fn scopes(annotation: &Value) -> BTreeSet<&str> {
    let scopes = annotation["scopes"].as_object().into_iter().flatten();
    scopes.map(|(key, _)| key.as_str()).collect()
}

#[test]
fn grouped_schemes_at_different_authorities_offer_no_sign_in() {
    // Each tenant's scheme sorting first, so neither wins by its name.
    for (first, second) in [(TENANT_A, TENANT_B), (TENANT_B, TENANT_A)] {
        let schemes = json!({"alpha": first.scheme(), "beta": second.scheme()});
        let security = json!([{"alpha": [first.scope], "beta": [second.scope]}]);
        let challenge = preflight(&document(schemes, security));
        let mut requested = BTreeSet::new();
        for (annotation, reasoned) in annotated(&challenge) {
            for key in ENDPOINTS {
                assert!(annotation.get(key).is_none(), "{key} in {challenge}");
            }
            assert!(reasoned, "no reason given for {annotation} in {challenge}");
            requested.extend(scopes(annotation));
        }
        assert!(
            requested.is_superset(&BTreeSet::from([TENANT_A.scope, TENANT_B.scope])),
            "{requested:?} in {challenge}"
        );
        // No endpoint remains anywhere, under an alias or a reference.
        let text = challenge.to_string();
        for tenant in [&TENANT_A, &TENANT_B] {
            assert!(
                !text.contains(&format!("/{}/", tenant.path)),
                "{} in {challenge}",
                tenant.path
            );
        }
    }
}

#[test]
fn grouped_schemes_sharing_one_authorization_server_offer_one_sign_in() {
    // Implicit and code flows at one authorization endpoint, as Google's
    // descriptions declare them; the code scheme lists the scopes.
    const AUTHORIZE: &str = "https://accounts.example.test/o/oauth2/auth";
    const TOKEN: &str = "https://accounts.example.test/o/oauth2/token";
    const SCOPE: &str = "g.read";
    let schemes = json!({
        "Oauth2": {"type": "oauth2", "flows": {"implicit": {
            "authorizationUrl": AUTHORIZE,
            "scopes": {(SCOPE): "Read"}
        }}},
        "Oauth2c": {"type": "oauth2", "flows": {"authorizationCode": {
            "authorizationUrl": AUTHORIZE,
            "tokenUrl": TOKEN,
            "scopes": {(SCOPE): "Read"}
        }}}
    });
    let security = json!([{"Oauth2": [], "Oauth2c": [SCOPE]}]);
    let challenge = preflight(&document(schemes, security));
    let offered = annotated(&challenge);
    // Either scheme name can supply the same bearer token. Count actual
    // browser grants in oauth_renewal::one_grant_for_two_scheme_names.
    let credentials =
        &challenge["schema"]["properties"]["credentials"]["properties"]["https://api.example.test"];
    assert_eq!(credentials["required"], json!([]), "{challenge}");
    let groups = credentials["allOf"].as_array().unwrap();
    assert_eq!(groups.len(), 1, "{challenge}");
    let alternatives = groups[0]["anyOf"].as_array().unwrap();
    assert_eq!(alternatives.len(), 2, "{challenge}");
    for name in ["Oauth2", "Oauth2c"] {
        assert!(
            alternatives.contains(&json!({"required": [name]})),
            "{challenge}"
        );
        assert!(
            credentials["properties"][name]["oauth2"].is_object(),
            "{challenge}"
        );
    }
    for (annotation, reasoned) in offered {
        assert_eq!(annotation["authorizationUrl"], AUTHORIZE, "{challenge}");
        assert_eq!(annotation["tokenUrl"], TOKEN, "{challenge}");
        assert!(scopes(annotation).contains(SCOPE), "{challenge}");
        assert!(!reasoned, "{challenge}");
    }
}

#[test]
fn separate_alternatives_keep_their_own_authorities() {
    let schemes = json!({"alpha": TENANT_A.scheme(), "beta": TENANT_B.scheme()});
    let security = json!([{"alpha": [TENANT_A.scope]}, {"beta": [TENANT_B.scope]}]);
    let challenge = preflight(&document(schemes, security));
    let mut seen = BTreeSet::new();
    for (annotation, reasoned) in annotated(&challenge) {
        let tenant = [&TENANT_A, &TENANT_B]
            .into_iter()
            .find(|t| annotation["authorizationUrl"] == t.authorize())
            .unwrap_or_else(|| panic!("{annotation} in {challenge}"));
        assert_eq!(annotation["tokenUrl"], tenant.token(), "{challenge}");
        assert_eq!(
            scopes(annotation),
            BTreeSet::from([tenant.scope]),
            "{challenge}"
        );
        assert!(!reasoned, "{challenge}");
        seen.insert(tenant.path);
    }
    assert_eq!(
        seen,
        BTreeSet::from([TENANT_A.path, TENANT_B.path]),
        "{challenge}"
    );
}
