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
    for (member, value, rule, code, cause, status) in [
        (
            "media",
            "image/*",
            "OA31-024",
            "binding-data-invalid",
            "media is not a media type with no *",
            1,
        ),
        (
            "input",
            "$",
            "OA31-043",
            "adaptation-unimplemented",
            "fills request slots",
            0,
        ),
        (
            "output",
            "$",
            "OA31-045",
            "adaptation-unimplemented",
            "spreads an object's members",
            0,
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
            assert_eq!(problem["code"], format!("openbindings.openapi.{code}"));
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

        let text = j.run(&["validate", DOC, "--kinds"], status);
        text.says(&[
            rule,
            cause,
            &format!("at /bindings/read.kiln/data/{member}"),
        ]);
        let validation = j
            .run(&["validate", DOC, "--kinds", "-Fjson"], status)
            .json();
        let entry = &validation["documents"][0]["kinds"][1];
        let finding = &entry[if status == 0 { "warnings" } else { "problems" }][0];
        assert_eq!(finding["code"], format!("openbindings.openapi.{code}"));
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
        "GET /read?since_timestamp_opt=<masked>&<masked>-name=plain"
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
        (format!("/landing?{note}=1"), "GET /landing?<masked>=1"),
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
fn input_refusals_report_the_keyword_and_keep_alternative_details_bounded() {
    let j = Journey::new("inspect rejected inputs before dispatch", 0);
    add(
        &j,
        &api(
            "3.1.0",
            "https://kiln.example",
            json!({"/read":{"get":empty("read")}}),
        ),
    );
    let mut doc = j.obi();
    let schema_hint = format!("ob show {DOC} read shows its input schema");

    doc["operations"]["read"]["input"] = json!({"type":"object","additionalProperties":false});
    j.file(DOC, doc.to_string());
    let args = ["--input", r#"{"unknown":"extra"}"#];
    let failure = call(&j, "read", &args, 3);
    failure.says(&["at /unknown: additionalProperties:", &schema_hint]);
    let failure = call(&j, "read", &[&args[..], &["-Fjson"]].concat(), 3);
    let json: Value = serde_json::from_str(failure.err.lines().last().unwrap()).unwrap();
    assert_eq!(json["problems"][0]["code"], "additionalProperties");
    assert_eq!(json["problems"][0]["location"]["pointer"], "/unknown");

    doc["operations"]["read"]["input"] = json!({"anyOf":[{"type":"integer"},{"type":"string"}]});
    j.file(DOC, doc.to_string());
    let failure = call(&j, "read", &["--input", "true"], 3);
    failure.says(&["one of 2 failing alternatives", &schema_hint]);
    assert!(!failure.err.contains("the closest of"));

    let choices: Vec<_> = (0..30).map(|n| format!("choice-{n:02}")).collect();
    doc["operations"]["read"]["input"] = json!({"enum":choices});
    j.file(DOC, doc.to_string());
    for format in ["text", "json"] {
        let failure = call(&j, "read", &["--input", r#""rejected""#, "-F", format], 3);
        failure.says(&["rejected", "choice-09", "and 20 more", &schema_hint]);
        assert_eq!(failure.err.matches("choice-00").count(), 1);
        assert!(!failure.err.contains("choice-10"));
    }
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
