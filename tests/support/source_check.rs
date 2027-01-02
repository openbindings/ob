use super::*;

fn description(version: &str, paths: Value) -> Value {
    json!({"openapi":version,"info":{"title":"Test","version":"1"},"paths":paths})
}

#[test]
fn pull_keeps_a_binding_when_its_path_item_cannot_be_read() {
    let s = Session::new();
    let mut api = description(
        "3.1.0",
        json!({"/read":{"get":{"operationId":"read","responses":{"204":{"description":"Done"}}}}}),
    );
    s.put("doc", BASE);
    s.put_json("api.json", &api);
    s.ob(&[
        "source", "add", "doc", "api", "--from", "api.json", "--pull",
    ])
    .code(0);
    api["paths"]["/read"] = json!({"$ref":"common.yaml#/components/pathItems/Read"});
    s.put_json("api.json", &api);
    s.ob(&[
        "source",
        "add",
        "doc",
        "api",
        "--from",
        "api.json",
        "--replace",
    ])
    .code(0);
    let check = s
        .ob(&["source", "pull", "doc", "api", "--check", "-F", "json"])
        .code(4);
    let report: Value = serde_json::from_str(&check.stdout).unwrap();
    let binding = &report["sources"][0]["report"]["existing"][0];
    assert_eq!(binding["binding"], "read.api");
    assert_eq!(binding["status"], "unassessed");
    assert_eq!(
        binding["reasonCode"],
        "openbindings.openapi.path-item-resource-missing"
    );
    assert_eq!(
        binding["details"]["remedy"],
        json!({"kind":"resource","target":"common.yaml"})
    );
    let before = s.text("doc");
    s.ob(&["source", "pull", "doc", "api", "--keep=bindings/read.api"])
        .code(2);
    s.ob(&["source", "pull", "doc", "api", "--check"]).code(4);
    assert_eq!(s.text("doc"), before);
}

#[test]
fn a_replacement_locates_unusable_binding_data_and_gives_the_kind_remedy() {
    let s = Session::new();
    let mut api = description(
        "3.1.0",
        json!({"/read":{"get":{"operationId":"read","responses":{"204":{"description":"Done"}}}}}),
    );
    s.put("doc", BASE);
    s.put_json("api.json", &api);
    s.ob(&[
        "source", "add", "doc", "api", "--from", "api.json", "--pull",
    ])
    .code(0);
    let held = s.json("doc");
    api["info"]["version"] = json!("2");
    s.put_json("api.json", &api);
    for (member, value, finding) in [
        (
            "media",
            "image/*",
            "media is not a media type with no *, CR, LF or boundary parameter (OA31-024)",
        ),
        (
            "output",
            "$ +",
            "embedded expressions are retired. Use native placement or an ordinary operation (OA31-024)",
        ),
    ] {
        let mut doc = held.clone();
        doc["bindings"]["read.api"]["data"][member] = json!(value);
        s.put_json("doc", &doc);
        let result = s
            .ob(&[
                "source",
                "add",
                "doc",
                "api",
                "--from",
                "api.json",
                "--replace",
                "-F",
                "json",
            ])
            .code(0);
        let report: Value = serde_json::from_str(&result.stdout).unwrap();
        let detail = report["warnings"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|warning| warning["details"].as_array())
            .flatten()
            .filter_map(Value::as_str)
            .find(|detail| detail.contains("binding read.api:"))
            .unwrap_or_else(|| panic!("missing {member} finding in {report}"));
        assert!(detail.contains(finding), "{detail}");
        assert!(
            detail.ends_with(&format!(
                "Correct binding data at \"/{member}\". (at /bindings/read.api/data/{member})"
            )),
            "{detail}"
        );
    }
}

#[test]
fn built_in_pull_and_check_report_source_deprecation_without_editing() {
    let s = Session::new();
    let mut api = description(
        "3.1.0",
        json!({"/read":{"get":{"operationId":"read","responses":{"204":{"description":"Done"}}}}}),
    );
    s.put("doc", BASE);
    s.put_json("api.json", &api);
    s.ob(&[
        "source", "add", "doc", "api", "--from", "api.json", "--pull",
    ])
    .code(0);
    api["paths"]["/read"]["get"]["deprecated"] = json!(true);
    s.put_json("api.json", &api);
    s.ob(&[
        "source",
        "add",
        "doc",
        "api",
        "--from",
        "api.json",
        "--replace",
    ])
    .code(0);
    let before = s.text("doc");
    for flags in [&[][..], &["--check"][..]] {
        let args = [&["source", "pull", "doc", "api"][..], flags].concat();
        let output = s.ob(&args).code(0);
        let text = if flags.is_empty() {
            output.stderr
        } else {
            output.stdout
        };
        assert!(text.contains("api   local.openapi-3.1.r4"));
        assert!(text.contains("notice      bindings/read.api: The source marks GET /read deprecated. (openbindings.openapi.deprecated-operation)"), "{text}");
        let reply = s.ob(&[args.as_slice(), &["-F", "json"]].concat()).code(0);
        let report: Value = serde_json::from_str(&reply.stdout).unwrap();
        let source = &report["sources"][0];
        assert_eq!(source["source"], "api");
        assert_eq!(
            source["report"]["existing"],
            json!([{
                "binding":"read.api","status":"current","notices":[{
                    "code":"openbindings.openapi.deprecated-operation",
                    "message":"The source marks GET /read deprecated.",
                    "details":{"path":"/read","method":"get"}
                }]
            }])
        );
        assert_eq!(s.text("doc"), before);
    }
}

