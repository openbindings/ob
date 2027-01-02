use super::{
    http::{Reply, Wire},
    openapi::*,
    runner::{DOC, Journey},
};
use serde_json::json;
use std::time::Duration;

#[test]
#[ignore = "requires a loopback socket for a large response"]
fn a_response_over_the_value_limit_offers_a_smaller_response() {
    let j = Journey::new("read a response that exceeds the JSON value bound", 1);
    let host = &j.servers[0];
    add(
        &j,
        &api(
            "3.1.2",
            &host.url,
            json!({"/read":{"get":output("read",JSON,json!({}))}}),
        ),
    );
    let body = format!("[{}0]", "0,".repeat(999_999));
    for flags in [&[][..], &["-Fjson"][..]] {
        host.expect(
            Wire::new("GET", "/read", JSON),
            Reply::new(200, body.as_bytes()).field("Content-Type", JSON),
        );
        let failure = call(&j, "read", flags, 1);
        failure.says(&[
            "exceeds the limit of 1,000,000 JSON values",
            "ob has a fixed limit of 1,000,000 JSON values per response, or per record or event of a stream. Ask for a smaller one if the operation offers a way, such as a page size or a filter.",
        ]);
        assert!(!failure.err.contains("limit: limits.nodes"));
        assert!(!failure.err.contains("raise limits.nodes"));
        if !flags.is_empty() {
            let report: serde_json::Value =
                serde_json::from_str(failure.err.lines().last().unwrap()).unwrap();
            assert_eq!(report["diagnostic"]["limit"], "limits.nodes");
            assert_eq!(report["code"], "openbindings.openapi.response");
        }
    }
    // A response taken in whole that nests too deep cannot be read either.
    let deep = format!("{}{}", "[".repeat(130), "]".repeat(130));
    host.expect(
        Wire::new("GET", "/read", JSON),
        Reply::new(200, deep.as_bytes()).field("Content-Type", JSON),
    );
    let failure = call(&j, "read", &["-Fjson"], 1);
    let report: serde_json::Value =
        serde_json::from_str(failure.err.lines().last().unwrap()).unwrap();
    assert_eq!(report["diagnostic"]["limit"], "limits.depth", "{report}");
    assert_eq!(report["code"], "openbindings.openapi.response");
    j.finish();
}

#[test]
fn input_enum_mismatch_can_be_checked_separately_from_preflight() {
    let j = Journey::new("show what failed an enum", 0);
    let mut op = empty("read");
    op["parameters"] =
        json!([{"name":"mode","in":"query","required":true,"schema":{"enum":["warm","cold"]}}]);
    add(
        &j,
        &api(
            "3.1.2",
            "https://kiln.example.test",
            json!({"/read":{"get":op}}),
        ),
    );
    let distinct_tail = "outside-the-preview";
    let value = format!("{}{distinct_tail}", "é".repeat(70));
    for flags in [&[][..], &["-Fjson"][..]] {
        let input = json!({"mode":value}).to_string();
        let args = &[
            &["validate", DOC, "--operation", "read", "--input", &input][..],
            flags,
        ]
        .concat();
        j.run(args, 1).says(&["enum"]);
        let report = call(
            &j,
            "read",
            &[&["--preflight", "--input", &input], flags].concat(),
            0,
        );
        assert!(!report.err.contains(distinct_tail));
    }
    j.finish();
}

