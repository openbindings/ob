//! Black-box regressions for the 2026-11-20 add-command ruling.
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::Path,
    process::{Command, Output, Stdio},
};
use tempfile::TempDir;

const DOC: &str =
    r#"{"openbindings":"0.2.0","operations":{"createTask":{"aliases":["tasks.create"]}}}"#;
const SAMPLE: &str = include_str!("fixtures/validate/tasks.obi.json");

struct Workspace(TempDir);

impl Workspace {
    fn new(document: &str) -> Self {
        let dir =
            tempfile::tempdir_in(Path::new(env!("CARGO_MANIFEST_DIR")).join("target")).unwrap();
        let w = Self(dir);
        w.write("doc", document);
        w
    }
    fn write(&self, name: &str, value: &str) {
        fs::write(self.0.path().join(name), value).unwrap();
    }
    fn read(&self) -> String {
        fs::read_to_string(self.0.path().join("doc")).unwrap()
    }
    fn run(&self, args: &[&str], input: &str, status: i32) -> Output {
        let mut child = Command::new(env!("CARGO_BIN_EXE_ob"))
            .args(args)
            .current_dir(self.0.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        if !input.is_empty() {
            child
                .stdin
                .take()
                .unwrap()
                .write_all(input.as_bytes())
                .unwrap();
        }
        let out = child.wait_with_output().unwrap();
        assert_eq!(out.status.code(), Some(status), "{args:?}: {}", err(&out));
        out
    }
    fn refuse(&self, args: &[&str], input: &str, code: i32, reason: &str) {
        let before = self.read();
        let out = self.run(args, input, code);
        assert!(out.stdout.is_empty(), "{args:?}: {}", stdout(&out));
        assert!(err(&out).contains(reason), "{args:?}: {}", err(&out));
        assert_eq!(self.read(), before, "{args:?}");
    }
}

fn err(o: &Output) -> &str {
    std::str::from_utf8(&o.stderr).unwrap()
}
fn stdout(o: &Output) -> &str {
    std::str::from_utf8(&o.stdout).unwrap()
}
fn json_out(o: &Output) -> Value {
    serde_json::from_slice(&o.stdout).unwrap()
}

#[test]
fn schema_add_then_show_and_validate_keeps_exact_tokens_and_gives_a_working_reference() {
    let w = Workspace::new(DOC);
    let value = r#"{"type":"number","minimum":90071992547409931234567890.00,"title":"\u0054ask"}"#;
    let added = w.run(&["schema", "add", "doc", "Task", value], "", 0);
    assert_eq!(
        err(&added),
        "added schema Task (reference: #/schemas/Task)\nhint: ob operation add doc <operation> --input '#/schemas/Task' uses it\n"
    );
    assert!(added.stdout.is_empty());
    w.run(&["schema", "add", "doc", "Result", "#/schemas/Task"], "", 0);
    let shown = w.run(&["show", "doc", "--format", "json"], "", 0);
    assert!(stdout(&shown).contains("90071992547409931234567890.00"));
    assert!(stdout(&shown).contains(r#""\u0054ask""#));
    assert_eq!(
        json_out(&shown)["schemas"]["Result"],
        json!({"$ref":"#/schemas/Task"})
    );
    assert!(stdout(&w.run(&["show", "doc"], "", 0)).contains("Task"));
    assert!(stdout(&w.run(&["validate", "doc"], "", 0)).contains("doc: conformant"));
}

#[test]
fn dependency_add_then_show_and_validate_resolves_alias_and_preserves_opaque_kinds() {
    let w = Workspace::new(DOC);
    let out = w.run(
        &[
            "dependency",
            "add",
            "doc",
            "queue",
            "--operation",
            "tasks.create",
            "--kind",
            "example.http@1",
            "--kind",
            "k,/@~",
            "--description",
            "Serve a \"task\"\nfrom the queue",
            "--yes",
        ],
        "",
        0,
    );
    assert_eq!(
        err(&out),
        "added dependency queue\nhint: ob compat <candidate> doc --dependency queue\n"
    );
    assert!(out.stdout.is_empty());
    let stored = json_out(&w.run(&["dependency", "show", "doc", "queue", "-F", "json"], "", 0));
    assert_eq!(
        stored,
        json!({"operation":"createTask","kinds":["example.http@1","k,/@~"],"description":"Serve a \"task\"\nfrom the queue"})
    );
    let overview = w.run(&["dependency", "show", "doc", "queue"], "", 0);
    assert!(stdout(&overview).contains("createTask") && stdout(&overview).contains("k,/@~"));
    assert!(stdout(&w.run(&["validate", "doc"], "", 0)).contains("doc: conformant"));
    w.run(
        &[
            "dependency",
            "add",
            "doc",
            "audit",
            "--operation",
            "createTask",
        ],
        "",
        0,
    );
    assert_eq!(
        json_out(&w.run(&["dependency", "show", "doc", "audit", "-F", "json"], "", 0)),
        json!({"operation":"createTask"})
    );
}

#[test]
fn schema_from_file_or_standard_input_accepts_one_exact_value() {
    let w = Workspace::new(DOC);
    w.write("with space.json", "  false\n");
    w.run(
        &["schema", "add", "doc", "Never", "@with space.json", "--yes"],
        "",
        0,
    );
    w.run(&["schema", "add", "doc", "Always", "-"], " \ntrue\n", 0);
    assert_eq!(
        json_out(&w.run(&["show", "doc", "-F", "json"], "", 0))["schemas"],
        json!({"Never":false,"Always":true})
    );
    w.write("multiple", "{}\nfalse");
    w.refuse(
        &["schema", "add", "doc", "A", "@multiple"],
        "",
        2,
        "is not JSON",
    );
    w.refuse(
        &["schema", "add", "doc", "A", "@missing"],
        "",
        2,
        "<schema> file missing does not exist",
    );
    w.refuse(&["schema", "add", "doc", "A", "-"], "", 2, "is not JSON");
    w.refuse(
        &["schema", "add", "doc", "A", "-"],
        "true null",
        2,
        "is not JSON",
    );
    let bad = w.run(
        &["schema", "add", "doc", "A", "-"],
        r#"{"private":not-a-public-value}"#,
        2,
    );
    assert!(!err(&bad).contains("not-a-public-value"));
}

#[test]
fn conformant_input_refuses_invalid_schemas_and_broken_references_with_locations() {
    let w = Workspace::new(DOC);
    for (schema, rule) in [
        ("null", "OBI-02"),
        (r#"{"type":42}"#, "OBI-10"),
        (
            r#"{"$schema":"https://json-schema.org/draft-07/schema#"}"#,
            "OBI-09",
        ),
        (r#"{"$ref":"relative.json"}"#, "OBI-11"),
        ("#/schemas/Missing", "OBI-12"),
        (r#"{"$dynamicAnchor":"A"}"#, "OBI-14"),
        (r#"{"const":1,"const":2}"#, "OBI-01"),
        (r#"{"const":"\ud800"}"#, "OBI-01"),
    ] {
        w.refuse(
            &[
                "schema",
                "add",
                "doc",
                "A",
                schema,
                "--dry-run",
                "-F",
                "json",
            ],
            "",
            3,
            rule,
        );
        w.refuse(&["schema", "add", "doc", "A", schema], "", 3, "/schemas/A");
    }
    w.run(
        &[
            "schema",
            "add",
            "doc",
            "Root",
            r#"{"$id":"https://example.test/thing"}"#,
        ],
        "",
        0,
    );
    w.refuse(
        &[
            "schema",
            "add",
            "doc",
            "Other",
            r#"{"$id":"https://example.test/thing"}"#,
        ],
        "",
        3,
        "OBI-13",
    );
}

#[test]
fn operation_lookup_is_required_even_on_drafts_and_suggests_close_keys() {
    let w = Workspace::new(DOC);
    for doc in [
        DOC,
        r#"{"openbindings":"0.2.0","operations":{"createTask":{}},"dependencies":{"old":{"operation":"missing"}}}"#,
    ] {
        w.write("doc", doc);
        w.refuse(
            &[
                "dependency",
                "add",
                "doc",
                "new",
                "--operation",
                "creatTask",
            ],
            "",
            2,
            "hint: did you mean createTask?",
        );
        w.refuse(
            &["dependency", "add", "doc", "new", "--operation", "other"],
            "",
            2,
            "no operation named \"other\"",
        );
    }
    w.write("doc",r#"{"openbindings":"0.2.0","operations":{"a":{"aliases":["both"]},"b":{"aliases":["both"]}}}"#);
    w.refuse(
        &["dependency", "add", "doc", "new", "--operation", "both"],
        "",
        3,
        "identifies both a and b (OBI-05)",
    );
}

#[test]
fn the_sdk_checks_the_kind_constraint_and_the_guard_keeps_the_original_bytes() {
    let w = Workspace::new(DOC);
    for kinds in [
        vec!["--kind", ""],
        vec!["--kind", "portable", "--kind", "portable"],
    ] {
        let mut args = vec![
            "dependency",
            "add",
            "doc",
            "new",
            "--operation",
            "createTask",
        ];
        args.extend(kinds);
        w.refuse(&args, "", 3, "OBI-02");
        args.extend(["--dry-run", "-F", "json"]);
        w.refuse(&args, "", 3, "/dependencies/new/kinds");
    }
}

#[test]
fn both_adds_refuse_a_different_existing_entry_and_an_identical_add_is_a_no_op() {
    let w = Workspace::new(SAMPLE);
    let cases = [
        (
            vec![
                "schema",
                "add",
                "doc",
                "A",
                r#"{"type":"number","minimum":1.00}"#,
            ],
            vec![
                "schema",
                "add",
                "doc",
                "A",
                r#"{"minimum":1e0,"type":"number"}"#,
            ],
            vec!["schema", "add", "doc", "A", "false"],
        ),
        (
            vec!["dependency", "add", "doc", "cp", "--operation", "listTasks"],
            vec![
                "dependency",
                "add",
                "doc",
                "cp",
                "--operation",
                "acme.tasks.listTasks",
            ],
            vec![
                "dependency",
                "add",
                "doc",
                "cp",
                "--operation",
                "completeTask",
            ],
        ),
    ];
    for (add, mut same, different) in cases {
        w.run(&add, "", 0);
        let before = w.read();
        same.extend(["--dry-run", "-F", "json"]);
        let out = w.run(&same, "", 0);
        assert_eq!(err(&out), "no change\n");
        assert_eq!(
            json_out(&out),
            json!({"formatVersion":1,"document":"doc","change":"no-change","applied":false,"patch":[],"added":[],"locations":[]})
        );
        w.refuse(&different, "", 3, "already names a different");
        w.run(&add, "", 0);
        assert_eq!(w.read(), before);
    }
}

#[test]
fn escaped_keys_are_refused_on_conformant_documents_and_located_in_preexisting_drafts() {
    let w = Workspace::new(DOC);
    for (group, map, values) in [
        ("schema", "schemas", vec!["true"]),
        (
            "dependency",
            "dependencies",
            vec!["--operation", "createTask"],
        ),
    ] {
        let key = "x/~ other%";
        let mut args = vec![group, "add", "doc", key];
        args.extend(values);
        let escaped = format!("/{map}/x~1~0 other%");
        w.write("doc", DOC);
        // A conformant document is refused the key in rename's words (S4).
        w.refuse(
            &args,
            "",
            3,
            "error: \"x/~ other%\" breaks the name grammar (OBI-04); nothing was written\nhint: a key starts",
        );
        w.write("doc",r#"{"openbindings":"0.2.0","operations":{"createTask":{}},"dependencies":{"old/bad":{"operation":"createTask"}},"schemas":{"Old":true}}"#);
        args.extend(["-F", "json"]);
        let out = w.run(&args, "", 0);
        assert!(err(&out).contains("warning: doc:") && err(&out).contains(&escaped));
        let report = json_out(&out);
        assert_eq!(report["patch"][0]["path"], escaped);
        assert_eq!(report["locations"][0]["pointer"], escaped);
        assert_eq!(report["added"], json!([key]));
        if group == "schema" {
            assert!(err(&out).contains("#/schemas/x~1~0%20other%25"));
        }
    }
}

#[test]
fn the_report_patch_replays_and_locations_address_the_same_bytes_as_the_preview() {
    for (group, map, value, args) in [
        (
            "schema",
            "schemas",
            json!({"type":"string"}),
            vec![r#"{"type":"string"}"#],
        ),
        (
            "dependency",
            "dependencies",
            json!({"operation":"createTask"}),
            vec!["--operation", "createTask"],
        ),
    ] {
        for doc in [DOC, SAMPLE] {
            let w = Workspace::new(doc);
            let mut cmd = vec![group, "add", "doc", "Added"];
            cmd.extend_from_slice(&args);
            let mut preview = cmd.clone();
            preview.push("--dry-run");
            let diff = w.run(&preview, "", 0);
            assert!(err(&diff).is_empty());
            assert!(stdout(&diff).starts_with("--- doc\n+++ doc\n@@ "));
            preview.extend(["--format", "json"]);
            let dry = json_out(&w.run(&preview, "", 0));
            assert_eq!(w.read(), doc);
            cmd.extend(["-F", "json"]);
            let out = w.run(&cmd, "", 0);
            let mut applied = json_out(&out);
            assert_eq!(applied["applied"], true);
            applied["applied"] = json!(false);
            assert_eq!(applied, dry);
            assert_eq!(dry["added"], json!(["Added"]));
            let pointer = format!("/{map}/Added");
            let expected_patch = if doc == DOC {
                json!([{"op":"add","path":format!("/{map}"),"value":{"Added":value}}])
            } else {
                json!([{"op":"add","path":pointer,"value":value}])
            };
            assert_eq!(dry["patch"], expected_patch);
            let loc = &dry["locations"][0];
            assert_eq!(loc["pointer"], pointer);
            let stored = w.read();
            let offset = loc["offset"].as_u64().unwrap() as usize;
            let before = &stored[..offset];
            assert_eq!(
                loc["line"],
                before.bytes().filter(|b| *b == b'\n').count() + 1
            );
            assert_eq!(
                loc["column"],
                before.rsplit('\n').next().unwrap().chars().count() + 1
            );
            assert!(stored[offset..].starts_with('{'));
            w.write("original", doc);
            w.run(&["patch", "original", "-"], &dry["patch"].to_string(), 0);
            assert_eq!(
                json_out(&w.run(&["show", "original", "-F", "json"], "", 0)),
                serde_json::from_str::<Value>(&stored).unwrap()
            );
        }
    }
}

#[test]
fn stdin_document_has_one_owner_and_filters_document_or_preview() {
    let w = Workspace::new(DOC);
    for (group, key, rest) in [
        ("schema", "X", vec!["false"]),
        (
            "dependency",
            "cp",
            vec!["--operation", "createTask", "--description", "-"],
        ),
    ] {
        let mut cmd = vec![group, "add", "-", key];
        cmd.extend(rest);
        let changed = w.run(&cmd, DOC, 0);
        assert!(err(&changed).starts_with("added "));
        let next = stdout(&changed);
        assert!(stdout(&w.run(&["validate", "-"], next, 0)).contains("<stdin>: conformant"));
        let retry = w.run(&cmd, next, 0);
        assert_eq!(stdout(&retry), next);
        assert_eq!(err(&retry), "no change\n");
        cmd.extend(["-F", "json"]);
        w.refuse(&cmd, "", 2, "-F json needs --dry-run");
        cmd.push("--dry-run");
        let report = json_out(&w.run(&cmd, DOC, 0));
        assert_eq!(report["document"], "<stdin>");
        assert_eq!(report["applied"], false);
    }
    w.refuse(
        &["schema", "add", "-", "X", "-"],
        "",
        2,
        "only one argument can read standard input (-)",
    );
    assert_eq!(w.read(), DOC);
}

#[test]
fn missing_values_do_not_prompt_scripts_and_the_parser_rejects_unrelated_flags() {
    let w = Workspace::new(DOC);
    for (group, key, flag) in [
        ("schema", "X", "<schema>"),
        ("dependency", "cp", "--operation"),
    ] {
        let mut cmd = vec![group, "add", "doc", key];
        w.refuse(&cmd, "true\ncreateTask\n", 2, flag);
        cmd.push("--yes");
        w.refuse(&cmd, "true\ncreateTask\n", 2, "required");
        w.refuse(&[group, "add", "doc"], "", 2, "add needs <");
        w.refuse(
            &[group, "add", "doc", key, "--replace"],
            "",
            2,
            "add takes no --replace option",
        );
        w.refuse(
            &[group, "add", "doc", key, "-F", "yaml"],
            "",
            2,
            "-F takes text or json, not \"yaml\"",
        );
    }
    w.refuse(
        &["dependency", "add", "doc", "cp", "--contract", "{}"],
        "",
        2,
        "takes no --contract option",
    );
}

#[test]
fn refuses_unreadable_documents_urls_malformed_maps_and_unsupported_versions() {
    let w = Workspace::new(DOC);
    for (g, map, tail) in [
        ("schema", "schemas", vec!["true"]),
        (
            "dependency",
            "dependencies",
            vec!["--operation", "createTask"],
        ),
    ] {
        let mut cmd = vec![g, "add", "absent", "key"];
        cmd.extend(tail);
        w.refuse(&cmd, "", 2, "error: absent does not exist\n");
        cmd[2] = "https://example.invalid/obi";
        w.refuse(&cmd, "", 2, "must be a path or -");
        cmd[2] = "doc";
        for bad in ["{", "[]", r#"{"a":1,"a":2}"#] {
            w.write("doc", bad);
            w.refuse(&cmd, "", 2, "cannot read");
        }
        w.write("doc", &DOC.replace("0.2.0", "0.3.0"));
        w.refuse(&cmd, "", 3, "ERR_UNSUPPORTED_VERSION");
        w.write(
            "doc",
            &json!({"openbindings":"0.2.0","operations":{"createTask":{}},(map):null}).to_string(),
        );
        w.refuse(&cmd, "", 3, &format!("{map} is not an object"));
    }
}

#[test]
fn fmt_layout_for_added_entries_and_empty_maps_preserves_other_bytes() {
    let w = Workspace::new(DOC);
    w.run(&["init", "pretty"], "", 0);
    w.run(&["schema","add","pretty","A",r#"{"type":"object","properties":{"a":{"type":"string"},"b":{"type":"number"},"c":{"type":"boolean"}}}"#],"",0);
    w.run(&["fmt", "pretty", "--check"], "", 0);
    for input in [
        r#"{"openbindings":"0.2.0","operations":{"a":{}},"schemas":{},"dependencies":{},"x-memo":"foo"}"#,
        r#"{"openbindings":"0.2.0","operations":{"a":{}},"schemas":{"B":true},"x-memo":"foo"}"#,
    ] {
        w.write("doc", input);
        w.run(&["fmt", "doc"], "", 0);
        w.run(&["schema", "add", "doc", "A", r#"{"const":2.00}"#], "", 0);
        w.run(&["dependency","add","doc","worker","--operation","a","--description","A consumption point with a long description that should cause this object to wrap."],"",0);
        w.run(&["fmt", "doc", "--check"], "", 0);
    }
    let odd = " \n{\r\n    \"openbindings\" : \"0.2.0\",\r\n    \"operations\" : {},\r\n    \"x-kept\" : [1.00, \"\\u0054\"]\r\n}\t";
    w.write("doc", odd);
    w.run(&["schema", "add", "doc", "A", "true"], "", 0);
    let stored = w.read();
    assert!(stored.starts_with(
        " \n{\r\n    \"openbindings\" : \"0.2.0\",\r\n    \"operations\" : {},\r\n    "
    ));
    assert!(stored.contains("\r\n        \"A\": true\r\n    }"));
    assert!(stored.ends_with("\"x-kept\" : [1.00, \"\\u0054\"]\r\n}\t"));
    assert!(!stored[2..].replace("\r\n", "").contains('\n'));
}

#[test]
fn help_routes_discover_both_commands_and_full_pages_match_the_manual() {
    let w = Workspace::new(DOC);
    let manual = include_str!("../docs/help/schema-and-dependency-add.md");
    let root = w.run(&["--help"], "", 0);
    for group in ["schema", "dependency"] {
        assert!(stdout(&root).contains(&format!("ob {group} add tasks.obi.json ")));
        for flag in ["--help", "-h"] {
            assert!(
                stdout(&w.run(&[group, flag], "", 0))
                    .lines()
                    .any(|line| line.trim_start().starts_with("add "))
            );
        }
        let short = w.run(&[group, "add", "-h"], "", 0);
        let long = w.run(&[group, "add", "--help"], "", 0);
        assert_eq!(
            stdout(&long),
            stdout(&w.run(&["help", group, "add"], "", 0))
        );
        assert!(manual.contains(&format!("```text\n{}```", stdout(&long))));
        assert!(long.stdout.len() > short.stdout.len());
        // The summary is the page's cut: never its Arguments (choice 42).
        assert!(!stdout(&short).contains("Arguments:"));
        assert!(stdout(&long).contains("Arguments:"));
        for result in [short, long] {
            let page = stdout(&result);
            for heading in ["Usage:", "Options:", "Examples:", "Exit status:"] {
                assert!(page.contains(heading));
            }
            assert!(!page.contains("COMMAND SURFACE ONLY"));
            assert!(result.stderr.is_empty());
        }
    }
}

/// Runs one shell command line from a help page in the workspace, with
/// `ob` standing for the binary under test.
fn run_help_line(w: &Workspace, line: &str) -> Output {
    Command::new("sh")
        .arg("-c")
        .arg(format!("ob() {{ \"$OB_UNDER_TEST\" \"$@\"; }}; {line}"))
        .env("OB_UNDER_TEST", env!("CARGO_BIN_EXE_ob"))
        .env("OB_CONFIG_DIR", w.0.path().join("config"))
        .current_dir(w.0.path())
        .output()
        .unwrap()
}

/// The root page's Start here steps and dependency add's first example
/// work on a fresh document: the operation a dependency consumes is one
/// the document declares, so the help declares it first (e2e2-provider,
/// e2e2-newcomer). The source steps need a service and are left out.
#[test]
fn start_here_and_the_dependency_example_work_on_a_fresh_document() {
    let w = Workspace::new(DOC);
    let root = w.run(&["--help"], "", 0);
    let start = stdout(&root)
        .split("Start here:\n")
        .nth(1)
        .and_then(|rest| rest.split("\n\n").next())
        .unwrap();
    let steps: Vec<&str> = start
        .lines()
        .filter(|l| l.starts_with("  ob "))
        .map(|l| l.trim().split("   ").next().unwrap())
        .filter(|c| !c.starts_with("ob source ") && !c.starts_with("ob invoke "))
        .collect();
    assert!(steps.iter().any(|c| c.starts_with("ob dependency add")));
    for step in &steps {
        let out = run_help_line(&w, step);
        assert!(out.status.success(), "{step}: {}", err(&out));
    }
    let page = stdout(&w.run(&["dependency", "add", "--help"], "", 0)).to_owned();
    let first = page
        .split("Examples:\n")
        .nth(1)
        .and_then(|rest| rest.split("\n\n").next())
        .unwrap()
        .replace("\\\n", " ");
    let lines: Vec<&str> = first
        .lines()
        .map(str::trim)
        .filter(|l| l.starts_with("ob "))
        .collect();
    assert_eq!(lines.len(), 2, "{first}");
    fs::remove_file(w.0.path().join("tasks.obi.json")).unwrap();
    w.run(&["init", "tasks.obi.json"], "", 0);
    for line in lines {
        let out = run_help_line(&w, line);
        assert!(out.status.success(), "{line}: {}", err(&out));
    }
    w.run(&["validate", "tasks.obi.json"], "", 0);
}

#[test]
fn a_schema_can_repair_an_existing_reference_or_add_a_finding_to_an_already_broken_rule() {
    let w = Workspace::new(
        r##"{"openbindings":"0.2.0","operations":{"get":{"output":{"$ref":"#/schemas/Missing"}}}}"##,
    );
    let repair = w.run(
        &["schema", "add", "doc", "Missing", r#"{"type":"string"}"#],
        "",
        0,
    );
    assert_eq!(
        err(&repair),
        "added schema Missing (reference: #/schemas/Missing)\n"
    );
    w.run(&["validate", "doc"], "", 0);
    w.write(
        "doc",
        r#"{"openbindings":"0.2.0","operations":{},"schemas":{"Old":{"type":13}}}"#,
    );
    let more = w.run(&["schema", "add", "doc", "More", r#"{"type":99}"#], "", 0);
    assert!(
        err(&more).contains("warning: doc:")
            && err(&more).contains("OBI-10")
            && err(&more).contains("/schemas/More/type")
    );
    assert!(!err(&more).contains("/schemas/Old"));
    w.refuse(
        &["schema", "add", "doc", "Broken", "#/schemas/Absent"],
        "",
        3,
        "OBI-12",
    );
}

#[test]
fn published_report_schemas_accept_previews_applied_changes_and_empty_retries() {
    use openbindings::{Document, ExternalSchema, ExternalSchemas, JsonValue, ValueOutcome};
    use openbindings_json_schema_evaluator::DefaultEvaluator;
    let w = Workspace::new(DOC);
    let schemas = Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/reports/v1");
    let base = "https://test.invalid/reports/";
    let files = [
        "parts-common.schema.json",
        "schema-add.schema.json",
        "dependency-add.schema.json",
    ];
    let resources = ExternalSchemas::new(files.map(|file| ExternalSchema {
        uri: format!("{base}{file}"),
        document: JsonValue::parse(fs::read(schemas.join(file)).unwrap()).unwrap(),
    }))
    .unwrap();
    for (group, tail) in [
        ("schema", vec!["true"]),
        ("dependency", vec!["--operation", "createTask"]),
    ] {
        let check = resources
            .prepare(
                &format!("{base}{group}-add.schema.json"),
                &DefaultEvaluator::new(),
            )
            .unwrap();
        let mut cmd = vec![group, "add", "doc", "entry", "-F", "json"];
        cmd.extend(tail);
        for is_dry in [true, false, false] {
            let mut args = cmd.clone();
            if is_dry {
                args.push("--dry-run");
            }
            let report = w.run(&args, "", 0);
            let exact = JsonValue::parse(report.stdout).unwrap();
            assert!(matches!(check.evaluate(&exact), ValueOutcome::Satisfies));
            let malformed = Document::from_json(exact).remove("/locations").unwrap();
            assert!(matches!(
                check.evaluate(malformed.value()),
                ValueOutcome::Fails { .. }
            ));
        }
    }
}

#[test]
fn both_edits_preserve_open_file_snapshots_and_existing_permissions() {
    use std::io::Read;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    let w = Workspace::new(DOC);
    let p = w.0.path().join("doc");
    #[cfg(unix)]
    fs::set_permissions(&p, fs::Permissions::from_mode(0o640)).unwrap();
    for args in [
        vec!["schema", "add", "doc", "Bool", "true"],
        vec![
            "dependency",
            "add",
            "doc",
            "Consumer",
            "--operation",
            "createTask",
        ],
    ] {
        let mut open = fs::File::open(&p).unwrap();
        let before = w.read();
        w.run(&args, "", 0);
        let mut retained = String::new();
        open.read_to_string(&mut retained).unwrap();
        assert_eq!(before, retained);
        assert_ne!(w.read(), before);
        #[cfg(unix)]
        assert_eq!(
            fs::metadata(&p).unwrap().permissions().mode() & 0o777,
            0o640
        );
    }
}

#[test]
fn safe_deep_schema_layout_preserves_exact_opaque_data() {
    let w = Workspace::new(DOC);
    let depth = 450;
    // JSON Schema const can carry any JSON value; nested arrays here are data.
    let schema = format!(
        r#"{{"const":{}1.00{}}}"#,
        "[".repeat(depth),
        "]".repeat(depth)
    );
    let out = w.run(
        &["schema", "add", "doc", "Nested", "-", "-F", "json"],
        &schema,
        0,
    );
    assert!(stdout(&out).contains(&format!("{}1.00{}", "[".repeat(depth), "]".repeat(depth))));
    w.run(&["validate", "doc"], "", 0);
    w.run(&["schema", "add", "doc", "Nested", "-"], &schema, 0);
}

#[test]
fn an_unordered_kind_constraint_retries_without_changing_order_or_losing_fields() {
    let w = Workspace::new(DOC);
    let mut cmd = vec![
        "dependency",
        "add",
        "doc",
        "cp",
        "--operation",
        "createTask",
        "--kind",
        "http",
        "--kind",
        "grpc",
    ];
    w.run(&cmd, "", 0);
    let before = w.read();
    cmd.swap(7, 9);
    assert_eq!(err(&w.run(&cmd, "", 0)), "no change\n");
    assert_eq!(w.read(), before);
    cmd[7] = "http";
    w.refuse(&cmd, "", 3, "already names a different dependency");
    cmd[7] = "grpc";
    cmd.extend(["--description", ""]);
    w.refuse(&cmd, "", 3, "already names a different dependency");
}

#[test]
fn help_examples_run_on_the_sample() {
    let w = Workspace::new(SAMPLE);
    w.write("tasks.obi.json", SAMPLE);
    w.write("assignee-schema.json", r#"{"type":"string"}"#);
    let doc = "tasks.obi.json";
    let commands = [
        (
            vec!["schema", "add", doc, "TaskId", r#"{"type":"string"}"#],
            "",
        ),
        (
            vec![
                "schema",
                "add",
                doc,
                "Assignee",
                "@assignee-schema.json",
                "--dry-run",
            ],
            "",
        ),
        (vec!["schema", "add", doc, "Result", "#/schemas/Task"], ""),
        (
            vec!["schema", "add", doc, "Never", "-", "-F", "json"],
            "false\n",
        ),
        (
            vec![
                "dependency",
                "add",
                doc,
                "queue",
                "--operation",
                "createTask",
            ],
            "",
        ),
        (
            vec![
                "dependency",
                "add",
                doc,
                "inbox",
                "--operation",
                "acme.tasks.listTasks",
                "--kind",
                "example.openapi@1",
                "--kind",
                "example.mcp@1",
                "--description",
                "Inbox view",
            ],
            "",
        ),
        (
            vec![
                "dependency",
                "add",
                doc,
                "audit",
                "--operation",
                "completeTask",
                "--dry-run",
                "-F",
                "json",
            ],
            "",
        ),
    ];
    for (args, input) in commands {
        w.run(&args, input, 0);
    }
    let shown = json_out(&w.run(&["show", doc, "-F", "json"], "", 0));
    assert_eq!(shown["schemas"]["TaskId"], json!({"type":"string"}));
    assert_eq!(shown["schemas"]["Never"], false);
    assert_eq!(shown["schemas"]["Result"], json!({"$ref":"#/schemas/Task"}));
    assert!(shown["schemas"].get("Assignee").is_none());
    assert_eq!(shown["dependencies"]["queue"]["operation"], "createTask");
    assert_eq!(shown["dependencies"]["inbox"]["operation"], "listTasks");
    assert!(shown["dependencies"].get("audit").is_none());
    w.run(&["validate", doc], "", 0);
}

#[test]
fn negative_json_with_a_signed_exponent_reaches_the_guard_in_every_option_order() {
    let w = Workspace::new(DOC);
    for args in [
        vec!["schema", "add", "doc", "A", "-1e-3", "--dry-run"],
        vec!["schema", "add", "-F", "json", "doc", "A", "-1.00E+10"],
        vec!["schema", "add", "doc", "A", "-Fjson", "-1e-3"],
        vec!["schema", "add", "doc", "A", "--dry-run", "--", "-1e-3"],
    ] {
        w.refuse(&args, "", 3, "OBI-10");
    }
    w.write(
        "doc",
        r#"{"openbindings":"0.2.0","operations":{},"schemas":{"Bad":42}}"#,
    );
    let out = w.run(&["schema", "add", "doc", "A", "-Fjson", "-1.00e-3"], "", 0);
    assert!(stdout(&out).contains("-1.00e-3"));
    assert!(err(&out).contains("warning:"));
}

#[test]
fn oversized_layout_and_overdeep_value_are_clean_refusals() {
    let w = Workspace::new(DOC);
    let depth = 4_200;
    let fits_input = format!(r#"{{"const":{}0{}}}"#, "[".repeat(depth), "]".repeat(depth));
    w.refuse(
        &["schema", "add", "doc", "Large", "-"],
        &fits_input,
        3,
        "formatted entry exceeds",
    );
    let depth = openbindings::JsonLimits::default().max_depth + 1;
    let overdeep = format!("{}0{}", "[".repeat(depth), "]".repeat(depth));
    w.refuse(
        &["schema", "add", "doc", "Large", "-"],
        &overdeep,
        2,
        "limit",
    );
}

// Round three's next-step policy (STYLE S6): an add that leaves a part
// unused gives one hint naming what uses it, and none once something does.
#[test]
fn an_add_hints_the_one_next_step_its_part_still_needs() {
    let w = Workspace::new(r#"{"openbindings":"0.2.0","operations":{}}"#);
    let hint = |args: &[&str]| {
        err(&w.run(args, "", 0))
            .lines()
            .filter(|line| line.starts_with("hint: "))
            .collect::<Vec<_>>()
            .join("\n")
    };
    // An operation nothing uses is realized by a binding, once the document
    // has a source to bind it through, or consumed by a dependency
    // (round four, e2e3-newcomer F6, e2e3-dogfood F9, e2e3-provider F9).
    assert_eq!(
        hint(&["operation", "add", "doc", "send"]),
        "hint: add a source to realize it through: ob source add doc <source-key> --kind <kind> --data <data>\n\
         hint: or consume it: ob dependency add doc <dependency-key> --operation send"
    );
    // A dependency is checked against a service that could serve it.
    assert_eq!(
        hint(&[
            "dependency",
            "add",
            "doc",
            "notifier",
            "--operation",
            "send"
        ]),
        "hint: ob compat <candidate> doc --dependency notifier"
    );
    // A schema nothing references is used by an operation's schema; once
    // one references it, or only it references itself, it needs none.
    assert_eq!(
        hint(&[
            "schema",
            "add",
            "doc",
            "Tree",
            r##"{"items":{"$ref":"#/schemas/Tree"}}"##
        ]),
        "hint: ob operation add doc <operation> --input '#/schemas/Tree' uses it"
    );
    w.write(
        "doc",
        r##"{"openbindings":"0.2.0","operations":{"o":{"input":{"$ref":"#/schemas/Q"}}},"dependencies":{"vet":{"operation":"vet.notify"}},"bindings":{"b.s":{"operation":"b","source":"s"}},"sources":{"s":{"kind":"k@1"}}}"##,
    );
    assert_eq!(hint(&["schema", "add", "doc", "Q", "{}"]), "");
    // An operation a dependency already consumes, here by an alias, needs
    // no binding, and one a binding already names needs nothing.
    assert_eq!(
        hint(&[
            "operation",
            "add",
            "doc",
            "notifyVet",
            "--alias",
            "vet.notify"
        ]),
        "hint: dependency vet consumes notifyVet, so it needs no binding unless this document serves it too"
    );
    assert_eq!(hint(&["operation", "add", "doc", "b"]), "");
    // The document's only source is the one to bind it through.
    assert_eq!(
        hint(&["operation", "add", "doc", "fresh"]),
        "hint: realize it: ob binding add doc <binding-key> --operation fresh --source s --data <data>\n\
         hint: or consume it: ob dependency add doc <dependency-key> --operation fresh"
    );
    // Neither a binding nor an example leaves anything to do; nor does an
    // add already true.
    assert_eq!(hint(&["operation", "add", "doc", "b"]), "");
    assert_eq!(
        hint(&[
            "operation",
            "example",
            "add",
            "doc",
            "e",
            "--operation",
            "b",
            "--input",
            "1"
        ]),
        ""
    );
    assert_eq!(
        hint(&[
            "binding",
            "add",
            "doc",
            "notifyVet.s",
            "--operation",
            "notifyVet",
            "--source",
            "s",
            "--data",
            "{}"
        ]),
        ""
    );
}

// Round three (e2e2-provider, e2e2-newcomer): a dependency consumes an
// operation its own document declares. A name close to none declared is
// refused with that rule and the command that declares it; a close one is
// a typo, suggested as every name is.
#[test]
fn a_dependency_on_an_undeclared_operation_says_to_declare_it_here() {
    let w = Workspace::new(r#"{"openbindings":"0.2.0","operations":{"createTask":{}}}"#);
    let out = w.run(
        &[
            "dependency",
            "add",
            "doc",
            "notifier",
            "--operation",
            "notifications.send",
        ],
        "",
        2,
    );
    assert_eq!(
        err(&out),
        "error: no operation named \"notifications.send\" in doc; a dependency consumes an operation declared in the same document\nhint: ob operation add doc notifications.send declares it\n"
    );
    let out = w.run(
        &[
            "dependency",
            "add",
            "-",
            "notifier",
            "--operation",
            "send it",
        ],
        r#"{"openbindings":"0.2.0","operations":{}}"#,
        2,
    );
    assert!(
        err(&out).ends_with("\nhint: ob operation add <obi> <operation> declares it\n"),
        "{}",
        err(&out)
    );
    let out = w.run(
        &[
            "dependency",
            "add",
            "doc",
            "notifier",
            "--operation",
            "createTsk",
        ],
        "",
        2,
    );
    assert_eq!(
        err(&out),
        "error: no operation named \"createTsk\" in doc\nhint: did you mean createTask?\n"
    );
    // Declared first, it is consumed.
    w.run(&["operation", "add", "doc", "notifications.send"], "", 0);
    w.run(
        &[
            "dependency",
            "add",
            "doc",
            "notifier",
            "--operation",
            "notifications.send",
        ],
        "",
        0,
    );
}

// Round three (e2e2-newcomer): an operation add whose key or alias another
// operation already has is refused before anything is written, naming whose
// name it is, in the words rename uses; the guard's finding did not.
#[test]
fn an_added_name_another_operation_has_says_whose_it_is() {
    let w = Workspace::new(
        r#"{"openbindings":"0.2.0","operations":{"listTasks":{"aliases":["acme.tasks.listTasks"]}}}"#,
    );
    for (args, wanted) in [
        (
            vec!["operation", "add", "doc", "newOp", "--alias", "listTasks"],
            "error: listTasks already names another operation (OBI-05); nothing was written\n",
        ),
        (
            vec![
                "operation",
                "add",
                "doc",
                "newOp",
                "--alias",
                "acme.tasks.listTasks",
            ],
            "error: acme.tasks.listTasks is already an alias of listTasks (OBI-05); nothing was written\n",
        ),
        (
            vec!["operation", "add", "doc", "acme.tasks.listTasks"],
            "error: acme.tasks.listTasks is already an alias of listTasks (OBI-05); nothing was written\n",
        ),
    ] {
        let out = w.run(&args, "", 3);
        assert_eq!(err(&out), wanted, "{args:?}");
    }
    // A draft that already breaks OBI-05 may take another such name, written
    // with the guard's warning.
    w.write(
        "doc",
        r#"{"openbindings":"0.2.0","operations":{"a":{"aliases":["b"]},"b":{}}}"#,
    );
    let out = w.run(&["operation", "add", "doc", "c", "--alias", "a"], "", 0);
    assert!(
        err(&out).starts_with("added operation c\nwarning: doc:"),
        "{}",
        err(&out)
    );
}

// e2e3 newcomer F10 and C13: a bare path given as a value gets the @ hint, on
// an option and on <schema>; a bare word given as an example value gets the
// JSON string hint, which a schema never gets.
#[test]
fn a_bare_path_or_word_given_as_a_value_gets_a_hint() {
    let w = Workspace::new(SAMPLE);
    w.write("schema.json", r#"{"type":"string"}"#);
    let hint = |args: &[&str]| err(&w.run(args, "", 2)).to_owned();
    assert_eq!(
        hint(&["schema", "add", "doc", "Note", "schema.json"]),
        "error: <schema> is not JSON: expected a JSON value at byte 0\nhint: @schema.json reads the file\n"
    );
    assert_eq!(
        hint(&["schema", "add", "doc", "Note", "string"]),
        "error: <schema> is not JSON: expected a JSON value at byte 0\n"
    );
    assert_eq!(
        hint(&[
            "operation",
            "add",
            "doc",
            "noteIt",
            "--input",
            "schema.json"
        ]),
        "error: --input is not JSON: expected a JSON value at byte 0\nhint: --input @schema.json reads the file\n"
    );
    assert_eq!(
        hint(&[
            "operation",
            "example",
            "add",
            "doc",
            "named",
            "--operation",
            "createTask",
            "--output",
            "done",
        ]),
        "error: --output is not JSON: expected a JSON value at byte 0\nhint: --output '\"<text>\"' gives a JSON string\n"
    );
}
