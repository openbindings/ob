//! `ob get` against services on this computer: what it saves, under which name,
//! what it says of it, and what it leaves alone.
use openbindings_cli::kinds::LITERAL_KIND;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    io::{BufRead, BufReader, Write},
    net::{TcpListener, TcpStream},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Arc, Mutex},
    thread,
};

#[path = "support/warnings.rs"]
mod warnings;

/// Bytes that no other writer of JSON gives, so that only a copy equals them.
const TASKS: &str = "{ \"openbindings\":\"0.2.0\",\n\t\"name\": \"T\\u0061sks\", \"operations\" : {\"a\":{}, \"b\":{}} }\n\n";
const WELL_KNOWN: &str = "/.well-known/openbindings";
const MEDIA: &str = "application/vnd.openbindings+json";

/// A service that gives each path its answer, and 404 to every other.
struct Site {
    url: String,
    port: u16,
    asked: Arc<Mutex<Vec<String>>>,
}
impl Site {
    fn new(answers: impl IntoIterator<Item = (&'static str, Vec<u8>)>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let asked = Arc::<Mutex<Vec<String>>>::default();
        let answers: BTreeMap<_, _> = answers.into_iter().collect();
        let record = asked.clone();
        thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let path = request(&stream);
                record.lock().unwrap().push(path.clone());
                let absent = answer("404 Not Found", "text/plain", "none");
                let answer = answers.get(&*path).unwrap_or(&absent);
                // A reader that has enough goes away.
                let _ = stream.write_all(answer);
            }
        });
        Self {
            url: format!("http://127.0.0.1:{port}"),
            port,
            asked,
        }
    }
    fn publishing(document: &str) -> Self {
        Self::new([(WELL_KNOWN, answer("200 OK", MEDIA, document))])
    }
    fn at(&self, path: &str) -> String {
        format!("{}{path}", self.url)
    }
    fn asked(&self) -> Vec<String> {
        self.asked.lock().unwrap().clone()
    }
}
/// Reads one request, and gives the path it asks for.
fn request(stream: &TcpStream) -> String {
    let mut lines = BufReader::new(stream).lines().map(Result::unwrap);
    let first = lines.next().unwrap_or_default();
    lines.take_while(|line| !line.is_empty()).for_each(drop);
    first.split(' ').nth(1).unwrap_or_default().to_owned()
}
fn answer(status: &str, media: &str, body: &str) -> Vec<u8> {
    answer_with(status, &format!("Content-Type: {media}"), body.len(), body)
}
fn answer_with(status: &str, header: &str, length: usize, body: &str) -> Vec<u8> {
    format!("HTTP/1.1 {status}\r\n{header}\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n{body}")
        .into_bytes()
}

