use super::{
    http::{Reply, Wire},
    openapi::*,
    runner::{DOC, Journey},
};
use serde_json::{Value, json};

#[test]
fn current_rows_are_capped_in_text_and_complete_in_json() {
    let j = Journey::new("check twelve current bindings", 0);
    let mut paths = json!({});
    for i in 0..12 {
        let op = format!("op{i:02}");
        let mut operation = empty(&op);
        if i == 11 {
            operation["deprecated"] = json!(true);
        }
        paths[format!("/{op}")] = json!({"get":operation});
    }
    add(&j, &api("3.0.3", "https://example.org", paths));
    j.run(&["help", "pulling-sources"], 0).says(&[
        "ten current entries per source",
        "reportAfterApply (the pull after --apply)",
        "reasons for partial reads",
    ]);
    let args = ["source", "pull", DOC, "kiln", "--check"];
    let text = j.run(&args, 0);
    assert_eq!(
        text.out
            .lines()
            .filter(|l| l.trim_start().starts_with("current "))
            .count(),
        10
    );
    text.says(&["and 2 more current entries, including 1 with notices; -F json lists them all"]);
    assert!(!text.out.contains("op11.kiln"));
    let json = j.run(&[&args[..], &["-Fjson"]].concat(), 0).json();
    assert_eq!(
        json["sources"][0]["report"]["existing"]
            .as_array()
            .unwrap()
            .len(),
        12
    );
    let notices = &json["sources"][0]["report"]["existing"][11]["notices"];
    assert_eq!(
        notices[0]["code"],
        "openbindings.openapi.deprecated-operation"
    );
    j.finish();
}

#[test]
fn named_writes_group_losses_for_selected_additions_only() {
    let j = Journey::new("scope grouped media and form losses to selected rows", 0);
    let mut spec = api(
        "3.1.0",
        "https://example.test",
        json!({"/read":{"get":empty("read")}}),
    );
    add(&j, &spec);
    let with_media = |name| {
        json!({
            "operationId": name,
            "responses": {"200": {"description":"OK", "content": {
                "application/json":{"schema":{"type":"integer"}},
                "text/plain":{"schema":{"type":"string"}}
            }}}
        })
    };
    for name in ["first", "second"] {
        let mut operation = with_media(name);
        body(
            &mut operation,
            "multipart/form-data",
            json!({"type":"object","properties":{"file":{"type":"string","format":"binary"}}}),
        );
        spec["paths"][format!("/{name}")] = json!({"post":operation});
    }
    spec["paths"]["/read"]["get"] = with_media("read");
    j.file("accounts.json", spec.to_string());
    j.run(
        &[
            "source",
            "add",
            DOC,
            "kiln",
            "--from",
            "accounts.json",
            "--replace",
        ],
        0,
    );
    let pull = ["source", "pull", DOC, "kiln"];
    let draft = j.run(
        &[&pull[..], &["--add", "first.kiln", "--dry-run"]].concat(),
        0,
    );
    for code in ["response-media-chosen", "form-member-octets"] {
        let matching: Vec<_> = draft
            .err
            .lines()
            .filter(|line| line.contains(code))
            .collect();
        assert_eq!(matching.len(), 1, "{}", draft.err);
        assert!(matching[0].contains("bindings/first.kiln"), "{}", draft.err);
    }
    let applied = j.run(&[&pull[..], &["--apply=bindings/read.kiln"]].concat(), 0);
    assert!(
        !applied.err.contains("form-member-octets"),
        "{}",
        applied.err
    );
    assert!(
        !applied
            .err
            .lines()
            .any(|line| line.starts_with("warning:") && line.contains("response-media-chosen")),
        "{}",
        applied.err
    );
    let report = j.run(&[&pull[..], &["--add", "first.kiln", "-Fjson"]].concat(), 0);
    let data = report.json();
    let added = data["sources"][0]["report"]["added"].as_array().unwrap();
    assert_eq!(added.len(), 2);
    for row in added {
        let losses = row["lossy"].as_array().unwrap();
        for code in ["response-media-chosen", "form-member-octets"] {
            assert!(
                losses
                    .iter()
                    .any(|loss| loss["reasonCode"].as_str().unwrap().ends_with(code)),
                "{row}"
            );
        }
    }
    j.finish();
}

#[test]
fn unsupported_declaration_names_its_location_in_pull_and_prune() {
    let j = Journey::new("locate an unsupported form declaration", 0);
    let mut paths = json!({});
    for name in ["first", "second"] {
        let mut op = empty(name);
        body(
            &mut op,
            "multipart/form-data",
            json!({"type":"object","properties":["v"]}),
        );
        paths[format!("/{name}")] = json!({"post":op});
    }
    let report = add(&j, &api("3.1.1", "https://example.org", paths));
    let pointers = [
        "/paths/~1first/post/requestBody/content/multipart~1form-data/schema/properties",
        "/paths/~1second/post/requestBody/content/multipart~1form-data/schema/properties",
    ];
    report.says(&pointers);
    j.run(&["source", "pull", DOC, "kiln", "--prune"], 3)
        .says(&pointers);
    j.finish();
}

