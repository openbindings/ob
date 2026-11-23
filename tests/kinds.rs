use openbindings::{Document, JsonValue};
use openbindings_cli::kinds;
use openbindings_kind_description::{
    CancellationToken, CheckFailure, CheckSourceRequest, DescribeKindRequest, KindDescriptorExt,
    KindError, SourceCheckerExt,
};
use openbindings_source_pull::{PullRequest, SourcePullerExt};
use serde_json::{Value, json};
use std::process::{Command, Output};

const KIND: &str = "example.openapi@1";
const LIST: &str = "KIND                SUPPORTS               PROVIDER\nexample.openapi@1   check, pull, invoke    built in (preview)\n";
const ARTIFACT: &str = include_str!("fixtures/kinds/tasks.openapi.json");

fn ob(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_ob"))
        .args(args)
        .output()
        .unwrap()
}
fn out(args: &[&str]) -> String {
    let result = ob(args);
    assert!(result.status.success(), "{result:?}");
    assert!(result.stderr.is_empty(), "{result:?}");
    String::from_utf8(result.stdout).unwrap()
}
fn value(v: &Value) -> JsonValue {
    JsonValue::parse(v.to_string()).unwrap()
}
fn data() -> Value {
    json!({"artifact":serde_json::from_str::<Value>(ARTIFACT).unwrap()})
}
fn original() -> Value {
    json!({"openbindings":"0.2.0","operations":{},"sources":{"httpApi":{"kind":KIND,"data":data()}}})
}

#[test]
fn j27_description_and_j29_builtin_table() {
    assert_eq!(out(&["kind"]), LIST);
    // J27: the description, then the provider ob would use for each job.
    assert_eq!(
        out(&["kind", KIND]),
        include_str!("fixtures/kinds/j27-describe.txt")
    );
    // Kinds are compared whole. A kind close to a supported one gets a
    // did-you-mean: another case or version, or the name alone.
    for (unknown, hint) in [
        ("example.grpc@1", ""),
        ("example.mcp@1", ""),
        (
            "Example.openapi@1",
            "hint: did you mean example.openapi@1?\n",
        ),
        (
            "example.openapi@2",
            "hint: did you mean example.openapi@1?\n",
        ),
        ("openapi", "hint: did you mean example.openapi@1?\n"),
        ("example.openapi", "hint: did you mean example.openapi@1?\n"),
    ] {
        // A definite no is the report, with no error line (S1, S13).
        let result = ob(&["kind", unknown]);
        assert_eq!(result.status.code(), Some(1));
        assert_eq!(
            String::from_utf8(result.stdout).unwrap(),
            format!("{unknown}\n\nSupports   none\n")
        );
        assert_eq!(String::from_utf8(result.stderr).unwrap(), hint);
    }
}

/// ob with its per-user state in a fresh directory, run in that directory.
fn ob_at(dir: &std::path::Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_ob"))
        .args(args)
        .current_dir(dir)
        .env("OB_CONFIG_DIR", dir.join("config"))
        .output()
        .unwrap()
}

/// A document binding `op` to the embedded fixture through each target.
fn bound(targets: &[&str]) -> Value {
    let mut v = original();
    v["operations"]["op"] = json!({});
    for (i, target) in targets.iter().enumerate() {
        v["bindings"][format!("op{i}.httpApi")] =
            json!({"operation":"op","source":"httpApi","data":{"target":target}});
    }
    v
}

#[test]
fn binding_checks_say_when_the_embedded_document_lacks_the_target() {
    let registry = kinds::registry();
    let provider = registry.get(KIND).unwrap();
    let problem = |source: Value, target: &str| match provider
        .check_binding(Some(&value(&source)), &value(&json!({"target":target})))
    {
        kinds::BindingCheck::Problem(p) => Some((p.at, p.message)),
        _ => None,
    };
    assert_eq!(
        problem(data(), "#/paths/~1nope/get"),
        Some((
            "/target",
            "the embedded OpenAPI document has no path /nope".to_owned()
        ))
    );
    assert_eq!(
        problem(data(), "#/paths/~1tasks/put"),
        Some((
            "/target",
            "the embedded OpenAPI document has no PUT operation at /tasks".to_owned()
        ))
    );
    let check = |source: Option<Value>, target: &str| {
        provider.check_binding(
            source.as_ref().map(value).as_ref(),
            &value(&json!({"target":target})),
        )
    };
    assert_eq!(
        check(Some(data()), "#/paths/~1tasks/get"),
        kinds::BindingCheck::Met
    );
    // A document at a URL is not read to check a binding: its target is
    // not checked, and the check says why, as for a document it cannot read.
    let unchecked = |why| {
        kinds::BindingCheck::NotChecked(kinds::Unchecked {
            at: "/target",
            what: "target",
            why,
        })
    };
    for (source, why) in [
        (
            Some(json!({"origin":"https://api.example.com/openapi.json"})),
            "references its OpenAPI document instead of embedding it",
        ),
        (
            Some(
                json!({"artifact":{"openapi":"3.0.3","info":{"title":"t","version":"1"},"paths":{}}}),
            ),
            "embeds an OpenAPI document this kind does not admit",
        ),
        (None, "has no data"),
    ] {
        assert_eq!(check(source, "#/paths/~1nope/get"), unchecked(why));
    }

    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let doc = dir.path().join("tasks.obi.json");
    std::fs::write(
        &doc,
        serde_json::to_string_pretty(&bound(&["#/paths/~1tasks/get", "#/paths/~1nope/get"]))
            .unwrap(),
    )
    .unwrap();
    let result = ob_at(dir.path(), &["validate", "tasks.obi.json", "--kinds"]);
    assert_eq!(result.status.code(), Some(1), "{result:?}");
    let report = String::from_utf8(result.stdout).unwrap();
    let finding = report.lines().next().unwrap();
    assert!(
        finding.starts_with("tasks.obi.json:")
            && finding.ends_with(
                ": example.openapi@1: binding data: the embedded OpenAPI document has no path /nope (at /bindings/op1.httpApi/data/target)"
            ),
        "{report}"
    );
    // ob binding add makes the same check, before it writes anything.
    std::fs::write(&doc, serde_json::to_string_pretty(&bound(&[])).unwrap()).unwrap();
    let before = std::fs::read(&doc).unwrap();
    let result = ob_at(
        dir.path(),
        &[
            "binding",
            "add",
            "tasks.obi.json",
            "op.httpApi",
            "--operation",
            "op",
            "--source",
            "httpApi",
            "--data",
            r##"{"target":"#/paths/~1nope/get"}"##,
        ],
    );
    assert_eq!(result.status.code(), Some(2), "{result:?}");
    assert_eq!(
        String::from_utf8(result.stderr).unwrap(),
        "error: example.openapi@1: binding data does not satisfy the kind\n  at /target: the embedded OpenAPI document has no path /nope\n"
    );
    assert_eq!(std::fs::read(&doc).unwrap(), before);
}

