//! Source commands with the built-in example.openapi@1 kind, reading OpenAPI
//! descriptions from a loopback server. The review's checks, as tests.
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    fs,
    io::{BufRead, BufReader, Write},
    net::TcpListener,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Arc, Mutex},
};

#[path = "support/warnings.rs"]
mod warnings;

const V1: &str = include_str!("fixtures/sources/v1.json");
const V2: &str = include_str!("fixtures/sources/v2.json");
/// v1 with a search operation over a changed Task.
const V3: &str = include_str!("fixtures/sources/v3.json");
const BASE: &str = r#"{"openbindings":"0.2.0","name":"Tasks","version":"1.0.0","operations":{}}"#;

type Files = Arc<Mutex<HashMap<String, String>>>;

struct Server {
    origin: String,
    files: Files,
    hits: Arc<Mutex<Vec<String>>>,
}
impl Server {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let files: Files = Arc::new(Mutex::new(HashMap::from([
            ("/v1.json".to_owned(), V1.to_owned()),
            ("/v2.json".to_owned(), V2.to_owned()),
            ("/openapi.json".to_owned(), V1.to_owned()),
        ])));
        let hits = Arc::new(Mutex::new(Vec::new()));
        let (served, seen) = (files.clone(), hits.clone());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                if reader.read_line(&mut line).is_err() {
                    continue;
                }
                let target = line.split_whitespace().nth(1).unwrap_or("").to_owned();
                loop {
                    let mut header = String::new();
                    if reader.read_line(&mut header).unwrap_or(0) == 0 || header == "\r\n" {
                        break;
                    }
                }
                seen.lock().unwrap().push(target.clone());
                let path = target.split('?').next().unwrap_or_default();
                let _ = match served.lock().unwrap().get(path) {
                    Some(body) => write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    ),
                    None => write!(
                        stream,
                        "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    ),
                };
            }
        });
        Self {
            origin,
            files,
            hits,
        }
    }
    fn serve(&self, path: &str, body: &str) {
        self.files
            .lock()
            .unwrap()
            .insert(path.to_owned(), body.to_owned());
    }
    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.origin)
    }
    fn hits(&self) -> Vec<String> {
        self.hits.lock().unwrap().clone()
    }
}

