use super::{
    http::{Reply, Wire},
    openapi::*,
    runner::{DOC, Journey},
};
use serde_json::{Value, json};

#[test]
#[ignore = "requires four loopback origins for overlapping source names"]
fn combine_catalogues() {
    let j = Journey::new(
        "combine four catalogues whose operation and schema names collide",
        4,
    );
    for (index, (version, prefix)) in [
        ("3.0.0", "blue_"),
        ("3.1.1", "red_"),
        ("3.0.4", "green_"),
        ("3.1.2", "grey_"),
    ]
    .into_iter()
    .enumerate()
    {
        let host = &j.servers[index];
        let mut doc = api(
            version,
            &host.url,
            json!({"/clay":{"get":output("read",JSON,json!({"$ref":"#/components/schemas/Clay"}))}}),
        );
        doc["components"] = json!({"schemas":{"Clay":{"type":"object","required":[prefix],"properties":{(prefix):{"type":"integer"}}}}});
        j.file("service.json", doc.to_string());
        let source = format!("s{index}");
        j.run(
            &["source", "add", DOC, &source, "--from", "service.json"],
            0,
        );
        if index == 1 {
            // The names match, but reusing the operation would change its output contract.
            let dry = j.run(
                &[
                    "source",
                    "pull",
                    DOC,
                    &source,
                    "--prefix",
                    "blue_",
                    "--dry-run",
                ],
                0,
            );
            dry.says(&[
                "conflict    operations/blue_read (output schema differs)",
                "use --prefix to give one of them another prefix",
            ]);
        }
        j.run(&["source", "pull", DOC, &source, "--prefix", prefix], 0);
        let saved = j.obi();
        assert_eq!(saved["sources"][&source]["x-ob-pull"]["prefix"], prefix);
        assert_eq!(
            saved["operations"][format!("{prefix}read")]["output"]["$ref"],
            format!("#/schemas/{prefix}Clay")
        );
    }
    j.run(&["source", "pull", DOC, "--check"], 0);
    validate(&j);
    for (i, prefix) in ["blue_", "red_", "green_", "grey_"].into_iter().enumerate() {
        let value = json!({(prefix):i});
        j.servers[i].expect(Wire::new("GET", "/clay", JSON), json_reply(&value));
        assert_eq!(call(&j, &format!("{prefix}read"), &[], 0).json(), value);
    }
    j.finish();
}

fn replace(j: &Journey, spec: &Value, extra: &[&str]) -> super::runner::Report {
    j.file("next.json", spec.to_string());
    let mut args = vec![
        "source",
        "add",
        DOC,
        "kiln",
        "--from",
        "next.json",
        "--replace",
    ];
    args.extend(extra);
    j.run(&args, 0)
}

#[test]
#[ignore = "requires a loopback socket to check authored and applied Accept headers"]
fn narrowed_response_media() {
    for version in ["3.0.3", "3.1.1"] {
        let j = Journey::new(
            format!("keep or widen an inventory response on {version}"),
            1,
        );
        let host = &j.servers[0];
        let vendor = "application/vnd.inventory+json";
        let mut spec = api(
            version,
            &host.url,
            json!({
                "/item":{"get":output("getItem", JSON, json!({"type":"integer"}))}
            }),
        );
        add(&j, &spec);
        let binding = "getItem.kiln";
        assert_eq!(j.obi()["bindings"][binding]["data"]["responseMedia"], JSON);
        let content = &mut spec["paths"]["/item"]["get"]["responses"]["200"]["content"];
        content[vendor] = content[JSON].clone();
        replace(&j, &spec, &[]);

        let pull = |args: &[&str], code| {
            j.run(&[&["source", "pull", DOC, "kiln"][..], args].concat(), code)
        };
        pull(&["--check"], 1).says(&[
            "stale       bindings/getItem.kiln",
            r#"Every success media type gives the same output, so pull proposes removing responseMedia "application/json"."#,
        ]);
        let report = pull(&["--check", "-Fjson"], 1).json();
        let row = &report["sources"][0]["report"]["existing"][0];
        assert_eq!(row["binding"], binding);
        assert_eq!(row["status"], "stale");
        let mut widened = j.obi()["bindings"][binding]["data"].clone();
        widened.as_object_mut().unwrap().remove("responseMedia");
        assert_eq!(row["proposal"]["data"], widened);

        let before = j.obi();
        pull(&[], 0);
        assert_eq!(j.obi(), before);
        pull(&["--check"], 1).says(&["stale       bindings/getItem.kiln"]);
        host.expect(Wire::new("GET", "/item", JSON), json_reply(&json!(8)));
        assert_eq!(call(&j, "getItem", &[], 0).json(), 8);

        pull(&["--apply=bindings/getItem.kiln"], 0);
        assert_eq!(j.obi()["bindings"][binding]["data"], widened);
        pull(&["--check"], 0).says(&["current     bindings/getItem.kiln"]);
        host.expect(
            Wire::new("GET", "/item", &format!("{JSON}, {vendor}")),
            Reply::new(200, "9").field("Content-Type", vendor),
        );
        assert_eq!(call(&j, "getItem", &[], 0).json(), 9);
        j.finish();
    }
}

