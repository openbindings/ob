use super::{
    http::{Reply, Request, Wire},
    openapi::*,
    runner::{DOC, Journey},
};
use serde_json::{Value, json};
use std::{
    io::{ErrorKind, Read, Write},
    net::{TcpListener, TcpStream},
    thread,
    time::{Duration, Instant},
};

#[test]
#[ignore = "requires loopback sockets for stalled TLS and HTTP calls"]
fn a_deadline_distinguishes_tls_setup_from_a_sent_post() {
    for (index, (scheme, code, effect)) in [
        (
            "https",
            2,
            "the origin was still being set up, so the call was not sent",
        ),
        ("http", 1, "may have taken effect"),
    ]
    .into_iter()
    .enumerate()
    {
        for (offset, flags) in [
            &["-F", "json"][..],
            &["--frames"][..],
            &["--frames", "-F", "json"][..],
        ]
        .into_iter()
        .enumerate()
        {
            let j = Journey::new("end a POST at its deadline before or after sending it", 0);
            let port = 19920 + (index * 3 + offset) as u16;
            let listener = TcpListener::bind(("127.0.0.1", port)).unwrap();
            add(
                &j,
                &api(
                    "3.1.2",
                    &format!("{scheme}://127.0.0.1:{port}"),
                    json!({"/orders":{"post":empty("submit")}}),
                ),
            );
            let mut args = vec!["--timeout", "1s"];
            args.extend(flags);
            let report = thread::scope(|scope| {
                let peer = scope.spawn(move || {
                    let mut stream = accept(listener);
                    if scheme == "https" {
                        read_client_hello(&mut stream);
                    } else {
                        assert_eq!(Request::read(&stream).line, "POST /orders HTTP/1.1");
                    }
                    stream
                });
                let report = call(&j, "submit", &args, code);
                // Joining takes ownership of the socket, which stayed open with no reply.
                drop(peer.join().unwrap());
                report
            });
            report.says(&[effect]);
            if flags.contains(&"json") {
                let error: Value =
                    serde_json::from_str(report.err.lines().last().unwrap()).unwrap();
                super::runner::check_report_schema(&error, "command-error.json");
                assert_eq!(error["code"], "ERR_CANCELLED");
                assert_eq!(error["mayHaveTakenEffect"], scheme == "http");
                if scheme == "https" {
                    assert!(error["diagnostic"].get("request").is_none(), "{error}");
                    assert_eq!(
                        error["details"],
                        json!([format!(
                            "POST /orders to https://127.0.0.1:{port} was not sent"
                        )])
                    );
                    report
                        .says(&["a longer --timeout gives ob more time to set up the connection"]);
                } else {
                    assert_eq!(error["diagnostic"]["request"], "POST /orders");
                }
            }
            if flags.contains(&"--frames") {
                let frames: Vec<Value> = report
                    .out
                    .lines()
                    .map(|line| serde_json::from_str(line).unwrap())
                    .collect();
                assert_eq!(
                    frames,
                    [
                        json!({"kind":"input_closed","binding":"submit.kiln"}),
                        json!({"kind":"error","error":{"code":"ERR_CANCELLED"}}),
                    ],
                );
            } else {
                assert!(report.out.is_empty());
            }
            j.finish();
        }
    }
}

/// A Swagger 2.0 description that declares both schemes is called over https
/// without a question, and server.url names the http server.
#[test]
#[ignore = "requires loopback sockets for a TLS handshake and an HTTP call"]
fn swagger_with_both_schemes_uses_https_unless_context_names_http() {
    let j = Journey::new("call a Swagger 2.0 API that declares http and https", 0);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let host = listener.local_addr().unwrap().to_string();
    let spec = json!({"swagger":"2.0","info":{"title":"Kiln ledger","version":"1"},
        "host":host,"basePath":"/v1","schemes":["http","https"],
        "paths":{"/jars":{"get":{"operationId":"jars",
            "responses":{"204":{"description":"Counted"}}}}}});
    add(&j, &spec);
    let again = listener.try_clone().unwrap();
    thread::scope(|scope| {
        let peer = scope.spawn(move || {
            let mut stream = accept(again);
            read_client_hello(&mut stream);
            stream
        });
        call(&j, "jars", &["--timeout", "1s"], 2)
            .says(&[&format!("https://{host}"), "the call was not sent"]);
        drop(peer.join().unwrap());
    });
    j.file(
        "context.json",
        json!({"server":{"url":format!("http://{host}/v1")}}).to_string(),
    );
    thread::scope(|scope| {
        let peer = scope.spawn(move || {
            let mut stream = accept(listener);
            assert_eq!(Request::read(&stream).line, "GET /v1/jars HTTP/1.1");
            stream
                .write_all(b"HTTP/1.1 204 Done\r\nConnection: close\r\n\r\n")
                .unwrap();
        });
        call(&j, "jars", &["--context", "@context.json"], 0);
        peer.join().unwrap();
    });
    j.finish();
}