#[test]
fn a_target_in_a_referenced_document_is_written_with_a_warning_that_it_went_unchecked() {
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let doc = dir.path().join("notes.obi.json");
    let origin = json!({"openbindings":"0.2.0","operations":{"getNote":{}},
        "sources":{"notesApi":{"kind":KIND,"data":{"origin":"https://api.example.com/openapi.json"}}}});
    std::fs::write(&doc, serde_json::to_string_pretty(&origin).unwrap()).unwrap();
    let warning = "binding getNote.http's target was not checked: source notesApi references \
                   its OpenAPI document instead of embedding it; ob source pull notes.obi.json \
                   notesApi --check checks it";
    let result = ob_at(
        dir.path(),
        &[
            "binding",
            "add",
            "notes.obi.json",
            "getNote.http",
            "--operation",
            "getNote",
            "--source",
            "notesApi",
            "--data",
            r##"{"target":"#/paths/~1nope/get"}"##,
        ],
    );
    assert_eq!(result.status.code(), Some(0), "{result:?}");
    assert_eq!(
        String::from_utf8(result.stderr).unwrap(),
        format!("added binding getNote.http\nwarning: {warning}\n")
    );
    // validate --kinds names the same target, with the same command; the
    // data satisfies the kind's schema, so the result stands.
    let result = ob_at(dir.path(), &["validate", "notes.obi.json", "--kinds"]);
    assert_eq!(result.status.code(), Some(0), "{result:?}");
    assert_eq!(
        String::from_utf8(result.stderr).unwrap(),
        format!("warning: notes.obi.json: {warning}\n")
    );
    let result = ob_at(
        dir.path(),
        &["validate", "notes.obi.json", "--kinds", "-F", "json"],
    );
    let report: Value = serde_json::from_slice(&result.stdout).unwrap();
    let row = &report["documents"][0]["kinds"][1];
    assert_eq!(row["outcome"], "satisfies", "{report}");
    assert_eq!(
        row["warnings"][0]["message"],
        "the target was not checked: source notesApi references its OpenAPI document instead of embedding it"
    );
    assert_eq!(
        row["warnings"][0]["location"]["pointer"],
        "/bindings/getNote.http/data/target"
    );
    // Several such bindings of one source share one warning, with the
    // command once, and a detail line locating each (S2).
    let mut doc_value: Value = serde_json::from_slice(&std::fs::read(&doc).unwrap()).unwrap();
    doc_value["bindings"]["listNotes.http"] =
        json!({"operation":"getNote","source":"notesApi","data":{"target":"#/paths/~1notes/get"}});
    std::fs::write(&doc, serde_json::to_string_pretty(&doc_value).unwrap()).unwrap();
    let result = ob_at(dir.path(), &["validate", "notes.obi.json", "--kinds"]);
    assert_eq!(result.status.code(), Some(0), "{result:?}");
    assert_eq!(
        String::from_utf8(result.stderr).unwrap(),
        "warning: notes.obi.json: the target of each of 2 bindings was not checked: source \
         notesApi references its OpenAPI document instead of embedding it; ob source pull \
         notes.obi.json notesApi --check checks them\n  \
         binding getNote.http (at /bindings/getNote.http/data/target)\n  \
         binding listNotes.http (at /bindings/listNotes.http/data/target)\n"
    );
}

#[test]
fn binding_checks_warn_when_no_input_can_be_what_the_target_takes() {
    let registry = kinds::registry();
    let provider = registry.get(KIND).unwrap();
    let mut artifact: Value = serde_json::from_str(ARTIFACT).unwrap();
    artifact["paths"]["/items/{n}"] = json!({"get":{"operationId":"item",
        "parameters":[{"name":"n","in":"path","required":true,"schema":{"type":"number"}}],
        "responses":{"200":{"description":"ok"}}}});
    let source = json!({"artifact":artifact});
    let check = |input: Option<Value>, target: &str| {
        let mut v = original();
        v["operations"]["op"] = input.map_or(json!({}), |i| json!({"input": i}));
        v["schemas"] = json!({"Pet":{"type":"object"},"Name":{"$ref":"#/schemas/Text"},"Text":{"type":"string"}});
        provider
            .input_mismatch(
                Some(&value(&source)),
                &value(&json!({"target":target})),
                value(&v).view(),
                "op",
            )
            .map(|m| m.sentence("the target"))
    };
    let delete = "#/paths/~1tasks~1{id}/delete";
    let lone = "the target takes a string as its input (the path parameter id itself), but operation op's input is";
    for (input, declared) in [
        (
            json!({"type":"object","properties":{"id":{"type":"string"}}}),
            "an object",
        ),
        (json!({"$ref":"#/schemas/Pet"}), "an object"),
        (json!({"type":["integer","null"]}), "an integer or null"),
    ] {
        assert_eq!(
            check(Some(input), delete),
            Some(format!("{lone} {declared}, so no input satisfies both"))
        );
    }
    // A shared type, an input that says no type, or none at all: nothing to
    // say, as nothing is known to fail.
    for input in [
        Some(json!({"type":"string"})),
        Some(json!({"$ref":"#/schemas/Name"})),
        Some(json!({"type":["object","string"]})),
        Some(json!({"anyOf":[{"type":"object"},{"type":"string"}]})),
        Some(json!(true)),
        None,
    ] {
        assert_eq!(check(input, delete), None);
    }
    assert_eq!(
        check(Some(json!({"type":"integer"})), "#/paths/~1items~1{n}/get"),
        None
    );
    assert_eq!(
        check(Some(json!({"type":"string"})), "#/paths/~1tasks/post"),
        Some("the target takes an object as its input (the request body itself), but operation op's input is a string, so no input satisfies both".into())
    );
    assert_eq!(
        check(Some(json!({"type":"string"})), "#/paths/~1tasks/get"),
        Some("the target takes an object as its input (with no members, or no input), but operation op's input is a string, so no input satisfies both".into())
    );
    // A document at a URL is not read for the check.
    let mut v = original();
    v["operations"]["op"] = json!({"input":{"type":"object"}});
    assert_eq!(
        provider.input_mismatch(
            Some(&value(
                &json!({"origin":"https://api.example.com/openapi.json"})
            )),
            &value(&json!({"target":delete})),
            value(&v).view(),
            "op",
        ),
        None
    );

    // ob binding add writes the binding and warns; ob validate --kinds warns
    // in text and in its JSON report, and still exits 0.
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let doc = dir.path().join("tasks.obi.json");
    std::fs::write(&doc, serde_json::to_string_pretty(&v).unwrap()).unwrap();
    let result = ob_at(
        dir.path(),
        &[
            "binding",
            "add",
            "tasks.obi.json",
            "op.httpApi",
            "--operation",
            "op",
            "--source",
            "httpApi",
            "--data",
            r##"{"target":"#/paths/~1tasks~1{id}/delete"}"##,
        ],
    );
    assert_eq!(result.status.code(), Some(0), "{result:?}");
    let warning = "the target takes a string as its input (the path parameter id itself), but operation op's input is an object, so no input satisfies both";
    assert_eq!(
        String::from_utf8(result.stderr).unwrap(),
        format!(
            "added binding op.httpApi\nwarning: {warning}; ob kind describe example.openapi@1 shows the input mapping\n"
        )
    );
    let result = ob_at(dir.path(), &["validate", "tasks.obi.json", "--kinds"]);
    assert_eq!(result.status.code(), Some(0), "{result:?}");
    assert_eq!(
        String::from_utf8(result.stderr).unwrap(),
        "warning: tasks.obi.json: binding op.httpApi's target takes a string as its input (the path parameter id itself), but operation op's input is an object, so no input satisfies both; ob kind describe example.openapi@1 shows the input mapping\n"
    );
    let result = ob_at(
        dir.path(),
        &["validate", "tasks.obi.json", "--kinds", "-F", "json"],
    );
    let report: Value = serde_json::from_slice(&result.stdout).unwrap();
    let row = &report["documents"][0]["kinds"][1];
    assert_eq!(row["outcome"], "satisfies");
    assert_eq!(row["warnings"][0]["message"], warning);
    assert_eq!(
        row["warnings"][0]["location"]["pointer"],
        "/bindings/op.httpApi/data"
    );
    assert!(report["documents"][0]["kinds"][0].get("warnings").is_none());
}

