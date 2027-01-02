use openbindings::JsonValue;
use openbindings_cli::kinds;
use openbindings_kind_description::{
    CancellationToken, DescribeKindRequest, KindDescriptorExt, KindError,
};
use openbindings_openapi::{
    Cancellation, KIND_20, KIND_30, KIND_31, KIND_32, Outcome, transport::PreparedRequest,
};
use serde_json::{Value, json};
use std::process::{Command, Output};

#[path = "support/warnings.rs"]
mod warnings;

const KIND: &str = KIND_31;
const GRAPH: &str = "local.operation-graph.r1";
const HEAD: &str = "KIND                       SUPPORTS               PROVIDER
local.openapi-3.2.r5       check, pull, invoke    built in (preview)
local.openapi-3.1.r4       check, pull, invoke    built in (preview)
local.openapi-3.0.r4       check, pull, invoke    built in (preview)
local.openapi-2.0.r4       check, pull, invoke    built in (preview)
local.usage-7.7.r2         check, invoke          built in (preview)
";
const GRAPH_ROW: &str = "local.operation-graph.r1   invoke                 built in (preview)\n";
/// What ob has built in, as ob lists it.
fn listed() -> String {
    let (mcp, literal) = (kinds::MCP_KIND, kinds::LITERAL_KIND);
    format!(
        "{HEAD}{mcp:<27}check, pull, invoke    built in (preview)\n{GRAPH_ROW}\
         {literal:<27}check, invoke          built in (preview)\n\
         local.jsonata.r2           check, invoke          built in (preview)\n"
    )
}
const DESCRIPTION: &str = include_str!("fixtures/kinds/tasks.openapi.json");