struct Session(tempfile::TempDir);
struct Reply {
    stdout: String,
    stderr: String,
    code: i32,
}
impl Session {
    fn new() -> Self {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/source-tests");
        fs::create_dir_all(&dir).unwrap();
        Self(tempfile::tempdir_in(dir).unwrap())
    }
    fn path(&self, file: &str) -> PathBuf {
        self.0.path().join(file)
    }
    fn put(&self, file: &str, text: &str) {
        fs::write(self.path(file), text).unwrap();
    }
    fn put_json(&self, file: &str, value: &Value) {
        self.put(file, &format!("{value:#}\n"));
    }
    fn text(&self, file: &str) -> String {
        fs::read_to_string(self.path(file)).unwrap()
    }
    fn json(&self, file: &str) -> Value {
        serde_json::from_str(&self.text(file)).unwrap()
    }
    fn ob(&self, args: &[&str]) -> Reply {
        self.ob_in(args, "")
    }
    fn ob_in(&self, args: &[&str], input: &str) -> Reply {
        let mut child = Command::new(env!("CARGO_BIN_EXE_ob"))
            .args(args)
            .env("OB_CONFIG_DIR", self.path("config"))
            .current_dir(self.0.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        let out = child.wait_with_output().unwrap();
        warnings::check(&out.stdout, &out.stderr);
        Reply {
            stdout: String::from_utf8(out.stdout).unwrap(),
            stderr: String::from_utf8(out.stderr).unwrap(),
            code: out.status.code().unwrap_or(-1),
        }
    }
}
impl Reply {
    fn code(self, n: i32) -> Self {
        assert_eq!(
            self.code, n,
            "stdout={}\nstderr={}",
            self.stdout, self.stderr
        );
        self
    }
}

/// A formatted document with httpApi added from the server's origin, pulled.
fn pulled(s: &Session, server: &Server, file: &str) {
    s.put(file, BASE);
    s.ob(&["fmt", file]).code(0);
    let data = json!({"origin": server.url("/openapi.json")}).to_string();
    s.ob(&[
        "source",
        "add",
        file,
        "httpApi",
        "--kind",
        "example.openapi@1",
        "--data",
        &data,
    ])
    .code(0);
    s.ob(&["fmt", "--check", file]).code(0);
    s.ob(&["source", "pull", file, "httpApi"]).code(0);
}

#[test]
#[ignore = "requires a loopback socket; run with --include-ignored on a socket-enabled host"]
fn added_and_pulled_entries_keep_the_document_layout() {
    let (s, server) = (Session::new(), Server::start());
    pulled(&s, &server, "layout.json");
    let r = s.ob(&["fmt", "--check", "layout.json"]);
    assert_eq!(r.code, 0, "{}", s.text("layout.json"));
    // An embedded description keeps its tokens exactly, laid out as ob fmt
    // lays out the data it belongs to.
    s.put("two.json", BASE);
    s.ob(&["fmt", "two.json"]).code(0);
    let artifact = format!("{{\"artifact\":{V1}}}");
    s.ob_in(
        &[
            "source",
            "add",
            "two.json",
            "httpApi",
            "--kind",
            "example.openapi@1",
            "--data",
            "-",
        ],
        &artifact,
    )
    .code(0);
    s.ob(&["source", "pull", "two.json"]).code(0);
    let r = s.ob(&["fmt", "--check", "two.json"]);
    assert_eq!(r.code, 0, "{}", s.text("two.json"));
}

#[test]
#[ignore = "requires a loopback socket; run with --include-ignored on a socket-enabled host"]
fn applying_a_schema_proposal_keeps_the_authors_annotations() {
    let (s, server) = (Session::new(), Server::start());
    pulled(&s, &server, "annot.json");
    let mut doc = s.json("annot.json");
    doc["schemas"]["NewTask"]["description"] = json!("author note");
    doc["schemas"]["NewTask"]["properties"]["title"]["examples"] = json!(["Plan"]);
    s.put_json("annot.json", &doc);
    server.serve("/openapi.json", V2);
    let r = s
        .ob(&[
            "source",
            "pull",
            "annot.json",
            "httpApi",
            "--apply=schemas/NewTask",
        ])
        .code(0);
    let schema = &s.json("annot.json")["schemas"]["NewTask"];
    assert_eq!(schema["description"], "author note", "{}", r.stderr);
    assert_eq!(schema["properties"]["title"]["examples"], json!(["Plan"]));
    assert!(schema["properties"].get("dueDate").is_some());
}

#[test]
#[ignore = "requires a loopback socket; run with --include-ignored on a socket-enabled host"]
fn a_source_that_cannot_be_read_says_why() {
    let (s, server) = (Session::new(), Server::start());
    pulled(&s, &server, "missing.json");
    let mut doc = s.json("missing.json");
    doc["sources"]["httpApi"]["data"]["origin"] = json!(server.url("/missing.json"));
    s.put_json("missing.json", &doc);
    // The kind's reason follows ob's sentence, and the kind's code closes
    // the line (S4), as it does for ob invoke.
    let at = server.origin.trim_start_matches("http://");
    let hint = "hint: ob kind example.openapi@1 shows what the kind reads\n";
    let r = s.ob(&["source", "pull", "missing.json", "httpApi"]).code(2);
    assert_eq!(
        r.stderr,
        format!(
            "error: example.openapi@1 could not read source httpApi: {at} answered HTTP 404 \
             instead of serving the OpenAPI document. (example.openapi.acquisition)\n{hint}"
        )
    );
    let add = |data: Value| {
        s.ob(&[
            "source",
            "add",
            "missing.json",
            "other",
            "--kind",
            "example.openapi@1",
            "--data",
            &data.to_string(),
        ])
        .code(2)
        .stderr
    };
    assert_eq!(
        add(json!({"origin": server.url("/missing.json")})),
        format!(
            "error: example.openapi@1 could not check the source: {at} answered HTTP 404 \
             instead of serving the OpenAPI document. (example.openapi.acquisition)\n{hint}"
        )
    );
    // A host nothing listens on: what the kind reads is no next step there,
    // so no hint names it (STYLE S6; panel g9, S6).
    let closed = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    assert_eq!(
        add(json!({"fetch": format!("http://{closed}/openapi.json")})),
        format!(
            "error: example.openapi@1 could not check the source: Could not connect to \
             {closed} to read the OpenAPI document. (example.openapi.unreachable)\n"
        )
    );
    doc["sources"]["httpApi"]["data"]["origin"] = json!(format!("http://{closed}"));
    s.put_json("missing.json", &doc);
    let r = s.ob(&["source", "pull", "missing.json", "httpApi"]).code(2);
    assert_eq!(
        r.stderr,
        format!(
            "error: example.openapi@1 could not read source httpApi: Could not connect to \
             {closed} to read the OpenAPI document. (example.openapi.unreachable)\n"
        )
    );
    // Unnamed, the source is skipped, and its row and its JSON entry carry
    // the code the refusal ends with (choice 79).
    let message = format!(
        "example.openapi@1 could not read source httpApi: Could not connect to {closed} to \
         read the OpenAPI document."
    );
    let r = s.ob(&["source", "pull", "missing.json"]).code(4);
    assert!(
        r.stderr.starts_with(&format!(
            "httpApi   example.openapi@1   skipped: {message} (example.openapi.unreachable)\n"
        )),
        "{}",
        r.stderr
    );
    let r = s
        .ob(&["source", "pull", "missing.json", "--check", "-F", "json"])
        .code(4);
    let report: Value = serde_json::from_str(&r.stdout).unwrap();
    assert_eq!(
        report["sources"][0],
        json!({"source":"httpApi","kind":"example.openapi@1","provider":"built-in",
            "skipped":"unreadable","message":message,"code":"example.openapi.unreachable"})
    );
}

#[test]
#[ignore = "requires a loopback socket; run with --include-ignored on a socket-enabled host"]
fn add_refuses_a_taken_key_unless_the_entry_is_identical() {
    let (s, server) = (Session::new(), Server::start());
    pulled(&s, &server, "taken.json");
    let before = s.text("taken.json");
    // The kind's check, which runs nothing, says what entry the data stands
    // for: another description is refused, and nothing is written.
    let data = json!({"fetch": server.url("/v2.json?probe=4")}).to_string();
    let r = s
        .ob(&[
            "source",
            "add",
            "taken.json",
            "httpApi",
            "--kind",
            "example.openapi@1",
            "--data",
            &data,
        ])
        .code(3);
    assert_eq!(
        r.stderr,
        "error: source httpApi already exists; give --replace to replace it\n"
    );
    assert_eq!(s.text("taken.json"), before);
    // e2e2-provider: the same command again is no change, though the
    // stored entry embeds what the fetch read.
    let fetch = json!({"fetch": server.url("/v1.json")}).to_string();
    let add = [
        "source",
        "add",
        "taken.json",
        "fetched",
        "--kind",
        "example.openapi@1",
        "--data",
        &fetch,
    ];
    s.ob(&add).code(0);
    let fetched = s.text("taken.json");
    assert_eq!(s.ob(&add).code(0).stderr, "no change\n");
    assert_eq!(s.text("taken.json"), fetched);
    s.put("taken.json", &before);
    // The same entry as given is no change, and nothing is sent either.
    let stored = s.json("taken.json")["sources"]["httpApi"]["data"].to_string();
    let hits = server.hits().len();
    let r = s
        .ob(&[
            "source",
            "add",
            "taken.json",
            "httpApi",
            "--kind",
            "example.openapi@1",
            "--data",
            &stored,
        ])
        .code(0);
    assert_eq!(r.stderr, "no change\n");
    assert_eq!(server.hits().len(), hits);
    assert_eq!(s.text("taken.json"), before);
}

#[test]
fn data_that_fails_the_kinds_schema_names_the_problem() {
    let s = Session::new();
    s.put("doc.json", BASE);
    let r = s
        .ob(&[
            "source",
            "add",
            "doc.json",
            "x",
            "--kind",
            "example.openapi@1",
            "--data",
            r#"{"url":"http://x"}"#,
        ])
        .code(2);
    let mut lines = r.stderr.lines();
    assert_eq!(
        lines.next(),
        Some("error: example.openapi@1: source data does not satisfy the kind's schema")
    );
    assert!(
        lines.next().is_some_and(|l| l.starts_with("  at /")),
        "{}",
        r.stderr
    );
    assert!(
        r.stderr
            .ends_with("hint: ob kind example.openapi@1 shows the source-data schema\n"),
        "{}",
        r.stderr
    );
}

#[test]
#[ignore = "requires a loopback socket; run with --include-ignored on a socket-enabled host"]
fn pulling_two_sources_that_share_a_schema_converges() {
    let (s, server) = (Session::new(), Server::start());
    s.put("two.json", BASE);
    let artifact = format!("{{\"artifact\":{V1}}}");
    s.ob_in(
        &[
            "source",
            "add",
            "two.json",
            "httpApi",
            "--kind",
            "example.openapi@1",
            "--data",
            "-",
        ],
        &artifact,
    )
    .code(0);
    let data = json!({"fetch": server.url("/v2.json")}).to_string();
    s.ob(&[
        "source",
        "add",
        "two.json",
        "adminApi",
        "--kind",
        "example.openapi@1",
        "--data",
        &data,
    ])
    .code(0);
    let first = s.ob(&["source", "pull", "two.json", "--apply"]).code(0);
    // adminApi's NewTask differs from the one httpApi added in the same run.
    assert!(
        first
            .stderr
            .contains("warning: schemas/NewTask is contested by adminApi, httpApi"),
        "{}",
        first.stderr
    );
    let snapshot = s.text("two.json");
    for _ in 0..2 {
        let r = s.ob(&["source", "pull", "two.json", "--apply"]).code(0);
        assert_eq!(s.text("two.json"), snapshot, "{}", r.stderr);
    }
    // The report describes the document as written: NewTask is httpApi's.
    let r = s
        .ob(&[
            "source",
            "pull",
            "two.json",
            "--apply",
            "--dry-run",
            "-F",
            "json",
        ])
        .code(0);
    let report: Value = serde_json::from_str(&r.stdout).unwrap();
    assert_eq!(report["change"], "no-change");
    let admin = &report["sources"][1];
    assert_eq!(
        admin["contested"],
        json!([{"entry":"schemas/NewTask","sources":["adminApi","httpApi"]}])
    );
    assert_eq!(
        admin["affected"],
        json!([{"entry":"schemas/NewTask","operation":"createTask","bindings":["createTask.httpApi"],"dependencies":[],"bound":false}])
    );
    // Choosing one source's shape leaves the other stale, as the warning says.
    let choose = "--apply=schemas/NewTask";
    s.ob(&["source", "pull", "two.json", "adminApi", choose])
        .code(0);
    let r = s
        .ob(&["source", "pull", "two.json", "httpApi", "--check"])
        .code(1);
    assert!(
        r.stdout.contains("\n  stale       schemas/NewTask: "),
        "{}",
        r.stdout
    );
}

/// A conflict names one entry it meets, so its hint promises the proposal
/// and the pull again, not the addition (STYLE S6): that run adds the item,
/// or names the next entry it meets, with the hint for it (panel g9, S3).
#[test]
fn a_conflict_over_two_schemas_names_the_next_once_the_first_is_applied() {
    let s = Session::new();
    let api = |extra: Value, paths: Value| {
        let mut doc = json!({"openapi":"3.1.0","info":{"title":"Tasks","version":"1"},"servers":[{"url":"http://127.0.0.1:9"}],
            "paths":{"/tasks":{"post":operation("createTask")}},
            "components":{"schemas":{
                "Task":{"type":"object","properties":{"id":{"type":"string"}}},
                "NewTask":{"type":"object","properties":{"title":{"type":"string"}}}}}});
        for schema in ["Task", "NewTask"] {
            let properties = &mut doc["components"]["schemas"][schema]["properties"];
            for (name, value) in extra.as_object().unwrap() {
                properties[name] = value.clone();
            }
        }
        for (path, item) in paths.as_object().unwrap() {
            doc["paths"][path] = item.clone();
        }
        doc.to_string()
    };
    embedded(&s, "c.json", &api(json!({}), json!({})));
    replace_embedded(
        &s,
        "c.json",
        &api(
            json!({"note":{"type":"string"}}),
            json!({"/tasks/current":{"put":operation("replaceTask")}}),
        ),
    );
    let pull = |apply: &[&str]| {
        s.ob(&[&["source", "pull", "c.json", "httpApi"], apply].concat())
            .code(0)
            .stderr
    };
    let hint = |schema: &str| {
        format!(
            "hint: ob source pull c.json httpApi --apply=schemas/{schema} applies the proposal operations/replaceTask needs, then pulls again\n"
        )
    };
    let conflict =
        |schema: &str| format!("  conflict    operations/replaceTask with schemas/{schema}: ");
    let (one, two) = ("NewTask", "Task");
    let first = pull(&[]);
    assert!(
        first.contains(&conflict(one)) && first.contains(&hint(one)) && !first.contains(&hint(two)),
        "{first}"
    );
    let next = pull(&[&format!("--apply=schemas/{one}")]);
    assert!(
        next.contains(&conflict(two)) && next.contains(&hint(two)) && !next.contains(&hint(one)),
        "{next}"
    );
    let last = pull(&[&format!("--apply=schemas/{two}")]);
    assert!(
        last.contains("  added       operations/replaceTask, bindings/replaceTask.httpApi\n")
            && !last.contains("conflict"),
        "{last}"
    );
}
/// An OpenAPI operation that takes a NewTask and returns a Task.
fn operation(id: &str) -> Value {
    let body = |schema: &str| json!({"application/json":{"schema":{"$ref":format!("#/components/schemas/{schema}")}}});
    json!({"operationId":id,"requestBody":{"required":true,"content":body("NewTask")},"responses":{"200":{"description":"ok","content":body("Task")}}})
}

/// A formatted document holding httpApi with `description` embedded, pulled.
fn embedded(s: &Session, file: &str, description: &str) {
    s.put(file, BASE);
    s.ob(&["fmt", file]).code(0);
    let data = format!("{{\"artifact\":{description}}}");
    s.ob_in(
        &[
            "source",
            "add",
            file,
            "httpApi",
            "--kind",
            "example.openapi@1",
            "--data",
            "-",
        ],
        &data,
    )
    .code(0);
    s.ob(&["source", "pull", file, "httpApi"]).code(0);
}
fn replace_embedded(s: &Session, file: &str, description: &str) {
    let data = format!("{{\"artifact\":{description}}}");
    s.ob_in(
        &[
            "source",
            "add",
            file,
            "httpApi",
            "--kind",
            "example.openapi@1",
            "--data",
            "-",
            "--replace",
        ],
        &data,
    )
    .code(0);
}

#[test]
fn a_conflict_names_what_it_conflicts_with_and_one_apply_brings_the_item_in() {
    let s = Session::new();
    embedded(&s, "c.json", V1);
    replace_embedded(&s, "c.json", V3);
    // e2e-provider: the conflict is with schemas/Task, and applying its
    // proposal is the remedy.
    let r = s.ob(&["source", "pull", "c.json", "--check"]).code(1);
    assert!(
        r.stdout.contains("\n  conflict    operations/searchTasks with schemas/Task: ")
            && !r.stderr.contains("warning: httpApi: conflict")
            && r.stderr.contains("\nhint: ob source pull c.json httpApi --apply=schemas/Task applies the proposal operations/searchTasks needs, then pulls again\n"),
        "{}",
        r.stderr
    );
    // One pull applies the proposal and then adds what waited on it; the
    // conflict is not reported again.
    let r = s
        .ob(&[
            "source",
            "pull",
            "c.json",
            "httpApi",
            "--apply=schemas/Task",
        ])
        .code(0);
    assert!(!r.stderr.contains("conflict"), "{}", r.stderr);
    // Each row says what it changed; the summary counts what was added
    // apart from what was applied.
    assert!(
        r.stderr
            .contains("  applied     schemas/Task: adds property dueDate  (dangerous)\n")
            && r.stderr.contains(
                "  added       operations/searchTasks, bindings/searchTasks.httpApi\nadded 1 operation and 1 binding; applied 1 proposal (1 dangerous); 1 omitted\n"
            ),
        "{}",
        r.stderr
    );
    let doc = s.json("c.json");
    assert_eq!(
        doc["bindings"]["searchTasks.httpApi"]["operation"],
        "searchTasks"
    );
    assert!(
        doc["schemas"]["Task"]["properties"]
            .get("dueDate")
            .is_some()
    );
    // Pulling again changes nothing.
    let before = s.text("c.json");
    let r = s.ob(&["source", "pull", "c.json", "httpApi"]).code(0);
    assert!(
        r.stderr.ends_with("  current     bindings/searchTasks.httpApi\nno change; 1 omitted\nwarning: httpApi: excluded under example.openapi@1 section 3: Webhooks are not callable targets.\n"),
        "{}",
        r.stderr
    );
    assert_eq!(s.text("c.json"), before);
    // The report keeps the role's report for the document given, and the
    // report of the pull run again after applying.
    embedded(&s, "j.json", V1);
    replace_embedded(&s, "j.json", V3);
    let r = s
        .ob(&[
            "source",
            "pull",
            "j.json",
            "httpApi",
            "--apply",
            "--dry-run",
            "-F",
            "json",
        ])
        .code(0);
    let report: Value = serde_json::from_str(&r.stdout).unwrap();
    let pulled = &report["sources"][0];
    assert_eq!(pulled["report"]["omitted"][0]["status"], "conflict");
    assert_eq!(
        pulled["reportAfterApply"]["added"],
        json!([{"binding":"searchTasks.httpApi","operation":"searchTasks"}])
    );
}

/// A-P5 of e2e10: --add with an --apply a conflict waits on pulls again, and
/// what --add leaves is offered by both pulls; one addition has one row, and
/// one warning of what it loses (STYLE S10).
#[test]
fn an_addition_left_by_a_pull_that_applies_is_listed_once() {
    let s = Session::new();
    embedded(&s, "c.json", V1);
    let mut api: Value = serde_json::from_str(V3).unwrap();
    for id in ["ping", "pong"] {
        api["paths"][format!("/{id}")] =
            json!({"get":{"operationId":id,"responses":{"204":{"description":"ok"}}}});
    }
    replace_embedded(&s, "c.json", &api.to_string());
    let args = [
        "source",
        "pull",
        "c.json",
        "httpApi",
        "--add",
        "ping.httpApi",
        "--apply=schemas/Task",
    ];
    for (more, makes) in [(&["--dry-run"][..], "would add"), (&[], "added")] {
        let r = s.ob(&[&args[..], more].concat()).code(0);
        let rows: Vec<_> = r
            .stderr
            .lines()
            .filter(|line| line.contains("operations/") && line.starts_with("  "))
            .collect();
        let row =
            |label: &str, op: &str| format!("  {label:<19}operations/{op}, bindings/{op}.httpApi");
        assert_eq!(
            rows,
            [
                row(makes, "ping"),
                row("a pull would add", "pong"),
                row("a pull would add", "searchTasks"),
            ],
            "{}",
            r.stderr
        );
        assert!(
            r.stderr
                .contains(&format!("\n{makes} 1 operation and 1 binding; ")),
            "{}",
            r.stderr
        );
    }
}

#[test]
fn a_conflict_over_an_operation_says_which_schemas_differ_and_offers_no_hand_binding() {
    // e2e7-newcomer F10 (item 27): an operation written by hand under the
    // key the source offers, with another input. The row says which schema
    // differs, and the hint gives the editor's remedies, never a binding
    // written by hand, which would claim a realization the schemas
    // contradict (spec section 5.3).
    let s = Session::new();
    s.put_json(
        "n.json",
        &json!({"openbindings":"0.2.0","name":"Tasks","version":"1.0.0","operations":{
            "completeTask":{"input":{"type":"object","properties":{"taskId":{"type":"string"}}}}}}),
    );
    let data = format!("{{\"artifact\":{V1}}}");
    s.ob_in(
        &[
            "source",
            "add",
            "n.json",
            "httpApi",
            "--kind",
            "example.openapi@1",
            "--data",
            "-",
        ],
        &data,
    )
    .code(0);
    let r = s.ob(&["source", "pull", "n.json", "httpApi"]).code(0);
    assert!(
        r.stderr.contains("\n  conflict    operations/completeTask (input schema differs): ")
            && r.stderr.contains("\nhint: if it is the same operation, make its schemas equal to the source's in your editor and pull again; if not, give yours another key\nhint: ob source pull n.json httpApi --check -F json shows the schemas the source offers, as offered\n")
            && !r.stderr.contains("write a binding"),
        "{}",
        r.stderr
    );
    assert!(
        s.json("n.json")["bindings"]
            .get("completeTask.httpApi")
            .is_none()
    );
}

#[test]
fn a_check_that_finds_nothing_says_what_it_compared() {
    let s = Session::new();
    embedded(&s, "e.json", V1);
    // e2e-provider: an embedded description is compared with itself. One
    // hint on a passing check, never two (e2e2-ci), says in plain words what
    // was compared, with the kind's own words for the form, and gives the
    // pipeline that checks a newer description (e2e3-provider F2,
    // e2e3-contracts F9). ob reads no URL from the kind's data, so the
    // pipeline holds a placeholder for it.
    // The report is the check's result, on standard output (item 30). The
    // route is a re-add's dry run, which compares the whole source, where
    // the check compares only what the bindings rest on (panel g16, Opus 2).
    let r = s.ob(&["source", "pull", "e.json", "--check"]).code(0);
    assert!(
        r.stdout
            .ends_with("\nfound nothing stale, unmatched or in conflict; 1 omitted\n")
            && r.stderr.ends_with("\nhint: the check compared httpApi's bindings with the source data the document holds, in the kind's form \"Embed a document you have\"; to see whether other data, such as a newer copy of a description, changes the source, re-add it with --dry-run:\n    ob source add e.json httpApi --kind example.openapi@1 --replace --data '<data>' --dry-run\n"),
        "{}\n{}",
        r.stdout,
        r.stderr
    );
    // The form's title is quoted as its name, never a capitalized phrase
    // inside ob's sentence (e2e4-provider F6, e2e4-ci F15).
    assert_eq!(r.stderr.matches("hint:").count(), 1, "{}", r.stderr);
    // Re-adding a newer description without writing, and checking that,
    // finds the drift the plain check could not.
    let before = s.text("e.json");
    let data = format!("{{\"artifact\":{V3}}}");
    s.put("v3.data", &data);
    let added = s.ob_in(
        &[
            "source",
            "add",
            "-",
            "httpApi",
            "--kind",
            "example.openapi@1",
            "--data",
            "@v3.data",
            "--replace",
        ],
        &before,
    );
    let r = s.ob_in(
        &["source", "pull", "-", "httpApi", "--check"],
        &added.code(0).stdout,
    );
    assert_eq!(r.code, 1, "{}", r.stderr);
    assert_eq!(s.text("e.json"), before);
    // A newer description that moves only the server leaves every binding
    // current, so a check of the re-added copy passes; the hint's dry run,
    // and its JSON change, which the pull page's CI example tests, say that
    // the source changes, and the same description again changes nothing.
    let mut moved: Value = serde_json::from_str(V1).unwrap();
    moved["servers"][0]["url"] = json!("http://localhost:18089");
    s.put("moved.data", &json!({"artifact":moved}).to_string());
    s.put("same.data", &format!("{{\"artifact\":{V1}}}"));
    let replace = |data: &str, extra: &[&str]| {
        let mut args = vec![
            "source",
            "add",
            "e.json",
            "httpApi",
            "--kind",
            "example.openapi@1",
            "--replace",
            "--data",
            data,
        ];
        args.extend(extra);
        s.ob(&args)
    };
    let added = s.ob_in(
        &[
            "source",
            "add",
            "-",
            "httpApi",
            "--kind",
            "example.openapi@1",
            "--data",
            "@moved.data",
            "--replace",
        ],
        &before,
    );
    s.ob_in(
        &["source", "pull", "-", "httpApi", "--check"],
        &added.code(0).stdout,
    )
    .code(0);
    let change = |data: &str| {
        let r = replace(data, &["--dry-run", "-F", "json"]).code(0);
        serde_json::from_str::<Value>(&r.stdout).unwrap()["change"].clone()
    };
    assert_eq!(change("@moved.data"), "changed");
    assert_eq!(change("@same.data"), "no-change");
    let r = replace("@moved.data", &["--dry-run"]).code(0);
    assert!(
        r.stdout.contains("+") && r.stdout.contains("localhost:18089"),
        "{}",
        r.stdout
    );
    assert_eq!(s.text("e.json"), before);
}

/// e2e4-ci F14: a source whose kind only a delegate that could not be asked
/// might pull is skipped with that cause on its row, not as a kind this ob
/// does not support. The delegate here is reached through no kind this ob
/// invokes built in, so it is never asked, and nothing is sent. delegate
/// add refuses such a registration (choice 74), so the store holds it as
/// an earlier ob wrote it.
#[test]
fn a_source_skipped_for_a_delegate_that_could_not_be_asked_says_so() {
    let s = Session::new();
    let mut puller: Value =
        serde_json::from_str(include_str!("../src/install/contracts/pull.json")).unwrap();
    puller["name"] = json!("Text Puller");
    puller["version"] = json!("1.0.0");
    let store = s.path("config").join("delegates");
    std::fs::create_dir_all(&store).unwrap();
    // As ob makes its store on Windows: an access list for the user alone,
    // which what is written in it takes.
    #[cfg(windows)]
    {
        let user = Command::new("whoami").output().unwrap();
        let user = String::from_utf8(user.stdout).unwrap();
        let grant = format!("{}:(OI)(CI)F", user.trim());
        let set = Command::new("icacls")
            .arg(&store)
            .args(["/inheritance:r", "/grant:r", &grant])
            .output()
            .unwrap();
        assert!(set.status.success(), "{set:?}");
    }
    std::fs::write(
        store.join("d_0001.obi"),
        format!("{{\"jobs\":[\"pull\"],\"preferences\":{{}}}}\n{puller}"),
    )
    .unwrap();
    std::fs::write(store.join("sequence"), "1").unwrap();
    // As ob writes its store: the user's alone.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for (path, mode) in [(store.clone(), 0o700), (store.join("d_0001.obi"), 0o600)] {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
        }
    }
    s.put(
        "t.json",
        r#"{"openbindings":"0.2.0","operations":{},"sources":{"text":{"kind":"example.text@1"}}}"#,
    );
    let r = s.ob(&["source", "pull", "t.json"]).code(4);
    assert!(
        r.stderr.contains(
            "\ntext   example.text@1   skipped: nothing that could be asked supports example.text@1 for pull; delegate d_0001 could not be asked\n"
        ) && r.stderr.ends_with(
            "\nhint: ob delegate list shows the registrations\n"
        ),
        "{}",
        r.stderr
    );
    let r = s
        .ob(&["source", "pull", "t.json", "--check", "-F", "json"])
        .code(4);
    let report: Value = serde_json::from_str(&r.stdout).unwrap();
    assert_eq!(report["sources"][0]["skipped"], "delegate-unavailable");
    assert!(report["sources"][0].get("provider").is_none());
    // The skipped row's JSON message is the cause alone, as its text row.
    assert_eq!(
        report["sources"][0]["message"],
        "nothing that could be asked supports example.text@1 for pull; delegate d_0001 could not be asked"
    );
    // With -q, not even the warning that names the delegate (R11).
    let r = s.ob(&["source", "pull", "t.json", "--check", "-q"]).code(4);
    assert_eq!((r.stdout.as_str(), r.stderr.as_str()), ("", ""));
    // Named, the source is refused with the same cause, and the refusal
    // ends as the pull page's exit 3 row does (STYLE S4, S2).
    let r = s.ob(&["source", "pull", "t.json", "text"]).code(3);
    assert!(
        r.stderr.contains(
            "error: nothing that could be asked supports example.text@1 for pull; delegate d_0001 could not be asked, so nothing was written\n"
        ),
        "{}",
        r.stderr
    );
    // An add could not establish support either: pull's sentence, for check,
    // and the same hint (e2e9-delegate F10), with the did-you-mean of a kind
    // close to one this ob supports.
    let add = |kind: &str| {
        s.ob(&["source", "add", "t.json", "more", "--kind", kind])
            .code(3)
    };
    let unestablished = |kind: &str| {
        format!(
            "\nerror: nothing that could be asked supports {kind} for check; delegate d_0001 could not be asked, so nothing was written\n"
        )
    };
    let registrations = "hint: ob delegate list shows the registrations\n";
    let r = add("example.text@1");
    assert!(
        r.stderr.ends_with(&format!(
            "{}{registrations}",
            unestablished("example.text@1")
        )),
        "{}",
        r.stderr
    );
    let r = add("openapi");
    assert!(
        r.stderr.ends_with(&format!(
            "{}hint: did you mean example.openapi@1?\n\
             hint: did you mean local.openapi-3.1.r3?\n\
             hint: did you mean local.openapi-3.0.r3?\n{registrations}",
            unestablished("openapi")
        )),
        "{}",
        r.stderr
    );
}

