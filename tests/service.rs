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
/// includes reading a document given by URL from a server that stalls. No
/// call opened, so it is a read failure (exit 2) and nothing was sent.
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
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(
        String::from_utf8(out.stderr).unwrap(),
        format!(
            "error: cannot read {origin}/stalled.obi.json: the --timeout deadline passed while ob was reading it; nothing was sent (ERR_DOCUMENT_UNREADABLE)\n"
        )
    );
}

/// provider C2: every command that reads a document by discovery warns, once
/// per read, when the well-known path serves another media type (DISC-S-02),
/// as fetch does; -q prints no warning (STYLE S11).
#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn every_discovery_read_warns_about_the_media_type_once() {
    let dir = scratch();
    let origin = serve(&[("/.well-known/openbindings", "doc")]);
    let warning = format!(
        "warning: {origin}/.well-known/openbindings served the OBI with no media type; HTTP Discovery (DISC-S-02) asks for application/vnd.openbindings+json, or application/json\n"
    );
    let run = |args: &[&str]| {
        let out = ob(dir.path()).args(args).output().unwrap();
        (out.status.code(), String::from_utf8(out.stderr).unwrap())
    };
    for args in [
        &["fetch", &origin][..],
        &["show", &origin],
        &["validate", &origin],
        &["show", &origin, "createTask"],
    ] {
        assert_eq!(run(args), (Some(0), warning.clone()), "{args:?}");
    }
    // invoke reads the document under its own deadline, by the same rule.
    let (code, stderr) = run(&["invoke", &origin]);
    assert_eq!(code, Some(2));
    assert!(stderr.starts_with(&warning), "{stderr}");
    assert_eq!(stderr.matches("warning:").count(), 1, "{stderr}");
    // Two reads of the origin, two warnings; -q answers through the status.
    let (code, stderr) = run(&["compat", &origin, &origin]);
    assert_eq!((code, stderr), (Some(0), warning.repeat(2)));
    assert_eq!(run(&["validate", "-q", &origin]), (Some(0), String::new()));
    assert_eq!(
        run(&["compat", "-q", &origin, &origin]),
        (Some(0), String::new())
    );
}

/// A fetched OBI is a public document: honour the umask, and keep the mode of
/// a file that --force replaces.
#[cfg(unix)]
#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn fetch_saves_with_the_umask_and_force_keeps_the_existing_mode() {
    use std::os::unix::fs::PermissionsExt;
    let dir = scratch();
    let origin = serve(&[("/tasks.obi.json", "doc")]);
    let url = format!("{origin}/tasks.obi.json");
    let run = |args: &str| {
        let out = Command::new("/bin/sh")
            .current_dir(dir.path())
            .env("OB_CONFIG_DIR", dir.path().join("config"))
            .args([
                "-c",
                &format!("umask 022; exec \"$0\" {args}"),
                env!("CARGO_BIN_EXE_ob"),
            ])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    run(&format!("fetch {url} -o new.obi.json"));
    let mode = |name: &str| {
        std::fs::metadata(dir.path().join(name))
            .unwrap()
            .permissions()
            .mode()
            & 0o777
    };
    assert_eq!(mode("new.obi.json"), 0o644, "new copy ignores the umask");
    std::fs::write(dir.path().join("shared.obi.json"), "old").unwrap();
    std::fs::set_permissions(
        dir.path().join("shared.obi.json"),
        std::fs::Permissions::from_mode(0o664),
    )
    .unwrap();
    run(&format!("fetch {url} -o shared.obi.json --force"));
    assert_eq!(
        mode("shared.obi.json"),
        0o664,
        "--force changed the file's mode"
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

/// A refused connection reads in plain words, one way for fetch and show
/// (STYLE S4, consumer C1).
#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn a_refused_connection_reads_in_plain_words() {
    let dir = scratch();
    let closed = {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        format!("http://{}", listener.local_addr().unwrap())
    };
    for (command, url) in [
        ("fetch", closed.clone()),
        ("show", format!("{closed}/x.json")),
    ] {
        let out = ob(dir.path()).args([command, &url]).output().unwrap();
        assert_eq!(out.status.code(), Some(2));
        assert_eq!(
            String::from_utf8(out.stderr).unwrap(),
            format!("error: cannot read {url}: the connection was refused\n")
        );
    }
}

/// e2e5 consumer F8: delegate registrations ob cannot use stop an invoke
/// with ob's own code, ERR_DELEGATE, on its error line and, under
/// --frames, in its error frame, as every coded failure of invoke does.
#[test]
fn invoke_keeps_err_delegate_on_its_line_and_in_its_frame() {
    let dir = scratch();
    std::fs::write(dir.path().join("tasks.obi.json"), TASKS).unwrap();
    std::fs::create_dir(dir.path().join("config")).unwrap();
    // A file where the registrations directory belongs.
    std::fs::write(dir.path().join("config").join("delegates"), "x").unwrap();
    let out = ob(dir.path())
        .args(["invoke", "tasks.obi.json", "listTasks", "--frames"])
        .output()
        .unwrap();
    let err = String::from_utf8(out.stderr).unwrap();
    assert_eq!(out.status.code(), Some(2), "{err}");
    assert!(
        err.lines()
            .next()
            .is_some_and(|line| line.starts_with("error: ") && line.ends_with(" (ERR_DELEGATE)")),
        "{err}"
    );
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        "{\"kind\":\"error\",\"error\":{\"code\":\"ERR_DELEGATE\"}}\n"
    );
}
