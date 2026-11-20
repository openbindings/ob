use std::{
    io::{BufRead, BufReader, Write},
    net::TcpListener,
    path::Path,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};
const TASKS: &str = include_str!("fixtures/validate/tasks.obi.json");
#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn real_http_discovery_direct_path_redirect_and_no_credentials() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let worker = thread::spawn(move || {
        for path in ["/.well-known/openbindings", "/copy?download", "/redirected"] {
            let (mut stream, _) = listener.accept().unwrap();
            let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
            let line = lines.next().unwrap().unwrap();
            assert_eq!(line, format!("GET {path} HTTP/1.1"));
            for line in lines {
                let line = line.unwrap();
                if line.is_empty() {
                    break;
                }
                let name = line.split(':').next().unwrap().to_ascii_lowercase();
                assert!(!matches!(
                    name.as_str(),
                    "authorization" | "cookie" | "proxy-authorization"
                ));
            }
            if path == "/copy?download" {
                write!(stream,"HTTP/1.1 302 Found\r\nLocation: /redirected\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
            } else {
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{TASKS}",
                    TASKS.len()
                )
                .unwrap();
            }
        }
    });
    for url in [origin.clone(), format!("{origin}/copy?download")] {
        let out = Command::new(env!("CARGO_BIN_EXE_ob"))
            .args(["fetch", &url])
            .output()
            .unwrap();
        assert!(out.status.success(), "{:?}", out.stderr);
        assert_eq!(out.stdout, TASKS.as_bytes());
    }
    worker.join().unwrap();
}

fn scratch() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("service-http-")
        .tempdir_in(Path::new(env!("CARGO_MANIFEST_DIR")).join("target"))
        .unwrap()
}

/// Answer each request by path: "hang" accepts and never answers, "doc"
/// serves the sample, a path redirects there, and anything else is 403.
fn serve(routes: &'static [(&'static str, &'static str)]) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            thread::spawn(move || {
                let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
                let line = lines.next().unwrap().unwrap();
                for l in lines.by_ref() {
                    if l.unwrap().is_empty() {
                        break;
                    }
                }
                let path = line.split(' ').nth(1).unwrap().to_owned();
                let route = routes.iter().find(|(p, _)| *p == path).map(|(_, r)| *r);
                match route {
                    Some("hang") => thread::sleep(Duration::from_secs(3600)),
                    Some("doc") => write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{TASKS}",
                        TASKS.len()
                    )
                    .unwrap(),
                    Some(location) if location.starts_with('/') => write!(
                        stream,
                        "HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    )
                    .unwrap(),
                    _ => write!(
                        stream,
                        "HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    )
                    .unwrap(),
                }
            });
        }
    });
    origin
}

fn ob(dir: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ob"));
    cmd.current_dir(dir)
        .env("OB_CONFIG_DIR", dir.join("config"))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    cmd
}

/// R8 and the invoke help: --timeout gives the call a deadline, and that
/// includes reading a document given by URL from a server that stalls.
#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn invoke_timeout_bounds_reading_a_url_document() {
    let dir = scratch();
    let origin = serve(&[("/stalled.obi.json", "hang")]);
    let mut child = ob(dir.path())
        .args([
            "invoke",
            &format!("{origin}/stalled.obi.json"),
            "listTasks",
            "--timeout",
            "1s",
        ])
        .spawn()
        .unwrap();
    let start = Instant::now();
    while child.try_wait().unwrap().is_none() {
        if start.elapsed() > Duration::from_secs(10) {
            child.kill().unwrap();
            panic!("ob invoke --timeout 1s was still running after 10s");
        }
        thread::sleep(Duration::from_millis(50));
    }
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        String::from_utf8(out.stderr).unwrap(),
        "error: the deadline for the call passed (ERR_CANCELLED)\n"
    );
}

/// A redirect target chosen by the server can carry a credential in its query
/// (presigned URLs). ob must not echo it in errors or copyable hints.
#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn fetch_errors_do_not_echo_a_redirect_targets_query() {
    let dir = scratch();
    let origin = serve(&[
        ("/tasks.obi.json", "/private?X-Signature=SEKRET-SIG"),
        ("/private?X-Signature=SEKRET-SIG", "403"),
    ]);
    let out = ob(dir.path())
        .args([
            "fetch",
            &format!("{origin}/tasks.obi.json"),
            "-o",
            "copy.json",
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    let err = String::from_utf8(out.stderr).unwrap();
    assert!(!err.contains("SEKRET-SIG"), "{err}");
}
