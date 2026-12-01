//! Service sessions on how ob asks for context, merges an answer into what
//! it holds, and reuses what it holds, against fixture bindings whose
//! challenges are shaped as the OpenAPI kinds' are (`secured:` and
//! `servers:` in service_kind.rs).
use super::*;

impl Dir {
    /// A document `api` whose operations each have a binding of the same
    /// key, through one source s of kind fixture.echo, the binding's data
    /// being the string given with the operation.
    fn api(&self, operations: &[(&str, &str)]) {
        let ops: serde_json::Map<_, _> = (operations.iter())
            .map(|(op, _)| (op.to_string(), serde_json::json!({})))
            .collect();
        let bindings: serde_json::Map<_, _> = (operations.iter())
            .map(|(op, data)| {
                let binding = serde_json::json!({"source": "s", "operation": op, "data": data});
                (op.to_string(), binding)
            })
            .collect();
        let document = serde_json::json!({
            "openbindings": "0.2.0",
            "operations": ops,
            "sources": {"s": {"kind": "fixture.echo"}},
            "bindings": bindings,
        });
        fs::write(self.path("api"), document.to_string()).unwrap();
    }
}
/// What a `secured:` fixture call outputs: where its request went, under
/// which alternative, and the context it was given, by member and by the
/// schemes held for each origin.
fn sent(
    origin: &str,
    security: &[&str],
    members: &[&str],
    held: serde_json::Value,
) -> serde_json::Value {
    serde_json::json!({
        "origin": origin,
        "security": security,
        "received": {"members": members, "credentials": held},
    })
}
impl Run {
    /// The one value the call output, read as JSON.
    fn value(&self) -> serde_json::Value {
        assert_eq!(self.out.lines().count(), 1, "{}{}", self.out, self.err);
        serde_json::from_str(&self.out).unwrap()
    }
}
const DECLINED: &str = "Store this for s in config/contexts? [Y/n] n\nwarning: the answer for source s was not stored, so the next call needs it again\nhint: ob context set api s - stores it\n";

/// C1: ob walks a challenge shaped as the OpenAPI kinds' are. It offers
/// the titled alternatives as a menu, fills the exact security set the
/// chosen one requires without asking, and asks for each credential
/// nested under its origin and scheme on its own, a user name and password
/// apart, never echoing one, and the kind's words on it first.
#[cfg(unix)]
#[test]
fn a_nested_challenge_is_asked_for_value_by_value() {
    let d = Dir::new();
    d.api(&[("call", "secured:api_key|basic")]);
    let r = terminal(
        &d,
        &["invoke", "api", "call"],
        &[
            ("> ", "2"),
            ("username (not echoed):", "private-user"),
            ("password (not echoed):", "good-private"),
            ("[Y/n] ", "n"),
        ],
    );
    assert_eq!(
        r.value(),
        sent(
            "https://api.test",
            &["basic"],
            &["credentials", "security"],
            serde_json::json!({"https://api.test": ["basic"]})
        )
    );
    assert_eq!(
        r.err,
        format!(
            "using binding call\ncall needs context; fixture.echo says: Supply the credentials of one of the operation's security alternatives for https://api.test.\n  1) api_key   2) basic\n> 2\n  fixture.echo says of basic: A user name and password, sent in the Authorization header as HTTP Basic\n  username (not echoed):\n  password (not echoed):\n{DECLINED}"
        )
    );
    // The context interface's oauth2 annotation, two members down, still
    // offers a sign-in before the token is typed.
    d.api(&[("call", "secured:oauth")]);
    let r = terminal(
        &d,
        &["invoke", "api", "call"],
        &[
            ("browser at auth.test for oauth? [y/N] ", "n"),
            ("oauth (not echoed):", "good-private"),
            ("[Y/n] ", "n"),
        ],
    );
    assert_eq!(
        r.value()["security"],
        serde_json::json!(["oauth"]),
        "{}",
        r.err
    );
    assert!(!r.err.contains("private"), "{}", r.err);
}

