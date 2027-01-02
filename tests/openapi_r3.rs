//! CLI acceptance at the boundary between ob and the pinned adapter.
use openbindings_openapi::{KIND_20, KIND_30, KIND_31};
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    net::TcpListener,
    process::{Command, Output, Stdio},
    thread::{self, JoinHandle},
    time::Duration,
};

#[path = "support/programs.rs"]
#[allow(dead_code, reason = "tests/usage_kind.rs needs more of it")]
mod programs;

struct Work(tempfile::TempDir);

impl Work {
    fn new() -> Self {
        Self(tempfile::tempdir().unwrap())
    }

    fn configure(&self, command: &mut Command) {
        command
            .current_dir(self.0.path())
            .env("OB_CONFIG_DIR", "config");
        for key in [
            "HTTP_PROXY",
            "http_proxy",
            "HTTPS_PROXY",
            "https_proxy",
            "ALL_PROXY",
            "all_proxy",
            "NO_PROXY",
            "no_proxy",
            "REQUEST_METHOD",
        ] {
            command.env_remove(key);
        }
    }

    fn ob(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ob"));
        self.configure(&mut command);
        command.args(args);
        command
    }

    fn run(&self, args: &[&str], code: i32) -> Output {
        let output = self.ob(args).output().unwrap();
        expect(&output, code);
        output
    }

    fn file(&self, name: &str, contents: impl AsRef<[u8]>) {
        fs::write(self.0.path().join(name), contents).unwrap();
    }

    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.0.path().join(name)).unwrap()
    }

    fn filter(&self, args: &[&str], input: &[u8], code: i32) -> Output {
        let mut child = self
            .ob(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // A command that refuses its arguments may exit before it reads
        // any of this, closing the pipe.
        let _ = child.stdin.take().unwrap().write_all(input);
        let output = child.wait_with_output().unwrap();
        expect(&output, code);
        output
    }

    fn terminal(&self, args: &[&str], steps: &[(&str, &str)], code: i32) -> Output {
        let mut command = programs::at_a_terminal();
        self.configure(&mut command);
        let output = command
            .arg(env!("CARGO_BIN_EXE_ob"))
            .args(args)
            .env(
                "OB_SERVICE_TTY_STEPS",
                serde_json::to_string(steps).unwrap(),
            )
            .output()
            .unwrap();
        expect(&output, code);
        output
    }
}

fn expect(output: &Output, code: i32) {
    assert_eq!(
        output.status.code(),
        Some(code),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        notes(output)
    );
}

fn notes(output: &Output) -> &str {
    std::str::from_utf8(&output.stderr).unwrap()
}

fn api(version: &str, origin: &str, paths: Value) -> Value {
    json!({
        "openapi": version, "info": {"title": "Fixture API", "version": "1"},
        "servers": [{"url": origin}], "paths": paths
    })
}

fn get() -> Value {
    json!({"operationId":"read", "responses":{"204":{"description":"Done"}}})
}

fn document(kind: &str, source: Value, binding: Value) -> Value {
    json!({
        "openbindings":"0.2.0",
        "operations":{"read":{}},
        "sources":{"api":{"kind":kind,"data":source}},
        "bindings":{"read.http":{"operation":"read","source":"api","data":binding}}
    })
}

#[test]
fn context_readers_and_writers_report_a_contended_store_lock() {
    use std::io::{BufRead, BufReader, Read};
    let work = Work::new();
    let doc = "sample.obi.json";
    work.run(&["init", doc], 0);
    work.file(
        "api.json",
        api("3.1.1", "http://127.0.0.1", json!({"/read":{"get":get()}})).to_string(),
    );
    work.run(
        &["source", "add", doc, "api", "--from", "api.json", "--pull"],
        0,
    );
    work.file("context.json", "{}");
    let set = ["context", "set", doc, "api", "@context.json"];
    work.run(&set, 0);
    for args in [
        &set[..],
        &["context", "list", doc, "api"],
        &["source", "pull", doc, "--check"],
    ] {
        let lock = fs::File::options()
            .read(true)
            .write(true)
            .open(work.0.path().join("config/contexts/.lock"))
            .unwrap();
        lock.lock().unwrap();
        let (release, holding) = std::sync::mpsc::channel::<()>();
        let holder = thread::spawn(move || {
            let _ = holding.recv_timeout(Duration::from_secs(10));
            drop(lock);
        });
        let mut child = work
            .ob(args)
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut reader = BufReader::new(child.stderr.take().unwrap());
        let mut first = String::new();
        reader.read_line(&mut first).unwrap();
        drop(release);
        holder.join().unwrap();
        let mut rest = String::new();
        reader.read_to_string(&mut rest).unwrap();
        assert!(child.wait().unwrap().success(), "{args:?}: {first}{rest}");
        assert_eq!(
            first.trim(),
            "waiting for the context store lock",
            "{args:?}"
        );
        assert!(!rest.contains("waiting for the context store lock"));
    }
}

#[test]
fn both_editions_add_pull_describe_and_are_suggested() {
    let work = Work::new();
    for (kind, version) in [(KIND_30, "3.0.4"), (KIND_31, "3.1.0")] {
        let description = api(
            version,
            "https://example.test",
            json!({"/read":{"get":get()}}),
        );
        let described = work.run(&["kind", kind, "-F", "json"], 0);
        let info: Value = serde_json::from_slice(&described.stdout).unwrap();
        assert_eq!(info["kind"], kind);
        assert!(info.get("preview").is_none());
        assert_eq!(info["supports"].as_array().unwrap().len(), 3);
        work.run(&["init", "sample.obi.json", "--name", version], 0);
        work.file("source.json", json!({"document":description}).to_string());
        work.run(
            &[
                "source",
                "add",
                "sample.obi.json",
                "api",
                "--kind",
                kind,
                "--data",
                "@source.json",
            ],
            0,
        );
        work.run(&["source", "pull", "sample.obi.json", "api"], 0);
        work.run(&["source", "pull", "sample.obi.json", "api", "--check"], 0);
        let validated = work.run(&["validate", "sample.obi.json", "--kinds"], 0);
        assert!(validated.stderr.is_empty(), "{}", notes(&validated));
        let written: Value = serde_json::from_str(&work.read("sample.obi.json")).unwrap();
        assert_eq!(written["sources"]["api"]["data"]["document"], description);
        assert_eq!(written["bindings"]["read.api"]["data"]["path"], "/read");
        fs::remove_file(work.0.path().join("sample.obi.json")).unwrap();
    }
    let described = work.run(&["kind", "openapi"], 1);
    for kind in [KIND_31, KIND_30] {
        assert!(notes(&described).contains(&format!("did you mean {kind}?")));
    }
    work.run(&["init", "sample.obi.json"], 0);
    let added = work.run(
        &[
            "source",
            "add",
            "sample.obi.json",
            "api",
            "--kind",
            "openapi",
        ],
        3,
    );
    for kind in [KIND_31, KIND_30] {
        assert!(notes(&added).contains(&format!("did you mean {kind}?")));
    }
}

#[test]
fn raw_openapi_hints_use_the_edition_of_the_description() {
    let work = Work::new();
    let description = api(
        "3.0.4",
        "https://example.test",
        json!({"/read":{"get":get()}}),
    );
    work.file("raw.json", description.to_string());
    let checked = work.run(&["validate", "raw.json"], 1);
    assert!(
        notes(&checked).contains("ob source add '<obi>' '<key>' --from raw.json"),
        "{}",
        notes(&checked)
    );
    work.run(&["init", "sample.obi.json"], 0);
    let added = work.run(
        &[
            "source",
            "add",
            "sample.obi.json",
            "api",
            "--kind",
            KIND_31,
            "--data",
            "@raw.json",
        ],
        2,
    );
    assert!(
        notes(&added).contains("ob source add sample.obi.json api --from raw.json"),
        "{}",
        notes(&added)
    );
}

/// A-P3 and C-P8 of e2e10: an OpenAPI description given as the data gets
/// the route ob gives for such a document wherever it reads one, --from the
/// file it was read from, standard input again, or `<file>` where neither
/// was, as the attempt again with every option it was given. Other data is
/// shown the schema.
#[test]
fn a_description_given_as_source_data_gets_the_route_that_embeds_it() {
    // `@<file>` as a hint gives it: quoted on Windows, where PowerShell
    // reads a leading @ as splatting.
    let at = |file: &str| {
        if cfg!(windows) {
            format!("'@{file}'")
        } else {
            format!("@{file}")
        }
    };
    let work = Work::new();
    let api = r#"{"openapi":"3.1.0","info":{}}"#;
    work.file("the api.json", api);
    work.file("ctx", "{}");
    // Spaces are legal in both operation and source keys.
    let doc = r#"{"openbindings":"0.2.0","operations":{"x y":{}}}"#;
    work.file("doc", doc);
    let route = |output: Output| {
        let said = notes(&output);
        let message = format!("{KIND_31}: source data does not satisfy the kind's schema");
        let hint = if let Ok(report) = serde_json::from_str::<Value>(said.lines().last().unwrap()) {
            assert_eq!(report["code"], "ERR_USAGE");
            assert_eq!(report["message"], message);
            assert!(report["details"][0].as_str().unwrap().starts_with("at /"));
            report["hints"][0].as_str().unwrap().to_owned() + "\n"
        } else {
            let (head, hint) = said.split_once("hint: ").unwrap();
            assert!(
                head.starts_with(&format!("error: {message}\n  at /")),
                "{said}"
            );
            hint.to_owned()
        };
        hint.strip_prefix(
            "it is an OpenAPI description, which a source of an OBI can stand for:\n    ",
        )
        .unwrap_or_else(|| panic!("{said}"))
        .to_owned()
    };
    let add = |obi: &str, data: &str, more: &[&str], input: &str| {
        let args = [
            "source", "add", obi, "x y", "--kind", KIND_31, "--data", data,
        ];
        route(work.filter(&[&args[..], more].concat(), input.as_bytes(), 2))
    };
    assert_eq!(
        add("doc", "@the api.json", &[], ""),
        "ob source add doc 'x y' --from 'the api.json'\n"
    );
    let options = [
        "--replace",
        "--yes",
        "--dry-run",
        "-F",
        "json",
        "--context",
        "@ctx",
    ];
    assert_eq!(
        add("doc", "@the api.json", &options, ""),
        format!(
            "ob source add doc 'x y' --from 'the api.json' --replace --yes --dry-run -F json --context {}\n",
            at("ctx")
        )
    );
    assert_eq!(
        add("doc", "-", &[], api),
        "ob source add doc 'x y' --from -\n"
    );
    assert_eq!(
        add("doc", api, &[], ""),
        "ob source add doc 'x y' --from '<file>'\n"
    );
    // Both read again: the document, and context pasted on standard input.
    assert_eq!(
        add("-", "@the api.json", &[], doc),
        "ob source add '<obi>' 'x y' --from 'the api.json'\n"
    );
    assert_eq!(
        add("doc", "@the api.json", &["--context", "-"], "{}"),
        format!(
            "ob source add doc 'x y' --from 'the api.json' --context {}\n",
            at("FILE")
        )
    );
    let other = r#"{"openapi":3}"#;
    let shown = work.run(
        &[
            "source", "add", "doc", "x", "--kind", KIND_31, "--data", other,
        ],
        2,
    );
    assert!(
        notes(&shown).ends_with(&format!(
            "hint: ob kind {KIND_31} shows the source-data schema\n"
        )),
        "{}",
        notes(&shown)
    );
}

#[test]
fn validate_locates_static_problems_and_warns_of_profiles_and_unreadable_sources() {
    let work = Work::new();
    let basic = api(
        "3.1.0",
        "https://example.test",
        json!({"/read":{"get":get()}}),
    );
    let mut fixture = document(
        KIND_31,
        json!({"document":basic.to_string()}),
        json!({"path":"/read","method":"post"}),
    );
    fixture["sources"]["missingData"] = json!({"kind":KIND_31});
    fixture["sources"]["yaml"] = json!({"kind":KIND_31,"data":{"document":"openapi: 3.1.0\ninfo: {title: Fixture, version: '1'}\npaths: {}\n"}});
    fixture["sources"]["unusableServer"] = json!({"kind":KIND_31, "data":{"document":api(
        "3.1.0", "http://", json!({"/bad":{"get":get()}}),
    )}});
    // Every server names a scheme the kinds exclude, but a base URL given
    // as context still calls it: no warning that this ob cannot.
    fixture["sources"]["ftpOnly"] = json!({"kind":KIND_31, "data":{"document":api(
        "3.1.0", "ftp://files.example.test", json!({"/files":{"get":get()}}),
    )}});
    fixture["sources"]["excludedMedia"] = json!({"kind":KIND_31, "data":{"document":api(
        "3.1.0", "https://example.test", json!({"/bad":{"post":{
            "requestBody":{"required":true,"content":{"multipart/mixed":{}}}, "responses":get()["responses"]
        }}}),
    )}});
    for (binding, source, data) in [
        (
            "absentPath",
            "api",
            json!({"path":"/absent","method":"get"}),
        ),
        (
            "inputExpr",
            "api",
            json!({"path":"/read","method":"get","input":"$"}),
        ),
        (
            "outputExpr",
            "api",
            json!({"path":"/read","method":"get","output":"$"}),
        ),
        (
            "failureExpr",
            "api",
            json!({"path":"/read","method":"get","failure":"$"}),
        ),
        (
            "duplicateOutput",
            "api",
            json!({"path":"/read","method":"get",
            "output":{"body":"same","header":{"x-id":"same"}}}),
        ),
        (
            "unmatchedMedia",
            "api",
            json!({"path":"/read","method":"get","media":"text/plain"}),
        ),
        (
            "unmatchedResponseMedia",
            "api",
            json!({"path":"/read","method":"get","responseMedia":"application/xml"}),
        ),
        (
            "unusableMap",
            "api",
            json!({"path":"/read","method":"get","input":{"query":{"undeclared":"x"}}}),
        ),
        (
            "missing",
            "missingData",
            json!({"path":"/read","method":"get"}),
        ),
        ("yamlFirst", "yaml", json!({"path":"/read","method":"get"})),
        ("yamlLast", "yaml", json!({"path":"/read","method":"get"})),
        (
            "server",
            "unusableServer",
            json!({"path":"/bad","method":"get"}),
        ),
        (
            "ftpOnly",
            "ftpOnly",
            json!({"path":"/files","method":"get"}),
        ),
        (
            "media",
            "excludedMedia",
            json!({"path":"/bad","method":"post"}),
        ),
    ] {
        fixture["bindings"][binding] = json!({"operation":"read","source":source,"data":data});
    }
    fixture["operations"]["stringInput"] = json!({"input":{"type":"string"}});
    fixture["bindings"]["native"] = json!({
        "operation":"stringInput","source":"api","data":{"path":"/read","method":"get"}
    });
    work.file("check.obi.json", fixture.to_string());
    let output = work.run(&["validate", "check.obi.json", "--kinds", "-F", "json"], 1);
    let report = String::from_utf8(output.stdout.clone()).unwrap();
    for text in [
        "has no POST operation at /read",
        "has no path /absent",
        "binding-data-invalid",
        "/bindings/unmatchedMedia/data/media",
        "/bindings/unmatchedResponseMedia/data/responseMedia",
        "matches no content key for a 2xx response (OA31-105)",
        "/bindings/unusableMap/data/input",
        "server-url-unusable",
        "request-media-excluded",
        "openbindings.openapi.missing-source-data",
        "/bindings/yamlFirst/data/path",
        "/bindings/yamlLast/data/path",
        "the native HTTP request: path, query, header, cookie and body",
    ] {
        assert!(report.contains(text), "missing {text}: {report}");
    }
    for name in ["input", "output", "failure"] {
        assert!(
            report.contains(&format!("/bindings/{name}Expr/data/{name}")),
            "{report}"
        );
    }
    let validation_notes = notes(&output);
    let pulls: Vec<_> = validation_notes
        .lines()
        .filter(|line| line.starts_with("hint: ob source pull"))
        .collect();
    assert_eq!(
        pulls,
        [
            "hint: ob source pull check.obi.json api --check shows proposals and unmatched bindings",
            "hint: ob source pull check.obi.json yaml --check shows proposals and unmatched bindings",
        ]
    );
    assert!(
        report.contains("openbindings.openapi.server-scheme-excluded")
            && report.contains("/bindings/ftpOnly/data"),
        "{report}"
    );
    let refused = work.run(
        &[
            "invoke",
            "check.obi.json",
            "read",
            "--binding",
            "server",
            "--preflight",
        ],
        2,
    );
    assert!(notes(&refused).contains("ERR_BINDING_NOT_FOUND"));
    assert!(notes(&refused).contains("server-url-unusable"));
    assert!(notes(&refused).contains("supply context member server.baseUrl with --context @FILE"));
    work.file(
        "base.json",
        r#"{"server":{"baseUrl":"https://example.test"}}"#,
    );
    work.run(
        &[
            "invoke",
            "check.obi.json",
            "read",
            "--binding",
            "server",
            "--preflight",
            "--context",
            "@base.json",
        ],
        0,
    );
}

fn incomplete_security(origin: &str) -> Value {
    let mut description = api("3.2.0", origin, json!({"/read":{"get":get()}}));
    description["security"] = json!([
        {"auth.json#/components/securitySchemes/external":[]},
        {"local":[]}, {"other":[]}, {}
    ]);
    description["components"] = json!({"securitySchemes":{
        "local":{"type":"http","scheme":"bearer"},
        "other":{"type":"apiKey","in":"header","name":"X-Other"}
    }});
    document(
        openbindings_openapi::KIND_32,
        json!({"location":"https://docs.example/entry.json","document":description}),
        json!({"path":"/read","method":"get"}),
    )
}

fn in_profile(work: &Work, name: &str, args: &[&str], code: i32) -> Output {
    let out = work
        .ob(args)
        .env("OB_PROFILE", name)
        .env("COLUMNS", "1000")
        .output()
        .unwrap();
    expect(&out, code);
    out
}

#[test]
fn named_profile_list_hints_preview_even_if_copied_to_another_shell() {
    check_previews("work", "default");
    check_previews("default", "work");
}