/// ob with no registrations: a per-user state directory that holds none,
/// never the user's own.
fn ob(args: &[&str]) -> Output {
    let output = Command::new(env!("CARGO_BIN_EXE_ob"))
        .env(
            "OB_CONFIG_DIR",
            std::env::temp_dir().join(format!("ob-test-config-{}", std::process::id())),
        )
        .args(args)
        .output()
        .unwrap();
    warnings::check(&output.stdout, &output.stderr);
    output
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
/// The transport of ob's built-in kinds in these tests, which check and
/// describe, and so send nothing.
async fn unsent(_: PreparedRequest, _: Cancellation) -> Outcome {
    unreachable!("a check or a description sends nothing")
}
fn data() -> Value {
    json!({"document":serde_json::from_str::<Value>(DESCRIPTION).unwrap()})
}
fn original() -> Value {
    json!({"openbindings":"0.2.0","operations":{},"sources":{"httpApi":{"kind":KIND,"data":data()}}})
}

#[test]
fn j27_description_and_j29_builtin_table() {
    assert_eq!(out(&["kind"]), listed());
    // J27: the description, then the provider ob would use for each job.
    assert_eq!(
        out(&["kind", KIND]),
        include_str!("fixtures/kinds/j27-describe.txt")
    );
    // Kinds are compared whole. A kind close to a supported one gets a
    // did-you-mean: another case, or a word of its name.
    for (unknown, hint) in [
        ("example.grpc@1", ""),
        ("example.mcp@1", ""),
        (
            "Local.openapi-3.1.r4",
            "hint: did you mean local.openapi-3.1.r4?\nhint: did you mean local.openapi-3.0.r4?\nhint: did you mean local.openapi-3.2.r5?\nhint: did you mean local.openapi-2.0.r4?\n",
        ),
        (
            "openapi",
            "hint: did you mean local.openapi-3.2.r5?\nhint: did you mean local.openapi-3.1.r4?\nhint: did you mean local.openapi-3.0.r4?\nhint: did you mean local.openapi-2.0.r4?\n",
        ),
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

/// A document binding `op` to the embedded fixture through each path and
/// method.
fn bound(targets: &[(&str, &str)]) -> Value {
    let mut v = original();
    v["operations"]["op"] = json!({});
    for (i, (path, method)) in targets.iter().enumerate() {
        v["bindings"][format!("op{i}.httpApi")] = json!({"operation":"op","source":"httpApi",
            "data":{"path":path,"method":method}});
    }
    v
}

#[test]
fn binding_checks_say_when_the_embedded_document_lacks_the_target() {
    let registry = kinds::registry_with_openapi(unsent);
    let provider = registry.get(KIND).unwrap();
    // The rule is given the conformant document and the binding's key, as
    // a call is, and reads the binding and its source there.
    let check = |source: Option<Value>, path: &str, method: &str| {
        let mut doc = json!({
            "openbindings": "0.2.0",
            "operations": {"op": {}},
            "sources": {"httpApi": {"kind": KIND}},
            "bindings": {"b": {"operation": "op", "source": "httpApi",
                "data": {"path": path, "method": method}}}
        });
        if let Some(source) = source {
            doc["sources"]["httpApi"]["data"] = source;
        }
        let doc = openbindings::validate_document(doc.to_string().as_bytes())
            .unwrap()
            .conformant()
            .unwrap();
        provider.check_binding(&doc, "b")
    };
    let problem = |source: Value, path: &str, method: &str| match check(Some(source), path, method)
    {
        kinds::BindingCheck::Problem(p) => Some((p.at().to_owned(), p.message)),
        _ => None,
    };
    assert_eq!(
        problem(data(), "/nope", "get"),
        Some((
            "/path".to_owned(),
            "the embedded OpenAPI document has no path /nope".to_owned()
        ))
    );
    assert_eq!(
        problem(data(), "/tasks", "put"),
        Some((
            "/method".to_owned(),
            "the embedded OpenAPI document has no PUT operation at /tasks".to_owned()
        ))
    );
    assert_eq!(
        check(Some(data()), "/tasks", "get"),
        kinds::BindingCheck::Met
    );
    // A source the kind cannot read leaves its bindings' targets
    // unchecked, and the check says why, with the kind's code.
    assert_eq!(
        check(None, "/nope", "get"),
        kinds::BindingCheck::NotChecked(kinds::Unchecked {
            at: "/path",
            what: "target",
            why: "holds a description this ob cannot read \
                  (openbindings.openapi.missing-source-data)"
                .into(),
            pull_checks: false,
            code: Some("openbindings.openapi.missing-source-data".into()),
        })
    );

    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let doc = dir.path().join("tasks.obi.json");
    let yaml = "openapi: 3.1.0
info: { title: Tasks, version: '1.0' }
paths:
  /tasks/{id}:
    delete:
      parameters:
        - { name: id, in: path, required: true, schema: { type: string } }
      responses:
        200: { description: Removed }
";
    for (format, source) in [
        ("JSON object", data()),
        ("JSON string", json!({"document": DESCRIPTION})),
        ("YAML string", json!({"document": yaml})),
    ] {
        let mut v = bound(&[("/nope", "get"), ("/tasks/{id}", "get")]);
        v["sources"]["httpApi"]["data"] = source;
        std::fs::write(&doc, serde_json::to_string_pretty(&v).unwrap()).unwrap();
        let result = ob_at(dir.path(), &["validate", "tasks.obi.json", "--kinds"]);
        assert_eq!(result.status.code(), Some(1), "{format}: {result:?}");
        let report = String::from_utf8(result.stdout).unwrap();
        for (binding, member, message) in [
            ("op0.httpApi", "path", "no path /nope"),
            ("op1.httpApi", "method", "no GET operation at /tasks/{id}"),
        ] {
            let expected = format!(
                ": local.openapi-3.1.r4: binding data: the embedded OpenAPI document has {message} (at /bindings/{binding}/data/{member})"
            );
            assert!(
                report
                    .lines()
                    .any(|finding| finding.starts_with("tasks.obi.json:")
                        && finding.ends_with(&expected)),
                "{format}: {report}"
            );
        }
    }
}

#[test]
fn binding_checks_warn_when_no_input_can_be_what_the_target_takes() {
    let registry = kinds::registry_with_openapi(unsent);
    let provider = registry.get(KIND).unwrap();
    let check = |input: Option<Value>, data: Value| {
        let mut v = original();
        v["operations"]["op"] = input.map_or(json!({}), |i| json!({"input": i}));
        v["schemas"] = json!({"Pet":{"type":"object"},"Name":{"$ref":"#/schemas/Text"},"Text":{"type":"string"}});
        provider
            .input_mismatch(
                Some(&value(&self::data())),
                &value(&data),
                value(&v).view(),
                "op",
            )
            .map(|m| m.sentence("the target"))
    };
    // Without a member map, the target takes the native HTTP request, an
    // object.
    let native = json!({"path":"/tasks/{id}","method":"delete"});
    let takes = "the target takes an object as its input (the native HTTP request: path, query, header, cookie and body), but operation op's input is";
    for (input, declared) in [
        (json!({"type":"string"}), "a string"),
        (json!({"$ref":"#/schemas/Name"}), "a string"),
        (json!({"type":["integer","null"]}), "an integer or null"),
    ] {
        assert_eq!(
            check(Some(input), native.clone()),
            Some(format!("{takes} {declared}, so no input satisfies both"))
        );
    }
    // A shared type, an input that says no type, or none at all: nothing to
    // say, as nothing is known to fail.
    for input in [
        Some(json!({"type":"object"})),
        Some(json!({"$ref":"#/schemas/Pet"})),
        Some(json!({"type":["object","string"]})),
        Some(json!({"anyOf":[{"type":"object"},{"type":"string"}]})),
        Some(json!(true)),
        None,
    ] {
        assert_eq!(check(input, native.clone()), None);
    }
    // A member map says which input member fills each part, so the kind
    // says nothing of the input's type.
    assert_eq!(
        check(
            Some(json!({"type":"string"})),
            json!({"path":"/tasks/{id}","method":"delete","input":{"path":{"id":"id"}}})
        ),
        None
    );

    // A binding written in the editor (choice 62): ob validate --kinds warns
    // in text and in its JSON report, and still exits 0.
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let doc = dir.path().join("tasks.obi.json");
    let mut v = original();
    v["operations"]["op"] = json!({"input":{"type":"string"}});
    v["bindings"]["op.httpApi"] = json!({"operation":"op","source":"httpApi","data":native});
    std::fs::write(&doc, serde_json::to_string_pretty(&v).unwrap()).unwrap();
    let warning = "the target takes an object as its input (the native HTTP request: path, query, header, cookie and body), but operation op's input is a string, so no input satisfies both";
    let result = ob_at(dir.path(), &["validate", "tasks.obi.json", "--kinds"]);
    assert_eq!(result.status.code(), Some(0), "{result:?}");
    assert_eq!(
        String::from_utf8(result.stderr).unwrap(),
        format!(
            "warning: tasks.obi.json: binding op.httpApi's {}\nhint: correct the binding input mapping or the operation input schema. ob kind local.openapi-3.1.r4 shows the input mapping\n",
            &warning["the ".len()..]
        )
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
    // Source data that fails the kind's schema names where, and the
    // command that shows the schema.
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
        "error: local.openapi-3.1.r4: source data does not satisfy the kind's schema\n",
        "hint: ob kind local.openapi-3.1.r4 shows the source-data schema\n",
    );
    let failed = source(r#"{"url":"https://api.example.com/openapi.json"}"#);
    assert!(
        failed.starts_with(head) && failed.ends_with(hint),
        "{failed}"
    );
    // ob validate --kinds words a finding the same way.
    let mut v = bound(&[("/tasks", "get")]);
    v["bindings"]["op0.httpApi"]["data"]["method"] = json!("GET");
    std::fs::write(&doc, serde_json::to_string_pretty(&v).unwrap()).unwrap();
    let result = ob_at(dir.path(), &["validate", "tasks.obi.json", "--kinds"]);
    assert_eq!(result.status.code(), Some(1), "{result:?}");
    let report = String::from_utf8(result.stdout).unwrap();
    assert!(
        report.contains(": local.openapi-3.1.r4: binding data: ")
            && report.contains("(at /bindings/op0.httpApi/data/method)"),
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
fn the_builtin_kinds_say_they_are_previews_and_a_definite_no_is_a_report() {
    for kind in [
        KIND_32,
        KIND_31,
        KIND_30,
        KIND_20,
        "local.usage-7.7.r2",
        kinds::MCP_KIND,
        GRAPH,
        kinds::LITERAL_KIND,
        kinds::JSONATA_KIND,
    ] {
        let description = out(&["kind", kind]);
        assert!(description.starts_with(&format!("{kind} (built in, preview)\n")));
        let report: Value = serde_json::from_str(&out(&["kind", kind, "-F", "json"])).unwrap();
        assert_eq!(report["preview"], true);
    }
    // The list marks them as their descriptions do, in text and in JSON.
    assert_eq!(out(&["kind"]).matches("   built in (preview)\n").count(), 9);
    let list: Value = serde_json::from_str(&out(&["kind", "-F", "json"])).unwrap();
    for row in 0..9 {
        assert_eq!(list["kinds"][row]["preview"], true);
    }
    // A definite no carries its fact in JSON too, as validate's does, and
    // no jobs, since there is nothing to choose.
    let result = ob(&["kind", "example.grpc@1", "-F", "json"]);
    assert_eq!(result.status.code(), Some(1));
    assert_eq!(
        String::from_utf8(result.stdout).unwrap(),
        "{\n  \"formatVersion\": 1,\n  \"kind\": \"example.grpc@1\",\n  \"supports\": [],\n  \"warnings\": []\n}\n"
    );
    assert!(result.stderr.is_empty());
}

#[test]
fn kind_describe_teaches_the_input_and_output_mapping() {
    let text = out(&["kind", KIND]);
    // How an operation's input becomes a request, and how a response
    // becomes its output or fails the call, as ob kind --help says.
    let words = text.split_whitespace().collect::<Vec<_>>().join(" ");
    for said in [
        "The operation's input is the native HTTP request {path, query, header, cookie, body}, or a member map in the binding names the input member that fills each slot.",
        "failure: JSON Which final non-2xx responses become output values.",
        "output: JSON Select a location or receipt on successful or explicitly admitted replies.",
    ] {
        assert!(words.contains(said), "{said}: {text}");
    }
    // What a call does is disclosed without reading as a contradiction: it
    // sends a request, and executes nothing on this machine.
    assert!(
        text.contains("(executes nothing on this machine)\n\nSource data"),
        "{text}"
    );
    assert!(!text.contains("does not execute"), "{text}");
}

#[tokio::test]
async fn json_reports_preserve_the_sdk_descriptor_and_full_operation_keys() {
    let registry = kinds::registry_with_openapi(unsent);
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
        reported.as_object_mut().unwrap().remove("warnings"),
        Some(json!([]))
    );
    assert_eq!(
        reported,
        serde_json::from_slice::<Value>(&d.value().value().bytes()).unwrap()
    );
    for role in ["check", "pull", "invoke"] {
        assert_eq!(reported[role]["executes"], false);
    }
    let list: Value = serde_json::from_str(&out(&["kind", "-F", "json"])).unwrap();
    use openbindings_invocation::INVOKE_BINDING;
    use openbindings_kind_description::CHECK_SOURCE;
    use openbindings_source_pull::PULL_SOURCE;
    let row = |kind, supports: &[&str]| json!({"kind":kind,"supports":supports,"provider":"built-in","preview":true});
    let support = [INVOKE_BINDING, PULL_SOURCE, CHECK_SOURCE];
    assert_eq!(
        list,
        json!({"formatVersion":1,"kinds":[
            row(KIND_32, &support),
            row(KIND_31, &support),
            row(KIND_30, &support),
            row(KIND_20, &support),
            row("local.usage-7.7.r2", &[INVOKE_BINDING, CHECK_SOURCE]),
            row(kinds::MCP_KIND, &support),
            row(GRAPH, &[INVOKE_BINDING]),
            row(kinds::LITERAL_KIND, &[INVOKE_BINDING, CHECK_SOURCE]),
            row(kinds::JSONATA_KIND, &[INVOKE_BINDING, CHECK_SOURCE]),
        ],"unasked":[],"warnings":[]})
    );
}

#[tokio::test]
async fn public_role_boundary_is_lazy_and_cancellable() {
    let r = kinds::registry_with_openapi(unsent);
    let p = r.get(KIND).unwrap();
    assert_eq!(p.origin(), "built-in");
    assert_eq!(r.iter().len(), 4);
    assert!(p.invoker().is_some());
    let control = CancellationToken::new();
    control.cancel();
    assert!(matches!(
        p.descriptor().list_kinds(control).await,
        Err(KindError::Cancelled)
    ));
}

fn schema_accepts(schema: JsonValue, instance: &JsonValue) -> bool {
    use openbindings::{ExternalSchema, ExternalSchemas, ValueOutcome};
    let uri = "https://reports.test/1/kind.json";
    let common = include_str!("../schemas/reports/1/common.json");
    let schemas = ExternalSchemas::new([
        ExternalSchema {
            uri: uri.into(),
            document: schema,
        },
        ExternalSchema {
            uri: "https://reports.test/1/common.json".into(),
            document: JsonValue::parse(common).unwrap(),
        },
    ])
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
fn versioned_reports_validate_real_values() {
    let listing = JsonValue::parse(out(&["kind", "-F", "json"])).unwrap();
    let descriptor = JsonValue::parse(out(&["kind", KIND, "-F", "json"])).unwrap();
    let none = ob(&["kind", "example.grpc@1", "-F", "json"]);
    let none = JsonValue::parse(none.stdout).unwrap();
    let schema = include_str!("../schemas/reports/1/kind.json");
    for report in [&listing, &descriptor, &none] {
        assert!(schema_accepts(JsonValue::parse(schema).unwrap(), report));
        // Every report ends with its run's warnings (choice 76).
        let mut without: Value = serde_json::from_str(&report.text()).unwrap();
        without.as_object_mut().unwrap().remove("warnings").unwrap();
        assert!(!schema_accepts(
            JsonValue::parse(schema).unwrap(),
            &value(&without)
        ));
    }
    // A listing marks a preview kind, and no other.
    let mut unmarked: Value = serde_json::from_str(&listing.text()).unwrap();
    unmarked["kinds"][0]["preview"] = json!(false);
    assert!(!schema_accepts(
        JsonValue::parse(schema).unwrap(),
        &value(&unmarked)
    ));
}

#[test]
fn kind_describe_keeps_the_fields_beside_the_method_alternatives() {
    let text = out(&["kind", KIND_32]);
    let (_, data) = text.split_once("\nBinding data").expect("binding schema");
    let report: Value = serde_json::from_str(&out(&["kind", KIND_32, "-F", "json"])).unwrap();
    let schema = &report["bindingData"];
    let fields = schema["properties"].as_object().unwrap();
    for name in [
        "path",
        "method",
        "additionalMethod",
        "input",
        "output",
        "failure",
    ] {
        assert!(fields.contains_key(name), "missing {name}");
    }
    for (name, field) in fields {
        let prefix = format!("  {name}: ");
        let mut rows = data.lines().filter(|s| s.starts_with(&prefix));
        let row = rows
            .next()
            .unwrap_or_else(|| panic!("missing shared field {name} in {data}"));
        assert!(rows.next().is_none(), "repeated {name}");
        if let Some(description) = field["description"].as_str() {
            assert!(row.contains(description), "{row}");
        }
    }
    assert!(data.contains("one of"), "{data}");
    let alternatives = data
        .lines()
        .filter_map(|s| s.trim_start().strip_prefix("Alternative "))
        .map(|s| serde_json::from_str::<Value>(s).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(
        alternatives,
        [
            json!({"required":["method"]}),
            json!({"required":["additionalMethod"]})
        ]
    );
    assert_eq!(json!(alternatives), schema["oneOf"]);
}
