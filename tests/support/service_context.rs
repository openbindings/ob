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
// Only the Unix terminal tests read it.
#[cfg(unix)]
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
/// servers is a menu, each declared server by its URL beside a base URL of
/// the caller's own, and so are a member's several allowed values.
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
            ("> ", "2"),
            ("[Y/n] ", "y"),
            ("api_key (not echoed):", "good-key"),
            ("[Y/n] ", "y"),
        ],
    );
    assert_eq!(r.value()["origin"], "https://b.test", "{}", r.err);
    assert_eq!(
        r.err,
        "using binding call\ncall needs context; fixture.echo says: Choose the operation server to send the request to.\n  server: 1) https://a.test   2) https://b.test   3) A base URL of the caller's own\n> 2\nStore this for s in config/contexts? [Y/n] y\nstored context for api s\ncall needs context; fixture.echo says: Supply the credentials of one of the operation's security alternatives for https://b.test.\n  fixture.echo says of api_key: An API key, sent in the header the scheme declares\n  api_key (not echoed):\nStore this for s in config/contexts? [Y/n] y\nstored context for api s; added 2 members: credentials, security; kept 1 member: server\n"
    );
}

/// C1: what ob cannot walk member by member is asked for privately. A
/// member declared beside an alternative and inside it is asked for once,
/// hidden, since either declaration may make it a secret (I02);
/// alternatives only some of which have a title are no menu, so the whole
/// object is asked for, hidden, and any alternative can be given (I04).
/// A constant object is the answer, and nothing is asked (I03), nor
/// offered for storing, with or without a terminal.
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
    terminal(&d, &["invoke", "echo", "echo"], &[]).exact(0, "[\"region\"]\n", "using binding b\n");
    d.run(&["invoke", "echo", "echo"], "")
        .exact(0, "[\"region\"]\n", "using binding b\n");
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
            ("> ", "3"),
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

/// Panel-ob ruling 3: when what ob holds for the source makes exactly one
/// complete answer to a challenge, ob answers with it and asks nothing,
/// with or without a terminal, and offers to store nothing it did not
/// newly acquire. Two operations with different security alternatives,
/// called in turn by a script with no terminal, both succeed, though the
/// stored security set names only one of them; --preflight, which then
/// predicts nothing missing, says so. An answer that elects another
/// alternative than the stored set is said once, in the kind's words, since
/// the caller elected that set. Values that answer two alternatives are no
/// one answer, so ob does not choose between them.
#[test]
fn what_ob_holds_answers_a_challenge_without_asking() {
    let d = Dir::new();
    d.api(&[
        ("key", "secured:api_key"),
        ("token", "secured:bearer"),
        ("either", "secured:api_key|bearer"),
    ]);
    d.run(
        &["context", "set", "api", "s", "-"],
        r#"{"security":["api_key"],"credentials":{"https://api.test":{"api_key":"good-k","bearer":"good-t"}}}"#,
    )
    .exact(0, "", "stored context for api s\n");
    let replaced = "warning: ob answered the challenge of token from the context it holds: the security set [\"bearer\"] replaces [\"api_key\"]\n";
    for operation in ["token", "key", "token", "key"] {
        let r = d.run(&["invoke", "api", operation], "");
        let scheme = if operation == "key" {
            assert_eq!(r.err, "using binding key\n");
            "api_key"
        } else {
            assert_eq!(r.err, format!("using binding token\n{replaced}"));
            "bearer"
        };
        assert_eq!(r.value()["security"], serde_json::json!([scheme]));
    }
    d.run(&["invoke", "api", "token", "--preflight"], "").exact(
        0,
        "{\"binding\":\"token\",\"source\":\"s\",\"challenge\":null}\n",
        replaced,
    );
    // What was stored is as it was: nothing was acquired.
    assert_eq!(
        d.stored_json("api", "s")["security"],
        serde_json::json!(["api_key"])
    );
    d.run(
        &["context", "set", "api", "s", "-"],
        r#"{"credentials":{"https://api.test":{"api_key":"good-k","bearer":"good-t"}}}"#,
    )
    .exact(
        0,
        "",
        "stored context for api s; kept 1 member: credentials; removed 1 member: security\n",
    );
    let r = d.run(&["invoke", "api", "either"], "");
    assert_eq!(r.code, 3, "{}", r.err);
    assert!(
        r.err.starts_with("using binding either\nerror: either needs different context for s: Credentials for this destination satisfy several of the operation's security alternatives; choose one for https://api.test. (CONTEXT_REQUIRED)\n"),
        "{}",
        r.err
    );
}

