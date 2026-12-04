use super::{
    http::{Reply, Wire},
    openapi::*,
    runner::{DOC, Journey},
};
use serde_json::json;
use std::time::Duration;

#[test]
#[ignore = "requires a loopback socket for a relative server URL"]
fn a_failure_shows_the_resolved_request_path_and_masks_sent_values() {
    let mut j = Journey::new("read the doubled path of a scheme-less server URL", 1);
    const LABEL: &str = "ledger-filter-sample";
    j.protect(&[LABEL]);
    let host = &j.servers[0];
    let mut read = empty("items");
    read["parameters"] = json!([
        {"in":"query","name":"page","schema":{"type":"string"}},
        {"in":"query","name":"label","schema":{"type":"string"}}
    ]);
    let spec = api(
        "3.1.2",
        "api.artic.edu/api/v1",
        json!({"/items":{"get":read}}),
    );
    j.file("art.json", spec.to_string());
    j.run(
        &[
            "source",
            "add",
            DOC,
            "kiln",
            "--from",
            "art.json",
            "--location",
            &format!("{}/api/v1/openapi.json", host.url),
            "--pull",
        ],
        0,
    );
    let path = "/api/v1/api.artic.edu/api/v1/items";
    host.expect(
        Wire::new("GET", format!("{path}?page=7&label={LABEL}"), "*/*"),
        Reply::new(404, "unknown path"),
    );
    let report = call(
        &j,
        "items",
        &[
            "--frames",
            "--input",
            &json!({"page":"7", "label":LABEL}).to_string(),
        ],
        1,
    );
    assert!(
        report.err.contains(&format!(
            "GET {path}?page=7&label=<masked>: {} answered with status 404",
            host.url
        )),
        "{}",
        report.err
    );
    assert!(!report.out.contains(path));
    j.finish();
}

#[test]
#[ignore = "requires a loopback socket for HTTP responses"]
fn respond_to_a_call() {
    let mut j = Journey::new(
        "read status, limits and failures as an unattended caller",
        1,
    );
    const MARK: &str = "ledger-filter-sample";
    j.protect(&[MARK]);
    let service = &j.servers[0];
    let schema = json!({"anyOf":[{"type":"object","required":["level"],"properties":{"level":{"type":"integer"}}},{"type":"null"}]});
    let mut read = output("read", JSON, schema);
    read["parameters"] = json!([{"in":"header","name":"X-Filter","schema":{"type":"string"}}]);
    let spec = api(
        "3.1.2",
        &service.url,
        json!({"/kiln":{"get":read},"/export":{"get":output("export","text/plain",json!({"type":"string"}))},"/silent":{"head":empty("head")}}),
    );
    add(&j, &spec);
    validate(&j);
    let get = || Wire::new("GET", "/kiln", JSON);
    for (status, message) in [
        (403, "kiln door closed"),
        (404, "missing firing"),
        (429, "queue full"),
        (503, "temporarily offline"),
    ] {
        let mut reply = Reply::new(
            status,
            format!("{message} {MARK} {} END-OF-EXCERPT", "p".repeat(1200)),
        )
        .field("Content-Type", "text/plain");
        if status == 429 {
            reply = reply.field("Retry-After", "17");
        }
        service.expect(get().field("x-filter", MARK), reply);
        let report = call(
            &j,
            "read",
            &["--input", &json!({"X-Filter":MARK}).to_string(), "--frames"],
            1,
        );
        assert!(
            report.err.contains(&format!("status {status}")) && report.err.contains(message),
            "{}",
            report.err
        );
        assert!(!report.err.contains("may have taken effect"));
        assert!(!report.err.contains("END-OF-EXCERPT") && !report.out.contains(message));
        let frames: Vec<serde_json::Value> = report
            .out
            .lines()
            .map(|s| serde_json::from_str(s).unwrap())
            .collect();
        assert_eq!(frames[0]["binding"], "read.kiln");
        assert_eq!(
            frames.last().unwrap()["error"]["code"],
            "openbindings.openapi.status"
        );
        if status == 429 {
            report.says(&["Retry-After", "17"]);
        }
    }
    service.expect(get(), json_reply(&json!({"level":"undisclosed-value"})));
    let invalid = call(&j, "read", &[], 1);
    invalid.says(&["/level"]);
    assert!(invalid.out.is_empty());
    service.expect(Wire::new("HEAD", "/silent", "*/*"), Reply::new(204, ""));
    assert!(call(&j, "head", &[], 0).out.is_empty());
    let text = || Wire::new("GET", "/export", "text/plain");
    service.expect(
        text(),
        Reply::new(200, "").field("Content-Type", "text/plain"),
    );
    let empty = call(&j, "export", &[], 0);
    assert!(empty.out.is_empty());
    let big = "a".repeat(4 * 1024 * 1024 + 1);
    service.expect(
        text(),
        Reply::new(200, big.as_bytes()).field("Content-Type", "text/plain"),
    );
    assert_eq!(call(&j, "export", &[], 0).json(), big);
    service.expect(
        text(),
        Reply::new(200, vec![b'a'; 32 * 1024 * 1024 + 1]).field("Content-Type", "text/plain"),
    );
    call(&j, "export", &[], 1).says(&["32 MiB"]);
    service.expect(
        get(),
        json_reply(&json!(null)).delayed(Duration::from_secs(2)),
    );
    call(&j, "read", &["--timeout", "1s"], 1).says(&["deadline"]);
    j.finish();
}

#[test]
#[ignore = "requires a loopback socket for a redirect loop and content encoding"]
fn exchange_failures() {
    let j = Journey::new("bound a redirect loop and refuse unreadable content", 1);
    let host = &j.servers[0];
    add(
        &j,
        &api(
            "3.1.1",
            &host.url,
            json!({"/read":{"get":output("read",JSON,json!({"type":"object"}))}}),
        ),
    );
    for _ in 0..=20 {
        host.expect(
            Wire::new("GET", "/read", JSON),
            Reply::new(302, "").field("Location", "/read"),
        );
    }
    call(&j, "read", &[], 1).says(&[
        "answered with status 302: more than 20 redirects",
        "ERR_EXECUTION_FAILED",
    ]);
    host.expect(
        Wire::new("GET", "/read", JSON).field("accept-encoding", "identity"),
        Reply::new(200, "example")
            .field("Content-Type", JSON)
            .field("Content-Encoding", "gzip"),
    );
    call(&j, "read", &[], 1).says(&["status 200", "openbindings.openapi.response"]);
    host.expect(
        Wire::new("GET", "/read", JSON),
        Reply::new(200, "<p>clay</p>").field("Content-Type", "text/html"),
    );
    let wrong = call(&j, "read", &[], 1);
    assert!(wrong.out.is_empty());
    wrong.says(&["object"]);
    j.finish();
}
