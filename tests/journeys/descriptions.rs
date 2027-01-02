use super::{
    http::{Reply, Wire},
    openapi::*,
    runner::{DOC, Journey},
};
use serde_json::{Value, json};

#[test]
fn an_omitted_operation_ref_gives_the_publishers_bundle_hint_once() {
    let j = Journey::new("recover operations split across files", 0);
    let location = "https://kiln.example/service.json";
    let mut spec = api(
        "3.1.0",
        "https://kiln.example",
        json!({"/a":{"get":{"$ref":"a.yaml"}},"/b":{"post":{"$ref":"b.yaml#/operation"}}}),
    );
    let args = [
        "source",
        "add",
        DOC,
        "kiln",
        "--from",
        "service.json",
        "--location",
        location,
        "--replace",
        "--pull",
    ];
    let hint = "hint: bundle the description and the files ob needs into one file";
    j.file("service.json", spec.to_string());
    let added = j.run(&args, 0);
    assert_eq!(added.err.matches(hint).count(), 1, "{}", added.err);
    added.says(&[
        &format!("ob source add {DOC} kiln --from '<file>' --location {location} --replace --pull"),
        "ask the publisher for a bundled description with the files ob needs (2 in all",
    ]);
    spec["openapi"] = json!("3.0.3");
    j.file("service.json", spec.to_string());
    let excluded = j.run(&args, 0);
    excluded.says(&[r#"holds "$ref": "a.yaml", which OpenAPI does not define there"#]);
    assert_eq!(excluded.err.matches(hint).count(), 1, "{}", excluded.err);
    spec["openapi"] = json!("3.1.0");
    spec["paths"] = json!({"/a":{"get":{"$ref":"#/components/example"}},"/b":{"post":{}}});
    j.file("service.json", spec.to_string());
    assert!(!j.run(&args, 0).err.contains(hint));
    // An external operation reference can be the only relative part.
    for (reference, needs_location) in [("a.yaml", true), ("https://parts.example/a.yaml", false)] {
        spec["paths"] = json!({"/a":{"get":{"$ref":reference}}});
        j.file("service.json", spec.to_string());
        let local = j.run(
            &[
                "source",
                "add",
                DOC,
                "kiln",
                "--from",
                "service.json",
                "--replace",
                "--pull",
            ],
            0,
        );
        let hint = local.err.split(hint).nth(1).unwrap();
        let command = hint
            .lines()
            .find(|l| l.contains("--from '<file>'"))
            .unwrap();
        assert_eq!(
            command.contains("--location '<url>'"),
            needs_location,
            "{command}"
        );
    }
    j.finish();
}

#[test]
fn a_missing_document_names_init_and_source_add_checks_the_parent() {
    let j = Journey::new("start a document before adding a source", 0);
    let missing = "new doc.obi";
    let add = j.run(
        &["source", "add", missing, "api", "--from", "source.json"],
        2,
    );
    add.says(&[
        "ERR_DOCUMENT_UNREADABLE",
        "hint: ob init 'new doc.obi' starts one; then run this command again",
    ]);
    assert!(!j.path(missing).exists());
    let nested = "new/absent.obi";
    let args = ["source", "add", nested, "api", "--from", "source.json"];
    let no_parent = j.run(&args, 2);
    no_parent.says(&[
        "directory new does not exist",
        "ERR_DOCUMENT_UNREADABLE",
        "create the directory",
    ]);
    assert!(!no_parent.err.contains("ob init"), "{}", no_parent.err);
    std::fs::create_dir(j.path("new")).unwrap();
    j.run(&args, 2).says(&[&format!(
        "hint: ob init {nested} starts one; then run this command again"
    )]);
    j.run(&["init", nested], 0);
    assert!(
        j.run(&["invoke", missing, "read"], 2)
            .err
            .contains("ob init")
    );
    j.finish();
}

#[test]
#[ignore = "requires a loopback proxy"]
fn a_forward_proxys_sign_in_response_offers_the_sign_in_step() {
    let j = Journey::new(
        "read a description through a proxy that asks for sign-in",
        1,
    );
    let proxy = &j.servers[0];
    let url = "http://descriptions.invalid/spec";
    proxy.expect(description_request(url), Reply::new(407, ""));
    let report = j.run(&["source", "add", DOC, "api", "--from", url], 2);
    report.says(&[
        &format!(
            "the proxy {} asks for sign-in (407)",
            proxy.url.trim_start_matches("http://")
        ),
        "fetch the description with a tool that can sign in",
        "--from - with its URL as --location",
    ]);
    assert!(!report.err.contains("check the URL"));
    j.finish();
}

#[test]
#[ignore = "requires loopback for failed description retrievals"]
fn failed_description_reads_offer_the_next_step() {
    let mut j = Journey::new("recover from description retrieval failures", 1);
    let secret = "private-signed-ticket";
    j.protect(&[secret]);
    let host = &j.servers[0];
    let url = format!("{}/desc?ticket={secret}&page=1", host.url);
    let args = |url: &str| j.run(&["source", "add", DOC, "api", "--from", url], 2);
    for status in [410, 429, 500, 503] {
        host.expect(
            description_request(&format!("/desc?ticket={secret}&page=1")),
            Reply::new(status, "").field("Retry-After", format!("120 {secret} {}", "a".repeat(70))),
        );
        let error = args(&url);
        if status == 410 {
            error.says(&["check the URL, or give a file with --from FILE --location URL"]);
            assert!(!error.err.contains("Retry-After"));
        } else {
            let shown = format!(
                "answered HTTP {status}, Retry-After: <masked>20 <masked> {}...",
                "a".repeat(64 - 5 - secret.len())
            );
            error.says(&[&shown, "the server reported an error; try again later, or give a file with --from FILE --location URL"]);
        }
    }
    host.expect(
        description_request(&format!("/desc?ticket={secret}&page=1")),
        Reply::new(302, "").field("Location", "/busy"),
    );
    host.expect(
        description_request("/busy"),
        Reply::new(503, "").field("Retry-After", secret),
    );
    args(&url).says(&["answered HTTP 503, Retry-After: <masked>"]);
    let unused = "127.0.0.1:9";
    args(&format!("http://{unused}/desc")).says(&[&format!("check that the service at {unused} is running, or give a file with --from FILE --location URL")]);
    j.finish();
}

#[test]
fn replacement_check_and_text_dry_runs() {
    let j = Journey::new("check description drift and preview source edits", 0);
    let mut spec = api(
        "3.1.1",
        "https://api.example.test",
        json!({"/ping":{"get":empty("ping")}}),
    );
    j.file("source.json", spec.to_string());
    let args = &["source", "add", DOC, "api", "--from", "source.json"];
    let before = std::fs::read(j.path(DOC)).unwrap();
    let added = j.merged(&[&args[..], &["--dry-run"]].concat(), 0);
    assert!(added.starts_with("would add source api"), "{added}");
    assert!(added.contains("\n--- journey.obi.json\n"), "{added}");
    assert_eq!(std::fs::read(j.path(DOC)).unwrap(), before);
    j.run(args, 0);

    let pull = j.merged(&["source", "pull", DOC, "api", "--dry-run"], 0);
    assert!(
        pull.find("would add 1 operation and 1 binding").unwrap()
            < pull.find("\n--- journey.obi.json\n").unwrap(),
        "{pull}"
    );
    let before = std::fs::read(j.path(DOC)).unwrap();
    let replacement = [&args[..], &["--replace"]].concat();
    let check = [&replacement[..], &["--check"]].concat();
    for (status, change) in [(0, "no-change"), (1, "changed")] {
        if status == 1 {
            spec["info"]["version"] = json!("2");
            j.file("source.json", spec.to_string());
        }
        let text = j.run(&check, status);
        assert!(text.out.contains(if status == 0 {
            "no change"
        } else {
            "would replace source api"
        }));
        let answer = j.run(&[&check[..], &["-Fjson"]].concat(), status).json();
        let preview = j
            .run(&[&replacement[..], &["--dry-run", "-Fjson"]].concat(), 0)
            .json();
        assert_eq!(answer, preview);
        assert_eq!(answer["change"], change);
        assert_eq!(answer["applied"], false);
        let quiet = j.run(&[&check[..], &["-q", "-Fjson"]].concat(), status);
        assert!(quiet.out.is_empty() && quiet.err.is_empty());
        assert_eq!(std::fs::read(j.path(DOC)).unwrap(), before);
    }
    j.run(&[&args[..], &["--check"]].concat(), 2)
        .says(&["--check needs --replace"]);
    j.run(&[&replacement[..], &["-q"]].concat(), 2)
        .says(&["takes -q only with --check"]);
    j.finish();
}

#[test]
#[ignore = "replays document admission through the CLI"]
fn admission_hints_distinguish_the_description_from_its_obi() {
    let j = Journey::new("reduce an over-limit description", 0);
    let nodes = "0,".repeat(3_000_000);
    j.file(
        "large.json",
        format!(r#"{{"openapi":"3.1.0","x-nodes":[{nodes}0]}}"#),
    );
    let refused = j.run(&["source", "add", DOC, "large", "--from", "large.json"], 2);
    refused.says(&[
        "ob help documents gives the limits",
        "operations you need with their references and components",
    ]);
    j.file(
        "deep.json",
        format!(
            r#"{{"openapi":"3.1.0","x-deep":{}0{}}}"#,
            "[".repeat(130),
            "]".repeat(130)
        ),
    );
    let deep = j.run(&["source", "add", DOC, "deep", "--from", "deep.json"], 2);
    deep.says(&["128 levels deep", "reduce the nesting", "ob help openapi"]);
    assert!(!deep.err.contains("ob help documents"));
    assert!(!deep.err.contains("extract the operations"));
    let help = j.run(&["help", "openapi"], 0);
    let words = help.out.split_whitespace().collect::<Vec<_>>().join(" ");
    for sentence in [
        "128 levels deep",
        "32 MiB",
        "1,000,000 values",
        "limit names the bound that stopped the call",
        "openbindings.openapi.response-media-undeclared",
        "counting default if it covers an unlisted 2xx",
    ] {
        assert!(words.contains(sentence), "{sentence:?}\n{}", help.out);
    }
    assert!(help.out.lines().count() <= 150);
    assert!(help.out.lines().all(|line| line.chars().count() <= 80));
    j.file(
        DOC,
        format!(r#"{{"openbindings":"0.2.0","x-nodes":[{nodes}0]}}"#),
    );
    let obi = j.run(&["invoke", DOC, "read", "--preflight"], 3);
    obi.says(&["ob help documents gives the limits"]);
    assert!(!obi.err.contains("extract the operations"));
    j.finish();
}

#[test]
#[ignore = "requires a loopback socket for the OpenAPI description and calls"]
fn patch_editions_and_yaml() {
    for (index, version) in [
        "3.0.0", "3.0.1", "3.0.2", "3.0.3", "3.0.4", "3.1.0", "3.1.1", "3.1.2",
    ]
    .into_iter()
    .enumerate()
    {
        let j = Journey::new(format!("read samples with OpenAPI {version}"), 1);
        let origin = &j.servers[0];
        let text = include_str!("samples.yaml").replace("EDITION", version);
        let yaml = format!(
            "\u{feff}{}\r\n",
            text.lines().collect::<Vec<_>>().join("\r\n")
        );
        let location = format!("{}/specs/kiln.yaml", origin.url);
        match index % 3 {
            0 => {
                origin.expect(
                    description_request("/specs/kiln.yaml"),
                    Reply::new(200, yaml).field("Content-Type", "application/yaml"),
                );
                j.run(&["source", "add", DOC, "kiln", "--from", &location], 0);
            }
            1 => {
                j.file("kiln.yaml", yaml);
                j.run(
                    &[
                        "source",
                        "add",
                        DOC,
                        "kiln",
                        "--from",
                        "kiln.yaml",
                        "--location",
                        &location,
                    ],
                    0,
                );
            }
            _ => {
                j.input(
                    &[
                        "source",
                        "add",
                        DOC,
                        "kiln",
                        "--from",
                        "-",
                        "--location",
                        &location,
                    ],
                    Some(&yaml),
                    0,
                );
            }
        }
        let source = &j.obi()["sources"]["kiln"];
        assert_eq!(
            source["kind"],
            if version.starts_with("3.0.") {
                "local.openapi-3.0.r4"
            } else {
                KIND31
            }
        );
        let desc = &source["data"]["document"];
        assert_eq!(desc["x-country"], "NO");
        assert_eq!(desc["x-day"], "2026-01-02");
        assert_eq!(desc["x-alias"], json!({"label":"probe"}));
        assert_eq!(
            desc["paths"]["/samples/{jar}"]["get"]["responses"]["200"]["description"],
            "Sample count\n"
        );
        assert!(desc["paths"]["/samples/{jar}"]["get"]["responses"]["4XX"].is_object());
        j.run(&["source", "pull", DOC, "kiln"], 0)
            .says(&["bindings/sample.kiln"]);
        validate(&j);
        j.run(&["source", "pull", DOC, "--check"], 0)
            .says(&["--replace --dry-run", &location]);
        origin.expect(
            Wire::new("GET", "/v1/samples/caf%C3%A9?limit=2", JSON).field("x-batch", "a/b+c="),
            json_reply(&json!(9007199254740993u64)),
        );
        assert_eq!(
            call(
                &j,
                "sample",
                &["--input", r#"{"jar":"café","limit":2,"X-Batch":"a/b+c="}"#],
                0
            )
            .out,
            "9007199254740993\n"
        );
        j.finish();
    }
}

#[test]
#[ignore = "requires loopback sockets for redirected description retrieval"]
fn acquire_and_repair() {
    let j = Journey::new(
        "redirect a split description and replace it with a complete one",
        2,
    );
    let entry = &j.servers[0];
    let host = &j.servers[1];
    let path = "/specs/kiln.json";
    let url = format!("{}{path}", host.url);
    let args = ["source", "add", DOC, "kiln", "--from", &url];
    let before = j.obi();
    let only = json!({"location":url}).to_string();
    j.run(
        &[
            "source", "add", DOC, "kiln", "--kind", KIND31, "--data", &only,
        ],
        2,
    )
    .says(&["--from", &url]);
    host.expect(
        description_request(path),
        Reply::new(401, "sign in").field("WWW-Authenticate", "Bearer"),
    );
    j.run(&args, 2).says(&["401", "sign-in", "--from -"]);
    let mut doc = api(
        "3.1.1",
        "/v1",
        json!({"/pots":{"$ref":"parts/pots.yaml"},"/status":{"get":empty("status")}}),
    );
    j.file(
        "parts/pots.yaml",
        "get: {operationId: pots, responses: {'204': {description: OK}}}",
    );
    entry.expect(
        description_request("/start"),
        Reply::new(301, "").field("Location", &url),
    );
    host.expect(description_request(path), json_reply(&doc));
    let moved = j.run(
        &[
            "source",
            "add",
            DOC,
            "kiln",
            "--from",
            &format!("{}/start", entry.url),
            "--pull",
        ],
        0,
    );
    moved.says(&[
        "parts/pots.yaml",
        "redocly bundle",
        "--location",
        "their credentials",
        &host.url,
    ]);
    assert_eq!(j.obi()["sources"]["kiln"]["data"]["location"], url);
    j.run(&["source", "pull", DOC, "kiln", "--prune"], 3)
        .says(&[
            "pruning needs an exhaustive pull",
            "1 file",
            &format!("{}/specs/parts/pots.yaml", host.url),
            "redocly bundle",
            &format!("--location {url} --replace --pull"),
        ]);
    doc["paths"]["/pots"] = json!({"get":empty("pots")});
    host.expect(description_request(path), json_reply(&doc));
    j.run(&[&args[..], &["--replace", "--pull"]].concat(), 0);
    validate(&j);
    host.expect(Wire::new("GET", "/v1/pots", "*/*"), Reply::new(204, ""));
    assert!(call(&j, "pots", &[], 0).out.is_empty());
    let saved = j.obi();
    for (bad, reason) in [
        // A 3.1 source keeps its kind: only --kind moves it to Swagger 2.0's.
        (
            "swagger: '2.0'",
            "a Swagger 2.0 description, which local.openapi-3.1.r4 does not read",
        ),
        ("openapi: 3.1.1\nx-stamp:\n  <<: {name: pot}", "/x-stamp/<<"),
    ] {
        let text = format!("{bad}\ninfo: {{title: Pots, version: '2'}}\npaths: {{}}");
        let said = j.input(
            &["source", "add", DOC, "kiln", "--from", "-", "--replace"],
            Some(&text),
            if bad.contains("<<") { 2 } else { 3 },
        );
        said.says(&[reason]);
        if bad.contains("<<") {
            said.says(&["line 3", "Expand the merge."]);
        }
        assert_eq!(j.obi(), saved);
    }
    assert_ne!(before, saved);
    let expanded =
        "openapi: 3.1.1\nx-stamp:\n  name: pot\ninfo: {title: Pots, version: '2'}\npaths: {}";
    j.input(
        &["source", "add", DOC, "kiln", "--from", "-", "--replace"],
        Some(expanded),
        0,
    );
    j.finish();
}

/// A Swagger 2.0 description is added under its own kind, pulled and
/// called where its host, basePath and schemes place the operation. A
/// refresh that moves the host says so, and the next call goes only there.
#[test]
#[ignore = "requires loopback sockets for Swagger 2.0 calls"]
fn swagger_calls_follow_host_base_path_and_schemes() {
    let j = Journey::new("add, pull and call a Swagger 2.0 description", 2);
    let (first, moved) = (&j.servers[0], &j.servers[1]);
    let spec = |url: &str| {
        json!({"swagger":"2.0","info":{"title":"Kiln ledger","version":"1"},
            "host":url.strip_prefix("http://").unwrap(),"basePath":"/v1","schemes":["http"],
            "produces":[JSON],
            "paths":{"/jars":{"get":{"operationId":"jars",
                "responses":{"200":{"description":"Jars","schema":{"type":"integer"}}}}}}})
    };
    let add = ["source", "add", DOC, "kiln", "--from", "swagger.json"];
    j.file("swagger.json", spec(&first.url).to_string());
    j.run(&add, 0);
    assert_eq!(j.obi()["sources"]["kiln"]["kind"], "local.openapi-2.0.r4");
    j.run(&["source", "pull", DOC, "kiln"], 0)
        .says(&["bindings/jars.kiln"]);
    validate(&j);
    first.expect(Wire::new("GET", "/v1/jars", JSON), json_reply(&json!(3)));
    assert_eq!(call(&j, "jars", &[], 0).out, "3\n");
    j.file("swagger.json", spec(&moved.url).to_string());
    j.run(&[&add[..], &["--replace"]].concat(), 0)
        .says(&["server changed from", &format!("{}/v1", moved.url)]);
    moved.expect(Wire::new("GET", "/v1/jars", JSON), json_reply(&json!(4)));
    assert_eq!(call(&j, "jars", &[], 0).out, "4\n");
    j.finish();
}

/// A Swagger 2.0 operation can require a `Content-Type` header. The type that a body is
/// sent with is that header, once. Another one next to a body, or none without a body, is
/// refused and not sent.
#[test]
#[ignore = "requires loopback sockets for Swagger 2.0 calls"]
fn a_required_swagger_content_type_is_that_of_the_body() {
    let j = Journey::new("call a Swagger 2.0 operation that requires Content-Type", 1);
    let host = &j.servers[0];
    let spec = json!({"swagger":"2.0","info":{"title":"Kiln ledger","version":"1"},
        "host":host.url.strip_prefix("http://").unwrap(),"schemes":["http"],
        "consumes":[JSON],
        "paths":{"/jars":{"post":{"operationId":"fill",
            "parameters":[
                {"name":"Content-Type","in":"header","type":"string","required":true},
                {"name":"jar","in":"body","schema":{"type":"object"}}],
            "responses":{"204":{"description":"Filled"}}}}}});
    j.file("swagger.json", spec.to_string());
    let add = ["source", "add", DOC, "kiln", "--from", "swagger.json"];
    j.run(&[&add[..], &["--pull"]].concat(), 0);
    validate(&j);
    // The author's own binding can give the header as well.
    let mut obi = j.obi();
    obi["operations"]["tag"] = json!({});
    obi["bindings"]["tag.author"] = json!({"operation":"tag","source":"kiln","data":{
        "path":"/jars","method":"post",
        "input":{"header":{"Content-Type":"type"},"body":"jar"}}});
    j.file(DOC, obi.to_string());
    let jar = json!({"size":3});
    let sent = || Wire::new("POST", "/jars", "*/*").body(JSON, jar.to_string());
    let fill = |operation: &str, input: &Value, code| {
        call(
            &j,
            operation,
            &["--input", &input.to_string(), "-Fjson"],
            code,
        )
    };
    for (operation, input) in [
        ("fill", json!({"payload":jar})),
        ("tag", json!({"jar":jar})),
        ("tag", json!({"jar":jar,"type":JSON})),
    ] {
        host.expect(sent(), Reply::new(204, ""));
        fill(operation, &input, 0);
    }
    for (operation, input, said) in [
        ("fill", json!({}), "Content-Type"),
        ("tag", json!({}), "Content-Type"),
        ("tag", json!({"jar":jar,"type":"text/csv"}), JSON),
    ] {
        let refused = fill(operation, &input, 3);
        refused.says(&["ERR_REFUSED", said, "\"mayHaveTakenEffect\":false"]);
        assert!(!host.has_received(), "{operation} {input}");
    }
    j.finish();
}

/// Context kept across a Swagger 2.0 refresh is judged by the host the
/// operations now have, not by a servers member 2.0 does not read.
#[test]
fn a_kept_swagger_context_names_the_moved_host() {
    const KEY: &str = "synthetic-swagger-key-7f3a";
    let mut j = Journey::new("keep context across a Swagger 2.0 host move", 0);
    j.protect(&[KEY]);
    let spec = |host: &str, title: &str| {
        json!({"swagger":"2.0","info":{"title":title,"version":"1"},
            "host":host,"basePath":"/v1","schemes":["https"],
            "servers":[{"url":"https://old.example/v1"}],
            "securityDefinitions":{"staff":{"type":"apiKey","name":"X-Key","in":"header"}},
            "security":[{"staff":[]}],
            "paths":{"/seal":{"post":{"operationId":"seal",
                "responses":{"204":{"description":"Sealed"}}}}}})
    };
    j.file("swagger.json", spec("old.example", "Kiln").to_string());
    j.run(&["source", "add", DOC, "kiln", "--from", "swagger.json"], 0);
    j.file(
        "ctx.json",
        json!({"server":{"baseUrl":"https://old.example/v1"},
            "credentials":{"https://old.example":{"staff":KEY}}})
        .to_string(),
    );
    j.run(&["context", "set", DOC, "kiln", "@ctx.json"], 0);
    let replace = [
        "source",
        "add",
        DOC,
        "kiln",
        "--from",
        "swagger.json",
        "--keep-context",
        "--replace",
        "--dry-run",
    ];
    j.file(
        "swagger.json",
        spec("old.example", "Kiln ledger").to_string(),
    );
    let same = j.run(&replace, 0);
    assert!(!same.err.contains("the kept server"), "{}", same.err);
    j.file("swagger.json", spec("new.example", "Kiln").to_string());
    let moved = j.run(&replace, 0);
    moved.says(&[
        "the kept server.baseUrl is https://old.example/v1, but the new description offers https://new.example/v1",
    ]);
    // The stored base URL still holds the credential at its own origin.
    assert!(!moved.err.contains("is not kept"), "{}", moved.err);
    j.finish();
}

#[test]
#[ignore = "requires loopback for a redirect to an HTML page"]
fn description_url_serves_html() {
    let j = Journey::new("find the raw description behind a documentation page", 2);
    let origin = &j.servers[0];
    let site = &j.servers[1];
    let start = format!("{}/start", origin.url);
    let page = format!("{}/docs", site.url);
    let args = ["source", "add", DOC, "kiln", "--from", &start];
    let before = j.obi();
    origin.expect(
        description_request("/start"),
        Reply::new(301, "").field("Location", &page),
    );
    site.expect(
        description_request("/docs"),
        Reply::new(200, "<html>API documentation</html>")
            .field("Content-Type", "Text/HTML; charset=utf-8"),
    );
    j.run(&args, 2).says(&[
        &format!("{page} served an HTML page"),
        "give --from the URL of the raw source description",
    ]);
    assert_eq!(before, j.obi());
    origin.expect(
        description_request("/start"),
        Reply::new(200, "openapi: 3.1.1\ninfo:\n\ttitle: Broken\n")
            .field("Content-Type", "text/html"),
    );
    let invalid = j.run(&args, 2);
    invalid.says(&["line 3, column 1", "indented with a tab"]);
    assert!(!invalid.err.contains("HTML page"));
    assert_eq!(before, j.obi());
    // A readable description still imports when its publisher mislabels it.
    let spec = api("3.1.1", &origin.url, json!({}));
    origin.expect(
        description_request("/start"),
        Reply::new(200, spec.to_string()).field("Content-Type", "text/html"),
    );
    j.run(&args, 0);
    j.finish();
}

#[test]
fn changing_only_the_location_does_not_move_an_absolute_server() {
    let j = Journey::new("move the description while comparing its server", 0);
    let args = [
        "source",
        "add",
        DOC,
        "kiln",
        "--from",
        "service.json",
        "--replace",
        "-Fjson",
    ];
    let located = [
        &args[..],
        &["--location", "https://example.org/api/openapi.json"],
    ]
    .concat();
    for (server, moves) in [("https://service.example", false), ("../service", true)] {
        j.file(
            "service.json",
            api("3.1.0", server, json!({"/read":{"get":empty("read")}})).to_string(),
        );
        j.run(&located, 0);
        let preview = j.run(&[&args[..], &["--dry-run"]].concat(), 0);
        preview.says(&[
            "would drop its recorded location https://example.org/api/openapi.json",
            "--location https://example.org/api/openapi.json",
        ]);
        for command in [&args[..], &located[..]] {
            let report = j.run(command, 0);
            if command == &args[..] {
                let check = j.run(&["source", "pull", DOC, "kiln", "--check"], 0);
                assert_eq!(
                    check.err.contains("--location '<url>'"),
                    moves,
                    "{}",
                    check.err
                );
            }
            assert_eq!(
                report.err.contains("drops its recorded location"),
                command == &args[..]
            );
            assert_eq!(
                report.err.contains("server changed from"),
                moves,
                "{}",
                report.err
            );
            assert_eq!(
                report.json()["replacementNotes"]
                    .as_array()
                    .is_some_and(|a| !a.is_empty()),
                moves
            );
        }
    }
    j.finish();
}

#[test]
fn replacing_from_standard_input_reports_a_dropped_location() {
    let j = Journey::new("retain the location when replacing from standard input", 0);
    let spec = api(
        "3.1.0",
        "https://service.example",
        json!({"/read":{"get":empty("read")}}),
    )
    .to_string();
    let url = "https://service.example/openapi.json";
    let replace = [
        "source",
        "add",
        DOC,
        "kiln",
        "--from",
        "-",
        "--replace",
        "-Fjson",
    ];
    j.input(
        &[&replace[..], &["--location", url]].concat(),
        Some(&spec),
        0,
    );
    let before = j.obi();
    for (flags, action) in [(&["--dry-run"][..], "would drop"), (&[][..], "drops")] {
        let report = j.input(&[&replace[..], flags].concat(), Some(&spec), 0);
        report.says(&[
            &format!("from standard input {action} its recorded location {url}"),
            &format!("to retain that location, give --location {url}"),
        ]);
        if flags.is_empty() {
            assert!(j.obi()["sources"]["kiln"]["data"].get("location").is_none());
        } else {
            assert_eq!(j.obi(), before);
        }
    }
    j.finish();
}

#[test]
fn replacement_compares_path_and_operation_servers() {
    let j = Journey::new("replace a description with operation and path servers", 0);
    let mut spec = api(
        "3.1.1",
        "https://root.example",
        json!({
            "/stock":{"servers":[{"url":"https://path.example"}],"get":empty("read"),"post":empty("write")}
        }),
    );
    spec["paths"]["/stock"]["get"]["servers"] = json!([{"url":"https://operation.example"}]);
    add(&j, &spec);
    let args = [
        "source",
        "add",
        DOC,
        "kiln",
        "--from",
        "service.json",
        "--replace",
        "-Fjson",
    ];

    spec["paths"]["/stock"]["servers"][0]["url"] = json!("https://new-path.example");
    j.file("service.json", spec.to_string());
    let preview = j.run(&[&args[..], &["--dry-run"]].concat(), 0).json();
    assert_eq!(
        preview["replacementNotes"],
        json!([
            "server would change from https://path.example/ to https://new-path.example/ for 1 operation (POST /stock)"
        ])
    );
    j.run(&args, 0);

    spec["paths"]["/stock"]["get"]["servers"][0]["url"] = json!("https://new-operation.example");
    j.file("service.json", spec.to_string());
    let written = j.run(&args, 0).json();
    assert_eq!(
        written["replacementNotes"],
        json!([
            "server changed from https://operation.example/ to https://new-operation.example/ for 1 operation (GET /stock)"
        ])
    );
    spec["paths"]["/stock"]
        .as_object_mut()
        .unwrap()
        .remove("servers");
    spec["paths"]["/stock"]["get"]
        .as_object_mut()
        .unwrap()
        .remove("servers");
    j.file("service.json", spec.to_string());
    assert_eq!(
        j.run(&args, 0).json()["replacementNotes"],
        json!(["servers changed for 2 operations"])
    );
    j.finish();
}

#[test]
fn unreadable_descriptions_name_the_yaml_cause() {
    let j = Journey::new("correct a YAML description rejected on ingestion", 0);
    let before = j.obi();
    for (input, why) in [
        ("", "the input is empty"),
        (
            "openapi: 3.1.0\ninfo:\n  title: Acc\u{9f}ounts\n",
            "line 3, column 13, invalid YAML: unexpected character U+009F (C1 control character)",
        ),
        (
            "openapi: 3.1.0\ninfo:\n  title: 'a long\n title'\n",
            "a continuation line in a quoted YAML scalar is under-indented",
        ),
        (
            "openapi: 3.1.0\ninfo:\n  title: \"a\u{80}b\"\n",
            "invalid YAML: ",
        ),
    ] {
        let report = j.input(
            &["source", "add", DOC, "kiln", "--from", "-"],
            Some(input),
            2,
        );
        report.says(&["cannot read standard input: at line", "column", why]);
        assert!(!report.err.contains("neither JSON nor valid YAML"));
        assert_eq!(j.obi(), before);
    }
    j.finish();
}

#[test]
fn truncated_json_keeps_its_position_and_file_repair_hint() {
    let j = Journey::new("correct a truncated JSON description", 0);
    for (input, why) in [
        (
            r#"{"paths":{"#,
            "the JSON text ends before its value is complete",
        ),
        (r#"{"paths":]}"#, "the text is not valid JSON"),
        (r#"{"é":"\q"}"#, r"column 7, invalid JSON escape \q"),
        (
            r#"{"paths":"\u12x4"}"#,
            r"column 11, invalid JSON escape \u12x4",
        ),
    ] {
        j.file("service.json", input);
        j.run(&["source", "add", DOC, "kiln", "--from", "service.json"], 2)
            .says(&[
                "at line 1, column",
                why,
                "correct the description file and add it again",
            ]);
    }
    j.finish();
}

#[test]
fn a_malformed_escape_ends_at_the_string_and_escapes_controls_once() {
    let j = Journey::new("identify the malformed escape in a string", 0);
    for (input, spelling) in [
        (r#"{"a":"\uZZ"}"#, r"\uZZ"),
        ("{\"a\":\"\\\u{1}\"}", r"\u0001"),
        (r#"{"a":"\💧é"}"#, r"\💧"),
    ] {
        let report = j.input(
            &["source", "add", DOC, "kiln", "--from", "-"],
            Some(input),
            2,
        );
        let error = report
            .err
            .lines()
            .find(|line| line.contains("cannot read"))
            .unwrap();
        assert!(
            error.ends_with(&format!("line 1, column 7, invalid JSON escape {spelling}")),
            "{error}"
        );
    }
    j.finish();
}

#[test]
#[ignore = "uses loopback to read a malformed description"]
fn an_invalid_escape_keeps_its_position_over_stdin_and_url() {
    let j = Journey::new("read a malformed JSON escape", 1);
    let origin = &j.servers[0];
    let invalid = "{\n \"a\":\"\\q\"}";
    let why = r"line 2, column 7, invalid JSON escape \q";
    j.input(
        &["source", "add", DOC, "api", "--from", "-"],
        Some(invalid),
        2,
    )
    .says(&[why, "correct the text"]);
    origin.expect(description_request("/bad.json"), Reply::new(200, invalid));
    j.run(
        &[
            "source",
            "add",
            DOC,
            "api",
            "--from",
            &format!("{}/bad.json", origin.url),
        ],
        2,
    )
    .says(&[why, "correct a copy of the description"]);
    j.finish();
}

#[test]
fn prune_caps_its_missing_files_and_omissions_separately() {
    let j = Journey::new("prune a source with many unread Path Items", 0);
    let mut paths = json!({});
    for i in 0..177 {
        paths[format!("/part{i:03}")] = json!({"$ref":format!("part{i:03}.yaml")});
    }
    j.file(
        "split.json",
        api("3.1.0", "https://example.org", paths).to_string(),
    );
    j.run(
        &[
            "source",
            "add",
            DOC,
            "kiln",
            "--from",
            "split.json",
            "--location",
            "https://example.org/split.json",
        ],
        0,
    );
    let before = j.obi();
    let refused = j.run(&["source", "pull", DOC, "kiln", "--prune"], 3);
    refused.says(&[
        "part009.yaml",
        "and 167 more resources",
        "and 167 more omissions",
        &format!(
            "ob source pull {DOC} kiln --check -F json lists every omission and missing resource"
        ),
        "redocly bundle",
    ]);
    assert_eq!(refused.err.matches("    ob source add ").count(), 1);
    assert!(!refused.err.contains("Supply the resource at"));
    assert!(refused.err.contains(
        "hint: ask the publisher for a bundled description with the files ob needs (177 in all"
    ));
    assert!(
        !refused
            .err
            .lines()
            .any(|line| line.trim().ends_with("/part010.yaml"))
    );
    let report = j
        .run(&["source", "pull", DOC, "kiln", "--check", "-Fjson"], 0)
        .json();
    let omitted = report["sources"][0]["report"]["omitted"]
        .as_array()
        .unwrap();
    assert_eq!(omitted.len(), 177);
    assert!(
        omitted
            .iter()
            .any(|entry| entry.to_string().contains("part176.yaml"))
    );
    assert_eq!(j.obi(), before);
    for mode in [None, Some("--check"), Some("--dry-run")] {
        let mut args = vec!["source", "pull", DOC, "kiln"];
        args.extend(mode);
        let result = j.run(&args, 0);
        assert_eq!(
            result.err.matches("--replace --pull").count(),
            1,
            "{}",
            result.err
        );
        assert_eq!(
            result.err.matches("hint: ask the publisher").count(),
            1,
            "{}",
            result.err
        );
        assert!(
            !result.err.contains("Supply the resource at"),
            "{}",
            result.err
        );
        result.says(&[
            "ask the publisher for a bundled description with the files ob needs (177 in all",
            "and 167 more resources; -F json lists them all",
            "and 167 more omissions; -F json lists them all",
            "--pull adds every operation the pull offers. To choose, omit --pull",
            "--apply=<entry> or --add=<binding>",
        ]);
    }
    j.finish();
}

#[test]
#[ignore = "uses loopback to distinguish access refusal from a challenge"]
fn a_description_sign_in_example_requires_a_challenge() {
    let j = Journey::new("read a forbidden description", 1);
    let host = &j.servers[0];
    let args = [
        "source",
        "add",
        DOC,
        "api",
        "--from",
        &format!("{}/spec.json", host.url),
    ];
    let before = j.obi();
    host.expect(
        description_request("/spec.json"),
        Reply::new(403, "forbidden"),
    );
    let refused = j.run(&args, 2);
    refused.says(&[
        "refused access (HTTP 403) (ERR_DOCUMENT_UNREADABLE)",
        "check your access to the description",
        "--from FILE --location URL",
    ]);
    assert!(!refused.err.contains("sign-in"));
    assert!(!refused.err.contains("curl"));
    host.expect(
        description_request("/spec.json"),
        Reply::new(403, "").field("WWW-Authenticate", "Basic realm=\"test\""),
    );
    let basic = j.run(&args, 2);
    basic.says(&["asks for sign-in (403)", "with a tool that can sign in"]);
    assert!(!basic.err.contains("Bearer"));
    host.expect(
        description_request("/spec.json"),
        Reply::new(401, "").field("WWW-Authenticate", "Bearer realm=\"test\""),
    );
    j.run(&args, 2)
        .says(&["asks for sign-in (401)", "Authorization: Bearer"]);
    for reply in [
        Reply::new(401, "").field(
            "WWW-Authenticate",
            "Basic realm=\"a,b\", Bearer realm=\"c\"",
        ),
        Reply::new(401, "")
            .field("WWW-Authenticate", "Basic realm=\"a\"")
            .field("WWW-Authenticate", "bEaReR"),
    ] {
        host.expect(description_request("/spec.json"), reply);
        j.run(&args, 2).says(&["Authorization: Bearer"]);
    }
    host.expect(
        description_request("/spec.json"),
        Reply::new(401, "").field(
            "WWW-Authenticate",
            r#"Basic realm="a, Bearer realm=\"fake\"", bearer = "parameter""#,
        ),
    );
    let basic = j.run(&args, 2);
    basic.says(&["with a tool that can sign in"]);
    assert!(
        !basic.err.contains("Authorization: Bearer"),
        "{}",
        basic.err
    );
    assert_eq!(j.obi(), before);
    j.finish();
}

#[test]
fn a_scripted_replacement_refusal_ends_with_a_json_error() {
    let j = Journey::new("refuse replacing a source without consent", 0);
    let mut description = api(
        "3.1.0",
        "https://example.test",
        json!({"/read":{"get":empty("read")}}),
    );
    add(&j, &description);
    let before = std::fs::read(j.path(DOC)).unwrap();
    description["info"]["version"] = json!("2");
    j.file("replacement.json", description.to_string());
    let refused = j.run(
        &[
            "source",
            "add",
            DOC,
            "kiln",
            "--from",
            "replacement.json",
            "-Fjson",
        ],
        3,
    );
    assert!(refused.out.is_empty());
    let report: Value = serde_json::from_str(refused.err.lines().last().unwrap()).unwrap();
    assert_eq!(report["code"], "ERR_REFUSED");
    assert_eq!(report["source"], "kiln");
    assert_eq!(report["message"], "source kiln already exists");
    assert_eq!(
        report["hints"],
        json!(["give --replace to replace this source"])
    );
    assert_eq!(std::fs::read(j.path(DOC)).unwrap(), before);
    j.finish();
}

#[test]
#[ignore = "uses loopback to order two concurrent source writes"]
fn a_scripted_source_write_reports_a_changed_document() {
    let j = Journey::new("lose a source write to a concurrent replacement", 1);
    let host = &j.servers[0];
    let mut description = api(
        "3.1.0",
        "https://example.test",
        json!({"/read":{"get":empty("read")}}),
    );
    add(&j, &description);
    description["info"]["version"] = json!("winner");
    j.file("winner.json", description.to_string());
    let directory = j.path(DOC).parent().unwrap().to_path_buf();
    description["info"]["version"] = json!("loser");
    host.expect(
        description_request("/spec.json"),
        json_reply(&description).before_send(move || {
            let winner = std::process::Command::new(env!("CARGO_BIN_EXE_ob"))
                .args([
                    "source",
                    "add",
                    DOC,
                    "kiln",
                    "--from",
                    "winner.json",
                    "--replace",
                ])
                .current_dir(&directory)
                .env("OB_CONFIG_DIR", directory.join("winner-config"))
                .output()
                .unwrap();
            assert!(
                winner.status.success(),
                "{}",
                String::from_utf8_lossy(&winner.stderr)
            );
        }),
    );
    let lost = j.run(
        &[
            "source",
            "add",
            DOC,
            "kiln",
            "--from",
            &format!("{}/spec.json", host.url),
            "--replace",
            "-Fjson",
        ],
        3,
    );
    assert!(lost.out.is_empty());
    let report: Value = serde_json::from_str(lost.err.lines().last().unwrap()).unwrap();
    assert_eq!(report["code"], "ERR_DOCUMENT_CHANGED");
    assert!(
        report["message"]
            .as_str()
            .unwrap()
            .contains("nothing was written")
    );
    assert_eq!(
        report["hints"],
        json!(["run the same command again to start from the file as it is now"])
    );
    assert_eq!(
        j.obi()["sources"]["kiln"]["data"]["document"]["info"]["version"],
        "winner"
    );
    j.finish();
}

#[test]
fn replacement_preview_preserves_the_server_template() {
    let j = Journey::new("preview the spelling of a relative server template", 0);
    let mut description = api(
        "3.1.0",
        "/api/{region}/%7Bliteral%7D",
        json!({"/read":{"get":empty("read")}}),
    );
    description["servers"][0]["variables"] = json!({"region":{"default":"west"}});
    j.file("spec.json", description.to_string());
    let args = ["source", "add", DOC, "api", "--from", "spec.json"];
    j.run(
        &[&args[..], &["--location", "https://example.test/spec.json"]].concat(),
        0,
    );
    let line = "server would change from https://example.test/api/{region}/%7Bliteral%7D to /api/{region}/%7Bliteral%7D";
    let preview = j.run(
        &[&args[..], &["--replace", "--dry-run", "-Fjson"]].concat(),
        0,
    );
    assert_eq!(preview.json()["replacementNotes"], json!([line]));
    j.run(&[&args[..], &["--replace"]].concat(), 0)
        .says(&[&line.replace("would change", "changed")]);
    j.finish();
}

#[test]
fn replacement_preview_preserves_the_case_of_a_host_variable() {
    let j = Journey::new("preview a change to a templated server host", 0);
    let old = "https://{Tenant}.example.test/v{v}";
    let new = "https://other.example.test/v{v}";
    let mut description = api("3.1.0", old, json!({"/read":{"get":empty("read")}}));
    description["servers"][0]["variables"] =
        json!({"Tenant":{"default":"test"},"v":{"default":"1"}});
    j.file("spec.json", description.to_string());
    let args = [
        "source",
        "add",
        DOC,
        "api",
        "--from",
        "spec.json",
        "--location",
        "https://example.test/spec.json",
    ];
    j.run(&args, 0);
    description["servers"][0]["url"] = json!(new);
    description["servers"][0]["variables"] = json!({"v":{"default":"1"}});
    j.file("spec.json", description.to_string());
    let expected = format!("server would change from {old} to {new}");
    let preview = [&args[..], &["--replace", "--dry-run"]].concat();
    j.run(&preview, 0).says(&[&expected]);
    let report = j.run(&[&preview[..], &["-Fjson"]].concat(), 0).json();
    assert_eq!(report["replacementNotes"], json!([expected]));
    j.finish();
}

#[test]
fn only_a_description_that_depends_on_a_base_gets_a_location_placeholder() {
    for (server, reference, needs_location) in [
        (
            "https://kiln.example",
            "https://parts.example/a.yaml",
            false,
        ),
        ("../service", "https://parts.example/a.yaml", true),
        ("", "https://parts.example/a.yaml", true),
        ("https://kiln.example", "parts/a.yaml", true),
    ] {
        let j = Journey::new("supply a location only when the description needs it", 0);
        let mut spec = api(
            "3.1.0",
            server,
            json!({
                "/ok":{"get":empty("read")}, "/split":{"$ref":reference}, "/omitted":{"get":{"$ref":reference}}
            }),
        );
        if server.is_empty() {
            spec.as_object_mut().unwrap().remove("servers");
        }
        j.file("service.json", spec.to_string());
        let add = j.run(&["source", "add", DOC, "api", "--from", "service.json"], 0);
        let pull = j.run(&["source", "pull", DOC, "api"], 0);
        let check = j.run(&["source", "pull", DOC, "api", "--check"], 0);
        for report in [add, pull, check] {
            let commands: Vec<_> = report
                .err
                .lines()
                .filter(|line| line.contains("--from '<file>'"))
                .collect();
            assert!(!commands.is_empty(), "{}", report.err);
            for command in commands {
                assert_eq!(
                    command.contains("--location '<url>'"),
                    needs_location,
                    "{command}"
                );
            }
        }
        j.finish();
    }
}

#[test]
fn check_names_the_missing_path_item_file_without_a_location() {
    let j = Journey::new("check a split description added from a file", 0);
    let spec = api(
        "3.0.4",
        "http://127.0.0.1",
        json!({
            "/pots":{"$ref":"parts/paths.yaml#/pots"}, "/status":{"get":empty("status")}
        }),
    );
    add(&j, &spec);
    let before = j.obi();
    j.run(&["source", "pull", DOC, "kiln", "--check"], 0)
        .says(&[
            r#"Pull could not read the Path Item at "/pots"."#,
            "parts/paths.yaml#/pots",
            "has no base",
        ]);
    let check = j.run(&["source", "pull", DOC, "kiln", "--check", "-Fjson"], 0);
    check.says(&["parts/paths.yaml", "redocly bundle"]);
    let report = check.json();
    let omission = &report["sources"][0]["report"]["omitted"][0];
    assert_eq!(
        omission["reasonCode"],
        "openbindings.openapi.path-item-resource-missing"
    );
    assert_eq!(omission["details"]["declaration"], "/paths/~1pots/$ref");
    assert_eq!(
        omission["details"]["inventory"]["requiredResources"],
        json!(["parts/paths.yaml"])
    );
    assert!(
        report["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w["details"] == json!(["parts/paths.yaml"]))
    );
    let pull = j.run(&["source", "pull", DOC, "kiln", "-Fjson"], 0).json();
    assert_eq!(
        pull["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|w| w["details"] == json!(["parts/paths.yaml"]))
            .count(),
        1
    );
    let prune = j.run(&["source", "pull", DOC, "kiln", "--prune"], 3);
    let bundle =
        format!("ob source add {DOC} kiln --from '<file>' --replace --pull --location '<url>'");
    prune.says(&["parts/paths.yaml", "redocly bundle", &bundle]);
    assert!(!prune.err.contains("--keep-context"));
    j.input(
        &["context", "set", DOC, "kiln", "-"],
        Some(r#"{"server":{"url":"http://127.0.0.1"}}"#),
        0,
    );
    let keep = format!("{bundle} --keep-context");
    for (option, code) in [("--check", 0), ("--prune", 3)] {
        j.run(&["source", "pull", DOC, "kiln", option], code)
            .says(&[&keep, "--keep-context carries the stored context"]);
    }
    let combined = add(&j, &spec);
    combined.says(&[&keep]);
    assert_eq!(combined.err.matches("redocly bundle").count(), 1);
    assert_eq!(j.obi(), before);
    j.finish();
}

#[test]
#[ignore = "requires a loopback socket for calls through a large description"]
fn large_description() {
    let j = Journey::new("import a description over eight MiB", 1);
    let service = &j.servers[0];
    let mut spec = api(
        "3.0.4",
        &service.url,
        json!({"/kilns":{"get":empty("kilns")}}),
    );
    spec["info"]["description"] = json!("fired clay ".repeat(810_000));
    let result = add(&j, &spec);
    result.says(&["bindings/kilns.kiln"]);
    service.expect(Wire::new("GET", "/kilns", "*/*"), Reply::new(204, ""));
    assert!(call(&j, "kilns", &[], 0).out.is_empty());
    j.finish();
}

#[test]
#[ignore = "requires a loopback socket for a call through a high-node-count YAML description"]
fn many_yaml_nodes() {
    let j = Journey::new("import YAML with over half a million nodes", 1);
    let host = &j.servers[0];
    let mut doc = format!(
        "openapi: 3.1.2\ninfo: {{title: Glaze, version: '1'}}\nservers: [{{url: '{}'}}]\npaths:\n  /mix: {{get: {{operationId: mix, responses: {{204: {{description: Mixed}}}}}}}}\nx-samples:\n",
        host.url
    );
    let row = format!("  - [{}1]\n", "1,".repeat(999));
    for _ in 0..501 {
        doc.push_str(&row);
    }
    j.file("mix.yaml", doc);
    j.run(
        &["source", "add", DOC, "kiln", "--from", "mix.yaml", "--pull"],
        0,
    )
    .says(&["bindings/mix.kiln"]);
    host.expect(Wire::new("GET", "/mix", "*/*"), Reply::new(204, ""));
    assert!(call(&j, "mix", &[], 0).out.is_empty());
    j.finish();
}

#[test]
#[ignore = "requires a loopback socket for a located YAML source"]
fn signed_location_hint() {
    let j = Journey::new("refresh a YAML source with a query in its location", 1);
    let host = &j.servers[0];
    // This is an ordinary query value. ob records the retrieval URL in the OBI.
    let path = "/kilns.yaml?edition=sample-query";
    let url = format!("{}{path}", host.url);
    let text = "openapi: 3.0.4\ninfo: {title: Kilns, version: '1'}\npaths:\n  /ware: {get: {operationId: list, responses: {204: {description: OK}}}}\nx-names:\n  '<<': quoted\n";
    host.expect(
        description_request(path),
        Reply::new(200, text).field("Content-Type", "text/yaml"),
    );
    let added = j.run(&["source", "add", DOC, "kiln", "--from", &url, "--pull"], 0);
    added.says(&["kilns.yaml?...", "holds a query"]);
    assert!(!added.err.contains("sample-query"));
    let source = &j.obi()["sources"]["kiln"]["data"];
    assert_eq!(source["location"], url);
    assert_eq!(source["document"]["x-names"]["<<"], "quoted");
    let hint = j.run(&["source", "pull", DOC, "--check"], 0);
    hint.says(&["--from", "--replace --dry-run"]);
    assert!(hint.err.contains("set DESCRIPTION_URL to a fresh URL"));
    assert!(!hint.err.contains("'<url>'"));
    assert!(!hint.err.contains("sample-query"));
    let validate = j.run(&["validate", DOC, "-F", "json"], 0).json();
    assert_eq!(validate["documents"][0]["conclusion"], "conformant");
    host.expect(Wire::new("GET", "/ware", "*/*"), Reply::new(204, ""));
    call(&j, "list", &[], 0);
    j.finish();
}

#[test]
#[ignore = "requires a loopback socket for a redirect to a signed description URL"]
fn a_refresh_through_a_signed_redirect_keeps_the_explicit_location() {
    let j = Journey::new("record a stable location for a signed description", 1);
    let host = &j.servers[0];
    let from_path = "/releases/latest";
    let base_path = "/docs/kiln.yaml";
    let from = format!("{}{from_path}", host.url);
    let base = format!("{}{base_path}", host.url);
    let signed = "/signed/kiln.yaml?signature=private-query";
    let contents = "openapi: 3.1.0\ninfo: {title: Kilns, version: '1'}\nservers: [{url: './v1'}]\npaths:\n  /ware: {get: {operationId: list, responses: {204: {description: OK}}}}\n";
    let expect_fetch = |path| {
        host.expect(
            description_request(path),
            Reply::new(302, "").field("Location", signed),
        );
        host.expect(description_request(signed), Reply::new(200, contents));
    };
    let args = ["source", "add", DOC, "kiln", "--from", &from];
    expect_fetch(from_path);
    let default = j.run(&args, 0);
    default.says(&[
        "holds a query",
        "ob recorded that URL as source kiln's location, which refresh hints read from",
        "relative servers resolve against it",
        "to record a different URL",
        &format!("--from {from} --location {from} --replace"),
    ]);
    assert!(!default.err.contains("private-query"));
    assert_eq!(
        j.obi()["sources"]["kiln"]["data"]["location"],
        format!("{}{signed}", host.url)
    );
    let hint = j.run(&["source", "pull", DOC, "kiln", "--check"], 0);
    hint.says(&["set DESCRIPTION_URL to a fresh URL", "--replace --dry-run"]);
    assert!(!hint.err.contains("private-query"));

    expect_fetch(from_path);
    let override_args = [&args[..], &["--location", &base, "--replace"]].concat();
    j.run(&[&override_args[..], &["--pull"]].concat(), 0)
        .says(&[
            "after a redirect",
            "relative servers resolve against the location given with --location",
            &base,
        ]);
    let saved = j.obi();
    assert_eq!(saved["sources"]["kiln"]["data"]["location"], base);
    let hint = j.run(&["source", "pull", DOC, "kiln", "--check"], 0);
    hint.says(&[&format!(
        "--from {base} --location {base} --replace --dry-run"
    )]);
    expect_fetch(base_path);
    let preview = j
        .run(
            &[
                "source",
                "add",
                DOC,
                "kiln",
                "--from",
                &base,
                "--location",
                &base,
                "--replace",
                "--dry-run",
                "-F",
                "json",
            ],
            0,
        )
        .json();
    assert_eq!(preview["change"], "no-change");
    assert_eq!(j.obi(), saved);
    host.expect(
        Wire::new("GET", "/docs/v1/ware", "*/*"),
        Reply::new(204, ""),
    );
    assert!(call(&j, "list", &[], 0).out.is_empty());
    j.finish();
}

#[test]
#[ignore = "requires a loopback socket"]
fn edition_registry() {
    let j = Journey::new("check the installed OpenAPI editions", 1);
    let host = &j.servers[0];
    let kinds = j.run(&["kind", "-F", "json"], 0).json();
    let installed: Vec<_> = kinds["kinds"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["kind"].as_str().unwrap())
        .collect();
    assert!(installed.contains(&KIND31) && installed.contains(&"local.openapi-3.0.r4"));
    let kind = "local.openapi-3.2.r5";
    assert!(installed.contains(&kind));
    assert!(!installed.contains(&"example.openapi@1"));
    for version in ["3.2.0", "3.2.1"] {
        let spec = api(version, &host.url, json!({"/load":{"get":empty("load")}}));
        j.file("edition.json", spec.to_string());
        let args = [
            "source",
            "add",
            DOC,
            "kiln",
            "--from",
            "edition.json",
            "--pull",
            "--replace",
        ];
        j.run(&args, 0);
        assert_eq!(j.obi()["sources"]["kiln"]["kind"], kind);
        validate(&j);
        host.expect(Wire::new("GET", "/load", "*/*"), Reply::new(204, ""));
        call(&j, "load", &[], 0);
    }
    // Explicit embedded source data is another public entry point.
    let spec = api("3.1.1", &host.url, json!({"/wash":{"get":empty("wash")}}));
    j.file("source.json", json!({"document":spec}).to_string());
    let added = j.run(
        &[
            "source",
            "add",
            DOC,
            "embedded",
            "--kind",
            KIND31,
            "--data",
            "@source.json",
        ],
        0,
    );
    added.says(&["source pull", "embedded"]);
    j.run(&["source", "pull", DOC, "embedded"], 0);
    host.expect(Wire::new("GET", "/wash", "*/*"), Reply::new(204, ""));
    call(&j, "wash", &[], 0);
    j.finish();
}

#[test]
#[ignore = "requires a loopback socket to check output against an embedded schema"]
fn embedded_relative_id() {
    let j = Journey::new(
        "resolve a schema identifier inside an embedded description",
        1,
    );
    let host = &j.servers[0];
    let mut spec = api(
        "3.1.2",
        &host.url,
        json!({"/tile":{"get":output("tile",JSON,json!({"$ref":"tile.json"}))}}),
    );
    spec["components"] = json!({"schemas":{"Tile":{"$id":"tile.json","type":"integer"}}});
    add(&j, &spec);
    let doc = j.obi();
    assert_eq!(
        doc["operations"]["tile"]["output"],
        json!({"$ref":"#/schemas/Tile"})
    );
    assert_eq!(doc["schemas"]["Tile"]["type"], "integer");
    host.expect(
        Wire::new("GET", "/tile", JSON),
        json_reply(&json!("not a count")),
    );
    let result = call(&j, "tile", &[], 0);
    assert_eq!(result.json(), json!("not a count"));
    j.run(
        &[
            "validate",
            DOC,
            "--operation",
            "tile",
            "--output",
            &result.out,
        ],
        1,
    )
    .says(&["integer"]);
    j.finish();
}

#[test]
#[ignore = "requires a loopback socket for a reference resolved against a source location"]
fn locate_relative_schema() {
    let j = Journey::new("give an embedded schema identifier its retrieval base", 1);
    let host = &j.servers[0];
    let mut spec = api(
        "3.1.1",
        &host.url,
        json!({"/tile":{"get":output("tile",JSON,json!({"$ref":"#/components/schemas/Tile"}))}}),
    );
    spec["components"] = json!({"schemas":{"Tile":{"type":"object","properties":{"grade":{"$ref":"#/components/schemas/Grade"}}},"Grade":{"$id":"grade.json","type":"integer"}}});
    let added = add(&j, &spec);
    assert!(!added.err.contains("schema-not-projected"), "{}", added.err);
    let doc = j.obi();
    assert_eq!(
        doc["schemas"]["Tile"]["properties"]["grade"]["$ref"],
        "#/schemas/Grade"
    );
    assert_eq!(doc["schemas"]["Grade"]["type"], "integer");
    let url = format!("{}/glaze.json", host.url);
    host.expect(description_request("/glaze.json"), json_reply(&spec));
    j.run(
        &["source", "add", DOC, "kiln", "--from", &url, "--replace"],
        0,
    );
    j.run(&["source", "pull", DOC, "--apply"], 0);
    host.expect(
        Wire::new("GET", "/tile", JSON),
        json_reply(&json!({"grade":"soft"})),
    );
    let result = call(&j, "tile", &[], 0);
    assert_eq!(result.json(), json!({"grade":"soft"}));
    j.run(
        &[
            "validate",
            DOC,
            "--operation",
            "tile",
            "--output",
            &result.out,
        ],
        1,
    )
    .says(&["/grade", "integer"]);
    j.finish();
}

#[test]
#[ignore = "requires a loopback socket for the repaired description"]
fn nested_reference() {
    let j = Journey::new("repair an external schema used by a request body", 1);
    let host = &j.servers[0];
    let mut put = empty("grade");
    body(&mut put, JSON, json!({"$ref":"parts/grade.json"}));
    let mut spec = api("3.1.2", &host.url, json!({"/grades":{"post":put}}));
    let url = format!("{}/spec.json", host.url);
    let args = ["source", "add", DOC, "kiln", "--from", &url, "--pull"];
    host.expect(description_request("/spec.json"), json_reply(&spec));
    let imported = j.run(&args, 0);
    imported.says(&["parts/grade.json"]);
    // The publisher provides a one-document version of the same schema.
    spec["paths"]["/grades"]["post"]["requestBody"]["content"][JSON]["schema"] =
        json!({"type":"integer"});
    host.expect(description_request("/spec.json"), json_reply(&spec));
    j.run(&[&args[..], &["--replace"]].concat(), 0);
    j.run(&["source", "pull", DOC, "--apply"], 0);
    j.run(
        &[
            "validate",
            DOC,
            "--operation",
            "grade",
            "--input",
            r#"{"payload":"soft"}"#,
        ],
        1,
    )
    .says(&["/payload", "integer"]);
    host.expect(
        Wire::new("POST", "/grades", "*/*").body(JSON, "8"),
        Reply::new(204, ""),
    );
    call(&j, "grade", &["--input", r#"{"payload":8}"#], 0);
    j.finish();
}

#[test]
#[ignore = "requires a loopback origin for a split OpenAPI description"]
fn split_inventory_and_schema_loss() {
    let j = Journey::new(
        "count the missing Path Item and the response schema file",
        1,
    );
    let host = &j.servers[0];
    let spec = api(
        "3.1.1",
        &host.url,
        json!({
            "/pots":{"$ref":"paths.json#/pots"},
            "/status":{"get":output("status", JSON, json!({"$ref":"schemas/common.json#/Count"}))}
        }),
    );
    let location = format!("{}/spec.json", host.url);
    j.file("split.json", spec.to_string());
    j.run(
        &[
            "source",
            "add",
            DOC,
            "kiln",
            "--from",
            "split.json",
            "--location",
            &location,
        ],
        0,
    )
    .says(&[
        "1 reference names a resource the description does not hold",
        "/paths/~1status/get/responses/200/content/application~1json/schema/$ref",
    ]);
    j.run(&["source", "pull", DOC, "kiln", "--dry-run"], 0)
        .says(&[
            "the description refers to 2 files ob was not given",
            "paths.json",
            "schemas/common.json",
        ]);
    let report = j
        .run(
            &["source", "pull", DOC, "kiln", "--dry-run", "-F", "json"],
            0,
        )
        .json();
    let raw = &report["sources"][0]["report"];
    assert_eq!(
        raw["limitation"]["details"]["inventory"]["requiredResources"],
        json!([
            format!("{}/paths.json", host.url),
            format!("{}/schemas/common.json", host.url)
        ])
    );
    assert!(
        raw["added"]
            .as_array()
            .unwrap()
            .iter()
            .any(
                |entry| entry["lossy"].as_array().is_some_and(|losses| losses
                    .iter()
                    .any(|loss| loss["details"]["inventory"]["requiredResources"]
                        == json!([format!("{}/schemas/common.json", host.url)])))
            ),
        "{raw}"
    );
    j.finish();
}

#[test]
#[ignore = "requires loopback for the description redirect"]
fn same_origin_redirect_and_split_replacement() {
    let j = Journey::new("replace a bundled source with its split original", 1);
    let host = &j.servers[0];
    let base = format!("{}/api-docs", host.url);
    let add = [
        "source",
        "add",
        DOC,
        "shop",
        "--from",
        &base,
        "--location",
        &base,
        "--replace",
    ];
    // A declared server is absolute. Only the external schema needs a base.
    let mut spec = api(
        "3.1.0",
        &host.url,
        json!({"/item":{"get":output("item", JSON, json!({"type":"number"}))}}),
    );
    j.file("bundled.json", spec.to_string());
    j.run(
        &[
            "source",
            "add",
            DOC,
            "shop",
            "--from",
            "bundled.json",
            "--location",
            &base,
            "--pull",
        ],
        0,
    );
    let bundled = j.obi();
    for verb in ["add", "pull"] {
        assert!(
            j.run(&["source", verb, "--help"], 0)
                .out
                .contains("# For a local bundle, see ob help adding-sources.")
        );
    }
    assert!(
        j.run(&["help", "adding-sources"], 0)
            .out
            .contains("check it with --from <bundle> --replace --check")
    );
    let bundled_check = j
        .run(
            &[
                "source",
                "add",
                DOC,
                "shop",
                "--from",
                "bundled.json",
                "--location",
                &base,
                "--replace",
                "--check",
                "-Fjson",
            ],
            0,
        )
        .json();
    assert_eq!(bundled_check["change"], "no-change");
    j.run(&["source", "pull", DOC, "shop", "--check"], 0);

    spec["paths"]["/item"]["get"]["responses"]["200"]["content"][JSON]["schema"] =
        json!({"type":"object", "properties":{"price":{"$ref":"common/money.json#/$defs/Money"}}});
    spec["x-example"] = json!({"$ref":"secret-example.json"});
    for mode in ["--check", "--dry-run", ""] {
        host.expect(
            description_request("/api-docs"),
            Reply::new(301, "").field("Location", "/static/spec.json"),
        );
        host.expect(description_request("/static/spec.json"), json_reply(&spec));
        let flags = if mode.is_empty() { vec![] } else { vec![mode] };
        let code = i32::from(mode == "--check");
        let report = j.run(&[&add[..], &flags, &["-F", "json"]].concat(), code);
        let record = if !mode.is_empty() {
            "ob would record"
        } else {
            "ob recorded"
        };
        report.says(&[
            "was served by",
            "/static/spec.json",
            "relative references resolve against the location given with --location",
            &format!("{record} {base} as source shop's location, which refresh hints read from"),
            "refers to a resource it does not hold",
            "properties/price/$ref",
            &format!("{}/common/money.json", host.url),
        ]);
        assert!(!report.err.contains("secret-example.json"));
        assert!(!report.err.contains("relative servers"));
        if !mode.is_empty() {
            assert_eq!(j.obi(), bundled);
        }
    }
    assert_ne!(j.obi(), bundled);
    j.file(DOC, bundled.to_string());
    let data = json!({"location":base,"document":spec}).to_string();
    j.run(
        &[
            "source",
            "add",
            DOC,
            "shop",
            "--kind",
            KIND31,
            "--data",
            &data,
            "--replace",
            "--dry-run",
        ],
        0,
    )
    .says(&["properties/price/$ref", "common/money.json"]);
    assert_eq!(j.obi(), bundled);
    j.finish();
}

#[test]
fn replacement_lists_each_missing_reference_even_when_the_file_is_shared() {
    let j = Journey::new("locate missing references in a replacement", 0);
    let mut spec = api(
        "3.1.0",
        "https://example.org",
        json!({"/read":{"get":empty("read")}}),
    );
    add(&j, &spec);
    spec["paths"]["/other"] = json!({"$ref":"other.json"});
    spec["components"]["schemas"]["Page"] = json!({"type":"object","properties":{
        "hits":{"type":"array","items":{"$ref":"shared.json#/$defs/Hit"}},
        "paging":{"$ref":"shared.json#/$defs/Paging"}}});
    spec["x-example"] = json!({"$ref":"example.json"});
    j.file("service.json", spec.to_string());
    let location = "https://example.org/service.json";
    let data = json!({"document":spec, "location":location}).to_string();
    for input in [
        vec!["--from", "service.json"],
        vec!["--from", "service.json", "--location", location],
        vec!["--kind", KIND31, "--data", &data],
    ] {
        let args = [
            &[
                "source",
                "add",
                DOC,
                "kiln",
                "--replace",
                "--dry-run",
                "-Fjson",
            ][..],
            &input,
        ]
        .concat();
        let report = j.run(&args, 0);
        let expected = json!([
            "/components/schemas/Page/properties/hits/items/$ref",
            "/components/schemas/Page/properties/paging/$ref"
        ]);
        assert!(
            report.json()["warnings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|w| w["details"] == expected),
            "{}",
            report.err
        );
        report.says(&["2 references name resources", "other.json", "shared.json"]);
        assert!(!report.err.contains("example.json"));
        assert!(!report.err.contains("/paths/~1other/$ref"));
    }
    j.finish();
}

#[test]
fn source_add_caps_missing_files_only_in_text() {
    let j = Journey::new("report every missing path file in JSON", 0);
    let mut paths = json!({});
    for n in 0..13 {
        paths[format!("/p{n}")] = json!({"$ref":format!("paths/{n}.json")});
    }
    j.file(
        "split.json",
        api("3.0.3", "http://127.0.0.1", paths).to_string(),
    );
    let args = [
        "source",
        "add",
        DOC,
        "s",
        "--from",
        "split.json",
        "--location",
        "https://example.test/api",
        "--dry-run",
    ];
    let text = j.run(&args, 0);
    text.says(&["and 3 more; -F json lists them all"]);
    assert!(!text.err.contains("/paths/~1"), "{}", text.err);
    let report = j.run(&[&args[..], &["-F", "json"]].concat(), 0).json();
    assert!(!report["warnings"].to_string().contains("/paths/~1"));
    assert!(
        report["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w["details"].as_array().is_some_and(|a| a.len() == 13))
    );
    j.finish();
}

#[test]
#[ignore = "requires a loopback origin for unreadable source descriptions"]
fn recover_a_description_from_its_location() {
    let j = Journey::new("correct a published description in a local copy", 1);
    let host = &j.servers[0];
    let location = format!("{}/description", host.url);
    let entry = format!("{}/entry", host.url);
    let malformed = "name: first\nname: second\n";
    for (body, hint) in [
        (
            "",
            format!("check that {location} serves the source description"),
        ),
        (
            malformed,
            format!(
                "correct a copy of the description and add it with --from FILE --location {location}"
            ),
        ),
    ] {
        host.expect(
            description_request("/entry"),
            Reply::new(302, "").field("Location", &location),
        );
        host.expect(description_request("/description"), Reply::new(200, body));
        j.run(&["source", "add", DOC, "api", "--from", &entry], 2)
            .says(&[&hint]);
    }
    j.input(
        &["source", "add", DOC, "api", "--from", "-"],
        Some(malformed),
        2,
    )
    .says(&[
        "correct the text, or save a corrected copy and add it with --from FILE --location URL",
    ]);
    let fixed = api("3.1.1", &host.url, json!({"/ping":{"get":empty("ping")}}));
    j.file("fixed.json", fixed.to_string());
    j.run(
        &[
            "source",
            "add",
            DOC,
            "api",
            "--from",
            "fixed.json",
            "--location",
            &location,
        ],
        0,
    );
    assert_eq!(j.obi()["sources"]["api"]["data"]["location"], location);
    j.finish();
}

#[test]
fn a_replaceable_server_default_is_offered_and_names_the_variable_at_call_time() {
    let j = Journey::new("replace a server variable default before sending", 0);
    let mut spec = api(
        "3.1.0",
        "https://{agent_url}",
        json!({"/read":{"get":empty("read")}}),
    );
    spec["servers"][0]["variables"] = json!({"agent_url":{"default":"{your-agent-url}"}});
    add(&j, &spec).says(&["added       operations/read, bindings/read.kiln"]);
    call(&j, "read", &["--preflight"], 3).says(&[
        "server-url-unsendable",
        r#"The server "https://{agent_url}""#,
        "supply context member /server/variables with --context @FILE",
    ]);
    // The step as printed, for the variable that the URL names.
    j.file(
        "agent.json",
        r#"{"server":{"variables":{"agent_url":"agent.example.test"}}}"#,
    );
    call(&j, "read", &["--preflight", "--context", "@agent.json"], 0);
    j.finish();
}

#[test]
fn a_path_parameters_exclusion_quotes_its_required_value() {
    let j = Journey::new("read a malformed parameter in the pull report", 0);
    let mut op = empty("read");
    op["parameters"] =
        json!([{"in":"path","name":"id","required":"yes","schema":{"type":"string"}}]);
    let pulled = add(
        &j,
        &api(
            "3.1.0",
            "https://example.test",
            json!({"/items/{id}":{"get":op}}),
        ),
    );
    pulled.says(&[r#"declares required as the string "yes", not true"#]);
    j.finish();
}

#[test]
fn kind_describes_the_input_and_output_member_maps() {
    let j = Journey::new("inspect member maps before authoring a binding", 0);
    let shown = j.run(&["kind", KIND31], 0);
    for phrase in [
        "Place an entire delivered value",
        "name a member, or give a fixed value",
        "Select a location or receipt",
        "Member maps apply only to final 2xx replies",
        "A member map puts the body in a member",
    ] {
        assert!(shown.out.contains(phrase), "{}", shown.out);
    }
    j.finish();
}

#[test]
fn a_relative_server_warning_names_the_example_and_stored_members_once() {
    let j = Journey::new("correct a server URL missing its scheme", 0);
    let spec = api(
        "3.1.0",
        "api.example.test/api/v1",
        json!({
            "/a": {"get": empty("first")}, "/b": {"get": empty("second")}
        }),
    );
    j.file("service.json", spec.to_string());
    j.run(
        &[
            "source",
            "add",
            DOC,
            "kiln",
            "--from",
            "service.json",
            "--location",
            "https://kiln.example/spec",
        ],
        0,
    );
    let pull = ["source", "pull", DOC, "kiln", "--dry-run"];
    let command = format!("ob context set {DOC} kiln -");
    let expected = format!(
        r#"hint: if the URL lacks its scheme, store the service's base URL, for example {{"server":{{"baseUrl":"https://api.example.test/api/v1"}}}}, with {command}"#
    );
    let initial = j.run(&pull, 0);
    initial.says(&[r#"Set context at "/server/baseUrl"."#, &expected]);
    assert_eq!(initial.err.matches(&expected).count(), 1);
    assert!(!initial.err.contains("replaces the stored object"));
    j.input(
        &["context", "set", DOC, "kiln", "-"],
        Some(r#"{"server":{"baseUrl":"https://other.example"},"note":"private-note"}"#),
        0,
    );
    let stored = j.run(&pull, 0);
    stored.says(&[&format!(
        "{expected} replaces the stored object, which holds note and server (include the members you want to keep)"
    )]);
    assert!(!stored.err.contains("private-note"));
    j.finish();
}

#[test]
fn split_resources_keep_exact_uris_and_share_one_public_label() {
    let j = Journey::new("distinguish two query variants of one resource", 0);
    let base = "http://127.0.0.1:19990/descriptions";
    let location = format!("{base}/openapi.yaml");
    let model = "parts.yaml?section=model;token=fixture-model&bare-model";
    let routes = "parts.yaml?section=routes;token=fixture-route&bare-route";
    let label = "parts.yaml?section=<masked>;token=<masked>&<masked> (2 resources)";
    let paths = json!({
        "/notes": {"$ref": format!("{model}#/Note")},
        "/session?token=refresh": {"$ref": format!("{routes}#/Series")}
    });
    j.file(
        "split.json",
        api("3.1.0", "https://example.test", paths).to_string(),
    );
    let add = [
        "source",
        "add",
        DOC,
        "api",
        "--from",
        "split.json",
        "--location",
        &location,
    ];
    let pull = ["source", "pull", DOC, "api"];
    let assert_list = |output: &str| {
        let list_lines: Vec<_> = output
            .lines()
            .map(str::trim)
            .filter(|line| line.starts_with(&format!("{base}/parts.yaml")))
            .collect();
        assert_eq!(list_lines, [format!("{base}/{label}")], "{output}");
    };
    assert_list(&j.run(&add, 0).err);
    let check = j.run(&[&pull[..], &["--check", "-Fjson"]].concat(), 0);
    let data = check.json();
    let report = &data["sources"][0]["report"];
    assert_eq!(report["exhaustive"], false);
    assert_eq!(
        report["limitation"]["details"]["inventory"]["requiredResources"],
        json!([format!("{base}/{model}"), format!("{base}/{routes}")])
    );
    assert_eq!(
        report["omitted"][1]["details"]["remedy"]["target"],
        format!("{base}/{routes}")
    );
    for output in [
        j.run(&pull, 0),
        j.run(&[&pull[..], &["--check"]].concat(), 0),
        j.run(&[&pull[..], &["--prune"]].concat(), 3),
    ] {
        assert_list(&output.err);
    }
    assert!(check.out.contains("/session?token=refresh"));
    assert!(check.out.contains("/paths/~1session?token=refresh/$ref"));
    j.finish();
}

#[test]
fn unread_resource_selectors_stay_unassessed_on_each_check() {
    let j = Journey::new("recheck the exact resource after its selector changes", 0);
    let mut doc = json!({
        "openbindings":"0.2.0",
        "operations":{"read":{}},
        "sources":{"api":{"kind":"local.openapi-3.1.r4","data":{
            "document":api("3.1.0", "https://example.test",
                json!({"/read":{"$ref":"parts.yaml?key=routes#/Item"}})),
            "location":"http://127.0.0.1:19990/openapi.yaml"
        }}},
        "bindings":{"read.api":{"operation":"read","source":"api","data":{"path":"/read","method":"get"}}}
    });
    j.file(DOC, doc.to_string());
    let pull = ["source", "pull", DOC, "api"];
    let check = [&pull[..], &["--check"]].concat();
    for selector in ["routes", "models"] {
        doc["sources"]["api"]["data"]["document"]["paths"]["/read"]["$ref"] =
            json!(format!("parts.yaml?key={selector}#/Item"));
        j.file(DOC, doc.to_string());
        let checked = j.run(&check, 4);
        checked.says(&[
            "unassessed",
            "openbindings.openapi.path-item-resource-missing",
        ]);
        assert!(!checked.err.contains("--keep"));
        let report = j.run(&[&check[..], &["-Fjson"]].concat(), 4).json();
        assert_eq!(
            report["sources"][0]["report"]["limitation"]["details"]["inventory"]["requiredResources"],
            json!([format!("http://127.0.0.1:19990/parts.yaml?key={selector}")])
        );
        assert_eq!(j.obi(), doc);
    }
    j.finish();
}

#[test]
fn omission_overflow_counts_hidden_rows_instead_of_group_headings() {
    let j = Journey::new(
        "count omissions when the group headings fill the display",
        0,
    );
    let mut paths = json!({});
    for index in 0..12 {
        paths[format!("/item{index:02}")] = json!({
            "parameters": [{"$ref":format!("parameters-{index:02}.yaml#/Filter")}],
            "get": empty(&format!("read{index:02}")),
            "post": empty(&format!("write{index:02}"))
        });
    }
    j.file(
        "api.json",
        api("3.1.0", "https://example.test", paths).to_string(),
    );
    j.run(&["source", "add", DOC, "api", "--from", "api.json"], 0);
    let check = j.run(&["source", "pull", DOC, "api", "--check"], 0);
    check.says(&[
        "implementation-unsupported 24 items",
        "and 24 more omissions",
    ]);
    assert!(
        !check.err.contains("and 26 more omissions"),
        "{}",
        check.err
    );
    j.finish();
}

#[test]
fn replacement_shows_absolute_servers_in_one_spelling() {
    let j = Journey::new("compare absolute server URLs with and without a base", 0);
    let old = api(
        "3.1.0",
        "https://old.example.test",
        json!({"/read":{"get":empty("read")}}),
    );
    let new = api(
        "3.1.0",
        "https://new.example.test",
        json!({"/read":{"get":empty("read")}}),
    );
    j.file("old.json", old.to_string());
    j.file("new.json", new.to_string());
    j.run(&["source", "add", DOC, "api", "--from", "old.json"], 0);
    let report = j.run(
        &[
            "source",
            "add",
            DOC,
            "api",
            "--from",
            "new.json",
            "--location",
            "https://new.example.test/spec.json",
            "--replace",
            "--dry-run",
            "-Fjson",
        ],
        0,
    );
    let notes = report.json();
    assert!(
        notes["replacementNotes"]
            .as_array()
            .unwrap()
            .contains(&json!(
                "server would change from https://old.example.test/ to https://new.example.test/"
            )),
        "{notes}"
    );
    j.finish();
}

#[test]
fn pull_help_explains_an_unmatched_binding_in_a_partial_inventory() {
    let j = Journey::new("check an absent method with an unread Path Item", 0);
    let make_spec = |partial: bool| {
        let mut spec = api(
            "3.1.0",
            "https://example.test",
            json!({"/notes":{"get":empty("notes")}}),
        );
        if partial {
            spec["paths"]["/series"] = json!({"$ref":"unread.yaml"});
        }
        spec
    };
    let mut obi = json!({
        "openbindings":"0.2.0",
        "operations":{"postNotes":{}},
        "sources":{"notes":{"kind":"local.openapi-3.1.r4","data":{
            "document":make_spec(true),
            "location":"https://example.test/openapi.json"
        }}},
        "bindings":{"postNotes.notes":{"operation":"postNotes","source":"notes","data":{
            "path":"/notes","method":"post"
        }}}
    });
    j.file(DOC, obi.to_string());
    for args in [
        &["source", "pull", "--help"][..],
        &["help", "pulling-sources"],
    ] {
        let help = j.run(args, 0);
        let words = help.out.split_whitespace().collect::<Vec<_>>().join(" ");
        for phrase in [
            "confirmed missing target in an exhaustive pull",
            "another unmatched entry in a complete pull",
            "unmatched target-absent row",
            "POST /notes",
            "--check gives exit 4",
        ] {
            assert!(words.contains(phrase), "{phrase}: {}", help.out);
        }
    }
    let pull = ["source", "pull", DOC, "notes"];
    let check = [&pull[..], &["--check", "-Fjson"]].concat();
    let partial = j.run(&check, 4).json();
    assert_eq!(partial["sources"][0]["report"]["exhaustive"], false);
    assert_eq!(
        partial["sources"][0]["report"]["existing"][0]["reasonCode"],
        "openbindings.openapi.target-absent"
    );
    let checked = j.run(&[&pull[..], &["--check"]].concat(), 4);
    checked.says(&[
        "unmatched",
        r#"The path "/notes" has no operation for method post. It declares "get". Correct binding data at "/method"."#,
        "redocly bundle",
        "edit the path and method in the data of bindings/postNotes.notes",
    ]);
    assert!(!checked.err.contains("--keep"));
    assert_eq!(j.obi(), obi);
    obi["sources"]["notes"]["data"]["document"] = make_spec(false);
    j.file(DOC, obi.to_string());
    let complete = j.run(&check, 1).json();
    assert_eq!(complete["sources"][0]["report"]["exhaustive"], true);
    assert_eq!(
        complete["sources"][0]["missingTargets"][0]["entry"],
        "bindings/postNotes.notes"
    );
    assert_eq!(j.obi(), obi);
    j.finish();
}

#[test]
fn replacement_preview_commands_compare_the_proposed_source() {
    let j = Journey::new("follow the replacement comparison command", 0);
    let mut original = api(
        "3.1.0",
        "https://kiln.example",
        json!({"/old":{"get":empty("read")}}),
    );
    add(&j, &original);
    let before = j.obi().to_string();
    original["paths"] = json!({});
    let replacement = original.to_string();
    let data = json!({"document": original}).to_string();
    j.file("new source.json", &replacement);
    let location = "https://kiln.example/descriptions/new";
    let context = r#"{"server":{"url":"https://kiln.example"}}"#;
    j.file("explicit context.json", context);
    for (mode, status) in [("--check", 1), ("--dry-run", 0)] {
        for (document, input, extra, stdin) in [
            (DOC, &["--from", "new source.json"][..], &[][..], None),
            (
                DOC,
                &["--from", "new source.json"],
                &[
                    "--location",
                    location,
                    "--context",
                    "@explicit context.json",
                ],
                None,
            ),
            (
                "-",
                &["--from", "new source.json"],
                &[],
                Some(before.as_str()),
            ),
            (
                DOC,
                &["--from", "-"],
                &["--location", location],
                Some(replacement.as_str()),
            ),
            (
                DOC,
                &["--from", "new source.json"],
                &["--context", "-"],
                Some(context),
            ),
            (
                DOC,
                &["--kind", KIND31, "--data", "-"],
                &[],
                Some(data.as_str()),
            ),
        ] {
            let args = [
                &["source", "add", document, "kiln", "--replace", mode][..],
                input,
                extra,
            ]
            .concat();
            let preview = j.input(&args, stdin, status);
            let hint = preview
                .err
                .lines()
                .find_map(|line| {
                    line.strip_prefix("hint: compare the proposed replacement with ob ")
                })
                .unwrap_or_else(|| panic!("{}", preview.err));
            // This fixture contains no shell metacharacters needing different
            // quoting on POSIX and PowerShell.
            let words = shlex::split(hint).unwrap();
            let words: Vec<_> = words.iter().map(String::as_str).collect();
            for flag in extra {
                assert!(words.contains(flag), "{hint}");
            }
            let followed = j.input(&words, stdin, 0);
            followed.says(&[
                "bindings/read.kiln: The source has no operation",
                "1 unmatched binding left",
            ]);
            assert!(!followed.err.contains("compare the proposed replacement"));
            assert_eq!(j.obi().to_string(), before);
        }
    }
    let compared = j.run(
        &[
            "source",
            "add",
            DOC,
            "kiln",
            "--from",
            "new source.json",
            "--replace",
            "--dry-run",
            "--pull",
        ],
        0,
    );
    compared.says(&[
        "bindings/read.kiln: The source has no operation",
        "1 unmatched binding left",
    ]);
    assert!(!compared.err.contains("compare the proposed replacement"));
    j.run(
        &[
            "source",
            "add",
            DOC,
            "kiln",
            "--from",
            "new source.json",
            "--replace",
            "--check",
            "--pull",
        ],
        2,
    )
    .says(&["--check does not combine with --dry-run or --pull"]);
    j.finish();
}

#[test]
fn replacement_preview_apply_hint_requires_the_replacement_first() {
    let j = Journey::new("apply a proposal after writing its source replacement", 0);
    let mut original = api(
        "3.1.0",
        "https://kiln.example",
        json!({"/read":{"get":output("read", JSON, json!({"type":"string"}))}}),
    );
    add(&j, &original);
    let before = j.obi();
    original["paths"]["/read"]["get"]["responses"]["200"]["content"][JSON]["schema"] =
        json!({"type":"string","maxLength":20});
    j.file("replacement.json", original.to_string());
    let add = [
        "source",
        "add",
        DOC,
        "kiln",
        "--from",
        "replacement.json",
        "--replace",
    ];
    let preview = j.run(&[&add[..], &["--dry-run", "--pull", "-Fjson"]].concat(), 0);
    super::runner::check_report_schema(&preview.json(), "source-add.json");
    let hint = preview
        .err
        .lines()
        .find_map(|line| line.strip_prefix("hint: write the replacement first, then run ob "))
        .unwrap_or_else(|| panic!("{}", preview.err));
    let (command, _) = hint.split_once(" to apply ").unwrap();
    assert_eq!(j.obi(), before);
    j.run(&add, 0);
    let words = shlex::split(command).unwrap();
    j.run(&words.iter().map(String::as_str).collect::<Vec<_>>(), 0);
    assert_eq!(j.obi()["operations"]["read"]["output"]["maxLength"], 20);

    original["paths"] = json!({"/other":{"get":empty("other")}});
    j.file("replacement.json", original.to_string());
    let preview = j.run(&[&add[..], &["--dry-run", "--pull"]].concat(), 0);
    let command = preview
        .err
        .lines()
        .find_map(|line| line.strip_prefix("hint: write the replacement first. Then ob "))
        .and_then(|hint| hint.strip_suffix(" previews removal of 1 unmatched binding"))
        .unwrap_or_else(|| panic!("{}", preview.err));
    j.run(&[&add[..], &["--pull"]].concat(), 0);
    let words = shlex::split(command).unwrap();
    j.run(&words.iter().map(String::as_str).collect::<Vec<_>>(), 0);
    let bindings = j.obi()["bindings"].as_object().unwrap().len();
    assert_eq!(bindings, 2);
    j.finish();
}

#[test]
fn pruning_names_one_authored_field_in_the_singular() {
    let j = Journey::new("name the one authored field the pruned binding loses", 0);
    add(
        &j,
        &api(
            "3.1.0",
            "https://kiln.example",
            json!({"/ok":{"get":empty("read")}}),
        ),
    );
    let mut document = j.obi();
    let bindings = document["bindings"].as_object_mut().unwrap();
    let mut stale = bindings.remove("read.kiln").unwrap();
    stale["data"]["path"] = json!("/gone");
    stale["description"] = json!("Authored detail");
    bindings.insert("old.kiln".into(), stale);
    j.file(DOC, document.to_string());
    let args = [
        "source",
        "pull",
        DOC,
        "kiln",
        "--add=read.kiln",
        "--prune",
        "-Fjson",
    ];
    for (args, verb) in [
        ([&args[..], &["--dry-run"]].concat(), "would discard"),
        (args.to_vec(), "discarded"),
    ] {
        let result = j.run(&args, 0);
        let report = result.json();
        super::runner::check_report_schema(&report, "source-pull.json");
        assert!(report["warnings"].as_array().unwrap().iter().any(|warning| {
            warning["message"] == format!(
                "pruning binding old.kiln {verb} its authored field description. Pull adds read.kiln for operation read without carrying that field over"
            )
        }), "{report}");
    }
    j.finish();
}
