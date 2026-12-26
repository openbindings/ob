//! Requests that are written from an array, and queries that are one value: each
//! from the pull of its description to the bytes that the service got.
use super::{
    http::{Reply, Wire},
    openapi::*,
    runner::{DOC, Journey, Report},
};
use serde_json::{Value, json};

/// A call that ob refuses, for a reason, before the service gets anything.
fn refused(j: &Journey, operation: &str, input: &Value, says: &[&str]) {
    let report = send(j, operation, input, 3);
    report.says(says);
    report.says(&["  the call was not sent\n", "hint: correct /"]);
}

fn send(j: &Journey, operation: &str, input: &Value, code: i32) -> Report {
    call(j, operation, &["--input", &input.to_string()], code)
}

/// Changes the data of a pulled binding, as its author does in an editor.
fn edit(j: &Journey, operation: &str, change: impl FnOnce(&mut Value)) {
    let mut doc = j.obi();
    change(&mut doc["bindings"][format!("{operation}.kiln")]["data"]);
    j.file(DOC, doc.to_string());
    validate(j);
}

#[test]
#[ignore = "requires a loopback socket for lists of parts"]
fn a_list_of_file_parts_goes_in_order() {
    let j = Journey::new("send photos of a firing as one list", 1);
    let host = &j.servers[0];
    let mut album = empty("album");
    album["requestBody"] = json!({"required":true,"content":{"multipart/mixed":{
        "schema":{"type":"array",
            "prefixItems":[{"type":"object","properties":{"title":{"type":"string"}}}],"items":{}},
        "prefixEncoding":[{"contentType":JSON}],
        "itemEncoding":{"contentType":"image/png, image/gif"}
    }}});
    let mut pages = empty("pages");
    pages["requestBody"] = json!({"required":true,"content":{"multipart/related":{
        "schema":{"type":"array","items":{"type":"string"}},
        "itemEncoding":{"contentType":"text/html",
            "headers":{"Content-Location":{"required":true,"schema":{"type":"string"}}}}
    }}});
    let mut files = empty("files");
    body(
        &mut files,
        "multipart/form-data",
        json!({"type":"array","items":{"type":"object","properties":{"photo":{}}}}),
    );
    add(
        &j,
        &api(
            "3.2.0",
            &host.url,
            json!({"/album":{"post":album},"/pages":{"post":pages},"/files":{"post":files}}),
        ),
    )
    .says(&[
        r#"Pull chose "image/png" for the multipart member "*""#,
        "partHeaders",
        "openbindings.openapi.part-header-required",
    ]);
    let input = &j.obi()["operations"]["album"]["input"]["properties"]["payload"];
    assert_eq!(input["type"], "array");

    // The author takes the other type, which every part after the first has.
    edit(&j, "album", |data| {
        data["partMedia"] = json!({"*":"image/gif"})
    });
    host.expect(
        Wire::new("POST", "/album", "*/*").parts(
            "multipart/mixed",
            concat!(
                "--{boundary}\r\nContent-Type: application/json\r\n\r\n{\"title\":\"glaze\"}\r\n",
                "--{boundary}\r\nContent-Type: image/gif\r\n\r\nGIF1\r\n",
                "--{boundary}\r\nContent-Type: image/gif\r\n\r\nGIF2\r\n--{boundary}--\r\n"
            ),
        ),
        Reply::new(204, ""),
    );
    let photos = json!({"payload":[{"title":"glaze"},"R0lGMQ==","R0lGMg=="]});
    send(&j, "album", &photos, 0);
    for wrong in [json!({"title":"glaze"}), json!("R0lGMQ==")] {
        refused(
            &j,
            "album",
            &json!({"payload":wrong}),
            &["as multipart/mixed: content of unnamed parts takes an array, one item for each"],
        );
    }
    refused(
        &j,
        "album",
        &json!({"payload":[]}),
        &["has at least one part"],
    );

    // A form given as a list keeps its order, and one name can stand twice.
    edit(&j, "files", |data| {
        data["input"]["filename"] = json!({"0":"first"})
    });
    host.expect(
        Wire::new("POST", "/files", "*/*").parts(
            "multipart/form-data",
            concat!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"photo\"; filename=\"a.gif\"\r\n",
                "Content-Type: application/octet-stream\r\n\r\nGIF1\r\n",
                "--{boundary}\r\nContent-Disposition: form-data; name=\"photo\"; filename=\"blob\"\r\n",
                "Content-Type: application/octet-stream\r\n\r\nGIF2\r\n--{boundary}--\r\n"
            ),
        ),
        Reply::new(204, ""),
    );
    let twice = json!({"first":"a.gif","payload":[{"photo":"R0lGMQ=="},{"photo":"R0lGMg=="}]});
    send(&j, "files", &twice, 0);
    refused(
        &j,
        "files",
        &json!({"payload":[{"photo":"R0lGMQ==","note":"b"}]}),
        &["an object with exactly one member"],
    );

    // The headers of a part without a name come from the member that the binding
    // names, and the refusal without one points there and not into the input.
    let bare = json!({"payload":["<p>Cone 6</p>"]});
    call(&j, "pages", &["--input", &bare.to_string()], 3).says(&[
        "Content-Location",
        "  the call was not sent\n",
        "hint: correct /bindings/pages.kiln/data/input",
    ]);
    edit(&j, "pages", |data| {
        data["input"]["partHeaders"] = json!({"/0":"links"})
    });
    host.expect(
        Wire::new("POST", "/pages", "*/*").parts(
            "multipart/related",
            "--{boundary}\r\nContent-Type: text/html\r\nContent-Location: kiln.html\r\n\r\n<p>Cone 6</p>\r\n--{boundary}--\r\n",
        ),
        Reply::new(204, ""),
    );
    let page = json!({"links":{"Content-Location":"kiln.html"},"payload":["<p>Cone 6</p>"]});
    send(&j, "pages", &page, 0);
    let mut other = page.clone();
    other["links"]["X-Kiln"] = json!("2");
    refused(
        &j,
        "pages",
        &other,
        &[r#"the header "X-Kiln", which its Encoding Object does not declare"#],
    );
    j.finish();
}

