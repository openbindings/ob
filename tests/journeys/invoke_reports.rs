use super::{
    http::{Reply, Wire},
    openapi::*,
    runner::{DOC, Journey},
};
use serde_json::{Value, json};

#[test]
fn invoke_and_validate_keep_binding_rule_details() {
    let j = Journey::new("explain binding data during selection and validation", 0);
    add(
        &j,
        &api(
            "3.1.0",
            "https://kiln.example",
            json!({"/read":{"get":empty("read")}}),
        ),
    );
    let original = j.obi();
    let rule = "OA31-024";
    let code = "openbindings.openapi.binding-data-invalid";
    for (member, value, cause) in [
        ("media", "image/*", "media is not a media type with no *"),
        (
            "input",
            "false ? (1 +) : 2",
            "embedded expressions are retired. Use native placement or an ordinary operation",
        ),
        (
            "output",
            "(",
            "embedded expressions are retired. Use native placement or an ordinary operation",
        ),
        (
            "failure",
            "$ +",
            "embedded expressions are retired. Use native placement or an ordinary operation",
        ),
    ] {
        let mut doc = original.clone();
        doc["bindings"]["read.kiln"]["data"][member] = json!(value);
        j.file(DOC, doc.to_string());
        for selection in [&[][..], &["--binding", "read.kiln"][..]] {
            let result = call(&j, "read", &[selection, &["-Fjson"]].concat(), 2);
            let report: Value = serde_json::from_str(result.err.lines().last().unwrap()).unwrap();
            assert_eq!(report["code"], "ERR_BINDING_NOT_FOUND");
            let problem = &report["problems"][0];
            assert_eq!(problem["code"], code);
            assert_eq!(
                problem["location"]["pointer"],
                format!("/bindings/read.kiln/data/{member}")
            );
            assert_eq!(
                problem["remedy"],
                json!({"kind":"bindingData","target":format!("/{member}")})
            );
            result.says(&[rule, cause]);
        }

        let text = j.run(&["validate", DOC, "--kinds"], 1);
        text.says(&[
            rule,
            cause,
            &format!("at /bindings/read.kiln/data/{member}"),
        ]);
        let validation = j.run(&["validate", DOC, "--kinds", "-Fjson"], 1).json();
        let entry = &validation["documents"][0]["kinds"][1];
        let finding = &entry["problems"][0];
        assert_eq!(finding["code"], code);
        assert_eq!(
            finding["location"]["pointer"],
            format!("/bindings/read.kiln/data/{member}")
        );
        assert_eq!(finding["remedy"]["target"], format!("/{member}"));

        doc["bindings"]["working"] = original["bindings"]["read.kiln"].clone();
        j.file(DOC, doc.to_string());
        for selection in [
            &[][..],
            &["--binding", "read.kiln", "--binding", "working"][..],
        ] {
            let preflight = call(&j, "read", &[selection, &["--preflight"]].concat(), 0);
            preflight.says(&["working", cause, rule]);
        }
    }

    // The schema checks the map at /input. The kind says which place is wrong.
    for (input, at, cause) in [
        (
            json!({"boddy":"x"}),
            "/input/boddy",
            "the input location is undefined",
        ),
        (
            json!({"query":{"a":7}}),
            "/input/query/a",
            "the slot must name an input member or hold one const member",
        ),
    ] {
        let mut doc = original.clone();
        doc["bindings"]["read.kiln"]["data"]["input"] = input;
        j.file(DOC, doc.to_string());
        let result = call(&j, "read", &["-Fjson"], 2);
        let report: Value = serde_json::from_str(result.err.lines().last().unwrap()).unwrap();
        let problem = &report["problems"][0];
        assert_eq!(problem["code"], code);
        assert_eq!(
            problem["location"]["pointer"],
            format!("/bindings/read.kiln/data{at}")
        );
        assert_eq!(problem["remedy"], json!({"kind":"bindingData","target":at}));
        result.says(&["does not satisfy its kind's schema", cause, rule]);
        let text = call(&j, "read", &[], 2);
        text.says(&["does not satisfy its kind's schema", cause, at]);
        assert!(!text.err.contains("accepted forms"), "{}", text.err);
    }

    let mut doc = original;
    doc["bindings"]["read.kiln"]["data"]["input"] = json!({"query":{"stockCode":{"const":"A"}}});
    j.file(DOC, doc.to_string());
    let validation = j.run(&["validate", DOC, "--kinds", "-Fjson"], 1).json();
    let problem = &validation["documents"][0]["kinds"][1]["problems"][0];
    assert_eq!(problem["code"], "openbindings.openapi.member-map-unusable");
    assert!(problem["message"].as_str().unwrap().contains("OA31-054"));
    j.finish();
}

