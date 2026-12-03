use super::*;

fn description(version: &str, paths: Value) -> Value {
    json!({"openapi":version,"info":{"title":"Test","version":"1"},"paths":paths})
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
        "sources":{"stockroom":{"kind":"local.openapi-3.0.r3","data":{"document":service}}},
        "operations":{"browseLocation":{"input":{"type":"object","properties":{"location":{"type":"string"}},
            "required":["location"],"additionalProperties":false}}},
        "bindings":{"browseLocation.stockroom":{"operation":"browseLocation","source":"stockroom",
            "data":{"path":"/items","method":"get","input":{"query":{"warehouse":"location"}}}}}
    })
}

#[test]
fn keep_a_mapped_hand_narrowed_binding_until_its_source_proposal_changes() {
    let s = Session::new();
    let mut doc = browse_location();
    s.put_json("doc", &doc);
    let run = |flags: &[&str]| s.ob(&[&["source", "pull", "doc", "stockroom"][..], flags].concat());
    let keep = "--keep=bindings/browseLocation.stockroom";
    let missing = run(&["--check"]).code(1);
    assert!(missing.stderr.contains(keep), "{}", missing.stderr);
    let before = s.text("doc");
    assert!(run(&[keep, "--dry-run"]).code(0).stdout.contains("sha256:"));
    assert_eq!(s.text("doc"), before);
    run(&[keep, "--keep=browseLocation.stockroom"]).code(0);
    let stored = s.json("doc");
    let record = &stored["sources"]["stockroom"]["x-ob-pull"]["kept"]["browseLocation.stockroom"];
    let digest = record.as_str().unwrap().strip_prefix("sha256:").unwrap();
    assert_eq!(digest.len(), 64);
    assert!(digest.bytes().all(|c| c.is_ascii_hexdigit()));
    doc["sources"]["stockroom"]["x-ob-pull"] = stored["sources"]["stockroom"]["x-ob-pull"].clone();
    assert_eq!(stored, doc);
    let matching = run(&["--apply"]).code(0);
    assert!(
        matching
            .stderr
            .lines()
            .any(|line| line.trim_start().starts_with("left as kept")
                && line.contains("bindings/browseLocation.stockroom")
                && line.contains("proposal matches the one kept")),
        "{}",
        matching.stderr
    );
    assert!(
        matching
            .stderr
            .lines()
            .any(|line| line == "left 1 binding as kept"),
        "{}",
        matching.stderr
    );
    assert_eq!(s.json("doc"), stored);
    let note = run(&["--check"]).code(0);
    assert!(
        note.stdout.contains("(proposal,") && note.stdout.contains("1 kept entry"),
        "{}",
        note.stdout
    );
    assert!(run(&[]).code(0).stderr.contains("matches the one kept"));
    let report: Value =
        serde_json::from_str(&run(&["--check", "-F", "json"]).code(0).stdout).unwrap();
    assert_eq!(
        report["sources"][0]["kept"],
        json!([{"entry":"bindings/browseLocation.stockroom","matches":true}])
    );
    assert_eq!(
        report["sources"][0]["report"]["existing"][0]["status"],
        "stale"
    );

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
    assert_eq!(
        &s.json("doc")["sources"]["stockroom"]["x-ob-pull"]["kept"]["browseLocation.stockroom"],
        record
    );
    let different = run(&["--check"]).code(1);
    assert!(
        different
            .stdout
            .contains("source proposes something else since the binding was kept"),
        "{}",
        different.stdout
    );
    let report: Value =
        serde_json::from_str(&run(&["--check", "-F", "json"]).code(1).stdout).unwrap();
    assert_eq!(report["sources"][0]["kept"][0]["matches"], false);
    let before = s.text("doc");
    let changed = run(&["--apply", "-F", "json"]).code(0);
    assert!(
        changed
            .stderr
            .lines()
            .any(|line| line.trim_start().starts_with("left as kept")
                && line.contains("source proposes something else since the binding was kept")),
        "{}",
        changed.stderr
    );
    assert!(
        changed
            .stderr
            .lines()
            .any(|line| line == "left 1 binding as kept"),
        "{}",
        changed.stderr
    );
    let report: Value = serde_json::from_str(&changed.stdout).unwrap();
    assert_eq!(report["sources"][0]["appliedProposals"], json!([]));
    assert_eq!(
        report["sources"][0]["kept"],
        json!([{"entry":"bindings/browseLocation.stockroom","matches":false}])
    );
    assert_eq!(s.text("doc"), before);
    run(&["--check"]).code(1);
    run(&["--apply=bindings/browseLocation.stockroom"]).code(0);
    assert!(
        s.json("doc")["sources"]["stockroom"]
            .get("x-ob-pull")
            .is_none()
    );
    let before = s.text("doc");
    run(&[keep]).code(0);
    assert_eq!(s.text("doc"), before);
}