/// A refusal at the old target cannot prove the key requirement is new.
/// A challenge from the new preflight does not prove that the target fits.
#[test]
fn refresh_reports_current_challenges_even_when_the_old_target_exceeds_the_limit() {
    let s = Session::new();
    let origin = "https://example.test";
    let max = openbindings_cli::kinds::openapi_options()
        .limits
        .target_bytes;
    let path = format!("/{}", "a".repeat(max - origin.len() - "/longpath".len()));
    let mut api = description(
        "3.1.2",
        json!({(path):{"get":{
            "operationId":"read","responses":{"204":{"description":"Done"}}
        }}}),
    );
    api["servers"] =
        json!([{"url":format!("{origin}/{{p}}"),"variables":{"p":{"default":"longpath"}}}]);
    s.put("doc", BASE);
    s.put_json("api.json", &api);
    let add = [
        "source", "add", "doc", "api", "--from", "api.json", "-Fjson",
    ];
    s.ob(&[&add[..], &["--pull"]].concat()).code(0);
    let before = s.text("doc");
    for value in ["longpath", "x"] {
        let mut replacement = api.clone();
        replacement["servers"][0]["variables"]["p"]["default"] = json!(value);
        replacement["security"] = json!([{"key":[]}]);
        replacement["components"]["securitySchemes"]["key"] =
            json!({"in":"header","name":"X-Secret","type":"apiKey"});
        s.put_json("api.json", &replacement);
        for extra in [&[][..], &["--pull"][..]] {
            let reply = s
                .ob(&[&add[..], &["--replace", "--dry-run"], extra].concat())
                .code(0);
            let report: Value = serde_json::from_str(&reply.stdout).unwrap();
            assert_eq!(
                report["contextChanges"],
                json!([{
                    "source":"api","binding":"read.api","operation":"read",
                    "status":"unknown","currentContextRequired":true
                }])
            );
            assert!(
                reply
                    .stderr
                    .contains("would ask for binding context for 1 binding"),
                "{}",
                reply.stderr
            );
            assert!(!reply.stderr.contains("ob context set"));
            assert!(!reply.stderr.contains("X-Secret"));
            assert_eq!(s.text("doc"), before);
        }
    }
}

#[test]
fn refresh_compares_preflight_with_the_choices_each_entry_would_receive() {
    let s = Session::new();
    let first = json!({"url":"https://one.example.test"});
    let second = json!({"url":"https://two.example.test"});
    let get = |id| json!({"operationId":id,"responses":{"204":{"description":"done"}}});
    let mut api = description(
        "3.1.0",
        json!({
            "/read":{"get":get("read")}, "/choose":{"get":get("choose")}, "/old":{"get":get("moved")}
        }),
    );
    api["servers"] = json!([first]);
    api["paths"]["/choose"]["get"]["servers"] = json!([first, second]);
    s.put("doc", BASE);
    s.put_json("api.json", &api);
    let add = |extra: &[&str]| {
        let args = [
            &[
                "source", "add", "doc", "api", "--from", "api.json", "-F", "json",
            ][..],
            extra,
        ]
        .concat();
        s.ob(&args).code(0)
    };
    add(&["--pull"]);
    let before = s.text("doc");
    api["servers"] = json!([first, second]);
    let moved = api["paths"]
        .as_object_mut()
        .unwrap()
        .remove("/old")
        .unwrap();
    api["paths"]["/new"] = moved;
    s.put_json("api.json", &api);
    let expected = json!([
        {"source":"api","operation":"moved","binding":"moved.api","status":"unknown"},
        {"source":"api","operation":"read","binding":"read.api","status":"newly-required","command":"ob context set doc api --operation read -"}
    ]);
    for flags in [
        vec!["--replace", "--dry-run"],
        vec!["--replace", "--pull", "--dry-run"],
        vec!["--replace", "--pull"],
    ] {
        let report = add(&flags);
        let data: Value = serde_json::from_str(&report.stdout).unwrap();
        assert_eq!(data["contextChanges"], expected);
        assert!(
            report.stderr.contains(
                "context according to preflight. Supply it with ob context set doc api --operation read -"
            )
        );
        if flags.contains(&"--dry-run") {
            assert_eq!(s.text("doc"), before);
        }
    }
    // Taking the move repairs a binding whose old target cannot answer.
    let moved = s
        .ob(&[
            "source",
            "pull",
            "doc",
            "api",
            "--apply=bindings/moved.api",
            "-F",
            "json",
        ])
        .code(0);
    let moved: Value = serde_json::from_str(&moved.stdout).unwrap();
    assert_eq!(
        moved["contextChanges"],
        json!([{"source":"api","operation":"moved","binding":"moved.api","status":"unknown","currentContextRequired":true}])
    );

    // A choice for every operation answers all three. Dropping the record
    // makes them newly need it.
    s.ob_in(
        &["context", "set", "doc", "api", "--all-operations", "-"],
        &json!({"server":first}).to_string(),
    )
    .code(0);
    // Two bindings only lost the record. One shared answer also fits the
    // operation whose choices changed.
    let mut mixed = api.clone();
    mixed["paths"]["/choose"]["get"]["servers"] =
        json!([first, second, {"url":"https://three.example.test"}]);
    s.put_json("api.json", &mixed);
    let mixed = add(&["--replace", "--dry-run"]);
    assert!(mixed.stderr.contains("2 bindings of source api would need context after removal of the stored record: moved.api, read.api."), "{}", mixed.stderr);
    assert!(mixed.stderr.contains("3 bindings of source api would need context according to preflight. Supply a shared choice with ob context set doc api -"));
    assert_eq!(mixed.stderr.matches("ob context set doc api").count(), 1);
    api["info"]["version"] = json!("2");
    s.put_json("api.json", &api);
    for flags in [
        vec!["--replace", "--dry-run"],
        vec!["--replace", "--dry-run", "--keep-context"],
        vec!["--replace", "--keep-context"],
    ] {
        let report = add(&flags);
        let data: Value = serde_json::from_str(&report.stdout).unwrap();
        if flags.contains(&"--keep-context") {
            assert!(data.get("contextChanges").is_none(), "{data}");
        } else {
            let changes = data["contextChanges"].as_array().unwrap();
            let operations: Vec<_> = changes
                .iter()
                .map(|c| {
                    assert_eq!(c["status"], "newly-required");
                    c["operation"].as_str().unwrap()
                })
                .collect();
            assert_eq!(operations, ["choose", "moved", "read"]);
            let summary = report.stderr.find("would replace source").unwrap();
            let warning = report.stderr.find("would be removed").unwrap();
            let keep = report.stderr.find("hint: --keep-context").unwrap();
            let count = report
                .stderr
                .find("3 bindings of source api would need context because the replacement would remove stored context")
                .unwrap();
            assert!(summary < warning && warning < keep && keep < count);
            assert!(report.stderr.contains(
                "choose.api, moved.api, read.api. Supply it with ob context set doc api -"
            ));
        }
    }
    s.ob(&["invoke", "doc", "read", "--preflight"]).code(0);
    s.ob(&["invoke", "doc", "choose", "--preflight"]).code(0);
    api["info"]["version"] = json!("3");
    s.put_json("api.json", &api);
    let report = add(&["--replace"]);
    let data: Value = serde_json::from_str(&report.stdout).unwrap();
    let changes = data["contextChanges"].as_array().unwrap();
    assert_eq!(changes.len(), 3);
    assert!(report.stderr.contains(
        "3 bindings of source api need context because the replacement removed stored context"
    ));
    assert!(!report.stderr.contains("-F json lists each binding"));
    assert!(report.stderr.contains("Supply it with ob context set doc api -\n    or per operation, such as: ob context set doc api --operation choose -"));
    assert_eq!(report.stderr.matches("--operation").count(), 1);
    for (change, op) in changes.iter().zip(["choose", "moved", "read"]) {
        assert_eq!(
            change["command"],
            format!("ob context set doc api --operation {op} -")
        );
    }
}