#[test]
#[ignore = "requires a loopback response to inspect the request report"]
fn request_reports_mask_values_and_keep_query_names() {
    let j = Journey::new("keep a query name containing the sent value", 1);
    let service = &j.servers[0];
    let mut read = empty("read");
    read["parameters"] = json!([
        {"name":"since_timestamp_opt","in":"query","schema":{"type":"string"}},
        {"name":"credential-word-name","in":"query","schema":{"type":"string"}}
    ]);
    let mut spec = api("3.1.0", &service.url, json!({"/read":{"get":read}}));
    spec["components"] =
        json!({"securitySchemes":{"key":{"type":"apiKey","in":"header","name":"X-Key"}}});
    spec["security"] = json!([{"key":[]}]);
    add(&j, &spec);
    j.file(
        "context.json",
        json!({"credentials":{(&service.url):{"key":"credential-word"}}}).to_string(),
    );
    service.expect(
        Wire::new(
            "GET",
            "/read?since_timestamp_opt=timestamp_opt&credential-word-name=plain",
            "*/*",
        )
        .field("x-key", "credential-word"),
        Reply::new(503, "echoed timestamp_opt and credential-word")
            .field("Content-Type", "text/plain")
            .field("Retry-After", "5"),
    );
    let result = call(
        &j,
        "read",
        &[
            "--input",
            r#"{"since_timestamp_opt":"timestamp_opt","credential-word-name":"plain"}"#,
            "--context",
            "@context.json",
            "-Fjson",
        ],
        1,
    );
    let report: Value = serde_json::from_str(result.err.lines().last().unwrap()).unwrap();
    assert_eq!(
        report["diagnostic"]["request"],
        "GET /read?since_timestamp_opt=<masked>&<masked>-name=<masked>"
    );
    assert_eq!(
        report["diagnostic"]["content"],
        "echoed <masked> and <masked>"
    );
    assert!(!result.err.contains("credential-word"));
    result.says(&["wait 5 seconds before sending the call again"]);
    j.finish();
}

#[test]
#[ignore = "requires loopback requests with echoed values in redirect targets"]
fn redirect_targets_mask_sent_values_in_paths_and_query_names() {
    let mut j = Journey::new("mask ordinary values echoed in redirect targets", 1);
    let note = "ordinary-note-value";
    j.protect(&[note]);
    let service = &j.servers[0];
    let mut read = empty("read");
    read["parameters"] = json!([{"in":"query","name":"note","schema":{"type":"string"}}]);
    add(
        &j,
        &api("3.1.0", &service.url, json!({"/read":{"get":read}})),
    );
    let input = json!({"note":note}).to_string();
    for (location, masked) in [
        (format!("/landing/{note}"), "GET /landing/<masked>"),
        (
            format!("/landing?{note}=x"),
            "GET /landing?<masked>=<masked>",
        ),
    ] {
        for format in ["text", "json"] {
            service.expect(
                Wire::new("GET", format!("/read?note={note}"), "*/*"),
                Reply::new(302, "").field("Location", &location),
            );
            service.expect(Wire::new("GET", &location, "*/*"), Reply::new(500, ""));
            let result = call(&j, "read", &["--input", &input, "-F", format], 1);
            if format == "json" {
                let report: Value =
                    serde_json::from_str(result.err.lines().last().unwrap()).unwrap();
                assert_eq!(report["diagnostic"]["request"], masked);
                assert!(report["message"].as_str().unwrap().starts_with(masked));
            } else {
                result.says(&[&format!("error: {masked}:")]);
            }
        }
    }
    j.finish();
}

