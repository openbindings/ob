//! Source commands with the built-in OpenAPI 3.1 kind, reading OpenAPI
//! descriptions embedded or from a loopback server. The review's checks, as
//! tests.
#[path = "support/job_contract.rs"]
mod job_contract;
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
const KIND: &str = "local.openapi-3.1.r4";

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

/// A formatted document with httpApi added from the description the server
/// serves, pulled.
fn pulled(s: &Session, server: &Server, file: &str) {
    s.put(file, BASE);
    s.ob(&["fmt", file]).code(0);
    let url = server.url("/openapi.json");
    s.ob(&["source", "add", file, "httpApi", "--from", &url])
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
    let document = format!("{{\"document\":{V1}}}");
    s.ob_in(
        &[
            "source", "add", "two.json", "httpApi", "--kind", KIND, "--data", "-",
        ],
        &document,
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
    let url = server.url("/openapi.json");
    let replace = ["source", "add", "annot.json", "httpApi", "--replace"];
    s.ob(&[&replace[..], &["--from", &url]].concat()).code(0);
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

/// A source whose description the kind cannot read: named, the pull is
/// refused with the kind's reason after ob's sentence and the kind's code
/// closing the line (S4), as for ob invoke; unnamed, the source is skipped,
/// and its row and its JSON entry carry the code the refusal ends with
/// (choice 79).
#[test]
fn a_source_that_cannot_be_read_says_why() {
    let s = Session::new();
    let mut doc: Value = serde_json::from_str(BASE).unwrap();
    let location = "https://api.example.test/openapi.json";
    doc["sources"] = json!({"httpApi": {"kind": KIND, "data": {"location": location}}});
    s.put_json("missing.json", &doc);
    let code = "openbindings.openapi.document-retrieval-unimplemented";
    let message = format!(
        "{KIND} could not read source httpApi: OpenAPI adapter admission: \
         document-retrieval-unimplemented: No entry document was supplied for the source location \"{location}\". \
         Supply the resource at {location}."
    );
    let r = s.ob(&["source", "pull", "missing.json", "httpApi"]).code(2);
    assert_eq!(
        r.stderr,
        format!(
            "error: {message} ({code})\nhint: --from embeds a copy. Check where calls will go after redirects. A preview with --dry-run makes no edit. Applying fetches the URL again:\n    ob source add missing.json httpApi --from {location} --replace\n"
        )
    );
    let r = s.ob(&["source", "pull", "missing.json"]).code(4);
    assert!(
        r.stderr
            .starts_with(&format!("httpApi   {KIND}   skipped: {message} ({code})\n")),
        "{}",
        r.stderr
    );
    let r = s
        .ob(&["source", "pull", "missing.json", "--check", "-F", "json"])
        .code(4);
    let report: Value = serde_json::from_str(&r.stdout).unwrap();
    assert_eq!(
        report["sources"][0],
        json!({"source":"httpApi","kind":KIND,"provider":"built-in",
            "skipped":"unreadable","message":message,"code":code})
    );
}

/// The refused description read identifies the service and the local-file route.
#[test]
#[ignore = "requires a loopback socket; run with --include-ignored on a socket-enabled host"]
fn a_refused_description_read_names_the_service_and_local_file_route() {
    let s = Session::new();
    s.put("missing.json", BASE);
    let closed = "127.0.0.1:9";
    let url = format!("http://{closed}/openapi.json");
    let r = s
        .ob(&["source", "add", "missing.json", "other", "--from", &url])
        .code(2);
    assert_eq!(
        r.stderr,
        format!(
            "error: cannot read {url}: the connection was refused (ERR_DOCUMENT_UNREADABLE)\nhint: check that the service at {closed} is running, or give a file with --from FILE --location URL\n"
        )
    );
    assert_eq!(s.text("missing.json"), BASE);
}

#[test]
#[ignore = "requires a loopback socket; run with --include-ignored on a socket-enabled host"]
fn add_refuses_a_taken_key_unless_the_entry_is_identical() {
    let (s, server) = (Session::new(), Server::start());
    pulled(&s, &server, "taken.json");
    let before = s.text("taken.json");
    // Another description is refused, and nothing is written.
    let v2 = server.url("/v2.json?probe=4");
    let r = s
        .ob(&["source", "add", "taken.json", "httpApi", "--from", &v2])
        .code(3);
    assert_eq!(
        r.stderr,
        "error: source httpApi already exists\nhint: give --replace to replace this source\n"
    );
    assert_eq!(s.text("taken.json"), before);
    // e2e2-provider: the same command again is no change, though the
    // stored entry embeds what the fetch read.
    let v1 = server.url("/v1.json");
    let add = ["source", "add", "taken.json", "fetched", "--from", &v1];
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
            KIND,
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
            KIND,
            "--data",
            r#"{"url":"http://x"}"#,
        ])
        .code(2);
    let mut lines = r.stderr.lines();
    assert_eq!(
        lines.next(),
        Some(format!("error: {KIND}: source data does not satisfy the kind's schema").as_str())
    );
    assert!(
        lines.next().is_some_and(|l| l.starts_with("  at /")),
        "{}",
        r.stderr
    );
    assert!(
        r.stderr.ends_with(&format!(
            "hint: ob kind {KIND} shows the source-data schema\n"
        )),
        "{}",
        r.stderr
    );
}

