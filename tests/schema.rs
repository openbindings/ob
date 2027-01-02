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

#[path = "support/warnings.rs"]
mod warnings;

const TASKS: &str = include_str!("fixtures/validate/tasks.obi.json");
const DATE: &str = "https://schemas.example.com/common/date.json";
const DATE_SCHEMA: &str = include_str!("fixtures/schema/date.json");

fn ob(dir: &Path, args: &[&str], stdin: &str) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_ob"))
        .current_dir(dir)
        .env("OB_CONFIG_DIR", dir.join("config"))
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
    let output = child.wait_with_output().unwrap();
    warnings::check(&output.stdout, &output.stderr);
    output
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
    let (out, err) = run(&["show", "-", "schemas/Problem"], TASKS, 0);
    assert_eq!(out, include_str!("fixtures/schema/j3-show.txt"));
    assert!(err.is_empty());
    let raw = "{\r\n\t\"openbindings\":\"0.2.0\",\"operations\":{},\r\n\t\"schemas\":{\r\n\t\t\"N\": {\r\n\t\t\t\"enum\":[1.2300e+2,123456789012345678901234567890,\"\\u0061\"]\r\n\t\t}\r\n\t}\r\n}";
    let (out, err) = run(&["show", "-", "schemas/N", "-F", "json"], raw, 0);
    assert_eq!(
        out,
        "{\r\n\t\"enum\":[1.2300e+2,123456789012345678901234567890,\"\\u0061\"]\r\n}\n"
    );
    assert!(err.is_empty());
}

#[test]
fn no_change_stream_filter_reports_and_file_preservation() {
    let (out, err) = run(&["bundle", "-"], TASKS, 0);
    assert_eq!(out, TASKS);
    assert_eq!(err, "no change\n");
    let report = parse(&run(&["bundle", "-", "--dry-run", "-F", "json"], TASKS, 0).0);
    assert_eq!(report["change"], "no-change");
    assert_eq!(report["applied"], false);
    assert_eq!(report["patch"], json!([]));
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
        for args in [vec!["bundle", "-"], vec!["show", "-", "schemas/k"]] {
            let (out, err) = run(&args, s, code);
            assert!(out.is_empty());
            assert!(err.contains(if code == 2 {
                "ob validate '<obi>' lists the findings"
            } else {
                "ERR_UNSUPPORTED_VERSION"
            }));
        }
    }
}

#[test]
fn drafts_warn_once_and_show_unreadable_entries_or_collections() {
    let bad =
        r#"{"openbindings":"0.2.0","name":"é","operations":{},"schemas":{"bad":3,"ok":false}}"#;
    let (out, err) = run(&["show", "-", "schemas/bad"], bad, 0);
    assert_eq!(
        err,
        "warning: <stdin> is non-conformant (OBI-02, OBI-10); ob validate '<obi>' lists the findings\n"
    );
    let column = bad[..bad.find('3').unwrap()].chars().count() + 1;
    assert_eq!(
        out,
        format!("bad\n\nunreadable: <stdin>:1:{column} (at /schemas/bad)\n")
    );
    let (out, _) = run(&["show", "-", "schemas/bad", "-F", "json"], bad, 0);
    assert_eq!(out, "3\n");
    let (out, err) = run(&["show", "-", "schemas/k"], r#"{"schemas":false}"#, 2);
    assert!(out.is_empty());
    assert!(
        err.ends_with(
            "error: cannot look up schema \"k\": unreadable schemas at <stdin>:1:12 (at /schemas)\nhint: make /schemas an object keyed by schema name\n"
        ),
        "{err}"
    );
}

#[test]
fn name_errors_no_stdin_ambiguity_and_edit_urls() {
    let (out, err) = run(&["show", "-", "schemas/Problm"], TASKS, 2);
    assert!(out.is_empty());
    // Review rv-schema m7: as validate and the draft (J3) suggest a key, in
    // the form the part was typed in.
    assert!(
        err.ends_with("\nhint: did you mean schemas/Problem?\n"),
        "{err}"
    );
    let mut args = vec!["bundle", "-", "-F", "json"];
    assert!(run(&args, "", 2).0.is_empty());
    args.truncate(2);
    args[1] = "https://127.0.0.1/test";
    assert_eq!(
        run(&args, "", 2).1,
        "error: the document to change must be a path or -\nhint: ob bundle --help shows the syntax\n"
    );
    assert!(
        run(&["bundle", "-", "https://not-referenced.test/s"], TASKS, 2)
            .1
            .contains("not an external schema")
    );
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
        let (out, err) = run(&["bundle", "-"], &s, 2);
        assert!(out.is_empty() && !err.contains("private-value"));
        assert_eq!(
            err,
            format!(
                "error: cannot fetch {shown}: ob fetches only http and https URLs without credentials\n  <stdin>:1:64 (at /schemas/x/$ref)\nhint: correct the reference URI or ask the schema publisher to restore a readable copy\n"
            )
        );
    }
}

