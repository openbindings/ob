//! Schema command sessions and public CLI contracts. Socket tests are opt-in
//! on hosts that permit a loopback listener.
use openbindings::{ExternalSchema, ExternalSchemas, JsonValue, ValueOutcome};
use openbindings_json_schema_evaluator::DefaultEvaluator;
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::Path,
    process::{Command, Output, Stdio},
};

const TASKS: &str = include_str!("fixtures/validate/tasks.obi.json");
const ACME: &str = include_str!("fixtures/validate/acme-tasks.obi.json");
const DATE: &str = "https://schemas.example.com/common/date.json";
const DATE_SCHEMA: &str = include_str!("fixtures/schema/date.json");

fn ob(dir: &Path, args: &[&str], stdin: &str) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_ob"))
        .current_dir(dir)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stdin.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}
fn dir() -> tempfile::TempDir {
    tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap()
}
fn output(r: Output, status: i32) -> (String, String) {
    assert_eq!(r.status.code(), Some(status), "{r:?}");
    (
        String::from_utf8(r.stdout).unwrap(),
        String::from_utf8(r.stderr).unwrap(),
    )
}
fn run(args: &[&str], stdin: &str, status: i32) -> (String, String) {
    output(ob(dir().path(), args, stdin), status)
}
fn parse(s: &str) -> Value {
    serde_json::from_str(s).unwrap()
}

#[test]
fn j3_show_schema_and_exact_tokens() {
    let (out, err) = run(&["schema", "show", "-", "Problem"], TASKS, 0);
    assert_eq!(out, include_str!("fixtures/schema/j3-show.txt"));
    assert!(err.is_empty());
    let raw = "{\r\n\t\"openbindings\":\"0.2.0\",\"operations\":{},\r\n\t\"schemas\":{\r\n\t\t\"N\": {\r\n\t\t\t\"enum\":[1.2300e+2,123456789012345678901234567890,\"\\u0061\"]\r\n\t\t}\r\n\t}\r\n}";
    let (out, err) = run(&["schema", "show", "-", "N", "-F", "json"], raw, 0);
    assert_eq!(
        out,
        "{\r\n\t\"enum\":[1.2300e+2,123456789012345678901234567890,\"\\u0061\"]\r\n}\n"
    );
    assert!(err.is_empty());
}

#[test]
fn j15_rename_changes_only_the_key_and_three_reference_tokens() {
    let dir = dir();
    let path = dir.path().join("tasks.obi.json");
    fs::write(&path, TASKS).unwrap();
    let (out, err) = output(
        ob(
            dir.path(),
            &["schema", "rename", "tasks.obi.json", "Problem", "Error"],
            "",
        ),
        0,
    );
    assert_eq!(
        (out.as_str(), err.as_str()),
        (
            "",
            "renamed schema Problem to Error; updated 3 references\n"
        )
    );
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        TASKS.replace("Problem", "Error")
    );
    assert!(
        output(ob(dir.path(), &["validate", "tasks.obi.json"], ""), 0)
            .0
            .contains("conformant")
    );
}

#[test]
fn j18_lists_external_references_before_bundling_without_fetching() {
    let dir = dir();
    let original = TASKS.replace("\"done\": { \"type\": \"boolean\" }",&format!("\"done\": {{ \"type\": \"boolean\" }},\n        \"dueDate\": {{ \"$ref\": \"{DATE}\" }}"));
    let path = dir.path().join("tasks.obi.json");
    fs::write(&path, &original).unwrap();
    let cli = |args: &[&str], code| output(ob(dir.path(), args, ""), code);
    let (out, err) = cli(&["schema", "list", "tasks.obi.json"], 0);
    assert_eq!(out, include_str!("fixtures/schema/j18-list.txt"));
    assert!(err.is_empty());
    let args = [
        "validate",
        "tasks.obi.json",
        "--operation",
        "listTasks",
        "--output",
        r#"[{"id":"t_1","title":"Plan","dueDate":"2026-11-02"}]"#,
    ];
    let (before, hint) = cli(&args, 4);
    assert_eq!(
        before,
        format!(
            "listTasks\n  output 1   no-verdict (resource-unavailable): the answer rests on {DATE}, which the document does not contain\n"
        )
    );
    assert_eq!(hint, "hint: ob schema bundle tasks.obi.json embeds it\n");
}

#[test]
fn j31_profile_authoring_adds_no_schema_command_or_conformance_rule() {
    let dir = dir();
    let draft = ACME
        .replace(
            "\"id\": { \"type\": \"string\" }",
            "\"id\": { \"type\": \"string\", \"pattern\": \"^t_\" }",
        )
        .replace("2.0.0", "2.1.0");
    fs::write(dir.path().join("acme-tasks-next.obi.json"), draft).unwrap();
    assert_eq!(
        output(
            ob(dir.path(), &["validate", "acme-tasks-next.obi.json"], ""),
            0
        )
        .0,
        "acme-tasks-next.obi.json: conformant (OpenBindings 0.2.0, revision c1419c9)\n"
    );
    let (out, err) = output(
        ob(
            dir.path(),
            &["schema", "list", "acme-tasks-next.obi.json", "-F", "json"],
            "",
        ),
        0,
    );
    assert_eq!(
        parse(&out),
        json!({"formatVersion":1,"schemas":[],"external":[]})
    );
    assert!(err.is_empty());
}

