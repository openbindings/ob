//! New authoring journeys under the 2026-11-20 ruling.
use super::*;

const DOC: &str = "tasks.obi.json";

fn operation(w: &Work, key: &str, args: &[&str]) -> Output {
    w.run(&[&["operation", "add", DOC, key], args].concat())
}

fn example(w: &Work, key: &str, op: &str, args: &[&str]) -> Output {
    w.run(
        &[
            &["operation", "example", "add", DOC, key, "--operation", op],
            args,
        ]
        .concat(),
    )
}

#[test]
fn from_init_through_add_show_and_validate() {
    let w = Work::new();
    status(&w.run(&["init", "my tasks.json"]), 0);
    let out = w.run(&["operation", "add", "my tasks.json", "createTask"]);
    status(&out, 0);
    assert!(out.stdout.is_empty());
    assert_eq!(
        stderr(&out),
        "added operation createTask\n\
         hint: add a source to realize it through: ob source add 'my tasks.json' <source-key> --kind <kind> --data <data>\n\
         hint: or consume it: ob dependency add 'my tasks.json' <dependency-key> --operation createTask\n"
    );
    assert_eq!(
        report(&w.run(&[
            "operation",
            "show",
            "my tasks.json",
            "createTask",
            "-F",
            "json"
        ])),
        json!({})
    );
    let out = w.run(&["validate", "my tasks.json"]);
    status(&out, 0);
    assert_eq!(
        stdout(&out),
        "my tasks.json: conformant (OpenBindings 0.2.0, revision c1419c9)\n"
    );
    assert!(out.stderr.is_empty());
    status(&w.run(&["fmt", "my tasks.json", "--check"]), 0);
}

#[test]
fn all_operation_fields_and_alias_lookup_round_trip() {
    let w = Work::new();
    w.write(
        "in.json",
        r#"{"type":"object","properties":{"x/y~z":{"type":"number"}}}"#,
    );
    w.write(
        "samples.json",
        r#"{"ordinary":{"description":"Read one task","input":{"x/y~z":2}},"empty":{}}"#,
    );
    let out = operation(
        &w,
        "archiveTask",
        &[
            "--description",
            "Archive a task",
            "--tag",
            "tasks",
            "--tag",
            "tasks",
            "--alias",
            "acme.archive",
            "--alias",
            "archive",
            "--deprecated=false",
            "--input",
            "@in.json",
            "--output",
            "#/schemas/Task",
            "--examples",
            "@samples.json",
            "--yes",
        ],
    );
    status(&out, 0);
    let shown = report(&w.run(&["operation", "show", DOC, "acme.archive", "-F", "json"]));
    assert_eq!(
        shown,
        json!({
            "description":"Archive a task","tags":["tasks","tasks"],"aliases":["acme.archive","archive"],
            "deprecated":false,"input":{"type":"object","properties":{"x/y~z":{"type":"number"}}},
            "output":{"$ref":"#/schemas/Task"},
            "examples":{"ordinary":{"description":"Read one task","input":{"x/y~z":2}},"empty":{}}
        })
    );
    status(&w.run(&["validate", DOC]), 0);
    status(
        &w.run(&["validate", DOC, "--examples", "--operation", "archive"]),
        0,
    );
    status(
        &operation(
            &w,
            "sunset",
            &["--deprecated", "--input", "false", "--output", "true"],
        ),
        0,
    );
    assert_eq!(
        report(&w.run(&["operation", "show", DOC, "sunset", "-F", "json"])),
        json!({"deprecated":true,"input":false,"output":true})
    );
}