/// ob bundle lists the external schemas, or the one that was meant, without
/// the password that an address can hold.
#[test]
fn bundle_offers_a_schema_without_the_password_in_its_address() {
    let d = dir();
    fs::write(
        d.path().join("d"),
        r#"{"openbindings":"0.2.0","operations":{"o":{"input":{"$ref":"https://me:pass-1@schemas.example/s.json"}}}}"#,
    )
    .unwrap();
    let shown = "https://schemas.example [userinfo removed]";
    for (asked, says) in [
        ("https://other.example/t", format!("\n  {shown}\n")),
        (
            "https://me:pass-1@schemas.example/t.json",
            format!("hint: did you mean {shown}?\n"),
        ),
    ] {
        let (_, err) = output(ob(d.path(), &["bundle", "d", asked], ""), 2);
        assert!(err.contains(&says), "{err}");
        assert!(!err.contains("pass-1"), "{err}");
    }
    // One slash too few makes it no URL, and it holds the password all the same.
    fs::write(
        d.path().join("d"),
        r#"{"openbindings":"0.2.0","operations":{"o":{"input":{"$ref":"https:/me:pass-1@schemas.example/s.json"}}}}"#,
    )
    .unwrap();
    let (_, err) = output(ob(d.path(), &["bundle", "d"], ""), 2);
    assert!(err.contains(&format!("cannot fetch {shown}: ")), "{err}");
    assert!(!err.contains("pass-1"), "{err}");
}

/// Review rv-schema m1. The draft: a refusal "names the URI and the reason".
/// A document can hold several external schemas; an unfetchable one must be
/// named, and the hint names the rest, which bundle without it.
#[test]
fn review_an_unfetchable_scheme_names_the_uri() {
    let doc =
        r#"{"openbindings":"0.2.0","operations":{"get":{"output":{"$ref":"urn:example:thing"}}}}"#;
    let (out, err) = run(&["bundle", "-"], doc, 2);
    assert!(out.is_empty());
    // Panel g16: the error names the reference that needs it.
    assert_eq!(
        err,
        "error: cannot fetch urn:example:thing: ob fetches only http and https URLs without credentials\n  <stdin>:1:63 (at /operations/get/output/$ref)\nhint: correct the reference URI or ask the schema publisher to restore a readable copy\n"
    );
    let doc = r#"{"openbindings":"0.2.0","operations":{"get":{"output":{"anyOf":[
        {"$ref":"urn:example:thing"},{"$ref":"http://127.0.0.1:9/it's.json"}]}}}}"#;
    let (_, err) = run(&["bundle", "-"], doc, 2);
    // A quote in a quoted word, as a POSIX shell, or on Windows PowerShell,
    // writes it.
    let quote = if cfg!(windows) { "''" } else { r"'\''" };
    assert!(
        err.ends_with(&format!(
            "\nhint: ob bundle - 'http://127.0.0.1:9/it{quote}s.json' bundles the others without it\n"
        )),
        "{err}"
    );
}

/// Review rv-schema m4: show views write none for an empty list (J3,
/// STYLE S9).
#[test]
fn review_an_unreferenced_schema_shows_none() {
    let doc = r#"{"openbindings":"0.2.0","operations":{},"schemas":{"A":true}}"#;
    let (out, _) = run(&["show", "-", "schemas/A"], doc, 0);
    assert_eq!(out, "A\n\nReferenced at   none\n\ntrue\n");
}

/// The bundle report and its shared definitions are checked by the 2020-12 evaluator
/// that an OpenBindings application can use, with no remote resource loading.
#[test]
fn structured_reports_satisfy_their_published_schema() {
    const BASE: &str = "https://reports.test/1/";
    let schemas = [
        (
            "common.json",
            include_str!("../schemas/reports/1/common.json"),
        ),
        (
            "bundle.json",
            include_str!("../schemas/reports/1/bundle.json"),
        ),
    ];
    let set = ExternalSchemas::new(schemas.map(|(file, src)| ExternalSchema {
        uri: format!("{BASE}{file}"),
        document: JsonValue::parse(src).unwrap(),
    }))
    .unwrap();
    let report =
        JsonValue::parse(run(&["bundle", "-", "--dry-run", "-F", "json"], TASKS, 0).0).unwrap();
    let validator = set
        .prepare(&format!("{BASE}bundle.json"), &DefaultEvaluator::new())
        .unwrap();
    assert!(
        matches!(validator.evaluate(&report), ValueOutcome::Satisfies),
        "{}",
        report.text()
    );
    assert!(matches!(
        validator.evaluate(&JsonValue::parse("{}").unwrap()),
        ValueOutcome::Fails { .. }
    ));
}

