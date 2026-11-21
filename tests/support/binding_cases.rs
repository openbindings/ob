use super::*;
use crate::obi;
use std::{fs, io::Cursor, path::Path};

fn args(path: &Path, key: &str, op: &str, source: &str, extra: &[&str]) -> ArgMatches {
    let mut cmd = crate::commands::root()
        .try_get_matches_from(
            [
                "ob",
                "binding",
                "add",
                path.to_str().unwrap(),
                key,
                "--operation",
                op,
                "--source",
                source,
            ]
            .into_iter()
            .chain(extra.iter().copied()),
        )
        .unwrap();
    cmd.remove_subcommand()
        .unwrap()
        .1
        .remove_subcommand()
        .unwrap()
        .1
}
fn with_doc(f: impl FnOnce(&Path, &Parts<'_>), d: &str) {
    let dir = tempfile::tempdir_in(Path::new(env!("CARGO_MANIFEST_DIR")).join("target")).unwrap();
    let filename = dir.path().join("tasks.obi.json");
    fs::write(&filename, d).unwrap();
    let name = filename.to_str().unwrap();
    let loaded = obi::Reader::default()
        .read(name)
        .unwrap_or_else(|p| panic!("{}", p.message));
    let parts = Parts::new(
        crate::command_id::CommandId::BindingAdd,
        &loaded,
        name,
        true,
    )
    .unwrap_or_else(|e| panic!("{}", e.message));
    f(&filename, &parts);
}

#[test]
fn j14_fake_descriptor_catches_wrong_member_and_writes_the_corrected_binding_by_key() {
    with_doc(
        |path, p| {
            let bad = args(
                path,
                "listTasks.mcp",
                "acme.tasks.listTasks",
                "mcpServer",
                &["--data", r#"{"tools":"private-input"}"#],
            );
            let error = add(p, &bad, &mut Vec::new()).err().unwrap();
            assert_eq!(error.code, 2);
            assert!(
                error
                    .message
                    .contains("required property \"tool\" is missing")
            );
            assert!(!error.message.contains("private-input"));
            let good = args(
                path,
                "listTasks.mcp",
                "acme.tasks.listTasks",
                "mcpServer",
                &["--data", r#"{"tool":"list_tasks"}"#],
            );
            let change = add(p, &good, &mut Vec::new()).unwrap_or_else(|e| panic!("{}", e.message));
            assert_eq!(change.summary, "added binding listTasks.mcp");
            edit::finish(p, &good, change).unwrap_or_else(|e| panic!("{}", e.message));
            let d = JsonValue::parse(fs::read(path).unwrap()).unwrap();
            assert_eq!(
                d.at("/bindings/listTasks.mcp/operation").unwrap().as_str(),
                Some("listTasks")
            );
            assert_eq!(
                d.at("/bindings/listTasks.mcp/data/tool").unwrap().as_str(),
                Some("list_tasks")
            );
        },
        include_str!("../fixtures/validate/tasks.obi.json"),
    );
}
#[test]
fn j16_fake_descriptor_accepts_the_replacement_target() {
    let d = r#"{"openbindings":"0.2.0","operations":{"acme.tasks.deleteTask":{}},"sources":{"httpApi":{"kind":"example.openapi@1"}}}"#;
    with_doc(
        |path, p| {
            let key = "acme.tasks.deleteTask.http";
            let m = args(
                path,
                key,
                "acme.tasks.deleteTask",
                "httpApi",
                &[
                    "--data",
                    r##"{"target":"#/paths/~1tasks~1{id}/delete"}"##,
                    "--idempotent",
                ],
            );
            let mut warnings = Vec::new();
            let change = add(p, &m, &mut warnings).unwrap_or_else(|e| panic!("{}", e.message));
            assert_eq!(change.summary, "added binding acme.tasks.deleteTask.http");
            let b = change
                .doc
                .value()
                .at("/bindings/acme.tasks.deleteTask.http")
                .unwrap();
            assert_eq!(b.get("idempotent").unwrap().as_bool(), Some(true));
            assert_eq!(
                field(b.get("data").unwrap(), "target"),
                Some("#/paths/~1tasks~1{id}/delete")
            );
            let expected = change.doc.as_bytes().to_vec();
            let mut out = Vec::new();
            edit::finish_to(p, &m, change, &mut out, &mut warnings)
                .unwrap_or_else(|e| panic!("{}", e.message));
            assert!(out.is_empty());
            assert_eq!(warnings, b"added binding acme.tasks.deleteTask.http\n");
            assert_eq!(fs::read(path).unwrap(), expected);
        },
        d,
    );
}
#[test]
fn descriptor_distinguishes_no_data_null_and_exact_numbers() {
    let d = r#"{"openbindings":"0.2.0","operations":{"x":{}},"sources":{"empty":{"kind":"test.empty"},"null":{"kind":"test.null"},"ref":{"kind":"test.ref"}}}"#;
    with_doc(
        |path, p| {
            for (source, data, want) in [
                ("empty", None, None),
                ("null", Some("null"), Some("null")),
                (
                    "ref",
                    Some("900719925474099300001"),
                    Some("900719925474099300001"),
                ),
            ] {
                let extra = data.map(|v| vec!["--data", v]).unwrap_or_default();
                let change = add(p, &args(path, "b", "x", source, &extra), &mut Vec::new())
                    .unwrap_or_else(|e| panic!("{}", e.message));
                let binding = change.doc.value().at("/bindings/b").unwrap();
                assert_eq!(binding.get("data").map(|v| v.text()), want);
            }
            for (source, extra) in [
                ("empty", vec!["--data", "null"]),
                ("null", vec!["--data", "false"]),
                ("ref", vec!["--data", "1.1"]),
            ] {
                let err = add(p, &args(path, "b", "x", source, &extra), &mut Vec::new())
                    .err()
                    .unwrap();
                assert_eq!(err.code, 2, "{}", err.message);
            }
        },
        d,
    );
}
#[test]
fn terminal_form_reads_descriptor_properties_choices_and_optional_fields() {
    let schema=JsonValue::parse(r#"{"oneOf":[{"title":"Named target","type":"object","required":["method"],"properties":{"method":{"type":"string","enum":["get","run"],"description":"Name to call"},"options":{"type":"object"}}},{"title":"Raw","type":"integer"}]}"#).unwrap();
    let mut out = Vec::new();
    let v = prompt(
        Some(schema.view()),
        &mut Cursor::new("1\nrun\n\n"),
        &mut out,
    )
    .unwrap_or_else(|e| panic!("{}", e.message));
    assert_eq!(v.get("method").unwrap().as_str(), Some("run"));
    assert!(v.get("options").is_none());
    let messages = String::from_utf8(out).unwrap();
    for token in [
        "Named target",
        "Choose a form",
        "Name to call",
        "[optional]",
    ] {
        assert!(messages.contains(token));
    }
    let val = prompt(
        Some(schema.view()),
        &mut Cursor::new("2\n5\n"),
        &mut Vec::new(),
    )
    .unwrap_or_else(|e| panic!("{}", e.message));
    assert_eq!(val.text(), "5");
    for response in ["3\n", "0\n", "abc\n", "", "1\n"] {
        assert_eq!(
            prompt(
                Some(schema.view()),
                &mut Cursor::new(response),
                &mut Vec::new()
            )
            .err()
            .unwrap()
            .code,
            2
        );
    }
}