#[test]
fn context_given_to_replace_does_not_supply_a_future_call() {
    let s = Session::new();
    let mut api = description(
        "3.1.0",
        json!({"/read":{"get":{"operationId":"read","responses":{"204":{"description":"done"}}}}}),
    );
    api["servers"] = json!([{"url":"https://api.example.test"}]);
    s.put("doc", BASE);
    s.put_json("api.json", &api);
    s.ob(&[
        "source", "add", "doc", "api", "--from", "api.json", "--pull",
    ])
    .code(0);
    api["components"] = json!({"securitySchemes":{"token":{"type":"http","scheme":"bearer"}}});
    api["security"] = json!([{"token":[]}]);
    s.put_json("api.json", &api);
    s.put_json(
        "one-call",
        &json!({"credentials":{"https://api.example.test":{"token":"private-refresh-value"}}}),
    );
    let report = s
        .ob(&[
            "source",
            "add",
            "doc",
            "api",
            "--from",
            "api.json",
            "--replace",
            "--context",
            "@one-call",
            "-F",
            "json",
        ])
        .code(0);
    let data: Value = serde_json::from_str(&report.stdout).unwrap();
    assert_eq!(
        data["contextChanges"],
        json!([{"source":"api","binding":"read.api","operation":"read","status":"newly-required","command":"ob context set doc api -"}])
    );
    assert!(!report.stdout.contains("private-refresh-value"));
    assert!(!report.stderr.contains("private-refresh-value"));
    s.ob(&["invoke", "doc", "read", "--preflight"]).code(3);
}

#[test]
fn an_unassessed_input_remains_visible_across_replacement() {
    // OpenAPI refusal replay 133 (wildcard) and 136 (selected part media).
    for multipart in [false, true] {
        let s = Session::new();
        let (content, mut data, changed) = if multipart {
            (
                json!({"multipart/form-data":{
                    "encoding":{"photo":{"contentType":"text/plain, image/png"}},
                    "schema":{"type":"object","properties":{"photo":{"type":"string"}}}
                }}),
                json!({"media":"multipart/form-data","partMedia":{"photo":"image/png"}}),
                "/multipart~1form-data/schema/properties/photo/type",
            )
        } else {
            (
                json!({"*/*":{"schema":{"type":"string"}},"application/json":{"schema":{"type":"object"}}}),
                json!({"media":"multipart/mixed"}),
                "/*~1*/schema/type",
            )
        };
        data["method"] = json!("post");
        data["path"] = json!("/x");
        data["input"] = json!({"body":"*"});
        let mut api = description(
            "3.1.2",
            json!({"/x":{"post":{
                "operationId":"action","requestBody":{"content":content},
                "responses":{"204":{"description":"empty"}}
            }}}),
        );
        if multipart {
            api["paths"]["/x"]["post"]["requestBody"]["required"] = json!(true);
        }
        let doc = json!({"openbindings":"0.2.0","operations":{"target":{}},
            "bindings":{"target":{"operation":"target","source":"api","data":data}},
            "sources":{"api":{"kind":KIND,"data":{"document":api}}}});
        s.put_json("doc", &doc);
        let pull = |flag, code| {
            let r = s
                .ob(&["source", "pull", "doc", "api", flag, "-Fjson"])
                .code(code);
            serde_json::from_str::<Value>(&r.stdout).unwrap()
        };
        let initial = pull("--check", 4);
        assert_eq!(
            initial["sources"][0]["report"]["existing"][0]["status"],
            "unassessed"
        );
        let before = s.json("doc");
        *api["paths"]["/x"]["post"]["requestBody"]["content"]
            .pointer_mut(changed)
            .unwrap() = json!("integer");
        s.put_json("next.json", &api);
        let add = [
            "source",
            "add",
            "doc",
            "api",
            "--from",
            "next.json",
            "--replace",
        ];
        s.ob(&[&add[..], &["--check"]].concat()).code(1);
        assert_eq!(s.json("doc"), before);
        s.ob(&add).code(0);
        let checked = pull("--check", 4);
        let source = &checked["sources"][0];
        let entry = &source["report"]["existing"][0];
        assert_eq!(entry["status"], "unassessed");
        assert!(entry.get("proposal").is_none());
        assert!(source.get("kept").is_none());
        pull("--apply", 0);
        assert_eq!(
            pull("--check", 4)["sources"][0]["report"]["existing"][0],
            *entry
        );
        assert_eq!(s.json("doc")["operations"], doc["operations"]);
        assert_eq!(s.json("doc")["bindings"], doc["bindings"]);
    }
}