#[test]
fn an_unreachable_schema_and_legacy_settings_survive_a_complete_pull() {
    let j = Journey::new("preserve a schema the source no longer reaches", 0);
    let mut spec = api(
        "3.1.1",
        "https://api.example.test",
        json!({
            "/tiles":{"get":output("tiles",JSON,json!({"$ref":"#/components/schemas/Tile"}))},
            "/ping":{"get":empty("ping")}
        }),
    );
    spec["components"] = json!({"schemas":{"Tile":{"type":"integer"}}});
    add(&j, &spec);
    let mut doc = j.obi();
    doc["schemas"]["Tile"]["minimum"] = json!(5);
    doc["sources"]["kiln"]["x-ob-pull"]["keptSchemas"]["Tile"] = json!("legacy");
    j.file(DOC, doc.to_string());
    j.run(&["source", "pull", DOC, "kiln", "--check"], 1)
        .says(&["schemas/Tile"]);
    assert_eq!(j.obi(), doc);

    // Keep the named schema in the document while both the source and the
    // OBI lose their only operation that references it.
    spec["paths"].as_object_mut().unwrap().remove("/tiles");
    let mut doc = j.obi();
    doc["bindings"]
        .as_object_mut()
        .unwrap()
        .remove("tiles.kiln");
    doc["operations"].as_object_mut().unwrap().remove("tiles");
    j.file(DOC, doc.to_string());
    replace(&j, &spec, &[]);
    let before = j.obi();
    assert!(before["sources"]["kiln"]["x-ob-pull"]["keptSchemas"]["Tile"].is_string());
    let checked = j.run(&["source", "pull", DOC, "kiln", "--check", "-Fjson"], 0);
    let report = checked.json();
    assert_eq!(report["sources"][0]["report"]["exhaustive"], true);
    assert!(
        report["sources"][0]["report"]["existing"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row.get("schema").is_none())
    );
    assert!(report["sources"][0].get("kept").is_none());
    for mode in [&["--dry-run"][..], &[][..]] {
        let pull = j.run(&[&["source", "pull", DOC, "kiln"][..], mode].concat(), 0);
        assert!(!pull.err.contains("kept record"), "{}", pull.err);
        assert_eq!(j.obi(), before);
    }
    j.finish();
}