#[test]
fn invoke_and_source_errors_satisfy_the_same_published_schema() {
    let uri = "https://reports.test/1/command-error.json";
    let schemas = ExternalSchemas::new(
        [
            (uri, include_str!("../schemas/reports/1/command-error.json")),
            (
                "https://reports.test/1/common.json",
                include_str!("../schemas/reports/1/common.json"),
            ),
        ]
        .map(|(uri, schema)| ExternalSchema {
            uri: uri.into(),
            document: JsonValue::parse(schema).unwrap(),
        }),
    )
    .unwrap();
    let validator = schemas.prepare(uri, &DefaultEvaluator::new()).unwrap();
    let (_, stderr) = run(&["invoke", "--unknown", "-Fjson"], "", 2);
    let report = JsonValue::parse(stderr.lines().last().unwrap()).unwrap();
    assert!(matches!(
        validator.evaluate(&report),
        ValueOutcome::Satisfies
    ));
    for (args, code, key) in [
        (
            &["source", "pull", "--unknown", "-qFjson"][..],
            "ERR_USAGE",
            Value::Null,
        ),
        (
            &[
                "source",
                "pull",
                "-",
                "api",
                "--check",
                "-q",
                "--format=json",
            ][..],
            "ERR_USAGE",
            json!("api"),
        ),
    ] {
        let stdin = if key.is_null() {
            ""
        } else {
            r#"{"openbindings":"0.2.0","operations":{}}"#
        };
        let (stdout, stderr) = run(args, stdin, 2);
        assert!(stdout.is_empty(), "{stdout}");
        assert_eq!(stderr.lines().count(), 1, "{stderr}");
        let source = JsonValue::parse(stderr.trim()).unwrap();
        assert!(matches!(
            validator.evaluate(&source),
            ValueOutcome::Satisfies
        ));
        let source = parse(&source.text());
        assert_eq!(source["code"], code);
        assert_eq!(source["source"], key);
        assert_eq!(source["mayHaveTakenEffect"], false);
        assert!(!source["hints"].as_array().unwrap().is_empty());
    }
    let document = r#"{"openbindings":"0.2.0","operations":{"read":{}},"bindings":{"read.api":{"source":"gone","operation":"read"}}}"#;
    for args in [
        &["invoke", "-", "read", "-Fjson"][..],
        &["source", "pull", "-", "api", "--check", "-Fjson"],
    ] {
        let (_, stderr) = run(args, document, 3);
        let report = JsonValue::parse(stderr.lines().last().unwrap()).unwrap();
        assert!(
            matches!(validator.evaluate(&report), ValueOutcome::Satisfies),
            "{report:?}"
        );
        let report = parse(&report.text());
        assert_eq!(report["code"], "ERR_DOCUMENT_NON_CONFORMANT");
        assert!(
            report["details"][0]
                .as_str()
                .unwrap()
                .contains("/bindings/read.api/source")
        );
        assert!(
            report["hints"]
                .as_array()
                .unwrap()
                .iter()
                .any(|hint| { hint.as_str().unwrap().contains("lists the findings") })
        );
    }

    let mut unknown = parse(&report.text());
    unknown["undocumented"] = json!(true);
    assert!(matches!(
        validator.evaluate(&JsonValue::from_serializable(&unknown).unwrap()),
        ValueOutcome::Fails { .. }
    ));

    let mut error = parse(&report.text());
    for (location, valid) in [
        (json!({"pointer":"/title"}), true),
        (
            json!({"pointer":"/title","line":1,"column":10,"offset":9}),
            true,
        ),
        (json!({"pointer":"/title","line":1}), false),
        (json!({}), false),
    ] {
        error["problems"] =
            json!([{"location":location,"code":"type","message":"5 is not a string"}]);
        let report = JsonValue::from_serializable(&error).unwrap();
        assert_eq!(
            matches!(validator.evaluate(&report), ValueOutcome::Satisfies),
            valid
        );
    }
}

/// Choice 76: every stdout report schema requires the run's warnings, by the one
/// definition the reports share.
#[test]
fn every_stdout_report_schema_requires_the_runs_warnings() {
    fn reports(schema: &Value, path: &str, found: &mut Vec<String>) {
        if schema["properties"]["formatVersion"].is_object() {
            found.push(path.to_owned());
            assert_eq!(
                schema["properties"]["warnings"],
                json!({"$ref": "common.json#/$defs/warnings"}),
                "{path}"
            );
            let required = schema["required"].as_array().unwrap();
            assert!(required.contains(&json!("warnings")), "{path}");
        }
        match schema {
            Value::Object(members) => {
                for (key, value) in members {
                    reports(value, &format!("{path}/{key}"), found);
                }
            }
            Value::Array(items) => {
                for (index, value) in items.iter().enumerate() {
                    reports(value, &format!("{path}/{index}"), found);
                }
            }
            _ => {}
        }
    }
    let mut found = Vec::new();
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("schemas/reports/1");
    for file in fs::read_dir(dir).unwrap() {
        let file = file.unwrap();
        let name = file.file_name().into_string().unwrap();
        // The error and invoke note reports end stderr. Warnings precede them as text.
        if name == "command-error.json" || name == "invoke-note.json" {
            continue;
        }
        let text = fs::read_to_string(file.path()).unwrap();
        reports(&parse(&text), &name, &mut found);
    }
    // Identify every report, including alternatives in a single schema.
    // Source add and pull share source-edit. Files use list and get.
    found.sort_unstable();
    assert_eq!(
        found,
        [
            "bundle.json",
            "compat.json",
            "context-list.json",
            "delegate-list.json",
            "delegate.json",
            "fmt.json",
            "get.json",
            "kind.json/$defs/description",
            "kind.json/$defs/listing",
            "kind.json/$defs/unsupported",
            "list.json",
            "merge.json/$defs/edit",
            "merge.json/$defs/refused",
            "source-edit.json",
            "validate.json"
        ]
    );
}