#[test]
fn matching_proposals_do_not_settle_record_conflicts() {
    let s = Session::new();
    let mut api = description(
        "3.2.1",
        json!({"/items":{"get":{
            "operationId":"items","responses":{"200":{"description":"Stream",
            "content":{"application/x-ndjson":{"itemSchema":{"type":"integer"}}}}}
        }}}),
    );
    api["servers"] = json!([{"url":"https://items.example"}]);
    let doc = json!({"openbindings":"0.2.0",
        "sources":{"api":{"kind":"local.openapi-3.2.r5","data":{"document":api}}},
        "operations":{"items":{"input":{"type":"object","properties":{},"additionalProperties":false},
                    "output":{"type":"array","items":{"type":"integer"},"minItems":2}}},
        "bindings":{"items.api":{"operation":"items","source":"api",
            "data":{"path":"/items","method":"get","input":{}}}}});
    s.put_json("doc", &doc);
    let pull = |args: &[&str]| s.ob(&[&["source", "pull", "doc", "api"][..], args].concat());
    let before = pull(&["--check", "-Fjson"]).code(1);
    let first: Value = serde_json::from_str(&before.stdout).unwrap();
    let entry = &first["sources"][0]["report"]["existing"][0];
    assert_eq!(entry["status"], "stale", "{entry}");
    assert!(entry.get("proposal").is_some(), "{entry}");
    let mut legacy = doc.clone();
    legacy["sources"]["api"]["x-ob-pull"] = json!({"kept":{"items.api":"legacy"}});
    s.put_json("doc", &legacy);
    let text = pull(&["--check"]).code(1).stdout;
    assert!(
        text.contains("writing it would widen the authored output"),
        "{text}"
    );
    assert!(
        !text.contains("nothing stale, unmatched or in conflict"),
        "{text}"
    );
    assert!(!text.contains("saved proposal"));
    assert_eq!(s.json("doc"), legacy);
}

#[test]
fn an_unassessed_record_conflict_remains_visible() {
    let s = Session::new();
    let mut api = description(
        "3.2.1",
        json!({"/items":{"get":{
            "operationId":"items","responses":{"200":{"description":"Stream",
            "content":{"application/x-ndjson":{"itemSchema":{"type":"integer"}}}}}
        }}}),
    );
    api["servers"] = json!([{"url":"https://items.example"}]);
    let doc = json!({"openbindings":"0.2.0",
        "sources":{"api":{"kind":"local.openapi-3.2.r5","data":{"document":api}}},
        "operations":{"items":{"input":{"type":"object","properties":{},"additionalProperties":false},
                    "output":{"type":"array","items":{"type":"integer"},"minItems":2}}},
        "bindings":{"items.api":{"operation":"items","source":"api",
            "data":{"path":"/items","method":"get","responseMedia":"application/x-ndjson","input":{}}}}});
    s.put_json("doc", &doc);
    let pull = |args: &[&str]| s.ob(&[&["source", "pull", "doc", "api"][..], args].concat());
    let before = pull(&["--check", "-Fjson"]).code(4);
    let first: Value = serde_json::from_str(&before.stdout).unwrap();
    let entry = &first["sources"][0]["report"]["existing"][0];
    assert_eq!(
        entry["reasonCode"],
        "openbindings.openapi.sequence-record-output-indeterminate"
    );
    let kept = s.json("doc");
    let text = pull(&["--check"]).code(4).stdout;
    assert!(
        text.contains("writing it would widen the authored output"),
        "{text}"
    );
    assert!(!text.contains("saved observation"));
    assert!(
        !text.contains("nothing stale, unmatched or in conflict"),
        "{text}"
    );
    let after = pull(&["--check", "-Fjson"]).code(4);
    let report: Value = serde_json::from_str(&after.stdout).unwrap();
    assert_eq!(report["sources"][0]["report"]["existing"][0], *entry);
    assert_eq!(kept["operations"], doc["operations"]);
    assert_eq!(s.json("doc"), kept);
}

#[test]
fn assess_failure_outputs_freshly_on_each_pull() {
    let s = Session::new();
    let responses = json!({"200":{"description":"ok","content":{"application/json":{"schema":{"type":"array"}}}},
                           "404":{"description":"absent","content":{"application/json":{"schema":{"type":"object"}}}}});
    let api = description(
        "3.1.0",
        json!({"/list":{"get":{"operationId":"listThings","responses":responses}}}),
    );
    let doc = json!({"openbindings":"0.2.0","sources":{"api":{"kind":KIND,"data":{"document":api}}},
        "bindings":{"listThings.api":{"operation":"listThings","source":"api","data":{"path":"/list","method":"get","responseMedia":"application/json","input":{},"failure":["404"]}}},
        "operations":{"listThings":{"input":{"type":"object","properties":{},"additionalProperties":false},
                                   "output":{"anyOf":[{"type":"array"},{"type":"object"}]}}}});
    s.put_json("doc", &doc);
    let pull = |args: &[&str]| s.ob(&[&["source", "pull", "doc", "api"][..], args].concat());
    let checked = pull(&["--check", "-Fjson"]).code(4);
    let report: Value = serde_json::from_str(&checked.stdout).unwrap();
    assert!(report["sources"][0].get("kept").is_none());
    pull(&["--prune"]).code(0);
    let mut changed = s.json("doc");
    for status in ["200", "404"] {
        let mut drift = changed.clone();
        drift["sources"]["api"]["data"]["document"]["paths"]["/list"]["get"]["responses"][status]
            ["content"]["application/json"]["schema"] = json!({"type":"integer"});
        s.put_json("doc", &drift);
        pull(&["--check"]).code(4);
        assert_eq!(s.json("doc"), drift);
    }
    changed["sources"]["api"]["data"]["document"]["paths"]["/list"]["get"]["parameters"] =
        json!([{"name":"page","in":"query","required":true,"schema":{"type":"integer"}}]);
    s.put_json("doc", &changed);
    pull(&["--check"]).code(1);
}

fn browse_location() -> Value {
    let service = description(
        "3.0.3",
        json!({"/items":{"get":{
            "operationId":"listItems","parameters":[{"name":"warehouse","in":"query","schema":{"type":"string"}}],
            "responses":{"204":{"description":"No content"}}
        }}}),
    );
    json!({
        "openbindings":"0.2.0",
        "sources":{"stockroom":{"kind":"local.openapi-3.0.r4","data":{"document":service}}},
        "operations":{"browseLocation":{"input":{"type":"object","properties":{"location":{"type":"string"}},
            "required":["location"],"additionalProperties":false}}},
        "bindings":{"browseLocation.stockroom":{"operation":"browseLocation","source":"stockroom",
            "data":{"path":"/items","method":"get","input":{"query":{"warehouse":"location"}}}}}
    })
}