#[test]
fn resource_scope_anchors_identifiers_and_same_document_pointers() {
    let source = r##"{
 "openbindings":"0.2.0","operations":{"op":{"input":{"allOf":[
   {"$ref":"#task"},{"$ref":"#/schemas/A/properties/id"},{"$dynamicRef":"#%2Fschemas%2FA"},
   {"$ref":"https://E.test/base/child#deep"},{"$ref":"https://e.test/base/child#deep"}
 ]}}},
 "schemas":{"A":{"$anchor":"task","properties":{"id":true}},
 "Owned":{"$id":"https://E.test/base/root","$defs":{"inside":{"$id":"child","$dynamicAnchor":"deep"}},
          "properties":{"x":{"$dynamicRef":"./child#deep"},"y":{"$ref":"../external/./x.json#last"}}}},
 "x-ignored":{"$ref":"https://opaque.test/"}
}"##;
    let report = parse(&run(&["schema", "list", "-", "-F", "json"], source, 0).0);
    let rows = report["schemas"].as_array().unwrap();
    assert_eq!(rows[0]["key"], "A");
    assert_eq!(rows[0]["references"].as_array().unwrap().len(), 3);
    assert_eq!(rows[1]["id"], "https://E.test/base/root");
    // §7.4 leaves URI equivalence beyond OBI-12 to JSON Schema. The
    // SDK resolves the lowercase host alias to the identified child.
    assert_eq!(rows[1]["references"].as_array().unwrap().len(), 3);
    assert_eq!(
        report["external"][0]["uri"],
        "https://E.test/external/x.json"
    );
    assert_eq!(report["external"].as_array().unwrap().len(), 1);
    for row in &rows[0]["references"].as_array().unwrap()[..] {
        let n = row["offset"].as_u64().unwrap() as usize;
        assert_eq!(source.as_bytes()[n], b'"');
        assert_eq!(
            row["line"].as_u64().unwrap() as usize,
            source[..n].lines().count()
        );
        assert_eq!(
            row["column"].as_u64().unwrap() as usize,
            source[..n].rsplit('\n').next().unwrap().chars().count() + 1
        );
    }
    let (out, err) = run(&["schema", "remove", "-", "Owned"], source, 3);
    assert!(out.is_empty());
    assert!(err.contains("at /operations/op/input/allOf/3/$ref"));
    assert!(!err.contains("at /schemas/Owned/properties/x"));
}