#[test]
fn exclusions_share_a_heading_and_keep_each_operations_reason() {
    for (count, distinct) in [(11, true), (177, false)] {
        let j = Journey::new("group omitted operations by cause", 0);
        let mut paths = json!({});
        for index in 0..count {
            let reference = if distinct {
                format!("resources/{index}.yaml")
            } else {
                "same.yaml".into()
            };
            paths[format!("/op{index}")] =
                json!({"get":{"operationId":format!("op{index}"),"$ref":reference}});
        }
        let report = add(&j, &api("3.0.4", "https://example.test", paths));
        let heading = format!("implementation-unsupported {count} items");
        assert_eq!(report.err.matches(&heading).count(), 1, "{}", report.err);
        if distinct {
            for index in 0..count {
                let line = report
                    .err
                    .lines()
                    .find(|line| line.contains(&format!("operations/op{index} at ")))
                    .unwrap();
                assert!(line.contains(&format!("resources/{index}.yaml")), "{line}");
            }
        } else {
            assert_eq!(report.err.matches(r#""$ref": "same.yaml""#).count(), 1);
            report.says(&["and 167 more"]);
        }
        j.finish();
    }
}

#[test]
fn a_rare_omission_sentence_is_visible_before_repeated_targets_fill_the_cap() {
    let j = Journey::new("show both omission sentences", 0);
    let mut paths = json!({});
    for i in 0..25 {
        let reference = if i == 24 {
            "different.yaml"
        } else {
            "same.yaml"
        };
        paths[format!("/op{i:02}")] =
            json!({"get":{"operationId":format!("op{i:02}"),"$ref":reference}});
    }
    let report = add(&j, &api("3.0.4", "https://example.test", paths));
    for needle in [
        "implementation-unsupported 25 items",
        r#""$ref": "same.yaml""#,
        r#""$ref": "different.yaml""#,
        "operations/op24",
    ] {
        assert_eq!(report.err.matches(needle).count(), 1, "{}", report.err);
    }
    report.says(&["and 16 more"]);
    let check = j
        .run(&["source", "pull", DOC, "kiln", "--check", "-Fjson"], 0)
        .json();
    let warning = check["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|w| {
            w["message"]
                .as_str()
                .unwrap()
                .contains("implementation-unsupported 25 items")
        })
        .unwrap();
    let details = warning["details"].as_array().unwrap();
    assert_eq!(details.len(), 25);
    for (index, detail) in details.iter().enumerate() {
        let detail = detail.as_str().unwrap();
        assert!(
            detail.starts_with(&format!("operations/op{index:02} at ")),
            "{detail}"
        );
        assert!(
            detail.contains(if index == 24 {
                "different.yaml"
            } else {
                "same.yaml"
            }),
            "{detail}"
        );
    }
    assert_eq!(
        check["sources"][0]["report"]["omitted"]
            .as_array()
            .unwrap()
            .len(),
        25
    );
    j.finish();
}

#[test]
#[ignore = "requires a loopback socket to call the usable part of a description"]
fn explain_exclusions() {
    let j = Journey::new("pull the usable part of a publisher's catalogue", 1);
    let host = &j.servers[0];
    let mut dup = empty("shelf_pong");
    let param = json!({"in":"query","name":"shelf","schema":{"type":"string"}});
    dup["parameters"] = json!([param, param]);
    let mut both = empty("both");
    both["security"] = json!([{"first":[],"second":[]}]);
    let mut paths = json!({"/dupe":{"get":dup},"/misplaced/{id}":{"get":empty("withoutId")},
        "/both":{"get":both},"/#fire":{"get":empty("fragment")},"/ping":{"get":empty("shelf/ping")}});
    let mut schemas = json!({});
    for i in 0..13 {
        let schema = format!("Clay{i:02}");
        schemas[&schema] = json!({"type":"integer"});
        let mut op = output(
            &format!("tile{i}"),
            JSON,
            json!({"$ref":format!("#/components/schemas/{schema}")}),
        );
        op["responses"]["200"]["headers"] = json!({"ETag":{"schema":{"type":"string"}}});
        paths[format!("/tile{i}")] = json!({"get":op});
    }
    let mut spec = api("3.1.0", &host.url, paths);
    spec["components"] = json!({"securitySchemes":{"first":{"type":"http","scheme":"basic"},"second":{"type":"http","scheme":"bearer"}}});
    spec["components"]["schemas"] = schemas;
    let report = add(&j, &spec);
    report.says(&[
        "shelf",
        "query",
        "OA31-029",
        "OA31-031",
        "OA31-098",
        "openbindings.openapi.paths-key-components",
        "shelf/ping",
        "shelf_ping",
        "and 3 more",
    ]);
    assert!(
        report
            .err
            .lines()
            .any(|l| l.contains("schemas/Clay00") && l.contains("and 3 more")),
        "{}",
        report.err
    );
    let doc = j.obi();
    for key in ["shelf_pong", "withoutId", "both"] {
        assert!(doc["operations"].get(key).is_none(), "{key}");
    }
    assert_eq!(doc["bindings"]["fragment.kiln"]["data"]["path"], "/#fire");
    host.expect(Wire::new("GET", "/", "*/*"), Reply::new(204, ""));
    call(&j, "fragment", &[], 0);
    let grouped = j
        .run(&["source", "pull", DOC, "--check", "-F", "json"], 0)
        .json();
    let report = &grouped["sources"][0]["report"];
    assert!(
        report["omitted"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["status"] == "excluded" && v.to_string().contains("OA31-098"))
    );
    let missing = call(&j, "shelf_pong", &[], 2);
    missing.says(&[
        "Source kiln omitted \"shelf_pong\"",
        &format!("ob source pull {DOC} kiln --check shows proposals and unmatched bindings"),
    ]);
    assert!(!missing.err.contains("did you mean shelf_ping?"));
    // Exercise loss reporting again on a fresh pull, where every binding is added.
    j.run(&["init", "copy.obi"], 0);
    let added = j
        .run(
            &[
                "source",
                "add",
                "copy.obi",
                "kiln",
                "--from",
                "service.json",
                "--pull",
                "-F",
                "json",
            ],
            0,
        )
        .json();
    let warnings = added["warnings"].as_array().unwrap();
    let group = warnings
        .iter()
        .find(|w| w["message"].as_str().unwrap().contains("13 bindings"))
        .unwrap();
    assert_eq!(group["details"].as_array().unwrap().len(), 13);
    host.expect(Wire::new("GET", "/ping", "*/*"), Reply::new(204, ""));
    call(&j, "shelf_ping", &[], 0);
    j.finish();
}

#[test]
#[ignore = "requires a loopback socket for a partial catalogue"]
fn unused_conflict() {
    let j = Journey::new(
        "check a curated catalogue with one unbound conflicting offer",
        1,
    );
    let host = &j.servers[0];
    add(
        &j,
        &api(
            "3.1.2",
            &host.url,
            json!({"/ping":{"get":empty("ping")},"/read":{"get":output("read",JSON,json!({"type":"integer"}))}}),
        ),
    );
    let mut doc = j.obi();
    doc["bindings"].as_object_mut().unwrap().remove("read.kiln");
    doc["operations"]["read"]["output"] = json!({"type":"string"});
    j.file(DOC, doc.to_string());
    j.run(&["source", "pull", DOC, "kiln", "--check"], 0)
        .says(&["conflict", "outside what the document binds"]);
    assert_eq!(j.obi(), doc);
    host.expect(Wire::new("GET", "/ping", "*/*"), Reply::new(204, ""));
    call(&j, "ping", &[], 0);
    j.finish();
}

#[test]
#[ignore = "requires a loopback socket to compare fresh and previously pulled requests"]
fn a_saved_body_member_still_sends_the_publishers_request() {
    for version in ["3.0.4", "3.1.2"] {
        let j = Journey::new(format!("check and call a saved {version} binding"), 1);
        let host = &j.servers[0];
        let note =
            json!({"type":"object","properties":{"body":{"type":"string"}},"required":["body"]});
        let mut op = empty("write");
        body(&mut op, JSON, note.clone());
        add(&j, &api(version, &host.url, json!({"/notes":{"post":op}})));

        let input = |member: &str| {
            json!({
                "type":"object", "properties":{(member):note}, "required":[member],
                "additionalProperties":false
            })
        };
        let mut doc = j.obi();
        assert_eq!(doc["operations"]["write"]["input"], input("payload"));
        assert_eq!(
            doc["bindings"]["write.kiln"]["data"]["input"],
            json!({"body":"payload"})
        );
        let request = Wire::new("POST", "/notes", "*/*").body(JSON, r#"{"body":"clay"}"#);
        host.expect(request.clone(), Reply::new(204, ""));
        call(
            &j,
            "write",
            &["--input", r#"{"payload":{"body":"clay"}}"#],
            0,
        );

        // The previous pull wrote this input schema and binding map.
        doc["operations"]["write"]["input"] = input("body");
        doc["bindings"]["write.kiln"]["data"]["input"] = json!({"body":"body"});
        j.file(DOC, doc.to_string());
        let check = j
            .run(&["source", "pull", DOC, "--check", "-Fjson"], 0)
            .json();
        assert_eq!(
            check["sources"][0]["report"]["existing"],
            json!([{"binding":"write.kiln","status":"current"}])
        );
        j.run(&["source", "pull", DOC], 0);
        assert_eq!(j.obi(), doc);
        host.expect(request, Reply::new(204, ""));
        call(&j, "write", &["--input", r#"{"body":{"body":"clay"}}"#], 0);
        j.finish();
    }
}

#[test]
#[ignore = "requires a loopback socket for calls before and after a breaking change"]
fn required_inside_a_body() {
    let j = Journey::new("review an update requiring a nested label", 1);
    let host = &j.servers[0];
    let mut op = empty("create");
    body(
        &mut op,
        JSON,
        json!({"type":"object","required":["kiln"],"properties":{"kiln":{"type":"object","properties":{"name":{"type":"string"}}}}}),
    );
    let mut spec = api("3.1.0", &host.url, json!({"/orders":{"post":op}}));
    add(&j, &spec);
    host.expect(
        Wire::new("POST", "/orders", "*/*").body(JSON, r#"{"kiln":{}}"#),
        Reply::new(204, ""),
    );
    call(&j, "create", &["--input", r#"{"payload":{"kiln":{}}}"#], 0);
    let mut curated = j.obi();
    curated["operations"]["create"]["aliases"] = json!(["studio.placeOrder"]);
    j.file(DOC, curated.to_string());
    spec["paths"]["/orders"]["post"]["requestBody"]["content"][JSON]["schema"]["properties"]["kiln"]
        ["required"] = json!(["name"]);
    j.file("new.json", spec.to_string());
    j.run(
        &[
            "source",
            "add",
            DOC,
            "kiln",
            "--from",
            "new.json",
            "--replace",
        ],
        0,
    );
    j.run(&["source", "pull", DOC, "--check"], 1)
        .says(&["create.kiln", "input", "breaking"]);
    j.run(&["source", "pull", DOC, "--apply"], 0)
        .says(&["--apply=bindings/create.kiln"]);
    assert_eq!(
        j.obi()["operations"]["create"],
        curated["operations"]["create"]
    );
    j.run(&["source", "pull", DOC, "--apply=bindings/create.kiln"], 0);
    let old_input = r#"{"payload":{"kiln":{}}}"#;
    j.run(
        &[
            "validate",
            DOC,
            "--operation",
            "create",
            "--input",
            old_input,
        ],
        1,
    )
    .says(&["/payload/kiln", "name"]);
    host.expect(
        Wire::new("POST", "/orders", "*/*").body(JSON, r#"{"kiln":{}}"#),
        Reply::new(204, ""),
    );
    call(&j, "create", &["--input", old_input], 0);
    host.expect(
        Wire::new("POST", "/orders", "*/*").body(JSON, r#"{"kiln":{"name":"a"}}"#),
        Reply::new(204, ""),
    );
    call(
        &j,
        "studio.placeOrder",
        &["--input", r#"{"payload":{"kiln":{"name":"a"}}}"#],
        0,
    );
    j.finish();
}

#[test]
#[ignore = "requires a loopback socket for a hand-mapped binding"]
fn invoke_unassessed_selection() {
    let j = Journey::new(
        "call through a renamed parameter and review a selected response",
        1,
    );
    let host = &j.servers[0];
    let mut read = empty("read");
    read["parameters"] = json!([{"in":"query","name":"native","schema":{"type":"integer"}}]);
    add(&j, &api("3.1.2", &host.url, json!({"/read":{"get":read}})));
    let mut doc = j.obi();
    doc["operations"]["read"]["input"]["properties"] = json!({"tray":{"type":"integer"}});
    doc["bindings"]["read.kiln"]["data"]["input"] = json!({"query":{"native":"tray"}});
    j.file(DOC, doc.to_string());
    j.run(&["source", "pull", DOC, "--check"], 0);
    host.expect(
        Wire::new("GET", "/read?native=4", "*/*"),
        Reply::new(204, ""),
    );
    call(&j, "read", &["--input", r#"{"tray":4}"#], 0);
    doc["bindings"]["read.kiln"]["data"]["input"] = json!({"query":{"gone":"tray"}});
    j.file(DOC, doc.to_string());
    j.run(&["validate", DOC, "--kinds"], 1)
        .says(&[r#"query parameter "gone""#, "OA31-054"]);
    call(&j, "read", &["--input", r#"{"tray":4}"#], 2).says(&[
        "ERR_BINDING_NOT_FOUND",
        r#"query parameter "gone""#,
        &format!("ob source pull {DOC} kiln --check"),
    ]);
    let check = j.run(&["source", "pull", DOC, "--check"], 1);
    check.says(&["member-map-unusable"]);
    assert!(!check.err.contains("--keep="));
    j.run(&["source", "pull", DOC, "kiln", "--dry-run"], 0)
        .says(&["member-map-unusable"]);
    assert_eq!(j.obi(), doc);
    doc["bindings"]["read.kiln"]["data"]["input"] =
        Value::String(r#"{"query":{"native":tray}}"#.into());
    j.file(DOC, doc.to_string());
    call(&j, "read", &["--input", r#"{"tray":4}"#], 2)
        .says(&["ERR_BINDING_NOT_FOUND", "embedded expressions are retired"]);
    doc["bindings"]["read.kiln"]["data"]["input"] = json!({"query":{"native":"tray"}});
    doc["bindings"]["read.kiln"]["data"]["output"] = json!({"receipt":true});
    doc["operations"]["read"]["output"] = json!({"type":"object","required":["status"]});
    j.file(DOC, doc.to_string());
    host.expect(
        Wire::new("GET", "/read?native=4", "*/*"),
        Reply::new(204, ""),
    );
    assert_eq!(
        call(&j, "read", &["--input", r#"{"tray":4}"#], 0).json(),
        json!({"status":204})
    );
    for _ in 0..2 {
        let check = j.run(&["source", "pull", DOC, "kiln", "--check"], 4);
        check.says(&["unassessed", "openbindings.openapi.native-placement"]);
        assert!(!check.err.contains("--keep="));
        assert_eq!(j.obi(), doc);
    }
    host.expect(
        Wire::new("GET", "/read?native=4", "*/*"),
        Reply::new(204, ""),
    );
    assert_eq!(
        call(&j, "read", &["--input", r#"{"tray":4}"#], 0).json(),
        json!({"status":204})
    );
    j.finish();
}

#[test]
fn review_a_proposal_that_switches_between_two_held_schema_names() {
    let j = Journey::new("review a schema reference change", 0);
    let mut spec = api(
        "3.1.0",
        "https://example.test",
        json!({
            "/price":{"get":output("read",JSON,json!({"type":"object","properties":{
                "amount":{"$ref":"#/components/schemas/Money"}, "new":{"type":"string"}
            }}))},
            "/money":{"get":output("money",JSON,json!({"$ref":"#/components/schemas/Money"}))}
        }),
    );
    spec["components"]["schemas"]["Money"] = json!({"type":"number"});
    add(&j, &spec);
    let mut doc = j.obi();
    doc["schemas"]["Price"] = doc["schemas"]["Money"].clone();
    doc["operations"]["read"]["output"] =
        json!({"type":"object","properties":{"amount":{"$ref":"#/schemas/Price"}}});
    j.file(DOC, doc.to_string());
    for extra in [
        ["--check"].as_slice(),
        &["--apply=bindings/read.kiln", "--dry-run"],
        &["--apply=bindings/read.kiln"],
    ] {
        let check = extra.contains(&"--check");
        let r = j
            .run(
                &[&["source", "pull", DOC, "kiln", "-Fjson"][..], extra].concat(),
                i32::from(check),
            )
            .json();
        let warnings = r["warnings"].to_string();
        assert!(
            warnings.contains("/operations/read/output/properties/amount/$ref")
                && warnings.contains("#/schemas/Price")
                && warnings.contains("#/schemas/Money"),
            "{warnings}"
        );
        if check || extra.contains(&"--dry-run") {
            assert_eq!(j.obi(), doc);
        }
    }
    j.finish();
}

#[test]
fn an_adapted_reply_remains_unassessed_across_replacements() {
    let j = Journey::new("review an adapted reply across source replacements", 0);
    let mut spec = api(
        "3.1.0",
        "https://example.test",
        json!({
            "/items":{"get":output("read",JSON,json!({"$ref":"#/components/schemas/Item"}))}
        }),
    );
    spec["components"]["schemas"]["Item"] = json!({"type":"object","properties":{
        "name":{"type":"string"},"child":{"$ref":"#/components/schemas/Item"}
    }});
    spec["paths"]["/items"]["get"]["responses"]["404"] =
        json!({"description":"absent","content":{(JSON):{"schema":{"type":"string"}}}});
    spec["components"]["responses"]["Reply"] =
        spec["paths"]["/items"]["get"]["responses"]["200"].take();
    spec["paths"]["/items"]["get"]["responses"]["200"] =
        json!({"$ref":"#/components/responses/Reply"});
    add(&j, &spec);
    let mut doc = j.obi();
    doc["bindings"]["read.kiln"]["data"]["output"] = json!({"pointer":"/name"});
    doc["operations"]["read"]["output"] = json!({"type":"string"});
    j.file(DOC, doc.to_string());
    let pull = |arg: &str, code| j.run(&["source", "pull", DOC, "kiln", arg, "-Fjson"], code);
    let replace = |spec: &Value, extra: &[&str]| {
        j.file("next.json", spec.to_string());
        j.run(
            &[
                &[
                    "source",
                    "add",
                    DOC,
                    "kiln",
                    "--from",
                    "next.json",
                    "--replace",
                    "-Fjson",
                ][..],
                extra,
            ]
            .concat(),
            0,
        )
    };
    let review = |report: &Value| {
        let source = &report["sources"][0];
        assert!(source.get("kept").is_none());
        assert!(
            source["report"]["existing"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["binding"] == "read.kiln"
                    && row["status"] == "unassessed"
                    && row.get("proposal").is_none()),
            "{source}"
        );
    };
    review(&pull("--check", 4).json());
    spec["paths"]["/other"] = json!({"get":empty("other")});
    spec["components"]["responses"]["Reply"]["description"] = json!("reworded");
    spec["components"]["schemas"]["Item"]["description"] = json!("reworded");
    replace(&spec, &[]);
    review(&pull("--check", 4).json());
    let before = j.obi();
    spec["components"]["schemas"]["Item"]["properties"]["name"] = json!({"type":"integer"});
    let preview = replace(&spec, &["--pull", "--dry-run"]).json();
    assert_eq!(j.obi(), before);
    review(&preview["pull"]);
    replace(&spec, &[]);
    review(&pull("--check", 4).json());
    let after = j.obi();
    assert_eq!(doc["bindings"], after["bindings"]);
    assert_eq!(doc["operations"], after["operations"]);
    let mut edited = after;
    edited["bindings"]["read.kiln"]["data"]["output"] = json!({"pointer":"/child/name"});
    j.file(DOC, edited.to_string());
    review(&pull("--check", 4).json());
    assert_eq!(j.obi(), edited);
    j.finish();
}

#[test]
#[ignore = "requires a loopback origin for an excluded form target"]
fn exclude_nonobject_form() {
    let j = Journey::new("pull a catalogue containing an impossible form", 1);
    let mut op = empty("upload");
    body(
        &mut op,
        "application/x-www-form-urlencoded",
        json!({"type":"array","items":{"type":"string"}}),
    );
    let report = add(
        &j,
        &api("3.1.0", &j.servers[0].url, json!({"/load":{"post":op}})),
    );
    report.says(&[
        "excluded operations/upload under OA31-073",
        "admits no object",
    ]);
    let doc = j.obi();
    assert!(doc["operations"].get("upload").is_none());
    assert!(doc["bindings"].get("upload.kiln").is_none());
    let checked = j
        .run(&["source", "pull", DOC, "--check", "-F", "json"], 0)
        .json();
    let omitted = checked["sources"][0]["report"]["omitted"]
        .as_array()
        .unwrap();
    assert_eq!(omitted.len(), 1);
    assert_eq!(omitted[0]["status"], "excluded");
    assert_eq!(omitted[0]["item"], "operations/upload");
    assert_eq!(omitted[0]["details"]["target"], "/paths/~1load/post");
    assert_eq!(omitted[0]["rule"], "OA31-073");
    assert_eq!(
        omitted[0]["reasonCode"],
        "openbindings.openapi.form-body-non-object"
    );
    j.finish();
}

#[test]
fn author_a_binding_for_a_range_only_part_then_apply_its_proposal() {
    let j = Journey::new("author a concrete multipart choice", 0);
    let mut upload = output("upload", JSON, json!({"type":"integer"}));
    let media = "multipart/form-data";
    body(
        &mut upload,
        media,
        json!({"type":"object","required":["image"],"properties":{"image":{"type":"string","contentMediaType":"image/*"}}}),
    );
    upload["requestBody"]["content"][media]["encoding"] =
        json!({"image":{"contentType":"image/*"}});
    let report = add(
        &j,
        &api(
            "3.1.1",
            "https://example.test",
            json!({"/image":{"put":upload}}),
        ),
    );
    report.says(&[
        "its contentType is a list or range, so the binding's partMedia must choose its type (OA31-078)",
        "in partMedia one concrete type for each member",
        &format!("ob source pull {DOC} kiln --check"),
        "--apply='bindings/<key>'",
    ]);
    let checked = j
        .run(&["source", "pull", DOC, "kiln", "--check", "-Fjson"], 0)
        .json();
    let omitted = checked["sources"][0]["report"]["omitted"]
        .as_array()
        .unwrap();
    assert_eq!(omitted.len(), 1);
    assert_eq!(
        omitted[0]["reasonCode"],
        "openbindings.openapi.form-content-type-unusable"
    );
    assert_eq!(
        omitted[0]["details"]["remedy"],
        json!({"kind":"bindingData","target":"/partMedia/image"})
    );
    let mut doc = j.obi();
    doc["operations"]["upload"] = json!({});
    doc["bindings"]["upload.kiln"] = json!({"operation":"upload","source":"kiln","data":{"path":"/image","method":"put","partMedia":{"image":"image/png"}}});
    j.file(DOC, doc.to_string());
    j.run(&["source", "pull", DOC, "kiln", "--check"], 1)
        .says(&["bindings/upload.kiln", "gains an input", "gains an output"]);
    j.run(
        &[
            "source",
            "pull",
            DOC,
            "kiln",
            "--apply=bindings/upload.kiln",
        ],
        0,
    );
    let applied = j.obi();
    assert!(applied["operations"]["upload"]["input"].is_object());
    assert!(applied["operations"]["upload"]["output"].is_object());
    j.run(&["source", "pull", DOC, "kiln", "--check"], 0);
    j.finish();
}

#[test]
fn a_moved_binding_reports_only_what_its_new_map_leaves_out() {
    let j = Journey::new("apply a moved stock binding", 0);
    let spec = |path: &str, parameter: &str| {
        let mut read = empty("getStock");
        read["parameters"] = json!([
            {"in":"path","name":parameter,"required":true,"schema":{"type":"string"}},
            {"in":"query","name":"limit","schema":{"type":"integer"}}
        ]);
        api("3.1.0", "https://example.org", json!({(path):{"get":read}}))
    };
    add(&j, &spec("/items/{id}", "id"));
    let mut doc = j.obi();
    doc["operations"]["getStock"]["input"]["properties"] =
        json!({"itemId":{"type":"string"},"count":{"type":"integer"}});
    doc["operations"]["getStock"]["input"]["required"] = json!(["itemId"]);
    // A renamed query member makes the map its author's.
    doc["bindings"]["getStock.kiln"]["data"]["input"] =
        json!({"path":{"id":"itemId"},"query":{"limit":"count"}});
    j.file(DOC, doc.to_string());
    let mut moved = spec("/products/{sku}", "sku");
    moved["paths"]["/products/{sku}"]["get"]["parameters"]
        .as_array_mut()
        .unwrap()
        .push(json!({"in":"query","name":"warehouse","schema":{"type":"string"}}));
    j.file("service.json", moved.to_string());
    j.run(
        &[
            "source",
            "add",
            DOC,
            "kiln",
            "--from",
            "service.json",
            "--replace",
        ],
        0,
    );
    let notice = "member map leaves out the declared query \"warehouse\" parameter";
    let old = "declared path";
    let checked = j.run(&["source", "pull", DOC, "kiln", "--check"], 1);
    checked.says(&[notice]);
    assert!(!checked.err.contains(old), "{}", checked.err);
    let applied = j.run(
        &[
            "source",
            "pull",
            DOC,
            "kiln",
            "--apply=bindings/getStock.kiln",
        ],
        0,
    );
    applied.says(&["applied", "bindings/getStock.kiln", notice]);
    assert!(!applied.err.contains(old), "{}", applied.err);
    j.run(&["source", "pull", DOC, "kiln", "--check"], 0);
    j.finish();
}

#[test]
fn selective_add_lists_every_selected_binding_before_other_offers() {
    let j = Journey::new("select late additions from a large source", 0);
    let mut spec = api("3.0.3", "https://example.org", json!({}));
    for i in 0..26 {
        let key = format!("item{i:02}");
        let schema = format!("Part{i:02}");
        spec["components"]["schemas"][&schema] = json!({"type":"integer"});
        let reference = json!({"$ref":format!("#/components/schemas/{schema}")});
        spec["paths"][format!("/{key}")] = json!({"get":output(&key, JSON, reference)});
    }
    j.file("service.json", spec.to_string());
    j.run(&["source", "add", DOC, "kiln", "--from", "service.json"], 0);
    let keys: Vec<_> = (14..26).map(|i| format!("item{i:02}.kiln")).collect();
    let mut args = vec!["source", "pull", DOC, "kiln"];
    for key in &keys {
        args.extend(["--add", key]);
    }
    for flags in [&["--dry-run"][..], &[]] {
        let report = j.run(&[&args, flags].concat(), 0);
        let (written, offers) = report.err.split_once("a pull would add").unwrap();
        let (bindings, schemas) = written.split_once("schemas/Part14").unwrap();
        for key in &keys {
            assert!(bindings.contains(&format!("bindings/{key}")), "{bindings}");
        }
        assert!(schemas.contains("schemas/Part23 and 2 more; -F json lists them all"));
        assert!(!schemas.contains("schemas/Part24"));
        assert!(offers.contains("bindings/item09.kiln"));
        assert!(!offers.contains("bindings/item10.kiln"));
        assert!(offers.contains("and 4 more"));
    }
    for key in keys {
        assert!(j.obi()["bindings"].get(&key).is_some());
    }
    assert_eq!(j.obi()["schemas"].as_object().unwrap().len(), 12);
    j.finish();
}

fn bind_carrier_and_weather_alerts(j: &Journey) {
    let zone = json!({"$ref":"#/components/schemas/Zone"});
    for (source, shape, paths, binding) in [
        (
            "carrier",
            "string",
            json!({"/track":{"get":output("track", JSON, zone.clone())}}),
            "track.carrier",
        ),
        (
            "nws",
            "integer",
            json!({"/alerts":{"get":empty("getAlerts")},
            "/zones":{"get":output("getZone", JSON, zone)}}),
            "getAlerts.nws",
        ),
    ] {
        let mut spec = api("3.1.0", "https://example.org", paths);
        spec["components"]["schemas"]["Zone"] = json!({"type":shape});
        j.file("service.json", spec.to_string());
        j.run(&["source", "add", DOC, source, "--from", "service.json"], 0);
        j.run(&["source", "pull", DOC, source, "--add", binding], 0);
    }
}

#[test]
fn a_carriers_zone_is_outside_the_weather_bindings() {
    let j = Journey::new("bind alerts while keeping the carrier's Zone", 0);
    bind_carrier_and_weather_alerts(&j);
    let before = j.obi();
    for sources in [&["nws"][..], &[]] {
        let args = [&["source", "pull", DOC], sources, &["--check"]].concat();
        let check = j.run(&args, 0);
        check.says(&[
            "operations/getZone with schemas/Zone",
            "1 conflict outside what the document binds",
            "--prefix",
        ]);
        assert!(!check.out.contains("stale schema"));
        assert!(!check.err.contains("--keep=schemas/Zone"));
        assert!(!check.err.contains("--apply"));
        j.run(&[args, vec!["-q"]].concat(), 0);
    }
    for flags in [&["--dry-run"][..], &[]] {
        let pull = ["source", "pull", DOC, "nws"];
        j.run(&[&pull[..], flags].concat(), 0)
            .says(&["operations/getZone with schemas/Zone"]);
        j.run(&[&pull[..], flags, &["--add", "getZone.nws"]].concat(), 2)
            .says(&["a conflict holds back getZone"]);
        assert_eq!(j.obi(), before);
    }

    // If both sources already reach Zone, the weather binding can move
    // to another name while the carrier still uses Zone.
    let mut doc = before;
    doc["operations"]["getZone"] = doc["operations"]["track"].clone();
    doc["bindings"]["getZone.nws"] = json!({"operation":"getZone","source":"nws",
        "data":{"path":"/zones","method":"get","input":{},"responseMedia":JSON}});
    j.file(DOC, doc.to_string());
    j.run(&["source", "pull", DOC, "nws", "--check"], 1)
        .says(&["stale       bindings/getZone.nws"]);
    j.run(
        &["source", "pull", DOC, "nws", "--apply=bindings/getZone.nws"],
        0,
    );
    let after = j.obi();
    assert_eq!(after["schemas"]["Zone"], doc["schemas"]["Zone"]);
    assert_eq!(after["operations"]["track"], doc["operations"]["track"]);
    let at = after["operations"]["getZone"]["output"]["$ref"]
        .as_str()
        .unwrap();
    assert_eq!(
        after.pointer(at.strip_prefix('#').unwrap()).unwrap(),
        &json!({"type":"integer"})
    );
    j.run(&["source", "pull", DOC, "--check"], 0);
    j.finish();
}

#[test]
fn a_check_counts_only_the_weather_addition_outside_its_bindings() {
    let j = Journey::new(
        "check an offered weather operation without claiming the carrier's Zone",
        0,
    );
    bind_carrier_and_weather_alerts(&j);
    let before = j.obi();
    let check = ["source", "pull", DOC, "nws", "--check"];
    j.run(&["source", "pull", DOC, "nws", "--apply=schemas/Zone"], 2)
        .says(&["no proposal named"]);
    let report = j.run(&[&check[..], &["-Fjson"]].concat(), 0).json();
    let row = &report["sources"][0];
    assert!(row.get("kept").is_none());
    assert_eq!(
        row["report"]["existing"],
        json!([{"binding":"getAlerts.nws","status":"current"}])
    );
    let outside = row["outsideBindings"].as_array().unwrap();
    assert_eq!(outside.len(), 1);
    let conflict = row.pointer(outside[0].as_str().unwrap()).unwrap();
    assert_eq!(conflict["item"], "operations/getZone");
    assert_eq!(conflict["existing"], "schemas/Zone");
    assert_eq!(conflict["status"], "conflict");
    let dry = j
        .run(&["source", "pull", DOC, "nws", "--dry-run", "-Fjson"], 0)
        .json();
    assert!(dry["sources"][0].get("outsideBindings").is_none());
    assert_eq!(j.obi(), before);
    j.finish();
}

#[test]
fn the_carrier_can_update_its_schema_while_weather_adds_its_own() {
    let j = Journey::new(
        "update the carrier's Zone and add a separate weather Zone",
        0,
    );
    bind_carrier_and_weather_alerts(&j);
    let mut doc = j.obi();
    doc["sources"]["carrier"]["data"]["document"]["components"]["schemas"]["Zone"] =
        json!({"type":"boolean"});
    j.file(DOC, doc.to_string());
    let check = j.run(&["source", "pull", DOC, "--check"], 1);
    check.says(&[
        "stale       schemas/Zone",
        "operations/getZone with schemas/Zone",
        "1 conflict outside what the document binds",
    ]);
    assert!(!check.err.contains("contested"));
    j.run(
        &["source", "pull", DOC, "carrier", "--apply=schemas/Zone"],
        0,
    );
    j.run(
        &[
            "source",
            "pull",
            DOC,
            "nws",
            "--prefix=nws.",
            "--add=nws.getZone.nws",
        ],
        0,
    );
    j.run(&["source", "pull", DOC, "--check"], 0);
    let after = j.obi();
    assert_eq!(after["schemas"]["Zone"], json!({"type":"boolean"}));
    assert_eq!(after["schemas"]["nws.Zone"], json!({"type":"integer"}));
    j.finish();
}

#[test]
fn a_check_counts_a_reused_operation_only_after_its_binding_is_stored() {
    let j = Journey::new("check a stale schema reached by a reused operation", 0);
    let mut spec = api(
        "3.1.0",
        "https://example.org",
        json!({"/zones":{"get":output("getZone", JSON, json!({"$ref":"#/components/schemas/Zone"}))}}),
    );
    spec["components"]["schemas"]["Zone"] = json!({"type":"string"});
    j.file("service.json", spec.to_string());
    j.run(&["source", "add", DOC, "nws", "--from", "service.json"], 0);
    j.run(&["source", "pull", DOC, "nws", "--prefix", "nws_"], 0);
    let mut doc = j.obi();
    doc["bindings"]
        .as_object_mut()
        .unwrap()
        .remove("nws_getZone.nws")
        .unwrap();
    doc["schemas"]["nws_Zone"] = json!({"type":"integer"});
    j.file(DOC, doc.to_string());

    let check = ["source", "pull", DOC, "nws", "--check"];
    let row = &j.run(&[&check[..], &["-Fjson"]].concat(), 0).json()["sources"][0];
    assert_eq!(row["report"]["added"][0]["reused"], true);
    assert_eq!(row["affected"][0]["operation"], "nws_getZone");
    assert_eq!(row["affected"][0]["bound"], false);
    assert_eq!(row["outsideBindings"], json!(["/report/existing/0"]));
    assert_eq!(j.obi(), doc);
    j.run(&["source", "pull", DOC, "nws"], 0).says(&[
        "added",
        "bindings/nws_getZone.nws (reused operations/nws_getZone)",
    ]);
    j.run(&check, 1).says(&["found 1 stale entry"]);
    j.finish();
}

#[test]
fn a_prefix_hint_counts_offers_even_when_one_reuses_an_operation() {
    let j = Journey::new("count an offered binding and a key conflict", 0);
    let spec = api(
        "3.1.0",
        "https://example.test",
        json!({
            "/read":{"get":empty("read")}, "/write":{"post":output("write",JSON,json!({"type":"string"}))}
        }),
    );
    add(&j, &spec);
    let mut doc = j.obi();
    doc["bindings"] = json!({});
    doc["operations"]["write"]["output"] = json!({"type":"boolean"});
    j.file(DOC, doc.to_string());
    j.run(&["source", "pull", DOC, "kiln", "--check"], 0)
        .says(&["1 remaining binding addition and 1 named operation conflict"]);
    j.finish();
}

#[test]
fn recover_a_binding_whose_operation_contract_is_shared() {
    for twin in [false, true] {
        let j = Journey::new("pull the binding the ambiguity hint identifies", 0);
        for (source, shape) in [("catalog", "string"), ("orders", "number")] {
            let schema = json!({"$ref":"#/components/schemas/Item"});
            let mut paths = json!({"/item":{"get":output("getItem",JSON,schema.clone())}});
            if twin && source == "orders" {
                paths["/list"] = json!({"get":output("listOrders",JSON,schema)});
            }
            let mut spec = api("3.1.1", "http://127.0.0.1", paths);
            spec["components"] = json!({"schemas":{"Item":{"type":shape}}});
            j.file("service.json", spec.to_string());
            j.run(&["source", "add", DOC, source, "--from", "service.json"], 0);
            if source == "catalog" {
                j.run(
                    &[
                        "source",
                        "pull",
                        DOC,
                        source,
                        "--add",
                        &format!("getItem.{source}"),
                    ],
                    0,
                );
            } else {
                // Replay an OBI that already reused the operation before this re-pin.
                let mut doc = j.obi();
                let mut binding = doc["bindings"]["getItem.catalog"].clone();
                binding["source"] = json!(source);
                doc["bindings"][format!("getItem.{source}")] = binding;
                j.file(DOC, doc.to_string());
            }
        }
        let before = j.obi();
        j.run(
            &[
                "source",
                "pull",
                DOC,
                "orders",
                "--prefix",
                "orders.",
                "--add",
                "orders.getItem.orders",
            ],
            2,
        )
        .says(&[
            "already holds bindings/getItem.orders",
            "remove bindings/getItem.orders",
            &format!("ob source pull {DOC} orders --prefix orders. --add orders.getItem.orders"),
        ]);
        assert_eq!(j.obi(), before);
        if twin {
            j.run(&["source", "pull", DOC, "orders", "--prefix", "orders."], 0)
                .says(&[
                    "added        operations/orders.listOrders, bindings/orders.listOrders.orders",
                    "added        schemas/orders.Item",
                ]);
            let held = j.obi();
            assert_eq!(held["schemas"]["orders.Item"], json!({"type":"number"}));
            assert_eq!(
                held["operations"]["orders.listOrders"]["output"]["$ref"],
                "#/schemas/orders.Item"
            );
            assert_eq!(
                held["bindings"]["getItem.orders"],
                before["bindings"]["getItem.orders"]
            );
        }
        let report = j.run(&["source", "pull", DOC, "--check"], 4);
        report.says(&[
            "current      bindings/getItem.catalog",
            "unassessed   bindings/getItem.orders",
            "openbindings.openapi.operation-contract-shared",
            &format!("ob source add {DOC} orders"),
        ]);
        assert!(!report.err.contains(&format!("ob source add {DOC} catalog")));
        let help = "hint: to give bindings/getItem.orders its own operation, remove that binding in your editor and run ";
        let command = report
            .err
            .lines()
            .find_map(|line| line.strip_prefix(help))
            .unwrap();
        assert!(!report.err.contains("--keep="));
        let command = if twin {
            assert_eq!(command, format!("ob source pull {DOC} orders"));
            command.to_owned()
        } else {
            assert_eq!(
                command,
                format!(
                    "ob source pull {DOC} orders --prefix '<prefix>' with an unused prefix you choose"
                )
            );
            command
                .strip_suffix(" with an unused prefix you choose")
                .unwrap()
                .replace("'<prefix>'", "orders.")
        };
        let mut doc = j.obi();
        doc["bindings"]
            .as_object_mut()
            .unwrap()
            .remove("getItem.orders");
        j.file(DOC, doc.to_string());
        let args: Vec<_> = command.split_whitespace().skip(1).collect();
        j.run(&args, 0)
            .says(&["operations/orders.getItem, bindings/orders.getItem.orders"]);
        j.run(&["source", "pull", DOC, "--check"], 0);
        validate(&j);
        let after = j.obi();
        assert!(after["bindings"].get("getItem.orders").is_none());
        assert_eq!(
            after["bindings"]["orders.getItem.orders"]["operation"],
            "orders.getItem"
        );
        assert_eq!(
            after["operations"]["orders.getItem"]["output"]["$ref"],
            "#/schemas/orders.Item"
        );
        assert_eq!(after["schemas"]["orders.Item"], json!({"type":"number"}));
        assert_eq!(
            after["operations"]["getItem"],
            before["operations"]["getItem"]
        );
        assert_eq!(
            after["bindings"]["getItem.catalog"],
            before["bindings"]["getItem.catalog"]
        );
        assert_eq!(after["schemas"]["Item"], json!({"type":"string"}));
        if twin {
            assert_eq!(
                after["operations"]["orders.listOrders"],
                doc["operations"]["orders.listOrders"]
            );
            assert_eq!(
                after["bindings"]["orders.listOrders.orders"],
                doc["bindings"]["orders.listOrders.orders"]
            );
        }
        j.finish();
    }
}

#[test]
fn a_shared_operation_that_carries_the_stored_prefix_needs_another_one() {
    let j = Journey::new("separate an operation whose key has the prefix", 0);
    for (source, shape) in [("catalog", "string"), ("orders", "number")] {
        let schema = json!({"$ref":"#/components/schemas/Item"});
        let mut spec = api(
            "3.1.1",
            "http://127.0.0.1",
            json!({"/item":{"get":output("getItem",JSON,schema)}}),
        );
        spec["components"] = json!({"schemas":{"Item":{"type":shape}}});
        j.file("service.json", spec.to_string());
        j.run(&["source", "add", DOC, source, "--from", "service.json"], 0);
    }
    j.run(
        &["source", "pull", DOC, "catalog", "--prefix", "orders."],
        0,
    );
    let mut doc = j.obi();
    let mut binding = doc["bindings"]["orders.getItem.catalog"].clone();
    binding["source"] = json!("orders");
    doc["bindings"]["orders.getItem.orders"] = binding;
    doc["sources"]["orders"]["x-ob-pull"] = json!({"prefix":"orders."});
    j.file(DOC, doc.to_string());
    j.run(&["source", "pull", DOC, "--check"], 4).says(&[&format!(
        "to give bindings/orders.getItem.orders its own operation, remove that binding in your editor and run ob source pull {DOC} orders --prefix '<prefix>' with an unused prefix you choose"
    )]);
    doc["bindings"]
        .as_object_mut()
        .unwrap()
        .remove("orders.getItem.orders");
    j.file(DOC, doc.to_string());
    j.run(&["source", "pull", DOC, "orders", "--prefix", "desk."], 0)
        .says(&["operations/desk.getItem, bindings/desk.getItem.orders"]);
    j.run(&["source", "pull", DOC, "--check"], 0);
    let after = j.obi();
    assert_eq!(after["schemas"]["desk.Item"], json!({"type":"number"}));
    assert_eq!(after["schemas"]["orders.Item"], json!({"type":"string"}));
    j.finish();
}

#[test]
fn recover_two_named_additions_with_the_stored_prefix() {
    let j = Journey::new("move two bindings under the stored prefix", 0);
    let paths = json!({"/one":{"get":empty("one")}, "/two":{"get":empty("two")}, "/three":{"get":empty("three")}});
    add(&j, &api("3.1.1", "https://example.org", paths));
    j.run(&["source", "pull", DOC, "kiln", "--prefix", "next."], 0);
    let args = [
        "source",
        "pull",
        DOC,
        "kiln",
        "--add",
        "next.one.kiln",
        "--add",
        "bindings/next.two.kiln",
    ];
    let command = format!("ob {}", args.join(" "));
    j.run(&args, 2)
        .says(&["remove bindings/one.kiln and bindings/two.kiln", &command]);
    j.file("run context.json", "{}");
    let more = [
        &args[..],
        &[
            "--add",
            "three.kiln",
            "--apply=bindings/three.kiln",
            "--dry-run",
            "--yes",
            "--context",
            "@run context.json",
            "-F",
            "text",
        ],
    ]
    .concat();
    let report = j.run(&more, 2);
    let retry = report
        .err
        .lines()
        .find(|l| l.contains("and run ob source pull"))
        .unwrap();
    for option in [
        "--add three.kiln",
        "--apply=bindings/three.kiln",
        "--dry-run",
        "--yes",
        "--context '@run context.json'",
        "-F text",
    ] {
        assert!(retry.contains(option), "{retry}");
    }
    let mut doc = j.obi();
    for name in ["one.kiln", "two.kiln"] {
        doc["bindings"].as_object_mut().unwrap().remove(name);
    }
    j.file(DOC, doc.to_string());
    j.run(&more, 0);
    assert_eq!(j.obi(), doc);
    j.run(&args, 0);
    let doc = j.obi();
    for op in ["next.one", "next.two"] {
        assert_eq!(doc["bindings"][format!("{op}.kiln")]["operation"], op);
    }
    j.finish();
}

#[test]
#[ignore = "calls both sources after repairing inherited references"]
fn repair_a_shared_operation_by_repulling_under_a_prefix() {
    let j = Journey::new(
        "apply the prefixed schema for direct and nested responses",
        2,
    );
    let item = json!({"$ref":"#/components/schemas/Item"});
    for (i, source, shape) in [(0, "catalog", "string"), (1, "desk", "number")] {
        let mut paths = json!({"/item":{"get":output("getItem",JSON,item.clone())}});
        if i == 1 {
            paths["/list"] =
                json!({"get":output("list", JSON, json!({"$ref":"#/components/schemas/Page"}))});
        }
        let mut spec = api("3.1.1", &j.servers[i].url, paths);
        spec["components"]["schemas"]["Item"] = json!({"type":shape});
        if i == 1 {
            spec["components"]["schemas"]["Page"] = json!({"type":"array", "items":item});
        }
        j.file("service.json", spec.to_string());
        j.run(&["source", "add", DOC, source, "--from", "service.json"], 0);
        if source == "catalog" {
            j.run(
                &[
                    "source",
                    "pull",
                    DOC,
                    source,
                    "--add",
                    &format!("getItem.{source}"),
                ],
                0,
            );
        } else {
            // Replay an OBI that already reused the operation before this re-pin.
            let mut doc = j.obi();
            let mut binding = doc["bindings"]["getItem.catalog"].clone();
            binding["source"] = json!(source);
            doc["bindings"][format!("getItem.{source}")] = binding;
            j.file(DOC, doc.to_string());
        }
    }
    j.run(&["source", "pull", DOC, "desk", "--prefix", "desk."], 0);
    let check = ["source", "pull", DOC, "--check"];
    let shared = j.run(&check, 4);
    shared.says(&[
        "unassessed   bindings/getItem.desk",
        "Give the dependent bindings their own operations.",
    ]);
    assert!(!shared.err.contains("--apply=schemas/desk.Item"));

    let mut doc = j.obi();
    doc["bindings"]
        .as_object_mut()
        .unwrap()
        .remove("getItem.desk");
    j.file(DOC, doc.to_string());
    j.run(&["source", "pull", DOC, "desk"], 0);
    j.run(&check, 0);
    j.run(&["validate", DOC, "--kinds"], 0);
    let result = j.obi();
    assert_eq!(result["schemas"]["Item"], json!({"type":"string"}));
    assert_eq!(
        result["operations"]["getItem"]["output"]["$ref"],
        "#/schemas/Item"
    );
    assert_eq!(result["schemas"]["desk.Item"], json!({"type":"number"}));
    assert_eq!(
        result["operations"]["desk.getItem"]["output"]["$ref"],
        "#/schemas/desk.Item"
    );
    assert_eq!(
        result["schemas"]["desk.Page"]["items"]["$ref"],
        "#/schemas/desk.Item"
    );
    for (i, op, value) in [
        (0, "getItem", json!("catalog")),
        (1, "desk.getItem", json!(10)),
        (1, "desk.list", json!([20])),
    ] {
        let path = if op == "desk.list" { "/list" } else { "/item" };
        j.servers[i].expect(Wire::new("GET", path, JSON), json_reply(&value));
        assert_eq!(call(&j, op, &[], 0).json(), value);
    }
    j.finish();
}

#[test]
fn apply_the_proposal_for_a_shared_page_and_its_schemas() {
    let j = Journey::new("move both references in a shared page", 0);
    let mut doc = j.obi();
    for (key, prefix, shape) in [("catalog", "", "string"), ("desk", "desk.", "integer")] {
        let reference = |name: &str| json!({"$ref":format!("#/components/schemas/{name}")});
        let paths = json!({"/page":{"get":output("page", JSON, reference("Page"))}});
        let mut spec = api("3.1.1", "https://example.org", paths);
        spec["components"]["schemas"] = json!({
            "Page":{"type":"object","properties":{"a":reference("A"),"b":reference("B")}},
            "A":{"type":shape}, "B":{"type":shape}
        });
        doc["sources"][key] = json!({"kind":KIND31,"data":{"document":spec}});
        let op = format!("{prefix}page");
        doc["operations"][&op] = json!({"input":{"type":"object","properties":{},"additionalProperties":false},"output":{"$ref":"#/schemas/Page"}});
        doc["bindings"][format!("{op}.{key}")] = json!({"source":key,"operation":op,"data":{"path":"/page","method":"get","responseMedia":JSON,"input":{}}});
    }
    doc["sources"]["desk"]["x-ob-pull"] = json!({"prefix":"desk."});
    doc["schemas"] = json!({"Page":{"type":"object","properties":{"a":{"$ref":"#/schemas/A"},"b":{"$ref":"#/schemas/B"}}},"A":{"type":"string"},"B":{"type":"string"}});
    let page_output = json!({"$ref":"#/schemas/desk.Page"});
    let page = json!({"type":"object","properties":{
        "a":{"$ref":"#/schemas/desk.A"},"b":{"$ref":"#/schemas/desk.B"}
    }});
    let pull = ["source", "pull", DOC, "desk"];
    for variant in ["shared", "two bindings", "prefixed page", "three readers"] {
        let mut before = doc.clone();
        let (bindings, schema): (&[&str], bool) = match variant {
            "two bindings" => {
                before["sources"]["desk"]["data"]["document"]["paths"]["/other"] = json!({"get":output("other", JSON, json!({"$ref":"#/components/schemas/Page"}))});
                before["operations"]["desk.other"] = doc["operations"]["desk.page"].clone();
                before["bindings"]["desk.other.desk"] = doc["bindings"]["desk.page.desk"].clone();
                before["bindings"]["desk.other.desk"]["operation"] = json!("desk.other");
                before["bindings"]["desk.other.desk"]["data"]["path"] = json!("/other");
                before["operations"]["desk.page"]["output"] =
                    json!({"type":"array","items":{"$ref":"#/schemas/Page"}});
                (&["desk.other.desk", "desk.page.desk"], false)
            }
            "prefixed page" => {
                before["schemas"]["desk.Page"] = doc["schemas"]["Page"].clone();
                before["schemas"]["desk.Page"]["required"] = json!(["a"]);
                before["operations"]["desk.page"]["output"] = page_output.clone();
                (&[], true)
            }
            "three readers" => {
                before["sources"]["shop"] = doc["sources"]["catalog"].clone();
                before["bindings"]["page.shop"] = doc["bindings"]["page.catalog"].clone();
                before["bindings"]["page.shop"]["source"] = json!("shop");
                (&["desk.page.desk"], false)
            }
            _ => (&["desk.page.desk"], false),
        };
        j.file(DOC, before.to_string());
        let check = j.run(&["source", "pull", DOC, "--check"], 1);
        assert!(!check.err.contains("contested"), "{}", check.err);
        let report = j
            .run(&[&pull[..], &["--check", "-Fjson"]].concat(), 1)
            .json();
        let proposals: Vec<_> = report["sources"][0]["report"]["existing"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row["status"] == "stale")
            .collect();
        let named = if schema {
            assert_eq!(proposals.len(), 1);
            assert_eq!(proposals[0]["schema"], "desk.Page");
            assert_eq!(proposals[0]["proposal"]["schema"], page);
            vec!["schemas/desk.Page".to_owned()]
        } else {
            assert_eq!(proposals.len(), bindings.len());
            for (row, binding) in proposals.iter().zip(bindings) {
                assert_eq!(row["binding"], *binding);
                assert_eq!(row["proposal"]["output"], page_output);
            }
            bindings
                .iter()
                .map(|binding| format!("bindings/{binding}"))
                .collect()
        };
        let named_flags: Vec<_> = named
            .iter()
            .map(|entry| format!("--apply={entry}"))
            .collect();
        for flag in &named_flags {
            check.says(&[&format!("ob source pull {DOC} desk {flag}")]);
        }
        let named_args: Vec<_> = pull
            .into_iter()
            .chain(named_flags.iter().map(String::as_str))
            .collect();
        let preview = j
            .run(&[&named_args[..], &["--dry-run", "-Fjson"]].concat(), 0)
            .json();
        assert_eq!(preview["sources"][0]["appliedProposals"], json!(named));
        assert_eq!(j.obi(), before);
        j.run(&[&pull[..], &["--apply"]].concat(), 0);
        assert_eq!(j.obi()["operations"], before["operations"]);
        assert_eq!(
            j.obi()["schemas"]["desk.Page"],
            before["schemas"]["desk.Page"]
        );
        j.run(&named_args, 0);
        j.run(&["source", "pull", DOC, "--check"], 0);
        validate(&j);
        let mut expected = before;
        expected["schemas"]["desk.A"] = json!({"type":"integer"});
        expected["schemas"]["desk.B"] = json!({"type":"integer"});
        expected["schemas"]["desk.Page"] = page.clone();
        expected["operations"]["desk.page"]["output"] = page_output.clone();
        if variant == "two bindings" {
            expected["operations"]["desk.other"]["output"] = page_output.clone();
        }
        assert_eq!(j.obi(), expected, "{variant}");
    }
    j.finish();
}

#[test]
fn apply_schema_repairs_together_or_one_binding_at_a_time() {
    let j = Journey::new("repair four bindings whose schemas overlap", 0);
    let mut doc = j.obi();
    for (source, prefix, shape) in [("catalog", "", "string"), ("desk", "desk.", "integer")] {
        let mut spec = api("3.1.1", "https://example.org", json!({}));
        for name in ["A", "B", "C", "D"] {
            let op = format!("read{name}");
            let path = format!("/{op}");
            let reference = |root: &str| json!({"$ref":format!("#/{root}schemas/{name}")});
            spec["paths"][&path] = json!({"get":output(&op,JSON,reference("components/"))});
            let schema = |root: &str| {
                if name == "A" {
                    json!({"type":"object","properties":{"child":{"$ref":format!("#/{root}schemas/C")},"value":{"type":shape}}})
                } else {
                    json!({"type":shape})
                }
            };
            spec["components"]["schemas"][name] = schema("components/");
            if source == "catalog" {
                doc["schemas"][name] = schema("");
            }
            let op = format!("{prefix}{op}");
            doc["operations"][&op] = json!({"input":{"type":"object","properties":{},"additionalProperties":false},"output":reference("")});
            doc["bindings"][format!("{op}.{source}")] = json!({"operation":op,"source":source,"data":{"path":path,"method":"get","responseMedia":JSON,"input":{}}});
        }
        doc["sources"][source] = json!({"kind":KIND31,"data":{"document":spec}});
    }
    doc["sources"]["desk"]["x-ob-pull"] = json!({"prefix":"desk."});
    j.file(DOC, doc.to_string());
    let pull = ["source", "pull", DOC, "desk"];
    let check = j.run(&["source", "pull", DOC, "--check"], 1);
    let flags = ["A", "B", "C", "D"].map(|name| format!("--apply=bindings/desk.read{name}.desk"));
    for flag in &flags {
        check.says(&[&format!("ob source pull {DOC} desk {flag}")]);
    }
    let report = j
        .run(&[&pull[..], &["--check", "-Fjson"]].concat(), 1)
        .json();
    let proposals = report["sources"][0]["report"]["existing"]
        .as_array()
        .unwrap();
    assert_eq!(proposals.len(), 4);
    for (row, name) in proposals.iter().zip(["A", "B", "C", "D"]) {
        assert_eq!(row["status"], "stale");
        assert_eq!(row["binding"], format!("desk.read{name}.desk"));
        assert_eq!(
            row["proposal"]["output"],
            json!({"$ref":format!("#/schemas/desk.{name}")})
        );
    }
    j.run(&[&pull[..], &["--apply=schemas/Unknown"]].concat(), 2)
        .says(&[
            "the pull has 4 proposals",
            "bindings/desk.readA.desk",
            "bindings/desk.readD.desk",
        ]);
    assert_eq!(j.obi(), doc);
    j.run(&[&pull[..], &["--apply"]].concat(), 0);
    assert_eq!(j.obi()["operations"], doc["operations"]);
    let together: Vec<_> = pull
        .into_iter()
        .chain(flags.iter().map(String::as_str))
        .collect();
    j.run(&together, 0);
    j.run(&["source", "pull", DOC, "--check"], 0);
    let mut expected = doc.clone();
    expected["schemas"]["desk.A"] = json!({"type":"object","properties":{
        "child":{"$ref":"#/schemas/desk.C"},"value":{"type":"integer"}
    }});
    for name in ["B", "C", "D"] {
        expected["schemas"][format!("desk.{name}")] = json!({"type":"integer"});
    }
    for name in ["A", "B", "C", "D"] {
        expected["operations"][format!("desk.read{name}")]["output"] =
            json!({"$ref":format!("#/schemas/desk.{name}")});
    }
    assert_eq!(j.obi(), expected);

    j.file(DOC, doc.to_string());
    for name in ["B", "D", "A", "C"] {
        let flag = format!("--apply=bindings/desk.read{name}.desk");
        j.run(&[&pull[..], &[&flag]].concat(), 0);
        let after = j.obi();
        let operation = format!("desk.read{name}");
        assert_eq!(
            after["operations"][&operation],
            expected["operations"][&operation]
        );
        if matches!(name, "B" | "D") {
            assert_eq!(
                after["operations"]["desk.readA"],
                doc["operations"]["desk.readA"]
            );
            assert_eq!(
                after["operations"]["desk.readC"],
                doc["operations"]["desk.readC"]
            );
        }
    }
    j.run(&["source", "pull", DOC, "--check"], 0);
    validate(&j);
    assert_eq!(j.obi(), expected);
    j.finish();
}

#[test]
fn retarget_a_moved_binding_and_keep_its_authored_input() {
    let j = Journey::new(
        "keep the public input when the path and operationId change",
        0,
    );
    let mut read = empty("getItem");
    read["parameters"] = json!([{"in":"query","name":"stockCode","schema":{"type":"string"}}]);
    let mut spec = api("3.0.3", "http://127.0.0.1", json!({"/stock":{"get":read}}));
    add(&j, &spec);
    let mut doc = j.obi();
    doc["operations"]["getItem"]["input"]["properties"] = json!({"sku":{"type":"string"}});
    doc["bindings"]["getItem.kiln"]["data"]["input"]["query"] = json!({"stockCode":"sku"});
    j.file(DOC, doc.to_string());
    j.run(&["source", "pull", DOC, "--check"], 0);
    let mut moved = spec["paths"]
        .as_object_mut()
        .unwrap()
        .remove("/stock")
        .unwrap();
    moved["get"]["operationId"] = json!("readInventory");
    spec["paths"]["/inventory"] = moved;
    j.file("service.json", spec.to_string());
    let replacement = j.run(
        &[
            "source",
            "add",
            DOC,
            "kiln",
            "--from",
            "service.json",
            "--replace",
        ],
        0,
    );
    assert!(!replacement.err.contains("unknown whether context"));
    let mut doc = j.obi();
    let refused = j.run(&["source", "pull", DOC, "--apply=bindings/getItem.kiln"], 2);
    refused.says(&[
        "no proposal named",
        "edit the path and method in the data of bindings/getItem.kiln",
        "keeping its input mapping",
        &format!("ob source pull {DOC} kiln --check"),
    ]);
    assert_eq!(doc, j.obi());
    let checked = j.run(&["source", "pull", DOC, "kiln", "--check"], 1);
    checked.says(&[
        "update the target in bindings/getItem.kiln/data to keep your edits",
        &format!("ob source pull {DOC} kiln --check"),
        &format!("ob source pull {DOC} kiln --dry-run --prune"),
    ]);
    assert_eq!(doc, j.obi());
    let rename = checked
        .err
        .lines()
        .find(|line| line.contains("may have renamed"))
        .unwrap();
    j.run(&["source", "pull", DOC, "kiln", "--check"], 1)
        .says(&[rename]);

    let bundled = spec.clone();
    spec["paths"]["/split"] = json!({"$ref":"parts/split.yaml"});
    j.file("service.json", spec.to_string());
    j.run(
        &[
            "source",
            "add",
            DOC,
            "kiln",
            "--from",
            "service.json",
            "--replace",
        ],
        0,
    );
    let partial = j.obi();
    let refused = j.run(&["source", "pull", DOC, "kiln", "--check"], 4);
    refused.says(&[
        "unmatched",
        rename,
        "redocly bundle",
        &format!("ob source add {DOC} kiln --from '<file>' --replace --pull --location '<url>'"),
    ]);
    assert!(!refused.err.contains("--prune"));
    assert_eq!(j.obi(), partial);
    j.file("service.json", bundled.to_string());
    j.run(
        &[
            "source",
            "add",
            DOC,
            "kiln",
            "--from",
            "service.json",
            "--replace",
        ],
        0,
    );
    let input = doc["operations"]["getItem"]["input"].clone();
    doc["bindings"]["getItem.kiln"]["data"]["path"] = json!("/inventory");
    j.file(DOC, doc.to_string());
    j.run(&["source", "pull", DOC, "kiln", "--check"], 0);
    assert_eq!(j.obi()["operations"]["getItem"]["input"], input);
    j.finish();
}

#[test]
fn contested_proposals_stay_visible_across_source_changes() {
    let j = Journey::new("check two hand-mapped bindings of one public operation", 0);
    let mut doc = j.obi();
    doc["operations"] = json!({"rate":{"output":{"type":"boolean"}}});
    for (source, shape) in [("one", "number"), ("two", "string")] {
        let spec = api(
            "3.1.0",
            "http://127.0.0.1",
            json!({"/rate":{"get":output("rate",JSON,json!({"type":shape}))}}),
        );
        doc["sources"][source] = json!({"kind":KIND31,"data":{"document":spec}});
        doc["bindings"][format!("rate.{source}")] = json!({"operation":"rate","source":source,"data":{"path":"/rate","method":"get","input":{},"responseMedia":JSON}});
    }
    for source in ["one", "two"] {
        doc["sources"][source]["x-ob-pull"]["kept"][format!("rate.{source}")] = json!("legacy");
    }
    j.file(DOC, doc.to_string());
    let contested = j.run(&["source", "pull", DOC, "--check"], 1);
    contested.says(&[
        "bindings/rate.one is contested",
        "bindings/rate.two is contested",
    ]);
    assert!(!contested.out.contains("kept"));
    // Contested, neither proposal is an eligible write of a plain --apply,
    // so the records have nothing to refuse: both stay reported, unwritten.
    let applied = j.run(&["source", "pull", DOC, "--apply"], 0);
    applied.says(&["bindings/rate.one is contested"]);
    assert!(!applied.err.contains("legacy x-ob-pull"), "{}", applied.err);
    assert_eq!(j.obi(), doc);
    doc["sources"]["one"]["data"]["document"]["paths"]["/rate"]["get"]["responses"]["200"]["content"]
        [JSON]["schema"]["type"] = json!("object");
    j.file(DOC, doc.to_string());
    j.run(&["source", "pull", DOC, "--check"], 1)
        .says(&["bindings/rate.one is contested"]);
    j.finish();
}

#[test]
fn streams_given_whole_are_grouped_with_the_advice_for_each() {
    let j = Journey::new("pull two streams of a 3.1 description", 0);
    let read = |id, media| json!({"get":output(id, media, json!({}))});
    let paths = json!({
        "/readings":read("readings", "application/jsonl"),
        "/firings":read("firings", "text/event-stream"),
    });
    add(&j, &api("3.1.2", "https://kiln.example", paths)).says(&[
        "2 bindings give a sequence or event stream as one value",
        "bindings/readings.kiln: The response content \"application/jsonl\"",
        "bindings/firings.kiln: The response content \"text/event-stream\"",
    ]);
    j.finish();
}

#[test]
fn new_secured_bindings_and_form_losses_are_grouped() {
    let j = Journey::new(
        "refresh two new operations that need credentials and form octets",
        0,
    );
    let mut spec = api(
        "3.0.3",
        "http://127.0.0.1",
        json!({"/open":{"get":empty("open")}}),
    );
    add(&j, &spec);
    spec["components"] = json!({"securitySchemes":{"token":{"type":"http","scheme":"bearer"}}});
    for (name, member) in [("upload", "file"), ("replace", "image")] {
        let mut op = empty(name);
        op["security"] = json!([{"token":[]}]);
        body(
            &mut op,
            "multipart/form-data",
            json!({"type":"object","properties":{(member):{"type":"string","format":"binary"}}}),
        );
        spec["paths"][format!("/{name}")] = json!({"post":op});
    }
    j.file("service.json", spec.to_string());
    let report = j.run(
        &[
            "source",
            "add",
            DOC,
            "kiln",
            "--from",
            "service.json",
            "--replace",
            "--pull",
            "-F",
            "json",
        ],
        0,
    );
    report.says(&[
        "2 new bindings of source kiln need context",
        "2 bindings have form members that take canonical Base64 (openbindings.openapi.form-member-octets)",
        "2 bindings send a file without its own name (openbindings.openapi.file-name-not-given)",
    ]);
    assert!(!report.err.contains("unknown whether context"));
    assert!(!report.err.contains("or per operation"));
    let data = report.json();
    let changes = data["contextChanges"].as_array().unwrap();
    assert_eq!(changes.len(), 2);
    assert!(
        changes
            .iter()
            .all(|v| v["status"] == "newly-required" && v["command"].is_string())
    );
    for (file, combined) in [("combined.obi", true), ("embedded.obi", false)] {
        j.run(&["init", file], 0);
        let mut args = vec![
            "source",
            "add",
            file,
            "kiln",
            "--from",
            "service.json",
            "-Fjson",
        ];
        let report = if combined {
            args.push("--pull");
            j.run(&args, 0)
        } else {
            j.run(&args, 0);
            j.run(&["source", "pull", file, "-Fjson"], 0)
        };
        report.says(&["2 new bindings of source kiln need context"]);
        let report = report.json();
        let changes = report["contextChanges"].as_array().unwrap();
        assert_eq!(changes.len(), 2);
        for op in ["upload", "replace"] {
            assert!(changes.contains(&json!({"source":"kiln","operation":op,
                "binding":format!("{op}.kiln"),"status":"newly-required",
                "command":format!("ob context set {file} kiln -")})));
        }
    }
    j.finish();
}

#[test]
fn check_names_an_unusable_unassessed_binding() {
    let j = Journey::new("identify invalid binding data during review", 0);
    let spec = api(
        "3.1.1",
        "https://kiln.example",
        json!({"/read":{"get":empty("read")}}),
    );
    add(&j, &spec);
    let mut doc = j.obi();
    doc["bindings"]["read.kiln"]["data"]["input"] = json!({"query":"tray"});
    j.file(DOC, doc.to_string());

    let check = j.run(&["source", "pull", DOC, "kiln", "--check"], 1);
    check.says(&["unusable", "bindings/read.kiln", "found 1 unusable binding"]);
    assert!(!check.out.contains("found 1 unassessed entry"));
    let check = j
        .run(&["source", "pull", DOC, "kiln", "--check", "-Fjson"], 1)
        .json();
    assert_eq!(
        check["sources"][0]["unusableBindings"],
        json!([{
            "entry":"bindings/read.kiln", "code":"openbindings.openapi.binding-data-invalid",
            "message":"the binding data breaks an OpenAPI kind rule"
        }])
    );
    assert!(check["sources"][0].get("missingTargets").is_none());

    let check = j.run(&["source", "pull", DOC, "kiln", "--check"], 1);
    assert_eq!(check.out.matches("binding-data-invalid").count(), 1);
    assert_eq!(j.obi(), doc);
    j.finish();
}

#[test]
fn a_missing_target_can_be_repaired_by_named_acceptance() {
    let j = Journey::new("apply the target a pull found for a missing binding", 0);
    let spec = api(
        "3.1.1",
        "https://kiln.example",
        json!({"/other":{"get":empty("other")}}),
    );
    add(&j, &spec);
    let mut doc = j.obi();
    doc["bindings"]["other.kiln"]["data"]["path"] = json!("/gone");
    j.file(DOC, doc.to_string());

    let check = j.run(&["source", "pull", DOC, "kiln", "--check"], 1);
    check.says(&[
        "bindings/other.kiln",
        "openbindings.openapi.target-absent",
        "proposal",
    ]);
    assert!(!check.err.contains("--keep"));
    assert_eq!(j.obi(), doc);
    j.run(
        &["source", "pull", DOC, "kiln", "--apply=bindings/other.kiln"],
        0,
    );
    assert_eq!(j.obi()["bindings"]["other.kiln"]["data"]["path"], "/other");
    j.run(&["source", "pull", DOC, "kiln", "--check"], 0);
    j.finish();
}

#[test]
fn a_single_binding_choice_offers_both_context_commands() {
    let j = Journey::new("choose a server for a single binding", 0);
    let mut spec = api(
        "3.1.2",
        "https://first.example",
        json!({"/a":{"get":empty("alpha")}}),
    );
    spec["servers"] = json!([{"url":"https://first.example"},{"url":"https://second.example"}]);
    add(&j, &spec).says(&[&format!(
        "Supply it with ob context set {DOC} kiln -\n    or per operation, such as: ob context set {DOC} kiln --operation alpha -"
    )]);
    j.finish();
}

#[test]
fn shared_choice_after_pull_gives_one_operation_example() {
    let j = Journey::new("choose a server for both new bindings or for one", 0);
    let mut spec = api(
        "3.1.2",
        "https://first.example",
        json!({"/a":{"get":empty("alpha")},"/b":{"get":empty("beta")}}),
    );
    spec["servers"] = json!([{"url":"https://first.example"},{"url":"https://second.example"}]);
    j.file("service.json", spec.to_string());
    let report = j.run(
        &[
            "source",
            "add",
            DOC,
            "kiln",
            "--from",
            "service.json",
            "--pull",
            "-Fjson",
        ],
        0,
    );
    let expected = format!(
        "Supply it with ob context set {DOC} kiln -\n    or per operation, such as: ob context set {DOC} kiln --operation alpha -"
    );
    report.says(&[&expected]);
    assert!(!report.err.contains("--operation beta"));
    let data = report.json();
    let changes = data["contextChanges"].as_array().unwrap();
    assert_eq!(changes.len(), 2);
    for (change, op) in changes.iter().zip(["alpha", "beta"]) {
        assert_eq!(
            change["command"],
            format!("ob context set {DOC} kiln --operation {op} -")
        );
    }
    spec["servers"]
        .as_array_mut()
        .unwrap()
        .push(json!({"url":"https://fallback.example"}));
    spec["paths"]["/b"]["get"]["servers"] =
        json!([{"url":"https://first.example"},{"url":"https://fallback.example"}]);
    spec["paths"]["/d"] = json!({"get":empty("delta")});
    spec["paths"]["/d"]["get"]["servers"] =
        json!([{"url":"https://other.example"},{"url":"https://fallback.example"}]);
    spec["paths"]["/c"] = json!({"get":empty("gamma")});
    spec["paths"]["/c"]["get"]["security"] = json!([{"token":[]}]);
    spec["components"] = json!({"securitySchemes":{"token":{"type":"http","scheme":"bearer"}}});
    j.file("service.json", spec.to_string());
    j.run(&["init", "different.obi"], 0);
    j.run(
        &[
            "source",
            "add",
            "different.obi",
            "kiln",
            "--from",
            "service.json",
        ],
        0,
    );
    j.input(
        &["context", "set", "different.obi", "kiln", "-"],
        Some(r#"{"note":"private value"}"#),
        0,
    );
    let different = j.run(&["source", "pull", "different.obi", "kiln", "-Fjson"], 0);
    assert_eq!(
        different.json()["contextChanges"].as_array().unwrap().len(),
        4
    );
    assert!(!different.err.contains("private value"));
    different.says(&[
        r#"Supply a shared choice with ob context set different.obi kiln -, for example {"server":{"url":"https://first.example"}}."#,
        "This command replaces the stored object, which holds note (include the members you want to keep).",
        "2 bindings still need context:",
        "delta.kiln",
        "gamma.kiln",
    ]);
    different.says(&[
        "delta.kiln: ob context set different.obi kiln --operation delta -",
        "gamma.kiln: ob context set different.obi kiln -",
    ]);
    assert!(!different.err.contains("--operation alpha"));
    assert!(!different.err.contains("--operation beta"));
    j.finish();
}

#[test]
fn a_shared_choice_must_preserve_working_bindings_of_the_source() {
    let mut spec = api(
        "3.1.0",
        "https://a.example",
        json!({
            "/one":{"get":empty("one")}, "/two":{"get":empty("two")},
            "/three":{"get":empty("three")}, "/four":{"get":empty("four")}
        }),
    );
    spec["servers"] = json!([{"url":"https://a.example"},{"url":"https://b.example"}]);
    spec["paths"]["/three"]["get"]["servers"] = json!([{"url":"https://c.example"}]);
    spec["paths"]["/four"]["get"]["servers"] =
        json!([{"url":"https://d.example"},{"url":"https://e.example"}]);

    for existing in [false, true] {
        let j = Journey::new("keep a working binding when supplying a choice", 0);
        j.file("service.json", spec.to_string());
        j.run(&["source", "add", DOC, "api", "--from", "service.json"], 0);
        let pull = ["source", "pull", DOC, "api"];
        if existing {
            j.run(&[&pull[..], &["--add", "three.api"]].concat(), 0);
            call(&j, "three", &["--preflight"], 0);
            // The two selected additions have identical challenges. Even the
            // short command for that case must respect the stored binding.
            let subset = j.run(
                &[
                    &pull[..],
                    &["--dry-run", "--add", "one.api", "--add", "two.api"],
                ]
                .concat(),
                0,
            );
            assert!(
                !subset
                    .err
                    .contains(&format!("ob context set {DOC} api -\n")),
                "{}",
                subset.err
            );
            for op in ["one", "two"] {
                subset.says(&[&format!("ob context set {DOC} api --operation {op} -")]);
            }
        }
        for flags in [&["--dry-run"][..], &[]] {
            let report = j.run(&[&pull[..], flags].concat(), 0);
            assert!(
                !report.err.contains(&format!("ob context set {DOC} api -,")),
                "{}",
                report.err
            );
            for op in ["one", "two", "four"] {
                report.says(&[&format!("ob context set {DOC} api --operation {op} -")]);
            }
        }
        for (op, url) in [("one", "a"), ("two", "b"), ("four", "d")] {
            j.input(
                &["context", "set", DOC, "api", "--operation", op, "-"],
                Some(&json!({"server":{"url":format!("https://{url}.example")}}).to_string()),
                0,
            );
            call(&j, op, &["--preflight"], 0);
            call(&j, "three", &["--preflight"], 0);
        }
        j.finish();
    }
}

#[test]
fn remaining_choice_commands_stop_at_ten_bindings() {
    let j = Journey::new("find each outstanding choice after a shared choice", 0);
    let mut spec = api("3.1.0", "https://a.example", json!({}));
    spec["servers"] = json!([{"url":"https://a.example"},{"url":"https://b.example"}]);
    for i in 0..25 {
        let op = format!("read{i:02}");
        let mut get = empty(&op);
        if i >= 13 {
            get["servers"] = json!([{"url":"https://c.example"},{"url":"https://d.example"}]);
        }
        spec["paths"][format!("/{op}")] = json!({"get":get});
    }
    let report = add(&j, &spec);
    report.says(&["12 bindings still need context", "and 2 more", "-F json"]);
    for i in 13..23 {
        let op = format!("read{i:02}");
        report.says(&[&format!(
            "{op}.kiln: ob context set {DOC} kiln --operation {op} -"
        )]);
    }
    assert_eq!(report.err.matches("--operation").count(), 10);
    j.finish();
}

#[test]
fn context_advice_includes_unsecured_server_choices() {
    let j = Journey::new("choose a server when a new binding needs context", 0);
    let mut spec = api(
        "3.1.1",
        "https://kiln.example",
        json!({"/read":{"get":empty("read")}}),
    );
    spec["paths"]["/read"]["servers"] =
        json!([{"url":"https://first.example"},{"url":"https://next.example"}]);
    let added = add(&j, &spec);
    // A run that wrote names the command, since running it again reports no change.
    added.says(&["1 new binding of source kiln needs context according to preflight: read.kiln. Supply it with ob context set "]);
    assert!(
        !added.err.contains("-F json lists each binding"),
        "{}",
        added.err
    );

    spec["paths"]["/next"] = spec["paths"]
        .as_object_mut()
        .unwrap()
        .remove("/read")
        .unwrap();
    spec["paths"]["/external"] = json!({"$ref":"./other.json"});
    j.file("service.json", spec.to_string());
    let replaced = j.run(
        &[
            "source",
            "add",
            DOC,
            "kiln",
            "--from",
            "service.json",
            "--replace",
            "-Fjson",
        ],
        0,
    );
    assert!(!replaced.err.contains("unknown whether context"));
    assert_eq!(
        replaced.json()["contextChanges"],
        json!([{
            "source":"kiln", "binding":"read.kiln", "operation":"read", "status":"unknown"
        }])
    );
    spec["components"]["securitySchemes"]["token"] = json!({"type":"http","scheme":"bearer"});
    j.file("service.json", spec.to_string());
    j.run(
        &[
            "source",
            "add",
            DOC,
            "kiln",
            "--from",
            "service.json",
            "--replace",
        ],
        0,
    )
    .says(&["preflight for read through read.kiln: unknown whether context is newly required"]);
    j.finish();
}

#[test]
fn several_passing_sources_share_one_readd_hint() {
    let j = Journey::new("check three embedded sources", 0);
    for (key, name) in [("first", "one"), ("second", "two"), ("third", "three")] {
        j.file(
            "input.json",
            api(
                "3.1.1",
                "http://127.0.0.1",
                json!({(format!("/{name}")):{"get":output(name, JSON, json!({"type":"integer"}))}}),
            )
            .to_string(),
        );
        j.run(
            &["source", "add", DOC, key, "--from", "input.json", "--pull"],
            0,
        );
    }
    let mut doc = j.obi();
    doc["operations"]["two"]["output"]["minimum"] = json!(5);
    j.file(DOC, doc.to_string());
    let result = j.run(&["source", "pull", DOC, "--check"], 1);
    result.says(&[
        "the check passed for first and third",
        &format!(
            "ob source pull {DOC} '<source>' --check prints the re-add command for one source"
        ),
    ]);
    assert!(!result.err.contains("ob source add"));
    let one = j.run(&["source", "pull", DOC, "third", "--check"], 0);
    one.says(&[&format!(
        "ob source add {DOC} third --from '<file>' --replace --dry-run"
    )]);
    j.finish();
}

#[test]
fn the_first_pull_reports_deprecation_beneath_the_added_binding() {
    let j = Journey::new("see source deprecation on the first pull", 0);
    let mut op = empty("retire");
    op["deprecated"] = json!(true);
    let spec = api(
        "3.1.0",
        "https://example.test",
        json!({"/retire":{"put":op}, "/wait":{"get":{"operationId":"wait","deprecated":true,"responses":{"204":{"description":"done"}}}}}),
    );
    j.file("service.json", spec.to_string());
    j.run(&["source", "add", DOC, "kiln", "--from", "service.json"], 0);
    let source = ["source", "pull", DOC, "kiln"];
    let json = j
        .run(&[&source[..], &["--dry-run", "-Fjson"]].concat(), 0)
        .json();
    assert_eq!(
        json["sources"][0]["report"]["added"][0]["notices"],
        json!([{
            "code":"openbindings.openapi.deprecated-operation",
            "message":"The source marks PUT /retire deprecated."
        }])
    );
    let before = j.obi();
    for (flags, label) in [
        (vec!["--dry-run", "--add", "retire.kiln"], "would add"),
        (vec!["--add", "retire.kiln"], "added"),
        (vec![], "added"),
    ] {
        j.file(DOC, before.to_string());
        let report = j.run(&[&source[..], &flags].concat(), 0);
        assert_eq!(
            report.err.contains("GET /wait deprecated"),
            flags.is_empty(),
            "{}",
            report.err
        );
        let mut lines = report
            .err
            .lines()
            .skip_while(|line| !line.contains("operations/retire, bindings/retire.kiln"));
        assert!(lines.next().unwrap().trim_start().starts_with(label));
        assert_eq!(
            lines
                .next()
                .unwrap()
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" "),
            "notice bindings/retire.kiln: The source marks PUT /retire deprecated. (openbindings.openapi.deprecated-operation)"
        );
    }
    j.finish();
}

#[test]
fn deprecations_follow_visible_rows_and_named_apply_reports_its_selection() {
    let j = Journey::new("inspect deprecations and apply a named proposal", 0);
    let mut paths = json!({});
    for n in 0..12 {
        let key = format!("read{n:02}");
        let mut op = output(&key, JSON, json!({"type":"string"}));
        op["deprecated"] = json!(true);
        paths[format!("/{key}")] = json!({"get":op});
    }
    let spec = api("3.1.0", "https://example.test", paths);
    j.file("spec.json", spec.to_string());
    j.run(&["source", "add", DOC, "kiln", "--from", "spec.json"], 0);
    let pull = ["source", "pull", DOC, "kiln"];
    let check = [&pull[..], &["--check"]].concat();
    let offered = j.run(&check, 0);
    offered.says(&["and 2 more binding additions; -F json lists them all"]);
    assert_eq!(offered.out.matches("deprecated-operation").count(), 10);
    assert!(!offered.out.contains("read11.kiln"));
    j.run(&pull, 0);
    let current = j.run(&check, 0);
    current.says(&["and 2 more current entries, including 2 with notices; -F json lists them all"]);
    assert_eq!(current.out.matches("deprecated-operation").count(), 10);
    let full = j.run(&[&check[..], &["-Fjson"]].concat(), 0).json();
    let entries = full["sources"][0]["report"]["existing"].as_array().unwrap();
    assert_eq!(entries.len(), 12);
    assert!(entries.iter().all(|entry| entry["notices"][0]["code"] == "openbindings.openapi.deprecated-operation"));
    let mut doc = j.obi();
    for key in ["read00", "read01"] {
        doc["operations"][key]["output"] = json!({"type":"integer"});
    }
    j.file(DOC, doc.to_string());
    let applied = j.run(&[&pull[..], &["--apply=bindings/read00.kiln"]].concat(), 0);
    applied.says(&[
        "applied 1 proposal",
        "1 proposal left",
        "GET /read00 deprecated",
    ]);
    assert_eq!(applied.err.matches("deprecated-operation").count(), 1);
    let after = j.obi();
    assert_eq!(after["operations"]["read00"]["output"]["type"], "string");
    assert_eq!(after["operations"]["read01"]["output"]["type"], "integer");
    j.finish();
}

#[test]
fn optional_receiver_evidence_never_becomes_a_source_edit() {
    let j = Journey::new("inspect callbacks and webhooks in a temporary interface", 0);
    let mut paths = json!({});
    for i in 0..12 {
        paths[format!("/op{i:02}")] = json!({"get":empty(&format!("read{i:02}"))});
    }
    paths["/op00"]["get"]["callbacks"] = json!({"updated":{
        "https://example.invalid/secret?key=HIDDEN_VALUE":{"post":empty("accept")}
    }});
    let mut spec = api("3.1.0", "https://example.org", paths);
    spec["webhooks"] = json!({"created":{"post":empty("notice"),"put":empty("another")}});
    j.file("orders.json", spec.to_string());
    j.run(&["source", "add", DOC, "kiln", "--from", "orders.json"], 0);
    let args = ["source", "pull", DOC, "kiln"];
    let initial = j.run(&[&args[..], &["-Fjson"]].concat(), 0).json();
    let source = &initial["sources"][0];
    let note = &source["supplementaryNotices"][0];
    assert_eq!(note["code"], "openbindings.openapi.receiver-inventory");
    assert_eq!(note["details"]["methods"].as_array().unwrap().len(), 3);
    assert!(!note.to_string().contains("HIDDEN_VALUE"));
    assert_eq!(source["report"]["added"].as_array().unwrap().len(), 12);
    assert_eq!(source["report"]["omitted"].as_array().unwrap().len(), 1);
    assert!(j.obi().get("dependencies").is_none());
    let before = std::fs::read(j.path(DOC)).unwrap();
    let checked = j
        .run(&[&args[..], &["--check", "-Fjson"]].concat(), 0)
        .json();
    assert_eq!(note, &checked["sources"][0]["supplementaryNotices"][0]);
    assert_eq!(
        checked["sources"][0]["report"]["existing"]
            .as_array()
            .unwrap()
            .len(),
        12
    );
    super::runner::check_report_schema(&initial, "source-pull.json");
    super::runner::check_report_schema(&checked, "source-pull.json");
    j.run(&[&args[..], &["--check"]].concat(), 0).says(&[
        "Receiver discovery found 2 declarations and 3 methods",
        "and 2 more current entries",
    ]);
    j.run(&[&args[..], &["--apply=sources/kiln"]].concat(), 2);
    assert_eq!(std::fs::read(j.path(DOC)).unwrap(), before);
    j.finish();
}