/// Choice 78: a pull follows its source, so it undoes a schema's rename, and
/// says so: its rows name the references that move and a warning the schema
/// left with none, where they said "changes anyOf" and no more.
#[test]
fn a_pull_that_undoes_a_rename_says_so() {
    let s = Session::new();
    let api = |item: Value| {
        let get = |id: &str, schema: Value| {
            json!({"get":{"operationId":id,"responses":{
            "200":{"description":"ok","content":{"application/json":{"schema":schema}}},
            "404":{"description":"no","content":{"application/json":{"schema":{"$ref":"#/components/schemas/Error"}}}}}}})
        };
        let reference = json!({"$ref":"#/components/schemas/Item"});
        json!({"openapi":"3.1.0","info":{"title":"Stock","version":"1"},"servers":[{"url":"http://127.0.0.1:9"}],
            "paths":{"/item":get("getItem", reference.clone()),"/items":get("listItems", json!({"type":"array","items":reference}))},
            "components":{"schemas":{"Item":{"type":"object","properties":item},"Error":{"type":"object"}}}})
        .to_string()
    };
    embedded(&s, "c.json", &api(json!({"id":{"type":"string"}})));
    let mut doc = s.json("c.json");
    let operations = doc["operations"].to_string();
    let operations = operations.replace("\"#/schemas/Item\"", "\"#/schemas/StockItem\"");
    doc["operations"] = serde_json::from_str(&operations).unwrap();
    let schemas = doc["schemas"].as_object_mut().unwrap();
    let item = schemas.remove("Item").unwrap();
    schemas.insert("StockItem".into(), item);
    s.put_json("c.json", &doc);
    replace_embedded(
        &s,
        "c.json",
        &api(json!({"id":{"type":"string"},"bay":{"type":"string"}})),
    );
    let row = |verb: &str, binding: &str, operation: &str| {
        format!(
            "  {verb:<14}bindings/{binding}: {operation}'s output: changes anyOf: $ref #/schemas/StockItem becomes #/schemas/Item  (non-breaking)\n"
        )
    };
    let apply = ["source", "pull", "c.json", "httpApi", "--apply"];
    let dry = s.ob(&[&apply[..], &["--dry-run"]].concat()).code(0).stderr;
    assert!(
        dry.contains(&row("would apply", "getItem.httpApi", "getItem"))
            && dry.contains(&row("would apply", "listItems.httpApi", "listItems"))
            && dry.ends_with("\nwould add 1 schema; would apply 2 proposals\nwarning: schemas/StockItem would have no references left: bindings/getItem.httpApi and bindings/listItems.httpApi, as proposed, name schemas/Item\n"),
        "{dry}"
    );
    let applied = s.ob(&apply).code(0).stderr;
    assert!(
        applied.ends_with("\nadded 1 schema; applied 2 proposals\nwarning: schemas/StockItem has no references left: bindings/getItem.httpApi and bindings/listItems.httpApi, as applied, name schemas/Item\n"),
        "{applied}"
    );
    let shown = s.ob(&["show", "c.json"]).code(0).stdout;
    assert!(shown.contains("  StockItem   0 references\n"), "{shown}");
    let again = s.ob(&apply).code(0).stderr;
    assert!(!again.contains("references left"), "{again}");
}

