//! Real command boundaries, with only named local inputs and isolated state.
use serde_json::{Value, json};
use std::{
    fs,
    process::{Command, Output},
};
use tempfile::TempDir;

const URI: &str = "https://example.test/ops?a=b=c&x=%2F";
const ROOT: &str = r#"{"openbindings":"0.2.0","operations":{"run":{"$ref":"https://example.test/ops?a=b=c&x=%2F#/op","x-note":1}}}"#;
const GOOD: &str = r##"{"op":{"aliases":["old"],"input":{"$ref":"#/op/output"},"output":{"type":"integer"},"examples":{"bad":{"$ref":"#/sample"}}},"sample":{"input":1.25}}"##;

struct Case(TempDir);
impl Case {
    fn new(root: &str) -> Self {
        let case = Self(tempfile::tempdir().unwrap());
        case.put("root", root);
        case.put("a=b", GOOD);
        case
    }
    fn put(&self, path: &str, bytes: impl AsRef<[u8]>) {
        fs::write(self.0.path().join(path), bytes).unwrap()
    }
    fn run(&self, code: i32, args: &[&str]) -> Output {
        let out = Command::new(env!("CARGO_BIN_EXE_ob"))
            .args(args)
            .current_dir(self.0.path())
            .env("OB_CONFIG_DIR", self.0.path().join("empty"))
            .env("NO_COLOR", "1")
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(code), "{args:?}: {out:?}");
        out
    }
    fn validate(&self, code: i32, args: &[&str]) -> Value {
        let out = self.run(
            code,
            &[&["validate", "root", "--native", "-Fjson"], args].concat(),
        );
        let mut report = serde_json::from_slice::<Value>(&out.stdout).unwrap();
        applied(&report);
        report["documents"][0].take()
    }
}

/// The specification that ob applied, once, and no format version.
fn applied(report: &Value) {
    assert_eq!(
        report["specification"],
        json!({
            "release": openbindings::APPLIED_SPEC_RELEASE,
            "revision": &openbindings::APPLIED_SPEC_REVISION[..7],
        })
    );
    for gone in ["formatVersion", "authority", "revision"] {
        assert!(report.get(gone).is_none(), "{gone}: {report}");
    }
}

