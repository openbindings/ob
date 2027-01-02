use std::{
    io::{BufRead, BufReader, Write},
    net::TcpListener,
    path::Path,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

#[path = "support/warnings.rs"]
mod warnings;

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
            .env(
                "OB_CONFIG_DIR",
                std::env::temp_dir().join(format!("ob-test-config-{}", std::process::id())),
            )
            .args(["show", &url, "-F", "json"])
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
/// serves the sample, "401" asks for sign-in, a path redirects there, and
/// anything else is 403.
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
                    Some("401") => write!(
                        stream,
                        "HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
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

/// A URL is shown without its query or fragment, which can hold a secret
/// (STYLE S3), by every command that names the document it read; only a
/// command to copy gives the URL whole (R11 I2, B-P3).
#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn a_documents_url_is_named_without_its_query() {
    let dir = scratch();
    let origin = serve(&[("/doc.json?token=SECRET", "doc")]);
    let url = format!("{origin}/doc.json?token=SECRET#frag");
    let named = format!("{origin}/doc.json");
    std::fs::write(dir.path().join("tasks.obi.json"), TASKS).unwrap();
    let run = |args: &[&str], code: i32, line: &str| {
        let mut child = ob(dir.path())
            .args(args)
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(b"{\"a\":1}").unwrap();
        let out = child.wait_with_output().unwrap();
        let (stdout, stderr) = (
            String::from_utf8(out.stdout).unwrap(),
            String::from_utf8(out.stderr).unwrap(),
        );
        assert_eq!(out.status.code(), Some(code), "{args:?}: {stderr}");
        let first = if line.ends_with("createTask") {
            stdout.lines().find(|l| l.contains("createTask"))
        } else {
            stderr.lines().next()
        };
        assert_eq!(first, Some(line), "{args:?}");
        for shown in stdout.lines().chain(stderr.lines()) {
            let copied = shown.starts_with("hint: ob ") || shown.contains("; ob validate '");
            // Only the whole URL, quoted in the command, and nothing beside it.
            let told = match copied {
                true => shown.replace(&format!("'{url}'"), ""),
                false => shown.to_owned(),
            };
            let secret = ["SECRET", "#frag"].iter().any(|it| told.contains(it));
            assert!(!secret, "{args:?}: {shown}");
        }
    };
    let unknown = |what: &str, after: &str| format!("error: no {what} in {named}{after}");
    let no_operation = unknown(
        "operation named \"zzzzzz\"",
        "; it has 4 operations (ERR_OPERATION_NOT_FOUND)",
    );
    run(&["show", &url, "zzzzzz"], 2, &no_operation);
    run(&["invoke", &url, "zzzzzz"], 2, &no_operation);
    run(
        &["validate", &url, "--operation", "zzzzzz", "--input", "1"],
        2,
        &no_operation,
    );
    run(
        &["compat", "tasks.obi.json", &url, "--operation", "zzzzzz"],
        2,
        &no_operation,
    );
    run(
        &["merge", "tasks.obi.json", &url, "--operation", "zzzzzz"],
        2,
        &no_operation,
    );
    run(
        &["invoke", &url],
        2,
        &format!("error: ob invoke needs <operation>; {named} has 4 operations"),
    );
    run(
        &["validate", &url, "tasks.obi.json", "--examples"],
        0,
        &format!("{named}: createTask"),
    );
    let no_source = unknown("source named \"zzzzzz\"", "; it has 2 sources");
    for args in [
        &["context", "set", &url, "zzzzzz", "-"][..],
        &["context", "list", &url, "zzzzzz"],
        &["context", "remove", &url, "zzzzzz"],
    ] {
        run(args, 2, &no_source);
    }
    run(
        &["context", "set", &url, "httpApi", "-"],
        0,
        &format!("stored context for {named} httpApi"),
    );
    let remove = ["context", "remove", &url, "httpApi"];
    run(
        &remove,
        0,
        &format!("removed the context stored for {named} httpApi"),
    );
    run(
        &remove,
        0,
        &format!("already absent: context for {named} httpApi"),
    );
}

/// A signal at a hidden prompt ends ob as it would anywhere, and leaves the
/// terminal showing what is typed (R11 I2, B-P18): at ob context set's
/// prompt. (ob invoke and ob context set handle Ctrl-C.) No built-in kind's
/// check asks for context, so ob source add asks at no hidden prompt.
#[cfg(unix)]
#[test]
fn a_signal_at_a_hidden_prompt_leaves_the_echo_on() {
    let dir = scratch();
    std::fs::write(dir.path().join("tasks.obi.json"), TASKS).unwrap();
    let set = ["context", "set", "tasks.obi.json", "httpApi", "-"];
    for signal in ["SIGTERM", "SIGHUP"] {
        let out = Command::new("python3")
            .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/support/hidden_signal.py"))
            .args([signal, env!("CARGO_BIN_EXE_ob")])
            .args(set)
            .current_dir(dir.path())
            .env("OB_CONFIG_DIR", dir.path().join("config"))
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8(out.stdout).unwrap(),
            format!("{signal} echo on\n"),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

/// R8 and the invoke help: --timeout gives the call a deadline, and that
/// includes reading a document given by URL from a server that stalls. No
/// call opened, so it is a read failure (exit 2) and the call was not sent.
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
            "error: cannot read {origin}/stalled.obi.json: the --timeout deadline passed while ob was reading it; the call was not sent (ERR_DOCUMENT_UNREADABLE)\nhint: give a longer --timeout or a local document\n"
        )
    );
}