#[test]
#[ignore = "requires a loopback socket for sequences of records"]
fn a_sequence_is_sent_from_an_array() {
    let j = Journey::new("send readings and events as sequences", 1);
    let host = &j.servers[0];
    let mut paths = json!({});
    for (id, media, item) in [
        (
            "readings",
            "application/jsonl",
            json!({"type":["object","null"]}),
        ),
        (
            "events",
            "text/event-stream",
            json!({"type":"object","required":["data"],"properties":{
                "data":{"type":"string"},"event":{"type":"string"}}}),
        ),
    ] {
        let mut op = empty(id);
        op["requestBody"] = json!({"required":true,"content":{media:{"itemSchema":item}}});
        paths[format!("/{id}")] = json!({"post":op});
    }
    add(&j, &api("3.2.0", &host.url, paths));
    validate(&j);
    let input = &j.obi()["operations"]["readings"]["input"]["properties"]["payload"];
    assert_eq!(
        *input,
        json!({"type":"array","items":{"type":["object","null"]}})
    );
    for (id, media, value, bytes) in [
        (
            "readings",
            "application/jsonl",
            json!([{"cone":6},null]),
            "{\"cone\":6}\nnull\n",
        ),
        ("readings", "application/jsonl", json!([]), ""),
        (
            "events",
            "text/event-stream",
            json!([{"event":"cone","data":"6\nhot"}]),
            "event: cone\ndata: 6\ndata: hot\n\n",
        ),
    ] {
        host.expect(
            Wire::new("POST", format!("/{id}"), "*/*").body(media, bytes),
            Reply::new(204, ""),
        );
        send(&j, id, &json!({"payload":value}), 0);
    }
    for value in [json!({"cone":6}), json!("eyJjb25lIjo2fQ==")] {
        refused(
            &j,
            "readings",
            &json!({"payload":value}),
            &["a sequence of items is sent from an array, and it is not one"],
        );
    }
    refused(
        &j,
        "events",
        &json!({"payload":[{"event":"cone"}]}),
        &["its item 0 cannot be sent: an event without data is given to no reader"],
    );
    j.finish();
}