/// The contested hint's steps settle the contest (choice 78): under names of
/// their own, with the operation both sources bind split, each source's shape
/// is held and a check passes.
#[test]
fn the_contested_hint_settles_the_contest() {
    let s = Session::new();
    let api = |title: &str, own: &str| {
        let response = json!({"200":{"description":"ok","content":{"application/json":{"schema":{"$ref":"#/components/schemas/Order"}}}}});
        json!({"openapi":"3.1.0","info":{"title":title,"version":"1"},"servers":[{"url":"http://127.0.0.1:9"}],
            "paths":{"/orders":{"get":{"operationId":"listOrders","responses":response}}},
            "components":{"schemas":{"Order":{"type":"object","properties":{"id":{"type":"string"},own:{"type":"string"}}}}}})
    };
    let add = |key: &str, own: &str| {
        let data = json!({"artifact":api(key, own)}).to_string();
        let kind = ["--kind", "example.openapi@1", "--replace", "--data", "-"];
        let args = [&["source", "add", "c.json", key][..], &kind].concat();
        s.ob_in(&args, &data).code(0);
    };
    s.put("c.json", BASE);
    for key in ["billing", "orders"] {
        add(key, "total");
    }
    s.ob(&["source", "pull", "c.json"]).code(0);
    add("billing", "invoice");
    add("orders", "status");
    let check = ["source", "pull", "c.json", "--check"];
    let r = s.ob(&check).code(1);
    assert!(
        r.stderr.contains("\nhint: to settle schemas/Order, give each source's schema a name of its own in your editor, and split listOrders, which both bind; the names hold until a source's schema changes\n"),
        "{}",
        r.stderr
    );
    let mut doc = s.json("c.json");
    for (key, own, schema, operation) in [
        ("billing", "invoice", "Invoice", "listInvoices"),
        ("orders", "status", "OrderLine", "listOrders"),
    ] {
        doc["schemas"][schema] = api(key, own)["components"]["schemas"]["Order"].clone();
        doc["operations"][operation] = doc["operations"]["listOrders"].clone();
        doc["operations"][operation]["output"] = json!({"$ref":format!("#/schemas/{schema}")});
        doc["bindings"][format!("listOrders.{key}")]["operation"] = json!(operation);
    }
    doc["schemas"].as_object_mut().unwrap().remove("Order");
    s.put_json("c.json", &doc);
    let r = s.ob(&check).code(0);
    assert!(!r.stderr.contains("contested"), "{}", r.stderr);
}

