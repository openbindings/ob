//! A file beside the entry is never permission to read it.
use serde_json::{Value, json};
use std::{fs, process::Command};

#[test]
fn supplied_files_keep_their_own_bases_and_only_real_references_move() {
    let dir = tempfile::tempdir().unwrap();
    let run = |args: &[&str], code| {
        let output = Command::new(env!("CARGO_BIN_EXE_ob"))
            .args(args)
            .current_dir(dir.path())
            .env("OB_CONFIG_DIR", dir.path().join("config"))
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(code), "{args:?} {output:?}");
        output
    };
    let write =
        |name: &str, value: Value| fs::write(dir.path().join(name), value.to_string()).unwrap();
    let read =
        || serde_json::from_slice::<Value>(&fs::read(dir.path().join("obi")).unwrap()).unwrap();
    let source = json!({"openapi":"3.1.0","info":{"title":"Files","version":"1"},"paths":{
        "/read":{"$ref":"paths/item.json#/read"},
        "/lost":{"get":{"operationId":"lost","responses":{"200":{"$ref":"outside.json"}}}},
        "/other":{"get":{"operationId":"other","responses":{"204":{"description":"Done"}}}}
    }});
    write("root.json", source);
    write(
        "path",
        json!({"read":{"get":{"operationId":"read","responses":{"200":{"$ref":"../replies/ok.yaml"}}}}}),
    );
    fs::write(dir.path().join("response"), "description: OK\ncontent:\n  application/json:\n    schema:\n      $ref: ../schemas/Node.json\n    example:\n      $ref: literal\n").unwrap();
    write(
        "node",
        json!({"type":"object","properties":{"next":{"$ref":"#"},"n":{"type":"integer"}}}),
    );
    write("outside.json", json!({"description":"off limits"}));
    run(&["init", "obi"], 0);
    let add = [
        "source",
        "add",
        "obi",
        "s",
        "--location",
        "https://description.example/v1/root.json",
        "--from",
        "root.json",
        "--pull",
        "--replace",
        "-Fjson",
    ];
    run(&add, 0);
    assert_eq!(read()["operations"].as_object().unwrap().len(), 1);
    let supplied = [
        "--resource",
        "paths/item.json=path",
        "--resource",
        "replies/ok.yaml=response",
        "--resource",
        "schemas/Node.json=node",
    ];
    let report: Value =
        serde_json::from_slice(&run(&[add.as_slice(), &supplied].concat(), 0).stdout).unwrap();
    let doc = read();
    assert_eq!(doc["operations"].as_object().unwrap().len(), 2, "{report}");
    assert!(doc["operations"]["read"].is_object());
    assert!(doc["operations"]["other"].is_object());
    assert_eq!(report["pull"]["sources"][0]["report"]["exhaustive"], false);
    assert!(doc["schemas"].to_string().contains("#/schemas/Node"));
    assert!(
        doc["sources"]["s"]
            .to_string()
            .contains(r#""$ref":"literal""#)
    );
    assert!(!doc.to_string().contains("off limits"));
    let before = fs::read(dir.path().join("obi")).unwrap();
    run(
        &[
            add.as_slice(),
            &supplied,
            &["--resource", "paths/item.json=node"],
        ]
        .concat(),
        2,
    );
    assert_eq!(before, fs::read(dir.path().join("obi")).unwrap());

    // A complete path inventory and an unreadable response can coexist.
    write("outside.json", json!({"content":{"application/json":{}}}));
    let result = run(
        &[
            add.as_slice(),
            &supplied,
            &["--resource", "outside.json=outside.json"],
        ]
        .concat(),
        0,
    );
    let result: Value = serde_json::from_slice(&result.stdout).unwrap();
    let report = &result["pull"]["sources"][0]["report"];
    assert_eq!(report["exhaustive"], true);
    assert_eq!(report["omitted"][0]["item"], "operations/lost");
    let text = run(&["source", "pull", "obi", "s"], 0);
    let text = String::from_utf8(text.stderr).unwrap();
    assert!(
        text.contains("some operation declarations could not be read"),
        "{text}"
    );
    assert!(!text.contains("read in full"));
    assert_eq!(read()["operations"].as_object().unwrap().len(), 2);
}

#[test]
fn yaml_status_keys_inert_servers_and_an_existing_component() {
    let dir = tempfile::tempdir().unwrap();
    let file = |name: &str| dir.path().join(name);
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_ob"))
            .current_dir(dir.path())
            .env("OB_CONFIG_DIR", file("config"))
            .args(args)
            .output()
            .unwrap()
    };
    fs::write(
        file("root.yaml"),
        r#"
openapi: 3.1.0
info: {title: Pets, version: '1'}
paths:
  /a: {get: {operationId: first, responses: {200: {$ref: ok.yaml}}}}
  /b: {$ref: paths/pets.yaml}
components:
  schemas:
    Pet: {$ref: schemas/Pet.yaml}
"#,
    )
    .unwrap();
    fs::write(
        file("ok"),
        r#"
description: OK
content:
  application/json:
    schema: {type: object}
    example: {servers: []}
"#,
    )
    .unwrap();
    let paths = r#"