#[test]
#[ignore = "requires loopback sockets for a redirect to stalled TLS"]
fn a_stalled_redirect_keeps_the_first_hops_evidence() {
    for (index, (method, status, effect, hint)) in [
        (
            "GET",
            303,
            "; each attempt asked for no change or was rejected",
            "The request asked for no change and can be sent again.",
        ),
        (
            "POST",
            307,
            "may have taken effect",
            "Check the service's state before sending it again.",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let j = Journey::new(format!("end a {method} after a redirect to stalled TLS"), 0);
        let port = 19926 + 2 * index as u16;
        let first = TcpListener::bind(("127.0.0.1", port)).unwrap();
        let second = TcpListener::bind(("127.0.0.1", port + 1)).unwrap();
        let target = format!("https://127.0.0.1:{}", port + 1);
        add(
            &j,
            &api(
                "3.1.2",
                &format!("http://127.0.0.1:{port}"),
                json!({"/orders":{(method.to_ascii_lowercase()):empty("submit")}}),
            ),
        );
        let report = thread::scope(|scope| {
            let redirect = scope.spawn(|| {
                let mut stream = accept(first);
                assert_eq!(Request::read(&stream).line, format!("{method} /orders HTTP/1.1"));
                write!(stream, "HTTP/1.1 {status} Redirect\r\nLocation: {target}/next\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
                stream
            });
            let peer = scope.spawn(move || {
                let mut stream = accept(second);
                read_client_hello(&mut stream);
                stream
            });
            let report = call(&j, "submit", &["--timeout", "1s", "-F", "json"], 1);
            drop(redirect.join().unwrap());
            drop(peer.join().unwrap());
            report
        });
        report.says(&[effect, hint]);
        let error: Value = serde_json::from_str(report.err.lines().last().unwrap()).unwrap();
        assert_eq!(error["mayHaveTakenEffect"], method == "POST");
        assert_eq!(
            error["details"],
            json!([
                format!("{method} /next to {target} was not sent"),
                format!(
                    "earlier request {method} /orders to http://127.0.0.1:{port} was sent and answered with status {status}"
                )
            ])
        );
        let diagnostic = &error["diagnostic"];
        assert_eq!(diagnostic["request"], format!("{method} /orders"));
        assert_eq!(diagnostic["origin"], format!("http://127.0.0.1:{port}"));
        assert_eq!(diagnostic["status"], status);
        assert_eq!(diagnostic["redirectOrigin"], target);
        assert!(diagnostic.get("redirectedFrom").is_none());
        j.finish();
    }
}

/// The service answered, and what it did before it failed is not known. The text
/// for a person says so as the report does.
#[test]
#[ignore = "requires a loopback socket for a failing service"]
fn a_failing_answer_says_whether_the_call_may_have_taken_effect() {
    let j = Journey::new("free and list rooms while the service fails", 1);
    let host = &j.servers[0];
    let paths = json!({"/rooms":{"delete":empty("free"),"get":empty("list")}});
    add(&j, &api("3.1.2", &host.url, paths));
    for (method, operation, effect) in [
        ("DELETE", "free", "; the call may have taken effect"),
        ("GET", "list", ""),
    ] {
        for flags in [&[][..], &["-F", "json"]] {
            host.expect(
                Wire::new(method, "/rooms", "*/*"),
                Reply::new(500, "the ledger is locked"),
            );
            let report = call(&j, operation, flags, 1);
            report.says(&[&format!(
                "answered with status 500, so the call did not succeed{effect} (OA31-117)"
            )]);
            if !flags.is_empty() {
                let error: Value =
                    serde_json::from_str(report.err.lines().last().unwrap()).unwrap();
                assert_eq!(error["mayHaveTakenEffect"], !effect.is_empty());
            }
        }
    }
    j.finish();
}

/// Both bindings need the caller's base URL, given for the call or saved.
/// Only A's own media can settle its required PATCH body, so no base URL
/// makes A uncallable: ob never sends B in A's place.
#[test]
#[ignore = "requires a loopback socket for a caller's base URL"]
fn an_open_patch_media_choice_never_dispatches_another_binding() {
    for saved in [false, true] {
        let j = Journey::new(
            format!("keep an open PATCH binding a candidate (saved base URL: {saved})"),
            1,
        );
        let host = &j.servers[0];
        let mut patch = empty("change");
        patch["requestBody"] = json!({"required":true,"content":{
            "application/json-patch+json":{},"application/merge-patch+json":{}
        }});
        let mut post = empty("create");
        body(&mut post, JSON, json!({"type":"object"}));
        let spec = api(
            "3.1.1",
            "http://",
            json!({"/a":{"patch":patch},"/b":{"post":post}}),
        );
        // A is preferred. ob never chooses by preference.
        let obi = json!({
            "openbindings":"0.2.0",
            "operations":{"submit":{}},
            "sources":{"kiln":{"kind":KIND31,"data":{"document":spec}}},
            "bindings":{
                "a":{"operation":"submit","source":"kiln","preference":9,
                    "data":{"method":"patch","path":"/a"}},
                "b":{"operation":"submit","source":"kiln","data":{"method":"post","path":"/b"}}
            }
        });
        j.file(DOC, obi.to_string());
        j.file(
            "base.json",
            json!({"server":{"baseUrl":format!("{}/caller", host.url)}}).to_string(),
        );
        let context: &[&str] = if saved {
            j.run(&["context", "set", DOC, "kiln", "@base.json"], 0);
            &[]
        } else {
            &["--context", "@base.json"]
        };
        let invoke = |selection: &[&str], code| {
            let input = ["--input", r#"{"body":{"a":1}}"#, "-Fjson"];
            call(
                &j,
                "submit",
                &[context, selection, &input[..]].concat(),
                code,
            )
        };
        let refusal = |selection: &[&str]| -> Value {
            let result = invoke(selection, 3);
            serde_json::from_str(result.err.lines().last().unwrap()).unwrap()
        };
        // Without a selection, the caller chooses.
        let auto = refusal(&[]);
        assert_eq!(auto["code"], "ERR_BINDING_SELECTION_REQUIRED", "{auto}");
        // A named alone or first refuses for its media, and B is not tried.
        for selection in [
            &["--binding", "a"][..],
            &["--binding", "a", "--binding", "b"][..],
        ] {
            let refused = refusal(selection);
            assert_eq!(refused["code"], "ERR_REFUSED", "{refused}");
            assert_eq!(refused["binding"], "a", "{refused}");
            assert_eq!(refused["mayHaveTakenEffect"], false, "{refused}");
            assert_eq!(
                refused["diagnostic"]["remedy"]["target"], "/media",
                "{refused}"
            );
        }
        // The caller's election of B is sent once, at the caller's base URL.
        host.expect(
            Wire::new("POST", "/caller/b", "*/*").body(JSON, r#"{"a":1}"#),
            Reply::new(204, ""),
        );
        invoke(&["--binding", "b"], 0);
        j.finish();
    }
}

fn accept(listener: TcpListener) -> TcpStream {
    listener.set_nonblocking(true).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let stream = loop {
        match listener.accept() {
            Ok((stream, _)) => break stream,
            Err(error) if error.kind() == ErrorKind::WouldBlock && Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(2));
            }
            Err(error) => panic!("accept at {}: {error}", listener.local_addr().unwrap()),
        }
    };
    stream.set_nonblocking(false).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    stream
}

fn read_client_hello(stream: &mut TcpStream) {
    let mut header = [0; 6];
    stream.read_exact(&mut header).unwrap();
    assert_eq!(&header[..2], b"\x16\x03");
    assert_eq!(
        header[5], 1,
        "the first TLS handshake message is a ClientHello"
    );
}
