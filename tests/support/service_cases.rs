//! Service sessions using test-only transports and kind roles.
use crate::{command_id, commands, loopback::programs, service, syntax, task_fixture};
#[path = "service_context.rs"]
mod context;
#[path = "service_kind.rs"]
mod kinds;
pub(crate) use kinds::{either_programs, elsewhere, uses};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};
const CHALLENGE: &str = include_str!("../fixtures/service-challenge.json");
const LIST: &str = "[{\"id\":\"t_1\",\"title\":\"Plan the release\",\"done\":false}]\n";
/// The kinds of a call that a test makes, in the process that makes it.
pub(crate) fn kinds() -> Option<fn() -> crate::kinds::Registry> {
    std::env::var_os("OB_SERVICE_FIXTURE_ARGS").map(|_| kinds::registry as fn() -> _)
}
/// What ob takes for its own kinds, in the process of a test that asks for these.
pub(crate) fn builtins() -> Option<crate::kinds::Registry> {
    std::env::var_os("OB_SERVICE_FIXTURE_BUILTINS").map(|_| kinds::registry())
}
#[test]
fn service_driver() {
    let Ok(args) = std::env::var("OB_SERVICE_FIXTURE_ARGS") else {
        return;
    };
    let args: Vec<String> = serde_json::from_str(&args).unwrap();
    let mut cmd = commands::root();
    let mut matches = cmd
        .try_get_matches_from_mut(std::iter::once("ob".to_owned()).chain(args))
        .unwrap_or_else(|e| e.exit());
    let mut path = String::from("ob");
    while let Some((name, nested)) = matches.remove_subcommand() {
        path.push(' ');
        path.push_str(&name);
        cmd = cmd.find_subcommand(&name).unwrap().clone();
        matches = nested;
    }
    let id = command_id::CommandId::from_path(&path).unwrap();
    if let Err(msg) = syntax::validate(id, &matches, &cmd) {
        // As ob prints it, with the hint that follows.
        let status = crate::usage_error(syntax::refusal(&path, msg), &Default::default()).unwrap();
        std::process::exit(i32::from(status));
    }
    let warnings = crate::output::Warnings::default();
    let status = service::run_using(id, &matches, kinds::registry, &warnings)
        .or_else(|| crate::install::dispatch(id, &matches, &warnings))
        .or_else(|| {
            (id == command_id::CommandId::Get)
                .then(|| crate::documents::run(id, &matches, &warnings))
        });
    let status = status.unwrap().unwrap();
    crate::output::finish().unwrap();
    std::process::exit(status.into());
}
/// Prints the object stored for the document and source the environment
/// names, for a test that checks what was stored (ob prints none).
#[test]
fn stored_context_reader() {
    let Ok(args) = std::env::var("OB_STORED_CONTEXT_ARGS") else {
        return;
    };
    let [doc, source]: [String; 2] = serde_json::from_str(&args).unwrap();
    match service::context::stored_text(&doc, &source) {
        Some(text) => {
            print!("{text}");
            std::process::exit(0)
        }
        None => std::process::exit(2),
    }
}
struct Dir {
    dir: tempfile::TempDir,
    kind: &'static str,
}
struct Run {
    code: i32,
    out: String,
    err: String,
}
impl Dir {
    fn new() -> Self {
        Self::with_kind(task_fixture::KIND)
    }
    fn with_kind(kind: &'static str) -> Self {
        let dir = Self {
            dir: tempfile::Builder::new()
                .prefix("service-")
                .tempdir_in(Path::new(env!("CARGO_MANIFEST_DIR")).join("target"))
                .unwrap(),
            kind,
        };
        fs::write(dir.path("tasks.obi.json"), dir.sample()).unwrap();
        dir
    }
    /// Save the current response using the CLI's document command.
    fn saved(&self, name: &str) -> String {
        let file = format!("{name}.obi.json");
        let run = self.run(&["get", ECHO_URL, &file], "");
        assert_eq!(run.code, 0, "{}", run.err);
        assert_eq!(
            fs::read(self.path(&file)).unwrap(),
            fs::read(self.path("echo")).unwrap()
        );
        file
    }
    fn sample(&self) -> &'static str {
        task_fixture::document(self.kind)
    }
    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }
    fn command(&self, args: &[&str]) -> Command {
        self.command_by(Command::new(std::env::current_exe().unwrap()), args)
    }
    /// ob, for a test that presses Ctrl-C.
    fn command_with_ctrl_c(&self, args: &[&str]) -> Command {
        let _ = fs::remove_file(self.path("ctrl-c"));
        let ob = std::env::current_exe().unwrap();
        let ob = programs::with_ctrl_c(self.dir.path(), ob.to_str().unwrap());
        self.command_by(ob, args)
    }
    fn command_by(&self, mut cmd: Command, args: &[&str]) -> Command {
        cmd.args([
            "--exact",
            "service_cases::service_driver",
            "--nocapture",
            "--quiet",
        ])
        .current_dir(self.dir.path())
        .env(
            "OB_SERVICE_FIXTURE_ARGS",
            serde_json::to_string(args).unwrap(),
        )
        // These fixtures assert complete report text on one line.
        .env("COLUMNS", "1000")
        .env(task_fixture::KIND_ENV, self.kind)
        .env("OB_SERVICE_FIXTURE_HTTP", "1")
        .env("OB_CONFIG_DIR", self.path("config"))
        .env("TMPDIR", self.dir.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
        cmd
    }
    /// The object stored for `doc` and `source`, as stored, if any.
    fn stored(&self, doc: &str, source: &str) -> Option<String> {
        let output = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "service_cases::stored_context_reader",
                "--nocapture",
                "--quiet",
            ])
            .current_dir(self.dir.path())
            .env(
                "OB_STORED_CONTEXT_ARGS",
                serde_json::to_string(&[doc, source]).unwrap(),
            )
            .env("OB_CONFIG_DIR", self.path("config"))
            .output()
            .unwrap();
        let run = Run::from_output(output);
        (run.code == 0).then_some(run.out)
    }
    /// The stored object, read as JSON.
    fn stored_json(&self, doc: &str, source: &str) -> serde_json::Value {
        serde_json::from_str(&self.stored(doc, source).expect("context is stored")).unwrap()
    }
    fn run(&self, args: &[&str], stdin: &str) -> Run {
        let mut child = self.command(args).spawn().unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(stdin.as_bytes())
            .unwrap();
        Run::from_output(child.wait_with_output().unwrap())
    }
    fn invoke(&self, extra: &[&str]) -> Run {
        let mut args = vec!["invoke", "tasks.obi.json"];
        args.extend(extra);
        self.run(&args, "")
    }
    fn store(&self) {
        self.run(
            &["context", "set", "tasks.obi.json", "httpApi", "-"],
            r#"{"apiKey":"fixture-key"}"#,
        )
        .exact(0, "", "stored context for tasks.obi.json httpApi\n");
    }
    fn echo(&self, mode: &str, kind: &str, schemas: &str) {
        fs::write(self.path("echo"),format!(r#"{{"openbindings":"0.2.0","operations":{{"echo":{{{schemas}}}}},"sources":{{"s":{{"kind":"{kind}"}}}},"bindings":{{"b":{{"source":"s","operation":"echo","data":"{mode}"}}}}}}"#)).unwrap();
    }
}

/// Where the test transport serves what [Dir::echo] wrote, as an OBI that ob
/// fetched.
const ECHO_URL: &str = "https://test.example/echo";

fn either(source: &serde_json::Value, mode: &str) -> serde_json::Value {
    let binding =
        |operation: &str| serde_json::json!({"operation": operation, "source": "s", "data": mode});
    serde_json::json!({
        "openbindings": "0.2.0",
        "operations": {"echo": {}, "again": {}},
        "sources": {"s": {"kind": kinds::EITHER_KIND, "data": source}},
        "bindings": {"b": binding("echo"), "c": binding("again")}
    })
}

/// A kind can have both sorts of source, and ob asks about the one that the binding
/// has, not about the kind.
#[test]
fn whether_a_call_runs_a_program_is_told_for_its_source() {
    let d = Dir::new();
    let runs = serde_json::json!({"command": "tool"});
    let calls = serde_json::json!({"url": "https://api.test"});
    for (source, program) in [(&runs, true), (&calls, false)] {
        fs::write(d.path("echo"), either(source, "echo").to_string()).unwrap();
        // From the address no program starts, and the service is called.
        let end = d.run(&["invoke", ECHO_URL, "echo", "--input", "1"], "");
        if program {
            assert_eq!((end.code, &*end.out), (3, ""), "{}", end.err);
            let what = "\"b\" runs a program on this computer. Somebody else can change";
            assert!(end.err.contains(what), "{}", end.err);
        } else {
            assert_eq!((end.code, &*end.out), (0, "1\n"), "{}", end.err);
        }
        // What would run is shown where something would.
        let end = d.run(&["invoke", "echo", "echo", "--preflight"], "");
        assert_eq!(end.code, 0, "{}", end.err);
        let shown: serde_json::Value = serde_json::from_str(&end.out).unwrap();
        assert_eq!(shown.get("run").is_some(), program, "{shown}");
        // And the words for what did not happen are those of the source.
        let late = either(source, "expire-before-dispatch").to_string();
        fs::write(d.path("echo"), late).unwrap();
        let end = d.run(&["invoke", "echo", "echo", "--timeout", "10s"], "");
        assert_eq!(end.code, 2, "{}", end.err);
        let words = ["the call was not sent", "the program was not run"];
        let said = words.map(|words| end.err.contains(words));
        assert_eq!(said, [!program, program], "{}", end.err);
    }
}

/// A saved file can start the program. A preflight and the original address cannot.
#[test]
fn a_talking_program_runs_once_from_a_file_and_never_from_an_address() {
    let d = Dir::new();
    let server = "import os, sys\nopen('served', 'a').write('.')\nfor line in sys.stdin:\n    print(line.strip() + ' ' + os.environ['NOTES_TOKEN'], flush=True)\n";
    fs::write(d.path("server.py"), server).unwrap();
    let document = either(&serde_json::json!({"command": "tool"}), "talk");
    fs::write(d.path("echo"), document.to_string()).unwrap();
    let bought = d.saved("bought");
    let served = || fs::read_to_string(d.path("served")).unwrap_or_default();
    let call = ["invoke", &bought, "echo"];
    let preflight = d.run(&[&call[..], &["--preflight"]].concat(), "");
    assert_eq!(preflight.code, 0, "{}", preflight.err);
    assert!(
        !preflight.err.contains("runs a program"),
        "{}",
        preflight.err
    );
    assert_eq!(served(), "");

    let end = d.run(&[&call[..], &["--yes"]].concat(), "");
    end.exact(0, "\"one secret-1\"\n", "using binding b\n");
    assert_eq!(served(), ".");
    // From a file of the person's own ob asks nothing.
    let end = d.run(&["invoke", "echo", "echo"], "");
    end.exact(0, "\"one secret-1\"\n", "using binding b\n");
    // From the address itself nothing starts, and a preflight says so too.
    for more in ["--yes", "--preflight"] {
        let end = d.run(&["invoke", ECHO_URL, "echo", more], "");
        assert_eq!((end.code, &*end.out), (3, ""), "{}", end.err);
    }
    assert_eq!(served(), "..");
}

#[cfg(unix)]
use crate::closings::TEST_SECONDS;
const OUTLIVED: &str = "\"notes\": ob gave up before everything that it tried to stop had ended, so some of it may still run";
#[cfg(unix)]
fn wait_until(what: impl Fn() -> bool) {
    let begun = std::time::Instant::now();
    while !what() {
        assert!(begun.elapsed().as_secs() < 120);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// However a call ends, ob waits for what it has to close, and for nothing else.
#[test]
fn a_call_waits_for_what_it_closes() {
    let d = Dir::new();
    let call = |mode: &str, more: &[&str]| {
        d.echo(mode, "fixture.echo", "");
        let _ = fs::remove_file(d.path("closing"));
        let end = d.run(&[&["invoke", "echo", "echo"], more].concat(), "");
        (end, d.path("closing").exists())
    };
    let (end, closed) = call("closes", &[]);
    end.exact(0, "1\n", "using binding b\n");
    assert!(closed);
    let (end, closed) = call("closes-and-waits", &["--timeout", "10s"]);
    assert_eq!(
        (end.code, &*end.out, closed),
        (1, "1\n", true),
        "{}",
        end.err
    );
    assert!(!end.err.contains("gave up"), "{}", end.err);
    let (end, _) = call("leaves-work", &[]);
    end.exact(0, "1\n", "using binding b\n");
    assert!(!d.path("late").exists());
}

/// What ob closes can still send the call, so ob says what became of it only after that.
#[test]
fn a_call_that_is_sent_while_ob_closes_may_have_taken_effect() {
    let d = Dir::new();
    for (mode, status, sent) in [
        ("unsent-while-closing", 2, false),
        ("sent-while-closing", 1, true),
        #[cfg(unix)]
        ("sent-while-closing-interrupt", 130, true),
    ] {
        d.echo(mode, kinds::REPORTING_KIND, "");
        let end = d.run(&["invoke", "echo", "echo", "--timeout", "60s"], "");
        assert_eq!((end.code, &*end.out), (status, ""), "{mode}: {}", end.err);
        let says = |words: &str| end.err.contains(words);
        assert_eq!(says("may have taken effect"), sent, "{mode}: {}", end.err);
        for unsent in ["the call was not sent", "to set up the connection"] {
            assert_eq!(says(unsent), !sent, "{mode}: {}", end.err);
        }
        assert!(!says("run the command again"), "{mode}: {}", end.err);
    }
}

/// The wait has an end. After a success the result stands, and a warning says it.
#[test]
fn a_call_gives_up_on_what_does_not_close() {
    let d = Dir::new();
    let call = |mode: &str, more: &[&str]| {
        d.echo(mode, "fixture.echo", "");
        let begun = std::time::Instant::now();
        let end = d.run(&[&["invoke", "echo", "echo"], more].concat(), "");
        assert!(begun.elapsed().as_secs() >= 3);
        end
    };
    let warning = format!("using binding b\nwarning: {OUTLIVED}\n");
    call("stays", &[]).exact(0, "1\n", &warning);
    let end = call("stays-and-waits", &["--timeout", "10s"]);
    assert_eq!((end.code, &*end.out), (1, "1\n"), "{}", end.err);
    assert_eq!(end.err.matches(OUTLIVED).count(), 1, "{}", end.err);
    assert!(!end.err.contains("warning"), "{}", end.err);
}

/// Unix only: the helper for Windows presses Ctrl-C once.
#[cfg(unix)]
#[test]
fn a_second_ctrl_c_ends_the_wait() {
    let d = Dir::new();
    d.echo("stays-and-waits", "fixture.echo", "");
    // Without the second one ob would wait for two minutes.
    let mut child = d
        .command_with_ctrl_c(&["invoke", "echo", "echo"])
        .env(TEST_SECONDS, "120")
        .spawn()
        .unwrap();
    drop(child.stdin.take());
    wait_until(|| d.path("begun").exists());
    programs::press_ctrl_c(d.dir.path(), child.id());
    wait_until(|| d.path("closing").exists());
    let begun = std::time::Instant::now();
    programs::press_ctrl_c(d.dir.path(), child.id());
    let end = Run::from_output(child.wait_with_output().unwrap());
    assert!(begun.elapsed().as_secs() < 60);
    assert_eq!(end.code, 130, "{}", end.err);
    assert!(end.err.contains(OUTLIVED), "{}", end.err);
}

/// A program that goes on after every wish to end is gone once ob is, although the kind
/// left its end to another thread, and whatever ended the call. Unix only, since Windows
/// has no such wish.
#[cfg(unix)]
#[test]
fn a_program_that_ob_talked_to_is_gone_with_the_call() {
    let d = Dir::new();
    // Half a second after that wish it writes a file, and a program has one second then.
    let server = "import os, signal, sys, time\ndef goes_on(*_):\n    time.sleep(0.5)\n    open('went-on', 'w').close()\nsignal.signal(signal.SIGTERM, goes_on)\nopen('pid', 'w').write(str(os.getpid()))\nprint(sys.stdin.readline().strip(), flush=True)\ntime.sleep(60)\n";
    fs::write(d.path("server.py"), server).unwrap();
    let writes = |mode: &str| {
        let document = either(&serde_json::json!({"command": "tool"}), mode);
        fs::write(d.path("echo"), document.to_string()).unwrap();
    };
    let is_gone = || {
        let pid = fs::read_to_string(d.path("pid")).unwrap();
        assert!(!programs::runs(d.dir.path(), &pid), "{pid} still runs");
    };
    // ob has more time here than a slow computer needs, and less than the minute after
    // which the program ends by itself. That three seconds are enough is in the tests of
    // `closings` and `ob_tool::talk`.
    let call = |more: &[&str]| {
        let mut ob = d.command_with_ctrl_c(&[&["invoke", "echo", "echo"], more].concat());
        let mut child = ob.env(TEST_SECONDS, "30").spawn().unwrap();
        drop(child.stdin.take());
        child
    };
    let ends = |child: std::process::Child| Run::from_output(child.wait_with_output().unwrap());
    writes("talk-apart");
    let end = ends(call(&[]));
    end.exact(0, "\"one\"\n", "using binding b\n");
    is_gone();

    writes("talk-apart-and-waits");
    let end = ends(call(&["--timeout", "10s"]));
    assert_eq!((end.code, &*end.out), (1, "\"one\"\n"), "{}", end.err);
    assert!(!end.err.contains("gave up"), "{}", end.err);
    is_gone();

    // The second one ends the wait, and still leaves no program behind: it is killed at
    // once, before it writes.
    for presses in 1..=2 {
        fs::remove_file(d.path("begun")).unwrap();
        let _ = fs::remove_file(d.path("went-on"));
        let child = call(&[]);
        wait_until(|| d.path("begun").exists());
        for _ in 0..presses {
            programs::press_ctrl_c(d.dir.path(), child.id());
            std::thread::sleep(std::time::Duration::from_millis(300));
        }
        let end = ends(child);
        assert_eq!((end.code, &*end.out), (130, "\"one\"\n"), "{}", end.err);
        assert!(!end.err.contains("gave up"), "{}", end.err);
        is_gone();
        assert!(presses == 1 || !d.path("went-on").exists());
    }
}

/// An ob that is a program of another run waits less, and still says what is left and ends
/// with its own status. How much less is in `closings`. Unix only, since on Windows a
/// program is not asked to end.
#[cfg(unix)]
#[test]
fn an_ob_inside_a_run_says_what_is_left() {
    let d = Dir::new();
    d.echo("stays-and-waits", "fixture.echo", "");
    let child = d
        .command(&["invoke", "echo", "echo"])
        .env(ob_tool::DEPTH, "1")
        .spawn()
        .unwrap();
    wait_until(|| d.path("begun").exists());
    assert!(programs::send("TERM", &child.id().to_string()));
    let end = Run::from_output(child.wait_with_output().unwrap());
    assert_eq!((end.code, &*end.out), (143, "1\n"), "{}", end.err);
    assert!(end.err.contains(OUTLIVED), "{}", end.err);
}

/// A server can go on with a task after the caller left. ob names it where nobody knows
/// that the caller has its id, and only there.
#[test]
fn a_call_that_leaves_a_task_at_a_server_says_which() {
    let d = Dir::new();
    let task = r#"a task may go on at "https://notes.test/mcp": "7f \u001b[2J""#;
    let call = |mode: &str, more: &[&str]| {
        d.echo(mode, "fixture.echo", "");
        d.run(&[&["invoke", "echo", "echo"], more].concat(), "")
    };
    call("hands-over", &[]).exact(0, "1\n", "using binding b\n");
    let timeout = ["--timeout", "10s"];
    for (mode, more, said) in [
        ("hands-over-and-waits", &timeout[..], 1),
        // Before the task was there.
        ("wait-after-output", &timeout[..], 0),
        ("leaves-a-task", &[], 1),
    ] {
        let end = call(mode, more);
        assert_eq!(end.code, 1, "{}", end.err);
        assert_eq!(end.err.matches(task).count(), said, "{mode}: {}", end.err);
    }

    // A step says it through its graph, which names the step.
    let (source, binding) = graph(&["echo"]);
    let document = serde_json::json!({
        "openbindings": "0.2.0",
        "operations": {"echo": {}, "all": {}},
        "sources": {"s": {"kind": "fixture.echo"}, "graph": source},
        "bindings": {
            "b": {"operation": "echo", "source": "s", "data": "hands-over-and-waits"},
            "all.graph": binding
        }
    });
    fs::write(d.path("echo"), document.to_string()).unwrap();
    let mut call = vec!["invoke", "echo", "all", "--input", "1"];
    call.extend(timeout);
    let end = d.run(&call, "");
    assert_ne!(end.code, 0, "{}", end.err);
    let step = format!("\"echo\": {task}");
    assert_eq!(end.err.matches(&step).count(), 1, "{}", end.err);
}

/// An operation that calls each of these in turn, and its source.
fn graph(steps: &[&str]) -> (serde_json::Value, serde_json::Value) {
    let nodes =
        (steps.iter()).map(|step| ((*step).to_owned(), serde_json::json!({"operation":step})));
    let nodes: serde_json::Map<_, _> = nodes.collect();
    let places: Vec<_> = (std::iter::once("$input").chain(steps.iter().copied()))
        .chain(["$output"])
        .collect();
    let edges: Vec<_> = places.windows(2).collect();
    (
        serde_json::json!({"kind": "local.operation-graph.r1"}),
        serde_json::json!({"operation": "all", "source": "graph", "data": {"nodes": nodes, "edges": edges}}),
    )
}

/// The connector of these kinds asks no rule about addresses. So ob has to judge where
/// a call goes before it begins, and a kind that does not tell gets none.
#[test]
fn a_call_from_an_address_is_judged_before_a_connector_that_does_not_ask() {
    let d = Dir::new();
    let call = |address: &str| {
        let end = d.run(&["invoke", address, "echo", "--input", "1"], "");
        // This is what the connector does when it is reached.
        (end, fs::remove_file(d.path("finished")).is_ok())
    };
    let to = |url: &str| either(&serde_json::json!({"url": url}), "close-and-finish");
    let mut untold = to("https://api.test");
    untold["sources"]["s"]["kind"] = kinds::UNTOLD_KIND.into();
    let inside = "the call goes to http://127.0.0.1:9000, an address";
    let blind = "\"b\" is of kind fixture.untold, which does not tell ob where its calls go";
    for (document, refused) in [
        (to("http://127.0.0.1:9000"), Some(inside)),
        (untold, Some(blind)),
        (to("https://api.test"), None),
        // The kind tells of its calls, and of this one it cannot. The call decides.
        (to("somewhere"), None),
    ] {
        fs::write(d.path("echo"), document.to_string()).unwrap();
        let (end, reached) = call(ECHO_URL);
        assert_eq!(reached, refused.is_none(), "{document}: {}", end.err);
        let status = if refused.is_some() { 3 } else { 0 };
        assert_eq!((end.code, &*end.out), (status, ""), "{}", end.err);
        if let Some(refused) = refused {
            for part in [refused, "This request was not sent", "ob get "] {
                assert!(end.err.contains(part), "{part}: {}", end.err);
            }
        }
        // In a file of the person's own it is their matter.
        let (end, reached) = call("echo");
        assert_eq!((end.code, reached), (0, true), "{}", end.err);
    }
}

#[test]
#[should_panic(expected = "fixture.bare tells twice where its calls go")]
fn a_kind_cannot_replace_where_its_other_calls_go() {
    let told = kinds::bare().with_programs(kinds::either_programs());
    let _ = told.with_leads_to(|_, _| vec![]);
}
#[test]
#[should_panic(expected = "fixture.bare tells twice where its calls go")]
fn nor_can_it_do_so_with_its_programs() {
    let told = kinds::bare().with_leads_to(|_, _| vec![]);
    let _ = told.with_programs(kinds::either_programs());
}

/// Of the steps of a graph, each is judged by its own source, before the first one.
#[test]
fn the_steps_of_a_graph_are_judged_for_their_sources() {
    let d = Dir::new();
    let write = |source: serde_json::Value| {
        let mut document = either(&source, "echo");
        let (kind, binding) = graph(&["first", "echo"]);
        document["operations"]["first"] = serde_json::json!({});
        document["operations"]["all"] = serde_json::json!({});
        document["sources"]["graph"] = kind;
        document["sources"]["outside"] =
            serde_json::json!({"kind": kinds::EITHER_KIND, "data": {"url": "https://api.test"}});
        document["bindings"]["first.it"] =
            serde_json::json!({"operation": "first", "source": "outside", "data": "gather"});
        document["bindings"]["all.graph"] = binding;
        fs::write(d.path("echo"), document.to_string()).unwrap();
    };
    let call = |address: &str| {
        let end = d.run(&["invoke", address, "all", "--input", "1"], "");
        // What the first step does.
        (end, fs::remove_file(d.path("gathered")).is_ok())
    };
    for (source, refused) in [
        (
            serde_json::json!({"command": "tool"}),
            "\"b\" runs a program on this computer",
        ),
        (
            serde_json::json!({"url": "http://127.0.0.1:9000"}),
            "the call goes to http://127.0.0.1:9000, an address",
        ),
    ] {
        write(source);
        let (end, began) = call(ECHO_URL);
        assert_eq!((end.code, &*end.out, began), (3, "", false), "{}", end.err);
        assert!(end.err.contains(refused), "{}", end.err);
    }
    write(serde_json::json!({"url": "https://api.test"}));
    let (end, began) = call(ECHO_URL);
    assert_eq!((end.code, began), (0, true), "{}", end.err);
    assert_eq!(end.out, "[1]\n");
    // Saving this interface preserves the two network steps.
    let bought = d.saved("bought");
    let (end, began) = call(&bought);
    assert_eq!((end.code, began), (0, true), "{}", end.err);
    assert!(!end.err.contains("on this computer"), "{}", end.err);
    assert!(!end.err.contains("runs something"), "{}", end.err);
}

/// A listing leaves out what cannot be called because its program is not there. That
/// is no reason for the source that starts none.
#[test]
fn a_listing_asks_for_a_program_only_where_a_source_has_one() {
    let d = Dir::new();
    let mut document = either(&serde_json::json!({"url": "https://api.test"}), "echo");
    document["sources"]["t"] =
        serde_json::json!({"kind": kinds::EITHER_KIND, "data": {"command": "tool"}});
    document["bindings"]["c"]["source"] = "t".into();
    fs::write(d.path("echo"), document.to_string()).unwrap();
    let mut command = d.command(&["describe", "echo"]);
    command.env("OB_SERVICE_FIXTURE_BUILTINS", "1");
    let end = Run::from_output(command.output().unwrap());
    assert_eq!(end.code, 0, "{}", end.err);
    let told: serde_json::Value = serde_json::from_str(&end.out).unwrap();
    let told: Vec<_> = told["operations"].as_object().unwrap().keys().collect();
    assert_eq!(told, ["echo"], "{}", end.err);
    let left = "left out again: cannot be called: no program file is known for it";
    assert!(end.err.contains(left), "{}", end.err);
}

/// A delegate with this source, of which every operation has this binding.
fn delegate(
    kinds: crate::kinds::Registry,
    source: serde_json::Value,
    data: serde_json::Value,
) -> crate::install::bridge::Delegate {
    let document = crate::install_fake::bridge_document("Bridge", "1", "test.kind", &[]);
    let mut document: serde_json::Value = serde_json::from_slice(&document.as_bytes()).unwrap();
    document["sources"]["local"] = source;
    for binding in document["bindings"].as_object_mut().unwrap().values_mut() {
        binding["data"] = data.clone();
    }
    let document = openbindings::validate_document(document.to_string().as_bytes());
    let document = document.unwrap().conformant().unwrap();
    crate::install::bridge::Delegate::new("d_test".into(), document, std::rc::Rc::new(kinds))
}
fn from_an_address() -> crate::network::address::HandedOut {
    let url = reqwest::Url::parse("https://api.example.com/obi.json").unwrap();
    crate::network::address::HandedOut::by(&url, None).unwrap()
}

/// Asked on its own, a delegate is asked for nobody's interface. In a call it stays that
/// call, and a task that the request leaves behind has neither.
#[tokio::test]
async fn a_delegate_is_asked_for_the_call_that_there_is() {
    let known = kinds::Known::default();
    let source = serde_json::json!({"kind": kinds::NOTING_KIND});
    let delegate = delegate(kinds::noting(known.clone()), source, "any".into());
    let ask = async || assert!(delegate.ask().await.is_ok());
    ask().await;
    service::in_a_call(ask()).await;
    let from = from_an_address();
    service::in_a_call_from(from.clone(), ask()).await;
    assert_eq!(
        *known.borrow(),
        [(Ok(None), true), (Ok(None), true), (Ok(Some(from)), true)]
    );
    assert!(service::handed_out().is_err());
}

/// The same with ob's own transport: the person registered the delegate, which can be
/// on this computer, and an interface from an address does not lead there.
#[tokio::test]
#[ignore = "requires a loopback listener"]
async fn a_delegate_on_this_computer_is_asked_but_not_for_an_address() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let source = serde_json::json!({"kind": openbindings_openapi::KIND_31, "data": {"document": {
        "openapi": "3.1.0", "info": {"title": "Bridge", "version": "1"},
        "servers": [{"url": origin}],
        "paths": {"/kinds": {"get": {"responses": {"200": {
            "description": "Done", "content": {"application/json": {"schema": {}}}
        }}}}}
    }}});
    let data = serde_json::json!({"path": "/kinds", "method": "get"});
    let delegate = delegate(crate::installed_kinds::shipped(), source, data);
    let answer = async {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut head = vec![];
        while !head.ends_with(b"\r\n\r\n") {
            head.push(stream.read_u8().await.unwrap());
        }
        let done = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n[]";
        stream.write_all(done.as_bytes()).await.unwrap();
    };
    let both = async { tokio::join!(delegate.ask(), answer) };
    let limit = std::time::Duration::from_secs(10);
    let (asked, ()) = tokio::time::timeout(limit, both)
        .await
        .expect("it is asked");
    assert!(asked.is_ok());
    let refused = service::in_a_call_from(from_an_address(), delegate.ask()).await;
    assert!(refused.is_err());
    let wait = std::time::Duration::from_millis(50);
    let nobody = tokio::time::timeout(wait, listener.accept()).await;
    assert!(nobody.is_err(), "a request came");
}

/// ob will not ask before the programs of the person's own document, so a change that
/// brings some says so, of every kind that runs programs and of no other source.
#[test]
fn a_change_that_brings_programs_is_told_for_each_source() {
    use crate::{output::Tense, programs::brought_of};
    let kinds = kinds::registry();
    let view = |document: &serde_json::Value| openbindings::JsonValue::parse(document.to_string());
    let brought = |before: &serde_json::Value, after: &serde_json::Value| {
        let (before, after) = (view(before).unwrap(), view(after).unwrap());
        let change = (before.view(), after.view());
        brought_of(&kinds, "mine.json", "theirs.json", change, Tense::Done)
    };
    let none = serde_json::json!({"openbindings": "0.2.0", "operations": {}});
    let runs = either(&serde_json::json!({"command": "tool"}), "echo");
    let calls = either(&serde_json::json!({"url": "https://api.test"}), "echo");
    for (before, after) in [(&none, &calls), (&runs, &calls), (&runs, &runs)] {
        assert_eq!(brought(before, after), None);
    }
    let message =
        "mine.json now has 2 bindings of theirs.json that run programs on this computer: \"tool\"";
    // The same data can mean another program to another kind.
    let mut other = runs.clone();
    other["sources"]["s"]["kind"] = ob_usage::KIND.into();
    for before in [&none, &calls, &other] {
        let warning = brought(before, &runs).unwrap();
        assert_eq!(warning.message(), message);
    }

    // What could not be read is named as its kind names it.
    let mut unread = runs;
    unread["sources"] = serde_json::json!({
        "s": {"kind": kinds::EITHER_KIND, "data": {"command": 7}},
        "t": {"kind": ob_usage::KIND, "data": {}}
    });
    unread["bindings"]["c"]["source"] = "t".into();
    let warning = format!("{:?}", brought(&none, &unread).unwrap());
    for line in [
        "mine.json now has 2 bindings of theirs.json that run programs on this computer",
        "ob could not read the connector of source \"s\"; it can also run programs without another question",
        "ob could not read the Usage file of source \"t\"; it can also run programs without another question",
    ] {
        assert!(warning.contains(&format!("{line:?}")), "{line}: {warning}");
    }
}

/// A reference is followed as a call follows it, and what it leads to counts. Where it
/// leads to nothing that ob has, ob says that too.
#[test]
fn programs_behind_a_reference_are_told_as_well() {
    use crate::{output::Tense, programs::brought_of};
    let kinds = kinds::registry();
    let view = |document: &serde_json::Value| openbindings::JsonValue::parse(document.to_string());
    let brought = |before: &serde_json::Value, after: &serde_json::Value| {
        let (before, after) = (view(before).unwrap(), view(after).unwrap());
        let change = (before.view(), after.view());
        let warning = brought_of(&kinds, "mine.json", "theirs.json", change, Tense::Done);
        warning.map(|warning| (warning.message().to_owned(), format!("{warning:?}")))
    };
    let to = |place: &str| serde_json::json!({"$ref": place});
    let none = serde_json::json!({"openbindings": "0.2.0", "operations": {}});
    let runs = |program: &str| either(&serde_json::json!({"command": program}), "echo");
    let behind = |program: &str| {
        let mut document = runs(program);
        document["x-b"] = document["bindings"]["b"].take();
        document["x-s"] = document["sources"]["s"].take();
        document["bindings"]["b"] = to("#/x-b");
        document["sources"]["s"] = to("#/x-s");
        document
    };
    let two = "mine.json now has 2 bindings of theirs.json that run programs on this computer: ";
    let known = |program: &str| format!("{two}{program:?}");

    // By reference or not, it is the same program.
    let (message, _) = brought(&none, &behind("tool")).unwrap();
    assert_eq!(message, known("tool"));
    assert_eq!(brought(&runs("tool"), &behind("tool")), None);
    assert_eq!(brought(&behind("tool"), &behind("tool")), None);
    // The references are as before, and lead to another program now.
    let (message, _) = brought(&behind("tool"), &behind("other")).unwrap();
    assert_eq!(message, known("other"));
    // A source that calls a service runs none, behind a reference either.
    let mut calls = behind("tool");
    calls["x-s"]["data"] = serde_json::json!({"url": "https://api.test"});
    assert_eq!(brought(&none, &calls), None);
    let (message, _) = brought(&calls, &behind("tool")).unwrap();
    assert_eq!(message, known("tool"));

    // Another document, a circle, and a place that is not there.
    let mut circle = to("#/x-c");
    circle["x-note"] = 1.into();
    for place in ["https://a.test/obi.json#/bindings/b", "#/x-c", "#/x-gone"] {
        let mut lost = runs("tool");
        lost["x-c"] = circle.clone();
        lost["bindings"]["b"] = to(place);
        let mut one = lost.clone();
        one["bindings"].as_object_mut().unwrap().remove("c");
        let (message, all) = brought(&none, &one).unwrap();
        assert_eq!(
            message,
            "mine.json now has 1 binding of theirs.json that may run a program on this computer"
        );
        let why = "ob could not follow the references from binding \"b\" to its source, so it may run programs without another question";
        assert!(all.contains(&format!("{why:?}")), "{place}: {all}");
        // Beside one of which ob knows it, it is not counted, but it is told.
        let (message, all) = brought(&none, &lost).unwrap();
        assert!(
            message.contains(" 1 binding of theirs.json that runs a program"),
            "{message}"
        );
        assert!(all.contains(&format!("{why:?}")), "{place}: {all}");
        // The source is the one that ob cannot follow, and both bindings use it.
        let mut source = runs("tool");
        source["x-c"] = circle.clone();
        source["sources"]["s"] = to(place);
        let (message, _) = brought(&none, &source).unwrap();
        assert!(
            message.contains(" 2 bindings of theirs.json that may run programs"),
            "{message}"
        );
    }
}

/// A kind whose calls run something has to tell ob what, or ob cannot ask about it,
/// warn of it or refuse it by itself. The steps of a graph are asked about each.
#[tokio::test]
async fn every_built_in_kind_that_runs_something_tells_what() {
    use openbindings_invocation::CancellationToken;
    use openbindings_kind_description::{DescribeKindRequest, KindDescriptorExt};
    let silent = async |registry: crate::kinds::Registry| {
        let mut silent = Vec::new();
        for provider in registry.iter() {
            let ask = DescribeKindRequest::new(provider.kind()).unwrap();
            let told = provider.descriptor();
            let told = told.describe_kind(ask, CancellationToken::new()).await;
            let executes = told.unwrap().invoke().is_some_and(|call| call.executes());
            if executes && !provider.runs_programs() && !provider.makes_calls() {
                silent.push(provider.kind().to_owned());
            }
        }
        silent
    };
    let builtins = crate::installed_kinds::builtins();
    assert_eq!(silent(builtins).await, [""; 0]);
    // It is found where a kind does keep it to itself.
    assert_eq!(silent(kinds::registry()).await, ["fixture.exec"]);
}

#[test]
fn a_kind_without_a_coverage_rule_can_discard_input() {
    let s = Dir::new();
    s.echo(
        "discard-input",
        "fixture.echo",
        r#""input":{"type":"object","properties":{"unused":{"type":"string"}}}"#,
    );
    s.run(
        &["invoke", "echo", "echo", "--input", r#"{"unused":"value"}"#],
        "",
    )
    .exact(0, "1\n", "using binding b\n");
}

impl Run {
    fn from_output(o: Output) -> Self {
        let s = String::from_utf8(o.stdout).unwrap();
        let out = s
            .strip_prefix("\nrunning 1 test\n")
            .unwrap_or_else(|| panic!("test harness: {s}{}", String::from_utf8_lossy(&o.stderr)))
            .to_owned();
        crate::warnings::check(out.as_bytes(), &o.stderr);
        Self {
            code: o.status.code().unwrap_or(-1),
            out,
            err: String::from_utf8(o.stderr).unwrap(),
        }
    }
    fn exact(&self, code: i32, out: &str, err: &str) {
        assert_eq!(
            (self.code, self.out.as_str(), self.err.as_str()),
            (code, out, err)
        );
    }
}
#[test]
fn j1_j30_discovery_and_direct_urls() {
    let d = Dir::new();
    // An origin is looked up at its well-known path, any other URL as given
    // (R1); every command reads a URL, so ob invoke lists what it read.
    for url in [
        "https://api.example.com",
        "https://contracts.example.com/acme/tasks-2.0.0.obi.json",
    ] {
        let r = d.run(&["invoke", url], "");
        assert_eq!(r.code, 2, "{}", r.err);
        assert!(
            r.err.starts_with("error: ob invoke needs <operation>"),
            "{}",
            r.err
        );
    }
    let none = d.run(&["invoke", "https://www.example.com", "listTasks"], "");
    assert_eq!(none.code, 1, "{}", none.err);
    assert!(
        none.err.starts_with(
            "error: no OBI is published at https://www.example.com: its well-known path https://www.example.com/.well-known/openbindings answered 404 Not Found"
        ),
        "{}",
        none.err
    );
    // R1 and STYLE S13: an origin that publishes no OBI is the definite
    // answer 1 for every command, the context commands too.
    for args in [
        &["context", "set", "https://www.example.com", "httpApi", "-"][..],
        &["context", "list", "https://www.example.com"][..],
        &["context", "remove", "https://www.example.com", "httpApi"][..],
    ] {
        let r = d.run(args, "{}");
        assert_eq!(r.code, 1, "{args:?}: {}", r.err);
        assert!(
            r.err
                .starts_with("error: no OBI is published at https://www.example.com")
                && r.err.contains("(ERR_NO_OBI_PUBLISHED)"),
            "{args:?}: {}",
            r.err
        );
    }
    let gated = d.run(&["invoke", "https://partners.example.com", "listTasks"], "");
    assert_eq!(gated.code, 2, "{}", gated.err);
    assert!(
        gated.err.contains(
            "asks for sign-in (401), which ob does not supply (ERR_DOCUMENT_UNREADABLE)\nhint: fetch it with a tool that holds the credential"
        ),
        "{}",
        gated.err
    );
}
#[test]
fn j22_preflight_context_storage_replacement_and_masking() {
    let d = Dir::new();
    d.invoke(&["listTasks","--preflight"]).exact(3,&format!("{{\"binding\":\"listTasks.http\",\"source\":\"httpApi\",\"challenge\":{}}}\n",CHALLENGE.trim_end()),"error: listTasks.http needs more context for httpApi: The Tasks API needs an access token or an API key. (CONTEXT_REQUIRED)\nhint: supply it with ob context set tasks.obi.json httpApi - (an object the schema above describes), or for one call with --context @FILE\n");
    d.invoke(&["listTasks"]).exact(3,"","using binding listTasks.http\nerror: listTasks.http needs more context for httpApi: The Tasks API needs an access token or an API key. (CONTEXT_REQUIRED)\nhint: ob invoke tasks.obi.json listTasks --preflight prints what to supply; ob context set tasks.obi.json httpApi - stores it\n");
    d.store();
    d.invoke(&["acme.tasks.listTasks", "--preflight"]).exact(
        0,
        "{\"binding\":\"listTasks.http\",\"source\":\"httpApi\",\"challenge\":null}\n",
        "",
    );
    d.invoke(&["listTasks"])
        .exact(0, LIST, "using binding listTasks.http\n");
    d.run(&["context", "list"], "").exact(
        0,
        "DOCUMENT         SOURCE    STALE   MEMBERS\ntasks.obi.json   httpApi   no      apiKey\n",
        "",
    );
    // Given a document and a source, that one record (choice 71); a
    // document or source with nothing stored lists none, exit 0, when ob
    // can read the document and it has the source; one it cannot read is
    // an error (choice 73).
    let one =
        "DOCUMENT         SOURCE    STALE   MEMBERS\ntasks.obi.json   httpApi   no      apiKey\n";
    d.run(&["context", "list", "tasks.obi.json", "httpApi"], "")
        .exact(0, one, "");
    d.run(&["context", "list", "tasks.obi.json"], "")
        .exact(0, one, "");
    let none = "DOCUMENT   SOURCE   STALE   MEMBERS\n";
    d.run(&["context", "list", "tasks.obi.json", "mcpServer"], "")
        .exact(0, none, "");
    d.run(&["context", "list", "other.obi.json"], "").exact(
        2,
        "",
        "error: other.obi.json does not exist (ERR_DOCUMENT_UNREADABLE)\nhint: check the path, or run ob init other.obi.json to start a new document\n",
    );
    assert_eq!(
        d.run(&["context", "show", "tasks.obi.json", "httpApi"], "")
            .code,
        2
    );
    let json = d.run(&["context", "list", "-F", "json"], "");
    let report: serde_json::Value = serde_json::from_str(&json.out).unwrap();
    assert_eq!(
        report["contexts"][0]["context"],
        serde_json::json!({"apiKey":{"masked":true}})
    );
    assert!(!json.out.contains("fixture-key"));
    let unchanged = d.run(
        &["context", "set", "tasks.obi.json", "httpApi", "-"],
        r#"{ "apiKey" : "fixture-key" }"#,
    );
    unchanged.exact(0, "", "no change\n");
    d.run(&["context", "remove", "tasks.obi.json", "httpApi"], "")
        .exact(
            0,
            "",
            "removed the context stored for tasks.obi.json httpApi\n",
        );
    d.run(
        &["invoke", "tasks.obi.json", "listTasks", "--context", "-"],
        r#"{"apiKey":"one-call"}"#,
    )
    .exact(0, LIST, "using binding listTasks.http\n");
    assert_eq!(d.invoke(&["listTasks", "--preflight"]).code, 3);
}
/// J21, then J23, which continues it, in the sessions' installation: this
/// ob invokes the Tasks HTTP fixture built in and nothing else, so createTask's
/// binding createTask.mcp, of kind example.mcp@1, is one it cannot invoke.
#[test]
fn j21_j23_selection_frames_and_unsupported_bindings() {
    let d = Dir::new();
    d.store();
    let input = r#"{"title":"Plan"}"#;
    // J21: the operation's only binding this ob can invoke carries the
    // call, and ob explains why it passed over createTask.mcp.
    d.invoke(&["createTask", "--input", input]).exact(
        0,
        "{\"id\":\"t_2\",\"title\":\"Plan\",\"done\":false}\n",
        "using binding createTask.http; this ob cannot invoke createTask.mcp, whose kind is example.mcp@1\n",
    );
    d.invoke(&["createTask","--binding","httpApi","--input",r#"{"title":"Review the plan"}"#,"--frames"]).exact(0,"{\"kind\":\"output\",\"binding\":\"createTask.http\",\"value\":{\"id\":\"t_3\",\"title\":\"Review the plan\",\"done\":false}}\n{\"kind\":\"complete\"}\n","using binding createTask.http\n");
    d.invoke(&[
        "createTask",
        "--binding",
        "httpApi",
        "--input",
        r#"{"title":""}"#,
    ])
    .exact(
        0,
        "{\"problem\":\"title must not be empty\"}\n",
        "using binding createTask.http\n",
    );
    let r = d.invoke(&["listTasks"]);
    let rows: Vec<serde_json::Value> = serde_json::from_str(&r.out).unwrap();
    assert_eq!(
        rows.iter()
            .map(|v| v["title"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["Plan the release", "Plan", "Review the plan"]
    );
    // J23: a source's key names the operation's one binding through that
    // source (choice 65), and ob never falls back to one not named.
    // The error names the binding and its kind, and its hint is the call
    // through the binding this ob can invoke (STYLE S6).
    d.invoke(&["createTask", "--binding", "mcpServer", "--input", input])
        .exact(
            2,
            "",
            "error: this ob cannot invoke createTask.mcp, whose kind is example.mcp@1 (ERR_BINDING_NOT_FOUND)\nhint: ob invoke tasks.obi.json createTask --binding createTask.http --input '<value>'\n",
        );
    // An ordered list explains the entry it passed over.
    d.invoke(&[
        "createTask",
        "--binding",
        "mcpServer",
        "--binding",
        "httpApi",
        "--input",
        input,
    ])
    .exact(
        0,
        "{\"id\":\"t_4\",\"title\":\"Plan\",\"done\":false}\n",
        "using binding createTask.http; this ob cannot invoke createTask.mcp, whose kind is example.mcp@1\n",
    );
    d.invoke(&["createTask","--binding","createTask.htp","--input",input]).exact(2,"","error: createTask has no binding named \"createTask.htp\" (ERR_BINDING_NOT_FOUND)\nhint: did you mean createTask.http?\n");
    let json_error = |args: &[&str]| -> serde_json::Value {
        let result = d.invoke(&[args, &["-Fjson"]].concat());
        serde_json::from_str(result.err.lines().last().unwrap()).unwrap()
    };
    // The fixture itself answers even when title has the wrong type.
    d.invoke(&["createTask", "--input", r#"{"title":5}"#, "-Fjson"])
        .exact(
            0,
            "{\"problem\":\"title must not be empty\"}\n",
            "using binding createTask.http; this ob cannot invoke createTask.mcp, whose kind is example.mcp@1\n",
        );
    assert_eq!(
        json_error(&["createTask", "--binding", "createTask.htp"])["suggestion"],
        "createTask.http"
    );
    assert_eq!(json_error(&["creatTask"])["suggestion"], "createTask");
    // Several bindings through the source named: ob lists them and stops.
    let mut doc: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(d.path("tasks.obi.json")).unwrap()).unwrap();
    doc["bindings"]["createTask.http2"] = doc["bindings"]["createTask.http"].clone();
    fs::write(d.path("tasks.obi.json"), doc.to_string()).unwrap();
    let candidates = serde_json::json!(["createTask.http", "createTask.http2"]);
    assert_eq!(json_error(&["createTask"])["candidates"], candidates);
    assert_eq!(
        json_error(&["createTask", "--binding", "httpApi"])["candidates"],
        candidates
    );
    d.invoke(&["createTask", "--binding", "httpApi", "--input", input]).exact(
        3,
        "",
        "error: createTask has 2 bindings through source httpApi; choose one with --binding (ERR_BINDING_SELECTION_REQUIRED)\n  createTask.http    httpApi   fixture.openapi@1   preference 10\n  createTask.http2   httpApi   fixture.openapi@1   preference 10\nhint: ob invoke tasks.obi.json createTask --binding createTask.http --input '<value>'\nhint: ob invoke tasks.obi.json createTask --binding createTask.http2 --input '<value>'\n",
    );
}
/// Several bindings ob can invoke, one through a delegate: without
/// --binding ob lists them, the delegate named in its row, and stops; an
/// ordered list uses the first it can invoke, though a later one could be
/// invoked too; a source's key names its one binding. The delegate is a
/// test-only registration this ob's delegate add refuses (choice 74), so
/// the test stands for no session.
#[test]
fn several_invocable_bindings_are_listed_and_an_ordered_list_uses_the_first() {
    let d = Dir::new();
    fs::write(
        d.path("two"),
        r#"{"openbindings":"0.2.0","operations":{"echo":{}},"sources":{"s":{"kind":"fixture.echo"},"remote":{"kind":"fixture.delegate"}},"bindings":{"b":{"source":"s","operation":"echo","data":"echo"},"b.remote":{"source":"remote","operation":"echo","data":"echo","preference":3}}}"#,
    )
    .unwrap();
    let run = |extra: &[&str]| {
        let mut args = vec!["invoke", "two", "echo"];
        args.extend(extra);
        args.extend(["--input", "1"]);
        d.run(&args, "")
    };
    run(&[]).exact(
        3,
        "",
        "error: echo has 2 bindings this ob can invoke; choose one with --binding (ERR_BINDING_SELECTION_REQUIRED)\n  b          s        fixture.echo\n  b.remote   remote   fixture.delegate   preference 3, through provider d_91c2\nhint: ob invoke two echo --binding b --input '<value>'\nhint: ob invoke two echo --binding b.remote --input '<value>'\n",
    );
    let framed = run(&["--frames"]);
    let frame: serde_json::Value = serde_json::from_str(&framed.out).unwrap();
    assert_eq!(
        frame["error"]["data"]["candidates"],
        serde_json::json!(["b", "b.remote"])
    );
    assert!(frame.get("binding").is_none());
    run(&["--binding", "b.remote", "--binding", "b"]).exact(0, "1\n", "using binding b.remote\n");
    run(&["--binding", "remote", "--binding", "s"]).exact(0, "1\n", "using binding b.remote\n");
    run(&["--binding", "s", "--binding", "remote"]).exact(0, "1\n", "using binding b\n");
}
#[test]
fn a_missing_operation_schema_resource_does_not_block_a_call() {
    let d = Dir::new();
    let doc=d.sample().replace("\"done\": { \"type\": \"boolean\" }",r#""done": { "type": "boolean" }, "dueDate": {"$ref":"https://schemas.example.com/common/date.json"}"#);
    assert_ne!(d.sample(), doc);
    fs::write(d.path("tasks.obi.json"), doc).unwrap();
    d.store();
    d.invoke(&["listTasks"])
        .exact(0, LIST, "using binding listTasks.http\n");
    assert_eq!(d.invoke(&["listTasks", "--preflight"]).code, 0);
    let frames = d.invoke(&["listTasks", "--frames"]);
    assert_eq!(frames.code, 0);
    assert!(!frames.out.contains("unvalidated"));
    assert!(frames.out.ends_with("{\"kind\":\"complete\"}\n"));
}

/// Every exit 1 of a call that had opened says, in ob's own sentence and
/// before any words relayed, that the call may have taken effect: a failure
/// the kind reports, the deadline and the binding's cancellation alike
/// (choice 79).
#[test]
fn a_call_that_opened_and_did_not_complete_may_have_taken_effect() {
    let d = Dir::new();
    let call = |extra: &[&str]| {
        let mut args = vec!["invoke", "echo", "echo"];
        args.extend(extra);
        d.run(&args, "")
    };
    d.echo("fail", "fixture.echo", "");
    call(&[]).exact(
        1,
        "",
        "using binding b\nerror: b did not complete; the call may have taken effect (ERR_EXECUTION_FAILED)\n",
    );
    d.echo("wait", "fixture.echo", "");
    call(&["--timeout", "300ms"]).exact(
        1,
        "",
        "using binding b\nerror: the 300ms deadline for the call passed; the call may have taken effect (ERR_CANCELLED)\n",
    );
}

/// That the call was not sent is said only where it is known. A kind that reports
/// what it sends and reported nothing shows it. One that does not report leaves
/// it open, and an output value shows the contrary whatever was reported. The
/// words, the exit status, the report and the advice all follow from that.
#[test]
fn nothing_was_sent_is_said_only_where_it_is_known() {
    let d = Dir::new();
    let (echo, reporting) = ("fixture.echo", kinds::REPORTING_KIND);
    const NOTHING: &str = "the call was not sent";
    const MAY: &str = "the call may have taken effect";
    let cases = [
        // How it ends, whether the kind reports, the status, the words.
        ("expire-before-dispatch", reporting, 2, NOTHING),
        ("expire-before-dispatch", echo, 1, MAY),
        ("expire-complete", reporting, 1, MAY),
        ("cancelled", reporting, 2, NOTHING),
        ("cancelled", echo, 1, MAY),
        ("fail", reporting, 2, NOTHING),
        ("fail", echo, 1, MAY),
        // A refusal asserts that there was no effect, whoever makes it.
        ("refused-before-sending", echo, 3, "refused the call"),
        ("output-then-expire", reporting, 1, MAY),
        ("output-then-expire", echo, 1, MAY),
        ("output-then-fail", reporting, 1, MAY),
        #[cfg(unix)]
        ("interrupt-before-dispatch", reporting, 130, NOTHING),
        #[cfg(unix)]
        ("interrupt-before-dispatch", echo, 130, MAY),
        #[cfg(unix)]
        ("output-then-interrupt", reporting, 130, MAY),
    ];
    for (mode, kind, status, words) in cases {
        d.echo(mode, kind, "");
        let run = d.run(
            &["invoke", "echo", "echo", "-Fjson", "--timeout", "60s"],
            "",
        );
        let at = format!("{mode} {kind}: {}", run.err);
        assert_eq!(run.code, status, "{at}");
        let report: serde_json::Value =
            serde_json::from_str(run.err.lines().last().unwrap()).unwrap();
        let message = report["message"].as_str().unwrap();
        assert!(message.contains(words), "{at}");
        assert_eq!(message.contains(NOTHING), words == NOTHING, "{at}");
        assert_eq!(report["mayHaveTakenEffect"], words == MAY, "{at}");
        let again = ["run the command again", "retry when the provider is ready"];
        if words != NOTHING {
            assert!(!again.iter().any(|it| run.err.contains(it)), "{at}");
        } else if status == 130 || mode == "cancelled" {
            assert!(again.iter().any(|it| run.err.contains(it)), "{at}");
        }
        let phase = &report["diagnostic"]["phase"];
        match mode {
            "expire-before-dispatch" if kind == echo => assert_eq!(phase, "after-dispatch", "{at}"),
            "expire-before-dispatch" => assert_eq!(phase, "call-preparation", "{at}"),
            _ => (),
        }
    }
    // A refusal says it on a line of its own, which a person reads.
    for (kind, line) in [(reporting, "  the call was not sent\n"), (echo, "")] {
        d.echo("refused-before-sending", kind, "");
        d.run(&["invoke", "echo", "echo"], "").exact(3, "", &format!(
            "using binding b\nerror: b refused the call: The connection to api.test:443 was refused. (ERR_REFUSED)\n{line}"
        ));
    }
    // Input that ob cannot read ends a call that is open. One value waits at a
    // time, so the kind has the call by the time ob reads the third.
    for (kind, status, words) in [(reporting, 2, NOTHING), (echo, 1, "may have taken effect")] {
        d.echo("take-and-wait", kind, "");
        let ended = d.run(&["invoke", "echo", "echo", "--input", "-"], "1 2 3 {x");
        assert_eq!(ended.code, status, "{kind}: {}", ended.err);
        assert!(ended.err.contains(words), "{kind}: {}", ended.err);
    }
}

/// The request was sent, and then ob cannot store what a person answered. That
/// is no end where the call was not sent, and the call's own failure is not lost. A
/// call that still gives values goes on, and ob says it once in between.
#[cfg(unix)]
#[test]
fn an_answer_that_cannot_be_stored_after_the_call_does_not_hide_the_call() {
    use std::os::unix::fs::PermissionsExt;
    const MAY: &str = "the call may have taken effect";
    for (mode, out) in [
        ("region-unstored", "\"eu-west\"\n"),
        ("region-unstored-fail", ""),
        ("region-unstored-more", "\"eu-west\"\n2\n3\n"),
        ("region-unstored-more-fail", "\"eu-west\"\n2\n3\n"),
    ] {
        for json in [&[][..], &["-Fjson"]] {
            let d = Dir::new();
            d.echo(mode, kinds::REPORTING_KIND, "");
            let r = terminal(
                &d,
                &[&["invoke", "echo", "echo"][..], json].concat(),
                &[("  region: ", "eu-west"), ("[Y/n] ", "y")],
            );
            let store = d.path("config").join("contexts");
            fs::set_permissions(&store, fs::Permissions::from_mode(0o700)).unwrap();
            assert_eq!((r.code, r.out.as_str()), (1, out), "{mode}: {}", r.err);
            let unstored = "cannot write config/contexts: permission denied";
            let ends = match mode {
                "region-unstored" | "region-unstored-more" => format!("{unstored}; {MAY}"),
                _ => format!("b did not complete; {MAY}"),
            };
            assert!(r.err.contains(&ends), "{mode}: {}", r.err);
            let warned = format!("warning: the answer for source s was not stored: {unstored}\n");
            let warns = usize::from(mode != "region-unstored");
            assert_eq!(r.err.matches(&warned).count(), warns, "{mode}: {}", r.err);
            if !json.is_empty() {
                let report: serde_json::Value =
                    serde_json::from_str(r.err.lines().last().unwrap()).unwrap();
                assert_eq!(report["mayHaveTakenEffect"], true, "{mode}: {}", r.err);
            }
        }
    }
    // The call was complete, and only what ob did beside it failed.
    let d = Dir::new();
    d.echo("region-unstored-more", kinds::REPORTING_KIND, "");
    let r = terminal(
        &d,
        &["invoke", "echo", "echo", "--frames"],
        &[("  region: ", "eu-west"), ("[Y/n] ", "y")],
    );
    let store = d.path("config").join("contexts");
    fs::set_permissions(&store, fs::Permissions::from_mode(0o700)).unwrap();
    let frames: Vec<serde_json::Value> = (r.out.lines())
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let kinds: Vec<_> = frames.iter().map(|frame| &frame["kind"]).collect();
    assert_eq!(
        kinds,
        ["output", "output", "output", "complete"],
        "{}",
        r.err
    );
    assert_eq!(r.code, 1, "{}", r.err);
}

/// Whoever reads the output may never take all of it. The answer has served by then, so it
/// is stored, and ob says what is missing.
#[cfg(unix)]
#[test]
fn an_answer_that_served_is_stored_while_nobody_reads_the_output() {
    let d = Dir::new();
    d.echo("region-long", kinds::REPORTING_KIND, "");
    // The script reads the output only once ob has ended.
    let r = terminal(
        &d,
        &["invoke", "echo", "echo"],
        &[
            ("  region: ", "eu-west"),
            ("[Y/n] ", "y"),
            ("stored context for ", "<Ctrl-C>"),
        ],
    );
    assert_eq!(r.code, 130, "{}", r.err);
    assert!(r.out.len() < 1 << 20, "{}", r.out.len());
    assert!(r.err.contains("so it is incomplete"), "{}", r.err);
    let again = d.run(&["invoke", "echo", "echo"], "");
    assert_eq!(again.code, 0, "{}", again.err);
    assert!(again.out.len() > 1 << 20, "{}", again.out.len());
}

/// A system's store can ask a person before ob stores an answer. The deadline or
/// a signal ends that wait, during the call and after it. ob says how the call
/// ended, and that the answer is not stored.
#[cfg(unix)]
#[test]
fn a_stop_while_ob_stores_an_answer_says_what_became_of_both() {
    const DEADLINE: &str = "the 3s deadline passed while waiting for the store that asks";
    const VALUE: &str = "\"eu-west\"\n";
    let timeout = ["--timeout", "3s"];
    for (mode, rest, out, code, ends) in [
        ("region-held", &timeout[..], VALUE, 1, DEADLINE),
        (
            "region-held-interrupt",
            &[],
            VALUE,
            130,
            "cancelled by SIGINT",
        ),
        ("region-held-end", &timeout, "", 1, DEADLINE),
        (
            "region-held-end-terminate",
            &[],
            "",
            143,
            "cancelled by SIGTERM",
        ),
    ] {
        for frames in [false, true] {
            let d = Dir::new();
            d.echo(mode, kinds::REPORTING_KIND, "");
            let set = ["context", "set", "echo", "s", "-"];
            assert_eq!(d.run(&set, r#"{"apiKey":"private-kept"}"#).code, 0);
            let config = d.path("config");
            let marker = (fs::read_dir(config.join("contexts")).unwrap())
                .map(|file| file.unwrap().path())
                .find(|file| file.file_name().unwrap().len() == 64)
                .unwrap();
            fs::create_dir(config.join("asks")).unwrap();
            let record = config.join("asks").join(marker.file_name().unwrap());
            fs::copy(&marker, &record).unwrap();
            fs::write(&marker, "ob:asks:1\n").unwrap();
            let before = fs::read(&record).unwrap();

            let flag = if frames { &["--frames"][..] } else { &[] };
            let r = terminal(
                &d,
                &[&["invoke", "echo", "echo"][..], rest, flag].concat(),
                &[("  region: ", "eu-west"), ("[Y/n] ", "y")],
            );
            let at = format!("{mode} {frames}: {} {}", r.out, r.err);
            assert_eq!(r.code, code, "{at}");
            if !frames {
                assert_eq!(r.out, out, "{at}");
            }
            assert_eq!(
                r.out.matches("\"value\":").count(),
                usize::from(frames && !out.is_empty()),
                "{at}"
            );
            let ends = format!("{ends}; the call may have taken effect");
            assert!(format!("{}{}", r.out, r.err).contains(&ends), "{at}");
            let unstored = "warning: the answer for source s was not stored: ";
            assert_eq!(r.err.matches(unstored).count(), 1, "{at}");
            // The reader has the value.
            assert!(!r.err.contains("incomplete"), "{at}");
            assert_eq!(fs::read(&record).unwrap(), before, "{at}");
        }
    }
}

/// To store an answer is no part of the call. A record that ob cannot read does
/// not keep a person's answer from the service.
#[cfg(unix)]
#[test]
fn an_answer_serves_its_call_where_ob_cannot_look_into_the_store() {
    let d = Dir::new();
    d.echo("region", kinds::REPORTING_KIND, "");
    let set = ["context", "set", "echo", "s", "-"];
    assert_eq!(d.run(&set, r#"{"apiKey":"private-kept"}"#).code, 0);
    let record = (fs::read_dir(d.path("config").join("contexts")).unwrap())
        .map(|file| file.unwrap().path())
        .find(|file| file.file_name().unwrap().len() == 64)
        .unwrap();
    fs::write(&record, "{broken").unwrap();
    fs::write(d.path("own.json"), r#"{"apiKey":"private-own"}"#).unwrap();
    let r = terminal(
        &d,
        &["invoke", "echo", "echo", "--context", "@own.json"],
        &[("  region: ", "eu-west")],
    );
    assert_eq!((r.code, r.out.as_str()), (0, "\"eu-west\"\n"), "{}", r.err);
    let says = "warning: the answer for source s serves this call alone: cannot read the context stored for echo s: ";
    assert_eq!(r.err.matches(says).count(), 1, "{}", r.err);
    assert!(!r.err.contains("Store this"), "{}", r.err);
    assert_eq!(fs::read(&record).unwrap(), b"{broken");
}

/// A delegate call ends before any frame came back. What the kind carrying
/// it reports decides what ob says: only a refusal or a request for context
/// states that the call had no effect. A connection lost after the request
/// went out does not, so the outcome is unknown.
#[test]
fn a_delegate_call_without_a_frame_is_unknown_unless_its_carrier_rules_effects_out() {
    let d = Dir::new();
    d.echo("echo", "test.remote@1", "");
    let binding = "binding openbindings.binding-invoker.invokeBinding of provider d_0001 (Echo 1)";
    for (end, code, error) in [
        (
            "exited",
            1,
            format!(
                "{binding} did not complete; the call may have taken effect: its \
                 openbindings.binding-invoker.invokeBinding call failed: The exchange with \
                 127.0.0.1:9 failed before a response arrived (fixture.openapi.http) \
                 (ERR_TRANSPORT_CLOSED)"
            ),
        ),
        (
            "refused",
            3,
            format!("{binding} refused the call (ERR_REFUSED)"),
        ),
        (
            "context",
            3,
            "provider d_0001 could not be asked: the API it is reached through needs context, \
             which ob never sends a registered provider: The test bridge needs an answer. (CONTEXT_REQUIRED)"
                .to_owned(),
        ),
    ] {
        let mut command = d.command(&["invoke", "echo", "echo"]);
        command.env("OB_SERVICE_FIXTURE_CARRIER", end);
        Run::from_output(command.output().unwrap()).exact(
            code,
            "",
            &format!("using binding b\nerror: {error}\n"),
        );
    }
}

/// A call through a deprecated operation or binding is warned of before
/// it opens, where `using binding` prints (choice 79); preflight calls
/// nothing and names the binding in its value.
#[test]
fn a_deprecated_operation_or_binding_is_warned_of_before_the_call() {
    let d = Dir::new();
    fs::write(
        d.path("old"),
        r#"{"openbindings":"0.2.0","operations":{"echo":{"deprecated":true}},"sources":{"s":{"kind":"fixture.echo"}},"bindings":{"echo.s":{"source":"s","operation":"echo","data":"echo","deprecated":true}}}"#,
    )
    .unwrap();
    d.run(&["invoke", "old", "echo", "--input", "1"], "").exact(
        0,
        "1\n",
        "warning: operation echo is deprecated\nwarning: binding echo.s is deprecated\nusing binding echo.s\n",
    );
    let preflight = d.run(&["invoke", "old", "echo", "--preflight"], "");
    assert!(!preflight.err.contains("deprecated"), "{}", preflight.err);
}

#[test]
fn streams_exchange_unary_many_empty_and_late_failures() {
    let d = Dir::new();
    d.echo(
        "echo",
        "fixture.echo",
        r#""input":{"type":"integer"},"output":{"type":"integer"}"#,
    );
    let call = |args: &[&str], stdin: &str| {
        let mut v = vec!["invoke", "echo", "echo"];
        v.extend(args);
        d.run(&v, stdin)
    };
    fs::write(d.path("values"), "3 4\n5").unwrap();
    call(
        &["--input", "1", "--input", "-", "--input", "@values"],
        "2 ",
    )
    .exact(0, "1\n2\n3\n4\n5\n", "using binding b\n");
    call(&["--frames"], "").exact(
        0,
        "{\"kind\":\"complete\",\"binding\":\"b\"}\n",
        "using binding b\n",
    );
    call(&["--input", "-", "--frames"], "1 false null").exact(
        0,
        concat!(
            "{\"kind\":\"output\",\"binding\":\"b\",\"value\":1}\n",
            "{\"kind\":\"output\",\"value\":false}\n",
            "{\"kind\":\"output\",\"value\":null}\n",
            "{\"kind\":\"complete\"}\n"
        ),
        "using binding b\n",
    );
    d.echo(
        "invalid-output",
        "fixture.echo",
        r#""output":{"type":"integer"}"#,
    );
    let bad = call(&[], "");
    assert_eq!((bad.code, bad.out.as_str()), (0, "1\nfalse\n"));
    d.echo("late-refusal", "fixture.echo", "");
    let refused = call(&["--frames"], "");
    assert_eq!(refused.code, 3);
    assert_eq!(
        refused.out,
        "{\"kind\":\"output\",\"binding\":\"b\",\"value\":1}\n{\"kind\":\"error\",\"error\":{\"code\":\"ERR_REFUSED\",\"data\":{\"reason\":\"closed\"}}}\n"
    );
    // The fixture waits forever; the deadline is long enough that it passes
    // during the call, not while ob still reads the document on a slow runner.
    d.echo("wait", "fixture.echo", "");
    let timed = call(&["--timeout", "2s", "--frames"], "");
    assert_eq!(timed.code, 1, "{}", timed.err);
    assert!(timed.out.contains("ERR_CANCELLED"));
}
fn terminal(d: &Dir, args: &[&str], steps: &[(&str, &str)]) -> Run {
    terminal_answering_after(d, 0.0, args, steps)
}
/// A person who takes `pause` seconds to answer each prompt.
fn terminal_answering_after(d: &Dir, pause: f64, args: &[&str], steps: &[(&str, &str)]) -> Run {
    terminal_with(d, pause, args, &serde_json::json!(steps))
}
/// With steps that do more than answer. The scripts in tests/support know them.
fn terminal_with(d: &Dir, pause: f64, args: &[&str], steps: &serde_json::Value) -> Run {
    terminal_in(d, pause, args, steps, &[])
}
fn terminal_in(
    d: &Dir,
    pause: f64,
    args: &[&str],
    steps: &serde_json::Value,
    more: &[(&str, &str)],
) -> Run {
    let out = programs::at_a_terminal()
        .arg(std::env::current_exe().unwrap())
        .current_dir(d.dir.path())
        .env(
            "OB_SERVICE_FIXTURE_ARGS",
            serde_json::to_string(args).unwrap(),
        )
        .env("OB_SERVICE_TTY_STEPS", steps.to_string())
        // Relative, so a question that names it reads one way everywhere.
        .env("OB_CONFIG_DIR", "config")
        .env("TMPDIR", d.dir.path())
        .env(task_fixture::KIND_ENV, d.kind)
        .env("OB_SERVICE_TTY_PAUSE", pause.to_string())
        .env("OB_SERVICE_FIXTURE_HTTP", "1")
        .envs(more.iter().copied())
        .output()
        .unwrap();
    let mut run = Run::from_output(out);
    // The one path that a question names.
    run.err = run.err.replace(r"config\contexts", "config/contexts");
    run
}
#[test]
fn j18_j21_terminal_challenge_never_echoes_the_answer() {
    let d = Dir::with_kind(task_fixture::RECORDED_KIND);
    let r = terminal(
        &d,
        &["invoke", "tasks.obi.json", "listTasks"],
        &[
            ("> ", "2"),
            ("not echoed):", "private-fixture-key"),
            ("[Y/n] ", "y"),
        ],
    );
    r.exact(0,LIST,"using binding listTasks.http\nlistTasks.http needs more context; example.openapi@1 says: The Tasks API needs an access token or an API key.\n  1) Access token   2) API key\n> 2\n  example.openapi@1 says of apiKey: Create one under Settings, API keys, at https://app.example.com/settings.\n  API key (apiKey; not echoed):\nStore this for httpApi in config/contexts once used? [Y/n] y\nstored context for tasks.obi.json httpApi\n");
    d.invoke(&["listTasks"])
        .exact(0, LIST, "using binding listTasks.http\n");
}
/// Both the outer schema and the selected branch declare the same leaf.
#[test]
fn a_branch_can_make_a_shared_field_private() {
    let d = Dir::new();
    d.echo("overlap", "fixture.echo", "");
    let given = terminal(
        &d,
        &["invoke", "echo", "echo"],
        &[
            ("not echoed):", "private-overlapping-token"),
            ("[Y/n] ", "n"),
        ],
    );
    assert_eq!(given.code, 0, "{}", given.err);
    assert_eq!(given.out, "[\"token\"]\n");
    assert_eq!(given.err.matches("not echoed):").count(), 1);
    assert!(!given.err.contains("private-overlapping-token"));
}

/// A constant whole object is answered even with no terminal or held value.
#[test]
fn a_constant_root_challenge_needs_no_input() {
    let d = Dir::new();
    d.echo("constant", "fixture.echo", "");
    d.run(&["invoke", "echo", "echo", "--no-input"], "").exact(
        0,
        "[\"region\"]\n",
        "using binding b\n",
    );
}
#[test]
fn terminal_oauth_branch_offers_browser_and_accepts_private_manual_token() {
    let d = Dir::new();
    let r = terminal(
        &d,
        &["invoke", "tasks.obi.json", "listTasks", "--preflight"],
        &[
            ("> ", "1"),
            ("browser at auth.example.com for Access token? [y/N] ", "n"),
            ("not echoed):", "private-fixture-token"),
            ("[Y/n] ", "n"),
        ],
    );
    assert_eq!(r.code, 0, "{}", r.err);
    assert!(!r.err.contains("private-fixture-token"));
    assert!(!d.path("config").exists());
    assert_eq!(
        r.out,
        "{\"binding\":\"listTasks.http\",\"source\":\"httpApi\",\"challenge\":null}\n"
    );
}
/// e2e5 consumer F4: an answer the person declines to store serves this
/// attempt alone. --preflight, whose JSON and exit stay as documented, and
/// a call say so alike, with the command that stores it; that command
/// names what the store holds, since ob context set replaces it.
#[test]
fn a_declined_answer_is_said_to_be_unstored_with_the_command_that_stores_it() {
    let d = Dir::new();
    let steps = [
        ("> ", "2"),
        ("not echoed):", "private-fixture-key"),
        ("[Y/n] ", "n"),
    ];
    let asked = "listTasks.http needs more context; fixture.openapi@1 says: The Tasks API needs an access token or an API key.\n  1) Access token   2) API key\n> 2\n  fixture.openapi@1 says of apiKey: Create one under Settings, API keys, at https://app.example.com/settings.\n  API key (apiKey; not echoed):\nStore this for httpApi in config/contexts once used? [Y/n] n\n";
    let warning = "warning: the answer for source httpApi was not stored, so the next call needs it again\nhint: ob context set tasks.obi.json httpApi - stores it\n";
    terminal(
        &d,
        &["invoke", "tasks.obi.json", "listTasks", "--preflight"],
        &steps,
    )
    .exact(
        0,
        "{\"binding\":\"listTasks.http\",\"source\":\"httpApi\",\"challenge\":null}\n",
        &format!("{}{warning}", asked.replace(" once used", "")),
    );
    terminal(&d, &["invoke", "tasks.obi.json", "listTasks"], &steps).exact(
        0,
        LIST,
        &format!("using binding listTasks.http\n{asked}{warning}"),
    );
    assert!(!d.path("config").exists());
    d.echo("region", "fixture.echo", "");
    d.run(
        &["context", "set", "echo", "s", "-"],
        r#"{"apiKey":"private-kept"}"#,
    )
    .exact(0, "", "stored context for echo s\n");
    let r = terminal(
        &d,
        &["invoke", "echo", "echo"],
        &[("  region: ", "eu-west"), ("[Y/n] ", "n")],
    );
    assert_eq!((r.code, r.out.as_str()), (0, "\"eu-west\"\n"), "{}", r.err);
    assert!(r.err.ends_with("[Y/n] n\nwarning: the answer for source s was not stored, so the next call needs it again\nhint: ob context set echo s - stores it in place of the stored object, which lacks region, and holds apiKey, a member this challenge does not ask for\n"), "{}", r.err);
    // A member the challenge asked for is not named as one it does not ask
    // for (choice 75); what it requires and the object lacks is. The stored
    // pin is too short for the challenge's schema, so it is asked for
    // again, as one that fits would not be.
    d.echo("pin", "fixture.echo", "");
    d.run(&["context", "set", "echo", "s", "-"], r#"{"pin":"12"}"#)
        .exact(
            0,
            "",
            "stored context for echo s; added 1 member: pin; removed 1 member: apiKey\nthis sign-in counts for echo as it is now. These calls are not what they were for the one before:\n  \"echo\": the binding \"b\" has data \"pin\", and not \"region\"\n",
        );
    let r = terminal(
        &d,
        &["invoke", "echo", "echo"],
        &[
            ("not echoed):", "private-new"),
            ("count: ", "2"),
            ("[Y/n] ", "n"),
        ],
    );
    assert_eq!((r.code, r.out.as_str()), (0, "2\n"), "{}", r.err);
    assert!(
        r.err
            .ends_with("hint: ob context set echo s - stores it in place of the stored object, which lacks count\n"),
        "{}",
        r.err
    );
}

#[test]
fn context_matches_only_its_document_source_kind_and_exact_data() {
    let d = Dir::new();
    d.echo("context-keys", "fixture.echo", "");
    let args = ["invoke", "echo", "echo"];
    let set = ["context", "set", "echo", "s", "-"];
    let secret = r#"{"kept":"private-fixture-key","nested":{"secret":"hidden"}}"#;
    let original = fs::read_to_string(d.path("echo")).unwrap();
    d.run(&set, secret)
        .exact(0, "", "stored context for echo s\n");
    d.run(&args, "")
        .exact(0, "[\"kept\",\"nested\"]\n", "using binding b\n");
    d.run(
        &["invoke", "echo", "echo", "--context", "-"],
        r#"{"new":"only"}"#,
    )
    .exact(0, "[\"new\"]\n", "using binding b\n");
    d.run(&args, "")
        .exact(0, "[\"kept\",\"nested\"]\n", "using binding b\n");
    fs::write(d.path("other"), &original).unwrap();
    d.run(&["invoke", "other", "echo"], "")
        .exact(0, "[]\n", "using binding b\n");
    d.run(&["invoke", "-", "echo"], &original)
        .exact(0, "[]\n", "using binding b\n");
    fs::write(
        d.path("echo"),
        original.replace(
            "\"kind\":\"fixture.echo\"",
            "\"kind\":\"fixture.echo\",\"description\":\"changed\"",
        ),
    )
    .unwrap();
    d.run(&args, "")
        .exact(0, "[\"kept\",\"nested\"]\n", "using binding b\n");
    let earlier = concat!(
        "stored context for echo s; replaced the context stored when s had a different kind or data\n",
        "this sign-in counts for echo as it is now. These calls are not what they were for the one before:\n",
        "  \"echo\": the binding \"b\"; as before, it has data \"context-keys\"; its source is not what it was\n",
    );
    for data in [
        "null",
        "9007199254740992",
        "9007199254740993",
        r#"{"endpoint":"other"}"#,
    ] {
        fs::write(
            d.path("echo"),
            original.replace(
                "\"kind\":\"fixture.echo\"",
                &format!("\"kind\":\"fixture.echo\",\"data\":{data}"),
            ),
        )
        .unwrap();
        d.run(&args, "").exact(0, "[]\n", "using binding b\n");
        d.run(&set, secret).exact(0, "", earlier);
    }
    fs::write(
        d.path("echo"),
        original.replace("fixture.echo", "fixture.delegate"),
    )
    .unwrap();
    d.run(&set, secret).exact(0, "", earlier);
    d.run(&["invoke", "echo", "echo", "--context", "-"], secret)
        .exact(
            0,
            "[]\n",
            "using binding b\nwarning: --context is not sent to provider d_91c2, which acquires its own context\nhint: configure context on provider d_91c2\n",
        );
    d.run(&args, "").exact(0, "[]\n", "using binding b\n");
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let dir = d.path("config/contexts");
        assert_eq!(fs::metadata(&dir).unwrap().mode() & 0o777, 0o700);
        let notes = dir.join("covered");
        assert_eq!(fs::metadata(&notes).unwrap().mode() & 0o777, 0o700);
        for folder in [&dir, &notes] {
            for item in fs::read_dir(folder).unwrap() {
                let f = item.unwrap();
                if f.path() == notes {
                    assert!(f.file_type().unwrap().is_dir());
                    continue;
                }
                assert!(f.file_type().unwrap().is_file());
                assert_eq!(f.metadata().unwrap().mode() & 0o777, 0o600);
                assert!(!f.file_name().to_string_lossy().contains("private"));
                if folder == &notes {
                    let note = fs::read_to_string(f.path()).unwrap();
                    assert!(!note.contains("private-fixture-key") && !note.contains("hidden"));
                }
            }
        }
    }
}
#[test]
fn context_admission_atomicity_and_explicit_reveal() {
    let d = Dir::new();
    d.store();
    let set = ["context", "set", "tasks.obi.json", "httpApi", "-"];
    for bad in [
        "12",
        "null",
        "not JSON",
        "{} {}",
        "{\"a\":[{\"secret\":1,\"secr\\u0065t\":2}]}",
    ] {
        let r = d.run(&set, bad);
        assert_eq!(r.code, 2);
        assert!(r.out.is_empty());
        assert!(!r.err.contains("secret"));
    }
    assert_eq!(
        d.stored_json("tasks.obi.json", "httpApi"),
        serde_json::json!({"apiKey":"fixture-key"})
    );
    for args in [
        vec!["context", "set", "-", "httpApi", "-"],
        vec!["context", "set", "missing", "httpApi", "-"],
        vec!["context", "set", "tasks.obi.json", "absent", "-"],
        vec![
            "context",
            "set",
            "tasks.obi.json",
            "httpApi",
            "{\"private\":1}",
        ],
    ] {
        let r = d.run(&args, "");
        assert_eq!(r.code, 2);
        assert!(r.out.is_empty());
        assert!(!r.err.contains("private"));
    }
    let typo = d.run(&["context", "set", "tasks.obi.json", "htpApi", "-"], "{}");
    assert_eq!(typo.code, 2);
    assert!(typo.err.contains("did you mean httpApi?"));
    d.invoke(&["listTasks"])
        .exact(0, LIST, "using binding listTasks.http\n");
}
#[test]
fn preflight_outcomes_execution_disclosure_and_frames() {
    let d = Dir::new();
    let run = |args: &[&str]| {
        let mut v = vec!["invoke", "echo", "echo"];
        v.extend(args);
        d.run(&v, "")
    };
    for (mode, status, code) in [
        ("preflight-error", 4, "ERR_EXECUTION_FAILED"),
        ("preflight-refused", 3, "ERR_REFUSED"),
    ] {
        d.echo(mode, "fixture.echo", "");
        let r = run(&["--preflight"]);
        assert_eq!(r.code, status);
        assert!(r.err.contains(code));
        assert!(r.out.is_empty());
    }
    d.echo("echo", "fixture.exec", "");
    let bought = d.saved("bought");
    let denied = d.run(&["invoke", ECHO_URL, "echo", "--frames"], "");
    assert_eq!(denied.code, 3);
    assert!(
        denied.err.contains("from an address ob starts no program")
            || denied.out.contains("from an address ob starts no program")
    );
    assert!(denied.out.contains("ERR_REFUSED"));
    let confirmed = ["invoke", &bought, "echo", "--yes", "--input", "1"];
    d.run(&confirmed, "").exact(0, "1\n", "using binding b\n");
    // From the address itself nothing runs, whatever is said.
    for more in ["--yes", "--no-input", "--preflight"] {
        let end = d.run(&["invoke", ECHO_URL, "echo", "--input", "1", more], "");
        assert_eq!((end.code, &*end.out), (3, ""), "{}", end.err);
        assert!(end.err.contains("from an address ob starts no program"));
        assert!(end.err.contains(&format!("ob get {ECHO_URL} saves")));
    }
    // An OBI from a file or a pipe runs without a question.
    run(&["--input", "1"]).exact(0, "1\n", "using binding b\n");
    let piped = fs::read_to_string(d.path("echo")).unwrap();
    d.run(&["invoke", "-", "echo", "--input", "1"], &piped)
        .exact(0, "1\n", "using binding b\n");
    run(&["--preflight"]).exact(
        0,
        "{\"binding\":\"b\",\"source\":\"s\",\"challenge\":null}\n",
        "",
    );
    d.echo("late-challenge", "fixture.delegate", "");
    let refused = run(&["--frames"]);
    assert_eq!(refused.code, 3);
    assert!(refused.err.contains("provider d_91c2"));
    assert!(refused.err.contains("source s"));
    assert_eq!(
        refused.out,
        format!(
            "{{\"kind\":\"error\",\"binding\":\"b\",\"error\":{{\"code\":\"CONTEXT_REQUIRED\",\"data\":{}}}}}\n",
            CHALLENGE.trim_end()
        )
    );
}
#[test]
fn ordered_list_admits_its_tail_and_explains_unsupported_kinds() {
    let d = Dir::new();
    let invalid = d.invoke(&[
        "createTask",
        "--binding",
        "createTask.mcp",
        "--binding",
        "listTasks.http",
    ]);
    assert_eq!(invalid.code, 2);
    assert!(invalid.err.contains("ERR_BINDING_NOT_FOUND"));
    let unknown = d.invoke(&[
        "createTask",
        "--binding",
        "createTask.mcp",
        "--binding",
        "typo",
    ]);
    assert_eq!(unknown.code, 2);
    // createTask.mcp's kind, example.mcp@1, is one this ob cannot invoke.
    d.store();
    d.invoke(&[
        "createTask",
        "--binding",
        "createTask.mcp",
        "--binding",
        "createTask.http",
        "--input",
        r#"{"title":"ok"}"#,
    ])
    .exact(
        0,
        "{\"id\":\"t_2\",\"title\":\"ok\",\"done\":false}\n",
        "using binding createTask.http; this ob cannot invoke createTask.mcp, whose kind is example.mcp@1\n",
    );
    d.invoke(&["createTask", "--binding", "createTask.mcp"]).exact(
        2,
        "",
        "error: this ob cannot invoke createTask.mcp, whose kind is example.mcp@1 (ERR_BINDING_NOT_FOUND)\nhint: ob invoke tasks.obi.json createTask --binding createTask.http\n",
    );
}
/// e2e8 (r8-sessions finding 4): one binding named is worded as one, and
/// several as several, each listed with its source and kind; the hints are
/// the calls through the operation's bindings this ob can invoke, or, when
/// it can invoke none, ob kind.
#[test]
fn naming_bindings_this_ob_cannot_invoke_gives_the_calls_it_can_make() {
    let d = Dir::new();
    let mut doc: serde_json::Value = serde_json::from_str(d.sample()).unwrap();
    doc["sources"]["grpcApi"] = serde_json::json!({"kind": "example.grpc@1"});
    doc["bindings"]["createTask.grpc"] =
        serde_json::json!({"operation": "createTask", "source": "grpcApi"});
    fs::write(d.path("tasks.obi.json"), doc.to_string()).unwrap();
    let call = "hint: ob invoke tasks.obi.json createTask --binding createTask.http\n";
    // The same binding named twice, by its source and by its key, is one.
    d.invoke(&[
        "createTask",
        "--binding",
        "mcpServer",
        "--binding",
        "createTask.mcp",
    ])
    .exact(
        2,
        "",
        &format!("error: this ob cannot invoke createTask.mcp, whose kind is example.mcp@1 (ERR_BINDING_NOT_FOUND)\n{call}"),
    );
    d.invoke(&[
        "createTask",
        "--binding",
        "createTask.grpc",
        "--binding",
        "mcpServer",
    ])
    .exact(
        2,
        "",
        &format!("error: this ob cannot invoke any of the named bindings of createTask (ERR_BINDING_NOT_FOUND)\n  createTask.grpc   grpcApi     example.grpc@1\n  createTask.mcp    mcpServer   example.mcp@1\n{call}"),
    );
    // With no binding this ob can invoke, ob kind is the next step.
    doc["bindings"]
        .as_object_mut()
        .unwrap()
        .remove("createTask.http");
    fs::write(d.path("tasks.obi.json"), doc.to_string()).unwrap();
    d.invoke(&["createTask", "--binding", "mcpServer"]).exact(
        2,
        "",
        "error: this ob cannot invoke createTask.mcp, whose kind is example.mcp@1 (ERR_BINDING_NOT_FOUND)\nhint: ob kind shows the kinds this ob supports, and for what\n",
    );
    // Nor with none named: each binding's kind is why (choice 77).
    let kinds = "hint: ob kind shows the kinds this ob supports, and for what\n";
    d.invoke(&["createTask"]).exact(
        2,
        "",
        &format!("error: createTask has no binding this ob can invoke (ERR_BINDING_NOT_FOUND)\n  createTask.grpc   grpcApi     example.grpc@1\n  createTask.mcp    mcpServer   example.mcp@1\n{kinds}"),
    );
    doc["bindings"]
        .as_object_mut()
        .unwrap()
        .remove("createTask.grpc");
    fs::write(d.path("tasks.obi.json"), doc.to_string()).unwrap();
    d.invoke(&["createTask"]).exact(
        2,
        "",
        &format!("error: this ob cannot invoke createTask.mcp, whose kind is example.mcp@1 (ERR_BINDING_NOT_FOUND)\n{kinds}"),
    );
}

#[test]
fn a_late_challenge_replays_input_without_consuming_the_terminal_answer() {
    let d = Dir::new();
    d.echo("challenge-after-input", "fixture.echo", "");
    fs::write(d.path("pending"), "{\"number\":9007199254740993}").unwrap();
    for source in ["-", "@pending"] {
        let mut steps = vec![];
        if source == "-" {
            steps.push(("", r#"{"number":9007199254740993}"#));
        }
        steps.extend([
            ("> ", "2"),
            ("not echoed):", "private-fixture-key"),
            ("[Y/n] ", "n"),
        ]);
        let run = terminal(&d, &["invoke", "echo", "echo", "--input", source], &steps);
        assert_eq!(run.code, 0, "{}", run.err);
        assert_eq!(run.out, "{\"number\":9007199254740993}\n");
        assert!(!run.err.contains("private-fixture-key"));
        assert!(!d.path("config").exists());
    }
}

/// Somebody types on while ob still reads the input, and then ob needs a secret.
/// That open read would take the secret, and some consoles of Windows would show
/// it. So ob ends the read itself there, and elsewhere asks for Enter.
#[test]
fn a_secret_never_goes_to_the_read_that_was_open_before() {
    use serde_json::json;
    let d = Dir::new();
    d.echo("secret-after-input", "fixture.echo", "");
    let goes_on = [
        programs::python().to_str().unwrap().to_owned(),
        "-c".into(),
        "open('typed', 'w').close()".into(),
    ];
    let reading = format!("the terminal; end with {}", programs::END);
    let mut steps = vec![
        json!([reading, {"types": "{\"number\":1}\ntyped-too-early"}]),
        // A console shows this only once a read has taken it.
        json!(["typed-too-early", {"run": goes_on, "types": ""}]),
    ];
    if cfg!(unix) {
        steps.push(json!(["press Enter to finish the previous input", ""]));
    }
    steps.push(json!(["not echoed):", "private-fixture-key"]));
    steps.push(json!(["[Y/n] ", "n"]));
    let args = ["invoke", "echo", "echo", "--input", "-"];
    let run = terminal_with(&d, 0.0, &args, &json!(steps));
    assert_eq!(
        (run.code, &*run.out),
        (0, "{\"number\":1}\n"),
        "{}",
        run.err
    );
    assert!(!run.err.contains("private"), "{}", run.err);
    let early = run.err.matches("typed-too-early").count();
    assert_eq!(early, 1, "{}", run.err);
    let asks = run.err.contains("the previous input");
    assert_eq!(asks, cfg!(unix), "{}", run.err);
    say_which_console();
}
/// Ctrl-C ends a question whose answer is not echoed, while somebody types it and
/// goes on. What was typed must not appear once the echo is back.
#[test]
fn a_half_typed_secret_is_not_shown_when_the_question_is_stopped() {
    use serde_json::json;
    let d = Dir::new();
    d.echo("titled", "fixture.echo", "");
    let pasted = format!("not echoed; end with {}", programs::END);
    let calls: [(&[&str], &str, &str); 3] = [
        (&["invoke", "echo", "echo"], "not echoed):", "private-half"),
        (
            &["invoke", "echo", "echo", "--context", "-"],
            &pasted,
            "{\"private\":\n\"private-half",
        ),
        (
            &["context", "set", "echo", "s", "-"],
            &pasted,
            "{\"private\":\n\"private-half",
        ),
    ];
    for (args, question, half) in calls {
        let steps = json!([
            [question, {"types": half}],
            ["", "<Ctrl-C>"],
            ["", {"holds": "x"}],
        ]);
        let run = terminal_with(&d, 0.2, args, &steps);
        assert_eq!((run.code, &*run.out), (130, ""), "{args:?}: {}", run.err);
        assert!(!run.err.contains("private"), "{args:?}: {}", run.err);
    }
    say_which_console();
}
/// What the two tests before this show, they show for the console that ran. So the
/// log names it, also when they pass.
fn say_which_console() {
    #[cfg(windows)]
    {
        use std::io::Write;
        let version = Command::new("cmd").args(["/d", "/c", "ver"]).output();
        let version = String::from_utf8_lossy(&version.unwrap().stdout).into_owned();
        writeln!(std::io::stderr(), "the console of {}", version.trim()).unwrap();
    }
}

/// A challenge ob answers from what it holds, with no terminal, calls again
/// with the same input values, from a file or standard input as from the
/// command line: the first attempt's are replayed, never dropped.
#[test]
fn a_challenge_answered_unasked_replays_file_and_standard_input() {
    let d = Dir::new();
    d.echo("constant-after-input", "fixture.echo", "");
    let value = "{\"number\":9007199254740993}";
    fs::write(d.path("pending"), value).unwrap();
    for (source, stdin) in [("@pending", ""), ("-", value), (value, "")] {
        let call = ["invoke", "echo", "echo", "--input", source, "--no-input"];
        d.run(&call, stdin)
            .exact(0, &format!("{value}\n"), "using binding b\n");
    }
}
/// ob answers a challenge from what it holds and what the schema fixes, but
/// never by changing a value the caller gave: a server the caller named
/// that the binding does not accept is refused with why, not swapped for
/// the one the binding offers.
#[test]
fn an_unasked_answer_never_changes_a_value_the_caller_gave() {
    let d = Dir::new();
    d.echo("one-server", "fixture.echo", "");
    d.run(&["invoke", "echo", "echo", "--no-input"], "").exact(
        0,
        "\"https://a.test\"\n",
        "using binding b\n",
    );
    fs::write(
        d.path("ctx.json"),
        r#"{"server":{"url":"https://elsewhere.test"}}"#,
    )
    .unwrap();
    let call = ["invoke", "echo", "echo", "--context", "@ctx.json"];
    d.run(&call, "").exact(
        3,
        "",
        &format!(
            "using binding b\nerror: b needs different context for s: Choose the operation server to send the request to. (CONTEXT_REQUIRED)\n  the context gives a server.url the binding does not accept, and ob does not choose another in its place\nhint: ob invoke echo echo --context {} --preflight prints what to supply; correct the object in ctx.json\n",
            at("ctx.json")
        ),
    );
}
/// `@file`, as a hint gives it: quoted for the shell it is written for, as
/// PowerShell, on Windows, needs a leading `@` to be.
fn at(file: &str) -> String {
    crate::text::shell(&format!("@{file}")).into_owned()
}
fn next_output(child: &mut std::process::Child) -> std::io::BufReader<std::process::ChildStdout> {
    use std::{
        io::{BufRead, BufReader},
        sync::mpsc,
        thread,
        time::Duration,
    };
    let stdout = child.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        let mut line = String::new();
        for expected in [
            "\n",
            "running 1 test\n",
            "{\"kind\":\"output\",\"binding\":\"b\",\"value\":1}\n",
        ] {
            reader.read_line(&mut line).unwrap();
            assert_eq!(line, expected);
            line.clear();
        }
        let _ = tx.send(reader);
    });
    rx.recv_timeout(Duration::from_secs(10))
        .unwrap_or_else(|error| {
            // What ob said before it was stopped says where it waited.
            let _ = child.kill();
            let mut said = String::new();
            if let Some(mut err) = child.stderr.take() {
                let _ = std::io::Read::read_to_string(&mut err, &mut said);
            }
            panic!("no live output: {error}; standard error: {said:?}")
        })
}

#[test]
fn duplex_output_arrives_while_the_input_pipe_is_still_open() {
    use std::io::Read;
    let d = Dir::new();
    d.echo("echo", "fixture.echo", "");
    let mut child = d
        .command(&["invoke", "echo", "echo", "--input", "-", "--frames"])
        .spawn()
        .unwrap();
    child.stdin.as_mut().unwrap().write_all(b"1 ").unwrap();
    let mut reader = next_output(&mut child);
    child.stdin.take().unwrap().write_all(b"2 ").unwrap();
    let mut rest = String::new();
    reader.read_to_string(&mut rest).unwrap();
    assert!(child.wait().unwrap().success());
    assert_eq!(
        rest,
        "{\"kind\":\"output\",\"value\":2}\n{\"kind\":\"complete\"}\n"
    );
}

// Each fixture interrupts its own synchronous poll without yielding first.
#[test]
fn interruption_wins_before_publication_in_the_same_poll() {
    let d = Dir::new();
    for (mode, status, effect) in [
        ("expire-before-dispatch", 2, false),
        ("expire-refusal", 2, false),
        ("expire-complete", 1, true),
        ("expire-output", 1, true),
        ("expire-preflight", 4, false),
        #[cfg(unix)]
        ("interrupt-complete", 130, true),
        #[cfg(unix)]
        ("interrupt-output", 130, true),
    ] {
        d.echo(mode, kinds::REPORTING_KIND, "");
        let preflight = mode == "expire-preflight";
        let flag = if preflight { "--preflight" } else { "--frames" };
        let run = d.run(
            &["invoke", "echo", "echo", flag, "-Fjson", "--timeout", "10s"],
            "",
        );
        assert_eq!(run.code, status, "{mode}: {}", run.err);
        let report: serde_json::Value =
            serde_json::from_str(run.err.lines().last().unwrap()).unwrap();
        assert_eq!(report["code"], "ERR_CANCELLED", "{mode}");
        assert_eq!(report["mayHaveTakenEffect"], effect, "{mode}");
        if preflight {
            assert!(run.out.is_empty());
        } else {
            let frame: serde_json::Value = serde_json::from_str(&run.out).unwrap();
            assert_eq!(frame["kind"], "error");
            assert_eq!(frame["binding"], "b");
            assert_eq!(frame["error"]["code"], "ERR_CANCELLED");
        }
    }
}

#[test]
fn interrupt_preserves_committed_output_and_emits_a_terminal_error() {
    use std::io::Read;
    let d = Dir::new();
    d.echo("wait-after-output", "fixture.echo", "");
    const SIGNALS: &[(&str, i32)] = &[
        #[cfg(unix)]
        ("SIGTERM", 143),
        ("SIGINT", 130),
    ];
    for &(signal, status) in SIGNALS {
        let mut child = d
            .command_with_ctrl_c(&["invoke", "echo", "echo", "--input", "-", "--frames"])
            .spawn()
            .unwrap();
        // The first value, which ob reads before it opens the call (choice 75).
        child.stdin.as_mut().unwrap().write_all(b"1 ").unwrap();
        let mut reader = next_output(&mut child);
        match signal {
            #[cfg(unix)]
            "SIGTERM" => assert!(programs::send("TERM", &child.id().to_string())),
            _ => programs::press_ctrl_c(d.dir.path(), child.id()),
        }
        let mut rest = String::new();
        reader.read_to_string(&mut rest).unwrap();
        assert_eq!(
            rest,
            "{\"kind\":\"error\",\"error\":{\"code\":\"ERR_CANCELLED\"}}\n"
        );
        let out = child.wait_with_output().unwrap();
        assert_eq!(out.status.code(), Some(status));
        assert_eq!(
            out.stderr,
            format!("using binding b\nerror: cancelled by {signal}; the call may have taken effect (ERR_CANCELLED)\n").as_bytes()
        );
    }
}

/// A complete response that only asks for context, or for another request,
/// misses the deadline. The error names the request that got it, although its
/// exchange is over.
#[test]
fn a_deadline_that_leaves_more_to_ask_for_names_the_answered_request() {
    let d = Dir::new();
    d.echo("context-after-answer", "fixture.echo", "");
    let call = ["invoke", "echo", "echo", "--timeout", "60s", "-Fjson"];
    let run = d.run(&call, "");
    assert_eq!((run.code, run.out.as_str()), (1, ""), "{}", run.err);
    let report: serde_json::Value = serde_json::from_str(run.err.lines().last().unwrap()).unwrap();
    assert_eq!(report["code"], "ERR_CANCELLED");
    assert_eq!(report["details"][0], "POST / to https://service.test");
    assert_eq!(report["diagnostic"]["status"], 401, "{report}");
    assert_eq!(report["mayHaveTakenEffect"], true);
}

/// A deadline that keeps a complete response lets the call go on, and Ctrl-C
/// still ends it, even one that arrives as the deadline passes.
#[cfg(unix)]
#[test]
fn an_interrupt_ends_a_call_that_its_deadline_let_finish() {
    let d = Dir::new();
    d.echo("interrupt-after-answer", "fixture.echo", "");
    d.run(&["invoke", "echo", "echo", "--timeout", "60s"], "")
        .exact(
            130,
            "",
            "using binding b\nerror: cancelled by SIGINT; the call may have taken effect (ERR_CANCELLED)\n  POST / to https://service.test\n",
        );
}

/// A call that --timeout or a signal ends is dropped, and what that drop
/// cleans up is finished before ob exits. A kind that runs a local program
/// relies on it to leave none behind.
#[cfg(unix)]
#[test]
fn a_call_ended_early_finishes_its_cleanup_before_ob_exits() {
    use rustix::process::{Pid, Signal, kill_process};
    let d = Dir::new();
    d.echo("wait-with-cleanup", "fixture.echo", "");
    for (timeout, signal, status) in [
        ("2s", None, 1),
        ("60s", Some(Signal::INT), 130),
        ("60s", Some(Signal::TERM), 143),
    ] {
        let mut child = d
            .command(&["invoke", "echo", "echo", "--frames", "--timeout", timeout])
            .spawn()
            .unwrap();
        drop(child.stdin.take());
        let _reader = next_output(&mut child);
        if let Some(signal) = signal {
            kill_process(Pid::from_raw(child.id() as i32).unwrap(), signal).unwrap();
        }
        assert_eq!(child.wait().unwrap().code(), Some(status));
        fs::remove_file(d.path("cleaned-up")).expect("ob exited before the cleanup finished");
    }
}

#[cfg(unix)]
#[test]
fn termination_before_dispatch_says_nothing_was_sent() {
    use std::io::{BufRead, BufReader, Read};
    let d = Dir::new();
    d.store();
    let lock = fs::File::open(d.path("config/contexts/.lock")).unwrap();
    lock.lock().unwrap();
    let mut child = d
        .command(&[
            "invoke",
            "tasks.obi.json",
            "listTasks",
            "--frames",
            "--timeout",
            "10s",
        ])
        .spawn()
        .unwrap();
    let mut err = BufReader::new(child.stderr.take().unwrap());
    let mut line = String::new();
    loop {
        line.clear();
        assert_ne!(err.read_line(&mut line).unwrap(), 0);
        if line.trim_end() == "waiting for the context store lock" {
            break;
        }
    }
    let pid = rustix::process::Pid::from_raw(child.id() as i32).unwrap();
    rustix::process::kill_process(pid, rustix::process::Signal::TERM).unwrap();
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(143));
    assert!(String::from_utf8(out.stdout).unwrap().ends_with(
        "{\"kind\":\"error\",\"binding\":\"listTasks.http\",\"error\":{\"code\":\"ERR_CANCELLED\"}}\n"
    ));
    line.clear();
    err.read_to_string(&mut line).unwrap();
    assert_eq!(
        line,
        "error: cancelled by SIGTERM; the call was not sent (ERR_CANCELLED)\nhint: run the command again to send the call\n"
    );
}

/// A binding can close its input before anything goes out.
#[test]
fn a_reader_that_leaves_before_the_call_is_sent_leaves_nothing_sent() {
    use std::io::{BufRead, BufReader};
    let d = Dir::new();
    d.echo("close-and-finish", kinds::REPORTING_KIND, "");
    let call = ["invoke", "echo", "echo", "--frames", "--input", "-"];
    let mut child = d.command(&call).spawn().unwrap();
    // The test program itself writes this first.
    let mut reader = BufReader::new(child.stdout.take().unwrap());
    let mut line = String::new();
    while !line.contains("running 1 test\n") {
        assert_ne!(reader.read_line(&mut line).unwrap(), 0);
    }
    drop(reader);
    child.stdin.take().unwrap().write_all(b"1\n").unwrap();
    let out = child.wait_with_output().unwrap();
    let said = String::from_utf8(out.stderr).unwrap();
    assert_eq!(out.status.code(), Some(2), "{said}");
    for part in [
        "could deliver the result; the call was not sent",
        "keep the output reader open and invoke again",
    ] {
        assert!(said.contains(part), "{said}");
    }
}

#[test]
fn deadlines_input_closure_and_syntax_have_distinct_outcomes() {
    let d = Dir::new();
    d.echo("close", "fixture.echo", "");
    let run = |extra: &[&str]| {
        let mut args = vec!["invoke", "echo", "echo"];
        args.extend(extra);
        d.run(&args, "")
    };
    // Nothing is sent under a deadline that has already passed.
    for duration in ["0", "-1ms"] {
        for extra in ["--frames", "--preflight"] {
            run(&["--timeout", duration, extra]).exact(
                2,
                "",
                "error: --timeout takes a positive duration, such as 30s\nhint: ob invoke --help shows the syntax\n",
            );
        }
    }
    assert_eq!(run(&["--preflight", "--frames"]).code, 2);
    let closed = run(&["--frames", "--input", "@tasks.obi.json", "--input", "2"]);
    assert_eq!(closed.code, 0);
    assert_eq!(
        closed.out,
        "{\"kind\":\"input_closed\",\"binding\":\"b\"}\n{\"kind\":\"output\",\"value\":1}\n{\"kind\":\"complete\"}\n"
    );
    d.echo("wait-before-dispatch", kinds::REPORTING_KIND, "");
    // The input reader encounters malformed JSON before a request can leave.
    let invalid_stream = d.run(
        &["invoke", "echo", "echo", "--input", "-", "--frames"],
        "1 [",
    );
    assert_eq!(invalid_stream.code, 2);
    assert!(invalid_stream.err.contains("the call was not sent"));
    let frames: Vec<serde_json::Value> = invalid_stream
        .out
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(frames[0]["binding"], "b");
    assert_eq!(frames.last().unwrap()["error"]["code"], "ERR_CANCELLED");
    for extra in [
        vec!["--input", "bad-json"],
        vec!["--input", "@nonexistent"],
        vec!["--context", r#"{"private":"fixture-secret"}"#],
    ] {
        let usage = run(&extra);
        assert_eq!(usage.code, 2);
        assert!(!usage.err.contains("fixture-secret"));
    }
}
#[test]
fn context_json_reports_validate_against_their_published_schemas() {
    use openbindings::{ExternalSchema, ExternalSchemas, JsonValue, ValueOutcome};
    use openbindings_json_schema_evaluator::DefaultEvaluator;
    let d = Dir::new();
    let check = |raw: &str, report: &Run| {
        let uri = "https://report.example/1/report.json";
        let common = include_str!("../../schemas/reports/1/common.json");
        let schemas = ExternalSchemas::new(
            [(uri, raw), ("https://report.example/1/common.json", common)].map(|(uri, schema)| {
                ExternalSchema {
                    uri: uri.into(),
                    document: JsonValue::parse(schema).unwrap(),
                }
            }),
        )
        .unwrap();
        let prepared = schemas.prepare(uri, &DefaultEvaluator::new()).unwrap();
        assert_eq!(report.code, 0);
        assert!(matches!(
            prepared.evaluate(&JsonValue::parse(&report.out).unwrap()),
            ValueOutcome::Satisfies
        ));
    };
    const LIST_SCHEMA: &str = include_str!("../../schemas/reports/1/context-list.json");
    check(LIST_SCHEMA, &d.run(&["context", "list", "-F", "json"], ""));
    fs::write(
        d.path("context.json"),
        r#"{"integer":900719925474099312345,"text":"line\nbreak"}"#,
    )
    .unwrap();
    d.run(
        &[
            "context",
            "set",
            "tasks.obi.json",
            "httpApi",
            "@context.json",
        ],
        "",
    )
    .exact(0, "", "stored context for tasks.obi.json httpApi\n");
    check(LIST_SCHEMA, &d.run(&["context", "list", "-F", "json"], ""));
    let one = ["context", "list", "tasks.obi.json", "httpApi", "-F", "json"];
    let masked = d.run(&one, "");
    check(LIST_SCHEMA, &masked);
    assert!(!masked.out.contains("900719925474099312345"));
    assert!(
        d.stored("tasks.obi.json", "httpApi")
            .unwrap()
            .contains("900719925474099312345")
    );
    fs::remove_file(d.path("tasks.obi.json")).unwrap();
    d.run(&["context", "remove", "tasks.obi.json", "httpApi"], "")
        .exact(
            0,
            "",
            "removed the context stored for tasks.obi.json httpApi\n",
        );
    // The record outlived its document; with neither, ob reads the
    // document to tell absent from mistyped, and says it does not exist
    // (choice 73).
    d.run(&["context", "remove", "tasks.obi.json", "httpApi"], "")
        .exact(
            2,
            "",
            "error: tasks.obi.json does not exist (ERR_DOCUMENT_UNREADABLE)\nhint: check the path, or run ob init tasks.obi.json to start a new document\n",
        );
}

/// Repairing a damaged record gives the same context anew. Only the identifier
/// of that act changes. The separate coverage note must be for this new grant.
fn check_replacement(record: &Path, whole: &str) {
    let text = fs::read_to_string(record).unwrap();
    let old: serde_json::Value = serde_json::from_str(whole).unwrap();
    let new: serde_json::Value = serde_json::from_str(&text).unwrap();
    let before = old["given"].as_str().unwrap();
    let after = new["given"].as_str().unwrap();
    assert!(!after.is_empty() && after != before);
    assert_eq!(text.replacen(after, before, 1), whole);
    let notes = record.parent().unwrap().join("covered");
    let bytes = fs::read_to_string(notes.join(record.file_name().unwrap())).unwrap();
    assert!(!bytes.contains("fixture-key"));
    let note: serde_json::Value = serde_json::from_str(&bytes).unwrap();
    for key in ["document", "source", "entry", "given"] {
        assert_eq!(note[key], new[key], "{key}");
    }
    assert!(note["calls"]["listTasks"]["listTasks.http"].is_object());
}

/// A record ob cannot read is named with the command that removes it, and
/// stops only what needs it: listing lists the rest, storing replaces it,
/// and removing removes it (STYLE S4; R11 I2, B-P17).
#[test]
fn one_record_ob_cannot_read_is_named_and_stops_nothing_else() {
    let d = Dir::new();
    fs::write(d.path("other.obi.json"), d.sample()).unwrap();
    let set = |doc: &str, value: &str| {
        let r = d.run(&["context", "set", doc, "httpApi", "-"], value);
        r.exact(0, "", &format!("stored context for {doc} httpApi\n"));
    };
    set("other.obi.json", "{\"b\":1}");
    set("tasks.obi.json", "{\"apiKey\":\"fixture-key\"}");
    let record = fs::read_dir(d.path("config/contexts"))
        .unwrap()
        .filter_map(|e| Some(e.ok()?.path()))
        .find(|p| fs::read_to_string(p).is_ok_and(|s| s.contains("tasks.obi.json")))
        .unwrap();
    let whole = fs::read_to_string(&record).unwrap();
    let id = record.file_name().unwrap().to_str().unwrap().to_owned();
    let invalid = format!("{id} is not a valid context record");
    let remove = "ob context remove tasks.obi.json httpApi removes it";
    // Cut short after the source it was stored for, then beyond telling.
    let cut = whole.find("fixture-key").unwrap();
    for (bytes, known) in [
        (&whole[..cut], true),
        ("", false),
        ("{private", false),
        ("private", false),
    ] {
        fs::write(&record, bytes).unwrap();
        let only = d.run(&["context", "list", "tasks.obi.json", "httpApi"], "");
        assert_eq!(only.code, 0, "{}", only.err);
        assert!(only.out.starts_with("DOCUMENT") && only.out.lines().count() == 1);
        let all = d.run(&["context", "list"], "");
        assert_eq!(all.code, 0, "{}", all.err);
        assert!(all.out.lines().count() == 2 && all.out.contains("other.obi.json"));
        let named = "warning: cannot read the context stored for tasks.obi.json httpApi: ";
        let unnamed = "warning: cannot read a stored context record: ";
        assert!(
            all.err.starts_with(if known { named } else { unnamed })
                && all.err.contains(&format!("{invalid}; "))
                && all.err.lines().count() == 1,
            "{}",
            all.err
        );
        assert!(
            all.err.ends_with(&if known {
                format!("; {remove}\n")
            } else {
                format!("{id} removes it\n")
            }),
            "{}",
            all.err
        );
        assert!(only.err.starts_with(named) && only.err.ends_with(&format!("; {remove}\n")));
        // The JSON report holds the warning, which Dir::run checks.
        let json = d.run(&["context", "list", "-F", "json"], "");
        assert_eq!(json.code, 0);
        let call = d.invoke(&["listTasks"]);
        assert_eq!(call.code, 2, "{}", call.err);
        assert!(
            call.err.starts_with(
                "using binding listTasks.http\nerror: cannot read the context stored for \
                 tasks.obi.json httpApi: "
            ) && call.err.ends_with(&format!("{invalid}\nhint: {remove}\n")),
            "{}",
            call.err
        );
        for r in [&only, &all, &json, &call] {
            assert!(!r.err.contains("private") && !r.out.contains("fixture-key"));
        }
        // The other source's record is used as ever.
        assert!(d.stored("other.obi.json", "httpApi").is_some());
        // Storing replaces it; so does removing, then storing.
        set("tasks.obi.json", "{\"apiKey\":\"fixture-key\"}");
        check_replacement(&record, &whole);
        fs::write(&record, bytes).unwrap();
        d.run(&["context", "remove", "tasks.obi.json", "httpApi"], "")
            .exact(
                0,
                "",
                "removed the context stored for tasks.obi.json httpApi\n",
            );
        assert!(!record.exists());
        set("tasks.obi.json", "{\"apiKey\":\"fixture-key\"}");
    }
}

/// A record a newer ob wrote is named, with no advice to remove it, and no
/// command writes over it; the other sources' stay in use, and removing it
/// by name still does. One in a credential store this ob does not know
/// cannot be removed either, since its secret would stay behind.
#[test]
fn a_record_a_newer_ob_wrote_is_left_alone() {
    let d = Dir::new();
    fs::write(d.path("other.obi.json"), d.sample()).unwrap();
    d.run(
        &["context", "set", "other.obi.json", "httpApi", "-"],
        r#"{"apiKey":"other-key"}"#,
    )
    .exact(0, "", "stored context for other.obi.json httpApi\n");
    d.store();
    let record = fs::read_dir(d.path("config").join("contexts"))
        .unwrap()
        .filter_map(|e| Some(e.ok()?.path()))
        .find(|p| fs::read_to_string(p).is_ok_and(|s| s.contains("tasks.obi.json")))
        .unwrap();
    let shown = record.to_str().unwrap();
    let mut newer: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&record).unwrap()).unwrap();
    assert_eq!(newer["version"], 1);
    newer["version"] = 2.into();
    // Read as this ob's own, it would be used, and lose this member.
    newer["owner"] = "added-later".into();
    let mut lacking = newer.clone();
    lacking.as_object_mut().unwrap().remove("context");
    let hint = "use the ob that wrote it, or update this one";
    for (bytes, known, removable) in [
        (newer.to_string(), true, true),
        (lacking.to_string(), true, true),
        (r#"{"version":2,"subject":"x"}"#.into(), false, true),
        ("ob:another-store:1\n".into(), false, false),
    ] {
        fs::write(&record, &bytes).unwrap();
        let cause = if removable {
            format!("{shown} was written by a newer ob")
        } else {
            format!("{shown} marks a record in a credential store this ob does not know")
        };
        let named = format!("cannot read the context stored for tasks.obi.json httpApi: {cause}");
        let one = d.run(&["context", "list", "tasks.obi.json", "httpApi"], "");
        assert_eq!((one.code, one.out.lines().count()), (0, 1), "{}", one.out);
        assert_eq!(one.err, format!("warning: {named}; {hint}\n"));
        for format in [&[][..], &["-F", "json"]] {
            let all = d.run(&[&["context", "list"], format].concat(), "");
            assert_eq!(all.code, 0, "{}", all.err);
            assert!(all.out.contains("other.obi.json"), "{}", all.out);
            let named = if known {
                named.clone()
            } else {
                format!("cannot read a stored context record: {cause}")
            };
            assert_eq!(all.err, format!("warning: {named}; {hint}\n"));
        }
        d.invoke(&["listTasks"]).exact(
            2,
            "",
            &format!("using binding listTasks.http\nerror: {named}\nhint: {hint}\n"),
        );
        let refused = format!("error: {named}\nhint: {hint}\n");
        let set = ["context", "set", "tasks.obi.json", "httpApi", "-"];
        d.run(&set, r#"{"apiKey":"new-key"}"#)
            .exact(2, "", &refused);
        assert_eq!(fs::read_to_string(&record).unwrap(), bytes);
        d.run(
            &[&set[..], &["--dry-run"]].concat(),
            r#"{"apiKey":"new-key"}"#,
        )
        .exact(2, "", &format!("context profile default\n{refused}"));
        assert_eq!(fs::read_to_string(&record).unwrap(), bytes);
        d.run(&["invoke", "other.obi.json", "listTasks"], "").exact(
            0,
            LIST,
            "using binding listTasks.http\n",
        );
        let removed = d.run(&["context", "remove", "tasks.obi.json", "httpApi"], "");
        if removable {
            removed.exact(
                0,
                "",
                "removed the context stored for tasks.obi.json httpApi\n",
            );
            assert!(!record.exists());
            d.store();
        } else {
            removed.exact(2, "", &refused);
            assert_eq!(fs::read_to_string(&record).unwrap(), bytes);
        }
    }
}

/// A record that other users could have written, or that is no file, is one
/// ob cannot read like any other (STYLE S4; R14 I1, C-P9): it is named and
/// removed, or replaced, unread, and the other sources' stay in use.
#[cfg(unix)]
#[test]
fn a_record_open_to_others_or_that_is_no_file_stops_nothing_else() {
    use std::os::unix::fs::PermissionsExt;
    let d = Dir::new();
    fs::write(d.path("other.obi.json"), d.sample()).unwrap();
    let set = |doc: &str, value: &str| {
        let r = d.run(&["context", "set", doc, "httpApi", "-"], value);
        r.exact(0, "", &format!("stored context for {doc} httpApi\n"));
    };
    set("other.obi.json", "{\"b\":1}");
    set("tasks.obi.json", "{\"apiKey\":\"fixture-key\"}");
    let record = fs::read_dir(d.path("config/contexts"))
        .unwrap()
        .filter_map(|e| Some(e.ok()?.path()))
        .find(|p| fs::read_to_string(p).is_ok_and(|s| s.contains("tasks.obi.json")))
        .unwrap();
    let whole = fs::read_to_string(&record).unwrap();
    let shown = record.to_str().unwrap();
    let elsewhere = d.path("elsewhere");
    fs::write(&elsewhere, &whole).unwrap();
    let remove = "ob context remove tasks.obi.json httpApi removes it";
    let clear = || match fs::symlink_metadata(&record) {
        Ok(meta) if meta.is_dir() => fs::remove_dir_all(&record).unwrap(),
        Ok(_) => fs::remove_file(&record).unwrap(),
        Err(_) => (),
    };
    let open = |mode| {
        fs::write(&record, &whole).unwrap();
        fs::set_permissions(&record, fs::Permissions::from_mode(mode)).unwrap();
    };
    let spoils: [(&str, &str, &dyn Fn()); 6] = [
        // Its members say whose it is, as its name confirms.
        ("is open to other users", "open", &|| open(0o644)),
        ("is open to other users", "open", &|| open(0o660)),
        // A link is not followed, not even to say whose it is.
        ("is not a regular file", "", &|| {
            std::os::unix::fs::symlink(&elsewhere, &record).unwrap();
        }),
        // A pipe is not waited for.
        ("is not a regular file", "", &|| {
            let made = Command::new("mkfifo").arg(&record).status().unwrap();
            assert!(made.success());
        }),
        ("is not a regular file", "directory", &|| {
            fs::create_dir(&record).unwrap();
            fs::write(record.join("kept"), "").unwrap();
        }),
        // A store of plain files never uses the system's.
        (
            "marks a record in the system credential store, which ob does not use under OB_CONFIG_DIR",
            "",
            &|| {
                let marker = if cfg!(target_os = "macos") {
                    "ob:macos-keychain:1\n"
                } else {
                    "ob:secret-service:1\n"
                };
                fs::write(&record, marker).unwrap();
                fs::set_permissions(&record, fs::Permissions::from_mode(0o600)).unwrap();
            },
        ),
    ];
    for (what, how, spoil) in spoils {
        let directory = how == "directory";
        clear();
        spoil();
        let cause = format!("{shown} {what}");
        // A record opened to others is closed again; any other is removed.
        let remedy = if directory {
            format!("rm -r {shown} removes it")
        } else if how == "open" {
            format!("chmod 600 {shown}")
        } else {
            remove.to_owned()
        };
        let named = format!("cannot read the context stored for tasks.obi.json httpApi: {cause}");
        // Every listing lists the rest, and one of another document says
        // nothing of a record that says whose it is.
        for json in [false, true] {
            let format = if json { &["-F", "json"][..] } else { &[] };
            let only = [&["context", "list", "tasks.obi.json", "httpApi"], format].concat();
            let only = d.run(&only, "");
            assert_eq!(only.code, 0, "{}", only.err);
            assert_eq!(only.err, format!("warning: {named}; {remedy}\n"));
            let all = d.run(&[&["context", "list"], format].concat(), "");
            assert_eq!(all.code, 0, "{}", all.err);
            assert!(all.out.contains("other.obi.json"), "{}", all.out);
            if how == "open" {
                assert_eq!(all.err, only.err);
            } else {
                let rm = if directory { "rm -r" } else { "rm" };
                assert_eq!(
                    all.err,
                    format!(
                        "warning: cannot read a stored context record: {cause}; {rm} {shown} removes it\n"
                    )
                );
            }
            let other = [&["context", "list", "other.obi.json"], format].concat();
            let other = d.run(&other, "");
            assert_eq!(other.code, 0, "{}", other.err);
            assert_eq!(other.err.is_empty(), how == "open", "{}", other.err);
            for r in [&only, &all, &other] {
                assert!(!r.err.contains("fixture-key") && !r.out.contains("apiKey"));
            }
        }
        let call = d.invoke(&["listTasks"]);
        call.exact(
            2,
            "",
            &format!("using binding listTasks.http\nerror: {named}\nhint: {remedy}\n"),
        );
        // The other source's record is used, changed and removed as ever.
        let other = ["context", "set", "other.obi.json", "httpApi", "-"];
        d.run(&other, "{\"b\":2}").exact(
            0,
            "",
            "stored context for other.obi.json httpApi; replaced 1 member: b\n",
        );
        assert!(d.stored("other.obi.json", "httpApi").is_some());
        d.run(&["context", "remove", "other.obi.json", "httpApi"], "")
            .exact(
                0,
                "",
                "removed the context stored for other.obi.json httpApi\n",
            );
        let store = ["context", "set", "tasks.obi.json", "httpApi", "-"];
        let removal = ["context", "remove", "tasks.obi.json", "httpApi"];
        if directory {
            // ob writes none there, and empties none.
            for args in [&store[..], &removal[..]] {
                d.run(args, "{\"apiKey\":\"fixture-key\"}").exact(
                    2,
                    "",
                    &format!("error: {named}\nhint: {remedy}\n"),
                );
            }
            assert!(record.join("kept").exists());
        } else {
            d.run(&store, "{\"apiKey\":\"fixture-key\"}").exact(
                0,
                "",
                "stored context for tasks.obi.json httpApi\n",
            );
            let meta = fs::symlink_metadata(&record).unwrap();
            assert!(meta.is_file() && meta.permissions().mode() & 0o777 == 0o600);
            check_replacement(&record, &whole);
            d.invoke(&["listTasks"])
                .exact(0, LIST, "using binding listTasks.http\n");
            clear();
            spoil();
            d.run(&removal, "").exact(
                0,
                "",
                "removed the context stored for tasks.obi.json httpApi\n",
            );
            assert!(fs::symlink_metadata(&record).is_err());
        }
        set("other.obi.json", "{\"b\":1}");
    }
    assert_eq!(fs::read_to_string(&elsewhere).unwrap(), whole);
}

#[test]
fn concurrent_context_replacements_stay_whole() {
    let d = Dir::new();
    let set = ["context", "set", "tasks.obi.json", "httpApi", "-"];
    let children: Vec<_> = (0..5)
        .map(|i| {
            let mut child = d.command(&set).spawn().unwrap();
            write!(
                child.stdin.take().unwrap(),
                "{{\"first\":{i},\"second\":{i}}}"
            )
            .unwrap();
            child
        })
        .collect();
    for child in children {
        let out = child.wait_with_output().unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let stored = d.stored_json("tasks.obi.json", "httpApi");
    assert_eq!(stored["first"], stored["second"]);
    assert!((0..5).contains(&stored["first"].as_i64().unwrap()));
}

#[test]
fn service_documents_share_the_version_conformance_and_source_boundaries() {
    let d = Dir::new();
    let deep = format!(
        r#"{{"openbindings":"0.2.0","extra":{}0{}}}"#,
        "[".repeat(10_001),
        "]".repeat(10_001)
    );
    for (doc, code) in [
        (
            r#"{"openbindings":"0.2.0","operations":false}"#,
            "ERR_DOCUMENT_NON_CONFORMANT",
        ),
        (
            r#"{"openbindings":"0.2.0-rc.1","other":1,"other":2}"#,
            "ERR_UNSUPPORTED_VERSION",
        ),
        (&deep, "ERR_DOCUMENT_UNDETERMINED"),
    ] {
        fs::write(d.path("example"), doc).unwrap();
        let r = d.run(&["invoke", "example", "missing", "--frames"], "");
        assert_eq!(r.code, 3, "{}", r.err);
        assert_eq!(
            r.out,
            format!("{{\"kind\":\"error\",\"error\":{{\"code\":\"{code}\"}}}}\n")
        );
    }
    let url = "https://api.example.com";
    let direct = "https://api.example.com/.well-known/openbindings";
    d.run(
        &["context", "set", url, "httpApi", "-"],
        r#"{"apiKey":"private"}"#,
    )
    .exact(
        0,
        "",
        "stored context for https://api.example.com httpApi\nthis sign-in counts for https://api.example.com as it is now\n",
    );
    d.run(&["invoke", url, "listTasks"], "")
        .exact(0, LIST, "using binding listTasks.http\n");
    let distinct = d.run(&["invoke", direct, "listTasks", "--preflight"], "");
    assert_eq!(distinct.code, 3);
    assert!(distinct.out.contains(CHALLENGE.trim_end()));
    let one = d.run(&["context", "list", url, "httpApi", "-F", "json"], "");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&one.out).unwrap()["contexts"][0]["document"],
        url
    );
    for (site, status) in [
        ("https://www.example.com", 1),
        ("https://test.example/missing", 2),
        ("https://partners.example.com", 2),
    ] {
        assert_eq!(d.run(&["invoke", site, "listTasks"], "").code, status);
    }
    let typo = d.invoke(&["listTaks"]);
    assert_eq!(typo.code, 2);
    assert!(typo.err.contains("did you mean listTasks"));
}

/// e2e5 consumer F8: every failure ob invoke reports with a code ends its
/// error line with it and, under --frames, prints the error frame that
/// carries it (ob invoke --help, Errors): a document ob cannot read and an
/// origin that publishes no OBI as well as a refused document and an
/// unknown binding. A failure with no portable code uses ob's own code.
#[test]
fn every_coded_invoke_failure_prints_its_error_frame() {
    let d = Dir::new();
    fs::create_dir(d.path("folder")).unwrap();
    let hang = [
        "https://test.example/hang",
        "listTasks",
        "--timeout",
        "50ms",
    ];
    for (args, stdin, status, line, code) in [
        (
            &["missing.obi.json", "listTasks"][..],
            "",
            2,
            "missing.obi.json does not exist",
            "ERR_DOCUMENT_UNREADABLE",
        ),
        (
            &["folder", "listTasks"],
            "",
            2,
            "cannot read folder: it is a directory",
            "ERR_DOCUMENT_UNREADABLE",
        ),
        (
            &["https://test.example/missing", "listTasks"],
            "",
            2,
            "https://test.example/missing does not exist",
            "ERR_DOCUMENT_UNREADABLE",
        ),
        (
            &hang,
            "",
            2,
            "cannot read https://test.example/hang: the --timeout deadline passed while ob was reading it; the call was not sent",
            "ERR_DOCUMENT_UNREADABLE",
        ),
        (
            &["https://www.example.com", "listTasks"],
            "",
            1,
            "no OBI is published at https://www.example.com: its well-known path https://www.example.com/.well-known/openbindings answered 404 Not Found, so the call was not sent",
            "ERR_NO_OBI_PUBLISHED",
        ),
        (
            &["-", "listTasks"],
            "not JSON",
            3,
            "<stdin> is non-conformant (OBI-01), so the call was not sent",
            "ERR_DOCUMENT_NON_CONFORMANT",
        ),
        (
            &["tasks.obi.json", "listTasks", "--binding", "zzz"],
            "",
            2,
            "listTasks has no binding named \"zzz\"",
            "ERR_BINDING_NOT_FOUND",
        ),
    ] {
        for frames in [false, true] {
            let mut argv = vec!["invoke"];
            argv.extend(args);
            if frames {
                argv.push("--frames");
            }
            let r = d.run(&argv, stdin);
            assert_eq!(r.code, status, "{argv:?}: {}", r.err);
            assert_eq!(
                r.err.lines().next(),
                Some(format!("error: {line} ({code})").as_str()),
                "{argv:?}"
            );
            let frame = format!("{{\"kind\":\"error\",\"error\":{{\"code\":\"{code}\"}}}}\n");
            assert_eq!(r.out, if frames { frame.as_str() } else { "" }, "{argv:?}");
        }
    }
    let unreadable = d.invoke(&["listTasks", "--input", "{", "--frames"]);
    assert_eq!(unreadable.code, 2);
    assert_eq!(
        unreadable.out,
        "{\"kind\":\"error\",\"binding\":\"listTasks.http\",\"error\":{\"code\":\"ERR_INPUT_UNREADABLE\"}}\n"
    );
    assert!(unreadable.err.starts_with("error: --input is not JSON"));
}

#[test]
fn operation_references_do_not_block_calls_and_contained_cycles_terminate() {
    let d = Dir::new();
    let doc = r##"{
        "openbindings":"0.2.0",
        "operations":{"echo":{"input":{"$ref":"#/schemas/Node"}},"other":{"input":{"$ref":"https://absent.example/unrelated"}}},
        "schemas":{"Node":{"type":"object","properties":{"child":{"$ref":"#/schemas/Node"},"id":{"$ref":"https://contained.example/id"}}},"Id":{"$id":"https://contained.example/id","type":"integer"}},
        "sources":{"s":{"kind":"fixture.echo"}},"bindings":{"b":{"source":"s","operation":"echo"}}
    }"##;
    fs::write(d.path("echo"), doc).unwrap();
    d.run(
        &["invoke", "echo", "echo", "--input", r#"{"child":{"id":5}}"#],
        "",
    )
    .exact(0, "{\"child\":{\"id\":5}}\n", "using binding b\n");
    let missing = doc.replace(
        "\"type\":\"integer\"",
        r#""$ref":"https://absent.example/related#entry""#,
    );
    fs::write(d.path("echo"), missing).unwrap();
    d.run(
        &["invoke", "echo", "echo", "--input", r#"{"child":{"id":5}}"#],
        "",
    )
    .exact(0, "{\"child\":{\"id\":5}}\n", "using binding b\n");
}

#[test]
fn a_schema_without_a_verdict_does_not_affect_delivery() {
    let d = Dir::new();
    let args = ["invoke", "echo", "echo"];
    {
        let schema = r#""input":{"type":"string","pattern":"\\p{Foo}"}"#;
        d.echo("echo", "fixture.echo", schema);
        let inline = d.run(&[&args[..], &["--input", r#""b""#]].concat(), "");
        inline.exact(0, "\"b\"\n", "using binding b\n");
        let streamed = d.run(
            &[&args[..], &["--input", "-", "--frames"]].concat(),
            r#""b""#,
        );
        assert_eq!(streamed.code, 0);
        assert_eq!(streamed.err, "using binding b\n");
        d.run(&args, "").exact(0, "", "using binding b\n");
    }
    d.echo(
        "echo",
        "fixture.echo",
        r#""input":{"type":["integer","string"],"pattern":"\\p{Foo}"}"#,
    );
    let later = d.run(
        &[&args[..], &["--input", "-", "--frames"]].concat(),
        r#"1 "b""#,
    );
    assert_eq!(later.code, 0, "{}", later.err);
    assert_eq!(later.err, "using binding b\n");
    assert!(later.out.contains(r#"{"kind":"output","value":"b"}"#));
    d.echo("echo", "fixture.echo", "");
    d.run(
        &[&args[..], &["--input", "-1", "--input", "-2.500e+3"]].concat(),
        "",
    )
    .exact(0, "-1\n-2.500e+3\n", "using binding b\n");
    let exact = r#"[9007199254740993123456789,1.23000e+34,"\ud800","\n"]"#;
    d.run(&[&args[..], &["--input", "-"]].concat(), exact)
        .exact(0, &format!("{exact}\n"), "using binding b\n");
    d.echo("cancelled", kinds::REPORTING_KIND, "");
    let cancelled = d.run(&args, "");
    assert_eq!(cancelled.code, 2);
    assert!(cancelled.err.contains("the call was not sent"));
    d.echo("preflight-cancelled", "fixture.echo", "");
    assert_eq!(d.run(&[&args[..], &["--preflight"]].concat(), "").code, 4);
}

#[test]
fn challenge_answers_for_delegates_are_used_on_one_attempt_only() {
    let d = Dir::new();
    d.echo("late-challenge", "fixture.delegate", "");
    d.run(
        &["context", "set", "echo", "s", "-"],
        r#"{"apiKey":"stored-fixture"}"#,
    )
    .exact(0, "", "stored context for echo s\n");
    fs::write(d.path("one-call"), r#"{"apiKey":"one-call-fixture"}"#).unwrap();
    let run = terminal(
        &d,
        &[
            "invoke",
            "echo",
            "echo",
            "--context",
            "@one-call",
            "--input",
            "1",
        ],
        &[("> ", "2"), ("not echoed):", "delegate-fixture")],
    );
    assert_eq!(run.code, 0, "{}", run.err);
    assert_eq!(run.out, "1\n");
    // The delegate's words are its own, and the answer goes to it once.
    assert!(
        run.err.contains(
            "\nb needs more context; provider d_91c2 says: The Tasks API needs an access token or an API key.\n  what you enter for source s goes to provider d_91c2, for this attempt only\n  1) Access token   2) API key\n> 2\n  provider d_91c2 says of apiKey: Create one under Settings, API keys, at https://app.example.com/settings.\n  API key (apiKey; not echoed):\n"
        ),
        "{}",
        run.err
    );
    for hidden in [
        "Store this",
        "stored-fixture",
        "one-call-fixture",
        "delegate-fixture",
    ] {
        assert!(!run.err.contains(hidden));
    }
    let later = d.run(&["invoke", "echo", "echo", "--frames"], "");
    assert_eq!(later.code, 3);
    assert!(later.out.contains("CONTEXT_REQUIRED"));
    assert!(later.err.contains("provider d_91c2"));
    let stored = d.stored("echo", "s").unwrap();
    assert!(stored.contains("stored-fixture"));
    assert!(!stored.contains("delegate-fixture"));
}

/// A delegate gets the answer that a person gave, and can say it again in what is no answer
/// of its. ob does not show it there, in a preflight or in a call.
#[test]
fn an_answer_that_a_delegate_repeats_is_not_shown_in_what_ob_says() {
    let d = Dir::new();
    d.echo("echo", "test.remote@1", "");
    let member = r#"at /<masked>: additionalProperties: member "<masked>" is not allowed"#;
    let [looks, calls] = [["--preflight", "-Ftext"], ["--input", "1"]];
    for (way, more, said) in [
        (
            "repeats",
            looks,
            "could not answer preflight: nobody has bearer%20<masked>",
        ),
        // The two names are the same one then, and nothing is lost.
        ("repeats-in-names", looks, r#"{"<masked>":1,"<masked>":2}"#),
        (
            "repeats-in-names",
            ["--preflight", "-Fjson"],
            r#"{\"<masked>\":1,\"<masked>\":2}"#,
        ),
        ("unfit", looks, member),
        (
            "call-ends",
            calls,
            "call failed: nobody has bearer%20<masked>",
        ),
        ("call-unfit", calls, member),
    ] {
        let run = terminal_in(
            &d,
            0.0,
            &[&["invoke", "echo", "echo"], &more[..]].concat(),
            &serde_json::json!([["not echoed):", "made-up-answer"]]),
            &[("OB_SERVICE_FIXTURE_CARRIER", way)],
        );
        assert_ne!(run.code, 0, "{way}: {}", run.err);
        assert!(run.err.contains(said), "{way}: {}", run.err);
        for form in ["made-up-answer", "made%2Dup%2Danswer"] {
            assert!(!run.err.contains(form), "{way}: {}", run.err);
            assert!(!run.out.contains(form), "{way}: {}", run.out);
        }
    }
}

/// --no-input asks nothing, even at a terminal: what a question would have
/// supplied, context or the confirmation of a call that executes, is
/// refused as where standard input is not a terminal, and --yes still
/// confirms (choice 79). Without it, the same call waits for an answer.
#[test]
fn no_input_asks_nothing_at_a_terminal() {
    let d = Dir::new();
    let call = ["invoke", "tasks.obi.json", "listTasks", "--no-input"];
    let unasked = d.invoke(&["listTasks"]);
    assert_eq!(unasked.code, 3);
    let refused = terminal(&d, &call, &[]);
    // The hint keeps --no-input, so pasting it asks nothing either.
    let kept = unasked.err.replace("--preflight", "--no-input --preflight");
    assert_eq!((refused.code, refused.err), (3, kept));
    let preflight = terminal(&d, &[&call[..], &["--preflight"]].concat(), &[]);
    assert_eq!(preflight.code, 3);
    assert!(!preflight.err.contains("> "), "{}", preflight.err);
    d.echo("echo", "fixture.exec", "");
    for arg in ["--no-input", "--yes"] {
        let denied = terminal(&d, &["invoke", ECHO_URL, "echo", "--input", "1", arg], &[]);
        assert_eq!(denied.code, 3, "{}", denied.err);
        assert!(denied.err.contains("from an address ob starts no program"));
        assert!(!denied.err.contains("Run it?"));
    }
}

#[test]
fn a_terminal_can_run_a_saved_file_without_a_prompt() {
    let d = Dir::new();
    d.echo("echo", "fixture.exec", "");
    for local in ["echo".to_owned(), d.saved("bought")] {
        let args = ["invoke", &local, "echo", "--input", "1"];
        terminal(&d, &args, &[]).exact(0, "1\n", "using binding b\n");
        d.run(&args, "").exact(0, "1\n", "using binding b\n");
    }
}

#[test]
fn a_deadline_can_cancel_waiting_for_a_busy_context_store() {
    let d = Dir::new();
    d.store();
    let lock = fs::File::options()
        .read(true)
        .write(true)
        .open(d.path("config/contexts/.lock"))
        .unwrap();
    lock.lock().unwrap();
    // Release the fixture lock independently so a regression cannot hang the test.
    let (done, wait) = std::sync::mpsc::channel();
    let holder = std::thread::spawn(move || {
        let _ = wait.recv_timeout(std::time::Duration::from_secs(10));
        drop(lock);
    });
    // Long enough to pass while ob waits for the store, not while it still
    // reads the document on a slow runner; short of the lock's release.
    let r = d.invoke(&["listTasks", "--timeout", "2s", "--frames"]);
    let _ = done.send(());
    holder.join().unwrap();
    assert_eq!(r.code, 2, "{}", r.err);
    assert_eq!(
        r.err
            .lines()
            .filter(|line| *line == "waiting for the context store lock")
            .count(),
        1
    );
    assert!(
        r.err.contains("the call was not sent (ERR_CONTEXT_LOCKED)"),
        "{}",
        r.err
    );
    assert!(r.err.contains(
        "the context store is busy. Run again when it is free, or give --timeout a longer deadline"
    ));
    let frame: serde_json::Value = serde_json::from_str(&r.out).unwrap();
    assert_eq!(frame["kind"], "error");
    assert_eq!(frame["error"]["code"], "ERR_CONTEXT_LOCKED");
}

#[test]
fn j18_invocation_succeeds_after_the_referenced_schema_was_embedded() {
    let d = Dir::with_kind(task_fixture::RECORDED_KIND);
    let mut doc: serde_json::Value = serde_json::from_str(d.sample()).unwrap();
    let id = "https://schemas.example.com/common/date.json";
    doc["schemas"]["Task"]["properties"]["dueDate"] = serde_json::json!({"$ref":id});
    doc["schemas"]["date"] = serde_json::json!({"$schema":"https://json-schema.org/draft/2020-12/schema","$id":id,"type":"string","format":"date"});
    fs::write(d.path("tasks.obi.json"), serde_json::to_vec(&doc).unwrap()).unwrap();
    let r = terminal(
        &d,
        &["invoke", "tasks.obi.json", "listTasks"],
        &[
            ("> ", "2"),
            ("not echoed):", "fixture-private"),
            ("[Y/n] ", "y"),
        ],
    );
    r.exact(0,LIST,"using binding listTasks.http\nlistTasks.http needs more context; example.openapi@1 says: The Tasks API needs an access token or an API key.\n  1) Access token   2) API key\n> 2\n  example.openapi@1 says of apiKey: Create one under Settings, API keys, at https://app.example.com/settings.\n  API key (apiKey; not echoed):\nStore this for httpApi in config/contexts once used? [Y/n] y\nstored context for tasks.obi.json httpApi\n");
}

#[test]
fn pasted_stored_and_one_call_context_both_disable_terminal_echo() {
    let d = Dir::new();
    let secret = r#"{"apiKey":"never-echo-this-fixture"}"#;
    let stored = terminal(
        &d,
        &["context", "set", "tasks.obi.json", "httpApi", "-"],
        &[("<paste until EOF>", secret)],
    );
    // A wait for what a person types says what it reads (choice 77).
    let end = programs::END;
    let reading =
        format!("reading the context object from the terminal, not echoed; end with {end}\n");
    let stored_line = "stored context for tasks.obi.json httpApi\n";
    // The question ends its row, so what follows begins a row of its own. A console
    // of Windows from version 1.19 on goes to the next one at Enter all the same,
    // and an older one does not. Elsewhere ob does it.
    let row = match cfg!(windows) && !stored.err.contains(&format!("{reading}\n")) {
        true => "",
        false => "\n",
    };
    stored.exact(0, "", &format!("{reading}{row}{stored_line}"));
    d.invoke(&["listTasks"])
        .exact(0, LIST, "using binding listTasks.http\n");
    let one = terminal(
        &d,
        &["invoke", "tasks.obi.json", "listTasks", "--context", "-"],
        &[("<paste until EOF>", secret)],
    );
    one.exact(
        0,
        LIST,
        &format!("using binding listTasks.http\n{reading}{row}"),
    );
    // Input values are echoed as they are typed; piped ones print no line.
    d.echo("echo", "fixture.echo", "");
    let args = ["invoke", "echo", "echo", "--input", "-"];
    let said = format!("reading input values from the terminal; end with {end}\n");
    let typed = terminal(&d, &args, &[(end, "1"), ("using binding b", "<Ctrl-D>")]);
    assert_eq!(
        (typed.code, typed.out.as_str()),
        (0, "1\n"),
        "{}",
        typed.err
    );
    assert!(typed.err.starts_with(&said), "{}", typed.err);
    assert_eq!(typed.err.matches("reading ").count(), 1, "{}", typed.err);
    d.run(&args, "1").exact(0, "1\n", "using binding b\n");
    d.run(&["context", "set", "echo", "s", "-"], "{}")
        .exact(0, "", "stored context for echo s\n");
}

// The same document and the same source entry find their stored context
// however the path, URL or the data's whitespace and escapes are spelled:
// the record names the entry by a digest of its value, not of its text.
#[test]
fn stored_context_survives_equivalent_spellings_of_the_same_entry() {
    let d = Dir::new();
    d.store();
    let parent = d
        .dir
        .path()
        .file_name()
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    let dotted = format!("../{parent}/./tasks.obi.json");
    let r = d.run(&["context", "list", &dotted, "httpApi"], "");
    assert_eq!(r.code, 0, "same file through ..: {}", r.err);
    assert!(r.out.contains("tasks.obi.json   httpApi"), "{}", r.out);
    // ob fmt-style whitespace inside the source's data, and escapes that
    // spell the same string, change no value.
    let text = fs::read_to_string(d.path("tasks.obi.json")).unwrap();
    for spelling in [
        "{\"origin\":\"https://api.example.com/openapi.json\"}",
        "{\"origin\":\"https:\\/\\/api.example.com\\/openapi.\\u006Ason\"}",
    ] {
        let respelled = text.replace(
            "{ \"origin\": \"https://api.example.com/openapi.json\" }",
            spelling,
        );
        assert_ne!(text, respelled);
        fs::write(d.path("tasks.obi.json"), respelled).unwrap();
        d.invoke(&["listTasks"])
            .exact(0, LIST, "using binding listTasks.http\n");
        let r = d.run(&["context", "list", "tasks.obi.json", "httpApi"], "");
        assert!(
            r.out.ends_with("   no      apiKey\n"),
            "{spelling}: {}",
            r.out
        );
    }
}
#[test]
fn stored_context_for_an_origin_matches_every_spelling_of_it() {
    let d = Dir::new();
    d.run(
        &["context", "set", "https://api.example.com", "httpApi", "-"],
        r#"{"apiKey":"fixture-key"}"#,
    )
    .exact(
        0,
        "",
        "stored context for https://api.example.com httpApi\nthis sign-in counts for https://api.example.com as it is now\n",
    );
    for url in [
        "https://api.example.com/",
        "HTTPS://API.Example.COM",
        "https://api.example.com:443",
    ] {
        let r = d.run(&["invoke", url, "listTasks"], "");
        assert_eq!(r.code, 0, "R1 reads {url} as the same origin: {}", r.err);
    }
}
#[test]
fn context_stored_for_an_earlier_entry_says_why_it_is_not_used() {
    let d = Dir::new();
    d.store();
    let text = fs::read_to_string(d.path("tasks.obi.json")).unwrap();
    fs::write(
        d.path("tasks.obi.json"),
        text.replace(
            "https://api.example.com/openapi.json",
            "https://api.example.com/v2/openapi.json",
        ),
    )
    .unwrap();
    // Why the stored context was not used is a reason under the error, not
    // a next step (consumer C5, STYLE S2).
    let unused = "  the context stored for httpApi was acquired when httpApi had a different kind or data, so this call does not use it\n";
    d.invoke(&["listTasks"]).exact(
        3,
        "",
        &format!("using binding listTasks.http\nerror: listTasks.http needs more context for httpApi: The Tasks API needs an access token or an API key. (CONTEXT_REQUIRED)\n{unused}hint: ob invoke tasks.obi.json listTasks --preflight prints what to supply; ob context set tasks.obi.json httpApi - stores it\n"),
    );
    let preflight = d.invoke(&["listTasks", "--preflight"]);
    assert_eq!(preflight.code, 3);
    assert_eq!(
        preflight.err,
        format!(
            "error: listTasks.http needs more context for httpApi: The Tasks API needs an access token or an API key. (CONTEXT_REQUIRED)\n{unused}hint: supply it with ob context set tasks.obi.json httpApi - (an object the schema above describes), or for one call with --context @FILE\n"
        )
    );
    // One record, listed as list lists it: marked stale, since no call
    // uses it, with the command that removes it (consumer F4, C9; choice
    // 71). Its value stays masked.
    let stale = "hint: ob context remove tasks.obi.json httpApi removes stale context, which no call uses\n";
    d.run(&["context", "list", "tasks.obi.json", "httpApi"], "")
        .exact(
            0,
            "DOCUMENT         SOURCE    STALE   MEMBERS\ntasks.obi.json   httpApi   yes     apiKey\n",
            stale,
        );
    let one = d.run(
        &["context", "list", "tasks.obi.json", "httpApi", "-F", "json"],
        "",
    );
    assert_eq!((one.code, one.err.as_str()), (0, stale));
    let report: serde_json::Value = serde_json::from_str(&one.out).unwrap();
    assert_eq!(
        (
            &report["contexts"][0]["context"],
            &report["contexts"][0]["stale"]
        ),
        (
            &serde_json::json!({"apiKey": {"masked": true}}),
            &serde_json::json!(true)
        )
    );
    // A document that no longer has the source: the record is listed, and
    // the hint removes it.
    fs::write(d.path("gone.obi.json"), d.sample()).unwrap();
    d.run(
        &["context", "set", "gone.obi.json", "httpApi", "-"],
        r#"{"apiKey":"k"}"#,
    )
    .exact(0, "", "stored context for gone.obi.json httpApi\n");
    fs::write(
        d.path("gone.obi.json"),
        d.sample().replace("\"httpApi\"", "\"restApi\""),
    )
    .unwrap();
    d.run(&["context", "list", "gone.obi.json", "httpApi"], "").exact(
        0,
        "DOCUMENT        SOURCE    STALE   MEMBERS\ngone.obi.json   httpApi   yes     apiKey\n",
        "hint: ob context remove gone.obi.json httpApi removes stale context, which no call uses\n",
    );
    d.run(
        &["context", "set", "tasks.obi.json", "httpApi", "-"],
        r#"{"apiKey":"fixture-key"}"#,
    )
    .exact(
        0,
        "",
        concat!(
            "stored context for tasks.obi.json httpApi; replaced the context stored when httpApi had a different kind or data\n",
            "this sign-in counts for tasks.obi.json as it is now. These calls are not what they were for the one before:\n",
            "  \"acme.tasks.createTask\" and \"createTask\": the binding \"createTask.http\"; as before, it has target \"#/paths/~1tasks/post\"; its source is not what it was\n",
            "  \"acme.tasks.listTasks\" and \"listTasks\": the binding \"listTasks.http\"; as before, it has target \"#/paths/~1tasks/get\"; its source is not what it was\n",
            "  \"completeTask\": the binding \"completeTask.http\"; as before, it has target \"#/paths/~1tasks~1{id}~1complete/post\"; its source is not what it was\n",
        ),
    );
    d.invoke(&["listTasks"])
        .exact(0, LIST, "using binding listTasks.http\n");
}
#[test]
fn a_predicted_challenge_does_not_stop_a_call_without_a_terminal() {
    let d = Dir::new();
    // The binding's preflight predicts a challenge its live call never makes.
    d.echo("advisory-challenge", "fixture.echo", "");
    d.run(&["invoke", "echo", "echo", "--input", "1"], "")
        .exact(0, "1\n", "using binding b\n");
    d.run(&["invoke", "echo", "echo", "--input", "-", "--frames"], "2")
        .exact(
            0,
            "{\"kind\":\"output\",\"binding\":\"b\",\"value\":2}\n{\"kind\":\"complete\"}\n",
            "using binding b\n",
        );
    let preflight = d.run(&["invoke", "echo", "echo", "--preflight"], "");
    assert_eq!(preflight.code, 3);
    assert!(preflight.out.contains(CHALLENGE.trim_end()));
}
#[test]
fn only_a_write_only_value_is_typed_without_echo() {
    let d = Dir::new();
    d.echo("region", "fixture.echo", "");
    let r = terminal(
        &d,
        &["invoke", "echo", "echo"],
        &[("  region: ", "eu-west"), ("[Y/n] ", "n")],
    );
    r.exact(
        0,
        "\"eu-west\"\n",
        "using binding b\nb needs more context; fixture.echo says: Choose a region.\n  fixture.echo says of region: The region the call runs in.\n  region: eu-west\nStore this for s in config/contexts once used? [Y/n] n\nwarning: the answer for source s was not stored, so the next call needs it again\nhint: ob context set echo s - stores it\n",
    );
}
/// A prompt names a member as its schema does: by the member's title, or
/// the title of an object that has only that member, as the built-in kind's
/// challenge has, with the member's name beside it. The producer's word on
/// the value's form (no Bearer prefix) is shown before it, as the kind's.
#[test]
fn a_prompt_names_a_member_by_its_schema_title() {
    let d = Dir::new();
    d.echo("titled", "fixture.echo", "");
    terminal(
        &d,
        &["invoke", "echo", "echo"],
        &[("not echoed):", "private-fixture"), ("[Y/n] ", "n")],
    )
    .exact(
        0,
        "[\"bearerAuth\"]\n",
        "using binding b\nb needs more context; fixture.echo says: Sign in to the service.\n  Access token (bearerAuth; not echoed):\nStore this for s in config/contexts once used? [Y/n] n\nwarning: the answer for source s was not stored, so the next call needs it again\nhint: ob context set echo s - stores it\n",
    );
    d.echo("titled-members", "fixture.echo", "");
    terminal(
        &d,
        &["invoke", "echo", "echo"],
        &[
            ("not echoed):", "private-fixture"),
            ("  region: ", "eu"),
            ("[Y/n] ", "n"),
        ],
    )
    .exact(
        0,
        "[\"token\",\"region\"]\n",
        "using binding b\nb needs more context; fixture.echo says: Sign in to the service.\n  fixture.echo says of token: The token alone, without the Bearer prefix.\n  Personal token (token; not echoed):\n  region: eu\nStore this for s in config/contexts once used? [Y/n] n\nwarning: the answer for source s was not stored, so the next call needs it again\nhint: ob context set echo s - stores it\n",
    );
}
/// An answer that fails the schema its challenge gives it, here an empty or
/// short value under minLength reached through a reference, or a count that
/// is not JSON or under its minimum, is asked for again and never stored.
#[test]
fn an_answer_that_fails_the_challenges_schema_is_asked_again() {
    let d = Dir::new();
    d.echo("pin", "fixture.echo", "");
    let r = terminal(
        &d,
        &["invoke", "echo", "echo"],
        &[
            ("not echoed):", "12"),
            ("not echoed):", ""),
            ("not echoed):", "private-fixture-pin"),
            ("count: ", "x"),
            ("count: ", "0"),
            ("count: ", "2"),
            ("[Y/n] ", "y"),
        ],
    );
    r.exact(
        0,
        "2\n",
        "using binding b\nb needs more context; fixture.echo says: Unlock the device.\n  pin (not echoed):\n  pin fails the challenge's schema: the value is shorter than 4 characters; enter it again\n  pin (not echoed):\n  pin needs a value; enter it, or press Enter again to stop\n  pin (not echoed):\n  count: x\n  count takes a JSON value; enter it again\n  count: 0\n  count fails the challenge's schema: the value is less than 1; enter it again\n  count: 2\nStore this for s in config/contexts once used? [Y/n] y\nstored context for echo s\n",
    );
    assert_eq!(
        d.stored_json("echo", "s"),
        serde_json::json!({"pin": "private-fixture-pin", "count": 2})
    );
    // A schema with no properties: the whole object is asked for at once.
    let d = Dir::new();
    d.echo("whole", "fixture.echo", "");
    terminal(
        &d,
        &["invoke", "echo", "echo"],
        &[
            ("not echoed):", "{}"),
            ("not echoed):", "{\"private-fixture\""),
            ("not echoed):", r#"{"token":"private-fixture"}"#),
            ("[Y/n] ", "n"),
        ],
    )
    .exact(
        0,
        "1\n",
        "using binding b\nb needs more context; fixture.echo says: Give the settings.\n  context (JSON object; not echoed):\n  the context fails the challenge's schema: the value has fewer than 1 member; enter it again\n  context (JSON object; not echoed):\n  context is not JSON: expected a colon after the member name at byte 18; enter it again\n  context (JSON object; not echoed):\nStore this for s in config/contexts once used? [Y/n] n\nwarning: the answer for source s was not stored, so the next call needs it again\nhint: ob context set echo s - stores it\n",
    );
}
/// Storing at a prompt adds what was acquired to what is stored, saying which
/// members it added, kept or replaced and never their values; a record for
/// an earlier entry of the source is replaced whole. ob context set stores
/// the whole object it is given and says which members that added and
/// removed.
#[test]
fn context_stored_at_a_prompt_is_merged_and_says_what_it_kept() {
    let d = Dir::new();
    let reveal = |d: &Dir| d.stored_json("echo", "s");
    d.echo("region", "fixture.echo", "");
    d.run(
        &["context", "set", "echo", "s", "-"],
        r#"{"apiKey":"private-kept"}"#,
    )
    .exact(0, "", "stored context for echo s\n");
    let region = [("  region: ", "eu-west"), ("[Y/n] ", "y")];
    terminal(&d, &["invoke", "echo", "echo"], &region).exact(
        0,
        "\"eu-west\"\n",
        "using binding b\nb needs more context; fixture.echo says: Choose a region.\n  fixture.echo says of region: The region the call runs in.\n  region: eu-west\nStore this for s in config/contexts once used? [Y/n] y\nstored context for echo s; added 1 member: region; kept 1 member: apiKey\n",
    );
    assert_eq!(
        reveal(&d),
        serde_json::json!({"apiKey": "private-kept", "region": "eu-west"})
    );
    // consumer C5: ob context set reaching the same end state from the same
    // stored object says the same, computed against what was stored.
    let set = |value: &str| d.run(&["context", "set", "echo", "s", "-"], value);
    set(r#"{"apiKey":"private-kept"}"#).exact(
        0,
        "",
        "stored context for echo s; kept 1 member: apiKey; removed 1 member: region\n",
    );
    set(r#"{"apiKey":"private-kept","region":"eu-west"}"#).exact(
        0,
        "",
        "stored context for echo s; added 1 member: region; kept 1 member: apiKey\n",
    );
    // The stored pin is too short for the challenge's schema, so it is
    // asked for again and replaced; one that fits would be used unasked.
    d.echo("pin", "fixture.echo", "");
    d.run(
        &["context", "set", "echo", "s", "-"],
        r#"{"pin":"12","extra":"x"}"#,
    )
    .exact(
        0,
        "",
        "stored context for echo s; added 2 members: extra, pin; removed 2 members: apiKey, region\nthis sign-in counts for echo as it is now. These calls are not what they were for the one before:\n  \"echo\": the binding \"b\" has data \"pin\", and not \"region\"\n",
    );
    let r = terminal(
        &d,
        &["invoke", "echo", "echo"],
        &[
            ("not echoed):", "private-new"),
            ("count: ", "2"),
            ("[Y/n] ", "y"),
        ],
    );
    assert_eq!((r.code, r.out.as_str()), (0, "2\n"), "{}", r.err);
    assert!(
        r.err
            .ends_with("stored context for echo s; replaced 1 member: pin; added 1 member: count; kept 1 member: extra\n")
    );
    assert!(!r.err.contains("private"));
    assert_eq!(
        reveal(&d),
        serde_json::json!({"pin": "private-new", "extra": "x", "count": 2})
    );
    // The source's data changed: nothing stored for it before is kept.
    fs::write(
        d.path("echo"),
        fs::read_to_string(d.path("echo"))
            .unwrap()
            .replace(
                "\"kind\":\"fixture.echo\"",
                "\"kind\":\"fixture.echo\",\"data\":2",
            )
            .replace("\"pin\"", "\"region\""),
    )
    .unwrap();
    terminal(&d, &["invoke", "echo", "echo"], &region).exact(
        0,
        "\"eu-west\"\n",
        "using binding b\nb needs more context; fixture.echo says: Choose a region.\n  the context stored for s was acquired when s had a different kind or data, so this call does not use it\n  fixture.echo says of region: The region the call runs in.\n  region: eu-west\nStore this for s in config/contexts once used? [Y/n] y\nstored context for echo s; replaced the context stored when s had a different kind or data\n",
    );
    assert_eq!(reveal(&d), serde_json::json!({"region": "eu-west"}));
    terminal(&d, &["invoke", "echo", "echo"], &[]).exact(0, "\"eu-west\"\n", "using binding b\n");
}
/// The context reports are written by the report writer (STYLE S12): one
/// member per line, a masked value or an array of scalars on one line, every
/// name and token as spelled; the text table's columns hold whole cells.
#[test]
fn context_reports_use_the_report_layout() {
    let d = Dir::new();
    let long = "a-directory-name-long-enough-to-push-a-document-path-past-eighty-characters";
    fs::create_dir(d.path(long)).unwrap();
    let doc = format!("{long}/tasks.obi.json");
    fs::write(d.path(&doc), d.sample()).unwrap();
    fs::write(
        d.path("context.json"),
        "{\"secr\\u0065t\": 900719925474099312345,\n \"scopes\": [\"a\",  \"b\"], \"nested\": {\"items\": [{\"x\": 1.50}], \"empty\": {}}}",
    )
    .unwrap();
    d.run(&["context", "set", &doc, "httpApi", "@context.json"], "")
        .exact(0, "", &format!("stored context for {doc} httpApi\n"));
    // Stored as given, every token kept.
    assert_eq!(
        d.stored(&doc, "httpApi").unwrap(),
        fs::read_to_string(d.path("context.json")).unwrap()
    );
    // The document as ob names it, its own separators throughout, and as a
    // JSON string spells it.
    let absolute = d.path(long).join("tasks.obi.json");
    let path = absolute.to_str().unwrap();
    let document = serde_json::to_string(path).unwrap();
    d.run(&["context", "list", "-F", "json"], "").exact(
        0,
        &format!(
            "{{\n  \"formatVersion\": 1,\n  \"profile\": \"default\",\n  \"contexts\": [\n    {{\n      \"document\": {document},\n      \"source\": \"httpApi\",\n      \"context\": {{\n        \"secr\\u0065t\": {{ \"masked\": true }},\n        \"scopes\": {{ \"masked\": true }},\n        \"nested\": {{\n          \"items\": {{ \"masked\": true }},\n          \"empty\": {{}}\n        }}\n      }},\n      \"stale\": false\n    }}\n  ],\n  \"warnings\": []\n}}\n"
        ),
        "",
    );
    let r = d.run(&["context", "list"], "");
    let rows: Vec<_> = r.out.lines().collect();
    assert_eq!(rows[0].find("SOURCE"), rows[1].find("httpApi"), "{}", r.out);
    // Names at every depth, decoded; never a value.
    assert!(
        rows[1].ends_with(" nested (empty, items), scopes, secret"),
        "{}",
        r.out
    );
    assert!(path.len() > 80);
}
/// Every record in the list says whether it is stale: one that no longer
/// matches its source's entry, with the command that removes it, one that
/// does, and one for a URL, which is not checked (consumer C12).
#[test]
fn context_list_marks_a_record_its_source_no_longer_matches() {
    let d = Dir::new();
    d.store();
    fs::write(d.path("other.obi.json"), d.sample()).unwrap();
    d.run(
        &["context", "set", "other.obi.json", "httpApi", "-"],
        r#"{"apiKey":"k"}"#,
    )
    .exact(0, "", "stored context for other.obi.json httpApi\n");
    d.run(
        &["context", "set", "https://api.example.com", "httpApi", "-"],
        r#"{"apiKey":"k"}"#,
    )
    .exact(
        0,
        "",
        "stored context for https://api.example.com httpApi\nthis sign-in counts for https://api.example.com as it is now\n",
    );
    fs::write(
        d.path("tasks.obi.json"),
        d.sample().replace(
            "https://api.example.com/openapi.json",
            "https://api.example.com/v2/openapi.json",
        ),
    )
    .unwrap();
    d.run(&["context", "list"], "").exact(
        0,
        "DOCUMENT                  SOURCE    STALE         MEMBERS\nother.obi.json            httpApi   no            apiKey\ntasks.obi.json            httpApi   yes           apiKey\nhttps://api.example.com   httpApi   not checked   apiKey\n",
        "hint: ob context remove tasks.obi.json httpApi removes stale context, which no call uses\n",
    );
    let json = d.run(&["context", "list", "-F", "json"], "");
    let report: serde_json::Value = serde_json::from_str(&json.out).unwrap();
    let stale: Vec<_> = report["contexts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c.get("stale").cloned())
        .collect();
    assert_eq!(
        stale,
        [Some(false.into()), Some(true.into()), None],
        "{}",
        json.out
    );
    fs::remove_file(d.path("other.obi.json")).unwrap();
    let r = d.run(&["context", "list"], "");
    assert!(
        r.out
            .contains("other.obi.json            httpApi   yes           apiKey\n"),
        "{}",
        r.out
    );
    // Each stale record gets its own command, with what ob knows of it
    // (choice 79).
    assert_eq!(
        r.err,
        "hint: ob context remove other.obi.json httpApi removes stale context, which no call uses\n\
         hint: ob context remove tasks.obi.json httpApi removes stale context, which no call uses\n"
    );
}
/// A document read from standard input cannot be read twice, so a command
/// ob prints for copying names it by its placeholder, never - (STYLE S6).
#[test]
fn copyable_commands_name_standard_input_by_its_placeholder() {
    let d = Dir::new();
    let mut two: serde_json::Value = serde_json::from_str(d.sample()).unwrap();
    two["bindings"]["createTask.http2"] = two["bindings"]["createTask.http"].clone();
    d.run(&["invoke", "-", "createTask", "--input", r#"{"title":"Plan"}"#], &two.to_string())
        .exact(
            3,
            "",
            "error: createTask has 2 bindings this ob can invoke; choose one with --binding (ERR_BINDING_SELECTION_REQUIRED)\n  createTask.http    httpApi   fixture.openapi@1   preference 10\n  createTask.http2   httpApi   fixture.openapi@1   preference 10\nhint: ob invoke '<obi>' createTask --binding createTask.http --input '<value>'\nhint: ob invoke '<obi>' createTask --binding createTask.http2 --input '<value>'\n",
        );
    d.run(&["invoke", "-", "listTasks"], d.sample()).exact(
        3,
        "",
        "using binding listTasks.http\nerror: listTasks.http needs more context for httpApi: The Tasks API needs an access token or an API key. (CONTEXT_REQUIRED)\nhint: ob invoke '<obi>' listTasks --preflight prints what to supply; give --context @FILE for this call\n",
    );
    d.run(
        &["invoke", "-", "missing"],
        r#"{"openbindings":"0.2.0","operations":false}"#,
    )
    .exact(
        3,
        "",
        "error: <stdin> is non-conformant (OBI-02), so the call was not sent (ERR_DOCUMENT_NON_CONFORMANT)\n  <stdin>:1:38: OBI-02: the document's field \"operations\" must be an object (at /operations)\nhint: ob validate '<obi>' lists the findings\n",
    );
}
#[test]
fn a_schema_mismatch_preserves_every_value_and_the_terminal_outcome() {
    let d = Dir::new();
    d.echo(
        "echo",
        "fixture.echo",
        r#""input":false,"output":{"type":"array","minItems":2}"#,
    );
    fs::write(d.path("values"), "[1] [2] [3]").unwrap();
    d.run(
        &["invoke", "echo", "echo", "--input", "@values", "-Fjson"],
        "",
    )
    .exact(0, "[1]\n[2]\n[3]\n", "using binding b\n");
    d.echo("late-refusal", "fixture.echo", r#""output":false"#);
    let result = d.run(&["invoke", "echo", "echo", "--frames"], "");
    assert_eq!(result.code, 3, "{}", result.err);
    let frames = "{\"kind\":\"output\",\"binding\":\"b\",\"value\":1}\n{\"kind\":\"error\",\"error\":{\"code\":\"ERR_REFUSED\",\"data\":{\"reason\":\"closed\"}}}\n";
    assert_eq!(result.out, frames);
    assert!(result.out.contains("ERR_REFUSED"));
}
#[test]
fn a_stream_keeps_nonmatching_values_and_stops_at_malformed_json() {
    let d = Dir::new();
    d.echo(
        "echo",
        "fixture.echo",
        r#""input":{"type":"integer"},"output":{"type":"integer"}"#,
    );
    let echo = |extra: &[&str], stdin: &str| {
        let mut args = vec!["invoke", "echo", "echo"];
        args.extend(extra);
        d.run(&args, stdin)
    };
    echo(&["--input", "0", "--input", "-"], "1 \"x\" 3").exact(
        0,
        "0\n1\n\"x\"\n3\n",
        "using binding b\n",
    );
    echo(&["--input", "-"], "1 2 3 4 5 6 \"x\" 8").exact(
        0,
        "1\n2\n3\n4\n5\n6\n\"x\"\n8\n",
        "using binding b\n",
    );
    let syntax = echo(&["--input", "-", "--frames"], "1 2 {x");
    assert_eq!(syntax.code, 1);
    assert_eq!(
        syntax.err,
        "using binding b\nerror: --input is not JSON: expected a quoted object member name at byte 5; ob cancelled the call, which may have taken effect (ERR_CANCELLED)\nhint: correct the JSON at the reported byte\n"
    );
    assert!(
        syntax
            .out
            .ends_with("{\"kind\":\"error\",\"error\":{\"code\":\"ERR_CANCELLED\"}}\n")
    );
    // A file's syntax is checked before the call opens: nothing is sent.
    fs::write(d.path("values"), "1\n[2,,3]").unwrap();
    echo(&["--input", "@values"], "").exact(
        2,
        "",
        "error: --input file values is not JSON: expected a JSON value at byte 5\nhint: correct the JSON at the reported byte\n",
    );
    d.echo(
        "invalid-output",
        "fixture.echo",
        r#""output":{"type":"integer"}"#,
    );
    echo(&[], "").exact(0, "1\nfalse\n", "using binding b\n");
}
#[test]
fn the_first_streamed_value_is_parsed_before_the_call_opens() {
    let d = Dir::new();
    d.echo("echo", "fixture.echo", r#""input":{"type":"integer"}"#);
    let echo = |extra: &[&str], stdin: &str| {
        let mut args = vec!["invoke", "echo", "echo"];
        args.extend(extra);
        d.run(&args, stdin)
    };
    echo(&["--input", "-"], "\"x\" 1").exact(0, "\"x\"\n1\n", "using binding b\n");
    echo(&["--input", "0", "--input", "-"], "\"x\"").exact(0, "0\n\"x\"\n", "using binding b\n");
    assert_eq!(echo(&["--input", "-", "--preflight"], "\"x\"").code, 0);
    echo(&["--input", "-", "--frames"], " {x").exact(
        2,
        "{\"kind\":\"error\",\"binding\":\"b\",\"error\":{\"code\":\"ERR_INPUT_UNREADABLE\"}}\n",
        "error: --input is not JSON: expected a quoted object member name at byte 2\nhint: correct the JSON at the reported byte\n",
    );
    let ended = echo(&["--input", "-"], "[1,");
    assert_eq!((ended.code, ended.out.as_str()), (2, ""), "{}", ended.err);
    assert!(
        ended.err.starts_with("error: --input is not JSON: "),
        "{}",
        ended.err
    );
    // Every value is sent once, in order, whatever was read to find the
    // first; a later one keeps its byte, from the start of the stream.
    let spaces = " ".repeat(30_000);
    echo(&["--input", "-"], &format!("{spaces}1 2\n{spaces}3")).exact(
        0,
        "1\n2\n3\n",
        "using binding b\n",
    );
    d.echo(
        "wait-before-dispatch",
        kinds::REPORTING_KIND,
        r#""input":{"type":"integer"}"#,
    );
    let later = echo(&["--input", "-"], &format!("{spaces}1 {{x"));
    assert_eq!(later.code, 2);
    assert_eq!(
        later.err,
        "using binding b\nerror: --input is not JSON: expected a quoted object member name at byte 30003; ob cancelled the call; the call was not sent (ERR_CANCELLED)\nhint: correct the JSON at the reported byte\n"
    );
    // A value too long for one read is found whole.
    let long = format!("\"{}\"", "x".repeat(30_000));
    d.echo("echo", "fixture.echo", "");
    echo(&["--input", "-"], &format!("{long} 2")).exact(
        0,
        &format!("{long}\n2\n"),
        "using binding b\n",
    );
    // The deadline covers the wait for the first value.
    let mut child = d
        .command(&["invoke", "echo", "echo", "--input", "-", "--timeout", "1s"])
        .spawn()
        .unwrap();
    let held = child.stdin.take();
    Run::from_output(child.wait_with_output().unwrap()).exact(
        2,
        "",
        "error: the 1s deadline for the call passed; the call was not sent (ERR_CANCELLED)\n",
    );
    drop(held);
    // A mismatch does not preempt a request for context.
    d.echo("challenge", "fixture.echo", r#""input":{"type":"integer"}"#);
    let challenge = echo(&["--input", "-"], "\"x\"");
    assert_eq!(challenge.code, 3);
    assert!(
        challenge.err.contains("CONTEXT_REQUIRED"),
        "{}",
        challenge.err
    );
}
/// A pipe or a device given as @FILE is read as - is, its first value before
/// the call opens; a stream that ends with no value leaves the first value to
/// the next one.
#[test]
fn a_pipe_given_as_a_file_has_its_first_value_parsed_before_the_call_opens() {
    let d = Dir::new();
    d.echo("echo", "fixture.echo", r#""input":{"type":"integer"}"#);
    let mut pipes = 0;
    let mut piped = |extra: &[&str], text: &'static str| {
        pipes += 1;
        let pipe = programs::Pipe::new(&d.path(""), &format!("pipe-{pipes}"));
        // Windows knows the same pipe by another name too.
        let name = match pipes % 2 {
            0 => pipe.name.replace(r"\\.\pipe\", r"\\?\Pipe\"),
            _ => pipe.name.clone(),
        };
        let writer = std::thread::spawn(move || pipe.gives(text, || {}));
        let given = format!("@{name}");
        let mut args = vec!["invoke", "echo", "echo"];
        args.extend(extra.iter().map(|word| match *word {
            "@pipe" => given.as_str(),
            word => word,
        }));
        let mut run = d.run(&args, "");
        run.err = run.err.replace(&name, "pipe");
        writer.join().unwrap();
        run
    };
    piped(&["--input", "@pipe"], "\"x\"").exact(0, "\"x\"\n", "using binding b\n");
    piped(&["--input", "1", "--input", "@pipe"], "\"x\"").exact(
        0,
        "1\n\"x\"\n",
        "using binding b\n",
    );
    piped(&["--input", "@pipe"], "]").exact(
        2,
        "",
        "error: --input file pipe is not JSON: expected a JSON value at byte 0\nhint: correct the JSON at the reported byte\n",
    );
    piped(&["--input", "@pipe"], "1 2").exact(0, "1\n2\n", "using binding b\n");
    piped(&["--input", "-", "--input", "@pipe"], "\"x\"").exact(0, "\"x\"\n", "using binding b\n");
    piped(&["--input", "@pipe"], "1 \"x\"").exact(0, "1\n\"x\"\n", "using binding b\n");
    piped(&["--input", "@pipe"], "\n").exact(
        2,
        "",
        "error: --input file pipe holds no JSON value\nhint: supply one, or leave --input out to call with no input\n",
    );
}
/// ob looks whether the words before and after a document are in the wrong order. A
/// pipe that can be opened only once is not used up by that.
#[test]
fn a_document_can_come_from_a_pipe_that_opens_once() {
    let d = Dir::new();
    d.echo("echo", "fixture.echo", "");
    let text = fs::read_to_string(d.path("echo")).unwrap();
    let pipe = programs::Pipe::new(&d.path(""), "document");
    let name = pipe.name.clone();
    let writer = std::thread::spawn(move || pipe.gives(&text, || {}));
    let run = d.run(&["invoke", &name, "echo", "--input", "1"], "");
    writer.join().unwrap();
    run.exact(0, "1\n", "using binding b\n");
}
/// An empty pipe is what a script's earlier step leaves when it failed. It
/// refuses before ob asks for context or opens the call, as does an empty
/// file; only a call with no --input at all sends no input. An answer that stands in
/// the document opens none (tests/literal_kind.rs).
#[test]
fn input_arguments_that_hold_no_value_refuse_before_the_call_opens() {
    const HINT: &str = "hint: supply one, or leave --input out to call with no input\n";
    let d = Dir::new();
    d.echo("wait-before-dispatch", "fixture.echo", "");
    for (file, text) in [("empty", ""), ("blank", " \n\n"), ("one", "1\n")] {
        fs::write(d.path(file), text).unwrap();
    }
    let call =
        |args: &[&str], stdin: &str| d.run(&[&["invoke", "echo", "echo"], args].concat(), stdin);
    let refused = |said: &str| format!("error: {said} no JSON value\n{HINT}");
    // The binding would wait forever once opened.
    for (args, stdin, said) in [
        (&["--input", "-"][..], "", "--input holds"),
        (&["--input", "-"], " \n\n", "--input holds"),
        (&["--input", "@empty"], "", "--input file empty holds"),
        (&["--input", "@blank"], "", "--input file blank holds"),
        (
            &["--input", "@empty", "--input", "-"],
            "",
            "the --input arguments hold",
        ),
    ] {
        call(args, stdin).exact(2, "", &refused(said));
    }
    #[cfg(unix)]
    call(&["--input", "@/dev/null"], "").exact(2, "", &refused("--input file /dev/null holds"));
    let json = call(&["--input", "-", "-F", "json"], "");
    let report: serde_json::Value = serde_json::from_str(json.err.lines().last().unwrap()).unwrap();
    assert_eq!((json.code, json.out.as_str()), (2, ""));
    assert_eq!(report["code"], "ERR_INPUT_UNREADABLE");
    assert_eq!(report["message"], "--input holds no JSON value");
    assert_eq!(report["mayHaveTakenEffect"], false);

    // The challenge is never reached, nor the preflight that prints it.
    d.echo("challenge", "fixture.echo", "");
    for extra in [&[][..], &["--preflight"]] {
        call(&[&["--input", "@empty"], extra].concat(), "").exact(
            2,
            "",
            &refused("--input file empty holds"),
        );
    }
    terminal(&d, &["invoke", "echo", "echo", "--input", "@empty"], &[]).exact(
        2,
        "",
        &refused("--input file empty holds"),
    );

    // One value anywhere is input, and no --input is still a call without.
    d.echo("echo", "fixture.echo", "");
    for args in [
        &["--input", "@empty", "--input", "1"][..],
        &["--input", "-", "--input", "@one"],
        &["--input", "@blank", "--input", "@one", "--input", "-"],
    ] {
        call(args, "").exact(0, "1\n", "using binding b\n");
    }
    call(&[], "").exact(0, "", "using binding b\n");

    // A per-value schema does not require any inputs.
    d.echo("echo", "fixture.echo", r#""input":{"type":"integer"}"#);
    call(&["--input", "@empty"], "").exact(2, "", &refused("--input file empty holds"));
}
/// A binding's failure names the binding and relays the kind's message after
/// a colon (STYLE S4), with or without --frames; a refusal, which promises no
/// effect, exits 3 rather than 1.
#[test]
fn a_failed_call_names_its_binding_and_relays_the_kinds_message() {
    let d = Dir::new();
    let call = |extra: &[&str]| {
        let mut args = vec!["invoke", "echo", "echo"];
        args.extend(extra);
        d.run(&args, "")
    };
    d.echo("kind-failure", "fixture.echo", "");
    let failed = "error: b did not complete; the call may have taken effect: The request did not complete. (fixture.http)\n";
    call(&[]).exact(1, "", &format!("using binding b\n{failed}"));
    call(&["--frames"]).exact(
        1,
        "{\"kind\":\"error\",\"binding\":\"b\",\"error\":{\"code\":\"fixture.http\",\"data\":\"The request did not complete.\"}}\n",
        &format!("using binding b\n{failed}"),
    );
    d.echo("refused-before-sending", "fixture.echo", "");
    call(&[]).exact(
        3,
        "",
        "using binding b\nerror: b refused the call: The connection to api.test:443 was refused. (ERR_REFUSED)\n",
    );
    d.echo("late-refusal", "fixture.echo", "");
    call(&[]).exact(
        3,
        "1\n",
        "using binding b\nerror: b refused the call (ERR_REFUSED)\n  {\"reason\":\"closed\"}\n",
    );
    d.echo("preflight-error", "fixture.echo", "");
    call(&["--preflight"]).exact(
        4,
        "",
        "error: b could not answer preflight (ERR_EXECUTION_FAILED)\n",
    );
    d.echo("preflight-refused", "fixture.echo", "");
    call(&["--preflight"]).exact(3, "", "error: b would refuse the call (ERR_REFUSED)\n");
}
/// A refusal whose error carries nothing of the kind's own says the kind's
/// reason, which ob asks of a built-in kind for the call's one input value,
/// or for none, in place of a bare ERR_REFUSED. A call that sent more than
/// one value gets none, and words the error carries stay the kind's. A
/// preflight predicts without input, which the reason is not about, so it
/// asks for none.
#[test]
fn a_bare_refusal_says_the_kinds_reason() {
    let d = Dir::new();
    let call = |extra: &[&str]| {
        let mut args = vec!["invoke", "echo", "echo"];
        args.extend(extra);
        d.run(&args, "")
    };
    d.echo("refused-quietly", "fixture.echo", "");
    call(&["--input", "5"]).exact(
        3,
        "",
        "using binding b\nerror: b refused the call: the fixture does not take 5 (ERR_REFUSED)\n",
    );
    call(&[]).exact(
        3,
        "",
        "using binding b\nerror: b refused the call: the fixture takes one value (ERR_REFUSED)\n",
    );
    call(&["--input", "5", "--input", "6"]).exact(
        3,
        "",
        "using binding b\nerror: b refused the call (ERR_REFUSED)\n",
    );
    // --frames prints the error frame as the binding gave it.
    call(&["--input", "5", "--frames"]).exact(
        3,
        "{\"kind\":\"error\",\"binding\":\"b\",\"error\":{\"code\":\"ERR_REFUSED\"}}\n",
        "using binding b\nerror: b refused the call: the fixture does not take 5 (ERR_REFUSED)\n",
    );
    d.echo("refused-before-sending", "fixture.echo", "");
    call(&[]).exact(
        3,
        "",
        "using binding b\nerror: b refused the call: The connection to api.test:443 was refused. (ERR_REFUSED)\n",
    );
    d.echo("late-refusal", "fixture.echo", "");
    call(&[]).exact(
        3,
        "1\n",
        "using binding b\nerror: b refused the call (ERR_REFUSED)\n  {\"reason\":\"closed\"}\n",
    );
    d.echo("preflight-refused", "fixture.echo", "");
    call(&["--preflight"]).exact(3, "", "error: b would refuse the call (ERR_REFUSED)\n");
}
#[test]
fn input_values_are_ordered_and_unreadable_files_send_nothing() {
    let d = Dir::new();
    d.echo("echo", "fixture.echo", r#""input":{"type":"integer"}"#);
    let echo = |extra: &[&str], stdin: &str| {
        let mut args = vec!["invoke", "echo", "echo"];
        args.extend(extra);
        d.run(&args, stdin)
    };
    fs::write(d.path("two.json"), "1 2\n").unwrap();
    echo(&["--input", "@two.json", "--input", r#""x""#], "").exact(
        0,
        "1\n2\n\"x\"\n",
        "using binding b\n",
    );
    echo(&["--input", "-", "--input", r#""x""#], "1").exact(0, "1\n\"x\"\n", "using binding b\n");
    echo(&["--input", r#"{"x":"#], "").exact(
        2,
        "",
        "error: --input is not JSON: expected a JSON value at byte 5\nhint: correct the JSON at the reported byte\n",
    );
    echo(&["--input", "@nope.json"], "").exact(
        2,
        "",
        "error: --input file nope.json does not exist\nhint: give the path of an existing file\n",
    );
    fs::write(d.path("bad.json"), "1 {\"x\":}").unwrap();
    echo(&["--input", "1", "--input", "@bad.json"], "").exact(
        2,
        "",
        "error: --input file bad.json is not JSON: expected a JSON value at byte 7\nhint: correct the JSON at the reported byte\n",
    );
    echo(&["--input", "@two.json", "--input", "3"], "").exact(0, "1\n2\n3\n", "using binding b\n");
    // With no input schema, every value is read for its syntax alone.
    d.echo("echo", "fixture.echo", "");
    fs::write(d.path("glued.json"), "[1][2]").unwrap();
    echo(&["--input", "@glued.json"], "").exact(
        2,
        "",
        "error: --input file glued.json needs whitespace between its values, at byte 3\nhint: separate the JSON values with whitespace\n",
    );
}
#[test]
fn a_binding_refusal_does_not_imply_a_schema_mismatch() {
    let d = Dir::new();
    let call = |args: &[&str]| d.run(&[&["invoke", "echo"], args].concat(), "");
    let doc = |mode: &str, input: &str| {
        let input = if input.is_empty() {
            String::new()
        } else {
            format!(r#","input":{input}"#)
        };
        let text = format!(
            r##"{{"openbindings":"0.2.0","operations":{{"echo":{{"aliases":["acme.echo"]{input}}}}},"schemas":{{"Task":{{"type":"object","required":["title"]}}}},"sources":{{"s":{{"kind":"fixture.echo"}}}},"bindings":{{"b":{{"source":"s","operation":"echo","data":"{mode}"}}}}}}"##
        );
        fs::write(d.path("echo"), &text).unwrap();
        text
    };
    for input in [
        r#"{"type":"object","required":["title"]}"#,
        r##"{"$ref":"#/schemas/Task"}"##,
    ] {
        doc("echo", input);
        for args in [&["echo"][..], &["acme.echo"]] {
            call(&[args, &["--input", "{}"]].concat()).exact(0, "{}\n", "using binding b\n");
        }
        // The binding's refusal, when the call gave nothing.
        doc("refused-before-sending", input);
        let refused = "using binding b\nerror: b refused the call: The connection to api.test:443 was refused. (ERR_REFUSED)\n";
        call(&["echo"]).exact(3, "", refused);
        call(&["echo", "--input", r#"{"title":"Plan"}"#]).exact(3, "", refused);
    }
    for input in [
        "",
        "{}",
        r#"{"type":"object","maxProperties":0}"#,
        r#"{"type":"object","properties":{"title":{"type":"string"}}}"#,
        r#"{"pattern":"(?=x)"}"#,
    ] {
        doc("refused-before-sending", input);
        let r = call(&["echo"]);
        assert_eq!(r.code, 3, "{}", r.err);
        assert!(!r.err.contains("hint: "), "{input}: {}", r.err);
    }
    doc("preflight-refused", r##"{"$ref":"#/schemas/Task"}"##);
    call(&["echo", "--preflight"]).exact(3, "", "error: b would refuse the call (ERR_REFUSED)\n");
}
/// ERR_BINDING_NOT_FOUND has one status however it arises (STYLE S13): a
/// name that identifies no binding of the operation, a binding of another
/// operation, none ob can invoke, or none at all, which for an operation the
/// document only consumes says so (§5.4).
#[test]
fn every_binding_not_found_exits_2_and_a_consumed_operation_says_so() {
    let d = Dir::new();
    d.invoke(&["notifications.send"]).exact(
        2,
        "",
        "error: notifications.send has no bindings; the document only consumes it, through dependency assigneeNotifier (ERR_BINDING_NOT_FOUND)\nhint: ob source pull tasks.obi.json binds it when a source offers it under one of its names\nhint: or write a binding for notifications.send in your editor; ob help obi shows the smallest binding\n",
    );
    d.invoke(&["notifications.send", "--frames"]).exact(
        2,
        "{\"kind\":\"error\",\"error\":{\"code\":\"ERR_BINDING_NOT_FOUND\"}}\n",
        "error: notifications.send has no bindings; the document only consumes it, through dependency assigneeNotifier (ERR_BINDING_NOT_FOUND)\nhint: ob source pull tasks.obi.json binds it when a source offers it under one of its names\nhint: or write a binding for notifications.send in your editor; ob help obi shows the smallest binding\n",
    );
    fs::write(
        d.path("unbound.obi.json"),
        r#"{"openbindings":"0.2.0","operations":{"ping":{}}}"#,
    )
    .unwrap();
    d.run(&["invoke", "unbound.obi.json", "ping"], "").exact(
        2,
        "",
        "error: ping has no bindings (ERR_BINDING_NOT_FOUND)\nhint: ob source pull unbound.obi.json binds it when a source offers it under one of its names\nhint: or write a binding for ping in your editor; ob help obi shows the smallest binding\n",
    );
    for args in [
        &["createTask", "--binding", "listTasks.http"][..],
        &["createTask", "--binding", "nope"],
    ] {
        let r = d.invoke(args);
        assert_eq!(r.code, 2, "{}", r.err);
        assert!(r.err.contains("(ERR_BINDING_NOT_FOUND)"), "{}", r.err);
    }
}
/// A connection the built-in kind could not make sent nothing, as what its
/// transport recorded of the call's requests shows: ob reports it as the
/// network failure it is (exit 2), never as a refusal.
#[test]
fn a_connection_the_kind_could_not_make_is_a_network_failure() {
    let d = Dir::new();
    let call = |extra: &[&str]| {
        let mut args = vec!["invoke", "echo", "echo"];
        args.extend(extra);
        d.run(&args, "")
    };
    d.echo("unsent", "fixture.echo", "");
    let failed = "error: b could not reach its service: the call was not sent to https://api.test: connection or TLS establishment failed (ERR_EXECUTION_FAILED)\n";
    call(&[]).exact(2, "", &format!("using binding b\n{failed}"));
    call(&["--frames"]).exact(
        2,
        "{\"kind\":\"error\",\"binding\":\"b\",\"error\":{\"code\":\"ERR_EXECUTION_FAILED\"}}\n",
        &format!("using binding b\n{failed}"),
    );
}
/// A call that could make no connection gets its kind's words for the
/// context that sends it elsewhere, since a sole declared destination can
/// be wrong or a placeholder, with how to give that context: stored, in
/// place of what is stored, which the hint names, or for one call.
#[test]
fn a_call_that_could_not_connect_hints_the_context_that_sends_it_elsewhere() {
    let d = Dir::new();
    fs::write(
        d.path("far"),
        r#"{"openbindings":"0.2.0","operations":{"echo":{}},"sources":{"api":{"kind":"fixture.located"}},"bindings":{"echo.api":{"operation":"echo","source":"api","data":"unsent"}}}"#,
    )
    .unwrap();
    let failed = "using binding echo.api
error: echo.api could not reach its service: the call was not sent to https://api.test: connection or TLS establishment failed (ERR_EXECUTION_FAILED)
hint: if the service is elsewhere, give its host as the context member host: ";
    let one_call = "or --context @FILE gives it for one call
";
    d.run(&["invoke", "far", "echo"], "").exact(
        2,
        "",
        &format!("{failed}ob context set far api - stores it, {one_call}"),
    );
    d.run(&["context", "set", "far", "api", "-"], r#"{"token":"t"}"#)
        .exact(
            0,
            "",
            "stored context for far api
",
        );
    d.run(&["invoke", "far", "echo"], "").exact(
        2,
        "",
        &format!(
            "{failed}ob context set far api - stores it in place of the stored object, which holds token (include the members you want to keep), {one_call}"
        ),
    );
    fs::write(d.path("ctx.json"), "{}").unwrap();
    d.run(&["invoke", "far", "echo", "--context", "@ctx.json"], "")
        .exact(
            2,
            "",
            &format!(
                "{failed}add it to the object in ctx.json
"
            ),
        );
    // A context that names the destination already went where it says, so
    // no hint offers it again.
    fs::write(d.path("ctx.json"), r#"{"host":"far.test"}"#).unwrap();
    let given = d.run(&["invoke", "far", "echo", "--context", "@ctx.json"], "");
    assert_eq!(given.code, 2, "{}", given.err);
    assert!(!given.err.contains("hint:"), "{}", given.err);
    // A request that reached a server is no failure to connect.
    fs::write(
        d.path("far"),
        r#"{"openbindings":"0.2.0","operations":{"echo":{}},"sources":{"api":{"kind":"fixture.located"}},"bindings":{"echo.api":{"operation":"echo","source":"api","data":"redirected-unsent"}}}"#,
    )
    .unwrap();
    // The binding changed. The stored token cannot be used for this call
    // without agreement, even with --yes.
    let refused = |extra: &[&str]| {
        let args = [&["invoke", "far", "echo"], extra].concat();
        let run = d.run(&args, "");
        assert_eq!((run.code, &*run.out), (3, ""), "{}", run.err);
        assert!(
            run.err
                .contains("you have not agreed; the call was not sent (ERR_REFUSED)"),
            "{}",
            run.err
        );
        assert!(
            run.err.contains(
                r#"the binding "echo.api" has data "redirected-unsent", and not "unsent""#
            ),
            "{}",
            run.err
        );
    };
    refused(&[]);
    refused(&["--yes"]);
    // An explicit context for this call reaches the simulated redirect.
    // The error has no suggestion to change destinations, and the grant
    // for the original binding remains unchanged.
    d.run(&["invoke", "far", "echo", "--context", "-"], "{}").exact(
        1,
        "",
        "using binding echo.api\nerror: echo.api did not complete; the call may have taken effect: stopped before sending the request to https://b.test: connection or TLS establishment failed (ERR_EXECUTION_FAILED)\n",
    );
    refused(&[]);
}
/// What a built-in kind's transport recorded of a call's requests says
/// what an error carrying nothing does not. A call none of whose requests
/// was sent could not reach its service (exit 2, nothing sent), with the
/// operation's other bindings to try; a status the binding does not map,
/// which a server answered, is said as what happened, with nothing of
/// effects (AL-048); and after a request a server answered, such as a
/// redirect, something was sent, so the call may have taken effect.
#[test]
fn what_a_calls_requests_showed_says_what_its_error_does_not() {
    let d = Dir::new();
    fs::write(
        d.path("two"),
        r#"{"openbindings":"0.2.0","operations":{"echo":{}},"sources":{"api":{"kind":"fixture.echo"},"local":{"kind":"fixture.echo"}},"bindings":{"echo.api":{"operation":"echo","source":"api","data":"unsent"},"echo.local":{"operation":"echo","source":"local","data":"echo"}}}"#,
    )
    .unwrap();
    let unsent = "error: echo.api could not reach its service: the call was not sent to https://api.test: connection or TLS establishment failed (ERR_EXECUTION_FAILED)\nhint: ob invoke two echo --binding echo.local --input '<value>' calls it through source local\n";
    let args = [
        "invoke",
        "two",
        "echo",
        "--binding",
        "echo.api",
        "--input",
        "1",
    ];
    d.run(&args, "")
        .exact(2, "", &format!("using binding echo.api\n{unsent}"));
    let mut framed = args.to_vec();
    framed.push("--frames");
    d.run(&framed, "").exact(
        2,
        "{\"kind\":\"error\",\"binding\":\"echo.api\",\"error\":{\"code\":\"ERR_EXECUTION_FAILED\"}}\n",
        &format!(
            "using binding echo.api\n{}",
            unsent.replace(
                "--input '<value>' calls",
                "--input '<value>' --frames calls"
            )
        ),
    );
    let call = |mode: &str| {
        d.echo(mode, "fixture.echo", "");
        d.run(&["invoke", "echo", "echo"], "")
    };
    call("answered").exact(
        1,
        "",
        "using binding b\nerror: https://api.test answered with status 404, so the call did not succeed; the call may have taken effect (fixture.status)\n",
    );
    // The diagnostics of the response the call ended on (OA31-134): its
    // Retry-After after the status, as given, and its content on one line
    // below, controls escaped; never in a frame.
    let diagnosed = "using binding b\nerror: https://api.test answered with status 429, Retry-After: 7, so the call did not succeed; the call may have taken effect (fixture.status)\n  content: {\"title\":\"Slow down\", \"token\":\"<masked>\",\"bell\":\"\\u0007\"}\n";
    call("diagnosed").exact(1, "", diagnosed);
    d.run(&["invoke", "echo", "echo", "--frames"], "").exact(
        1,
        "{\"kind\":\"error\",\"binding\":\"b\",\"error\":{\"code\":\"fixture.status\"}}\n",
        diagnosed,
    );
    call("redirected-unsent").exact(
        1,
        "",
        "using binding b\nerror: b did not complete; the call may have taken effect: stopped before sending the request to https://b.test: connection or TLS establishment failed (ERR_EXECUTION_FAILED)\n",
    );
    // Words the error carries are the kind's own, and stay.
    call("kind-failure").exact(
        1,
        "",
        "using binding b\nerror: b did not complete; the call may have taken effect: The request did not complete. (fixture.http)\n",
    );
}
/// A call that asks for context again after a server answered a request
/// that carried credentials says the server rejected them, naming the
/// schemes they were for; after a request that carried none, it says
/// nothing of the kind.
#[test]
fn a_challenge_after_a_request_that_carried_credentials_says_they_were_rejected() {
    let d = Dir::new();
    d.echo("rejected", "fixture.echo", "");
    fs::write(d.path("bad.json"), r#"{"apiKey":"bad"}"#).unwrap();
    let message = "The Tasks API needs an access token or an API key. (CONTEXT_REQUIRED)";
    let rejected =
        "  the server at https://api.test rejected the credentials for api_key, answering 401\n";
    d.run(&["invoke", "echo", "echo", "--context", "@bad.json"], "")
        .exact(
            3,
            "",
            &format!(
                "using binding b\nerror: b needs different context for s: {message}\n{rejected}hint: correct the object in bad.json\n"
            ),
        );
    d.run(&["invoke", "echo", "echo"], "").exact(
        3,
        "",
        &format!(
            "using binding b\nerror: b needs more context for s: {message}\nhint: ob invoke echo echo --preflight prints what to supply; ob context set echo s - stores it\n"
        ),
    );
    fs::write(d.path("good.json"), r#"{"apiKey":"good"}"#).unwrap();
    d.run(&["invoke", "echo", "echo", "--context", "@good.json"], "")
        .exact(0, "\"ok\"\n", "using binding b\n");
}
#[test]
fn a_queue_explains_its_failure_and_sets_aside_an_expired_lease() {
    let d = Dir::new();
    d.echo("closed", "fixture.queue", "");
    let args = ["invoke", "echo", "echo", "-F", "json", "--no-input"];
    let closed = d.run(&args, "");
    assert_eq!(closed.code, 2, "{}", closed.err);
    assert!(closed.out.is_empty());
    assert!(closed.err.contains("hint: open the inbox"));
    let report: serde_json::Value =
        serde_json::from_str(closed.err.lines().last().unwrap()).unwrap();
    assert_eq!(
        report["diagnostic"],
        serde_json::json!({"kind":"fixture.queue","queue":"inbox"})
    );
    assert_eq!(
        report["message"],
        "b could not reach its service: The inbox is closed."
    );
    assert_eq!(report["mayHaveTakenEffect"], false);

    // The challenge can supply its constant once the expired lease is set aside.
    d.echo("renew", "fixture.queue", "");
    d.run(
        &["context", "set", "echo", "s", "-"],
        r#"{"lease":"expired"}"#,
    )
    .exact(0, "", "stored context for echo s\n");
    assert_eq!(d.run(&args, "").code, 0);

    d.echo("kind-failure", "fixture.delegate", "");
    let remote = d.run(&[&args[..], &["--frames"]].concat(), "");
    assert_eq!(remote.code, 1, "{}", remote.err);
    let report: serde_json::Value =
        serde_json::from_str(remote.err.lines().last().unwrap()).unwrap();
    assert!(report.get("diagnostic").is_none());
    assert_eq!(report["code"], "fixture.http");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&remote.out).unwrap()["error"],
        serde_json::json!({"code":"fixture.http", "data":"The request did not complete."})
    );
}
/// At a terminal, the rejection is said before ob asks again.
#[test]
fn a_terminal_says_the_server_rejected_the_credentials_before_asking_again() {
    let d = Dir::new();
    d.echo("rejected", "fixture.echo", "");
    d.run(&["context", "set", "echo", "s", "-"], r#"{"apiKey":"bad"}"#)
        .exact(0, "", "stored context for echo s\n");
    let r = terminal(
        &d,
        &["invoke", "echo", "echo"],
        &[("> ", "2"), ("not echoed):", "good"), ("[Y/n] ", "y")],
    );
    assert_eq!((r.code, r.out.as_str()), (0, "\"ok\"\n"), "{}", r.err);
    assert!(
        r.err.starts_with("using binding b\nb needs different context; fixture.echo says: The Tasks API needs an access token or an API key.\n  the server at https://api.test rejected the credentials for api_key, answering 401\n  1) Access token   2) API key\n> 2\n"),
        "{}",
        r.err
    );
    assert!(!r.err.contains("good"), "{}", r.err);
}
/// The first request was sent and rejected, and the second could not be sent.
/// That is no end where the call was not sent, and nothing took effect.
#[test]
fn a_retry_that_could_not_be_sent_does_not_end_as_if_nothing_was_sent() {
    let d = Dir::new();
    d.echo("rejected-unsent", "fixture.echo", "");
    d.run(&["context", "set", "echo", "s", "-"], r#"{"apiKey":"bad"}"#)
        .exact(0, "", "stored context for echo s\n");
    let r = terminal(
        &d,
        &["invoke", "echo", "echo", "-Fjson"],
        &[("> ", "2"), ("not echoed):", "good"), ("[Y/n] ", "y")],
    );
    assert_eq!((r.code, r.out.as_str()), (1, ""), "{}", r.err);
    let report: serde_json::Value = serde_json::from_str(r.err.lines().last().unwrap()).unwrap();
    let message = report["message"].as_str().unwrap();
    assert!(message.contains("could not send the retry"), "{}", r.err);
    assert!(
        message.ends_with("; each attempt asked for no change or was rejected"),
        "{}",
        r.err
    );
    assert_eq!(report["mayHaveTakenEffect"], false, "{}", r.err);
}
/// A service that rejects every answer is asked at most three times in one
/// call: then ob stops with the challenge and how to store what it asks
/// for, rather than send a request for every answer without end.
#[test]
fn a_service_that_rejects_every_answer_is_asked_three_times() {
    let d = Dir::new();
    d.echo("rejected", "fixture.echo", "");
    d.run(&["context", "set", "echo", "s", "-"], r#"{"apiKey":"bad"}"#)
        .exact(0, "", "stored context for echo s\n");
    let round = [("> ", "2"), ("not echoed):", "worse"), ("[Y/n] ", "n")];
    let r = terminal(&d, &["invoke", "echo", "echo"], &round.repeat(3));
    assert_eq!((r.code, r.out.as_str()), (3, ""), "{}", r.err);
    assert_eq!(r.err.matches("API key (apiKey; not echoed):").count(), 3);
    assert!(
        r.err.ends_with("error: b needs different context for s: The Tasks API needs an access token or an API key. (CONTEXT_REQUIRED)\n  the server at https://api.test rejected the credentials for api_key, answering 401\n  ob asked 3 times in this call and asks no more\nhint: ob context set echo s - stores it in place of the stored object\n"),
        "{}",
        r.err
    );
    assert!(!r.err.contains("worse"), "{}", r.err);
}
/// An empty answer is no value, a credential least of all: asked again
/// once, a second ends the call with the challenge, and nothing is sent or
/// stored.
#[test]
fn an_empty_answer_is_asked_again_once_and_never_sent() {
    let d = Dir::new();
    d.echo("rejected", "fixture.echo", "");
    let r = terminal(
        &d,
        &["invoke", "echo", "echo"],
        &[("> ", "2"), ("not echoed):", ""), ("not echoed):", "")],
    );
    r.exact(
        3,
        "",
        "using binding b\nb needs more context; fixture.echo says: The Tasks API needs an access token or an API key.\n  1) Access token   2) API key\n> 2\n  fixture.echo says of apiKey: Create one under Settings, API keys, at https://app.example.com/settings.\n  API key (apiKey; not echoed):\n  API key needs a value; enter it, or press Enter again to stop\n  API key (apiKey; not echoed):\nerror: b needs more context for s: The Tasks API needs an access token or an API key. (CONTEXT_REQUIRED)\n  no value was given for API key\nhint: ob invoke echo echo --preflight prints what to supply; ob context set echo s - stores it\n",
    );
    assert_eq!(d.stored("echo", "s"), None);
}
/// A deadline that passes while ob is still reading the document ends the
/// command before any call opened: a read failure that says what was being
/// read (exit 2, as fetch's timeout), never ERR_CANCELLED's possible effect.
#[test]
fn a_deadline_while_reading_the_document_is_a_read_failure() {
    let d = Dir::new();
    // The line ends with the code that --frames prints in its error frame.
    let expected = "error: cannot read https://test.example/hang: the --timeout deadline passed while ob was reading it; the call was not sent (ERR_DOCUMENT_UNREADABLE)\nhint: give a longer --timeout or a local document\n";
    for (extra, out) in [
        (&[][..], ""),
        (&["--preflight"], ""),
        (
            &["--frames"],
            "{\"kind\":\"error\",\"error\":{\"code\":\"ERR_DOCUMENT_UNREADABLE\"}}\n",
        ),
    ] {
        let mut args = vec![
            "invoke",
            "https://test.example/hang",
            "listTasks",
            "--timeout",
            "200ms",
        ];
        args.extend(extra);
        d.run(&args, "").exact(2, out, expected);
    }
}
/// A context object that cannot be read is named by the argument that gave
/// it, in the words every value argument uses (STYLE S4), and never quoted.
/// tests/service.rs holds every command to them.
#[test]
fn an_unreadable_context_object_names_its_argument() {
    let d = Dir::new();
    let set = |value: &str, stdin: &str| {
        d.run(
            &["context", "set", "tasks.obi.json", "httpApi", value],
            stdin,
        )
    };
    set("@nope.json", "").exact(
        2,
        "",
        "error: <value> file nope.json does not exist\nhint: give the path of an existing file\n",
    );
    set("-", r#"{"apiKey":"private-fixture","#).exact(
        2,
        "",
        "error: <value> is not JSON: expected a quoted object member name at byte 28\nhint: correct the JSON at the reported byte\n",
    );
    set("-", "12").exact(
        2,
        "",
        "error: <value> is not a JSON object\nhint: supply the context members in one object\n",
    );
    set("-", r#"{"private":1,"private":2}"#).exact(
        2,
        "",
        "error: <value> repeats a member name in one object\nhint: keep one value for each context member\n",
    );
    d.invoke(&["listTasks", "--context", "@nope.json"]).exact(
        2,
        "",
        "using binding listTasks.http\nerror: --context file nope.json does not exist\nhint: give the path of an existing file\n",
    );
    assert!(!d.path("config/contexts").exists());
}
/// A name that identifies no operation and is close to none: the names
/// there are what can be called, so the error lists them, marking one no
/// binding realizes (item 49).
#[test]
fn an_unknown_operation_lists_the_operations_there_are() {
    let d = Dir::new();
    d.invoke(&["addNote"]).exact(
        2,
        "",
        "error: no operation named \"addNote\" in tasks.obi.json; it has 4 operations (ERR_OPERATION_NOT_FOUND)\n  createTask\n  listTasks\n  completeTask\n  notifications.send (no binding)\nhint: ob source pull tasks.obi.json --check lists anything the sources leave out\n",
    );
    d.invoke(&["listTask"]).exact(
        2,
        "",
        "error: no operation named \"listTask\" in tasks.obi.json (ERR_OPERATION_NOT_FOUND)\nhint: did you mean listTasks?\nhint: ob source pull tasks.obi.json --check lists anything the sources leave out\n",
    );
    for sources in ["", r#","sources":{}"#] {
        fs::write(
            d.path("bare.obi.json"),
            format!(r#"{{"openbindings":"0.2.0","operations":{{"read":{{}}}}{sources}}}"#),
        )
        .unwrap();
        let missing = d.run(&["invoke", "bare.obi.json", "addNote"], "");
        assert_eq!(missing.code, 2, "{}", missing.err);
        assert!(missing.err.contains("ERR_OPERATION_NOT_FOUND"));
        assert!(!missing.err.contains("ob source pull"));
    }
}
/// When no operation has a binding, no call can reach one: ob invoke's
/// list says so and gives compat's two ways to bind them, a pull and the
/// editor, in place of the command that calls one (choice 74).
#[test]
fn a_list_of_operations_none_of_which_has_a_binding_says_how_to_bind_them() {
    let d = Dir::new();
    fs::write(
        d.path("bare.obi.json"),
        r#"{"openbindings": "0.2.0", "operations": {"a": {}, "b": {}}}"#,
    )
    .unwrap();
    d.run(&["invoke", "bare.obi.json"], "").exact(
        2,
        "",
        "error: ob invoke needs <operation>; bare.obi.json has 2 operations\n  a (no binding)\n  b (no binding)\n\
         hint: none can be called until it has a binding: ob source pull bare.obi.json binds each operation that has none when a source offers it under one of its names\n\
         hint: or write a binding in your editor for each operation that has none; ob help obi shows the smallest binding\n",
    );
    fs::write(
        d.path("one.obi.json"),
        r#"{"openbindings": "0.2.0", "operations": {"a": {}}}"#,
    )
    .unwrap();
    d.run(&["invoke", "one.obi.json"], "").exact(
        2,
        "",
        "error: ob invoke needs <operation>; one.obi.json has 1 operation\n  a (no binding)\n\
         hint: it cannot be called until it has a binding: ob source pull one.obi.json binds it when a source offers it under one of its names\n\
         hint: or write a binding for a in your editor; ob help obi shows the smallest binding\n",
    );
}
/// Item 32: a context value given as a word, neither - nor @FILE, keeps
/// its error, and the hint says how to read a file without repeating the
/// word, which may be the secret itself (R10). A JSON value names no file,
/// so it gets the syntax hint every usage error without a more specific
/// one ends with (STYLE S4; e2e8-consumer F12).
#[test]
fn a_context_word_without_an_at_sign_says_how_to_read_a_file() {
    let d = Dir::new();
    fs::write(d.path("ctx.json"), r#"{"apiKey":"k"}"#).unwrap();
    let file = "hint: to read a file, put @ before its path\n";
    for (word, syntax) in [
        ("ctx.json", false),
        (r#"{"apiKey":"s3cret-word"}"#, true),
        ("null", true),
        // An empty value names no file either (choice 75).
        ("", true),
    ] {
        let hint = |command: &str| {
            if syntax {
                format!("hint: ob {command} --help shows the syntax\n")
            } else {
                file.to_owned()
            }
        };
        d.invoke(&["listTasks", "--context", word]).exact(
            2,
            "",
            &format!(
                "error: --context takes @FILE or -; context values stay off the command line\n{}",
                hint("invoke")
            ),
        );
        d.run(&["context", "set", "tasks.obi.json", "httpApi", word], "")
            .exact(
                2,
                "",
                &format!(
                    "error: <value> takes @FILE or -; context values stay off the command line\n{}",
                    hint("context set")
                ),
            );
    }
    assert!(d.stored("tasks.obi.json", "httpApi").is_none());
}
#[test]
fn context_given_for_a_delegate_binding_is_named_as_unused() {
    let d = Dir::new();
    d.echo("echo", "fixture.delegate", "");
    fs::write(d.path("one-call"), r#"{"apiKey":"one-call-fixture"}"#).unwrap();
    d.run(
        &[
            "invoke",
            "echo",
            "echo",
            "--context",
            "@one-call",
            "--input",
            "1",
        ],
        "",
    )
    .exact(
        0,
        "1\n",
        "using binding b\nwarning: --context is not sent to provider d_91c2, which acquires its own context\nhint: configure context on provider d_91c2\n",
    );
}
/// Ruling 4 (choice 73): a stored record is removed whatever the document
/// now holds; when nothing is stored, ob reads the document, and a source
/// it has is already absent (exit 0), while a document it cannot read or a
/// key it lacks is exit 2 with the did-you-mean. ob context list draws the
/// same line for the document and source it is given.
#[test]
fn removing_or_listing_what_is_not_stored_reads_the_document() {
    let d = Dir::new();
    let remove = |doc: &str, source: &str| d.run(&["context", "remove", doc, source], "");
    let list = |doc: &str, source: Option<&str>| {
        let mut args = vec!["context", "list", doc];
        args.extend(source);
        d.run(&args, "")
    };
    let mistyped =
        "error: no source named \"htpApi\" in tasks.obi.json\nhint: did you mean httpApi?\n";
    let missing = "error: nope.json does not exist (ERR_DOCUMENT_UNREADABLE)\nhint: check the path, or run ob init nope.json to start a new document\n";
    // A stored record.
    d.store();
    remove("tasks.obi.json", "httpApi").exact(
        0,
        "",
        "removed the context stored for tasks.obi.json httpApi\n",
    );
    // A stale record, whose source the document no longer has.
    d.store();
    fs::write(
        d.path("tasks.obi.json"),
        d.sample().replace("\"httpApi\"", "\"restApi\""),
    )
    .unwrap();
    list("tasks.obi.json", Some("httpApi")).exact(
        0,
        "DOCUMENT         SOURCE    STALE   MEMBERS\ntasks.obi.json   httpApi   yes     apiKey\n",
        "hint: ob context remove tasks.obi.json httpApi removes stale context, which no call uses\n",
    );
    remove("tasks.obi.json", "httpApi").exact(
        0,
        "",
        "removed the context stored for tasks.obi.json httpApi\n",
    );
    fs::write(d.path("tasks.obi.json"), d.sample()).unwrap();
    // Nothing stored, for a source the document has.
    remove("tasks.obi.json", "httpApi").exact(
        0,
        "",
        "already absent: context for tasks.obi.json httpApi\n",
    );
    let empty = "DOCUMENT   SOURCE   STALE   MEMBERS\n";
    list("tasks.obi.json", Some("httpApi")).exact(0, empty, "");
    list("tasks.obi.json", None).exact(0, empty, "");
    // A mistyped source.
    remove("tasks.obi.json", "htpApi").exact(2, "", mistyped);
    list("tasks.obi.json", Some("htpApi")).exact(2, "", mistyped);
    // A missing file.
    remove("nope.json", "api").exact(2, "", missing);
    list("nope.json", Some("api")).exact(2, "", missing);
    list("nope.json", None).exact(2, "", missing);
    // A document ob cannot read, in the sentence and code every command
    // gives one, given a source or not, and by ob context set too.
    fs::write(d.path("bad.obi.json"), "{not json").unwrap();
    let unreadable = "error: cannot read bad.obi.json as an OpenBindings document (ERR_DOCUMENT_UNREADABLE)\n  bad.obi.json:1:2: OBI-01: the text is not JSON: expected a quoted object member name\nhint: correct the reported JSON or give the path to a valid document. ob validate bad.obi.json lists the findings\n";
    remove("bad.obi.json", "api").exact(2, "", unreadable);
    list("bad.obi.json", Some("api")).exact(2, "", unreadable);
    list("bad.obi.json", None).exact(2, "", unreadable);
    d.run(&["context", "set", "bad.obi.json", "api", "-"], "{}")
        .exact(2, "", unreadable);
    // A document of another OpenBindings line is refused, as every command
    // but ob show refuses one (R2), and as the pages' exit 3 says.
    fs::write(
        d.path("future.obi.json"),
        d.sample().replacen("\"0.2.0\"", "\"0.3.0\"", 1),
    )
    .unwrap();
    for run in [
        remove("future.obi.json", "httpApi"),
        list("future.obi.json", Some("httpApi")),
        list("future.obi.json", None),
    ] {
        run.exact(
            3,
            "",
            "error: future.obi.json declares OpenBindings 0.3.0, outside the 0.2 line this ob reads, \
             so it is not checked (ERR_UNSUPPORTED_VERSION)\n\
             hint: ob help documents says which versions this ob reads\n",
        );
    }
}
#[test]
fn service_errors_say_where_the_problem_is_and_what_to_do() {
    let d = Dir::new();
    let set = |doc: &str, source: &str| d.run(&["context", "set", doc, source, "-"], "{}");
    set("missing.json", "httpApi").exact(
        2,
        "",
        "error: missing.json does not exist (ERR_DOCUMENT_UNREADABLE)\nhint: check the path, or run ob init missing.json to start a new document\n",
    );
    set("tasks.obi.json", "htpApi").exact(
        2,
        "",
        "error: no source named \"htpApi\" in tasks.obi.json\nhint: did you mean httpApi?\n",
    );
    // A name close to none: the sources there are to store context for.
    let unknown = "error: no source named \"billing\" in tasks.obi.json; it has 2 sources\n  httpApi\n  mcpServer\n";
    set("tasks.obi.json", "billing").exact(2, "", &format!("{unknown}hint: ob source add tasks.obi.json billing --from <description> adds the source before you set its context\n"));
    // consumer F10, C1, C2: remove names a source as set does, and
    // nothing stored for a source the document has is already absent
    // (choice 73).
    d.run(&["context", "remove", "tasks.obi.json", "billing"], "")
        .exact(2, "", unknown);
    d.run(&["context", "remove", "tasks.obi.json", "htpApi"], "")
        .exact(
            2,
            "",
            "error: no source named \"htpApi\" in tasks.obi.json\nhint: did you mean httpApi?\n",
        );
    d.run(&["context", "remove", "tasks.obi.json", "httpApi"], "")
        .exact(
            0,
            "",
            "already absent: context for tasks.obi.json httpApi\n",
        );
    fs::write(
        d.path("unbound.obi.json"),
        r#"{"openbindings":"0.2.0","operations":{}}"#,
    )
    .unwrap();
    set("unbound.obi.json", "billing").exact(
        2,
        "",
        "error: no source named \"billing\" in unbound.obi.json; it has no sources\nhint: ob source add unbound.obi.json billing --from <description> adds the source before you set its context\n",
    );
    // consumer C7: a binding of another operation gets the next step, the
    // call through each of the operation's own bindings.
    d.invoke(&["createTask", "--binding", "listTasks.http"]).exact(
        2,
        "",
        "error: listTasks.http is a binding of listTasks, not of createTask (ERR_BINDING_NOT_FOUND)\nhint: ob invoke tasks.obi.json createTask --binding createTask.http\n",
    );
    fs::write(d.path("ci-context.json"), r#"{"other":"fixture"}"#).unwrap();
    d.invoke(&["listTasks", "--context", "@ci-context.json"]).exact(
        3,
        "",
        &format!(
            "using binding listTasks.http\nerror: listTasks.http needs more context for httpApi: The Tasks API needs an access token or an API key. (CONTEXT_REQUIRED)\nhint: ob invoke tasks.obi.json listTasks --context {} --preflight prints what to supply; correct the object in ci-context.json\n",
            at("ci-context.json")
        ),
    );
    let preflight = d.invoke(&["listTasks", "--context", "@ci-context.json", "--preflight"]);
    assert_eq!(preflight.code, 3);
    assert_eq!(
        preflight.err,
        "error: listTasks.http needs more context for httpApi: The Tasks API needs an access token or an API key. (CONTEXT_REQUIRED)\nhint: the schema above describes the object to supply; correct the object in ci-context.json\n"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        d.store();
        let store = d.path("config/contexts");
        fs::set_permissions(&store, fs::Permissions::from_mode(0o755)).unwrap();
        let shown = store.to_str().unwrap();
        d.invoke(&["listTasks"]).exact(
            2,
            "",
            &format!("using binding listTasks.http\nerror: {shown} is open to other users; the context store must allow only its owner\nhint: chmod 700 {shown}\n"),
        );
        fs::set_permissions(&store, fs::Permissions::from_mode(0o700)).unwrap();
        d.invoke(&["listTasks"])
            .exact(0, LIST, "using binding listTasks.http\n");
    }
}
#[test]
fn the_deadline_stops_while_a_person_answers() {
    let d = Dir::new();
    d.echo("region", "fixture.echo", "");
    let r = terminal_answering_after(
        &d,
        0.6,
        &["invoke", "echo", "echo", "--timeout", "300ms"],
        &[("  region: ", "eu-west"), ("[Y/n] ", "n")],
    );
    assert_eq!((r.code, r.out.as_str()), (0, "\"eu-west\"\n"), "{}", r.err);
    // As above: a deadline that passes during the call, not during the read.
    d.echo("wait", "fixture.echo", "");
    let timed = d.run(&["invoke", "echo", "echo", "--timeout", "2s"], "");
    assert_eq!(timed.code, 1, "{}", timed.err);
}
/// e2e3 consumer F6: an inline --input that is not JSON is a bad argument
/// with a hint: the word as a JSON string, or @ before a file of that name.
#[test]
fn an_inline_input_that_is_not_json_hints_a_string_or_a_file() {
    let d = Dir::new();
    d.echo("echo", "fixture.echo", r#""input":{"type":"string"}"#);
    fs::write(d.path("t1.json"), "\"t1\"").unwrap();
    let file = format!("--input {} reads the file", at("t1.json"));
    for (argument, hint) in [
        ("t1", r#"--input '"<text>"' gives a JSON string"#),
        ("t1.json", &file),
    ] {
        d.run(&["invoke", "echo", "echo", "--input", argument], "")
            .exact(
                2,
                "",
                &format!(
                    "error: --input is not JSON: expected true, false or null at byte 1\nhint: {hint}\n"
                ),
            );
    }
    // newcomer F11: given once, the option alone, since "--input 1" reads as
    // the value 1; repeated, its place among the --input arguments.
    d.run(
        &["invoke", "echo", "echo", "--input", "\"a\"", "--input", "t1"],
        "",
    )
    .exact(
        2,
        "",
        "error: --input 2 is not JSON: expected true, false or null at byte 1\nhint: --input '\"<text>\"' gives a JSON string\n",
    );
}

/// Two sources of one kind, written in an order that is not their keys'
/// order, so document order (STYLE S12) shows.
const TWO: &str = r#"{"openbindings":"0.2.0","operations":{"echo":{}},"sources":{"zeta":{"kind":"fixture.echo"},"alpha":{"kind":"fixture.echo"}},"bindings":{"echo.zeta":{"operation":"echo","source":"zeta","data":"echo"},"echo.alpha":{"operation":"echo","source":"alpha","data":"echo"}}}"#;
/// A key that names no binding of the operation lists the bindings, in
/// document order, when none is close; a close one gets its did-you-mean;
/// a source's key gets the operation's binding through that source
/// (newcomer #25, consumer F1). The selection error lists them in document
/// order too (consumer C10).
#[test]
fn a_binding_name_that_identifies_nothing_lists_suggests_or_maps_a_source() {
    let d = Dir::new();
    fs::write(d.path("two"), TWO).unwrap();
    let call = |extra: &[&str]| {
        let mut args = vec!["invoke", "two", "echo"];
        args.extend(extra);
        d.run(&args, "")
    };
    let rows = "  echo.zeta    zeta    fixture.echo\n  echo.alpha   alpha   fixture.echo\n";
    call(&["--binding", "nope"]).exact(
        2,
        "",
        &format!("error: echo has no binding named \"nope\" (ERR_BINDING_NOT_FOUND)\n{rows}"),
    );
    // A source's key names the operation's one binding through it (choice
    // 65), where it used to get a did-you-mean naming that binding.
    let alpha = call(&["--binding", "alpha"]);
    assert_eq!(
        (alpha.code, alpha.err.as_str()),
        (0, "using binding echo.alpha\n")
    );
    call(&["--binding", "echo.zeat"]).exact(
        2,
        "",
        "error: echo has no binding named \"echo.zeat\" (ERR_BINDING_NOT_FOUND)\nhint: did you mean echo.zeta?\n",
    );
    // consumer F8: a source's key is a --binding too, so a misspelt one
    // gets the close source key, not the list.
    call(&["--binding", "zeat"]).exact(
        2,
        "",
        "error: echo has no binding named \"zeat\" (ERR_BINDING_NOT_FOUND)\nhint: did you mean zeta?\n",
    );
    call(&["--input", "1"]).exact(
        3,
        "",
        &format!("error: echo has 2 bindings this ob can invoke; choose one with --binding (ERR_BINDING_SELECTION_REQUIRED)\n{rows}hint: ob invoke two echo --binding echo.zeta --input '<value>'\nhint: ob invoke two echo --binding echo.alpha --input '<value>'\n"),
    );
}
#[test]
fn a_successful_call_with_a_deadline_skips_the_other_binding_check() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("two.obi.json");
    fs::write(&path, TWO).unwrap();
    let context = dir.path().join("context.json");
    fs::write(&context, "{}").unwrap();
    let args = commands::root()
        .try_get_matches_from([
            "ob",
            "invoke",
            path.to_str().unwrap(),
            "echo",
            "--binding",
            "echo.zeta",
            "--context",
            &format!("@{}", context.display()),
            "--timeout",
            "30s",
        ])
        .unwrap();
    let (_, invoke) = args.subcommand().unwrap();
    let registry = || {
        let mut registry = crate::kinds::Registry::default();
        let provider = kinds::registry()
            .for_invoke("fixture.echo")
            .unwrap()
            .clone();
        registry.register(provider.with_binding_check(std::rc::Rc::new(|_, key| {
            assert_ne!(
                key, "echo.alpha",
                "checked an alternative on a successful call"
            );
            crate::kinds::BindingCheck::Met
        })));
        registry
    };
    assert_eq!(
        service::run_using(
            command_id::CommandId::Invoke,
            invoke,
            registry,
            &crate::output::Warnings::default()
        )
        .unwrap()
        .unwrap(),
        0
    );
}
/// A binding that could not reach its service sent nothing, so the hint
/// gives the call through each other binding ob can invoke (consumer F14).
#[test]
fn an_unreachable_binding_names_the_operations_other_bindings() {
    let d = Dir::new();
    fs::write(d.path("ctx.json"), r#"{"apiKey":"fixture-key"}"#).unwrap();
    fs::write(
        d.path("two"),
        r#"{"openbindings":"0.2.0","operations":{"echo":{}},"sources":{"api":{"kind":"fixture.echo"},"local":{"kind":"fixture.echo"}},"bindings":{"echo.api":{"operation":"echo","source":"api","data":"unsent"},"echo.local":{"operation":"echo","source":"local","data":"echo"}}}"#,
    )
    .unwrap();
    let unsent = "echo.api could not reach its service: the call was not sent to https://api.test: connection or TLS establishment failed (ERR_EXECUTION_FAILED)";
    d.run(
        &[
            "invoke", "two", "echo", "--binding", "echo.api", "--context", "@ctx.json", "--input",
            "1",
        ],
        "",
    )
    .exact(
        2,
        "",
        &format!("using binding echo.api\nerror: {unsent}\nhint: ob invoke two echo --binding echo.local --input '<value>' calls it through source local\n"),
    );
    // A binding through the same source keeps the context and the
    // confirmation; one through another source gets neither, and every other
    // option is kept as given (panel g9, S1).
    fs::write(
        d.path("two"),
        r#"{"openbindings":"0.2.0","operations":{"echo":{}},"sources":{"api":{"kind":"fixture.echo"},"local":{"kind":"fixture.echo"}},"bindings":{"echo.api":{"operation":"echo","source":"api","data":"unsent"},"echo.api2":{"operation":"echo","source":"api","data":"unsent"},"echo.local":{"operation":"echo","source":"local","data":"echo"}}}"#,
    )
    .unwrap();
    d.run(
        &[
            "invoke", "two", "echo", "--binding", "echo.api", "--context", "@ctx.json", "--input",
            "1", "--timeout", "1m30s", "--frames", "--yes",
        ],
        "",
    )
    .exact(
        2,
        "{\"kind\":\"error\",\"binding\":\"echo.api\",\"error\":{\"code\":\"ERR_EXECUTION_FAILED\"}}\n",
        &format!(
            "using binding echo.api\nerror: {unsent}\nhint: ob invoke two echo --binding echo.api2 --input '<value>' --context {} --yes --frames --timeout 1m30s calls it through source api\nhint: ob invoke two echo --binding echo.local --input '<value>' --frames --timeout 1m30s calls it through source local\n",
            at("ctx.json")
        ),
    );
}
#[test]
fn a_timeout_reported_by_the_provider_offers_the_other_binding() {
    let d = Dir::new();
    fs::write(d.path("two"), r#"{"openbindings":"0.2.0","operations":{"echo":{}},"sources":{"api":{"kind":"fixture.reporting"}},"bindings":{"first":{"operation":"echo","source":"api","data":"attempt-timeout"},"second":{"operation":"echo","source":"api"}}}"#).unwrap();
    let result = d.run(
        &["invoke", "two", "echo", "--binding", "first", "-Fjson"],
        "",
    );
    let report: serde_json::Value =
        serde_json::from_str(result.err.lines().last().unwrap()).unwrap();
    assert_eq!(report["mayHaveTakenEffect"], false);
    assert_eq!(report["candidates"], serde_json::json!(["second"]));
}

/// A hint that gives the call again with a binding chosen keeps every other
/// option, so a preflight never becomes a call (STYLE S6; panel g9, S1). A
/// selection refusal keeps the context and the confirmation; a hint through
/// a source the command did not name leaves both out, since they were given
/// for the source it named.
#[test]
fn a_hint_that_gives_the_call_again_keeps_its_options() {
    let d = Dir::new();
    fs::write(d.path("ctx.json"), r#"{"apiKey":"fixture-key"}"#).unwrap();
    let mut doc: serde_json::Value = serde_json::from_str(d.sample()).unwrap();
    doc["bindings"]["createTask.http2"] = doc["bindings"]["createTask.http"].clone();
    fs::write(d.path("tasks.obi.json"), doc.to_string()).unwrap();
    let hints = |operation: &str, extra: &[&str]| -> Vec<String> {
        let mut args = vec![operation, "--input", r#"{"title":"Plan"}"#];
        args.extend(["--context", "@ctx.json", "--timeout", "1s", "--yes"]);
        args.extend(extra);
        let run = d.invoke(&args);
        run.err
            .lines()
            .filter_map(|line| line.strip_prefix("hint: ob invoke tasks.obi.json "))
            .map(str::to_owned)
            .collect()
    };
    // An inline value is a placeholder, since it may hold a secret.
    let input = "--input '<value>'";
    let context = at("ctx.json");
    // No binding named, and several through the source named.
    for named in [&[][..], &["--binding", "httpApi"]] {
        assert_eq!(
            hints("createTask", &[named, &["--preflight"]].concat()),
            ["createTask.http", "createTask.http2"].map(|binding| format!(
                "createTask --binding {binding} {input} --context {context} --yes --preflight --timeout 1s"
            )),
        );
    }
    // A binding this ob cannot invoke: the call goes through another source.
    assert_eq!(
        hints("createTask", &["--binding", "createTask.mcp", "--frames"]),
        ["createTask.http", "createTask.http2"]
            .map(|binding| format!("createTask --binding {binding} {input} --frames --timeout 1s")),
    );
    // Another operation's binding: the operation's own, through the same source.
    assert_eq!(
        hints("createTask", &["--binding", "listTasks.http"]),
        ["createTask.http", "createTask.http2"].map(|binding| format!(
            "createTask --binding {binding} {input} --context {context} --yes --timeout 1s"
        )),
    );
}
/// ob context set replaces the stored object, so a hint that sends a call
/// with stored context there says what that object lacks of what the
/// challenge requires, and names the members it holds that the challenge
/// does not ask for, as such, never as ones to keep (consumer F3, C8;
/// panel g16 Opus 3).
#[test]
fn a_challenge_with_context_stored_names_the_members_set_would_drop() {
    let d = Dir::new();
    d.echo("region", "fixture.echo", "");
    d.run(&["context", "set", "echo", "s", "-"], r#"{"apiKey":"k"}"#)
        .exact(0, "", "stored context for echo s\n");
    d.run(&["invoke", "echo", "echo"], "").exact(
        3,
        "",
        "using binding b\nerror: b needs more context for s: Choose a region. (CONTEXT_REQUIRED)\nhint: ob invoke echo echo --preflight prints what to supply; ob context set echo s - stores it in place of the stored object, which lacks region, and holds apiKey, a member this challenge does not ask for\n",
    );
    d.echo("challenge", "fixture.echo", "");
    d.run(
        &["context", "set", "echo", "s", "-"],
        r#"{"region":"eu","zone":"a"}"#,
    )
    .exact(
        0,
        "",
        "stored context for echo s; added 2 members: region, zone; removed 1 member: apiKey\nthis sign-in counts for echo as it is now. These calls are not what they were for the one before:\n  \"echo\": the binding \"b\" has data \"challenge\", and not \"region\"\n",
    );
    let r = d.run(&["invoke", "echo", "echo", "--preflight"], "");
    assert_eq!(r.code, 3, "{}", r.err);
    assert!(r.err.ends_with(
        "hint: supply it with ob context set echo s - (an object the schema above describes, in place of the stored object, which lacks accessToken or apiKey, and holds region and zone, members this challenge does not ask for), or for one call with --context @FILE\n"
    ), "{}", r.err);
    // A member the challenge's schema describes is asked for again, so it is
    // not one to keep, whatever is stored for it (choice 75).
    d.echo("pin", "fixture.echo", "");
    for (stored, invoke, preflight) in [
        (
            r#"{"pin":null,"extra":"x"}"#,
            ", which lacks count, and holds extra, a member this challenge does not ask for",
            ", in place of the stored object, which lacks count, and holds extra, a member this challenge does not ask for",
        ),
        (
            r#"{"pin":null}"#,
            ", which lacks count",
            ", in place of the stored object, which lacks count",
        ),
    ] {
        let set = d.run(&["context", "set", "echo", "s", "-"], stored);
        assert_eq!(set.code, 0, "{}", set.err);
        d.run(&["invoke", "echo", "echo"], "").exact(
            3,
            "",
            &format!("using binding b\nerror: b needs more context for s: Unlock the device. (CONTEXT_REQUIRED)\nhint: ob invoke echo echo --preflight prints what to supply; ob context set echo s - stores it in place of the stored object{invoke}\n"),
        );
        let r = d.run(&["invoke", "echo", "echo", "--preflight"], "");
        assert_eq!(r.code, 3, "{}", r.err);
        assert!(r.err.ends_with(&format!(
            "hint: supply it with ob context set echo s - (an object the schema above describes{preflight}), or for one call with --context @FILE\n"
        )), "{}", r.err);
    }
    // Context given for the one call is not what set would replace.
    d.echo("challenge", "fixture.echo", "");
    fs::write(d.path("one.json"), r#"{"region":"eu"}"#).unwrap();
    let r = d.run(&["invoke", "echo", "echo", "--context", "@one.json"], "");
    assert!(!r.err.contains("stored object"), "{}", r.err);
}
/// An empty table cell is - (STYLE S8), also for a stored object with no
/// members (consumer C11).
#[test]
fn context_list_removes_url_userinfo_but_keeps_the_record_address() {
    let d = Dir::new();
    let doc = "tasks copy.obi.json";
    let source = "httpApi";
    fs::write(
        d.path(doc),
        serde_json::json!({
            "openbindings":"0.2.0",
            "sources":{(source):{"kind":openbindings_openapi::KIND_31}},
            "operations":{"read":{}},
            "bindings":{"read.http":{"source":source,"operation":"read","data":{"path":"/","method":"get"}}}
        }).to_string(),
    ).unwrap();
    let context = r#"{
        "credentials": {
            "https://first-user:first-password@api.example.test":{"bear":"private-token"},
            "https://second-user:second-password@api.example.test":{"key":"private-token"},
            "https://api.example.test":{"other":"private-token"},
            "https://api.example.test [userinfo removed]":{"literal":"private-token"}
        },
        "https://top-user:top-password@metadata.example.test/": {
            "//nested-user:nested-password@nested.example.test":{"field":"private-token"}
        },
        "see https://public.example.test/ or https://note-user:note-password@notes.example.test/":null,
        "server":{"variables":{"https://public-user:public-password@variables.example.test":"red"}}
    }"#;
    assert_eq!(
        d.run(&["context", "set", doc, source, "-"], context).code,
        0
    );
    let choice =
        r#"{"server":{"variables":{"https://op-user:op-password@operation.example.test":"blue"}}}"#;
    assert_eq!(
        d.run(
            &["context", "set", doc, source, "--operation", "read", "-"],
            choice
        )
        .code,
        0
    );
    let text = d.run(&["context", "list", doc, source], "");
    let json = d.run(&["context", "list", doc, source, "-F", "json"], "");
    for run in [&text, &json] {
        assert_eq!(run.code, 0);
        assert!(run.out.contains("userinfo removed"));
        assert!(!run.out.contains("-user"));
        assert!(!run.out.contains("-password"));
        assert!(!run.out.contains("private-token"));
        assert!(run.err.contains(&format!(
            "ob context remove {} {source}",
            crate::text::document_argument(doc)
        )));
        assert!(!run.err.contains("-password"));
    }
    assert!(
        text.out
            .contains("metadata.example.test [userinfo removed]")
    );
    assert!(text.out.contains("nested.example.test [userinfo removed]"));
    assert!(text.out.contains("<URL> [userinfo removed]"));
    let report: serde_json::Value = serde_json::from_str(&json.out).unwrap();
    let entry = &report["contexts"][0];
    let credentials = entry["context"]["credentials"].as_object().unwrap();
    assert_eq!(credentials.len(), 4);
    let masked = serde_json::json!({"masked":true});
    assert!(credentials.values().any(|value| value["bear"] == masked));
    assert!(credentials.values().any(|value| value["key"] == masked));
    assert_eq!(credentials["https://api.example.test"]["other"], masked);
    assert_eq!(
        credentials["https://api.example.test [userinfo removed]"]["literal"],
        masked
    );
    assert_eq!(
        entry["context"]["https://metadata.example.test [userinfo removed]"]["//nested.example.test [userinfo removed]"]
            ["field"],
        masked,
    );
    assert_eq!(
        entry["context"]["server"]["variables"]["https://variables.example.test [userinfo removed]"],
        "red"
    );
    assert_eq!(
        entry["choices"]["read"]["server"]["variables"]["https://operation.example.test [userinfo removed]"],
        "blue"
    );
    assert_eq!(entry["source"], source);
    assert_eq!(entry["context"]["<URL> [userinfo removed]"], masked);
    assert_eq!(
        d.stored_json(doc, source),
        serde_json::from_str::<serde_json::Value>(context).unwrap()
    );
    let replace = d.run(
        &[
            "context",
            "set",
            entry["document"].as_str().unwrap(),
            entry["source"].as_str().unwrap(),
            "-",
        ],
        r#"{"ready":true}"#,
    );
    assert_eq!(replace.code, 0, "{}", replace.err);
    assert!(!replace.err.contains("-password"));
    assert_eq!(
        d.stored_json(doc, source),
        serde_json::json!({"ready":true})
    );
    assert_eq!(d.run(&["context", "remove", doc, source], "").code, 0);
    assert!(d.stored(doc, source).is_none());
}

#[test]
fn context_list_shows_a_dash_for_an_object_with_no_members() {
    let d = Dir::new();
    d.echo("echo", "fixture.echo", "");
    d.run(&["context", "set", "echo", "s", "-"], "{}")
        .exact(0, "", "stored context for echo s\n");
    d.run(&["context", "list"], "").exact(
        0,
        "DOCUMENT   SOURCE   STALE   MEMBERS\necho       s        no      -\n",
        "",
    );
}
/// An origin that publishes no OBI is a definite answer (R1, exit 1), and
/// invoke says that the call was not sent, since its exit 1 otherwise means a
/// call that may have taken effect (consumer F12, C14).
#[test]
fn invoke_of_an_origin_that_publishes_nothing_says_nothing_was_sent() {
    let d = Dir::new();
    d.run(&["invoke", "https://www.example.com", "listTasks"], "")
        .exact(
            1,
            "",
            "error: no OBI is published at https://www.example.com: its well-known path https://www.example.com/.well-known/openbindings answered 404 Not Found, so the call was not sent (ERR_NO_OBI_PUBLISHED)\nhint: give the document's final URL or a local document file\n",
        );
}
/// A context store ob cannot write or read is named in STYLE S4's form,
/// with where its directory came from when OB_CONFIG_DIR chose it, as the
/// delegate store says it (ci F7), never a bare "permission denied".
#[cfg(unix)]
#[test]
fn a_context_store_ob_cannot_write_is_named_with_where_it_came_from() {
    use std::os::unix::fs::PermissionsExt;
    let d = Dir::new();
    let mode = |path: &Path, mode| {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    };
    let config = d.path("config");
    let store = config.join("contexts");
    fs::create_dir(&config).unwrap();
    mode(&config, 0o555);
    d.run(
        &["context", "set", "tasks.obi.json", "httpApi", "-"],
        r#"{"apiKey":"k"}"#,
    )
    .exact(
        2,
        "",
        &format!(
            "error: cannot write {}: permission denied\nhint: OB_CONFIG_DIR chose {}; point it at a directory ob can write\n",
            store.display(),
            config.display()
        ),
    );
    mode(&config, 0o755);
    d.store();
    mode(&store, 0o000);
    let r = d.run(&["context", "list"], "");
    mode(&store, 0o700);
    r.exact(
        2,
        "",
        &format!(
            "error: cannot read {}: permission denied\nhint: OB_CONFIG_DIR chose {}; point it at a directory ob can read\n",
            store.display(),
            config.display()
        ),
    );
}

/// The clock is paused, and jumps to whatever comes next.
#[test]
fn a_graph_has_a_limit_of_time_and_the_caller_can_set_another() {
    let d = Dir::new();
    let call = |feed: &str, given: &str, more: &[&str]| {
        let document = serde_json::json!({
            "openbindings": "0.2.0",
            "operations": {"watch": {}, "feed": {}},
            "sources": {
                "echo": {"kind": "fixture.echo"},
                "identity": {"kind": "local.jsonata.r2"},
                "graph": {"kind": "local.operation-graph.r1"}
            },
            "bindings": {"watch.graph": {"operation": "watch", "source": "graph", "data": {
                "nodes": {"feed": {"operation": "feed"}},
                "edges": [["$input", "feed"], ["feed", "$output"]]
            }}}
        });
        let mut document = document;
        document["bindings"]["feed.it"] = match feed {
            "echo" => serde_json::json!({
                "operation": "feed", "source": "echo", "data": "take-and-wait"
            }),
            "identity" => serde_json::json!({"operation":"feed", "source":"identity", "data":"$"}),
            _ => unreachable!(),
        };
        fs::write(d.path("graph.obi.json"), document.to_string()).unwrap();
        let words = ["invoke", "graph.obi.json", "watch", "-F", "json"];
        let mut command = d.command(&[&words[..], more].concat());
        let _ = fs::remove_file(d.path("begun"));
        let begun = if feed == "echo" { "begun" } else { "" };
        command.env("OB_SERVICE_FIXTURE_PAUSED", begun);
        // Its input stays open until it has ended.
        let mut child = command.spawn().unwrap();
        let mut input = child.stdin.take().unwrap();
        input.write_all(given.as_bytes()).unwrap();
        // Of the real clock, on which it takes a moment.
        let began = std::time::Instant::now();
        while child.try_wait().unwrap().is_none() {
            if began.elapsed() > std::time::Duration::from_secs(60) {
                child.kill().unwrap();
                let run = Run::from_output(child.wait_with_output().unwrap());
                panic!(
                    "ob goes on, with {feed} and {more:?}: {}{}",
                    run.out, run.err
                );
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let run = Run::from_output(child.wait_with_output().unwrap());
        drop(input);
        let end = run.err.lines().last().map(serde_json::from_str);
        let end: Option<serde_json::Value> = end.and_then(Result::ok);
        let end = end.unwrap_or_else(|| panic!("{}", run.err));
        let message = end["message"].as_str().unwrap().to_owned();
        let code = end["code"].as_str().unwrap().to_owned();
        (run.code, code, message, end["graph"].clone())
    };
    let may_have_acted = serde_json::json!({"feed": {"mayHaveActed": 1}});

    // The limit is of ob: a step was at work, so the graph has failed.
    let (status, code, message, report) = call("echo", "", &["--input", "7"]);
    assert_eq!(
        (status, &*code),
        (1, "openbindings.operation-graph.failed"),
        "{message}"
    );
    assert_eq!(
        (&report["cause"], &report["calls"]),
        (&"host".into(), &may_have_acted)
    );
    assert!(
        message.contains("24 hours") && message.contains("--timeout 72h"),
        "{message}"
    );

    // A step that takes one value waits for the end of the input, as another value could
    // come. So none began, and nothing was done.
    let (status, code, message, report) = call("identity", "7\n", &["--input", "-"]);
    assert_eq!((status, &*code), (3, "ERR_REFUSED"), "{message}");
    assert_eq!(
        (&report["cause"], report.get("calls")),
        (&"host".into(), None)
    );
    assert!(
        message.contains("24 hours") && message.contains("--timeout 72h"),
        "{message}"
    );

    // With one of the caller, shorter or longer, only that one counts. Whoever set it
    // has cancelled then, as with every other call.
    for limit in ["2h", "48h"] {
        let (status, code, message, report) =
            call("echo", "", &["--input", "7", "--timeout", limit]);
        assert_eq!((status, &*code), (1, "ERR_CANCELLED"), "{message}");
        assert_eq!(
            (&report["cause"], &report["calls"]),
            (&"cancelled".into(), &may_have_acted)
        );
        assert!(
            message.contains(&format!("the {limit} deadline")),
            "{message}"
        );
        assert!(!message.contains("24 hours"), "{message}");
    }
}

/// Steps that take several values from someone who is still giving are all open at the
/// same time. ob has 16 places, half as many inside each program around it but at least 2,
/// and refuses a graph that needs one more (OG-032).
#[test]
fn a_graph_that_needs_more_open_steps_than_ob_has_begins_none() {
    let d = Dir::new();
    let depths = [("0", 16), ("1", 8), ("2", 4), ("3", 2), ("4", 2)];
    let cases = depths.map(|(inside, places)| [(inside, places, 0), (inside, places, 1)]);
    for (inside, places, over) in cases.into_iter().flatten() {
        let steps = places + over;
        let (mut nodes, mut edges) = (serde_json::json!({}), Vec::new());
        for step in 1..=steps {
            let name = format!("s{step}");
            nodes[&name] = serde_json::json!({"operation":"join"});
            edges.extend([["$input".into(), name.clone()], [name, "$output".into()]]);
        }
        let document = serde_json::json!({
            "openbindings": "0.2.0",
            "operations": {"all": {}, "join": {}},
            "sources": {
                "echo": {"kind": "fixture.echo"},
                "graph": {"kind": "local.operation-graph.r1"}
            },
            "bindings": {
                "join.echo": {"operation": "join", "source": "echo", "data": "gather"},
                "all.graph": {"operation": "all", "source": "graph", "data": {
                    "nodes": nodes, "edges": edges
                }}
            }
        });
        fs::write(d.path("graph.obi.json"), document.to_string()).unwrap();
        let words = ["invoke", "graph.obi.json", "all", "--input", "-"];
        let mut command = d.command(&words);
        let mut child = command.env("OB_PROGRAM_DEPTH", inside).spawn().unwrap();
        let mut input = child.stdin.take().unwrap();
        input.write_all(b"7\n8\n").unwrap();
        drop(input);
        let run = Run::from_output(child.wait_with_output().unwrap());
        let gathered = fs::remove_file(d.path("gathered")).is_ok();
        if over == 0 {
            assert_eq!((run.code, gathered), (0, true), "{}", run.err);
            assert_eq!(run.out, "[7,8]\n".repeat(places));
            continue;
        }
        assert_eq!((run.code, &*run.out, gathered), (3, "", false));
        let says = format!(
            "it can need {steps} calls that are open at the same time, and {places} are allowed. Let fewer branches lead to the same step, have fewer graphs side by side, or make several graphs of it and call one after another"
        );
        assert!(run.err.contains(&says), "{}", run.err);
    }
}

/// The look takes a day here, on a clock that jumps.
#[test]
fn a_look_at_a_graph_has_a_limit_of_time() {
    let d = Dir::new();
    let document = serde_json::json!({
        "openbindings": "0.2.0",
        "operations": {"all": {}, "step": {}},
        "sources": {
            "echo": {"kind": "fixture.echo"},
            "graph": {"kind": "local.operation-graph.r1"}
        },
        "bindings": {
            "step.echo": {"operation": "step", "source": "echo", "data": "gather"},
            "all.graph": {"operation": "all", "source": "graph", "data": {
                "nodes": {"step": {"operation": "step"}},
                "edges": [["$input", "step"], ["step", "$output"]]
            }}
        }
    });
    fs::write(d.path("graph.obi.json"), document.to_string()).unwrap();
    let call = |more: &[&str]| {
        let words = ["invoke", "graph.obi.json", "all", "-F", "json"];
        let mut command = d.command(&[&words[..], more].concat());
        command.env("OB_SERVICE_FIXTURE_PAUSED", "look");
        let run = Run::from_output(command.output().unwrap());
        let end = run.err.lines().last().map(serde_json::from_str);
        let end: Option<serde_json::Value> = end.and_then(Result::ok);
        let end = end.unwrap_or_else(|| panic!("{}{}", run.out, run.err));
        assert!(!d.path("gathered").exists(), "no step begins");
        (run.code, end)
    };
    for how in [&["--input", "7"][..], &["--preflight"]] {
        let (status, end) = call(how);
        assert_eq!((status, &end["code"]), (3, &"ERR_REFUSED".into()), "{end}");
        let said = end.to_string();
        assert!(
            said.contains("2 minutes") && said.contains("--timeout 10m"),
            "{said}"
        );
    }
    // The caller's own limit is the only one then. Status 2: the call was not sent.
    let (status, end) = call(&["--input", "7", "--timeout", "2h"]);
    assert_eq!(status, 2, "{end}");
    assert_eq!(end["code"], "ERR_CANCELLED", "{end}");
    let message = end["message"].as_str().unwrap();
    assert!(message.contains("the 2h deadline"), "{message}");
}

/// Even with --yes a remote graph cannot start a local program. A late disclosure
/// preserves completed work and stops the prohibited step.
#[test]
fn a_step_runs_nothing_that_was_not_named_before_the_first_one() {
    let d = Dir::new();
    let write = |kind: &str| {
        let document = serde_json::json!({
            "openbindings": "0.2.0",
            "operations": {"all": {}, "first": {}, "then": {}},
            "sources": {
                "echo": {"kind": "fixture.echo"},
                "s": {"kind": kind},
                "graph": {"kind": "local.operation-graph.r1"}
            },
            "bindings": {
                "first.echo": {"operation": "first", "source": "echo", "data": "gather"},
                "then.s": {"operation": "then", "source": "s", "data": "echo"},
                "all.graph": {"operation": "all", "source": "graph", "data": {
                    "nodes": {"first": {"operation": "first"}, "then": {"operation": "then"}},
                    "edges": [["$input", "first"], ["first", "then"], ["then", "$output"]]
                }}
            }
        });
        fs::write(d.path("echo"), document.to_string()).unwrap();
    };
    let call = |document: &str, more: &[&str]| {
        let words = ["invoke", document, "all", "--input", "7", "-F", "json"];
        let run = d.run(&[&words[..], more].concat(), "");
        let report = run.err.lines().last().map(serde_json::from_str);
        let report: Option<serde_json::Value> = report.and_then(Result::ok);
        let gathered = fs::remove_file(d.path("gathered")).is_ok();
        (run, report.unwrap_or_default()["graph"].take(), gathered)
    };
    write("fixture.late");
    // Nobody asks about a file.
    let (run, _, _) = call("echo", &[]);
    assert_eq!((run.code, &*run.out), (0, "[7]\n"), "{}", run.err);
    let (run, mut report, _) = call(ECHO_URL, &["--yes"]);
    assert_eq!((run.code, &*run.out), (1, ""), "{}", run.err);
    let message = report.as_object_mut().unwrap().remove("message");
    assert!(message.unwrap().as_str().unwrap().contains("then.s"));
    assert_eq!(
        report,
        serde_json::json!({"cause": "host", "node": "then", "calls": {"first": {"completed": 1}}})
    );

    // When known before the graph starts, even the first step cannot run.
    write("fixture.exec");
    for args in [&[][..], &["--yes"]] {
        let (run, _, gathered) = call(ECHO_URL, args);
        assert_eq!((run.code, gathered), (3, false), "{}", run.err);
        assert!(
            run.err.contains("from an address ob starts no program"),
            "{}",
            run.err
        );
    }
    let (run, _, gathered) = call(&d.saved("exec"), &[]);
    assert_eq!(
        (run.code, &*run.out, gathered),
        (0, "[7]\n", true),
        "{}",
        run.err
    );
}

/// A call that wants no more input is left to end when another one fails, though
/// more could come for it (OG-033).
#[test]
fn a_step_that_takes_no_more_input_is_left_to_end() {
    let d = Dir::new();
    let bind = |operation: &str, data: &str| serde_json::json!({"operation": operation, "source": "echo", "data": data});
    let document = serde_json::json!({
        "openbindings": "0.2.0",
        "operations": {"both": {}, "work": {}, "fails": {}},
        "sources": {
            "echo": {"kind": "fixture.echo"},
            "graph": {"kind": "local.operation-graph.r1"}
        },
        "bindings": {
            "work.echo": bind("work", "close-and-finish"),
            "fails.echo": bind("fails", "output-then-fail"),
            "both.graph": {"operation": "both", "source": "graph", "data": {
                "nodes": {"work": {"operation": "work"}, "fails": {"operation": "fails"}},
                "edges": [["$input", "work"], ["$input", "fails"]]
            }}
        }
    });
    fs::write(d.path("graph.obi.json"), document.to_string()).unwrap();
    let words = [
        "invoke",
        "graph.obi.json",
        "both",
        "--input",
        "-",
        "-F",
        "json",
    ];
    let mut child = d.command(&words).spawn().unwrap();
    // It stays open.
    let mut input = child.stdin.take().unwrap();
    input.write_all(b"7\n").unwrap();
    let run = Run::from_output(child.wait_with_output().unwrap());
    drop(input);
    assert_eq!(run.code, 1, "{}", run.err);
    assert!(d.path("finished").exists(), "it was cut off: {}", run.err);
    let report: serde_json::Value = serde_json::from_str(run.err.lines().last().unwrap()).unwrap();
    let calls = serde_json::json!({"work": {"completed": 1}, "fails": {"mayHaveActed": 1}});
    assert_eq!(report["graph"]["calls"], calls, "{}", run.err);
}

/// A step can get several values. The kinds of this test do not say how many they
/// take, so a step begins only when all the others ended well (OG-029), and ob names it
/// before the first call (OG-051).
#[test]
fn a_step_can_take_several_values() {
    let d = Dir::new();
    let call = |left: &str, join: &str, source: &str| {
        let shared = serde_json::json!({"operation": "join", "inputValueDistribution": "shared"});
        let bind = |operation: &str, source: &str, data: &str| serde_json::json!({"operation": operation, "source": source, "data": data});
        let mut document = serde_json::json!({
            "openbindings": "0.2.0",
            "operations": {"both": {}, "left": {}, "right": {}, "join": {}},
            "sources": {
                "echo": {"kind": "fixture.echo"},
                "delegate": {"kind": "fixture.delegate"},
                "graph": {"kind": "local.operation-graph.r1"}
            },
            "bindings": {
                "left.echo": bind("left", "echo", left),
                "right.echo": bind("right", "echo", "echo"),
                "join.it": bind("join", source, join)
            }
        });
        document["bindings"]["both.graph"] = serde_json::json!({
            "operation": "both", "source": "graph",
            "data": {
                "nodes": {"left": {"operation": "left"}, "right": {"operation": "right"}, "join": shared},
                "edges": [["$input", "left"], ["$input", "right"], ["left", "join"],
                    ["right", "join"], ["join", "$output"]]
            }
        });
        fs::write(d.path("graph.obi.json"), document.to_string()).unwrap();
        let words = [
            "invoke",
            "graph.obi.json",
            "both",
            "--input",
            "7",
            "-F",
            "json",
        ];
        let run = d.run(&words, "");
        let report = run.err.lines().last().map(serde_json::from_str);
        let report: Option<serde_json::Value> = report.and_then(Result::ok);
        let gathered = fs::remove_file(d.path("gathered")).is_ok();
        (run, report.unwrap_or_default()["graph"].take(), gathered)
    };
    let (run, _, gathered) = call("echo", "gather", "echo");
    assert_eq!(
        (run.code, &*run.out, gathered),
        (0, "[7,7]\n", true),
        "{}",
        run.err
    );
    let named = r#"warning: ob does not know how many values some steps take or give, so values can wait there until a call has ended: step "join" (takes or gives), step "left" (takes or gives), step "right" (takes or gives)"#;
    assert!(run.err.contains(named), "{}", run.err);

    // The other branch gives a value and then fails. Nothing acts on that value.
    let (run, report, gathered) = call("output-then-fail", "gather", "echo");
    assert_eq!(
        (run.code, &*run.out, gathered),
        (1, "", false),
        "{}",
        run.err
    );
    assert_eq!(report["node"], "left");
    let may = serde_json::json!({"mayHaveActed": 1});
    assert_eq!(report["calls"]["left"], may);
    assert_eq!(report["calls"].get("join"), None);

    // It takes the first value and ends, so the second has nowhere to go.
    let (run, report, _) = call("echo", "discard-input", "echo");
    assert_eq!(
        (run.code, &report["cause"]),
        (1, &"notTaken".into()),
        "{}",
        run.err
    );
    // It is the same for support that somebody installed.
    let (run, _, gathered) = call("echo", "gather", "delegate");
    assert_eq!(
        (run.code, &*run.out, gathered),
        (0, "[7,7]\n", true),
        "{}",
        run.err
    );
}

/// What a step gives can be longer than what ob reads from the caller. The next step takes
/// it all the same, alone and as one of several.
#[test]
fn a_step_can_take_a_longer_value_than_the_caller_may_give() {
    use serde_json::json;
    let d = Dir::new();
    let steps = [
        ("left", "echo"),
        ("right", "echo"),
        ("small", "discard-input"),
        ("join", "gather"),
        ("alone", "echo"),
        ("last", "gather"),
    ];
    let mut document = json!({
        "openbindings": "0.2.0",
        "operations": {"all": {}},
        "sources": {
            "echo": {"kind": "fixture.echo"},
            "graph": {"kind": "local.operation-graph.r1"}
        },
        "bindings": {"all.graph": {"operation": "all", "source": "graph", "data": {
            "nodes": {},
            "edges": [["$input", "left"], ["$input", "right"], ["$input", "small"],
                ["left", "join"], ["right", "join"], ["join", "alone"],
                ["alone", "last"], ["small", "last"], ["last", "$output"]]
        }}}
    });
    for (step, does) in steps {
        document["operations"][step] = json!({});
        document["bindings"][format!("{step}.echo")] =
            json!({"operation": step, "source": "echo", "data": does});
        document["bindings"]["all.graph"]["data"]["nodes"][step] = match does {
            "gather" => json!({"operation": step, "inputValueDistribution": "shared"}),
            _ => json!({"operation": step}),
        };
    }
    fs::write(d.path("graph.obi.json"), document.to_string()).unwrap();
    let call = |bytes: usize| {
        let text = "a".repeat(bytes - 2);
        fs::write(d.path("long.json"), format!("\"{text}\"")).unwrap();
        let words = ["invoke", "graph.obi.json", "all", "--input", "@long.json"];
        let run = d.run(&words, "");
        let err: String = run.err.chars().take(2000).collect();
        (run.code, run.out.len(), err)
    };
    // Two of these are more than the caller's 32 MiB.
    let bytes = 17 << 20;
    let (code, out, err) = call(bytes);
    assert_eq!((code, out), (0, 2 * bytes + "[[,],1]\n".len()), "{err}");
    let (code, out, err) = call((32 << 20) + 1);
    assert_eq!((code, out), (2, 0), "{err}");
    assert!(err.contains("32 MiB"), "{err}");
}

/// Another provider can come first for a pull, or for a call. What ob says of the steps
/// of a graph, and what it stores for calls, follows the one that makes the call.
#[test]
fn what_is_said_of_a_call_comes_from_the_provider_that_makes_it() {
    use serde_json::json;
    let d = Dir::new();
    let json = json!({"200": {"description": "d", "content": {"application/json": {}}}});
    let document = json!({
        "openbindings": "0.2.0",
        "operations": {"both": {}, "read": {}},
        "sources": {
            "api": {"kind": openbindings_openapi::KIND_32, "data": {"document": {
                "openapi": "3.2.0", "info": {"title": "t", "version": "1"},
                "servers": [{"url": "https://a.test"}],
                "paths": {"/read": {"post": {
                    "requestBody":{"required":true, "content":{"application/json":{}}},
                    "responses": json}}}}}},
            "graph": {"kind": "local.operation-graph.r1"}
        },
        "bindings": {
            "read.api": {"operation": "read", "source": "api",
                "data": {"path": "/read", "method": "post", "input":{"body":{"whole":true}}}},
            "both.graph": {"operation": "both", "source": "graph", "data": {
                "nodes": {"left": {"operation": "read"}, "right": {"operation": "read"},
                    "join": {"operation": "read", "inputValueDistribution": "shared"}},
                "edges": [["$input", "left"], ["$input", "right"], ["left", "join"], ["right", "join"]]
            }}
        }
    });
    fs::write(d.path("graph.obi.json"), document.to_string()).unwrap();
    let document = openbindings::validate_document(document.to_string().as_bytes());
    let document = document.unwrap().conformant().unwrap();
    let binding = document.binding("both.graph").unwrap();
    // The built-in provider knows that the whole value must occupy one JSON body.
    // A different provider makes no such promise.
    for (job, own) in [("", true), ("pull", true), ("invoke", false)] {
        let mut registry = kinds::registry();
        let run = |args: &[&str], input: &str| {
            let mut command = d.command(args);
            if !job.is_empty() {
                command.env(kinds::ELSEWHERE, job);
            }
            let mut child = command.spawn().unwrap();
            let mut stdin = child.stdin.take().unwrap();
            stdin.write_all(input.as_bytes()).unwrap();
            drop(stdin);
            Run::from_output(child.wait_with_output().unwrap())
        };
        if !job.is_empty() {
            elsewhere(&mut registry, openbindings_openapi::KIND_32, job);
        }
        let data = binding.value().get("data").unwrap();
        let unknown = service::unknowns(&binding, data, &registry);
        assert_eq!(unknown.is_empty(), own, "{job}: {unknown:?}");
        let met = service::meetings(&binding, data, &registry, &mut service::TakeOne::new());
        assert_eq!(met.is_empty(), !own, "{job}: {met:?}");

        let choice = r#"{"server":{"url":"https://a.test"}}"#;
        let set = [
            "context",
            "set",
            "graph.obi.json",
            "api",
            "--all-operations",
            "--dry-run",
            "-",
        ];
        let stored = run(&set, choice);
        assert_eq!(
            stored.code,
            if own { 0 } else { 2 },
            "{job}: {}",
            stored.err
        );
        let none = "names no choice ob stores for an operation";
        assert_eq!(stored.err.contains(none), !own, "{job}: {}", stored.err);

        // What the call itself goes by.
        let looked = run(
            &[
                "invoke",
                "graph.obi.json",
                "both",
                "--input",
                "1",
                "--preflight",
            ],
            "",
        );
        assert_eq!(looked.code, 0, "{job}: {}", looked.err);
        let named = "ob does not know how many values some steps take or give";
        assert_eq!(looked.err.contains(named), !own, "{job}: {}", looked.err);
    }
}

/// A binding that uses nothing of its input takes any number of values, whatever else its
/// kind says or leaves out.
#[test]
fn how_many_values_go_in_follows_from_what_a_binding_does_not_use() {
    use crate::kinds::Unused;
    let document = r#"{"openbindings":"0.2.0","operations":{"say":{},"all":{}},
        "sources":{"some":{"kind":"fixture.uses"},"graph":{"kind":"local.operation-graph.r1"}},
        "bindings":{"say.some":{"operation":"say","source":"some"},
            "all.graph":{"operation":"all","source":"graph","data":{
                "nodes":{"a": {"operation": "say"},"b": {"operation": "say"}},
                "edges":[["$input","a"],["$input","b"],["a","b"]]}}}}"#;
    let document = openbindings::validate_document(document.as_bytes());
    let document = document.unwrap().conformant().unwrap();
    let binding = document.binding("all.graph").unwrap();
    let data = binding.value().get("data").unwrap();
    for (unused, unknown) in [
        (Some(Unused::Any), "gives"),
        (Some(Unused::UniqueNames), "gives"),
        (None, "takes or gives"),
    ] {
        let mut registry = crate::kinds::Registry::default();
        uses(&mut registry, "fixture.uses", unused);
        let said = service::unknowns(&binding, data, &registry);
        let said: Vec<_> = said.iter().map(|(_, said)| said).collect();
        let line = |step| format!("ob does not know how many values step \"{step}\" {unknown}. ");
        assert_eq!(said.len(), 2, "{unused:?}: {said:?}");
        for (said, step) in said.iter().zip(["a", "b"]) {
            assert!(said.starts_with(&line(step)), "{unused:?}: {said}");
        }
        let met = service::meetings(&binding, data, &registry, &mut service::TakeOne::new());
        assert!(met.is_empty(), "{unused:?}: {met:?}");
    }
}

/// A cleanup hint must not address another row when the meaning of a
/// parent component changes. Leave both records intact in this test.
#[cfg(unix)]
#[test]
fn a_stale_path_does_not_offer_to_remove_a_different_sign_in() {
    let d = Dir::new();
    let direct = "one/api.json";
    let path = "one/link/../api.json";
    fs::create_dir(d.path("one")).unwrap();
    fs::create_dir_all(d.path("two/deep")).unwrap();
    std::os::unix::fs::symlink(d.path("two/deep"), d.path("one/link")).unwrap();
    let doc = r#"{"openbindings":"0.2.0","operations":{"hello":{}},"sources":{"api":{"kind":"acme.custom"}},"bindings":{"hello":{"operation":"hello","source":"api"}}}"#;
    for (name, value) in [(direct, "first"), (path, "second")] {
        fs::write(d.path(name), doc).unwrap();
        let saved = d.run(
            &["context", "set", name, "api", "-"],
            &format!(r#"{{"marker":"{value}"}}"#),
        );
        assert_eq!(saved.code, 0, "{}", saved.err);
    }
    fs::rename(d.path("one/link"), d.path("parked")).unwrap();
    fs::create_dir(d.path("one/link")).unwrap();
    for args in [&["context", "list"][..], &["context", "list", "-F", "json"]] {
        let both = d.run(args, "");
        assert_eq!(both.code, 0);
        assert!(
            both.err.contains("no longer selects this record"),
            "{}",
            both.err
        );
        assert!(!both.err.contains("ob context remove"));
    }
    // One ambiguous row must not silence or redirect advice for
    // another, unambiguous stale file in the same list.
    fs::write(d.path("safe.json"), doc).unwrap();
    let saved = d.run(
        &["context", "set", "safe.json", "api", "-"],
        r#"{"marker":"third"}"#,
    );
    assert_eq!(saved.code, 0, "{}", saved.err);
    fs::rename(d.path("safe.json"), d.path("away.json")).unwrap();
    for args in [&["context", "list"][..], &["context", "list", "-F", "json"]] {
        let mixed = d.run(args, "");
        assert_eq!(mixed.code, 0);
        assert!(mixed.err.contains("no longer selects this record"));
        assert_eq!(
            mixed.err.matches("ob context remove").count(),
            1,
            "{}",
            mixed.err
        );
        assert!(
            mixed
                .err
                .contains("ob context remove safe.json api removes stale context"),
            "{}",
            mixed.err
        );
    }
    assert_eq!(d.stored_json(direct, "api")["marker"], "first");
    fs::rename(d.path("one/link"), d.path("folder")).unwrap();
    fs::rename(d.path("parked"), d.path("one/link")).unwrap();
    assert_eq!(d.stored_json(path, "api")["marker"], "second");
}

/// The file has gone away. Its remaining sign-in still belongs to that
/// file, even if a shortcut with its old name now leads elsewhere.
#[test]
fn a_cleanup_hint_for_a_missing_file_never_uses_a_shortcut_in_its_place() {
    let d = Dir::new();
    let doc = r#"{"openbindings":"0.2.0","operations":{"hello":{}},"sources":{"api":{"kind":"acme.custom"}},"bindings":{"hello":{"operation":"hello","source":"api"}}}"#;
    for (name, value) in [("./orders", "first"), ("current.json", "second")] {
        fs::write(d.path(name), doc).unwrap();
        let saved = d.run(
            &["context", "set", name, "api", "-"],
            &format!(r#"{{"marker":"{value}"}}"#),
        );
        assert_eq!(saved.code, 0, "{}", saved.err);
    }
    let added = d.run(&["shortcut", "add", "orders", "current.json"], "");
    assert_eq!(added.code, 0, "{}", added.err);
    fs::rename(d.path("orders"), d.path("gone.json")).unwrap();
    let cmd = ["context", "remove", "./orders", "api"];
    let list = d.run(&["context", "list"], "");
    assert_eq!(list.code, 0);
    assert!(
        list.err
            .contains(&format!("ob {} removes stale context", cmd.join(" "))),
        "{}",
        list.err
    );
    let preview = d.run(&[&cmd[..], &["--dry-run"]].concat(), "");
    assert_eq!(preview.code, 0);
    assert!(!preview.err.contains("current.json"));
    assert_eq!(d.stored_json("current.json", "api")["marker"], "second");
    let removed = d.run(&cmd, "");
    assert_eq!(removed.code, 0, "{}", removed.err);
    assert_eq!(d.stored_json("current.json", "api")["marker"], "second");
    let remaining = d.run(&["context", "list", "-F", "json"], "");
    let report: serde_json::Value = serde_json::from_str(&remaining.out).unwrap();
    assert_eq!(report["contexts"].as_array().unwrap().len(), 1);
}
