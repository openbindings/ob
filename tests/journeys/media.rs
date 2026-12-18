use super::{
    http::{Reply, Wire},
    openapi::*,
    runner::{DOC, Journey},
};
use serde_json::json;

#[test]
#[ignore = "requires a loopback socket for a response under a new media type"]
fn a_corrected_description_can_leave_a_response_selector_to_edit() {
    let j = Journey::new(
        "correct a response declaration and update the held selector",
        1,
    );
    let host = &j.servers[0];
    let mut spec = api(
        "3.1.0",
        &host.url,
        json!({"/read":{"get":output("read",JSON,json!({"type":"string"}))}}),
    );
    add(&j, &spec);
    let reply = || Reply::new(200, "glaze").field("Content-Type", "text/plain");
    let saved = || Wire::new("GET", "/read", JSON);
    host.expect(saved(), reply());
    call(&j, "read", &[], 1).says(&[
        "The description does not declare this media type for this status (OA31-105).",
        &format!("ob source pull {DOC} kiln --check"),
        "edit responseMedia in the binding's data to select text/plain",
    ]);

    spec["paths"]["/read"]["get"]["responses"]["200"]["content"]["text/plain"] =
        json!({"schema":{"type":"string"}});
    j.file("corrected.json", spec.to_string());
    j.run(
        &[
            "source",
            "add",
            DOC,
            "kiln",
            "--from",
            "corrected.json",
            "--replace",
        ],
        0,
    );
    let check = j
        .run(&["source", "pull", DOC, "kiln", "--check", "-F", "json"], 0)
        .json();
    let row = &check["sources"][0]["report"]["existing"][0];
    assert_eq!(row["status"], "current");
    assert!(row.get("proposal").is_none(), "{row}");
    let mut doc = j.obi();
    let selector = &mut doc["bindings"]["read.kiln"]["data"]["responseMedia"];
    assert_eq!(*selector, JSON);
    *selector = json!("text/plain");
    j.file(DOC, doc.to_string());
    host.expect(Wire::new("GET", "/read", "text/plain"), reply());
    assert_eq!(call(&j, "read", &[], 0).json(), "glaze");
    j.finish();
}