#[test]
#[ignore = "requires a loopback socket; run with --include-ignored on a socket-enabled host"]
fn pulling_two_sources_that_share_a_schema_converges() {
    let (s, server) = (Session::new(), Server::start());
    s.put("two.json", BASE);
    let document = format!("{{\"document\":{V1}}}");
    s.ob_in(
        &[
            "source", "add", "two.json", "httpApi", "--kind", KIND, "--data", "-",
        ],
        &document,
    )
    .code(0);
    let v2 = server.url("/v2.json");
    s.ob(&["source", "add", "two.json", "adminApi", "--from", &v2])
        .code(0);
    let first = s.ob(&["source", "pull", "two.json", "--apply"]).code(0);
    // adminApi needs a different createTask input, while both sources
    // can reuse operations with the same contract.
    assert!(
        first
            .stderr
            .contains("conflict    operations/createTask (input schema differs)"),
        "{}",
        first.stderr
    );
    assert!(first.stderr.contains("reused operations/listTasks"));
    let snapshot = s.text("two.json");
    for _ in 0..2 {
        let r = s.ob(&["source", "pull", "two.json", "--apply"]).code(0);
        assert_eq!(s.text("two.json"), snapshot, "{}", r.stderr);
    }
    let original = s.json("two.json");
    s.ob(&[
        "source",
        "pull",
        "two.json",
        "adminApi",
        "--prefix=admin.",
        "--add=admin.createTask.adminApi",
    ])
    .code(0);
    s.ob(&["source", "pull", "two.json", "--check"]).code(0);
    let current = s.json("two.json");
    assert_eq!(
        current["schemas"]["NewTask"],
        original["schemas"]["NewTask"]
    );
    assert_eq!(
        current["operations"]["createTask"],
        original["operations"]["createTask"]
    );
    assert_eq!(
        current["bindings"]["admin.createTask.adminApi"]["operation"],
        "admin.createTask"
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
            "hint: ob source pull c.json httpApi --apply=schemas/{schema} applies the proposal operations/replaceTask needs; run a second pull for any additions (plain --apply applies eligible proposals and additions in one run)\n"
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
        last.contains(
            "  a pull would add   operations/replaceTask, bindings/replaceTask.httpApi\n"
        ) && !last.contains("conflict"),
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
    let data = format!("{{\"document\":{description}}}");
    s.ob_in(
        &[
            "source", "add", file, "httpApi", "--kind", KIND, "--data", "-",
        ],
        &data,
    )
    .code(0);
    s.ob(&["source", "pull", file, "httpApi"]).code(0);
}
fn replace_embedded(s: &Session, file: &str, description: &str) {
    let data = format!("{{\"document\":{description}}}");
    s.ob_in(
        &[
            "source",
            "add",
            file,
            "httpApi",
            "--kind",
            KIND,
            "--data",
            "-",
            "--replace",
        ],
        &data,
    )
    .code(0);
}

#[test]
fn a_named_apply_settles_the_conflict_and_leaves_the_new_offer_for_a_plain_pull() {
    let s = Session::new();
    embedded(&s, "c.json", V1);
    replace_embedded(&s, "c.json", V3);
    // e2e-provider: the conflict is with schemas/Task, and applying its
    // proposal is the remedy.
    let r = s.ob(&["source", "pull", "c.json", "--check"]).code(1);
    assert!(
        r.stdout.contains("\n  conflict    operations/searchTasks with schemas/Task: ")
            && !r.stderr.contains("warning: httpApi: conflict")
            && r.stderr.contains("\nhint: ob source pull c.json httpApi --apply=schemas/Task applies the proposal operations/searchTasks needs; run a second pull for any additions (plain --apply applies eligible proposals and additions in one run)\n"),
        "{}",
        r.stderr
    );
    // The second report offers what waited on the proposal.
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
    assert!(
        r.stderr
            .contains("  applied            schemas/Task: The proposed schema adds \"/properties/dueDate\". (dangerous)\n")
            && r.stderr.contains(
                "  a pull would add   operations/searchTasks, bindings/searchTasks.httpApi\napplied 1 proposal (1 dangerous); 1 omitted\n"
            ),
        "{}",
        r.stderr
    );
    let doc = s.json("c.json");
    assert!(doc["bindings"].get("searchTasks.httpApi").is_none());
    assert!(doc["operations"].get("searchTasks").is_none());
    assert!(
        doc["schemas"]["Task"]["properties"]
            .get("dueDate")
            .is_some()
    );
    s.ob(&["source", "pull", "c.json", "httpApi"]).code(0);
    assert_eq!(
        s.json("c.json")["bindings"]["searchTasks.httpApi"]["operation"],
        "searchTasks"
    );
    // With the addition taken, pulling again changes nothing.
    let before = s.text("c.json");
    let r = s.ob(&["source", "pull", "c.json", "httpApi"]).code(0);
    assert!(
        r.stderr.ends_with("  current     schemas/Task\nno change; 1 omitted\nwarning: httpApi: excluded under OA31-025: The webhook \"taskCompleted\" is not a Paths operation, so no binding can name it (OA31-025).\n"),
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
    assert_eq!(pulled["appliedAdditions"], json!(["searchTasks.httpApi"]));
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
    let data = format!("{{\"document\":{V1}}}");
    s.ob_in(
        &[
            "source", "add", "n.json", "httpApi", "--kind", KIND, "--data", "-",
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
    // was compared and gives the pipeline that checks a newer description
    // (e2e3-provider F2, e2e3-contracts F9). The source holds no location,
    // so the command holds a placeholder for the description file.
    // The report is the check's result, on standard output (item 30). The
    // route is a re-add's dry run, which compares the whole source, where
    // the check compares only what the bindings rest on (panel g16, Opus 2).
    let r = s.ob(&["source", "pull", "e.json", "--check"]).code(0);
    assert!(
        r.stdout
            .ends_with("\nfound nothing stale, unmatched or in conflict; 1 omitted\n")
            && r.stderr.ends_with("\nhint: the check compared httpApi's bindings with the source data the document holds; to compare a newer copy of the description, re-add it from its file with --dry-run:\n    ob source add e.json httpApi --from '<file>' --replace --dry-run\n"),
        "{}\n{}",
        r.stdout,
        r.stderr
    );
    assert_eq!(r.stderr.matches("hint:").count(), 1, "{}", r.stderr);
    // Re-adding a newer description without writing, and checking that,
    // finds the drift the plain check could not.
    let before = s.text("e.json");
    let data = format!("{{\"document\":{V3}}}");
    s.put("v3.data", &data);
    let added = s.ob_in(
        &[
            "source",
            "add",
            "-",
            "httpApi",
            "--kind",
            KIND,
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
    s.put("moved.data", &json!({"document":moved}).to_string());
    s.put("same.data", &format!("{{\"document\":{V1}}}"));
    let replace = |data: &str, extra: &[&str]| {
        let mut args = vec![
            "source",
            "add",
            "e.json",
            "httpApi",
            "--kind",
            KIND,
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
            KIND,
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
    let mut puller: Value = serde_json::from_str(job_contract::pull()).unwrap();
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
            "\ntext   example.text@1   skipped: nothing that could be asked supports example.text@1 for pull; provider d_0001 could not be asked\n"
        ) && r.stderr.ends_with(
            "\nhint: ob provider list shows the registrations. Restore the unavailable provider before retrying the pull\n"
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
        "nothing that could be asked supports example.text@1 for pull; provider d_0001 could not be asked"
    );
    // With -q, not even the warning that names the delegate (R11).
    let r = s.ob(&["source", "pull", "t.json", "--check", "-q"]).code(4);
    assert_eq!((r.stdout.as_str(), r.stderr.as_str()), ("", ""));
    // Named, the source is refused with the same cause, and the refusal
    // ends as the pull page's exit 3 row does (STYLE S4, S2).
    let r = s.ob(&["source", "pull", "t.json", "text"]).code(3);
    assert!(
        r.stderr.contains(
            "error: nothing that could be asked supports example.text@1 for pull; provider d_0001 could not be asked, so nothing was written\n"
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
            "\nerror: nothing that could be asked supports {kind} for check; provider d_0001 could not be asked, so nothing was written\n"
        )
    };
    let registrations = "hint: ob provider list shows the registrations\n";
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
            "{}hint: did you mean local.openapi-3.2.r5?\n\
             hint: did you mean local.openapi-3.1.r4?\n\
             hint: did you mean local.openapi-3.0.r4?\n\
             hint: did you mean local.openapi-2.0.r4?\n{registrations}",
            unestablished("openapi")
        )),
        "{}",
        r.stderr
    );
}

/// The source's changed schema follows its references to the document's name.
#[test]
fn a_pull_updates_the_renamed_schema_in_place() {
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
    let apply = [
        "source",
        "pull",
        "c.json",
        "httpApi",
        "--apply=schemas/StockItem",
    ];
    let applied = s.ob(&apply).code(0).stderr;
    assert!(applied.contains("applied 1 proposal"), "{applied}");
    let after = s.json("c.json");
    assert_eq!(after["operations"], doc["operations"]);
    assert!(after["schemas"].get("Item").is_none());
    assert_eq!(
        after["schemas"]["StockItem"]["properties"]["bay"]["type"],
        "string"
    );
    s.ob(&["source", "pull", "c.json", "httpApi", "--check"])
        .code(0);
}

/// Each binding needs an independent operation before the pull can assess its change.
#[test]
fn splitting_a_shared_operation_lets_both_sources_check_their_contracts() {
    let s = Session::new();
    let api = |title: &str, own: &str| {
        let response = json!({"200":{"description":"ok","content":{"application/json":{"schema":{"$ref":"#/components/schemas/Order"}}}}});
        json!({"openapi":"3.1.0","info":{"title":title,"version":"1"},"servers":[{"url":"http://127.0.0.1:9"}],
            "paths":{"/orders":{"get":{"operationId":"listOrders","responses":response}}},
            "components":{"schemas":{"Order":{"type":"object","properties":{"id":{"type":"string"},own:{"type":"string"}}}}}})
    };
    let add = |key: &str, own: &str| {
        let data = json!({"document":api(key, own)}).to_string();
        let kind = ["--kind", KIND, "--replace", "--data", "-"];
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
    let r = s.ob(&check).code(4);
    for source in ["billing", "orders"] {
        assert!(
            r.stdout
                .contains(&format!("unassessed   bindings/listOrders.{source}:")),
            "{}",
            r.stdout
        );
    }
    assert!(
        r.stdout
            .contains("Give the dependent bindings their own operations.")
    );
    assert!(
        r.stdout
            .contains("openbindings.openapi.operation-contract-shared")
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

#[test]
fn a_source_prefix_survives_replacement_and_applies_to_new_operations() {
    let s = Session::new();
    s.ob(&["init", "doc"]).code(0);
    let api = |shape: &str| {
        json!({
            "openapi":"3.1.0","info":{"title":"Items","version":"1"},"servers":[{"url":"https://example.test"}],
            "components":{"schemas":{"Item":{"type":shape}}},
            "paths":{"/items":{"get":{"operationId":"listItems","parameters":[{"in":"query","name":"q","schema":{"type":shape}}],"responses":{"200":{"description":"ok",
                "content":{"application/json":{"schema":{"$ref":"#/components/schemas/Item"}}}}}}}}
        })
    };
    let add = |key: &str, api: &Value, flags: &[&str]| {
        s.put_json("api.json", api);
        s.ob(&[
            &["source", "add", "doc", key, "--from", "api.json"][..],
            flags,
        ]
        .concat())
            .code(0)
    };
    add("invoices", &api("integer"), &["--pull"]);
    let billing = api("string");
    let conflict = add("billing", &billing, &["--pull"]);
    assert!(conflict.stderr.contains("conflict"), "{}", conflict.stderr);
    s.ob(&["source", "pull", "doc", "billing", "--prefix", "billing_"])
        .code(0);
    let doc = s.json("doc");
    assert_eq!(doc["schemas"]["billing_Item"]["type"], "string");
    assert!(
        doc["operations"]["billing_listItems"]
            .to_string()
            .contains("#/schemas/billing_Item")
    );
    assert_eq!(
        doc["sources"]["billing"]["x-ob-pull"],
        json!({"prefix":"billing_"})
    );
    let mut more = billing.clone();
    more["paths"]["/more"] = more["paths"]["/items"].clone();
    more["paths"]["/more"]["get"]["operationId"] = "moreItems".into();
    add("billing", &more, &["--replace"]);
    let before = s.text("doc");
    let checked = s
        .ob(&["source", "pull", "doc", "billing", "--check", "-F", "json"])
        .code(0);
    assert!(
        checked.stdout.contains("billing_moreItems"),
        "{}",
        checked.stdout
    );
    assert_eq!(s.text("doc"), before);
    s.ob(&["source", "pull", "doc", "billing"]).code(0);
    let after = s.json("doc");
    assert!(after["operations"]["billing_moreItems"].is_object());
    assert!(after["operations"].get("moreItems").is_none());
    let third = add(
        "subscriptions",
        &api("integer"),
        &["--pull", "--prefix", "billing_"],
    );
    assert!(third.stderr.contains("sources billing and subscriptions both pull with the prefix billing_; use --prefix to give one of them another prefix"),"{}",third.stderr);
}

#[test]
fn a_slash_in_a_pull_prefix_is_part_of_the_name_and_escaped_only_in_the_pointer() {
    let s = Session::new();
    s.put("doc", BASE);
    s.put("api.json", V1);
    s.ob(&[
        "source", "add", "doc", "http api", "--from", "api.json", "--pull", "--prefix", "billing/",
    ])
    .code(0);
    let doc = s.json("doc");
    assert_eq!(
        doc["sources"]["http api"]["x-ob-pull"]["prefix"],
        "billing/"
    );
    assert_eq!(
        doc["bindings"]["billing/listTasks.http api"]["operation"],
        "billing/listTasks"
    );
    assert!(doc["schemas"]["billing/Task"].is_object());
    assert!(
        doc["operations"]["billing/listTasks"]
            .to_string()
            .contains("#/schemas/billing~1Task")
    );
    assert!(doc["operations"].get("listTasks").is_none());
    let before = s.text("doc");
    s.ob(&["source", "pull", "doc", "http api"]).code(0);
    assert_eq!(s.text("doc"), before);
}

#[test]
fn a_bad_pull_prefix_names_its_origin_and_leaves_the_document_alone() {
    let s = Session::new();
    s.put("doc", BASE);
    let before = s.text("doc");
    let r = s
        .ob(&["source", "pull", "doc", "x", "--prefix", ""])
        .code(2);
    assert!(r.stderr.contains("--prefix"), "{}", r.stderr);
    assert_eq!(s.text("doc"), before);

    // A prefix belongs to one source, so a pull of every source cannot set it.
    let before = s.text("doc");
    let r = s
        .ob(&["source", "pull", "doc", "--prefix", "billing_"])
        .code(2);
    assert!(
        r.stderr
            .contains("--prefix requires exactly one source key"),
        "{}",
        r.stderr
    );
    assert_eq!(s.text("doc"), before);
    for (member, at) in [
        (json!(false), "/sources/x/x-ob-pull"),
        (json!({"prefix":7}), "/sources/x/x-ob-pull/prefix"),
        (json!({"prefix":""}), "/sources/x/x-ob-pull/prefix"),
    ] {
        let mut doc: Value = serde_json::from_str(BASE).unwrap();
        doc["sources"]["x"] = json!({"kind":KIND,"x-ob-pull":member});
        s.put_json("doc", &doc);
        let before = s.text("doc");
        let r = s.ob(&["source", "pull", "doc", "--check"]).code(2);
        assert!(r.stderr.contains(at), "{}", r.stderr);
        assert_eq!(s.text("doc"), before);
    }
}

#[test]
fn duplicate_keys_name_the_member_in_its_source_format() {
    let s = Session::new();
    s.put("doc", BASE);
    for (input, expected) in [
        (
            r#"{"Sound":1,"\u0053ound":2}"#,
            r#"an object repeats a key "Sound""#,
        ),
        ("Sound: 1\n'Sound': 2", "a mapping repeats a key 'Sound'"),
    ] {
        s.put("description", input);
        let result = s
            .ob(&["source", "add", "doc", "s", "--from", "description"])
            .code(2);
        assert!(result.stderr.contains(expected), "{}", result.stderr);
        assert!(result.stderr.contains("first at line 1, column"));
        assert!(
            result
                .stderr
                .contains("hint: correct the description file and add it again")
        );
    }
}

#[test]
fn a_partial_pull_counts_the_files_and_gives_one_bundle_hint() {
    let s = Session::new();
    let description = json!({
        "openapi": "3.1.0", "info": {"title":"Split", "version":"1"},
        "paths": {
            "/health": {"$ref":"paths.json#/health"},
            "/docs": {"$ref":"paths/docs.json#/docs"},
            "/ready": {"get":{"operationId":"ready","responses":{"204":{"description":"ready"}}}}
        }
    });
    s.put_json("split.json", &description);
    for location in [
        &[][..],
        &["--location", "https://example.test/openapi.json"],
    ] {
        s.put("doc", BASE);
        let result = s
            .ob(&[
                &[
                    "source",
                    "add",
                    "doc",
                    "s",
                    "--from",
                    "split.json",
                    "--pull",
                ],
                location,
            ]
            .concat())
            .code(0);
        assert!(
            result
                .stderr
                .contains("the description refers to 2 files ob was not given"),
            "{}",
            result.stderr
        );
        assert_eq!(
            result
                .stderr
                .matches("hint: bundle the description")
                .count(),
            1
        );
        for file in ["paths.json", "paths/docs.json"] {
            assert!(
                result
                    .stderr
                    .lines()
                    .any(|line| line.starts_with("  ") && line.ends_with(file))
            );
        }
    }
}

#[path = "support/source_check.rs"]
mod source_check;

#[test]
fn draft_refresh_preserves_an_escaped_schema_key_and_its_neighbors() {
    let s = Session::new();
    let api = |item: Value| {
        let get = |id: &str| {
            json!({"get":{"operationId":id,"responses":{
                "200":{"description":"ok","content":{"application/json":{"schema":{"$ref":"#/components/schemas/Item"}}}}
            }}})
        };
        json!({"document":{"openapi":"3.1.0","info":{"title":"Stock","version":"1"},"servers":[{"url":"https://example.invalid"}],
            "paths":{"/a":get("readA"),"/b":get("readB")},
            "components":{"schemas":{"Item":{"type":"object","properties":item}}}}}).to_string()
    };
    s.put("draft", BASE);
    let add = [
        "source", "add", "draft", "api", "--native", "--kind", KIND, "--data", "-",
    ];
    s.ob_in(
        &[&add[..], &["--pull"]].concat(),
        &api(json!({"id":{"type":"string"}})),
    )
    .code(0);
    let mut doc = s.json("draft");
    let name = "stock/~%2F";
    let ops = doc["operations"]
        .to_string()
        .replace("#/schemas/Item", "#/schemas/stock~1~0%252F");
    assert!(ops.contains("stock~1~0"));
    doc["operations"] = serde_json::from_str(&ops).unwrap();
    let schemas = doc["schemas"].as_object_mut().unwrap();
    let original = schemas.remove("Item").unwrap();
    schemas.insert(name.into(), original);
    schemas.insert("stock~1~0%252F".into(), json!(false));
    s.put_json("draft", &doc);
    s.ob_in(
        &[&add[..], &["--replace"]].concat(),
        &api(json!({"id":{"type":"string"},"bay":{"type":"string"}})),
    )
    .code(0);
    let pull = ["source", "pull", "draft", "api", "--native"];
    s.ob(&[&pull[..], &["--apply=schemas/stock/~%2F"]].concat())
        .code(0);
    let after = s.json("draft");
    assert_eq!(after["operations"], doc["operations"]);
    assert_eq!(after["schemas"]["stock~1~0%252F"], false);
    assert_eq!(
        after["schemas"][name]["properties"]["bay"]["type"],
        "string"
    );
    assert!(after["schemas"].get("Item").is_none());
    s.ob(&[&pull[..], &["--check"]].concat()).code(0);
}

/// The pattern rejects the binding's chosen field before any input or
/// network work. A second declared representation can use the same source.
/// Selection, validation and a replacement preview all retain the location.
#[test]
fn a_swagger_header_pattern_locates_a_constraint_without_requiring_replacement() {
    const DOC: &str = "call.obi.json";
    const SWAGGER: &str = "local.openapi-2.0.r4";
    const UTF: &str = "text/plain; charset=utf-8";
    const POINTER: &str = "/paths/~1op/post/parameters/1/pattern";
    const HINT: &str = "check which declared media types satisfy the Content-Type pattern";
    let session = Session::new();
    let source = |header: Value| {
        json!({"document":{
            "swagger":"2.0","info":{"title":"Notes","version":"1"},
            "schemes":["http"],"host":"127.0.0.1:1",
            "paths":{"/op":{"post":{
                "operationId":"write","consumes":[UTF,"application/json"],
                "parameters":[
                    {"in":"body","name":"p","required":true,"schema":{"type":"string"}},
                    header
                ],
                "responses":{"204":{"description":"ok"}}
            }}}
        }})
    };
    let binding = |media: &str| {
        json!({"operation":"write","source":"api","data":{
            "path":"/op","method":"post","media":media
        }})
    };
    let constrained = source(json!({
        "name":"Content-Type","in":"header","type":"string","pattern":"^application/json$"
    }));
    let mut doc = json!({
        "openbindings":"0.2.0","operations":{"write":{}},
        "sources":{"api":{"kind":SWAGGER,"data":constrained}},
        "bindings":{"first":binding(UTF),"second":binding(UTF)}
    });
    let check = |reply: Reply| {
        let text = format!("{}{}", reply.stdout, reply.stderr);
        assert!(text.contains(POINTER) && text.contains(HINT), "{text}");
        for claim in [
            "correct the source description",
            "then replace the source",
            "correct the OpenAPI description",
        ] {
            assert!(!text.contains(claim), "{text}");
        }
    };
    session.put_json(DOC, &doc);
    check(session.ob(&["validate", DOC, "--kinds"]).code(0));
    let selected = session.ob(&["invoke", DOC, "write", "--preflight"]).code(2);
    assert!(
        selected.stderr.contains("ERR_BINDING_NOT_FOUND"),
        "{}",
        selected.stderr
    );
    check(selected);
    let output = session
        .ob(&["invoke", DOC, "write", "--preflight", "-Fjson"])
        .code(2);
    let report: Value = serde_json::from_str(output.stderr.lines().last().unwrap()).unwrap();
    let problems = report["problems"].as_array().unwrap();
    assert_eq!(problems.len(), 2, "{report}");
    for item in problems {
        assert_eq!(item["location"], json!({"source":"api","pointer":POINTER}));
        assert_eq!(
            item["remedy"],
            json!({"kind":"description","target":POINTER})
        );
        assert!(item["step"].as_str().unwrap().contains(HINT), "{item}");
    }

    doc["bindings"]["first"] = binding("application/json");
    session.put_json(DOC, &doc);
    session
        .ob(&["invoke", DOC, "write", "--binding", "first", "--preflight"])
        .code(0);

    // No declared representation meets this enum. Keep the existing source
    // advice even though an enum value repeats the adapter's fixed words.
    doc["sources"]["api"]["data"] = source(json!({
        "name":"Content-Type","in":"header","type":"string",
        "enum":["application/xml","does not match the pattern for header parameter "]
    }));
    session.put_json(DOC, &doc);
    let legacy = session.ob(&["validate", DOC, "--kinds"]).code(0);
    assert!(
        legacy.stderr.contains("correct the source description"),
        "{}",
        legacy.stderr
    );
    let words = format!("{}{}", legacy.stdout, legacy.stderr);
    assert!(
        words.contains("does not match the pattern for header parameter "),
        "{words}"
    );
    assert!(!words.contains(HINT));
    let before = session.text(DOC);
    check(
        session
            .ob_in(
                &[
                    "source",
                    "add",
                    DOC,
                    "api",
                    "--kind",
                    SWAGGER,
                    "--data",
                    "-",
                    "--replace",
                    "--dry-run",
                ],
                &constrained.to_string(),
            )
            .code(0),
    );
    assert_eq!(session.text(DOC), before);
}