#[test]
fn context_set_names_the_add_command_and_counts_removed_credentials() {
    let mut j = Journey::new("set context for a source with one nested credential", 0);
    j.protect(&["private-user", "private-password"]);
    let args = ["context", "set", DOC, "kiln", "-"];
    j.input(&args, Some("{}"), 2).says(&[
        "it has no sources",
        &format!("ob source add {DOC} kiln --from <description>"),
    ]);
    let mut spec = api(
        "3.1.2",
        "https://kiln.example.test",
        json!({"/read":{"get":empty("read")}}),
    );
    spec["components"] = json!({"securitySchemes":{"basic":{"type":"http","scheme":"basic"}}});
    spec["security"] = json!([{"basic":[]}]);
    add(&j, &spec);
    j.input(
        &args,
        Some(r#"{"server":{"baseUrl":"https://other.example.test"},"credentials":{"https://kiln.example.test":{"basic":{"username":"private-user","password":"private-password"}}}}"#),
        0,
    );
    for args in [&[&args[..], &["--dry-run"]].concat()[..], &args[..]] {
        let removed = j.input(args, Some("{}"), 0);
        removed.says(&[
            "removed 1 credential: /credentials/https:~1~1kiln.example.test/basic",
            "removed 1 member: server",
        ]);
        for nested in ["/password", "/username", "/server/baseUrl"] {
            assert!(!removed.err.contains(nested));
        }
    }
    j.finish();
}

#[test]
fn selection_explains_why_no_binding_can_be_called() {
    let j = Journey::new("inspect the bindings that cannot be called", 0);
    let spec = api(
        "3.1.2",
        "https://kiln.example.test",
        json!({
            "/read":{"get":empty("read")}, "/other":{"get":empty("other")}
        }),
    );
    add(&j, &spec);
    let mut doc = j.obi();
    doc["bindings"]["read.kiln"]["data"]["input"] = json!("$ +");
    j.file(DOC, doc.to_string());
    let sole = call(&j, "read", &["--frames", "-Fjson"], 2);
    sole.says(&[
        "read has no binding this ob can invoke",
        "read.kiln",
        "embedded expressions are retired. Use native placement or an ordinary operation (OA31-024)",
        &format!("ob source pull {DOC} kiln --check"),
    ]);
    assert_eq!(sole.json()["error"]["code"], "ERR_BINDING_NOT_FOUND");
    let mut mixed = doc.clone();
    mixed["sources"]["unknown"] = json!({"kind":"example.unknown"});
    mixed["bindings"]["second"] = json!({"operation":"read","source":"unknown"});
    j.file(DOC, mixed.to_string());
    let refused = call(&j, "read", &[], 2);
    refused.says(&[
        "read has no binding this ob can invoke",
        "ERR_BINDING_NOT_FOUND",
        "embedded expressions are retired. Use native placement or an ordinary operation (OA31-024)",
        "this ob cannot invoke second, whose kind is example.unknown",
    ]);
    assert!(!refused.err.contains("using binding"));
    doc["bindings"]["second"] = doc["bindings"]["read.kiln"].clone();
    j.file(DOC, doc.to_string());
    for (selector, suffix) in [
        (&[][..], ""),
        (&["--binding", "kiln"][..], " through source kiln"),
    ] {
        let args = [selector, &["--frames", "-Fjson"]].concat();
        let result = call(&j, "read", &args, 2);
        let report: serde_json::Value =
            serde_json::from_str(result.err.lines().last().unwrap()).unwrap();
        assert_eq!(
            report["message"],
            format!("read has no binding this ob can invoke{suffix}")
        );
        assert_eq!(report["code"], "ERR_BINDING_NOT_FOUND");
        assert_eq!(result.json()["error"]["code"], report["code"]);
        assert!(report.get("candidates").is_none());
        for key in ["read.kiln", "second"] {
            assert!(report["details"].as_array().unwrap().iter().any(|line| {
                let line = line.as_str().unwrap();
                line.contains(key) && line.contains("embedded expressions are retired. Use native placement or an ordinary operation (OA31-024)")
            }));
        }
        result.says(&[&format!("ob source pull {DOC} kiln --check")]);
    }
    let wrong = call(&j, "read", &["--binding", "other.kiln"], 2);
    wrong.says(&[&format!("ob validate {DOC} --kinds")]);
    assert!(!wrong.err.contains("ob kind "));

    doc["sources"]["unknown"] = json!({"kind":"example.unknown"});
    for key in ["first.unknown", "second.unknown"] {
        doc["bindings"][key] = json!({"operation":"read", "source":"unknown"});
    }
    j.file(DOC, doc.to_string());
    let through = call(&j, "read", &["--binding", "unknown"], 2);
    through.says(&[
        "read has no binding this ob can invoke through source unknown",
        "this ob cannot invoke first.unknown, whose kind is example.unknown",
        "this ob cannot invoke second.unknown, whose kind is example.unknown",
        "ob kind shows the kinds this ob supports",
    ]);
    doc["bindings"]["read.kiln"]["data"]["input"] = json!({});
    j.file(DOC, doc.to_string());
    let through = call(
        &j,
        "read",
        &["--binding", "unknown", "--context", "@private", "-Fjson"],
        2,
    );
    let report: serde_json::Value =
        serde_json::from_str(through.err.lines().last().unwrap()).unwrap();
    assert_eq!(report["candidates"], json!(["read.kiln"]));
    through.says(&["--binding read.kiln --no-input -F json"]);
    assert!(!through.err.contains("@private"));
    j.finish();
}

#[test]
#[ignore = "requires loopback to check which ordered binding makes the call"]
fn ordered_bindings_skip_unusable_candidates_before_dispatch() {
    let j = Journey::new("select the first callable named binding", 1);
    let service = &j.servers[0];
    let spec = api(
        "3.1.0",
        &service.url,
        json!({"/read":{"get":empty("read")},"/second":{"get":empty("second")}}),
    );
    add(&j, &spec);
    let mut doc = j.obi();
    doc["sources"]["unknown"] = json!({"kind":"example.unknown"});
    doc["bindings"]["foreign"] = json!({"operation":"read","source":"unknown"});
    doc["bindings"]["unusable"] = doc["bindings"]["read.kiln"].clone();
    doc["bindings"]["unusable"]["data"]["input"] = json!("$ +");
    doc["bindings"]["backup"] = doc["bindings"]["second.kiln"].clone();
    doc["bindings"]["backup"]["operation"] = json!("read");
    doc["bindings"]["read.kiln"]["data"]["input"] = json!({});
    j.file(DOC, doc.to_string());

    let flags = [
        "--binding",
        "foreign",
        "--binding",
        "unusable",
        "--binding",
        "read.kiln",
        "--binding",
        "backup",
    ];
    for status in [204, 500] {
        service.expect(Wire::new("GET", "/read", "*/*"), Reply::new(status, ""));
        let result = call(&j, "read", &flags, if status == 204 { 0 } else { 1 });
        result.says(&[
            "using binding read.kiln",
            "foreign, whose kind is example.unknown",
            "binding unusable's data does not satisfy its kind's schema: The binding data is not valid: embedded expressions are retired. Use native placement or an ordinary operation",
            r#"Correct binding data at "/input"."#,
        ]);
        assert!(result.err.find("foreign").unwrap() < result.err.find("unusable").unwrap());
    }
    service.expect(Wire::new("GET", "/second", "*/*"), Reply::new(204, ""));
    call(
        &j,
        "read",
        &["--binding", "backup", "--binding", "read.kiln"],
        0,
    );
    // Both callable native bindings participate in selection.
    let choice = call(&j, "read", &["--preflight", "-Fjson"], 3);
    let report: serde_json::Value =
        serde_json::from_str(choice.err.lines().last().unwrap()).unwrap();
    assert_eq!(
        report["candidates"],
        json!(["backup", "read.kiln"]),
        "{report}"
    );
    let forecast = call(&j, "read", &[&flags[..], &["--preflight"]].concat(), 0);
    assert_eq!(forecast.json()["binding"], "read.kiln");
    for selector in [&flags[..4], &flags[2..4]] {
        let failed = call(&j, "read", &[selector, &["--frames", "-Fjson"]].concat(), 2);
        assert_eq!(failed.json()["error"]["code"], "ERR_BINDING_NOT_FOUND");
        assert!(failed.json().get("binding").is_none());
        failed.says(&["unusable", "embedded expressions are retired. Use native placement or an ordinary operation (OA31-024)"]);
        assert_eq!(failed.err.contains("example.unknown"), selector.len() == 4);
    }
    j.finish();
}

#[test]
fn malformed_inline_input_and_usage_end_in_error_frames() {
    let j = Journey::new("read terminal frames for failures before dispatch", 0);
    add(
        &j,
        &api(
            "3.1.2",
            "https://kiln.example.test",
            json!({"/read":{"get":empty("read")}}),
        ),
    );
    for (args, code) in [
        (&["--input", "{\"bad\":}"][..], "ERR_INPUT_UNREADABLE"),
        (&["--timeout", "zero"][..], "ERR_USAGE"),
        (&["--unknown"][..], "ERR_USAGE"),
    ] {
        let result = call(&j, "read", &[args, &["--frames", "-Fjson"]].concat(), 2);
        let stderr: serde_json::Value =
            serde_json::from_str(result.err.lines().last().unwrap()).unwrap();
        assert_eq!(result.json()["error"]["code"], code);
        assert_eq!(stderr["code"], code);
    }
    j.finish();
}

#[test]
#[ignore = "requires terminal consent and a loopback response before storage fails"]
fn a_store_error_after_completion_does_not_print_an_error_frame() {
    let j = Journey::new(
        "fail to save a consented answer after a no-output completion",
        1,
    );
    let service = &j.servers[0];
    let mut spec = api(
        "3.1.0",
        &service.url,
        json!({"/read":{"get":empty("read")}}),
    );
    spec["components"] =
        json!({"securitySchemes":{"tag":{"type":"apiKey","in":"header","name":"X-Kiln-Key"}}});
    spec["security"] = json!([{"tag":[]}]);
    add(&j, &spec);

    j.input(&["context", "set", DOC, "kiln", "-"], Some("{}"), 0);
    let contexts = j.path("config/contexts");
    service.expect(
        Wire::new("GET", "/read", "*/*").field("x-kiln-key", "journey-test-save"),
        Reply::new(204, "").before_send(move || {
            std::fs::rename(&contexts, contexts.with_extension("previous")).unwrap();
            std::fs::write(contexts, "").unwrap();
        }),
    );
    // The request was sent and answered, so not 2, which says that the call was not sent.
    let result = j.terminal(
        &["invoke", DOC, "read", "--frames", "-Fjson"],
        &[
            ("tag (not echoed):", "journey-test-save"),
            ("once used? [Y/n] ", "y"),
        ],
        1,
    );
    let frames: Vec<serde_json::Value> = result
        .out
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let terminal: Vec<_> = frames
        .iter()
        .filter(|f| matches!(f["kind"].as_str(), Some("complete" | "error")))
        .collect();
    assert_eq!(terminal.len(), 1, "{}", result.out);
    assert_eq!(terminal[0]["kind"], "complete");
    result.says(&[
        "ERR_INVOKE_FAILED",
        "contexts",
        "each attempt asked for no change",
    ]);
    j.finish();
}

#[test]
fn undeclared_credential_scheme_names_are_scoped_to_the_operation_and_origin() {
    const ORIGIN: &str = "https://kiln.example.test";
    const SECRET: &str = "private-credential-value";
    let mut j = Journey::new("explain undeclared credential scheme names", 0);
    j.protect(&[SECRET]);
    let mut other = empty("other");
    other["security"] = json!([{"otherKey":[]}]);
    let mut spec = api(
        "3.1.2",
        ORIGIN,
        json!({
            "/read":{"get":empty("read")}, "/other":{"get":other}
        }),
    );
    spec["security"] = json!([{"bearKey":[]},{"cert":[]}]);
    spec["components"] = json!({"securitySchemes":{
        "bearKey":{"type":"http","scheme":"bearer"},
        "cert":{"type":"mutualTLS"},
        "otherKey":{"type":"apiKey","in":"header","name":"X-Key"},
        "parkedKey":{"type":"http","scheme":"bearer"}
    }});
    add(&j, &spec);
    let typo = "old\u{202e}Key";
    let context = json!({"credentials":{
        (ORIGIN):{(typo):SECRET,"otherKey":SECRET,"parkedKey":SECRET},
        "https://elsewhere.test":{"elsewhereOnly":SECRET}
    }});
    let saved = j.input(
        &["context", "set", DOC, "kiln", "-"],
        Some(&context.to_string()),
        0,
    );
    j.file(
        "explicit.json",
        json!({"credentials":{(ORIGIN):{"fileOnly":SECRET}}}).to_string(),
    );
    for args in [
        vec!["--context", "@explicit.json"],
        vec!["--context", "@explicit.json", "--preflight"],
    ] {
        let explicit = call(&j, "read", &args, 3);
        explicit.says(&[r#"credential scheme names in context for this origin that this operation does not declare: "fileOnly""#]);
        assert!(!explicit.err.contains("stored credential scheme names"));
        assert!(!explicit.err.contains("parkedKey"));
    }
    for args in [vec![], vec!["--preflight"]] {
        let text = call(&j, "read", &args, 3);
        let detail = r#"  stored credential scheme names for this origin that this operation does not declare: "old\u202eKey", "otherKey", "parkedKey""#;
        assert_eq!(
            text.err.lines().filter(|s| *s == detail).count(),
            1,
            "{}",
            text.err
        );
        assert!(!text.err.contains(typo));
        text.says(&["stored credentials to carry forward", "elsewhereOnly"]);
        let mut args = args;
        args.push("-Fjson");
        let machine = call(&j, "read", &args, 3);
        let report: serde_json::Value =
            serde_json::from_str(machine.err.lines().last().unwrap()).unwrap();
        assert_eq!(report["diagnostic"]["kind"], KIND31);
        assert_eq!(
            report["diagnostic"]["credentialSchemes"],
            json!({
                "undeclared":[typo,"otherKey","parkedKey"],"declared":["bearKey","cert"]
            })
        );
        assert!(report.get("credentialSchemes").is_none());
        assert!(
            !machine
                .err
                .contains("stored credential scheme names for this origin")
        );
    }
    for name in [r#""old\u202eKey""#, r#""parkedKey""#, r#""elsewhereOnly""#] {
        assert!(
            saved.err.contains(&format!(
                "warning: no operation of this source declares credential scheme {name}"
            )),
            "{}",
            saved.err
        );
    }
    assert!(!saved.err.contains("otherKey"));
    assert!(!saved.err.contains("cert"));
    assert!(!saved.err.contains(typo));
    let mut unavailable = context.clone();
    unavailable["security"] = json!(["otherKey"]);
    j.input(
        &["context", "set", DOC, "kiln", "-"],
        Some(&unavailable.to_string()),
        0,
    );
    for args in [vec!["-Fjson"], vec!["-Fjson", "--preflight"]] {
        let result = call(&j, "read", &args, 3);
        let report: serde_json::Value =
            serde_json::from_str(result.err.lines().last().unwrap()).unwrap();
        assert_eq!(
            report["diagnostic"]["reason"],
            "openbindings.openapi.missing"
        );
        result.says(&[
            "needs more context",
            "Supply the credentials",
            "stored credentials to carry forward",
        ]);
        let hint = result
            .err
            .lines()
            .find(|line| line.starts_with("hint:"))
            .unwrap();
        assert!(
            hint.contains(&format!(r#""otherKey" for "{ORIGIN}""#)),
            "{hint}"
        );
        if args.contains(&"--preflight") {
            assert_eq!(result.json()["challenge"], report["challenge"]);
        }
        assert!(!result.err.contains("names none"));
    }
    let mut many = json!({});
    for i in 0..13 {
        many[format!("held{i:02}")] = json!(SECRET);
    }
    let long = format!("a{}", "é".repeat(100));
    many[&long] = json!(SECRET);
    let stored = json!({"credentials":{(ORIGIN):many}});
    j.input(
        &["context", "set", DOC, "kiln", "-"],
        Some(&stored.to_string()),
        0,
    );
    let result = call(&j, "read", &[], 3);
    let scheme_line = result
        .err
        .lines()
        .find(|line| line.contains("scheme names for this origin"))
        .unwrap();
    assert!(scheme_line.ends_with(&format!(
        r#""a{}...", "held00", "held01" and 11 more"#,
        "é".repeat(63)
    )));
    assert!(!scheme_line.contains(&long));
    let hint = result
        .err
        .lines()
        .find(|line| line.starts_with("hint:"))
        .unwrap();
    assert!(hint.contains(&format!(r#""held00" for "{ORIGIN}""#)));
    assert!(hint.contains(&format!(r#""held08" for "{ORIGIN}" and 4 more"#)));
    assert!(!hint.contains("held10"));

    let copied = format!("{SECRET}-copy");
    let private_url = "https://url-user:url-password@kiln.example.test/path";
    j.protect(&["url-user", "url-password"]);
    let context = json!({"credentials":{(ORIGIN):{(copied):SECRET,(private_url):"another-value"}}});
    let saved = j.input(
        &["context", "set", DOC, "kiln", "-"],
        Some(&context.to_string()),
        0,
    );
    // The path stays, as in every sentence that names a login, so that two of one
    // host can be told apart.
    saved.says(&[
        r#"credential scheme "<masked>-copy""#,
        r#"credential scheme "https://kiln.example.test/path""#,
    ]);
    let machine = call(&j, "read", &["--preflight", "-Fjson"], 3);
    let report: serde_json::Value =
        serde_json::from_str(machine.err.lines().last().unwrap()).unwrap();
    assert_eq!(
        report["diagnostic"]["credentialSchemes"]["undeclared"],
        json!(["https://kiln.example.test/path", "<masked>-copy"])
    );

    // An unused name at a different origin is irrelevant to this challenge.
    let context = json!({"credentials":{"https://elsewhere.test":{(typo):SECRET}}});
    j.file("other-origin", context.to_string());
    let machine = call(
        &j,
        "read",
        &["--context", "@other-origin", "--preflight", "-Fjson"],
        3,
    );
    let report: serde_json::Value =
        serde_json::from_str(machine.err.lines().last().unwrap()).unwrap();
    assert!(report["diagnostic"].get("credentialSchemes").is_none());
    j.finish();
}

#[test]
#[ignore = "requires a loopback socket for a credentialed call"]
fn a_script_reads_the_last_error_line_and_keeps_the_frame_stream() {
    const SECRET: &str = "private-kiln-key";
    let mut j = Journey::new(
        "decide when to retry from the last line of standard error",
        1,
    );
    j.protect(&[SECRET]);
    let host = &j.servers[0];
    let mut anonymous = empty("anonymous");
    anonymous["security"] = json!([{}, {"key":[]}]);
    let mut spec = api(
        "3.1.2",
        &host.url,
        json!({
            "/read":{"get":empty("read")}, "/anonymous":{"get":anonymous}
        }),
    );
    spec["components"] =
        json!({"securitySchemes":{"key":{"type":"apiKey","in":"header","name":"X-Key"}}});
    spec["components"]["securitySchemes"]["key"]["description"] =
        json!("First paragraph.\n\nSecond paragraph!\tEnd.");
    spec["security"] = json!([{"key":[]}]);
    add(&j, &spec);
    j.file(
        "ctx",
        json!({"credentials":{(&host.url):{"key":SECRET}}}).to_string(),
    );
    #[cfg(unix)]
    for (signal, status) in [("<Ctrl-C>", 130), ("<SIGHUP>", 129)] {
        let cancelled = j.terminal(
            &["invoke", DOC, "read", "-Fjson"],
            &[("key (not echoed):", signal)],
            status,
        );
        cancelled.says(&["First paragraph.\n\n    Second paragraph!\\u0009End."]);
        let report: serde_json::Value =
            serde_json::from_str(cancelled.err.lines().last().unwrap()).unwrap();
        assert_eq!(report["code"], "ERR_CANCELLED");
        assert_eq!(
            report["message"],
            format!(
                "cancelled by {}; the call was not sent",
                if status == 130 { "SIGINT" } else { "SIGHUP" }
            )
        );
        assert_eq!(report["mayHaveTakenEffect"], false);
        assert_eq!(report["diagnostic"], json!({"kind":KIND31,"method":"GET"}));
    }
    let mut relative = spec.clone();
    relative["servers"] = json!([{"url":"/base"}]);
    let mut doc = j.obi();
    doc["sources"]["kiln"]["data"]["document"] = relative;
    j.file("relative.obi.json", doc.to_string());
    let base = j.run(
        &[
            "invoke",
            "relative.obi.json",
            "read",
            "--preflight",
            "-Fjson",
            "--no-input",
        ],
        3,
    );
    let report: serde_json::Value = serde_json::from_str(base.err.lines().last().unwrap()).unwrap();
    assert_eq!(
        report["diagnostic"]["reason"],
        "openbindings.openapi.server-base-url"
    );
    let wire = || Wire::new("GET", "/read", "*/*").field("x-key", SECRET);
    let missing = call(&j, "read", &["--frames", "-Fjson"], 3);
    let report: serde_json::Value =
        serde_json::from_str(missing.err.lines().last().unwrap()).unwrap();
    let frame: serde_json::Value =
        serde_json::from_str(missing.out.lines().last().unwrap()).unwrap();
    assert_eq!(report["challenge"], frame["error"]["data"]);
    assert_eq!(report["diagnostic"]["method"], "GET");
    assert!(report["diagnostic"].get("request").is_none());
    assert!(report.get("method").is_none());
    assert!(report["challenge"]["schema"].is_object());
    assert!(report.get("contextRejected").is_none());
    assert_eq!(
        report["diagnostic"]["reason"],
        "openbindings.openapi.missing"
    );
    for (ctx, reason, lead) in [
        (
            json!({"security":["not-offered"]}),
            "security-not-offered",
            "needs different context",
        ),
        (
            json!({"credentials":{"https://elsewhere.test":{"key":SECRET},"https://another.test":{"key":SECRET},"https://unrelated.test":{"other":SECRET}}}),
            "credential-origin",
            "needs more context",
        ),
    ] {
        j.file("other", ctx.to_string());
        for preflight in [false, true] {
            let mut args = vec!["-Fjson", "--context", "@other"];
            if preflight {
                args.push("--preflight");
            }
            let result = call(&j, "read", &args, 3);
            let report: serde_json::Value =
                serde_json::from_str(result.err.lines().last().unwrap()).unwrap();
            assert_eq!(
                report["diagnostic"]["reason"],
                format!("openbindings.openapi.{reason}")
            );
            assert!(report["message"].as_str().unwrap().contains(lead));
            assert!(report["challenge"].get("reason").is_none());
            if reason == "credential-origin" {
                assert_eq!(
                    report["diagnostic"]["credentialOrigins"],
                    json!([{
                        "scheme":"key","givenFor":["https://another.test","https://elsewhere.test"],"neededFor":host.url
                    }])
                );
                assert!(!report["details"].to_string().contains("elsewhere.test"));
                assert_eq!(
                    report.get("contextRejected"),
                    (!preflight).then_some(&json!(true))
                );
                let args = if preflight {
                    &["--context", "@other", "--preflight"][..]
                } else {
                    &["--context", "@other"][..]
                };
                let text = call(&j, "read", args, 3);
                let line = format!(
                    "  credentials for key are given for https://another.test, https://elsewhere.test. This request needs {}, and credentials apply to one origin",
                    host.url
                );
                assert_eq!(
                    text.err.lines().filter(|s| *s == line).count(),
                    1,
                    "{}",
                    text.err
                );
                assert!(!result.err.contains("credentials apply to one origin"));
            }
        }
    }
    #[cfg(unix)]
    for preflight in [false, true] {
        let mut args = vec!["invoke", DOC, "read", "--context", "@other"];
        if preflight {
            args.push("--preflight");
        }
        let line = format!(
            "  credentials for key are given for https://another.test, https://elsewhere.test. This request needs {}, and credentials apply to one origin",
            host.url
        );
        for (key, code, message) in [
            (
                "<Ctrl-C>",
                130,
                "error: cancelled by SIGINT; the call was not sent",
            ),
            ("<Ctrl-D>", 3, "error: terminal input ended"),
        ] {
            let stopped = j.terminal(&args, &[("key (not echoed):", key)], code);
            let (before, after) = stopped.err.split_once("key (not echoed):").unwrap();
            assert_eq!(
                before.lines().filter(|&s| s == line).count(),
                1,
                "{}",
                stopped.err
            );
            assert!(after.contains(message), "{after}");
            assert!(!after.contains("credentials for key"), "{after}");
        }

        let blanks = [("key (not echoed):", ""), ("key (not echoed):", "")];
        let unmet = j.terminal(&args, &blanks, 3);
        let (asking, error) = unmet.err.split_once("error: ").unwrap();
        assert_eq!(asking.lines().filter(|&s| s == line).count(), 1, "{asking}");
        assert_eq!(error.lines().filter(|&s| s == line).count(), 1, "{error}");

        args.push("-Fjson");
        let cancelled = j.terminal(&args, &[("key (not echoed):", "<Ctrl-C>")], 130);
        let report: serde_json::Value =
            serde_json::from_str(cancelled.err.lines().last().unwrap()).unwrap();
        assert_eq!(report["code"], "ERR_CANCELLED");
        assert_eq!(report["diagnostic"], json!({"kind":KIND31,"method":"GET"}));

        let ended = j.terminal(&args, &[("key (not echoed):", "<Ctrl-D>")], 3);
        let report: serde_json::Value =
            serde_json::from_str(ended.err.lines().last().unwrap()).unwrap();
        assert_eq!(report["code"], "CONTEXT_REQUIRED");
        assert_eq!(report["message"], "terminal input ended");
        assert!(report["challenge"]["schema"].is_object());
        assert_eq!(
            report["diagnostic"]["reason"],
            "openbindings.openapi.credential-origin"
        );
        assert_eq!(
            report["diagnostic"]["credentialOrigins"][0]["neededFor"],
            host.url
        );
        ended.says(&[
            "--no-input --preflight",
            "--context @FILE",
            &format!("ob context set {DOC} kiln -"),
        ]);

        let unmet = j.terminal(&args, &blanks, 3);
        let report: serde_json::Value =
            serde_json::from_str(unmet.err.lines().last().unwrap()).unwrap();
        assert_eq!(report["code"], "CONTEXT_REQUIRED");
        assert_eq!(
            report["diagnostic"]["credentialOrigins"][0]["neededFor"],
            host.url
        );
    }
    let expired = || {
        Reply::new(401, format!("expired {SECRET}"))
            .field("Retry-After", "service-marker")
            .field(
                "WWW-Authenticate",
                format!(r#"Bearer realm="{SECRET}", error="invalid_token", error_description="The access token expired""#),
            )
            .field("Content-Type", "text/plain")
    };
    host.expect(wire(), expired());
    let rejected = call(&j, "read", &["--context", "@ctx", "-Fjson"], 3);
    let error: serde_json::Value =
        serde_json::from_str(rejected.err.lines().last().unwrap()).unwrap();
    assert_eq!(error["code"], "CONTEXT_REQUIRED");
    let d = &error["diagnostic"];
    assert_eq!(d["kind"], KIND31);
    assert_eq!(d["request"], "GET /read");
    assert_eq!(d["method"], "GET");
    assert_eq!(d["origin"], host.url);
    assert_eq!(d["status"], 401);
    assert_eq!(d["schemes"], json!(["key"]));
    let no_service_text = |d: &serde_json::Value, err: &str| {
        for field in [
            "content",
            "mediaType",
            "contentLength",
            "retryAfter",
            "wwwAuthenticate",
            "bearerError",
        ] {
            assert!(d.get(field).is_none(), "{field}: {d}");
        }
        for snippet in [
            "expired ",
            "WWW-Authenticate",
            "sign in",
            "invalid_token",
            "The access token expired",
            "realm=",
            "service-marker",
        ] {
            assert!(!err.contains(snippet), "{snippet}: {err}");
        }
    };
    no_service_text(d, &rejected.err);
    assert_eq!(d["reason"], "openbindings.openapi.rejected");
    assert_eq!(error["contextRejected"], true);
    assert!(error["challenge"]["schema"].is_object());
    assert_eq!(error["mayHaveTakenEffect"], false);

    let anonymous = || Wire::new("GET", "/anonymous", "*/*");
    let challenged = || {
        Reply::new(401, r#"{"detail":"sign in"}"#)
            .field("WWW-Authenticate", r#"Bearer realm="kiln""#)
            .field("Content-Type", JSON)
    };
    host.expect(anonymous(), challenged());
    let challenge = call(&j, "anonymous", &[], 3);
    challenge.says(&[
        "anonymous.kiln needs more context for kiln: The request was not authorized",
        "status 401",
    ]);
    no_service_text(&serde_json::Value::Null, &challenge.err);
    host.expect(anonymous(), challenged());
    let response = call(&j, "anonymous", &["-Fjson"], 3);
    let report: serde_json::Value =
        serde_json::from_str(response.err.lines().last().unwrap()).unwrap();
    assert_eq!(report["diagnostic"]["status"], 401);
    assert_eq!(report["diagnostic"]["origin"], host.url);
    assert_eq!(report["diagnostic"]["request"], "GET /anonymous");
    assert_eq!(
        report["diagnostic"]["reason"],
        "openbindings.openapi.anonymous-unauthorized"
    );
    no_service_text(&report["diagnostic"], &response.err);
    assert!(report.get("contextRejected").is_none());

    j.input(
        &["context", "set", DOC, "kiln", "-"],
        Some(
            &json!({
                "server":{"baseUrl":host.url},
                "security":["key"],
                "credentials":{(&host.url):{"key":SECRET}}
            })
            .to_string(),
        ),
        0,
    );
    host.expect(wire(), expired());
    call(&j, "read", &[], 3).says(&[
        "Carry forward",
        r#""server""#,
        r#""credentials""#,
        r#""security""#,
    ]);
    #[cfg(unix)]
    {
        host.expect(wire(), expired());
        let cancelled = j.terminal(
            &["invoke", DOC, "read", "-Fjson"],
            &[("key (not echoed):", "<Ctrl-C>")],
            130,
        );
        host.expect(wire(), expired());
        j.terminal(
            &["invoke", DOC, "read"],
            &[("key (not echoed):", "<Ctrl-D>")],
            3,
        )
        .says(&["terminal input ended", "--context @FILE", "ob context set"]);
        cancelled.says(&["answering 401"]);
        let report: serde_json::Value =
            serde_json::from_str(cancelled.err.lines().last().unwrap()).unwrap();
        assert_eq!(
            report["message"],
            "cancelled by SIGINT; each attempt asked for no change or was rejected"
        );
        assert_eq!(report["mayHaveTakenEffect"], false);
        assert_eq!(report["diagnostic"]["status"], 401);
        no_service_text(&report["diagnostic"], &cancelled.err);
    }

    host.expect(wire(), Reply::disconnect());
    let dropped = call(&j, "read", &["--context", "@ctx", "-Fjson"], 1);
    dropped.says(&[
        "no usable response arrived",
        "The request asked for no change and can be sent again.",
    ]);
    let error: serde_json::Value =
        serde_json::from_str(dropped.err.lines().last().unwrap()).unwrap();
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .contains("got no response: connection closed before a response was received")
    );
    assert_eq!(
        error["diagnostic"]["clientCause"]["reason"],
        "connection-closed"
    );
    assert_eq!(error["mayHaveTakenEffect"], false);
    assert!(!dropped.err.contains("may have taken effect"));

    // The companion also uses its generic dispatch label when it cannot parse the headers.
    let mut excessive = Reply::new(200, "{}");
    for _ in 0..257 {
        excessive = excessive.field("X-Count", "1");
    }
    host.expect(wire(), excessive);
    let failed = call(&j, "read", &["--context", "@ctx", "-Fjson"], 1);
    let error: serde_json::Value =
        serde_json::from_str(failed.err.lines().last().unwrap()).unwrap();
    assert_eq!(
        error["diagnostic"]["clientCause"]["reason"],
        "request-dispatch-failed"
    );

    host.expect(wire(), Reply::new(200, "{}").advertised_length(20));
    let cut = call(&j, "read", &["--context", "@ctx", "-Fjson"], 1);
    cut.says(&[
        "the status arrived, but the connection closed before the whole body arrived.",
        "The request asked for no change and can be sent again.",
    ]);
    assert!(!cut.err.contains("may have taken effect"));
    let error: serde_json::Value = serde_json::from_str(cut.err.lines().last().unwrap()).unwrap();
    assert_eq!(
        error["diagnostic"]["clientCause"]["reason"],
        "response-body-incomplete"
    );

    let content = format!("{}{}", "x".repeat(1020), SECRET);
    let mut text_frames = String::new();
    for args in [
        vec![],
        vec!["--frames"],
        vec!["-Fjson"],
        vec!["--frames", "-Fjson"],
    ] {
        host.expect(
            Wire::new("GET", "/read", "*/*").field("x-key", SECRET),
            Reply::new(503, content.as_bytes()).field("Retry-After", "120"),
        );
        let result = call(&j, "read", &[&["--context", "@ctx"][..], &args].concat(), 1);
        if !args.contains(&"-Fjson") {
            result.says(&["status 503, Retry-After: 120", "<masked>"]);
        } else {
            let report: serde_json::Value =
                serde_json::from_str(result.err.lines().last().unwrap()).unwrap();
            assert_eq!(report["formatVersion"], 1);
            assert_eq!(report["code"], "openbindings.openapi.status");
            assert_eq!(report["binding"], "read.kiln");
            assert_eq!(report["source"], "kiln");
            assert!(report.get("status").is_none());
            let d = &report["diagnostic"];
            assert_eq!(d["kind"], KIND31);
            assert_eq!(d["request"], "GET /read");
            assert_eq!(d["origin"], host.url);
            assert_eq!(d["status"], 503);
            assert_eq!(d["retryAfter"], "120");
            assert!(d.get("mediaType").is_none());
            assert_eq!(d["content"], format!("{}<masked>", "x".repeat(1020)));
            assert_eq!(d["contentLength"], content.len());
        }
        if args.contains(&"--frames") {
            let frames: Vec<serde_json::Value> = result
                .out
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect();
            assert_eq!(frames[0]["binding"], "read.kiln");
            assert_eq!(
                frames.last().unwrap()["error"],
                json!({"code":"openbindings.openapi.status"})
            );
            if args.contains(&"-Fjson") {
                assert_eq!(result.out, text_frames);
            } else {
                text_frames = result.out;
            }
        } else {
            assert!(result.out.is_empty());
        }
    }
    host.expect(
        Wire::new("GET", "/read", "*/*").field("x-key", SECRET),
        Reply::new(503, "first\u{2028}last".as_bytes())
            .field("Retry-After", SECRET)
            .field("Content-Type", "text/plain"),
    );
    let result = call(&j, "read", &["--context", "@ctx", "-Fjson"], 1);
    assert!(!result.err.contains('\u{2028}'));
    let report: serde_json::Value =
        serde_json::from_str(result.err.lines().last().unwrap()).unwrap();
    assert_eq!(report["diagnostic"]["retryAfter"], "<masked>");
    assert_eq!(report["diagnostic"]["mediaType"], "text/plain");
    assert_eq!(report["diagnostic"]["content"], "first\u{2028}last");

    host.expect(wire(), Reply::new(307, "redirect without a location"));
    let result = call(&j, "read", &["--context", "@ctx", "-Fjson"], 1);
    let report: serde_json::Value =
        serde_json::from_str(result.err.lines().last().unwrap()).unwrap();
    assert_eq!(report["diagnostic"]["status"], 307);
    assert_eq!(report["mayHaveTakenEffect"], false);

    // An unused loopback port exercises the native client and ob's reachability decision.
    let offline = "http://127.0.0.1:9";
    let mut doc = j.obi();
    doc["sources"]["kiln"]["data"]["document"]["servers"] = json!([{"url":offline}]);
    doc["sources"]["kiln"]["data"]["document"]["security"] = json!([]);
    j.file(DOC, doc.to_string());
    // The stored server still overrides the description. The new anonymous
    // operation must send no key there, despite the stored security choice.
    host.expect(Wire::new("GET", "/read", "*/*"), Reply::new(204, ""));
    call(&j, "read", &[], 0).says(&[
        "the security choice stored for source kiln",
        "this operation does not offer it",
    ]);
    // Exercise the description's unreachable server without that override.
    j.run(&["context", "remove", DOC, "kiln"], 0);
    let result = call(&j, "read", &["--timeout", "3s", "-Fjson"], 2);
    let report: serde_json::Value =
        serde_json::from_str(result.err.lines().last().unwrap()).unwrap();
    assert_eq!(report["mayHaveTakenEffect"], false);
    result.says(&[&format!("ob context set {DOC} kiln -")]);
    assert!(!result.err.contains("--operation"));
    assert_eq!(report["diagnostic"]["origin"], offline);
    assert_eq!(report["diagnostic"]["clientCause"]["code"], "NotSent");
    assert_eq!(
        report["diagnostic"]["clientCause"]["reason"],
        "connection-refused"
    );
    assert!(
        report["message"]
            .as_str()
            .unwrap()
            .contains("connection refused")
    );
    let override_context = json!({"server":{"baseUrl":offline}}).to_string();
    j.file("destination.json", &override_context);
    call(&j, "read", &["--context", "@destination.json"], 2)
        .says(&["context member /server/baseUrl in --context"]);
    j.input(
        &["context", "set", DOC, "kiln", "-"],
        Some(&override_context),
        0,
    );
    call(&j, "read", &[], 2).says(&[
        "context member /server/baseUrl in the store",
        &format!("ob context list {DOC} kiln shows what is stored"),
    ]);
    j.finish();
}

#[test]
#[ignore = "requires a loopback socket for adapter and native diagnostics"]
fn mask_sent_values_where_diagnostics_can_echo_them() {
    let j = Journey::new("keep fixed redirect wording and mask echoes", 1);
    let host = &j.servers[0];
    let mut read = empty("read");
    read["parameters"] = json!([{"in":"query","name":"to","schema":{"type":"string"}}]);
    let mut spec = api("3.1.2", &host.url, json!({"/r":{"get":read}}));
    spec["components"] =
        json!({"securitySchemes":{"k":{"type":"apiKey","in":"header","name":"X-Key"}}});
    spec["security"] = json!([{"k":[]}]);
    add(&j, &spec);
    for (value, location, key, expected) in [
        (
            "userinfo",
            "http://name@example.test",
            "fixture-key",
            "Location contains userinfo",
        ),
        (
            "backslash",
            r"http://example.test/a\b",
            "fixture-key",
            "Location contains a backslash",
        ),
        (
            "echoscheme",
            "echoscheme://example.test",
            "fixture-key",
            "Location uses the <masked> scheme",
        ),
        // From here on only the masking of credentials can hide the key.
        (
            "ordinary",
            "http://name@userinfo.test",
            "userinfo",
            "Location contains userinfo",
        ),
        (
            "ordinary",
            "scheme://example.test",
            "scheme",
            "Location uses the <masked> scheme",
        ),
        (
            "ordinary",
            "http://name@example.test",
            "answered",
            "answered with status 302",
        ),
    ] {
        j.file(
            "ctx",
            json!({"credentials":{(&host.url):{"k":key}}}).to_string(),
        );
        host.expect(
            Wire::new("GET", format!("/r?to={value}"), "*/*").field("x-key", key),
            Reply::new(302, format!("{value} {key}"))
                .field("Location", location)
                .field("Retry-After", key),
        );
        let report = call(
            &j,
            "read",
            &[
                "--context",
                "@ctx",
                "--input",
                &json!({"to":value}).to_string(),
                "-Fjson",
            ],
            1,
        );
        report.says(&[expected, "GET /r?to=<masked>"]);
        // A credential that is a word of a fixed sentence shows there, once, and
        // nowhere else.
        let fixed = usize::from(expected.contains(key));
        assert_eq!(report.err.matches(key).count(), fixed, "{}", report.err);
        assert!(!report.err.contains("echoscheme"), "{}", report.err);
        let error: serde_json::Value =
            serde_json::from_str(report.err.lines().last().unwrap()).unwrap();
        assert_eq!(error["diagnostic"]["content"], "<masked> <masked>");
        assert_eq!(error["diagnostic"]["retryAfter"], "<masked>");
    }
    let value = "connection";
    host.expect(
        Wire::new("GET", "/r?to=connection", "*/*").field("x-key", "answered"),
        Reply::disconnect(),
    );
    call(
        &j,
        "read",
        &[
            "--context",
            "@ctx",
            "--input",
            &json!({"to":value}).to_string(),
        ],
        1,
    )
    .says(&["connection closed before a response was received"]);
    j.finish();
}

#[test]
#[ignore = "requires a loopback socket for request and response diagnostics"]
fn request_origins_and_client_wording_survive_matching_query_values() {
    let j = Journey::new("report the request origin and the transport cause", 1);
    let host = &j.servers[0];
    let mut read = empty("read");
    read["parameters"] = json!([{"in":"query","name":"to","schema":{"type":"string"}}]);
    add(&j, &api("3.1.2", &host.url, json!({"/r":{"get":read}})));

    for args in [&[][..], &["-Fjson"][..]] {
        host.expect(
            Wire::new("GET", "/r?to=127.0.0.1", "*/*"),
            Reply::new(500, "127.0.0.1"),
        );
        let mut options = vec!["--input", r#"{"to":"127.0.0.1"}"#];
        options.extend(args);
        let result = call(&j, "read", &options, 1);
        result.says(&[
            &format!("{} answered with status 500", host.url),
            "GET /r?to=<masked>",
        ]);
        if !args.is_empty() {
            let error: serde_json::Value =
                serde_json::from_str(result.err.lines().last().unwrap()).unwrap();
            assert_eq!(error["diagnostic"]["origin"], host.url);
            assert_eq!(error["diagnostic"]["content"], "<masked>");
        }
    }

    host.expect(
        Wire::new("GET", "/r?to=transport", "*/*"),
        Reply::disconnect(),
    );
    let result = call(
        &j,
        "read",
        &["--input", r#"{"to":"transport"}"#, "-Fjson"],
        1,
    );
    let error: serde_json::Value =
        serde_json::from_str(result.err.lines().last().unwrap()).unwrap();
    assert_eq!(
        error["diagnostic"]["clientCause"]["message"],
        "the HTTP transport failed"
    );
    assert_eq!(
        error["diagnostic"]["remedy"],
        json!({"kind":"retry","target":"the request"}),
    );
    result.says(&[
        "The connection closed before a response was received. You may send the request again.",
    ]);
    j.finish();
}

#[test]
#[ignore = "requires a loopback socket for request negotiation"]
fn a_406_keeps_negotiation_defaults_that_match_a_query_value() {
    let j = Journey::new("show negotiation defaults echoed by a query value", 1);
    let host = &j.servers[0];
    let mut read = output("read", JSON, json!({}));
    read["parameters"] = json!([
        {"in":"query","name":"to","schema":{"type":"string"}},
        {"in":"header","name":"Accept-Encoding","schema":{"type":"string"}}
    ]);
    add(&j, &api("3.1.2", &host.url, json!({"/r":{"get":read}})));
    for (value, target) in [
        (JSON, "/r?to=application%2Fjson"),
        ("gzip, identity", "/r?to=gzip%2C%20identity"),
    ] {
        let input = json!({"to":value});
        host.expect(
            Wire::new("GET", target, JSON).field("accept-encoding", "gzip, identity"),
            Reply::new(406, ""),
        );
        let result = call(&j, "read", &["--input", &input.to_string(), "-Fjson"], 1);
        let error: serde_json::Value =
            serde_json::from_str(result.err.lines().last().unwrap()).unwrap();
        assert_eq!(error["diagnostic"]["sentAccept"], JSON);
        assert_eq!(error["diagnostic"]["sentAcceptEncoding"], "gzip, identity");
    }
    j.finish();
}

#[test]
#[ignore = "requires a loopback socket for a mapped 406"]
fn a_mapped_406_reports_the_negotiation_fields_on_success() {
    let j = Journey::new("read a 406 mapped by the binding", 2);
    let host = &j.servers[0];
    add(
        &j,
        &api(
            "3.1.2",
            &host.url,
            json!({"/r":{"get":output("read", JSON, json!({}))}}),
        ),
    );
    let mut doc = j.obi();
    doc["bindings"]["read.kiln"]["data"]["failure"] = json!(["406"]);
    j.file(DOC, doc.to_string());
    let other = &j.servers[1];
    for redirected in [false, true] {
        for args in [&[][..], &["-Fjson"][..]] {
            let (server, path) = if redirected {
                host.expect(
                    Wire::new("GET", "/r", JSON),
                    Reply::new(302, "").field("Location", format!("{}/final", other.url)),
                );
                (other, "/final")
            } else {
                (host, "/r")
            };
            server.expect(
                Wire::new("GET", path, JSON).field("accept-encoding", "gzip, identity"),
                Reply::new(406, ""),
            );
            let result = call(&j, "read", args, 0);
            assert!(result.out.is_empty());
            if args.is_empty() {
                let negotiation =
                    "request sent Accept: application/json, Accept-Encoding: gzip, identity";
                let mut lines = result.err.lines().rev();
                assert_eq!(lines.next(), Some(negotiation), "{}", result.err);
                if redirected {
                    assert_eq!(
                        lines.next().unwrap(),
                        format!(
                            "content from {}, where a redirect from {} led",
                            other.url, host.url
                        )
                    );
                }
            } else {
                let note: serde_json::Value =
                    serde_json::from_str(result.err.lines().last().unwrap()).unwrap();
                assert_eq!(note["diagnostic"]["sentAccept"], JSON);
                assert_eq!(note["diagnostic"]["sentAcceptEncoding"], "gzip, identity");
            }
        }
    }
    j.finish();
}

#[test]
#[ignore = "requires a loopback socket for a relative server URL"]
fn a_failure_shows_the_resolved_request_path_and_masks_sent_values() {
    let mut j = Journey::new("read the doubled path of a scheme-less server URL", 1);
    const LABEL: &str = "ledger-filter-sample";
    j.protect(&[LABEL]);
    let host = &j.servers[0];
    let mut read = empty("items");
    read["parameters"] = json!([
        {"in":"query","name":"page","schema":{"type":"string"}},
        {"in":"query","name":"label","schema":{"type":"string"}}
    ]);
    let spec = api(
        "3.1.2",
        "api.artic.edu/api/v1",
        json!({"/items":{"get":read}}),
    );
    j.file("art.json", spec.to_string());
    j.run(
        &[
            "source",
            "add",
            DOC,
            "kiln",
            "--from",
            "art.json",
            "--location",
            &format!("{}/api/v1/openapi.json", host.url),
            "--pull",
        ],
        0,
    );
    let path = "/api/v1/api.artic.edu/api/v1/items";
    // A value that the status holds too does not make ob say the status twice.
    for page in ["7", "4"] {
        host.expect(
            Wire::new("GET", format!("{path}?page={page}&label={LABEL}"), "*/*"),
            Reply::new(404, "unknown path"),
        );
        let report = call(
            &j,
            "items",
            &[
                "--frames",
                "--input",
                &json!({"page":page, "label":LABEL}).to_string(),
            ],
            1,
        );
        assert!(
            report.err.contains(&format!(
                "GET {path}?page=<masked>&label=<masked>: {} answered with status 404, so the call did not succeed (OA31-117)",
                host.url
            )),
            "{}",
            report.err
        );
        assert!(
            !report.err.contains("The server answered"),
            "{}",
            report.err
        );
        assert!(!report.out.contains(path));
    }
    j.finish();
}

#[test]
#[ignore = "requires a loopback socket for HTTP responses"]
fn respond_to_a_call() {
    let mut j = Journey::new(
        "read status, limits and failures as an unattended caller",
        1,
    );
    const MARK: &str = "ledger-filter-sample";
    j.protect(&[MARK]);
    let service = &j.servers[0];
    let schema = json!({"anyOf":[{"type":"object","required":["level"],"properties":{"level":{"type":"integer"}}},{"type":"null"}]});
    let mut read = output("read", JSON, schema);
    read["parameters"] = json!([
        {"in":"header","name":"X-Filter","schema":{"type":"string"}},
        {"in":"query","name":"label","schema":{"type":"string"}}
    ]);
    let spec = api(
        "3.1.2",
        &service.url,
        json!({"/kiln":{"get":read},"/export":{"get":output("export","text/plain",json!({"type":"string"}))},"/silent":{"head":empty("head")}}),
    );
    add(&j, &spec);
    validate(&j);
    let get = || Wire::new("GET", "/kiln", JSON);
    for (status, message) in [
        (403, "kiln door closed"),
        (404, "missing firing"),
        (429, "queue full"),
        (503, "temporarily offline"),
    ] {
        let mut reply = Reply::new(
            status,
            format!("{message} {MARK} {} END-OF-EXCERPT", "p".repeat(1200)),
        )
        .field("Content-Type", "text/plain");
        if status == 429 {
            reply = reply.field("Retry-After", "17");
        }
        service.expect(get().field("x-filter", MARK), reply);
        let report = call(
            &j,
            "read",
            &["--input", &json!({"X-Filter":MARK}).to_string(), "--frames"],
            1,
        );
        assert!(
            report.err.contains(&format!("status {status}")) && report.err.contains(message),
            "{}",
            report.err
        );
        assert!(!report.err.contains("may have taken effect"));
        assert!(!report.err.contains("END-OF-EXCERPT") && !report.out.contains(message));
        let frames: Vec<serde_json::Value> = report
            .out
            .lines()
            .map(|s| serde_json::from_str(s).unwrap())
            .collect();
        assert_eq!(frames[0]["binding"], "read.kiln");
        assert_eq!(
            frames.last().unwrap()["error"]["code"],
            "openbindings.openapi.status"
        );
        if status == 429 {
            report.says(&["Retry-After", "17"]);
        }
    }
    service.expect(get(), json_reply(&json!({"level":"undisclosed-value"})));
    let unforeseen = call(&j, "read", &[], 0);
    assert!(!unforeseen.err.contains("warning:"));
    j.run(
        &[
            "validate",
            DOC,
            "--operation",
            "read",
            "--output",
            &unforeseen.out,
        ],
        1,
    )
    .says(&["/level"]);
    assert_eq!(unforeseen.json(), json!({"level":"undisclosed-value"}));
    service.expect(Wire::new("HEAD", "/silent", "*/*"), Reply::new(204, ""));
    assert!(call(&j, "head", &[], 0).out.is_empty());
    let text = || Wire::new("GET", "/export", "text/plain");
    service.expect(
        text(),
        Reply::new(200, "").field("Content-Type", "text/plain"),
    );
    let empty = call(&j, "export", &[], 0);
    assert_eq!(empty.json(), json!(""));
    let big = "a".repeat(4 * 1024 * 1024 + 1);
    service.expect(
        text(),
        Reply::new(200, big.as_bytes()).field("Content-Type", "text/plain"),
    );
    assert_eq!(call(&j, "export", &[], 0).json(), big);
    service.expect(
        text(),
        Reply::new(200, vec![b'a'; 32 * 1024 * 1024 + 1]).field("Content-Type", "text/plain"),
    );
    call(&j, "export", &[], 1).says(&["32 MiB"]);
    let input = json!({"label":MARK}).to_string();
    let mut doc = j.obi();
    doc["bindings"]["unsupported"] = doc["bindings"]["read.kiln"].clone();
    doc["bindings"]["unsupported"]["data"]["input"] = json!("$ +");
    j.file(DOC, doc.to_string());
    let selection = "using binding read.kiln; binding unsupported's data does not satisfy its kind's schema: The binding data is not valid: embedded expressions are retired. Use native placement or an ordinary operation";
    let preflight = call(&j, "read", &["--preflight"], 0);
    preflight.says(&[selection]);
    service.expect(get(), json_reply(&json!({"level":1})));
    let used = call(&j, "read", &[], 0);
    assert_eq!(used.json(), json!({"level":1}));
    used.says(&[selection]);
    {
        let choice = call(&j, "read", &["--binding", "kiln", "--frames", "-Fjson"], 3);
        choice.says(&[
            "1 binding this ob can invoke",
            "select it with --binding",
            "unsupported",
            "embedded expressions are retired. Use native placement or an ordinary operation (OA31-024)",
        ]);
        choice.says(&["this ob can invoke through source kiln"]);
        let report: serde_json::Value =
            serde_json::from_str(choice.err.lines().last().unwrap()).unwrap();
        assert_eq!(report["candidates"], json!(["read.kiln"]));
        assert_eq!(
            choice.json()["error"]["data"]["candidates"],
            report["candidates"]
        );
        assert!(!choice.err.contains("--binding unsupported"));
    }
    let other = call(&j, "read", &["--binding", "head.kiln", "-Fjson"], 2);
    other.says(&[
        "embedded expressions are retired. Use native placement or an ordinary operation (OA31-024)",
        "--binding read.kiln",
    ]);
    assert!(!other.err.contains("--binding unsupported"));
    doc["bindings"]["fallback"] = doc["bindings"]["read.kiln"].clone();
    j.file(DOC, doc.to_string());
    service.expect(
        Wire::new("GET", format!("/kiln?label={MARK}"), JSON),
        json_reply(&json!(null)).delayed(Duration::from_secs(2)),
    );
    let timed = call(
        &j,
        "read",
        &[
            "--binding",
            "read.kiln",
            "--timeout",
            "1s",
            "--input",
            &input,
            "-Fjson",
        ],
        1,
    );
    timed.says(&["deadline", "GET /kiln?label=<masked>"]);
    let error: serde_json::Value = serde_json::from_str(timed.err.lines().last().unwrap()).unwrap();
    assert_eq!(error["diagnostic"]["kind"], KIND31);
    assert_eq!(error["diagnostic"]["origin"], service.url);
    assert_eq!(error["diagnostic"]["request"], "GET /kiln?label=<masked>");
    assert_eq!(error["mayHaveTakenEffect"], false);
    assert!(!timed.err.contains("may have taken effect"));
    assert_eq!(error["candidates"], json!(["fallback"]));
    timed.says(&[
        "--binding fallback",
        "embedded expressions are retired. Use native placement or an ordinary operation (OA31-024)",
    ]);
    timed.says(&[
        "; each attempt asked for no change or was rejected",
        "a longer --timeout",
        "The request asked for no change and can be sent again.",
    ]);
    j.finish();
}

#[test]
#[ignore = "requires a loopback socket for a dropped request"]
fn a_dropped_safe_request_offers_the_other_binding() {
    let j = Journey::new("choose another binding after a dropped request", 1);
    let host = &j.servers[0];
    add(
        &j,
        &api("3.1.1", &host.url, json!({"/read":{"get":empty("read")}})),
    );
    let mut doc = j.obi();
    doc["bindings"]["fallback"] = doc["bindings"]["read.kiln"].clone();
    j.file(DOC, doc.to_string());
    for (reply, candidates) in [
        (Reply::disconnect(), json!(["fallback"])),
        (Reply::new(503, ""), json!(null)),
    ] {
        host.expect(Wire::new("GET", "/read", "*/*"), reply);
        let result = call(&j, "read", &["--binding", "read.kiln", "-Fjson"], 1);
        let report: serde_json::Value =
            serde_json::from_str(result.err.lines().last().unwrap()).unwrap();
        assert_eq!(report["mayHaveTakenEffect"], false);
        assert_eq!(report["candidates"], candidates);
        if !candidates.is_null() {
            result.says(&["no usable response arrived", "--binding fallback"]);
        }
    }
    j.finish();
}

#[test]
#[ignore = "waits for the binding's own request limit on loopback"]
fn a_binding_timeout_offers_another_binding_without_a_call_deadline() {
    let j = Journey::new("choose another binding after the request limit", 1);
    let host = &j.servers[0];
    add(
        &j,
        &api("3.1.1", &host.url, json!({"/read":{"get":empty("read")}})),
    );
    let mut doc = j.obi();
    doc["bindings"]["fallback"] = doc["bindings"]["read.kiln"].clone();
    j.file(DOC, doc.to_string());
    host.expect(
        Wire::new("GET", "/read", "*/*"),
        Reply::new(204, "").delayed(Duration::from_secs(32)),
    );
    let timed = call(&j, "read", &["--binding", "read.kiln", "-Fjson"], 1);
    let report: serde_json::Value =
        serde_json::from_str(timed.err.lines().last().unwrap()).unwrap();
    assert_eq!(report["mayHaveTakenEffect"], false);
    assert_eq!(report["candidates"], json!(["fallback"]));
    timed.says(&["ob's limit on waiting for a", "--binding fallback"]);
    j.finish();
}

/// ob waits for a response that has begun, for as long as --timeout allows.
#[test]
#[ignore = "waits longer than ob does for a response"]
fn a_response_that_has_begun_can_take_longer_than_the_limit() {
    let j = Journey::new("read a response that is slow to end", 1);
    let host = &j.servers[0];
    let read = output("read", JSON, json!({}));
    add(&j, &api("3.1.1", &host.url, json!({"/read":{"get":read}})));
    for (seconds, flags, code) in [(32, &[][..], 0), (3, &["--timeout", "1s"], 1)] {
        host.expect(
            Wire::new("GET", "/read", JSON),
            json_reply(&json!("done")).body_delayed(Duration::from_secs(seconds)),
        );
        let report = call(&j, "read", flags, code);
        assert_eq!(report.out, ["\"done\"\n", ""][usize::from(code != 0)]);
    }
    j.finish();
}

#[test]
#[ignore = "requires a loopback socket for uncertain requests"]
fn repeat_advice_follows_the_request_method() {
    let j = Journey::new("explain repeating an uncertain call", 1);
    let host = &j.servers[0];
    let methods = ["put", "delete", "post", "patch"];
    let paths: serde_json::Map<_, _> = methods
        .iter()
        .map(|m| (format!("/{m}"), json!({(*m):empty(m)})))
        .collect();
    add(&j, &api("3.1.1", &host.url, paths.into()));
    for method in methods {
        for reply in [
            Reply::disconnect(),
            Reply::new(200, "x").advertised_length(12),
            Reply::new(200, "bad").field("Content-Encoding", "gzip"),
        ] {
            host.expect(
                Wire::new(method.to_uppercase().as_str(), format!("/{method}"), "*/*"),
                reply,
            );
            let result = call(&j, method, &[], 1);
            result.says(&["may have taken effect"]);
            if matches!(method, "put" | "delete") {
                result.says(&["the same intended effect as sending it once"]);
            } else {
                result.says(&["Check the service's state before sending it again"]);
            }
        }
    }
    let help = j.run(&["help", "invoking"], 0);
    assert!(
        help.out
            .contains("mayHaveTakenEffect stays true while any attempt could have made a change")
    );
    host.expect(Wire::new("POST", "/post", "*/*"), Reply::new(403, ""));
    let refused = call(&j, "post", &["-Fjson"], 1);
    let report: serde_json::Value =
        serde_json::from_str(refused.err.lines().last().unwrap()).unwrap();
    assert_eq!(report["mayHaveTakenEffect"], true);
    let mut doc = j.obi();
    doc["bindings"]["fallback"] = doc["bindings"]["post.kiln"].clone();
    j.file(DOC, doc.to_string());
    for (reply, args) in [
        (
            Reply::new(200, "x")
                .field("Content-Encoding", "gzip")
                .advertised_length(12),
            vec!["-Fjson"],
        ),
        (
            Reply::new(204, "").delayed(Duration::from_secs(2)),
            vec!["-Fjson", "--timeout", "1s"],
        ),
    ] {
        host.expect(
            Wire::new("POST", "/post", "*/*"),
            Reply::new(303, "").field("Location", "/done"),
        );
        host.expect(Wire::new("GET", "/done", "*/*"), reply);
        let result = call(
            &j,
            "post",
            &[&["--binding", "post.kiln"], args.as_slice()].concat(),
            1,
        );
        let report: serde_json::Value =
            serde_json::from_str(result.err.lines().last().unwrap()).unwrap();
        assert_eq!(report["diagnostic"]["request"], "GET /done");
        assert_eq!(report["mayHaveTakenEffect"], true);
        if args.len() == 1 {
            assert_eq!(
                report["diagnostic"]["clientCause"]["reason"],
                "response-body-incomplete"
            );
            assert!(report["diagnostic"].get("invalidGzip").is_none());
        }
        result.says(&["Check the service's state before sending it again"]);
        assert!(!result.err.contains("asked for no change"));
        assert!(!result.err.contains("--binding fallback"));
        assert!(report.get("candidates").is_none());
    }
    j.finish();
}

#[test]
fn a_matching_fixed_member_outranks_problem_count_in_either_union() {
    let j = Journey::new("compare tagged union alternatives before dispatch", 0);

    let mut read = empty("read");
    read["parameters"] = json!([{"name":"kind","in":"query","schema":{"type":"string"}},{"name":"n","in":"query","schema":{"type":"integer"}},{"name":"label","in":"query","schema":{"type":"string"}}]);
    add(
        &j,
        &api(
            "3.1.2",
            "https://kiln.example.test",
            json!({"/read":{"get":read}}),
        ),
    );
    let mut doc = j.obi();
    for keyword in ["oneOf", "anyOf"] {
        let fixed = if keyword == "oneOf" {
            json!({"const":"b"})
        } else {
            json!({"enum":["b"]})
        };
        doc["operations"]["read"]["input"] = json!({(keyword):[
            {"properties":{"kind":{"const":"a"}}},
            {"properties":{"kind":fixed, "n":{"type":"integer"}}, "required":["label"]}
        ]});
        j.file(DOC, doc.to_string());
        j.run(
            &[
                "validate",
                DOC,
                "--operation",
                "read",
                "--input",
                r#"{"kind":"b","n":"wrong"}"#,
            ],
            1,
        )
        .says(&[&format!("{keyword}/1")]);
    }
    j.finish();
}

#[test]
#[ignore = "requires loopback for union outputs"]
fn neither_an_ambiguous_nor_an_incomplete_union_changes_a_response() {
    let j = Journey::new(
        "keep the schema identified by the retained branch evidence",
        1,
    );
    let host = &j.servers[0];
    add(
        &j,
        &api(
            "3.1.2",
            &host.url,
            json!({"/values":{"get":output("values", JSON, json!({}))}}),
        ),
    );
    let mut doc = j.obi();
    doc["operations"]["values"]["output"] = json!({"$ref":"#/schemas/Event"});
    for (count, value) in [(2, "unknown"), (2, "1"), (125, "1")] {
        let mut alternatives = Vec::new();
        for i in 0..count {
            let key = format!("Event{i}");
            doc["schemas"][&key] =
                json!({"properties":{"kind":{"const":i.to_string()}, "n":{"type":"integer"}}});
            alternatives.push(json!({"$ref":format!("#/schemas/{key}")}));
        }
        doc["schemas"]["Event"] = json!({"oneOf":alternatives});
        j.file(DOC, doc.to_string());
        host.expect(
            Wire::new("GET", "/values", JSON),
            json_reply(&json!({"kind":value, "n":"wrong"})),
        );
        let result = call(&j, "values", &[], 0);
        assert_eq!(result.json(), json!({"kind":value, "n":"wrong"}));
        assert!(!result.err.contains("warning:"));
    }
    j.finish();
}

#[test]
#[ignore = "requires loopback for a mismatched request and response"]
fn explicit_validation_and_unchecked_dispatch_are_independent() {
    let j = Journey::new(
        "dispatch after a mismatch and assess each result separately",
        1,
    );
    let host = &j.servers[0];
    let mut op = output(
        "send",
        JSON,
        json!({"type":"array","items":{"type":"integer"}}),
    );
    body(&mut op, JSON, json!({"type":"object"}));
    add(&j, &api("3.1.2", &host.url, json!({"/values":{"post":op}})));
    let mut doc = j.obi();
    doc["operations"]["send"]["input"] =
        json!({"type":"object","properties":{"payload":{"type":"object","required":["age"]}}});
    doc["operations"]["send"]["output"] = json!({"type":"array","minItems":2});
    j.file(DOC, doc.to_string());
    let value = json!({"name":"Chris"});
    let input = json!({"payload": value}).to_string();
    j.run(
        &["validate", DOC, "--operation", "send", "--input", &input],
        1,
    )
    .says(&["age"]);
    host.expect(
        Wire::new("POST", "/values", JSON).body(JSON, value.to_string()),
        json_reply(&json!([1])),
    );
    let result = call(&j, "send", &["--input", &input, "--frames"], 0);
    let frames: Vec<serde_json::Value> = result
        .out
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let frame = frames.iter().find(|f| f["kind"] == "output").unwrap();
    assert_eq!(frame["value"], json!([1]));
    assert!(frame.get("unvalidated").is_none());
    assert_eq!(frames.last().unwrap()["kind"], "complete");
    assert!(!result.err.contains("warning:"));
    j.run(
        &[
            "validate",
            DOC,
            "--operation",
            "send",
            "--output",
            &frame["value"].to_string(),
        ],
        1,
    )
    .says(&["minItems"]);
    j.finish();
}

#[test]
#[ignore = "requires a loopback socket for a redirect loop and content encoding"]
fn exchange_failures() {
    let j = Journey::new("bound a redirect loop and refuse unreadable content", 1);
    let host = &j.servers[0];
    add(
        &j,
        &api(
            "3.1.1",
            &host.url,
            json!({"/read":{"get":output("read",JSON,json!({"type":"object"}))}}),
        ),
    );
    for _ in 0..=20 {
        host.expect(
            Wire::new("GET", "/read", JSON),
            Reply::new(302, "").field("Location", "/read"),
        );
    }
    let limited = call(&j, "read", &["-Fjson"], 1);
    let report: serde_json::Value =
        serde_json::from_str(limited.err.lines().last().unwrap()).unwrap();
    assert_eq!(report["diagnostic"]["limit"], "limits.redirects");
    assert_eq!(
        report["diagnostic"]["remedy"],
        json!({"kind": "implementationLimit", "target": "limits.redirects"})
    );
    assert!(
        report["message"]
            .as_str()
            .unwrap()
            .contains("This is ob's limit.")
    );
    // JSON mode reports the same recovery step to people and to programs.
    let hint = "bind directly to the final URI or ask the service to shorten its redirect chain";
    let (human, structured) = limited.err.trim_end().rsplit_once('\n').unwrap();
    assert_eq!(human.matches("shorten").count(), 1);
    assert_eq!(
        human
            .lines()
            .filter_map(|line| line.strip_prefix("hint: "))
            .collect::<Vec<_>>(),
        [hint]
    );
    assert_eq!(report["hints"], json!([hint]));
    assert_eq!(structured.matches("shorten").count(), 1);
    assert_eq!(report["diagnostic"]["status"], 302);
    assert_eq!(report["code"], "ERR_EXECUTION_FAILED");
    assert!(
        report["message"]
            .as_str()
            .unwrap()
            .contains("more than 20 redirects")
    );
    for args in [&[][..], &["-Fjson"][..]] {
        host.expect(
            Wire::new("GET", "/read", JSON).field("accept-encoding", "gzip, identity"),
            Reply::new(200, "example")
                .field("Content-Type", JSON)
                .field("Content-Encoding", "\u{009b}31mbr"),
        );
        let coding = call(&j, "read", args, 1);
        let line = r"response Content-Encoding: \u009b31mbr. ob removes gzip and x-gzip";
        if args.is_empty() {
            coding.says(&[
                "status 200",
                "openbindings.openapi.response",
                &format!("\n  {line}\n"),
            ]);
        } else {
            let report: serde_json::Value =
                serde_json::from_str(coding.err.lines().last().unwrap()).unwrap();
            assert!(report["details"].as_array().unwrap().contains(&json!(line)));
        }
        host.expect(
            Wire::new("GET", "/read", JSON).field("accept-encoding", "gzip, identity"),
            Reply::new(406, ""),
        );
        let result = call(&j, "read", args, 1);
        if args.is_empty() {
            result.says(&[
                "\n  request sent Accept: application/json, Accept-Encoding: gzip, identity\n",
            ]);
        } else {
            let report: serde_json::Value =
                serde_json::from_str(result.err.lines().last().unwrap()).unwrap();
            assert_eq!(report["diagnostic"]["sentAccept"], JSON);
            assert_eq!(report["diagnostic"]["sentAcceptEncoding"], "gzip, identity");
            assert!(report["details"].as_array().unwrap().contains(&json!(
                "request sent Accept: application/json, Accept-Encoding: gzip, identity"
            )));
        }
    }
    host.expect(
        Wire::new("GET", "/read", JSON),
        Reply::new(200, "<p>clay</p>").field("Content-Type", "text/html"),
    );
    // Pull wrote the JSON it projected as the binding's responseMedia, so an
    // HTML answer is refused before its content is read (round 4 decision 1 C).
    let wrong = call(&j, "read", &[], 1);
    assert!(wrong.out.is_empty());
    wrong.says(&[
        "its media type \"text/html\" does not match the binding's responseMedia",
        "openbindings.openapi.response",
    ]);
    j.finish();
}

#[test]
#[ignore = "requires two loopback origins for a redirected output"]
fn a_redirected_output_is_delivered_without_a_schema_warning() {
    let mut j = Journey::new("compare a redirected response with its description", 2);
    let label = "private-query";
    j.protect(&[label]);
    let (start, end) = (&j.servers[0], &j.servers[1]);
    let mut spec = api(
        "3.1.1",
        &start.url,
        json!({"/read":{"get":output("read",JSON,json!({"type":"object"}))}}),
    );
    spec["components"] = json!({"securitySchemes":{
        "key":{"type":"apiKey","in":"header","name":"X-Key"}
    }});
    j.file("service.json", spec.to_string());
    let location = format!("{}/description", start.url);
    j.run(
        &[
            "source",
            "add",
            DOC,
            "kiln",
            "--from",
            "service.json",
            "--location",
            &location,
            "--pull",
        ],
        0,
    );
    start.expect(
        Wire::new("GET", "/read", JSON),
        Reply::new(302, "").field("Location", format!("{}/changed?label={label}", end.url)),
    );
    end.expect(
        Wire::new("GET", format!("/changed?label={label}"), JSON),
        json_reply(&json!(false)),
    );
    let report = call(&j, "read", &[], 0);
    assert_eq!(report.json(), json!(false));
    assert!(!report.err.contains("warning:"));
    j.finish();
}

#[test]
#[ignore = "requires a loopback origin for a union output"]
fn a_oneof_tie_follows_a_matching_fixed_member() {
    let j = Journey::new("locate a problem in the matching alert variant", 1);
    let host = &j.servers[0];
    let mut spec = api(
        "3.0.3",
        &host.url,
        json!({"/alerts":{"post":output("alert", JSON, json!({"type":"object"}))}}),
    );
    body(
        &mut spec["paths"]["/alerts"]["post"],
        JSON,
        json!({"type":"object"}),
    );
    add(&j, &spec);
    let mut doc = j.obi();
    let alternatives =
        json!({"oneOf":[{"$ref":"#/schemas/Threshold"},{"$ref":"#/schemas/Anomaly"}]});
    doc["schemas"] = json!({
        "Threshold": {"properties":{"kind":{"enum":["threshold"]}},"required":["kind","limit"]},
        "Anomaly": {"properties":{"kind":{"enum":["anomaly"]}},"required":["kind","sigma"]}
    });
    doc["operations"]["alert"]["input"]["properties"]["payload"] = alternatives.clone();
    doc["operations"]["alert"]["output"] = alternatives;
    let value = json!({"kind":"anomaly","limit":3});
    for fixed in [json!({"enum":["anomaly"]}), json!({"const":"anomaly"})] {
        doc["schemas"]["Anomaly"]["properties"]["kind"] = fixed;
        j.file(DOC, doc.to_string());
        let input = json!({"payload":value}).to_string();
        j.run(
            &["validate", DOC, "--operation", "alert", "--input", &input],
            1,
        )
        .says(&["oneOf/1", r#""sigma" is missing"#]);
        let good = json!({"kind":"anomaly","sigma":3});
        host.expect(
            Wire::new("POST", "/alerts", JSON).body(JSON, good.to_string()),
            json_reply(&value),
        );
        let report = call(
            &j,
            "alert",
            &["--input", &json!({"payload":good}).to_string()],
            0,
        );
        assert_eq!(report.json(), value);
        j.run(
            &[
                "validate",
                DOC,
                "--operation",
                "alert",
                "--output",
                &value.to_string(),
            ],
            1,
        )
        .says(&["oneOf/1", r#""sigma" is missing"#]);
    }
    j.finish();
}

#[test]
#[ignore = "requires a loopback socket for successful empty replies"]
fn only_an_unexpected_empty_success_gets_a_note() {
    let j = Journey::new("read a successful response with no value", 1);
    let host = &j.servers[0];
    let mut op = output("read", JSON, json!({"type":"object"}));
    let mut paths = json!({"/read":{"get":op}});
    op["operationId"] = "head".into();
    paths["/head"] = json!({"head":op});
    let mut range = output("range", JSON, json!({"type":"object"}));
    range["responses"] =
        json!({"2XX":{"description":"Reading","content":{(JSON):{"schema":{"type":"object"}}}}});
    paths["/range"] = json!({"get":range});
    let mut delete = empty("remove");
    delete["responses"]["default"] = json!({"description":"Error","content":{(JSON):{}}});
    paths["/delete"] = json!({"delete":delete});
    add(&j, &api("3.1.1", &host.url, paths));
    for (id, method, path, status, expected) in [
        (
            "read",
            "GET",
            "/read",
            200,
            Some("the description declares content for this status"),
        ),
        (
            "read",
            "GET",
            "/read",
            204,
            Some("the description does not declare this status"),
        ),
        (
            "range",
            "GET",
            "/range",
            201,
            Some("the description declares content for this status"),
        ),
        ("head", "HEAD", "/head", 200, None),
        ("remove", "DELETE", "/delete", 204, None),
        (
            "remove",
            "DELETE",
            "/delete",
            201,
            Some("the description does not declare this status"),
        ),
    ] {
        host.expect(Wire::new(method, path, JSON), Reply::new(status, ""));
        let result = call(&j, id, &["--frames"], 0);
        let frames: Vec<serde_json::Value> = result
            .out
            .lines()
            .map(|s| serde_json::from_str(s).unwrap())
            .collect();
        assert_eq!(frames.last().unwrap()["kind"], "complete");
        assert!(frames.iter().all(|f| f["kind"] != "output"));
        match expected {
            Some(words) => {
                result.says(&[&format!("status {status} returned no content ({words})")])
            }
            None => assert!(
                !result.err.contains("returned no content"),
                "{}",
                result.err
            ),
        }
        host.expect(
            Wire::new(method, path, JSON),
            Reply::new(status, "").field("Content-Type", JSON),
        );
        if method != "HEAD" && status != 204 {
            let failed = call(&j, id, &["--frames", "-Fjson"], 1);
            assert!(
                failed.out.contains("openbindings.openapi.response"),
                "{}",
                failed.out
            );
            assert!(!failed.err.contains("returned no content"));
            continue;
        }
        let json_run = call(&j, id, &["--frames", "-Fjson"], 0);
        assert_eq!(json_run.out, result.out);
        if let Some(words) = expected {
            let line = json_run.err.lines().last().unwrap();
            let note: serde_json::Value = serde_json::from_str(line).unwrap();
            assert_eq!(
                note,
                json!({
                    "formatVersion":1,
                    "binding":format!("{id}.kiln"),
                    "diagnostic":{
                        "kind":KIND31,
                        "note":format!("{method} {path}: status {status} returned no content ({words})"),
                        "status":status,
                        "statusDeclared":words == "the description declares content for this status",
                        "mediaType":JSON,
                    }
                })
            );
        } else {
            assert_eq!(json_run.err, result.err);
        }
    }
    // A header-only output map can produce an object without the response body.
    // Even an empty object is an output value.
    let mut doc = j.obi();
    doc["bindings"]["read.kiln"]["data"]["output"] = json!({"header":{"x-trace":"trace"}});
    j.file(DOC, doc.to_string());
    for reply in [Reply::new(200, ""), json_reply(&json!({"ignored":true}))] {
        host.expect(Wire::new("GET", "/read", JSON), reply);
        let report = call(&j, "read", &[], 0);
        assert_eq!(report.json(), json!({}));
        assert!(!report.err.contains("returned no content"));
    }
    j.finish();
}

#[test]
#[ignore = "requires a loopback socket and stops ob"]
fn a_signal_reports_the_in_flight_request_and_its_origin() {
    let mut j = Journey::new("terminate a call after the server receives it", 1);
    let token = "private-request-value";
    j.protect(&[token]);
    let host = &j.servers[0];
    let mut write = empty("write");
    write["parameters"] = json!([{"in":"query","name":"label","schema":{"type":"string"}}]);
    add(
        &j,
        &api("3.1.1", &host.url, json!({"/items":{"post":write}})),
    );
    host.expect(
        Wire::new("POST", format!("/items?label={token}"), "*/*"),
        Reply::new(204, "").delayed(Duration::from_secs(2)),
    );
    let input = json!({"label":token}).to_string();
    let result = j.stop_after(
        &[
            "invoke",
            DOC,
            "write",
            "--no-input",
            "--input",
            &input,
            "-Fjson",
        ],
        || host.has_received(),
    );
    result.says(&[&format!("POST /items?label=<masked> to {}", host.url)]);
    let error: serde_json::Value =
        serde_json::from_str(result.err.lines().last().unwrap()).unwrap();
    assert_eq!(error["code"], "ERR_CANCELLED");
    assert_eq!(error["mayHaveTakenEffect"], true);
    assert_eq!(error["diagnostic"]["kind"], KIND31);
    assert_eq!(error["diagnostic"]["origin"], host.url);
    assert_eq!(error["diagnostic"]["request"], "POST /items?label=<masked>");
    assert_eq!(error["diagnostic"]["method"], "POST");
    j.finish();
}

#[cfg(unix)]
#[test]
#[ignore = "sends SIGHUP during a loopback call"]
fn invoke_preserves_an_inherited_ignored_hangup() {
    for ignored in [true, false] {
        let j = Journey::new("send a hangup during a read", 1);
        let host = &j.servers[0];
        add(
            &j,
            &api(
                "3.1.1",
                &host.url,
                json!({"/read":{"get":output("read", JSON, json!({}))}}),
            ),
        );
        host.expect(
            Wire::new("GET", "/read", JSON),
            json_reply(&json!({"done":true})).delayed(Duration::from_millis(500)),
        );
        let result = j.signal_after(
            &["invoke", DOC, "read", "--no-input"],
            rustix::process::Signal::HUP,
            ignored,
            || host.has_received(),
        );
        if ignored {
            assert_eq!(result.json(), json!({"done":true}));
        } else {
            result.says(&[
                "ERR_CANCELLED",
                "; each attempt asked for no change or was rejected",
            ]);
        }
        j.finish();
    }
}

#[test]
#[ignore = "requires loopback for the call that uses the binding's constant"]
fn extra_input_members_do_not_override_constant_parameters() {
    let j = Journey::new("explain why the binding owns a required header", 1);
    let host = &j.servers[0];
    let mut read = empty("read");
    read["parameters"] = json!([
        {"in":"header","name":"X-Api-Version","required":true,"schema":{"type":"string","enum":["2"]}},
        {"in":"query","name":"Stamp","required":true,"schema":{"type":"string","enum":["v1"]}},
        {"in":"query","name":"q","schema":{"type":"string"}}
    ]);
    add(&j, &api("3.1.1", &host.url, json!({"/items":{"get":read}})));
    assert_eq!(
        j.obi()["bindings"]["read.kiln"]["data"]["input"]["header"]["X-Api-Version"]["const"],
        "2"
    );
    // Invocation passes the value to the kind. Its member map still owns
    // both constants and does not take the caller's overrides.
    for input in [
        r#"{"x-api-version":"9"}"#,
        r#"{"X-Api-Version":"9"}"#,
        r#"{"Stamp":"typo"}"#,
        "{}",
    ] {
        host.expect(
            Wire::new("GET", "/items?Stamp=v1", "*/*").field("x-api-version", "2"),
            Reply::new(204, ""),
        );
        call(&j, "read", &["--input", input], 0);
    }
    j.finish();
}

#[test]
#[ignore = "requires a loopback socket for an HTTP status diagnostic"]
fn a_long_query_is_bounded_in_text_and_complete_in_json() {
    let mut j = Journey::new("display a request with many query values", 1);
    let value = "private-query-value";
    j.protect(&[value]);
    let host = &j.servers[0];
    let names: Vec<_> = (0..40).map(|n| format!("member{n:02}")).collect();
    let mut read = empty("read");
    read["parameters"] = json!(
        names
            .iter()
            .map(|name| { json!({"in":"query","name":name,"schema":{"type":"string"}}) })
            .collect::<Vec<_>>()
    );
    add(&j, &api("3.1.1", &host.url, json!({"/items":{"get":read}})));
    let input = serde_json::Value::Object(
        names
            .iter()
            .map(|name| (name.clone(), json!(value)))
            .collect(),
    );
    let query = |value| {
        names
            .iter()
            .map(|n| format!("{n}={value}"))
            .collect::<Vec<_>>()
            .join("&")
    };
    host.expect(
        Wire::new("GET", format!("/items?{}", query(value)), "*/*"),
        Reply::new(404, ""),
    );
    let report = call(&j, "read", &["--input", &input.to_string(), "-Fjson"], 1);
    let error: serde_json::Value =
        serde_json::from_str(report.err.lines().last().unwrap()).unwrap();
    let message = error["message"].as_str().unwrap();
    assert!(message.contains("member13=<masked>&... (26 query pairs omitted)"));
    assert!(!message.contains("member14"));
    assert_eq!(
        error["diagnostic"]["request"],
        format!("GET /items?{}", query("<masked>"))
    );
    j.finish();
}

#[test]
#[ignore = "requires a loopback socket for an output that fails a union"]
fn incomplete_union_branches_do_not_win_by_showing_fewer_problems() {
    let j = Journey::new(
        "choose a branch from incomplete and complete union evidence",
        1,
    );
    let host = &j.servers[0];
    add(
        &j,
        &api(
            "3.1.1",
            &host.url,
            json!({"/items":{"get":output("read",JSON,json!({"type":"object"}))}}),
        ),
    );
    let mut doc = j.obi();
    let branch = |n| {
        json!({"properties":{
            "a":{"const":n},
            "b":{"const":n}
        }})
    };
    for keyword in ["anyOf", "oneOf"] {
        for (branches, nearest, complete) in [
            ((0..64).map(branch).collect::<Vec<_>>(), 0, false),
            (
                vec![branch(0), json!({"properties":{"a":{"const":1}}})],
                1,
                true,
            ),
        ] {
            doc["operations"]["read"]["output"] = json!({(keyword):branches});
            j.file(DOC, doc.to_string());
            host.expect(
                Wire::new("GET", "/items", JSON),
                json_reply(&json!({"a":-1, "b":-1})),
            );
            let text = call(&j, "read", &[], 0);
            assert_eq!(text.json(), json!({"a":-1, "b":-1}));
            let validation = j.run(
                &[
                    "validate",
                    DOC,
                    "--operation",
                    "read",
                    "--output",
                    &text.out,
                ],
                1,
            );
            validation.says(&[&format!("{keyword}/{nearest}")]);
            assert_eq!(
                validation.out.contains("another alternative may be closer"),
                !complete
            );
        }
    }
    j.finish();
}

#[test]
#[ignore = "requires a loopback connection that ends during TLS setup"]
fn a_completed_connection_failure_does_not_count_as_a_sent_write() {
    use std::{io::Read, net::TcpListener, thread};

    let j = Journey::new("use the client's completed connection evidence", 0);
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let origin = format!("https://{}", listener.local_addr().unwrap());
    add(
        &j,
        &api("3.1.1", &origin, json!({"/items":{"post":empty("write")}})),
    );
    let worker = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut first = [0];
        socket.read_exact(&mut first).unwrap();
        assert_eq!(first[0], 22, "first byte of a TLS handshake");
    });
    let report = call(&j, "write", &["--timeout", "5s", "-Fjson"], 2);
    worker.join().unwrap();
    let error: serde_json::Value =
        serde_json::from_str(report.err.lines().last().unwrap()).unwrap();
    assert_eq!(error["mayHaveTakenEffect"], false);
    assert_eq!(error["diagnostic"]["origin"], origin);
    assert!(error["diagnostic"].get("request").is_none());
    assert!(
        error["diagnostic"]["clientCause"]["reason"]
            .as_str()
            .is_some_and(|reason| matches!(reason, "connection-or-tls" | "tls-establishment"))
    );
    j.finish();
}

#[test]
#[ignore = "requires a loopback socket for empty gzip-labelled responses"]
fn empty_gzip_labelled_200() {
    let j = Journey::new("read an empty gzip-labelled success", 1);
    let host = &j.servers[0];
    add(
        &j,
        &api(
            "3.1.2",
            &host.url,
            json!({"/read":{"get":output("read", JSON, json!({}))}}),
        ),
    );
    let wire = || Wire::new("GET", "/read", JSON);
    let empty = |status| {
        Reply::new(status, "")
            .field("Content-Encoding", "gzip")
            .field("Content-Type", JSON)
    };
    host.expect(wire(), empty(200));
    call(&j, "read", &[], 1).says(&["openbindings.openapi.response"]);

    let mut doc = j.obi();
    doc["bindings"]["read.kiln"]["data"]["failure"] = json!(["404"]);
    j.file(DOC, doc.to_string());
    host.expect(wire(), empty(404));
    call(&j, "read", &[], 1).says(&["openbindings.openapi.response"]);

    host.expect(wire(), empty(503));
    let report = call(&j, "read", &["-Fjson"], 1);
    let error: serde_json::Value =
        serde_json::from_str(report.err.lines().last().unwrap()).unwrap();
    assert_eq!(error["diagnostic"]["content"], "");
    assert_eq!(error["diagnostic"]["contentLength"], 0);
    j.finish();
}

#[test]
#[ignore = "requires a loopback socket for gzip responses"]
fn gzip_descriptions_are_bounded() {
    use std::io::Write;
    let gzip = |body: &[u8]| {
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        encoder.write_all(body).unwrap();
        encoder.finish().unwrap()
    };
    let reply = |coding, bytes| {
        Reply::new(200, bytes)
            .field("Content-Encoding", coding)
            .field("Content-Type", JSON)
    };
    let j = Journey::new("read bounded gzip descriptions", 1);
    let host = &j.servers[0];
    let spec = api(
        "3.1.2",
        &host.url,
        json!({"/read":{"get":output("read",JSON,json!({"type":"object"}))}}),
    );
    let limit = openbindings_cli::document_limits::BYTES;
    let mut large = spec.to_string().into_bytes();
    large.resize(limit, b' ');
    let mut compressed = gzip(&large);
    for (path, coding, bytes) in [
        ("/spec", "gzip", compressed.clone()),
        ("/alias", "x-gzip", gzip(spec.to_string().as_bytes())),
    ] {
        host.expect(description_request(path), reply(coding, bytes));
        j.run(
            &[
                "source",
                "add",
                DOC,
                "kiln",
                "--from",
                &format!("{}{path}", host.url),
                "--dry-run",
            ],
            0,
        );
    }
    add(&j, &spec);
    let read = || Wire::new("GET", "/read", JSON).field("accept-encoding", "gzip, identity");
    host.expect(read(), reply("gzip", gzip(br#"{"clay":"red"}"#)));
    assert_eq!(call(&j, "read", &[], 0).json(), json!({"clay":"red"}));
    host.expect(
        read(),
        Reply::new(302, "")
            .field("Content-Encoding", "gzip")
            .field("Location", "/final"),
    );
    host.expect(Wire::new("GET", "/final", JSON), json_reply(&json!({})));
    call(&j, "read", &[], 0);
    host.expect(
        read(),
        Reply::new(401, "").field("Content-Encoding", "gzip"),
    );
    let empty = call(&j, "read", &[], 1);
    empty.says(&["status 401", "openbindings.openapi.status"]);
    assert!(!empty.err.contains("invalid gzip"));
    for (status, coding, code) in [
        (200, "x-gzip, gzip", "openbindings.openapi.response"),
        (401, "gzip", "openbindings.openapi.status"),
    ] {
        for args in [&[][..], &["-Fjson"][..]] {
            host.expect(
                read(),
                Reply::new(status, "invalid gzip")
                    .field("Content-Encoding", coding)
                    .field("Content-Type", JSON),
            );
            let corrupt = call(&j, "read", args, 1);
            let replay = "The request asked for no change and can be sent again.";
            if status == 200 {
                corrupt.says(&[&format!("hint: {replay}")]);
                assert_eq!(
                    corrupt.err.matches(&format!("hint: {replay}")).count(),
                    1,
                    "{}",
                    corrupt.err
                );
                assert!(
                    !corrupt
                        .err
                        .contains("does not decode as its Content-Encoding says"),
                    "{}",
                    corrupt.err
                );
            } else {
                corrupt.says(&[&format!("hint: the status arrived and the content does not decode as its Content-Encoding says. {replay} If it fails again, the service must correct it.")]);
            }
            assert!(
                !corrupt.err.contains("host did not remove"),
                "{}",
                corrupt.err
            );
            let cause = if status == 200 {
                "the response body does not decode under its declared content coding (OA31-120). Check the response's encoded content with the service."
            } else {
                "invalid gzip response body"
            };
            if args.is_empty() {
                assert_eq!(corrupt.err.matches(cause).count(), 1, "{}", corrupt.err);
                assert!(!corrupt.err.contains("ob removes"), "{}", corrupt.err);
                corrupt.says(&[cause, &format!("response Content-Encoding: {coding}"), code]);
            } else {
                let error: serde_json::Value =
                    serde_json::from_str(corrupt.err.lines().last().unwrap()).unwrap();
                assert_eq!(error["diagnostic"]["contentEncoding"], coding);
                assert_eq!(error["diagnostic"]["invalidGzip"], true);
                assert_eq!(error["diagnostic"]["status"], status);
                assert_eq!(error["code"], code);
                if status == 200 {
                    assert_eq!(
                        error["diagnostic"]["reason"],
                        "openbindings.openapi.invalid-content-coding"
                    );
                    assert_eq!(
                        error["diagnostic"]["remedy"],
                        json!({
                            "kind": "service", "target": "the response's encoded content"
                        })
                    );
                }
                assert!(
                    error["message"].as_str().unwrap().contains(cause),
                    "{error}"
                );
                assert!(
                    error["details"]
                        .as_array()
                        .unwrap()
                        .contains(&json!(format!("response Content-Encoding: {coding}")))
                );
            }
        }
    }
    host.expect(read(), reply("gzip, identity", gzip(b"{}")));
    let mixed = call(&j, "read", &["-Fjson"], 1);
    mixed.says(&["response Content-Encoding: gzip, identity"]);
    let error: serde_json::Value = serde_json::from_str(mixed.err.lines().last().unwrap()).unwrap();
    assert_eq!(
        error["diagnostic"]["remedy"],
        json!({
            "kind": "implementation", "target": "decoding the Content-Encoding response field"
        })
    );
    assert!(error["diagnostic"].get("invalidGzip").is_none());
    host.expect(
        read(),
        reply("gzip", b"not gzip".to_vec()).advertised_length(100),
    );
    let short = call(&j, "read", &["-Fjson"], 1);
    short.says(&["the connection closed before the whole body arrived"]);
    let error: serde_json::Value = serde_json::from_str(short.err.lines().last().unwrap()).unwrap();
    assert!(error["diagnostic"].get("invalidGzip").is_none());
    assert_ne!(
        error["diagnostic"]["reason"],
        "openbindings.openapi.invalid-content-coding"
    );
    for (response, line) in [
        (
            Reply::new(406, ""),
            "request sent Accept: */*, Accept-Encoding: gzip, identity",
        ),
        (
            reply("gzip, br", vec![1]),
            "response Content-Encoding: gzip, br. ob removes gzip and x-gzip",
        ),
    ] {
        host.expect(description_request("/negotiation"), response);
        j.run(
            &[
                "source",
                "add",
                DOC,
                "broken",
                "--from",
                &format!("{}/negotiation", host.url),
            ],
            2,
        )
        .says(&[line]);
    }
    compressed.pop();
    large.push(b' ');
    host.expect(read(), reply("gzip", gzip(&large)));
    let limit = call(&j, "read", &[], 1);
    limit.says(&[
        "exceeds 32 MiB, ob's limit on a response body",
        "ob's fixed body limit of 33,554,432 bytes",
        "ask for a smaller response",
    ]);
    assert!(!limit.err.contains("raise limits.body_bytes"));
    for (path, body, reason) in [
        ("/bomb", gzip(&large), "over the 75,497,472 bytes"),
        ("/truncated", compressed, "invalid gzip response body"),
        ("/zero", Vec::new(), "empty"),
    ] {
        host.expect(description_request(path), reply("gzip", body));
        j.run(
            &[
                "source",
                "add",
                DOC,
                "broken",
                "--from",
                &format!("{}{path}", host.url),
            ],
            2,
        )
        .says(&[reason]);
    }
    j.finish();
}

#[test]
#[ignore = "requires a loopback socket for a pulled OpenAPI source"]
fn nested_query_and_form_fields_use_the_choices_from_pull() {
    let j = Journey::new("explain nested query and form members", 1);
    let object = json!({"type":"object","properties":{
        "t/~":{"type":"array","items":{"type":"string"}},"keep":{"type":"integer"}
    }});
    let style = json!({"style":"deepObject","explode":true});
    let mut op = empty("write");
    op["parameters"] =
        json!([{"in":"query","name":"v","style":"deepObject","explode":true,"schema":object}]);
    op["requestBody"] = json!({"content":{"application/x-www-form-urlencoded":{
        "schema":{"type":"object","properties":{"v":object,"omit":{"type":"string"}}},
        "encoding":{"v":style,"omit":style}
    }}});
    add(
        &j,
        &api("3.1.2", &j.servers[0].url, json!({"/write":{"post":op}})),
    );
    let host = &j.servers[0];
    for (wire, input) in [
        (
            Wire::new("POST", "/write?v%5Bt%2F~%5D%5B%5D=a", "*/*"),
            json!({"v":{"t/~":["a"]}}),
        ),
        (
            Wire::new("POST", "/write", "*/*")
                .body("application/x-www-form-urlencoded", "v%5Bt%2F~%5D%5B%5D=a"),
            json!({"payload":{"v":{"t/~":["a"]}}}),
        ),
        (
            Wire::new("POST", "/write", "*/*").body("application/x-www-form-urlencoded", "omit=s"),
            json!({"payload":{"omit":"s"}}),
        ),
    ] {
        host.expect(wire, Reply::new(204, ""));
        call(&j, "write", &["--input", &input.to_string()], 0);
    }
    j.finish();
}

#[test]
#[ignore = "requires loopback to distinguish a typed empty value from a discarded result"]
fn empty_text_can_be_retained_or_discarded() {
    let j = Journey::new("adapt an empty text response", 1);
    let host = &j.servers[0];
    let text = "text/plain";
    add(
        &j,
        &api(
            "3.1.2",
            &host.url,
            json!({"/read":{"get":output("read",text,json!({"type":"string"}))}}),
        ),
    );
    let reply = || {
        host.expect(
            Wire::new("GET", "/read", text),
            Reply::new(200, "").field("Content-Type", text),
        )
    };
    reply();
    assert_eq!(call(&j, "read", &[], 0).json(), json!(""));
    let mut doc = j.obi();
    // First verify that the old inline expression sends nothing.
    doc["bindings"]["read.kiln"]["data"]["output"] = json!("()");
    j.file(DOC, doc.to_string());
    call(&j, "read", &[], 2).says(&["ERR_BINDING_NOT_FOUND", "embedded expressions are retired"]);
    doc["bindings"]["read.kiln"]["data"]
        .as_object_mut()
        .unwrap()
        .remove("output");
    doc["sources"]["calculation"] = json!({"kind":"local.jsonata.r2"});
    doc["sources"]["flow"] = json!({"kind":"local.operation-graph.r1"});
    doc["operations"]["discard"] = json!({"output":false});
    doc["operations"]["silent"] = json!({"output":false});
    doc["bindings"]["discard.calc"] = json!({"source":"calculation","operation":"discard",
        "data":"$type($) = 'string' and $ = '' ? missing : $error('expected empty text')"});
    doc["bindings"]["silent.flow"] = json!({"source":"flow","operation":"silent","data":{
        "nodes":{"read":{"operation":"read"},"discard":{"operation":"discard"}},
        "edges":[["$input","read"],["read","discard"],["discard","$output"]]
    }});
    j.file(DOC, doc.to_string());
    reply();
    let discarded = call(&j, "silent", &["--frames"], 0);
    assert!(discarded.out.contains(r#""kind":"complete""#));
    assert!(!discarded.out.contains(r#""kind":"output""#));
    assert!(
        !discarded.err.contains("returned no content"),
        "{}",
        discarded.err
    );
    j.finish();
}