#[test]
fn identical_bytes_distinguish_absence_omission_change_and_configuration() {
    let case = Case::new(ROOT);
    case.run(4, &["validate", "root"]);
    case.run(2, &["validate", "root", "--native-file", URI, "a=b"]);
    let text = case.run(4, &["validate", "root", "--native"]);
    let text = String::from_utf8(text.stdout).unwrap();
    assert!(text.contains("unavailable") && text.contains(URI));
    assert!(!text.contains("contradiction"));
    let missing = case.validate(4, &[]);
    assert_eq!(missing["conclusion"], "undetermined");
    assert_eq!(missing["complete"], false);
    assert_eq!(missing["chains"][0]["stop"], "incomplete");
    assert_eq!(
        missing["chains"][0]["sites"][0]["ref"],
        format!("{URI}#/op")
    );
    assert_eq!(
        case.validate(1, &["--native-absent", URI])["conclusion"],
        "non-conformant"
    );
    case.validate(
        4,
        &[
            "--native-file",
            "https://example.test/ops?a=b=c&x=%2f",
            "a=b",
        ],
    );
    let files = ["--native-file", URI, "a=b"];
    let ok = case.validate(0, &files);
    assert!(ok.get("specification").is_none(), "once, at the top");
    assert_eq!(ok["chains"][0]["sites"][1]["uri"], URI);
    assert_eq!(
        ok["chains"][1]["sites"][1]["location"]["pointer"],
        "/sample"
    );
    assert_eq!(ok["rules"].as_object().unwrap().len(), 16);
    for bytes in [b"".as_slice(), b"null", b"{}", b"{", b"{\"op\":1}", b"\xff"] {
        case.put("a=b", bytes);
        case.validate(1, &files);
    }
    case.put("a=b", r#"{"op":{"aliases":["run"]}}"#);
    case.validate(0, &files);
    case.put("a=b", r#"{"op":{"aliases":[""]}}"#);
    let bad = case.validate(1, &files);
    assert!(
        bad["findings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["uri"] == URI)
    );
    let human = case.run(
        1,
        &["validate", "root", "--native", "--native-file", URI, "a=b"],
    );
    assert!(
        String::from_utf8(human.stdout)
            .unwrap()
            .contains(&format!("{URI}#/op"))
    );
    for flags in [
        vec!["--native-file", URI, "missing"],
        vec!["--native-absent", "local"],
        vec!["--native-absent", "urn:test#"],
        vec!["--native-file", URI, "a=b", "--native-absent", URI],
    ] {
        assert_eq!(case.validate(2, &flags)["conclusion"], "not-checked");
    }
    case.put("root", r#"{"openbindings":"0.3.0","operations":{}}"#);
    assert_eq!(
        case.validate(3, &[])["error"]["code"],
        "ERR_UNSUPPORTED_VERSION"
    );
}

#[test]
fn limits_are_gaps_and_local_contradictions_win() {
    let case = Case::new(ROOT);
    let huge = fs::File::create(case.0.path().join("large")).unwrap();
    huge.set_len(32 << 20).unwrap();
    let limited = [
        "--native-file",
        URI,
        "a=b",
        "--native-file",
        "urn:unused",
        "large",
    ];
    let a = case.validate(4, &limited);
    assert!(
        a["findings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["code"] == "resource-limit")
    );
    let mut args = vec!["--native-file", "urn:unread", "missing"];
    for _ in 0..256 {
        args.extend(["--native-absent", "bad"])
    }
    case.validate(4, &args);
    case.put(
        "root",
        r##"{"openbindings":"0.2.0","operations":{"go":{"$ref":"#/x-go"}},"x-go":{}}"##,
    );
    case.validate(0, &limited);
    case.validate(0, &[]);
    case.put("root",r#"{"openbindings":"0.2.0","operations":{},"sources":{"api":{"kind":"demo"}},"bindings":{"use":{"$ref":"urn:unknown"}}}"#);
    let a = case.validate(1, &[]);
    assert_eq!(a["contradiction"], true);
    assert_eq!(a["complete"], false);
    assert!(
        a["rules"]
            .as_object()
            .unwrap()
            .values()
            .all(|v| v != "violated")
    );
}

#[test]
fn typed_examples_and_values_use_physical_schema_environments() {
    let case = Case::new(ROOT);
    let a = case.validate(1, &["--native-file", URI, "a=b", "--examples"]);
    let ex = &a["examples"][0];
    assert_eq!(ex["valueOrigin"]["uri"], URI);
    assert_eq!(ex["valueOrigin"]["location"]["pointer"], "/sample/input");
    assert_eq!(ex["schemaOrigin"]["location"]["pointer"], "/op/input");
    case.validate(
        0,
        &[
            "--native-file",
            URI,
            "a=b",
            "--operation",
            "old",
            "--input",
            "-123",
        ],
    );
    case.put("a=b", r#"{"op":{"input":{"$ref":"urn:other"}}}"#);
    case.put("schema", "true");
    let mut args = vec![
        "--native-file",
        URI,
        "a=b",
        "--operation",
        "run",
        "--input",
        "123",
    ];
    args.extend(["--native-file", "urn:other", "schema"]);
    assert_eq!(
        case.validate(4, &args)["results"][0]["outcome"],
        "no-verdict"
    );
    args.extend(["--schema-file", "urn:other", "schema"]);
    case.validate(0, &args);
    case.validate(
        4,
        &[
            "--schema-file",
            URI,
            "schema",
            "--operation",
            "run",
            "--input",
            "123",
        ],
    );
}

#[test]
fn inspect_preserves_raw_tokens_and_reports_the_terminal_separately() {
    let case = Case::new(ROOT);
    case.put("root", format!(" {ROOT}\n\n"));
    let mut args = vec![
        "show",
        "--native",
        "--native-file",
        URI,
        "a=b",
        "root",
        "-Fjson",
    ];
    assert_eq!(case.run(0, &args).stdout, format!(" {ROOT}\n\n").as_bytes());
    args.push("old");
    let occurrence = case.run(0, &args);
    assert_eq!(
        serde_json::from_slice::<Value>(&occurrence.stdout).unwrap()["x-note"],
        1
    );
    args.push("--effective");
    let a = serde_json::from_slice::<Value>(&case.run(0, &args).stdout).unwrap();
    assert_eq!(a["key"], "run");
    assert_eq!(a["authored"]["x-note"], 1);
    assert!(a["selected"].get("x-note").is_none());
    assert_eq!(a["selected"]["aliases"][0], "old");
    assert_eq!(a["chains"][0]["sites"][1]["uri"], URI);
    case.run(4, &["show", "root", "--native"]);
}

#[test]
fn comparison_sides_are_independent_and_operation_hops_refuse_before_matching() {
    let case = Case::new(
        r#"{"openbindings":"0.2.0","operations":{"go":{}},"sources":{"api":{"$ref":"urn:x"}},"bindings":{"b":{"operation":"go","source":"api"}}}"#,
    );
    case.put(
        "other",
        r#"{"openbindings":"0.2.0","operations":{"go":{}},"dependencies":{"d":{"$ref":"urn:x"}}}"#,
    );
    case.put("s", r#"{"kind":"k"}"#);
    case.put("d", r#"{"operation":"go","kinds":["k"]}"#);
    let mut args = vec![
        "compat",
        "root",
        "other",
        "--dependency",
        "d",
        "-Fjson",
        "--native",
        "--native-file",
        "urn:x",
        "s",
    ];
    let report = |code, args: &[&str]| {
        serde_json::from_slice::<Value>(&case.run(code, args).stdout).unwrap()
    };
    assert_eq!(report(4, &args)["side"], "shared-contract");
    args.extend(["--other-native-file", "urn:x", "d"]);
    let compared = report(0, &args);
    applied(&compared);
    assert_eq!(compared["verdict"], "compatible");
    case.put("s", r#"{"kind":"other"}"#);
    case.run(1, &args);
    case.put("other", ROOT);
    let a = report(
        3,
        &[
            "compat",
            "root",
            "other",
            "-Fjson",
            "--native",
            "--native-file",
            "urn:x",
            "s",
            "--other-native-file",
            URI,
            "a=b",
        ],
    );
    assert_eq!(a["side"], "shared-contract");
    assert_eq!(a["error"]["code"], "ERR_UNSUPPORTED_NATIVE_REFERENCES");
}

#[test]
fn default_reader_checks_local_hops_without_giving_edit_or_transfer_authority() {
    let root = r##"{"openbindings":"0.2.0","operations":{"run":{"$ref":"#/x-op"}},"x-op":{"aliases":["run","run"],"input":{"type":"integer"}}}"##;
    let case = Case::new(root);
    case.put(
        "other",
        r#"{"openbindings":"0.2.0","operations":{"add":{}}}"#,
    );
    case.put("wrapper", format!(r#"{{"obi":{root}}}"#));
    let report: Value = serde_json::from_slice(
        &case
            .run(0, &["validate", "wrapper", "--at", "/obi", "-Fjson"])
            .stdout,
    )
    .unwrap();
    assert_eq!(report["formatVersion"], 1);
    assert_eq!(
        report["documents"][0]["rules"],
        case.validate(0, &[])["rules"]
    );
    case.run(
        0,
        &["validate", "root", "--operation", "run", "--input", "1"],
    );
    case.run(
        1,
        &["validate", "root", "--operation", "run", "--input", "true"],
    );
    for args in [
        &["merge", "root", "other", "--ours"][..],
        &["merge", "other", "root", "--theirs"],
        &["source", "pull", "root", "--dry-run"],
        &["source", "add", "root", "s", "--kind", "never"],
    ] {
        let out = case.run(3, &[args, &["-Fjson"]].concat());
        assert!(
            String::from_utf8(out.stderr)
                .unwrap()
                .contains("ERR_UNSUPPORTED_NATIVE_REFERENCES")
        );
    }
    assert_eq!(
        fs::read(case.0.path().join("root")).unwrap(),
        root.as_bytes()
    );
}

#[test]
fn an_unresolved_source_is_not_replaced_or_dispatched() {
    let root = r#"{"openbindings":"0.2.0","operations":{},"sources":{"s":{"$ref":"urn:s"}}}"#;
    let case = Case::new(root);
    let out = case.run(
        3,
        &["source", "add", "root", "s", "--kind", "never", "-Fjson"],
    );
    assert_eq!(error(out)["code"], "ERR_UNSUPPORTED_NATIVE_REFERENCES");
    assert_eq!(
        fs::read(case.0.path().join("root")).unwrap(),
        root.as_bytes()
    );
}

#[test]
fn no_edit_of_either_owner_or_provider_work_on_unsupported_hops() {
    let case = Case::new(ROOT);
    let local = r#"{"openbindings":"0.2.0","operations":{"local":{}}}"#;
    case.put("local", local);
    for args in [
        vec![
            "merge",
            "root",
            "local",
            "--native-file",
            URI,
            "a=b",
            "--theirs",
        ],
        vec![
            "merge",
            "local",
            "root",
            "--other-native-file",
            URI,
            "a=b",
            "--ours",
        ],
        vec!["source", "pull", "root", "--native-file", URI, "a=b"],
    ] {
        let out = case.run(3, &[args.as_slice(), &["--native", "-Fjson"]].concat());
        assert!(
            String::from_utf8(out.stderr)
                .unwrap()
                .contains("ERR_UNSUPPORTED_NATIVE_REFERENCES")
        );
        for (name, bytes) in [("root", ROOT), ("local", local), ("a=b", GOOD)] {
            assert_eq!(
                fs::read(case.0.path().join(name)).unwrap(),
                bytes.as_bytes()
            );
        }
    }
    case.put("root",r##"{"openbindings":"0.2.0","operations":{"run":{"examples":{"e":{"$ref":"#/x-e"}}}},"x-e":{}}"##);
    case.run(3, &["source", "pull", "root", "--native", "--dry-run"]);
    case.put("root", r#"{"openbindings":"0.2.0","operations":{}}"#);
    case.run(
        0,
        &[
            "merge",
            "root",
            "local",
            "--native",
            "--native-file",
            URI,
            "a=b",
            "--dry-run",
        ],
    );
}

const CALL: &str = r#"{"openbindings":"0.2.0","operations":{"run":{"$ref":"urn:library#/op"}},"sources":{"api":{"$ref":"urn:library#/source"}},"bindings":{"b":{"$ref":"urn:library#/binding"}}}"#;
const LIBRARY: &str = r##"{
  "op":{"aliases":["old"],"input":{"$ref":"#/op/output"},"output":{"type":"object","examples":[{"$ref":"urn:literal"}]}},
  "source":{"kind":"local.openapi-3.1.r4","data":{"document":{"openapi":"3.1.0","info":{"title":"t","version":"1"},"servers":[{"url":"https://never.invalid"}],"paths":{"/x":{"get":{"responses":{"200":{"description":"ok"}}}}}}}},
  "binding":{"operation":"run","source":"api","data":{"path":"/x","method":"get"}}
}"##;

fn error(output: Output) -> Value {
    serde_json::from_str(
        String::from_utf8(output.stderr)
            .unwrap()
            .lines()
            .last()
            .unwrap(),
    )
    .unwrap()
}

#[test]
fn local_preflight_keeps_the_proof_and_refuses_unsupported_transfer() {
    let case = Case::new(CALL);
    case.put("lib", LIBRARY);
    let mut args = vec![
        "invoke",
        "root",
        "old",
        "--native",
        "--preflight",
        "-Fjson",
        "--no-input",
    ];
    let a = error(case.run(4, &args));
    assert_eq!(a["code"], "ERR_DOCUMENT_UNDETERMINED");
    args.extend(["--native-file", "urn:library", "lib", "--input", "{}"]);
    let answer = case.run(0, &args);
    assert_eq!(
        serde_json::from_slice::<Value>(&answer.stdout).unwrap()["binding"],
        "b"
    );
    *args.last_mut().unwrap() = "42";
    case.run(0, &args);
    *args.last_mut().unwrap() = "{}";
    case.put(
        "lib",
        LIBRARY.replace("local.openapi-3.1.r4", "requires.delegate"),
    );
    args.extend(["--context", "@must-not-read"]);
    let a = error(case.run(3, &args));
    assert_eq!(a["code"], "ERR_UNSUPPORTED_NATIVE_REFERENCES");
    let why = "binding b is of a kind that is not built in, and ob cannot give a provider a document with native references, so the call was not sent";
    assert_eq!(a["message"], why);
    let hint = "choose a built-in binding with --binding, or see ob help native";
    assert_eq!(a["hints"], json!([hint]));
    assert_eq!(a["mayHaveTakenEffect"], false);
    assert!(!case.0.path().join("empty").exists());
    case.put("lib", LIBRARY.replace("#/op/output", "urn:external"));
    args.truncate(args.len() - 2);
    case.run(0, &args);
}

#[test]
fn a_built_in_schema_address_is_just_an_exact_key_for_native_lookup() {
    const META: &str = "https://json-schema.org/draft/2020-12/schema";
    let case = Case::new(
        r#"{"openbindings":"0.2.0","operations":{"go":{}},"sources":{"api":{"kind":"demo"}},"bindings":{"b":{"$ref":"https://json-schema.org/draft/2020-12/schema"}}}"#,
    );
    case.put("binding", r#"{"operation":"go","source":"api"}"#);
    case.validate(4, &[]);
    case.validate(1, &["--native-absent", META]);
    case.validate(0, &["--native-file", META, "binding"]);
}

#[test]
fn shared_terminals_retain_each_use_and_nested_example_owner() {
    let case = Case::new(
        r#"{
        "openbindings":"0.2.0",
        "operations":{"one":{"$ref":"urn:ops#/op"},"two":{"$ref":"urn:ops#/op"}}
    }"#,
    );
    case.put(
        "ops",
        r#"{"op":{"input":{"type":"integer"},"examples":{"e":{"$ref":"urn:values#/v"}}}}"#,
    );
    case.put("values", r#"{"v":{"input":42}}"#);
    let flags = ["--native-file", "urn:ops", "ops", "--examples"];
    let partial = case.validate(4, &flags);
    for i in [1, 3] {
        assert_eq!(partial["chains"][i]["sites"][0]["uri"], "urn:ops");
        assert_eq!(partial["chains"][i]["stop"], "incomplete");
    }
    let full = case.validate(
        0,
        &[&flags[..], &["--native-file", "urn:values", "values"]].concat(),
    );
    let examples = full["examples"].as_array().unwrap();
    assert_eq!(examples.len(), 2);
    for (i, key) in ["one", "two"].iter().enumerate() {
        assert_eq!(examples[i]["operation"], *key);
        assert_eq!(examples[i]["valueOrigin"]["uri"], "urn:values");
        assert_eq!(examples[i]["schemaOrigin"]["uri"], "urn:ops");
        assert_eq!(
            full["chains"][2 * i]["sites"][0]["location"]["pointer"],
            format!("/operations/{key}")
        );
    }
}

#[test]
fn explicit_selector_round_trips_control_characters_and_slashes() {
    let case = Case::new(
        r#"{"openbindings":"0.2.0","operations":{"a":{},"a/input":{"aliases":["a/input","x","x"]},"a\u0000b":{},"a~1b":{},"a%2Fb":{},"$ref":{},"-flag":{}}}"#,
    );
    for key in ["a/input", "a\0b", "a~1b", "a%2Fb", "$ref", "-flag"] {
        let part = serde_json::to_string(&format!("operations/{key}")).unwrap();
        let out = case.run(
            0,
            &[
                "show",
                "root",
                "--native",
                "--part-json",
                &part,
                "--effective",
                "-Fjson",
            ],
        );
        let row: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(row["key"], key);
    }
    case.run(2, &["show", "root", "--native", "--part-json", "null"]);
}

#[test]
fn matching_shapes_with_different_descriptions_require_a_merge_choice() {
    let original = r#"{"openbindings":"0.2.0","operations":{"send":{"description":"Send mail","input":true}}}"#;
    let case = Case::new(original);
    case.put("other", original.replace("Send mail", "Transfer funds"));
    case.run(0, &["compat", "root", "other"]);
    let conflict = case.run(3, &["merge", "root", "other", "--native"]);
    assert!(String::from_utf8_lossy(&conflict.stderr).contains("descriptions differ"));
    assert_eq!(
        fs::read_to_string(case.0.path().join("root")).unwrap(),
        original
    );
    case.run(0, &["merge", "root", "other", "--native", "--ours"]);
    case.run(0, &["merge", "root", "other", "--native", "--theirs"]);
    assert!(
        fs::read_to_string(case.0.path().join("root"))
            .unwrap()
            .contains("Transfer funds")
    );
}

#[test]
fn native_apply_edits_one_slot_and_repulls_without_rewriting_names() {
    let original = r#"{"openbindings":"0.2.0","operations":{"a":{"input":true},"a/input":{"aliases":["a/input","send","send"],"input":{"type":"object","properties":{},"additionalProperties":false}},"a~1input":{},"a%2Finput":{},"送信":{},"e\u0301":{},"é":{},"\u0000":{}},"sources":{"api":{"kind":"local.openapi-3.1.r4","data":{"document":{"openapi":"3.1.0","info":{"title":"Service","version":"1"},"servers":[{"url":"https://example.invalid"}],"paths":{"/0":{"get":{"operationId":"send","parameters":[{"name":"id","in":"query","schema":{"type":"string"}}],"responses":{"204":{"description":"Done"}}}},"/8":{"get":{"operationId":"fresh","responses":{"204":{"description":"Done"}}}}}}}}},"bindings":{"b/key":{"operation":"a/input","source":"api","data":{"path":"/0","method":"get","input":{}}}}}"#;
    let case = Case::new(original);
    let pull = ["source", "pull", "root", "api", "--native", "-Fjson"];
    case.run(0, &pull);
    let before = fs::read(case.0.path().join("root")).unwrap();
    case.run(2, &[&pull[..], &["--keep=bindings/b/key"]].concat());
    assert_eq!(fs::read(case.0.path().join("root")).unwrap(), before);
    let result = case.run(0, &[&pull[..], &["--apply=bindings/b/key"]].concat());
    let patch: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(patch["patch"][0]["path"], "/bindings/b~1key/data");
    assert_eq!(patch["patch"][1]["path"], "/operations/a~1input/input");
    let after = fs::read(case.0.path().join("root")).unwrap();
    let mut actual: Value = serde_json::from_slice(&after).unwrap();
    let expected: Value = serde_json::from_str(original).unwrap();
    assert!(actual["operations"]["fresh"].is_object());
    assert_eq!(
        actual["operations"]["a/input"]["input"]["properties"]["id"]["type"],
        "string"
    );
    actual["operations"]
        .as_object_mut()
        .unwrap()
        .remove("fresh");
    actual["operations"]["a/input"]["input"] = expected["operations"]["a/input"]["input"].clone();
    assert_eq!(actual["operations"], expected["operations"]);
    case.run(0, &[&pull[..], &["--check"]].concat());
    case.run(0, &pull);
    assert_eq!(after, fs::read(case.0.path().join("root")).unwrap());
}

fn local_call(server: &str) -> (Case, Value) {
    let mut library: Value = serde_json::from_str(LIBRARY).unwrap();
    library["source"]["data"]["document"]["servers"][0]["url"] = server.into();
    let doc = serde_json::json!({
        "openbindings":"0.2.0", "operations":{"run":{}},
        "sources":{"api":library["source"]}, "bindings":{"b":library["binding"]},
        "x-op":{}
    });
    let case = Case::new(&doc.to_string());
    case.put(
        "override",
        r#"{"server":{"baseUrl":"https://chosen.invalid"}}"#,
    );
    case.put("defaults", "{}");
    case.run(0, &["context", "set", "root", "api", "@override"]);
    (case, doc)
}

const PREFLIGHT: &[&str] = &[
    "invoke",
    "root",
    "run",
    "--native",
    "--preflight",
    "--no-input",
    "-Fjson",
];

fn withheld(case: &Case, args: &[&str]) {
    let report = error(case.run(3, &[PREFLIGHT, args].concat()));
    assert_eq!(
        report["code"], "ERR_UNSUPPORTED_NATIVE_REFERENCES",
        "{report}"
    );
    assert_eq!(report["mayHaveTakenEffect"], false);
    assert!(report.get("challenge").is_none());
    assert!(report.to_string().contains("--context @FILE"), "{report}");
}

#[test]
fn native_hops_cannot_silently_replace_a_saved_destination() {
    let (case, mut doc) = local_call("https://declared.invalid");
    case.run(0, PREFLIGHT);
    doc["operations"]["extra"] = serde_json::json!({"$ref":"#/x-op"});
    case.put("root", doc.to_string());
    for args in [&[][..], &["--binding", "b"], &["--binding", "api"]] {
        withheld(&case, args);
    }
    for file in ["@override", "@defaults"] {
        case.run(0, &[PREFLIGHT, &["--context", file]].concat());
    }

    // The same source key can be reached through different owners, even with
    // identical consumer bytes. A record for the local entry grants no access.
    let registration = ["--native-file", "urn:lib", "lib"];
    let mut lib = serde_json::json!({"op":{}, "source":doc["sources"]["api"]});
    case.put("lib", lib.to_string());
    doc["operations"]["extra"] = serde_json::json!({"$ref":"urn:lib#/op"});
    case.put("root", doc.to_string());
    withheld(&case, &registration);
    doc["operations"].as_object_mut().unwrap().remove("extra");
    doc["sources"]["api"] = serde_json::json!({"$ref":"urn:lib#/source"});
    case.put("root", doc.to_string());
    withheld(&case, &registration);
    lib["source"]["data"]["document"]["servers"][0]["url"] = "https://changed.invalid".into();
    case.put("lib", lib.to_string());
    withheld(&case, &registration);
    case.run(
        0,
        &[PREFLIGHT, &registration, &["--context", "@defaults"]].concat(),
    );
}

/// The frame alone tells its reader what the call needs.
#[test]
fn a_frame_for_a_native_document_carries_the_challenge() {
    let (case, mut doc) = local_call("https://declared.invalid");
    case.run(0, &["context", "remove", "root", "api"]);
    doc["operations"]["extra"] = json!({"$ref":"#/x-op"});
    let api = &mut doc["sources"]["api"]["data"]["document"];
    api["components"] = json!({"securitySchemes":{"key":{"type":"http","scheme":"bearer"}}});
    api["security"] = json!([{"key":[]}]);
    case.put("root", doc.to_string());
    let call = [
        "invoke",
        "root",
        "run",
        "--native",
        "--frames",
        "--no-input",
        "-Fjson",
    ];
    let end = case.run(3, &call);
    let frame: Value = serde_json::from_slice(&end.stdout).unwrap();
    let report = error(end);
    assert_eq!(report["code"], "CONTEXT_REQUIRED", "{report}");
    assert!(report["challenge"].is_object(), "{report}");
    let expected = json!({"kind":"error", "binding":"b", "error":{
        "code":"CONTEXT_REQUIRED", "data":report["challenge"]
    }});
    assert_eq!(frame, expected);
}

#[test]
fn an_exact_binding_name_wins_over_a_source_even_with_native_references() {
    let (case, mut doc) = local_call("https://declared.invalid");
    doc["sources"]["other"] = doc["sources"]["api"].clone();
    doc["bindings"]["second"] = doc["bindings"]["b"].clone();
    doc["bindings"]["api"] = doc["bindings"]["b"].clone();
    doc["bindings"]["api"]["source"] = "other".into();
    // The source named api has two bindings. The binding named api uses other.
    for native in [false, true] {
        if native {
            doc["operations"]["extra"] = serde_json::json!({"$ref":"#/x-op"});
        }
        case.put("root", doc.to_string());
        for name in ["api", "other"] {
            let out = case.run(
                0,
                &[PREFLIGHT, &["--binding", name, "--context", "@defaults"]].concat(),
            );
            let report: Value = serde_json::from_slice(&out.stdout).unwrap();
            assert_eq!(report["binding"], "api");
        }
    }
}

#[test]
fn unavailable_context_cannot_disqualify_an_earlier_candidate() {
    let (case, mut doc) = local_call("http://");
    doc["sources"]["other"] = doc["sources"]["api"].clone();
    doc["sources"]["other"]["data"]["document"]["servers"][0]["url"] =
        "https://other.invalid".into();
    doc["bindings"]["b2"] = doc["bindings"]["b"].clone();
    doc["bindings"]["b2"]["source"] = "other".into();
    let ordered = ["--binding", "b", "--binding", "b2"];
    let selected = |args: &[&str]| {
        let out = case.run(0, &[PREFLIGHT, args].concat());
        serde_json::from_slice::<Value>(&out.stdout).unwrap()["binding"].clone()
    };
    case.put("root", doc.to_string());
    assert_eq!(selected(&ordered), "b");
    assert_eq!(
        error(case.run(3, PREFLIGHT))["code"],
        "ERR_BINDING_SELECTION_REQUIRED"
    );
    doc["operations"]["extra"] = serde_json::json!({"$ref":"#/x-op"});
    case.put("root", doc.to_string());
    withheld(&case, &[]);
    withheld(&case, &ordered);
    assert_eq!(selected(&["--binding", "b2", "--binding", "b"]), "b2");
    assert_eq!(
        selected(&[ordered.as_slice(), &["--context", "@override"]].concat()),
        "b"
    );
    assert_eq!(
        selected(&[ordered.as_slice(), &["--context", "@defaults"]].concat()),
        "b2"
    );

    // Both bindings share a source but only the second is a reference.
    doc["operations"].as_object_mut().unwrap().remove("extra");
    doc["x-binding"] = doc["bindings"]["b"].clone();
    doc["bindings"]["b2"] = serde_json::json!({"$ref":"#/x-binding"});
    case.put("root", doc.to_string());
    withheld(&case, &ordered);
    withheld(&case, &["--binding", "b2"]);
}

#[test]
fn even_a_damaged_marker_blocks_defaults_without_reading_it() {
    let (case, mut doc) = local_call("https://declared.invalid");
    doc["x-op"] = doc["operations"]["run"].clone();
    doc["operations"]["run"] = serde_json::json!({"$ref":"#/x-op"});
    case.put("root", doc.to_string());
    let dir = case.0.path().join("empty/contexts");
    let marker = fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.file_name().unwrap().len() == 64)
        .unwrap();
    fs::write(&marker, "invalid marker").unwrap();
    withheld(&case, &[]);
    fs::remove_file(&marker).unwrap();
    case.run(0, PREFLIGHT);
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("missing", &marker).unwrap();
        withheld(&case, &[]);
        fs::remove_file(&marker).unwrap();
    }
    fs::remove_file(dir.join(".lock")).unwrap();
    fs::create_dir(dir.join(".lock")).unwrap();
    let report = error(case.run(2, PREFLIGHT));
    assert_eq!(report["mayHaveTakenEffect"], false);
    assert!(report["message"].as_str().unwrap().contains("cannot read"));
    case.run(0, &[PREFLIGHT, &["--context", "@defaults"]].concat());
}

#[cfg(unix)]
#[test]
fn native_marker_check_observes_a_writer_under_the_store_lock() {
    use std::io::{BufRead, BufReader};
    use std::process::Stdio;

    let (case, mut doc) = local_call("https://declared.invalid");
    doc["operations"]["extra"] = serde_json::json!({"$ref":"#/x-op"});
    case.put("root", doc.to_string());
    let dir = case.0.path().join("empty/contexts");
    let lock = fs::File::open(dir.join(".lock")).unwrap();
    lock.lock().unwrap();
    let marker = fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.file_name().unwrap().len() == 64)
        .unwrap();
    let pending = dir.join("pending");
    fs::rename(&marker, &pending).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_ob"))
        .args(PREFLIGHT)
        .args(["--timeout", "10s"])
        .current_dir(case.0.path())
        .env("OB_CONFIG_DIR", case.0.path().join("empty"))
        .env("NO_COLOR", "1")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut errors = BufReader::new(child.stderr.take().unwrap()).lines();
    assert_eq!(
        errors.next().unwrap().unwrap(),
        "waiting for the context store lock"
    );
    fs::rename(pending, marker).unwrap();
    drop(lock);
    let report = serde_json::from_str::<Value>(&errors.last().unwrap().unwrap()).unwrap();
    assert_eq!(report["code"], "ERR_UNSUPPORTED_NATIVE_REFERENCES");
    assert_eq!(report["mayHaveTakenEffect"], false);
    assert_eq!(child.wait().unwrap().code(), Some(3));
}

#[test]
fn ordinary_reports_keep_their_format_and_locate_referenced_kind_data() {
    let case = Case::new(
        r##"{"openbindings":"0.2.0","operations":{"go":{}},"sources":{"s":{"$ref":"#/x-src"}},"x-src":{"kind":"local.openapi-3.1.r4","data":false}}"##,
    );
    let report = |code, args: &[&str]| {
        let result = case.run(code, args);
        let data: Value = serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(data["formatVersion"], 1);
        assert!(data.get("specification").is_none());
        data
    };
    let document = report(1, &["validate", "root", "--kinds", "-Fjson"]);
    let check = &document["documents"][0]["kinds"][0];
    assert_eq!(check["key"], "s");
    assert_eq!(check["outcome"], "fails");
    assert_eq!(check["problems"][0]["location"]["pointer"], "/x-src/data");
    report(0, &["compat", "root", "root", "-Fjson"]);
}

#[test]
fn ordinary_preflight_respects_saved_context_when_an_unrelated_entry_uses_a_reference() {
    let (case, mut doc) = local_call("https://declared.invalid");
    let args = [
        "invoke",
        "root",
        "run",
        "--preflight",
        "--no-input",
        "-Fjson",
    ];
    case.run(0, &args);
    doc["operations"]["extra"] = serde_json::json!({"$ref":"#/x-op"});
    case.put("root", doc.to_string());
    let report = error(case.run(3, &args));
    assert_eq!(report["code"], "ERR_UNSUPPORTED_NATIVE_REFERENCES");
    assert_eq!(report["mayHaveTakenEffect"], false);
    case.run(
        0,
        &[&args[..], &["--binding", "b", "--context", "@override"]].concat(),
    );
}

#[test]
fn ordinary_show_uses_terminal_values_but_json_keeps_the_authored_reference() {
    let case = Case::new(
        r##"{"openbindings":"0.2.0","operations":{"op":{"$ref":"#/x-op"}},"x-op":{"aliases":["alias"],"input":false},"sources":{"s":{"kind":"demo"}},"bindings":{"b":{"$ref":"#/x-b"}},"x-b":{"operation":"op","source":"s"}}"##,
    );
    let text = String::from_utf8(case.run(0, &["show", "root", "alias"]).stdout).unwrap();
    assert!(
        text.contains(r#""input":false"#) && text.contains(r#"["b"]"#),
        "{text}"
    );
    let raw = case.run(0, &["show", "root", "alias", "-Fjson"]);
    assert_eq!(
        String::from_utf8(raw.stdout).unwrap().trim(),
        r##"{"$ref":"#/x-op"}"##
    );
}

#[test]
fn consumer_bytes_remain_readable_when_a_native_resource_is_unavailable() {
    let case = Case::new(ROOT);
    let out = case.run(0, &["show", "root", "-Fjson"]);
    assert_eq!(String::from_utf8(out.stdout).unwrap().trim(), ROOT);
    assert!(
        String::from_utf8(out.stderr)
            .unwrap()
            .contains("undetermined")
    );
    case.run(4, &["validate", "root"]);
    let bad =
        Case::new(r#"{"openbindings":"0.2.0","operations":{"op":{"$ref":"urn:op"}},"x":1,"x":1}"#);
    bad.run(2, &["show", "root", "-Fjson"]);
}

#[test]
fn an_adopted_operation_has_its_own_schema_inventory() {
    let root = r##"{"openbindings":"0.2.0","operations":{"op":{"$ref":"#/x-op"},"copy":{"$ref":"#/x-op"}},"x-op":{"input":{"$ref":"urn:other","examples":[{"$ref":"urn:opaque"}]}}}"##;
    let case = Case::new(root);
    let out = case.run(0, &["validate", "root", "-Fjson"]);
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    let schemas = report["documents"][0]["externalSchemas"]
        .as_array()
        .unwrap();
    assert_eq!(schemas.len(), 1);
    assert_eq!(schemas[0]["uri"], "urn:other");
    assert_eq!(schemas[0]["references"].as_array().unwrap().len(), 1);
    assert_eq!(schemas[0]["references"][0]["pointer"], "/x-op/input/$ref");
    assert!(
        !String::from_utf8(out.stderr)
            .unwrap()
            .contains("ob bundle root")
    );
    let out = case.run(3, &["bundle", "root"]);
    assert!(
        String::from_utf8(out.stderr)
            .unwrap()
            .contains("original owner")
    );
    assert_eq!(
        fs::read(case.0.path().join("root")).unwrap(),
        root.as_bytes()
    );
}

#[test]
fn ordinary_contradictions_explain_the_verdict_at_physical_coordinates() {
    let root = r#"{"openbindings":"0.2.0","operations":{},"sources":{"api":{"kind":"demo"}},"bindings":{"use":{"$ref":"urn:unknown"}}}"#;
    let case = Case::new(root);
    case.put("wrapped", format!("{{\"obi\":\n{root}}}"));
    let out = case.run(1, &["validate", "wrapped", "--at", "/obi"]);
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(
        text.contains("wrapped:2:")
            && text.contains("/obi/bindings/use")
            && text.contains("2 findings"),
        "{text}"
    );
    let out = case.run(3, &["compat", "root", "root"]);
    assert!(
        String::from_utf8(out.stderr)
            .unwrap()
            .contains("joint contradiction")
    );
}

/// A chain is told without the password that an address in it can hold, and
/// reported with the exact address.
#[test]
fn a_chain_is_told_without_the_password_in_its_address() {
    const AT: &str = "https://me:pass-1@example.test/ops";
    let case = Case::new(&ROOT.replace(URI, AT));
    let given = ["validate", "root", "--native", "--native-file", AT, "a=b"];
    let shown = "https://example.test [userinfo removed]";
    for (code, args) in [(4, &["validate", "root", "--native"][..]), (0, &given)] {
        let out = case.run(code, args);
        let said = String::from_utf8([out.stdout, out.stderr].concat()).unwrap();
        assert!(said.contains(shown), "{said}");
        assert!(!said.contains("pass-1"), "{said}");
    }
    let report = case.validate(4, &[]);
    assert!(report.to_string().contains(AT), "{report}");
}