#[test]
fn legacy_decisions_neither_hide_a_proposal_nor_allow_an_implicit_write() {
    let s = Session::new();
    let mut doc = browse_location();
    s.put_json("doc", &doc);
    let run = |flags: &[&str]| s.ob(&[&["source", "pull", "doc", "stockroom"][..], flags].concat());
    let check =
        || serde_json::from_str::<Value>(&run(&["--check", "-Fjson"]).code(1).stdout).unwrap();
    let clean = check();
    let before = s.text("doc");
    run(&["--keep=bindings/browseLocation.stockroom"]).code(2);
    assert_eq!(s.text("doc"), before);
    let legacy = json!({"kept":{"browseLocation.stockroom":"sha256:legacy"},"keptSchemas":{"Item":"opaque"},"x-author":{"enabled":true}});
    doc["sources"]["stockroom"]["x-ob-pull"] = legacy.clone();
    s.put_json("doc", &doc);
    assert_eq!(check(), clean);
    let prior = s.text("doc");
    run(&["--apply"]).code(3);
    assert_eq!(s.text("doc"), prior);
    let fresh = Session::new();
    fresh.put("doc", &prior);
    let other = fresh
        .ob(&["source", "pull", "doc", "stockroom", "--check", "-Fjson"])
        .code(1);
    assert_eq!(serde_json::from_str::<Value>(&other.stdout).unwrap(), clean);
    let mut changed = doc["sources"]["stockroom"]["data"]["document"].clone();
    changed["paths"]["/items"]["get"]["parameters"][0]["schema"]["minLength"] = json!(2);
    s.put_json("new.json", &changed);
    s.ob(&[
        "source",
        "add",
        "doc",
        "stockroom",
        "--from",
        "new.json",
        "--replace",
    ])
    .code(0);
    assert_eq!(s.json("doc")["sources"]["stockroom"]["x-ob-pull"], legacy);
    assert_ne!(check(), clean);
    let before = s.text("doc");
    let refused = run(&["--apply"]).code(3);
    // The record names the binding; the unmatched keptSchemas names nothing.
    for part in [
        "legacy x-ob-pull",
        "bindings/browseLocation.stockroom",
        "--apply=<entry>",
    ] {
        assert!(refused.stderr.contains(part), "{part}: {}", refused.stderr);
    }
    assert_eq!(s.text("doc"), before);
    run(&["--apply=bindings/browseLocation.stockroom"]).code(0);
    assert_ne!(s.text("doc"), before);
    assert_eq!(s.json("doc")["sources"]["stockroom"]["x-ob-pull"], legacy);
}

#[test]
fn assess_both_sources_realizing_get_pet_by_id() {
    let s = Session::new();
    let param = json!({"type":"integer","exclusiveMinimum":1});
    let mut doc = json!({"openbindings":"0.2.0","operations":{"getPetById":{
        "input":{"type":"object","properties":{"petId":param},"required":["petId"],"additionalProperties":false}
    }}});
    for (key, kind, version, schema) in [
        (
            "petstore30",
            "local.openapi-3.0.r4",
            "3.0.3",
            json!({"type":"integer"}),
        ),
        ("petstore31", KIND, "3.1.0", param),
    ] {
        let service = description(
            version,
            json!({"/pet/{petId}":{"get":{"operationId":"getPetById",
            "parameters":[{"name":"petId","in":"path","required":true,"schema":schema}],
            "responses":{"204":{"description":"No content"}}}}}),
        );
        doc["sources"][key] = json!({"kind":kind,"data":{"document":service}});
        doc["bindings"][format!("getPetById.{key}")] = json!({"source":key,"operation":"getPetById",
            "data":{"path":"/pet/{petId}","method":"get","input":{"path":{"petId":"petId"}}}});
    }
    s.put_json("doc", &doc);
    let pull = |flags: &[&str]| s.ob(&[&["source", "pull", "doc"][..], flags].concat());
    pull(&["--check"]).code(1);
    let report = pull(&["--check"]).code(1);
    assert!(report.stdout.contains("current") && report.stdout.contains("stale"));
    assert_eq!(s.json("doc")["operations"], doc["operations"]);
}

