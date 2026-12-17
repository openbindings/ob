use super::{http::Request, openapi::*, runner::Journey};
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
            "the origin was still being set up, so nothing was sent",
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