struct Desk(tempfile::TempDir);
struct Ended {
    code: Option<i32>,
    out: Vec<u8>,
    err: String,
}
impl Desk {
    fn new() -> Self {
        let desk = Self(tempfile::tempdir().unwrap());
        fs::create_dir(desk.path("here")).unwrap();
        desk
    }
    /// A path beside the folder ob runs in, or in it with `here/`.
    fn path(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }
    fn command(&self, args: &[&str]) -> Command {
        let mut ob = Command::new(env!("CARGO_BIN_EXE_ob"));
        for key in ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "NO_PROXY"] {
            ob.env_remove(key).env_remove(key.to_lowercase());
        }
        ob.arg("get")
            .args(args)
            .current_dir(self.path("here"))
            .env("OB_CONFIG_DIR", self.path("config"))
            .env("PATH", self.path("programs"))
            .stdin(Stdio::null());
        ob
    }
    fn get(&self, args: &[&str]) -> Ended {
        let ended = self.command(args).output().unwrap();
        warnings::check(&ended.stdout, &ended.stderr);
        Ended {
            code: ended.status.code(),
            out: ended.stdout,
            err: String::from_utf8(ended.stderr).unwrap(),
        }
    }
    /// A run that ends well and prints no result.
    #[track_caller]
    fn done(&self, args: &[&str]) -> String {
        let ended = self.get(args);
        assert_eq!(ended.code, Some(0), "{args:?}: {}", ended.err);
        assert_eq!(ended.out, b"", "{args:?}");
        ended.err
    }
    /// A run that ends otherwise, and leaves the folder as it was.
    #[track_caller]
    fn fails(&self, args: &[&str], code: i32) -> String {
        let before = self.files();
        let ended = self.get(args);
        assert_eq!(ended.code, Some(code), "{args:?}: {}", ended.err);
        assert_eq!(ended.out, b"", "{args:?}");
        assert_eq!(self.files(), before, "{args:?}");
        ended.err
    }
    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.path("here").join(name)).unwrap()
    }
    /// Everything in the folder, hidden files too, with what the files hold.
    fn files(&self) -> BTreeMap<String, Option<Vec<u8>>> {
        let name = |path: &Path| path.file_name().unwrap().to_str().unwrap().to_owned();
        fs::read_dir(self.path("here"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .map(|path| (name(&path), fs::read(&path).ok()))
            .collect()
    }
    fn names(&self) -> Vec<String> {
        self.files().into_keys().collect()
    }
}

#[test]
#[ignore = "requires permission to bind a loopback listener"]
fn a_published_document_is_saved_as_it_was_served() {
    let (site, desk) = (Site::publishing(TASKS), Desk::new());
    let name = format!("127.0.0.1-{}.obi.json", site.port);
    let said = desk.done(&[&site.url]);
    let calls = "  calls nothing: it has no bindings\n";
    assert_eq!(
        said,
        format!("saved {name}: \"Tasks\", 2 operations\n{calls}")
    );
    assert_eq!(desk.read(&name), TASKS);
    assert_eq!(site.asked(), [WELL_KNOWN]);

    // The address of discovery itself says nothing of the interface either.
    let said = desk.fails(&[&site.at(WELL_KNOWN)], 3);
    let taken = format!("error: {name} already exists; give --force to replace it\n");
    assert_eq!(said, taken);
    assert_eq!(site.asked().len(), 1);

    // A name of one's own, in another folder too.
    fs::create_dir(desk.path("here/apis")).unwrap();
    desk.done(&[&site.url, "apis/mine.json"]);
    assert_eq!(desk.read("apis/mine.json"), TASKS);
}

#[test]
#[ignore = "requires permission to bind a loopback listener"]
fn a_document_at_its_own_address_is_named_after_it() {
    let tasks = || answer("200 OK", MEDIA, TASKS);
    let site = Site::new([
        ("/apis/tasks.obi.json?v=1", tasks()),
        ("/apis/my%20tasks.json", tasks()),
        ("/apis/..%2f..%2fout.json", tasks()),
        ("/apis/", tasks()),
        ("/apis/.profile", tasks()),
        ("/apis/con.json", tasks()),
        ("/openbindings", tasks()),
    ]);
    let desk = Desk::new();
    desk.done(&[&site.at("/apis/tasks.obi.json?v=1#x")]);
    desk.done(&[&site.at("/apis/my%20tasks.json")]);
    assert_eq!(desk.names(), ["my tasks.json", "tasks.obi.json"]);
    assert_eq!(desk.read("my tasks.json"), TASKS);

    let host = format!("127.0.0.1-{}.obi.json", site.port);
    for path in [
        "/apis/",
        "/apis/..%2f..%2fout.json",
        "/apis/.profile",
        "/apis/con.json",
    ] {
        desk.done(&[&site.at(path)]);
        assert_eq!(
            desk.names(),
            [&*host, "my tasks.json", "tasks.obi.json"],
            "{path}"
        );
        fs::remove_file(desk.path("here").join(&host)).unwrap();
    }
    assert!(!desk.path("out.json").exists());

    // A name that says nothing of JSON gets the ending, and a typed one stays.
    desk.done(&[&site.at("/openbindings")]);
    assert_eq!(desk.read("openbindings.obi.json"), TASKS);
    desk.done(&[&site.at("/openbindings"), "openbindings"]);
    assert_eq!(desk.read("openbindings"), TASKS);
}

#[test]
#[ignore = "requires permission to bind a loopback listener"]
fn what_is_served_oddly_is_saved_with_a_warning() {
    let last = Site::new([("/tasks.json", answer("200 OK", "text/html", TASKS))]);
    let to = format!("Location: {}", last.at("/tasks.json"));
    let site = Site::new([
        (WELL_KNOWN, answer("200 OK", "text/html", TASKS)),
        ("/moved.json", answer_with("302 Found", &to, 0, "")),
    ]);
    let desk = Desk::new();
    let said = desk.done(&[&site.url, "a.json"]);
    assert!(
        said.contains("warning: ") && said.contains("text/html"),
        "{said}"
    );
    assert_eq!(desk.read("a.json"), TASKS);

    let said = desk.done(&[&site.at("/moved.json")]);
    assert!(
        said.contains("warning: ") && said.contains(&last.at("/tasks.json")),
        "{said}"
    );
    assert_eq!(desk.read("moved.json"), TASKS);
}

#[test]
#[ignore = "requires permission to bind a loopback listener"]
fn what_cannot_be_saved_leaves_no_file() {
    let secret = "WWW-Authenticate: Bearer";
    let page = "<!doctype html><title>Welcome</title>";
    let site = Site::new([
        ("/in", answer_with("401 Unauthorized", secret, 0, "")),
        ("/in/bare", answer("401 Unauthorized", "text/plain", "no")),
        ("/no", answer("403 Forbidden", "text/plain", "no")),
        ("/page", answer("200 OK", "text/html", page)),
        ("/list", answer("200 OK", MEDIA, "[]")),
        ("/config", answer("200 OK", MEDIA, "{\"name\": \"x\"}")),
        (
            "/openapi",
            answer("200 OK", MEDIA, r#"{"openapi": "3.1.0", "info": {}}"#),
        ),
        (
            "/old",
            answer("200 OK", MEDIA, &TASKS.replace("0.2.0", "0.1.0")),
        ),
        (
            "/new",
            answer("200 OK", MEDIA, &TASKS.replace("0.2.0", "9.0.0")),
        ),
        (
            "/cut",
            answer_with("200 OK", "Content-Type: application/json", 9999, TASKS),
        ),
        ("/broken", answer("500 Internal Server Error", MEDIA, TASKS)),
    ]);
    let desk = Desk::new();
    fs::write(desk.path("here/mine.json"), "mine").unwrap();
    let get = |path: &str, code| desk.fails(&[&site.at(path), "mine.json", "--force"], code);
    for (path, code, words) in [
        ("", 1, "ERR_NO_OBI_PUBLISHED"),
        ("/absent", 2, "does not exist"),
        ("/in", 2, "asks for sign-in (401)"),
        ("/in/bare", 2, "asks for sign-in (401)"),
        ("/no", 2, "refused access (HTTP 403)"),
        ("/no", 2, "a sign-in may be needed"),
        ("/page", 2, "ERR_DOCUMENT_UNREADABLE"),
        ("/list", 2, "ERR_DOCUMENT_UNREADABLE"),
        ("/config", 2, "ERR_DOCUMENT_UNREADABLE"),
        ("/openapi", 2, "ob source add"),
        ("/old", 3, "ERR_UNSUPPORTED_VERSION"),
        ("/new", 3, "ERR_UNSUPPORTED_VERSION"),
        ("/cut", 2, "error: "),
        ("/broken", 2, "HTTP 500"),
    ] {
        let said = get(path, code);
        assert!(said.contains(words), "{path}: {said}");
        assert!(!said.contains("saved mine.json"), "{path}: {said}");
    }
}

/// Past the limit nothing is saved, at an origin and at a document's address.
#[test]
#[ignore = "requires permission to bind a loopback listener"]
fn a_document_past_the_limit_is_not_saved() {
    let large = TASKS.replace("T\\u0061sks", &"x".repeat(72 * 1024 * 1024));
    let large = answer("200 OK", MEDIA, &large);
    let site = Site::new([(WELL_KNOWN, large.clone()), ("/large.json", large)]);
    let desk = Desk::new();
    for path in ["", "/large.json"] {
        let said = desk.fails(&[&site.at(path)], 2);
        assert!(said.contains("72 MiB"), "{path}: {said}");
    }
}

#[test]
#[ignore = "requires permission to bind a loopback listener"]
fn a_document_that_breaks_a_rule_is_saved_with_a_warning() {
    let broken = r#"{"openbindings": "0.2.0", "operations": {"a": {"input": 5}}}"#;
    let (site, desk) = (Site::publishing(broken), Desk::new());
    let said = desk.done(&[&site.url, "a.json"]);
    assert_eq!(desk.read("a.json"), broken);
    assert!(said.starts_with("saved a.json: 1 operation\n"), "{said}");
    assert!(
        said.contains("\n  ob cannot tell what it calls until it conforms\n"),
        "{said}"
    );
    assert!(
        said.contains("warning: ") && said.contains("OBI-"),
        "{said}"
    );
    assert!(said.contains("ob validate a.json"), "{said}");
}

#[test]
#[ignore = "requires permission to bind a loopback listener"]
fn an_existing_name_is_refused_before_anything_is_fetched() {
    let (site, desk) = (Site::publishing(TASKS), Desk::new());
    fs::write(desk.path("here/file"), "mine").unwrap();
    fs::create_dir(desk.path("here/folder")).unwrap();
    let names = [("file", 3), ("folder", 2)];
    #[cfg(unix)]
    let names = {
        let link = |to, name| std::os::unix::fs::symlink(to, desk.path("here").join(name)).unwrap();
        link("file", "link");
        link("nowhere", "dangling");
        [&names[..], &[("link", 3), ("dangling", 3)]].concat()
    };
    for (name, code) in names {
        let said = desk.fails(&[&site.url, name], code);
        assert!(said.contains(name), "{said}");
    }
    desk.fails(&[&site.url, "folder", "--force"], 2);
    assert_eq!(site.asked(), [""; 0]);
}

#[test]
#[ignore = "requires permission to bind a loopback listener"]
fn force_replaces_a_file_and_nothing_else() {
    let (site, desk) = (Site::publishing(TASKS), Desk::new());
    fs::write(desk.path("here/file"), "mine").unwrap();
    desk.done(&[&site.url, "file", "--force"]);
    assert_eq!(desk.files(), [("file".into(), Some(TASKS.into()))].into());

    // A link stays one, as with ob init: what it leads to is replaced.
    #[cfg(unix)]
    {
        fs::write(desk.path("kept"), "kept").unwrap();
        std::os::unix::fs::symlink("../kept", desk.path("here/link")).unwrap();
        desk.done(&[&site.url, "link", "--force"]);
        assert!(desk.path("here/link").is_symlink());
        assert_eq!(fs::read_to_string(desk.path("kept")).unwrap(), TASKS);
    }
    desk.done(&[&site.url, "new", "--force"]);
    assert_eq!(desk.read("new"), TASKS);
}

/// What changes comes before the file is replaced, and only where there was one.
#[test]
#[ignore = "requires permission to bind a loopback listener"]
fn force_first_says_what_changes() {
    let server = |url: &str| called_at(json!({"url": url}), None, &["/a"]);
    let old = server("https://a.test/v1");
    let mut new = server("https://b.test/v1");
    new["operations"]["added"] = json!({});
    let (site, desk) = (Site::publishing(&new.to_string()), Desk::new());
    let get = [&site.url, "x.json", "--force"];
    assert!(desk.done(&get).starts_with("saved x.json"));

    fs::write(desk.path("here/x.json"), old.to_string()).unwrap();
    let said = desk.done(&get);
    let (changes, saved) = said.split_once("saved x.json").unwrap();
    assert!(
        changes.starts_with("x.json compares so with what it was:\n"),
        "{said}"
    );
    for part in [
        "calls an address it did not: \"https://b.test/v1\"",
        "added",
    ] {
        assert!(changes.contains(part), "{part}: {said}");
    }
    assert!(!saved.contains("compares so"), "{said}");
    assert_eq!(desk.read("x.json"), new.to_string());

    let same = desk.done(&get);
    assert!(
        same.starts_with("x.json is the same already\nsaved"),
        "{same}"
    );
    fs::write(desk.path("here/x.json"), "mine").unwrap();
    let other = desk.done(&get);
    let why = "ob cannot say what changes in x.json: x.json as it was is no OBI that conforms\n";
    assert!(other.starts_with(why), "{other}");
}

#[test]
#[ignore = "requires permission to bind a loopback listener"]
fn a_hyphen_prints_the_document() {
    let (site, desk) = (Site::publishing(TASKS), Desk::new());
    let ended = desk.get(&[&site.url, "-"]);
    assert_eq!((ended.code, &*ended.out), (Some(0), TASKS.as_bytes()));
    assert!(
        ended.err.starts_with(&format!("read {}", site.url)),
        "{}",
        ended.err
    );
    assert_eq!(desk.names(), [""; 0]);
    let said = desk.fails(&[&site.url, "-", "-F", "json"], 2);
    assert!(said.contains("-F json needs a file"), "{said}");
}

/// A document whose sources lead to servers, to programs, and where no kind of
/// ob can tell.
fn everywhere() -> Value {
    let api = |server: &str| {
        json!({"kind": "local.openapi-3.1.r4", "data": {"document": {
            "openapi": "3.1.0", "info": {"title": "t", "version": "1"},
            "servers": [{"url": server}],
            "paths": {"/a": {"get": {"responses": {"200": {"description": "ok"}}}}}
        }}})
    };
    let tool = |name: &str| json!({"kind": "local.usage-7.7.r2", "data": {"document": format!("bin \"{name}\"\ncmd \"list\"\n")}});
    let bound =
        |source: &str, data: Value| json!({"operation": "a", "source": source, "data": data});
    json!({
        "openbindings": "0.2.0", "name": "All \u{1b}[31mof it", "operations": {"a": {}},
        "sources": {
            "api": api("https://api.example.com/v1?key=k-1"), "other": {"kind": "acme.queue"},
            "cli": tool("notes"), "gone": tool("absent"), "unused": tool("unused")
        },
        "bindings": {
            "a.api": bound("api", json!({"path": "/a", "method": "get"})),
            "a.other": bound("other", json!({})),
            "a.cli": bound("cli", json!({"command": "list"})),
            "a.gone": bound("gone", json!({"command": "list"}))
        }
    })
}

#[test]
#[ignore = "requires permission to bind a loopback listener"]
fn it_says_where_calls_go_and_calls_nothing() {
    let text = everywhere().to_string();
    let (site, desk) = (Site::publishing(&text), Desk::new());
    fs::create_dir(desk.path("programs")).unwrap();
    let program = desk
        .path("programs")
        .join(if cfg!(windows) { "notes.exe" } else { "notes" });
    fs::copy(env!("CARGO_BIN_EXE_ob"), &program).unwrap();

    let said = desk.done(&[&site.url, "all.json"]);
    let path = program.to_str().unwrap();
    let title = said.lines().next().unwrap();
    assert!(
        title.starts_with("saved all.json: ") && title.ends_with(", 1 operation"),
        "{said}"
    );
    assert!(
        !said.contains(['\u{1b}']) && !said.contains("k-1"),
        "{said}"
    );
    for line in [
        "  calls \"https://api.example.com/v1\", for the source \"api\"\n",
        &format!("  starts the program \"notes\", which is {path} now, for the source \"cli\"\n"),
        "  starts the program \"absent\", which ob does not find now, for the source \"gone\"\n",
        "  ob cannot tell where the source \"other\" leads\n",
        "ob will not ask before it runs them, since all.json is your own\n",
    ] {
        assert!(said.contains(line), "{line}{said}");
    }
    assert!(!said.contains("unused"), "{said}");
    assert_eq!(desk.read("all.json"), text);

    let ended = desk.get(&[&site.url, "again.json", "-F", "json"]);
    assert_eq!(ended.code, Some(0), "{}", ended.err);
    let mut report: Value = serde_json::from_slice(&ended.out).unwrap();
    reported(&report);
    assert_ne!(report["warnings"].take(), json!([]));
    let source = |key: &str, servers: Value, programs: Value, complete: bool| json!({"source": key, "servers": servers, "programs": programs, "complete": complete});
    assert_eq!(
        report,
        json!({
            "formatVersion": 1, "file": "again.json", "address": site.url, "conclusion": "conformant",
            "name": "All \u{1b}[31mof it", "operations": 1, "warnings": null,
            "sources": [
                source("api", json!([{"url": "https://api.example.com/v1"}]), json!([]), true),
                source("cli", json!([]), json!([{"name": "notes", "file": path}]), true),
                source("gone", json!([]), json!([{"name": "absent"}]), true),
                source("other", json!([]), json!([]), false)
            ]
        })
    );
    // Nobody was asked but the publisher.
    assert_eq!(site.asked(), [WELL_KNOWN; 2]);
}

/// An operation `a` with one binding for each path, of an API with this server.
fn called_at(server: Value, location: Option<&str>, paths: &[&str]) -> Value {
    let mut api = json!({
        "openapi": "3.1.0", "info": {"title": "t", "version": "1"},
        "paths": {"/a": {"get": {"responses": {"200": {"description": "ok"}}}}}
    });
    if !server.is_null() {
        api["servers"] = json!([server]);
    }
    let mut data = json!({"document": api});
    if let Some(location) = location {
        data["location"] = json!(location);
    }
    let bindings: serde_json::Map<_, _> = (paths.iter())
        .map(|path| {
            let data = json!({"path": path, "method": "get"});
            let binding = json!({"operation": "a", "source": "api", "data": data});
            ((*path).to_owned(), binding)
        })
        .collect();
    json!({
        "openbindings": "0.2.0", "operations": {"a": {}}, "bindings": bindings,
        "sources": {"api": {"kind": "local.openapi-3.1.r4", "data": data}}
    })
}

/// The report has every server that the text names, and is complete only where
/// a call needs no other.
#[test]
#[ignore = "requires permission to bind a loopback listener"]
fn text_and_report_name_the_same_servers() {
    let desk = Desk::new();
    let home = Some("https://home.example/docs/api.json");
    let base =
        json!({"url": "{base}/v1", "variables": {"base": {"default": "http://127.0.0.1:9"}}});
    let part =
        json!({"url": "/v1/{x}", "variables": {"x": {"default": "eu", "enum": ["eu", "us"]}}});
    let asks = "  a call needs a base URL in its context, since the source \"api\" gives no whole server address\n";
    let never = "  ob cannot call \"ftp://a.test/\", for the source \"api\"\n";
    let stale = "  calls \"https://a.test/\", for the source \"api\"\n  ob cannot tell where every binding of the source \"api\" leads\n";
    let base_said = "  calls \"{base}/v1\", with \"base\" as \"http://127.0.0.1:9\" or another value, for the source \"api\"\n";
    let part_said = "  calls \"/v1/{x}\", with \"x\" as \"eu\" of \"eu\", \"us\", at https://home.example, for the source \"api\"\n";
    let home_said = "  calls \"https://home.example/v1\", for the source \"api\"\n";
    let part_told = json!([{
        "url": "https://home.example/v1/eu", "template": "/v1/{x}", "base": "https://home.example",
        "variables": [{"name": "x", "default": "eu", "values": ["eu", "us"]}]
    }]);
    let whole = &["/a"][..];
    for (server, location, paths, said, servers, complete) in [
        (
            base,
            None,
            whole,
            base_said,
            json!([{"url": "http://127.0.0.1:9/v1", "template": "{base}/v1",
                "variables": [{"name": "base", "default": "http://127.0.0.1:9"}]}]),
            true,
        ),
        (part.clone(), home, whole, part_said, part_told, true),
        (part, None, whole, asks, json!([]), false),
        (
            json!({"url": "/v1"}),
            home,
            whole,
            home_said,
            json!([{"url": "https://home.example/v1"}]),
            true,
        ),
        (json!({"url": "/v1"}), None, whole, asks, json!([]), false),
        (Value::Null, None, whole, asks, json!([]), false),
        (
            json!({"url": "ftp://a.test"}),
            None,
            whole,
            never,
            json!([]),
            false,
        ),
        (
            json!({"url": "{base}", "variables": {"base": {"description": "yours"}}}),
            None,
            whole,
            asks,
            json!([]),
            false,
        ),
        (
            json!({"url": "https://a.test"}),
            None,
            &["/a", "/gone"][..],
            stale,
            json!([{"url": "https://a.test/"}]),
            false,
        ),
    ] {
        let text = called_at(server, location, paths).to_string();
        let site = Site::publishing(&text);
        let told = desk.done(&[&site.url, "x.json", "--force"]);
        let (_, told) = told.split_once("saved x.json: ").unwrap();
        let (_, lines) = told.split_once('\n').unwrap();
        assert_eq!(lines, said, "{text}");
        let ended = desk.get(&[&site.url, "x.json", "--force", "-F", "json"]);
        let report: Value = serde_json::from_slice(&ended.out).unwrap();
        reported(&report);
        let source = &report["sources"][0];
        assert_eq!(
            (&source["servers"], &source["complete"]),
            (&servers, &json!(complete)),
            "{text}"
        );
    }
}

#[test]
#[ignore = "requires permission to bind a loopback listener"]
fn a_long_list_starts_with_the_programs_and_a_graph_has_a_line() {
    let mut many = called_at(json!({"url": "https://a.test/v1"}), None, &["/a"]);
    let api = many["sources"]["api"].clone();
    for n in 0..12 {
        many["sources"][format!("s{n:02}")] = api.clone();
        many["bindings"][format!("b{n:02}")] = json!({"operation": "a", "source": format!("s{n:02}"), "data": {"path": "/a", "method": "get"}});
    }
    many["sources"]["zz"] = everywhere()["sources"]["gone"].clone();
    many["bindings"]["zz"] = json!({"operation": "a", "source": "zz", "data": {"command": "list"}});
    let (site, desk) = (Site::publishing(&many.to_string()), Desk::new());
    let said = desk.done(&[&site.url, "x.json"]);
    let mut lines = said.lines().skip(1);
    assert!(
        lines
            .next()
            .unwrap()
            .starts_with("  starts the program \"absent\""),
        "{said}"
    );
    let step = "  and 4 more; the same command with --force -F json lists them all\n";
    assert!(said.contains(step), "{said}");
    let ended = desk.get(&[&site.url, "x.json", "--force", "-F", "json"]);
    let report: Value = serde_json::from_slice(&ended.out).unwrap();
    assert_eq!(report["sources"].as_array().unwrap().len(), 14);

    let graph = json!({
        "openbindings": "0.2.0", "operations": {"a": {}, "b": {}},
        "sources": {"steps": {"kind": "local.operation-graph.r1"}, "fixed": {"kind": LITERAL_KIND}},
        "bindings": {"a.fixed": {"operation": "a", "source": "fixed", "data": 1},
            "b.steps": {"operation": "b", "source": "steps",
                "data": {"nodes": {"one": {"operation": "a"}}}}}
    });
    let site = Site::publishing(&graph.to_string());
    let said = desk.done(&[&site.url, "graph.json"]);
    for line in [
        "  calls nothing, for the source \"fixed\"\n",
        "  calls other operations of this document, for the source \"steps\"\n",
    ] {
        assert!(said.contains(line), "{said}");
    }
}

/// The programs of a document are told whether it has them in place or by reference.
/// ob does not have what another document holds, and says so. The document has an address
/// of its own, because HTTP discovery passes on no conformant one with references.
#[test]
#[ignore = "requires permission to bind a loopback listener"]
fn references_do_not_hide_the_programs_of_a_document() {
    let desk = Desk::new();
    let to = |place: &str| json!({"$ref": place});
    let source = json!({"kind": "local.usage-7.7.r2", "data": {"document": "bin \"notes\"\ncmd \"list\"\n"}});
    let api = called_at(json!({"url": "https://a.test"}), None, &["/a"])["sources"]["api"].clone();
    let binding = json!({"operation": "a", "source": "cli", "data": {"command": "list"}});
    let document = |bound: &Value, cli: &Value, target: &Value| {
        json!({
            "openbindings": "0.2.0", "operations": {"a": {}},
            "bindings": {"a.cli": bound}, "sources": {"cli": cli},
            "x-b": binding, "x-b2": to("#/x-b"), "x-s": target, "x-s2": to("#/x-s"),
            "x-round": to("#/x-round")
        })
    };
    let get = |text: &str| {
        let site = Site::new([("/x.json", answer("200 OK", MEDIA, text))]);
        let told = desk.done(&[&site.at("/x.json"), "x.json", "--force"]);
        (site, told)
    };
    let runs = "x.json now has 1 binding of ";
    let sure = " that runs a program on this computer: \"notes\"\n";
    let maybe = " that may run a program on this computer\n";
    let lost = "  ob could not follow the references from binding \"a.cli\" to its source, so it may run programs without another question\n";
    let (sure, lost) = (&[sure][..], &[maybe, lost][..]);
    let elsewhere = to("https://a.test/other.json#/x");
    for (bound, cli, said) in [
        (binding.clone(), source.clone(), sure),
        (to("#/x-b"), source.clone(), sure),
        (binding.clone(), to("#/x-s"), sure),
        (to("#/x-b"), to("#/x-s"), sure),
        (to("#/x-b2"), to("#/x-s2"), sure),
        (elsewhere.clone(), source.clone(), lost),
        (binding.clone(), elsewhere.clone(), lost),
        (to("#/x-round"), source.clone(), lost),
        (binding.clone(), to("#/x-round"), lost),
        (binding.clone(), to("#/x-gone"), lost),
    ] {
        let text = document(&bound, &cli, &source).to_string();
        let (site, told) = get(&text);
        for part in [runs].iter().chain(said) {
            assert!(told.contains(part), "{part}: {text}\n{told}");
        }
        // Nothing is fetched to find that out.
        assert_eq!(site.asked(), ["/x.json"]);
        // The same way to a service brings no program.
        if said == sure && cli != source {
            let text = document(&bound, &cli, &api).to_string();
            let (_, told) = get(&text);
            assert!(!told.contains("on this computer"), "{text}\n{told}");
        }
    }
}

/// The report satisfies its published schema, for each conclusion.
#[test]
#[ignore = "requires permission to bind a loopback listener"]
fn every_report_satisfies_its_schema() {
    let desk = Desk::new();
    let broken = r#"{"openbindings": "0.2.0", "operations": {"a": {"input": 5}}}"#;
    for (text, conclusion) in [(TASKS, "conformant"), (broken, "non-conformant")] {
        let site = Site::publishing(text);
        let ended = desk.get(&[&site.url, "x.json", "--force", "-F", "json"]);
        assert_eq!(ended.code, Some(0), "{}", ended.err);
        let report: Value = serde_json::from_slice(&ended.out).unwrap();
        assert_eq!(report["conclusion"], conclusion);
        assert_eq!(report.get("sources").is_some(), conclusion == "conformant");
        reported(&report);
    }
}
#[track_caller]
fn reported(report: &Value) {
    use openbindings::{ExternalSchema, ExternalSchemas, JsonValue, ValueOutcome};
    use openbindings_json_schema_evaluator::DefaultEvaluator;
    let at = |file: &str| format!("https://reports.test/1/{file}");
    let schemas = [
        ("get.json", include_str!("../schemas/reports/1/get.json")),
        (
            "common.json",
            include_str!("../schemas/reports/1/common.json"),
        ),
    ];
    let schemas = schemas.map(|(file, text)| ExternalSchema {
        uri: at(file),
        document: JsonValue::parse(text).unwrap(),
    });
    let schema = ExternalSchemas::new(schemas)
        .unwrap()
        .prepare(&at("get.json"), &DefaultEvaluator::new())
        .unwrap();
    let value = JsonValue::parse(report.to_string()).unwrap();
    let outcome = schema.evaluate(&value);
    assert!(
        matches!(outcome, ValueOutcome::Satisfies),
        "{outcome:?}: {report}"
    );
}

/// Ctrl-C while the body arrives leaves the folder as it was.
#[cfg(unix)]
#[test]
#[ignore = "requires permission to bind a loopback listener"]
fn an_interrupted_fetch_leaves_no_file() {
    use std::os::unix::process::ExitStatusExt;
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let desk = Desk::new();
    fs::write(desk.path("here/mine.json"), "mine").unwrap();
    let mut ob = desk.command(&[&url, "mine.json", "--force"]);
    let child = ob
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let (mut stream, _) = listener.accept().unwrap();
    request(&stream);
    let half = answer_with("200 OK", "Content-Type: application/json", 9999, TASKS);
    stream.write_all(&half).unwrap();
    thread::sleep(std::time::Duration::from_millis(100));
    // SAFETY: the child is not waited for yet, so its id is its own.
    let sent = unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGINT) };
    assert_eq!(sent, 0);
    let ended = child.wait_with_output().unwrap();
    assert_eq!(ended.status.signal(), Some(libc::SIGINT), "{ended:?}");
    assert_eq!(
        desk.files(),
        [("mine.json".into(), Some("mine".into()))].into()
    );
}

/// What needs no network.
#[test]
fn an_address_is_an_http_url() {
    let desk = Desk::new();
    for address in [
        "tasks.obi.json",
        "-",
        "interface:tasks",
        "ftp://example.com/a.json",
    ] {
        let said = desk.fails(&[address], 2);
        assert!(said.contains("http"), "{address}: {said}");
    }
    let said = desk.fails(&["https://a.test", "https://b.test"], 2);
    assert!(said.contains("must be a path or -"), "{said}");
    // Before anything is fetched, since no such host is asked for.
    let part = "a".repeat(63);
    let said = desk.fails(
        &[&format!("https://{part}.{part}.{part}.{}", "a".repeat(61))],
        2,
    );
    assert!(
        said.contains("give the name of the file after the address"),
        "{said}"
    );
}