/// Choice 79 (e2e10-evaluator seam 3): a source read from a URL derives its
/// description from what the URL serves now, while its data stays the
/// same, so ob cannot tell its own earlier description from the author's.
/// A replace that keeps one which differs from what the kind derives now
/// says so, naming both, and removing it takes the kind's.
#[test]
#[ignore = "requires a loopback socket; run with --include-ignored on a socket-enabled host"]
fn a_replace_that_keeps_a_description_the_kind_no_longer_derives_says_so() {
    let (s, server) = (Session::new(), Server::start());
    pulled(&s, &server, "live.json");
    let before = s.json("live.json")["sources"]["httpApi"]["description"].clone();
    assert_eq!(before, "Task Manager API 1.4.0");
    server.serve("/openapi.json", V2);
    let data = json!({"origin": server.url("/openapi.json")}).to_string();
    let add = |extra: &[&str]| {
        let args = [
            &[
                "source",
                "add",
                "live.json",
                "httpApi",
                "--kind",
                "example.openapi@1",
                "--data",
                &data,
                "--replace",
            ][..],
            extra,
        ]
        .concat();
        s.ob(&args).code(0)
    };
    let warning = "warning: source httpApi keeps its description \"Task Manager API 1.4.0\", though example.openapi@1 now derives \"Task Manager API 1.5.0\"\n\
                   hint: to take the kind's, remove the description of source httpApi in your editor and run the add again\n";
    assert_eq!(add(&[]).stderr, format!("no change\n{warning}"));
    let r = add(&["--dry-run"]);
    assert_eq!(
        r.stderr,
        format!(
            "no change\n{}",
            warning.replacen(" keeps ", " would keep ", 1)
        )
    );
    let j: Value = serde_json::from_str(&add(&["-F", "json"]).stdout).unwrap();
    assert_eq!(
        j["warnings"][0]["message"],
        "source httpApi keeps its description \"Task Manager API 1.4.0\", though example.openapi@1 now derives \"Task Manager API 1.5.0\""
    );
    let mut doc = s.json("live.json");
    doc["sources"]["httpApi"]
        .as_object_mut()
        .unwrap()
        .remove("description");
    s.put_json("live.json", &doc);
    let r = add(&[]);
    assert!(
        r.stderr
            .starts_with("replaced source httpApi (example.openapi@1, Task Manager API 1.5.0"),
        "{}",
        r.stderr
    );
    assert!(!r.stderr.contains("warning:"), "{}", r.stderr);
}