/// validate and fmt have a report schema each, as every report does
/// (section 5), which documents every member and value set they print: each
/// conclusion, outcome and reason, kind and example results, value results
/// and the entries of documents not checked (e2e6-ci F10).
#[test]
fn validate_and_fmt_reports_satisfy_their_published_schemas() {
    const MIXED: &str = r#"{
  "openbindings": "0.2.0",
  "operations": {
    "a": {
      "aliases": ["acme.a"],
      "input": {"$ref": "https://schemas.example.com/x.json"},
      "output": {"type": "string", "pattern": "(?i)a"},
      "examples": {"one": {"input": 1, "output": "A"}}
    },
    "b": {"input": {"type": "integer"}, "examples": {"two": {"input": "x", "output": 1}}}
  },
  "sources": {"api": {"kind": "local.openapi-3.1.r4", "data": 5}},
  "bindings": {"b.api": {"operation": "b", "source": "api", "data": {"target": 7}}}
}
"#;
    let d = dir();
    let write = |name: &str, text: &str| fs::write(d.path().join(name), text).unwrap();
    write("tasks.obi.json", TASKS);
    write("mixed.obi.json", MIXED);
    write(
        "bad.obi.json",
        r#"{"openbindings":"0.2.0","operations":{"a":{"input":5}}}"#,
    );
    write("broken.obi.json", r#"{"openbindings":"0.2.0","#);
    write(
        "future.obi.json",
        r#"{"openbindings":"9.0.0","operations":{}}"#,
    );
    write("package.json", r#"{"name":"x"}"#);
    // Findings that carry a did-you-mean and the alias hint's operation.
    write(
        "typos.obi.json",
        r#"{"openbindings":"0.2.0","operations":{"a":{"aliases":["x.a"],"exmaples":{}}},"sources":{"s":{"kind":"k"}},"bindings":{"a.s":{"operation":"aa","source":"s"},"b.s":{"operation":"x.a","source":"s"}}}"#,
    );
    write(
        "ugly.obi.json",
        r#"{"openbindings":"0.2.0","operations":{}}"#,
    );
    let validator = |file: &str, src: &str| {
        let uri = |file: &str| format!("https://reports.test/1/{file}");
        let common = include_str!("../schemas/reports/1/common.json");
        ExternalSchemas::new([(file, src), ("common.json", common)].map(|(file, src)| {
            ExternalSchema {
                uri: uri(file),
                document: JsonValue::parse(src).unwrap(),
            }
        }))
        .unwrap()
        .prepare(&uri(file), &DefaultEvaluator::new())
        .unwrap()
    };
    let validate = validator(
        "validate.json",
        include_str!("../schemas/reports/1/validate.json"),
    );
    let fmt = validator("fmt.json", include_str!("../schemas/reports/1/fmt.json"));
    let cases: [(&[&str], i32); 13] = [
        (&["validate", "tasks.obi.json"], 0),
        (&["validate", "typos.obi.json"], 1),
        (&["validate", "tasks.obi.json", "--kinds", "--examples"], 4),
        (&["validate", "mixed.obi.json"], 0),
        (&["validate", "mixed.obi.json", "--kinds", "--examples"], 1),
        (
            &[
                "validate",
                "bad.obi.json",
                "broken.obi.json",
                "future.obi.json",
                "nope.json",
            ],
            2,
        ),
        (
            &[
                "validate",
                "mixed.obi.json",
                "--operation",
                "acme.a",
                "--input",
                "1",
                "--output",
                "\"A\"",
            ],
            4,
        ),
        (
            &[
                "validate",
                "mixed.obi.json",
                "--operation",
                "b",
                "--input",
                "1",
                "--input",
                "\"x\"",
                "--output",
                "1",
            ],
            1,
        ),
        (
            &[
                "validate",
                "mixed.obi.json",
                "--operation",
                "nope",
                "--input",
                "1",
            ],
            2,
        ),
        (
            &[
                "validate",
                "bad.obi.json",
                "--operation",
                "a",
                "--input",
                "1",
            ],
            3,
        ),
        (
            &[
                "fmt",
                "tasks.obi.json",
                "ugly.obi.json",
                "package.json",
                "nope.json",
                "broken.obi.json",
                "--check",
            ],
            2,
        ),
        (&["fmt", "ugly.obi.json"], 0),
        (&["fmt", "ugly.obi.json"], 0),
    ];
    for (args, status) in cases {
        let args = [args, &["-F", "json"]].concat();
        let (out, _) = output(ob(d.path(), &args, ""), status);
        let report = JsonValue::parse(&out).unwrap();
        let schema = if args[0] == "fmt" { &fmt } else { &validate };
        assert!(
            matches!(schema.evaluate(&report), ValueOutcome::Satisfies),
            "{args:?}: {out}"
        );
    }
    // A value outside a value set, a member the schema does not document,
    // or an error without its details (choice 79), fails.
    for doctored in [
        r#"{"formatVersion":1,"documents":[{"document":"x","conclusion":"valid","error":{"code":"C","message":"m","details":[]}}],"warnings":[]}"#,
        r#"{"formatVersion":1,"documents":[{"document":"x","conclusion":"not-checked","error":{"code":"C","message":"m","details":[]},"extra":1}],"warnings":[]}"#,
        r#"{"formatVersion":1,"documents":[{"document":"x","conclusion":"not-checked","error":{"code":"C","message":"m"}}],"warnings":[]}"#,
    ] {
        assert!(matches!(
            validate.evaluate(&JsonValue::parse(doctored).unwrap()),
            ValueOutcome::Fails { .. }
        ));
    }
    for doctored in [
        r#"{"formatVersion":1,"documents":[{"document":"x","change":"modified","applied":false}],"warnings":[]}"#,
        r#"{"formatVersion":1,"documents":[{"document":"x","change":"changed"}],"warnings":[]}"#,
        r#"{"formatVersion":1,"documents":[{"document":"x","error":{"message":"m"}}],"warnings":[]}"#,
    ] {
        assert!(matches!(
            fmt.evaluate(&JsonValue::parse(doctored).unwrap()),
            ValueOutcome::Fails { .. }
        ));
    }
}

/// Choice 79: a pull's --check writes nothing, so its report has no change,
/// the exit status being the answer (section 5), while every run that writes,
/// or would, says changed or no-change; source add's and source pull's
/// reports satisfy their published schemas either way.
#[test]
fn source_reports_satisfy_their_published_schemas_and_a_check_has_no_change() {
    let artifact: Value = parse(include_str!("fixtures/sources/v1.json"));
    let doc = json!({"openbindings":"0.2.0","operations":{},
        "sources":{"api":{"kind":"local.openapi-3.1.r4","data":{"document":artifact}}}})
    .to_string();
    let base = "https://reports.test/1/";
    let set = ExternalSchemas::new(
        [
            (
                "common.json",
                include_str!("../schemas/reports/1/common.json"),
            ),
            (
                "source-edit.json",
                include_str!("../schemas/reports/1/source-edit.json"),
            ),
            (
                "source-pull.json",
                include_str!("../schemas/reports/1/source-pull.json"),
            ),
            (
                "source-add.json",
                include_str!("../schemas/reports/1/source-add.json"),
            ),
        ]
        .map(|(file, src)| ExternalSchema {
            uri: format!("{base}{file}"),
            document: JsonValue::parse(src).unwrap(),
        }),
    )
    .unwrap();
    let schema = |file: &str| {
        set.prepare(&format!("{base}{file}"), &DefaultEvaluator::new())
            .unwrap()
    };
    let (pull, add) = (schema("source-pull.json"), schema("source-add.json"));
    for (args, change) in [
        (&["source", "pull", "-", "--check", "-F", "json"][..], None),
        (
            &["source", "pull", "-", "--dry-run", "-F", "json"],
            Some("changed"),
        ),
    ] {
        let (out, _) = run(args, &doc, 0);
        let report = parse(&out);
        assert_eq!(
            report.get("change").and_then(Value::as_str),
            change,
            "{out}"
        );
        assert_eq!(report["applied"], false);
        assert!(
            matches!(
                pull.evaluate(&JsonValue::parse(&out).unwrap()),
                ValueOutcome::Satisfies
            ),
            "{args:?}: {out}"
        );
    }
    let (out, _) = run(&["source", "pull", "-", "--check", "-F", "json"], &doc, 0);
    let mut report = parse(&out);
    for (entry, valid) in [
        (
            json!({"binding":"b","status":"current","notices":[{"code":"test.fact","message":"Source fact."}]}),
            true,
        ),
        (
            json!({"binding":"b","status":"unassessed","judgedPartsCurrent":true,"reasonCode":"test.partial","message":"Opaque member."}),
            true,
        ),
        (
            json!({"binding":"b","status":"current","judgedPartsCurrent":true}),
            false,
        ),
        (
            json!({"binding":"b","status":"current","notices":[{"message":"Missing code."}]}),
            false,
        ),
    ] {
        report["sources"][0]["report"]["existing"] = json!([entry]);
        let value = JsonValue::from_serializable(&report).unwrap();
        assert_eq!(
            matches!(pull.evaluate(&value), ValueOutcome::Satisfies),
            valid,
            "{entry}"
        );
    }
    let replaced = json!({"document": artifact}).to_string();
    let d = dir();
    fs::write(d.path().join("doc.obi.json"), &doc).unwrap();
    fs::write(d.path().join("data.json"), &replaced).unwrap();
    let args = [
        "source",
        "add",
        "doc.obi.json",
        "api",
        "--kind",
        "local.openapi-3.1.r4",
        "--replace",
        "--data",
        "@data.json",
        "--dry-run",
        "-F",
        "json",
    ];
    let (out, _) = output(ob(d.path(), &args, ""), 0);
    assert!(
        matches!(
            add.evaluate(&JsonValue::parse(&out).unwrap()),
            ValueOutcome::Satisfies
        ),
        "{out}"
    );
    // A check's report that says a change, or a written run's that does not,
    // fails.
    for doctored in [
        r#"{"formatVersion":1,"document":"x","change":"no-change","applied":false,"sources":[],"warnings":[]}"#,
        r#"{"formatVersion":1,"document":"x","applied":true,"patch":[],"sources":[],"warnings":[]}"#,
    ] {
        assert!(matches!(
            pull.evaluate(&JsonValue::parse(doctored).unwrap()),
            ValueOutcome::Fails { .. }
        ));
    }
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
    /// A document ob could not read ends with its code; a schema, which is
    /// no document, has none (R7).
    #[test]
    #[ignore = "requires a loopback listener; waits for the fetch deadline"]
    fn review_a_server_that_never_answers_ends_the_bundle_with_exit_2() {
        let server = Open::new(|_| None);
        let dir = dir();
        let slow = format!("{}/slow.json", server.url);
        let doc = json!({"openbindings":"0.2.0","operations":{"get":{"output":{"$ref":slow}}}});
        fs::write(dir.path().join("d.obi.json"), doc.to_string()).unwrap();
        let document = " (ERR_DOCUMENT_UNREADABLE)\nhint: check the service and retry the read, or give ob a readable local document";
        let reference = "\n  d.obi.json:1:63 (at /operations/get/output/$ref)\nhint: correct the reference URI or ask the schema publisher to restore a readable copy";
        let commands = [
            (vec!["bundle", "d.obi.json"], slow.clone(), reference),
            (vec!["show", slow.as_str()], slow.clone(), document),
            (
                vec!["show", server.url.as_str()],
                server.url.clone(),
                document,
            ),
        ];
        let children: Vec<_> = commands
            .iter()
            .map(|(args, _, _)| {
                Command::new(env!("CARGO_BIN_EXE_ob"))
                    .current_dir(dir.path())
                    .env("OB_CONFIG_DIR", dir.path().join("config"))
                    .args(args)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::piped())
                    .spawn()
                    .unwrap()
            })
            .collect();
        let deadline = std::time::Instant::now() + Duration::from_secs(120);
        for (mut child, (args, uri, after)) in children.into_iter().zip(&commands) {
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
            assert_eq!(
                err,
                format!("error: cannot read {uri}: it did not answer within 30 seconds{after}\n"),
                "{args:?}"
            );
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
        let args = ["bundle", "d.obi.json", "--dry-run"];
        let (_, err) = output(ob(dir.path(), &args, ""), 0);
        // A dry run says what it would embed (choice 74; STYLE S10).
        let would = format!(
            "would embed {0}/a.json as schemas/a, {0}/b.json?v=1 as schemas/b",
            server.url
        );
        assert_eq!(err, format!("{would}\n"));
        let terminal = Command::new("python3")
            .current_dir(dir.path())
            .env("OB_CONFIG_DIR", dir.path().join("config"))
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
                "fetching {0}/a.json\r\nfetching {0}/b.json\r\n{would}\r\n--- d.obi.json\r\n",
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
            &["bundle", "-", "--dry-run", "-F", "json"],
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
        let (out, err) = output(ob(dir.path(), &["bundle", "d.obi.json"], ""), 0);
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

    /// The address that a redirect leads to can be a signed one, so ob names it
    /// without its query.
    #[test]
    #[ignore = "requires a loopback listener"]
    fn an_address_that_served_a_redirected_schema_is_shown_without_its_query() {
        let server = Open::new(|path| {
            Some(match path {
                "/x.json" => (
                    301,
                    "Location: /v2/x.json?sig=hidden-1\r\n".into(),
                    String::new(),
                ),
                "/v2/x.json?sig=hidden-1" => (200, String::new(), r#"{"$ref":"y.json"}"#.into()),
                "/v2/y.json" => (200, String::new(), r#"{"type":"integer"}"#.into()),
                _ => (404, String::new(), String::new()),
            })
        });
        let dir = dir();
        let bundle = |uri: String, status| {
            let doc = json!({"openbindings":"0.2.0","operations":{"get":{"output":{"$ref":uri}}}});
            fs::write(dir.path().join("d.obi.json"), doc.to_string()).unwrap();
            let (out, err) = output(ob(dir.path(), &["bundle", "d.obi.json"], ""), status);
            assert!(!format!("{out}{err}").contains("hidden-1"), "{out}{err}");
            err
        };
        let served = format!("{}/v2/x.json", server.url);
        let done = bundle(format!("{}/x.json", server.url), 0);
        assert!(
            done.contains(&format!("(served from {served}, as ")),
            "{done}"
        );
    }

    /// Choice 72: external means a schema neither the document nor ob holds,
    /// for validate's warning and for bundle alike. Beside the JSON Schema
    /// meta-schemas ob holds, validate names only the real external schema
    /// and bundle embeds only it. The proxy variables send a request for any
    /// other host to this server, so its log is every request ob made.
    #[test]
    #[ignore = "requires a loopback listener"]
    fn meta_schemas_are_neither_named_nor_fetched() {
        let server = Open::new(|path| {
            Some(match path {
                "/real.json" => (200, String::new(), r#"{"type":"string"}"#.into()),
                _ => (404, String::new(), String::new()),
            })
        });
        let real = format!("{}/real.json", server.url);
        let doc = json!({"openbindings":"0.2.0","operations":{"o":{"input":{"anyOf":[
            {"$ref":"https://json-schema.org/draft/2020-12/schema"},
            {"$ref":"https://json-schema.org/draft/2020-12/meta/validation#/$defs/simpleTypes"},
            {"$ref":"http://json-schema.org/draft-07/schema#"},
            {"$ref":real}]}}}});
        let dir = dir();
        let path = dir.path().join("d.obi.json");
        fs::write(&path, doc.to_string()).unwrap();
        let cli = |args: &[&str], status| {
            let run = Command::new(env!("CARGO_BIN_EXE_ob"))
                .current_dir(dir.path())
                .args(args)
                .env("OB_CONFIG_DIR", dir.path().join("config"))
                .env("HTTP_PROXY", &server.url)
                .env("HTTPS_PROXY", &server.url)
                .env("ALL_PROXY", &server.url)
                .env("NO_PROXY", "127.0.0.1")
                .stdin(Stdio::null())
                .output()
                .unwrap();
            output(run, status)
        };
        assert_eq!(
            cli(&["validate", "d.obi.json"], 0).1,
            format!(
                "warning: d.obi.json references a schema it does not contain\n  \
                 {real} (at /operations/o/input/anyOf/3/$ref)\nhint: ob bundle d.obi.json embeds it\n"
            )
        );
        assert_eq!(
            cli(&["bundle", "d.obi.json"], 0),
            (String::new(), format!("embedded {real} as schemas/real\n"))
        );
        let bundled = parse(&fs::read_to_string(&path).unwrap());
        assert_eq!(
            bundled["schemas"]
                .as_object()
                .unwrap()
                .keys()
                .collect::<Vec<_>>(),
            ["real"]
        );
        assert_eq!(bundled["operations"], doc["operations"]);
        // What is left references only meta-schemas: nothing to embed.
        assert_eq!(cli(&["bundle", "d.obi.json"], 0).1, "no change\n");
        let meta = "https://json-schema.org/draft/2020-12/schema";
        assert_eq!(
            cli(&["bundle", "d.obi.json", meta], 2).1,
            format!(
                "error: \"{meta}\" is not an external schema the document references; \
                 it references no external schemas\nhint: add a reference to the resource before bundling it\n"
            )
        );
        assert_eq!(server.paths(), ["/real.json"]);
    }

    #[test]
    #[ignore = "requires a loopback listener"]
    fn j18_bundle_over_http_dry_run_apply_then_show_and_validate() {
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
        let (patch, err) = cli(&["bundle", "tasks.obi.json", "--dry-run", "-F", "json"]);
        assert_eq!(err, format!("would embed {uri} as schemas/date\n"));
        assert_eq!(parse(&patch)["added"], json!(["date"]));
        assert_eq!(parse(&patch)["patch"][0]["value"]["$id"], uri);
        assert_eq!(fs::read_to_string(&path).unwrap(), original);
        assert_eq!(
            cli(&["bundle", "tasks.obi.json"]),
            ("".into(), format!("embedded {uri} as schemas/date\n"))
        );
        assert_eq!(
            cli(&["show", "tasks.obi.json", "schemas/date", "-F", "json"]).0,
            DATE_SCHEMA.replace(DATE, &uri)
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

    /// Choice 64: a document read from a URL is bundled through standard
    /// input, its bytes from ob show -F json and the result on standard
    /// output.
    #[test]
    #[ignore = "requires a loopback listener"]
    fn a_published_document_is_bundled_through_standard_input() {
        let server = Server::new(
            |base, path| {
                match path {
                "/.well-known/openbindings" => (
                    200,
                    "Content-Type: application/vnd.openbindings+json\r\n".into(),
                    TASKS.replace(
                        "\"done\": { \"type\": \"boolean\" }",
                        &format!(
                            "\"done\": {{ \"type\": \"boolean\" }},\n        \"dueDate\": {{ \"$ref\": \"{base}/common/date.json\" }}"
                        ),
                    ),
                ),
                "/common/date.json" => (
                    200,
                    String::new(),
                    DATE_SCHEMA.replace(DATE, &format!("{base}/common/date.json")),
                ),
                _ => panic!("unexpected path {path}"),
            }
            },
            2,
        );
        let (published, err) = run(&["show", &server.url, "-F", "json"], "", 0);
        assert!(err.is_empty(), "{err}");
        let (bundled, err) = run(&["bundle", "-"], &published, 0);
        let uri = format!("{}/common/date.json", server.url);
        assert_eq!(err, format!("embedded {uri} as schemas/date\n"));
        let doc = parse(&bundled);
        assert_eq!(doc["schemas"]["date"]["$id"], uri);
        assert_eq!(doc["schemas"]["Task"]["properties"]["dueDate"]["$ref"], uri);
        server.finish(&["/.well-known/openbindings", "/common/date.json"]);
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
                &["show", &format!("{}/go", server.url), "schemas/Problem"],
                "",
                0
            )
            .0,
            include_str!("fixtures/schema/j3-show.txt")
        );
        assert!(
            run(&["show", &server.url], "", 1)
                .1
                .contains("no OBI is published")
        );
        // R1: a URL other than an origin that answers 404 is not found,
        // like a missing file (exit 2).
        assert_eq!(
            run(&["show", &format!("{}/absent", server.url)], "", 2).1,
            format!(
                "error: {}/absent does not exist (ERR_DOCUMENT_UNREADABLE)\nhint: give the document's final URL or a local document file\n",
                server.url
            )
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
                    r#"{"$id":"https://u:SECRET@other.test/elsewhere?SECRET#SECRET"}"#.into(),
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
            let (out, err) = output(ob(dir.path(), &["bundle", "obi"], ""), code);
            assert!(out.is_empty() && !err.contains("SECRET"));
            if code == 2 {
                assert!(err.contains("403") && err.contains("hint:"));
                // Panel g16: the reference that needs it is in the schema
                // fetched from /a, and its place comes before the hint.
                assert!(
                    err.contains(&format!(
                        "\n  in the schema fetched from {}/a (at /$ref)\nhint: ",
                        server.url
                    )),
                    "{err}"
                );
            } else {
                // Panel g16 (Sol 9): the refusal names the $id declared,
                // without what of it may be private (SECRET, above).
                assert!(
                    err.contains(r#"declares the $id "https://other.test/elsewhere", other"#),
                    "{err}"
                );
            }
            assert_eq!(fs::read_to_string(&path).unwrap(), src);
        }
        server.finish(&["/a", "/private", "/wrong"]);
    }
}

#[cfg(unix)]
#[test]
fn interrupting_bundle_returns_the_shells_cancelled_status_and_no_document() {
    use std::os::unix::process::{CommandExt, ExitStatusExt};
    let mut command = Command::new(env!("CARGO_BIN_EXE_ob"));
    command
        .env(
            "OB_CONFIG_DIR",
            std::env::temp_dir().join(format!("ob-test-config-{}", std::process::id())),
        )
        .args(["bundle", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // A run in the background starts its commands ignoring Ctrl-C, which ob
    // leaves as it is, as under nohup; this case is about the default.
    // SAFETY: signal is async-signal-safe.
    unsafe {
        command.pre_exec(|| {
            libc::signal(libc::SIGINT, libc::SIG_DFL);
            Ok(())
        });
    }
    let mut child = command.spawn().unwrap();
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

// Round two (STYLE S9): schema show prints the schema as every show view
// prints a JSON value, whatever its stored layout; -F json keeps the bytes.
#[test]
fn schema_show_prints_a_schema_as_show_views_print_values() {
    let doc = r#"{"openbindings":"0.2.0","operations":{},"schemas":{"Id":{ "type" : "string" },"Note":{"type":"object","properties":{"text":{"type":"string"},"author":{"type":"string"}},"required":["text"]}}}"#;
    let (out, _) = run(&["show", "-", "schemas/Id"], doc, 0);
    assert_eq!(out, "Id\n\nReferenced at   none\n\n{\"type\":\"string\"}\n");
    let (out, _) = run(&["show", "-", "schemas/Note"], doc, 0);
    assert_eq!(
        out,
        "Note\n\nReferenced at   none\n\n{\n  \"type\": \"object\",\n  \"properties\": {\n    \"text\": { \"type\": \"string\" },\n    \"author\": { \"type\": \"string\" }\n  },\n  \"required\": [\"text\"]\n}\n"
    );
    let (out, _) = run(&["show", "-", "schemas/Id", "-F", "json"], doc, 0);
    assert_eq!(out, "{ \"type\" : \"string\" }\n");
}

/// Round five (e2e5-ci F1): a conformant document whose schemas pass ob's
/// limit on schema nodes reads in ob's words, with the limit, that the
/// document is not at fault and what still works, never the SDK's API
/// names or a limit the user "configured"; the reason and detail codes
/// stay. Round nine (D2): a view shows the rest of the document and warns in
/// the same words (R3), and merge and invoke refuse in them, each with its
/// own status and code.
#[test]
fn schemas_past_a_limit_say_so_in_obs_words() {
    let branches = "true,".repeat(140_000);
    let doc = format!(
        r##"{{"openbindings":"0.2.0","operations":{{"get":{{"output":{{"$ref":"#/schemas/S"}}}}}},"schemas":{{"S":{{"allOf":[{branches}true]}},"T":{{"type":"string"}}}}}}"##,
    );
    let dir = dir();
    fs::write(dir.path().join("wide.obi.json"), &doc).unwrap();
    let run = |args: &[&str], status| output(ob(dir.path(), args, ""), status);
    let reached = "the document holds more than 140,000 schemas and subschemas, ob's fixed limit";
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
    assert_eq!(
        run(&["show", "wide.obi.json"], 0),
        (
            "Unnamed interface, declares OpenBindings 0.2.0\n\nOperations\n  get   neither realized nor consumed\n\nSchemas\n  S   references not counted\n  T   references not counted\n".to_owned(),
            format!("warning: {refused}\n")
        )
    );
    assert_eq!(
        run(&["show", "wide.obi.json", "schemas/T"], 0),
        (
            "T\n\nReferenced at   not known\n\n{\"type\":\"string\"}\n".to_owned(),
            format!("warning: {refused}\n")
        )
    );
    // Neither prints a count, so neither has anything to warn of.
    assert_eq!(
        run(&["show", "wide.obi.json", "get"], 0).1,
        String::new(),
        "an operation's view"
    );
    assert_eq!(
        run(&["show", "wide.obi.json", "schemas/T", "-F", "json"], 0),
        ("{\"type\":\"string\"}\n".to_owned(), String::new())
    );
    // Invocation needs a binding, regardless of the operation reference inventory.
    assert!(
        run(&["invoke", "wide.obi.json", "get"], 2)
            .1
            .contains("ERR_BINDING_NOT_FOUND")
    );
    // The document that reached the limit is the one merged from, or the one
    // the merge would write.
    for (name, text) in [
        (
            "empty.obi.json",
            r#"{"openbindings":"0.2.0","operations":{}}"#,
        ),
        (
            "more.obi.json",
            r#"{"openbindings":"0.2.0","operations":{"more":{}}}"#,
        ),
    ] {
        fs::write(dir.path().join(name), text).unwrap();
    }
    for (into, from, named) in [
        ("empty.obi.json", "wide.obi.json", "wide.obi.json"),
        ("wide.obi.json", "more.obi.json", "the merged document"),
    ] {
        assert_eq!(
            run(&["merge", into, from], 3),
            (
                String::new(),
                format!(
                    "error: {reached} (schema-nodes), so ob cannot establish which schemas of {named} the merge reaches; {after}\n"
                )
            )
        );
    }
    // ob bundle reads every reference before it writes anything.
    assert_eq!(
        run(&["bundle", "wide.obi.json"], 2),
        (String::new(), format!("error: {refused}\n"))
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("wide.obi.json")).unwrap(),
        doc
    );
}

/// Round nine (D2): where the references known are some of them, the views
/// show those, and say that they may not be all.
#[test]
fn references_past_the_report_limit_are_shown_as_far_as_they_are_known() {
    // A reference's pointer is text to report: five of these pass 8 MiB.
    let long = "p".repeat(2_000_000);
    let properties: Vec<String> = (0..5)
        .map(|n| format!(r##""{n}{long}":{{"$ref":"#/schemas/T"}}"##))
        .collect();
    let doc = format!(
        r##"{{"openbindings":"0.2.0","operations":{{}},"schemas":{{"T":{{"type":"string"}},"U":{{"type":"string"}},"S":{{"properties":{{{}}}}}}}}}"##,
        properties.join(",")
    );
    let warning = "warning: the document's schema references take more than 8 MiB of text to report, ob's fixed limit (reference-report-bytes), so ob cannot inspect every schema reference; the document is not at fault, and ob validate still checks its conformance\n";
    let (out, err) = run(&["show", "-"], &doc, 0);
    let (_, schemas) = out.split_once("\nSchemas\n").unwrap();
    let known = schemas
        .strip_prefix("  T   at least ")
        .and_then(|rest| rest.split_once(" references\n"))
        .unwrap();
    assert_eq!(
        known.1,
        "  U   references not counted\n  S   references not counted\n"
    );
    let known: usize = known.0.parse().unwrap();
    assert!((2..5).contains(&known), "{known}");
    assert_eq!(err, warning);

    let (out, err) = run(&["show", "-", "schemas/T"], &doc, 0);
    let (rows, schema) = out
        .strip_prefix("T\n\nReferenced at   ")
        .and_then(|rest| rest.split_once("\n\n"))
        .unwrap();
    let expected: Vec<String> = (0..known)
        .map(|n| format!("/schemas/S/properties/{n}{long}/$ref"))
        .chain(["others not known".to_owned()])
        .collect();
    let rows: Vec<&str> = rows.lines().map(str::trim_start).collect();
    assert!(rows == expected, "the references known, in document order");
    assert_eq!(schema, "{\"type\":\"string\"}\n");
    assert_eq!(err, warning);
}