fn check_previews(selected: &str, other: &str) {
    let work = Work::new();
    work.file(
        "doc",
        incomplete_security("https://api.example").to_string(),
    );
    let run = |profile: &str, args: &[&str]| in_profile(&work, profile, args, 0);
    let set = ["context", "set", "doc", "api", "@held"];
    work.file(
        "held",
        r#"{"credentials":{"https://user:password@api.example":{"other":"private-value"}}}"#,
    );
    run(selected, &set);
    let list = ["context", "list", "doc", "api", "-Fjson"];
    let preview = ["context", "remove", "--dry-run", "--", "./doc", "api"];
    let check = |reason: &str| {
        for args in [&list[..4], &list[..]] {
            let out = run(selected, args);
            let printed = format!("{}{}", String::from_utf8_lossy(&out.stdout), notes(&out));
            assert!(
                notes(&out).contains(&format!(
                    "OB_PROFILE set to {selected}, ob {} previews removal of {reason}",
                    preview.join(" ")
                )),
                "{printed}"
            );
            for hidden in [
                "password",
                "private-value",
                "ob context remove doc",
                "ob context remove ./doc",
            ] {
                assert!(!printed.contains(hidden), "{printed}");
            }
        }
    };
    check("the stored context with redacted member names");

    // One address now holds stale context in one profile and current context in the other.
    work.file(
        "doc",
        incomplete_security("https://new.example").to_string(),
    );
    work.file("held", r#"{"defaultMember":true}"#);
    run(other, &set);
    check("stale context, which no call uses");
    if selected == "default" {
        let legacy = work
            .ob(&list)
            .env_remove("OB_PROFILE")
            .env("COLUMNS", "1000")
            .output()
            .unwrap();
        expect(&legacy, 0);
        assert_eq!(legacy.stdout, run(selected, &list).stdout);
        assert!(notes(&legacy).contains("ob context remove ./doc api removes stale context"));
    }
    let before = run(other, &list).stdout;
    let report: Value = serde_json::from_slice(&before).unwrap();
    assert_eq!(report["contexts"][0]["stale"], false);
    for profile in ["default", "work"] {
        let removal = run(profile, &preview);
        assert!(notes(&removal).contains("would remove"));
        assert!(notes(&removal).contains(&format!("context profile {profile}")));
        let stored = run(
            profile,
            &["context", "set", "doc", "api", "@held", "--dry-run"],
        );
        assert!(notes(&stored).contains(&format!("context profile {profile}")));
        let listed: Value = serde_json::from_slice(&run(profile, &list).stdout).unwrap();
        assert_eq!(listed["profile"], profile);
    }
    check("stale context, which no call uses");
    run(selected, &["context", "remove", "doc", "api"]);
    let cleared: Value = serde_json::from_slice(&run(selected, &list).stdout).unwrap();
    assert_eq!(cleared["contexts"], json!([]));
    assert_eq!(cleared["profile"], selected);
    assert_eq!(run(other, &list).stdout, before);
}

#[test]
fn named_profile_preview_treats_an_option_like_operation_key_as_data() {
    let work = Work::new();
    let mut doc = incomplete_security("https://api.example");
    doc["operations"] = json!({"--read":{"aliases":["read"]}});
    doc["bindings"]["read.http"]["operation"] = json!("--read");
    work.file("doc", doc.to_string());
    work.file("empty", "{}");
    let empty = in_profile(
        &work,
        "work",
        &[
            "context",
            "set",
            "doc",
            "api",
            "--operation",
            "read",
            "@empty",
        ],
        2,
    );
    let preview = [
        "context",
        "remove",
        "--dry-run",
        "--operation=--read",
        "--",
        "doc",
        "api",
    ];
    let hint = format!("OB_PROFILE set to work, ob {}", preview.join(" "));
    assert!(notes(&empty).contains(&hint), "{}", notes(&empty));
    in_profile(&work, "work", &preview, 0);
}

#[test]
fn named_profile_remedies_for_stored_context_only_offer_previews_or_help() {
    let work = Work::new();
    let run = |args: &[&str], code| in_profile(&work, "work", args, code);
    let origin = "https://api.example";
    let mut doc = incomplete_security(origin);
    doc["sources"]["api"]["data"]["document"]["security"] = json!([{"other":[]}]);
    work.file("doc", doc.to_string());
    work.file("empty", "{}");
    let set = [
        "context",
        "set",
        "doc",
        "api",
        "--operation",
        "read",
        "@empty",
    ];
    let empty = run(&set, 2);
    let preview = [
        "context",
        "remove",
        "--dry-run",
        "--operation",
        "read",
        "--",
        "doc",
        "api",
    ];
    let hint = format!("OB_PROFILE set to work, ob {}", preview.join(" "));
    assert!(notes(&empty).contains(&hint), "{}", notes(&empty));
    run(&preview, 0);

    work.file(
        "held",
        json!({"credentials":{(origin):{"other":5}}}).to_string(),
    );
    run(&["context", "set", "doc", "api", "@held"], 0);
    let refused = run(&["invoke", "doc", "read", "--preflight", "--no-input"], 3);
    for part in [
        "OB_PROFILE set to work",
        "ob context set --dry-run -- doc api -",
        "ob context remove --dry-run -- doc api",
    ] {
        assert!(notes(&refused).contains(part), "{}", notes(&refused));
    }

    let record = fs::read_dir(work.0.path().join("config/contexts-work"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.file_name().unwrap().len() == 64)
        .unwrap();
    fs::write(record, "{").unwrap();
    let warning = run(&["context", "list", "doc", "api"], 0);
    assert!(
        notes(&warning).contains("OB_PROFILE is still set to work"),
        "{}",
        notes(&warning)
    );
    assert!(notes(&warning).contains("ob context remove --help"));
    for out in [empty, refused, warning] {
        assert!(!notes(&out).contains("ob context remove doc"));
    }
}

#[test]
fn incomplete_security_requires_a_choice_without_selecting_another_binding() {
    let work = Work::new();
    let origin = "https://api.example";
    let mut doc = incomplete_security(origin);
    let creds = json!({"credentials":{(origin):{"local":"test-token"}}});
    work.file("held.json", creds.to_string());
    let mut selected = creds;
    selected["security"] = json!(["local"]);
    work.file("selected.json", selected.to_string());
    work.file("doc", doc.to_string());
    let args = ["invoke", "doc", "read", "--no-input", "--preflight"];
    let call = |file, code| work.run(&[&args[..], &["--context", file]].concat(), code);
    let open = call("@held.json", 3);
    for said in [
        "CONTEXT_REQUIRED",
        "The document of one security scheme is not supplied",
        "possible logins for operation read: local (has a credential), other (no credential), no login",
        "the call was not sent, because having a credential does not choose the login",
    ] {
        assert!(notes(&open).contains(said), "{}", notes(&open));
    }
    call("@selected.json", 0);
    doc["sources"]["api"]["data"]["document"]["paths"]["/backup"] =
        json!({"get":{"security":[],"responses":{"204":{"description":"Done"}}}});
    doc["bindings"]["fallback"] = json!({
        "operation":"read","source":"api","data":{"method":"get","path":"/backup"}
    });
    work.file("doc", doc.to_string());
    // Context configures this binding. It cannot select a different binding.
    for file in ["@held.json", "@selected.json"] {
        assert!(notes(&call(file, 3)).contains("ERR_BINDING_SELECTION_REQUIRED"));
    }
    doc["sources"]["api"]["data"]["document"]["paths"]["/read"]["get"]["servers"] =
        json!([{"url":"http://"}]);
    work.file("doc", doc.to_string());
    selected["server"] = json!({"baseUrl":origin});
    work.file("selected.json", selected.to_string());
    assert!(notes(&call("@selected.json", 3)).contains("ERR_BINDING_SELECTION_REQUIRED"));
    work.run(&["context", "set", "doc", "api", "@selected.json"], 0);
    let ordered = [
        &args[..],
        &["--binding", "read.http", "--binding", "fallback"],
    ]
    .concat();
    let answer: Value = serde_json::from_slice(&work.run(&ordered, 0).stdout).unwrap();
    assert_eq!(answer["binding"], "read.http");
    assert!(answer["challenge"].is_null());
}

/// Where the description of one login is missing, the only other one is not
/// chosen by being the only one: a person, the call or a stored choice says so.
#[test]
fn the_only_usable_login_is_not_chosen_for_the_caller() {
    let origin = "https://api.example";
    for (login, held, line) in [
        (
            "local",
            json!({"local":"test-token"}),
            "local (has a credential)",
        ),
        ("", json!({}), ""),
    ] {
        let work = Work::new();
        let mut doc = incomplete_security(origin);
        let requirement = match login {
            "" => json!({}),
            name => json!({(name):[]}),
        };
        doc["sources"]["api"]["data"]["document"]["security"] = json!([
            {"auth.json#/components/securitySchemes/external":[]}, requirement
        ]);
        work.file("doc", doc.to_string());
        let mut context = json!({"credentials":{(origin):held}});
        work.file("held.json", context.to_string());
        work.run(&["context", "set", "doc", "api", "@held.json"], 0);
        let call = ["invoke", "doc", "read", "--preflight"];
        let open = work.run(&[&call[..], &["--no-input"]].concat(), 3);
        for said in ["CONTEXT_REQUIRED", "is not supplied", line] {
            assert!(notes(&open).contains(said), "{}", notes(&open));
        }
        #[cfg(unix)]
        {
            // A person who takes no part in the choice makes none.
            let question = "Use it? [y/N]";
            let left = work.terminal(&call, &[(question, "")], 3);
            assert!(!notes(&left).contains("test-token"), "{}", notes(&left));
            // One who chooses it can store the choice for this operation.
            work.terminal(&call, &[(question, "y"), ("3) do not store", "2")], 0);
            work.run(&[&call[..], &["--no-input"]].concat(), 0);
            // Choosing the server first chooses no login either.
            work.run(&["context", "remove", "doc", "api"], 0);
            work.run(&["context", "set", "doc", "api", "@held.json"], 0);
            doc["sources"]["api"]["data"]["document"]["servers"] =
                json!([{"url":origin},{"url":"https://other.example"}]);
            work.file("servers", doc.to_string());
            work.run(&["context", "set", "servers", "api", "@held.json"], 0);
            work.terminal(
                &["invoke", "servers", "read", "--preflight"],
                &[("> ", "1"), ("3) do not store", "3"), (question, "")],
                3,
            );
        }
        // The call's own context chooses it too.
        context["security"] = match login {
            "" => json!([]),
            name => json!([name]),
        };
        work.file("chosen.json", context.to_string());
        work.run(&["context", "remove", "doc", "api"], 0);
        work.run(&[&call[..], &["--no-input"]].concat(), 3);
        work.run(
            &[&call[..], &["--no-input", "--context", "@chosen.json"]].concat(),
            0,
        );
    }
}

#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn incomplete_security_keeps_the_stored_choice_on_rejection() {
    let work = Work::new();
    let server = Server::start(|_| (401, None));
    let doc = incomplete_security(&server.origin);
    work.file("doc", doc.to_string());
    let held = json!({"security":["local"],"credentials":{
        (server.origin.clone()):{"local":"first-token","other":"second-token"}
    }});
    work.file("held.json", held.to_string());
    work.run(&["context", "set", "doc", "api", "@held.json"], 0);
    let output = work
        .ob(&["invoke", "doc", "read", "--no-input"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    let request = server.request();
    assert_eq!(request.line, "GET /read HTTP/1.1");
    assert_eq!(request.field("authorization"), Some("Bearer first-token"));
    assert_eq!(request.field("x-other"), None);
    server.empty();
}

#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn incomplete_security_reports_only_the_elected_scopes() {
    let work = Work::new();
    let server = Server::serve(|_| {
        Reply::new(403, Vec::new())
            .field("WWW-Authenticate", r#"Bearer error="insufficient_scope""#)
    });
    let mut doc = incomplete_security(&server.origin);
    let description = &mut doc["sources"]["api"]["data"]["document"];
    for (index, name, scope) in [(1, "local", "items:read"), (2, "other", "admin")] {
        description["security"][index] = json!({(name):[scope]});
        description["components"]["securitySchemes"][name] =
            json!({"type":"openIdConnect","openIdConnectUrl":"https://issuer.test/openid"});
    }
    work.file("doc", doc.to_string());
    let context = json!({"security":["local"],"credentials":{
        (server.origin.clone()):{"local":"first-token","other":"second-token"}
    }});
    work.file("held.json", context.to_string());
    let output = work.run(
        &[
            "invoke",
            "doc",
            "read",
            "--no-input",
            "--context",
            "@held.json",
            "-Fjson",
        ],
        1,
    );
    let report: Value = serde_json::from_str(notes(&output).lines().last().unwrap()).unwrap();
    assert_eq!(report["diagnostic"]["scopes"], json!(["items:read"]));
    assert_eq!(
        server.request().field("authorization"),
        Some("Bearer first-token")
    );
    server.empty();
}

#[test]
fn invocation_selects_an_unusable_server_only_with_a_caller_base() {
    let work = Work::new();
    let server = Server::start(|_| (204, None));
    let paths = json!({"/read":{"get":get()}});
    let mut fixture = document(
        KIND_31,
        json!({"document":api("3.1.1", "http://", paths.clone())}),
        json!({"method":"get","path":"/read"}),
    );
    work.file("one.obi", fixture.to_string());
    fixture["sources"]["good"] = json!({"kind":KIND_31,"data":{
        "document":api("3.1.1", &server.origin, paths)
    }});
    fixture["bindings"]["fallback"] = json!({
        "operation":"read","source":"good","data":{"method":"get","path":"/read"}
    });
    work.file("two.obi", fixture.to_string());
    work.file(
        "invalid.json",
        r#"{"server":{"baseUrl":"https://example.test/?query"}}"#,
    );
    let reason = |output: &Output| {
        let said = notes(output);
        assert!(
            said.contains("read.http") && said.contains("server-url-unusable"),
            "{said}"
        );
        assert!(
            said.contains("supply context member server.baseUrl with --context @FILE"),
            "{said}"
        );
    };
    for args in [
        &[][..],
        &["--binding", "read.http"][..],
        &["--binding", "read.http", "--context", "@invalid.json"][..],
    ] {
        let mut command = vec!["invoke", "one.obi", "read", "--preflight"];
        command.extend(args);
        let output = work.run(&command, 2);
        reason(&output);
        assert!(notes(&output).contains("ERR_BINDING_NOT_FOUND"));
    }
    let ordered = [
        "invoke",
        "two.obi",
        "read",
        "--binding",
        "read.http",
        "--binding",
        "fallback",
    ];
    let output = work.run(&[&ordered[..], &["--preflight"]].concat(), 0);
    assert!(notes(&output).contains("using binding fallback"));
    reason(&output);

    work.file(
        "base.json",
        json!({"server":{"baseUrl":format!("{}/caller", server.origin)}}).to_string(),
    );
    work.run(&["context", "set", "two.obi", "good", "@base.json"], 0);
    let output = work.run(&[&ordered[..], &["--preflight"]].concat(), 0);
    assert!(notes(&output).contains("using binding fallback"));
    reason(&output);

    let assert_sent = |args: &[&str]| {
        let output = work.run(args, 0);
        assert!(notes(&output).contains("using binding read.http"));
        assert_eq!(server.request().line, "GET /caller/read HTTP/1.1");
    };
    assert_sent(&[&ordered[..], &["--context", "@base.json"]].concat());
    assert_sent(&["invoke", "one.obi", "read", "--context", "@base.json"]);
    work.run(&["context", "set", "two.obi", "api", "@base.json"], 0);
    assert_sent(&ordered);
    work.run(&["context", "set", "one.obi", "api", "@base.json"], 0);
    assert_sent(&["invoke", "one.obi", "read", "--binding", "read.http"]);
}

/// The server-only check sees the caller base, never credentials. A local
/// limit must not authorize a different destination, even when we cannot
/// finish checking that base. The selected call still enforces the limit.
#[test]
fn a_local_limit_does_not_switch_bindings_or_forward_saved_context() {
    let work = Work::new();
    let server = Server::start(|_| (204, None));
    let options = openbindings_cli::kinds::openapi_options();
    let short_base = format!("{}/caller", server.origin);
    let oversized = format!("{}/{}", server.origin, "b".repeat(options.context_bytes));
    for (limit, base, path) in [
        (
            "limits.target_bytes",
            short_base.as_str(),
            format!(
                "/{}",
                "a".repeat(options.limits.target_bytes - short_base.len())
            ),
        ),
        ("context_bytes", oversized.as_str(), "/read".to_owned()),
    ] {
        let mut fixture = document(
            KIND_31,
            json!({"document":api("3.1.1", "http://", json!({(path.clone()):{"get":get()}}))}),
            json!({"method":"get","path":path}),
        );
        fixture["bindings"]["read.http"]["preference"] = json!(9);
        fixture["sources"]["good"] = json!({"kind":KIND_31,"data":{
            "document":api("3.1.1", &server.origin, json!({"/fallback":{"get":get()}}))
        }});
        fixture["bindings"]["fallback"] = json!({
            "operation":"read","source":"good","data":{"method":"get","path":"/fallback"}
        });
        let doc = &format!("{limit}.obi");
        let original = fixture.to_string();
        work.file(doc, &original);
        work.file(
            "base.json",
            json!({"server":{"baseUrl":base},
            "credentials":{(server.origin.clone()):{"key":"local-marker"}}})
            .to_string(),
        );
        work.run(&["context", "set", doc, "api", "@base.json"], 0);

        for extra in [&["--preflight"][..], &[][..]] {
            let args = ["invoke", doc, "read", "-Fjson"];
            let auto = work.run(&[&args[..], extra].concat(), 3);
            assert!(
                notes(&auto).contains("ERR_BINDING_SELECTION_REQUIRED"),
                "{}",
                notes(&auto)
            );
            let ordered = ["--binding", "read.http", "--binding", "fallback"];
            let output = work.run(&[&args[..], &ordered[..], extra].concat(), 3);
            let text = notes(&output);
            let failure: Value = serde_json::from_str(text.lines().last().unwrap()).unwrap();
            assert_eq!(failure["code"], "ERR_REFUSED", "{text}");
            assert_eq!(failure["binding"], "read.http");
            assert_eq!(failure["source"], "api");
            assert_eq!(failure["diagnostic"]["limit"], limit);
            assert_eq!(failure["mayHaveTakenEffect"], false);
            assert!(!text.contains("local-marker"));
            server.empty();
        }
        // A deliberate change of selection uses the other source's own base.
        work.run(&["invoke", doc, "read", "--binding", "fallback"], 0);
        let sent = server.request();
        assert_eq!(sent.line, "GET /fallback HTTP/1.1");
        assert_eq!(sent.field("x-key"), None);
        server.empty();
        assert_eq!(work.read(doc), original);
    }
}

/// The kind sees the source's data as ob would write it (S15). Its own
/// check refuses an over-limit value even when the input fits compactly.
#[test]
fn a_description_over_the_limit_as_the_obi_lays_it_out_writes_nothing() {
    let work = Work::new();
    let limit = openbindings_cli::kinds::openapi_options()
        .description_limits()
        .document_bytes;
    assert_eq!(limit, openbindings_cli::document_limits::BYTES);
    let add = |extra: &[&str], code| {
        let mut args = vec![
            "source",
            "add",
            "doc.obi.json",
            "api",
            "--kind",
            KIND_31,
            "--data",
            "@source.json",
            "--replace",
        ];
        args.extend_from_slice(extra);
        work.run(&args, code)
    };
    let small = api(
        "3.1.0",
        "https://example.test",
        json!({"/read":{"get":get()}}),
    );
    work.run(&["init", "doc.obi.json"], 0);
    work.file("source.json", json!({"document":small}).to_string());
    add(&[], 0);
    // A description the author wrote, which a replacement keeps.
    let text = work.read("doc.obi.json");
    let kind = format!("\"kind\": \"{KIND_31}\"");
    assert!(text.contains(&kind), "{text}");
    work.file(
        "doc.obi.json",
        text.replacen(&kind, &format!("\"description\": \"Ours\", {kind}"), 1),
    );
    let before = work.read("doc.obi.json");
    // Only the whitespace added around the existing members crosses the
    // boundary. One long value keeps the number of members small.
    let mut big = small.clone();
    big["x-padding"] = json!("");
    let empty_bytes = json!({"document": &big}).to_string().len();
    big["x-padding"] = Value::String("x".repeat(limit - empty_bytes - 1));
    let compact = json!({"document": big}).to_string();
    assert_eq!(compact.len(), limit - 1);
    work.file("source.json", compact);
    for extra in [&["--dry-run"][..], &[]] {
        let out = add(extra, 2);
        let said = notes(&out);
        assert!(
            said.contains("could not check the source: OpenAPI adapter admission: source-limit: The source data in bytes requires at least"),
            "{said}"
        );
        assert_eq!(work.read("doc.obi.json"), before);
    }
    // A replacement that fits keeps the written description.
    let mut newer = small;
    newer["info"]["version"] = json!("2");
    work.file("source.json", json!({"document":newer}).to_string());
    add(&[], 0);
    let doc: Value = serde_json::from_str(&work.read("doc.obi.json")).unwrap();
    assert_eq!(doc["sources"]["api"]["description"], "Ours");
    assert_eq!(
        doc["sources"]["api"]["data"]["document"]["info"]["version"],
        "2"
    );
}

#[test]
fn replacing_source_data_and_checking_pulled_bindings_answer_different_questions() {
    let work = Work::new();
    let mut description = api(
        "3.1.0",
        "https://example.test",
        json!({"/read":{"get":get()}}),
    );
    let add = |doc| {
        [
            "source",
            "add",
            doc,
            "api",
            "--kind",
            KIND_31,
            "--data",
            "@source.json",
        ]
    };
    work.file("source.json", json!({"document":description}).to_string());
    work.run(&["init", "sample.obi.json"], 0);
    work.run(&add("sample.obi.json"), 0);
    work.run(&["source", "pull", "sample.obi.json", "api"], 0);
    let original = work.read("sample.obi.json");

    description["info"]["version"] = "2".into();
    work.file("source.json", json!({"document":description}).to_string());
    let dry_run = work.run(
        &[&add("sample.obi.json")[..], &["--replace", "--dry-run"]].concat(),
        0,
    );
    assert!(notes(&dry_run).contains("would replace source api"));
    assert_eq!(work.read("sample.obi.json"), original);
    let unbound = "the source add left 1 binding of source api failing";
    let replace_then_check = |code| {
        let replaced = work.filter(
            &[&add("-")[..], &["--replace"]].concat(),
            original.as_bytes(),
            0,
        );
        work.filter(
            &["source", "pull", "-", "api", "--check"],
            &replaced.stdout,
            code,
        );
        notes(&replaced).to_owned()
    };
    assert!(!replace_then_check(0).contains(unbound));
    let mut moved = get();
    moved["operationId"] = "moved".into();
    description["paths"] = json!({"/moved":{"get":moved}});
    work.file("source.json", json!({"document":description}).to_string());
    // The replace says which binding the new description no longer has a
    // target for, as ob validate --kinds does, and the check finds it.
    let said = replace_then_check(1);
    assert!(
        said.contains(&format!(
            "warning: {unbound} {KIND_31}'s check, so a call through it is refused\n  "
        )),
        "{said}"
    );
    assert!(
        said.contains(": binding read.api: the embedded OpenAPI document has no path /read (at /bindings/read.api/data/path)\n"),
        "{said}"
    );
    let dry_run = work.run(
        &[&add("sample.obi.json")[..], &["--replace", "--dry-run"]].concat(),
        0,
    );
    assert!(
        notes(&dry_run).contains("warning: the source add would leave 1 binding of source api failing local.openapi-3.1.r4's check, so a call through it is refused\n  binding read.api: the embedded OpenAPI document has no path /read (at /bindings/read.api/data/path)\n"),
        "{}",
        notes(&dry_run)
    );
}

#[test]
fn live_refusal_uses_the_actual_input_and_keeps_portable_error_data_empty() {
    let work = Work::new();
    let doc = document(
        KIND_31,
        json!({"document":api(
            "3.1.0", "https://example.test", json!({"/read":{"get":get()}}),
        )}),
        json!({"path":"/read","method":"get"}),
    );
    work.file("sample.obi.json", doc.to_string());
    let result = work.run(
        &[
            "invoke",
            "sample.obi.json",
            "read",
            "--input",
            "1",
            "--frames",
        ],
        3,
    );
    assert!(notes(&result).contains("input-not-native"));
    assert_eq!(
        std::str::from_utf8(&result.stdout).unwrap(),
        "{\"kind\":\"error\",\"binding\":\"read.http\",\"error\":{\"code\":\"ERR_REFUSED\"}}\n"
    );
}

/// Two values compete for the same header. The call is refused before
/// anything is sent, and ob shows the reason from the actual attempt.
#[test]
fn conflicting_headers_are_refused_with_their_reason_and_class() {
    let work = Work::new();
    let doc = document(
        KIND_31,
        json!({"document":api(
            "3.1.0", "https://example.test", json!({"/read":{"get":{"parameters":[{"in":"header","name":"X-Mode","schema":{"type":"string"}}],"responses":{"204":{"description":"Done"}}}}}),
        )}),
        json!({"path":"/read","method":"get"}),
    );
    work.file("sample.obi.json", doc.to_string());
    let args = [
        "invoke",
        "sample.obi.json",
        "read",
        "--input",
        r#"{"header":{"X-Mode":"a"}}"#,
        "--input",
        r#"{"header":{"X-Mode":"b"}}"#,
    ];
    let result = work.run(&args, 3);
    assert_eq!(
        notes(&result),
        "using binding read.http\nerror: read.http refused the call: second-input: The contributions assign the same request slot more than once. Supply it once. (ERR_REFUSED)\n  refusal class: cannotBeSent\n  the call was not sent\nhint: correct the conflicting contributions in --input\n"
    );
}

#[test]
fn invoke_reports_refusal_classes_and_preflight_uses_its_prediction() {
    let work = Work::new();
    let api = |version| json!({"document":api(version,"http://127.0.0.1",json!({"/read":{"get":get()}}))});
    for (source, path, input, class, reason) in [
        (json!({}), "/read", None, "notValid", "document-required"),
        (
            api("3.0.4"),
            "/read",
            None,
            "excluded",
            "unqualified-description",
        ),
        (
            api("3.1.2"),
            "/read",
            Some("1"),
            "cannotBeSent",
            "input-not-native",
        ),
        (
            json!({"location":"https://example.invalid/api"}),
            "/read",
            None,
            "notSupported",
            "document-retrieval-unimplemented",
        ),
    ] {
        work.file(
            "doc",
            document(KIND_31, source, json!({"method":"get","path":path})).to_string(),
        );
        for preflight in [false, true] {
            let mut args = vec!["invoke", "doc", "read", "--binding", "read.http", "-Fjson"];
            if preflight {
                args.push("--preflight");
            } else {
                args.push("--frames");
            }
            if let Some(value) = input {
                if preflight {
                    continue;
                }
                args.extend(["--input", value]);
            }
            let output = work.run(&args, 3);
            let report: Value =
                serde_json::from_str(notes(&output).lines().last().unwrap()).unwrap();
            let (kind, target) = match reason {
                "document-required" => ("sourceData", "/document"),
                "document-retrieval-unimplemented" => ("resource", "https://example.invalid/api"),
                "unqualified-description" => ("description", ""),
                "input-not-native" => ("input", ""),
                _ => unreachable!(),
            };
            assert_eq!(
                report["diagnostic"],
                json!({"kind":KIND_31,"method":"GET","class":class,
                "reason":format!("openbindings.openapi.{reason}"), "remedy":{"kind":kind,"target":target}})
            );

            assert_eq!(report["code"], "ERR_REFUSED");
            assert_eq!(report["mayHaveTakenEffect"], false);
            assert_eq!(report["binding"], "read.http");
            if preflight {
                assert!(output.stdout.is_empty());
            } else {
                assert_eq!(
                    std::str::from_utf8(&output.stdout).unwrap(),
                    "{\"kind\":\"error\",\"binding\":\"read.http\",\"error\":{\"code\":\"ERR_REFUSED\"}}\n"
                );
            }
        }
    }
    work.file(
        "doc",
        document(
            KIND_30,
            api("3.0.4"),
            json!({"method":"get","path":"/read"}),
        )
        .to_string(),
    );
    let edition = work.run(
        &[
            "invoke",
            "doc",
            "read",
            "--binding",
            "read.http",
            "--input",
            "1",
            "-Fjson",
        ],
        3,
    );
    let report: Value = serde_json::from_str(notes(&edition).lines().last().unwrap()).unwrap();
    assert_eq!(report["diagnostic"]["kind"], KIND_30);
    assert_eq!(report["diagnostic"]["method"], "GET");
    let malformed = work.run(
        &[
            "invoke",
            "doc",
            "read",
            "--binding",
            "read.http",
            "--input",
            "{",
            "--frames",
            "-Fjson",
        ],
        2,
    );
    assert_eq!(
        std::str::from_utf8(&malformed.stdout).unwrap(),
        "{\"kind\":\"error\",\"binding\":\"read.http\",\"error\":{\"code\":\"ERR_INPUT_UNREADABLE\"}}\n"
    );
    let report: Value = serde_json::from_str(notes(&malformed).lines().last().unwrap()).unwrap();
    assert_eq!(report["code"], "ERR_INPUT_UNREADABLE");
    assert_eq!(report["mayHaveTakenEffect"], false);
    assert_eq!(report["diagnostic"], json!({"kind":KIND_30,"method":"GET"}));
}

#[test]
fn naming_a_binding_with_an_absent_target_fails_selection() {
    let work = Work::new();
    for (kind, version) in [(KIND_31, "3.1.2"), (KIND_30, "3.0.4")] {
        work.file(
            "doc",
            document(
                kind,
                json!({"document":api(version, "https://example.test", json!({"/read":{"get":get()}}))}),
                json!({"method":"get","path":"/missing"}),
            )
            .to_string(),
        );
        work.run(&["shortcut", "remove", "saved"], 0);
        work.run(&["shortcut", "add", "saved", "./doc"], 0);
        for options in [&["--frames"][..], &["--preflight"][..]] {
            let args = [
                &["invoke", "doc", "read", "--binding", "read.http", "-Fjson"][..],
                options,
            ]
            .concat();
            let output = work.run(&args, 2);
            assert!(notes(&output).contains("ob source pull doc api --check"));
            // A shortcut identifies an editable file in the same way.
            let mut saved = args.clone();
            saved[1] = "saved";
            let hint = work.run(&saved, 2);
            let text = notes(&hint);
            assert!(
                text.contains("ob source pull ") && text.contains(" api --check"),
                "{text}"
            );
            assert!(!text.contains("with a local copy"), "{text}");
            let report: Value =
                serde_json::from_str(notes(&output).lines().last().unwrap()).unwrap();
            assert_eq!(report["code"], "ERR_BINDING_NOT_FOUND");
            assert!(report.get("binding").is_none());
            assert_eq!(report["mayHaveTakenEffect"], false);
            assert_eq!(
                report["details"],
                json!([
                    "this ob cannot invoke read.http: the embedded OpenAPI document has no path /missing (OA31-026) (at /path)"
                ])
            );
            if options == ["--frames"] {
                let frame: Value = serde_json::from_slice(&output.stdout).unwrap();
                assert_eq!(
                    frame,
                    json!({"kind":"error","error":{"code":"ERR_BINDING_NOT_FOUND"}})
                );
            } else {
                assert!(output.stdout.is_empty());
            }
        }
    }
}

// The listener never forwards a request. It records the received request
// and answers it locally, including when acting as an HTTP proxy.
#[path = "support/http_request.rs"]
mod http_request;
use http_request::Request;

struct Server {
    origin: String,
    seen: std::sync::mpsc::Receiver<Request>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

/// What a test server answers: a status, header fields and a body.
struct Reply {
    status: u16,
    fields: Vec<(&'static str, String)>,
    body: Vec<u8>,
}

impl Reply {
    fn new(status: u16, body: impl Into<Vec<u8>>) -> Self {
        Self {
            status,
            fields: vec![],
            body: body.into(),
        }
    }

    fn field(mut self, name: &'static str, value: impl Into<String>) -> Self {
        self.fields.push((name, value.into()));
        self
    }
}

impl Server {
    fn start(response: impl Fn(&Request) -> (u16, Option<String>) + Send + 'static) -> Self {
        Self::serve(move |request| {
            let (status, location) = response(request);
            let reply = Reply::new(status, vec![]);
            match location {
                Some(url) => reply.field("Location", url),
                None => reply,
            }
        })
    }

    fn serve(response: impl Fn(&Request) -> Reply + Send + 'static) -> Self {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
            mpsc,
        };
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        listener.set_nonblocking(true).unwrap();
        let (send, seen) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        let worker = thread::spawn(move || {
            while !stopping.load(Ordering::Relaxed) {
                let (mut stream, _) = match listener.accept() {
                    Ok(connection) => connection,
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                        continue;
                    }
                    Err(err) => panic!("{err}"),
                };
                stream.set_nonblocking(false).unwrap();
                let request = Request::read(&stream);
                let reply = response(&request);
                send.send(request).unwrap();
                let mut head = format!("HTTP/1.1 {} Test\r\n", reply.status);
                for (name, value) in &reply.fields {
                    head.push_str(&format!("{name}: {value}\r\n"));
                }
                head.push_str(&format!(
                    "Content-Length: {}\r\nConnection: close\r\n\r\n",
                    reply.body.len()
                ));
                stream.write_all(head.as_bytes()).unwrap();
                stream.write_all(&reply.body).unwrap();
            }
        });
        Self {
            origin,
            seen,
            stop,
            worker: Some(worker),
        }
    }

    fn request(&self) -> Request {
        self.seen.recv_timeout(Duration::from_secs(2)).unwrap()
    }

    fn empty(&self) {
        assert!(self.seen.try_recv().is_err());
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        let result = self.worker.take().unwrap().join();
        if !thread::panicking() {
            result.unwrap();
        }
    }
}

fn write_call(
    work: &Work,
    kind: &str,
    version: &str,
    origin: &str,
    operation: Value,
    method: &str,
) {
    let doc = document(
        kind,
        json!({"document":api(version, origin, json!({"/read":{(method):operation}}))}),
        json!({"path":"/read","method":method}),
    );
    work.file("call.obi.json", doc.to_string());
}

const INVOKE: &[&str] = &["invoke", "call.obi.json", "read", "--timeout", "8s"];

/// ob invoke prints the first record's value, one line, before the body
/// ends: the server holds back the second record, and the end, until the
/// test has read that line. An ob that waited for the end would print
/// nothing before the server gave up and cut the body short.
#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn invoke_prints_each_record_of_a_3_2_sequence_before_the_body_ends() {
    use std::io::{BufRead, BufReader, Read};
    let work = Work::new();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let (release, gate) = std::sync::mpsc::channel::<()>();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        Request::read(&stream);
        let chunk = |stream: &mut std::net::TcpStream, part: &[u8]| {
            write!(stream, "{:x}\r\n", part.len()).unwrap();
            stream.write_all(part).unwrap();
            stream.write_all(b"\r\n").unwrap();
            stream.flush().unwrap();
        };
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/jsonl\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n")
            .unwrap();
        chunk(&mut stream, b"{\"n\":2}\n");
        // Without the test's word, end the connection with the body cut short.
        if gate.recv_timeout(Duration::from_secs(10)).is_ok() {
            chunk(&mut stream, b"{\"n\":5}\n");
            stream.write_all(b"0\r\n\r\n").unwrap();
        }
    });
    let records = json!({"application/jsonl":{"itemSchema":{
        "type":"object","properties":{"n":{"type":"integer"}}}}});
    let operation = json!({"operationId":"read",
        "responses":{"200":{"description":"Records","content":records}}});
    let doc = document(
        openbindings_openapi::KIND_32,
        json!({"document":api("3.2.0", &origin, json!({"/read":{"get":operation}}))}),
        json!({"path":"/read","method":"get","output":{"pointer":"/n"}}),
    );
    work.file("call.obi.json", doc.to_string());
    let mut child = work
        .ob(INVOKE)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut first = String::new();
    stdout.read_line(&mut first).unwrap();
    assert_eq!(first, "2\n");
    release.send(()).unwrap();
    let mut rest = String::new();
    stdout.read_to_string(&mut rest).unwrap();
    let output = child.wait_with_output().unwrap();
    expect(&output, 0);
    assert_eq!(rest, "5\n");
    server.join().unwrap();
}

/// A 3.2 sequence that fails after its first record, with a malformed record
/// and a valid one behind it, or with the body cut short. ob has printed the
/// first record's value before the failure arrives, prints nothing after it,
/// never reports completion, sends the request once and exits 1 naming the
/// failure with a step to take. The frames run comes first: the text run's
/// error line must end with the code its error frame and report carried.
/// Its input_closed frame precedes the record and, being first, alone names
/// the binding.
#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn a_3_2_sequence_failing_after_a_record_keeps_it_and_does_not_complete() {
    use std::io::{BufRead, BufReader};
    use std::sync::mpsc;
    // Stop ob rather than wait on it for good, saying what it had said.
    fn stop(mut child: std::process::Child, why: String) -> ! {
        let _ = child.kill();
        let output = child.wait_with_output().unwrap();
        panic!("{why}\nstderr: {}", String::from_utf8_lossy(&output.stderr));
    }
    let work = Work::new();
    let records = json!({"application/jsonl":{"itemSchema":{
        "type":"object","properties":{"n":{"type":"integer"}}}}});
    let operation = json!({"operationId":"read",
        "responses":{"200":{"description":"Records","content":records}}});
    for (case, tail) in [
        ("malformed", Some(&b"{\"n\":}\n{\"n\":5}\n"[..])),
        ("cut short", None),
    ] {
        let mut code = String::new();
        for frames in [true, false] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let origin = format!("http://{}", listener.local_addr().unwrap());
            listener.set_nonblocking(true).unwrap();
            // The server runs until release is dropped, as it is when the
            // test fails, and counts every request, refusing all but the first.
            let (release, gate) = mpsc::channel::<()>();
            let server = thread::spawn(move || {
                let mut requests = 0;
                loop {
                    let mut stream = match listener.accept() {
                        Ok((stream, _)) => stream,
                        Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                            if let Err(mpsc::TryRecvError::Disconnected) = gate.try_recv() {
                                return requests;
                            }
                            thread::sleep(Duration::from_millis(5));
                            continue;
                        }
                        Err(err) => panic!("{err}"),
                    };
                    requests += 1;
                    if requests > 1 {
                        continue;
                    }
                    stream.set_nonblocking(false).unwrap();
                    Request::read(&stream);
                    let chunk = |stream: &mut std::net::TcpStream, part: &[u8]| {
                        write!(stream, "{:x}\r\n", part.len())?;
                        stream.write_all(part)?;
                        stream.write_all(b"\r\n")?;
                        stream.flush()
                    };
                    stream
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/jsonl\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n")
                        .unwrap();
                    chunk(&mut stream, b"{\"n\":2}\n").unwrap();
                    // The tail waits for the test's word that the first record
                    // is out; a release by timeout would let the test pass
                    // without the ordering it checks.
                    match gate.recv_timeout(Duration::from_secs(10)) {
                        Ok(()) => (),
                        // The test failed and dropped release.
                        Err(mpsc::RecvTimeoutError::Disconnected) => return requests,
                        Err(mpsc::RecvTimeoutError::Timeout) => panic!(
                            "{case} (frames {frames}): the first record was not acknowledged within 10s"
                        ),
                    }
                    // ob may stop reading at the malformed record and close
                    // first. Cut short, the connection closes without the
                    // last chunk.
                    if let Some(tail) = tail
                        && chunk(&mut stream, tail).is_ok()
                    {
                        let _ = stream.write_all(b"0\r\n\r\n");
                    }
                }
            });
            let doc = document(
                openbindings_openapi::KIND_32,
                json!({"document":api("3.2.0", &origin, json!({"/read":{"get":operation.clone()}}))}),
                json!({"path":"/read","method":"get","output":{"pointer":"/n"}}),
            );
            work.file("call.obi.json", doc.to_string());
            let mut args = INVOKE.to_vec();
            if frames {
                args.extend(["--frames", "-Fjson"]);
            }
            let mut child = work
                .ob(&args)
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            let stdout = BufReader::new(child.stdout.take().unwrap());
            let (send, line) = mpsc::channel();
            let reader = thread::spawn(move || {
                for next in stdout.lines() {
                    let _ = send.send(next.unwrap());
                }
            });
            // Release the failure only once the first record is out, behind
            // input_closed in the frames run.
            let leading = if frames { 2 } else { 1 };
            let mut lines = Vec::new();
            while lines.len() < leading {
                match line.recv_timeout(Duration::from_secs(10)) {
                    Ok(next) => lines.push(next),
                    Err(err) => stop(
                        child,
                        format!("{case}: no first record after {lines:?}: {err}"),
                    ),
                }
            }
            let _ = release.send(());
            let deadline = std::time::Instant::now() + Duration::from_secs(20);
            while child.try_wait().unwrap().is_none() {
                if std::time::Instant::now() > deadline {
                    stop(child, format!("{case}: ob did not end"));
                }
                thread::sleep(Duration::from_millis(10));
            }
            let output = child.wait_with_output().unwrap();
            reader.join().unwrap();
            lines.extend(line.try_iter());
            drop(release);
            // The child has exited, so a retry has already reached the server.
            assert_eq!(
                server.join().unwrap(),
                1,
                "{case}: ob sent the request again"
            );
            expect(&output, 1);
            let said = notes(&output);
            if frames {
                let sent: Vec<Value> = lines
                    .iter()
                    .map(|line| serde_json::from_str(line).unwrap())
                    .collect();
                // Nothing replayed: one input_closed, one record, then the error.
                assert_eq!(sent.len(), 3, "{case}: {sent:?}");
                assert_eq!(
                    sent[..2],
                    [
                        json!({"kind":"input_closed","binding":"read.http"}),
                        json!({"kind":"output","value":2}),
                    ],
                    "{case}"
                );
                assert_eq!(sent[2]["kind"], "error", "{case}: {sent:?}");
                let report: Value = serde_json::from_str(said.lines().last().unwrap()).unwrap();
                code = report["code"].as_str().unwrap_or_default().to_owned();
                assert!(!code.is_empty(), "{case}: {said}");
                assert_eq!(sent[2]["error"]["code"], code.as_str(), "{case}: {said}");
                if tail.is_some() {
                    assert_eq!(code, "openbindings.openapi.response", "{case}: {said}");
                }
                assert_eq!(report["binding"], "read.http", "{case}: {said}");
                assert_eq!(report["diagnostic"]["kind"], openbindings_openapi::KIND_32);
                assert_eq!(report["diagnostic"]["method"], "GET", "{case}: {said}");
                // GET is a safe method: a failed read changed nothing.
                assert_eq!(report["mayHaveTakenEffect"], false, "{case}: {said}");
                assert!(
                    report["hints"]
                        .as_array()
                        .is_some_and(|hints| !hints.is_empty()),
                    "{case}: {said}"
                );
            } else {
                assert_eq!(lines, ["2"], "{case}");
                let error = said.lines().find(|line| line.starts_with("error: "));
                assert!(
                    error.is_some_and(|line| line.ends_with(&format!(" ({code})"))),
                    "{case}: expected the code {code}: {said}"
                );
                assert!(
                    said.lines().any(|line| line.starts_with("hint: ")),
                    "{case}: {said}"
                );
            }
        }
    }
}

#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn proxy_routes_before_connecting_and_sends_the_native_user_agent() {
    let work = Work::new();
    let destination = Server::start(|_| (204, None));
    let proxy = Server::start(|_| (407, None));
    let remote = "http://service.invalid";
    write_call(&work, KIND_30, "3.0.4", remote, get(), "get");
    let address = proxy.origin.strip_prefix("http://").unwrap();
    let proxy_url = format!("http://user:pass@{address}");
    let failed = work
        .ob(INVOKE)
        .env("HTTP_PROXY", &proxy_url)
        .output()
        .unwrap();
    expect(&failed, 1);
    assert!(notes(&failed).contains("answered with status 407"));
    assert!(notes(&failed).contains("openbindings.openapi.status"));
    let got = proxy.request();
    assert_eq!(got.line, format!("GET {remote}/read HTTP/1.1"));
    let agent = concat!("ob/", env!("CARGO_PKG_VERSION"));
    assert_eq!(got.field("user-agent"), Some(agent));
    assert_eq!(got.field("accept-encoding"), Some("gzip, identity"));
    assert_eq!(got.field("proxy-authorization"), Some("Basic dXNlcjpwYXNz"));
    destination.empty();

    write_call(&work, KIND_30, "3.0.4", &destination.origin, get(), "get");
    let excepted = work
        .ob(INVOKE)
        .env("HTTP_PROXY", &proxy_url)
        .output()
        .unwrap();
    expect(&excepted, 0);
    let direct = destination.request();
    assert_eq!(direct.line, "GET /read HTTP/1.1");
    assert_eq!(direct.field("user-agent"), Some(agent));
    assert_eq!(direct.field("proxy-authorization"), None);
    proxy.empty();

    // A proxy that cannot be reached is named, and no base URL is offered:
    // the service's address was never the trouble.
    let closed = "127.0.0.1:9";
    write_call(&work, KIND_30, "3.0.4", remote, get(), "get");
    let unreached = work
        .ob(INVOKE)
        .env("HTTP_PROXY", format!("http://{closed}"))
        .output()
        .unwrap();
    expect(&unreached, 2);
    let said = notes(&unreached);
    assert!(
        said.contains(&format!(
            "the call was not sent to {remote} through the proxy {closed}: connection refused (ERR_EXECUTION_FAILED)"
        )),
        "{said}"
    );
    assert!(!said.contains("server.baseUrl"), "{said}");
    destination.empty();

    for invalid in ["socks5://127.0.0.1:3", "http://127.0.0.1:65536"] {
        let failed = work.ob(INVOKE).env("HTTP_PROXY", invalid).output().unwrap();
        expect(&failed, 3);
        // Once: the sentence names the destination, and no line repeats it.
        let said = notes(&failed);
        assert_eq!(said.matches("the call was not sent").count(), 1, "{said}");
        destination.empty();
        proxy.empty();
    }

    let https = remote.replacen("http:", "https:", 1);
    write_call(&work, KIND_31, "3.1.0", &https, get(), "get");
    let failed = work
        .ob(INVOKE)
        .env("HTTPS_PROXY", &proxy_url)
        .output()
        .unwrap();
    expect(&failed, 2);
    assert!(notes(&failed).contains("connection or TLS establishment failed"));
    let tunnel = proxy.request();
    assert_eq!(tunnel.line, "CONNECT service.invalid:443 HTTP/1.1");
    assert_eq!(tunnel.field("user-agent"), Some(agent));
    assert_eq!(
        tunnel.field("proxy-authorization"),
        Some("Basic dXNlcjpwYXNz")
    );
    destination.empty();
}

fn write_bearer_call(work: &Work, kind: &str, version: &str, origin: &str) {
    let mut description = api(version, origin, json!({"/read":{"get":get()}}));
    description["security"] = json!([{"token":[]}]);
    description["components"] =
        json!({"securitySchemes":{"token":{"type":"http","scheme":"bearer"}}});
    let doc = document(
        kind,
        json!({"document":description}),
        json!({"path":"/read","method":"get"}),
    );
    work.file("call.obi.json", doc.to_string());
    let context = json!({"security":["token"],"credentials":{(origin):{"token":"test-token"}}});
    work.file("context.json", context.to_string());
}

#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn loopback_bearer_calls_send_the_token_even_with_a_proxy_configured() {
    let work = Work::new();
    let server = Server::start(|r| match r.line.as_str() {
        "GET /read HTTP/1.1" => (307, Some("/final".into())),
        "GET /final HTTP/1.1" => (204, None),
        _ => (404, None),
    });
    let unreachable = "http://127.0.0.1:9";
    for (kind, version) in [(KIND_30, "3.0.4"), (KIND_31, "3.1.0")] {
        for origin in [
            &server.origin,
            &server.origin.replace("127.0.0.1", "localhost"),
        ] {
            write_bearer_call(&work, kind, version, origin);
            for proxied in [false, true] {
                let mut call = work.ob(INVOKE);
                call.args(["--context", "@context.json"]);
                if proxied {
                    call.env("HTTP_PROXY", unreachable)
                        .env("ALL_PROXY", unreachable);
                }
                expect(&call.output().unwrap(), 0);
                for path in ["/read", "/final"] {
                    let got = server.request();
                    assert_eq!(got.line, format!("GET {path} HTTP/1.1"));
                    assert_eq!(got.field("authorization"), Some("Bearer test-token"));
                }
            }
        }
    }
}