#[test]
fn kind_data_failures_name_the_expected_form() {
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let doc = dir.path().join("tasks.obi.json");
    std::fs::write(&doc, serde_json::to_string_pretty(&bound(&[])).unwrap()).unwrap();
    let binding = |data: &str| {
        let result = ob_at(
            dir.path(),
            &[
                "binding",
                "add",
                "tasks.obi.json",
                "op.httpApi",
                "--operation",
                "op",
                "--source",
                "httpApi",
                "--data",
                data,
            ],
        );
        assert_eq!(result.status.code(), Some(2), "{result:?}");
        String::from_utf8(result.stderr).unwrap()
    };
    let head = "error: example.openapi@1: binding data does not satisfy the kind's schema\n";
    assert_eq!(
        binding(r#"{"target":"/paths/~1tasks/get"}"#),
        format!(
            "{head}  at /target: the string does not match the pattern ^#/paths/(~1([^/~]|~[01])*)/(get|put|post|delete|options|head|patch|trace)$; for example #/paths/~1tasks~1{{id}}/get\n"
        )
    );
    assert_eq!(
        binding(r#"{"target":5}"#),
        format!("{head}  at /target: 5 is not a string\n")
    );
    assert_eq!(
        binding(r##"{"target":"#/paths/~1tasks/get","url":"x"}"##),
        format!("{head}  at /url: member \"url\" is not allowed\n")
    );
    // Source data names the accepted forms, or explains the form aimed at.
    let source = |data: &str| {
        let result = ob_at(
            dir.path(),
            &[
                "source",
                "add",
                "tasks.obi.json",
                "other",
                "--kind",
                KIND,
                "--data",
                data,
            ],
        );
        assert_eq!(result.status.code(), Some(2), "{result:?}");
        String::from_utf8(result.stderr).unwrap()
    };
    let (head, hint) = (
        "error: example.openapi@1: source data does not satisfy the kind's schema\n",
        "hint: ob kind example.openapi@1 shows the source-data schema\n",
    );
    let forms = "origin (Reference the document at a URL), fetch (Embed the document fetched from a URL) or artifact (Embed a document you have)";
    assert_eq!(
        source(r#"{"url":"https://api.example.com/openapi.json"}"#),
        format!(
            "{head}  at /: the object is not exactly one of the accepted forms: {forms}\n{hint}"
        )
    );
    assert_eq!(
        source(r#""https://api.example.com/openapi.json""#),
        format!(
            "{head}  at /: the string is not exactly one of the accepted forms: {forms}\n{hint}"
        )
    );
    assert_eq!(
        source(r#"{"origin":"ftp://api.example.com/openapi.json"}"#),
        format!(
            "{head}  at /origin: the string does not match the pattern ^[Hh][Tt][Tt][Pp][Ss]?://[^/#?@\\s]+([/?][^#\\s]*)?$; for example https://api.example.com/openapi.json\n{hint}"
        )
    );
    assert_eq!(
        source(r#"{"artifact":{"openapi":"3.1.0","info":{"title":"T"},"paths":{}}}"#),
        format!("{head}  at /artifact/info: required property \"version\" is missing\n{hint}")
    );
    // ob validate --kinds words a finding the same way.
    let mut v = bound(&["#/paths/~1tasks/get"]);
    v["bindings"]["op0.httpApi"]["data"]["target"] = json!("/paths/~1tasks/get");
    std::fs::write(&doc, serde_json::to_string_pretty(&v).unwrap()).unwrap();
    let result = ob_at(dir.path(), &["validate", "tasks.obi.json", "--kinds"]);
    assert_eq!(result.status.code(), Some(1), "{result:?}");
    let report = String::from_utf8(result.stdout).unwrap();
    assert!(
        report.contains(
            ": example.openapi@1: binding data: the string does not match the pattern ^#/paths/"
        ),
        "{report}"
    );
}

#[test]
fn parser_and_help_cover_the_published_surface() {
    for args in [
        &["kind", "--supports", "pull"][..],
        &["kind", "-F", "xml"],
        &["kind", KIND, "file"],
    ] {
        let result = ob(args);
        assert_eq!(result.status.code(), Some(2));
        assert!(result.stdout.is_empty());
    }
    let page = out(&["kind", "--help"]);
    assert_eq!(page, out(&["help", "kind"]));
    assert!(page.starts_with("See which kinds this ob supports, or describe one\n"));
    assert!(page.contains("Exit status:") && out(&["kind", "-h"]).len() < page.len());
    let result = ob(&["kind", "x\n\u{1b}[2J"]);
    assert_eq!(result.stdout, b"x\\u000a\\u001b[2J\n\nSupports   none\n");
}

#[test]
fn the_builtin_kind_says_it_is_a_preview_and_a_definite_no_is_a_report() {
    let description = out(&["kind", KIND]);
    assert!(description.starts_with("example.openapi@1 (built in, preview)\n"));
    let report: Value = serde_json::from_str(&out(&["kind", KIND, "-F", "json"])).unwrap();
    assert!(
        report["description"]
            .as_str()
            .unwrap()
            .contains("supported here as a preview")
    );
    assert_eq!(report["preview"], true);
    // The list marks it as its description does, in text and in JSON.
    assert!(out(&["kind"]).contains("   built in (preview)\n"));
    let list: Value = serde_json::from_str(&out(&["kind", "-F", "json"])).unwrap();
    assert_eq!(list["kinds"][0]["preview"], true);
    // A definite no carries its fact in JSON too, as validate's does, and
    // no jobs, since there is nothing to choose.
    let result = ob(&["kind", "example.grpc@1", "-F", "json"]);
    assert_eq!(result.status.code(), Some(1));
    assert_eq!(
        String::from_utf8(result.stdout).unwrap(),
        "{\n  \"formatVersion\": 1,\n  \"kind\": \"example.grpc@1\",\n  \"supports\": []\n}\n"
    );
    assert!(result.stderr.is_empty());
}

#[test]
fn kind_describe_teaches_the_input_and_output_mapping() {
    let text = out(&["kind", KIND]);
    for paragraph in [
        "\n\nInput: an operation with a request body and no parameters takes the body\nitself. One with a single path parameter and no body takes that parameter's\nvalue itself, such as \"t_1\" for /tasks/{id}, not an object. Any other takes\none object, with each parameter under its own name and the body under body;\none with neither takes an empty object or no input.\n\n",
        "\n\nOutput: the body of each response the operation declares, error statuses\nincluded, so a declared 404 body is the call's output and the call succeeds.\nA status the operation does not declare, or a body where it declares none,\nfails the call.\n\n",
    ] {
        assert!(text.contains(paragraph), "{text}");
    }
    // What a call does is disclosed without reading as a contradiction: it
    // sends a request, and executes nothing on this machine.
    assert!(
        text.contains("(executes nothing on\n           this machine)\n"),
        "{text}"
    );
    assert!(!text.contains("does not execute"), "{text}");
    let report: Value = serde_json::from_str(&out(&["kind", KIND, "-F", "json"])).unwrap();
    let description = report["description"].as_str().unwrap();
    assert!(description.contains("\n\nInput: an operation with a request body"));
    assert!(description.contains("\n\nOutput: the body of each response"));
}

#[tokio::test]
async fn json_reports_preserve_the_sdk_descriptor_and_full_operation_keys() {
    let registry = kinds::registry();
    let p = registry.get(KIND).unwrap();
    let d = p
        .descriptor()
        .describe_kind(
            DescribeKindRequest::new(KIND).unwrap(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let report = out(&["kind", KIND, "-F", "json"]);
    assert!(report.starts_with("{\n  \"formatVersion\": 1,"));
    let mut reported: Value = serde_json::from_str(&report).unwrap();
    assert_eq!(
        reported.as_object_mut().unwrap().remove("formatVersion"),
        Some(json!(1))
    );
    assert_eq!(
        reported.as_object_mut().unwrap().remove("provider"),
        Some(json!("built-in"))
    );
    assert_eq!(
        reported.as_object_mut().unwrap().remove("preview"),
        Some(json!(true))
    );
    // ob's own member: for pull and invoke, the provider ob would use and
    // why, with every candidate considered (choice 68).
    let only = json!({"provider":"built-in","reason":"only-supporter","candidates":[{"provider":"built-in","preference":0,"supported":true}]});
    let mut pull = json!({"job":"pull"});
    let mut invoke = json!({"job":"invoke"});
    for job in [&mut pull, &mut invoke] {
        job.as_object_mut()
            .unwrap()
            .extend(only.as_object().unwrap().clone());
    }
    assert_eq!(
        reported.as_object_mut().unwrap().remove("jobs"),
        Some(json!([pull, invoke]))
    );
    assert_eq!(
        reported,
        serde_json::from_slice::<Value>(d.value().value().bytes()).unwrap()
    );
    for role in ["check", "pull", "invoke"] {
        assert_eq!(reported[role]["executes"], false);
    }
    let list: Value = serde_json::from_str(&out(&["kind", "-F", "json"])).unwrap();
    assert_eq!(
        list,
        json!({"formatVersion":1,"kinds":[{"kind":KIND,"supports":[openbindings_kind_description::CHECK_SOURCE,openbindings_source_pull::PULL_SOURCE,openbindings_invocation::INVOKE_BINDING],"provider":"built-in","preview":true}],"unasked":[]})
    );
}

#[tokio::test]
async fn j13_embedded_source_four_operations_two_schemas_four_bindings_excluded_webhook() {
    let r = kinds::registry();
    let provider = r.get(KIND).unwrap();
    let check = CheckSourceRequest::new(KIND, Some(value(&data())), None).unwrap();
    let source = provider
        .descriptor()
        .check_source(check, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(
        source.description().unwrap().as_str(),
        Some("Task Manager API 1.4.0")
    );
    assert_eq!(
        source.data().unwrap().semantic_eq(&value(&data())),
        Some(true)
    );
    let doc = Document::parse(original().to_string())
        .unwrap()
        .validate()
        .unwrap()
        .conformant()
        .unwrap();
    let puller = provider.puller().unwrap();
    let (result, after) = puller
        .pull_source(
            PullRequest::new(doc.clone(), "httpApi"),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(doc.operations().is_empty());
    assert_eq!(after.operations().len(), 4);
    assert_eq!(after.bindings().unwrap().len(), 4);
    assert_eq!(after.schemas().unwrap().len(), 2);
    let raw: Value = serde_json::from_slice(result.value().value().bytes()).unwrap();
    assert_eq!(
        raw["report"]["omitted"],
        json!([{"status":"excluded","reasonCode":"example.openapi.webhooks",
        "message":"Webhooks are not callable targets.","rule":"example.openapi@1 section 3","details":{"webhook":"taskCompleted"}}])
    );
    assert_eq!(
        raw["additions"]["bindings"]["createTask.httpApi"]["data"],
        json!({"target":"#/paths/~1tasks/post"})
    );
    assert_eq!(
        raw["additions"]["operations"]["createTask"]["output"]["anyOf"][0]["$ref"],
        "#/schemas/Task"
    );
    let (again, _) = puller
        .pull_source(PullRequest::new(after, "httpApi"), CancellationToken::new())
        .await
        .unwrap();
    let again: Value = serde_json::from_slice(again.value().value().bytes()).unwrap();
    assert_eq!(again["additions"], json!({}));
    assert_eq!(again["report"]["existing"].as_array().unwrap().len(), 6);
    assert!(
        again["report"]["existing"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["status"] == "current")
    );
}

#[tokio::test]
async fn invalid_source_forms_return_safe_check_rejections() {
    let r = kinds::registry();
    let checker = r.get(KIND).unwrap().descriptor();
    for src in [
        None,
        Some(json!(null)),
        Some(json!({})),
        Some(json!({"artifact":[],"x":1})),
        Some(json!({"origin":"file:///secret"})),
        Some(json!({"fetch":"https://user:secret@example.org/openapi.json"})),
        Some(
            json!({"artifact":{"openapi":"3.0.3","info":{"title":"secret","version":"1"},"paths":{}}}),
        ),
    ] {
        let e = checker
            .check_source(
                CheckSourceRequest::new(KIND, src.as_ref().map(value), None).unwrap(),
                CancellationToken::new(),
            )
            .await
            .unwrap_err();
        let KindError::Provider(CheckFailure::Rejected(r)) = e else {
            panic!("expected kind rejection")
        };
        assert!(!r.value().value().text().contains("secret"));
    }
}

#[tokio::test]
async fn public_role_boundary_is_lazy_and_cancellable() {
    let r = kinds::registry();
    let p = r.get(KIND).unwrap();
    assert_eq!(p.origin(), "built-in");
    assert_eq!(r.iter().len(), 1);
    assert!(p.invoker().is_some());
    let control = CancellationToken::new();
    control.cancel();
    assert!(matches!(
        p.descriptor().list_kinds(control).await,
        Err(KindError::Cancelled)
    ));
}

async fn pull(v: &Value, source: &str) -> (Value, Value) {
    let original = Document::parse(v.to_string())
        .unwrap()
        .validate()
        .unwrap()
        .conformant()
        .unwrap();
    let registry = kinds::registry();
    let (result, prospective) = registry
        .get(KIND)
        .unwrap()
        .puller()
        .unwrap()
        .pull_source(PullRequest::new(original, source), CancellationToken::new())
        .await
        .unwrap();
    (
        serde_json::from_slice(result.value().value().bytes()).unwrap(),
        serde_json::from_str(prospective.value().text()).unwrap(),
    )
}
fn row<'a>(report: &'a Value, field: &str, key: &str) -> &'a Value {
    report["report"]["existing"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s[field] == key)
        .unwrap()
}

#[tokio::test]
async fn j11_stale_slots_moved_target_and_unmatched_are_proposals_against_the_original() {
    let mut v = original();
    let artifact = &mut v["sources"]["httpApi"]["data"]["artifact"];
    let old = artifact.clone();
    artifact["paths"]["/tasks"]["post"]["requestBody"]["content"]["application/json"]["schema"]["additionalProperties"] =
        json!(false);
    artifact["paths"]["/tasks/{id}/complete"] = artifact["paths"]
        .as_object_mut()
        .unwrap()
        .remove("/tasks/{id}/done")
        .unwrap();
    artifact["paths"]
        .as_object_mut()
        .unwrap()
        .remove("/tasks/{id}");
    let (_, mut current) = pull(&v, "httpApi").await;
    let mut new = old;
    let schema =
        &mut new["paths"]["/tasks"]["post"]["requestBody"]["content"]["application/json"]["schema"];
    schema["properties"]["dueDate"] = json!({"type":"string"});
    schema["additionalProperties"] = json!(false);
    current["sources"]["httpApi"]["data"]["artifact"] = new;
    current["bindings"]["createTask.httpApi"]["preference"] = json!(10);
    current["bindings"]["createTask.httpApi"]["idempotent"] = json!(false);
    current["bindings"]["gone"] = json!({"source":"httpApi","operation":"listTasks","data":{"target":"#/paths/~1noLongerThere/post"}});
    let (result, after) = pull(&current, "httpApi").await;
    let gone = row(&result, "binding", "gone");
    assert_eq!(gone["status"], "unmatched");
    // The kind cannot tell whether the source ever offered the target.
    assert_eq!(
        gone["message"],
        "The source offers no operation at this binding's target."
    );
    let created = row(&result, "binding", "createTask.httpApi");
    assert_eq!(created["status"], "stale");
    assert_eq!(created["change"], "non-breaking");
    assert_eq!(
        created["proposal"]
            .as_object()
            .unwrap()
            .keys()
            .collect::<Vec<_>>(),
        ["input"]
    );
    let moved = row(&result, "binding", "completeTask.httpApi");
    assert_eq!(moved["change"], "non-breaking");
    assert_eq!(
        moved["proposal"],
        json!({"data":{"target":"#/paths/~1tasks~1{id}~1done/post"}})
    );
    assert_eq!(
        row(&result, "binding", "listTasks.httpApi")["status"],
        "current"
    );
    assert_eq!(
        after["bindings"]["completeTask.httpApi"],
        current["bindings"]["completeTask.httpApi"]
    );
    assert_eq!(
        result["report"]["added"],
        json!([{"binding":"deleteTask.httpApi","operation":"deleteTask"}])
    );
}

#[tokio::test]
async fn alias_reuse_and_named_schema_conflict_use_the_sdk_comparison_profile() {
    let (_, mut original) = pull(&original(), "httpApi").await;
    original["sources"]["second"] = original["sources"]["httpApi"].clone();
    let mut renamed = original["operations"]
        .as_object_mut()
        .unwrap()
        .remove("createTask")
        .unwrap();
    renamed["aliases"] = json!(["createTask"]);
    renamed["input"]["description"] = json!("Authored annotation.");
    original["operations"]["renamed"] = renamed;
    original["bindings"]["createTask.httpApi"]["operation"] = json!("renamed");
    let (r, _) = pull(&original, "second").await;
    assert!(r["additions"].get("operations").is_none());
    assert!(
        r["report"]["added"]
            .as_array()
            .unwrap()
            .iter()
            .all(|v| v["reused"] == true)
    );
    assert_eq!(
        r["additions"]["bindings"]["createTask.second"]["operation"],
        "renamed"
    );
    original["schemas"]["Task"]["type"] = json!("array");
    let (r, _) = pull(&original, "second").await;
    let conflict = r["report"]["omitted"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["item"] == "operations/createTask")
        .unwrap();
    assert_eq!(conflict["status"], "conflict");
    assert_eq!(conflict["existing"], "schemas/Task");
    // The message names the entry that differs, not the item left out.
    assert_eq!(
        conflict["message"],
        "The operation needs schemas/Task, and the document's schemas/Task differs from the source's."
    );
    assert_eq!(conflict["offered"]["type"], "object");
    assert!(
        r["additions"]["bindings"]
            .get("createTask.second")
            .is_none()
    );
    let (r, _) = pull(&original, "httpApi").await;
    assert_eq!(
        row(&r, "binding", "createTask.httpApi")["status"],
        "current"
    );
    assert_eq!(row(&r, "schema", "Task")["status"], "stale");
}

#[tokio::test]
async fn added_operations_carry_the_summary_and_description_and_conflicts_name_their_schemas() {
    let mut v = original();
    let paths = &mut v["sources"]["httpApi"]["data"]["artifact"]["paths"];
    paths["/tasks"]["get"]["summary"] = json!("List tasks");
    paths["/tasks"]["get"]["description"] = json!("Every task, newest first.");
    paths["/tasks"]["post"]["summary"] = json!("Create a task");
    paths["/tasks"]["post"]["description"] = json!("Create a task");
    paths["/tasks/{id}"]["delete"]["description"] = json!("Delete a task for good.");
    let (r, _) = pull(&v, "httpApi").await;
    let operations = &r["additions"]["operations"];
    assert_eq!(
        operations["listTasks"]["description"],
        "List tasks\n\nEvery task, newest first."
    );
    assert_eq!(operations["createTask"]["description"], "Create a task");
    assert_eq!(
        operations["deleteTask"]["description"],
        "Delete a task for good."
    );
    assert!(operations["completeTask"].get("description").is_none());
    // An operation of the document under the same name, with other schemas.
    let (_, mut pulled) = pull(&original(), "httpApi").await;
    pulled["operations"]["listTasks"]["output"] = json!({"type":"string"});
    pulled["bindings"]
        .as_object_mut()
        .unwrap()
        .remove("listTasks.httpApi");
    let (r, _) = pull(&pulled, "httpApi").await;
    let conflict = r["report"]["omitted"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["item"] == "operations/listTasks")
        .unwrap();
    assert_eq!(conflict["existing"], "operations/listTasks");
    assert_eq!(
        conflict["message"],
        "The source offers different input or output schemas under an existing name."
    );
}

#[tokio::test]
async fn unresolved_refs_streams_and_callbacks_are_explained_without_duplicate_bindings() {
    let (_, mut v) = pull(&original(), "httpApi").await;
    let paths = &mut v["sources"]["httpApi"]["data"]["artifact"]["paths"];
    paths["/tasks"]["get"]["responses"]["200"]["content"] =
        json!({"text/event-stream":{"schema":{"type":"string"}}});
    paths["/tasks"]["post"]["callbacks"] = json!({});
    paths["/never"] = json!({"get":{"operationId":"unknownSchema","responses":{"200":{"description":"a","content":{"application/json":{"schema":{"$ref":"https://example.com/external.json"}}}}}}});
    let (r, _) = pull(&v, "httpApi").await;
    for key in ["createTask.httpApi", "listTasks.httpApi"] {
        let entry = row(&r, "binding", key);
        assert_eq!(entry["status"], "unassessed");
        assert!(entry["reasonCode"].is_string());
    }
    assert_eq!(r["additions"], json!({}));
    assert!(
        r["report"]["omitted"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["item"] == "operations/unknownSchema"
                && v["status"] == "implementation-unsupported")
    );
}

fn schema_accepts(schema: JsonValue, instance: &JsonValue) -> bool {
    use openbindings::{ExternalSchema, ExternalSchemas, ValueOutcome};
    let uri = "urn:test:ob:kind-schema";
    let schemas = ExternalSchemas::new([ExternalSchema {
        uri: uri.into(),
        document: schema,
    }])
    .unwrap();
    let prepared = schemas
        .prepare(
            uri,
            &openbindings_json_schema_evaluator::DefaultEvaluator::new(),
        )
        .unwrap();
    match prepared.evaluate(instance) {
        ValueOutcome::Satisfies => true,
        ValueOutcome::Fails { .. } => false,
        unknown => panic!("schema gave no verdict: {unknown:?}"),
    }
}

#[test]
fn versioned_reports_and_both_published_data_schemas_validate_real_values() {
    let listing = JsonValue::parse(out(&["kind", "-F", "json"])).unwrap();
    let descriptor = JsonValue::parse(out(&["kind", KIND, "-F", "json"])).unwrap();
    let none = ob(&["kind", "example.grpc@1", "-F", "json"]);
    let none = JsonValue::parse(none.stdout).unwrap();
    let schema = include_str!("../schemas/reports/v1/kind.json");
    for report in [&listing, &descriptor, &none] {
        assert!(schema_accepts(JsonValue::parse(schema).unwrap(), report));
    }
    let source = descriptor.get("sourceData").unwrap().to_owned();
    let binding = descriptor.get("bindingData").unwrap().to_owned();
    for d in [
        data(),
        json!({"origin":"https://example.org/spec"}),
        json!({"fetch":"http://api.test/file?version=2"}),
    ] {
        assert!(schema_accepts(source.clone(), &value(&d)));
    }
    for d in [
        json!({}),
        json!({"origin":"https://u:p@example.test/path"}),
        json!({"origin":"file:///private"}),
        json!({"fetch":"https://test/a","artifact":{}}),
    ] {
        assert!(!schema_accepts(source.clone(), &value(&d)));
    }
    assert!(schema_accepts(
        binding.clone(),
        &value(&json!({"target":"#/paths/~1tasks~1{id}/delete"}))
    ));
    for d in [
        json!({}),
        json!({"target":"/tasks"}),
        json!({"target":"#/paths/~1a~2/get"}),
        json!({"target":"#/paths/~1tasks/GET"}),
        json!({"target":"#/paths/~1tasks/get","other":1}),
    ] {
        assert!(!schema_accepts(binding.clone(), &value(&d)));
    }
}

#[tokio::test]
#[ignore = "requires permission to bind and connect to a loopback TCP socket"]
async fn native_artifact_fetch_and_operation_use_the_supplied_http_transport() {
    use openbindings_invocation::{BindingInvokerExt, BindingRequest, OutputEvent};
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
    };
    let socket = TcpListener::bind("127.0.0.1:0").unwrap();
    let host = format!("http://{}", socket.local_addr().unwrap());
    let mut spec: Value = serde_json::from_str(ARTIFACT).unwrap();
    spec["servers"] = json!([{"url":host}]);
    let serve = std::thread::spawn(move || {
        for (path, body) in [("/spec", spec.to_string()), ("/tasks", "[]".into())] {
            let (mut stream, _) = socket.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut first = String::new();
            reader.read_line(&mut first).unwrap();
            assert_eq!(first, format!("GET {path} HTTP/1.1\r\n"));
            for line in reader.lines() {
                if line.unwrap().is_empty() {
                    break;
                }
            }
            write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
        }
    });
    let registry = kinds::registry();
    let p = registry.get(KIND).unwrap();
    let checked = p
        .descriptor()
        .check_source(
            CheckSourceRequest::new(
                KIND,
                Some(value(&json!({"fetch":format!("{host}/spec")}))),
                None,
            )
            .unwrap(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let mut v = original();
    v["sources"]["httpApi"] = serde_json::from_slice(checked.value().value().bytes()).unwrap();
    let doc = Document::parse(v.to_string())
        .unwrap()
        .validate()
        .unwrap()
        .conformant()
        .unwrap();
    let (_, after) = p
        .puller()
        .unwrap()
        .pull_source(PullRequest::new(doc, "httpApi"), CancellationToken::new())
        .await
        .unwrap();
    let invoker = p.invoker().unwrap();
    let (mut input, mut output) = invoker
        .invoke(
            BindingRequest::new(after, "listTasks.httpApi"),
            CancellationToken::new(),
        )
        .unwrap()
        .split();
    input.close();
    assert!(matches!(output.next().await,Some(OutputEvent::Output(v)) if v.text()=="[]"));
    assert!(matches!(output.next().await, Some(OutputEvent::Complete)));
    serve.join().unwrap();
}

#[tokio::test]
async fn schema_relocation_visits_schema_positions_and_preserves_literal_references() {
    let mut v = original();
    let artifact = &mut v["sources"]["httpApi"]["data"]["artifact"];
    let local = json!({"$ref":"#/components/schemas/Task"});
    let schema = json!({"type":"object","definitions":{"old":local},
        "dependencies":{"a":["b"],"b":local},"examples":[local],"const":local});
    artifact["paths"]["/tasks"]["post"]["requestBody"]["content"]["application/json"]["schema"] =
        schema;
    let (report, _) = pull(&v, "httpApi").await;
    let input = &report["additions"]["operations"]["createTask"]["input"];
    let relocated = json!({"$ref":"#/schemas/Task"});
    assert_eq!(input["definitions"]["old"], relocated);
    assert_eq!(input["dependencies"]["b"], relocated);
    assert_eq!(input["dependencies"]["a"], json!(["b"]));
    assert_eq!(input["examples"][0], local);
    assert_eq!(input["const"], local);
}

#[tokio::test]
async fn unsupported_or_malformed_media_do_not_turn_an_operation_into_an_empty_response() {
    for content in [
        json!({"application/*+json":{}}),
        json!({"broken+json":{}}),
        json!(42),
    ] {
        let mut v = original();
        let paths = &mut v["sources"]["httpApi"]["data"]["artifact"]["paths"];
        paths["/tasks"]["get"]["responses"]["200"]["content"] = content;
        let (r, _) = pull(&v, "httpApi").await;
        assert!(r["additions"]["operations"].get("listTasks").is_none());
        assert!(r["additions"]["operations"].get("createTask").is_some());
        assert!(
            r["report"]["omitted"]
                .as_array()
                .unwrap()
                .iter()
                .any(|o| o["item"] == "operations/listTasks")
        );
    }
}

#[tokio::test]
async fn output_alternatives_keep_declaration_order_and_drop_json_equal_repeats() {
    let mut v = original();
    let paths = &mut v["sources"]["httpApi"]["data"]["artifact"]["paths"];
    let media =
        |schema: Value| json!({"description":"r","content":{"application/json":{"schema":schema}}});
    paths["/tasks"]["get"]["responses"] = json!({
        "200": media(json!({"type":"object","minProperties":1})),
        "201": media(json!({"type":"array"})),
        "400": media(json!({"minProperties":1.0,"type":"object"})),
        "default": {"description":"r","content":{"application/problem+json":{"schema":{"type":"array"}}}}
    });
    let (r, _) = pull(&v, "httpApi").await;
    assert_eq!(
        r["additions"]["operations"]["listTasks"]["output"],
        json!({"anyOf":[{"type":"object","minProperties":1},{"type":"array"}]})
    );
}

#[tokio::test]
async fn malformed_operation_and_component_schemas_leave_independent_offers_usable() {
    let mut v = original();
    let artifact = &mut v["sources"]["httpApi"]["data"]["artifact"];
    artifact["components"]["schemas"]["Bad"] = json!({"type":99});
    artifact["paths"]["/tasks"]["get"]["responses"]["200"]["content"]["application/json"]["schema"] =
        json!({"required":42});
    artifact["paths"]["/bad"] = json!({"get":{"operationId":"bad","responses":{"200":{
        "description":"bad","content":{"application/json":{"schema":{"$ref":"#/components/schemas/Bad"}}}
    }}}});
    let (r, _) = pull(&v, "httpApi").await;
    let omitted = r["report"]["omitted"].as_array().unwrap();
    for invalid in ["operations/listTasks", "schemas/Bad"] {
        assert!(
            omitted
                .iter()
                .any(|row| row["item"] == invalid && row["status"] == "invalid")
        );
    }
    assert!(omitted.iter().any(|row| row["item"] == "operations/bad"));
    assert!(r["additions"]["operations"].get("createTask").is_some());
    assert!(r["additions"]["operations"].get("bad").is_none());
}

#[tokio::test]
async fn an_unassessed_binding_or_ambiguous_old_targets_never_gain_a_duplicate() {
    let (_, mut v) = pull(&original(), "httpApi").await;
    let b = v["bindings"]
        .as_object_mut()
        .unwrap()
        .remove("listTasks.httpApi")
        .unwrap();
    v["bindings"]["authored"] = b.clone();
    v["bindings"]["authored"]["data"] = json!({"broken":true});
    let (r, _) = pull(&v, "httpApi").await;
    assert_eq!(row(&r, "binding", "authored")["status"], "unassessed");
    assert_eq!(r["additions"], json!({}));

    v["bindings"]["other"] = b;
    for (key, address) in [
        ("authored", "#/paths/~1old/get"),
        ("other", "#/paths/~1older/get"),
    ] {
        v["bindings"][key]["data"] = json!({"target":address});
    }
    let (r, _) = pull(&v, "httpApi").await;
    assert_eq!(r["additions"], json!({}));
    assert_eq!(row(&r, "binding", "authored")["status"], "unassessed");
    assert_eq!(row(&r, "binding", "other")["status"], "unassessed");
}

#[tokio::test]
async fn unnamed_operations_keep_stable_names_and_escaped_targets_across_pulls() {
    let mut v = original();
    let paths = &mut v["sources"]["httpApi"]["data"]["artifact"]["paths"];
    let op = json!({"responses":{"204":{"description":"done"}}});
    paths["/a~b/c"] = json!({"head":op});
    for path in ["/one", "/two"] {
        paths[path] =
            json!({"get":{"operationId":"collision","responses":{"204":{"description":"done"}}}});
    }
    // Readable when unique; the exact hex form when two unnamed operations,
    // or an unnamed one and an operation ID, would offer the same name.
    paths["/x-y"] = json!({"get":op});
    paths["/x/y"] = json!({"get":op});
    paths["/tasks/{id}/notes"] = json!({"get":op});
    paths["/notes"] =
        json!({"get":{"operationId":"getNotes","responses":{"204":{"description":"done"}}}});
    paths["/notes/"] = json!({"get":op});
    paths["/café"] = json!({"get":op});
    let (r, after) = pull(&v, "httpApi").await;
    let operations = r["additions"]["operations"].as_object().unwrap();
    for name in [
        "getTasksIdNotes",
        "getNotes",
        "http.get.2f782d79",
        "http.get.2f782f79",
        "http.get.2f6e6f7465732f",
        "http.get.2f636166c3a9",
    ] {
        assert!(operations.contains_key(name), "{name}: {operations:?}");
    }
    let key = "headABC.httpApi";
    assert_eq!(
        r["additions"]["bindings"][key]["data"],
        json!({"target":"#/paths/~1a~0b~1c/head"})
    );
    assert!(r["additions"]["operations"].get("collision").is_none());
    let omitted = r["report"]["omitted"].as_array().unwrap();
    assert_eq!(
        omitted
            .iter()
            .filter(|row| row["item"] == "operations/collision" && row["status"] == "invalid")
            .count(),
        2
    );
    let (r, _) = pull(&after, "httpApi").await;
    assert_eq!(r["additions"], json!({}));
    assert_eq!(row(&r, "binding", key)["status"], "current");
}

// Loopback tests imported from the kind review (rv-kinds/ob/tests/review_e2e.rs),
// driving check, pull and invoke through the public SDK roles against a real
// local HTTP API (tests/support/http_api.rs).
#[path = "support/http_api.rs"]
mod http_api;
mod e2e {
    use super::{KIND, http_api::Api, value};
    use openbindings::{ConformantDocument, Document};
    use openbindings_cli::kinds;
    use openbindings_context::Context;
    use openbindings_invocation::{BindingInvokerExt, BindingRequest, OutputEvent};
    use openbindings_kind_description::CancellationToken;
    use openbindings_source_pull::{PullRequest, SourcePullerExt};
    use serde_json::{Value, json};

    pub(super) async fn pull(data: Value) -> (Value, ConformantDocument) {
        let original = Document::parse(
            json!({"openbindings":"0.2.0","operations":{},"sources":{"api":{"kind":KIND,"data":data}}})
                .to_string(),
        )
        .unwrap()
        .validate()
        .unwrap()
        .conformant()
        .unwrap();
        let registry = kinds::registry();
        let (result, after) = registry
            .get(KIND)
            .unwrap()
            .puller()
            .unwrap()
            .pull_source(PullRequest::new(original, "api"), CancellationToken::new())
            .await
            .unwrap();
        (
            serde_json::from_slice(result.value().value().bytes()).unwrap(),
            after,
        )
    }

    /// Output values and the terminal frame, as `OUTPUT <json>`, `COMPLETE`
    /// or `ERROR <code> <data>`.
    pub(super) async fn invoke(
        after: &ConformantDocument,
        binding: &str,
        input: Option<Value>,
        context: Option<Value>,
    ) -> Vec<String> {
        let registry = kinds::registry();
        let mut req = BindingRequest::new(after.clone(), binding);
        if let Some(c) = context {
            req = req.with_context(Context::try_from(value(&c)).unwrap());
        }
        let (mut i, mut o) = registry
            .get(KIND)
            .unwrap()
            .invoker()
            .unwrap()
            .invoke(req, CancellationToken::new())
            .unwrap()
            .split();
        if let Some(v) = input {
            let _ = i.send(value(&v)).await;
        }
        i.close();
        let mut out = Vec::new();
        while let Some(ev) = o.next().await {
            out.push(match ev {
                OutputEvent::Output(v) => format!("OUTPUT {}", v.text()),
                OutputEvent::Complete => "COMPLETE".into(),
                OutputEvent::Error(e) => format!(
                    "ERROR {} {}",
                    e.code(),
                    e.data().map(|d| d.text().to_owned()).unwrap_or_default()
                ),
                _ => continue,
            });
        }
        out
    }

    #[tokio::test]
    #[ignore = "requires permission to bind and connect to a loopback TCP socket"]
    async fn live_document_cannot_silently_move_anonymous_calls_to_another_host() {
        let api = Api::start();
        let (_, after) = pull(json!({"origin": format!("{}/spec.json", api.base())})).await;
        api.move_server(true);
        let out = invoke(
            &after,
            "listItems.api",
            Some(json!({"X-Trace":"user-data"})),
            None,
        )
        .await;
        assert!(
            api.seen().iter().all(|s| s.listener == "main"),
            "call went to a host the user never saw: {out:?}"
        );
        assert!(out[0].starts_with("ERROR CONTEXT_REQUIRED"), "{out:?}");
        assert!(out[0].contains("serverOrigin"), "{out:?}");
        // Naming the other origin in context permits it, and only it.
        let out = invoke(
            &after,
            "listItems.api",
            None,
            Some(json!({"serverOrigin": api.other_base()})),
        )
        .await;
        assert!(out[0].contains("OTHER-HOST"), "{out:?}");
        api.move_server(false);
        let out = invoke(
            &after,
            "listItems.api",
            None,
            Some(json!({"serverOrigin": api.other_base()})),
        )
        .await;
        // Refused before sending: the call had no effect.
        assert_eq!(
            out,
            [format!(
                "ERROR ERR_REFUSED \"The request would go to 127.0.0.1:{}, outside the supplied HTTP API origin.\"",
                api.main
            )]
        );
    }

    #[tokio::test]
    #[ignore = "requires permission to bind and connect to a loopback TCP socket"]
    async fn json_plus_xml_response_is_offered_and_asks_for_json() {
        let api = Api::start();
        let (report, after) = pull(json!({"origin": format!("{}/spec.json", api.base())})).await;
        assert!(
            report["additions"]["operations"].get("jsonOrXml").is_some(),
            "operation with application/json + application/xml response omitted: {}",
            report["report"]["omitted"]
        );
        let added = report["report"]["added"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["binding"] == "jsonOrXml.api")
            .unwrap();
        assert_eq!(
            added["lossy"],
            json!([{"reasonCode":"example.openapi.media",
                "message":"Response media this implementation cannot decode are left out of the output and not requested.",
                "details":{"status":"200","media":["application/xml"]}}])
        );
        let out = invoke(&after, "jsonOrXml.api", None, None).await;
        assert!(out[0].starts_with("ERROR example.openapi.media"), "{out:?}");
        let sent = api.seen().pop().unwrap();
        assert_eq!(sent.header("accept"), Some("application/json"));
    }

    #[tokio::test]
    #[ignore = "requires permission to bind and connect to a loopback TCP socket"]
    async fn requests_name_the_media_they_accept() {
        let api = Api::start();
        let (_, after) = pull(json!({"origin": format!("{}/spec.json", api.base())})).await;
        let out = invoke(&after, "listItems.api", None, None).await;
        assert!(out[0].starts_with("OUTPUT"), "{out:?}");
        let sent = api.seen().pop().unwrap();
        assert_eq!(sent.target, "/api/items");
        assert_eq!(sent.header("accept"), Some("application/json"));
        let agent = format!("ob/{}", env!("CARGO_PKG_VERSION"));
        assert!(
            api.seen()
                .iter()
                .all(|s| s.header("user-agent") == Some(&agent))
        );
    }

    #[tokio::test]
    #[ignore = "requires permission to bind and connect to a loopback TCP socket"]
    async fn yaml_documents_load_and_size_limit_hits_say_so() {
        use openbindings_kind_description::{CheckSourceRequest, SourceCheckerExt};
        let api = Api::start();
        let server = format!("{}/api", api.base());
        api.serve_document(
            "application/yaml",
            format!(
                "openapi: 3.1.0\ninfo: {{title: YAML API, version: '1'}}\nservers: [{{url: '{server}'}}]\npaths:\n  /huge:\n    get:\n      operationId: huge\n      responses:\n        '200': {{description: big, content: {{application/json: {{}}}}}}\n"
            ),
        );
        let url = format!("{}/custom", api.base());
        let registry = kinds::registry();
        let checked = registry
            .get(KIND)
            .unwrap()
            .descriptor()
            .check_source(
                CheckSourceRequest::new(KIND, Some(value(&json!({"fetch": url}))), None).unwrap(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(checked.description().unwrap().as_str(), Some("YAML API 1"));
        let (_, after) = pull(json!({"origin": url})).await;
        let out = invoke(&after, "huge.api", None, None).await;
        assert_eq!(
            out,
            [format!(
                "ERROR example.openapi.too-large \"The response from 127.0.0.1:{} (HTTP 200) exceeds the 4 MiB limit.\"",
                api.main
            )]
        );
    }

    #[tokio::test]
    #[ignore = "requires permission to bind and connect to a loopback TCP socket"]
    async fn diagnostics_name_their_cause() {
        use openbindings_kind_description::{
            CheckFailure, CheckSourceRequest, KindError, SourceCheckerExt,
        };
        let api = Api::start();
        let (_, after) = pull(json!({"origin": format!("{}/spec.json", api.base())})).await;
        let at = format!("127.0.0.1:{}", api.main);
        for (binding, expected) in [
            (
                "malformed.api",
                format!(
                    "ERROR example.openapi.malformed \"The response from {at} (HTTP 200) is not well-formed for its content type application/json (5 bytes).\""
                ),
            ),
            (
                "deep.api",
                format!(
                    "ERROR example.openapi.too-deep \"The response from {at} (HTTP 200) nests values more than 64 levels deep.\""
                ),
            ),
            (
                "undeclared.api",
                format!(
                    "ERROR example.openapi.status \"{at} answered HTTP 500, which the operation does not declare.\""
                ),
            ),
            (
                "redirected.api",
                format!(
                    "ERROR example.openapi.redirected \"{at} redirected the call (HTTP 307), and this kind does not follow redirects.\""
                ),
            ),
        ] {
            assert_eq!(invoke(&after, binding, None, None).await, [expected]);
        }
        let registry = kinds::registry();
        let data = json!({"origin": format!("{}/moved-spec.json", api.base())});
        let KindError::Provider(CheckFailure::Operational(e)) = registry
            .get(KIND)
            .unwrap()
            .descriptor()
            .check_source(
                CheckSourceRequest::new(KIND, Some(value(&data)), None).unwrap(),
                CancellationToken::new(),
            )
            .await
            .unwrap_err()
        else {
            panic!("expected an operational failure")
        };
        assert_eq!(
            e.to_string(),
            format!(
                "{at} redirected the request for the OpenAPI document (HTTP 302), and this kind does not follow redirects. Use the URL it redirects to."
            )
        );
    }

    #[tokio::test]
    #[ignore = "requires permission to bind and connect to a loopback TCP socket"]
    async fn a_call_that_cannot_connect_names_the_host_under_the_unreachable_code() {
        // A port nothing listens on: bind it, then let it go.
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
        let mut artifact = super::http_api::document(&format!("http://127.0.0.1:{port}/api"));
        artifact["paths"] = json!({"/items":artifact["paths"]["/items"].clone()});
        std::fs::write(
            dir.path().join("down.obi.json"),
            json!({"openbindings":"0.2.0","operations":{"listItems":{}},
                "sources":{"api":{"kind":KIND,"data":{"artifact":artifact}}},
                "bindings":{"listItems.api":{"operation":"listItems","source":"api",
                    "data":{"target":"#/paths/~1items/get"}}}})
            .to_string(),
        )
        .unwrap();
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_ob"))
            .args(["invoke", "down.obi.json", "listItems", "--frames"])
            .current_dir(dir.path())
            .env("OB_CONFIG_DIR", dir.path().join("config"))
            .output()
            .unwrap();
        // Nothing was sent: the kind's own code says so, and ob's invoke
        // maps it to its network-failure status, exit 2.
        assert_eq!(out.status.code(), Some(2), "{out:?}");
        assert_eq!(
            String::from_utf8(out.stdout).unwrap(),
            format!(
                "{{\"kind\":\"error\",\"error\":{{\"code\":\"example.openapi.unreachable\",\"data\":\"Could not connect to 127.0.0.1:{port}, so the request was not sent.\"}}}}\n"
            )
        );
        // The same for the document read of a live source, through check.
        use openbindings_kind_description::{
            CheckFailure, CheckSourceRequest, KindError, SourceCheckerExt,
        };
        let data = json!({"origin": format!("http://127.0.0.1:{port}/spec.json")});
        let KindError::Provider(CheckFailure::Operational(e)) = kinds::registry()
            .get(KIND)
            .unwrap()
            .descriptor()
            .check_source(
                CheckSourceRequest::new(KIND, Some(value(&data)), None).unwrap(),
                CancellationToken::new(),
            )
            .await
            .unwrap_err()
        else {
            panic!("expected an operational failure")
        };
        assert_eq!(
            e.to_string(),
            format!("Could not connect to 127.0.0.1:{port} to read the OpenAPI document.")
        );
    }

    #[test]
    #[ignore = "requires permission to bind and connect to a loopback TCP socket"]
    fn ob_invoke_reads_a_live_document_once_per_call() {
        let api = Api::start();
        let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
        let doc = dir.path().join("review.obi.json");
        std::fs::write(
            &doc,
            json!({"openbindings":"0.2.0","operations":{"listItems":{}},
                "sources":{"api":{"kind":KIND,"data":{"origin":format!("{}/spec.json", api.base())}}},
                "bindings":{"listItems.api":{"operation":"listItems","source":"api",
                    "data":{"target":"#/paths/~1items/get"}}}})
            .to_string(),
        )
        .unwrap();
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_ob"))
            .args(["invoke", doc.to_str().unwrap(), "listItems"])
            .env("OB_CONFIG_DIR", dir.path().join("config"))
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        let seen = api
            .seen()
            .iter()
            .map(|s| s.target.clone())
            .collect::<Vec<_>>();
        assert_eq!(seen, ["/spec.json", "/api/items"]);
    }
}