/// Panel-ob ruling 3 at a terminal: nothing is asked or offered for
/// storing when what ob holds answers the challenge; when it answers only
/// part of it, ob asks for the rest, here the alternative held values
/// cannot choose and a count, and the value it holds goes into the answer
/// unasked.
#[cfg(unix)]
#[test]
fn a_terminal_asks_only_for_what_ob_does_not_hold() {
    let d = Dir::new();
    d.api(&[
        ("key", "secured:api_key"),
        ("either", "secured:api_key|bearer"),
    ]);
    d.run(
        &["context", "set", "api", "s", "-"],
        r#"{"security":["bearer"],"credentials":{"https://api.test":{"api_key":"good-k","bearer":"good-t"}}}"#,
    )
    .exact(0, "", "stored context for api s\n");
    let r = terminal(&d, &["invoke", "api", "key"], &[]);
    assert_eq!(
        (r.code, r.err.as_str()),
        (
            0,
            "using binding key\nwarning: ob answered the challenge of key from the context it holds: the security set [\"api_key\"] replaces [\"bearer\"]\n"
        )
    );
    d.run(
        &["context", "set", "api", "s", "-"],
        r#"{"credentials":{"https://api.test":{"api_key":"good-k","bearer":"good-t"}}}"#,
    )
    .exact(
        0,
        "",
        "stored context for api s; kept 1 member: credentials; removed 1 member: security\n",
    );
    let r = terminal(
        &d,
        &["invoke", "api", "either"],
        &[("> ", "2"), ("[Y/n] ", "y")],
    );
    assert_eq!(
        r.value()["security"],
        serde_json::json!(["bearer"]),
        "{}",
        r.err
    );
    assert!(
        r.err.ends_with("  1) api_key   2) bearer\n> 2\nStore this for s in config/contexts? [Y/n] y\nstored context for api s; added 1 member: security; kept 1 member: credentials\n"),
        "{}",
        r.err
    );
    let r = d.run(&["invoke", "api", "either"], "");
    assert_eq!(r.value()["security"], serde_json::json!(["bearer"]));
    d.echo("pin", "fixture.echo", "");
    d.run(
        &["context", "set", "echo", "s", "-"],
        r#"{"pin":"private-held"}"#,
    )
    .exact(0, "", "stored context for echo s\n");
    terminal(
        &d,
        &["invoke", "echo", "echo"],
        &[("count: ", "2"), ("[Y/n] ", "y")],
    )
    .exact(
        0,
        "2\n",
        "using binding b\nb needs context; fixture.echo says: Unlock the device.\n  count: 2\nStore this for s in config/contexts? [Y/n] y\nstored context for echo s; added 1 member: count; kept 1 member: pin\n",
    );
}