#[test]
fn opaque_legacy_fields_are_preserved_but_never_read_as_verdicts() {
    for namespace in ["kept", "keptSchemas"] {
        let s = Session::new();
        let mut doc = browse_location();
        let legacy = json!({(namespace):["unrecognized"],"x-author":1});
        doc["sources"]["stockroom"]["x-ob-pull"] = legacy.clone();
        s.put_json("doc", &doc);
        for (args, expected) in [(vec!["--check"], 1), (vec![], 0)] {
            s.ob(&[&["source", "pull", "doc", "stockroom"][..], &args].concat())
                .code(expected);
            assert_eq!(s.json("doc"), doc);
        }
        // Neither can be read as names, so ob cannot rule out that it names
        // what the source's proposal changes: a plain --apply is refused.
        let refused = s
            .ob(&["source", "pull", "doc", "stockroom", "--apply"])
            .code(3);
        for part in [
            "legacy x-ob-pull",
            "bindings/browseLocation.stockroom",
            "--apply=<entry>",
        ] {
            assert!(
                refused.stderr.contains(part),
                "{namespace} {part}: {}",
                refused.stderr
            );
        }
        assert_eq!(s.json("doc"), doc);
        // Named, the proposal applies and the record stays as written.
        s.ob(&[
            "source",
            "pull",
            "doc",
            "stockroom",
            "--apply=bindings/browseLocation.stockroom",
        ])
        .code(0);
        let applied = s.json("doc");
        // The allowed write is to /operations/browseLocation alone.
        let operation = &applied["operations"]["browseLocation"];
        assert_ne!(
            *operation, doc["operations"]["browseLocation"],
            "{namespace}"
        );
        let mut rest = applied.clone();
        rest["operations"]["browseLocation"] = doc["operations"]["browseLocation"].clone();
        assert_eq!(rest, doc, "{namespace}");
        assert_eq!(applied["bindings"], doc["bindings"], "{namespace}");
        assert_eq!(applied["sources"]["stockroom"]["x-ob-pull"], legacy);
    }
}
#[test]
fn check_distinguishes_direct_and_indirect_references_to_a_whole_external_output() {
    let s = Session::new();
    let api = description(
        "3.1.0",
        json!({"/facets":{"get":{"operationId":"getFacets",
        "responses":{"200":{"description":"Facets","content":{"application/json":{
            "schema":{"$ref":"schemas/common.json#/$defs/FacetList"}
        }}}}}}}),
    );
    let bundled = json!({"$ref":"#/schemas/common/$defs/FacetList"});
    let mut doc = json!({"openbindings":"0.2.0",
        "sources":{"catalog":{"kind":KIND,"data":{"location":"https://example.test/openapi.json","document":api}}},
        "schemas":{"common":{"$id":"https://example.test/schemas/common.json","$defs":{"FacetList":{"type":"array","items":{"type":"string"}}}}},
        "operations":{"getFacets":{"input":{"type":"object","properties":{},"additionalProperties":false},"output":bundled}},
        "bindings":{"getFacets.catalog":{"source":"catalog","operation":"getFacets","data":{"path":"/facets","method":"get","responseMedia":"application/json","input":{}}}}
    });
    let run = |flags: &[&str]| s.ob(&[&["source", "pull", "doc", "catalog"][..], flags].concat());
    // A local pointer does not identify the external reference in the response.
    s.put_json("doc", &doc);
    let whole = run(&["--check"]).code(4);
    assert!(
        whole
            .stdout
            .contains("openbindings.openapi.referenced-resource-missing"),
        "{}",
        whole.stdout
    );
    assert!(
        whole
            .stdout
            .contains("Supply the resource at https://example.test/schemas/common.json.")
    );
    assert!(!whole.stdout.contains("check passes"));
    // getFacets keeps the resolved external URI as its entire output.
    let external = "https://example.test/schemas/common.json#/$defs/FacetList";
    doc["operations"]["getFacets"]["output"] = json!({"$ref":external});
    s.put_json("doc", &doc);
    let whole = run(&["--check"]).code(0);
    assert!(whole.stdout.contains(external), "{}", whole.stdout);
    assert!(
        whole
            .stdout
            .contains("openbindings.openapi.only-unjudged-members); check passes for this binding"),
        "{}",
        whole.stdout
    );
    let refused = run(&["--prune"]).code(3);
    assert!(refused.stderr.contains("pruning needs an exhaustive pull"));
    assert_eq!(s.json("doc"), doc);
    // With a body member map, the same bundled schema affects only that member.
    doc["bindings"]["getFacets.catalog"]["data"]["output"] = json!({"body":"facets"});
    doc["operations"]["getFacets"]["output"] = json!({"type":"object","properties":{"facets":bundled},"required":["facets"],"additionalProperties":false});
    s.put_json("doc", &doc);
    let before = s.text("doc");
    let member = run(&["--check"]).code(0);
    assert!(
        member.stdout.contains("unassessed")
            && member.stdout.contains(
                "openbindings.openapi.only-unjudged-members); check passes for this binding"
            ),
        "{}",
        member.stdout
    );
    let report: Value =
        serde_json::from_str(&run(&["--check", "-F", "json"]).code(0).stdout).unwrap();
    let source = &report["sources"][0];
    assert_eq!(
        source["passedUnassessed"],
        json!(["bindings/getFacets.catalog"])
    );
    let entry = &source["report"]["existing"][0];
    assert_eq!(entry["status"], "unassessed");
    assert_eq!(
        entry["reasonCode"],
        "openbindings.openapi.only-unjudged-members"
    );
    assert!(!entry["message"].as_str().unwrap().contains("check passes"));
    assert_eq!(s.text("doc"), before);
    // A proposal kept on an earlier pull keeps the existing row 64 verdict.
    doc["sources"]["catalog"]["x-ob-pull"]["kept"]["getFacets.catalog"] =
        json!("sha256:previous-proposal");
    s.put_json("doc", &doc);
    assert!(
        run(&["--check"])
            .code(0)
            .stdout
            .contains("check passes for this binding")
    );
    run(&["--keep=getFacets.catalog"]).code(2);
    assert!(
        run(&["--check"])
            .code(0)
            .stdout
            .contains("check passes for this binding")
    );
    let kept = s.text("doc");
    assert!(run(&["--prune"]).code(3).stderr.contains("read in part"));
    assert_eq!(s.text("doc"), kept);
}

#[test]
fn pull_compares_a_recursive_output_before_reusing_its_operation() {
    let s = Session::new();
    let mut api = description(
        "3.1.0",
        json!({"/walk":{"get":{"operationId":"walk",
        "responses":{"200":{"description":"Tree","content":{"application/json":{
            "schema":{"$ref":"#/components/schemas/Node"}
        }}}}}}}),
    );
    let node = |target| {
        json!({"type":"object","properties":{
            "value":{"type":"string"},"next":{"$ref":target}
        }})
    };
    api["components"]["schemas"]["Node"] = node("#/components/schemas/Node");
    let tree = "#/schemas/Definitions/$defs/Tree";
    let mut doc = json!({"openbindings":"0.2.0",
        "operations":{"walk":{"input":{"type":"object","properties":{},"additionalProperties":false},"output":{"$ref":tree}}},
        "schemas":{"Definitions":{"$defs":{"Tree":node(tree)}}},
        "sources":{"api":{"kind":KIND,"data":{"document":api}}}
    });
    s.put_json("doc", &doc);
    let check = || {
        let reply = s
            .ob(&["source", "pull", "doc", "api", "--check", "-F", "json"])
            .code(0);
        let result: Value = serde_json::from_str(&reply.stdout).unwrap();
        result["sources"][0]["report"].clone()
    };
    assert_eq!(
        check()["added"],
        json!([{"binding":"walk.api","operation":"walk","reused":true}])
    );
    s.ob(&["source", "pull", "doc", "api", "--add=walk.api"])
        .code(0);
    assert_eq!(s.json("doc")["operations"], doc["operations"]);
    assert_eq!(
        check()["existing"],
        json!([{"binding":"walk.api","status":"current"}])
    );

    doc["schemas"]["Definitions"]["$defs"]["Tree"]["properties"]["value"]["type"] =
        json!("integer");
    s.put_json("doc", &doc);
    let omitted = &check()["omitted"][0];
    assert_eq!(omitted["existing"], "operations/walk");
    assert_eq!(omitted["status"], "conflict");
    assert_eq!(
        omitted["reasonCode"],
        "openbindings.openapi.operation-conflict"
    );
}