#[test]
#[ignore = "requires a loopback socket to compare encoded request and response bodies"]
fn media_on_the_wire() {
    let j = Journey::new("publish kiln labels in JSON, plain text and XML", 1);
    let host = &j.servers[0];
    let mut paths = json!({});
    for (id, media) in [
        ("json", "text/json"),
        ("text", "text/plain"),
        ("xml", "text/xml"),
    ] {
        let mut op = output(id, media, json!({"type":"string"}));
        body(&mut op, media, json!({"type":"string"}));
        paths[format!("/{id}")] = json!({"post":op});
    }
    add(&j, &api("3.1.0", &host.url, paths));
    validate(&j);
    for (id, declared, sent, value, bytes) in [
        ("json", "text/json", "text/json", "glaze", r#""glaze""#),
        ("text", "text/plain", "text/plain", "clay", "clay"),
        (
            "text",
            "text/plain",
            "text/plain; charset=utf-8",
            "grès",
            "grès",
        ),
        (
            "xml",
            "text/xml",
            "text/xml; charset=utf-8",
            "<nom>grès</nom>",
            "<nom>grès</nom>",
        ),
    ] {
        host.expect(
            Wire::new("POST", format!("/{id}"), declared).body(sent, bytes),
            Reply::new(200, bytes).field("Content-Type", sent),
        );
        let input = json!({"payload":value}).to_string();
        assert_eq!(call(&j, id, &["--input", &input], 0).json(), value);
    }
    host.expect(
        Wire::new("POST", "/text", "text/plain")
            .body("text/plain", "")
            .field("content-length", "0"),
        Reply::new(200, "received").field("Content-Type", "text/plain"),
    );
    assert_eq!(
        call(&j, "text", &["--input", r#"{"payload":""}"#], 0).json(),
        "received"
    );
    call(
        &j,
        "xml",
        &[
            "--input",
            r#"{"payload":"<?xml version='1.0' encoding='UTF-16'?><nom>grès</nom>"}"#,
        ],
        3,
    )
    .says(&["UTF-8", "text/xml"]);
    j.finish();
}

#[test]
#[ignore = "requires a loopback socket for authored form and JSON bindings"]
fn authored_media() {
    let j = Journey::new("keep a form binding beside the published JSON binding", 1);
    let host = &j.servers[0];
    let mut op = empty("mark");
    let form = "application/x-www-form-urlencoded";
    let schema = json!({"type":"object","properties":{"label":{"type":"string"}}});
    body(&mut op, JSON, schema.clone());
    op["requestBody"]["content"][form] = json!({"schema":schema});
    add(&j, &api("3.0.3", &host.url, json!({"/mark":{"post":op}})));
    let mut doc = j.obi();
    doc["bindings"]["mark.kiln"]["data"]["media"] = json!(JSON);
    let mut form_binding = doc["bindings"]["mark.kiln"].clone();
    form_binding["data"]["media"] = json!(form);
    doc["bindings"]["mark.form"] = form_binding;
    j.file(DOC, doc.to_string());
    let report = j
        .run(&["source", "pull", DOC, "--check", "-F", "json"], 0)
        .json();
    let entries = report["sources"][0]["report"]["existing"]
        .as_array()
        .unwrap();
    for binding in ["mark.form", "mark.kiln"] {
        let entry = entries.iter().find(|e| e["binding"] == binding).unwrap();
        assert_eq!(entry["status"], "current", "{entry}");
    }
    assert!(report["sources"][0].get("passedUnassessed").is_none());
    j.run(&["source", "pull", DOC, "--apply"], 0);
    assert_eq!(j.obi()["bindings"]["mark.form"]["data"]["media"], form);
    assert_eq!(j.obi()["bindings"]["mark.kiln"]["data"]["media"], JSON);
    j.run(&["source", "pull", DOC, "--prune"], 0)
        .says(&["current     bindings/mark.form"]);
    for (binding, media, bytes) in [
        ("mark.form", form, "label=stone+ware"),
        ("mark.kiln", JSON, r#"{"label":"stone ware"}"#),
    ] {
        host.expect(
            Wire::new("POST", "/mark", "*/*").body(media, bytes),
            Reply::new(204, ""),
        );
        call(
            &j,
            "mark",
            &[
                "--binding",
                binding,
                "--input",
                r#"{"payload":{"label":"stone ware"}}"#,
            ],
            0,
        );
    }
    // OA31-024 forbids binding a nonconcrete media key.
    doc["bindings"]["mark.form"]["data"]["media"] = json!("application/*+json");
    j.file(DOC, doc.to_string());
    j.run(&["validate", DOC, "--kinds"], 1)
        .says(&["mark.form", "media"]);
    j.finish();
}

#[test]
#[ignore = "requires a loopback socket for query parameter serialization"]
fn query_shapes() {
    let j = Journey::new("filter inventory using structured query parameters", 1);
    let host = &j.servers[0];
    let mut paths = json!({});
    for (id, schema, explode) in [
        (
            "filter",
            json!({"type":"object","properties":{"tone":{"type":"string"}}}),
            true,
        ),
        (
            "array",
            json!({"type":"array","items":{"type":"string"}}),
            true,
        ),
        (
            "unexploded",
            json!({"type":"object","properties":{"tone":{"type":"string"}}}),
            false,
        ),
    ] {
        let mut get = empty(id);
        get["parameters"] = json!([{"in":"query","name":"q","style":"deepObject","explode":explode,"schema":schema}]);
        paths[format!("/{id}")] = json!({"get":get});
    }
    let mut get = empty("content");
    get["parameters"] =
        json!([{"in":"query","name":"q","content":{"application/json":{"schema":{}}}}]);
    paths["/content"] = json!({"get": get});
    let mut page = empty("page");
    page["parameters"] = json!([{"in":"query","name":"pageable","style":"form","explode":true,
        "required":true,"schema":{"type":"object","properties":{
            "page":{"type":"integer"},"sort":{"type":"array","items":{"type":"string"}}}}}]);
    let mut deep = page.clone();
    deep["operationId"] = json!("deep");
    deep["parameters"][0]["style"] = json!("deepObject");
    paths["/deep"] = json!({"get":deep});
    paths["/page"] = json!({"get":page});
    add(&j, &api("3.1.1", &host.url, paths));
    for (id, input, target) in [
        (
            "filter",
            r#"{"q":{"tone":"a b"}}"#,
            "/filter?q%5Btone%5D=a%20b",
        ),
        (
            "page",
            r#"{"pageable":{"page":1,"sort":["name"]}}"#,
            "/page?page=1&sort%5B%5D=name",
        ),
        (
            "deep",
            r#"{"pageable":{"page":1,"sort":["name"]}}"#,
            "/deep?pageable%5Bpage%5D=1&pageable%5Bsort%5D%5B%5D=name",
        ),
        ("page", r#"{"pageable":{"page":1}}"#, "/page?page=1"),
        ("content", r#"{"q":[]}"#, "/content?q=%5B%5D"),
        ("content", r#"{"q":{}}"#, "/content?q=%7B%7D"),
        ("content", r#"{"q":null}"#, "/content?q=null"),
        ("content", "{}", "/content"),
    ] {
        host.expect(Wire::new("GET", target, "*/*"), Reply::new(204, ""));
        call(&j, id, &["--input", input], 0);
    }
    for (id, input, target) in [
        ("array", r#"{"q":["clay"]}"#, "/array?q%5B%5D=clay"),
        (
            "unexploded",
            r#"{"q":{"tone":"blue"}}"#,
            "/unexploded?q%5Btone%5D=blue",
        ),
    ] {
        host.expect(Wire::new("GET", target, "*/*"), Reply::new(204, ""));
        call(&j, id, &["--input", input], 0);
    }
    call(&j, "filter", &["--input", "{}", "--input", "{}"], 3)
        .says(&["second-input", "cannotBeSent"]);
    j.finish();
}

#[test]
#[ignore = "requires a loopback socket for a multipart upload"]
fn multipart_editions() {
    for (version, wire_part, input, media) in [
        (
            "3.0.4",
            r#"name="sample"; filename="blob""#,
            "Q0xBWQ==",
            "application/octet-stream",
        ),
        ("3.1.2", r#"name="sample""#, "CLAY", "text/plain"),
    ] {
        let j = Journey::new(format!("upload a format: binary member on {version}"), 1);
        let host = &j.servers[0];
        let mut op = empty("upload");
        let schema = json!({"type":"object","properties":{"sample":{"type":"string","format":"binary"},"_charset_":{"type":"string"}}});
        body(&mut op, "multipart/form-data", schema);
        let mut optional = op.clone();
        optional["operationId"] = json!("optionalPhoto");
        optional["requestBody"]["required"] = json!(false);
        let pulled = add(
            &j,
            &api(
                version,
                &host.url,
                json!({
                    "/photo":{"post":op}, "/optional-photo":{"post":optional}
                }),
            ),
        );
        if version.starts_with("3.1") {
            pulled.says(&["format", "binary", "sample"]);
        }
        // Even a required body needs a part on the wire.
        call(&j, "upload", &["--input", r#"{"payload":{}}"#], 3).says(&[
            "body-unsendable",
            "the form yields no parts",
            "cannotBeSent",
        ]);
        call(&j, "optionalPhoto", &["--input", r#"{"payload":{}}"#], 3).says(&[
            "the form yields no parts",
            "correct /payload in the call input",
        ]);
        // Leaving the body out is a correction only where it is optional.
        call(&j, "upload", &["--input", "{}"], 3).says(&["payload"]);
        host.expect(
            Wire::new("POST", "/optional-photo", "*/*"),
            Reply::new(204, ""),
        );
        call(&j, "optionalPhoto", &["--input", "{}"], 0);
        let part = format!(
            "--{{boundary}}\r\nContent-Disposition: form-data; {wire_part}\r\nContent-Type: {media}\r\n\r\nCLAY\r\n--{{boundary}}--\r\n"
        );
        host.expect(
            Wire::new("POST", "/photo", "*/*").multipart(&part),
            Reply::new(204, ""),
        );
        call(
            &j,
            "upload",
            &["--input", &json!({"payload":{"sample":input}}).to_string()],
            0,
        );
        call(
            &j,
            "upload",
            &[
                "--input",
                &json!({"payload":{"sample":input,"_charset_":"UTF-16"}}).to_string(),
            ],
            3,
        )
        .says(&["_charset_", "UTF-8"]);
        j.finish();
    }
}

#[test]
#[ignore = "requires a loopback socket for a JSON-encoded multipart part"]
fn multipart_object_part_needs_json_encoding() {
    let j = Journey::new("send kiln metadata as a declared JSON part on 3.0.4", 1);
    let host = &j.servers[0];
    let form = "multipart/form-data";
    let schema = json!({"type":"object","properties":{"meta":{"type":["string","null"]}}});
    let mut paths = json!({});
    for (id, encoding) in [
        ("plain", None),
        ("encoded", Some(json!({"meta":{"contentType":JSON}}))),
    ] {
        let mut op = empty(id);
        body(&mut op, form, schema.clone());
        if let Some(encoding) = encoding {
            op["requestBody"]["content"][form]["encoding"] = encoding;
        }
        paths[format!("/{id}")] = json!({"post":op});
    }
    add(&j, &api("3.0.4", &host.url, paths));
    // Pull omits both malformed operations, so author them against the
    // pulled source and paths to reach the adapter.
    let mut doc = j.obi();
    let member = "payload";
    for id in ["plain", "encoded"] {
        let binding = format!("{id}.kiln");
        assert!(doc["bindings"].get(&binding).is_none(), "{doc}");
        doc["operations"][id] = json!({"input":{
            "type":"object","properties":{(member):schema.clone()},"required":[member]
        }});
        doc["bindings"][binding.as_str()] = json!({"operation":id,"source":"kiln","data":{
            "path":format!("/{id}"),"method":"post","media":form,"input":{"body":member}
        }});
    }
    j.file(DOC, doc.to_string());
    let input = json!({(member):{"meta":{"n":1}}}).to_string();
    let input = input.as_str();
    // Without an encoding nothing says how to write an object as a part.
    let refused = call(&j, "plain", &["--input", input], 3);
    assert!(refused.out.is_empty(), "{}", refused.out);
    for missing in ["ERR_OPERATION_NOT_FOUND", "ERR_BINDING_NOT_FOUND"] {
        assert!(!refused.err.contains(missing), "{}", refused.err);
    }
    refused.says(&["meta"]);
    let part = "--{boundary}\r\nContent-Disposition: form-data; name=\"meta\"\r\nContent-Type: application/json\r\n\r\n{\"n\":1}\r\n--{boundary}--\r\n";
    host.expect(
        Wire::new("POST", "/encoded", "*/*").multipart(part),
        Reply::new(204, ""),
    );
    call(&j, "encoded", &["--input", input], 0);
    j.finish();
}

#[test]
#[ignore = "requires a loopback socket for an OpenAPI 3.2 event stream"]
fn event_stream_emits_only_dispatched_events() {
    let j = Journey::new("read the finished events of a 3.2 event stream", 1);
    let host = &j.servers[0];
    let stream = "text/event-stream";
    let item = json!({"type":"object","required":["data"],"properties":{"data":{"type":"string"}}});
    let op = json!({"operationId":"firings","responses":{"200":{"description":"Firings",
        "content":{(stream):{"itemSchema":item}}}}});
    add(&j, &api("3.2.0", &host.url, json!({"/firings":{"get":op}})));
    assert_eq!(j.obi()["sources"]["kiln"]["kind"], "local.openapi-3.2.r4");
    // The last event has no blank line to dispatch it. The recorder refuses
    // any reconnect after the close.
    let get = || Wire::new("GET", "/firings", stream);
    let reply = || Reply::new(200, "data: a\n\ndata: b\n\ndata: c\n").field("Content-Type", stream);
    host.expect(get(), reply());
    assert_eq!(
        call(&j, "firings", &[], 0).out,
        "[{\"data\":\"a\"}]\n[{\"data\":\"b\"}]\n"
    );
    host.expect(get(), reply());
    let framed = call(&j, "firings", &["--frames"], 0);
    let frames: Vec<serde_json::Value> = framed
        .out
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let values: Vec<_> = frames
        .iter()
        .filter(|f| f["kind"] == "output")
        .map(|f| &f["value"])
        .collect();
    assert_eq!(values, [&json!([{"data":"a"}]), &json!([{"data":"b"}])]);
    assert_eq!(frames.last().unwrap()["kind"], "complete");
    j.finish();
}

#[test]
#[ignore = "loopback journey"]
fn malformed_response() {
    let j = Journey::new("diagnose malformed JSON", 1);
    let host = &j.servers[0];
    add(
        &j,
        &api(
            "3.1.1",
            &host.url,
            json!({"/samples":{"get":output("samples",JSON,json!({}))}}),
        ),
    );
    let get = || Wire::new("GET", "/samples", JSON);
    let malformed = || Reply::new(200, "{").field("Content-Type", JSON);
    host.expect(get(), malformed());
    call(&j, "samples", &[], 1).says(&[
        "status 200",
        "its JSON is not well-formed at line ",
        "hint: the service labelled this content as JSON, but it is not well-formed JSON. The service needs to correct it.",
        "including responseMedia",
    ]);
    host.expect(
        get(),
        Reply::new(200, "signed in").field("Content-Type", JSON),
    );
    call(&j, "samples", &[], 1).says(&[
        "the service labelled this content as JSON",
        "No binding member",
    ]);
    host.expect(get(), malformed());
    let failed = call(&j, "samples", &["-Fjson"], 1);
    let error: serde_json::Value =
        serde_json::from_str(failed.err.lines().last().unwrap()).unwrap();
    assert_eq!(error["code"], "openbindings.openapi.response");
    assert_eq!(
        error["diagnostic"]["reason"],
        "openbindings.openapi.malformed-json"
    );
    j.finish();
}

#[test]
#[ignore = "requires a loopback socket for a content-negotiated response"]
fn selected_success_media() {
    let j = Journey::new("select JSON for a stream and accept either image type", 1);
    let host = &j.servers[0];
    let ndjson = "application/x-ndjson";
    let mut op = output("stream", JSON, json!({"type":"object"}));
    op["responses"]["200"]["content"][ndjson] = json!({});
    let mut image = output("image", "image/jpeg", json!({"type":"string"}));
    image["responses"]["200"]["content"]["image/png"] = json!({});
    let paths = json!({"/stream":{"get":op}, "/image":{"get":image}});
    j.file("service.json", api("3.1.1", &host.url, paths).to_string());
    let location = format!("{}/description", host.url);
    let pulled = j.run(
        &[
            "source",
            "add",
            DOC,
            "kiln",
            "--from",
            "service.json",
            "--location",
            &location,
            "--pull",
        ],
        0,
    );
    pulled.says(&[r#"Pull chose "application/json" for successful response content. The other declared media are "application/x-ndjson"."#]);
    assert!(
        !pulled.err.contains(r#"Pull chose "image/"#),
        "{}",
        pulled.err
    );
    let mut doc = j.obi();
    assert_eq!(
        doc["bindings"]["stream.kiln"]["data"]["responseMedia"],
        JSON
    );
    assert!(
        doc["bindings"]["image.kiln"]["data"]
            .get("responseMedia")
            .is_none()
    );
    assert_eq!(
        doc["operations"]["image"]["output"],
        json!({"type":"string","contentEncoding":"base64"})
    );
    for media in ["image/jpeg", "image/png"] {
        host.expect(
            Wire::new("GET", "/image", "image/jpeg, image/png"),
            Reply::new(200, vec![0, 255]).field("Content-Type", media),
        );
        assert_eq!(call(&j, "image", &[], 0).json(), "AP8=");
    }
    host.expect(
        Wire::new("GET", "/stream", JSON),
        json_reply(&json!({"id":1})),
    );
    assert_eq!(call(&j, "stream", &[], 0).json(), json!({"id":1}));
    let get = || Wire::new("GET", "/stream", JSON);
    let mismatch = || Reply::new(200, "{}\n").field("Content-Type", ndjson);
    host.expect(get(), mismatch());
    let refused = call(&j, "stream", &[], 1);
    assert!(refused.out.is_empty());
    let named = format!("its media type \"{ndjson}\" does not match the binding's responseMedia");
    refused.says(&[
        "answered with status 200",
        named.as_str(),
        r#"To accept this response, set responseMedia to "application/x-ndjson"."#,
        "openbindings.openapi.response",
    ]);
    host.expect(get(), mismatch());
    let refused = call(&j, "stream", &["-Fjson"], 1);
    let error: serde_json::Value =
        serde_json::from_str(refused.err.lines().last().unwrap()).unwrap();
    assert_eq!(error["code"], "openbindings.openapi.response");
    assert_eq!(
        error["diagnostic"]["reason"],
        "openbindings.openapi.response-media-mismatch"
    );
    assert!(!refused.err.contains("correct a copy"));
    host.expect(
        get(),
        Reply::new(200, "42").field("Content-Type", "text/csv"),
    );
    let undeclared = call(&j, "stream", &["-Fjson"], 1);
    let error: serde_json::Value =
        serde_json::from_str(undeclared.err.lines().last().unwrap()).unwrap();
    assert_eq!(
        error["diagnostic"]["reason"],
        "openbindings.openapi.response-media-undeclared"
    );
    undeclared.says(&[
        "The description does not declare this media type for this status (OA31-105). Correct the description at /paths/~1stream/get/responses.",
        "correct a copy to declare text/csv for status 200",
        &format!("ob source add {DOC} kiln --from '<file>' --location {location} --replace"),
        &format!("ob source pull {DOC} kiln --apply=bindings/stream.kiln"),
    ]);
    doc["bindings"]["image.kiln"]["data"]["responseMedia"] = json!("image/jpeg");
    j.file(DOC, doc.to_string());
    let png = || Reply::new(200, vec![0, 255]).field("Content-Type", "image/png");
    host.expect(Wire::new("GET", "/image", "image/jpeg"), png());
    call(&j, "image", &[], 1)
        .says(&[r#"To accept this response, set responseMedia to "image/png"."#]);
    doc["bindings"]["image.kiln"]["data"]["responseMedia"] = json!("image/png");
    j.file(DOC, doc.to_string());
    host.expect(Wire::new("GET", "/image", "image/png"), png());
    assert_eq!(call(&j, "image", &[], 0).json(), "AP8=");
    j.finish();
}

#[test]
#[ignore = "requires loopback to call the repaired binding"]
fn an_unusable_response_media_cannot_be_kept() {
    let j = Journey::new("repair a response selection that refuses every call", 1);
    let host = &j.servers[0];
    let declared = "application/json; charset=utf-8; profile=v1";
    let other_profile = "application/json; charset=utf-8; profile=v2";
    add(
        &j,
        &api(
            "3.1.1",
            &host.url,
            json!({
                "/reading":{"get":output("reading", declared, json!({"type":"integer"}))}
            }),
        ),
    );
    let pull =
        |opts: &[&str], code| j.run(&[&["source", "pull", DOC, "kiln"][..], opts].concat(), code);
    let keep = "--keep=bindings/reading.kiln";
    let apply = "--apply=bindings/reading.kiln";
    // Omitting the selector still allows calls. Record the proposal that
    // restores it, so the later check has a genuinely matching keep record.
    let mut doc = j.obi();
    doc["bindings"]["reading.kiln"]["data"]
        .as_object_mut()
        .unwrap()
        .remove("responseMedia");
    j.file(DOC, doc.to_string());
    pull(&[keep], 0);
    let kept = pull(&["--check", "-Fjson"], 0).json();
    assert_eq!(kept["sources"][0]["kept"][0]["matches"], true);
    let proposal = &kept["sources"][0]["report"]["existing"][0]["proposal"];
    assert_eq!(proposal["data"]["responseMedia"], declared);
    let mut saved = j.obi();
    saved["bindings"]["reading.kiln"]["data"]["responseMedia"] = json!(other_profile);
    for existing_record in [false, true] {
        let mut before = saved.clone();
        if !existing_record {
            before["sources"]["kiln"]
                .as_object_mut()
                .unwrap()
                .remove("x-ob-pull");
        }
        j.file(DOC, before.to_string());
        let check = pull(&["--check"], 1);
        check.says(&[
            "found 1 unusable binding",
            "matches no content key for a 2xx response (OA31-105).",
        ]);
        assert!(!check.err.contains("--keep"), "{}", check.err);
        let report = pull(&["--check", "-Fjson"], 1).json();
        let source = &report["sources"][0];
        let entry = &source["report"]["existing"][0];
        assert_eq!(entry["binding"], "reading.kiln");
        assert_eq!(entry["status"], "stale");
        assert_eq!(&entry["proposal"], proposal);
        assert!(
            entry["notices"]
                .as_array()
                .unwrap()
                .iter()
                .any(|n| n["code"] == "openbindings.openapi.response-media-unmatched")
        );
        assert!(source.get("kept").is_none());
        assert!(source.get("missingTargets").is_none());
        assert_eq!(
            source["unusableBindings"][0]["entry"],
            "bindings/reading.kiln"
        );
        assert_eq!(
            source["unusableBindings"][0]["code"],
            "openbindings.openapi.response-media-unmatched"
        );
        let refused = pull(&[keep], 3);
        refused.says(&[
            "cannot keep bindings/reading.kiln",
            "OA31-105",
            "nothing was written",
            "openbindings.openapi.response-media-unmatched",
            &format!("ob source pull {DOC} kiln {apply}"),
        ]);
        assert_eq!(j.obi(), before);
    }
    for options in [&["-Fjson"][..], &["--preflight", "-Fjson"][..]] {
        let report = call(&j, "reading", options, 2);
        report.says(&[
            "ERR_BINDING_NOT_FOUND",
            "matches no content key for a 2xx response (OA31-105)",
            &format!("ob source pull {DOC} kiln --check shows proposals and unmatched bindings"),
        ]);
    }
    pull(&[apply], 0);
    assert!(j.obi()["sources"]["kiln"].get("x-ob-pull").is_none());
    let repaired = pull(&["--check", "-Fjson"], 0).json();
    assert_eq!(
        repaired["sources"][0]["report"]["existing"],
        json!([{"binding":"reading.kiln","status":"current"}])
    );
    let get = |accept| Wire::new("GET", "/reading", accept);
    let reading = |media| Reply::new(200, "42").field("Content-Type", media);
    host.expect(get(declared), reading(declared));
    assert_eq!(call(&j, "reading", &[], 0).json(), 42);

    host.expect(get(declared), reading(other_profile));
    let mismatch = call(&j, "reading", &[], 1);
    assert!(mismatch.out.is_empty());
    let printed = "application/json; charset=utf-8";
    mismatch.says(&[&format!(
        "To accept this response, set responseMedia to {printed:?}."
    )]);
    let mut broader = j.obi();
    broader["bindings"]["reading.kiln"]["data"]["responseMedia"] = json!(printed);
    j.file(DOC, broader.to_string());
    host.expect(get(printed), reading(other_profile));
    assert_eq!(call(&j, "reading", &[], 0).json(), 42);
    broader["bindings"]["reading.kiln"]["data"]["responseMedia"] = json!(JSON);
    j.file(DOC, broader.to_string());
    let checked = pull(&["--check", "-Fjson"], 0).json();
    assert_eq!(
        checked["sources"][0]["report"]["existing"],
        json!([{"binding":"reading.kiln","status":"current"}])
    );
    host.expect(get(JSON), reading(other_profile));
    assert_eq!(call(&j, "reading", &[], 0).json(), 42);
    j.finish();
}

#[test]
#[ignore = "requires a loopback socket for a binary file part"]
fn discord_binary_part() {
    let j = Journey::new("send a message with a binary attachment", 1);
    let host = &j.servers[0];
    let mut op = empty("upload");
    body(
        &mut op,
        "multipart/form-data",
        json!({"type":"object","required":["files[0]"],"properties":{
            "files[0]":{"type":"string","contentEncoding":"binary"},"payload_json":{"type":"string"}
        }}),
    );
    add(
        &j,
        &api("3.1.0", &host.url, json!({"/messages":{"post":op}})),
    );
    let expected = "--{boundary}\r\nContent-Disposition: form-data; name=\"files[0]\"; filename=\"blob\"\r\nContent-Type: application/octet-stream\r\n\r\n\0CLAY\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"payload_json\"\r\nContent-Type: text/plain\r\n\r\n{}\r\n--{boundary}--\r\n";
    host.expect(
        Wire::new("POST", "/messages", "*/*").multipart(expected),
        Reply::new(204, ""),
    );
    call(
        &j,
        "upload",
        &[
            "--input",
            r#"{"payload":{"files[0]":"AENMQVk=","payload_json":"{}"}}"#,
        ],
        0,
    );
    j.finish();
}

#[test]
#[ignore = "requires a loopback socket for a vendor JSON request"]
fn explicit_structured_suffix_media() {
    let j = Journey::new(
        "send vendor JSON through a structured-suffix declaration",
        1,
    );
    let host = &j.servers[0];
    let mut op = empty("publish");
    let schema = json!({"type":"object"});
    body(&mut op, JSON, schema.clone());
    op["requestBody"]["content"]["application/*+json"] = json!({"schema":schema});
    add(&j, &api("3.1.1", &host.url, json!({"/labels":{"post":op}})));
    let mut document = j.obi();
    let vendor = "application/vnd.x+json";
    document["bindings"]["publish.kiln"]["data"]["media"] = json!(vendor);
    j.file(DOC, document.to_string());
    host.expect(
        Wire::new("POST", "/labels", "*/*").body(vendor, r#"{"id":3}"#),
        Reply::new(204, ""),
    );
    call(&j, "publish", &["--input", r#"{"payload":{"id":3}}"#], 0);
    j.finish();
}

#[test]
#[ignore = "requires loopback for the service's undeclared response"]
fn a_corrected_description_and_binding_admit_the_received_response() {
    let j = Journey::new("repair a description that declares the wrong response", 1);
    let host = &j.servers[0];
    let mut spec = api(
        "3.1.0",
        &host.url,
        json!({"/hello":{"get":output("hello", JSON, json!({"type":"object"}))}}),
    );
    let location = format!("{}/spec", host.url);
    j.file("service.json", spec.to_string());
    let add = [
        "source",
        "add",
        DOC,
        "kiln",
        "--from",
        "service.json",
        "--location",
        &location,
    ];
    j.run(&[&add[..], &["--pull"]].concat(), 0);
    let reply = || Reply::new(200, "hello").field("Content-Type", "text/html; charset=utf-8");
    host.expect(Wire::new("GET", "/hello", JSON), reply());
    let first = call(&j, "hello", &[], 1);
    first.says(&[
        "correct a copy to declare text/html for status 200",
        &format!("ob source add {DOC} kiln --from '<file>' --location {location} --replace"),
        &format!("ob source pull {DOC} kiln --apply=bindings/hello.kiln"),
    ]);
    spec["paths"]["/hello"]["get"] = output("hello", "text/html", json!({"type":"string"}));
    j.file("service.json", spec.to_string());
    j.run(&[&add[..], &["--replace"]].concat(), 0);
    j.run(
        &["source", "pull", DOC, "kiln", "--apply=bindings/hello.kiln"],
        0,
    );
    host.expect(Wire::new("GET", "/hello", "text/html"), reply());
    assert_eq!(call(&j, "hello", &[], 0).json(), "hello");
    j.finish();
}