#[test]
fn rename_preserves_json_escapes_percent_escapes_anchors_ids_and_opaque_data() {
    let source = r##"{
 "openbindings":"0.2.0","operations":{"op":{"input":{"allOf":[
 {"$ref":"\u0023%2Fs%63hemas\/%4Fld%2fproperties%2fx"},
 {"$dynamicRef":"#anchor"}, {"$ref":"https://EXAMPLE.test/s#n"},
 {"const":{"$ref":"#/schemas/Old"}}, {"enum":[{"$ref":"#/schemas/Old"}]}]}}},
 "schemas":{"\u004fld":{"$anchor":"anchor","properties":{"x":true,"self":{"$ref":"#/schemas/Old"}},
 "$defs":{"sub":{"$id":"https://EXAMPLE.test/s","$anchor":"n","$ref":"#n"}}}},
 "sources":{"api":{"kind":"example","data":{"$ref":"#/schemas/Old"}}},
 "x-example":{"$ref":"#/schemas/Old"}
}"##;
    let (out, err) = run(&["schema", "rename", "-", "Old", "New"], source, 0);
    assert_eq!(err, "renamed schema Old to New; updated 2 references\n");
    let expected = source
        .replace(r#""\u004fld":"#, r#""New":"#)
        .replace("%4Fld%2f", "New%2f")
        .replace(
            r##""self":{"$ref":"#/schemas/Old"}"##,
            r##""self":{"$ref":"#/schemas/New"}"##,
        );
    assert_eq!(out, expected);
    run(&["validate", "-"], &out, 0);
    let (report, _) = run(
        &[
            "schema",
            "rename",
            "-",
            "Old",
            "New",
            "--dry-run",
            "-F",
            "json",
        ],
        source,
        0,
    );
    assert!(report.contains(r#""value": "\u0023%2Fs%63hemas\/New%2fproperties%2fx""#));
    let r = parse(&report);
    assert_eq!(
        r["updated"][1]["pointer"],
        "/schemas/Old/properties/self/$ref"
    );
    assert_eq!(
        r["patch"][2],
        json!({"op":"move","from":"/schemas/Old","path":"/schemas/New"})
    );
}

#[test]
fn a_draft_key_can_be_repaired_even_when_it_needs_pointer_escaping() {
    let source = r##"{"schemas":{"a/b~c":{}, "x":{"$ref":"#%2Fschemas%2fa~1b~0c"}},"openbindings":"0.2.0","operations":{}}"##;
    let (out, err) = run(&["schema", "rename", "-", "a/b~c", "Works"], source, 0);
    assert_eq!(
        out,
        r##"{"schemas":{"Works":{}, "x":{"$ref":"#%2Fschemas%2fWorks"}},"openbindings":"0.2.0","operations":{}}"##
    );
    assert!(!err.contains("warning:"));
}

#[test]
fn removing_a_self_referencing_schema_is_allowed_unless_an_outside_site_reaches_it() {
    let source = r##"{"openbindings":"0.2.0","operations":{},"schemas":{"Tree":{"$id":"https://test/tree","properties":{"child":{"$ref":"#"}}},"Other":false}}"##;
    let (out, err) = run(&["schema", "remove", "-", "Tree"], source, 0);
    assert_eq!(parse(&out)["schemas"], json!({"Other":false}));
    assert_eq!(err, "removed schema Tree\n");
    let source = source.replace(
        r#""Other":false"#,
        r##""Other":{"$ref":"#/schemas/Tree/properties/child"}"##,
    );
    let (out, err) = run(&["schema", "remove", "-", "Tree"], &source, 3);
    assert!(out.is_empty());
    assert!(err.contains("at /schemas/Other/$ref"));
    assert!(!err.contains("at /schemas/Tree/properties/child/$ref"));
}

#[test]
fn dry_run_patch_matches_the_applied_patch_and_file_bytes_are_atomic() {
    let dir = dir();
    let path = dir.path().join("tasks.obi.json");
    fs::write(&path, TASKS).unwrap();
    let cli = |args: &[&str]| output(ob(dir.path(), args, ""), 0);
    let mut args = vec![
        "schema",
        "rename",
        "tasks.obi.json",
        "Task",
        "TaskItem",
        "--dry-run",
    ];
    let (diff, err) = cli(&args);
    assert!(diff.starts_with("--- tasks.obi.json\n+++ tasks.obi.json\n@@ "));
    assert!(diff.contains("-    \"Task\": {\n+    \"TaskItem\": {\n"));
    assert!(err.is_empty());
    assert_eq!(fs::read_to_string(&path).unwrap(), TASKS);
    args.extend(["-F", "json"]);
    let before = parse(&cli(&args).0);
    args.remove(5);
    let (out, err) = cli(&args);
    let after = parse(&out);
    assert_eq!(before["patch"], after["patch"]);
    assert_eq!(before["applied"], false);
    assert_eq!(after["applied"], true);
    assert_eq!(after["renamed"], json!(["Task", "TaskItem"]));
    assert_eq!(
        err,
        "renamed schema Task to TaskItem; updated 3 references\n"
    );
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        TASKS
            .replace("#/schemas/Task", "#/schemas/TaskItem")
            .replace("\"Task\": {", "\"TaskItem\": {")
    );
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn no_change_stream_filter_reports_and_file_preservation() {
    for args in [
        vec!["schema", "rename", "-", "Task", "Task"],
        vec!["schema", "bundle", "-"],
    ] {
        let (out, err) = run(&args, TASKS, 0);
        assert_eq!(out, TASKS);
        assert_eq!(err, "no change\n");
        let mut dry = args.clone();
        dry.extend(["--dry-run", "-F", "json"]);
        let report = parse(&run(&dry, TASKS, 0).0);
        assert_eq!(report["change"], "no-change");
        assert_eq!(report["applied"], false);
        assert_eq!(report["patch"], json!([]));
    }
}

#[test]
fn malformed_non_object_duplicates_surrogates_or_unsupported_versions_refuse_writing() {
    for (s, code) in [
        ("[]", 2),
        ("xxx", 2),
        ("\u{feff}{}", 2),
        (r#"{"openbindings":"0.2.0","a":1,"\u0061":2}"#, 2),
        (r#"{"openbindings":"0.2.0","x":"\uD800"}"#, 2),
        (r#"{"openbindings":"0.3.1","a":1,"a":2}"#, 3),
        (r#"{"openbindings":"0.2.0-rc.1"}"#, 3),
    ] {
        for (verb, rest) in [
            ("list", vec![]),
            ("rename", vec!["k", "v"]),
            ("remove", vec!["k"]),
            ("bundle", vec![]),
        ] {
            let args = [vec!["schema", verb, "-"], rest].concat();
            let (out, err) = run(&args, s, code);
            assert!(out.is_empty());
            assert!(err.contains(if code == 2 {
                "hint: ob validate <obi> lists the findings"
            } else {
                "ERR_UNSUPPORTED_VERSION"
            }));
        }
    }
}

#[test]
fn drafts_warn_once_and_report_unreadable_entries_or_collections() {
    let bad =
        r#"{"openbindings":"0.2.0","name":"é","operations":{},"schemas":{"bad":3,"ok":false}}"#;
    let (out, err) = run(&["schema", "list", "-", "-F", "json"], bad, 0);
    assert_eq!(
        err,
        "warning: <stdin> is non-conformant (OBI-02, OBI-10); ob validate <obi> lists the findings\n"
    );
    let report = parse(&out);
    let loc = &report["schemas"][0]["location"];
    assert_eq!(report["schemas"][0]["unreadable"], true);
    assert_eq!(loc["pointer"], "/schemas/bad");
    assert_eq!(loc["offset"], bad.find('3').unwrap());
    assert_eq!(
        loc["column"],
        bad[..bad.find('3').unwrap()].chars().count() + 1
    );
    assert_eq!(report["schemas"][1], json!({"key":"ok","references":[]}));
    let (out, _) = run(&["schema", "show", "-", "bad"], bad, 0);
    assert!(out.contains("unreadable: <stdin>:1:"));
    let (out, _) = run(&["schema", "show", "-", "bad", "-F", "json"], bad, 0);
    assert_eq!(out, "3\n");
    let (out, _) = run(
        &["schema", "list", "-", "-F", "json"],
        r#"{"schemas":false}"#,
        0,
    );
    assert_eq!(parse(&out)["schemas"]["location"]["pointer"], "/schemas");
}

#[test]
fn name_errors_no_stdin_ambiguity_and_edit_urls() {
    for args in [
        vec!["schema", "show", "-", "Problm"],
        vec!["schema", "remove", "-", "Problm"],
        vec!["schema", "rename", "-", "Problm", "P"],
    ] {
        let (out, err) = run(&args, TASKS, 2);
        assert!(out.is_empty());
        // Review rv-schema m7: as validate and the draft (J3) suggest a key.
        assert!(err.ends_with("\nhint: did you mean Problem?\n"), "{err}");
    }
    for new in ["bad/key", "-bad", "Task"] {
        let args = ["schema", "rename", "-", "Problem", "--", new];
        let (out, err) = run(&args, TASKS, 3);
        assert!(
            out.is_empty()
                && (err == "error: Task already names another schema; nothing was written\n"
                    || err.contains("breaks the name grammar (OBI-04); nothing was written")),
            "{err}"
        );
    }
    for mut args in [
        vec!["schema", "rename", "-", "Task", "Another"],
        vec!["schema", "remove", "-", "Task"],
        vec!["schema", "bundle", "-"],
    ] {
        args.extend(["-F", "json"]);
        assert!(run(&args, "", 2).0.is_empty());
        args.truncate(args.len() - 2);
        args[2] = "https://127.0.0.1/test";
        assert!(
            run(&args, "", 2)
                .1
                .starts_with("error: the document to change must be a path or -\nhint: ob schema ")
        );
    }
    assert!(
        run(
            &["schema", "bundle", "-", "https://not-referenced.test/s"],
            TASKS,
            2
        )
        .1
        .contains("not an external schema")
    );
}

#[test]
fn checked_draft_edits_and_same_spelling_inside_an_identified_resource() {
    // A draft that declares a version is edited under the guard, here one
    // that breaks OBI-02 with a field the specification does not define.
    let draft = r##"{"openbindings":"0.2.0","owner":1,"operations":{},"schemas":{"Old":true,"Other":{"$id":"https://test.example/other","$ref":"#/schemas/Old"}}}"##;
    let (out, err) = run(&["schema", "rename", "-", "Old", "New"], draft, 0);
    assert_eq!(out, draft.replace("\"Old\":true", "\"New\":true"));
    assert_eq!(err, "renamed schema Old to New; updated 0 references\n");
    let (out, _) = run(
        &["schema", "remove", "-", "Old", "--dry-run", "-F", "json"],
        draft,
        0,
    );
    assert_eq!(parse(&out)["removed"], json!(["Old"]));
    assert_eq!(
        parse(&out)["patch"],
        json!([{"op":"remove","path":"/schemas/Old"}])
    );
    // One that declares no version is not an OBI, so no edit touches it
    // (e2e2-newcomer).
    let undeclared = draft.replace(r#""openbindings":"0.2.0","#, "");
    for args in [
        vec!["schema", "rename", "-", "Old", "New"],
        vec!["schema", "remove", "-", "Old", "--dry-run"],
        vec!["schema", "bundle", "-"],
    ] {
        let (out, err) = run(&args, &undeclared, 3);
        assert_eq!(out, "");
        assert_eq!(
            err,
            "error: <stdin> declares no OpenBindings version (OBI-03), so nothing was written (ERR_DOCUMENT_NON_CONFORMANT)\nhint: an OBI declares its version, such as \"openbindings\": \"0.2.0\"; ob init <file> writes a new one\n"
        );
    }
}

#[test]
fn unsupported_transport_and_userinfo_are_rejected_before_acquisition() {
    for (uri, shown) in [
        ("file:///abs/schema", "file:///abs/schema"),
        ("urn:id:example", "urn:id:example"),
        (
            "https://user:private-value@localhost/x",
            "https://localhost/x",
        ),
    ] {
        let s = json!({"openbindings":"0.2.0","operations":{},"schemas":{"x":{"$ref":uri}}})
            .to_string();
        let (out, err) = run(&["schema", "bundle", "-"], &s, 2);
        assert!(out.is_empty() && !err.contains("private-value"));
        assert_eq!(
            err,
            format!(
                "error: cannot fetch {shown}: ob fetches only http and https URLs without credentials\n"
            )
        );
    }
}

/// Review rv-schema m1. The draft: a refusal "names the URI and the reason".
/// A document can hold several external schemas; an unfetchable one must be
/// named, and the hint names the rest, which bundle without it.
#[test]
fn review_an_unfetchable_scheme_names_the_uri() {
    let doc =
        r#"{"openbindings":"0.2.0","operations":{"get":{"output":{"$ref":"urn:example:thing"}}}}"#;
    let (out, err) = run(&["schema", "bundle", "-"], doc, 2);
    assert!(out.is_empty());
    assert_eq!(
        err,
        "error: cannot fetch urn:example:thing: ob fetches only http and https URLs without credentials\n"
    );
    let doc = r#"{"openbindings":"0.2.0","operations":{"get":{"output":{"anyOf":[
        {"$ref":"urn:example:thing"},{"$ref":"http://127.0.0.1:9/it's.json"}]}}}}"#;
    let (_, err) = run(&["schema", "bundle", "-"], doc, 2);
    assert!(
        err.ends_with(
            "\nhint: ob schema bundle - 'http://127.0.0.1:9/it'\\''s.json' bundles the others without it\n"
        ),
        "{err}"
    );
}

/// Review rv-schema m4. ob's tables mark an empty cell with "-" (draft J2,
/// J3, J15, J27), and show views write none (J3, STYLE S9). An empty list is
/// its header row alone (STYLE S8).
#[test]
fn review_an_unreferenced_schema_uses_the_tables_empty_marker() {
    let doc = r#"{"openbindings":"0.2.0","operations":{},"schemas":{"A":true}}"#;
    let (out, _) = run(&["schema", "list", "-"], doc, 0);
    assert_eq!(out, "KEY   REFERENCED AT\nA     -\n");
    let (out, _) = run(&["schema", "show", "-", "A"], doc, 0);
    assert_eq!(out, "A\n\nReferenced at   none\n\ntrue\n");
    let empty = r#"{"openbindings":"0.2.0","operations":{}}"#;
    let (out, _) = run(&["schema", "list", "-"], empty, 0);
    assert_eq!(out, "KEY   REFERENCED AT\n");
}

#[test]
fn each_schema_command_has_its_own_help_and_the_group_runs_without_input() {
    for name in ["list", "show", "rename", "remove", "bundle"] {
        let long = run(&["schema", name, "--help"], "", 0).0;
        assert_eq!(run(&["help", "schema", name], "", 0).0, long);
        assert!(long.contains(&format!("Usage: ob schema {name}")));
        assert!(!long.contains("COMMAND SURFACE ONLY"));
        assert!(long.contains("Exit status:"));
        assert!(run(&["schema", name, "-h"], "", 0).0.len() < long.len());
    }
    assert_eq!(
        run(&["schema"], "", 0).0,
        run(&["schema", "--help"], "", 0).0
    );
}

/// The four versioned report schemas are checked by the same 2020-12 evaluator
/// that an OpenBindings application can use, with no remote resource loading.
#[test]
fn structured_reports_satisfy_their_published_schema() {
    const BASE: &str = "https://reports.test/v1/";
    let schemas = [
        (
            "schema-common.json",
            include_str!("../schemas/reports/v1/schema-common.json"),
        ),
        (
            "schema-list.json",
            include_str!("../schemas/reports/v1/schema-list.json"),
        ),
        (
            "schema-rename.json",
            include_str!("../schemas/reports/v1/schema-rename.json"),
        ),
        (
            "schema-remove.json",
            include_str!("../schemas/reports/v1/schema-remove.json"),
        ),
        (
            "schema-bundle.json",
            include_str!("../schemas/reports/v1/schema-bundle.json"),
        ),
    ];
    let set = ExternalSchemas::new(schemas.map(|(file, src)| ExternalSchema {
        uri: format!("{BASE}{file}"),
        document: JsonValue::parse(src).unwrap(),
    }))
    .unwrap();
    for (verb, tail, input) in [
        ("list", vec![], TASKS),
        ("list", vec![], r#"{"schemas":[]}"#),
        ("list", vec![], r#"{"schemas":{"broken":3}}"#),
        ("rename", vec!["Task", "Item", "--dry-run"], TASKS),
        (
            "remove",
            vec!["unused", "--dry-run"],
            r#"{"openbindings":"0.2.0","schemas":{"unused":true}}"#,
        ),
        ("bundle", vec!["--dry-run"], TASKS),
    ] {
        let args = [vec!["schema", verb, "-"], tail, vec!["-F", "json"]].concat();
        let report = JsonValue::parse(run(&args, input, 0).0).unwrap();
        let validator = set
            .prepare(
                &format!("{BASE}schema-{verb}.json"),
                &DefaultEvaluator::new(),
            )
            .unwrap();
        assert!(
            matches!(validator.evaluate(&report), ValueOutcome::Satisfies),
            "{verb}: {}",
            report.text()
        );
        assert!(matches!(
            validator.evaluate(&JsonValue::parse("{}").unwrap()),
            ValueOutcome::Fails { .. }
        ));
    }
}

#[test]
fn explicit_reference_to_a_packaged_schema_is_external_until_embedded() {
    let uri = "https://json-schema.org/draft/2020-12/meta/validation";
    let source = json!({"openbindings":"0.2.0","operations":{"op":{"input":{"$ref":format!("{uri}#/$defs/nonNegativeInteger")}}}});
    let (out, _) = run(
        &["schema", "list", "-", "-F", "json"],
        &source.to_string(),
        0,
    );
    assert_eq!(parse(&out)["external"][0]["uri"], uri);
}

#[cfg(unix)]
#[test]
fn edits_preserve_file_mode_and_replace_the_target_of_a_symlink() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let dir = dir();
    let path = dir.path().join("actual");
    fs::write(&path, TASKS).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
    symlink("actual", dir.path().join("link")).unwrap();
    output(
        ob(
            dir.path(),
            &["schema", "rename", "link", "Problem", "Error"],
            "",
        ),
        0,
    );
    assert!(dir.path().join("link").is_symlink());
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o640
    );
    assert_eq!(
        fs::read_to_string(path).unwrap(),
        TASKS.replace("Problem", "Error")
    );
}

mod http {
    use super::*;
    use std::{
        io::{BufRead, BufReader},
        net::TcpListener,
        sync::{
            Arc, Mutex,
            atomic::{AtomicBool, Ordering},
            mpsc::{Receiver, channel},
        },
        thread::{self, JoinHandle},
        time::Duration,
    };

    struct Server {
        url: String,
        requests: Receiver<String>,
        handle: JoinHandle<()>,
    }
    impl Server {
        fn new(
            f: impl Fn(&str, &str) -> (u16, String, String) + Send + 'static,
            count: usize,
        ) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}", listener.local_addr().unwrap());
            let base = url.clone();
            let (tx, requests) = channel();
            let handle = thread::spawn(move || {
                listener.set_nonblocking(true).unwrap();
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
                for _ in 0..count {
                    let (mut sock, _) = loop {
                        match listener.accept() {
                            Ok(conn) => break conn,
                            Err(e)
                                if e.kind() == std::io::ErrorKind::WouldBlock
                                    && std::time::Instant::now() < deadline =>
                            {
                                thread::sleep(std::time::Duration::from_millis(10))
                            }
                            Err(e) => panic!("missing HTTP request: {e}"),
                        }
                    };
                    // An accepted socket inherits the listener's nonblocking
                    // mode on BSD and macOS; read the request blocking.
                    sock.set_nonblocking(false).unwrap();
                    sock.set_read_timeout(Some(std::time::Duration::from_secs(5)))
                        .unwrap();
                    let mut r = BufReader::new(&sock);
                    let mut request = String::new();
                    r.read_line(&mut request).unwrap();
                    let path = request.split_whitespace().nth(1).unwrap().to_string();
                    loop {
                        let mut header = String::new();
                        if r.read_line(&mut header).unwrap() == 0 || header == "\r\n" {
                            break;
                        }
                        assert!(!header.to_ascii_lowercase().starts_with("authorization:"));
                    }
                    tx.send(path.clone()).unwrap();
                    let (status, extra, body) = f(&base, &path);
                    write!(sock,"HTTP/1.1 {status} response\r\nConnection: close\r\nContent-Length: {}\r\n{extra}\r\n{body}",body.len()).unwrap();
                }
            });
            Self {
                url,
                requests,
                handle,
            }
        }
        fn finish(self, expected: &[&str]) {
            self.handle.join().unwrap();
            assert_eq!(self.requests.into_iter().collect::<Vec<_>>(), expected);
        }
    }

    /// A loopback server that answers any number of requests until dropped and
    /// records their paths. A handler that returns `None` holds the connection
    /// open without answering.
    struct Open {
        url: String,
        paths: Arc<Mutex<Vec<String>>>,
        stop: Arc<AtomicBool>,
    }

    impl Open {
        fn new(f: impl Fn(&str) -> Option<(u16, String, String)> + Send + Sync + 'static) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            listener.set_nonblocking(true).unwrap();
            let url = format!("http://{}", listener.local_addr().unwrap());
            let paths = Arc::new(Mutex::new(Vec::new()));
            let stop = Arc::new(AtomicBool::new(false));
            let f = Arc::new(f);
            let (p, s) = (paths.clone(), stop.clone());
            thread::spawn(move || {
                while !s.load(Ordering::SeqCst) {
                    let Ok((sock, _)) = listener.accept() else {
                        thread::sleep(Duration::from_millis(10));
                        continue;
                    };
                    let (p, s, f) = (p.clone(), s.clone(), f.clone());
                    thread::spawn(move || {
                        sock.set_nonblocking(false).unwrap();
                        let mut r = BufReader::new(&sock);
                        let mut line = String::new();
                        if r.read_line(&mut line).is_err() {
                            return;
                        }
                        let path = line.split_whitespace().nth(1).unwrap_or("").to_string();
                        loop {
                            let mut h = String::new();
                            if r.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" {
                                break;
                            }
                        }
                        p.lock().unwrap().push(path.clone());
                        match f(&path) {
                            Some((status, extra, body)) => {
                                let mut sock = &sock;
                                let _ = write!(
                                    sock,
                                    "HTTP/1.1 {status} x\r\nConnection: close\r\nContent-Length: {}\r\n{extra}\r\n{body}",
                                    body.len()
                                );
                            }
                            None => {
                                while !s.load(Ordering::SeqCst) {
                                    thread::sleep(Duration::from_millis(50));
                                }
                            }
                        }
                    });
                }
            });
            Self { url, paths, stop }
        }
        fn paths(&self) -> Vec<String> {
            self.paths.lock().unwrap().clone()
        }
    }

    impl Drop for Open {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
        }
    }

    /// Review rv-schema M2. A server that accepts and never answers must not
    /// hang ob: every retrieval has a deadline, and its expiry exits 2. The
    /// external schema, a direct document URL and an origin wait together.
    #[test]
    #[ignore = "requires a loopback listener; waits for the fetch deadline"]
    fn review_a_server_that_never_answers_ends_the_bundle_with_exit_2() {
        let server = Open::new(|_| None);
        let dir = dir();
        let slow = format!("{}/slow.json", server.url);
        let doc = json!({"openbindings":"0.2.0","operations":{"get":{"output":{"$ref":slow}}}});
        fs::write(dir.path().join("d.obi.json"), doc.to_string()).unwrap();
        let commands = [
            (vec!["schema", "bundle", "d.obi.json"], slow.clone()),
            (vec!["schema", "list", slow.as_str()], slow.clone()),
            (
                vec!["schema", "list", server.url.as_str()],
                server.url.clone(),
            ),
        ];
        let children: Vec<_> = commands
            .iter()
            .map(|(args, _)| {
                Command::new(env!("CARGO_BIN_EXE_ob"))
                    .current_dir(dir.path())
                    .args(args)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::piped())
                    .spawn()
                    .unwrap()
            })
            .collect();
        let deadline = std::time::Instant::now() + Duration::from_secs(120);
        for (mut child, (args, uri)) in children.into_iter().zip(&commands) {
            let status = loop {
                if let Some(status) = child.try_wait().unwrap() {
                    break status;
                }
                if std::time::Instant::now() > deadline {
                    child.kill().unwrap();
                    panic!("ob {args:?} was still waiting after 120 s");
                }
                thread::sleep(Duration::from_millis(200));
            };
            let err = std::io::read_to_string(child.stderr.take().unwrap()).unwrap();
            assert_eq!(status.code(), Some(2), "{args:?}: {err}");
            assert_eq!(err, format!("error: {uri} timed out\n"), "{args:?}");
        }
        assert_eq!(
            fs::read_to_string(dir.path().join("d.obi.json")).unwrap(),
            doc.to_string()
        );
    }

    /// Review rv-schema m2. At a terminal, bundle says what it fetches, on
    /// standard error without a prefix (R7); a pipe gets no progress lines.
    #[cfg(unix)]
    #[test]
    #[ignore = "requires a loopback listener and python3 for a terminal"]
    fn review_bundle_prints_progress_lines_at_a_terminal() {
        let server = Open::new(|path| {
            Some(match path {
                "/a.json" => (200, String::new(), r#"{"$ref":"b.json?v=1"}"#.into()),
                "/b.json?v=1" => (200, String::new(), "true".into()),
                _ => (404, String::new(), String::new()),
            })
        });
        let dir = dir();
        let doc = json!({"openbindings":"0.2.0","operations":{"get":{"output":{"$ref":format!("{}/a.json", server.url)}}}});
        fs::write(dir.path().join("d.obi.json"), doc.to_string()).unwrap();
        let args = ["schema", "bundle", "d.obi.json", "--dry-run"];
        let (_, err) = output(ob(dir.path(), &args, ""), 0);
        assert_eq!(err, "");
        let terminal = Command::new("python3")
            .current_dir(dir.path())
            .args([
                "-c",
                "import pty, sys; sys.exit(pty.spawn(sys.argv[1:]) >> 8)",
                env!("CARGO_BIN_EXE_ob"),
            ])
            .args(args)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert_eq!(terminal.status.code(), Some(0));
        let shown = String::from_utf8(terminal.stdout).unwrap();
        assert!(
            shown.starts_with(&format!(
                "fetching {0}/a.json\r\nfetching {0}/b.json\r\n--- d.obi.json\r\n",
                server.url
            )),
            "{shown}"
        );
    }

    /// Review rv-schema m5. A patch value in a JSON report is indented with
    /// the report, so the report reads as one JSON document rather than a
    /// pasted fragment; every token stays exact.
    #[test]
    #[ignore = "requires a loopback listener"]
    fn review_bundle_report_patch_values_follow_the_report_indentation() {
        let server = Open::new(|_| {
            Some((
                200,
                String::new(),
                "{\n  \"type\": \"string\",\n  \"maximum\": 1.50\n}".into(),
            ))
        });
        let doc = json!({"openbindings":"0.2.0","operations":{"get":{"output":{"$ref":format!("{}/date.json", server.url)}}}});
        let (out, _) = run(
            &["schema", "bundle", "-", "--dry-run", "-F", "json"],
            &doc.to_string(),
            0,
        );
        assert_eq!(parse(&out)["patch"][1]["value"]["type"], "string");
        assert!(
            out.contains(&format!(
                "      \"value\": {{\n        \"$id\": \"{}/date.json\",\n        \"type\": \"string\",\n        \"maximum\": 1.50\n      }}\n",
                server.url
            )),
            "{out}"
        );
    }

    /// Review rv-schema M1. RFC 3986 §5.1.3, to which JSON Schema 2020-12
    /// §9.1.1 defers: after a redirect, a schema without an absolute $id has
    /// the URI that served it as its base. Its relative references resolve
    /// there; bundling must not resolve them against the requested alias.
    #[test]
    #[ignore = "requires a loopback listener"]
    fn review_relative_references_in_a_redirected_schema_keep_the_served_base() {
        let server = Open::new(|path| {
            Some(match path {
                "/moved/x.json" => (301, "Location: /v2/x.json\r\n".into(), String::new()),
                "/v2/x.json" => (
                    200,
                    String::new(),
                    r#"{"type":"object","properties":{"n":{"$ref":"y.json"}}}"#.into(),
                ),
                "/v2/y.json" => (200, String::new(), r#"{"type":"integer"}"#.into()),
                "/moved/y.json" => (200, String::new(), r#"{"type":"string"}"#.into()),
                _ => (404, String::new(), String::new()),
            })
        });
        let dir = dir();
        let doc = json!({"openbindings":"0.2.0","operations":{"get":{"output":{"$ref":format!("{}/moved/x.json", server.url)}}}});
        fs::write(dir.path().join("d.obi.json"), doc.to_string()).unwrap();
        let (out, err) = output(ob(dir.path(), &["schema", "bundle", "d.obi.json"], ""), 0);
        assert!(out.is_empty());
        assert_eq!(
            err,
            format!(
                "embedded {0}/moved/x.json as schemas/x (served from {0}/v2/x.json, as schemas/x-2), \
                 {0}/v2/y.json as schemas/y\n",
                server.url
            )
        );
        assert!(
            !server.paths().contains(&"/moved/y.json".to_string()),
            "y.json was resolved against the requested alias, not the served URI: {:?}",
            server.paths()
        );
        for (value, status) in [(r#"{"n":7}"#, 0), (r#"{"n":"seven"}"#, 1)] {
            let args = [
                "validate",
                "d.obi.json",
                "--operation",
                "get",
                "--output",
                value,
            ];
            output(ob(dir.path(), &args, ""), status);
        }
    }

    #[test]
    #[ignore = "requires a loopback listener"]
    fn j18_bundle_over_http_dry_run_apply_then_rename_and_validate() {
        let server = Server::new(
            |base, path| {
                assert_eq!(path, "/common/date.json");
                (
                    200,
                    String::new(),
                    DATE_SCHEMA.replace(DATE, &format!("{base}/common/date.json")),
                )
            },
            2,
        );
        let uri = format!("{}/common/date.json", server.url);
        let dir = dir();
        let original=TASKS.replace("\"done\": { \"type\": \"boolean\" }",&format!("\"done\": {{ \"type\": \"boolean\" }},\n        \"dueDate\": {{ \"$ref\": \"{uri}\" }}"));
        let path = dir.path().join("tasks.obi.json");
        fs::write(&path, &original).unwrap();
        let cli = |args: &[&str]| output(ob(dir.path(), args, ""), 0);
        let (patch, err) = cli(&[
            "schema",
            "bundle",
            "tasks.obi.json",
            "--dry-run",
            "-F",
            "json",
        ]);
        assert!(err.is_empty());
        assert_eq!(parse(&patch)["added"], json!(["date"]));
        assert_eq!(parse(&patch)["patch"][0]["value"]["$id"], uri);
        assert_eq!(fs::read_to_string(&path).unwrap(), original);
        assert_eq!(
            cli(&["schema", "bundle", "tasks.obi.json"]),
            ("".into(), format!("embedded {uri} as schemas/date\n"))
        );
        assert_eq!(
            cli(&["schema", "show", "tasks.obi.json", "date", "-F", "json"]).0,
            DATE_SCHEMA.replace(DATE, &uri)
        );
        assert_eq!(
            cli(&["schema", "rename", "tasks.obi.json", "date", "DateOnly"]).1,
            "renamed schema date to DateOnly; updated 0 references\n"
        );
        assert!(
            parse(&fs::read_to_string(path).unwrap())["schemas"]["Task"]["properties"]["dueDate"]["$ref"]
                == uri
        );
        let args = [
            "validate",
            "tasks.obi.json",
            "--operation",
            "listTasks",
            "--output",
            r#"[{"id":"t_1","title":"Plan","dueDate":"2026-11-02"}]"#,
        ];
        assert_eq!(
            cli(&args),
            ("listTasks\n  output 1   satisfies\n".into(), String::new())
        );
        server.finish(&["/common/date.json", "/common/date.json"]);
    }

    #[test]
    #[ignore = "requires a loopback listener"]
    fn direct_document_urls_redirect_and_origins_use_well_known() {
        let server = Server::new(
            |_, path| match path {
                "/go" => (302, "Location: /obi\r\n".into(), String::new()),
                "/obi" => (200, String::new(), TASKS.into()),
                "/.well-known/openbindings" => (404, String::new(), String::new()),
                "/absent" => (404, String::new(), String::new()),
                _ => panic!("unexpected path"),
            },
            4,
        );
        assert_eq!(
            run(
                &["schema", "show", &format!("{}/go", server.url), "Problem"],
                "",
                0
            )
            .0,
            include_str!("fixtures/schema/j3-show.txt")
        );
        assert!(
            run(&["schema", "list", &server.url], "", 1)
                .1
                .contains("no OBI is published")
        );
        // R1: a URL other than an origin that answers 404 is not found,
        // like a missing file (exit 2).
        assert_eq!(
            run(
                &["schema", "list", &format!("{}/absent", server.url)],
                "",
                2
            )
            .1,
            format!("error: {}/absent does not exist\n", server.url)
        );
        server.finish(&["/go", "/obi", "/.well-known/openbindings", "/absent"]);
    }

    #[test]
    #[ignore = "requires a loopback listener"]
    fn transitive_auth_refusal_and_mismatched_id_leave_file_untouched() {
        let server = Server::new(
            |_, path| match path {
                "/a" => (200, String::new(), r#"{"$ref":"../private"}"#.into()),
                "/private" => (403, String::new(), "SECRET should not be printed".into()),
                "/wrong" => (
                    200,
                    String::new(),
                    r#"{"$id":"https://other.test/SECRET"}"#.into(),
                ),
                _ => panic!("unexpected path"),
            },
            3,
        );
        let dir = dir();
        let path = dir.path().join("obi");
        for (remote, code) in [("a", 2), ("wrong", 3)] {
            let src=json!({"openbindings":"0.2.0","operations":{"read":{"input":{"$ref":format!("{}/{remote}",server.url)}}}}).to_string();
            fs::write(&path, &src).unwrap();
            let (out, err) = output(ob(dir.path(), &["schema", "bundle", "obi"], ""), code);
            assert!(out.is_empty() && !err.contains("SECRET"));
            if code == 2 {
                assert!(err.contains("403") && err.contains("hint:"));
            }
            assert_eq!(fs::read_to_string(&path).unwrap(), src);
        }
        server.finish(&["/a", "/private", "/wrong"]);
    }
}

#[test]
fn list_keeps_authored_string_tokens_in_keys_and_identifiers() {
    let doc = r#"{"openbindings":"0.2.0","operations":{},"schemas":{"\u0041":{"$id":"https:\/\/test\/\u0061"},"\u0042":1}}"#;
    let (report, _) = run(&["schema", "list", "-", "-F", "json"], doc, 0);
    for token in [
        r#""key": "\u0041""#,
        r#""id": "https:\/\/test\/\u0061""#,
        r#""key": "\u0042""#,
    ] {
        assert!(report.contains(token), "{token}");
    }
}

#[test]
fn a_missing_fragment_still_addresses_its_resource() {
    let src = r##"{"openbindings":"0.2.0","operations":{"o":{"input":{"$ref":"https://json-schema.org/draft/2020-12/schema#absent"}}},"schemas":{
        "Container":{"$id":"https://test/base","$defs":{"child":{"$id":"nested"}}},
        "Caller":{"$id":"https://test/layer/caller","$ref":"../nested#bad"}}}"##;
    let report = parse(&run(&["schema", "list", "-", "-F", "json"], src, 0).0);
    assert_eq!(
        report["external"][0]["uri"],
        "https://json-schema.org/draft/2020-12/schema"
    );
    // The fragment identifies no schema inside Container. Removing Container
    // would nevertheless externalize the resource addressed by Caller.
    assert_eq!(report["schemas"][0]["references"], json!([]));
    let (out, err) = run(&["schema", "remove", "-", "Container"], src, 3);
    assert!(out.is_empty() && err.contains("at /schemas/Caller/$ref"));
}

#[cfg(unix)]
#[test]
fn interrupting_bundle_returns_the_shells_cancelled_status_and_no_document() {
    use std::os::unix::process::ExitStatusExt;
    let mut child = Command::new(env!("CARGO_BIN_EXE_ob"))
        .args(["schema", "bundle", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin
        .write_all(br#"{"openbindings":"0.2.0","operations":{"pending":"#)
        .unwrap();
    assert!(
        Command::new("kill")
            .args(["-INT", &child.id().to_string()])
            .status()
            .unwrap()
            .success()
    );
    drop(stdin);
    let r = child.wait_with_output().unwrap();
    assert_eq!(
        r.status
            .code()
            .or_else(|| r.status.signal().map(|s| 128 + s)),
        Some(130)
    );
    assert!(r.stdout.is_empty());
}

// Round two (STYLE S3, S4): schema remove refuses in the shape every remove
// uses, and rename words a taken key as the other renames do.
#[test]
fn schema_remove_and_rename_refusals_read_as_the_other_parts_do() {
    let (out, err) = run(&["schema", "remove", "-", "Problem"], TASKS, 3);
    assert!(out.is_empty());
    assert_eq!(
        err,
        "error: schema Problem is still named by 3 references, so nothing was written\n  \"#/schemas/Problem\" (at /operations/createTask/output/anyOf/1/$ref)\n  \"#/schemas/Problem\" (at /operations/listTasks/output/anyOf/1/$ref)\n  \"#/schemas/Problem\" (at /operations/completeTask/output/anyOf/1/$ref)\nhint: change those references in your editor or with ob patch before removing the schema\n"
    );
    let (_, err) = run(&["schema", "rename", "-", "Problem", "Task"], TASKS, 3);
    assert_eq!(
        err,
        "error: Task already names another schema; nothing was written\n"
    );
}

// Round two (STYLE S9): schema show prints the schema as every show view
// prints a JSON value, whatever its stored layout; -F json keeps the bytes.
#[test]
fn schema_show_prints_a_schema_as_show_views_print_values() {
    let doc = r#"{"openbindings":"0.2.0","operations":{},"schemas":{"Id":{ "type" : "string" },"Note":{"type":"object","properties":{"text":{"type":"string"},"author":{"type":"string"}},"required":["text"]}}}"#;
    let (out, _) = run(&["schema", "show", "-", "Id"], doc, 0);
    assert_eq!(out, "Id\n\nReferenced at   none\n\n{\"type\":\"string\"}\n");
    let (out, _) = run(&["schema", "show", "-", "Note"], doc, 0);
    assert_eq!(
        out,
        "Note\n\nReferenced at   none\n\n{\n  \"type\": \"object\",\n  \"properties\": {\n    \"text\": { \"type\": \"string\" },\n    \"author\": { \"type\": \"string\" }\n  },\n  \"required\": [\"text\"]\n}\n"
    );
    let (out, _) = run(&["schema", "show", "-", "Id", "-F", "json"], doc, 0);
    assert_eq!(out, "{ \"type\" : \"string\" }\n");
}

// Round four (e2e3-dogfood F7): a schema argument takes the reference ob
// prints for a schema, #/schemas/<key>, percent and pointer escapes
// decoded; a reference into a schema names no schema.
#[test]
fn a_schema_argument_takes_the_reference_to_the_schema() {
    let (by_key, _) = run(&["schema", "show", "-", "Problem"], TASKS, 0);
    let (by_reference, err) = run(&["schema", "show", "-", "#/schemas/Problem"], TASKS, 0);
    assert_eq!(by_reference, by_key);
    assert!(err.is_empty(), "{err}");
    let escaped =
        r#"{"openbindings":"0.2.0","operations":{},"schemas":{"a/b c":{"type":"string"}}}"#;
    let (out, _) = run(
        &["schema", "show", "-", "#/schemas/a~1b%20c", "-F", "json"],
        escaped,
        0,
    );
    assert_eq!(out, "{\"type\":\"string\"}\n");
    let (out, _) = run(
        &[
            "schema",
            "remove",
            "-",
            "#/schemas/a~1b%20c",
            "--dry-run",
            "-F",
            "json",
        ],
        escaped,
        0,
    );
    assert_eq!(parse(&out)["removed"], json!(["a/b c"]));
    let (_, err) = run(
        &["schema", "show", "-", "#/schemas/Problem/properties"],
        TASKS,
        2,
    );
    assert!(
        err.starts_with("error: no schema named \"#/schemas/Problem/properties\" in <stdin>"),
        "{err}"
    );
}

/// Round five (e2e5-ci F1): a conformant document whose schemas pass ob's
/// limit on schema nodes reads in ob's words, with the limit, that the
/// document is not at fault and what still works, never the SDK's API
/// names or a limit the user "configured"; the reason and detail codes
/// stay. Each listing fails with nothing on standard output (STYLE S1).
#[test]
fn schemas_past_a_limit_say_so_in_obs_words() {
    let properties: Vec<String> = (0..100_001).map(|n| format!("\"p{n}\":{{}}")).collect();
    let doc = format!(
        r##"{{"openbindings":"0.2.0","operations":{{"get":{{"output":{{"$ref":"#/schemas/S"}}}}}},"schemas":{{"S":{{"properties":{{{}}}}}}}}}"##,
        properties.join(",")
    );
    let dir = dir();
    fs::write(dir.path().join("wide.obi.json"), &doc).unwrap();
    let run = |args: &[&str], status| output(ob(dir.path(), args, ""), status);
    let reached = "the document holds more than 100,000 schemas and subschemas, ob's fixed limit";
    let after = "the document is not at fault, and ob validate still checks its conformance";
    run(&["validate", "wide.obi.json"], 0);
    let (out, err) = run(
        &[
            "validate",
            "wide.obi.json",
            "--operation",
            "get",
            "--output",
            "{}",
        ],
        4,
    );
    assert_eq!(
        out,
        format!(
            "get\n  output 1   no-verdict (limit-exceeded, schema-nodes): {reached}, so ob cannot check the value; {after}\n"
        )
    );
    assert_eq!(err, "");
    let (out, _) = run(
        &[
            "validate",
            "wide.obi.json",
            "--operation",
            "get",
            "--output",
            "{}",
            "-F",
            "json",
        ],
        4,
    );
    let result = &parse(&out)["documents"][0]["results"][0];
    assert_eq!(
        (&result["reason"], &result["code"]),
        (&json!("limit-exceeded"), &json!("schema-nodes"))
    );
    assert!(
        !result["message"]
            .as_str()
            .unwrap()
            .contains("PreparationLimits")
    );
    let refused =
        format!("{reached} (schema-nodes), so ob cannot inspect every schema reference; {after}");
    for args in [
        &["schema", "list", "wide.obi.json"][..],
        &["schema", "show", "wide.obi.json", "S"],
    ] {
        assert_eq!(run(args, 2), (String::new(), format!("error: {refused}\n")));
    }
    let (_, err) = run(&["operation", "rename", "wide.obi.json", "get", "fetch"], 3);
    assert_eq!(
        err,
        format!(
            "error: {reached} (schema-nodes), so ob cannot inspect every schema reference and nothing was written; {after}\n"
        )
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("wide.obi.json")).unwrap(),
        doc
    );
}