/// provider C2: every command that reads a document by discovery warns, once
/// per read, when the well-known path serves another media type (DISC-S-02);
/// -q prints no warning (STYLE S11).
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
        &["show", &origin][..],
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

/// Choice 76: each report of a command that reads by discovery carries that
/// warning, once per read.
#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn every_report_of_a_discovery_read_carries_its_warning() {
    let dir = scratch();
    let origin = serve(&[("/.well-known/openbindings", "doc")]);
    std::fs::write(dir.path().join("own"), TASKS).unwrap();
    let value = ["--operation", "createTask", "--input", "{}"];
    for (args, code, reads) in [
        (vec!["validate", &origin], 0, 1),
        (vec!["validate", &origin, "missing"], 2, 1),
        (vec!["validate", &origin, "--at", "/operations"], 1, 1),
        ([&["validate", &origin][..], &value].concat(), 1, 1),
        (vec!["compat", &origin, &origin], 0, 2),
        (vec!["merge", "own", &origin], 0, 1),
        (vec!["context", "list", &origin], 0, 1),
        (vec!["context", "list", &origin, "httpApi"], 0, 1),
    ] {
        let out = ob(dir.path())
            .args(&args)
            .args(["-F", "json"])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(code), "{args:?} {out:?}");
        let found = warnings::check(&out.stdout, &out.stderr);
        let warning = format!(
            "{origin}/.well-known/openbindings served the OBI with no media type; HTTP Discovery (DISC-S-02) asks for application/vnd.openbindings+json, or application/json"
        );
        let media: Vec<_> = found.iter().filter(|w| **w == warning).collect();
        assert_eq!(media.len(), reads, "{args:?}: {found:?}");
        assert_eq!(found[0], warning, "{args:?}");
        assert!(
            out.stdout.starts_with(b"{\n  \"formatVersion\": 1,\n"),
            "{args:?}"
        );
    }
}

/// A redirect target chosen by the server can carry a credential in its query
/// (presigned URLs). ob must not echo it in errors or copyable hints.
#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn url_read_errors_do_not_echo_a_redirect_targets_query() {
    let dir = scratch();
    let origin = serve(&[
        ("/tasks.obi.json", "/private?X-Signature=SEKRET-SIG"),
        ("/private?X-Signature=SEKRET-SIG", "403"),
    ]);
    let out = ob(dir.path())
        .args(["show", &format!("{origin}/tasks.obi.json")])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    let err = String::from_utf8(out.stderr).unwrap();
    assert!(!err.contains("SEKRET-SIG"), "{err}");
}