#[test]
fn a_bearer_call_over_plain_http_to_another_host_is_refused() {
    let work = Work::new();
    for (kind, version) in [(KIND_30, "3.0.4"), (KIND_31, "3.1.0")] {
        write_bearer_call(&work, kind, version, "http://service.invalid");
        let out = work.run(&[INVOKE, &["--context", "@context.json"]].concat(), 3);
        let message = notes(&out);
        assert!(
            message.contains("requires HTTPS or a direct loopback connection"),
            "{message}"
        );
    }
}

fn post() -> Value {
    let mut operation = get();
    operation["requestBody"] =
        json!({"required":true,"content":{"application/json":{"schema":{}}}});
    operation
}

#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn a_body_changing_origins_requires_terminal_consent_even_with_yes() {
    let work = Work::new();
    let other = Server::start(|_| (204, None));
    let target = format!("{}/next", other.origin);
    let first = Server::start(move |_| (307, Some(target.clone())));
    write_call(&work, KIND_31, "3.1.0", &first.origin, post(), "post");
    let args = [INVOKE, &["--input", r#"{"body":{"hello":1}}"#]].concat();
    let refused = work.run(&[&args[..], &["--yes"]].concat(), 1);
    assert!(notes(&refused).contains("needs confirmation at a terminal"));
    assert!(notes(&refused).contains(&format!(
        "the earlier request to {} received status 307. ob stopped the redirect to {}",
        first.origin, other.origin
    )));
    assert!(notes(&refused).contains("refresh the source"));
    assert!(notes(&refused).contains("set server.baseUrl to the new base URL in context"));
    let sent = first.request();
    assert_eq!(sent.line, "POST /read HTTP/1.1");
    assert_eq!(sent.body, br#"{"hello":1}"#);
    other.empty();

    #[cfg(unix)]
    {
        let refused = work.terminal(&args, &[("? [y/N] ", "")], 1);
        assert!(notes(&refused).contains("Resend its body to"));
        assert!(notes(&refused).contains("you declined to resend the request body"));
        assert_eq!(first.request().body, sent.body);
        other.empty();
        let agreed = work.terminal(&args, &[("? [y/N] ", "y")], 0);
        assert!(notes(&agreed).contains("was already sent"));
        assert_eq!(first.request().body, sent.body);
        let resent = other.request();
        assert_eq!(resent.line, "POST /next HTTP/1.1");
        assert_eq!(resent.body, sent.body);
        let silent = work.terminal(&[&args[..], &["--no-input"]].concat(), &[], 1);
        assert!(!notes(&silent).contains("Resend its body to"));
        assert_eq!(first.request().body, sent.body);
        other.empty();
    }

    // A 303 changes this POST to a GET and drops the body.
    let target = format!("{}/next", other.origin);
    let see_other = Server::start(move |_| (303, Some(target.clone())));
    write_call(&work, KIND_31, "3.1.0", &see_other.origin, post(), "post");
    work.run(&args, 0);
    assert_eq!(see_other.request().body, sent.body);
    let received = other.request();
    assert_eq!(received.line, "GET /next HTTP/1.1");
    assert!(received.body.is_empty());

    let same = Server::start(|request| {
        if request.line.starts_with("POST /read ") {
            (308, Some("/next".into()))
        } else {
            (204, None)
        }
    });
    write_call(&work, KIND_31, "3.1.0", &same.origin, post(), "post");
    work.run(&args, 0);
    assert_eq!(same.request().body, sent.body);
    assert_eq!(same.request().body, sent.body);
}

#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn only_a_first_connection_failure_says_nothing_was_sent() {
    let work = Work::new();
    let closed = "http://127.0.0.1:9";
    let good = Server::start(|_| (204, None));
    let redirected = format!("{closed}/next");
    let first = Server::start(move |_| (307, Some(redirected.clone())));
    for (origin, code) in [(closed, 2), (first.origin.as_str(), 1)] {
        let mut doc = document(
            KIND_31,
            json!({"document":api(
                "3.1.0", origin, json!({"/read":{"get":get()}}),
            )}),
            json!({"path":"/read","method":"get"}),
        );
        doc["sources"]["alternative"] = json!({"kind":KIND_31,"data":{"document":api(
            "3.1.0", &good.origin, json!({"/read":{"get":get()}})
        )}});
        doc["bindings"]["read.other"] = json!({
            "operation":"read","source":"alternative","data":{"path":"/read","method":"get"}
        });
        work.file("call.obi.json", doc.to_string());
        let result = work.run(&[INVOKE, &["--binding", "read.http"]].concat(), code);
        let said = notes(&result);
        if code == 2 {
            assert!(said.contains("connection refused"), "{said}");
        } else {
            assert!(
                said.contains("the destination refused the connection"),
                "{said}"
            );
            assert!(
                said.contains(&format!(
                    "the earlier request to {origin} received status 307"
                )),
                "{said}"
            );
        }
        assert_eq!(said.contains("the call was not sent"), code == 2);
        assert_eq!(notes(&result).contains("--binding read.other"), code == 2);
    }
    assert_eq!(first.request().line, "GET /read HTTP/1.1");
    good.empty();
}

#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn reauthentication_uses_the_real_query_and_header_challenge_and_hides_both_values() {
    let work = Work::new();
    let server = Server::start(|request| {
        let works = (request.line.contains("key=new-query")
            && request.field("x-key") == Some("new-header"))
            || (request.line.contains("key=old-query")
                && request.field("x-key") == Some("old-header")
                && request.field("x-anonymous-case") == Some("yes"));
        (if works { 204 } else { 401 }, None)
    });
    let mut operation = get();
    operation["security"] = json!([{"headerKey":[],"queryKey":[]},{}]);
    operation["parameters"] =
        json!([{"name":"X-Anonymous-Case","in":"header","schema":{"type":"string"}}]);
    let mut description = api("3.1.0", &server.origin, json!({"/read":{"get":operation}}));
    description["components"] = json!({"securitySchemes":{
        "queryKey":{"type":"apiKey","in":"query","name":"key"},
        "headerKey":{"type":"apiKey","in":"header","name":"X-Key"}
    }});
    let doc = document(
        KIND_31,
        json!({"document":description}),
        json!({"path":"/read","method":"get"}),
    );
    work.file("call.obi.json", doc.to_string());
    let held = json!({"credentials":{(server.origin.clone()):{"headerKey":"old-header","queryKey":"old-query"}}});
    work.file("held.json", held.to_string());
    work.run(&["context", "set", "call.obi.json", "api", "@held.json"], 0);
    let refreshed = work.terminal(
        INVOKE,
        &[
            ("not echoed):", "new-header"),
            ("not echoed):", "new-query"),
            ("[Y/n] ", "n"),
        ],
        0,
    );
    assert!(
        notes(&refreshed)
            .contains("rejected the credentials for headerKey and queryKey, answering 401"),
        "{}",
        notes(&refreshed)
    );
    for secret in ["old-header", "old-query", "new-header", "new-query"] {
        assert!(!notes(&refreshed).contains(secret));
    }
    // The 204 has no content, so nothing is there for a secret to be in.
    assert_eq!(String::from_utf8_lossy(&refreshed.stdout), "");
    for (query, header) in [("old-query", "old-header"), ("new-query", "new-header")] {
        let request = server.request();
        assert!(
            request.line.contains(&format!("key={query}")),
            "{request:?}"
        );
        assert_eq!(request.field("x-key"), Some(header));
    }
    server.empty();

    let mut anonymous = held;
    anonymous["security"] = json!([]);
    work.file("anonymous.json", anonymous.to_string());
    let input = [
        "--no-input",
        "--input",
        r#"{"header":{"X-Anonymous-Case":"yes"}}"#,
    ];
    let explicit = work.run(
        &[INVOKE, &["--context", "@anonymous.json"], &input].concat(),
        3,
    );
    let words = notes(&explicit);
    for expected in [
        "CONTEXT_REQUIRED",
        "refused the anonymous request with status 401",
        "correct the object in anonymous.json",
        r#"set security to ["headerKey","queryKey"]"#,
    ] {
        assert!(words.contains(expected), "{words}");
    }
    let request = server.request();
    assert_eq!(request.line, "GET /read HTTP/1.1");
    assert_eq!(request.field("x-key"), None);
    server.empty();
    work.run(
        &["context", "set", "call.obi.json", "api", "@anonymous.json"],
        0,
    );
    // Stored for every operation, it stands as well: ob holds keys that would
    // work, and does not send them.
    let result = work.run(&[INVOKE, &input].concat(), 3);
    let words = notes(&result);
    assert!(
        words.contains("refused the anonymous request with status 401")
            && !words.contains("rejected the credentials"),
        "{words}"
    );
    let request = server.request();
    assert_eq!(request.line, "GET /read HTTP/1.1");
    assert_eq!(request.field("x-key"), None);
    server.empty();
}

#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn an_actual_base_url_challenge_replaces_the_held_server_whole() {
    let work = Work::new();
    let server = Server::start(|_| (204, None));
    write_call(&work, KIND_31, "3.1.0", "/relative", get(), "get");
    work.file(
        "old.json",
        r#"{"server":{"url":"https://old.test/","variables":{}}}"#,
    );
    // The old URL no longer appears in this source's server list.
    work.run(&["context", "set", "call.obi.json", "api", "@old.json"], 0);
    let no_terminal = work.run(&[INVOKE, &["--preflight"]].concat(), 3);
    let prediction: Value = serde_json::from_slice(&no_terminal.stdout)
        .unwrap_or_else(|e| panic!("{e}: {}", notes(&no_terminal)));
    let schema = &prediction["challenge"]["schema"]["properties"]["server"];
    assert_eq!(schema["additionalProperties"], false);
    let answer = work.terminal(INVOKE, &[("baseUrl): ", &server.origin), ("> ", "1")], 0);
    assert!(notes(&answer).contains("stored context for call.obi.json api"));
    work.run(INVOKE, 0);
    for _ in 0..2 {
        assert_eq!(server.request().line, "GET /read HTTP/1.1");
    }
}

// ---- ob source add --from, --pull and --keep-context

/// A description in YAML: one operation, at `server`, under `version`.
fn tasks_yaml(version: &str, server: Option<&str>) -> String {
    let servers = server.map_or_else(String::new, |url| format!("servers:\n  - url: {url}\n"));
    format!(
        "openapi: {version}\ninfo:\n  title: Tasks\n  version: '1'\n{servers}paths:\n  /tasks:\n    get:\n      operationId: listTasks\n      responses:\n        '200':\n          description: The tasks\n"
    )
}

/// The JSON value of [`tasks_yaml`]'s description.
fn tasks_value(version: &str, server: Option<&str>) -> Value {
    let mut value = json!({
        "openapi": version,
        "info": {"title": "Tasks", "version": "1"},
        "paths": {"/tasks": {"get": {
            "operationId": "listTasks",
            "responses": {"200": {"description": "The tasks"}}
        }}}
    });
    if let Some(url) = server {
        value["servers"] = json!([{"url": url}]);
    }
    value
}

fn add_from(doc: &str, key: &str, from: &str) -> Vec<String> {
    ["source", "add", doc, key, "--from", from]
        .map(str::to_owned)
        .to_vec()
}

fn written(work: &Work, name: &str) -> Value {
    serde_json::from_str(&work.read(name)).unwrap()
}

#[test]
fn refreshed_source_content_keywords_survive_every_pull_mode() {
    for (version, entry, pointer) in [
        (
            "3.1.0",
            "schemas/Image",
            "/schemas/Image/properties/data/contentMediaType",
        ),
        (
            "3.0.3",
            "bindings/upload.api",
            "/operations/upload/input/properties/payload/properties/data/contentEncoding",
        ),
    ] {
        let work = Work::new();
        let description = |new| {
            let mut source = api(version, "http://127.0.0.1:19969", json!({}));
            let mut upload =
                json!({"operationId":"upload","responses":{"204":{"description":"Stored"}}});
            let field = if version == "3.1.0" {
                json!({"type":"string","contentMediaType":if new {"image/jpeg"} else {"image/png"}})
            } else if new {
                json!({"type":"string"})
            } else {
                json!({"type":"string","format":"binary"})
            };
            let schema = json!({"type":"object","properties":{"data":field}});
            let (media, schema) = if version == "3.1.0" {
                source["components"]["schemas"]["Image"] = schema;
                (
                    "application/json",
                    json!({"$ref":"#/components/schemas/Image"}),
                )
            } else {
                ("multipart/form-data", schema)
            };
            upload["requestBody"] = json!({"required":true,"content":{(media):{"schema":schema}}});
            source["paths"]["/up"]["post"] = upload;
            source
        };
        let doc = "call.obi.json";
        work.run(&["init", doc, "--name", "Images"], 0);
        let add = ["source", "add", doc, "api", "--from", "api.json"];
        work.file("api.json", description(false).to_string());
        work.run(&[&add[..], &["--pull"]].concat(), 0);
        let original = work.read(doc);
        let old: Value = serde_json::from_str(&original).unwrap();
        assert!(old.pointer(pointer).is_some(), "{old}");
        work.file("api.json", description(true).to_string());
        work.run(&[&add[..], &["--replace", "--pull"]].concat(), 0);
        work.file(doc, &original);
        work.run(&[&add[..], &["--replace"]].concat(), 0);
        let replaced = work.read(doc);
        let pull = ["source", "pull", doc, "api"];
        work.run(&[&pull[..], &["--check"]].concat(), 1);
        work.run(&pull, 0);
        work.run(&[&pull[..], &["--check"]].concat(), 1);
        assert_eq!(
            written(&work, doc),
            serde_json::from_str::<Value>(&replaced).unwrap()
        );
        work.run(&[&pull[..], &[&format!("--apply={entry}")]].concat(), 0);
        work.run(&[&pull[..], &["--check"]].concat(), 0);
        work.file(doc, &replaced);
        work.run(&[&pull[..], &["--apply"]].concat(), 0);
        work.run(&[&pull[..], &["--check"]].concat(), 0);
        let applied: Value = serde_json::from_str(&work.read(doc)).unwrap();
        assert_eq!(
            applied.pointer(pointer).and_then(Value::as_str),
            (version == "3.1.0").then_some("image/jpeg")
        );
    }
}

#[test]
fn applying_a_binding_reports_its_new_choices_and_retires_its_old_media_refusal() {
    let work = Work::new();
    let doc = "call.obi.json";
    work.run(&["init", doc], 0);
    let add = ["source", "add", doc, "api", "--from", "api.json"];
    let pull = ["source", "pull", doc, "api"];
    for media in ["application/json", "text/plain"] {
        let mut read = get();
        read["responses"] =
            json!({"200":{"description":"OK","content":{(media):{"schema":{"type":"string"}}}}});
        if media == "text/plain" {
            read["security"] = json!([{"key":[]}]);
            read["parameters"] = json!([{"name":"key","in":"query","schema":{"type":"string"}}]);
        }
        let mut source = api(
            "3.1.0",
            "http://127.0.0.1:19969",
            json!({"/read":{"get":read}}),
        );
        source["components"]["securitySchemes"] =
            json!({"key":{"type":"apiKey","name":"key","in":"query"}});
        work.file("api.json", source.to_string());
        if media == "application/json" {
            work.run(&[&add[..], &["--pull"]].concat(), 0);
            let mut obi: Value = serde_json::from_str(&work.read(doc)).unwrap();
            obi["bindings"]["read.api"]["data"]["responseMedia"] = json!("application/json");
            work.file(doc, obi.to_string());
        } else {
            work.run(&[&add[..], &["--replace"]].concat(), 0);
        }
    }
    let check = work.run(&[&pull[..], &["--check"]].concat(), 1);
    let check = String::from_utf8(check.stdout).unwrap();
    assert!(
        check.contains("openbindings.openapi.response-media-unmatched")
            && check.contains("openbindings.openapi.parameter-credential"),
        "{check}"
    );
    let apply = work.run(&[&pull[..], &["--apply=bindings/read.api"]].concat(), 0);
    let apply = notes(&apply);
    assert!(
        apply.contains("openbindings.openapi.parameter-credential")
            && !apply.contains("openbindings.openapi.response-media-unmatched"),
        "{apply}"
    );
}

/// A member map may use a part of the input. The one check of kind data says
/// so, for the author, and nothing fails or passes the binding over for it.
#[test]
fn a_declared_input_member_a_binding_does_not_use_is_only_pointed_out() {
    let work = Work::new();
    let mut doc = document(
        KIND_31,
        json!({"document":api("3.1.0", "http://127.0.0.1:19950", json!({"/read":{"get":get()}}))}),
        json!({"path":"/read", "method":"get", "input":{}}),
    );
    doc["operations"]["read"]["input"] = json!({
        "$id":"urn:test:coverage",
        "allOf":[{"$ref":"#/$defs/parts"}],
        "$defs":{"parts":{"anyOf":[{"$ref":"#"},{"oneOf":[false,{"required":["filter","limit","page","sort","token"]}]}]}}
    });
    let before = doc.to_string();
    let name = "call.obi.json";
    work.file(name, &before);

    let note = r#"the operation declares input members "filter", "limit", "page" and 2 more, and this binding does not use them. That can be intended"#;
    let checked = work.run(&["validate", name, "--kinds"], 0);
    assert!(notes(&checked).contains(note), "{}", notes(&checked));
    assert!(notes(&checked).contains("(at /bindings/read.http/data/input)"));
    let report = work.run(&["validate", name, "--kinds", "-F", "json"], 0);
    let report: Value = serde_json::from_slice(&report.stdout).unwrap();
    let data = report["documents"][0]["kinds"].as_array().unwrap();
    let binding = data.iter().find(|row| row["part"] == "binding").unwrap();
    assert_eq!(binding["outcome"], "satisfies", "{report}");
    assert_eq!(binding["warnings"][0]["message"], note, "{report}");

    let quiet = |args: &[&str]| {
        let result = work.ob(args).output().unwrap();
        let words = format!(
            "{}{}",
            String::from_utf8_lossy(&result.stdout),
            notes(&result)
        );
        assert!(
            !words.contains("does not use") && !words.contains("unusable"),
            "{args:?}: {words}"
        );
        (result.status.code(), words)
    };
    assert_eq!(quiet(&["validate", name]).0, Some(0));
    for mode in ["--check", "--dry-run"] {
        let (_, words) = quiet(&["source", "pull", name, "api", mode, "-F", "json"]);
        assert!(!words.contains("bindingProblem"), "{mode}: {words}");
    }
    let (_, words) = quiet(&["invoke", name, "read", "--no-input", "--preflight"]);
    assert!(!words.contains("ERR_BINDING_NOT_FOUND"), "{words}");
    assert_eq!(work.read(name), before);
}

#[test]
fn an_input_schema_too_large_or_unreadable_to_compare_says_nothing() {
    let work = Work::new();
    let mut doc = document(
        KIND_31,
        json!({"document":api("3.1.0", "http://127.0.0.1:19950", json!({"/read":{"get":get()}}))}),
        json!({"path":"/read", "method":"get", "input":{}}),
    );
    let names: Vec<_> = (0..1_000_001).map(|index| format!("m{index}")).collect();
    for input in [
        json!({"allOf":[{"required":names}]}),
        json!({"$ref":"https://schemas.example/absent"}),
    ] {
        doc["operations"]["read"]["input"] = input;
        work.file("call.obi.json", doc.to_string());
        let checked = work.run(&["validate", "call.obi.json", "--kinds"], 0);
        let words = notes(&checked);
        assert!(
            !words.contains("input map") && !words.contains("does not use"),
            "{words}"
        );
    }
}