/// C1: the server a challenge says the attempt applied, a constant beside
/// the alternatives, is kept in the answer without asking; a choice of
/// servers is a menu, and so are a member's several allowed values.
#[cfg(unix)]
#[test]
fn constants_beside_the_alternatives_are_kept_and_allowed_values_are_a_menu() {
    let d = Dir::new();
    d.api(&[("call", "servers:api_key|basic")]);
    fs::write(d.path("a.json"), r#"{"server":{"url":"https://a.test"}}"#).unwrap();
    let r = terminal(
        &d,
        &["invoke", "api", "call", "--context", "@a.json"],
        &[
            ("> ", "1"),
            ("api_key (not echoed):", "good-key"),
            ("[Y/n] ", "n"),
        ],
    );
    assert_eq!(
        r.value(),
        sent(
            "https://a.test",
            &["api_key"],
            &["credentials", "security", "server"],
            serde_json::json!({"https://a.test": ["api_key"]})
        ),
        "{}",
        r.err
    );
    assert!(
        r.err.contains("for https://a.test.\n  1) api_key   2) basic\n> 1\n  fixture.echo says of api_key: An API key, sent in the header the scheme declares\n  api_key (not echoed):\n"),
        "{}",
        r.err
    );
    d.api(&[("call", "servers:api_key")]);
    let r = terminal(
        &d,
        &["invoke", "api", "call"],
        &[
            ("> ", "1"),
            ("> ", "2"),
            ("[Y/n] ", "y"),
            ("api_key (not echoed):", "good-key"),
            ("[Y/n] ", "y"),
        ],
    );
    assert_eq!(r.value()["origin"], "https://b.test", "{}", r.err);
    assert_eq!(
        r.err,
        "using binding call\ncall needs context; fixture.echo says: Choose the operation server to send the request to.\n  server: 1) A declared server   2) A base URL of the caller's own\n> 1\n  A declared server: 1) https://a.test   2) https://b.test\n> 2\nStore this for s in config/contexts? [Y/n] y\nstored context for api s\ncall needs context; fixture.echo says: Supply the credentials of one of the operation's security alternatives for https://b.test.\n  fixture.echo says of api_key: An API key, sent in the header the scheme declares\n  api_key (not echoed):\nStore this for s in config/contexts? [Y/n] y\nstored context for api s; added 2 members: credentials, security; kept 1 member: server\n"
    );
}

/// C1: what ob cannot walk member by member is asked for privately. A
/// member declared beside an alternative and inside it is asked for once,
/// hidden, since either declaration may make it a secret (I02);
/// alternatives only some of which have a title are no menu, so the whole
/// object is asked for, hidden, and any alternative can be given (I04).
/// A constant object is the answer, and nothing is asked (I03).
#[cfg(unix)]
#[test]
fn what_ob_cannot_walk_is_asked_for_privately_and_a_constant_is_not_asked() {
    let d = Dir::new();
    let declined = "Store this for s in config/contexts? [Y/n] n\nwarning: the answer for source s was not stored, so the next call needs it again\nhint: ob context set echo s - stores it\n";
    d.echo("overlap", "fixture.echo", "");
    terminal(
        &d,
        &["invoke", "echo", "echo"],
        &[("not echoed):", "private-token"), ("[Y/n] ", "n")],
    )
    .exact(
        0,
        "[\"token\"]\n",
        &format!(
            "using binding b\nb needs context; fixture.echo says: Sign in.\n  fixture.echo says of token: The token alone\n  Token (token; not echoed):\n{declined}"
        ),
    );
    d.echo("partly-titled", "fixture.echo", "");
    terminal(
        &d,
        &["invoke", "echo", "echo"],
        &[
            ("not echoed):", r#"{"token":"private-token"}"#),
            ("[Y/n] ", "n"),
        ],
    )
    .exact(
        0,
        "[\"token\"]\n",
        &format!(
            "using binding b\nb needs context; fixture.echo says: Sign in.\n  context (JSON object; not echoed):\n{declined}"
        ),
    );
    d.echo("constant", "fixture.echo", "");
    terminal(&d, &["invoke", "echo", "echo"], &[("[Y/n] ", "n")]).exact(
        0,
        "[\"region\"]\n",
        &format!("using binding b\nb needs context; fixture.echo says: Sign in.\n{declined}"),
    );
}

/// C2: an answer is added to what is stored as the challenge's schema
/// describes it. Credentials for a second origin, or for a second scheme
/// at one origin, are added beside those stored, and the summary says the
/// member holding them was updated; a member the schema closes, the exact
/// security set or a server, replaces what was stored whole, so a base URL
/// of the caller's own never joins a stored declared server's URL.
#[cfg(unix)]
#[test]
fn an_answer_is_added_to_what_is_stored_as_its_schema_describes_it() {
    let d = Dir::new();
    d.api(&[
        ("here", "secured:api_key"),
        ("there", "secured:api_key@https://b.test"),
        ("token", "secured:bearer"),
    ]);
    for (operation, asked, typed, stored) in [
        ("here", "api_key", "good-here", "stored context for api s\n"),
        (
            "there",
            "api_key",
            "good-there",
            "stored context for api s; updated 1 member: credentials; kept 1 member: security\n",
        ),
        (
            "token",
            "bearer",
            "good-token",
            "stored context for api s; replaced 1 member: security; updated 1 member: credentials\n",
        ),
    ] {
        let r = terminal(
            &d,
            &["invoke", "api", operation],
            &[(&format!("{asked} (not echoed):"), typed), ("[Y/n] ", "y")],
        );
        assert_eq!(r.code, 0, "{}", r.err);
        assert!(r.err.ends_with(stored), "{}", r.err);
    }
    assert_eq!(
        d.stored_json("api", "s"),
        serde_json::json!({
            "security": ["bearer"],
            "credentials": {
                "https://api.test": {"api_key": "good-here", "bearer": "good-token"},
                "https://b.test": {"api_key": "good-there"}
            }
        })
    );
    let d = Dir::new();
    d.api(&[("call", "servers:api_key")]);
    d.run(
        &["context", "set", "api", "s", "-"],
        r#"{"server":{"url":"https://c.test"}}"#,
    )
    .exact(0, "", "stored context for api s\n");
    let r = terminal(
        &d,
        &["invoke", "api", "call"],
        &[
            ("> ", "2"),
            ("(baseUrl): ", "https://own.test"),
            ("[Y/n] ", "y"),
            ("api_key (not echoed):", "good-key"),
            ("[Y/n] ", "y"),
        ],
    );
    assert_eq!(r.value()["origin"], "https://own.test", "{}", r.err);
    assert!(
        r.err.contains("\n  fixture.echo says of baseUrl: An absolute http or https URL with no userinfo, query or fragment; it replaces the operation's servers\n  A base URL of the caller's own (baseUrl): https://own.test\nStore this for s in config/contexts? [Y/n] y\nstored context for api s; replaced 1 member: server\n"),
        "{}",
        r.err
    );
    assert_eq!(
        d.stored_json("api", "s")["server"],
        serde_json::json!({"baseUrl": "https://own.test"})
    );
    assert_eq!(d.run(&["invoke", "api", "call"], "").code, 0);
}