/// A refused connection reads in plain words, one way for every URL ob
/// reads (STYLE S4, consumer C1).
#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn a_refused_connection_reads_in_plain_words() {
    let dir = scratch();
    // A fixed port that nothing listens on. One that was just opened and closed
    // can still be open for a moment.
    let closed = "http://127.0.0.1:9";
    for (command, url) in [
        ("show", closed.to_owned()),
        ("show", format!("{closed}/x.json")),
    ] {
        let out = ob(dir.path()).args([command, &url]).output().unwrap();
        assert_eq!(out.status.code(), Some(2));
        assert_eq!(
            String::from_utf8(out.stderr).unwrap(),
            format!(
                "error: cannot read {url}: the connection was refused (ERR_DOCUMENT_UNREADABLE)\nhint: check the service and retry the read, or give ob a readable local document\n"
            )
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

/// One reader reads a value an option or argument takes whole, whichever
/// command it is given to, so one failure is one sentence (STYLE S4; R14 I2,
/// A-P8 and C-P10). The text read, which can be a secret, is never repeated.
#[test]
fn a_context_object_and_kind_data_are_read_alike_in_every_command() {
    let scratch = scratch();
    let put = |name: &str, text: &str| std::fs::write(scratch.path().join(name), text).unwrap();
    put(
        "d.obi.json",
        r#"{"openbindings":"0.2.0","operations":{"op":{"input":{}}},"sources":{"s":{"kind":"local.openapi-3.1.r4","data":{"document":{"openapi":"3.1.0","info":{"title":"t","version":"1"},"paths":{"/x":{"get":{"responses":{"200":{"description":"ok"}}}}}}}}},"bindings":{"op.s":{"operation":"op","source":"s","data":{"path":"/x","method":"get"}}}}"#,
    );
    std::fs::create_dir(scratch.path().join("dir")).unwrap();
    let nodes = format!("{{\"a\":[{}0]}}", "0,".repeat(1_000_000));
    let deep = format!("{}{}", "[".repeat(10_001), "]".repeat(10_001));
    let large = format!("{{\"secret\":\"{}\"}}", "a".repeat(32 << 20));
    for (name, text) in [
        ("bad", "{\"secret\":"),
        ("array", "[\"secret\"]"),
        ("twice", "{\"secret\":1,\"secret\":2}"),
        ("empty", ""),
        ("blank", " \t\r\n"),
        ("nodes", &nodes),
        ("deep", &deep),
        ("large", &large),
    ] {
        put(name, text);
    }
    let data_limit = openbindings_cli::document_limits::BYTES;
    std::fs::File::create(scratch.path().join("large-data"))
        .unwrap()
        .set_len(data_limit as u64 + 1)
        .unwrap();
    let ob = |args: &[&str], input: &str| {
        let mut child = Command::new(env!("CARGO_BIN_EXE_ob"))
            .current_dir(scratch.path())
            .env("OB_CONFIG_DIR", scratch.path().join("config"))
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // A command that has refused its arguments reads none.
        let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
        let out = child.wait_with_output().unwrap();
        let err = String::from_utf8(out.stderr).unwrap();
        assert!(!err.contains("secret") && out.stdout.is_empty(), "{err}");
        let error = err.lines().find(|line| line.starts_with("error: "));
        (
            out.status.code(),
            error.map(str::to_owned).unwrap_or_default(),
        )
    };
    let set = ["context", "set", "d.obi.json", "s"];
    let invoke = ["invoke", "d.obi.json", "op", "--context"];
    let pull = ["source", "pull", "d.obi.json", "s", "--check", "--context"];
    let data = [
        "source",
        "add",
        "d.obi.json",
        "t",
        "--kind",
        "local.openapi-3.1.r4",
        "--dry-run",
        "--data",
    ];
    let inputs = [
        &["invoke", "d.obi.json", "op", "--input"][..],
        &["validate", "d.obi.json", "--operation", "op", "--input"],
    ];
    let contexts = [
        (&set[..], "<value>"),
        (&invoke, "--context"),
        (&pull, "--context"),
    ];
    let objects = vec![(&data[..], "--data")];
    let mut values = contexts.to_vec();
    values.extend_from_slice(&objects);
    let mut every = values.clone();
    every.extend(inputs.map(|args| (args, "--input")));
    let file = |name: &str| format!(" file {name}");
    for (argument, given, said, takes) in [
        (
            "@bad",
            file("bad"),
            "is not JSON: expected a JSON value at byte 10",
            &every,
        ),
        (
            "@array",
            file("array"),
            "is not a JSON object",
            &contexts.to_vec(),
        ),
        (
            "@twice",
            file("twice"),
            "repeats a member name in one object",
            &contexts.to_vec(),
        ),
        ("@empty", file("empty"), "holds no JSON value", &values),
        ("@blank", file("blank"), "holds no JSON value", &values),
        ("-", String::new(), "holds no JSON value", &values),
        ("@gone", file("gone"), "does not exist", &every),
        (
            "@nodes",
            file("nodes"),
            "exceeds the admission limit of 1,000,000 JSON values",
            &contexts.to_vec(),
        ),
        (
            "@deep",
            file("deep"),
            "nests deeper than the admission limit of 10,000 levels",
            &every,
        ),
        (
            "@large",
            file("large"),
            "exceeds the admission limit of 32 MiB (33,554,432 bytes)",
            &contexts.to_vec(),
        ),
        (
            "@large-data",
            file("large-data"),
            "exceeds the admission limit of 72 MiB (75,497,472 bytes)",
            &objects,
        ),
    ] {
        for (args, option) in takes {
            let expected = format!("error: {option}{given} {said}");
            assert_eq!(
                ob(&[args, &[argument][..]].concat(), ""),
                (Some(2), expected),
                "{args:?} {argument}"
            );
        }
    }
    for (args, option) in &every {
        let args = |argument| [args, &[argument][..]].concat();
        // A directory is read as one, and named as the path alone is.
        assert_eq!(
            ob(&args("@dir"), ""),
            (Some(2), "error: cannot read dir: it is a directory".into())
        );
        // Inline text, where the option takes it.
        if !matches!(*option, "<value>" | "--context") {
            for empty in ["", " "] {
                assert_eq!(
                    ob(&args(empty), ""),
                    (Some(2), format!("error: {option} holds no JSON value"))
                );
            }
        }
    }
    let typed = "{\"secret\":1,\"secret\":2}";
    for (args, option) in contexts {
        assert_eq!(
            ob(&[args, &["-"][..]].concat(), typed),
            (
                Some(2),
                format!("error: {option} repeats a member name in one object")
            )
        );
    }
    // Repeated, each is named by its place, and one with nothing in it too.
    let second = [inputs[0], &["1", "--input", ""][..]].concat();
    assert_eq!(
        ob(&second, ""),
        (Some(2), "error: --input 2 holds no JSON value".into())
    );
    assert!(!scratch.path().join("config").join("contexts").exists());
}