get:
  operationId: second
  responses:
    200:
      description: OK
      content:
        application/json:
          schema: {$ref: ../schemas/Pet.yaml}
"#;
    fs::write(file("paths"), paths).unwrap();
    fs::write(
        file("pet"),
        "type: object\nproperties:\n  servers: {type: array}\n",
    )
    .unwrap();
    assert!(run(&["init", "obi"]).status.success());
    let args = [
        "source",
        "add",
        "obi",
        "s",
        "--from",
        "root.yaml",
        "--location",
        "https://x/v1/root.yaml",
        "--resource",
        "ok.yaml=ok",
        "--resource",
        "paths/pets.yaml=paths",
        "--resource",
        "schemas/Pet.yaml=pet",
        "--pull",
        "--replace",
    ];
    let added = run(&args);
    assert!(added.status.success(), "{added:?}");
    let stored = fs::read(file("obi")).unwrap();
    let doc: Value = serde_json::from_slice(&stored).unwrap();
    assert_eq!(doc["operations"].as_object().unwrap().len(), 2);
    let root = &doc["sources"]["s"]["data"]["document"];
    let parts = &root["components"];
    assert_eq!(
        root["paths"]["/a"]["get"]["responses"]["200"]["$ref"],
        "#/components/responses/ok"
    );
    assert_eq!(
        parts["responses"]["ok"]["content"]["application/json"]["example"],
        json!({"servers":[]})
    );
    let target = parts["schemas"]["Pet"]["$ref"].as_str().unwrap();
    assert!(target.starts_with("#/components/schemas/Pet_"));
    assert_eq!(
        parts["pathItems"]["pets"]["get"]["responses"]["200"]["content"]["application/json"]["schema"]
            ["$ref"],
        target
    );
    assert_eq!(
        root.pointer(&target[1..]).unwrap()["properties"]["servers"]["type"],
        "array"
    );
    for changed in [
        format!("servers: [{{url: 'https://elsewhere.invalid'}}]\n{paths}"),
        paths.replace(
            "get:",
            "get:\n  servers: [{url: 'https://elsewhere.invalid'}]",
        ),
    ] {
        fs::write(file("paths"), changed).unwrap();
        let denied = run(&args);
        assert_eq!(denied.status.code(), Some(3), "{denied:?}");
        assert!(String::from_utf8_lossy(&denied.stderr).contains("server declaration"));
        assert_eq!(stored, fs::read(file("obi")).unwrap());
    }
}

#[test]
fn servers_in_an_extension_are_data_but_a_custom_operation_can_set_a_destination() {
    let dir = tempfile::tempdir().unwrap();
    let file = |name: &str| dir.path().join(name);
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_ob"))
            .current_dir(dir.path())
            .env("OB_CONFIG_DIR", file("config"))
            .args(args)
            .output()
            .unwrap()
    };
    let entry = json!({
        "openapi": "3.2.0", "info": {"title":"Notes","version":"1"},
        "paths": {"/notes":{"$ref":"notes.json"}}
    });
    let servers = json!([{"url":"https://outside.invalid"}]);
    let get = json!({"responses":{"204":{"description":"Done"}}});
    fs::write(file("entry.json"), entry.to_string()).unwrap();
    assert!(run(&["init", "obi"]).status.success());
    let add = [
        "source",
        "add",
        "obi",
        "s",
        "--from",
        "entry.json",
        "--location",
        "https://entry.invalid/entry.json",
        "--resource",
        "notes.json=notes.json",
        "--replace",
    ];
    let item = json!({"get":get, "x-note":{"servers":servers}});
    fs::write(file("notes.json"), item.to_string()).unwrap();
    let imported = run(&add);
    assert!(imported.status.success(), "{imported:?}");
    let stored = fs::read(file("obi")).unwrap();
    let doc: Value = serde_json::from_slice(&stored).unwrap();
    let root = &doc["sources"]["s"]["data"]["document"];
    let target = root["paths"]["/notes"]["$ref"].as_str().unwrap();
    assert_eq!(root.pointer(&target[1..]).unwrap(), &item);
    let with_server = json!({"servers":servers,"responses":get["responses"]});
    for changed in [
        json!({"get":get,"servers":servers}),
        json!({"get":with_server}),
        json!({"query":with_server}),
        json!({"additionalOperations":{"x-note":with_server}}),
        json!({"additionalOperations":{"servers":with_server}}),
    ] {
        fs::write(file("notes.json"), changed.to_string()).unwrap();
        let denied = run(&add);
        assert_eq!(denied.status.code(), Some(3), "{denied:?}");
        assert!(String::from_utf8_lossy(&denied.stderr).contains("server declaration"));
        assert_eq!(stored, fs::read(file("obi")).unwrap());
    }
}