#[test]
fn check_judges_each_binding_under_its_selected_request_media() {
    let s = Session::new();
    let metadata = json!({"type":"object","properties":{"camera":{"type":"string"}}});
    let api = description(
        "3.0.3",
        json!({"/metadata":{"post":{"operationId":"setMetadata",
            "requestBody":{"required":true,"content":{
                "application/json":{"schema":metadata},
                "application/x-www-form-urlencoded":{"schema":metadata}
            }},"responses":{"204":{"description":"Saved"}}
        }}}),
    );
    s.put_json(
        "doc",
        &json!({"openbindings":"0.2.0","operations":{},"sources":{"media":{
            "kind":"local.openapi-3.0.r4","data":{"document":api}
        }}}),
    );
    let run = |flags: &[&str]| s.ob(&[&["source", "pull", "doc", "media"][..], flags].concat());
    run(&[]).code(0);
    let mut doc = s.json("doc");
    let mut form = doc["bindings"]["setMetadata.media"].clone();
    form["data"]["media"] = json!("application/x-www-form-urlencoded");
    doc["bindings"]["setMetadata.form"] = form;
    s.put_json("doc", &doc);
    let text = run(&["--check"]).code(0).stdout;
    assert!(
        text.lines()
            .any(|l| l.trim() == "current     bindings/setMetadata.form"),
        "{text}"
    );
    assert!(
        text.lines()
            .any(|l| l.contains("current") && l.contains("bindings/setMetadata.media")),
        "{text}"
    );
    assert!(run(&["--check", "-q"]).code(0).stdout.is_empty());
    assert_eq!(s.json("doc"), doc);
}

fn shared_pair() -> Session {
    let s = Session::new();
    let path = |id| {
        json!({"get":{"operationId":id,"responses":{"200":{"description":"OK",
        "content":{"application/json":{"schema":{"$ref":"#/components/schemas/S"}}}}}}})
    };
    let mut service = description("3.1.0", json!({"/a":path("A"),"/b":path("B")}));
    service["components"] = json!({"schemas":{"S":{"type":"string","title":"First"}}});
    s.put_json("doc", &json!({"openbindings":"0.2.0",
        "sources":{"api":{"kind":KIND,"data":{"document":service}}},
        "operations":{"A":{"input":{"type":"object","properties":{},"additionalProperties":false},
                          "output":{"type":"boolean"}}},
        "bindings":{"A.api":{"operation":"A","source":"api","data":{"path":"/a","method":"get","responseMedia":"application/json","input":{}}}}}));
    s
}

fn pair_pull(s: &Session, flags: &[&str]) -> Reply {
    s.ob(&[&["source", "pull", "doc", "api"][..], flags].concat())
}

fn checked_pair(s: &Session, code: i32) -> Value {
    let reply = pair_pull(s, &["--check", "-F", "json"]).code(code);
    let value: Value = serde_json::from_str(&reply.stdout).unwrap();
    value["sources"][0].clone()
}

#[test]
fn hand_adapted_map_remains_visible_with_unrelated_entries_and_a_shared_schema() {
    for (kind, version) in [("local.openapi-3.0.r4", "3.0.3"), (KIND, "3.1.0")] {
        let s = Session::new();
        let mut doc = browse_location();
        doc["schemas"]["LocalSummary"] = json!({"type":"integer"});
        doc["operations"]["localSummary"] = json!({"output":{"$ref":"#/schemas/LocalSummary"}});
        let source = &mut doc["sources"]["stockroom"];
        source["kind"] = json!(kind);
        let api = &mut source["data"]["document"];
        api["openapi"] = json!(version);
        api["components"]["schemas"]["Item"] = json!({"type":"string","minLength":1});
        let responses = json!({"200":{"description":"Found","content":{
            "application/json":{"schema":{"$ref":"#/components/schemas/Item"}}
        }}});
        let items = &mut api["paths"]["/items"]["get"];
        items["responses"] = responses.clone();
        items["parameters"].as_array_mut().unwrap().push(json!({
            "name":"aisle","in":"query","required":false,"schema":{"type":"string"}
        }));
        api["paths"]["/recent"] = json!({"get":{"operationId":"listRecent","responses":responses}});
        s.put_json("doc", &doc);
        let run =
            |flags: &[&str]| s.ob(&[&["source", "pull", "doc", "stockroom"][..], flags].concat());
        let check = |code| {
            let report: Value =
                serde_json::from_str(&run(&["--check", "-F", "json"]).code(code).stdout).unwrap();
            report["sources"][0].clone()
        };
        let binding = "browseLocation.stockroom";
        let before = check(1);
        let row = &before["report"]["existing"][0];
        assert_eq!(row["binding"], binding);
        assert_eq!(
            row["proposal"]["data"]["input"]["query"],
            json!({"warehouse":"location"})
        );
        assert_eq!(row["proposal"]["output"], json!({"$ref":"#/schemas/Item"}));
        assert!(row.get("references").is_none() && row["proposal"].get("uses").is_none());
        assert_eq!(
            before["report"]["added"],
            json!([{"binding":"listRecent.stockroom","operation":"listRecent"}])
        );

        assert!(s.json("doc")["schemas"].get("Item").is_none());
        assert_eq!(check(1), before);
        run(&["--add=listRecent.stockroom"]).code(0);
        let mut held = s.json("doc");
        assert_eq!(
            held["schemas"]["Item"],
            json!({"type":"string","minLength":1})
        );
        assert_eq!(held["bindings"][binding], doc["bindings"][binding]);
        assert!(check(1).get("kept").is_none());

        let mut unusable = held.clone();
        unusable["sources"]["stockroom"]["data"]["document"]["paths"]["/items"]["get"]["parameters"]
            [1]["required"] = json!(true);
        s.put_json("doc", &unusable);
        assert!(check(1).get("kept").is_none());
        assert_eq!(s.json("doc"), unusable);

        held["sources"]["stockroom"]["data"]["document"]["components"]["schemas"]["Item"]["minLength"] =
            json!(2);
        s.put_json("doc", &held);
        assert!(check(1).get("kept").is_none());
    }
}

