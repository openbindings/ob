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
        self.api_of_kind("fixture.echo", operations);
    }
    fn api_of_kind(&self, kind: &str, operations: &[(&str, &str)]) {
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
            "sources": {"s": {"kind": kind}},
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
const DECLINED: &str = "Store this for s in config/contexts once used:\n  1) for every operation of this API   2) only for call   3) do not store\n> 3\nwarning: the answer for source s was not stored, so the next call needs it again\nhint: ob context set api s - stores it\n";

/// C1: ob walks a challenge shaped as the OpenAPI kinds' are. It offers
/// the titled alternatives as a menu, fills the exact security set the
/// chosen one requires without asking, and asks for each credential
/// nested under its origin and scheme on its own, a user name and password
/// apart, never echoing one, and the kind's words on it first.
#[test]
fn a_nested_challenge_is_asked_for_value_by_value() {
    let d = Dir::new();
    d.api(&[("call", "secured:api_key|basic")]);
    let empty = terminal(&d, &["invoke", "api", "call"], &[("> ", ""), ("> ", "")]);
    assert_eq!(empty.code, 3);
    assert!(empty.err.contains("no value was given for the choice"));
    assert!(empty.err.contains("(CONTEXT_REQUIRED)"));
    assert!(d.stored("api", "s").is_none());
    let r = terminal(
        &d,
        &["invoke", "api", "call"],
        &[
            ("> ", "2\ntyped-before-the-prompt"),
            ("username (not echoed):", "private-user"),
            ("password (not echoed):", "good-private"),
            ("> ", "3"),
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
    // A Unix terminal shows what is typed at once. A console on Windows shows it
    // when a program reads it, and ob has discarded this before that.
    let early = if cfg!(windows) {
        ""
    } else {
        "typed-before-the-prompt\n"
    };
    assert_eq!(
        r.err,
        format!(
            "using binding call\ncall needs more context; fixture.echo says: Supply the credentials of one of the operation's security alternatives for https://api.test.\n  1) api_key   2) basic\n> 2\n{early}  fixture.echo says of basic: A user name and password, sent in the Authorization header as HTTP Basic.\n  username (not echoed):\n  password (not echoed):\n{DECLINED}"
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
            ("> ", "3"),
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
        r.err.contains("for https://a.test.\n  1) api_key   2) basic\n> 1\n  fixture.echo says of api_key: An API key, sent in the header the scheme declares.\n  api_key (not echoed):\n"),
        "{}",
        r.err
    );
    d.api(&[("call", "servers:api_key")]);
    let r = terminal(
        &d,
        &["invoke", "api", "call"],
        &[
            ("> ", "2"),
            ("> ", "2"),
            ("api_key (not echoed):", "good-key"),
            ("[Y/n] ", "y"),
        ],
    );
    assert_eq!(r.value()["origin"], "https://b.test", "{}", r.err);
    assert_eq!(
        r.err,
        "using binding call\ncall needs more context; fixture.echo says: Choose the operation server to send the request to.\n  server: 1) https://a.test   2) https://b.test   3) A base URL of the caller's own\n> 2\nStore this for s in config/contexts once used:\n  1) for every operation of this API   2) only for call   3) do not store\n> 2\ncall needs more context; fixture.echo says: Supply the credentials of one of the operation's security alternatives for https://b.test.\n  fixture.echo says of api_key: An API key, sent in the header the scheme declares.\n  api_key (not echoed):\nStore this for s in config/contexts once used? [Y/n] y\nstored context for api s; for operation call: server\n"
    );
}

/// C1: what ob cannot walk member by member is asked for privately. A
/// member declared beside an alternative and inside it is asked for once,
/// hidden, since either declaration may make it a secret (I02);
/// alternatives only some of which have a title are no menu, so the whole
/// object is asked for, hidden, and any alternative can be given (I04).
/// A constant object is the answer, and nothing is asked (I03), nor
/// offered for storing, with or without a terminal.
#[test]
fn what_ob_cannot_walk_is_asked_for_privately_and_a_constant_is_not_asked() {
    let d = Dir::new();
    let declined = "Store this for s in config/contexts once used? [Y/n] n\nwarning: the answer for source s was not stored, so the next call needs it again\nhint: ob context set echo s - stores it\n";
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
            "using binding b\nb needs more context; fixture.echo says: Sign in.\n  fixture.echo says of token: The token alone.\n  Token (token; not echoed):\n{declined}"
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
            "using binding b\nb needs more context; fixture.echo says: Sign in.\n  context (JSON object; not echoed):\n{declined}"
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
/// member holding them was updated. An operation with one login makes no
/// choice of it, so none is stored. A member the schema closes, a server, replaces whole what the
/// operation carried, so a base URL of the caller's own never joins a
/// stored declared server's URL.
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
            "stored context for api s; updated 1 member: credentials\n",
        ),
        (
            "token",
            "bearer",
            "good-token",
            "stored context for api s; updated 1 member: credentials\n",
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
            ("> ", "2"),
            ("api_key (not echoed):", "good-key"),
            ("[Y/n] ", "y"),
        ],
    );
    assert_eq!(r.value()["origin"], "https://own.test", "{}", r.err);
    assert!(
        r.err.contains("\n  fixture.echo says of baseUrl: An absolute http or https URL with no userinfo, query or fragment; it replaces the operation's servers.\n  A base URL of the caller's own (baseUrl): https://own.test\nStore this for s in config/contexts once used:\n  1) for every operation of this API, in place of the choice stored now   2) only for call   3) do not store\n> 2\ncall needs more context;"),
        "{}",
        r.err
    );
    // The source's server stays as ob context set stored it; the call's is
    // the operation's own, whole.
    assert_eq!(
        d.stored_json("api", "s")["server"],
        serde_json::json!({"url": "https://c.test"})
    );
    let listed = d.run(&["context", "list", "-F", "json"], "").out;
    let listed: serde_json::Value = serde_json::from_str(&listed).unwrap();
    assert_eq!(
        listed["contexts"][0]["choices"]["call"]["server"],
        serde_json::json!({"baseUrl":"https://own.test"})
    );
    assert_eq!(d.run(&["invoke", "api", "call"], "").code, 0);
}

/// Panel-ob ruling 3: when what ob holds for the source makes exactly one
/// complete answer to a challenge, ob answers with it and asks nothing,
/// with or without a terminal, and offers to store nothing it did not
/// newly acquire. Two operations with different security alternatives,
/// called in turn by a script with no terminal, both succeed; --preflight,
/// which then predicts nothing missing, says so. With a set stored for the
/// source that one of them does not offer, that one stops: holding another
/// credential is no choice of it. Values that answer two alternatives are no
/// one answer either, so ob does not choose between them.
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
        r#"{"credentials":{"https://api.test":{"api_key":"good-k","bearer":"good-t"}}}"#,
    )
    .exact(0, "", "stored context for api s\n");
    for operation in ["token", "key", "token", "key"] {
        let r = d.run(&["invoke", "api", operation], "");
        assert_eq!(r.err, format!("using binding {operation}\n"));
        let scheme = if operation == "key" {
            "api_key"
        } else {
            "bearer"
        };
        assert_eq!(r.value()["security"], serde_json::json!([scheme]));
    }
    d.run(&["invoke", "api", "token", "--preflight"], "").exact(
        0,
        "{\"binding\":\"token\",\"source\":\"s\",\"challenge\":null}\n",
        "",
    );
    // What was stored is as it was: nothing was acquired.
    assert!(d.stored_json("api", "s").get("security").is_none());
    let choice = ["context", "set", "api", "s", "--all-operations", "-"];
    assert_eq!(d.run(&choice, r#"{"security":["api_key"]}"#).code, 0);
    assert_eq!(d.run(&["invoke", "api", "key"], "").code, 0);
    for options in [
        &["invoke", "api", "token"][..],
        &["invoke", "api", "token", "--preflight"],
    ] {
        let r = d.run(options, "");
        assert_eq!(r.code, 3, "{}", r.err);
        assert!(r.err.contains("CONTEXT_REQUIRED"), "{}", r.err);
    }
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
        r.err.starts_with("using binding either\nerror: either needs more context for s: The operation offers several security alternatives; choose one for https://api.test. (CONTEXT_REQUIRED)\n"),
        "{}",
        r.err
    );
}

/// Panel-ob ruling 3 at a terminal: nothing is asked or offered for
/// storing when what ob holds answers the challenge; when it answers only
/// part of it, ob asks for the rest, here the alternative held values
/// cannot choose and a count, and the value it holds goes into the answer
/// unasked. The alternative a person chose is stored where that person
/// says, here for the operation alone.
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
    // Another login was chosen, so the only one is asked for as well.
    let question = "Use it? [y/N]";
    let r = terminal(&d, &["invoke", "api", "key"], &[(question, "")]);
    assert_eq!((r.code, r.out.as_str()), (3, ""), "{}", r.err);
    let steps = [(question, "y"), ("3) do not store", "2")];
    let r = terminal(&d, &["invoke", "api", "key"], &steps);
    assert_eq!(r.value()["security"], serde_json::json!(["api_key"]));
    let r = d.run(&["invoke", "api", "key"], "");
    assert_eq!((r.code, r.err.as_str()), (0, "using binding key\n"));
    // So it is where the other one was chosen for this operation.
    let own = ["context", "set", "api", "s", "--operation", "key", "-"];
    assert_eq!(d.run(&own, r#"{"security":["bearer"]}"#).code, 0);
    let r = terminal(&d, &["invoke", "api", "key"], &[(question, "")]);
    assert_eq!((r.code, r.out.as_str()), (3, ""), "{}", r.err);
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
        &[("> ", "2"), ("> ", "2")],
    );
    assert_eq!(
        r.value()["security"],
        serde_json::json!(["bearer"]),
        "{}",
        r.err
    );
    assert!(
        r.err.ends_with("  1) api_key   2) bearer\n> 2\nStore this for s in config/contexts once used:\n  1) for every operation of this API   2) only for either   3) do not store\n> 2\nstored context for api s; kept 1 member: credentials; for operation either: security\n"),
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
        "using binding b\nb needs more context; fixture.echo says: Unlock the device.\n  count: 2\nStore this for s in config/contexts once used? [Y/n] y\nstored context for echo s; added 1 member: count; kept 1 member: pin\n",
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
    {
        let only = |scheme: &str| {
            sent(
                "https://api.test",
                &[scheme],
                &["credentials", "security"],
                serde_json::json!({ "https://api.test": [scheme] }),
            )
        };
        let steps = [("Use it? [y/N]", "y"), ("3) do not store", "3")];
        let r = terminal(&d, &["invoke", "api", "key"], &steps);
        assert_eq!(r.value(), only("api_key"), "{}", r.err);
        let r = terminal(
            &d,
            &["invoke", "api", "token"],
            &[("bearer (not echoed):", "good-t"), ("3) do not store", "2")],
        );
        assert_eq!(r.value(), only("bearer"), "{}", r.err);
        assert!(
            r.err.ends_with(
                "stored context for api s; updated 1 member: credentials; kept 2 members: note, security; for operation token: security\n"
            ),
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
        r#"{"note":"x","credentials":{"https://api.test":{"api_key":"bad-k"}}}"#,
    )
    .exact(0, "", "stored context for api s\n");
    d.run(&["invoke", "api", "key"], "").exact(
        3,
        "",
        "using binding key\nerror: key needs different context for s: The request was not authorized; supply the credentials of one of the operation's security alternatives for https://api.test. (CONTEXT_REQUIRED)\n  the server at https://api.test rejected the credentials for api_key, answering 401\nhint: ob context set api s - stores it in place of the stored object, which holds note, a member this challenge does not ask for\n",
    );
}

/// The requests a `secured:` fixture's server was sent, one line each: the
/// origin, the schemes whose credentials the request carried, or -, and
/// the status it answered with.
fn requests(d: &Dir) -> Vec<String> {
    let log = fs::read_to_string(d.path("requests")).unwrap_or_default();
    log.lines().map(str::to_owned).collect()
}

#[test]
fn a_rejected_operation_choice_with_partial_tracking_stops() {
    rejected_operation_choice_stops("partial", true);
}

#[test]
fn a_rejected_operation_choice_missing_from_the_challenge_stops() {
    rejected_operation_choice_stops("unoffered", false);
}

fn rejected_operation_choice_stops(operation: &str, offered: bool) {
    let d = Dir::new();
    d.api_of_kind(
        kinds::REJECTION_KIND,
        &[(operation, "secured:api_key+label|bearer")],
    );
    d.run(
        &["context", "set", "api", "s", "-"],
        r#"{"credentials":{"https://api.test":{"api_key":"bad-key","label":"bad-label","bearer":"good-token"}}}"#,
    )
    .exact(0, "", "stored context for api s\n");
    let stored = d.run(
        &["context", "set", "api", "s", "--operation", operation, "-"],
        r#"{"security":["api_key","label"]}"#,
    );
    assert_eq!(stored.code, 0, "{}", stored.err);

    let rejected = "https://api.test api_key+label 401";
    let check = |result: Run| {
        assert_eq!(result.code, 3, "{}", result.err);
        assert!(result.out.is_empty());
        let report: serde_json::Value =
            serde_json::from_str(result.err.lines().last().unwrap()).unwrap();
        assert_eq!(report["code"], "CONTEXT_REQUIRED");
        assert!(
            result
                .err
                .contains("rejected the credentials for api_key and label")
        );
        assert!(
            result
                .err
                .contains("ob context set api s - replaces the stored object")
        );
        assert!(result.err.contains(&format!(
            "ob context set api s --operation {operation} - replaces the stored choice"
        )));
        let schema = &report["challenge"]["schema"];
        let branches: Vec<_> = schema["oneOf"]
            .as_array()
            .map_or_else(|| vec![schema], |branches| branches.iter().collect());
        let schemes: Vec<_> = branches
            .iter()
            .map(|branch| {
                branch
                    .pointer("/properties/security/items/enum")
                    .unwrap()
                    .clone()
            })
            .collect();
        assert_eq!(
            schemes,
            if offered {
                vec![
                    serde_json::json!(["api_key", "label"]),
                    serde_json::json!(["bearer"]),
                ]
            } else {
                vec![serde_json::json!(["bearer"])]
            }
        );
        assert!(!result.err.contains("(not echoed):"));
    };
    let args = ["invoke", "api", operation, "-Fjson"];
    let result = d.run(&args, "");
    assert_eq!(requests(&d), [rejected]);
    check(result);
    {
        let result = terminal(&d, &args, &[]);
        assert_eq!(requests(&d), [rejected, rejected]);
        check(result);
    }
}

/// I08 (panel-ob ruling 5): after a server rejects a request, ob withholds
/// exactly the credentials that request carried from what it reuses,
/// keeps everything else, and never sends a rejected credential again
/// unasked. Nor does it send another alternative whose credentials it
/// holds: a script stops, saying the server rejected the credential, and a
/// terminal asks for that credential alone, which storing replaces beside
/// the rest.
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
    for operation in ["either", "key"] {
        let r = d.run(&["invoke", "api", operation], "");
        assert_eq!(r.code, 3, "{}", r.err);
        assert!(
            r.err.contains("\n  the server at https://api.test rejected the credentials for api_key, answering 401\n"),
            "{}",
            r.err
        );
    }
    assert_eq!(requests(&d), ["https://api.test api_key 401"; 2]);
    {
        let r = terminal(
            &d,
            &["invoke", "api", "key"],
            &[("api_key (not echoed):", "good-k"), ("[Y/n] ", "y")],
        );
        assert_eq!(r.value()["security"], serde_json::json!(["api_key"]));
        assert_eq!(
            r.err,
            "using binding key\nkey needs different context; fixture.echo says: The request was not authorized; supply the credentials of one of the operation's security alternatives for https://api.test.\n  the server at https://api.test rejected the credentials for api_key, answering 401\n  fixture.echo says of api_key: An API key, sent in the header the scheme declares.\n  api_key (not echoed):\nStore this for s in config/contexts once used? [Y/n] y\nstored context for api s; updated 1 member: credentials; kept 2 members: note, security\n"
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
/// named (I10). A credential --context holds but the request did not send
/// is no rejected one, but the anonymous alternative --context elected is
/// the caller's, which ob never replaces: it stops with the challenge
/// (Decision panel 2026-12-02, item 53).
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
    d.run(&["invoke", "api", "anon", "--context", &unsent], "").exact(
        3,
        "",
        &format!(
            "using binding anon\nerror: anon needs different context for s: The request was not authorized; supply the credentials of one of the operation's security alternatives for https://api.test. (CONTEXT_REQUIRED)\n  this call cannot take the login choice in the context, and ob does not choose another in its place\nhint: ob invoke api anon --context {} --preflight prints what to supply; correct the object in unsent.json\n",
            super::at("unsent.json")
        ),
    );
    assert_eq!(
        requests(&d),
        [
            "https://api.test api_key 401",
            "https://api.test - 401",
            "https://api.test - 401"
        ]
    );
}

/// Decision panel 2026-12-02, item 53 (AL-026): a security set --context
/// elects is the caller's, and ob never replaces it with another
/// alternative whose credentials it holds: the call stops with the
/// binding's challenge (exit 3), as OA31-100 step 4 says, and nothing is
/// sent.
#[test]
fn an_election_given_with_context_is_never_replaced() {
    let d = Dir::new();
    d.api(&[("token", "secured:bearer")]);
    fs::write(
        d.path("a.json"),
        r#"{"security":["api_key"],"credentials":{"https://api.test":{"api_key":"good-k","bearer":"good-t"}}}"#,
    )
    .unwrap();
    d.run(&["invoke", "api", "token", "--context", "@a.json"], "").exact(
        3,
        "",
        &format!(
            "using binding token\nerror: token needs different context for s: The supplied security set holds 1 name this operation has no usable login for, and names no usable security alternative for https://api.test. (CONTEXT_REQUIRED)\n  this call cannot take the login choice in the context, and ob does not choose another in its place\nhint: ob invoke api token --context {} --preflight prints what to supply; correct the object in a.json\n",
            super::at("a.json")
        ),
    );
    assert!(requests(&d).is_empty());
}

#[test]
fn token_prompts_name_the_provider_and_why_sign_in_is_unavailable() {
    let d = Dir::new();
    d.api(&[
        ("ask", "secured:tokenOnly"),
        ("remote", "secured:remoteHttp"),
        ("local", "secured:loopbackOauth"),
        ("untokened", "secured:authorizeOnly"),
        ("discovered", "secured:authorizeMetadata"),
    ]);
    let local = terminal(
        &d,
        &["invoke", "api", "local", "--preflight"],
        &[
            ("browser at 127.0.0.1 for loopbackOauth? [y/N] ", "n"),
            ("not echoed):", "good-private"),
            ("[Y/n] ", "n"),
        ],
    );
    assert_eq!(local.code, 0, "{}", local.err);
    // Metadata can still name the token endpoint the annotation leaves out.
    let discovered = terminal(
        &d,
        &["invoke", "api", "discovered", "--preflight"],
        &[
            ("browser at auth.test for authorizeMetadata? [y/N] ", "n"),
            ("not echoed):", "good-private"),
            ("[Y/n] ", "n"),
        ],
    );
    assert_eq!(discovered.code, 0, "{}", discovered.err);
    assert!(
        discovered
            .err
            .contains("Sign in through your browser at auth.test for authorizeMetadata? [y/N] n\n"),
        "{}",
        discovered.err
    );
    assert!(
        !discovered.err.contains("browser sign-in is unavailable"),
        "{}",
        discovered.err
    );
    assert!(!discovered.err.contains("reading OAuth server metadata"));
    for (op, provider, reason) in [
        (
            "ask",
            "https://auth.test/token",
            "the scheme gives no authorization or metadata endpoint",
        ),
        (
            "remote",
            "the service's authorization provider",
            "authorizationUrl is neither HTTPS nor loopback HTTP",
        ),
        (
            "untokened",
            "the service's authorization provider",
            "the scheme gives no token or metadata endpoint",
        ),
    ] {
        let report = terminal(
            &d,
            &["invoke", "api", op, "--preflight"],
            &[("not echoed):", "good-private"), ("[Y/n] ", "n")],
        );
        assert_eq!(report.code, 0, "{}", report.err);
        assert!(
            report.err.contains(&format!(
                "  a token comes from {provider}\n  browser sign-in is unavailable: {reason}\n"
            )),
            "{}",
            report.err
        );
        assert!(
            !report.err.contains("private-query")
                && !report.err.contains("Sign in through your browser"),
            "{}",
            report.err
        );
    }
}

/// A choice stored for one operation is that operation's alone: another
/// that offers the same alternative stops with its challenge and sends
/// nothing, since nobody chose there. An operation that asks for nothing is
/// told nothing. ob context set replaces the source's object and keeps the
/// choices, which ob context list names.
#[test]
fn a_choice_for_one_operation_does_not_serve_another() {
    let d = Dir::new();
    d.api(&[
        ("pick", "secured:api_key|bearer"),
        ("other", "secured:bearer|basic"),
        ("third", "secured:api_key|basic"),
        ("public", "secured:"),
    ]);
    d.run(
        &["context", "set", "api", "s", "-"],
        r#"{"credentials":{"https://api.test":{"api_key":"good-k","bearer":"good-t","basic":{"username":"u","password":"good-p"}}}}"#,
    )
    .exact(0, "", "stored context for api s\n");
    let r = terminal(&d, &["invoke", "api", "pick"], &[("> ", "2"), ("> ", "2")]);
    assert_eq!(
        r.value()["security"],
        serde_json::json!(["bearer"]),
        "{}",
        r.err
    );
    assert!(
        r.err.ends_with(
            "stored context for api s; kept 1 member: credentials; for operation pick: security\n"
        ),
        "{}",
        r.err
    );
    assert!(d.stored_json("api", "s").get("security").is_none());
    let call = |operation: &str| {
        let r = d.run(&["invoke", "api", operation], "");
        assert_eq!(r.err, format!("using binding {operation}\n"));
        r.value()["security"].clone()
    };
    // The anonymous alternative needs nothing, and nothing is said.
    d.run(&["invoke", "api", "public", "--preflight"], "")
        .exact(
            0,
            "{\"binding\":\"public\",\"source\":\"s\",\"challenge\":null}\n",
            "",
        );
    assert_eq!(call("pick"), serde_json::json!(["bearer"]));
    let before = requests(&d);
    for args in [
        &["invoke", "api", "other"][..],
        &["invoke", "api", "other", "--preflight"],
        &["invoke", "api", "third"],
    ] {
        let r = d.run(args, "");
        assert_eq!(r.code, 3, "{}", r.err);
        assert!(!r.err.contains("pick"), "{}", r.err);
        assert!(
        r.err.contains("several security alternatives; choose one for https://api.test. (CONTEXT_REQUIRED)\n"),
            "{}",
            r.err
        );
    }
    assert_eq!(requests(&d), before);
    d.run(
        &["context", "set", "api", "s", "-"],
        r#"{"credentials":{"https://api.test":{"bearer":"good-t2"}}}"#,
    )
    .exact(
        0,
        "",
        concat!(
            "stored context for api s; replaced 1 member: credentials; removed 2 members: ",
            "/credentials/https:~1~1api.test/api_key, /credentials/https:~1~1api.test/basic\n"
        ),
    );
    assert_eq!(call("pick"), serde_json::json!(["bearer"]));
    let listed = d.run(&["context", "list", "api", "s"], "");
    assert!(
        listed.out.contains(
            r#" credentials (https://api.test (bearer)); for operation pick: security ["bearer"]"#
        ),
        "{}",
        listed.out
    );
}

/// Decision panel 2026-12-02, item 53 (r3-own30yaml F5): a server a person
/// chooses for one operation is stored for it and given to no other
/// operation, not even one that offers the same server.
#[test]
fn a_server_chosen_for_one_operation_stays_with_it() {
    let d = Dir::new();
    d.api(&[
        ("report", "servers:api_key"),
        ("other", "servers:api_key"),
        ("plain", "secured:api_key"),
    ]);
    d.run(
        &["context", "set", "api", "s", "-"],
        r#"{"credentials":{"https://api.test":{"api_key":"good-k"},"https://b.test":{"api_key":"good-b"}}}"#,
    )
    .exact(0, "", "stored context for api s\n");
    let r = terminal(
        &d,
        &["invoke", "api", "report", "--preflight"],
        &[("> ", "2"), ("> ", "2")],
    );
    assert!(r.value()["challenge"].is_null(), "{}", r.err);
    assert_eq!(
        d.run(&["invoke", "api", "report"], "").value()["origin"],
        "https://b.test"
    );
    assert!(
        r.err.contains(
            "stored context for api s; kept 1 member: credentials; for operation report: server\n"
        ),
        "{}",
        r.err
    );
    let r = d.run(&["invoke", "api", "plain"], "");
    assert_eq!(
        r.value()["received"]["members"],
        serde_json::json!(["credentials"]),
        "{}",
        r.err
    );
    let r = d.run(&["invoke", "api", "other"], "");
    assert_eq!(r.code, 3, "{}", r.err);
    assert!(r.err.contains("Choose the operation server"), "{}", r.err);
    assert!(!r.err.contains("report"), "{}", r.err);
}

/// A stored credential does not choose between logins: with one stored of
/// the two an operation offers, nothing is sent, and a terminal offers
/// both.
#[test]
fn one_stored_credential_does_not_choose_between_two_logins() {
    let d = Dir::new();
    d.api(&[("read", "secured:api_key|bearer")]);
    d.run(
        &["context", "set", "api", "s", "-"],
        r#"{"credentials":{"https://api.test":{"api_key":"good-k"}}}"#,
    )
    .exact(0, "", "stored context for api s\n");
    for args in [
        &["invoke", "api", "read"][..],
        &["invoke", "api", "read", "--preflight"],
    ] {
        let r = d.run(args, "");
        assert_eq!(r.code, 3, "{}", r.err);
        assert!(r.err.contains("(CONTEXT_REQUIRED)"), "{}", r.err);
    }
    assert!(requests(&d).is_empty());
    {
        // The credential ob holds is not asked for again once it is chosen.
        let r = terminal(&d, &["invoke", "api", "read"], &[("> ", "1"), ("> ", "3")]);
        assert_eq!(r.value()["security"], serde_json::json!(["api_key"]));
        assert!(r.err.contains("  1) api_key   2) bearer\n"), "{}", r.err);
    }
}

/// Holding part of a login shows that one is meant, so an operation whose
/// login is optional asks rather than call without credentials. With
/// nothing stored, the operation allows that call.
#[test]
fn a_partly_configured_login_never_becomes_an_anonymous_call() {
    let d = Dir::new();
    d.api(&[("read", "secured:|api_key+label")]);
    d.run(
        &["context", "set", "api", "s", "-"],
        r#"{"credentials":{"https://api.test":{"api_key":"good-k"}}}"#,
    )
    .exact(0, "", "stored context for api s\n");
    let r = d.run(&["invoke", "api", "read"], "");
    assert_eq!(r.code, 3, "{}", r.err);
    assert!(r.err.contains("(CONTEXT_REQUIRED)"), "{}", r.err);
    assert!(requests(&d).is_empty());
    {
        let r = terminal(
            &d,
            &["invoke", "api", "read"],
            &[("> ", "2"), ("label (not echoed):", "good-l"), ("> ", "3")],
        );
        assert_eq!(
            r.value()["security"],
            serde_json::json!(["api_key", "label"])
        );
        assert!(
            r.err
                .contains("  1) No credentials   2) api_key and label\n"),
            "{}",
            r.err
        );
    }
}

/// A login chosen for every operation of a source stands when the service
/// rejects its credential: ob sends one request and never another login it
/// holds credentials for.
#[test]
fn a_rejected_source_choice_does_not_switch_logins() {
    for kind in ["fixture.echo", kinds::REJECTION_KIND] {
        let d = Dir::new();
        d.api_of_kind(kind, &[("read", "secured:api_key|bearer")]);
        d.run(
            &["context", "set", "api", "s", "-"],
            r#"{"security":["api_key"],"credentials":{"https://api.test":{"api_key":"bad-k","bearer":"good-t"}}}"#,
        )
        .exact(0, "", "stored context for api s\n");
        let r = d.run(&["invoke", "api", "read"], "");
        assert_eq!(r.code, 3, "{}", r.err);
        assert!(
            r.err.contains("rejected the credentials for api_key"),
            "{}",
            r.err
        );
        assert_eq!(requests(&d), ["https://api.test api_key 401"]);
    }
}

/// A choice stays when the credential it needs is replaced or gone: the
/// next call asks for that credential and does not move to another login.
#[test]
fn a_stored_choice_outlives_its_credential() {
    for scope in [&["--all-operations"][..], &["--operation", "read"]] {
        let d = Dir::new();
        d.api(&[("read", "secured:api_key|bearer")]);
        let choose = [&["context", "set", "api", "s"][..], scope, &["-"]].concat();
        d.run(&choose, r#"{"security":["api_key"]}"#);
        let r = d.run(&["invoke", "api", "read"], "");
        assert_eq!(r.code, 3, "{}", r.err);
        assert!(
            r.err
                .contains("Supply the credentials of the chosen security alternative"),
            "{}",
            r.err
        );
        assert!(requests(&d).is_empty());
        {
            // The one login chosen is asked for, with no menu, and storing
            // its credential asks for no scope.
            let r = terminal(
                &d,
                &["invoke", "api", "read"],
                &[("api_key (not echoed):", "good-k"), ("[Y/n] ", "y")],
            );
            assert_eq!(r.value()["security"], serde_json::json!(["api_key"]));
            assert!(!r.err.contains("bearer"), "{}", r.err);
            let r = d.run(&["invoke", "api", "read"], "");
            assert_eq!(r.value()["security"], serde_json::json!(["api_key"]));
        }
    }
}

/// The one question that stores a choice says which operations it is for,
/// and each answer stores exactly that: for every operation of the source,
/// for this one, or nothing. No other answer is taken.
#[test]
fn the_stored_scope_is_what_the_person_picked() {
    for (picked, other, stored) in [
        (
            "1",
            0,
            "stored context for api s; added 1 member: security; kept 1 member: credentials; operation own keeps its own choice\n",
        ),
        (
            "2",
            3,
            "stored context for api s; kept 1 member: credentials; for operation read: security\n",
        ),
        (
            "3",
            3,
            "warning: the answer for source s was not stored, so the next call needs it again\nhint: ob context set api s --operation read - stores the choice for this operation, and ob context set api s --all-operations - stores it for every operation of source s\n",
        ),
    ] {
        let d = Dir::new();
        d.api(&[
            ("read", "secured:api_key|bearer"),
            ("remove", "secured:api_key|bearer"),
            ("own", "secured:api_key|bearer"),
        ]);
        let credentials =
            serde_json::json!({"https://api.test":{"api_key":"good-k","bearer":"good-t"}});
        let held = serde_json::json!({ "credentials": credentials }).to_string();
        d.run(&["context", "set", "api", "s", "-"], &held);
        d.run(
            &["context", "set", "api", "s", "--operation", "own", "-"],
            r#"{"security":["api_key"]}"#,
        );
        let r = terminal(
            &d,
            &["invoke", "api", "read"],
            &[("> ", "2"), ("> ", ""), ("> ", "4"), ("> ", picked)],
        );
        assert_eq!(r.value()["security"], serde_json::json!(["bearer"]));
        assert!(
            r.err.contains("Store this for s in config/contexts once used:\n  1) for every operation of this API   2) only for read   3) do not store\n> \n  choose 1 to 3\n> 4\n  choose 1 to 3\n"),
            "{}",
            r.err
        );
        assert!(r.err.ends_with(stored), "{}", r.err);
        assert_eq!(d.stored_json("api", "s")["credentials"], credentials);
        let again = d.run(&["invoke", "api", "read"], "");
        assert_eq!(again.code, if picked == "3" { 3 } else { 0 });
        let r = d.run(&["invoke", "api", "remove"], "");
        assert_eq!(r.code, other, "{}", r.err);
        if other == 0 {
            assert_eq!(r.err, "using binding remove\n");
            assert_eq!(r.value()["security"], serde_json::json!(["bearer"]));
        }
        let r = d.run(&["invoke", "api", "own"], "");
        assert_eq!(r.value()["security"], serde_json::json!(["api_key"]));
    }
}

/// A server and then a login, chosen in one call, each keep the scope the
/// person gave it, though the server's answer met a second challenge.
#[test]
fn two_choices_in_one_call_keep_their_own_scopes() {
    let d = Dir::new();
    d.api(&[
        ("read", "servers:api_key|bearer"),
        ("other", "servers:api_key|bearer"),
    ]);
    d.run(
        &["context", "set", "api", "s", "-"],
        r#"{"credentials":{"https://b.test":{"api_key":"good-k","bearer":"good-t"}}}"#,
    )
    .exact(0, "", "stored context for api s\n");
    let r = terminal(
        &d,
        &["invoke", "api", "read"],
        &[("> ", "2"), ("> ", "1"), ("> ", "2"), ("> ", "2")],
    );
    assert_eq!(r.value()["origin"], "https://b.test", "{}", r.err);
    assert!(
        r.err.ends_with("stored context for api s; added 1 member: server; kept 1 member: credentials; for operation read: security\n"),
        "{}",
        r.err
    );
    assert_eq!(
        d.run(&["invoke", "api", "read"], "").value()["security"],
        serde_json::json!(["bearer"])
    );
    let r = d.run(&["invoke", "api", "other"], "");
    assert_eq!(r.code, 3, "{}", r.err);
    assert!(
        r.err.contains("choose one for https://b.test."),
        "{}",
        r.err
    );
}

/// Decision panel 2026-12-02, item 55: a moved document finds no context
/// stored under its new path, and at a terminal ob offers to move the
/// record its old path left, the choices stored for its operations with
/// it. Without a terminal it asks nothing and stops as before.
#[test]
fn a_moved_document_is_offered_the_context_it_left() {
    let d = Dir::new();
    d.api(&[
        ("pick", "secured:api_key|bearer"),
        ("other", "secured:api_key|bearer"),
    ]);
    d.run(
        &["context", "set", "api", "s", "-"],
        r#"{"credentials":{"https://api.test":{"api_key":"good-k","bearer":"good-t"}}}"#,
    )
    .exact(0, "", "stored context for api s\n");
    let r = terminal(&d, &["invoke", "api", "pick"], &[("> ", "2"), ("> ", "2")]);
    assert_eq!(
        r.value()["security"],
        serde_json::json!(["bearer"]),
        "{}",
        r.err
    );
    fs::create_dir(d.path("moved")).unwrap();
    fs::rename(d.path("api"), d.path("moved/api")).unwrap();
    let r = d.run(&["invoke", "moved/api", "pick", "--no-input"], "");
    assert_eq!(r.code, 3, "{}", r.err);
    assert!(r.err.contains("context is stored for source s of api, which no longer has this entry. Run at a terminal without --no-input for the option to move it to moved/api"), "{}", r.err);
    let r = terminal(&d, &["invoke", "moved/api", "pick"], &[("[y/N] ", "y")]);
    assert_eq!(
        r.value()["security"],
        serde_json::json!(["bearer"]),
        "{}",
        r.err
    );
    assert_eq!(
        r.err,
        "using binding pick\nContext is stored for source s of api, which no longer has this entry. Move it to moved/api? [y/N] y\nmoved the context stored for api s to moved/api\n"
    );
    let r = d.run(&["invoke", "moved/api", "pick"], "");
    assert_eq!(
        (r.err.as_str(), &r.value()["security"]),
        ("using binding pick\n", &serde_json::json!(["bearer"]))
    );
    let listed = d.run(&["context", "list"], "");
    // The list has the path as the system writes it.
    let moved = PathBuf::from_iter(["moved", "api"]);
    assert!(
        listed.out.contains(moved.to_str().unwrap())
            && listed.out.contains("; for operation pick: security ")
            && !listed.out.lines().any(|line| line.starts_with("api ")),
        "{}",
        listed.out
    );
}

/// Decision panel 2026-12-02, item 55: the original of a copied document
/// still has its source, so its record stays where it is, and the copy is
/// asked for context as any document with none stored. A person who says
/// no to moving a record is asked for context the same way.
#[test]
fn a_copy_is_not_offered_the_context_of_its_original() {
    let d = Dir::new();
    d.api(&[("call", "secured:api_key")]);
    d.run(
        &["context", "set", "api", "s", "-"],
        r#"{"credentials":{"https://api.test":{"api_key":"good-k"}}}"#,
    )
    .exact(0, "", "stored context for api s\n");
    fs::copy(d.path("api"), d.path("copy")).unwrap();
    let r = terminal(
        &d,
        &["invoke", "copy", "call"],
        &[("api_key (not echoed):", "good-copy"), ("[Y/n] ", "n")],
    );
    assert_eq!(r.code, 0, "{}", r.err);
    assert!(!r.err.contains("Move it"), "{}", r.err);
    fs::rename(d.path("api"), d.path("moved")).unwrap();
    let r = terminal(
        &d,
        &["invoke", "moved", "call"],
        &[
            ("[y/N] ", "n"),
            ("api_key (not echoed):", "good-new"),
            ("[Y/n] ", "n"),
        ],
    );
    assert_eq!(r.code, 0, "{}", r.err);
    assert!(
        r.err.contains("Context is stored for source s of api, which no longer has this entry. Move it to moved? [y/N] n\n"),
        "{}",
        r.err
    );
    let listed = d.run(&["context", "list", "-F", "json"], "");
    let listed: serde_json::Value = serde_json::from_str(&listed.out).unwrap();
    let documents: Vec<_> = (listed["contexts"].as_array().unwrap().iter())
        .map(|record| {
            let document = Path::new(record["document"].as_str().unwrap());
            document.file_name().unwrap().to_owned()
        })
        .collect();
    assert_eq!(documents, ["api"]);
}

#[test]
fn context_list_shows_server_variables_and_masks_credentials_named_after_choices() {
    let d = Dir::new();
    d.api_of_kind(openbindings_openapi::KIND_30, &[("read", "")]);
    let mut document: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(d.path("api")).unwrap()).unwrap();
    let login = serde_json::json!({"type":"http","scheme":"bearer"});
    document["sources"]["s"]["data"] = serde_json::json!({"document":{"openapi":"3.0.4",
        "info":{"title":"t","version":"1"},
        "components":{"securitySchemes":{"key":login,"security":login,"server":login}},
        "paths":{"/read":{"get":{"responses":{"204":{"description":"Done"}},
            "security":[{"key":[]},{"security":[]},{"server":[]}]}}}}});
    fs::write(d.path("api"), document.to_string()).unwrap();
    let server = serde_json::json!({"url":"https://{stage}.test", "variables":{"stage":"demo"}});
    let source = serde_json::json!({"server":server, "security":["key"],
        "credentials":{"https://demo.test":{"security":["hidden-token"],"server":{"url":"private-url"}}}});
    d.run(&["context", "set", "api", "s", "-"], &source.to_string())
        .exact(0, "", "stored context for api s\n");
    let listed = d.run(&["context", "list", "api", "s", "-F", "json"], "");
    let rows: serde_json::Value = serde_json::from_str(&listed.out).unwrap();
    let held = &rows["contexts"][0]["context"];
    assert_eq!(held["security"], source["security"]);
    assert_eq!(held["server"], server);
    let opaque = serde_json::json!({"masked":true});
    assert_eq!(held["credentials"]["https://demo.test"]["security"], opaque);
    assert_eq!(
        held["credentials"]["https://demo.test"]["server"]["url"],
        opaque
    );
    let listed = d.run(&["context", "list", "api", "s"], "").out;
    assert!(listed.contains("demo") && listed.contains(r#"security ["key"]"#));
    assert!(!listed.contains("hidden-token") && !listed.contains("private-url"));
    // A name that the description lacks can be a key, also where nothing describes the source.
    for data in [
        document["sources"]["s"]["data"].clone(),
        serde_json::json!({}),
    ] {
        document["sources"]["s"]["data"] = data;
        fs::write(d.path("api"), document.to_string()).unwrap();
        d.run(
            &["context", "set", "api", "s", "-"],
            r#"{"security":["sk-1"],"server":{"baseUrl":"https://own.test"}}"#,
        );
        let listed = d.run(&["context", "list", "api", "s"], "").out;
        assert!(
            listed.contains("security") && listed.contains("https://own.test"),
            "{listed}"
        );
        assert!(!listed.contains("sk-1"), "{listed}");
    }
}

#[test]
fn context_list_masks_source_and_operation_values_without_the_records_choice_provider() {
    let d = Dir::new();
    d.api_of_kind("fixture.delegate", &[("read", "")]);
    let held = r#"{"security":["private-scheme"],"server":{"url":"https://private.test"}}"#;
    d.run(&["context", "set", "api", "s", "-"], held)
        .exact(0, "", "stored context for api s\n");

    // A record can outlive the provider that stored per-operation choices.
    let path = fs::read_dir(d.path("config/contexts"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.is_file() && p.file_name().unwrap().len() == 64)
        .unwrap();
    let mut record: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    record["choices"] = serde_json::json!({"read": held});
    fs::write(path, record.to_string()).unwrap();

    let check = |stale: Option<bool>| {
        let text = d.run(&["context", "list", "api", "s"], "");
        let json = d.run(&["context", "list", "api", "s", "-F", "json"], "");
        for output in [&text, &json] {
            assert_eq!(output.code, 0, "{}", output.err);
            assert!(!output.out.contains("private"));
        }
        assert!(
            text.out
                .contains("security, server (url); for operation read: security, server (url)")
        );
        let rows: serde_json::Value = serde_json::from_str(&json.out).unwrap();
        let row = &rows["contexts"][0];
        assert_eq!(row["stale"].as_bool(), stale);
        let masked =
            serde_json::json!({"security":{"masked":true},"server":{"url":{"masked":true}}});
        assert_eq!(row["context"], masked);
        assert_eq!(row["choices"]["read"], masked);
    };
    check(Some(false));
    // The new kind declares both names, but the record belongs to the old kind.
    d.api_of_kind(openbindings_openapi::KIND_31, &[("read", "")]);
    check(Some(true));
    fs::write(d.path("api"), "{").unwrap();
    check(None);
}

#[test]
fn context_list_hides_userinfo_in_stored_server_urls() {
    let d = Dir::new();
    d.api_of_kind(openbindings_openapi::KIND_31, &[("read", "")]);
    let source = serde_json::json!({"server": {
        "url": "//name:secret@api.test/{stage}?private-query#private-fragment",
        "variables": {"stage": "demo@west"}
    }});
    let choice = serde_json::json!({"server": {"baseUrl": "https://user:password@other.test/v2"}});
    d.run(&["context", "set", "api", "s", "-"], &source.to_string())
        .exact(0, "", "stored context for api s\n");
    d.run(
        &["context", "set", "api", "s", "--operation", "read", "-"],
        &choice.to_string(),
    )
    .exact(
        0,
        "",
        "stored context for api s; for operation read: server\n",
    );

    let text = d.run(&["context", "list", "api", "s"], "");
    assert_eq!(text.code, 0, "{}", text.err);
    assert!(
        text.out
            .contains(r#"server {"url":"//api.test/{stage}","variables":{"stage":"demo@west"}}"#)
    );
    assert!(
        text.out
            .contains(r#"for operation read: server {"baseUrl":"https://other.test/v2"}"#)
    );
    let json = d.run(&["context", "list", "api", "s", "-F", "json"], "");
    assert_eq!(json.code, 0, "{}", json.err);
    let rows: serde_json::Value = serde_json::from_str(&json.out).unwrap();
    let row = &rows["contexts"][0];
    assert_eq!(
        row["context"]["server"],
        serde_json::json!({
            "url": "//api.test/{stage}", "variables": {"stage":"demo@west"}
        })
    );
    assert_eq!(
        row["choices"]["read"]["server"],
        serde_json::json!({"baseUrl":"https://other.test/v2"})
    );
    for hidden in [
        "name:secret",
        "user:password",
        "private-query",
        "private-fragment",
    ] {
        assert!(!text.out.contains(hidden) && !json.out.contains(hidden));
    }
}

#[test]
fn context_list_masks_choices_stored_for_a_url() {
    let d = Dir::new();
    let url = "https://api.example.com";
    let choices = r#"{"security":["private-scheme"],"server":{"baseUrl":"https://private.test"}}"#;
    for flags in [&[][..], &["--operation", "listTasks"][..]] {
        let args = [&["context", "set", url, "httpApi", "-"][..], flags].concat();
        let stored = d.run(&args, choices);
        assert_eq!(stored.code, 0, "{}", stored.err);
    }
    let listed = d.run(&["context", "list", url, "httpApi", "-F", "json"], "");
    assert_eq!(listed.code, 0, "{}", listed.err);
    let report: serde_json::Value = serde_json::from_str(&listed.out).unwrap();
    let row = &report["contexts"][0];
    let masked =
        serde_json::json!({"security":{"masked":true},"server":{"baseUrl":{"masked":true}}});
    assert_eq!(row["context"], masked);
    assert_eq!(row["choices"]["listTasks"], masked);
    assert!(row.get("stale").is_none());
}

#[test]
fn a_dry_run_names_nested_removals_and_preserves_the_record() {
    let d = Dir::new();
    d.api(&[("report", "servers:api_key")]);
    let before = r#"{"credentials":{"https://a.test":{"one":"private1","two":"private2"}}}"#;
    let after = r#"{"credentials":{"https://a.test":{"one":"private1"}}}"#;
    let set = |opts: &[&str], value| {
        d.run(
            &[&["context", "set", "api", "s", "-"][..], opts].concat(),
            value,
        )
    };
    set(&[], before).exact(0, "", "stored context for api s\n");
    let preview = set(&["--dry-run"], after);
    assert_eq!(preview.code, 0);
    assert_eq!(
        d.stored_json("api", "s"),
        serde_json::from_str::<serde_json::Value>(before).unwrap()
    );
    assert!(preview.err.contains("/credentials/https:~1~1a.test/two"));
    assert!(!preview.err.contains("private"));
    assert_eq!(
        preview
            .err
            .strip_prefix("context profile default\nwould store "),
        set(&[], after).err.strip_prefix("stored ")
    );
    assert!(
        preview
            .err
            .starts_with("context profile default\nwould store ")
    );
    let choice = r#"{"server":{"url":"https://a.test"}}"#;
    let preview = set(&["--operation", "report", "--dry-run"], choice);
    let listed = d.run(&["context", "list", "api", "s", "-F", "json"], "");
    let listed: serde_json::Value = serde_json::from_str(&listed.out).unwrap();
    assert!(listed["contexts"][0].get("choices").is_none());
    assert_eq!(
        preview
            .err
            .strip_prefix("context profile default\nwould store "),
        set(&["--operation", "report"], choice)
            .err
            .strip_prefix("stored ")
    );
    assert!(
        preview
            .err
            .starts_with("context profile default\nwould store ")
    );
    // A changed source entry replaces the old record, including the operation's choices.
    let mut document: serde_json::Value =
        serde_json::from_slice(&fs::read(d.path("api")).unwrap()).unwrap();
    document["sources"]["s"]["data"] = serde_json::json!({"version":2});
    fs::write(d.path("api"), document.to_string()).unwrap();
    let earlier = set(&["--dry-run"], "{}");
    assert!(
        earlier
            .err
            .contains("removed 2 members: /credentials, /choices/report"),
        "{}",
        earlier.err
    );
    assert_eq!(
        earlier
            .err
            .strip_prefix("context profile default\nwould store "),
        set(&[], "{}").err.strip_prefix("stored ")
    );
    assert!(
        earlier
            .err
            .starts_with("context profile default\nwould store ")
    );
}

/// Decision panel 2026-12-02, round 2, row 79: ob context set --operation
/// stores the choices for one operation, named by its key or an alias, as
/// an answer at a terminal stores them, and a call of that operation alone
/// gets them; every other operation still gets the source's object whole.
/// ob context remove --operation removes them and keeps the rest, and a
/// record left with nothing in it goes.
#[test]
fn ob_context_set_operation_stores_one_operations_choices() {
    let d = Dir::new();
    d.api(&[("report", "servers:api_key"), ("other", "servers:api_key")]);
    let mut document: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(d.path("api")).unwrap()).unwrap();
    document["operations"]["report"]["aliases"] = serde_json::json!(["getReport"]);
    fs::write(d.path("api"), document.to_string()).unwrap();
    let source = r#"{"server":{"url":"https://a.test"},"credentials":{"https://a.test":{"api_key":"good-a"},"https://b.test":{"api_key":"good-b"}}}"#;
    d.run(&["context", "set", "api", "s", "-"], source)
        .exact(0, "", "stored context for api s\n");
    let chosen = r#"{"server":{"url":"https://b.test"}}"#;
    d.run(
        &[
            "context",
            "set",
            "api",
            "s",
            "--operation",
            "getReport",
            "-",
        ],
        chosen,
    )
    .exact(
        0,
        "",
        "stored context for api s; for operation report: server\n",
    );
    d.run(
        &["context", "set", "api", "s", "--operation", "report", "-"],
        chosen,
    )
    .exact(0, "", "no change\n");
    let origin = |operation: &str| {
        let r = d.run(&["invoke", "api", operation], "");
        assert_eq!(r.err, format!("using binding {operation}\n"));
        r.value()["origin"].clone()
    };
    assert_eq!(origin("report"), "https://b.test");
    assert_eq!(origin("other"), "https://a.test");
    assert_eq!(
        d.stored_json("api", "s"),
        serde_json::from_str::<serde_json::Value>(source).unwrap()
    );
    let listed = d.run(&["context", "list", "api", "s"], "");
    assert!(
        listed.out.contains("; for operation report: server "),
        "{}",
        listed.out
    );
    let mut changed = document.clone();
    changed["operations"]
        .as_object_mut()
        .unwrap()
        .remove("report");
    changed["bindings"]
        .as_object_mut()
        .unwrap()
        .remove("report");
    fs::write(d.path("api"), changed.to_string()).unwrap();
    let listed = d.run(&["context", "list", "api", "s", "-F", "json"], "");
    let stale: serde_json::Value = serde_json::from_str(&listed.out).unwrap();
    assert_eq!(stale["contexts"][0]["stale"], false);
    assert_eq!(
        stale["contexts"][0]["staleChoices"],
        serde_json::json!(["report"])
    );
    assert!(
        d.run(&["context", "list", "api", "s"], "")
            .out
            .contains("choices for report")
    );
    fs::write(d.path("api"), document.to_string()).unwrap();
    d.run(
        &["context", "remove", "api", "s", "--operation", "getReport"],
        "",
    )
    .exact(
        0,
        "",
        "removed the choices stored for operation report of api s\n",
    );
    d.run(
        &["context", "remove", "api", "s", "--operation", "report"],
        "",
    )
    .exact(
        0,
        "",
        "already absent: choices for operation report of api s\n",
    );
    assert_eq!(origin("report"), "https://a.test");
    // A record that holds one operation's choices alone goes with them.
    d.run(&["context", "remove", "api", "s"], "").exact(
        0,
        "",
        "removed the context stored for api s\n",
    );
    d.run(
        &["context", "set", "api", "s", "--operation", "report", "-"],
        chosen,
    )
    .exact(
        0,
        "",
        "stored context for api s; for operation report: server\n",
    );
    d.run(
        &["context", "remove", "api", "s", "--operation", "report"],
        "",
    )
    .exact(
        0,
        "",
        "removed the choices stored for operation report of api s\n",
    );
    let listed = d.run(&["context", "list", "-F", "json"], "").out;
    let listed: serde_json::Value = serde_json::from_str(&listed).unwrap();
    assert_eq!(listed["contexts"], serde_json::json!([]), "{listed}");
}

/// ob context set --all-operations puts a choice in the source's object
/// and keeps the credentials there. An operation's own choice still wins,
/// and the summary names it.
#[test]
fn ob_context_set_all_operations_keeps_credentials_and_own_choices() {
    let d = Dir::new();
    d.api(&[
        ("pick", "secured:api_key|bearer"),
        ("other", "secured:api_key|bearer"),
        ("third", "secured:api_key|bearer"),
    ]);
    let set = |options: &[&str], value: &str| {
        let args = [&["context", "set", "api", "s"][..], options, &["-"][..]].concat();
        d.run(&args, value)
    };
    let all = |value: &str| set(&["--all-operations"], value);
    // It needs nothing stored before.
    all(r#"{"security":["bearer"]}"#).exact(0, "", "stored context for api s\n");
    assert_eq!(
        d.stored_json("api", "s"),
        serde_json::json!({"security":["bearer"]})
    );
    let credentials =
        serde_json::json!({"https://api.test":{"api_key":"good-k","bearer":"good-t"}});
    set(
        &[],
        &serde_json::json!({ "credentials": credentials }).to_string(),
    );
    set(&["--operation", "pick"], r#"{"security":["api_key"]}"#);
    let choice = r#"{"security":["bearer"]}"#;
    let summary = "context for api s; added 1 member: security; kept 1 member: credentials; operation pick keeps its own choice\n";
    set(&["--all-operations", "--dry-run"], choice).exact(
        0,
        "",
        &format!("context profile default\nwould store {summary}"),
    );
    all(choice).exact(0, "", &format!("stored {summary}"));
    all(choice).exact(0, "", "no change; operation pick keeps its own choice\n");
    assert_eq!(
        d.stored_json("api", "s"),
        serde_json::json!({"credentials": credentials, "security": ["bearer"]})
    );
    for (operation, login) in [("pick", "api_key"), ("other", "bearer")] {
        let r = d.run(&["invoke", "api", operation], "");
        assert_eq!(r.value()["security"], serde_json::json!([login]));
    }
    set(&["--operation", "third"], r#"{"security":["api_key"]}"#);
    all(r#"{"security":["api_key"]}"#).exact(
        0,
        "",
        "stored context for api s; replaced 1 member: security; kept 1 member: credentials; 2 operations keep their own choices: pick, third\n",
    );
}

/// ob context set --all-operations refuses what --operation refuses, and
/// stores nothing.
#[test]
fn ob_context_set_all_operations_refuses_what_is_no_choice() {
    let d = Dir::new();
    d.api(&[("report", "servers:api_key")]);
    let set = |options: &[&str], value: &str| {
        let args = [&["context", "set", "api", "s"][..], options, &["-"][..]].concat();
        d.run(&args, value)
    };
    let all = |value: &str| set(&["--all-operations"], value);
    all(r#"{"security":["api_key"],"credentials":{}}"#).exact(
        2,
        "",
        "error: the object has credentials, which --all-operations does not store: it stores only security and server, and the rest of a source's context is stored for the source\n",
    );
    all("{}").exact(
        2,
        "",
        "error: the object has no members, so it chooses nothing for the source's operations\n",
    );
    let mut document: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(d.path("api")).unwrap()).unwrap();
    document["sources"]["s"]["kind"] = serde_json::json!("fixture.delegate");
    fs::write(d.path("api"), document.to_string()).unwrap();
    all(r#"{"security":["api_key"]}"#).exact(
        2,
        "",
        "error: kind fixture.delegate of source s names no choice ob stores for an operation, so --all-operations stores nothing for it\nhint: omit --all-operations to set source context\n",
    );
    let listed = d.run(&["context", "list", "-F", "json"], "").out;
    let listed: serde_json::Value = serde_json::from_str(&listed).unwrap();
    assert_eq!(listed["contexts"], serde_json::json!([]), "{listed}");
}

/// Decision panel 2026-12-02, round 2, row 79: what ob context set
/// --operation refuses, storing nothing: a member that is no choice of the
/// kind's, such as a credential, which belongs to the source; an empty
/// object; a name that identifies no operation; an operation with no
/// binding to the source; and a kind that names no choice.
#[test]
fn ob_context_set_operation_refuses_what_is_no_choice_of_that_operation() {
    let d = Dir::new();
    d.api(&[("report", "servers:api_key")]);
    let mut document: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(d.path("api")).unwrap()).unwrap();
    document["operations"]["unbound"] = serde_json::json!({});
    fs::write(d.path("api"), document.to_string()).unwrap();
    let set = |operation: &str, value: &str| {
        d.run(
            &["context", "set", "api", "s", "--operation", operation, "-"],
            value,
        )
    };
    for (operation, value, said) in [
        (
            "report",
            r#"{"server":{"url":"https://b.test"},"credentials":{}}"#,
            "error: the object has credentials, which --operation does not store: it stores only security and server, and the rest of a source's context is stored for the source\n",
        ),
        (
            "report",
            "{}",
            "error: the object has no members, so it chooses nothing for operation report\nhint: ob context remove api s --operation report removes the choices stored for it\n",
        ),
        (
            "reprt",
            "{}",
            "error: no operation named \"reprt\" in api (ERR_OPERATION_NOT_FOUND)\nhint: did you mean report?\n",
        ),
        (
            "unbound",
            "{}",
            "error: operation unbound has no binding to source s in api, so no call uses a choice stored for it\nhint: choose an operation bound through that source or omit --operation\n",
        ),
    ] {
        set(operation, value).exact(2, "", said);
    }
    let listed = d.run(&["context", "list", "-F", "json"], "").out;
    let listed: serde_json::Value = serde_json::from_str(&listed).unwrap();
    assert_eq!(listed["contexts"], serde_json::json!([]), "{listed}");
    // Nothing is stored for a mistyped name, so remove reads the document.
    d.run(&["context", "remove", "api", "s", "--operation", "reprt"], "")
        .exact(
            2,
            "",
            "error: no operation named \"reprt\" in api (ERR_OPERATION_NOT_FOUND)\nhint: did you mean report?\n",
        );
    document["sources"]["s"]["kind"] = serde_json::json!("fixture.delegate");
    fs::write(d.path("api"), document.to_string()).unwrap();
    set("report", r#"{"server":{"url":"https://b.test"}}"#).exact(
        2,
        "",
        "error: kind fixture.delegate of source s names no choice ob stores for an operation, so --operation stores nothing for it\nhint: omit --operation to set source context\n",
    );
}

/// The call found nothing. While the terminal waits for its first save,
/// another command stores a server choice for a different operation.
#[test]
fn a_first_answer_keeps_an_unrelated_choice() {
    use serde_json::json;
    let d = Dir::new();
    d.api(&[("pick", "region"), ("other", "servers:api_key")]);
    assert!(d.stored("api", "s").is_none());
    fs::write(
        d.path("other.json"),
        r#"{"server":{"url":"https://b.test"}}"#,
    )
    .unwrap();
    let add = [
        programs::python().to_str().unwrap().to_owned(),
        "-c".into(),
        r#"import json, os, subprocess, sys
env = dict(os.environ, OB_SERVICE_FIXTURE_ARGS=json.dumps(["context","set","api","s","--operation","other","@other.json"]))
subprocess.run([sys.argv[1],"--exact","service_cases::service_driver","--nocapture","--quiet"],
               env=env, check=True, stdin=subprocess.DEVNULL, capture_output=True)
"#.into(),
        std::env::current_exe().unwrap().to_str().unwrap().to_owned(),
    ];
    let steps = json!([["  region: ", "eu-west"], ["once used? [Y/n] ", {"run":add, "reply":"y"}]]);
    let run = terminal_with(&d, 0.0, &["invoke", "api", "pick"], &steps);
    assert_eq!(run.code, 0, "{}", run.err);
    assert_eq!(run.value(), json!("eu-west"));
    assert_eq!(d.stored_json("api", "s"), json!({"region":"eu-west"}));
    let listed = d.run(&["context", "list", "api", "s"], "");
    assert_eq!(listed.code, 0, "{}", listed.err);
    assert!(
        listed
            .out
            .contains(r#"for operation other: server {"url":"https://b.test"}"#),
        "{}",
        listed.out
    );
    assert!(!listed.out.contains("for operation pick"), "{}", listed.out);
}

/// Unlike a live call, --preflight stores each accepted answer immediately.
fn two_preflight_answers(d: &Dir, first_save: &str, second_save: serde_json::Value) -> Run {
    d.echo("region-then-zone", "fixture.echo", "");
    assert!(d.stored("echo", "s").is_none());
    let steps = serde_json::json!([
        ["  region: ", "eu-west"],
        ["[Y/n] ", first_save],
        ["  zone: ", "a"],
        ["[Y/n] ", second_save]
    ]);
    let run = terminal_with(d, 0.0, &["invoke", "echo", "echo", "--preflight"], &steps);
    assert_eq!(run.code, 0, "{}", run.err);
    assert_eq!(
        run.value(),
        serde_json::json!({"binding":"b", "source":"s", "challenge":null})
    );
    assert_eq!(
        fs::read_to_string(d.path("preflights")).unwrap(),
        "none\nregion\nregion zone\n"
    );
    run
}

#[test]
fn preflight_can_add_to_its_own_first_save() {
    let d = Dir::new();
    let run = two_preflight_answers(&d, "y", serde_json::json!("y"));
    assert_eq!(
        d.stored_json("echo", "s"),
        serde_json::json!({"region":"eu-west", "zone":"a"})
    );
    assert_eq!(
        run.err.matches("stored context for echo s").count(),
        2,
        "{}",
        run.err
    );
    assert!(!run.err.contains("was not stored"), "{}", run.err);
}

/// A value given for this call alone is still available to its next answer.
#[test]
fn preflight_can_reuse_an_answer_declined_for_storage() {
    let d = Dir::new();
    d.echo("region-then-zone", "fixture.echo", "");
    assert!(d.stored("echo", "s").is_none());
    let run = terminal(
        &d,
        &["invoke", "echo", "echo", "--preflight"],
        &[
            ("  region: ", "eu-west"),
            ("[Y/n] ", "n"),
            ("  zone: ", "a\nn"),
        ],
    );
    assert_eq!(run.code, 0, "{}", run.err);
    assert_eq!(
        run.value(),
        serde_json::json!({"binding":"b","source":"s","challenge":null})
    );
    assert_eq!(
        fs::read_to_string(d.path("preflights")).unwrap(),
        "none\nregion\nregion zone\n"
    );
    assert_eq!(run.err.matches("Store this").count(), 1);
    assert!(
        !run.err.contains("stored context for echo s"),
        "{}",
        run.err
    );
    assert!(run.err.contains("was not stored"), "{}", run.err);
    assert!(d.stored("echo", "s").is_none());
    empty_context_list(&d);
}

/// The second answer includes the first region without asking for it again.
/// Removing that record while the save question waits must leave it absent.
#[test]
fn preflight_cannot_restore_its_removed_first_save() {
    removed_at_save_prompt("y");
}

#[test]
fn preflight_stops_if_storage_is_declined_after_removal() {
    removed_at_save_prompt("n");
}

fn remove_first_save() -> [String; 4] {
    [
        programs::python().to_str().unwrap().to_owned(),
        "-c".into(),
        r#"import json, os, pathlib, subprocess, sys
def run(test, **variables):
    return subprocess.run([sys.argv[1], "--exact", "service_cases::" + test, "--nocapture", "--quiet"],
                          env=dict(os.environ, **variables), check=True,
                          stdin=subprocess.DEVNULL, capture_output=True)
pathlib.Path("before").write_bytes(pathlib.Path("preflights").read_bytes())
first = run("stored_context_reader", OB_STORED_CONTEXT_ARGS=json.dumps(["echo", "s"]))
pathlib.Path("first.json").write_bytes(first.stdout.partition(b"running 1 test")[2])
removed = run("service_driver", OB_SERVICE_FIXTURE_ARGS=json.dumps(["context", "remove", "echo", "s"]))
pathlib.Path("removed").write_bytes(removed.stderr)
gone = subprocess.run([sys.argv[1], "--exact", "service_cases::stored_context_reader", "--nocapture", "--quiet"],
                      env=dict(os.environ, OB_STORED_CONTEXT_ARGS=json.dumps(["echo","s"])),
                      stdin=subprocess.DEVNULL, capture_output=True)
assert gone.returncode == 2
"#.into(),
        std::env::current_exe().unwrap().to_str().unwrap().to_owned(),
    ]
}

fn first_save_was_removed(d: &Dir) {
    assert_eq!(
        fs::read_to_string(d.path("before")).unwrap(),
        "none\nregion\n"
    );
    let first = fs::read(d.path("first.json")).unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&first).unwrap(),
        serde_json::json!({"region":"eu-west"})
    );
    assert_eq!(
        fs::read_to_string(d.path("removed")).unwrap().trim(),
        "removed the context stored for echo s"
    );
}

fn empty_context_list(d: &Dir) {
    let listed = d.run(&["context", "list", "-F", "json"], "");
    assert_eq!(listed.code, 0, "{}", listed.err);
    let report: serde_json::Value = serde_json::from_str(&listed.out).unwrap();
    assert_eq!(report["contexts"], serde_json::json!([]));
}

fn removed_at_save_prompt(reply: &str) {
    let d = Dir::new();
    d.echo("region-then-zone", "fixture.echo", "");
    assert!(d.stored("echo", "s").is_none());
    let steps = serde_json::json!([
        ["  region: ", "eu-west"],
        ["[Y/n] ", "y"],
        ["  zone: ", "a"],
        ["[Y/n] ", {"run":remove_first_save(), "reply":reply}]
    ]);
    let run = terminal_with(&d, 0.0, &["invoke", "echo", "echo", "--preflight"], &steps);
    first_save_was_removed(&d);
    let seen = fs::read_to_string(d.path("preflights")).unwrap();
    assert!(
        d.stored("echo", "s").is_none(),
        "recreated the record, observed {seen:?}"
    );
    empty_context_list(&d);
    assert_eq!(seen, "none\nregion\n", "{}", run.err);
    assert_eq!((run.code, run.out.as_str()), (3, ""));
    assert_eq!(run.err.matches("stored context for echo s").count(), 1);
    assert!(
        run.err.contains("was removed while ob asked"),
        "{}",
        run.err
    );
    assert!(run.err.contains("run the command again"), "{}", run.err);
}

/// The first answer was stored immediately. While ob asks for a zone,
/// another command removes that record. The provider must not get it again.
#[test]
fn preflight_stops_if_the_first_save_is_removed_while_answering_a_value() {
    let d = Dir::new();
    d.echo("region-then-zone", "fixture.echo", "");
    assert!(d.stored("echo", "s").is_none());
    removed_while_answering(&d, false, &[]);
}

/// A stale entry contributed nothing. The answer that replaced it was
/// the first save for this source entry, and was then removed in turn.
#[test]
fn preflight_stops_after_removal_of_an_answer_that_replaced_a_stale_entry() {
    let d = Dir::new();
    d.echo("region-then-zone", "fixture.echo", "");
    d.run(&["context", "set", "echo", "s", "-"], r#"{"region":"old"}"#)
        .exact(0, "", "stored context for echo s\n");
    let path = d.path("echo");
    let old = fs::read_to_string(&path).unwrap();
    let changed = old.replace(
        r#""kind":"fixture.echo""#,
        r#""kind":"fixture.echo","data":2"#,
    );
    assert_ne!(old, changed);
    fs::write(path, changed).unwrap();
    let listed = d.run(&["context", "list", "-F", "json"], "");
    assert_eq!(listed.code, 0, "{}", listed.err);
    let report: serde_json::Value = serde_json::from_str(&listed.out).unwrap();
    assert_eq!(report["contexts"][0]["stale"], true);
    removed_while_answering(&d, true, &[]);
}

/// A region supplied for this invocation comes from the file, even if
/// someone removes the unrelated stored context while ob asks for a zone.
#[test]
fn preflight_keeps_an_explicit_region_when_an_unrelated_record_is_removed() {
    let d = Dir::new();
    d.echo("region-then-zone", "fixture.echo", "");
    d.run(
        &["context", "set", "echo", "s", "-"],
        r#"{"unrelated":"yes"}"#,
    )
    .exact(0, "", "stored context for echo s\n");
    let file = d.path("given.json");
    let given = r#"{"region":"eu-west"}"#;
    fs::write(&file, given).unwrap();
    let steps = serde_json::json!([
        ["  zone: ", {"run":remove_first_save(), "reply":"a\nn"}]
    ]);
    let run = terminal_with(
        &d,
        0.0,
        &[
            "invoke",
            "echo",
            "echo",
            "--preflight",
            "--context",
            "@given.json",
        ],
        &steps,
    );
    assert_eq!(run.code, 0, "{}", run.err);
    assert_eq!(
        run.value(),
        serde_json::json!({"binding":"b", "source":"s", "challenge":null})
    );
    assert!(!run.err.contains("Store this"));
    assert_eq!(fs::read_to_string(d.path("before")).unwrap(), "region\n");
    let first = fs::read(d.path("first.json")).unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&first).unwrap(),
        serde_json::json!({"unrelated":"yes"})
    );
    assert_eq!(
        fs::read_to_string(d.path("removed")).unwrap().trim(),
        "removed the context stored for echo s"
    );
    assert_eq!(
        fs::read_to_string(d.path("preflights")).unwrap(),
        "region\nregion zone\n"
    );
    assert_eq!(fs::read_to_string(file).unwrap(), given);
    empty_context_list(&d);
}

/// An empty explicit context supplies no region. The region came from a
/// question and the person agreed to store it, then removed that save.
#[test]
fn preflight_stops_after_removal_of_a_region_saved_with_empty_explicit_context() {
    let d = Dir::new();
    d.echo("region-then-zone", "fixture.echo", "");
    let file = d.path("empty.json");
    fs::write(&file, "{}").unwrap();
    assert!(d.stored("echo", "s").is_none());
    removed_while_answering(&d, false, &["--context", "@empty.json"]);
    assert_eq!(fs::read_to_string(file).unwrap(), "{}");
}

fn removed_while_answering(d: &Dir, stale: bool, extra: &[&str]) {
    // Queue a decline for an unexpected second save prompt so a regression
    // reaches the provider assertion instead of hanging at the terminal.
    let steps = serde_json::json!([
        ["  region: ", "eu-west"],
        ["[Y/n] ", "y"],
        ["  zone: ", {"run":remove_first_save(), "reply":"a\nn"}]
    ]);
    let mut args = vec!["invoke", "echo", "echo", "--preflight"];
    args.extend_from_slice(extra);
    let run = terminal_with(d, 0.0, &args, &steps);
    first_save_was_removed(d);
    assert_eq!(
        run.err
            .contains("replaced the context stored when s had a different kind or data"),
        stale,
        "{}",
        run.err
    );
    assert_eq!(
        fs::read_to_string(d.path("preflights")).unwrap(),
        "none\nregion\n",
        "preflight reused the removed region after the value question: {}",
        run.err
    );
    assert_eq!((run.code, run.out.as_str()), (3, ""), "{}", run.err);
    assert!(
        run.err.contains(
            "what was stored for source s was removed while ob asked, so ob ended the call"
        ),
        "{}",
        run.err
    );
    assert!(run.err.contains("run the command again"), "{}", run.err);
    assert_eq!(
        run.err.matches("Store this for s").count(),
        1,
        "{}",
        run.err
    );
    assert_eq!(
        run.err.matches("stored context for echo s").count(),
        1,
        "{}",
        run.err
    );
    assert!(!run.err.contains("was not stored"), "{}", run.err);
    assert!(d.stored("echo", "s").is_none());
    empty_context_list(d);
}

#[test]
fn context_profiles_keep_native_records_separate_even_for_one_source() {
    let d = Dir::new();
    let config = d.path("config");
    let set = ["context", "set", "tasks.obi.json", "httpApi", "-"];
    let call = |profile: &str, args: &[&str], input: &str| {
        let mut child = d.command(args).env("OB_PROFILE", profile).spawn().unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        let r = Run::from_output(child.wait_with_output().unwrap());
        assert_eq!(r.code, 0, "{}", r.err);
        if profile != "default" {
            assert!(r.err.contains(&format!("context profile {profile}")));
        }
        r
    };
    let asks = config.join("asks");
    let marker = |dir: &str| {
        fs::read_dir(config.join(dir))
            .unwrap()
            .map(|f| f.unwrap().path())
            .find(|f| f.file_name().unwrap().len() == 64)
            .unwrap()
    };

    // Stand in for the OS using the existing test backend. The old
    // unqualified ID must keep working, including after a named clear.
    d.store();
    fs::create_dir(&asks).unwrap();
    let first = marker("contexts");
    let old = asks.join(first.file_name().unwrap());
    fs::copy(&first, &old).unwrap();
    let original = fs::read(&old).unwrap();
    fs::write(first, "ob:asks:1\n").unwrap();
    assert!(d.stored("tasks.obi.json", "httpApi").is_some());
    for profile in ["work", "work-2"] {
        call(profile, &set, "{}");
        let path = marker(&format!("contexts-{profile}"));
        fs::write(path, "ob:asks:1\n").unwrap();
        call(profile, &set, &format!(r#"{{"apiKey":"{profile}"}}"#));
        assert_eq!(fs::read(&old).unwrap(), original);
    }
    let read = |name: &str| {
        let run = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "service_cases::stored_context_reader",
                "--nocapture",
                "--quiet",
            ])
            .current_dir(d.dir.path())
            .env("OB_STORED_CONTEXT_ARGS", r#"["tasks.obi.json","httpApi"]"#)
            .env("OB_CONFIG_DIR", &config)
            .env("OB_PROFILE", name)
            .output()
            .unwrap();
        let run = Run::from_output(run);
        assert_eq!(run.code, 0);
        serde_json::from_str::<serde_json::Value>(&run.out).unwrap()
    };
    assert_eq!(read("work")["apiKey"], "work");
    assert_eq!(read("work-2")["apiKey"], "work-2");
    call(
        "work",
        &["context", "remove", "tasks.obi.json", "httpApi"],
        "",
    );
    assert_eq!(read("work-2")["apiKey"], "work-2");
    assert_eq!(read("default")["apiKey"], "fixture-key");
    assert_eq!(fs::read(&old).unwrap(), original);
    assert_eq!(fs::read_dir(&asks).unwrap().count(), 3); // two records and the access log
}

/// A preview names only the requested record, even if the file is gone.
/// It must not finish or sweep an interrupted write in the context store.
#[test]
fn context_remove_dry_run_leaves_every_source_intact() {
    let d = Dir::new();
    let api = r#"{"openbindings":"0.2.0","operations":{},"sources":{"s":{"kind":"fixture.echo"},"other":{"kind":"fixture.echo"}}}"#;
    for doc in ["api", "copy"] {
        fs::write(d.path(doc), api).unwrap();
    }
    let preview = ["context", "remove", "api", "s", "--dry-run"];
    d.run(&preview, "").exact(
        0,
        "",
        "context profile default\nalready absent: context for api s\n",
    );
    for (doc, source, region) in [
        ("api", "s", "one"),
        ("api", "other", "two"),
        ("copy", "s", "three"),
    ] {
        let value = serde_json::json!({"region":region}).to_string();
        assert_eq!(d.run(&["context", "set", doc, source, "-"], &value).code, 0);
    }
    assert_eq!(d.run(&["context", "remove", "api"], "").code, 2);
    assert_eq!(
        d.run(&["context", "remove", "api", "unknown", "--dry-run"], "")
            .code,
        2
    );
    fs::remove_file(d.path("api")).unwrap();
    let interrupted = d.path("config/contexts/.ob-interrupted");
    fs::write(&interrupted, "unchanged").unwrap();
    d.run(&preview, "").exact(0, "", "context profile default\nwould remove the context stored for api s, including any operation choices and renewal tokens\n");
    assert_eq!(fs::read_to_string(interrupted).unwrap(), "unchanged");
    fs::write(d.path("api"), api).unwrap();
    assert_eq!(d.stored_json("api", "s")["region"], "one");
    d.run(&["context", "remove", "api", "s"], "").exact(
        0,
        "",
        "removed the context stored for api s\n",
    );
    assert!(d.stored("api", "s").is_none());
    assert_eq!(d.stored_json("api", "other")["region"], "two");
    assert_eq!(d.stored_json("copy", "s")["region"], "three");
}

#[test]
fn context_remove_dry_run_resolves_an_alias_and_keeps_the_last_choice() {
    let d = Dir::new();
    d.api(&[("report", "servers:api_key")]);
    let mut doc: serde_json::Value =
        serde_json::from_slice(&fs::read(d.path("api")).unwrap()).unwrap();
    doc["operations"]["report"]["aliases"] = serde_json::json!(["getReport"]);
    fs::write(d.path("api"), doc.to_string()).unwrap();
    let choice = r#"{"server":{"url":"https://b.test"}}"#;
    let set = ["context", "set", "api", "s", "--operation", "report", "-"];
    assert_eq!(d.run(&set, choice).code, 0);
    let preview = [
        "context",
        "remove",
        "api",
        "s",
        "--operation",
        "getReport",
        "--dry-run",
    ];
    d.run(&preview, "").exact(
        0,
        "",
        "context profile default\nwould remove the choices stored for operation report of api s\n",
    );
    d.run(&set, choice).exact(0, "", "no change\n");
    d.run(&preview[..6], "").exact(
        0,
        "",
        "removed the choices stored for operation report of api s\n",
    );
    d.run(&preview, "").exact(
        0,
        "",
        "context profile default\nalready absent: choices for operation report of api s\n",
    );
    assert!(d.stored("api", "s").is_none());
}

/// A save after the second question must leave the first answer temporary.
/// Queue a yes with the zone in case a regression asks to store both.
#[test]
fn temporary_region_is_not_saved_with_a_later_answer() {
    for explicit in [false, true] {
        for prior in [false, true] {
            let d = Dir::new();
            d.echo("region-then-zone", "fixture.echo", "");
            if prior {
                d.run(
                    &["context", "set", "echo", "s", "-"],
                    r#"{"note":"unrelated"}"#,
                )
                .exact(0, "", "stored context for echo s\n");
            }
            let mut args = vec!["invoke", "echo", "echo", "--preflight"];
            let given = r#"{"reg\u0069on":"file-marker"}"#;
            let steps = if explicit {
                fs::write(d.path("given.json"), given).unwrap();
                args.extend(["--context", "@given.json"]);
                serde_json::json!([["  zone: ", "a\ny"]])
            } else {
                serde_json::json!([
                    ["  region: ", "eu-west"],
                    ["[Y/n] ", "n"],
                    ["  zone: ", "a\ny"]
                ])
            };
            let run = terminal_with(&d, 0.0, &args, &steps);
            assert_eq!(run.code, 0);
            assert_eq!(
                run.value(),
                serde_json::json!({"binding":"b","source":"s","challenge":null})
            );
            let expected = if explicit {
                "region\nregion zone\n"
            } else {
                "none\nregion\nregion zone\n"
            };
            assert_eq!(fs::read_to_string(d.path("preflights")).unwrap(), expected);
            if prior {
                assert_eq!(
                    d.stored_json("echo", "s"),
                    serde_json::json!({"note":"unrelated"})
                );
            } else {
                assert!(d.stored("echo", "s").is_none());
            }
            if explicit {
                assert_eq!(fs::read_to_string(d.path("given.json")).unwrap(), given);
            }
            assert!(!run.err.contains("file-marker") && !run.err.contains("unrelated"));
            assert_eq!(
                run.err.matches("Store this").count(),
                usize::from(!explicit)
            );
            assert!(run.err.contains("context for this call alone"));
            let next = d.run(&["invoke", "echo", "echo", "--preflight", "--no-input"], "");
            assert_eq!(next.code, 3);
            assert_eq!(
                fs::read_to_string(d.path("preflights")).unwrap(),
                format!("{expected}none\n")
            );
        }
    }
}

#[test]
fn temporary_region_does_not_prevent_storing_an_independent_zone() {
    for explicit in [false, true] {
        let d = Dir::new();
        d.echo("independent-zone", "fixture.echo", "");
        d.run(
            &["context", "set", "echo", "s", "-"],
            r#"{"note":"unrelated"}"#,
        )
        .exact(0, "", "stored context for echo s\n");
        let mut args = vec!["invoke", "echo", "echo", "--preflight"];
        let steps = if explicit {
            fs::write(d.path("given.json"), r#"{"region":"file-marker"}"#).unwrap();
            args.extend(["--context", "@given.json"]);
            serde_json::json!([["  zone: ", "a"], ["[Y/n] ", "y"]])
        } else {
            serde_json::json!([
                ["  region: ", "eu-west"],
                ["[Y/n] ", "n"],
                ["  zone: ", "a"],
                ["[Y/n] ", "y"]
            ])
        };
        let run = terminal_with(&d, 0.0, &args, &steps);
        assert_eq!(run.code, 0);
        assert_eq!(
            d.stored_json("echo", "s"),
            serde_json::json!({"note":"unrelated","zone":"a"})
        );
        assert!(!run.err.contains("file-marker") && !run.err.contains("unrelated"));
        assert_eq!(run.err.matches("stored context for echo s").count(), 1);
        let next = d.run(&["invoke", "echo", "echo", "--preflight", "--no-input"], "");
        assert_eq!(next.code, 0);
        let expected = if explicit {
            "region\nregion zone\nzone\n"
        } else {
            "none\nregion\nregion zone\nzone\n"
        };
        assert_eq!(fs::read_to_string(d.path("preflights")).unwrap(), expected);
    }
}

/// Change only an unrelated member in a second command while the
/// terminal waits for a value. Read the replacement before answering.
fn replace_note_while_asking() -> [String; 4] {
    [
        programs::python().to_str().unwrap().to_owned(),
        "-c".into(),
        r#"import json, os, pathlib, subprocess, sys
def run(test, **env):
    return subprocess.run([sys.argv[1], "--exact", "service_cases::" + test, "--nocapture", "--quiet"],
                          env=dict(os.environ, **env), stdin=subprocess.DEVNULL,
                          capture_output=True, check=True)
pathlib.Path("before").write_bytes(pathlib.Path("preflights").read_bytes())
run("service_driver", OB_SERVICE_FIXTURE_ARGS=json.dumps(["context","set","echo","s","@next.json"]))
now = run("stored_context_reader", OB_STORED_CONTEXT_ARGS=json.dumps(["echo","s"]))
pathlib.Path("during.json").write_bytes(now.stdout.partition(b"running 1 test")[2])
"#.into(),
        std::env::current_exe().unwrap().to_str().unwrap().to_owned(),
    ]
}

#[test]
fn a_temporary_answer_survives_a_note_change_without_becoming_storable() {
    use serde_json::json;
    for explicit in [false, true] {
        for independent in [false, true] {
            let d = Dir::new();
            let mode = if independent {
                "independent-zone"
            } else {
                "region-then-zone"
            };
            d.echo(mode, "fixture.echo", "");
            d.run(
                &["context", "set", "echo", "s", "-"],
                r#"{"note":"old-note"}"#,
            )
            .exact(0, "", "stored context for echo s\n");
            fs::write(d.path("next.json"), r#"{"note":"new-note"}"#).unwrap();
            let given = r#"{"region":"file-marker"}"#;
            let mut args = vec!["invoke", "echo", "echo", "--preflight"];
            let mut steps = Vec::new();
            if explicit {
                fs::write(d.path("given.json"), given).unwrap();
                args.extend(["--context", "@given.json"]);
            } else {
                steps.push(json!(["  region: ", "eu-west"]));
                steps.push(json!(["[Y/n] ", "n"]));
            }
            // A spare yes lets a mistaken compound offer finish. The
            // stored object and the next process must expose that mistake.
            let reply = if independent { "a" } else { "a\ny" };
            steps.push(json!(["  zone: ", {"run":replace_note_while_asking(), "reply":reply}]));
            if independent {
                steps.push(json!(["[Y/n] ", "y"]));
            }
            let run = terminal_with(&d, 0.0, &args, &json!(steps));
            let before = if explicit {
                "region\n"
            } else {
                "none\nregion\n"
            };
            assert_eq!(fs::read_to_string(d.path("before")).unwrap(), before);
            let during = fs::read(d.path("during.json")).unwrap();
            assert_eq!(
                serde_json::from_slice::<serde_json::Value>(&during).unwrap(),
                json!({"note":"new-note"})
            );
            assert_eq!(run.code, 0, "{}", run.err);
            assert_eq!(
                run.value(),
                json!({"binding":"b","source":"s","challenge":null})
            );
            let expected = if independent {
                json!({"note":"new-note","zone":"a"})
            } else {
                json!({"note":"new-note"})
            };
            assert_eq!(d.stored_json("echo", "s"), expected);
            assert_eq!(
                run.err.matches("Store this").count(),
                usize::from(!explicit) + usize::from(independent)
            );
            assert_eq!(
                run.err.matches("stored context for echo s").count(),
                usize::from(independent)
            );
            assert_eq!(
                run.err.contains("context for this call alone"),
                !independent
            );
            if explicit {
                assert_eq!(fs::read_to_string(d.path("given.json")).unwrap(), given);
            }
            for marker in ["old-note", "new-note", "file-marker"] {
                assert!(!run.err.contains(marker));
            }
            let next = d.run(&["invoke", "echo", "echo", "--preflight", "--no-input"], "");
            let (code, fields) = if independent {
                (0, "zone")
            } else {
                (3, "none")
            };
            assert_eq!(next.code, code, "{}", next.err);
            assert_eq!(
                fs::read_to_string(d.path("preflights")).unwrap(),
                format!("{before}region zone\n{fields}\n")
            );
            assert_eq!(d.stored_json("echo", "s"), expected);
        }
    }
}

/// With no explicit context the preflight loaded the old record. Its
/// removal must still stop the call before the temporary-answer shortcut.
#[test]
fn removing_a_loaded_record_stops_preflight_after_a_declined_answer() {
    use serde_json::json;
    let d = Dir::new();
    d.echo("region-then-zone", "fixture.echo", "");
    d.run(
        &["context", "set", "echo", "s", "-"],
        r#"{"note":"old-note"}"#,
    )
    .exact(0, "", "stored context for echo s\n");
    let steps = json!([
        ["  region: ", "eu-west"], ["[Y/n] ", "n"],
        ["  zone: ", {"run":remove_first_save(), "reply":"a\ny"}]
    ]);
    let run = terminal_with(&d, 0.0, &["invoke", "echo", "echo", "--preflight"], &steps);
    assert_eq!(
        fs::read_to_string(d.path("before")).unwrap(),
        "none\nregion\n"
    );
    let first = fs::read(d.path("first.json")).unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&first).unwrap(),
        json!({"note":"old-note"})
    );
    assert_eq!((run.code, run.out.as_str()), (3, ""), "{}", run.err);
    assert!(
        run.err.contains("was removed while ob asked"),
        "{}",
        run.err
    );
    assert_eq!(run.err.matches("Store this").count(), 1);
    assert!(!run.err.contains("stored context for echo s"));
    assert_eq!(
        fs::read_to_string(d.path("preflights")).unwrap(),
        "none\nregion\n"
    );
    assert!(d.stored("echo", "s").is_none());
    empty_context_list(&d);
}

/// The normal invocation would delay its save until the answer was used.
/// The temporary pin must stay in the file and the old record stay unchanged.
#[test]
fn temporary_file_member_is_not_scheduled_for_a_delayed_save() {
    let d = Dir::new();
    d.echo("pin", "fixture.echo", "");
    d.run(
        &["context", "set", "echo", "s", "-"],
        r#"{"pin":"previous","note":"unrelated"}"#,
    )
    .exact(0, "", "stored context for echo s\n");
    let given = r#"{"pin":"file-marker"}"#;
    fs::write(d.path("given.json"), given).unwrap();
    let run = terminal(
        &d,
        &["invoke", "echo", "echo", "--context", "@given.json"],
        &[("count: ", "2\ny")],
    );
    assert_eq!((run.code, run.out.as_str()), (0, "2\n"));
    assert_eq!(
        d.stored_json("echo", "s"),
        serde_json::json!({"pin":"previous","note":"unrelated"})
    );
    assert!(!run.err.contains("Store this"));
    assert!(run.err.contains("context for this call alone"));
    assert!(!run.err.contains("file-marker") && !run.err.contains("previous"));
    assert_eq!(fs::read_to_string(d.path("given.json")).unwrap(), given);
}

/// Open objects add each credential separately. An explicit file with
/// another origin or another scheme must not swallow a new save.
#[test]
fn temporary_credential_allows_saving_an_independent_bearer() {
    for origin in ["https://b.test", "https://api.test"] {
        let d = Dir::new();
        d.api(&[("token", "secured:bearer")]);
        let given =
            serde_json::json!({"credentials":{(origin):{"api_key":"good-file"}}}).to_string();
        fs::write(d.path("given.json"), &given).unwrap();
        let run = terminal(
            &d,
            &["invoke", "api", "token", "--context", "@given.json"],
            &[("bearer (not echoed):", "good-t"), ("[Y/n] ", "y")],
        );
        assert_eq!(run.code, 0);
        assert_eq!(
            run.value(),
            sent(
                "https://api.test",
                &["bearer"],
                &["credentials", "security"],
                serde_json::json!({"https://api.test":["bearer"]}),
            )
        );
        assert!(!run.err.contains("good-file") && !run.err.contains("good-t"));
        assert_eq!(fs::read_to_string(d.path("given.json")).unwrap(), given);
        assert_eq!(
            d.stored_json("api", "s"),
            serde_json::json!({"credentials":{"https://api.test":{"bearer":"good-t"}}})
        );
        let fresh = d.run(&["invoke", "api", "token", "--no-input"], "");
        assert_eq!(fresh.code, 0);
        assert_eq!(requests(&d), ["https://api.test bearer 200"; 2]);
    }
}

/// The same open containers do not make two credentials independent
/// when one answer requires both and reuses the first from the file.
#[test]
fn temporary_credential_is_not_saved_with_a_second_required_scheme() {
    let d = Dir::new();
    d.api(&[("pair", "secured:api_key+label")]);
    let given = r#"{"credentials":{"https://api.test":{"api_key":"good-file"}}}"#;
    fs::write(d.path("given.json"), given).unwrap();
    let run = terminal(
        &d,
        &["invoke", "api", "pair", "--context", "@given.json"],
        &[("label (not echoed):", "good-label")],
    );
    assert_eq!(run.code, 0);
    assert_eq!(requests(&d), ["https://api.test api_key+label 200"]);
    assert!(!run.err.contains("Store this"));
    assert!(run.err.contains("context for this call alone"));
    assert!(!run.err.contains("good-file") && !run.err.contains("good-label"));
    assert!(d.stored("api", "s").is_none());
    assert_eq!(fs::read_to_string(d.path("given.json")).unwrap(), given);
    let fresh = d.run(&["invoke", "api", "pair", "--no-input"], "");
    assert_eq!(fresh.code, 3);
    assert_eq!(requests(&d), ["https://api.test api_key+label 200"]);
}

/// This call loaded a region before the first preflight. Its first save
/// prompt is for the zone. It has not stored any answer of its own yet.
fn loaded_region_at_first_save(d: &Dir, reply: serde_json::Value) -> Run {
    d.echo("region-then-zone", "fixture.echo", "");
    d.run(
        &["context", "set", "echo", "s", "-"],
        r#"{"region":"eu-west"}"#,
    )
    .exact(0, "", "stored context for echo s\n");
    let steps = serde_json::json!([["  zone: ", "a"], ["[Y/n] ", reply]]);
    terminal_with(d, 0.0, &["invoke", "echo", "echo", "--preflight"], &steps)
}

fn remove_loaded_region_at_first_save(reply: &str) {
    let d = Dir::new();
    let run = loaded_region_at_first_save(
        &d,
        serde_json::json!({"run":remove_first_save(), "reply":reply}),
    );
    assert_eq!(fs::read_to_string(d.path("before")).unwrap(), "region\n");
    let prior = fs::read(d.path("first.json")).unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&prior).unwrap(),
        serde_json::json!({"region":"eu-west"})
    );
    assert_eq!(
        fs::read_to_string(d.path("removed")).unwrap().trim(),
        "removed the context stored for echo s"
    );
    let seen = fs::read_to_string(d.path("preflights")).unwrap();
    assert!(d.stored("echo", "s").is_none(), "record restored: {seen:?}");
    empty_context_list(&d);
    assert_eq!(seen, "region\n", "{}", run.err);
    assert_eq!((run.code, run.out.as_str()), (3, ""), "{}", run.err);
    assert!(
        run.err.contains("was removed while ob asked"),
        "{}",
        run.err
    );
    assert!(run.err.contains("run the command again"), "{}", run.err);
    assert!(
        !run.err.contains("stored context for echo s"),
        "{}",
        run.err
    );
}

/// Removing a sign-in explicitly during the save prompt must still count
/// when the file also moves away or acquires a new source.
#[test]
fn preflight_removal_while_the_document_changes() {
    for edit in [
        "pathlib.Path('echo').rename('moved.json')",
        "doc = json.loads(pathlib.Path('echo').read_text())\ndoc['sources']['s']['data'] = {'revision':2}\npathlib.Path('echo').write_text(json.dumps(doc))",
    ] {
        for reply in ["y", "n"] {
            let d = Dir::new();
            let mut script = remove_first_save();
            script[2] = script[2].replace("removed = run(", &format!("{edit}\nremoved = run("));
            let run =
                loaded_region_at_first_save(&d, serde_json::json!({"run":script, "reply":reply}));
            assert_eq!(
                fs::read_to_string(d.path("removed")).unwrap().trim(),
                "removed the context stored for echo s"
            );
            let seen = fs::read_to_string(d.path("preflights")).unwrap();
            assert_eq!(seen, "region\n", "edit {edit}, reply {reply}, {}", run.err);
            assert_eq!((run.code, run.out.as_str()), (3, ""), "{}", run.err);
            assert!(
                run.err.contains("was removed while ob asked"),
                "{}",
                run.err
            );
            assert!(d.stored("echo", "s").is_none());
        }
    }
}

#[test]
fn preflight_loaded_record_removed_at_first_save_yes() {
    remove_loaded_region_at_first_save("y");
}

#[test]
fn preflight_loaded_record_removed_at_first_save_no() {
    remove_loaded_region_at_first_save("n");
}

#[test]
fn preflight_loaded_record_kept_at_first_save() {
    for reply in ["y", "n"] {
        let d = Dir::new();
        let run = loaded_region_at_first_save(&d, serde_json::json!(reply));
        assert_eq!(run.code, 0, "{}", run.err);
        assert_eq!(
            run.value(),
            serde_json::json!({"binding":"b", "source":"s", "challenge":null})
        );
        assert_eq!(
            fs::read_to_string(d.path("preflights")).unwrap(),
            "region\nregion zone\n"
        );
        let expected = if reply == "y" {
            serde_json::json!({"region":"eu-west", "zone":"a"})
        } else {
            serde_json::json!({"region":"eu-west"})
        };
        assert_eq!(d.stored_json("echo", "s"), expected, "{}", run.err);
    }
}

/// A changed sibling login cannot hide removal of the operation choice
/// which led to this question. Changing only the sibling is harmless.
#[test]
fn removing_one_choice_during_a_question_after_a_move() {
    use serde_json::json;
    for (moved, rotate, remove) in [
        (false, false, true),
        (true, false, true),
        (false, true, false),
        (false, true, true),
        (true, true, true),
    ] {
        let d = Dir::new();
        d.api(&[("report", "servers:api_key")]);
        let sibling = json!({"credentials":{"https://a.test":{"api_key":"good-a"}}});
        d.run(&["context", "set", "api", "s", "-"], &sibling.to_string())
            .exact(0, "", "stored context for api s\n");
        d.run(
            &["context", "set", "api", "s", "--operation", "report", "-"],
            r#"{"server":{"url":"https://b.test"}}"#,
        )
        .exact(
            0,
            "",
            "stored context for api s; for operation report: server\n",
        );
        let rotated = json!({"credentials":{"https://a.test":{"api_key":"good-new"}}});
        fs::write(d.path("rotation.json"), rotated.to_string()).unwrap();
        let change = [
            programs::python().to_str().unwrap().to_owned(),
            "-c".into(),
            r#"import json, os, pathlib, subprocess, sys
def run(args):
    return subprocess.run([sys.argv[1],"--exact","service_cases::service_driver","--nocapture","--quiet"],
        env=dict(os.environ, OB_SERVICE_FIXTURE_ARGS=json.dumps(args)),
        check=True, stdin=subprocess.DEVNULL, capture_output=True)
if sys.argv[3] == "true":
    run(["context","set","api","s","@rotation.json"])
if sys.argv[2] == "true":
    pathlib.Path("api").rename("moved.json")
if sys.argv[4] == "true":
    removed = run(["context","remove","api","s","--operation","report"])
    pathlib.Path("removed").write_bytes(removed.stderr)
"#.into(),
            std::env::current_exe().unwrap().to_str().unwrap().to_owned(),
            moved.to_string(), rotate.to_string(), remove.to_string(),
        ];
        let steps = json!([["api_key (not echoed):", {"run":change, "reply":"good-b\nn"}]]);
        let run = terminal_with(&d, 0.0, &["invoke", "api", "report"], &steps);
        if !remove {
            assert_eq!(run.code, 0, "{}", run.err);
            assert_eq!(requests(&d), ["https://b.test api_key 200"]);
            assert_eq!(d.stored_json("api", "s"), rotated);
            assert!(
                d.run(&["context", "list", "api", "s"], "")
                    .out
                    .contains("for operation report")
            );
            continue;
        }
        assert_eq!(
            fs::read_to_string(d.path("removed")).unwrap().trim(),
            "removed the choices stored for operation report of api s"
        );
        assert_eq!(
            requests(&d),
            Vec::<String>::new(),
            "move {moved}, sibling changed {rotate}, {}",
            run.err
        );
        assert_eq!((run.code, run.out.as_str()), (3, ""), "{}", run.err);
        assert!(
            run.err.contains("was removed while ob asked"),
            "{}",
            run.err
        );
        if moved {
            fs::rename(d.path("moved.json"), d.path("api")).unwrap();
        }
        assert_eq!(
            d.stored_json("api", "s"),
            if rotate { rotated } else { sibling }
        );
        assert!(
            !d.run(&["context", "list", "api", "s"], "")
                .out
                .contains("for operation report")
        );
    }
}