/// A map takes its own part of an object and leaves the rest. Only an input
/// that is no object has nothing for it to take.
#[test]
fn a_member_map_leaves_extra_input_that_the_operation_accepts() {
    let work = Work::new();
    let mut doc = document(
        KIND_31,
        json!({"document":api("3.1.0", "http://127.0.0.1:19950", json!({"/read":{"get":get()}}))}),
        json!({"path":"/read", "method":"get", "input":{}}),
    );
    doc["operations"]["read"]["input"] = json!({"type":"object"});
    work.file("call.obi.json", doc.to_string());
    let preflight = [INVOKE, &["--preflight"]].concat();
    let extra = &["--input", r#"{"extra":12}"#][..];
    let warning = "warning: binding read.http does not use the input member";
    let run = work.run(&[&preflight[..], extra].concat(), 0);
    assert_eq!(notes(&run), format!("{warning} \"extra\"\n"));
    // One that the operation declares is no misspelling of another.
    doc["bindings"]["read.http"]["data"]["input"] = json!({"query":{"maxPrice":"maxPrice"}});
    doc["sources"]["api"]["data"]["document"]["paths"]["/read"]["get"]["parameters"] =
        json!([{"in":"query","name":"maxPrice","schema":{"type":"string"}}]);
    for (properties, meant) in [
        (json!({}), " (did you mean \"maxPrice\"?)"),
        (json!({"maxprice":{}}), ""),
    ] {
        doc["operations"]["read"]["input"]["properties"] = properties;
        work.file("call.obi.json", doc.to_string());
        let near = ["--input", r#"{"maxprice":"1"}"#];
        let run = work.run(&[&preflight[..], &near].concat(), 0);
        assert_eq!(notes(&run), format!("{warning} \"maxprice\"{meant}\n"));
    }
    // Nothing is said of a body that takes the rest, or of an expression.
    for input in [json!({"body":"*"}), json!("{}")] {
        doc["bindings"]["read.http"]["data"]["input"] = input;
        work.file("call.obi.json", doc.to_string());
        let run = work.ob(&[&preflight[..], extra].concat()).output().unwrap();
        assert!(!notes(&run).contains("does not use"), "{}", notes(&run));
    }
    // The optional member read requires an object even when the member is absent.
    doc["bindings"]["read.http"]["data"]["input"] = json!({"query":{"maxPrice":"maxPrice"}});
    work.file("call.obi.json", doc.to_string());
    let refused = work.run(&[INVOKE, &["--input", "12"]].concat(), 3);
    for fragment in ["input-not-object", "OA31-044"] {
        assert!(notes(&refused).contains(fragment), "{}", notes(&refused));
    }
}

#[test]
fn forbidden_ordinary_headers_explain_the_openapi_rule() {
    let work = Work::new();
    let headers = ["Accept", "Content-Type", "Authorization"];
    let mut read = get();
    read["parameters"] =
        json!(headers.map(|name| json!({"in":"header","name":name,"schema":{"type":"string"}})));
    let mut doc = document(
        KIND_31,
        json!({"document":api("3.1.0", "http://127.0.0.1:19950", json!({"/read":{"get":read}}))}),
        json!({"path":"/read", "method":"get"}),
    );
    for schema in [
        json!({"type":"object","additionalProperties":false}),
        json!({"type":"object"}),
    ] {
        doc["operations"]["read"]["input"] = schema;
        // Without a map, the input names each parameter and its place.
        let binding = &mut doc["bindings"]["read.http"]["data"];
        binding.as_object_mut().unwrap().remove("input");
        work.file("call.obi.json", doc.to_string());
        for name in headers {
            let value = json!({"header":{(name):"caller-value"}}).to_string();
            let refused = work.run(&[INVOKE, &["--input", &value]].concat(), 3);
            for fragment in [name, "OpenAPI ignores", "OA31-032"] {
                assert!(notes(&refused).contains(fragment), "{}", notes(&refused));
            }
        }
        // A map that does not use a member of that name sends no such header.
        doc["bindings"]["read.http"]["data"]["input"] = json!({});
        work.file("call.obi.json", doc.to_string());
        for name in headers {
            let value = json!({(name):"caller-value"}).to_string();
            work.run(&[INVOKE, &["--input", &value, "--preflight"]].concat(), 0);
        }
        // A map that does use it is refused before any input.
        doc["bindings"]["read.http"]["data"]["input"] = json!({"header":{"Accept":"Accept"}});
        work.file("call.obi.json", doc.to_string());
        let refused = work.run(&[INVOKE, &["--input", r#"{"Accept":"x"}"#]].concat(), 2);
        for fragment in ["Accept", "OpenAPI ignores", "OA31-032"] {
            assert!(notes(&refused).contains(fragment), "{}", notes(&refused));
        }
    }
}

#[test]
fn a_legacy_observation_cannot_hide_a_missing_target() {
    let work = Work::new();
    let mut read = get();
    read["parameters"] =
        json!([{"in":"path","name":"id","required":true,"schema":{"type":"string"}}]);
    let mut doc = document(
        KIND_31,
        json!({"document":api("3.1.0", "http://127.0.0.1", json!({"/items/{id}":{"get":read}}))}),
        json!({"path":"/items/{itemId}", "method":"get", "input":{}}),
    );
    // The observation recorded by the previous CLI for this unassessed row.
    doc["sources"]["api"]["x-ob-pull"]["kept"]["read.http"] = json!(
        "observation:sha256:cae2bb7ba2189a5312e782acf1b4f8219e8276c67eeb08fc7b500d2bb8ec3ad1"
    );
    let before = doc.to_string();
    work.file("doc.obi", &before);
    let pull = |more: &[&str], code| {
        work.run(
            &[&["source", "pull", "doc.obi", "api"][..], more].concat(),
            code,
        )
    };
    let check = pull(&["--check"], 1);
    let stdout = std::str::from_utf8(&check.stdout).unwrap();
    assert!(
        stdout.contains("unassessed") && stdout.contains("target-absent"),
        "{stdout}"
    );
    assert!(!stdout.contains("kept, not assessed"), "{stdout}");
    assert!(!notes(&check).contains("--keep"), "{}", notes(&check));
    let report: Value =
        serde_json::from_slice(&pull(&["--check", "-F", "json"], 1).stdout).unwrap();
    assert_eq!(
        report["sources"][0]["report"]["existing"][0]["reasonCode"],
        "openbindings.openapi.binding-repair-unavailable"
    );
    assert_eq!(
        report["sources"][0]["missingTargets"][0]["entry"],
        "bindings/read.http"
    );
    assert!(report["sources"][0].get("kept").is_none());
    let removed = pull(&["--keep=bindings/read.http"], 2);
    assert!(notes(&removed).contains("takes no --keep option"));
    // The row has no proposal, so a plain --apply has nothing to write and
    // nothing the record could protect: it reports the row and leaves it.
    let applied = pull(&["--apply"], 0);
    let said = notes(&applied);
    for part in [
        "unassessed",
        "bindings/read.http",
        "openbindings.openapi.target-absent",
        "no change; 1 unassessed entry left as it was",
    ] {
        assert!(said.contains(part), "{part}: {said}");
    }
    assert!(!said.contains("legacy x-ob-pull"), "{said}");
    assert_eq!(work.read("doc.obi"), before);

    // With no replacement target at all, the binding is unmatched.
    doc["sources"]["api"]["data"]["document"]["paths"] = json!({});
    work.file("doc.obi", doc.to_string());
    assert!(String::from_utf8_lossy(&pull(&["--check"], 1).stdout).contains("unmatched"));
    // The pull's missing-target reason still counts when the binding check
    // stops earlier because it cannot evaluate an expression.
    doc["bindings"]["read.http"]["data"]["input"] = json!("$");
    work.file("doc.obi", doc.to_string());
    let check = pull(&["--check"], 1);
    assert!(String::from_utf8_lossy(&check.stdout).contains("openbindings.openapi.target-absent"));
    assert_eq!(written(&work, "doc.obi"), doc);
}

#[test]
fn applying_with_no_safe_repair_keeps_the_authors_map_and_check_still_fails() {
    let work = Work::new();
    let mut read = get();
    read["parameters"] = json!([
        {"in":"query","name":"shelf","schema":{"type":"integer"}}
    ]);
    let mut doc = document(
        KIND_31,
        json!({"document":api("3.1.0", "http://127.0.0.1", json!({"/read":{"get":read}}))}),
        json!({"path":"/read", "method":"get", "input":{"query":{"native":"tray"}}}),
    );
    doc["operations"]["read"]["input"] =
        json!({"type":"object","properties":{"tray":{"type":"integer"}}});
    let before = doc.to_string();
    work.file("doc.obi", &before);
    let pull = |mode, code| work.run(&["source", "pull", "doc.obi", "api", mode], code);
    for mode in ["--check", "--apply", "--check"] {
        let check = mode == "--check";
        let result = pull(mode, if check { 1 } else { 0 });
        let report = if check {
            &result.stdout
        } else {
            &result.stderr
        };
        let text = std::str::from_utf8(report).unwrap();
        assert!(
            text.contains("unusable") && text.contains("bindings/read.http"),
            "{text}"
        );
        assert!(
            text.contains("openbindings.openapi.binding-repair-unavailable"),
            "{text}"
        );
        assert_eq!(work.read("doc.obi"), before);
    }
}

#[test]
fn operation_and_schema_collisions_hint_at_prefix_in_both_modes() {
    let work = Work::new();
    let origin = "http://127.0.0.1";
    for schema_collision in [false, true] {
        let mut description = api("3.1.0", origin, json!({"/read":{"get":get()}}));
        let mut doc = json!({"openbindings":"0.2.0","operations":{}});
        if schema_collision {
            description["components"]["schemas"]["Record"] = json!({"type":"integer"});
            description["paths"]["/read"]["get"]["responses"] = json!({
                "200":{"description":"OK","content":{"application/json":{"schema":{"$ref":"#/components/schemas/Record"}}}}
            });
            doc["schemas"]["Record"] = json!({"type":"string"});
        } else {
            doc["operations"]["read"]["output"] = json!({"type":"string"});
        }
        doc["sources"]["api"] = json!({"kind":KIND_31,"data":{"document":description}});
        work.file("doc.obi", doc.to_string());
        for (flags, is_check) in [(&[][..], false), (&["--check"][..], true)] {
            let output = work.run(
                &[&["source", "pull", "doc.obi", "api"][..], flags].concat(),
                0,
            );
            let text = if is_check {
                std::str::from_utf8(&output.stdout).unwrap()
            } else {
                notes(&output)
            };
            assert!(
                text.lines()
                    .any(|line| line.trim_start().starts_with("conflict ")
                        && (!schema_collision || line.contains("schemas/Record"))),
                "{text}"
            );
            assert!(
                notes(&output).contains("ob source pull doc.obi api --prefix '<prefix>'"),
                "{}",
                notes(&output)
            );
        }
    }
}

#[test]
fn prune_keeps_the_binding_of_an_operation_the_pull_could_not_read() {
    let malformed = json!({"servers":[{"description":"no URL"}]});
    let host = json!({"servers":[{"url":"https://bad host.invalid"}]});
    let mixed = json!({"requestBody":{"required":true, "content":{"multipart/mixed":{}}}});
    let digest = json!({"security":[{"digest":[]}]});
    let login = json!({"security":[{"basic":[]}]});
    let host_header = json!({"parameters":[{"name":"Host", "in":"header", "required":true, "schema":{"type":"string"}}]});
    for (kind, version) in [(KIND_30, "3.0.4"), (KIND_31, "3.1.1")] {
        for (id, method, fault, status, kept) in [
            // The author may have renamed the operation, so its name rules nothing out.
            ("other", "post", &malformed, "invalid", true),
            ("read", "post", &malformed, "invalid", true),
            // This server is excluded by a rule, but only because its URL is broken.
            ("other", "post", &host, "excluded", true),
            // The pull read these. They are declared as they should be, and the kind
            // cannot call them.
            ("read", "post", &mixed, "excluded", false),
            ("read", "post", &digest, "excluded", false),
            ("read", "post", &host_header, "excluded", false),
            ("read", "trace", &login, "excluded", false),
        ] {
            let work = Work::new();
            let mut moved = json!({"operationId":id, "responses":{"204":{"description":"Done"}}});
            for (field, value) in fault.as_object().unwrap() {
                moved[field] = value.clone();
            }
            let mut description = api(version, "https://api.test", json!({"/new":{method:moved}}));
            description["components"] = json!({"securitySchemes":{
                "basic":{"type":"http", "scheme":"basic"}, "digest":{"type":"http", "scheme":"digest"}}});
            let before = document(
                kind,
                json!({"document":description}),
                json!({"path":"/old", "method":"get", "input":{}}),
            );
            work.file("doc.obi", before.to_string());
            let check = work.run(&["source", "pull", "doc.obi", "--check", "-F", "json"], 1);
            let report: Value = serde_json::from_slice(&check.stdout).unwrap();
            let report = &report["sources"][0]["report"];
            assert_eq!(report["existing"][0]["status"], "unmatched", "{report}");
            assert_eq!(report["omitted"][0]["status"], status, "{report}");
            assert_eq!(notes(&check).contains("--dry-run --prune previews"), !kept);
            let prune = work.run(
                &["source", "pull", "doc.obi", "--prune"],
                if kept { 3 } else { 0 },
            );
            let mut after = before;
            if kept {
                assert_eq!(work.read("doc.obi"), after.to_string());
                let said = notes(&prune);
                assert!(
                    said.contains(&format!("\n  {status} operations/{id}")),
                    "{said}"
                );
                assert!(said.contains("/paths/~1new/post"), "{said}");
                assert!(
                    said.contains("\nhint: correct the OpenAPI description at /paths/~1new/post"),
                    "{said}"
                );
            } else {
                after["bindings"] = json!({});
                assert_eq!(written(&work, "doc.obi"), after, "{id} {status}");
                // Nothing in the description is wrong.
                let said = notes(&prune);
                assert!(
                    said.contains(&format!("api: {status} operations/{id} under ")),
                    "{said}"
                );
                assert!(
                    !said.contains("orrect the description")
                        && !said.contains("orrect the OpenAPI description"),
                    "{said}"
                );
            }
        }
    }
}

/// The author's name for one operation can be the publisher's name for another, so an omission
/// that shares a name with a bound operation can still be what a lost binding moved to.
#[test]
fn prune_keeps_the_binding_of_a_moved_operation_whose_name_another_one_has() {
    let get = |id: &str| {
        json!({"get":{"operationId":id, "responses":{"204":{"description":"Done"}},
        "parameters":[{"name":"id", "in":"path", "required":true, "schema":{"type":"string"}}]}})
    };
    let binding = |operation: &str, path: &str| {
        json!({"operation":operation, "source":"api",
        "data":{"path":path, "method":"get", "input":{"path":{"id":"id"}}}})
    };
    for (kind, version) in [(KIND_30, "3.0.4"), (KIND_31, "3.1.1")] {
        let mut moved = get("getUser");
        moved["get"]["servers"] = json!([{"description":"no URL"}]);
        let description = api(
            version,
            "https://api.test",
            json!({"/v2/users/{id}":get("getUserV2"), "/legacy/users/{id}":moved}),
        );
        let doc = json!({
            "openbindings":"0.2.0",
            "operations":{"getUser":{}, "getUserLegacy":{}},
            "sources":{"api":{"kind":kind, "data":{"document":description}}},
            "bindings":{
                "current":binding("getUser", "/v2/users/{id}"),
                "legacy":binding("getUserLegacy", "/users/{id}")
            }
        });
        let work = Work::new();
        work.file("doc.obi", doc.to_string());
        let check = work.run(&["source", "pull", "doc.obi", "--dry-run", "-F", "json"], 0);
        let report: Value = serde_json::from_slice(&check.stdout).unwrap();
        let report = &report["sources"][0]["report"];
        assert_eq!(report["existing"][1]["binding"], "legacy", "{report}");
        assert_eq!(report["existing"][1]["status"], "unmatched", "{report}");
        assert_ne!(report["existing"][0]["status"], "unmatched", "{report}");
        assert_eq!(
            report["omitted"][0]["existing"], "operations/getUser",
            "{report}"
        );
        let prune = work.run(&["source", "pull", "doc.obi", "--prune"], 3);
        assert_eq!(work.read("doc.obi"), doc.to_string());
        let said = notes(&prune);
        assert!(said.contains("\n  invalid operations/getUser"), "{said}");
    }
}

/// A Swagger 2.0 document whose `readPot` is at `path`, and the author's binding of it
/// under their own operation name.
fn renamed_pot(base_path: &str, path: &str) -> Value {
    let get =
        |id: &str| json!({"get":{"operationId":id, "responses":{"204":{"description":"Done"}}}});
    let mut paths = json!({"/health":get("health")});
    if !path.is_empty() {
        paths[path] = get("readPot");
    }
    let api = json!({"swagger":"2.0", "info":{"title":"Pots", "version":"1"},
        "host":"pots.example.test", "schemes":["https"], "basePath":base_path, "paths":paths});
    let mut doc = document(
        KIND_20,
        json!({"document":api}),
        json!({"path":"/pots", "method":"get", "input":{}}),
    );
    let binding = doc["bindings"].as_object_mut().unwrap().remove("read.http");
    let source = binding.as_ref().unwrap()["source"]
        .as_str()
        .unwrap()
        .to_owned();
    doc["bindings"][format!("readPot.{source}")] = binding.unwrap();
    doc
}

#[test]
fn prune_keeps_a_moved_and_renamed_operation_under_an_unusable_base_path() {
    for (base_path, path, code) in [
        ("{{Sub}}/api", "/shelf/pots", 3),
        ("api", "/shelf/pots", 3),
        // Nothing shows that the operation is gone while the others cannot be used.
        ("{{Sub}}/api", "", 3),
        // A finished description that no longer has the operation.
        ("/api", "", 0),
    ] {
        let work = Work::new();
        let before = renamed_pot(base_path, path);
        work.file("doc.obi", before.to_string());
        let check = work.run(&["source", "pull", "doc.obi", "--dry-run", "-F", "json"], 0);
        let report: Value = serde_json::from_slice(&check.stdout).unwrap();
        let entry = &report["sources"][0]["report"]["existing"][0];
        assert_eq!(entry["status"], "unmatched", "{report}");
        assert_eq!(
            notes(&check).contains("--dry-run --prune previews"),
            code == 0
        );
        let prune = work.run(&["source", "pull", "doc.obi", "--prune"], code);
        let mut after = before;
        if code == 0 {
            after["bindings"] = json!({});
            assert_eq!(written(&work, "doc.obi"), after);
            continue;
        }
        assert_eq!(work.read("doc.obi"), after.to_string());
        let said = notes(&prune);
        assert!(said.contains("operations/health"), "{said}");
        // Correcting the description shows where the operation went, and nothing was lost.
        if !path.is_empty() {
            after["sources"]["api"]["data"]["document"]["basePath"] = json!("/api");
            work.file("doc.obi", after.to_string());
            work.run(
                &["source", "pull", "doc.obi", "--apply=bindings/readPot.api"],
                0,
            );
            let saved = written(&work, "doc.obi");
            let binding = &saved["bindings"]["readPot.api"];
            assert_eq!(binding["data"]["path"], path, "{saved}");
            assert_eq!(binding["operation"], "read");
        }
    }
}

#[test]
fn an_occupied_generated_binding_key_has_a_remedy_even_when_prune_refuses() {
    let work = Work::new();
    // Springdoc renumbered /pets to list_2 and gave the old key to /vets.
    let mut pets = get();
    pets["operationId"] = json!("list_2");
    let mut vets = get();
    vets["operationId"] = json!("list_1");
    let mut doc = document(
        KIND_31,
        json!({"document":api("3.1.0", "http://127.0.0.1", json!({"/pets":{"get":pets}, "/vets":{"get":vets}}))}),
        json!({"path":"/pets", "method":"get", "input":{}}),
    );
    doc["bindings"]["list_1.api"] = doc["bindings"]
        .as_object_mut()
        .unwrap()
        .remove("read.http")
        .unwrap();
    work.file("doc.obi", doc.to_string());
    for (flags, code) in [(&[][..], 0), (&["--check"][..], 1), (&["--prune"][..], 3)] {
        let out = work.run(
            &[&["source", "pull", "doc.obi", "api"][..], flags].concat(),
            code,
        );
        assert!(
            notes(&out).contains(
                "rename bindings/list_1.api in your editor and pull again, or use --prefix"
            ),
            "{}",
            notes(&out)
        );
    }
    work.run(
        &["source", "pull", "doc.obi", "api", "--prefix", "vets_"],
        0,
    );
    let saved = written(&work, "doc.obi");
    assert_eq!(saved["bindings"]["list_1.api"]["data"]["path"], "/pets");
    assert_eq!(
        saved["bindings"]["vets_list_1.api"]["data"]["path"],
        "/vets"
    );
}

#[test]
fn wildcard_request_and_response_conventions_count_independently_and_preserve_the_choice() {
    let work = Work::new();
    work.run(&["init", "doc.obi"], 0);
    let request = "openbindings.openapi.wildcard-request-json";
    let response = "openbindings.openapi.wildcard-response-json";
    let path = |id: &str, consumes: &str| {
        json!({"post":{
            "operationId":id,
            "requestBody":{"required":true,"content":{(consumes):{"schema":{"type":"object"}}}},
            "responses":{"200":{"description":"result","content":{"*/*":{"schema":{"type":"object"}}}}}
        }})
    };
    let paths = json!({
        "/a":path("a","*/*"), "/b":path("b","application/*"), "/c":path("c","application/json")
    });
    work.file(
        "api.json",
        api("3.1.2", "https://api.example", paths).to_string(),
    );
    let add = work.run(
        &[
            "source", "add", "doc.obi", "api", "--from", "api.json", "--pull",
        ],
        0,
    );
    assert!(notes(&add).contains(request), "{}", notes(&add));
    let doc = written(&work, "doc.obi");
    for id in ["a.api", "b.api"] {
        assert!(doc["bindings"][id]["data"].get("media").is_none());
    }
    let args = ["source", "pull", "doc.obi", "--check"];
    let text = String::from_utf8(work.run(&args, 0).stdout).unwrap();
    for range in ["*/*", "application/*"] {
        assert!(text.contains(range), "{text}");
    }
    for (code, count) in [(request, 2), (response, 3)] {
        assert_eq!(text.matches(code).count(), 1, "{text}");
        assert!(
            text.contains(&format!("{count} bindings ({code})")),
            "{text}"
        );
    }
    let result = work.run(&[&args[..], &["-Fjson"]].concat(), 0);
    let report: Value = serde_json::from_slice(&result.stdout).unwrap();
    let rows = report["sources"][0]["report"]["existing"]
        .as_array()
        .unwrap();
    for name in ["a.api", "b.api", "c.api"] {
        let row = rows.iter().find(|r| r["binding"] == name).unwrap();
        let notices = row["notices"].as_array().unwrap();
        assert!(notices.iter().any(|n| n["code"] == response));
        assert_eq!(
            notices.iter().any(|n| n["code"] == request),
            name != "c.api"
        );
    }
    assert_eq!(written(&work, "doc.obi"), doc);
}

#[test]
fn check_groups_wildcard_json_notices_within_each_source() {
    let work = Work::new();
    work.run(&["init", "doc.obi"], 0);
    let wildcard = "openbindings.openapi.wildcard-response-json";
    let path = |id: &str, media: &str| {
        json!({"get":{"operationId":id,
            "responses":{"200":{"description":"items","content":{(media):{"schema":{"type":"object"}}}}}
        }})
    };
    for (source, version, paths) in [
        (
            "several",
            "3.1.2",
            json!({
                "/a":path("a","*/*"), "/b":path("b","application/*"), "/c":path("c","*/*"),
                "/empty":{"get":{"operationId":"empty","responses":{
                    "204":{"description":"empty"},"default":{"description":"other","content":{"application/json":{"schema":{"type":"object"}}}}
                }}}
            }),
        ),
        ("single", "3.0.4", json!({"/d":path("d","application/*")})),
    ] {
        work.file(
            "api.json",
            api(version, "http://localhost:8080", paths).to_string(),
        );
        let add = work.run(
            &[
                "source",
                "add",
                "doc.obi",
                source,
                "--from",
                "api.json",
                "--location",
                "https://docs.example.test/api.json",
                "--pull",
            ],
            0,
        );
        let text = notes(&add);
        assert!(
            text.contains("openbindings.openapi.loopback-server"),
            "{text}"
        );
        assert_eq!(text.matches(wildcard).count(), 1, "{text}");
        if source == "several" {
            assert!(text.contains("3 bindings"), "{text}");
            assert!(text.contains("Status 204 declares no content, so the output comes only from the default response"), "{text}");
        }
    }
    let args = ["source", "pull", "doc.obi", "--check"];
    let text = String::from_utf8(work.run(&args, 0).stdout).unwrap();
    assert_eq!(text.matches(wildcard).count(), 2, "{text}");
    assert!(text.contains(&format!("3 bindings ({wildcard})")), "{text}");
    let any = r#"Pull reads the only success media, "*/*", as application/json"#;
    let application = r#"Pull reads the only success media, "application/*", as application/json"#;
    assert_eq!(text.matches(any).count(), 1, "{text}");
    assert_eq!(text.matches(application).count(), 2, "{text}");
    for id in ["a", "b", "c"] {
        assert!(
            text.lines()
                .any(|line| line.trim() == format!("bindings/{id}.several")),
            "{text}"
        );
    }
    assert!(
        text.contains(&format!("bindings/d.single: {application}")),
        "{text}"
    );
    assert_eq!(
        text.matches("openbindings.openapi.loopback-server").count(),
        2,
        "{text}"
    );
    let result = work.run(&[&args[..], &["-Fjson"]].concat(), 0);
    let raw: Value = serde_json::from_slice(&result.stdout).unwrap();
    for source in raw["sources"].as_array().unwrap() {
        let entries = source["report"]["existing"].as_array().unwrap();
        let affected: Vec<_> = entries
            .iter()
            .filter(|e| {
                e["notices"]
                    .as_array()
                    .is_some_and(|notes| notes.iter().any(|n| n["code"] == wildcard))
            })
            .collect();
        let expected = if source["source"] == "several" { 3 } else { 1 };
        assert_eq!(affected.len(), expected);
        for entry in affected {
            assert!(entry["binding"].is_string());
            assert_eq!(entry["status"], "current");
        }
    }
}

#[test]
fn pull_groups_webhook_omissions_and_shows_each_deprecation_notice() {
    let work = Work::new();
    let paths = (0..5)
        .map(|i| {
            let mut operation = get();
            operation["operationId"] = json!(format!("read{i}"));
            operation["deprecated"] = json!(true);
            (format!("/read{i}"), json!({"get":operation}))
        })
        .collect();
    let mut spec = api("3.1.0", "http://127.0.0.1", Value::Object(paths));
    let mut names: Vec<_> = (0..12).map(|i| format!("hook{i:02}")).collect();
    names[0] = "hook00/a~1".into();
    spec["webhooks"] = Value::Object(
        names
            .iter()
            .map(|name| (name.clone(), json!({"post":get()})))
            .collect(),
    );
    work.file("api.json", spec.to_string());
    work.run(&["init", "doc.obi"], 0);
    work.run(
        &[
            "source", "add", "doc.obi", "api", "--from", "api.json", "--pull",
        ],
        0,
    );
    let args = ["source", "pull", "doc.obi", "--check"];
    let check = work.run(&args, 0);
    let message = "api: excluded 12 items under OA31-025: A webhook describes requests the API makes, which are not targets of the kind.";
    let warnings: Vec<_> = notes(&check)
        .lines()
        .take_while(|line| !line.starts_with("hint:"))
        .collect();
    let mut expected = vec![format!("warning: {message}")];
    expected.extend(names[..10].iter().map(|name| format!("  {name}")));
    expected.push("  and 2 more omissions; -F json lists them all".into());
    assert_eq!(warnings, expected);
    let text = String::from_utf8(check.stdout).unwrap();
    let lines: Vec<_> = text.lines().map(str::trim).collect();
    assert_eq!(text.matches("deprecated-operation").count(), 5, "{text}");
    for i in 0..5 {
        let entry = format!("current     bindings/read{i}.api");
        let notice = format!(
            "notice      bindings/read{i}.api: The source marks GET /read{i} deprecated. (openbindings.openapi.deprecated-operation)"
        );
        assert!(
            lines
                .windows(2)
                .any(|pair| pair == [entry.as_str(), notice.as_str()]),
            "{text}"
        );
    }
    let raw = work.run(&[&args[..], &["-F", "json"]].concat(), 0);
    let json: Value = serde_json::from_slice(&raw.stdout).unwrap();
    assert_eq!(
        json["warnings"],
        json!([{"message":message,"details":names}])
    );
    let report = &json["sources"][0]["report"];
    let omissions = report["omitted"].as_array().unwrap();
    assert_eq!(omissions.len(), names.len());
    for (omission, name) in omissions.iter().zip(&names) {
        let target = format!("/webhooks/{}", name.replace('~', "~0").replace('/', "~1"));
        assert_eq!(
            *omission,
            json!({
                "status":"excluded",
                "reasonCode":"openbindings.openapi.webhook-excluded",
                "rule":"OA31-025",
                "message":format!(r#"The webhook "{name}" is not a Paths operation, so no binding can name it (OA31-025)."#),
                "details":{"target":target,"remedy":{"kind":"description","target":"/paths"}}
            })
        );
    }
    assert_eq!(
        report["existing"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row.get("notices").is_some())
            .count(),
        5
    );
}

/// A refresh that pulls in an operation of a source without security says
/// nothing of the new binding's context, which preflight expects to need none
/// (AL-069). Where the source declares a scheme, the new binding's need is
/// still reported as unknown.
#[test]
fn a_refresh_says_nothing_of_context_a_new_binding_does_not_need() {
    let work = Work::new();
    let mut write = get();
    write["operationId"] = json!("write");
    for secured in [false, true] {
        let mut before = api("3.1.0", "http://127.0.0.1", json!({"/items":{"get":get()}}));
        if secured {
            before["components"] =
                json!({"securitySchemes":{"key":{"type":"apiKey","in":"header","name":"X-Key"}}});
            before["security"] = json!([{"key":[]}]);
        }
        let mut after = before.clone();
        after["paths"]["/items"]["post"] = write.clone();
        let binding = json!({"path":"/items", "method":"get"});
        work.file(
            "doc.obi",
            document(KIND_31, json!({"document":before}), binding).to_string(),
        );
        work.file("api.json", after.to_string());
        let refresh = work.run(
            &[
                "source",
                "add",
                "doc.obi",
                "api",
                "--from",
                "api.json",
                "--replace",
                "--pull",
            ],
            0,
        );
        assert!(notes(&refresh).contains("write.api"), "{}", notes(&refresh));
        assert!(!notes(&refresh).contains("preflight for write through write.api"));
        let said = notes(&refresh).contains("1 new binding of source api needs context");
        assert_eq!(said, secured, "{}", notes(&refresh));
    }
}

#[test]
fn show_and_validate_suggest_ingesting_a_recognised_yaml_description() {
    let work = Work::new();
    for version in ["3.0.3", "3.1.2"] {
        let yaml = tasks_yaml(version, None);
        work.file("api.yaml", &yaml);
        for (command, status) in [("show", 2), ("validate", 1)] {
            let output = work.run(&[command, "api.yaml"], status);
            assert!(
                notes(&output).contains("ob source add '<obi>' '<key>' --from api.yaml"),
                "{}",
                notes(&output)
            );
            let output = work.filter(&[command, "-"], yaml.as_bytes(), status);
            assert!(
                notes(&output).contains("ob source add '<obi>' '<key>' --from -"),
                "{}",
                notes(&output)
            );
        }
    }
    work.file("ordinary.yaml", "title: A different document\n");
    assert!(!notes(&work.run(&["show", "ordinary.yaml"], 2)).contains("--from"));
}

fn run_owned(work: &Work, args: &[String], code: i32) -> Output {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    work.run(&args, code)
}

/// A replaced source keeps what its author added beside the kind's fields:
/// its extensions (OpenBindings §12) and a description of the author's,
/// through a newer description and a change of edition alike.
#[test]
fn a_replaced_source_keeps_its_authors_extensions_and_description() {
    let work = Work::new();
    let server = Some("https://api.example.test/v1");
    work.run(&["init", "doc.obi.json"], 0);
    work.file("v30.yaml", tasks_yaml("3.0.4", server));
    work.file("v31.yaml", tasks_yaml("3.1.0", server));
    run_owned(&work, &add_from("doc.obi.json", "api", "v30.yaml"), 0);
    let mut doc = written(&work, "doc.obi.json");
    doc["sources"]["api"]["x-owner"] = json!({"team": "tasks"});
    doc["sources"]["api"]["description"] = json!("The tasks service");
    work.file("doc.obi.json", serde_json::to_string_pretty(&doc).unwrap());
    let replace = |from: &str| {
        let args = [
            &add_from("doc.obi.json", "api", from)[..],
            &["--replace".into()],
        ]
        .concat();
        run_owned(&work, &args, 0)
    };
    // The same description again changes nothing.
    assert_eq!(notes(&replace("v30.yaml")), "no change\n");
    replace("v31.yaml");
    let source = &written(&work, "doc.obi.json")["sources"]["api"];
    assert_eq!(source["kind"], KIND_31);
    assert_eq!(source["x-owner"], json!({"team": "tasks"}));
    assert_eq!(source["description"], "The tasks service");
}

/// A pull names every schema it writes, the first ten on the report's row
/// and the count of the rest, which JSON lists: a description with hundreds
/// makes no line of thousands of characters.
#[test]
fn the_schemas_a_pull_adds_are_capped_on_their_row() {
    let work = Work::new();
    let properties: serde_json::Map<String, Value> = (0..14)
        .map(|i| {
            (
                format!("p{i}"),
                json!({"$ref": format!("#/components/schemas/S{i:02}")}),
            )
        })
        .collect();
    let schemas: serde_json::Map<String, Value> = (0..14)
        .map(|i| (format!("S{i:02}"), json!({"type": "object"})))
        .collect();
    let mut description = api(
        "3.1.0",
        "https://api.example.test",
        json!({"/x": {"get": {
            "operationId": "getX",
            "responses": {"200": {"description": "ok", "content": {"application/json": {
                "schema": {"type": "object", "properties": properties}
            }}}}
        }}}),
    );
    description["components"] = json!({ "schemas": schemas });
    work.file("many.json", description.to_string());
    work.run(&["init", "doc.obi.json"], 0);
    let mut args = add_from("doc.obi.json", "api", "many.json");
    args.push("--pull".into());
    let added = run_owned(&work, &args, 0);
    let first: Vec<String> = (0..10).map(|i| format!("schemas/S{i:02}")).collect();
    let row = format!(
        "  added       {} and 4 more; -F json lists them all\n",
        first.join(", ")
    );
    assert!(notes(&added).contains(&row), "{}", notes(&added));
    let doc = written(&work, "doc.obi.json");
    assert_eq!(doc["schemas"].as_object().unwrap().len(), 14);
}

#[test]
fn from_checks_original_yaml_key_spelling_before_embedding_json() {
    let work = Work::new();
    work.run(&["init", "doc"], 0);
    let before = work.read("doc");
    for version in ["3.0.4", "3.1.2"] {
        let yaml = format!(
            "openapi: {version}\ninfo: {{title: Test, version: '1'}}\npaths: {{}}\nx-thing:\n  <<: {{name: literal}}\n"
        );
        work.file("description.yaml", &yaml);
        for from in ["description.yaml", "-"] {
            let args = ["source", "add", "doc", "api", "--from", from];
            let output = work.filter(&args, yaml.as_bytes(), 2);
            let error = notes(&output);
            for part in ["line 5", "/x-thing/<<", "Expand the merge."] {
                assert!(error.contains(part), "{error}");
            }
            assert_eq!(work.read("doc"), before);
        }
        for key in ["'<<'", "!!str <<"] {
            let literal = yaml.replace("  <<:", &format!("  {key}:"));
            work.filter(
                &["source", "add", "doc", "api", "--from", "-", "--replace"],
                literal.as_bytes(),
                0,
            );
            assert_eq!(
                written(&work, "doc")["sources"]["api"]["data"]["document"]["x-thing"]["<<"]["name"],
                "literal"
            );
            work.file("doc", &before);
        }
    }
}

#[test]
fn from_reads_json_and_yaml_from_a_file_and_standard_input() {
    let work = Work::new();
    let server = Some("https://api.example.test/v1");
    work.run(&["init", "doc.obi.json"], 0);
    work.file("tasks.yaml", tasks_yaml("3.1.0", server));
    let added = run_owned(&work, &add_from("doc.obi.json", "api", "tasks.yaml"), 0);
    assert!(
        notes(&added).starts_with("added source api (local.openapi-3.1.r4, "),
        "{}",
        notes(&added)
    );
    let doc = written(&work, "doc.obi.json");
    assert_eq!(doc["sources"]["api"]["kind"], KIND_31);
    // The document is its JSON value; a file gives no location.
    assert_eq!(
        doc["sources"]["api"]["data"],
        json!({"document": tasks_value("3.1.0", server)})
    );

    // JSON, under the kind its edition selects.
    let description = api(
        "3.0.4",
        "https://example.test",
        json!({"/read":{"get":get()}}),
    );
    work.file("read.json", description.to_string());
    run_owned(&work, &add_from("doc.obi.json", "json", "read.json"), 0);
    let doc = written(&work, "doc.obi.json");
    assert_eq!(doc["sources"]["json"]["kind"], KIND_30);
    assert_eq!(
        doc["sources"]["json"]["data"],
        json!({"document": description})
    );

    // Standard input, with the location --location names.
    let location = "https://api.example.test/openapi.yaml";
    let piped = [
        &add_from("doc.obi.json", "piped", "-")[..],
        &["--location".into(), location.into()],
    ]
    .concat();
    let piped: Vec<&str> = piped.iter().map(String::as_str).collect();
    work.filter(&piped, tasks_yaml("3.1.0", server).as_bytes(), 0);
    let doc = written(&work, "doc.obi.json");
    assert_eq!(
        doc["sources"]["piped"]["data"],
        json!({"document": tasks_value("3.1.0", server), "location": location})
    );
    work.filter(
        &["source", "add", "doc.obi.json", "pipedJson", "--from", "-"],
        description.to_string().as_bytes(),
        0,
    );
    let doc = written(&work, "doc.obi.json");
    assert_eq!(doc["sources"]["pipedJson"]["kind"], KIND_30);
    assert_eq!(
        doc["sources"]["pipedJson"]["data"],
        json!({"document": description})
    );

    // The same bytes again are no change, as is a dry run of a replacement.
    let before = work.read("doc.obi.json");
    let again = run_owned(&work, &add_from("doc.obi.json", "api", "tasks.yaml"), 0);
    assert!(notes(&again).starts_with("no change"), "{}", notes(&again));
    let drift = [
        &add_from("doc.obi.json", "api", "tasks.yaml")[..],
        &["--replace", "--dry-run", "-F", "json"].map(str::to_owned),
    ]
    .concat();
    let report: Value = serde_json::from_slice(&run_owned(&work, &drift, 0).stdout).unwrap();
    assert_eq!(report["change"], "no-change");
    // A newer description is drift: the dry run would replace the source.
    work.file("tasks.yaml", tasks_yaml("3.1.1", server));
    let report: Value = serde_json::from_slice(&run_owned(&work, &drift, 0).stdout).unwrap();
    assert_eq!(report["change"], "changed");
    assert_eq!(report["replaced"], json!(["api"]));
    let text = run_owned(&work, &drift[..drift.len() - 2], 0);
    assert!(
        notes(&text).contains("would replace source api"),
        "{}",
        notes(&text)
    );
    assert_eq!(work.read("doc.obi.json"), before);
}

#[test]
fn from_refuses_editions_without_a_kind_composite_keys_and_other_kinds() {
    let work = Work::new();
    work.run(&["init", "doc.obi.json"], 0);
    let before = work.read("doc.obi.json");
    let refused = |text: &str, code: i32| {
        work.file("api.yaml", text);
        let output = run_owned(&work, &add_from("doc.obi.json", "api", "api.yaml"), code);
        assert_eq!(work.read("doc.obi.json"), before);
        notes(&output).to_owned()
    };
    // Swagger 2.0 has a kind, which a refresh of a 3.x source never infers:
    // the source keeps its kind, and nothing is written, until --kind names it.
    work.run(&["init", "swagger.obi.json"], 0);
    work.file(
        "old.yaml",
        tasks_yaml("3.1.0", Some("https://tasks.example")),
    );
    run_owned(&work, &add_from("swagger.obi.json", "api", "old.yaml"), 0);
    let kept = work.read("swagger.obi.json");
    work.file(
        "api.yaml",
        "swagger: '2.0'\ninfo: {title: Old, version: '1'}\nhost: tasks.example\npaths: {}\n",
    );
    let mut replace = add_from("swagger.obi.json", "api", "api.yaml");
    replace.push("--replace".into());
    let swagger = run_owned(&work, &replace, 3);
    assert_eq!(work.read("swagger.obi.json"), kept);
    let swagger = notes(&swagger);
    assert!(
        swagger.contains("api.yaml is a Swagger 2.0 description, which local.openapi-3.1.r4 does not read, and source api keeps its kind unless --kind names another; nothing was written")
            && swagger.contains("hint: review every binding on source api, then give --kind local.openapi-2.0.r4 to change its kind deliberately")
            && !swagger.contains("convert it to OpenAPI 3.0"),
        "{swagger}"
    );
    replace.extend(["--kind".into(), KIND_20.into()]);
    run_owned(&work, &replace, 0);
    let moved = written(&work, "swagger.obi.json");
    assert_eq!(moved["sources"]["api"]["kind"], KIND_20);
    assert_eq!(
        moved["sources"]["api"]["data"]["document"]["swagger"],
        "2.0"
    );
    // A key that is a sequence names no member, and is refused at its line.
    let composite = tasks_yaml("3.1.0", None).replace("'200':", "? [200, 201]\n        :");
    let said = refused(&composite, 2);
    assert!(
        said.contains(
            "cannot read api.yaml: at line 10, column 11, a mapping key is a sequence or a mapping"
        ),
        "{said}"
    );
    // A tab in a line's indentation is named, at its line (O42).
    let tabbed = tasks_yaml("3.1.0", None).replacen("\n  ", "\n\t", 1);
    let said = refused(&tabbed, 2);
    assert!(
        said.contains("cannot read api.yaml: at line ")
            && said.contains(", a line is indented with a tab, which YAML forbids"),
        "{said}"
    );
    // A status code written unquoted is the key "200", as the kind reads it.
    work.file(
        "api.yaml",
        tasks_yaml("3.1.0", None).replace("'200':", "200:"),
    );
    work.run(&["init", "unquoted.obi.json"], 0);
    run_owned(&work, &add_from("unquoted.obi.json", "api", "api.yaml"), 0);
    let added: Value = serde_json::from_str(&work.read("unquoted.obi.json")).unwrap();
    assert!(
        added["sources"]["api"]["data"]["document"]["paths"]["/tasks"]["get"]["responses"]["200"]
            .is_object(),
        "{added}"
    );
    // Past the kinds' document limit, refused before it is parsed, with
    // both sizes when the file gives its own.
    let limit = openbindings_cli::kinds::openapi_options()
        .description_limits()
        .document_bytes;
    let mut big = tasks_yaml("3.1.0", None);
    big.push('#');
    big.push_str(&"x".repeat(limit + 1 - big.len()));
    let over = refused(&big, 2);
    let grouped = |n: usize| {
        let digits = n.to_string();
        let groups: Vec<_> = digits
            .as_bytes()
            .rchunks(3)
            .rev()
            .map(|group| std::str::from_utf8(group).unwrap())
            .collect();
        groups.join(",")
    };
    assert!(
        over.contains(&format!(
            "api.yaml is {} bytes, over the {} bytes the OpenAPI kinds read",
            grouped(limit + 1),
            grouped(limit)
        )),
        "{over}"
    );
    // A --kind must agree with the edition, and a kind without ingestion
    // takes --data, before anything is read.
    work.file("api.yaml", tasks_yaml("3.1.0", None));
    let mut args = add_from("doc.obi.json", "api", "api.yaml");
    args.extend(["--kind".into(), KIND_30.into()]);
    let disagreed = run_owned(&work, &args, 2);
    assert!(
        notes(&disagreed).contains(
            "api.yaml is an OpenAPI 3.1.0 description, which local.openapi-3.1.r4 reads, not local.openapi-3.0.r4"
        ),
        "{}",
        notes(&disagreed)
    );
    let mut args = add_from("doc.obi.json", "api", "missing.yaml");
    args.extend(["--kind".into(), "example.grpc@1".into()]);
    let other = run_owned(&work, &args, 2);
    assert!(
        notes(&other).contains("give the data of example.grpc@1 with --data"),
        "{}",
        notes(&other)
    );
    // The grammar: --from or --data, --location only with --from, and
    // one argument on standard input.
    let mut args = add_from("doc.obi.json", "api", "api.yaml");
    args.extend(["--data".into(), "{}".into()]);
    run_owned(&work, &args, 2);
    work.run(
        &[
            "source",
            "add",
            "doc.obi.json",
            "api",
            "--kind",
            KIND_31,
            "--location",
            "https://api.example.test/",
        ],
        2,
    );
    let mut args = add_from("doc.obi.json", "api", "api.yaml");
    args.extend(["--location".into(), "/relative".into()]);
    run_owned(&work, &args, 2);
    work.filter(
        &["source", "add", "-", "api", "--from", "-"],
        before.as_bytes(),
        2,
    );
    assert_eq!(work.read("doc.obi.json"), before);
}

#[test]
fn from_warns_of_relative_servers_without_a_location_and_resources_it_lacks() {
    let work = Work::new();
    work.run(&["init", "doc.obi.json"], 0);
    let relative =
        "source api has no location, and its description's servers are relative or absent";
    for (server, location, warned) in [
        (Some("/v1"), None, true),
        (None, None, true),
        (
            Some("/v1"),
            Some("https://api.example.test/openapi.yaml"),
            false,
        ),
        (Some("https://api.example.test/v1"), None, false),
    ] {
        work.file("api.yaml", tasks_yaml("3.1.0", server));
        let mut args = add_from("doc.obi.json", "api", "api.yaml");
        args.push("--replace".into());
        if let Some(location) = location {
            args.extend(["--location".into(), location.into()]);
        }
        let output = run_owned(&work, &args, 0);
        assert_eq!(
            notes(&output).contains(relative),
            warned,
            "{server:?} {location:?}: {}",
            notes(&output)
        );
    }
    // A Path Item held in another file: listed, and the source is added.
    let mut text = tasks_yaml("3.1.0", Some("https://api.example.test/v1"));
    text.push_str("  /pets:\n    $ref: 'pets.yaml'\n");
    work.file("api.yaml", text);
    let mut args = add_from("doc.obi.json", "api", "api.yaml");
    args.extend([
        "--replace".into(),
        "--location".into(),
        "https://api.example.test/v1/openapi.yaml?token=1".into(),
    ]);
    let output = run_owned(&work, &args, 0);
    let said = notes(&output);
    assert!(
        said.contains("the description refers to a resource it does not hold, so the operations that use it cannot be called\n  https://api.example.test/v1/pets.yaml"),
        "{said}"
    );
    // A query in the location is stored, and never shown: a mark says
    // one was left out.
    assert!(
        said.contains(
            "the location of source api, https://api.example.test/v1/openapi.yaml?..., holds a query"
        ),
        "{said}"
    );
    assert!(!said.contains("token=1"), "{said}");
    let doc = written(&work, "doc.obi.json");
    assert_eq!(
        doc["sources"]["api"]["data"]["location"],
        "https://api.example.test/v1/openapi.yaml?token=1"
    );
}

/// The kinds read a source that holds only a location by fetching it, which
/// this ob's adapter never does: the refusal, at add and at pull, names
/// --from with that location, the placeholder for one whose query messages
/// hide, and nothing for a location --from would not fetch.
#[test]
fn a_location_only_source_is_refused_with_the_way_to_embed_it() {
    let work = Work::new();
    work.run(&["init", "doc.obi.json"], 0);
    let before = work.read("doc.obi.json");
    let refused = |location: &str| {
        let data = json!({"location": location}).to_string();
        let output = work.run(
            &[
                "source",
                "add",
                "doc.obi.json",
                "api",
                "--kind",
                KIND_31,
                "--data",
                &data,
            ],
            2,
        );
        assert_eq!(work.read("doc.obi.json"), before);
        notes(&output).to_owned()
    };
    let said = refused("https://api.example.test/openapi.json");
    assert!(
        said.contains(concat!(
            "No entry document was supplied for the source location \"https://api.example.test/openapi.json\". ",
            "Supply the resource at https://api.example.test/openapi.json. ",
            "(openbindings.openapi.document-retrieval-unimplemented)\n",
            "hint: --from embeds a copy. Check where calls will go after redirects. A preview with --dry-run makes no edit. Applying fetches the URL again:\n",
            "    ob source add doc.obi.json api --from https://api.example.test/openapi.json\n"
        )),
        "{said}"
    );
    let preview = work.run(
        &[
            "source",
            "add",
            "doc.obi.json",
            "api",
            "--kind",
            KIND_31,
            "--data",
            r#"{"location":"https://api.example.test/openapi.json"}"#,
            "--pull",
            "--prefix",
            "billing dept/",
            "--dry-run",
        ],
        2,
    );
    let message = notes(&preview);
    assert!(message.contains("ob source add doc.obi.json api --from https://api.example.test/openapi.json --pull --dry-run --prefix 'billing dept/'\n"), "{message}");
    assert_eq!(work.read("doc.obi.json"), before);
    let dashed = work.run(
        &[
            "source",
            "add",
            "doc.obi.json",
            "api",
            "--kind",
            KIND_31,
            "--data",
            r#"{"location":"https://api.example.test/openapi.json"}"#,
            "--pull",
            "--prefix=-billing",
            "--dry-run",
        ],
        2,
    );
    assert!(notes(&dashed).contains(" --pull --dry-run --prefix=-billing\n"));
    assert_eq!(work.read("doc.obi.json"), before);
    let said = refused("https://api.example.test/openapi.json?key=secret");
    assert!(said.contains("--from '<url>'\n"), "{said}");
    assert!(!said.contains("secret"), "{said}");
    assert!(!refused("urn:example:api").contains("--from"));

    let mut doc: Value = serde_json::from_str(&before).unwrap();
    doc["sources"] = json!({"api": {"kind": KIND_31, "data": {"location": "https://api.example.test/openapi.json"}}});
    work.file("doc.obi.json", doc.to_string());
    let original = work.read("doc.obi.json");
    for mode in ["--check", "--dry-run"] {
        let output = work.run(
            &[
                "source",
                "add",
                "doc.obi.json",
                "api",
                "--kind",
                KIND_31,
                "--data",
                r#"{"location":"https://api.example.test/openapi.json"}"#,
                "--replace",
                mode,
            ],
            2,
        );
        let message = notes(&output);
        assert!(message.contains(&format!("ob source add doc.obi.json api --from https://api.example.test/openapi.json --replace {mode}\n")), "{message}");
        assert_eq!(work.read("doc.obi.json"), original);
    }
    let output = work.run(&["source", "pull", "doc.obi.json", "api"], 2);
    assert!(
        notes(&output).contains("hint: --from embeds a copy. Check where calls will go after redirects. A preview with --dry-run makes no edit. Applying fetches the URL again:\n    ob source add doc.obi.json api --from https://api.example.test/openapi.json --replace\n"),
        "{}",
        notes(&output)
    );
}

/// AL-018: a call through a location-only source, and validate --kinds,
/// which cannot check its bindings' targets, give the add that embeds its
/// description, as add and pull do; a document read from standard input,
/// which no add can write, gets none.
#[test]
fn invoke_and_validate_give_a_location_only_source_the_way_to_embed_it() {
    let work = Work::new();
    let location = json!({"location": "https://api.example.test/openapi.json"});
    let doc = document(KIND_31, location, json!({"path":"/read","method":"get"}));
    work.file("doc.obi.json", doc.to_string());
    let fetch = "hint: --from embeds a copy. Check where calls will go after redirects. A preview with --dry-run makes no edit. Applying fetches the URL again:\n    ob source add doc.obi.json api --from https://api.example.test/openapi.json --replace\n";
    let called = work.run(&["invoke", "doc.obi.json", "read"], 3);
    assert!(
        notes(&called).contains(&format!(
            "Supply the resource at https://api.example.test/openapi.json. (ERR_REFUSED)\n  refusal class: notSupported\n  the call was not sent\n{fetch}"
        )),
        "{}",
        notes(&called)
    );
    let validated = work.run(&["validate", "doc.obi.json", "--kinds"], 0);
    assert!(
        notes(&validated).contains(&format!(
            "(openbindings.openapi.document-retrieval-unimplemented)\n{fetch}"
        )),
        "{}",
        notes(&validated)
    );
    let piped = work.filter(&["invoke", "-", "read"], doc.to_string().as_bytes(), 3);
    assert!(!notes(&piped).contains("--from"), "{}", notes(&piped));
}

#[test]
fn refresh_hints_use_the_stored_location() {
    let work = Work::new();
    work.run(&["init", "doc.obi.json"], 0);
    work.file(
        "bundle.yaml",
        tasks_yaml("3.1.0", Some("https://api.example.test/v1")),
    );
    let caution = "If you added a local copy, the location may hold a different description. Re-add the file instead:";
    let (description_url, shell_location) = if cfg!(windows) {
        (
            r#""$env:DESCRIPTION_URL""#,
            r#" --location "$env:LOCATION""#,
        )
    } else {
        (r#""$DESCRIPTION_URL""#, r#" --location "$LOCATION""#)
    };
    for location in [
        None,
        Some("file:///specs/api.yaml"),
        Some("file:///specs/api.yaml?key=secret"),
        Some("https://api.example.test/openapi.yaml"),
        Some("https://api.example.test/openapi.yaml?key=secret"),
    ] {
        let mut args = add_from("doc.obi.json", "api", "bundle.yaml");
        args.extend(["--replace".into(), "--pull".into()]);
        if let Some(location) = location {
            args.extend(["--location".into(), location.into()]);
        }
        let added = run_owned(&work, &args, 0);
        assert!(!notes(&added).contains(caution));
        for options in [&["--check"][..], &[][..], &["--dry-run"][..]] {
            let check = options.contains(&"--check");
            let mode = if check { "--dry-run" } else { "--pull" };
            let output = work.run(
                &[&["source", "pull", "doc.obi.json", "api"], options].concat(),
                0,
            );
            let said = notes(&output);
            let add = |from: &str, base: &str| {
                format!("ob source add doc.obi.json api --from {from}{base} --replace {mode}")
            };
            assert!(!said.contains("key=secret"), "{said}");
            match location {
                Some(uri) if uri.starts_with("https:") && uri.contains('?') => {
                    assert!(
                        said.contains("set DESCRIPTION_URL to a fresh URL"),
                        "{said}"
                    );
                    assert!(
                        said.contains(&add(description_url, shell_location)),
                        "{said}"
                    );
                    assert!(!said.contains(caution), "{said}");
                }
                Some(uri) if uri.starts_with("https:") => {
                    let base = format!(" --location {uri}");
                    let hint = format!(
                        "{}\n    {caution}\n    {}",
                        add(uri, &base),
                        add("'<file>'", &base)
                    );
                    assert!(said.contains(&hint), "{said}");
                }
                Some(uri) if check && uri.contains('?') => {
                    assert!(
                        said.contains("set LOCATION to the stored location"),
                        "{said}"
                    );
                    assert!(said.contains(&add("'<file>'", shell_location)), "{said}");
                }
                location if check => {
                    let base = location
                        .map(|uri| format!(" --location {uri}"))
                        .unwrap_or_default();
                    assert!(said.contains(&add("'<file>'", &base)), "{said}");
                    assert!(!said.contains(caution), "{said}");
                }
                _ => assert!(!said.contains("--from"), "{said}"),
            }
        }
        let before = work.read("doc.obi.json");
        args.extend(["--dry-run".into(), "-F".into(), "json".into()]);
        let output = run_owned(&work, &args, 0);
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(report["change"], "no-change");
        assert_eq!(work.read("doc.obi.json"), before);
    }
}

#[test]
fn alike_losses_are_one_warning_with_the_bindings_below_it() {
    let work = Work::new();
    work.run(&["init", "doc.obi.json"], 0);
    let headed = |n: usize| {
        let mut paths = serde_json::Map::new();
        for i in 0..n {
            paths.insert(
                format!("/r{i:02}"),
                json!({"get":{"operationId":format!("r{i:02}"),"responses":{"200":{
                    "description":"Done",
                    "headers":{"ETag":{"schema":{"type":"string"}}}
                }}}}),
            );
        }
        work.file(
            "api.json",
            api("3.1.0", "https://api.example.test", Value::Object(paths)).to_string(),
        );
    };
    let lost = "The success responses declare headers, which the operation's output does not carry. The binding's output map can add headers at /output/header. (openbindings.openapi.response-headers-not-projected)";
    headed(12);
    let args = [
        "source",
        "add",
        "doc.obi.json",
        "api",
        "--from",
        "api.json",
        "--pull",
        "--dry-run",
    ];
    let said = notes(&work.run(&args, 0)).to_owned();
    let mut expected = format!("\nwarning: api: 12 bindings: {lost}\n");
    for i in 0..10 {
        expected.push_str(&format!("  bindings/r{i:02}.api\n"));
    }
    expected.push_str("  and 2 more; -F json lists them all\n");
    assert!(said.contains(&expected), "{said}");
    let report: Value =
        serde_json::from_slice(&work.run(&[&args[..], &["-F", "json"]].concat(), 0).stdout)
            .unwrap();
    let warning = report["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|w| w["message"] == format!("api: 12 bindings: {lost}"))
        .expect("the grouped warning");
    assert_eq!(warning["details"].as_array().unwrap().len(), 12);
    assert_eq!(warning["details"][11], "bindings/r11.api");
    headed(1);
    let said = notes(&work.run(&args, 0)).to_owned();
    assert!(
        said.contains(&format!("\nwarning: api: bindings/r00.api: {lost}\n")),
        "{said}"
    );
    // Every shared template still has an offer. The warning groups their
    // notices and identifies the binding's exact selected key.
    let mut paths = serde_json::Map::new();
    for i in 0..12 {
        let name = format!("p{i:02}");
        let key = format!("/p/{{{name}}}");
        paths.insert(
            key,
            json!({"get":{
                "operationId": format!("g{i:02}"),
                "parameters":[{"name":name,"in":"path","required":true,"schema":{"type":"string"}}],
                "responses":{"204":{"description":"Done"}}
            }}),
        );
    }
    work.file(
        "api.json",
        api("3.1.0", "https://api.example.test", Value::Object(paths)).to_string(),
    );
    let said = notes(&work.run(&args, 0)).to_owned();
    for expected in [
        "api: 12 bindings have notices",
        "openbindings.openapi.path-template-shared",
        "bindings/g00.api",
        r#"this binding selects "/p/{p00}""#,
        "and 2 more; -F json lists them all",
    ] {
        assert!(said.contains(expected), "{said}");
    }
}

/// A description that refers to files the source does not hold is read in
/// part: the pull says so plainly, lists each file and, as the add does,
/// names a bundler and the add that takes the bundled file with the same
/// location.
#[test]
fn files_a_description_refers_to_are_named_with_a_way_to_bundle_them() {
    let work = Work::new();
    work.run(&["init", "doc.obi.json"], 0);
    let mut text = tasks_yaml("3.1.0", Some("https://api.example.test/v1"));
    text.push_str("  /pets:\n    $ref: 'pets.yaml'\n");
    work.file("api.yaml", text);
    let mut args = add_from("doc.obi.json", "api", "api.yaml");
    args.extend([
        "--location".into(),
        "https://api.example.test/v1/openapi.yaml".into(),
    ]);
    let bundle = "hint: bundle the description and the files ob needs into one file, with a tool such as Redocly CLI (redocly bundle), then add that file with the same location:\n    ob source add doc.obi.json api --from '<file>' --location https://api.example.test/v1/openapi.yaml --replace --pull\n";
    let said = notes(&run_owned(&work, &args, 0)).to_owned();
    assert!(
        said.contains(&format!(
            "\n  https://api.example.test/v1/pets.yaml\n{bundle}"
        )),
        "{said}"
    );
    let said = notes(&work.run(&["source", "pull", "doc.obi.json", "api"], 0)).to_owned();
    assert!(
        said.starts_with("api   local.openapi-3.1.r4   read in part: the description refers to 1 file ob was not given, so what it holds is left out\n"),
        "{said}"
    );
    assert!(
        said.contains(&format!("\nwarning: api: 1 file the description refers to was not given to ob\n  https://api.example.test/v1/pets.yaml\n{bundle}")),
        "{said}"
    );
    for flags in [&[][..], &["--check"]] {
        let args = [&["source", "pull", "doc.obi.json", "api"][..], flags].concat();
        let output = work.run(&args, 0);
        let report = if flags.is_empty() {
            notes(&output)
        } else {
            std::str::from_utf8(&output.stdout).unwrap()
        };
        assert!(report.contains("read in part"), "{report}");
        let json = work.run(&[&args[..], &["-F", "json"]].concat(), 0);
        let report: Value = serde_json::from_slice(&json.stdout).unwrap();
        assert_eq!(report["sources"][0]["report"]["exhaustive"], false);
    }
    // Follow the bundle remedy using a file that carries the missing Path Item.
    let mut bundled = tasks_value("3.1.0", Some("https://api.example.test/v1"));
    bundled["paths"]["/pets"] = json!({"get": {
        "operationId":"listPets", "responses":{"204":{"description":"Empty"}}
    }});
    work.file("bundle.json", bundled.to_string());
    let remedy = [
        "source",
        "add",
        "doc.obi.json",
        "api",
        "--from",
        "bundle.json",
        "--location",
        "https://api.example.test/v1/openapi.yaml",
        "--replace",
        "--pull",
    ];
    work.run(&remedy, 0);
    assert_eq!(
        written(&work, "doc.obi.json")["bindings"]["listPets.api"]["operation"],
        "listPets"
    );
    let checked = work.run(
        &[
            "source",
            "pull",
            "doc.obi.json",
            "api",
            "--check",
            "-F",
            "json",
        ],
        0,
    );
    let report: Value = serde_json::from_slice(&checked.stdout).unwrap();
    assert_eq!(report["sources"][0]["report"]["exhaustive"], true);
    let pulled = work.run(&["source", "pull", "doc.obi.json", "api"], 0);
    assert!(notes(&pulled).contains("the location may hold a different description"));
    assert!(notes(&pulled).contains(
        "--from '<file>' --location https://api.example.test/v1/openapi.yaml --replace --pull"
    ));
}

#[test]
fn replacement_preview_summarises_server_and_kind_changes() {
    let work = Work::new();
    work.run(&["init", "doc.obi.json"], 0);
    let old = "https://old.example.test/v1";
    let new = "https://new.example.test/v1";
    let original = tasks_value("3.1.0", Some(old));
    work.file("api.json", original.to_string());
    work.run(
        &["source", "add", "doc.obi.json", "api", "--from", "api.json"],
        0,
    );
    let before = work.read("doc.obi.json");
    let preview = [
        "source",
        "add",
        "doc.obi.json",
        "api",
        "--from",
        "api.json",
        "--replace",
        "--dry-run",
    ];
    let server = format!("server would change from {old} to {new}");
    let kind = format!("kind would change from {KIND_31} to {KIND_30}");
    for (version, url, server_changes, kind_changes) in [
        ("3.1.0", old, false, false),
        ("3.1.0", new, true, false),
        ("3.0.3", old, false, true),
        ("3.0.3", new, true, true),
    ] {
        let mut edited = tasks_value(version, Some(url));
        edited["info"]["description"] = json!("A change apart from the server or kind");
        work.file("api.json", edited.to_string());
        for format in [&[][..], &["-F", "json"]] {
            let output = work.run(&[&preview[..], format].concat(), 0);
            let summary = notes(&output);
            assert!(summary.contains("would replace source api"), "{summary}");
            assert_eq!(summary.contains(&kind), kind_changes, "{summary}");
            assert_eq!(summary.contains(&server), server_changes, "{summary}");
            if !format.is_empty() {
                let report: Value = serde_json::from_slice(&output.stdout).unwrap();
                let expected: Vec<_> = [(&kind, kind_changes), (&server, server_changes)]
                    .into_iter()
                    .filter_map(|(note, changed)| changed.then_some(note))
                    .collect();
                if expected.is_empty() {
                    assert!(report.get("replacementNotes").is_none());
                } else {
                    assert_eq!(report["replacementNotes"], json!(expected));
                }
            }
            assert_eq!(work.read("doc.obi.json"), before);
        }
    }
    // A source added with --data may hold the description as text.
    let mut doc: Value = serde_json::from_str(&before).unwrap();
    doc["sources"]["api"]["data"]["document"] = json!(tasks_yaml("3.1.0", Some(old)));
    work.file("doc.obi.json", doc.to_string());
    let written = work.run(&[&preview[..preview.len() - 1], &["-Fjson"]].concat(), 0);
    let report: Value = serde_json::from_slice(&written.stdout).unwrap();
    assert_eq!(
        report["replacementNotes"],
        json!([
            format!("kind changed from {KIND_31} to {KIND_30}"),
            format!("server changed from {old} to {new}")
        ])
    );
}

/// A 3.2 description added without --kind gets local.openapi-3.2.r5, the
/// only 3.2 kind. A refresh, with or without a pull, and a pull keep it. A
/// refresh to another edition is refused for a 3.2 source, writing
/// nothing, until --kind names a kind deliberately, while a 3.1 source
/// moves to the 3.2 kind as it moves to any edition's. --kind cannot name
/// the retired local.openapi-3.2.r3, and a source stored with it is
/// refused, writing nothing, until --kind names local.openapi-3.2.r5.
#[test]
fn the_3_2_kind_is_the_default_and_a_retired_source_moves_only_by_name() {
    use openbindings_openapi::KIND_32;
    const RETIRED: &str = "local.openapi-3.2.r3";
    assert_eq!(KIND_32, "local.openapi-3.2.r5");
    let work = Work::new();
    let server = Some("https://api.example.test/v1");
    work.file("v32.json", tasks_value("3.2.0", server).to_string());
    work.file("v31.json", tasks_value("3.1.0", server).to_string());
    let doc = "api.obi.json";
    let kind = || written(&work, doc)["sources"]["api"]["kind"].clone();
    let refresh = |from: &str, kind: Option<&str>| {
        let mut args = add_from(doc, "api", from);
        args.push("--replace".into());
        args.extend(
            kind.into_iter()
                .flat_map(|kind| ["--kind".to_owned(), kind.to_owned()]),
        );
        args
    };
    work.run(&["init", doc], 0);
    run_owned(&work, &add_from(doc, "api", "v32.json"), 0);
    assert_eq!(kind(), KIND_32);
    let mut edited = tasks_value("3.2.0", server);
    edited["info"]["description"] = json!("A change apart from the kind");
    work.file("v32.json", edited.to_string());
    for pull in [&[][..], &["--pull"][..]] {
        let mut args = refresh("v32.json", None);
        args.extend(pull.iter().map(|option| option.to_string()));
        let output = run_owned(&work, &args, 0);
        assert!(
            !notes(&output).contains("kind changed"),
            "{}",
            notes(&output)
        );
        assert_eq!(kind(), KIND_32);
    }
    work.run(&["source", "pull", doc, "api"], 0);
    assert_eq!(kind(), KIND_32);

    let before = work.read(doc);
    let named = run_owned(&work, &refresh("v32.json", Some(RETIRED)), 2);
    assert!(
        notes(&named).contains(&format!(
            "no built-in reader takes descriptions for {RETIRED}"
        )),
        "{}",
        notes(&named)
    );
    assert_eq!(work.read(doc), before);

    let refused = run_owned(&work, &refresh("v31.json", None), 3);
    assert!(
        notes(&refused).contains(&format!(
            "which {KIND_32} does not read, and source api keeps its kind unless --kind names another"
        )) && notes(&refused).contains(&format!(
            "hint: review every binding on source api, then give --kind {KIND_31} to change its kind deliberately"
        )),
        "{}",
        notes(&refused)
    );
    assert_eq!(work.read(doc), before);
    let changed = run_owned(&work, &refresh("v31.json", Some(KIND_31)), 0);
    assert!(
        notes(&changed).contains(&format!("kind changed from {KIND_32} to {KIND_31}")),
        "{}",
        notes(&changed)
    );
    let moved = run_owned(&work, &refresh("v32.json", None), 0);
    assert!(
        notes(&moved).contains(&format!("kind changed from {KIND_31} to {KIND_32}")),
        "{}",
        notes(&moved)
    );
    assert_eq!(kind(), KIND_32);

    let mut stale = written(&work, doc);
    stale["sources"]["api"]["kind"] = json!(RETIRED);
    work.file(doc, stale.to_string());
    let before = work.read(doc);
    let refused = run_owned(&work, &refresh("v32.json", None), 3);
    assert!(
        notes(&refused).contains(&format!(
            "source api has kind {RETIRED}, which this ob does not support, and keeps it unless --kind names another; nothing was written"
        )) && notes(&refused).contains(&format!(
            "hint: review every binding on source api, then give --kind {KIND_32} --replace to change its kind deliberately"
        )),
        "{}",
        notes(&refused)
    );
    assert_eq!(work.read(doc), before);
    let migrated = run_owned(&work, &refresh("v32.json", Some(KIND_32)), 0);
    assert!(
        notes(&migrated).contains(&format!("kind changed from {RETIRED} to {KIND_32}")),
        "{}",
        notes(&migrated)
    );
    assert_eq!(kind(), KIND_32);
    work.run(&["source", "pull", doc, "api"], 0);
    assert_eq!(kind(), KIND_32);
}

#[test]
fn pull_with_add_writes_once_and_reports_both() {
    let work = Work::new();
    work.run(&["init", "doc.obi.json"], 0);
    let before = work.read("doc.obi.json");
    work.file(
        "api.yaml",
        tasks_yaml("3.1.0", Some("https://api.example.test/v1")),
    );
    let mut args = add_from("doc.obi.json", "api", "api.yaml");
    args.push("--pull".into());
    // A dry run shows both changes in one diff, and writes nothing.
    let mut dry = args.clone();
    dry.push("--dry-run".into());
    let shown = run_owned(&work, &dry, 0);
    let diff = String::from_utf8(shown.stdout.clone()).unwrap();
    assert!(
        diff.contains("+  \"sources\"") && diff.contains("+  \"bindings\""),
        "{diff}"
    );
    assert!(
        notes(&shown).contains("would add source api (")
            && notes(&shown).contains("; pull: would add"),
        "{}",
        notes(&shown)
    );
    assert_eq!(work.read("doc.obi.json"), before);
    // -F json adds the pull's report as pull.
    let mut json_dry = dry.clone();
    json_dry.extend(["-F".into(), "json".into()]);
    let report: Value = serde_json::from_slice(&run_owned(&work, &json_dry, 0).stdout).unwrap();
    assert_eq!(work.read("doc.obi.json"), before);
    assert_eq!(report["added"], json!(["api"]));
    assert_eq!(report["pull"]["sources"][0]["source"], "api");
    assert!(report["pull"]["sources"][0]["report"]["added"].is_array());
    let ops: Vec<&str> = report["patch"]
        .as_array()
        .unwrap()
        .iter()
        .map(|op| op["path"].as_str().unwrap())
        .collect();
    assert!(
        ops.contains(&"/sources") && ops.contains(&"/operations/listTasks"),
        "{ops:?}"
    );
    // One write: the source and what it offers.
    let added = run_owned(&work, &args, 0);
    assert!(
        !notes(&added).contains("hint: ob source pull"),
        "{}",
        notes(&added)
    );
    let doc = written(&work, "doc.obi.json");
    assert_eq!(doc["sources"]["api"]["kind"], KIND_31);
    assert!(doc["operations"]["listTasks"].is_object(), "{doc}");
    assert_eq!(doc["bindings"]["listTasks.api"]["source"], "api");
    work.run(&["source", "pull", "doc.obi.json", "api", "--check"], 0);
    // Pulled again with the same description, nothing changes.
    let again = run_owned(&work, &args, 0);
    assert!(
        notes(&again).contains("no change; pull: no change"),
        "{}",
        notes(&again)
    );
    // --pull works with --data too.
    work.run(&["init", "data.obi.json"], 0);
    work.file(
        "source.json",
        json!({"document": tasks_value("3.1.0", Some("https://api.example.test/v1"))}).to_string(),
    );
    work.run(
        &[
            "source",
            "add",
            "data.obi.json",
            "api",
            "--kind",
            KIND_31,
            "--data",
            "@source.json",
            "--pull",
        ],
        0,
    );
    assert!(written(&work, "data.obi.json")["bindings"]["listTasks.api"].is_object());
    // A document that does not conform is refused before anything is read.
    work.file(
        "draft.obi.json",
        r#"{"openbindings":"0.2.0","operations":{},"bindings":{"b":{"operation":"x","source":"y"}}}"#,
    );
    let draft = work.read("draft.obi.json");
    let mut args = add_from("draft.obi.json", "api", "missing.yaml");
    args.push("--pull".into());
    let refused = run_owned(&work, &args, 3);
    assert!(
        notes(&refused).contains("so its sources cannot be pulled"),
        "{}",
        notes(&refused)
    );
    assert_eq!(work.read("draft.obi.json"), draft);
}

/// Hold a call between reading its document and consuming its first input.
#[test]
fn a_call_racing_a_replacement_cannot_send_its_successors_sign_in() {
    let work = Work::new();
    let server = Server::start(|_| (204, None));
    write_bearer_call(&work, KIND_31, "3.1.0", &server.origin);
    work.run(
        &["context", "set", "call.obi.json", "api", "@context.json"],
        0,
    );
    let mut doc: Value = serde_json::from_str(&work.read("call.obi.json")).unwrap();
    let spec = &mut doc["sources"]["api"]["data"]["document"];
    spec["servers"][0]["url"] = json!(format!("{}/updated", server.origin));
    spec["paths"]["/read"]["get"]["parameters"] = json!([{
        "name": "page", "in": "query", "required": true, "schema": {"type": "string"}
    }]);
    work.file("new.json", spec.to_string());
    let mut child = work
        .ob(&[
            "invoke",
            "call.obi.json",
            "read",
            "--input",
            "-",
            "--frames",
            "--no-input",
            "--timeout",
            "15s",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // More than a pipe holds: once it is written, the call reads its input, which it
    // does after it has read its document.
    let mut writer = child.stdin.take().unwrap();
    writer.write_all(&vec![b' '; 1 << 20]).unwrap();
    work.run(
        &[
            "source",
            "add",
            "call.obi.json",
            "api",
            "--from",
            "new.json",
            "--replace",
            "--keep-context",
        ],
        0,
    );
    writer.write_all(br#"{"query":{"page":"one"}} "#).unwrap();
    drop(writer);
    let output = child.wait_with_output().unwrap();
    expect(&output, 3);
    let frame: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(frame["kind"], "error");
    assert_eq!(frame["error"]["code"], "ERR_REFUSED");
    assert!(notes(&output).contains("the call was not sent"));
    server.empty();

    // The replacement is usable after the person grants this use.
    work.run(
        &["context", "set", "call.obi.json", "api", "@context.json"],
        0,
    );
    work.run(
        &[
            "invoke",
            "call.obi.json",
            "read",
            "--input",
            r#"{"query":{"page":"one"}}"#,
            "--no-input",
        ],
        0,
    );
    let request = server.request();
    assert_eq!(request.line, "GET /updated/read?page=one HTTP/1.1");
    assert_eq!(request.field("authorization"), Some("Bearer test-token"));
    server.empty();
}

#[test]
fn keep_context_carries_the_stored_record_and_without_it_the_record_goes() {
    let work = Work::new();
    work.run(&["init", "doc.obi.json"], 0);
    let server = Some("https://api.example.test/v1");
    work.file("api.yaml", tasks_yaml("3.1.0", server));
    run_owned(&work, &add_from("doc.obi.json", "api", "api.yaml"), 0);
    work.file(
        "held.json",
        r#"{"server":{"url":"https://api.example.test/v1","variables":{}}}"#,
    );
    work.run(&["context", "set", "doc.obi.json", "api", "@held.json"], 0);
    let listed = |stale: Option<bool>| {
        let output = work.run(&["context", "list", "doc.obi.json", "-F", "json"], 0);
        let list: Value = serde_json::from_slice(&output.stdout).unwrap();
        let contexts = list["contexts"].as_array().unwrap();
        match stale {
            None => assert!(contexts.is_empty(), "{list}"),
            Some(stale) => {
                assert_eq!(contexts.len(), 1, "{list}");
                assert_eq!(contexts[0]["stale"], stale, "{list}");
            }
        }
    };
    listed(Some(false));
    let replace_said = |version: &str, extra: &[&str], code| {
        work.file("api.yaml", tasks_yaml(version, server));
        let mut args = add_from("doc.obi.json", "api", "api.yaml");
        args.extend(["--replace", "-F", "json"].map(str::to_owned));
        args.extend(extra.iter().map(|s| (*s).to_owned()));
        let output = run_owned(&work, &args, code);
        let report = serde_json::from_slice::<Value>(&output.stdout).unwrap();
        (report, notes(&output).to_owned())
    };
    let replace = |version: &str, extra: &[&str], code| replace_said(version, extra, code).0;
    // What would remove the record says how to keep it.
    let (_, said) = replace_said("3.1.1", &["--dry-run"], 0);
    assert!(
        said.contains("would be removed; ob context list doc.obi.json api shows it\nhint: --keep-context keeps the stored context that the new entry uses as before, without renewal tokens\n"),
        "{said}"
    );
    // A dry run says the record would be kept, and moves nothing.
    let report = replace("3.1.1", &["--keep-context", "--dry-run"], 0);
    assert_eq!(report["contextKept"], true, "{report}");
    assert!(report.get("contextRemoved").is_none(), "{report}");
    listed(Some(false));
    // Kept: the record now belongs to the new entry.
    let report = replace("3.1.1", &["--keep-context"], 0);
    assert_eq!(report["contextKept"], true, "{report}");
    assert!(report.get("contextRemoved").is_none(), "{report}");
    listed(Some(false));
    // A change of kind sets --keep-context aside, and says so.
    let (report, said) = replace_said("3.0.4", &["--keep-context"], 0);
    assert_eq!(report["contextRemoved"], true, "{report}");
    assert!(
        said.contains("warning: --keep-context keeps context only for a source whose kind stays the same, and source api changes from local.openapi-3.1.r4 to local.openapi-3.0.r4, so its stored context is removed\nhint: ob context set doc.obi.json api - stores context for the new entry\n"),
        "{said}"
    );
    listed(None);
    work.run(&["context", "set", "doc.obi.json", "api", "@held.json"], 0);
    // Without --keep-context and a terminal, today's rule: it goes, and the
    // hint says how to keep it.
    let (report, said) = replace_said("3.0.3", &[], 0);
    assert_eq!(report["contextRemoved"], true, "{report}");
    assert!(report.get("contextKept").is_none(), "{report}");
    assert!(
        said.contains(
            "hint: --keep-context keeps the stored context that the new entry uses as before, without renewal tokens\n"
        ),
        "{said}"
    );
    listed(None);
}

/// Decision panel 2026-12-02, round 2, row 78: --keep-context keeps the
/// choices stored for the source's operations with the rest.
#[test]
fn keep_context_keeps_the_choices_stored_for_operations() {
    let work = Work::new();
    work.run(&["init", "doc.obi.json"], 0);
    let server = Some("https://api.example.test/v1");
    work.file("api.yaml", tasks_yaml("3.1.0", server));
    let mut add = add_from("doc.obi.json", "api", "api.yaml");
    add.push("--pull".into());
    run_owned(&work, &add, 0);
    work.file(
        "held.json",
        r#"{"server":{"url":"https://api.example.test/v1","variables":{}}}"#,
    );
    let set = ["context", "set", "doc.obi.json", "api"];
    work.run(
        &[&set[..], &["--operation", "listTasks", "@held.json"]].concat(),
        0,
    );
    work.file("api.yaml", tasks_yaml("3.1.1", server));
    let mut replace = add_from("doc.obi.json", "api", "api.yaml");
    replace.extend(["--replace", "--keep-context"].map(str::to_owned));
    run_owned(&work, &replace, 0);
    let output = work.run(&["context", "list", "doc.obi.json", "-F", "json"], 0);
    let list: Value = serde_json::from_slice(&output.stdout).unwrap();
    let contexts = list["contexts"].as_array().unwrap();
    assert_eq!(contexts.len(), 1, "{list}");
    assert_eq!(contexts[0]["stale"], false, "{list}");
    assert!(
        contexts[0]["choices"]["listTasks"]["server"].is_object(),
        "{list}"
    );
}

#[test]
#[ignore = "requires a loopback socket for a service requiring gzip"]
fn invoke_reads_a_service_that_requires_gzip() {
    let work = Work::new();
    let server = Server::serve(|request| {
        if request.field("accept-encoding") != Some("gzip, identity") {
            return Reply::new(406, "gzip required");
        }
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        encoder.write_all(b"42").unwrap();
        Reply::new(200, encoder.finish().unwrap())
            .field("Content-Type", "application/json")
            .field("Content-Encoding", "gzip")
    });
    let operation = json!({"responses":{"200":{"description":"answer","content":{
        "application/json":{"schema":{"type":"integer"}}
    }}}});
    write_call(&work, KIND_31, "3.1.1", &server.origin, operation, "get");
    let output = work.run(INVOKE, 0);
    assert_eq!(String::from_utf8(output.stdout).unwrap().trim(), "42");
}

/// A description by URL, read as the OpenAPI kinds retrieve one: no Accept
/// of ob's own, redirects followed with the final URI as the location, and
/// only a complete 200 response.
#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn from_reads_a_description_by_url_as_the_kinds_retrieve_one() {
    let work = Work::new();
    work.run(&["init", "doc.obi.json"], 0);
    let yaml = tasks_yaml("3.1.0", Some("/v1"));
    let json = tasks_value("3.0.3", Some("https://api.example.test/v1")).to_string();
    let server = Server::serve(move |request| {
        let path = request.line.split(' ').nth(1).unwrap_or_default();
        match path {
            "/openapi.yaml" => Reply::new(200, yaml.clone()),
            "/openapi.json" => Reply::new(200, json.clone()),
            "/first" => Reply::new(302, vec![]).field("Location", "/second"),
            "/second" => Reply::new(307, vec![]).field("Location", "/specs/final.yaml#ignored"),
            "/specs/final.yaml" => Reply::new(200, yaml.clone()),
            // Both a complete document under a partial status and a
            // 10-byte range must stop at the HTTP status check.
            "/partial" => Reply::new(206, yaml.clone()),
            "/fragment" => Reply::new(206, br#"{"openapi""#.to_vec())
                .field("Content-Range", "bytes 0-9/100")
                .field("Content-Type", "application/json"),
            "/empty" => Reply::new(204, vec![]),
            "/coded" => Reply::new(200, yaml.clone()).field("Content-Encoding", "br"),
            "/private.json" => Reply::new(401, vec![]).field("WWW-Authenticate", "Bearer"),
            _ => Reply::new(404, vec![]),
        }
    });
    let origin = server.origin.clone();
    let url = |path: &str| format!("{origin}{path}");
    let add = |key: &str, path: &str, code| {
        let output = run_owned(&work, &add_from("doc.obi.json", key, &url(path)), code);
        let request = server.request();
        assert_eq!(
            request.line,
            format!("GET {} HTTP/1.1", path.split('#').next().unwrap())
        );
        (output, request)
    };

    // Naming a location does not authorize a fetch during invocation.
    // Even a working URL only gets read on explicit source ingestion.
    let location = document(
        KIND_31,
        json!({"location": url("/openapi.yaml")}),
        json!({"path":"/tasks","method":"get"}),
    );
    work.file("location.json", location.to_string());
    let refused = work.run(&["invoke", "location.json", "read"], 3);
    assert!(notes(&refused).contains("document-retrieval-unimplemented"));
    server.empty();

    // YAML and JSON, each with the URL that served it as its location.
    let (output, request) = add("yaml", "/openapi.yaml", 0);
    assert!(
        request.field("accept").is_none_or(|accept| accept == "*/*"),
        "{request:?}"
    );
    assert_eq!(request.field("accept-encoding"), Some("gzip, identity"));
    assert_eq!(request.field("authorization"), None);
    // A location resolves the relative server: no warning.
    assert!(
        !notes(&output).contains("has no location"),
        "{}",
        notes(&output)
    );
    add("json", "/openapi.json", 0);
    let doc = written(&work, "doc.obi.json");
    assert_eq!(doc["sources"]["yaml"]["kind"], KIND_31);
    assert_eq!(
        doc["sources"]["yaml"]["data"],
        json!({"document": tasks_value("3.1.0", Some("/v1")), "location": url("/openapi.yaml")})
    );
    assert_eq!(doc["sources"]["json"]["kind"], KIND_30);
    assert_eq!(
        doc["sources"]["json"]["data"]["location"],
        url("/openapi.json")
    );

    // A redirect chain: the location is the final URI, without a fragment.
    let (output, _) = add("moved", "/first", 0);
    assert_eq!(server.request().line, "GET /second HTTP/1.1");
    assert_eq!(server.request().line, "GET /specs/final.yaml HTTP/1.1");
    assert!(
        notes(&output).contains("added source moved"),
        "{}",
        notes(&output)
    );
    assert_eq!(
        written(&work, "doc.obi.json")["sources"]["moved"]["data"]["location"],
        url("/specs/final.yaml")
    );

    let before = work.read("doc.obi.json");
    for (path, said) in [
        (
            "/partial",
            "answered HTTP 206; ob reads a description only from a complete 200 response",
        ),
        (
            "/fragment",
            "answered HTTP 206; ob reads a description only from a complete 200 response",
        ),
        (
            "/empty",
            "answered HTTP 204; ob reads a description only from a complete 200 response",
        ),
        (
            "/coded",
            "the response has a content encoding ob does not decode",
        ),
        ("/missing.yaml", "/missing.yaml answered HTTP 404"),
    ] {
        let (output, _) = add("refused", path, 2);
        assert!(notes(&output).contains(said), "{path}: {}", notes(&output));
        assert_eq!(
            notes(&output)
                .contains("check the URL, or give a file with --from FILE --location URL"),
            path == "/missing.yaml",
            "{}",
            notes(&output)
        );
    }
    let absent = work.run(
        &[
            "source",
            "add",
            "doc.obi.json",
            "absent",
            "--from",
            "missing.yaml",
        ],
        2,
    );
    assert!(notes(&absent).contains("file missing.yaml does not exist"));
    assert!(!notes(&absent).contains("check the URL"));
    // Behind sign-in: the pipeline that fetches it with a tool that can.
    let (output, request) = add("private", "/private.json", 2);
    assert_eq!(request.field("authorization"), None);
    let private = url("/private.json");
    let (curl, token) = if cfg!(windows) {
        ("curl.exe", "$env:TOKEN")
    } else {
        ("curl", "$TOKEN")
    };
    assert!(
        notes(&output).contains("asks for sign-in (401), which ob does not supply")
            && notes(&output).contains(&format!(
                "{curl} -fsSL -H \"Authorization: Bearer {token}\" {private} |\n      ob source add doc.obi.json private --from - --location {private}"
            )),
        "{}",
        notes(&output)
    );
    assert_eq!(work.read("doc.obi.json"), before);
    server.empty();
}

#[test]
fn breaking_output_needs_its_own_apply_even_without_visible_callers() {
    for through_schema in [false, true] {
        let work = Work::new();
        let schema = json!({"type":"array","items":{"type":"integer"}});
        let reference = json!({"$ref":"#/components/schemas/Items"});
        let body = if through_schema {
            reference
        } else {
            schema.clone()
        };
        let mut source = api(
            "3.1.1",
            "https://service.example",
            json!({
                "/read":{"get":{"operationId":"read","responses":{"200":{"description":"List",
                "content":{"application/json":{"schema":body}}}}}}
            }),
        );
        source["components"] = json!({"schemas":{"Items":schema}});
        work.file("service.json", source.to_string());
        work.run(&["init", "doc.obi", "--name", "Trial"], 0);
        work.run(
            &[
                "source",
                "add",
                "doc.obi",
                "api",
                "--from",
                "service.json",
                "--pull",
            ],
            0,
        );
        let mut held: Value = serde_json::from_str(&work.read("doc.obi")).unwrap();
        let (pointer, entry) = if through_schema {
            ("/schemas/Items", "schemas/Items")
        } else {
            ("/operations/read/output", "bindings/read.api")
        };
        held.pointer_mut(pointer).unwrap()["minItems"] = json!(2);
        let before = held.to_string();
        work.file("doc.obi", &before);
        let pull = |args: &[&str], status| {
            work.run(
                &[&["source", "pull", "doc.obi", "api"][..], args].concat(),
                status,
            )
        };
        let named = format!("--apply={entry}");
        let check = pull(&["--check"], 1);
        assert!(notes(&check).contains(&named), "{}", notes(&check));
        for args in [
            &["--apply", "--dry-run"][..],
            &["--apply"],
            &["--apply", "-F", "json"],
        ] {
            pull(args, 0);
            assert_eq!(work.read("doc.obi"), before);
        }
        pull(&["--apply", &named], 0);
        let after: Value = serde_json::from_str(&work.read("doc.obi")).unwrap();
        assert_eq!(after.pointer(pointer), Some(&schema));
        pull(&["--check"], 0);
    }
}

#[test]
fn an_indeterminate_output_explains_the_lost_guarantee_and_waits_for_review() {
    let w = Work::new();
    let source = api(
        "3.1.1",
        "https://service.example",
        json!({"/read":{"get":{"operationId":"read",
      "responses":{"200":{"description":"List","content":{"application/json":{"schema":{"type":"array","items":{"type":"integer"}}}}}}}}}),
    );
    w.file("service.json", source.to_string());
    w.run(&["init", "doc.obi", "--name", "Demo"], 0);
    w.run(
        &[
            "source",
            "add",
            "doc.obi",
            "api",
            "--from",
            "service.json",
            "--pull",
        ],
        0,
    );
    let original = w.read("doc.obi");
    let mut doc: Value = serde_json::from_str(&original).unwrap();
    doc["operations"]["read"]["output"]["uniqueItems"] = json!(true);
    w.file("doc.obi", doc.to_string());
    let pull = |args: &[&str], code| {
        w.run(
            &[&["source", "pull", "doc.obi", "api"][..], args].concat(),
            code,
        )
    };
    let check = pull(&["--check"], 1);
    let message = String::from_utf8(check.stdout.clone()).unwrap();
    for term in [
        "uniqueItems",
        "output compatibility is indeterminate",
        "duplicate items",
    ] {
        assert!(message.contains(term), "{message}");
    }
    assert!(!message.contains("incompatible"), "{message}");
    assert!(notes(&check).contains("--apply=bindings/read.api"));
    let bulk = pull(&["--apply", "-F", "json"], 0);
    let report: Value = serde_json::from_slice(&bulk.stdout).unwrap();
    assert_eq!(
        report["sources"][0]["compatibility"][0]["verdict"],
        "indeterminate"
    );
    assert_eq!(w.read("doc.obi"), doc.to_string());
    pull(&["--apply=bindings/read.api"], 0);
    assert_eq!(
        serde_json::from_str::<Value>(&w.read("doc.obi")).unwrap(),
        serde_json::from_str::<Value>(&original).unwrap()
    );
    pull(&["--check"], 0);
}

// ---- Swagger 2.0: a PATCH body in either of two declared media types

const MERGE_PATCH: &str = "application/merge-patch+json";
const JSON_PATCH: &str = "application/json-patch+json";
/// Both orders of the two declarations: neither order may decide.
const PATCH_ORDERS: [[&str; 2]; 2] = [[MERGE_PATCH, JSON_PATCH], [JSON_PATCH, MERGE_PATCH]];
const PATCH_DOC: &str = "patch.obi.json";

/// A Swagger 2.0 description whose PATCH requires a body in any media type
/// of `consumes`, beside a GET of the same item that takes no body.
fn patch_swagger(scheme: &str, host: &str, consumes: &[&str]) -> Value {
    let id = json!({"name":"id","in":"path","required":true,"type":"string"});
    json!({
        "swagger":"2.0","info":{"title":"Glazes","version":"1"},
        "host":host,"basePath":"/v1","schemes":[scheme],
        "paths":{"/items/{id}":{
            "get":{"operationId":"readItem","parameters":[id.clone()],
                "responses":{"204":{"description":"Done"}}},
            "patch":{"operationId":"patchItem","consumes":consumes,
                "parameters":[id,{"name":"change","in":"body","required":true,"schema":{}}],
                "responses":{"204":{"description":"Done"}}}
        }}
    })
}

/// A new PATCH_DOC with `spec` added from swagger.json and pulled.
fn add_patch_source(work: &Work, spec: &Value) -> Value {
    work.run(&["init", PATCH_DOC], 0);
    work.file("swagger.json", spec.to_string());
    let mut add = add_from(PATCH_DOC, "api", "swagger.json");
    add.push("--pull".into());
    run_owned(work, &add, 0);
    written(work, PATCH_DOC)
}

/// The keys of the bindings whose data names `method`, in any case, or as an
/// additional method.
fn bound_by(doc: &Value, method: &str) -> Vec<String> {
    doc["bindings"]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(_, binding)| {
            let data = &binding["data"];
            (data["method"]
                .as_str()
                .or(data["additionalMethod"].as_str()))
            .is_some_and(|named| named.eq_ignore_ascii_case(method))
        })
        .map(|(key, _)| key.clone())
        .collect()
}

/// The author's own binding of the PATCH, choosing JSON Merge Patch.
fn author_merge_patch(work: &Work) {
    let mut obi = written(work, PATCH_DOC);
    obi["operations"]["mergeItem"] = json!({});
    obi["bindings"]["mergeItem.author"] = json!({"operation":"mergeItem","source":"api",
        "data":{"path":"/items/{id}","method":"patch","media":MERGE_PATCH}});
    work.file(PATCH_DOC, obi.to_string());
}

/// Refresh the source from a description whose PATCH declares JSON Patch alone.
fn drop_merge_patch(work: &Work, scheme: &str, host: &str) -> Output {
    let spec = patch_swagger(scheme, host, &[JSON_PATCH]);
    work.file("swagger.json", spec.to_string());
    let mut refresh = add_from(PATCH_DOC, "api", "swagger.json");
    refresh.push("--replace".into());
    run_owned(work, &refresh, 0)
}

/// Two declared body media types leave a Swagger 2.0 PATCH's request
/// undetermined, in either order: pull writes no binding for it and its
/// report accounts for it, while the GET beside it is bound as usual. A
/// refresh that swaps the order changes neither.
#[test]
fn a_swagger_patch_with_two_body_media_gets_no_pulled_binding() {
    for consumes in PATCH_ORDERS {
        let work = Work::new();
        let spec = patch_swagger("https", "api.example.test", &consumes);
        let obi = add_patch_source(&work, &spec);
        let source = &obi["sources"]["api"];
        assert_eq!(source["kind"], KIND_20, "{consumes:?}");
        assert_eq!(source["data"]["document"], spec, "{consumes:?}");
        assert!(bound_by(&obi, "patch").is_empty(), "{consumes:?}: {obi}");
        assert_eq!(
            bound_by(&obi, "get"),
            ["readItem.api"],
            "{consumes:?}: {obi}"
        );
        assert_eq!(
            obi["bindings"]["readItem.api"]["data"]["path"],
            "/items/{id}"
        );
        let check = work.run(
            &["source", "pull", PATCH_DOC, "api", "--check", "-F", "json"],
            0,
        );
        let report: Value = serde_json::from_slice(&check.stdout).unwrap();
        let pulled = &report["sources"][0];
        assert_eq!(pulled["source"], "api", "{report}");
        let get = pulled["report"]["existing"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|entry| entry["binding"] == "readItem.api");
        assert_eq!(
            get.map(|entry| &entry["status"]),
            Some(&json!("current")),
            "{report}"
        );
        // Not silently: the report names the PATCH it left unbound.
        let said = pulled["report"].to_string();
        assert!(
            said.contains("patchItem") || said.contains("PATCH"),
            "{consumes:?}: {report}"
        );
        let mut swapped = consumes;
        swapped.reverse();
        let spec = patch_swagger("https", "api.example.test", &swapped);
        work.file("swagger.json", spec.to_string());
        let mut refresh = add_from(PATCH_DOC, "api", "swagger.json");
        refresh.extend(["--replace".into(), "--pull".into()]);
        run_owned(&work, &refresh, 0);
        let refreshed = written(&work, PATCH_DOC);
        assert_eq!(refreshed["sources"]["api"]["data"]["document"], spec);
        assert!(
            bound_by(&refreshed, "patch").is_empty(),
            "{swapped:?}: {refreshed}"
        );
        assert_eq!(
            refreshed["bindings"]["readItem.api"],
            obi["bindings"]["readItem.api"]
        );
    }
}

/// An author's binding can choose one of the two types, which preflight
/// accepts without sending anything. When a refresh removes the chosen
/// type, the binding keeps it and is refused: the type left never takes
/// its place.
#[test]
fn an_authored_swagger_patch_media_is_kept_and_refused_once_undeclared() {
    for consumes in PATCH_ORDERS {
        let work = Work::new();
        add_patch_source(
            &work,
            &patch_swagger("https", "api.example.test", &consumes),
        );
        author_merge_patch(&work);
        let preflight = [
            "invoke",
            PATCH_DOC,
            "mergeItem",
            "--binding",
            "mergeItem.author",
            "--preflight",
        ];
        let ready: Value = serde_json::from_slice(&work.run(&preflight, 0).stdout).unwrap();
        assert_eq!(ready["binding"], "mergeItem.author", "{consumes:?}");
        let refreshed = drop_merge_patch(&work, "https", "api.example.test");
        assert!(
            notes(&refreshed).contains("mergeItem.author"),
            "{}",
            notes(&refreshed)
        );
        let obi = written(&work, PATCH_DOC);
        assert_eq!(
            obi["bindings"]["mergeItem.author"]["data"]["media"],
            MERGE_PATCH
        );
        assert_eq!(bound_by(&obi, "patch"), ["mergeItem.author"], "{obi}");
        let validated = work.run(&["validate", PATCH_DOC, "--kinds", "-F", "json"], 1);
        let report = String::from_utf8(validated.stdout).unwrap();
        assert!(
            report.contains("/bindings/mergeItem.author/data/media"),
            "{report}"
        );
        let refused = work.run(&preflight, 2);
        let said = notes(&refused);
        assert!(
            said.contains("ERR_BINDING_NOT_FOUND") && said.contains("mergeItem.author"),
            "{said}"
        );
    }
}

/// On a loopback service, the authored binding sends the PATCH the author
/// chose and the pulled GET its own request, and nothing else. Once a
/// refresh removes the chosen type, the call is refused before any request.
#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn an_authored_swagger_patch_sends_the_chosen_media_and_nothing_once_undeclared() {
    let server = Server::start(|_| (204, None));
    let host = server.origin.strip_prefix("http://").unwrap().to_owned();
    for consumes in PATCH_ORDERS {
        let work = Work::new();
        add_patch_source(&work, &patch_swagger("http", &host, &consumes));
        author_merge_patch(&work);
        let call = |args: &[&str]| {
            work.ob(&[&["invoke", PATCH_DOC][..], args, &["--timeout", "8s"]].concat())
                .output()
                .unwrap()
        };
        expect(&call(&["readItem", "--input", r#"{"id":"7"}"#]), 0);
        assert_eq!(server.request().line, "GET /v1/items/7 HTTP/1.1");
        let merge = [
            "mergeItem",
            "--binding",
            "mergeItem.author",
            "--input",
            r#"{"path":{"id":"7"},"body":{"title":"Glaze"}}"#,
        ];
        expect(&call(&merge), 0);
        let sent = server.request();
        assert_eq!(sent.line, "PATCH /v1/items/7 HTTP/1.1", "{consumes:?}");
        assert_eq!(sent.field("content-type"), Some(MERGE_PATCH), "{sent:?}");
        assert_eq!(sent.body, br#"{"title":"Glaze"}"#);
        server.empty();
        drop_merge_patch(&work, "http", &host);
        let refused = call(&merge);
        assert!(!refused.status.success(), "{}", notes(&refused));
        assert!(
            notes(&refused).contains("mergeItem.author"),
            "{}",
            notes(&refused)
        );
        server.empty();
    }
}

// ---- OpenAPI 3.x: a PATCH body whose media type the binding chooses (PD-1)

const PATCH_ORIGIN: &str = "https://api.example.test/v1";
/// Pairs of declared body media types that leave a PATCH body open, each in
/// both orders: neither order may decide.
const PATCH_PAIRS: [[&str; 2]; 4] = [
    [JSON_PATCH, "text/plain"],
    ["text/plain", JSON_PATCH],
    [MERGE_PATCH, JSON_PATCH],
    [JSON_PATCH, MERGE_PATCH],
];
const CHANGE: &[&str] = &[
    "invoke",
    PATCH_DOC,
    "changeItem",
    "--binding",
    "changeItem.author",
];

/// Each OpenAPI 3 edition's kind, with a version of it.
fn patch_editions() -> [(&'static str, &'static str); 3] {
    [
        (KIND_30, "3.0.4"),
        (KIND_31, "3.1.1"),
        (openbindings_openapi::KIND_32, "3.2.0"),
    ]
}

/// A schema for a PATCH body in `media`.
fn patch_body_schema(media: &str) -> Value {
    match media {
        JSON_PATCH => json!({"type":"array","items":{"type":"object"}}),
        "text/plain" => json!({"type":"string"}),
        _ => json!({"type":"object"}),
    }
}

/// The text of an OpenAPI `version` description whose PATCH, `required` or
/// not, takes a body in each media type of `content` in that order, beside a
/// GET of the same item that takes none.
fn patch_api(version: &str, origin: &str, content: &[&str], required: bool) -> String {
    body_api(version, origin, "patch", content, required)
}

/// The same with `method`, one an OpenAPI 3.2 Path Item takes under
/// `additionalOperations` when it is in capitals.
fn body_api(version: &str, origin: &str, method: &str, content: &[&str], required: bool) -> String {
    let id = json!({"name":"id","in":"path","required":true,"schema":{"type":"string"}});
    let operation = json!({"operationId":"patchItem","parameters":[id],
        "requestBody":{"required":required,"content":{}},
        "responses":{"204":{"description":"Done"}}});
    let mut item = json!({
        "get":{"operationId":"readItem","parameters":[id],
            "responses":{"204":{"description":"Done"}}}});
    if method == method.to_ascii_uppercase() {
        item["additionalOperations"] = json!({(method):operation});
    } else {
        item[method] = operation;
    }
    let spec = api(version, origin, json!({"/items/{id}":item}));
    // Written out by hand, since a Value need not keep the declaration order.
    let content: Vec<String> = content
        .iter()
        .map(|media| {
            let schema = json!({"schema":patch_body_schema(media)});
            format!("{}:{schema}", json!(media))
        })
        .collect();
    spec.to_string().replacen(
        r#""content":{}"#,
        &format!(r#""content":{{{}}}"#, content.join(",")),
        1,
    )
}

/// A new PATCH_DOC with the description `text` added from api.json and pulled.
fn add_patch_api(work: &Work, text: &str) -> Value {
    work.run(&["init", PATCH_DOC], 0);
    work.file("api.json", text);
    let mut add = add_from(PATCH_DOC, "api", "api.json");
    add.push("--pull".into());
    run_owned(work, &add, 0);
    written(work, PATCH_DOC)
}

/// Refresh the source from the description `text`, and pull if `pull`.
fn refresh_patch_api(work: &Work, text: &str, pull: bool) -> Output {
    work.file("api.json", text);
    let mut refresh = add_from(PATCH_DOC, "api", "api.json");
    refresh.push("--replace".into());
    if pull {
        refresh.push("--pull".into());
    }
    run_owned(work, &refresh, 0)
}

/// The author's own binding of the PATCH, choosing `media` where given.
fn author_patch(work: &Work, media: Option<&str>) {
    author_body(work, "patch", media);
}

/// The author's own binding of the operation under `method`.
fn author_body(work: &Work, method: &str, media: Option<&str>) {
    let mut obi = written(work, PATCH_DOC);
    obi["operations"]["changeItem"] = json!({});
    let named = match method == method.to_ascii_uppercase() {
        true => "additionalMethod",
        false => "method",
    };
    let mut data = json!({"path":"/items/{id}",(named):method});
    if let Some(media) = media {
        data["media"] = json!(media);
    }
    obi["bindings"]["changeItem.author"] =
        json!({"operation":"changeItem","source":"api","data":data});
    work.file(PATCH_DOC, obi.to_string());
}

/// The media the author's binding names.
fn authored_media(work: &Work) -> Value {
    written(work, PATCH_DOC)["bindings"]["changeItem.author"]["data"]["media"].clone()
}

/// A call through the author's binding with `input` is refused before any
/// request: the binding is passed over or refuses the body, and no client
/// cause is reported.
fn refused_unsent(work: &Work, input: &str) {
    let args = [CHANGE, &["--input", input, "--timeout", "8s", "-Fjson"]].concat();
    let output = work.ob(&args).output().unwrap();
    let said = notes(&output);
    assert!(matches!(output.status.code(), Some(2 | 3)), "{said}");
    let report: Value = serde_json::from_str(said.lines().last().unwrap()).unwrap();
    assert!(
        report["code"] == "ERR_REFUSED" || report["code"] == "ERR_BINDING_NOT_FOUND",
        "{said}"
    );
    assert_eq!(report["mayHaveTakenEffect"], false, "{said}");
    assert!(report["diagnostic"]["clientCause"].is_null(), "{said}");
    assert!(said.contains("changeItem.author"), "{said}");
}

/// The request a call through the author's binding with `input` sent.
fn sent_change(work: &Work, server: &Server, input: &str) -> Request {
    let args = [CHANGE, &["--input", input, "--timeout", "8s"]].concat();
    expect(&work.ob(&args).output().unwrap(), 0);
    server.request()
}

const MERGE_INPUT: &str = r#"{"path":{"id":"7"},"body":{"title":"Glaze"}}"#;
const PATCH_INPUT: &str =
    r#"{"path":{"id":"7"},"body":[{"op":"replace","path":"/title","value":"Glaze"}]}"#;

/// A sole media range, or two declared types, leave a 3.x PATCH body open
/// in either order: pull writes no binding for it and its report explains
/// the choice of media, while the GET beside it is bound as usual. A
/// binding of the author's without media is refused the body before any
/// request, and one that names a declared type passes preflight.
#[test]
fn a_3x_patch_body_left_open_needs_the_bindings_media_before_any_request() {
    let ranges = [["*/*"], ["application/*"]];
    let pairs = PATCH_PAIRS;
    let cases: Vec<(&[&str], &str)> = ranges
        .iter()
        .map(|range| (&range[..], "application/json"))
        .chain(pairs.iter().map(|pair| (&pair[..], pair[0])))
        .collect();
    for (kind, version) in patch_editions() {
        for &(content, chosen) in &cases {
            let work = Work::new();
            let obi = add_patch_api(&work, &patch_api(version, PATCH_ORIGIN, content, true));
            let case = format!("{version} {content:?}");
            assert_eq!(obi["sources"]["api"]["kind"], kind, "{case}");
            assert!(bound_by(&obi, "patch").is_empty(), "{case}: {obi}");
            assert_eq!(bound_by(&obi, "get"), ["readItem.api"], "{case}: {obi}");
            let check = work.run(
                &["source", "pull", PATCH_DOC, "api", "--check", "-F", "json"],
                0,
            );
            let said = String::from_utf8(check.stdout).unwrap();
            assert!(
                said.contains("patchItem") && said.contains("media"),
                "{case}: {said}"
            );
            author_patch(&work, None);
            refused_unsent(&work, MERGE_INPUT);
            author_patch(&work, Some(chosen));
            work.run(&[CHANGE, &["--preflight"]].concat(), 0);
        }
    }
}

/// The same choice under another method: a patch document type beside another
/// type under POST and PUT, and in 3.2 every body of a QUERY or an additional
/// method whose type the description leaves open. A sole type, and types that
/// leave the effect of an ordinary method alone, need no media.
#[test]
fn a_body_whose_type_decides_its_effect_needs_the_bindings_media_under_other_methods() {
    let beside: &[&[&str]] = &[
        &[JSON_PATCH, "text/plain"],
        &["text/plain", JSON_PATCH],
        &["application/json", MERGE_PATCH],
        &["application/xml-patch+xml", "application/json"],
    ];
    let open: &[&[&str]] = &[
        &["*/*"],
        &["application/*"],
        &["application/json", "text/plain"],
    ];
    let settled: &[&[&str]] = &[&["application/json"], &[JSON_PATCH]];
    let ordinary: &[&[&str]] = &[&["application/json", "text/plain"]];
    for (_, version) in patch_editions() {
        let mut cases = vec![];
        let methods: &[&str] = match version.starts_with("3.1") {
            true => &["post", "put"],
            false => &["post"],
        };
        for &method in methods {
            cases.extend(beside.iter().map(|content| (method, *content, true)));
            let sent = settled.iter().chain(ordinary);
            cases.extend(sent.map(|content| (method, *content, false)));
        }
        if version.starts_with("3.2") {
            for method in ["query", "COPY"] {
                let chosen = beside.iter().chain(open);
                cases.extend(chosen.map(|content| (method, *content, true)));
                cases.extend(settled.iter().map(|content| (method, *content, false)));
            }
        }
        for (method, content, chooses) in cases {
            let case = format!("{version} {method} {content:?}");
            let work = Work::new();
            let text = body_api(version, PATCH_ORIGIN, method, content, true);
            let obi = add_patch_api(&work, &text);
            let pulled = bound_by(&obi, method);
            let preflight = [CHANGE, &["--preflight"]].concat();
            if !chooses {
                assert_eq!(pulled, ["patchItem.api"], "{case}: {obi}");
                author_body(&work, method, None);
                work.run(&preflight, 0);
                continue;
            }
            assert!(pulled.is_empty(), "{case}: {obi}");
            let check = work.run(
                &["source", "pull", PATCH_DOC, "api", "--check", "-F", "json"],
                0,
            );
            let said = String::from_utf8(check.stdout).unwrap();
            assert!(
                said.contains("patchItem") && said.contains("media"),
                "{case}: {said}"
            );
            // Preflight sees a required body coming.
            author_body(&work, method, None);
            let refused = work.run(&preflight, 3);
            let said = notes(&refused);
            assert!(said.contains("media"), "{case}: {said}");
            refused_unsent(&work, MERGE_INPUT);
            // A call can leave an optional body out.
            let text = body_api(version, PATCH_ORIGIN, method, content, false);
            refresh_patch_api(&work, &text, false);
            // A QUERY always has one.
            work.run(&preflight, if method == "query" { 3 } else { 0 });
            refused_unsent(&work, MERGE_INPUT);
            let named = if content[0].contains('*') {
                "application/json"
            } else {
                content[0]
            };
            author_body(&work, method, Some(named));
            if !named.contains("xml") {
                work.run(&preflight, 0);
            }
        }
    }
}

/// Without media, the author's binding of an optional PATCH body passes
/// preflight, since a call can leave the body out, and a call that supplies
/// the body is refused before any request. A refresh and pull keep the media
/// a binding chose, in either order of the declarations. Once a refresh
/// withdraws it, the binding keeps its media and still passes preflight. The
/// pull check reports it unassessed for its media, with a remedy at the
/// binding's media, and writes nothing. A call that supplies the body is
/// refused: the type left never takes its place.
#[test]
fn a_3x_optional_patch_media_survives_refresh_and_pull_check_reports_its_withdrawal() {
    for (_, version) in patch_editions() {
        for pair in [[JSON_PATCH, "text/plain"], ["text/plain", JSON_PATCH]] {
            let work = Work::new();
            let case = format!("{version} {pair:?}");
            add_patch_api(&work, &patch_api(version, PATCH_ORIGIN, &pair, false));
            let preflight = [CHANGE, &["--preflight"]].concat();
            author_patch(&work, None);
            work.run(&preflight, 0);
            refused_unsent(&work, PATCH_INPUT);
            author_patch(&work, Some(JSON_PATCH));
            work.run(&preflight, 0);
            let mut swapped = pair;
            swapped.reverse();
            refresh_patch_api(
                &work,
                &patch_api(version, PATCH_ORIGIN, &swapped, false),
                true,
            );
            assert_eq!(authored_media(&work), JSON_PATCH, "{case}");
            work.run(&preflight, 0);
            refresh_patch_api(
                &work,
                &patch_api(version, PATCH_ORIGIN, &["text/plain"], false),
                false,
            );
            assert_eq!(authored_media(&work), JSON_PATCH, "{case}");
            let before = work.read(PATCH_DOC);
            let check = work.run(
                &["source", "pull", PATCH_DOC, "api", "--check", "-F", "json"],
                1,
            );
            assert_eq!(work.read(PATCH_DOC), before, "{case}");
            let report: Value = serde_json::from_slice(&check.stdout).unwrap();
            let entry = report["sources"][0]["report"]["existing"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|entry| entry["binding"] == "changeItem.author")
                .unwrap_or_else(|| panic!("{case}: {report}"));
            assert_eq!(entry["status"], "unassessed", "{case}: {entry}");
            assert_eq!(
                entry["reasonCode"], "openbindings.openapi.media-unmatched",
                "{case}: {entry}"
            );
            let remedy = &entry["details"]["remedy"];
            assert_eq!(remedy["kind"], "bindingData", "{case}: {entry}");
            assert_eq!(remedy["target"], "/media", "{case}: {entry}");
            work.run(&preflight, 0);
            refused_unsent(&work, PATCH_INPUT);
        }
    }
}

/// A DELETE whose description no longer declares the author's request media.
/// Pull reports the binding at its media and offers no proposal, so applying
/// every proposal cannot move the call to the type that is left. The binding
/// has either its own input map or native input. With an optional body the
/// binding still serves calls that leave the body out, so the check gives no
/// verdict (exit 4). With a required body it refuses every call, a definite
/// no (exit 1). Neither run changes the document.
#[test]
fn a_3x_delete_media_the_description_withdrew_is_reported_and_never_replaced() {
    const CHOSEN: &str = "application/vnd.notes+json";
    for (kind, version) in [(KIND_31, "3.1.1"), (openbindings_openapi::KIND_32, "3.2.0")] {
        for (required, status) in [(false, 4), (true, 1)] {
            for member in [Some("change"), None] {
                let work = Work::new();
                let case = format!("{version} required={required} {member:?}");
                let described = api(
                    version,
                    PATCH_ORIGIN,
                    json!({"/items":{"delete":{"operationId":"read",
                        "requestBody":{"required":required,
                            "content":{"application/json":{"schema":{"type":"object"}}}},
                        "responses":{"204":{"description":"Done"}}}}}),
                );
                let mut data = json!({"path":"/items", "method":"delete", "media":CHOSEN});
                if let Some(member) = member {
                    data["input"] = json!({"body":member});
                }
                let doc = document(kind, json!({"document":described}), data).to_string();
                work.file("doc.obi", &doc);
                let pull = |more: &[&str], code| {
                    let args = [&["source", "pull", "doc.obi", "api"][..], more].concat();
                    let output = work.run(&args, code);
                    assert_eq!(work.read("doc.obi"), doc, "{case} {more:?}");
                    output
                };
                let check = pull(&["--check", "-F", "json"], status);
                let report: Value = serde_json::from_slice(&check.stdout).unwrap();
                let entry = &report["sources"][0]["report"]["existing"][0];
                assert_eq!(entry["status"], "unassessed", "{case}: {entry}");
                assert_eq!(
                    entry["reasonCode"], "openbindings.openapi.media-unmatched",
                    "{case}: {entry}"
                );
                assert_eq!(
                    entry["details"]["remedy"]["target"], "/media",
                    "{case}: {entry}"
                );
                assert!(entry["proposal"].is_null(), "{case}: {entry}");
                let shown = String::from_utf8(pull(&["--check"], status).stdout).unwrap();
                let applied = notes(&pull(&["--apply"], 0)).to_owned();
                for said in [shown, applied] {
                    assert!(
                        said.contains("bindings/read.http") && said.contains(CHOSEN),
                        "{case}: {said}"
                    );
                }
            }
        }
    }
}

/// Once a refresh withdraws the media chosen for a required PATCH body, in
/// either order of the declarations, the refresh names the binding, which
/// keeps its media. The kind check finds it at its media, preflight refuses
/// it and says why, and a call is refused: the type left never takes its
/// place.
#[test]
fn a_3x_required_patch_media_withdrawn_by_refresh_is_named_and_refused() {
    for (_, version) in patch_editions() {
        for pair in [[JSON_PATCH, "text/plain"], ["text/plain", JSON_PATCH]] {
            let work = Work::new();
            let case = format!("{version} {pair:?}");
            add_patch_api(&work, &patch_api(version, PATCH_ORIGIN, &pair, true));
            let preflight = [CHANGE, &["--preflight"]].concat();
            author_patch(&work, Some(JSON_PATCH));
            work.run(&preflight, 0);
            let refreshed = refresh_patch_api(
                &work,
                &patch_api(version, PATCH_ORIGIN, &["text/plain"], true),
                false,
            );
            assert!(
                notes(&refreshed).contains("changeItem.author"),
                "{case}: {}",
                notes(&refreshed)
            );
            assert_eq!(authored_media(&work), JSON_PATCH, "{case}");
            let validated = work.run(&["validate", PATCH_DOC, "--kinds", "-F", "json"], 1);
            let report = String::from_utf8(validated.stdout).unwrap();
            assert!(
                report.contains("/bindings/changeItem.author/data/media"),
                "{case}: {report}"
            );
            let refused = work.run(&preflight, 2);
            let said = notes(&refused);
            for fragment in ["ERR_BINDING_NOT_FOUND", "changeItem.author", "media"] {
                assert!(said.contains(fragment), "{case}: {said}");
            }
            refused_unsent(&work, PATCH_INPUT);
        }
    }
}

/// A binding without media sends a PATCH body in the sole concrete format
/// the description declares. A refresh that swaps that format between JSON
/// Merge Patch and JSON Patch, in an otherwise identical description, changes
/// what the binding sends. The replace names the binding and both formats on
/// one line, with --pull or without, and leaves its data as the author wrote
/// it. A refresh that keeps the format reports no such change.
#[test]
fn automatic_patch_change_of_the_sole_format_is_named_by_the_refresh() {
    let named = |output: &Output| {
        notes(output).lines().any(|line| {
            ["changeItem.author", MERGE_PATCH, JSON_PATCH]
                .iter()
                .all(|part| line.contains(part))
        })
    };
    for (_, version) in patch_editions() {
        for pull in [false, true] {
            let work = Work::new();
            let case = format!("{version} pull {pull}");
            let merge = patch_api(version, PATCH_ORIGIN, &[MERGE_PATCH], true);
            add_patch_api(&work, &merge);
            author_patch(&work, None);
            work.run(&[CHANGE, &["--preflight"]].concat(), 0);
            let same = merge.replacen(r#""version":"1""#, r#""version":"2""#, 1);
            assert_ne!(same, merge, "{case}");
            let kept = refresh_patch_api(&work, &same, pull);
            assert!(!named(&kept), "{case}: {}", notes(&kept));
            let swapped = same.replacen(MERGE_PATCH, JSON_PATCH, 1);
            let changed = refresh_patch_api(&work, &swapped, pull);
            assert!(named(&changed), "{case}: {}", notes(&changed));
            assert_eq!(
                written(&work, PATCH_DOC)["bindings"]["changeItem.author"]["data"],
                json!({"path":"/items/{id}","method":"patch"}),
                "{case}"
            );
        }
    }
}

/// In Swagger 2.0 a string body under a sole `*/*` needs `media` whatever the
/// method, where an object goes as JSON.
#[test]
fn swagger_refresh_reports_a_body_that_now_needs_an_explicit_choice() {
    for method in ["post", "delete"] {
        let work = Work::new();
        let mut source = patch_swagger("https", "api.example.test", &["*/*"]);
        let path = source["paths"]["/items/{id}"].as_object_mut().unwrap();
        let mut item = path.remove("patch").unwrap();
        item["parameters"][1]["schema"] = json!({"type":"object"});
        path.insert(method.to_owned(), item);
        let doc = add_patch_source(&work, &source);
        let bindings = bound_by(&doc, method);
        assert_eq!(bindings.len(), 1, "{method}");
        let key = &bindings[0];
        assert!(doc["bindings"][key]["data"].get("media").is_none());
        let before = work.read(PATCH_DOC);
        source["paths"]["/items/{id}"][method]["parameters"][1]["schema"] =
            json!({"type":"string"});
        work.file("swagger.json", source.to_string());
        let mut dry = add_from(PATCH_DOC, "api", "swagger.json");
        dry.extend(["--replace".into(), "--dry-run".into()]);
        let dry = run_owned(&work, &dry, 0);
        assert!(
            names_format_change(&dry, key, "application/json", LEFT_OPEN),
            "{method}: {}",
            notes(&dry)
        );
        assert_eq!(work.read(PATCH_DOC), before, "{method}");
    }
}

/// Whether the replace in `output` names `binding` for a change of its
/// automatic format from JSON Merge Patch to JSON Patch.
fn merge_to_json_patch(output: &Output, binding: &str) -> bool {
    let line = format!("binding {binding} from {MERGE_PATCH} to {JSON_PATCH}");
    notes(output).lines().any(|said| said.contains(&line))
}

/// A dry run of a refresh that swaps the sole PATCH format says the format
/// would change and writes nothing. Once the binding names its media, the
/// same refresh reports the withdrawn media and names no change of format,
/// and the media stays. A PUT whose sole format changes the same way is
/// named too. Swagger 2.0 names the change of its sole consumes type as 3.x does.
#[test]
fn a_refresh_names_automatic_patch_and_put_format_changes() {
    for (_, version) in patch_editions() {
        let work = Work::new();
        let merge = patch_api(version, PATCH_ORIGIN, &[MERGE_PATCH], true);
        let swapped = merge.replacen(MERGE_PATCH, JSON_PATCH, 1);
        add_patch_api(&work, &merge);
        author_patch(&work, None);
        let before = work.read(PATCH_DOC);
        work.file("api.json", &swapped);
        let mut dry = add_from(PATCH_DOC, "api", "api.json");
        dry.extend(["--replace".into(), "--dry-run".into()]);
        let dry = run_owned(&work, &dry, 0);
        let said = notes(&dry);
        assert!(
            merge_to_json_patch(&dry, "changeItem.author"),
            "{version}: {said}"
        );
        assert!(
            said.contains("the source add would change the request body format of"),
            "{version}: {said}"
        );
        assert_eq!(work.read(PATCH_DOC), before, "{version}");

        author_patch(&work, Some(MERGE_PATCH));
        let refreshed = refresh_patch_api(&work, &swapped, false);
        let said = notes(&refreshed);
        assert!(said.contains("changeItem.author"), "{version}: {said}");
        assert!(
            !merge_to_json_patch(&refreshed, "changeItem.author"),
            "{version}: {said}"
        );
        assert_eq!(authored_media(&work), MERGE_PATCH, "{version}");

        let work = Work::new();
        let put = merge.replacen(r#""patch":"#, r#""put":"#, 1);
        assert_ne!(put, merge, "{version}");
        add_patch_api(&work, &put);
        let mut obi = written(&work, PATCH_DOC);
        obi["operations"]["changeItem"] = json!({});
        obi["bindings"]["changeItem.author"] = json!({"operation":"changeItem","source":"api",
            "data":{"path":"/items/{id}","method":"put"}});
        work.file(PATCH_DOC, obi.to_string());
        let swapped = put.replacen(MERGE_PATCH, JSON_PATCH, 1);
        let refreshed = refresh_patch_api(&work, &swapped, false);
        let said = notes(&refreshed);
        assert!(
            merge_to_json_patch(&refreshed, "changeItem.author"),
            "{version}: {said}"
        );
    }
    let work = Work::new();
    add_patch_source(
        &work,
        &patch_swagger("https", "api.example.test", &[MERGE_PATCH]),
    );
    author_patch(&work, None);
    let refreshed = drop_merge_patch(&work, "https", "api.example.test");
    assert!(
        merge_to_json_patch(&refreshed, "changeItem.author"),
        "{}",
        notes(&refreshed)
    );
}

#[test]
fn a_refresh_compares_implicit_wildcard_choices_before_replacing_the_source() {
    for (_, version) in patch_editions() {
        let work = Work::new();
        let post = patch_api(version, PATCH_ORIGIN, &["*/*"], false).replacen(
            r#""patch":"#,
            r#""post":"#,
            1,
        );
        add_patch_api(&work, &post);
        let mut obi = written(&work, PATCH_DOC);
        obi["operations"]["changeItem"] = json!({});
        obi["bindings"]["changeItem.author"] = json!({"operation":"changeItem","source":"api",
            "data":{"path":"/items/{id}","method":"post"}});
        work.file(PATCH_DOC, obi.to_string());
        let before = work.read(PATCH_DOC);
        for (source, expected) in [
            (post.replace("*/*", "application/json"), None),
            (
                post.replace("*/*", "application/vnd.example+json"),
                Some("application/vnd.example+json"),
            ),
            (
                post.replace(r#""type":"object""#, r#""type":"string""#),
                Some("no single format"),
            ),
        ] {
            work.file("api.json", source);
            let mut dry = add_from(PATCH_DOC, "api", "api.json");
            dry.extend(["--replace".into(), "--dry-run".into()]);
            let dry = run_owned(&work, &dry, 0);
            let said = notes(&dry);
            if let Some(now) = expected {
                assert!(
                    names_format_change(&dry, "changeItem.author", "application/json", now),
                    "{version}: {said}"
                );
            } else {
                assert!(!said.contains("request body format"), "{version}: {said}");
            }
            assert_eq!(work.read(PATCH_DOC), before);
        }
    }
}

/// Whether the replace in `output` names `binding` for a change of its
/// automatic format from `was` to `now`.
fn names_format_change(output: &Output, binding: &str, was: &str, now: &str) -> bool {
    let line = format!("binding {binding} from {was} to {now}");
    notes(output).lines().any(|said| said.contains(&line))
}

const LEFT_OPEN: &str = "no single format";

/// A refresh that leaves the format of an optional PATCH body open, where
/// the description had established one, names the author's binding with
/// the old format and no single format, with --pull or without. The binding
/// keeps its data, passes preflight and is refused a supplied body before
/// any request. A refresh back to the sole format names no change.
#[test]
fn a_refresh_that_leaves_an_optional_automatic_patch_format_open_names_the_binding() {
    let preflight = [CHANGE, &["--preflight"]].concat();
    let contents: [&[&str]; 3] = [
        &[MERGE_PATCH, JSON_PATCH],
        &[JSON_PATCH, MERGE_PATCH],
        &["*/*"],
    ];
    for (_, version) in patch_editions() {
        for content in contents {
            for pull in [false, true] {
                let work = Work::new();
                let case = format!("{version} {content:?} pull {pull}");
                let sole = patch_api(version, PATCH_ORIGIN, &[MERGE_PATCH], false);
                let mut obi = add_patch_api(&work, &sole);
                // The author's binding is the only one of the PATCH.
                for key in bound_by(&obi, "patch") {
                    obi["bindings"].as_object_mut().unwrap().remove(&key);
                }
                work.file(PATCH_DOC, obi.to_string());
                author_patch(&work, None);
                let data = json!({"path":"/items/{id}","method":"patch"});
                let open = patch_api(version, PATCH_ORIGIN, content, false);
                let refreshed = refresh_patch_api(&work, &open, pull);
                assert!(
                    names_format_change(&refreshed, "changeItem.author", MERGE_PATCH, LEFT_OPEN),
                    "{case}: {}",
                    notes(&refreshed)
                );
                assert_eq!(
                    written(&work, PATCH_DOC)["bindings"]["changeItem.author"]["data"],
                    data,
                    "{case}"
                );
                work.run(&preflight, 0);
                refused_unsent(&work, MERGE_INPUT);
                let back = refresh_patch_api(&work, &sole, pull);
                assert!(
                    !notes(&back).contains("request body format"),
                    "{case}: {}",
                    notes(&back)
                );
            }
        }
    }
}

/// The same under another method, where a refresh declares a second type
/// beside a patch document type. A QUERY requires its body.
#[test]
fn a_refresh_that_leaves_another_methods_format_open_names_the_binding() {
    for (_, version) in patch_editions() {
        let methods: &[&str] = match version.starts_with("3.2") {
            true => &["post", "query", "COPY"],
            false => &["post"],
        };
        for &method in methods {
            for required in [false, true] {
                let work = Work::new();
                let case = format!("{version} {method} required {required}");
                let described =
                    |content: &[&str]| body_api(version, PATCH_ORIGIN, method, content, required);
                add_patch_api(&work, &described(&[JSON_PATCH]));
                author_body(&work, method, None);
                let open = described(&[JSON_PATCH, "text/plain"]);
                let refreshed = refresh_patch_api(&work, &open, false);
                assert!(
                    names_format_change(&refreshed, "changeItem.author", JSON_PATCH, LEFT_OPEN),
                    "{case}: {}",
                    notes(&refreshed)
                );
                refused_unsent(&work, PATCH_INPUT);
            }
        }
    }
}

/// Each change is named in its own direction. A dry run that would leave an
/// optional format open says so and writes nothing, and a swap from JSON
/// Patch to JSON Merge Patch names the old format first. A required body
/// left open is named once with the old format and no single format, with
/// --pull or without. Swagger 2.0 names a required or optional body left
/// open as 3.x does.
#[test]
fn a_refresh_names_an_automatic_patch_format_change_in_its_direction() {
    for (_, version) in patch_editions() {
        let work = Work::new();
        let sole = patch_api(version, PATCH_ORIGIN, &[MERGE_PATCH], false);
        add_patch_api(&work, &sole);
        author_patch(&work, None);
        let before = work.read(PATCH_DOC);
        work.file(
            "api.json",
            patch_api(version, PATCH_ORIGIN, &[MERGE_PATCH, JSON_PATCH], false),
        );
        let mut dry = add_from(PATCH_DOC, "api", "api.json");
        dry.extend(["--replace".into(), "--dry-run".into()]);
        let dry = run_owned(&work, &dry, 0);
        let said = notes(&dry);
        assert!(
            said.contains("the source add would change the request body format of"),
            "{version}: {said}"
        );
        assert!(
            names_format_change(&dry, "changeItem.author", MERGE_PATCH, LEFT_OPEN),
            "{version}: {said}"
        );
        assert_eq!(work.read(PATCH_DOC), before, "{version}");

        let work = Work::new();
        let json_patch = patch_api(version, PATCH_ORIGIN, &[JSON_PATCH], true);
        add_patch_api(&work, &json_patch);
        author_patch(&work, None);
        let swapped = json_patch.replacen(JSON_PATCH, MERGE_PATCH, 1);
        let refreshed = refresh_patch_api(&work, &swapped, false);
        let said = notes(&refreshed);
        assert!(
            names_format_change(&refreshed, "changeItem.author", JSON_PATCH, MERGE_PATCH),
            "{version}: {said}"
        );
        assert!(
            !merge_to_json_patch(&refreshed, "changeItem.author"),
            "{version}: {said}"
        );

        for pull in [false, true] {
            let work = Work::new();
            add_patch_api(
                &work,
                &patch_api(version, PATCH_ORIGIN, &[MERGE_PATCH], true),
            );
            author_patch(&work, None);
            let open = patch_api(version, PATCH_ORIGIN, &[MERGE_PATCH, JSON_PATCH], true);
            let refreshed = refresh_patch_api(&work, &open, pull);
            let said = notes(&refreshed);
            assert!(
                names_format_change(&refreshed, "changeItem.author", MERGE_PATCH, LEFT_OPEN),
                "{version} pull {pull}: {said}"
            );
            assert_eq!(
                said.matches("binding changeItem.author from").count(),
                1,
                "{version} pull {pull}: {said}"
            );
        }
    }
    let swagger = |consumes: &[&str], required: bool| {
        let mut spec = patch_swagger("https", "api.example.test", consumes);
        spec["paths"]["/items/{id}"]["patch"]["parameters"][1]["required"] = json!(required);
        spec
    };
    for required in [false, true] {
        let work = Work::new();
        add_patch_source(&work, &swagger(&[MERGE_PATCH], required));
        author_patch(&work, None);
        work.file(
            "swagger.json",
            swagger(&[MERGE_PATCH, JSON_PATCH], required).to_string(),
        );
        let mut refresh = add_from(PATCH_DOC, "api", "swagger.json");
        refresh.push("--replace".into());
        let refreshed = run_owned(&work, &refresh, 0);
        assert!(
            names_format_change(&refreshed, "changeItem.author", MERGE_PATCH, LEFT_OPEN),
            "required {required}: {}",
            notes(&refreshed)
        );
    }
}

/// On a loopback service, each 3.x edition sends the media a binding names
/// as the exact Content-Type with the body as given, and an omitted optional
/// body with no Content-Type and no body, also after a refresh withdrew the
/// chosen media. A supplied body left open, or in media a refresh withdrew,
/// sends nothing.
#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn a_3x_patch_sends_the_chosen_media_or_no_body_and_nothing_left_open() {
    let server = Server::start(|_| (204, None));
    let origin = format!("{}/v1", server.origin);
    for (_, version) in patch_editions() {
        let work = Work::new();
        add_patch_api(&work, &patch_api(version, &origin, &["*/*"], true));
        author_patch(&work, None);
        refused_unsent(&work, MERGE_INPUT);
        server.empty();
        author_patch(&work, Some("application/json"));
        let sent = sent_change(&work, &server, MERGE_INPUT);
        assert_eq!(sent.line, "PATCH /v1/items/7 HTTP/1.1", "{version}");
        assert_eq!(
            sent.field("content-type"),
            Some("application/json"),
            "{version}: {sent:?}"
        );
        assert_eq!(sent.body, br#"{"title":"Glaze"}"#);
        server.empty();

        for pair in [[JSON_PATCH, "text/plain"], ["text/plain", JSON_PATCH]] {
            let work = Work::new();
            let case = format!("{version} {pair:?}");
            add_patch_api(&work, &patch_api(version, &origin, &pair, false));
            author_patch(&work, None);
            let omitted = sent_change(&work, &server, r#"{"path":{"id":"7"}}"#);
            assert_eq!(omitted.line, "PATCH /v1/items/7 HTTP/1.1", "{case}");
            assert_eq!(omitted.field("content-type"), None, "{case}: {omitted:?}");
            assert!(omitted.body.is_empty(), "{case}: {omitted:?}");
            refused_unsent(&work, PATCH_INPUT);
            server.empty();
            author_patch(&work, Some(JSON_PATCH));
            let sent = sent_change(&work, &server, PATCH_INPUT);
            assert_eq!(sent.line, "PATCH /v1/items/7 HTTP/1.1", "{case}");
            assert_eq!(
                sent.field("content-type"),
                Some(JSON_PATCH),
                "{case}: {sent:?}"
            );
            assert_eq!(
                sent.body,
                br#"[{"op":"replace","path":"/title","value":"Glaze"}]"#
            );
            refresh_patch_api(
                &work,
                &patch_api(version, &origin, &["text/plain"], false),
                false,
            );
            let omitted = sent_change(&work, &server, r#"{"path":{"id":"7"}}"#);
            assert_eq!(omitted.line, "PATCH /v1/items/7 HTTP/1.1", "{case}");
            assert_eq!(omitted.field("content-type"), None, "{case}: {omitted:?}");
            assert!(omitted.body.is_empty(), "{case}: {omitted:?}");
            refused_unsent(&work, PATCH_INPUT);
            server.empty();
        }
    }
}

// ---- Swagger 2.0: allowEmptyValue on query parameters (§6.4.9)

const EMPTY_DOC: &str = "empty.obi.json";

/// A Swagger 2.0 GET of /v1/`id` whose optional query parameters are
/// `shade`, a string, and `tags`, strings sent once per item. Both carry
/// `allow` as allowEmptyValue, or leave it out when it is None.
fn empty_query_get(id: &str, allow: Option<bool>) -> Value {
    let mut shade = json!({"name":"shade","in":"query","type":"string"});
    let mut tags = json!({"name":"tags","in":"query","type":"array",
        "items":{"type":"string"},"collectionFormat":"multi"});
    if let Some(allow) = allow {
        shade["allowEmptyValue"] = json!(allow);
        tags["allowEmptyValue"] = json!(allow);
    }
    json!({"operationId":id,"parameters":[shade,tags],
        "responses":{"204":{"description":"Done"}}})
}

/// An empty query occurrence is sent as `name=` only where allowEmptyValue
/// is true. Where it is absent or false, the pulled input gives `shade` and
/// each `tags` item a minLength of 1, and an empty string, or one empty item
/// of a multi array, is refused before any request, naming the parameter and
/// the allowEmptyValue rule. Every operation still sends a nonempty value and
/// leaves an omitted parameter out, and a space is sent where empty values
/// are refused. Each refusal is followed by a call the server must see next,
/// so a request the refusal let through fails the test.
#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn swagger_empty_query_values_are_sent_only_where_allow_empty_value_is_true() {
    let server = Server::start(|_| (204, None));
    let host = server.origin.strip_prefix("http://").unwrap();
    let spec = json!({
        "swagger":"2.0","info":{"title":"Glazes","version":"1"},
        "host":host,"basePath":"/v1","schemes":["http"],
        "paths":{
            "/unset":{"get":empty_query_get("unset", None)},
            "/denied":{"get":empty_query_get("denied", Some(false))},
            "/allowed":{"get":empty_query_get("allowed", Some(true))}
        }
    });
    let work = Work::new();
    work.run(&["init", EMPTY_DOC], 0);
    work.file("swagger.json", spec.to_string());
    run_owned(&work, &add_from(EMPTY_DOC, "api", "swagger.json"), 0);
    work.run(&["source", "pull", EMPTY_DOC, "api"], 0);
    let obi = written(&work, EMPTY_DOC);
    assert_eq!(obi["sources"]["api"]["kind"], KIND_20);
    for id in ["unset", "denied", "allowed"] {
        assert!(obi["bindings"][format!("{id}.api")].is_object(), "{obi}");
        // The abstract operation knows nothing of the HTTP rule.
        let operation = obi["operations"][id].to_string();
        assert!(operation.contains("shade"), "{operation}");
        assert!(!operation.contains("allowEmptyValue"), "{operation}");
        // Its input carries the rule as a minimum length where empty values
        // are refused.
        let properties = &obi["operations"][id]["input"]["properties"];
        let minimum = (id != "allowed").then(|| json!(1));
        for schema in [&properties["shade"], &properties["tags"]["items"]] {
            assert!(schema.is_object(), "{id}: {operation}");
            assert_eq!(
                schema.get("minLength"),
                minimum.as_ref(),
                "{id}: {operation}"
            );
        }
    }
    let call = |id: &str, input: &str| {
        work.ob(&[
            "invoke",
            EMPTY_DOC,
            id,
            "--input",
            input,
            "--timeout",
            "8s",
            "-Fjson",
        ])
        .output()
        .unwrap()
    };
    let sent = |id: &str, input: &str| {
        expect(&call(id, input), 0);
        server.request().line
    };
    let line = |id: &str, query: &str| format!("GET /v1/{id}{query} HTTP/1.1");
    for id in ["unset", "denied"] {
        for (name, empty, filled, query) in [
            (
                "shade",
                r#"{"shade":""}"#,
                r#"{"shade":"teal"}"#,
                "?shade=teal",
            ),
            (
                "tags",
                r#"{"tags":["a",""]}"#,
                r#"{"tags":["a","b"]}"#,
                "?tags=a&tags=b",
            ),
        ] {
            let refused = call(id, empty);
            let said = notes(&refused);
            assert!(!refused.status.success(), "{id} {empty}: {said}");
            let report: Value = serde_json::from_str(said.lines().last().unwrap_or(""))
                .unwrap_or_else(|e| panic!("{id} {empty}: {e}: {said}"));
            assert_eq!(report["mayHaveTakenEffect"], false, "{id} {empty}: {said}");
            assert!(said.contains(name), "{id} {empty}: {said}");
            assert!(
                said.contains("allowEmptyValue: true"),
                "{id} {empty}: {said}"
            );
            assert_eq!(sent(id, filled), line(id, query), "{id} {filled}");
        }
        let space = sent(id, r#"{"shade":" "}"#);
        assert!(
            [line(id, "?shade=%20"), line(id, "?shade=+")].contains(&space),
            "{space}"
        );
        assert_eq!(sent(id, "{}"), line(id, ""));
    }
    for (input, query) in [
        (r#"{"shade":""}"#, "?shade="),
        (r#"{"tags":["a",""]}"#, "?tags=a&tags="),
        (r#"{"shade":"teal"}"#, "?shade=teal"),
        ("{}", ""),
    ] {
        assert_eq!(sent("allowed", input), line("allowed", query), "{input}");
    }
    server.empty();
}

// ---- Swagger 2.0: a discriminator in a request body

const PET_DOC: &str = "pets.obi.json";

/// A Swagger 2.0 description whose POST of /v1/pets takes a Pet body. Pet
/// names petType as its discriminator and lists `required`. Cat inherits
/// Pet and marks its microchip readOnly.
fn pet_swagger(scheme: &str, host: &str, required: &[&str]) -> Value {
    json!({
        "swagger":"2.0","info":{"title":"Pets","version":"1"},
        "host":host,"basePath":"/v1","schemes":[scheme],"consumes":["application/json"],
        "paths":{"/pets":{"post":{"operationId":"addPet",
            "parameters":[{"name":"pet","in":"body","required":true,
                "schema":{"$ref":"#/definitions/Pet"}}],
            "responses":{"204":{"description":"Done"}}}}},
        "definitions":{
            "Pet":{"type":"object","discriminator":"petType","required":required,
                "properties":{"name":{"type":"string"},"petType":{"type":"string"}}},
            "Cat":{"allOf":[{"$ref":"#/definitions/Pet"},{"type":"object","properties":{
                "indoor":{"type":"boolean"},
                "microchip":{"type":"integer","readOnly":true}}}]}
        }
    })
}

/// A new PET_DOC with `spec` added from swagger.json and pulled, which
/// binds the POST as addPet.api. Returns the output of the add.
fn add_pet_source(work: &Work, spec: &Value) -> Output {
    work.run(&["init", PET_DOC], 0);
    work.file("swagger.json", spec.to_string());
    let mut add = add_from(PET_DOC, "api", "swagger.json");
    add.push("--pull".into());
    run_owned(work, &add, 0)
}

/// A discriminator that Pet's required list leaves out, or that Pet gives
/// no required list for, is a defect of the description (§6.4.18.1). The
/// pull succeeds and warns of it in words that name petType. A repeat check
/// finds addPet.api current, gives the same warning and leaves the document
/// as it is. A description that lists the discriminator gives no such
/// warning.
#[test]
fn a_swagger_pull_warns_of_a_discriminator_missing_from_required() {
    let names = |words: &str| {
        ["discriminator", "required", "petType"]
            .iter()
            .all(|w| words.contains(w))
    };
    for (required, warned) in [
        (Some(&["name", "petType"][..]), false),
        (Some(&["name"][..]), true),
        (None, true),
    ] {
        let work = Work::new();
        let mut spec = pet_swagger("https", "api.example.test", required.unwrap_or_default());
        if required.is_none() {
            spec["definitions"]["Pet"]
                .as_object_mut()
                .unwrap()
                .remove("required");
        }
        let added = add_pet_source(&work, &spec);
        let said = notes(&added);
        // A warning, or a notice row under the binding the pull adds.
        let warning = said.lines().any(|line| {
            let line = line.trim_start();
            (line.starts_with("warning:")
                || (line.starts_with("notice") && line.contains("bindings/addPet.api:")))
                && names(line)
        });
        assert_eq!(warning, warned, "{required:?}: {said}");
        assert_eq!(
            said.contains("discriminator"),
            warned,
            "{required:?}: {said}"
        );
        let before = work.read(PET_DOC);
        let check = work.run(&["source", "pull", PET_DOC, "api", "--check", "-Fjson"], 0);
        let checked = notes(&check);
        let report: Value = serde_json::from_slice(&check.stdout)
            .unwrap_or_else(|e| panic!("{required:?}: {e}: {checked}"));
        let generated = report["sources"][0]["report"]["existing"]
            .as_array()
            .and_then(|entries| entries.iter().find(|e| e["binding"] == "addPet.api"))
            .unwrap_or_else(|| panic!("{required:?}: {report}"));
        assert_eq!(generated["status"], "current", "{required:?}: {generated}");
        let notices = generated["notices"].as_array().into_iter().flatten();
        let warnings = report["warnings"].as_array().into_iter().flatten();
        let messages: Vec<&str> = notices
            .chain(warnings)
            .filter_map(|n| n["message"].as_str())
            .filter(|&message| names(message))
            .collect();
        assert_eq!(!messages.is_empty(), warned, "{required:?}: {report}");
        for message in messages {
            assert!(said.contains(message), "{required:?}: {message}: {said}");
        }
        assert_eq!(work.read(PET_DOC), before, "{required:?}");
    }
}

/// On a loopback service, a supplied discriminator naming Cat brings Cat's
/// readOnly microchip into the request check, with or without petType in
/// Pet's required list. A Cat body without a microchip is sent as given, as
/// is a microchip under the discriminator Pet, which declares no such
/// restriction. A Cat body with one is refused before any request. Where
/// the list leaves petType out, a body without it is sent with nothing
/// added.
#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn a_swagger_discriminator_selects_the_subtype_read_only_check_of_a_request() {
    let server = Server::start(|_| (204, None));
    let host = server.origin.strip_prefix("http://").unwrap();
    for required in [&["name", "petType"][..], &["name"][..]] {
        let work = Work::new();
        add_pet_source(&work, &pet_swagger("http", host, required));
        // The author's binding of the POST takes the native request.
        let mut obi = written(&work, PET_DOC);
        obi["operations"]["createPet"] = json!({});
        obi["bindings"]["createPet.author"] = json!({"operation":"createPet","source":"api",
            "data":{"path":"/pets","method":"post"}});
        work.file(PET_DOC, obi.to_string());
        let call = |body: &Value| {
            let input = json!({"body":body}).to_string();
            work.ob(&[
                "invoke",
                PET_DOC,
                "createPet",
                "--binding",
                "createPet.author",
                "--input",
                &input,
                "--timeout",
                "8s",
                "-Fjson",
            ])
            .output()
            .unwrap()
        };
        let sent = |body: Value| {
            expect(&call(&body), 0);
            let request = server.request();
            assert_eq!(request.line, "POST /v1/pets HTTP/1.1", "{required:?}");
            let got: Value = serde_json::from_slice(&request.body).unwrap();
            assert_eq!(got, body, "{required:?}");
        };
        sent(json!({"petType":"Cat","name":"Tom","indoor":true}));
        sent(json!({"petType":"Pet","name":"Tom","microchip":7}));
        let refused = call(&json!({"petType":"Cat","name":"Tom","microchip":7}));
        let said = notes(&refused);
        assert!(!refused.status.success(), "{required:?}: {said}");
        let report: Value = serde_json::from_str(said.lines().last().unwrap_or(""))
            .unwrap_or_else(|e| panic!("{required:?}: {e}: {said}"));
        assert_eq!(report["mayHaveTakenEffect"], false, "{required:?}: {said}");
        assert_eq!(report["code"], "ERR_REFUSED", "{required:?}: {said}");
        assert_eq!(
            report["diagnostic"]["reason"], "openbindings.openapi.body-unsendable",
            "{required:?}: {said}"
        );
        for words in [
            "/body/microchip",
            "/definitions/Cat/allOf/1/properties/microchip",
            "declares readOnly",
        ] {
            assert!(said.contains(words), "{required:?}: {words}: {said}");
        }
        server.empty();
        if !required.contains(&"petType") {
            sent(json!({"name":"Tom"}));
        }
    }
    server.empty();
}

// ---- Swagger 2.0: a Content-Type enum the written JSON body cannot satisfy

const NOTES_DOC: &str = "notes.obi.json";
/// A type no JSON body is, which the adapter never writes for one.
const TAR: &str = "application/x-tar";
/// The pull notice for a body whose written type the `Content-Type` enum excludes.
const UNSATISFIABLE: &str = "openbindings.openapi.content-type-unsatisfiable";

/// A Swagger 2.0 POST of /notes with an optional object body, consuming
/// application/json alone, beside an optional `Content-Type` header whose
/// enum lists tar alone.
fn notes_swagger(scheme: &str, host: &str) -> Value {
    json!({
        "swagger":"2.0","info":{"title":"Notes","version":"1"},
        "host":host,"schemes":[scheme],
        "paths":{"/notes":{"post":{"operationId":"postNote","consumes":["application/json"],
            "parameters":[
                {"name":"note","in":"body","required":false,
                    "schema":{"type":"object","properties":{"text":{"type":"string"}}}},
                {"name":"Content-Type","in":"header","type":"string","enum":[TAR]}
            ],
            "responses":{"204":{"description":"Done"}}}}}
    })
}

/// A new NOTES_DOC with `spec` added from swagger.json, then an ordinary
/// pull. Returns the pull's output and the key of the POST's binding.
fn pull_notes(work: &Work, spec: &Value) -> (Output, String) {
    work.run(&["init", NOTES_DOC], 0);
    work.file("swagger.json", spec.to_string());
    run_owned(work, &add_from(NOTES_DOC, "api", "swagger.json"), 0);
    let pulled = work.run(&["source", "pull", NOTES_DOC, "api"], 0);
    let obi = written(work, NOTES_DOC);
    let posts = bound_by(&obi, "post");
    let [key] = &posts[..] else {
        panic!("one POST binding: {obi}");
    };
    (pulled, key.clone())
}

/// openbindings/openapi#122: the POST stays discoverable. An ordinary pull
/// binds it and warns that the enum excludes the JSON type the body is
/// written with; each repeated check finds the binding current with the same
/// notice and the same report, and leaves the document as it is. An
/// optional body may be left out, so preflight is ready.
#[test]
fn a_swagger_pull_binds_and_warns_of_a_content_type_enum_excluding_json() {
    let work = Work::new();
    let (pulled, key) = pull_notes(&work, &notes_swagger("https", "notes.example.test"));
    let before = work.read(NOTES_DOC);
    let check = ["source", "pull", NOTES_DOC, "api", "--check", "-Fjson"];
    let first = work.run(&check, 0);
    let report: Value = serde_json::from_slice(&first.stdout).unwrap();
    let row = report["sources"][0]["report"]["existing"]
        .as_array()
        .and_then(|rows| rows.iter().find(|r| r["binding"] == key.as_str()))
        .unwrap_or_else(|| panic!("{key}: {report}"));
    assert_eq!(row["status"], "current", "{row}");
    let notice = row["notices"]
        .as_array()
        .and_then(|notes| notes.iter().find(|n| n["code"] == UNSATISFIABLE))
        .unwrap_or_else(|| panic!("{UNSATISFIABLE}: {row}"));
    // The ordinary pull said the same in its own words.
    let message = notice["message"].as_str().unwrap();
    assert!(
        notes(&pulled).contains(message),
        "{message}: {}",
        notes(&pulled)
    );
    let again = work.run(&check, 0);
    assert_eq!(again.stdout, first.stdout);
    assert_eq!(work.read(NOTES_DOC), before);
    let operation = written(&work, NOTES_DOC)["bindings"][&key]["operation"]
        .as_str()
        .unwrap()
        .to_owned();
    let preflight = [
        "invoke",
        NOTES_DOC,
        &operation,
        "--binding",
        &key,
        "--preflight",
    ];
    work.run(&preflight, 0);
}

/// On a loopback service, the pulled binding refuses a supplied body before
/// any request, naming both types, and sends a call that leaves the body out
/// as a POST with no Content-Type and no body.
#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn a_swagger_body_outside_the_content_type_enum_is_unsent_and_its_omission_sent() {
    let server = Server::start(|_| (204, None));
    let host = server.origin.strip_prefix("http://").unwrap();
    let work = Work::new();
    let (_, key) = pull_notes(&work, &notes_swagger("http", host));
    let operation = written(&work, NOTES_DOC)["bindings"][&key]["operation"]
        .as_str()
        .unwrap()
        .to_owned();
    let call = |input: &str, code| {
        work.run(
            &[
                "invoke",
                NOTES_DOC,
                &operation,
                "--binding",
                &key,
                "--input",
                input,
                "--timeout",
                "8s",
                "-Fjson",
            ],
            code,
        )
    };
    // The pulled binding's body member, as the adapter's pull test supplies it.
    let refused = call(r#"{"payload":{"text":"t"}}"#, 3);
    let said = notes(&refused);
    let report: Value = serde_json::from_str(said.lines().last().unwrap()).unwrap();
    assert_eq!(report["code"], "ERR_REFUSED", "{said}");
    assert_eq!(report["mayHaveTakenEffect"], false, "{said}");
    let lower = said.to_ascii_lowercase();
    assert!(
        lower.contains(TAR) && lower.contains("application/json"),
        "{said}"
    );
    server.empty();
    call("{}", 0);
    let sent = server.request();
    assert_eq!(sent.line, "POST /notes HTTP/1.1");
    assert_eq!(sent.field("content-type"), None, "{sent:?}");
    assert!(sent.body.is_empty(), "{sent:?}");
    server.empty();
}

/// The author's binding of the POST that takes the native request.
const NATIVE_NOTE: &str = "writeNote.author";
/// The author's binding of the POST that maps the `Content-Type` header.
const MAPPED_NOTE: &str = "tagNote.author";

/// The author's own bindings of the POST in NOTES_DOC: NATIVE_NOTE with no
/// input map, and MAPPED_NOTE placing its contentType member in the
/// `Content-Type` header parameter and its payload in the body, as a map
/// written before pull stopped offering that header.
fn author_notes(work: &Work) {
    let mut obi = written(work, NOTES_DOC);
    for (operation, binding, input) in [
        ("writeNote", NATIVE_NOTE, None),
        (
            "tagNote",
            MAPPED_NOTE,
            Some(json!({"header":{"Content-Type":"contentType"},"body":"payload"})),
        ),
    ] {
        let mut data = json!({"path":"/notes","method":"post"});
        if let Some(input) = input {
            data["input"] = input;
        }
        obi["operations"][operation] = json!({});
        obi["bindings"][binding] = json!({"operation":operation,"source":"api","data":data});
    }
    work.file(NOTES_DOC, obi.to_string());
}

/// A call through `binding` with `input` was refused before any request:
/// the binding is passed over or refuses the input, nothing may have taken
/// effect, and no client cause is reported.
fn notes_refused_unsent(output: &Output, binding: &str, input: &str) {
    let said = notes(output);
    assert!(
        matches!(output.status.code(), Some(2 | 3)),
        "{binding} {input}: {said}"
    );
    let report: Value = serde_json::from_str(said.lines().last().unwrap_or(""))
        .unwrap_or_else(|e| panic!("{binding} {input}: {e}: {said}"));
    assert!(
        report["code"] == "ERR_REFUSED" || report["code"] == "ERR_BINDING_NOT_FOUND",
        "{binding} {input}: {said}"
    );
    assert_eq!(
        report["mayHaveTakenEffect"], false,
        "{binding} {input}: {said}"
    );
    assert!(
        report["diagnostic"]["clientCause"].is_null(),
        "{binding} {input}: {said}"
    );
    assert!(said.contains(binding), "{binding} {input}: {said}");
}

/// A new pull offers no `Content-Type` header: neither the pulled binding's
/// input map nor its operation's input names one, in any case. An author's
/// map that places that header survives repeated checks, in either format,
/// with the same report each time and the document left as it was, and the
/// pulled binding stays current beside it.
#[test]
fn a_swagger_pull_offers_no_content_type_header_and_checks_keep_an_authored_one() {
    let work = Work::new();
    let (_, key) = pull_notes(&work, &notes_swagger("https", "notes.example.test"));
    let names_header = |names: &Value| {
        names.as_object().is_some_and(|names| {
            names
                .keys()
                .any(|name| name.eq_ignore_ascii_case("content-type"))
        })
    };
    let obi = written(&work, NOTES_DOC);
    let pulled = &obi["bindings"][&key];
    assert!(
        !names_header(&pulled["data"]["input"]["header"]),
        "{pulled}"
    );
    let operation = &obi["operations"][pulled["operation"].as_str().unwrap()];
    assert!(
        !names_header(&operation["input"]["properties"]),
        "{operation}"
    );
    author_notes(&work);
    let before = work.read(NOTES_DOC);
    let check = |more: &[&str]| {
        work.ob(&[&["source", "pull", NOTES_DOC, "api", "--check"][..], more].concat())
            .output()
            .unwrap()
    };
    let first = check(&["-Fjson"]);
    assert!(
        matches!(first.status.code(), Some(0 | 1)),
        "{}",
        notes(&first)
    );
    let report: Value = serde_json::from_slice(&first.stdout).unwrap();
    let rows = report["sources"][0]["report"]["existing"]
        .as_array()
        .unwrap_or_else(|| panic!("{report}"));
    for binding in [key.as_str(), NATIVE_NOTE, MAPPED_NOTE] {
        assert!(
            rows.iter().any(|row| row["binding"] == binding),
            "{binding}: {report}"
        );
    }
    let row = rows.iter().find(|row| row["binding"] == key.as_str());
    assert_eq!(
        row.map(|row| &row["status"]),
        Some(&json!("current")),
        "{report}"
    );
    let text = check(&[]);
    assert_eq!(text.status.code(), first.status.code(), "{}", notes(&text));
    assert_eq!(work.read(NOTES_DOC), before);
    let again = check(&["-Fjson"]);
    assert_eq!(
        again.status.code(),
        first.status.code(),
        "{}",
        notes(&again)
    );
    assert_eq!(again.stdout, first.stdout);
    assert_eq!(work.read(NOTES_DOC), before);
    assert_eq!(
        written(&work, NOTES_DOC)["bindings"][MAPPED_NOTE]["data"]["input"]["header"],
        json!({"Content-Type":"contentType"})
    );
}

/// On a loopback service, a `Content-Type` the caller supplies while leaving
/// the optional body out goes out once as it was given, with no body
/// (OA20-031): in the native request, whatever the case of its name, or through
/// the author's map. A mapped null, empty array or empty object is no header
/// value and is refused before any request. Through the pulled binding it is a
/// native header if pull wrote no map; if pull wrote one, a `Content-Type`
/// member it maps nowhere is no header data, and the call goes out without it
/// (OA31-044). After each of them, an ordinary omission through the pulled
/// binding is the next request, a POST with no Content-Type and no body, as is
/// one through the native binding.
#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn a_swagger_content_type_header_on_an_omitted_body_is_sent_as_given() {
    let server = Server::start(|_| (204, None));
    let host = server.origin.strip_prefix("http://").unwrap();
    let work = Work::new();
    let (_, key) = pull_notes(&work, &notes_swagger("http", host));
    author_notes(&work);
    let call = |binding: &str, input: &str| {
        let operation = written(&work, NOTES_DOC)["bindings"][binding]["operation"]
            .as_str()
            .unwrap()
            .to_owned();
        work.ob(&[
            "invoke",
            NOTES_DOC,
            &operation,
            "--binding",
            binding,
            "--input",
            input,
            "--timeout",
            "8s",
            "-Fjson",
        ])
        .output()
        .unwrap()
    };
    let sent_with = |binding: &str, input: &str, media: Option<&str>| {
        expect(&call(binding, input), 0);
        let sent = server.request();
        assert_eq!(sent.line, "POST /notes HTTP/1.1", "{binding} {input}");
        assert_eq!(
            sent.field("content-type"),
            media,
            "{binding} {input}: {sent:?}"
        );
        assert!(sent.body.is_empty(), "{binding} {input}: {sent:?}");
        server.empty();
    };
    let omitted = |binding: &str| sent_with(binding, "{}", None);
    omitted(key.as_str());
    omitted(NATIVE_NOTE);
    server.empty();
    // Whether pull wrote an input map decides what explicit header data
    // through the pulled binding is: with no map it takes the native request.
    let pulled_map = written(&work, NOTES_DOC)["bindings"][&key]["data"]["input"].is_object();
    let mut typed = vec![
        (NATIVE_NOTE, json!({"header":{"Content-Type":TAR}}), TAR),
        (NATIVE_NOTE, json!({"header":{"content-type":TAR}}), TAR),
        (
            NATIVE_NOTE,
            json!({"header":{"Content-Type":"application/json"}}),
            "application/json",
        ),
        (MAPPED_NOTE, json!({"contentType":TAR}), TAR),
    ];
    if !pulled_map {
        typed.push((&key, json!({"header":{"Content-Type":TAR}}), TAR));
    }
    for (binding, input, media) in typed {
        sent_with(binding, &input.to_string(), Some(media));
        omitted(&key);
    }
    for value in [json!(null), json!([]), json!({})] {
        let input = json!({"contentType":value}).to_string();
        notes_refused_unsent(&call(MAPPED_NOTE, &input), MAPPED_NOTE, &input);
        server.empty();
        omitted(&key);
    }
    // A member the pulled map places nowhere is no header data. It is never
    // sent, and the call goes out as it does without it.
    if pulled_map {
        sent_with(&key, &json!({"Content-Type":TAR}).to_string(), None);
    }
}

/// More of a request than a connection holds while its peer reads nothing.
const HELD_UPLOAD: usize = 8 << 20;

/// A service that answers `POST /read` once it has the request's header, then
/// reads none of the content. It says when it has answered, holds the
/// connection until told to stop, and returns how many connections it had.
fn answers_early(
    work: &Work,
    answer: &'static str,
) -> (
    std::sync::mpsc::Receiver<()>,
    std::sync::mpsc::Sender<()>,
    JoinHandle<usize>,
) {
    use std::io::Read;
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let operation = json!({"operationId":"read",
        "requestBody":{"content":{"application/json":{}}},
        "responses":{"200":{"description":"Done","content":{"application/json":{}}}}});
    let doc = document(
        KIND_31,
        json!({"document":api("3.1.1", &origin, json!({"/read":{"post":operation}}))}),
        json!({"path":"/read","method":"post"}),
    );
    work.file("call.obi.json", doc.to_string());
    work.file(
        "input.json",
        json!({"body":"x".repeat(HELD_UPLOAD)}).to_string(),
    );
    let (answered, told) = std::sync::mpsc::channel();
    let (release, held) = std::sync::mpsc::channel();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let (mut head, mut byte) = (vec![], [0]);
        while !head.ends_with(b"\r\n\r\n") {
            stream.read_exact(&mut byte).unwrap();
            head.push(byte[0]);
        }
        stream.write_all(answer.as_bytes()).unwrap();
        answered.send(()).unwrap();
        let _ = held.recv();
        listener.set_nonblocking(true).unwrap();
        1 + std::iter::from_fn(|| listener.accept().ok()).count()
    });
    (told, release, server)
}

const HELD_CALL: &[&str] = &["invoke", "call.obi.json", "read", "--input", "@input.json"];

/// A service may answer in full before it has read the whole request. When
/// the deadline ends the rest of the upload, the call finishes with the
/// response ob already holds.
#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn a_deadline_during_the_upload_keeps_a_complete_response() {
    const KEPT: &str =
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 6\r\n\r\n\"kept\"";
    for (frames, printed) in [
        (&[][..], "\"kept\"\n"),
        (&["--frames"][..], "{\"kind\":\"complete\"}\n"),
    ] {
        let work = Work::new();
        let (_told, release, server) = answers_early(&work, KEPT);
        let output = work
            .ob(&[HELD_CALL, &["--timeout", "5s"], frames].concat())
            .output()
            .unwrap();
        drop(release);
        assert_eq!(server.join().unwrap(), 1, "nothing is sent again");
        expect(&output, 0);
        let stdout = String::from_utf8(output.stdout).unwrap();
        assert!(stdout.contains("\"kept\""), "{stdout}");
        assert!(stdout.ends_with(printed), "{stdout}");
    }
}

/// A redirect the deadline left in hand would need another request, and a
/// body cut short is no answer: both miss the deadline, and nothing more is
/// sent.
#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn a_deadline_during_the_upload_follows_no_redirect_and_keeps_no_partial_body() {
    for answer in [
        "HTTP/1.1 307 Temporary Redirect\r\nLocation: /read\r\nContent-Length: 0\r\n\r\n",
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 100\r\n\r\n\"kept\"",
    ] {
        let work = Work::new();
        let (_told, release, server) = answers_early(&work, answer);
        let output = work
            .ob(&[HELD_CALL, &["--timeout", "5s"]].concat())
            .output()
            .unwrap();
        drop(release);
        assert_eq!(server.join().unwrap(), 1, "{answer}");
        expect(&output, 1);
        assert!(output.stdout.is_empty(), "{answer}");
        let said = notes(&output);
        assert!(
            said.contains("the 5s deadline for the call passed; the call may have taken effect"),
            "{answer}: {said}"
        );
        assert!(said.contains("(ERR_CANCELLED)"), "{answer}: {said}");
        assert!(
            said.contains("\n  POST /read to http://127.0.0.1:"),
            "{answer}: {said}"
        );
        let step = "Check the service's state before sending it again.";
        assert!(said.contains(step), "{answer}: {said}");
    }
}

/// Ctrl-C ends the call even when the response is complete and only the
/// upload is left.
#[cfg(unix)]
#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn an_interrupt_during_the_upload_reports_cancellation() {
    let work = Work::new();
    let (told, release, server) = answers_early(
        &work,
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 6\r\n\r\n\"kept\"",
    );
    let child = work
        .ob(&[HELD_CALL, &["--timeout", "60s"]].concat())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    told.recv_timeout(Duration::from_secs(30)).unwrap();
    // SAFETY: the child is not waited for yet, so its id is its own.
    assert_eq!(
        unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGINT) },
        0
    );
    let output = child.wait_with_output().unwrap();
    drop(release);
    assert_eq!(server.join().unwrap(), 1);
    expect(&output, 130);
    assert!(output.stdout.is_empty());
    let said = notes(&output);
    assert!(said.contains("cancelled by SIGINT"), "{said}");
}

/// Real prunes of documents whose `paths` holds something no kind reads as an operation.
#[test]
fn prune_keeps_bindings_while_a_place_under_paths_was_not_read() {
    let get = |id: &str| json!({"operationId":id, "responses":{"204":{"description":"Done"}}});
    let healthy = json!({"/health":{"get":get("health")}, "/pots":{"get":get("readPot")}});
    for (kind, version) in [
        (KIND_20, "2.0"),
        (KIND_30, "3.0.4"),
        (KIND_31, "3.1.1"),
        (openbindings_openapi::KIND_32, "3.2.0"),
    ] {
        for (paths, code, said) in [
            (
                json!({"/health":healthy["/health"], "pots":healthy["/pots"]}),
                3,
                "/paths/pots",
            ),
            (json!({"$ref":"./paths.yml"}), 3, "/paths/$ref"),
            (
                json!({"/pots":{"GET":get("readPot")}}),
                3,
                "/paths/~1pots/GET",
            ),
            (json!({"/pots":{"$ref":"#/info"}}), 3, "/paths/~1pots/$ref"),
            (Value::Null, 3, "/paths"),
            (json!({"/health":healthy["/health"]}), 0, ""),
            (json!({}), 0, ""),
        ] {
            let mut doc = renamed_pot("/", "");
            doc["sources"]["api"]["kind"] = json!(kind);
            let description = &mut doc["sources"]["api"]["data"]["document"];
            if kind != KIND_20 {
                *description = api(version, "https://pots.example.test", json!({}));
            }
            description["paths"] = paths.clone();
            if paths.is_null() {
                description.as_object_mut().unwrap().remove("paths");
            }
            let work = Work::new();
            work.file("doc.obi", doc.to_string());
            let prune = work.run(&["source", "pull", "doc.obi", "--prune"], code);
            if code == 0 {
                doc["bindings"] = json!({});
                assert_eq!(written(&work, "doc.obi"), doc, "{kind} {paths}");
                continue;
            }
            assert_eq!(work.read("doc.obi"), doc.to_string());
            let notes = notes(&prune);
            assert!(notes.contains("could not read every place"), "{notes}");
            assert!(
                notes.contains(&format!(
                    "\nhint: correct the OpenAPI description at {said} "
                )),
                "{notes}"
            );
        }
    }
}

#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn a_nested_form_refusal_identifies_the_writer_without_suggesting_a_description_edit() {
    let server = Server::start(|_| (204, None));
    let work = Work::new();
    let api = json!({
        "openapi": "3.1.2", "info":{"title":"Forms","version":"1"},
        "servers":[{"url":server.origin}],
        "paths":{"/accept":{"post":{
            "requestBody":{"content":{"multipart/form-data":{
                "schema":{"type":"object","properties":{"form":{"type":"object"}}},
                "encoding":{"form":{"contentType":"multipart/form-data"}}
            }}},
            "responses":{"204":{"description":"Accepted"}}
        }}}
    });
    let doc = json!({
        "openbindings":"0.2.0","operations":{"send":{}},
        "sources":{"forms":{"kind":KIND_31,"data":{"document":api}}},
        "bindings":{"send.forms":{"operation":"send","source":"forms",
            "data":{"method":"post","path":"/accept","input":{"body":"parcel"}}}}
    });
    work.file("form.json", doc.to_string());
    let output = work.run(
        &[
            "invoke",
            "form.json",
            "send",
            "--input",
            r#"{"parcel":{"form":{"note":"example"}}}"#,
            "-Fjson",
        ],
        3,
    );
    server.empty();
    assert!(output.stdout.is_empty());
    let said = notes(&output);
    let report: Value = serde_json::from_str(said.lines().last().unwrap()).unwrap();
    assert_eq!(report["mayHaveTakenEffect"], false, "{said}");
    assert_eq!(
        report["diagnostic"]["remedy"],
        json!({"kind":"implementation","target":"nested form content"}),
        "{said}"
    );
    assert!(
        said.contains("Use an implementation that supports nested form content."),
        "{said}"
    );
    assert!(
        !said.contains("choose a binding or source description"),
        "{said}"
    );
    assert!(!said.contains("/body/form"), "{said}");

    // The supplied, unused example value also occurs in the fixed feature
    // label. Its display mask must not change which advice the CLI chooses.
    let example = json!({"credentials":{(server.origin.as_str()):{"unused":"nested"}}});
    work.file("example.json", example.to_string());
    let masked = work.run(
        &[
            "invoke",
            "form.json",
            "send",
            "--input",
            r#"{"parcel":{"form":{"note":"example"}}}"#,
            "--context",
            "@example.json",
            "-Fjson",
        ],
        3,
    );
    server.empty();
    assert!(masked.stdout.is_empty());
    let text = notes(&masked);
    let detail: Value = serde_json::from_str(text.lines().last().unwrap()).unwrap();
    assert_eq!(detail["mayHaveTakenEffect"], false, "{text}");
    assert_eq!(
        detail["diagnostic"]["remedy"]["kind"], "implementation",
        "{text}"
    );
    assert_eq!(
        detail["diagnostic"]["remedy"]["target"], "<masked> form content",
        "{text}"
    );
    assert!(
        !text.contains("choose a binding or source description"),
        "{text}"
    );
}

#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn a_nested_url_query_refusal_does_not_invent_multipart_content() {
    let server = Server::start(|_| (204, None));
    let work = Work::new();
    let form = "application/x-www-form-urlencoded";
    let api = json!({
        "openapi": "3.2.1", "info":{"title":"Forms","version":"1"},
        "servers":[{"url":server.origin}],
        "paths":{"/accept":{"get":{
            "parameters":[{"in":"querystring", "name":"filter","content":{(form):{
                "schema":{"type":"object","properties":{"outer":{"type":"object","properties":{"inner":{"type":"object"}}}}},
                "encoding":{"outer":{"contentType":form,"encoding":{"inner":{"contentType":form}}}}
            }}}],
            "responses":{"204":{"description":"Accepted"}}
        }}}
    });
    let doc = json!({
        "openbindings":"0.2.0","operations":{"send":{}},
        "sources":{"forms":{"kind":openbindings_openapi::KIND_32,"data":{"document":api}}},
        "bindings":{"send.forms":{"operation":"send","source":"forms",
            "data":{"method":"get","path":"/accept"}}}
    });
    work.file("form.json", doc.to_string());
    let output = work.run(
        &[
            "invoke",
            "form.json",
            "send",
            "--input",
            r#"{"querystring":{"filter":{"outer":{"inner":{"note":"example"}}}}}"#,
            "-Fjson",
        ],
        3,
    );
    server.empty();
    assert!(output.stdout.is_empty());
    let said = notes(&output);
    let report: Value = serde_json::from_str(said.lines().last().unwrap()).unwrap();
    assert_eq!(report["mayHaveTakenEffect"], false, "{said}");
    assert!(said.contains("outer"), "{said}");
    for claim in [
        "multipart",
        "boundary",
        "Use an implementation",
        "choose a binding or source description",
    ] {
        assert!(!said.contains(claim), "{said}");
    }
}

#[test]
fn named_profile_challenge_does_not_offer_a_write_in_the_parent_shell() {
    for profile in ["work", "default"] {
        let work = Work::new();
        let mut doc = incomplete_security("https://api.example");
        // With no credentials configured, an anonymous alternative
        // permits preflight without a question (OA31-100).
        doc["sources"]["api"]["data"]["document"]["security"] = json!([{"other":[]}, {}]);
        work.file("doc", doc.to_string());
        let anonymous = in_profile(
            &work,
            profile,
            &["invoke", "doc", "read", "--preflight", "--no-input"],
            0,
        );
        let outcome: Value = serde_json::from_slice(&anonymous.stdout).unwrap();
        assert_eq!(outcome.get("challenge"), Some(&Value::Null));
        for option in ["", " --operation read"] {
            let description = &mut doc["sources"]["api"]["data"]["document"];
            if option.is_empty() {
                description["security"] = json!([{"other":[]}]);
            } else {
                description["security"] = json!([]);
                description["servers"] =
                    json!([{"url":"https://first.example"},{"url":"https://second.example"}]);
            }
            work.file("doc", doc.to_string());
            let reply = in_profile(
                &work,
                profile,
                &["invoke", "doc", "read", "--preflight", "--no-input"],
                3,
            );
            let hint = notes(&reply);
            assert!(
                hint.contains(&format!("OB_PROFILE set to {profile}")),
                "{hint}"
            );
            assert!(
                hint.contains(&format!("ob context set --dry-run{option} -- doc api -")),
                "{hint}"
            );
            assert!(!hint.contains("ob context set doc api"), "{hint}");
            assert!(hint.contains("--context @FILE"), "{hint}");
        }
    }
}

#[test]
fn named_profile_pulled_context_commands_preview_their_original_scope() {
    let mut spec = api(
        "3.1.2",
        "https://first.example",
        json!({"/read":{"get":get()}}),
    );
    spec["servers"] = json!([{"url":"https://first.example"},{"url":"https://second.example"}]);
    for profile in ["work", "default"] {
        let work = Work::new();
        work.run(&["init", "doc"], 0);
        work.file("service.json", spec.to_string());
        let reply = in_profile(
            &work,
            profile,
            &[
                "source",
                "add",
                "doc",
                "api",
                "--from",
                "service.json",
                "--pull",
                "-Fjson",
            ],
            0,
        );
        let body: Value = serde_json::from_slice(&reply.stdout).unwrap();
        let command = "ob context set --dry-run --operation read -- doc api -";
        assert_eq!(body["contextChanges"][0]["command"], command);
        let hint = notes(&reply);
        for expected in [
            &format!("OB_PROFILE set to {profile}"),
            "ob context set --dry-run -- doc api -",
            command,
        ] {
            assert!(hint.contains(expected), "{hint}");
        }
        assert!(!hint.contains("ob context set doc api"), "{hint}");
    }
}

/// A header pattern constrains what the client will actually write.
/// The same binding and description can also admit an ordinary ASCII body.
#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn a_swagger_header_pattern_conflict_does_not_require_source_replacement() {
    let server = Server::start(|_| (204, None));
    let host = server.origin.strip_prefix("http://").unwrap();
    let work = Work::new();
    let mut spec = notes_swagger("http", host);
    let op = &mut spec["paths"]["/notes"]["post"];
    op["consumes"] = json!(["text/plain"]);
    op["parameters"][0]["schema"] = json!({"type":"string"});
    op["parameters"][1] =
        json!({"name":"Content-Type","in":"header","type":"string","pattern":"^text/plain$"});
    let (pulled, _) = pull_notes(&work, &spec);
    assert!(!notes(&pulled).contains("cannot both be respected"));
    author_notes(&work);
    let before = work.read(NOTES_DOC);
    for json in [false, true] {
        let mut args = vec![
            "invoke",
            NOTES_DOC,
            "writeNote",
            "--binding",
            NATIVE_NOTE,
            "--input",
            r#"{"body":"café"}"#,
            "--timeout",
            "8s",
        ];
        if json {
            args.push("-Fjson");
        }
        let output = work.run(&args, 3);
        let said = notes(&output);
        assert!(
            said.contains("Content-Type") && said.contains("pattern"),
            "{said}"
        );
        for claim in [
            "correct the OpenAPI description",
            "source add --replace",
            "cannot both be respected",
            "Change either declaration",
        ] {
            assert!(!said.contains(claim), "{said}");
        }
        if json {
            let report: Value = serde_json::from_str(said.lines().last().unwrap()).unwrap();
            assert_eq!(report["code"], "ERR_REFUSED", "{said}");
            assert_eq!(report["mayHaveTakenEffect"], false, "{said}");
            assert_eq!(
                report["diagnostic"]["reason"], "openbindings.openapi.body-unsendable",
                "{said}"
            );
            assert_eq!(
                report["diagnostic"]["remedy"]["kind"], "description",
                "{said}"
            );
            assert!(
                report["diagnostic"]["remedy"]["target"]
                    .as_str()
                    .unwrap()
                    .ends_with("/pattern"),
                "{said}"
            );
        }
        server.empty();
    }
    work.run(
        &[
            "invoke",
            NOTES_DOC,
            "writeNote",
            "--binding",
            NATIVE_NOTE,
            "--input",
            r#"{"body":"abc"}"#,
            "--timeout",
            "8s",
        ],
        0,
    );
    let sent = server.request();
    assert_eq!(sent.field("content-type"), Some("text/plain"));
    assert_eq!(sent.body.as_slice(), b"abc");
    server.empty();
    assert_eq!(work.read(NOTES_DOC), before);
}
