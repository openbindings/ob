use super::{
    http::{Origin, Reply, Wire},
    openapi::{JSON, api, body, call, empty, json_reply, output, validate},
    runner::{DOC, Journey, Report},
};
use serde_json::{Value, json};

fn journey(name: &str, port: u16) -> Journey {
    Journey::with_services(name, vec![Origin::on_port(port)])
}

fn pull(j: &Journey, description: Value, input_members: &[&str]) -> (String, Report) {
    j.file("description.json", description.to_string());
    let added = j.run(
        &[
            "source",
            "add",
            DOC,
            "api",
            "--from",
            "description.json",
            "--pull",
            "-Fjson",
        ],
        0,
    );
    let offer = &added.json()["pull"]["sources"][0]["report"]["added"][0];
    let operation = offer["operation"]
        .as_str()
        .expect("the pulled operation")
        .to_owned();
    validate(j);
    j.run(&["source", "pull", DOC, "api", "--check"], 0);
    let contract = j.run(&["show", DOC, &operation, "-Fjson"], 0).json();
    for member in input_members {
        assert!(
            contract["input"]["properties"].get(member).is_some(),
            "the displayed input must describe {member}: {contract}"
        );
    }
    (operation, added)
}

#[test]
#[ignore = "requires a loopback socket for Google Speech request bytes"]
fn google_speech_sends_the_declared_base64_string_in_json() {
    let j = journey("send Base64 in the Google Speech request", 19950);
    let service = &j.servers[0];
    // googleapis.com/speech/v1, speech.speech.recognize and RecognitionAudio.
    let mut recognize = empty("speech.speech.recognize");
    body(
        &mut recognize,
        JSON,
        json!({"type":"object","properties":{
            "audio":{"type":"object","properties":{"content":{"type":"string","format":"byte"}}},
            "config":{"type":"object","properties":{"languageCode":{"type":"string"}}}
        }}),
    );
    let (operation, _) = pull(
        &j,
        api(
            "3.0.0",
            &service.url,
            json!({"/v1/speech:recognize":{"post":recognize}}),
        ),
        &["payload"],
    );
    let payload = r#"{"audio":{"content":"AP8="},"config":{"languageCode":"en-US"}}"#;
    service.expect(
        Wire::new("POST", "/v1/speech:recognize", "*/*").body(JSON, payload.as_bytes()),
        Reply::new(204, ""),
    );
    call(
        &j,
        &operation,
        &["--input", &format!(r#"{{"payload":{payload}}}"#)],
        0,
    );
    j.finish();
}

#[test]
#[ignore = "requires a loopback socket for Stripe list serialization"]
fn stripe_subscriptions_sends_the_list_as_repeated_brackets() {
    let j = journey("send a Stripe expansion list", 19951);
    let service = &j.servers[0];
    // stripe.com/2022-11-15, GetSubscriptions and its expand parameter.
    let mut list = empty("GetSubscriptions");
    list["parameters"] = json!([{"name":"expand","in":"query","schema":{"type":"array","items":{"type":"string"}},"style":"deepObject"}]);
    let (operation, added) = pull(
        &j,
        api(
            "3.0.0",
            &service.url,
            json!({"/v1/subscriptions":{"get":list}}),
        ),
        &["expand"],
    );
    added.says(&["array-format-chosen", "brackets", "expand"]);
    service.expect(
        Wire::new(
            "GET",
            "/v1/subscriptions?expand%5B%5D=data.customer&expand%5B%5D=data.latest_invoice",
            "*/*",
        ),
        Reply::new(204, ""),
    );
    call(
        &j,
        &operation,
        &[
            "--input",
            r#"{"expand":["data.customer","data.latest_invoice"]}"#,
        ],
        0,
    );
    j.finish();
}

#[test]
#[ignore = "requires loopback for both ways of supplying Trello credentials"]
fn trello_input_and_saved_login_send_the_same_call() {
    const KEY: &str = "test-trello-key";
    const TOKEN: &str = "test-trello-token";
    let mut j = journey("send Trello credentials as input or from context", 19952);
    j.protect(&[KEY, TOKEN]);
    let service = &j.servers[0];
    // trello.com/1.0, an old copy in a public collection, and no longer what Trello
    // publishes: getBoardsByIdBoard and its required key and token.
    let mut read = output("getBoardsByIdBoard", JSON, json!({"type":"object"}));
    read["parameters"] = json!([
        {"name":"idBoard","in":"path","required":true,"schema":{"type":"string"}},
        {"name":"key","in":"query","required":true,"schema":{"type":"string"}},
        {"name":"token","in":"query","required":true,"schema":{"type":"string"}}
    ]);
    read["security"] = json!([{"api_key":[]},{"api_token":[]}]);
    let mut description = api(
        "3.0.0",
        &format!("{}/1", service.url),
        json!({"/boards/{idBoard}":{"get":read}}),
    );
    description["components"]["securitySchemes"] = json!({
        "api_key":{"type":"apiKey","in":"query","name":"key"},
        "api_token":{"type":"apiKey","in":"query","name":"token"}
    });
    let (operation, added) = pull(&j, description, &["idBoard", "key", "token"]);
    added.says(&["parameter-credential", "api_key", "api_token"]);
    j.run(
        &["validate", DOC, "--operation", &operation, "--input", "{}"],
        1,
    )
    .says(&["required", "idBoard", "is missing"]);
    let target = format!("/1/boards/board7?key={KEY}&token={TOKEN}");
    let input = json!({"idBoard":"board7","key":KEY,"token":TOKEN}).to_string();
    service.expect(
        Wire::new("GET", &target, JSON),
        json_reply(&json!({"name":"Board"})),
    );
    call(&j, &operation, &["--input", &input], 0);
    service.expect(
        Wire::new("GET", &target, JSON),
        Reply::new(401, format!("Rejected {KEY} and {TOKEN}"))
            .field("WWW-Authenticate", format!(r#"Bearer realm="{TOKEN}""#)),
    );
    let rejected = call(&j, &operation, &["--input", &input, "-Fjson"], 1);
    rejected.says(&[
        "openbindings.openapi.status",
        "Rejected <masked> and <masked>",
    ]);
    let report: serde_json::Value =
        serde_json::from_str(rejected.err.lines().last().unwrap()).unwrap();
    assert_eq!(
        report["diagnostic"]["wwwAuthenticate"],
        json!([r#"Bearer realm="<masked>""#])
    );
    assert!(!rejected.err.contains("CONTEXT_REQUIRED"));

    // The old copy has the key and the token as two logins to choose from, and requires
    // both. Each fills only its own field, so no one login makes the call: the other
    // value must come from the input, also where both credentials are stored.
    // `run` checks that a refused call sends nothing.
    let board = r#"{"idBoard":"board7"}"#;
    let set = ["context", "set", DOC, "api", "-"];
    let store = |chosen: Option<&str>| {
        let mut context = json!({"credentials":{(&service.url):{"api_key":KEY,"api_token":TOKEN}}});
        if let Some(chosen) = chosen {
            context["security"] = json!([chosen]);
        }
        j.input(&set, Some(&context.to_string()), 0);
    };
    let lacking = |missing: &str| {
        call(&j, &operation, &["--input", board], 3).says(&[
            "parameter-required-absent",
            "the API description offers several logins, and a call uses only one of them: \
             api_key, or api_token",
            &format!("correct {missing} in the call input"),
        ]);
    };
    lacking("/token");
    store(None);
    lacking("/token");
    store(Some("api_key"));
    lacking("/token");
    store(Some("api_token"));
    lacking("/key");
    // Another value that is missing has nothing to do with them.
    let without_board = json!({"key":KEY,"token":TOKEN}).to_string();
    for format in ["-Ftext", "-Fjson"] {
        let stopped = call(&j, &operation, &["--input", &without_board, format], 3);
        stopped.says(&[
            "parameter-required-absent",
            "correct /idBoard in the call input",
        ]);
        assert!(!stopped.err.contains("login"), "{}", stopped.err);
    }
    let with_key = json!({"idBoard":"board7","key":KEY}).to_string();
    service.expect(
        Wire::new("GET", &target, JSON),
        json_reply(&json!({"name":"Board"})),
    );
    call(&j, &operation, &["--input", &with_key], 0);
    j.finish();
}

/// What Trello publishes, read on 24 December 2026: one login takes the key and the
/// token, for each operation that names none of its own, and neither is a parameter.
/// Most operations name OAuth2 alone, and take nothing from the key and the token.
#[test]
#[ignore = "requires loopback to see one call that carries both credentials"]
fn trello_today_sends_the_stored_key_and_token_together() {
    const KEY: &str = "test-trello-key";
    const TOKEN: &str = "test-trello-token";
    let mut j = Journey::new("call Trello as it describes itself today", 1);
    j.protect(&[KEY, TOKEN]);
    let service = &j.servers[0];
    let id =
        |name: &str| json!({"name":name,"in":"path","required":true,"schema":{"type":"string"}});
    // developer.atlassian.com/cloud/trello/swagger.v3.json
    let mut field = output("checklistField", JSON, json!({"type":"object"}));
    field["parameters"] = json!([id("id"), id("field")]);
    let mut board = output("get-boards-id", JSON, json!({"type":"object"}));
    board["parameters"] = json!([id("id")]);
    board["security"] = json!([{"OAuth2":["read:board:trello"]}]);
    let mut description = api(
        "3.0.0",
        &format!("{}/1", service.url),
        json!({"/checklists/{id}/{field}":{"get":field},"/boards/{id}":{"get":board}}),
    );
    description["security"] = json!([{"APIKey":[],"APIToken":[]}]);
    description["components"]["securitySchemes"] = json!({
        "APIKey":{"type":"apiKey","in":"query","name":"key"},
        "APIToken":{"in":"query","name":"token","type":"apiKey"},
        "OAuth2":{"type":"oauth2","flows":{"authorizationCode":{
            "authorizationUrl":"https://auth.example/authorize",
            "tokenUrl":"https://auth.example/token",
            "scopes":{"read:board:trello":"Read boards"}}}}
    });
    super::openapi::add(&j, &description);
    let source = "kiln";
    let credentials = json!({"credentials":{(&service.url):{"APIKey":KEY,"APIToken":TOKEN}}});
    j.input(
        &["context", "set", DOC, source, "-"],
        Some(&credentials.to_string()),
        0,
    );
    service.expect(
        Wire::new(
            "GET",
            format!("/1/checklists/list7/name?key={KEY}&token={TOKEN}"),
            JSON,
        ),
        json_reply(&json!({"_value":"Glazes"})),
    );
    let name = r#"{"id":"list7","field":"name"}"#;
    call(&j, "checklistField", &["--input", name], 0);
    call(&j, "get-boards-id", &["--input", r#"{"id":"board7"}"#], 3).says(&[
        "CONTEXT_REQUIRED",
        "missing login",
        "OAuth2",
    ]);
    j.finish();
}

#[test]
#[ignore = "requires loopback to record an S3-style query in a Paths key"]
fn s3_style_paths_key_sends_a_literal_query_before_the_version() {
    let j = journey("send the S3 object ACL subresource", 19953);
    let service = &j.servers[0];
    // amazonaws.com/s3/2006-03-01, GetObjectAcl. Express the acl
    // subresource as a query component of the Paths key.
    let mut read = empty("GetObjectAcl");
    read["parameters"] = json!([
        {"name":"Bucket","in":"path","required":true,"schema":{"type":"string"}},
        {"name":"Key","in":"path","required":true,"schema":{"type":"string"}},
        {"name":"versionId","in":"query","schema":{"type":"string"}}
    ]);
    let (operation, added) = pull(
        &j,
        api(
            "3.0.0",
            &service.url,
            json!({"/{Bucket}/{Key}?acl":{"get":read}}),
        ),
        &["Bucket", "Key", "versionId"],
    );
    added.says(&["paths-key-components", "?acl"]);
    service.expect(
        Wire::new("GET", "/example/record.txt?acl&versionId=v1", "*/*"),
        Reply::new(204, ""),
    );
    call(
        &j,
        &operation,
        &[
            "--input",
            r#"{"Bucket":"example","Key":"record.txt","versionId":"v1"}"#,
        ],
        0,
    );
    j.finish();
}

#[test]
#[ignore = "requires loopback for the OpenAPI 3.2 querystring parameter"]
fn openapi_32_sends_a_whole_query_form() {
    let j = journey("send an OpenAPI 3.2 whole query", 19954);
    let service = &j.servers[0];
    let mut read = empty("read");
    read["parameters"] = json!([{"name":"filters","in":"querystring","required":true,"content":{
        "application/x-www-form-urlencoded":{"schema":{"type":"object","properties":{"select":{"type":"string"}}}}
    }}]);
    let (operation, _) = pull(
        &j,
        api("3.2.0", &service.url, json!({"/read":{"get":read}})),
        &["filters"],
    );
    j.run(&["kind", "local.openapi-3.2.r4", "-Fjson"], 0)
        .says(&["querystring"]);
    service.expect(
        Wire::new("GET", "/read?select=hot+kiln", "*/*"),
        Reply::new(204, ""),
    );
    call(
        &j,
        &operation,
        &["--input", r#"{"filters":{"select":"hot kiln"}}"#],
        0,
    );
    j.finish();
}

fn json_query(server: &str) -> Value {
    let mut read = empty("read");
    read["parameters"] = json!([{"name":"filters","in":"querystring","content":{
        "application/json":{"schema":{"type":["object","null"],"properties":{"id":{"type":"integer"}}}}
    }}]);
    api("3.2.1", server, json!({"/read":{"get":read}}))
}

#[test]
#[ignore = "requires loopback to check the exact OpenAPI 3.2 JSON query"]
fn openapi_32_json_query_preserves_numbers_null_and_absence() {
    let j = Journey::new("send one JSON value as the whole query", 1);
    let service = &j.servers[0];
    let (operation, _) = pull(&j, json_query(&service.url), &["filters"]);
    for (input, target) in [
        (
            r#"{"filters":{"id":9007199254740993}}"#,
            "/read?%7B%22id%22%3A9007199254740993%7D",
        ),
        (r#"{"filters":null}"#, "/read?null"),
        ("{}", "/read"),
    ] {
        service.expect(Wire::new("GET", target, "*/*"), Reply::new(204, ""));
        call(&j, &operation, &["--input", input], 0);
    }
    let input = r#"{"filters":{"id":"bad"}}"#;
    j.run(
        &["validate", DOC, "--operation", &operation, "--input", input],
        1,
    )
    .says(&["/filters/id", "integer"]);
    service.expect(
        Wire::new("GET", "/read?%7B%22id%22%3A%22bad%22%7D", "*/*"),
        Reply::new(204, ""),
    );
    call(&j, &operation, &["--input", input], 0);
    j.finish();
}

#[test]
#[ignore = "requires loopback to verify the OpenAPI 3.2 JSON query excludes query credentials"]
fn openapi_32_json_query_never_prompts_for_or_replaces_an_unusable_key() {
    const KEY: &str = "test-json-query-key";
    for alternate in [false, true] {
        let mut j = Journey::new("respect a query credential election", 1);
        j.protect(&[KEY]);
        let service = &j.servers[0];
        let mut api = json_query(&service.url);
        api["components"]["securitySchemes"] = json!({
            "queryKey":{"type":"apiKey","in":"query","name":"token"},
            "headerKey":{"type":"apiKey","in":"header","name":"X-Key"}
        });
        api["security"] = if alternate {
            json!([{"queryKey":[]},{"headerKey":[]}])
        } else {
            json!([{"queryKey":[]}])
        };
        let (operation, _) = pull(&j, api, &["filters"]);
        let mut args = vec!["--input", r#"{"filters":null}"#, "-Fjson"];
        if alternate {
            let ctx =
                json!({"security":["queryKey"],"credentials":{(&service.url):{"headerKey":KEY}}});
            j.file("chosen.json", ctx.to_string());
            args.extend(["--context", "@chosen.json"]);
        }
        let refused = call(&j, &operation, &args, 3);
        let report: Value = serde_json::from_str(refused.err.lines().last().unwrap()).unwrap();
        if alternate {
            assert_eq!(report["code"], "CONTEXT_REQUIRED");
            assert_eq!(
                report["challenge"]["schema"]["properties"]["security"]["items"]["enum"],
                json!(["headerKey"])
            );
        } else {
            assert_eq!(report["code"], "ERR_REFUSED");
            assert!(report.get("challenge").is_none());
            call(&j, &operation, &["--input", "{}", "-Fjson"], 3)
                .says(&["CONTEXT_REQUIRED", "queryKey"]);
        }
        j.finish();
    }
}

#[test]
#[ignore = "requires loopback to send additional HTTP methods"]
fn openapi_32_pulls_and_sends_additional_methods_as_written() {
    let j = journey("send declared additional HTTP methods", 19957);
    let service = &j.servers[0];
    let description = api(
        "3.2.0",
        &service.url,
        json!({"/item":{"additionalOperations":{
            "COPY":empty("copyItem"),"ReIndex":empty("indexItem")
        }}}),
    );
    j.file("description.json", description.to_string());
    let added = j
        .run(
            &[
                "source",
                "add",
                DOC,
                "api",
                "--from",
                "description.json",
                "--pull",
                "-Fjson",
            ],
            0,
        )
        .json();
    let report = &added["pull"]["sources"][0]["report"];
    let offers = report["added"].as_array().expect("pull lists its offers");
    validate(&j);
    for (method, id) in [("COPY", "copyItem"), ("ReIndex", "indexItem")] {
        let offer = offers
            .iter()
            .find(|o| o["operation"] == id)
            .unwrap_or_else(|| panic!("pull did not offer {method}: {report}"));
        let key = offer["binding"].as_str().unwrap();
        assert_eq!(j.obi()["bindings"][key]["data"]["additionalMethod"], method);
        service.expect(Wire::new(method, "/item", "*/*"), Reply::new(204, ""));
        call(&j, id, &[], 0);
    }
    j.finish();
}

#[test]
#[ignore = "requires loopback to check API-key input in headers, cookies and Paths keys"]
fn ordinary_api_keys_stay_masked_in_diagnostics() {
    const KEY: &str = "a-test-key-value";
    let mut j = journey("mask a key wherever the request carries it", 19955);
    j.protect(&[KEY]);
    let service = &j.servers[0];
    let mut paths = serde_json::Map::new();
    for (slot, path, location) in [
        ("fromHeader", "/header", "header"),
        ("fromCookie", "/cookie", "cookie"),
        ("fromQuery", "/query?key={key}", "query"),
    ] {
        let mut read = output(slot, JSON, json!({"type":"object"}));
        read["parameters"] = json!([{"name":"key","in":location,"schema":{"type":"string"}}]);
        read["security"] = json!([{(location):[]}]);
        paths.insert(path.into(), json!({"get":read}));
    }
    let mut description = api("3.1.0", &service.url, paths.into());
    for location in ["header", "cookie", "query"] {
        description["components"]["securitySchemes"][location] =
            json!({"type":"apiKey","in":location,"name":"key"});
    }
    let (_, added) = pull(&j, description, &["key"]);
    let additions = added.json()["pull"]["sources"][0]["report"]["added"]
        .as_array()
        .unwrap()
        .clone();
    let input = json!({"key":KEY}).to_string();
    let document = j.run(&["show", DOC, "-Fjson"], 0).json();
    for (path, wire) in [
        (
            "/header",
            Wire::new("GET", "/header", JSON).field("key", KEY),
        ),
        (
            "/cookie",
            Wire::new("GET", "/cookie", JSON).field("cookie", format!("key={KEY}")),
        ),
        (
            "/query",
            Wire::new("GET", format!("/query?key={KEY}"), JSON),
        ),
    ] {
        let binding_path = if path == "/query" {
            "/query?key={key}"
        } else {
            path
        };
        let operation = additions
            .iter()
            .find_map(|offer| {
                let binding = offer["binding"].as_str()?;
                (document["bindings"][binding]["data"]["path"] == binding_path)
                    .then(|| offer["operation"].as_str().unwrap())
            })
            .unwrap();
        service.expect(wire, Reply::new(400, format!("Rejected {KEY}.")));
        let refused = call(&j, operation, &["--input", &input, "-Fjson", "--frames"], 1);
        refused.says(&["Rejected <masked>.", "openbindings.openapi.status"]);
        let frame = refused.out.lines().last().unwrap();
        let frame: Value = serde_json::from_str(frame).unwrap();
        let code = json!({"code": "openbindings.openapi.status"});
        assert_eq!(frame["error"], code, "a caller gets nothing of the answer");
    }
    #[cfg(unix)]
    {
        service.expect(
            Wire::new("GET", "/header", JSON).field("key", KEY),
            json_reply(&json!({})),
        );
        let prompted = j.terminal(
            &["invoke", DOC, "fromHeader"],
            &[("not echoed):", KEY), ("[Y/n] ", "n")],
            0,
        );
        assert_eq!(
            prompted.err.matches("not echoed):").count(),
            1,
            "{}",
            prompted.err
        );
    }
    j.finish();
}

#[test]
#[ignore = "requires loopback for a response that repeats an API key"]
fn a_response_that_repeats_a_key_does_not_leak_it_in_diagnostics() {
    // A pointer writes / and ~ as escapes.
    const KEY: &str = "test/key~value";
    let j = journey("preserve a result that repeats the caller's key", 19958);
    let service = &j.servers[0];
    let values = json!({"type":"object","properties":{"in":{"additionalProperties":{
        "anyOf":[{"properties":{"n":{"type":"integer"}}},{"type":"null"}]
    }},"only":{"additionalProperties":false}}});
    let mut read = output("read", JSON, values);
    read["parameters"] = json!([{"name":"key","in":"header","schema":{"type":"string"}}]);
    read["security"] = json!([{"k":[]}]);
    let mut description = api("3.1.0", &service.url, json!({"/read":{"get":read}}));
    description["components"]["securitySchemes"] =
        json!({"k":{"type":"apiKey","in":"header","name":"key"}});
    let (operation, _) = pull(&j, description, &["key"]);
    let held = json!({"credentials":{(&service.url):{"k":KEY}}}).to_string();
    j.file("context.json", &held);
    let result = json!({"in":{(KEY):{"n":KEY}},"only":{(KEY):1}});
    let read = |args: &[&str]| {
        service.expect(
            Wire::new("GET", "/read", JSON).field("key", KEY),
            json_reply(&result),
        );
        let report = call(&j, &operation, args, 0);
        assert_eq!(report.json(), result);
        assert!(!report.err.contains("warning:"));
        for form in [KEY, "test~1key~0value"] {
            assert!(!report.err.contains(form), "{}", report.err);
        }
    };
    read(&["--input", &json!({"key":KEY}).to_string()]);
    read(&["--context", "@context.json"]);
    j.run(&["context", "set", DOC, "api", "@context.json"], 0);
    read(&[]);
    j.finish();
}

#[test]
#[ignore = "requires loopback to check a result that repeats an API key"]
fn a_result_that_repeats_the_key_is_unchanged() {
    let j = journey("read a result that repeats the caller's key", 19956);
    let service = &j.servers[0];
    let mut read = output("read", JSON, json!({"type":"object"}));
    read["parameters"] = json!([{"name":"key","in":"query","schema":{"type":"string"}}]);
    read["security"] = json!([{"k":[]}]);
    let mut description = api("3.1.0", &service.url, json!({"/read":{"get":read}}));
    description["components"]["securitySchemes"] =
        json!({"k":{"type":"apiKey","in":"query","name":"key"}});
    let (operation, _) = pull(&j, description, &["key"]);
    let held = json!({"credentials":{(&service.url):{"k":"7"}}}).to_string();
    j.file("context.json", &held);
    // A short key also matches parts of other values, numbers included.
    let result = json!({"id":"board-7","count":7,"key":"7"});
    for args in [
        ["--input", r#"{"key":"7"}"#].as_slice(),
        &["--input", "{}", "--context", "@context.json"],
    ] {
        service.expect(Wire::new("GET", "/read?key=7", JSON), json_reply(&result));
        assert_eq!(call(&j, &operation, args, 0).json(), result);
    }
    j.finish();
}