#[test]
fn example_add_by_alias_preserves_null_and_exact_numbers() {
    let w = Work::new();
    w.write(DOC, r#"{"openbindings":"0.2.0","operations":{"read":{"aliases":["get"],"x-old": [  1e+07  ]}}}"#);
    w.write(
        "out.json",
        r#"{"id":900719925474099300001,"msg":"\u0068i","v":2.500}"#,
    );
    let out = example(
        &w,
        "missing",
        "get",
        &[
            "--description",
            "Returned value",
            "--input",
            "null",
            "--output",
            "@out.json",
            "--yes",
            "-F",
            "json",
        ],
    );
    let r = report(&out);
    assert_eq!(stderr(&out), "added example missing to read\n");
    assert_eq!(r["patch"][0]["path"], "/operations/read/examples");
    assert_eq!(
        r["locations"][0]["pointer"],
        "/operations/read/examples/missing"
    );
    assert!(stdout(&out).contains("900719925474099300001") && stdout(&out).contains("2.500"));
    assert!(w.read(DOC).contains(r#""x-old": [  1e+07  ]"#));
    let out = w.run(&[
        "operation",
        "show",
        DOC,
        "get",
        "--example",
        "missing",
        "-F",
        "json",
    ]);
    status(&out, 0);
    for token in [
        r#""\u0068i""#,
        "2.500",
        "900719925474099300001",
        "null",
        "Returned value",
    ] {
        assert!(stdout(&out).contains(token), "{token}: {}", stdout(&out));
    }
    let out = example(&w, "second", "read", &["--input", "-1e+08", "-F", "json"]);
    let r = report(&out);
    assert_eq!(r["patch"][0]["path"], "/operations/read/examples/second");
    assert!(stdout(&out).contains("-1e+08"));
    status(&example(&w, "empty", "read", &[]), 0);
    assert_eq!(
        report(&w.run(&[
            "operation",
            "show",
            DOC,
            "read",
            "--example",
            "empty",
            "-F",
            "json"
        ])),
        json!({})
    );
    status(&w.run(&["validate", DOC]), 0);
}

#[test]
fn preview_and_apply_have_replayable_patches_and_result_locations() {
    let w = Work::new();
    w.write(DOC, "{\n  \"openbindings\": \"0.2.0\",\n  \"operations\": { \"old\": { \"description\": \"Bé水\" } }\n}\n");
    for args in [
        vec!["operation", "add", DOC, "new", "--examples", "{}"],
        vec![
            "operation",
            "example",
            "add",
            DOC,
            "one",
            "--operation",
            "new",
            "--input",
            r#"{"a/b~c":null}"#,
        ],
    ] {
        let before = w.read(DOC);
        let diff = w.run(&[args.as_slice(), &["--dry-run"]].concat());
        status(&diff, 0);
        assert!(stdout(&diff).starts_with("--- tasks.obi.json\n+++ tasks.obi.json\n@@"));
        assert!(diff.stderr.is_empty());
        let preview =
            report(&w.run(&[args.as_slice(), &["--dry-run", "--format", "json"]].concat()));
        assert_eq!(w.read(DOC), before);
        assert_eq!(preview["applied"], false);
        let applied = report(&w.run(&[args.as_slice(), &["-F", "json"]].concat()));
        let mut expected = preview;
        expected["applied"] = json!(true);
        assert_eq!(applied, expected);
        assert_eq!(applied["formatVersion"], 1);
        assert_eq!(applied["document"], DOC);
        assert_eq!(applied["change"], "changed");

        w.write("copy", &before);
        w.write("patch", &applied["patch"].to_string());
        status(&w.run(&["patch", "copy", "patch"]), 0);
        let after = w.read(DOC);
        let doc = JsonValue::parse(&after).unwrap();
        assert_eq!(
            doc.semantic_eq(&JsonValue::parse(w.read("copy")).unwrap()),
            Some(true)
        );
        let loc = &applied["locations"][0];
        let ptr = loc["pointer"].as_str().unwrap();
        let offset = loc["offset"].as_u64().unwrap() as usize;
        assert!(after[offset..].starts_with(doc.at(ptr).unwrap().text()));
        let before = &after[..offset];
        assert_eq!(
            loc["line"],
            before.bytes().filter(|&b| b == b'\n').count() + 1
        );
        assert_eq!(
            loc["column"],
            before.rsplit('\n').next().unwrap().chars().count() + 1
        );
        assert_eq!(applied["added"], json!([ptr.rsplit('/').next().unwrap()]));
    }
}

#[test]
fn identical_entries_are_no_change_and_different_ones_are_refused() {
    let w = Work::new();
    let args = ["--input", r#"{"minimum":1.000,"type":"number"}"#];
    status(&operation(&w, "op", &args), 0);
    let original = w.read(DOC);
    let out = operation(
        &w,
        "op",
        &[
            "--input",
            r#"{"type":"number","minimum":1e0}"#,
            "-F",
            "json",
        ],
    );
    let r = report(&out);
    assert_eq!(stderr(&out), "no change\n");
    assert_eq!(r["change"], "no-change");
    for field in ["patch", "added", "locations"] {
        assert_eq!(r[field], json!([]));
    }
    let out = operation(&w, "op", &["--yes"]);
    status(&out, 3);
    assert!(stderr(&out).contains("already names a different operation"));
    assert_eq!(w.read(DOC), original);

    status(&example(&w, "a", "op", &["--output", "2.500"]), 0);
    let original = w.read(DOC);
    let out = example(
        &w,
        "a",
        "op",
        &["--output", "2.5", "--dry-run", "-F", "json"],
    );
    let r = report(&out);
    assert_eq!(r["applied"], false);
    assert_eq!(r["change"], "no-change");
    assert_eq!(r["locations"], json!([]));
    assert_eq!(stderr(&out), "no change\n");
    let out = example(&w, "a", "op", &["--output", "null"]);
    status(&out, 3);
    assert!(stderr(&out).contains("already names a different example"));
    assert_eq!(w.read(DOC), original);
}

#[test]
fn refuses_new_violations_including_escaped_keys_and_alias_collisions() {
    let w = Work::new();
    let original = w.read(DOC);
    for (key, flags, expected) in [
        (
            "bad/key~",
            vec![],
            "error: \"bad/key~\" breaks the name grammar (OBI-04); nothing was written\nhint: a key starts",
        ),
        ("acme.tasks.listTasks", vec![], "OBI-05"),
        ("new", vec!["--alias", "listTasks"], "OBI-05"),
        ("new", vec!["--alias", "new"], "OBI-05"),
        ("new", vec!["--alias", "a", "--alias", "a"], "OBI-05"),
        ("new", vec!["--alias", "a/b"], "OBI-04"),
        ("new", vec!["--input", "null"], "OBI-02"),
        ("new", vec!["--input", "-2e+1"], "OBI-02"),
        ("new", vec!["--examples", "-1"], "OBI-02"),
        ("new", vec!["--output", r#"{"type":42}"#], "OBI-10"),
        ("new", vec!["--output", "#/schemas/Missing"], "OBI-12"),
        (
            "new",
            vec!["--input", r#"{"$schema":"https://example.invalid/schema"}"#],
            "OBI-09",
        ),
        ("new", vec!["--examples", "[]"], "OBI-02"),
        ("new", vec!["--examples", r#"{"a":{"result":0}}"#], "OBI-02"),
        ("new", vec!["--examples", r#"{"a":{},"a":{}}"#], "OBI-01"),
        (
            "new",
            vec!["--examples", r#"{"a":{"input":"\ud800"}}"#],
            "OBI-01",
        ),
    ] {
        let out = operation(
            &w,
            key,
            &[flags.as_slice(), &["--dry-run", "-F", "json"]].concat(),
        );
        status(&out, 3);
        assert!(out.stdout.is_empty());
        assert!(
            stderr(&out).contains(expected),
            "{flags:?}: {}",
            stderr(&out)
        );
    }
    let out = example(&w, "a/b~", "createTask", &[]);
    status(&out, 3);
    assert!(
        stderr(&out)
            .starts_with("error: \"a/b~\" breaks the name grammar (OBI-04); nothing was written\n")
    );
    assert_eq!(w.read(DOC), original);
}

#[test]
fn draft_repair_and_further_violations_follow_the_per_rule_guard() {
    let w = Work::new();
    w.write(DOC, r#"{"openbindings":"0.2.0"}"#);
    let r = report(&operation(&w, "recover", &["-F", "json"]));
    assert_eq!(
        r["patch"],
        json!([{"op":"add","path":"/operations","value":{"recover":{}}}])
    );
    assert_eq!(r["locations"][0]["pointer"], "/operations/recover");
    status(&w.run(&["validate", DOC]), 0);
    w.write(
        DOC,
        r#"{"openbindings":"0.2.0","operations":{"old/bad":{}}}"#,
    );
    let out = operation(&w, "a/b~c", &["-F", "json"]);
    let r = report(&out);
    assert_eq!(r["patch"][0]["path"], "/operations/a~1b~0c");
    assert_eq!(r["locations"][0]["pointer"], "/operations/a~1b~0c");
    assert!(stderr(&out).contains("warning: ") && stderr(&out).contains("OBI-04"));
    let out = example(&w, "a~/b", "a/b~c", &["-F", "json"]);
    let r = report(&out);
    assert_eq!(r["patch"][0]["path"], "/operations/a~1b~0c/examples");
    assert_eq!(
        r["locations"][0]["pointer"],
        "/operations/a~1b~0c/examples/a~0~1b"
    );
    let out = example(&w, "z~/w", "a/b~c", &["-F", "json"]);
    assert_eq!(
        report(&out)["patch"][0]["path"],
        "/operations/a~1b~0c/examples/z~0~1w"
    );
    let before = w.read(DOC);
    let out = operation(&w, "another", &["--input", "#/schemas/absent"]);
    status(&out, 3);
    assert!(stderr(&out).contains("OBI-12"));
    assert_eq!(w.read(DOC), before);
}

#[test]
fn stdin_supplies_one_schema_one_examples_map_or_one_sample() {
    let w = Work::new();
    for (key, flag, input) in [
        ("i", "--input", r#"{"type":"null"}"#),
        ("o", "--output", "false"),
        ("e", "--examples", r#"{"ok":{"input":null}}"#),
    ] {
        let r = report(&w.input(
            &["operation", "add", DOC, key, flag, "-", "-F", "json"],
            input,
        ));
        assert_eq!(
            r["patch"][0]["value"][&flag[2..]],
            serde_json::from_str::<Value>(input).unwrap()
        );
    }
    let r = report(&w.input(
        &[
            "operation",
            "example",
            "add",
            DOC,
            "ex",
            "--operation",
            "o",
            "--input",
            "-",
            "-F",
            "json",
        ],
        r##""#/schemas/Task""##,
    ));
    assert_eq!(r["patch"][0]["value"]["ex"]["input"], "#/schemas/Task");
    let r = report(&w.input(
        &[
            "operation",
            "example",
            "add",
            DOC,
            "ex2",
            "--operation",
            "o",
            "--output",
            "-",
            "-F",
            "json",
        ],
        "-2e+3",
    ));
    assert_eq!(r["patch"][0]["value"]["output"], -2000.0);
}

#[test]
fn stdin_document_is_a_filter_and_only_previews_can_print_json_reports() {
    let w = Work::new();
    let input = r#"{"openbindings":"0.2.0","operations":{}}"#;
    let out = w.input(&["operation", "add", "-", "read"], input);
    status(&out, 0);
    assert!(stderr(&out).contains("ob source add <obi> <source-key>"));
    assert!(stderr(&out).contains("ob dependency add <obi> <dependency-key>"));
    let op = stdout(&out);
    for (args, pointer, before) in [
        (
            vec!["operation", "add", "-", "read"],
            "/operations/read",
            input,
        ),
        (
            vec![
                "operation",
                "example",
                "add",
                "-",
                "tiny",
                "--operation",
                "read",
            ],
            "/operations/read/examples/tiny",
            op,
        ),
    ] {
        let out = w.input(&args, before);
        let result: Value = serde_json::from_slice(&out.stdout).unwrap();
        status(&out, 0);
        assert_eq!(result.pointer(pointer), Some(&json!({})));
        let unchanged = w.input(&args, stdout(&out));
        assert_eq!(unchanged.stdout, out.stdout);
        assert_eq!(stderr(&unchanged), "no change\n");
        let out = w.input(&[args.as_slice(), &["-F", "json"]].concat(), before);
        status(&out, 2);
        assert!(stderr(&out).contains("--dry-run"));
        let r = report(&w.input(
            &[args.as_slice(), &["--dry-run", "-F", "json"]].concat(),
            before,
        ));
        assert_eq!(r["locations"][0]["pointer"], pointer);
        assert_eq!(r["document"], "<stdin>");
        assert_eq!(r["applied"], false);
    }
}

#[test]
fn rejects_two_stdin_readers_before_opening_any_input() {
    let w = Work::new();
    for args in [
        vec!["operation", "add", "-", "r", "--examples", "-"],
        vec![
            "operation",
            "add",
            "absent",
            "r",
            "--input",
            "-",
            "--output",
            "-",
        ],
        vec![
            "operation",
            "add",
            "absent",
            "r",
            "--output",
            "-",
            "--examples",
            "-",
        ],
        vec![
            "operation",
            "example",
            "add",
            "-",
            "e",
            "--operation",
            "x",
            "--input",
            "-",
        ],
        vec![
            "operation",
            "example",
            "add",
            "absent",
            "e",
            "--operation",
            "x",
            "--input",
            "-",
            "--output",
            "-",
        ],
    ] {
        let out = w.run(&args);
        status(&out, 2);
        assert!(
            stderr(&out).contains("only one argument can read standard input"),
            "{}",
            stderr(&out)
        );
    }
    let out = w.input(
        &[
            "operation",
            "add",
            "-",
            "x",
            "--description",
            "-",
            "--tag",
            "-",
        ],
        r#"{"openbindings":"0.2.0","operations":{}}"#,
    );
    status(&out, 0);
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        doc["operations"]["x"],
        json!({"description":"-","tags":["-"]})
    );
}

#[test]
fn scalar_values_secrets_and_invalid_arguments_do_not_write() {
    let w = Work::new();
    let original = w.read(DOC);
    w.write("many.json", "null false");
    for (args, want) in [
        (
            vec!["operation", "add", DOC, "n", "--input", "@many.json"],
            "is not JSON",
        ),
        (
            vec![
                "operation",
                "example",
                "add",
                DOC,
                "e",
                "--operation",
                "createTask",
                "--output",
                "@missing",
            ],
            "--output file missing does not exist",
        ),
        (
            vec!["operation", "add", DOC, "n", "--examples", "@missing"],
            "--examples file missing does not exist",
        ),
        (
            vec!["operation", "add", DOC, "n", "--input", "PRIVATE-VALUE"],
            "is not JSON",
        ),
        (
            vec![
                "operation",
                "example",
                "add",
                DOC,
                "e",
                "--operation",
                "createTask",
                "--input",
                "PRIVATE-VALUE",
            ],
            "is not JSON",
        ),
        (
            vec![
                "operation",
                "add",
                DOC,
                "n",
                "--description",
                "a",
                "--description",
                "b",
            ],
            "--description",
        ),
        (
            vec!["operation", "add", DOC, "n", "-F", "archive"],
            "-F takes text or json, not \"archive\"",
        ),
        (vec!["operation", "add", DOC, "n", "--replace"], "--replace"),
        (
            vec![
                "operation",
                "example",
                "add",
                DOC,
                "e",
                "--operation",
                "createTask",
                "--replace",
            ],
            "--replace",
        ),
        (
            vec!["operation", "add", DOC, "n", "--deprecated=maybe"],
            "--deprecated",
        ),
        (
            vec!["operation", "add", DOC, "n", "--source", "s"],
            "--source",
        ),
        (
            vec![
                "operation",
                "example",
                "add",
                DOC,
                "e",
                "--operation",
                "createTask",
                "--alias",
                "one",
            ],
            "--alias",
        ),
        (
            vec!["operation", "add", "https://example.invalid", "n"],
            "path or -",
        ),
        (
            vec![
                "operation",
                "example",
                "add",
                "https://example.invalid",
                "e",
                "--operation",
                "x",
            ],
            "path or -",
        ),
        (
            vec!["operation", "add", "absent", "n"],
            "absent does not exist",
        ),
        (
            vec![
                "operation",
                "example",
                "add",
                DOC,
                "e",
                "--operation",
                "craeteTask",
            ],
            "did you mean createTask",
        ),
        (vec!["operation", "add", DOC], "<key> is required"),
        (vec!["operation", "add", DOC, "--yes"], "<key> is required"),
        (
            vec!["operation", "example", "add", DOC, "key"],
            "--operation is required",
        ),
        (
            vec![
                "operation",
                "example",
                "add",
                DOC,
                "--operation",
                "createTask",
                "--yes",
            ],
            "<key> is required",
        ),
        (
            vec!["operation", "example", "add", DOC, "e", "--output", "-"],
            "--operation is required",
        ),
    ] {
        let out = w.run(&args);
        status(&out, 2);
        assert!(out.stdout.is_empty());
        assert!(stderr(&out).contains(want), "{args:?}: {}", stderr(&out));
        assert!(!stderr(&out).contains("PRIVATE-VALUE"));
    }
    assert_eq!(w.read(DOC), original);
}

#[test]
fn unreadable_targets_unsupported_versions_and_ambiguous_operations_are_refused() {
    let w = Work::new();
    for (doc, example_args, code, why) in [
        (
            r#"{"openbindings":"0.3.0","operations":{}}"#,
            false,
            3,
            "0.2",
        ),
        (
            r#"{"openbindings":"0.3.0","operations":{}}"#,
            true,
            3,
            "0.2",
        ),
        (
            r#"{"openbindings":"0.2.0","operations":1}"#,
            false,
            3,
            "operations is not an object",
        ),
        (
            r#"{"openbindings":"0.2.0","operations":{"r":false}}"#,
            true,
            3,
            "operation is not an object",
        ),
        (
            r#"{"openbindings":"0.2.0","operations":{"r":{"examples":null}}}"#,
            true,
            3,
            "examples is not an object",
        ),
        (
            r#"{"openbindings":"0.2.0","operations":{"a":{"aliases":["r"]},"b":{"aliases":["r"]}}}"#,
            true,
            3,
            "identifies both",
        ),
        (r#"["draft"]"#, false, 2, "cannot read"),
        ("{", true, 2, "cannot read"),
    ] {
        w.write(DOC, doc);
        let out = if example_args {
            example(&w, "x", "r", &[])
        } else {
            operation(&w, "x", &[])
        };
        status(&out, code);
        assert!(stderr(&out).contains(why), "{doc}: {}", stderr(&out));
        assert_eq!(w.read(DOC), doc);
    }
}

#[test]
fn example_claims_are_separate_from_conformance() {
    let w = Work::new();
    status(
        &operation(
            &w,
            "z",
            &["--input", "false", "--examples", r#"{"no":{"input":1}}"#],
        ),
        0,
    );
    status(&example(&w, "also", "z", &["--input", "null"]), 0);
    let out = w.run(&["validate", DOC]);
    status(&out, 0);
    assert!(stdout(&out).contains("conformant"));
    let out = w.run(&["validate", DOC, "--operation", "z", "--examples"]);
    status(&out, 1);
    assert!(stdout(&out).contains("fails"));
}

#[test]
fn growing_an_ob_formatted_operation_keeps_ob_layout_and_crlf() {
    let w = Work::new();
    status(&w.run(&["init", "crlf"]), 0);
    w.write("crlf", &w.read("crlf").replace('\n', "\r\n"));
    status(
        &w.run(&[
            "operation",
            "add",
            "crlf",
            "z",
            "--description",
            "An operation with a description",
        ]),
        0,
    );
    status(
        &w.run(&[
            "operation",
            "example",
            "add",
            "crlf",
            "one",
            "--operation",
            "z",
            "--input",
            "false",
        ]),
        0,
    );
    status(
        &w.run(&[
            "operation",
            "example",
            "add",
            "crlf",
            "two",
            "--operation",
            "z",
            "--output",
            r#""a reasonably long result that makes the collection expand""#,
        ]),
        0,
    );
    let doc = w.read("crlf");
    assert!(!doc.replace("\r\n", "").contains('\n'));
    w.write("lf", &doc.replace("\r\n", "\n"));
    status(&w.run(&["fmt", "lf", "--check"]), 0);
}

#[test]
fn deep_json_is_admitted_or_refused_without_recursing_on_the_process_stack() {
    let w = Work::new();
    status(&operation(&w, "depth", &[]), 0);
    let depth = 1800;
    w.write(
        "deep.json",
        &format!("{}1{}", "[".repeat(depth), "]".repeat(depth)),
    );
    let r = example(
        &w,
        "nested",
        "depth",
        &["--output", "@deep.json", "-F", "json"],
    );
    status(&r, 0);
    let result = JsonValue::parse(&r.stdout).unwrap();
    assert!(result.at("/locations/0").is_some());
    let stored = JsonValue::parse(w.read(DOC)).unwrap();
    assert!(
        stored
            .at("/operations/depth/examples/nested/output")
            .is_some()
    );
}

#[test]
fn root_groups_and_both_help_forms_lead_to_the_published_pages() {
    let w = Work::new();
    let root = w.run(&["--help"]);
    status(&root, 0);
    assert!(
        stdout(&root)
            .split("Start here:")
            .nth(1)
            .unwrap()
            .split("Documents:")
            .next()
            .unwrap()
            .contains("ob operation add")
    );
    for flag in ["-h", "--help"] {
        let group = w.run(&["operation", flag]);
        assert!(stdout(&group).contains("add       Add an operation"));
        assert!(stdout(&group).contains("example   Add examples to operations"));
        let group = w.run(&["operation", "example", flag]);
        assert!(stdout(&group).contains("add    Add an example"));
    }
    let markdown = include_str!("../../docs/help/operation-add.md");
    for args in [
        vec!["operation", "add"],
        vec!["operation", "example", "add"],
    ] {
        let page = w.run(&[args.as_slice(), &["--help"]].concat());
        let named = w.run(&[&["help"], args.as_slice()].concat());
        let short = w.run(&[args.as_slice(), &["-h"]].concat());
        for out in [&page, &named, &short] {
            status(out, 0);
            assert!(out.stderr.is_empty());
            assert!(!stdout(out).contains("COMMAND SURFACE ONLY"));
            for heading in ["Usage:", "Options:", "Examples:", "Exit status:"] {
                assert!(stdout(out).contains(heading));
            }
        }
        // The summary is the page's cut: never its Arguments (choice 42).
        assert!(stdout(&page).contains("Arguments:"));
        assert!(!stdout(&short).contains("Arguments:"));
        assert_eq!(page.stdout, named.stdout);
        assert!(short.stdout.len() < page.stdout.len());
        assert!(markdown.contains(&format!("```text\n{}\n```", stdout(&page).trim_end())));
    }
}

#[test]
fn help_examples_run_with_their_document_source_and_value_files() {
    let w = Work::new();
    let published: Value =
        serde_json::from_str(include_str!("../fixtures/command-examples.json")).unwrap();
    let mut examples = published.as_array().unwrap().iter().filter(|e| {
        e["source_path"] == "ob operation add" || e["source_path"] == "ob operation example add"
    });
    let args = |e: &Value| {
        e["args"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s.as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    let run = |e: &Value| w.run(&args(e).iter().map(String::as_str).collect::<Vec<_>>());
    let sample = w.read(DOC);
    w.write(DOC, r#"{"openbindings":"0.2.0","operations":{}}"#);
    status(&run(examples.next().unwrap()), 0);
    w.write(DOC, &sample);
    w.write("task-id.json", r#"{"type":"string"}"#);
    w.write(
        "created-task.json",
        r#"{"id":"1","title":"File receipts","done":false}"#,
    );
    for e in examples {
        status(&run(e), 0);
    }
    let ping = report(&w.run(&["operation", "show", DOC, "ping", "-F", "json"]));
    assert_eq!(ping["examples"]["ok"]["output"], true);
    status(&w.run(&["validate", DOC]), 0);
}

#[cfg(unix)]
#[test]
fn both_adds_atomically_publish_through_a_symlink_and_keep_permissions() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let w = Work::new();
    let target = w.path().join("actual");
    let before = r#"{"openbindings":"0.2.0","operations":{}}"#;
    w.write("actual", before);
    fs::set_permissions(&target, fs::Permissions::from_mode(0o640)).unwrap();
    symlink(&target, w.path().join("alias")).unwrap();
    for args in [
        vec!["operation", "add", "alias", "r"],
        vec![
            "operation",
            "example",
            "add",
            "alias",
            "a",
            "--operation",
            "r",
        ],
    ] {
        let before = w.read("actual");
        let mut existing_reader = fs::File::open(&target).unwrap();
        status(&w.run(&args), 0);
        let mut old = String::new();
        existing_reader.read_to_string(&mut old).unwrap();
        assert_eq!(old, before);
        assert_ne!(w.read("actual"), old);
        assert_eq!(
            fs::metadata(&target).unwrap().permissions().mode() & 0o777,
            0o640
        );
        assert!(
            fs::symlink_metadata(w.path().join("alias"))
                .unwrap()
                .is_symlink()
        );
    }
    status(&w.run(&["validate", "alias"]), 0);
}

// Round five follow-up: each next step after an operation add is a command
// that runs as printed once its placeholders are filled, without a terminal
// too, so it carries the --kind and --data that source add and binding add
// would otherwise ask for.
#[test]
fn the_next_steps_of_an_operation_add_run_once_their_placeholders_are_filled() {
    let w = Work::new();
    status(&w.run(&["init", "n.json"]), 0);
    let filled = |out: Output, purpose: &str, values: &[(&str, &str)]| -> Vec<String> {
        status(&out, 0);
        let line = stderr(&out)
            .lines()
            .find_map(|line| line.strip_prefix(&format!("hint: {purpose}: ")))
            .unwrap_or_else(|| panic!("no {purpose} hint in {}", stderr(&out)))
            .to_owned();
        line.split(' ')
            .skip(1)
            .map(|word| {
                values
                    .iter()
                    .find(|(placeholder, _)| *placeholder == word)
                    .map_or(word, |(_, value)| *value)
                    .to_owned()
            })
            .collect()
    };
    let artifact = r#"{"artifact":{"openapi":"3.1.0","info":{"title":"T","version":"1"},"paths":{"/a":{"get":{"responses":{"200":{"description":"ok"}}}}}}}"#;
    let add_source = filled(
        w.run(&["operation", "add", "n.json", "first"]),
        "add a source to realize it through",
        &[
            ("<source-key>", "api"),
            ("<kind>", "example.openapi@1"),
            ("<data>", artifact),
        ],
    );
    let args: Vec<&str> = add_source.iter().map(String::as_str).collect();
    assert_eq!(&args[..2], ["source", "add"]);
    status(&w.run(&args), 0);
    let bind = filled(
        w.run(&["operation", "add", "n.json", "second"]),
        "realize it",
        &[
            ("<binding-key>", "second.api"),
            ("<data>", r##"{"target":"#/paths/~1a/get"}"##),
        ],
    );
    let args: Vec<&str> = bind.iter().map(String::as_str).collect();
    assert_eq!(&args[..2], ["binding", "add"]);
    status(&w.run(&args), 0);
    let shown = report(&w.run(&["binding", "show", "n.json", "second.api", "-F", "json"]));
    assert_eq!(shown["data"], json!({"target":"#/paths/~1a/get"}));
}