#[test]
fn schema_moves_between_additions_and_the_document() {
    let s = shared_pair();
    let absent = s.json("doc");
    let check = || {
        let source = checked_pair(&s, 1);
        assert!(
            source["report"]["existing"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["binding"] == "A.api" && row["status"] == "stale")
        );
    };
    check();
    pair_pull(&s, &["--add=B.api"]).code(0);
    let held = s.json("doc");
    assert_eq!(
        held["schemas"]["S"],
        json!({"title":"First","type":"string"})
    );
    check();
    for doc in [&absent, &held] {
        let mut changed = doc.clone();
        let offered =
            &mut changed["sources"]["api"]["data"]["document"]["components"]["schemas"]["S"];
        offered["type"] = json!("integer");
        s.put_json("doc", &changed);
        check();
        let mut annotated = doc.clone();
        annotated["sources"]["api"]["data"]["document"]["components"]["schemas"]["S"]["title"] =
            json!("Second");
        s.put_json("doc", &annotated);
        check();
    }

    let mut edited = held.clone();
    edited["schemas"]["S"]["title"] = json!("Locally documented");
    s.put_json("doc", &edited);
    check();
    s.put_json("doc", &held);
    let mut removed = s.json("doc");
    assert_eq!(
        removed["sources"]["api"]["x-ob-pull"],
        absent["sources"]["api"]["x-ob-pull"]
    );
    removed.as_object_mut().unwrap().remove("schemas");
    removed["operations"].as_object_mut().unwrap().remove("B");
    removed["bindings"].as_object_mut().unwrap().remove("B.api");
    s.put_json("doc", &removed);
    check();
}

#[test]
fn a_proposal_follows_the_current_schema_name() {
    let s = shared_pair();
    pair_pull(&s, &["--add=B.api"]).code(0);
    let held = s.json("doc");
    let mut renamed = held.clone();
    renamed["operations"]["A"]["output"] = json!({"$ref":"#/schemas/S","maxLength":2});
    // The held and offered constraints differ so the adapter reports the schema
    // at the name shown by the references (row 67).
    renamed["schemas"]["S"]["type"] = json!("integer");
    s.put_json("doc", &renamed);
    assert!(checked_pair(&s, 1).get("kept").is_none());
    renamed["schemas"]["Other"] = renamed["schemas"]
        .as_object_mut()
        .unwrap()
        .remove("S")
        .unwrap();
    for key in ["A", "B"] {
        renamed["operations"][key]["output"]["$ref"] = json!("#/schemas/Other");
    }
    s.put_json("doc", &renamed);
    let r = checked_pair(&s, 1);
    assert!(r.get("kept").is_none());
    assert!(
        r["report"]["existing"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["binding"] == "A.api"
                && row["proposal"]["output"]["$ref"] == "#/schemas/Other")
    );

    let mut competing = held;
    competing["schemas"]["Other"] = json!({"type":"boolean"});
    competing["operations"]["B"]["output"] = json!({"$ref":"#/schemas/Other"});
    competing["operations"]["C"] = competing["operations"]["B"].clone();
    competing["operations"]["C"]["output"] = json!({"$ref":"#/schemas/S"});
    competing["bindings"]["C.api"] = json!({"operation":"C","source":"api","data":{"path":"/c","method":"get","responseMedia":"application/json","input":{}}});
    let api = &mut competing["sources"]["api"]["data"]["document"];
    api["paths"]["/c"] = api["paths"]["/b"].clone();
    api["paths"]["/c"]["get"]["operationId"] = json!("C");
    for t in ["integer", "array"] {
        competing["sources"]["api"]["data"]["document"]["components"]["schemas"]["S"] =
            json!({"type":t});
        s.put_json("doc", &competing);
        let source = checked_pair(&s, 1);
        assert!(source.get("kept").is_none());
        let entries = source["report"]["existing"].as_array().unwrap();
        let proposed = entries
            .iter()
            .find(|row| row["binding"] == "B.api")
            .unwrap();
        assert_eq!(proposed["status"], "stale");
        assert_eq!(
            proposed["proposal"]["output"],
            json!({"$ref":"#/schemas/S"})
        );
        let schema = entries.iter().find(|row| row["schema"] == "S").unwrap();
        assert_eq!(schema["proposal"]["schema"], json!({"type":t}));
        let note = pair_pull(&s, &["--check"]).code(1);
        let names = [
            "--apply=bindings/A.api",
            "--apply=bindings/B.api",
            "--apply=schemas/S",
        ];
        for name in names {
            assert!(
                note.stderr
                    .contains(&format!("ob source pull doc api {name}")),
                "{}",
                note.stderr
            );
        }
        pair_pull(&s, &["--apply"]).code(0);
        assert_eq!(s.json("doc")["operations"], competing["operations"]);
        assert_eq!(s.json("doc")["schemas"], competing["schemas"]);
        pair_pull(&s, &names).code(0);
        let after = s.json("doc");
        assert_eq!(after["schemas"]["S"], json!({"type":t,"title":"First"}));
        assert_eq!(after["schemas"]["Other"], competing["schemas"]["Other"]);
        assert_eq!(after["operations"]["C"], competing["operations"]["C"]);
        for key in ["A", "B"] {
            assert_eq!(
                after["operations"][key]["output"],
                json!({"$ref":"#/schemas/S"})
            );
        }
        pair_pull(&s, &["--check"]).code(0);
    }
}