#[test]
#[ignore = "requires a loopback socket for whole queries"]
fn a_whole_query_is_one_value() {
    let j = Journey::new("search a ledger with a whole query", 1);
    let host = &j.servers[0];
    let mut search = empty("search");
    search["parameters"] = json!([{"in":"querystring","name":"q","required":true,
        "content":{"application/jsonpath":{"schema":{"type":"string"}}}}]);
    let mut legacy = search.clone();
    legacy["operationId"] = json!("legacy");
    legacy["parameters"][0]["content"] = json!({"text/plain":{"schema":{"type":"string"}}});
    add(
        &j,
        &api(
            "3.2.0",
            &host.url,
            json!({"/search":{"get":search},"/legacy":{"get":legacy}}),
        ),
    );
    let expect = |target: &str| {
        host.expect(Wire::new("GET", target, "*/*"), Reply::new(204, ""));
    };
    expect("/search?%24.a%5B0%5D");
    send(&j, "search", &json!({"q":"$.a[0]"}), 0);
    expect("/legacy?a%5B0%5D%3Db%20c");
    send(&j, "legacy", &json!({"q":"a[0]=b c"}), 0);
    refused(
        &j,
        "legacy",
        &json!({"q":{"a":"b"}}),
        &["its content media type is text, which takes a string, number or boolean"],
    );

    // The service wants its own encoding, which the author says in the binding.
    edit(&j, "legacy", |data| {
        data["querystringEncoded"] = json!(true)
    });
    expect("/legacy?a%5B0%5D=b+c&d=1");
    send(&j, "legacy", &json!({"q":"a%5B0%5D=b+c&d=1"}), 0);
    for wrong in ["a=b c", "a=%5"] {
        refused(
            &j,
            "legacy",
            &json!({"q":wrong}),
            &["the binding's querystringEncoded says that it is already encoded"],
        );
    }
    j.finish();
}

#[test]
#[ignore = "requires a loopback socket for arrays inside Swagger 2.0 arrays"]
fn swagger_arrays_inside_arrays_each_have_their_separator() {
    let j = Journey::new("ask for tiles by row and column", 1);
    let host = &j.servers[0];
    let rows = |place: &str, outer: &str, inner: &str| {
        json!([{"in":place,"name":"rows","required":true,"type":"array","collectionFormat":outer,
            "items":{"type":"array","collectionFormat":inner,"items":{"type":"string"}}}])
    };
    let mut query = empty("query");
    query["parameters"] = rows("query", "csv", "pipes");
    let mut path = empty("path");
    path["parameters"] = rows("path", "pipes", "csv");
    let mut form = empty("form");
    form["consumes"] = json!(["application/x-www-form-urlencoded"]);
    form["parameters"] = rows("formData", "multi", "csv");
    let origin = host.url.strip_prefix("http://").unwrap();
    add(
        &j,
        &json!({"swagger":"2.0","info":{"title":"Tiles","version":"1"},"host":origin,
            "schemes":["http"],"paths":{"/tiles":{"get":query,"post":form},"/tiles/{rows}":{"get":path}}}),
    );
    validate(&j);
    let value = json!({"rows":[["a","b"],["c"]]});
    host.expect(
        Wire::new("GET", "/tiles?rows=a%7Cb,c", "*/*"),
        Reply::new(204, ""),
    );
    send(&j, "query", &value, 0);
    host.expect(
        Wire::new("GET", "/tiles/a,b%7Cc", "*/*"),
        Reply::new(204, ""),
    );
    send(&j, "path", &value, 0);
    host.expect(
        Wire::new("POST", "/tiles", "*/*")
            .body("application/x-www-form-urlencoded", "rows=a%2Cb&rows=c"),
        Reply::new(204, ""),
    );
    send(&j, "form", &value, 0);
    refused(
        &j,
        "query",
        &json!({"rows":[["a,b"]]}),
        &["its item 0/0 holds a comma, which collectionFormat csv writes between items"],
    );
    refused(
        &j,
        "path",
        &json!({"rows":[[""]]}),
        &["expands to an empty segment, which names another resource"],
    );
    j.finish();
}