#[test]
#[ignore = "requires two loopback origins for a service replacement"]
fn review_apply_prune_and_replace() {
    let j = Journey::new(
        "keep an author's narrower binding across two kiln releases",
        2,
    );
    let old = &j.servers[0];
    let new = &j.servers[1];
    let mut list = empty("list");
    list["parameters"] = json!([{"in":"query","name":"clay","schema":{"type":"string"}}]);
    let mut spec = api(
        "3.1.1",
        &old.url,
        json!({"/list":{"get":list},"/old":{"get":empty("retire")}}),
    );
    add(&j, &spec);
    let mut doc = j.obi();
    doc["operations"]["list"]["input"]["required"] = json!(["clay"]);
    doc["operations"]["list"]["description"] = json!("Clay chosen by the potter");
    let curated = doc["operations"]["list"].clone();
    j.file(DOC, doc.to_string());
    j.file(
        "contract.obi",
        json!({"openbindings":"0.2.0","operations":{"list":curated}}).to_string(),
    );
    let pull =
        |args: &[&str], code| j.run(&[&["source", "pull", DOC, "kiln"][..], args].concat(), code);
    pull(&["--check"], 1).says(&["bindings/list.kiln"]);
    pull(&[], 0);
    let check = pull(&["--check", "-F", "json"], 1).json();
    assert!(check["sources"][0].get("kept").is_none());
    assert_eq!(j.obi(), doc);
    old.expect(
        Wire::new("GET", "/list?clay=ochre", "*/*"),
        Reply::new(204, ""),
    );
    call(&j, "list", &["--input", r#"{"clay":"ochre"}"#], 0);
    spec["servers"][0]["url"] = json!(&new.url);
    spec["paths"]["/list"]["get"]["parameters"][0]["schema"]["minLength"] = json!(2);
    spec["paths"].as_object_mut().unwrap().remove("/old");
    spec["paths"]["/new"] = json!({"get":empty("newest")});
    let before = j.obi();
    replace(&j, &spec, &["--dry-run"]).says(&["retire.kiln", "/old"]);
    assert_eq!(j.obi(), before);
    let preview = replace(&j, &spec, &["--dry-run", "-Fjson"]);
    assert_eq!(
        preview.json()["replacementNotes"],
        json!([format!(
            "server would change from {}/ to {}/",
            old.url, new.url
        )])
    );
    replace(&j, &spec, &[]).says(&[&format!("server changed from {}/ to {}/", old.url, new.url)]);
    let report = pull(&["--check", "-F", "json"], 1).json();
    assert!(report["sources"][0].get("kept").is_none());
    pull(&["--prune"], 0).says(&["retire.kiln"]);
    assert!(j.obi()["bindings"].get("retire.kiln").is_none());
    assert!(j.obi()["operations"].get("newest").is_none());
    assert!(j.obi()["operations"].get("retire").is_some());
    pull(&["--dry-run", "--apply"], 0);
    assert_eq!(j.obi()["operations"]["list"], curated);
    pull(&["--apply=bindings/list.kiln"], 0);
    pull(&["--check"], 0);
    let saved = j.obi();
    assert_eq!(
        saved["operations"]["list"]["description"],
        curated["description"]
    );
    assert_eq!(
        saved["operations"]["list"]["input"]["properties"]["clay"]["minLength"],
        2
    );
    let compat = j
        .run(
            &[
                "compat",
                DOC,
                "contract.obi",
                "--operation",
                "list",
                "-F",
                "json",
            ],
            1,
        )
        .json();
    assert_eq!(compat["verdict"], "incompatible");
    validate(&j);
    new.expect(
        Wire::new("GET", "/list?clay=ochre", "*/*"),
        Reply::new(204, ""),
    );
    call(&j, "list", &["--input", r#"{"clay":"ochre"}"#], 0);
    j.finish();
}

#[test]
#[ignore = "requires a loopback socket to use a renamed component through an updated binding"]
fn rename_a_shared_schema() {
    let j = Journey::new(
        "retain an author's component name when the service changes",
        1,
    );
    let host = &j.servers[0];
    let mut spec = api(
        "3.1.1",
        &host.url,
        json!({"/tiles":{"get":output("tiles",JSON,json!({"$ref":"#/components/schemas/Tile"}))}}),
    );
    spec["components"] = json!({"schemas":{"Tile":{"type":"integer"}}});
    add(&j, &spec);
    let mut doc = j.obi();
    let tile = doc["schemas"]
        .as_object_mut()
        .unwrap()
        .remove("Tile")
        .unwrap();
    doc["schemas"]["Earthenware"] = tile;
    doc["operations"]["tiles"]["output"]["$ref"] = json!("#/schemas/Earthenware");
    j.file(DOC, doc.to_string());
    j.run(&["source", "pull", DOC, "--check"], 0);
    doc["schemas"]["Earthenware"]["minimum"] = json!(5);
    j.file(DOC, doc.to_string());
    j.run(&["source", "pull", DOC, "--check"], 1)
        .says(&["schemas/Earthenware: The proposed schema removes"]);
    let help = j.run(&["help", "pulling-sources"], 0);
    assert!(!help.out.contains("--keep="));
    j.run(&["source", "pull", DOC, "--check"], 1)
        .says(&["schemas/Earthenware"]);
    j.run(&["source", "pull", DOC, "--apply", "--prune"], 0)
        .says(&["schemas/Earthenware"]);
    assert_eq!(j.obi()["schemas"]["Earthenware"]["minimum"], 5);

    spec["components"]["schemas"]["Tile"]["minimum"] = json!(2);
    replace(&j, &spec, &[]);
    j.run(&["source", "pull", DOC, "--check"], 1)
        .says(&["schemas/Earthenware"]);
    j.run(&["source", "pull", DOC, "--apply=schemas/Earthenware"], 0);
    j.run(&["source", "pull", DOC, "--check"], 0);
    let doc = j.obi();
    assert_eq!(doc["schemas"]["Earthenware"]["minimum"], 2);
    assert!(doc["sources"]["kiln"].get("x-ob-pull").is_none());
    assert!(doc["schemas"].get("Tile").is_none());
    assert_eq!(
        doc["operations"]["tiles"]["output"]["$ref"],
        "#/schemas/Earthenware"
    );
    host.expect(Wire::new("GET", "/tiles", JSON), json_reply(&json!(2)));
    assert_eq!(call(&j, "tiles", &[], 0).json(), 2);
    // A new upstream operationId leaves the published OBI key usable. Give the
    // new spelling to callers explicitly, as the document's own alias.
    spec["paths"]["/tiles"]["get"]["operationId"] = json!("inventory");
    replace(&j, &spec, &[]);
    j.run(&["source", "pull", DOC, "--check"], 0);
    let mut doc = j.obi();
    doc["operations"]["tiles"]["aliases"] = json!(["inventory"]);
    j.file(DOC, doc.to_string());
    for name in ["tiles", "inventory"] {
        host.expect(Wire::new("GET", "/tiles", JSON), json_reply(&json!(3)));
        assert_eq!(call(&j, name, &[], 0).json(), 3);
    }
    j.finish();
}

#[test]
#[ignore = "requires a loopback socket to call with the original path input"]
fn renamed_path_variable() {
    let j = Journey::new(
        "follow an unchanged wire path through a parameter rename",
        1,
    );
    let host = &j.servers[0];
    let description = |name: &str| {
        let mut op = empty("read");
        op["parameters"] =
            json!([{"name":name,"in":"path","required":true,"schema":{"type":"string"}}]);
        api(
            "3.1.1",
            &host.url,
            json!({(format!("/pots/{{{name}}}")):{"get":op}}),
        )
    };
    add(&j, &description("pot"));
    host.expect(Wire::new("GET", "/pots/ochre", "*/*"), Reply::new(204, ""));
    call(&j, "read", &["--input", r#"{"pot":"ochre"}"#], 0);
    replace(&j, &description("id"), &[]);
    j.run(&["source", "pull", DOC, "--check"], 1).says(&[
        "GET /pots/{pot} is now GET /pots/{id}",
        r#"keeps the input member "pot""#,
    ]);
    j.run(&["source", "pull", DOC, "--apply"], 0);
    j.run(&["source", "pull", DOC, "--check"], 0);
    assert_eq!(
        j.obi()["bindings"]["read.kiln"]["data"]["path"],
        "/pots/{id}"
    );
    host.expect(Wire::new("GET", "/pots/ochre", "*/*"), Reply::new(204, ""));
    call(&j, "read", &["--input", r#"{"pot":"ochre"}"#], 0);
    j.finish();
}

#[test]
#[ignore = "requires a loopback socket to call an operation at its new path"]
fn moved_operation() {
    let j = Journey::new("follow the same published operation to a different path", 1);
    let host = &j.servers[0];
    let description = |path: &str| api("3.1.0", &host.url, json!({(path):{"get":empty("count")}}));
    add(&j, &description("/pots"));
    let mut aliased = j.obi();
    aliased["operations"]["count"]["aliases"] = json!(["stock"]);
    j.file(DOC, aliased.to_string());
    host.expect(Wire::new("GET", "/pots", "*/*"), Reply::new(204, ""));
    call(&j, "count", &[], 0);
    replace(&j, &description("/inventory/count"), &[]);
    let hint =
        format!("hint: ob source pull {DOC} kiln --check shows proposals and unmatched bindings");
    for result in [
        call(&j, "count", &[], 2),
        call(&j, "count", &["--preflight"], 2),
        j.run(&["validate", DOC, "--kinds"], 1),
    ] {
        assert_eq!(
            result
                .err
                .lines()
                .filter(|line| line.starts_with("hint:"))
                .collect::<Vec<_>>(),
            [hint.as_str()]
        );
    }
    j.run(&["source", "pull", DOC, "--check"], 1)
        .says(&["The source operation moved from GET /pots to GET /inventory/count."]);
    let applied = j
        .run(&["source", "pull", DOC, "--apply", "-F", "json"], 0)
        .json();
    assert_eq!(
        applied["sources"][0]["appliedProposals"],
        json!(["bindings/count.kiln"])
    );
    assert!(
        applied["sources"][0]["affected"]
            .as_array()
            .is_none_or(Vec::is_empty)
    );
    j.run(&["source", "pull", DOC, "--check"], 0);
    host.expect(
        Wire::new("GET", "/inventory/count", "*/*"),
        Reply::new(204, ""),
    );
    call(&j, "count", &[], 0);
    j.finish();
}

#[test]
#[ignore = "requires a loopback socket to call a renamed operation by either name"]
fn renamed_operation_alias() {
    let j = Journey::new("claim the new name of an operation with an alias", 1);
    let host = &j.servers[0];
    let count = |id| output(id, JSON, json!({"type":"integer"}));
    let mut spec = api("3.1.1", &host.url, json!({"/pots":{"get":count("count")}}));
    add(&j, &spec);
    // The binding's generated key no longer names the OBI's operation.
    let mut doc = j.obi();
    let old = doc["operations"]
        .as_object_mut()
        .unwrap()
        .remove("count")
        .unwrap();
    doc["operations"]["stock"] = old;
    doc["bindings"]["count.kiln"]["operation"] = json!("stock");
    j.file(DOC, doc.to_string());
    spec["paths"] = json!({
        "/inventory/count":{"get":count("inventoryCount")},
        "/reserved/count":{"get":count("reservedCount")}
    });
    replace(&j, &spec, &[]);
    let pull =
        |args: &[&str], code| j.run(&[&["source", "pull", DOC, "kiln"][..], args].concat(), code);
    let report = pull(&["--check", "-F", "json"], 1);
    let check_hints = |report: &super::runner::Report, command: &str| {
        report.says(&[command]);
        assert_eq!(
            report.err.matches("the source may have renamed").count(),
            1,
            "{}",
            report.err
        );
        let hint = report
            .err
            .split("the source may have renamed")
            .nth(1)
            .unwrap()
            .split("\nhint:")
            .next()
            .unwrap();
        assert!(
            hint.contains("inventoryCount.kiln") && hint.contains("reservedCount.kiln"),
            "{hint}"
        );
        assert_eq!(hint.matches(command).count(), 1, "{hint}");
    };
    let recheck = format!("ob source pull {DOC} kiln --check");
    check_hints(&report, &recheck);
    assert!(!report.err.contains("target moved"), "{}", report.err);
    check_hints(&pull(&["--check"], 1), &recheck);
    let apply = pull(&["--apply=bindings/count.kiln"], 2);
    apply.says(&["no proposal named", "edit the path and method"]);
    check_hints(&apply, &recheck);
    let data = &report.json()["sources"][0]["report"];
    assert_eq!(
        data["existing"][0]["details"]["renameCandidates"],
        json!([
            "bindings/inventoryCount.kiln",
            "bindings/reservedCount.kiln"
        ])
    );

    // When a plain pull has already written the additions,
    // the new key must be freed before it can be claimed as an alias.
    let mut doc = j.obi();
    let selected = pull(&["--add", "reservedCount.kiln"], 0);
    check_hints(&selected, &recheck);
    selected.says(&["Review any operation already added"]);
    j.file(DOC, doc.to_string());
    let written_report = pull(&[], 0);
    check_hints(&written_report, &recheck);
    written_report.says(&[
        "Review any operation already added",
        "only if callers should use it",
    ]);
    let mut written = j.obi();
    written["bindings"]["inventoryCount.kiln"]["operation"] = json!("stock");
    written["operations"]
        .as_object_mut()
        .unwrap()
        .remove("inventoryCount");
    written["operations"]["stock"]["aliases"] = json!(["inventoryCount"]);
    j.file(DOC, written.to_string());
    pull(&["--prune"], 0).says(&["pruned", "bindings/count.kiln"]);
    pull(&["--check"], 0);

    doc["operations"]["stock"]["aliases"] = json!(["inventoryCount"]);
    j.file(DOC, doc.to_string());
    pull(&["--add", "inventoryCount.kiln", "--prune"], 0).says(&[
        "bindings/inventoryCount.kiln (reused operations/stock)",
        "pruned",
        "bindings/count.kiln",
    ]);
    let saved = j.obi();
    assert_eq!(saved["bindings"].as_object().unwrap().len(), 1);
    assert_eq!(
        saved["bindings"]["inventoryCount.kiln"]["operation"],
        "stock"
    );
    assert_eq!(saved["operations"].as_object().unwrap().len(), 1);
    pull(&["--check"], 0);
    for name in ["stock", "inventoryCount"] {
        host.expect(
            Wire::new("GET", "/inventory/count", JSON),
            json_reply(&json!(6)),
        );
        assert_eq!(call(&j, name, &[], 0).json(), 6);
    }
    // The cap applies to the choice, not the underlying evidence.
    let mut many = json!({});
    for i in 0..13 {
        many[format!("/shelf{i}/count")] =
            json!({"get":output(&format!("count{i:02}"), JSON, json!({"type":"integer"}))});
    }
    spec["paths"] = many;
    replace(&j, &spec, &[]);
    let check = pull(&["--check", "-Fjson"], 1);
    let choices = check
        .err
        .split("the source may have renamed")
        .nth(1)
        .unwrap()
        .split("\nhint:")
        .next()
        .unwrap();
    assert!(
        choices.contains("and 3 more") && !choices.contains("count10.kiln"),
        "{choices}"
    );
    assert_eq!(
        check.json()["sources"][0]["report"]["existing"][0]["details"]["renameCandidates"]
            .as_array()
            .unwrap()
            .len(),
        13
    );
    let help = j.run(&["help", "pulling-sources"], 0);
    assert!(
        help.out
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .contains("lists tied alternatives")
    );
    j.finish();
}

/// The binding of an operation that moved, was renamed and changed has no
/// rename candidate. Every pull that leaves it says how to point it at its
/// target, before it offers to prune it.
#[test]
fn a_moved_and_renamed_operation_gets_the_retarget_hint_before_the_prune_hint() {
    let j = Journey::new("follow an operation that moved and changed", 0);
    let reading = |id: &str, name: &str| {
        output(
            id,
            JSON,
            json!({"type":"object","required":[name],"properties":{(name):{"type":"string"}}}),
        )
    };
    let mut spec = api(
        "3.1.1",
        "https://kiln.example",
        json!({"/reservations":{"get":reading("readReservation", "code")},
            "/pots":{"get":reading("readPot", "pot")}}),
    );
    add(&j, &spec);
    spec["paths"] = json!({"/holds":{"get":reading("readHold", "reference")},
        "/pots":{"get":reading("readPot", "pot")}});
    let retarget = format!(
        "if the target moved, edit the path and method in the data of bindings/readReservation.kiln to name its new target, keeping its input mapping and public operation, then run ob source pull {DOC} kiln --check"
    );
    let prune = format!(
        "ob source pull {DOC} kiln --dry-run --prune previews removal of 1 unmatched binding"
    );
    let one_then_prune = |report: &super::runner::Report, write: &str| {
        let hints: Vec<_> = (report.err.lines())
            .filter_map(|line| line.strip_prefix("hint: "))
            .collect();
        let at = |wanted: &str| {
            let at: Vec<_> = (0..hints.len()).filter(|i| hints[*i] == wanted).collect();
            assert_eq!(at.len(), 1, "{wanted}\n{}", report.err);
            at[0]
        };
        let retarget = at(&format!("{write}{retarget}"));
        assert!(retarget < at(&format!("{write}{prune}")), "{}", report.err);
    };
    let preview = replace(&j, &spec, &["--dry-run", "--pull"]);
    one_then_prune(&preview, "write the replacement first. Then ");
    replace(&j, &spec, &[]);
    let replaced = j.obi();
    let pull =
        |args: &[&str], code| j.run(&[&["source", "pull", DOC, "kiln"][..], args].concat(), code);
    for (args, code) in [
        (&["--check"][..], 1),
        (&["--check", "-Fjson"], 1),
        (&["--dry-run"], 0),
        (&[], 0),
    ] {
        one_then_prune(&pull(args, code), "");
    }
    // Nothing is left to point anywhere once the binding is gone.
    let pruned = pull(&["--prune"], 0);
    assert!(!pruned.err.contains("target moved"), "{}", pruned.err);

    // Two such bindings get one hint between them.
    j.file(DOC, replaced.to_string());
    spec["paths"] = json!({"/holds":{"get":reading("readHold", "reference")}});
    replace(&j, &spec, &[]);
    let both = pull(&["--check"], 1);
    assert_eq!(both.err.matches("target moved").count(), 1, "{}", both.err);
    both.says(&["in the data of bindings/<key> to name its new target"]);

    // The step the hint gives leaves a binding the check can judge.
    let mut followed = replaced;
    followed["bindings"]["readReservation.kiln"]["data"]["path"] = json!("/holds");
    j.file(DOC, followed.to_string());
    let check = pull(&["--check"], 1);
    check.says(&["  stale       bindings/readReservation.kiln"]);
    assert!(!check.err.contains("target moved"), "{}", check.err);
    j.finish();
}

#[test]
fn rename_advice_preserves_other_bindings_and_previews_every_loss() {
    let j = Journey::new("two possible renames and one removal", 0);
    let get = |name, ty| output(name, JSON, json!({"type":ty}));
    let mut spec = api(
        "3.1.1",
        "https://kiln.example",
        json!({
            "/one":{"get":get("one","string")},
            "/two":{"get":get("two","integer")},
            "/gone":{"get":empty("gone")}
        }),
    );
    add(&j, &spec);
    let mut before = j.obi();
    for binding in before["bindings"].as_object_mut().unwrap().values_mut() {
        binding["description"] = json!("Keep this");
        binding["x-owner"] = json!("studio");
    }
    j.file(DOC, before.to_string());
    spec["paths"] = json!({
        "/first":{"get":get("first","string")},
        "/second":{"get":get("second","integer")}
    });
    let preview = replace(&j, &spec, &["--dry-run", "--pull"]);
    assert_eq!(j.obi(), before);
    assert!(
        preview.err.find("write the replacement first").unwrap()
            < preview.err.find("may have renamed").unwrap(),
        "{}",
        preview.err
    );
    replace(&j, &spec, &[]);
    let pull =
        |args: &[&str], code| j.run(&[&["source", "pull", DOC, "kiln"][..], args].concat(), code);
    let check = pull(&["--check", "-Fjson"], 1);
    for report in [&preview, &check] {
        report.says(&[
            "bindings/one.kiln",
            "bindings/two.kiln",
            "all 3 unmatched bindings",
        ]);
        assert_eq!(report.err.matches("may have renamed").count(), 2);
        for line in report.err.lines().filter(|l| l.contains("--prune")) {
            assert!(
                line.contains("--dry-run") && !line.contains("--add"),
                "{line}"
            );
        }
    }
    let mut current = j.obi();
    // Follow the in-place repair for one confirmed move. Rechecking
    // leaves both the author's fields and the other bindings intact.
    let mut repaired = current.clone();
    repaired["bindings"]["one.kiln"]["data"]["path"] = json!("/first");
    j.file(DOC, repaired.to_string());
    let next = pull(&["--check"], 1);
    next.says(&["all 2 unmatched bindings", "bindings/two.kiln"]);
    assert_eq!(next.err.matches("may have renamed").count(), 1);
    assert_eq!(j.obi(), repaired);

    // The author can still request an explicit source-wide prune.
    current["operations"]["one"]["aliases"] = json!(["first"]);
    j.file(DOC, current.to_string());
    for (flags, verb) in [(vec!["--dry-run"], "would discard"), (vec![], "discarded")] {
        let result = pull(
            &[&["--add", "first.kiln", "--prune", "-Fjson"][..], &flags].concat(),
            0,
        );
        let report = result.json();
        for key in ["one.kiln", "two.kiln", "gone.kiln"] {
            let message =
                format!("pruning binding {key} {verb} its authored fields description and x-owner");
            result.says(&[&message]);
            assert!(
                report["warnings"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|w| w["message"].as_str().unwrap().starts_with(&message)),
                "{report}"
            );
        }
        if !flags.is_empty() {
            assert_eq!(j.obi(), current);
        }
    }
    j.finish();
}

/// Retarget advice comes before the prune preview, whichever source it is for.
#[test]
fn retarget_and_rename_hints_come_before_the_prune_preview() {
    let j = Journey::new("rename one operation and move another", 0);
    let reading = |id: &str, name: &str| {
        output(
            id,
            JSON,
            json!({"type":"object","required":[name],"properties":{(name):{"type":"string"}}}),
        )
    };
    let paths = json!({"/pots":{"get":reading("readPot", "pot")},
        "/reservations":{"get":reading("readReservation", "code")}});
    let mut spec = api("3.1.1", "https://kiln.example", paths);
    add(&j, &spec);
    let other = ["source", "add", DOC, "other", "--from", "service.json"];
    j.run(&[&other[..], &["--pull"]].concat(), 0);
    spec["paths"] = json!({"/vessels":{"get":reading("readVessel", "pot")},
        "/holds":{"get":reading("readHold", "reference")}});
    let check = |report: &super::runner::Report, retargets: usize| {
        let at = |wanted: &str| {
            let hints = report.err.lines().enumerate();
            let at = hints.filter(|(_, line)| line.contains(wanted));
            at.map(|(i, _)| i).collect::<Vec<_>>()
        };
        let (moved, prunes) = (at("target moved"), at("--prune"));
        assert_eq!(moved.len(), retargets, "{}", report.err);
        report.says(&["the source may have renamed", "bindings/readReservation."]);
        assert!(moved.last() < prunes.first(), "{}", report.err);
        assert!(
            at("may have renamed").last() < prunes.first(),
            "{}",
            report.err
        );
    };
    check(&replace(&j, &spec, &["--dry-run", "--pull"]), 1);
    replace(&j, &spec, &[]);
    let pull = ["source", "pull", DOC];
    for (args, code) in [
        (&["kiln", "--check"][..], 1),
        (&["kiln", "--check", "-Fjson"], 1),
        (&["kiln", "--dry-run"], 0),
    ] {
        check(&j.run(&[&pull, args].concat(), code), 1);
    }
    let mut replaced = other.to_vec();
    replaced[5] = "next.json";
    j.run(&[&replaced[..], &["--replace"]].concat(), 0);
    check(&j.run(&[&pull[..], &["--check"]].concat(), 1), 2);
    check(&j.run(&[&pull[..], &["kiln"]].concat(), 0), 1);
    j.finish();
}

/// Where the pull offers no target a binding could take, the repair it names
/// for the description or the data comes first, so no retarget hint does.
#[test]
fn no_retarget_hint_points_at_a_target_the_binding_cannot_use() {
    let j = Journey::new("move an operation to one ob cannot bind", 0);
    let mut spec = api(
        "3.1.1",
        "https://kiln.example",
        json!({"/reservations":{"get":empty("readReservation")}}),
    );
    add(&j, &spec);
    let bound = j.obi();
    let check = |code| j.run(&["source", "pull", DOC, "kiln", "--check"], code);
    let silent = |report: super::runner::Report, repair: &[&str]| {
        report.says(repair);
        assert!(!report.err.contains("target moved"), "{}", report.err);
    };
    // A kind rule excludes the only operation left.
    let mut form = empty("upload");
    form["requestBody"] = json!({"required":true,"content":{
        "multipart/form-data":{"schema":{"type":"array"}}}});
    spec["paths"] = json!({"/upload":{"post":form}});
    replace(&j, &spec, &[]);
    silent(
        check(1),
        &[
            "unmatched   bindings/readReservation.kiln",
            "correct the OpenAPI description at",
        ],
    );
    // The path may be in a file ob was not given.
    spec["paths"] = json!({"/holds":{"$ref":"paths.json#/holds"}});
    replace(&j, &spec, &[]);
    silent(
        check(4),
        &["unmatched   bindings/readReservation.kiln", "ob needs"],
    );
    // A webhook is never a target, so leaving one out says nothing.
    spec["paths"] = json!({});
    spec["webhooks"] = json!({"fired":{"post":empty("fired")}});
    replace(&j, &spec, &[]);
    check(1).says(&["if the target moved"]);
    // The kind does not recognise the data of one binding and judges it
    // unusable; the operation it names is there.
    let mut unrecognised = bound;
    unrecognised["bindings"]["readReservation.kiln"]["data"] = json!({"route":"/reservations"});
    j.file(DOC, unrecognised.to_string());
    silent(check(1), &["unusable    bindings/readReservation.kiln"]);
    j.finish();
}

#[test]
fn merge_and_pull_preserve_opaque_legacy_settings() {
    let j = Journey::new("merge legacy source settings as a single extension", 0);
    let mut source = j.obi();
    source["operations"] = json!({"one":{},"two":{},"three":{}});
    source["sources"] = json!({"shop":{"kind":"local.test","x-ob-pull":{
        "prefix":"shop.","kept":{"a":"keep-a","b":"keep-b","c":"keep-c","gone":"orphan"}}}});
    source["bindings"] = json!({"a":{"source":"shop","operation":"one"},"b":{"source":"shop","operation":"two"},
        "c":{"source":"shop","operation":"three"}});
    j.file("incoming.obi", source.to_string());
    j.run(
        &[
            "merge",
            DOC,
            "incoming.obi",
            "--operation",
            "one",
            "--operation",
            "two",
        ],
        0,
    );
    let mut merged = j.obi();
    assert_eq!(
        merged["sources"]["shop"]["x-ob-pull"],
        source["sources"]["shop"]["x-ob-pull"]
    );
    // Each choice applies to the entire extension, even for a selective merge.
    merged["sources"]["shop"]["x-ob-pull"]["kept"]["a"] = json!("local-record");
    j.file(DOC, merged.to_string());
    j.run(
        &[
            "merge",
            DOC,
            "incoming.obi",
            "--operation",
            "three",
            "--ours",
        ],
        0,
    );
    assert_eq!(j.obi()["sources"]["shop"], merged["sources"]["shop"]);
    j.run(
        &[
            "merge",
            DOC,
            "incoming.obi",
            "--operation",
            "three",
            "--theirs",
        ],
        0,
    );
    assert_eq!(
        j.obi()["sources"]["shop"]["x-ob-pull"]["kept"],
        source["sources"]["shop"]["x-ob-pull"]["kept"]
    );
    source["sources"]["shop"]["x-ob-pull"]["prefix"] = json!("new.");
    j.file("incoming.obi", source.to_string());
    let unchanged = j.obi();
    let refused = j.run(
        &[
            "merge",
            DOC,
            "incoming.obi",
            "--operation",
            "three",
            "-F",
            "json",
        ],
        3,
    );
    refused.says(&["differs between", "in x-ob-pull"]);
    assert_eq!(
        refused.json()["conflicts"][0]["members"],
        json!(["x-ob-pull"])
    );
    assert_eq!(j.obi(), unchanged);
    // A writing pull has no authority to prune opaque source extensions.
    let spec = api(
        "3.1.1",
        "http://127.0.0.1",
        json!({"/ping":{"get":empty("ping")}}),
    );
    add(&j, &spec);
    let mut doc = j.obi();
    doc["sources"]["kiln"]["x-ob-pull"] =
        json!({"kept":{"gone":"orphan","ping.kiln":"old-proposal"}});
    j.file(DOC, doc.to_string());
    for mode in ["--check", "--dry-run"] {
        let report = j.run(&["source", "pull", DOC, "kiln", mode], 0);
        assert!(!report.err.contains("kept record"), "{}", report.err);
        assert_eq!(j.obi(), doc);
    }
    let written = j.run(&["source", "pull", DOC, "kiln"], 0);
    assert!(!written.err.contains("kept record"));
    assert_eq!(j.obi(), doc);
    j.finish();
}

#[test]
fn show_aligns_descriptions_at_the_requested_width() {
    let j = Journey::new("read the descriptions of two operations", 0);
    let mut spec = api(
        "3.1.1",
        "http://127.0.0.1",
        json!({"/a":{"get":empty("a")},"/longer":{"get":empty("longer")}}),
    );
    let long = format!("Label {}", "é".repeat(100));
    spec["paths"]["/a"]["get"]["description"] = json!(long);
    spec["paths"]["/longer"]["get"]["description"] = json!("Label two");
    add(&j, &spec);
    let wide = j.at_columns(&["show", DOC], "200");
    let columns: Vec<_> = wide
        .out
        .lines()
        .filter_map(|line| line.find("Label"))
        .collect();
    assert_eq!(columns.len(), 2);
    assert_eq!(columns[0], columns[1]);
    assert!(wide.out.contains(&long));
    let narrow = j.at_columns(&["show", DOC], "70");
    assert!(
        narrow
            .out
            .lines()
            .any(|line| line.ends_with("...") && line.chars().count() == 70)
    );
    j.finish();
}

#[test]
#[ignore = "replays copying an embedded source with its original location"]
fn copy_a_source_from_another_document() {
    let j = Journey::new(
        "replace the rates service from the platform's embedded copy",
        1,
    );
    let origin = &j.servers[0].url;
    let mut api = api("3.1.0", origin, json!({"/rates":{"get":empty("rates")}}));
    api["components"] =
        json!({"securitySchemes":{"key":{"type":"apiKey","in":"header","name":"X-Key"}}});
    api["security"] = json!([{"key":[]}]);
    j.file("rates.json", api.to_string());
    j.run(
        &[
            "source",
            "add",
            DOC,
            "rates",
            "--from",
            "rates.json",
            "--location",
            origin,
        ],
        0,
    );
    j.input(
        &["context", "set", DOC, "rates", "-"],
        Some(&json!({"credentials":{(origin):{"key":"only-in-original"}}}).to_string()),
        0,
    );
    let copy = "new.obi";
    j.run(&["init", copy], 0);
    let args = ["source", "add", copy, "provider", "--from"];
    j.run(&[args.as_slice(), &[DOC]].concat(), 2)
        .says(&["--from FILE#/sources/KEY"]);
    j.run(
        &[args.as_slice(), &[&format!("{DOC}#sources/rates")]].concat(),
        2,
    )
    .says(&["FILE#/sources/KEY"]);
    let selector = format!("{DOC}#/sources/%72ates");
    j.run(&[args.as_slice(), &[&selector, "--pull"]].concat(), 0);
    let doc: Value = serde_json::from_slice(&std::fs::read(j.path(copy)).unwrap()).unwrap();
    assert_eq!(
        doc["sources"]["provider"]["data"],
        j.obi()["sources"]["rates"]["data"]
    );
    j.run(&["invoke", copy, "rates", "--preflight", "--no-input"], 3)
        .says(&["CONTEXT_REQUIRED"]);
    let mut remote = doc;
    remote["sources"]["provider"]["data"]["document"]["info"]["version"] = json!("2");
    j.servers[0].expect(
        Wire::new(
            "GET",
            "/donor",
            "application/vnd.openbindings+json, application/json",
        ),
        json_reply(&remote),
    );
    let before = std::fs::read(j.path(copy)).unwrap();
    let refused = j.run(&["merge", copy, &format!("{origin}/donor")], 3);
    refused.says(&[
        "save the donor to a file of its own",
        "In that copy, rename the source and update the bindings that name it. Preview the merge with --dry-run",
        "replacing a source can redirect or break existing bindings even if the next merge fails",
    ]);
    assert!(!refused.err.contains("--replace"));
    assert_eq!(std::fs::read(j.path(copy)).unwrap(), before);
    let mut donor = j.obi();
    donor["sources"]["rates"]["data"]["document"]["info"]["version"] = json!("2");
    j.file(DOC, donor.to_string());
    j.run(&[args.as_slice(), &[&selector]].concat(), 3)
        .says(&["--replace"]);
    j.run(&[args.as_slice(), &[&selector, "--replace"]].concat(), 0);
    donor["sources"]["rates"]["data"] = json!({"invalid":true});
    j.file(DOC, donor.to_string());
    j.run(&[args.as_slice(), &[&selector, "--replace"]].concat(), 2);
    let literal = "literal#/sources/rates";
    j.file(literal, api.to_string());
    j.run(&["source", "add", copy, "literal", "--from", literal], 0);
    j.finish();
}

#[test]
#[ignore = "replays a curated pull with a schema key conflict"]
fn preview_then_select_prefixed_additions() {
    let j = Journey::new("take one prefixed binding after a conflict", 0);
    let mut doc = j.obi();
    doc["schemas"] = json!({"Rate":{"type":"integer"}});
    j.file(DOC, doc.to_string());
    let mut spec = api(
        "3.1.0",
        "https://rates.example",
        json!({
            "/rate": {"get":output("rate", JSON, json!({"$ref":"#/components/schemas/Price"}))},
            "/alive": {"get":empty("alive")}
        }),
    );
    spec["components"] = json!({"schemas":{
        "Price":{"type":"object","properties":{"rate":{"$ref":"#/components/schemas/Rate"}}},
        "Rate":{"type":"string"}
    }});
    j.file("rates.json", spec.to_string());
    j.run(&["source", "add", DOC, "rates", "--from", "rates.json"], 0);
    let pull = ["source", "pull", DOC, "rates"];
    let check = j.run(&[pull.as_slice(), &["--check"]].concat(), 0);
    assert!(!check.out.contains("schemas/Price"), "{}", check.out);
    let original = j.obi();
    let prefix = |count: &str| {
        format!(
            "hint: a pull with --prefix writes every remaining addition of source rates under prefixed keys ({count}):\n    ob source pull {DOC} rates --prefix '<prefix>'\n  with --dry-run it lists the prefixed keys. With --add '<binding>' it takes only the additions you name"
        )
    };
    check.says(&[&prefix("2 operations and the schemas they need")]);
    j.run(
        &[pull.as_slice(), &["--prefix", "r.", "--dry-run"]].concat(),
        0,
    )
    .says(&[
        "r.rate.rates",
        "r.alive.rates",
        "would add 2 operations, 2 schemas and 2 bindings",
    ]);
    j.run(&pull, 0).says(&[
        "added 1 operation",
        &prefix("1 operation and the schemas it needs"),
    ]);
    j.run(
        &[pull.as_slice(), &["--prefix", "r.", "--dry-run"]].concat(),
        0,
    )
    .says(&["would add 1 operation, 2 schemas and 1 binding"]);
    j.file(DOC, original.to_string());
    j.run(
        &[
            pull.as_slice(),
            &["--prefix", "r.", "--add", "r.rate.rates"],
        ]
        .concat(),
        0,
    );
    assert!(j.obi()["bindings"].get("r.alive.rates").is_none());
    assert_eq!(j.obi()["sources"]["rates"]["x-ob-pull"]["prefix"], "r.");
    j.finish();
}

#[test]
fn merge_keeps_source_replacement_separate_from_the_choice_of_side() {
    let source = |title| {
        json!({"kind":"local.openapi-3.1.r3","data":{"document":{
            "openapi":"3.1.0","info":{"title":title,"version":"1"},"paths":{}
        }}})
    };
    let mut incoming = source("incoming");
    incoming["x-ob-pull"] = json!({"prefix":"fx_"});
    let ours = json!({"input":{"type":"object","properties":{"local":{"type":"string"}}}});
    let theirs = json!({"input":{"type":"object","properties":{"incoming":{"type":"integer"}}}});
    let j = Journey::new("preview a separate source before choosing a side", 0);
    let original = json!({"openbindings":"0.2.0", "operations":{"report":ours},
        "sources":{"rates":source("destination")}
    });
    j.file(
        "rates.obi",
        json!({"openbindings":"0.2.0",
            "sources":{"rates":incoming},
            "operations":{"pairRate":{},"report":theirs},
            "bindings":{"pairRate.rates":{"operation":"pairRate","source":"rates"}}
        })
        .to_string(),
    );
    let args = [
        "merge",
        DOC,
        "rates.obi",
        "--operation",
        "pairRate",
        "--operation",
        "report",
    ];
    for (before, retry, operation) in [
        (&[][..], "--theirs", &theirs),
        (&["--ours"][..], "--ours", &ours),
    ] {
        j.file(DOC, original.to_string());
        let refused = j.run(&[&args[..], before].concat(), 3);
        refused.says(&["work on a copy of the incoming file", "In that copy, rename the source and update the bindings that name it. Preview the merge with --dry-run", "review the other source fields too, including any pull settings. Copying kind and data alone omits them", "replacing a source can redirect or break existing bindings even if the next merge fails"]);
        assert!(!refused.err.contains("--replace"));
        assert!(!refused.err.contains("merge again"));
        assert_eq!(j.obi(), original);
        // Follow the advice on a separate copy with a distinct source key.
        let mut separate: Value =
            serde_json::from_slice(&std::fs::read(j.path("rates.obi")).unwrap()).unwrap();
        separate["sources"] = json!({"other":incoming});
        separate["bindings"]["pairRate.rates"]["source"] = json!("other");
        j.file("copy.obi", separate.to_string());
        let preview = j.run(
            &[
                "merge",
                DOC,
                "copy.obi",
                "--operation",
                "pairRate",
                "--dry-run",
                "-F",
                "json",
            ],
            0,
        );
        let proposed = preview.json();
        assert_eq!(proposed["applied"], false);
        let added = proposed["added"].as_array().unwrap();
        for pointer in ["/sources/other", "/bindings/pairRate.rates"] {
            assert!(added.iter().any(|location| location["pointer"] == pointer));
        }
        assert_eq!(j.obi(), original);
        // The author can still choose an independent edit and a side. Here
        // the destination has no existing binding to redirect.
        j.run(
            &[
                "source",
                "add",
                DOC,
                "rates",
                "--from",
                "rates.obi#/sources/rates",
                "--replace",
            ],
            0,
        );
        j.run(&[&args[..], &[retry]].concat(), 0);
        let doc = j.obi();
        assert_eq!(doc["bindings"]["pairRate.rates"]["operation"], "pairRate");
        assert_eq!(&doc["operations"]["report"], operation);
        if retry == "--theirs" {
            assert_eq!(doc["sources"]["rates"], incoming);
        } else {
            assert!(doc["sources"]["rates"].get("x-ob-pull").is_none());
        }
    }
    j.finish();
}