#[test]
#[ignore = "requires loopback responses echoing URL-encoded credentials"]
fn url_and_form_credential_echoes_are_masked_on_each_hop() {
    let mut j = Journey::new("mask encoded credential echoes in all reports", 1);
    let credential = "hdr secret/Value9";
    let lower = "hdr%20secret%2fValue9";
    let form = "hdr+secret%2FValue9";
    j.protect(&[credential, lower, form, "hdr+", "hdr%20"]);
    let service = &j.servers[0];
    let mut spec = api(
        "3.1.0",
        &service.url,
        json!({"/read":{"get":empty("read")}}),
    );
    spec["components"] =
        json!({"securitySchemes":{"key":{"type":"apiKey","in":"header","name":"X-Key"}}});
    spec["security"] = json!([{"key":[]}]);
    add(&j, &spec);
    j.file(
        "context.json",
        json!({"credentials":{(&service.url):{"key":credential}}}).to_string(),
    );
    for echoed in [lower, form] {
        let landing = format!("/landing/{echoed}");
        for redirected in [false, true] {
            for flags in [&[][..], &["-Fjson"], &["--frames", "-Fjson"]] {
                let wire = |path| Wire::new("GET", path, "*/*").field("x-key", credential);
                let target = if redirected {
                    service.expect(
                        wire("/read"),
                        Reply::new(302, "").field("Location", &landing),
                    );
                    landing.as_str()
                } else {
                    "/read"
                };
                service.expect(
                    wire(target),
                    Reply::new(503, format!("echoed {echoed}"))
                        .field("Content-Type", "text/plain")
                        .field("Retry-After", echoed),
                );
                let args = [&["--context", "@context.json"][..], flags].concat();
                let result = call(&j, "read", &args, 1);
                let request = if redirected {
                    "GET /landing/<masked>"
                } else {
                    "GET /read"
                };
                if flags.is_empty() {
                    result.says(&[&format!("error: {request}:"), "content: echoed <masked>"]);
                } else {
                    let report: Value =
                        serde_json::from_str(result.err.lines().last().unwrap()).unwrap();
                    assert_eq!(report["diagnostic"]["request"], request);
                    assert_eq!(report["diagnostic"]["retryAfter"], "<masked>");
                    assert_eq!(report["diagnostic"]["content"], "echoed <masked>");
                    assert!(
                        report["details"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .any(|line| line == "content: echoed <masked>")
                    );
                    if flags.contains(&"--frames") {
                        let terminal: Value =
                            serde_json::from_str(result.out.lines().last().unwrap()).unwrap();
                        assert_eq!(terminal["kind"], "error");
                        assert!(terminal["error"].get("message").is_none());
                    }
                }
            }
        }
    }
    j.finish();
}

#[test]
fn output_help_distinguishes_service_and_preparation_rejections() {
    let j = Journey::new("read the invocation report fields", 0);
    let help = j.run(&["help", "output"], 0).out;
    assert!(help.contains("diagnostic.request identifies a request ob dispatched"));
    assert!(help.contains("contextRejected means the binding asked again after receiving context"));
    assert!(help.contains("Read the kind's diagnostic.reason to distinguish a service rejection"));
    assert!(help.contains("a refusal during request preparation"));
    assert!(!help.contains("openbindings.openapi."));
    j.finish();
}

#[test]
fn piped_context_list_keeps_members_on_the_record_line() {
    let j = Journey::new("read one stored context record from a pipe", 0);
    add(
        &j,
        &api(
            "3.1.0",
            "https://kiln.example",
            json!({"/read":{"get":empty("read")}}),
        ),
    );
    let path = "binding-context-for-the-new-provider.obi.json";
    j.file(path, j.obi().to_string());
    j.input(
        &["context", "set", path, "kiln", "-"],
        Some(r#"{"server":{"baseUrl":"https://kiln.example"},"custom-member":true}"#),
        0,
    );
    let list = j.run(&["context", "list", path], 0).out;
    assert_eq!(list.lines().count(), 2, "{list}");
    assert!(
        list.lines()
            .nth(1)
            .unwrap()
            .contains("custom-member, server"),
        "{list}"
    );
    let narrow = j.at_columns(&["context", "list", path], "45").out;
    assert!(narrow.lines().count() > 2, "{narrow}");
    assert!(
        narrow.lines().all(|line| line.chars().count() <= 45),
        "{narrow}"
    );
    j.finish();
}

#[test]
fn input_checks_are_explicit_even_when_the_schema_rejects_a_member() {
    let j = Journey::new("check a value separately from preflight", 0);
    add(
        &j,
        &api(
            "3.1.0",
            "https://kiln.example",
            json!({"/read":{"get":empty("read")}}),
        ),
    );
    let mut doc = j.obi();

    doc["operations"]["read"]["input"] = json!({"type":"object","additionalProperties":false});
    j.file(DOC, doc.to_string());
    let input = r#"{"unknown":"extra"}"#;
    let failure = j.run(
        &["validate", DOC, "--operation", "read", "--input", input],
        1,
    );
    failure.says(&["at /unknown: additionalProperties:"]);
    let json = j.run(
        &[
            "validate",
            DOC,
            "--operation",
            "read",
            "--input",
            input,
            "-Fjson",
        ],
        1,
    );
    json.says(&["additionalProperties", "/unknown"]);
    let preflight = call(&j, "read", &["--input", input, "--preflight"], 0);
    assert!(!preflight.err.contains("additionalProperties"));
    j.finish();
}

#[test]
fn operation_lookup_suggests_a_unique_delimited_suffix() {
    let j = Journey::new("look up a generated operation key by its suffix", 0);
    add(
        &j,
        &api(
            "3.1.0",
            "https://kiln.example",
            json!({"/cats":{"get":empty("cats_findOne")}}),
        ),
    );
    let result = call(&j, "findOne", &["--preflight", "-Fjson"], 2);
    result.says(&["did you mean cats_findOne?"]);
    let report: Value = serde_json::from_str(result.err.lines().last().unwrap()).unwrap();
    assert_eq!(report["suggestion"], "cats_findOne");

    let mut doc = j.obi();
    doc["operations"]["dogs_findOne"] = json!({});
    j.file(DOC, doc.to_string());
    let result = call(&j, "findOne", &["--preflight", "-Fjson"], 2);
    let report: Value = serde_json::from_str(result.err.lines().last().unwrap()).unwrap();
    assert!(report.get("suggestion").is_none(), "{report}");
    j.finish();
}

#[test]
#[ignore = "serves failed OBI and description reads on loopback"]
fn url_read_errors_match_the_published_reports() {
    let j = Journey::new(
        "check HTTP read evidence and access advice against report schemas",
        1,
    );
    let server = &j.servers[0];
    for status in [401, 403, 429, 503] {
        let path = format!("/status/{status}");
        let url = format!("{}{path}", server.url);
        let wait = status >= 429;
        let reply = || {
            let reply = Reply::new(status, "");
            if wait {
                reply.field("Retry-After", "5")
            } else {
                reply
            }
        };
        for (args, accept) in [
            (
                vec!["validate", &url],
                "application/vnd.openbindings+json, application/json",
            ),
            (
                vec!["invoke", &url, "read"],
                "application/vnd.openbindings+json, application/json",
            ),
            (vec!["source", "add", DOC, "kiln", "--from", &url], "*/*"),
        ] {
            server.expect(
                Wire::new("GET", &path, accept).field(
                    "accept-encoding",
                    if args[0] == "source" {
                        "gzip, identity"
                    } else {
                        "identity"
                    },
                ),
                reply(),
            );
            let result = j.run(&[&args[..], &["-F", "json"]].concat(), 2);
            let report = if args[0] == "validate" {
                let report = result.json();
                super::runner::check_report_schema(&report, "validate.json");
                report["documents"][0]["error"].clone()
            } else {
                let report: Value =
                    serde_json::from_str(result.err.lines().last().unwrap()).unwrap();
                super::runner::check_report_schema(&report, "command-error.json");
                report
            };
            let asks = status == 401;
            let reason = if asks { "sign-in" } else { "http-status" };
            assert_eq!(report["reason"], reason);
            assert_eq!(report["status"], status);
            if wait {
                assert_eq!(report["retryAfter"], "5");
            } else if asks {
                assert!(report.get("retryAfter").is_none());
                result.says(&["asks for sign-in (401)", "with a tool that"]);
                assert!(!result.err.contains("Bearer"));
            } else {
                assert!(report.get("retryAfter").is_none());
                let access = match args[0] {
                    "source" => "check your access to the",
                    _ => "a sign-in may be needed",
                };
                result.says(&[&format!("refused access (HTTP {status})"), access]);
                assert!(!result.err.contains("retry the read"));
                assert!(!result.err.contains("asks for sign-in"));
            }
        }
    }
    j.finish();
}

#[test]
fn early_invocation_deadlines_match_the_published_report() {
    let j = Journey::new("check invocation deadlines before sending a request", 0);
    add(
        &j,
        &api(
            "3.1.0",
            "https://kiln.example",
            json!({"/read":{"get":empty("read")}}),
        ),
    );
    let check = |args: &[&str], code, phase, seconds, kind: Option<&str>| {
        let result = call(&j, "read", &[&["-Fjson"], args].concat(), code);
        let report: Value = serde_json::from_str(result.err.lines().last().unwrap()).unwrap();
        super::runner::check_report_schema(&report, "command-error.json");
        let diagnostic = &report["diagnostic"];
        assert_eq!(diagnostic["reason"], "deadline");
        assert_eq!(diagnostic["phase"], phase);
        assert_eq!(diagnostic["limit"], "caller-deadline");
        assert_eq!(diagnostic["limitSeconds"], seconds);
        assert_eq!(diagnostic["kind"].as_str(), kind);
        assert!(diagnostic.get("status").is_none());
        assert_eq!(report["mayHaveTakenEffect"], false);
    };
    check(
        &["--timeout", "1ns", "--preflight"],
        4,
        "preflight",
        1e-9,
        None,
    );
    check(&["--timeout", "1ns"], 2, "call-preparation", 1e-9, None);

    // Let ob create its own private lock file with the native permissions.
    j.input(&["context", "set", DOC, "kiln", "-"], Some("{}"), 0);
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(j.path("config/contexts/.lock"))
        .unwrap();
    lock.lock().unwrap();
    check(
        &["--timeout", "300ms"],
        2,
        "context-lock",
        0.3,
        Some(KIND31),
    );
    j.finish();
}

#[test]
fn invoke_caps_lookup_lists_in_text_and_keeps_every_item_in_json() {
    let j = Journey::new("list unread Path Items and keys sharing an upstream ID", 0);
    let location = "https://kiln.example/service.json";
    let mut paths = serde_json::Map::new();
    for n in 0..11 {
        paths.insert(
            format!("/m{n:02}"),
            json!({"$ref":format!("./other{n:02}.json")}),
        );
        paths.insert(format!("/split{n:02}"), json!({"get":empty("same")}));
    }
    let mut spec = api("3.1.0", "https://kiln.example", Value::Object(paths));
    spec["paths"]["/m00"]["$ref"] = json!("./other00.json#/path");
    j.file("service.json", spec.to_string());
    j.run(
        &[
            "source",
            "add",
            DOC,
            "kiln",
            "--from",
            "service.json",
            "--location",
            location,
            "--pull",
        ],
        0,
    );

    for (op, detail, count) in [
        ("absent", "has an unread Path Item", 11),
        ("same", ": GET /split", 11),
    ] {
        let text = call(&j, op, &[], 2);
        assert_eq!(text.err.matches(detail).count(), 10, "{}", text.err);
        assert!(text.err.contains("and 1 more; -F json lists them all"));
        let result = call(&j, op, &["-Fjson"], 2);
        let report: Value = serde_json::from_str(result.err.lines().last().unwrap()).unwrap();
        super::runner::check_report_schema(&report, "command-error.json");
        assert_eq!(
            report["details"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|line| line.as_str().unwrap().contains(detail))
                .count(),
            count
        );
        if op == "same" {
            assert_eq!(report["candidates"].as_array().unwrap().len(), count);
        } else {
            text.says(&[r#"has an unread Path Item at "/m00" (at /paths/~1m00/$ref), which needs https://kiln.example/other00.json"#]);
            let hint = text
                .err
                .lines()
                .find_map(|line| {
                    line.strip_prefix("hint: ob ")
                        .and_then(|line| line.strip_suffix(" shows what the source left out"))
                })
                .unwrap();
            let words = shlex::split(hint).unwrap();
            let report = j
                .run(&words.iter().map(String::as_str).collect::<Vec<_>>(), 0)
                .json();
            assert_eq!(
                report["sources"][0]["report"]["omitted"]
                    .as_array()
                    .unwrap()
                    .len(),
                count
            );
        }
    }
    j.finish();
}

#[test]
fn a_version_refusal_shows_the_version_finding_first() {
    let j = Journey::new("explain the invalid version before unrelated findings", 0);
    j.file(DOC, r#"{"openbindings":"0.2"}"#);
    let result = j.run(&["fmt", DOC], 3);
    let detail = result.err.lines().nth(1).unwrap();
    assert!(
        detail.contains("OBI-03: openbindings must be a SemVer 2.0.0 string (at /openbindings)"),
        "{detail}"
    );
    result.says(&[
        "2 other findings",
        &format!("ob validate {DOC} lists the findings"),
    ]);
    j.finish();
}

#[test]
#[ignore = "stalls loopback response bodies after sending headers"]
fn body_deadlines_match_the_published_report_and_keep_received_status() {
    use std::time::Duration;
    let j = Journey::new(
        "check deadlines after an OBI or service sends HTTP headers",
        2,
    );
    let server = &j.servers[0];
    add(
        &j,
        &api(
            "3.1.0",
            &server.url,
            json!({"/read":{"get":output("read", JSON, json!({}))}}),
        ),
    );
    let obi_host = &j.servers[1];
    let url = format!("{}/obi.json", obi_host.url);
    for (host, document, path, accept, encoding, status, code, phase) in [
        (
            obi_host,
            &url[..],
            "/obi.json",
            "application/vnd.openbindings+json, application/json",
            "identity",
            2,
            "ERR_DOCUMENT_UNREADABLE",
            "document-read",
        ),
        (
            server,
            DOC,
            "/read",
            JSON,
            "gzip, identity",
            1,
            "ERR_CANCELLED",
            "response-body",
        ),
    ] {
        host.expect(
            Wire::new("GET", path, accept).field("accept-encoding", encoding),
            json_reply(&json!({})).body_delayed(Duration::from_millis(900)),
        );
        let result = j.run(
            &[
                "invoke",
                document,
                "read",
                "--no-input",
                "--timeout",
                "400ms",
                "-Fjson",
            ],
            status,
        );
        let report: Value = serde_json::from_str(result.err.lines().last().unwrap()).unwrap();
        super::runner::check_report_schema(&report, "command-error.json");
        assert_eq!(report["code"], code);
        let diagnostic = &report["diagnostic"];
        assert_eq!(diagnostic["reason"], "deadline");
        assert_eq!(diagnostic["phase"], phase);
        assert_eq!(diagnostic["limit"], "caller-deadline");
        assert_eq!(diagnostic["limitSeconds"], 0.4);
        assert_eq!(diagnostic["status"], 200);
        if document == DOC {
            assert_eq!(diagnostic["kind"], KIND31);
            assert!(report.get("status").is_none());
        } else {
            assert_eq!(report["reason"], "deadline");
            assert_eq!(report["status"], 200);
            assert!(diagnostic.get("kind").is_none());
        }
    }
    j.finish();
}

#[test]
#[ignore = "records the JSON request after the media-selector refusal"]
fn media_and_unsafe_retry_reports_match_the_published_schema() {
    let j = Journey::new("check the media-selector and Retry-After hints", 1);
    let server = &j.servers[0];
    let schema = json!({"type":"object","properties":{"name":{"type":"string"}}});
    let mut operation = empty("read");
    body(&mut operation, JSON, schema.clone());
    operation["requestBody"]["content"]["text/plain"] = json!({"schema":schema});
    let spec = api("3.1.0", &server.url, json!({"/read":{"post":operation}}));
    let mut document = json!({
        "openbindings":"0.2.0",
        "operations":{"read":{"input":{
            "type":"object","properties":{"payload":schema},"required":["payload"]
        }}},
        "sources":{"kiln":{"kind":KIND31,"data":{"document":spec}}},
        "bindings":{"read.kiln":{"operation":"read","source":"kiln","data":{
            "path":"/read","method":"post","media":"text/plain","input":{"body":"payload"}
        }}}
    });
    let args = ["--input", r#"{"payload":{"name":"x"}}"#, "-Fjson"];
    j.file(DOC, document.to_string());
    let result = call(&j, "read", &args, 3);
    let report: Value = serde_json::from_str(result.err.lines().last().unwrap()).unwrap();
    super::runner::check_report_schema(&report, "command-error.json");
    assert_eq!(
        report["hints"][0],
        r#"to keep the operation's input and send it as JSON, set /bindings/read.kiln/data/media to "application/json""#
    );

    document["bindings"]["read.kiln"]["data"]["media"] = json!(JSON);
    j.file(DOC, document.to_string());
    for status in [429, 503] {
        server.expect(
            Wire::new("POST", "/read", "*/*").body(JSON, r#"{"name":"x"}"#),
            Reply::new(status, "").field("Retry-After", "5"),
        );
        let result = call(&j, "read", &args, 1);
        let report: Value = serde_json::from_str(result.err.lines().last().unwrap()).unwrap();
        super::runner::check_report_schema(&report, "command-error.json");
        assert_eq!(report["mayHaveTakenEffect"], true);
        assert_eq!(report["diagnostic"]["status"], status);
        assert_eq!(report["diagnostic"]["retryAfter"], "5");
        assert_eq!(
            report["hints"][0],
            "check whether the call took effect before sending it again"
        );
    }
    j.finish();
}

#[test]
#[ignore = "requires a loopback socket to verify the request count and body"]
fn native_receipts_and_explicit_computation_across_the_three_previews() {
    for version in ["3.0.4", "3.1.2", "3.2.1"] {
        let mut j = Journey::new(format!("expressions on {version}"), 1);
        // Identify the source by its index without logging the protected text.
        // Keep the original marker for input and for any partial disclosure.
        j.protect(&[
            "synthetic-private-value-body",
            "synthetic-private-value-header",
            "synthetic-private-value-missing",
            "synthetic-private-value",
        ]);
        let service = &j.servers[0];
        let mut write = output("write", JSON, json!({"type":"object"}));
        body(&mut write, JSON, json!({"type":"object"}));
        add(
            &j,
            &api(version, &service.url, json!({"/write":{"post":write}})),
        );
        let mut doc = j.obi();
        doc["operations"]["write"] = json!({"input":{"type":"object"},"output":{}});
        // Native placement is the only step allowed to see the wide id.
        // Choose just the id and the public Retry-After field from either answer.
        let data = json!({"path":"/write","method":"post",
            "input":{"body":"request"},
            "output":{"receipt":true,"pointer":"/id","headers":["Retry-After"]},
            "failure":["429","500"]});
        doc["bindings"]["write.kiln"]["data"] = data.clone();
        j.file(DOC, doc.to_string());
        validate(&j);
        let input =
            r#"{"request":{"nested":{"id":9007199254740993}},"secret":"synthetic-private-value"}"#;
        let wire = || {
            Wire::new("POST", "/write", JSON).body(JSON, r#"{"nested":{"id":9007199254740993}}"#)
        };
        let invoke = |exit| call(&j, "write", &["--input", input, "-Fjson"], exit);
        let ready = call(&j, "write", &["--preflight"], 0);
        assert_eq!(ready.json()["binding"], "write.kiln");
        for status in [200, 429] {
            service.expect(
                wire(),
                Reply::new(
                    status,
                    r#"{"id":9007199254740993,"private":"synthetic-private-value-body"}"#,
                )
                .field("Content-Type", JSON)
                .field("X-Private", "synthetic-private-value-header")
                .field("Retry-After", "17"),
            );
            assert_eq!(
                invoke(0).json(),
                json!({"status":status,"body":9007199254740993_u64,"headers":{"retry-after":"17"}})
            );
        }
        // A missing request member fails before dispatch. An absent selected
        // response location fails after dispatch, even on a handled non-2xx.
        let refused = call(&j, "write", &["--input", "{}", "-Fjson"], 3);
        let report: Value = serde_json::from_str(refused.err.lines().last().unwrap()).unwrap();
        assert_eq!(report["code"], "ERR_REFUSED", "{report}");
        assert_eq!(report["mayHaveTakenEffect"], false);
        assert_eq!(
            report["diagnostic"]["reason"], "openbindings.openapi.body-required-absent",
            "{report}"
        );
        assert_eq!(report["diagnostic"]["remedy"]["target"], "/request");
        for status in [200, 500] {
            service.expect(
                wire(),
                Reply::new(status, r#"{"private":"synthetic-private-value-missing"}"#)
                    .field("Content-Type", JSON),
            );
            let stopped = invoke(1);
            let report: Value = serde_json::from_str(stopped.err.lines().last().unwrap()).unwrap();
            assert_eq!(report["code"], "openbindings.openapi.response", "{report}");
            assert_eq!(report["diagnostic"]["status"], status);
            assert_eq!(
                report["diagnostic"]["remedy"]["target"], "/output/pointer",
                "{report}"
            );
            assert_eq!(report["mayHaveTakenEffect"], true);
        }
        // A decode failure comes before selection. Do not echo excluded
        // content in diagnostics, even when the selected header exists.
        for output in [
            json!({"header":{"X-Id":"id"}}),
            json!({"receipt":true,"body":false}),
            json!({"pointer":"/id"}),
        ] {
            doc["bindings"]["write.kiln"]["data"]["output"] = output;
            j.file(DOC, doc.to_string());
            service.expect(
                wire(),
                Reply::new(200, r#"{"private":"synthetic-private-value-missing""#)
                    .field("Content-Type", JSON)
                    .field("X-Id", "ok"),
            );
            let stopped = invoke(1);
            assert!(stopped.out.is_empty());
            let report: Value = serde_json::from_str(stopped.err.lines().last().unwrap()).unwrap();
            assert_eq!(report["code"], "openbindings.openapi.response");
            assert_eq!(report["diagnostic"]["status"], 200);
            assert_eq!(report["mayHaveTakenEffect"], true);
        }
        // Each old program is rejected in its own slot before any request.
        for (member, failure) in [
            ("input", "$error(secret)"),
            ("output", "$error(id)"),
            ("failure", "$error(id)"),
        ] {
            for expr in [
                failure,
                "($o:={'a':1};$clone:=function($v){$v};$o ~> |$|{'b':2}|)",
                "($x:=1;$read:=function(){$x};[$x:=2,$read()][1])",
                "($down:=function($n){$n=0 ? 0 : $down($n - 1)};$down(10000000))",
            ] {
                doc["bindings"]["write.kiln"]["data"] = data.clone();
                doc["bindings"]["write.kiln"]["data"][member] = json!(expr);
                j.file(DOC, doc.to_string());
                for failed in [call(&j, "write", &["--preflight", "-Fjson"], 2), invoke(2)] {
                    let report: Value =
                        serde_json::from_str(failed.err.lines().last().unwrap()).unwrap();
                    assert_eq!(report["code"], "ERR_BINDING_NOT_FOUND", "{report}");
                    assert_eq!(report["mayHaveTakenEffect"], false);
                    assert_eq!(
                        report["problems"][0]["code"],
                        "openbindings.openapi.binding-data-invalid"
                    );
                    assert_eq!(
                        report["problems"][0]["remedy"]["target"],
                        format!("/{member}")
                    );
                    assert_eq!(
                        report["problems"][0]["location"]["pointer"],
                        format!("/bindings/write.kiln/data/{member}")
                    );
                    failed.says(&["embedded expressions are retired", "OA31-024"]);
                }
            }
        }
        // Computations are explicit operations. Only a small id goes through
        // the evaluator. The request still carries the exact original integer.
        doc["bindings"]["write.kiln"]["data"] = data;
        doc["sources"]["math"] = json!({"kind":"local.jsonata.r2"});
        doc["sources"]["flow"] = json!({"kind":"local.operation-graph.r1"});
        doc["operations"]["interpret"] = json!({});
        doc["operations"]["record"] = json!({});
        doc["bindings"]["record.flow"] = json!({"operation":"record","source":"flow","data":{
            "nodes":{"send":{"operation":"write"},"read":{"operation":"interpret"}},
            "edges":[["$input","send"],["send","read"],["read","$output"]]
        }});
        doc["bindings"]["interpret.math"] = json!({"operation":"interpret","source":"math","data":
            "status=429 ? {'rejected':status,'wait':headers.'retry-after'} : {'id':body,'status':status,'epoch':$toMillis('0001-01-01Z')}"});
        j.file(DOC, doc.to_string());
        let record = || call(&j, "record", &["--input", input, "-Fjson"], 0);
        for (status, expected) in [
            (200, json!({"id":7,"status":200,"epoch":978307200000_i64})),
            (429, json!({"rejected":429,"wait":"17"})),
        ] {
            service.expect(
                wire(),
                Reply::new(status, r#"{"id":7}"#)
                    .field("Content-Type", JSON)
                    .field("Retry-After", "17"),
            );
            assert_eq!(record().json(), expected);
        }
        doc["bindings"]["write.kiln"]["data"]
            .as_object_mut()
            .unwrap()
            .remove("output");
        doc["bindings"]["interpret.math"]["data"] = json!(
            "($f:=function(){1};{'copy':($clone:=function($o){{'c':1}};{'a':1} ~> |$|{'b':2,'pos':($r:=/b*/;$r(a).start)}|),'same':$distinct($f)=$f,'wrapped':$contains((function(){$replace('abc','b',$distinct($string))})(),'async function')})"
        );
        j.file(DOC, doc.to_string());
        service.expect(wire(), json_reply(&json!({})));
        assert_eq!(
            record().json(),
            json!({"same":false,"wrapped":true,"copy":{"c":1,"b":2,"pos":0}})
        );
        for (expression, expected) in [("missing", ""), ("null", "null")] {
            doc["bindings"]["interpret.math"]["data"] = json!(expression);
            j.file(DOC, doc.to_string());
            service.expect(wire(), json_reply(&json!({})));
            assert_eq!(record().out.trim(), expected);
        }
        j.finish();
    }
}