/// Panel-ob ruling 3 never loops: an answer made of what ob holds that the
/// binding was already given is not given again unasked. Without a
/// terminal the call stops with the challenge; at one, ob asks for
/// everything the challenge does not fix, using nothing it holds
/// (a_terminal_says_the_server_rejected_the_credentials_before_asking_again).
#[test]
fn an_answer_ob_already_gave_is_not_given_again_unasked() {
    let d = Dir::new();
    d.echo("rejected", "fixture.echo", "");
    d.run(&["context", "set", "echo", "s", "-"], r#"{"apiKey":"bad"}"#)
        .exact(0, "", "stored context for echo s\n");
    let r = d.run(&["invoke", "echo", "echo"], "");
    assert_eq!(r.code, 3, "{}", r.err);
    assert!(
        r.err.contains("error: b needs different context for s: The Tasks API needs an access token or an API key. (CONTEXT_REQUIRED)\n"),
        "{}",
        r.err
    );
}

/// I05 (panel-ob ruling 5): an attempt after a challenge carries only the
/// answer, what the challenge's schema describes, with what ob holds for it
/// reused into it; never all ob holds, such as credentials for other
/// origins or a member no challenge asked for. What is stored still
/// accumulates for later calls, and the hint after a later challenge names
/// what the stored object holds, not what the attempt carried.
#[test]
fn an_attempt_after_a_challenge_carries_only_the_answer() {
    let d = Dir::new();
    d.api(&[("key", "secured:api_key"), ("token", "secured:bearer")]);
    let stored = r#"{"note":"x","security":["basic"],"credentials":{"https://api.test":{"api_key":"good-k"},"https://b.test":{"api_key":"good-b"}}}"#;
    d.run(&["context", "set", "api", "s", "-"], stored)
        .exact(0, "", "stored context for api s\n");
    let only = |scheme: &str| {
        sent(
            "https://api.test",
            &[scheme],
            &["credentials", "security"],
            serde_json::json!({ "https://api.test": [scheme] }),
        )
    };
    assert_eq!(
        d.run(&["invoke", "api", "key"], "").value(),
        only("api_key")
    );
    #[cfg(unix)]
    {
        let r = terminal(
            &d,
            &["invoke", "api", "token"],
            &[("bearer (not echoed):", "good-t"), ("[Y/n] ", "y")],
        );
        assert_eq!(r.value(), only("bearer"), "{}", r.err);
        assert!(
            r.err.ends_with("stored context for api s; replaced 1 member: security; updated 1 member: credentials; kept 1 member: note\n"),
            "{}",
            r.err
        );
        assert_eq!(
            d.stored_json("api", "s")["credentials"],
            serde_json::json!({
                "https://api.test": {"api_key": "good-k", "bearer": "good-t"},
                "https://b.test": {"api_key": "good-b"}
            })
        );
    }
    let d = Dir::new();
    d.api(&[("key", "secured:api_key")]);
    d.run(
        &["context", "set", "api", "s", "-"],
        r#"{"note":"x","security":["basic"],"credentials":{"https://api.test":{"api_key":"bad-k"}}}"#,
    )
    .exact(0, "", "stored context for api s\n");
    d.run(&["invoke", "api", "key"], "").exact(
        3,
        "",
        "using binding key\nwarning: ob answered the challenge of key from the context it holds: the security set [\"api_key\"] replaces [\"basic\"]\nerror: key needs different context for s: The request was not authorized; supply the credentials of one of the operation's security alternatives for https://api.test. (CONTEXT_REQUIRED)\n  the server at https://api.test rejected the credentials for api_key, answering 401\nhint: ob context set api s - stores it in place of the stored object, which holds note, a member this challenge does not ask for\n",
    );
}

/// The requests a `secured:` fixture's server was sent, one line each: the
/// origin, the schemes whose credentials the request carried, or -, and
/// the status it answered with.
fn requests(d: &Dir) -> Vec<String> {
    let log = fs::read_to_string(d.path("requests")).unwrap_or_default();
    log.lines().map(str::to_owned).collect()
}

/// I08 (panel-ob ruling 5): after a server rejects a request, ob withholds
/// exactly the credentials that request carried from what it reuses,
/// keeps everything else, and never sends a rejected credential again
/// unasked. Another alternative whose credentials ob holds answers the
/// challenge unasked; otherwise a script stops, saying the server rejected
/// the credential, and a terminal asks for that credential alone, which
/// storing replaces beside the rest.
#[test]
fn after_a_rejection_ob_asks_again_for_exactly_the_credentials_carried() {
    let d = Dir::new();
    d.api(&[
        ("key", "secured:api_key"),
        ("either", "secured:api_key|bearer"),
    ]);
    let stored = r#"{"note":"x","security":["api_key"],"credentials":{"https://api.test":{"api_key":"bad-k","bearer":"good-t"},"https://b.test":{"api_key":"good-b"}}}"#;
    d.run(&["context", "set", "api", "s", "-"], stored)
        .exact(0, "", "stored context for api s\n");
    let r = d.run(&["invoke", "api", "either"], "");
    assert_eq!(
        (r.code, r.err.as_str()),
        (
            0,
            "using binding either\nwarning: ob answered the challenge of either from the context it holds: the security set [\"bearer\"] replaces [\"api_key\"]\n"
        )
    );
    assert_eq!(r.value()["security"], serde_json::json!(["bearer"]));
    let r = d.run(&["invoke", "api", "key"], "");
    assert_eq!(r.code, 3, "{}", r.err);
    assert!(
        r.err.contains("\n  the server at https://api.test rejected the credentials for api_key, answering 401\n"),
        "{}",
        r.err
    );
    assert_eq!(
        requests(&d),
        [
            "https://api.test api_key 401",
            "https://api.test bearer 200",
            "https://api.test api_key 401"
        ]
    );
    #[cfg(unix)]
    {
        let r = terminal(
            &d,
            &["invoke", "api", "key"],
            &[("api_key (not echoed):", "good-k"), ("[Y/n] ", "y")],
        );
        assert_eq!(r.value()["security"], serde_json::json!(["api_key"]));
        assert_eq!(
            r.err,
            "using binding key\nkey needs context; fixture.echo says: The request was not authorized; supply the credentials of one of the operation's security alternatives for https://api.test.\n  the server at https://api.test rejected the credentials for api_key, answering 401\n  fixture.echo says of api_key: An API key, sent in the header the scheme declares\n  api_key (not echoed):\nStore this for s in config/contexts? [Y/n] y\nstored context for api s; updated 1 member: credentials; kept 2 members: note, security\n"
        );
        assert_eq!(
            d.stored_json("api", "s"),
            serde_json::json!({
                "note": "x",
                "security": ["api_key"],
                "credentials": {
                    "https://api.test": {"api_key": "good-k", "bearer": "good-t"},
                    "https://b.test": {"api_key": "good-b"}
                }
            })
        );
    }
}

/// I09, I10: ob says the server rejected credentials only when the
/// rejected request carried some. A credential elected with no security
/// set given is named (I09). An anonymous request carried none, so none is
/// named (I10), and a credential ob holds but did not send is no rejected
/// one: it answers the challenge unasked.
#[test]
fn a_rejection_names_credentials_only_when_the_request_carried_some() {
    let d = Dir::new();
    d.api(&[("key", "secured:api_key"), ("anon", "secured:|api_key")]);
    let given = |name: &str, context: &str| {
        fs::write(d.path(name), context).unwrap();
        format!("@{name}")
    };
    let implicit = given(
        "implicit.json",
        r#"{"credentials":{"https://api.test":{"api_key":"bad-k"}}}"#,
    );
    let r = d.run(&["invoke", "api", "key", "--context", &implicit], "");
    assert_eq!(r.code, 3, "{}", r.err);
    assert!(
        r.err.contains("\n  the server at https://api.test rejected the credentials for api_key, answering 401\n"),
        "{}",
        r.err
    );
    let anonymous = given("anonymous.json", r#"{"security":[]}"#);
    let r = d.run(&["invoke", "api", "anon", "--context", &anonymous], "");
    assert_eq!(r.code, 3, "{}", r.err);
    assert!(!r.err.contains("rejected"), "{}", r.err);
    let unsent = given(
        "unsent.json",
        r#"{"security":[],"credentials":{"https://api.test":{"api_key":"good-k"}}}"#,
    );
    let r = d.run(&["invoke", "api", "anon", "--context", &unsent], "");
    // The caller elected the anonymous alternative, which ob replaced.
    assert_eq!(
        (r.code, r.err.as_str()),
        (
            0,
            "using binding anon\nwarning: ob answered the challenge of anon from the context it holds: the security set [\"api_key\"] replaces []\n"
        )
    );
    assert_eq!(r.value()["security"], serde_json::json!(["api_key"]));
    assert_eq!(
        requests(&d),
        [
            "https://api.test api_key 401",
            "https://api.test - 401",
            "https://api.test - 401",
            "https://api.test api_key 200"
        ]
    );
}