#[test]
fn keep_one_of_two_sources_realizing_get_pet_by_id() {
    let s = Session::new();
    let param = json!({"type":"integer","exclusiveMinimum":1});
    let mut doc = json!({"openbindings":"0.2.0","operations":{"getPetById":{
        "input":{"type":"object","properties":{"petId":param},"required":["petId"],"additionalProperties":false}
    }}});
    for (key, kind, version, schema) in [
        (
            "petstore30",
            "local.openapi-3.0.r3",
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
    pull(&["--keep=getPetById.petstore30"]).code(0);
    let report = pull(&["--check"]).code(0);
    assert!(
        report.stdout.contains("1 kept entry") && report.stdout.contains("current"),
        "{}",
        report.stdout
    );
    assert_eq!(s.json("doc")["operations"], doc["operations"]);
}

#[test]
fn invalid_keeps_and_orphaned_records_are_located_and_atomic() {
    let s = Session::new();
    let pull =
        |flags: &[&str]| s.ob(&[&["source", "pull", "doc", "stockroom"][..], flags].concat());
    let mut doc = browse_location();
    s.put_json("doc", &doc);
    let keep = "--keep=browseLocation.stockroom";
    let before = s.text("doc");
    for flags in [
        vec![keep, "--check"],
        vec![keep, "--apply=bindings/browseLocation.stockroom"],
        vec![keep, "--add", "bindings/browseLocation.stockroom"],
        vec!["--keep=schemas/Missing"],
        vec![keep, "--keep=unoffered"],
    ] {
        assert!(pull(&flags).code(2).stderr.contains("--keep"));
        assert_eq!(s.text("doc"), before);
    }
    doc["sources"]["stockroom"]["x-ob-pull"] =
        json!({"prefix":"w_","kept":{"gone":"sha256:old"},"x-other":true});
    s.put_json("doc", &doc);
    let before = s.text("doc");
    assert!(pull(&["--check"]).stderr.contains("kept record for gone"));
    assert_eq!(s.text("doc"), before);
    pull(&[]).code(0);
    assert_eq!(
        s.json("doc")["sources"]["stockroom"]["x-ob-pull"],
        json!({"prefix":"w_","x-other":true})
    );
    for (value, at) in [(json!(false), "/kept"), (json!({"x":1}), "/kept/x")] {
        doc["sources"]["stockroom"]["x-ob-pull"]["kept"] = value;
        s.put_json("doc", &doc);
        assert!(
            pull(&["--check"])
                .code(2)
                .stderr
                .contains(&format!("/sources/stockroom/x-ob-pull{at}"))
        );
    }
    doc["sources"]["stockroom"]
        .as_object_mut()
        .unwrap()
        .remove("x-ob-pull");
    doc["sources"]["stockroom"]["data"]["document"]["paths"] = json!({});
    s.put_json("doc", &doc);
    assert!(pull(&[keep]).code(2).stderr.contains("unmatched"));
    doc["sources"]["stockroom"]["x-ob-pull"] =
        json!({"kept":{"browseLocation.stockroom":"previous"}});
    s.put_json("doc", &doc);
    pull(&[]).code(0);
    assert!(s.json("doc")["sources"]["stockroom"]["x-ob-pull"]["kept"].is_object());
    pull(&["--prune"]).code(0);
    assert!(
        s.json("doc")["sources"]["stockroom"]
            .get("x-ob-pull")
            .is_none()
    );
}

#[test]
fn check_distinguishes_a_bundled_output_member_from_a_whole_unprojected_output() {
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
        "schemas":{"common":{"$defs":{"FacetList":{"type":"array","items":{"type":"string"}}}}},
        "operations":{"getFacets":{"input":{"type":"object","properties":{},"additionalProperties":false},"output":bundled}},
        "bindings":{"getFacets.catalog":{"source":"catalog","operation":"getFacets","data":{"path":"/facets","method":"get","input":{}}}}
    });
    let run = |flags: &[&str]| s.ob(&[&["source", "pull", "doc", "catalog"][..], flags].concat());
    // r2-own31's getFacets bundles the entire output. The kind cannot compare it.
    s.put_json("doc", &doc);
    let whole = run(&["--check"]).code(4);
    assert!(
        whole
            .stdout
            .contains("openbindings.openapi.schema-contract-not-projected"),
        "{}",
        whole.stdout
    );
    assert!(!whole.stdout.contains("check passes"));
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
    assert!(
        run(&["--keep=getFacets.catalog"])
            .code(2)
            .stderr
            .contains("unassessed")
    );
    run(&["--prune"]).code(3);
    assert_eq!(s.text("doc"), before);
}

#[test]
fn check_passes_the_unjudged_body_of_a_handwritten_form_media_binding() {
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
            "kind":"local.openapi-3.0.r3","data":{"document":api}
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
        text.lines().any(|l| l.contains("unassessed")
            && l.contains("bindings/setMetadata.form")
            && l.contains(
                "openbindings.openapi.only-unjudged-members); check passes for this binding"
            )),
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
