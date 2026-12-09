use super::{openapi::*, runner::Journey};
use serde_json::{Value, json};
use std::{
    io::{ErrorKind, Read},
    net::{TcpListener, TcpStream},
    thread,
    time::{Duration, Instant},
};

#[test]
#[ignore = "requires loopback sockets for stalled TLS and HTTP calls"]
fn a_deadline_distinguishes_tls_setup_from_a_sent_post() {
    for (index, (scheme, prefix, code, effect)) in [
        ("https", &b"\x16\x03"[..], 2, "nothing was sent"),
        (
            "http",
            &b"POST /orders HTTP/1.1\r\n"[..],
            1,
            "may have taken effect",
        ),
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
                let peer = scope.spawn(move || withhold_reply(listener, prefix));
                let report = call(&j, "submit", &args, code);
                // Joining takes ownership of the socket, which stayed open with no reply.
                drop(peer.join().unwrap());
                report
            });
            report.says(&[effect]);
            if flags.contains(&"json") {
                let error: Value =
                    serde_json::from_str(report.err.lines().last().unwrap()).unwrap();
                assert_eq!(error["code"], "ERR_CANCELLED");
                assert_eq!(error["mayHaveTakenEffect"], scheme == "http");
            }
            if flags.contains(&"--frames") {
                let frame: Value = serde_json::from_str(&report.out).unwrap();
                assert_eq!(
                    frame,
                    json!({"kind":"error","error":{"code":"ERR_CANCELLED"}})
                );
            } else {
                assert!(report.out.is_empty());
            }
            j.finish();
        }
    }
}

fn withhold_reply(listener: TcpListener, prefix: &[u8]) -> TcpStream {
    listener.set_nonblocking(true).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut stream = loop {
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
    let mut received = vec![0; prefix.len()];
    stream.read_exact(&mut received).unwrap();
    assert_eq!(received, prefix);
    stream
}
