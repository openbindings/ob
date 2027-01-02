// Installation commands through the release CLI's actual entry point, with a
// private store per test. External mutable state is never consulted.
#[path = "support/job_contract.rs"]
mod job_contract;
use openbindings_cli::kinds::{LITERAL_KIND, MCP_KIND};
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::PathBuf,
    process::{Command, Output, Stdio},
    sync::atomic::{AtomicUsize, Ordering},
    thread,
};

#[path = "support/shells.rs"]
mod shells;
use shells::installed;
#[path = "support/warnings.rs"]
mod warnings;

struct Install(PathBuf);
impl Install {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "ob-install-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }
    fn command(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ob"));
        cmd.current_dir(&self.0)
            .env("OB_CONFIG_DIR", self.0.join("config"))
            .env("NO_COLOR", "1")
            .args(args);
        cmd
    }
    fn call(&self, args: &[&str], code: i32) -> Output {
        let output = self.command(args).output().unwrap();
        assert_eq!(
            output.status.code(),
            Some(code),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        warnings::check(&output.stdout, &output.stderr);
        output
    }
    fn input(&self, args: &[&str], input: &[u8], code: i32) -> Output {
        let mut child = self
            .command(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        if let Err(e) = child.stdin.take().unwrap().write_all(input) {
            assert_eq!(e.kind(), std::io::ErrorKind::BrokenPipe);
        }
        let output = child.wait_with_output().unwrap();
        assert_eq!(
            output.status.code(),
            Some(code),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        warnings::check(&output.stdout, &output.stderr);
        output
    }
    fn json(&self, args: &[&str]) -> Value {
        let mut args = args.to_vec();
        args.extend(["-F", "json"]);
        serde_json::from_slice(&self.call(&args, 0).stdout).unwrap()
    }
    fn file(&self, name: &str, value: impl AsRef<[u8]>) {
        fs::write(self.0.join(name), value).unwrap();
    }
    fn add(&self, doc: &str, job: &str) -> String {
        let result = self.input(&["provider", "add", "-", "--job", job], doc.as_bytes(), 0);
        String::from_utf8(result.stdout).unwrap().trim().to_owned()
    }
    /// Write `doc`'s registration for `job` into the store as an earlier ob
    /// wrote it, needing no admission, and return its ID: for an invoke
    /// registration, which this ob refuses whatever the OBI binds, since
    /// no kind it invokes built in carries invokeBinding's frames, or one
    /// ob could not call at all (choice 74).
    fn seed(&self, job: &str, doc: &str) -> String {
        let dir = self.0.join("config").join("delegates");
        fs::create_dir_all(&dir).unwrap();
        let sequence = dir.join("sequence");
        let n = fs::read_to_string(&sequence).map_or(0, |n| n.parse::<u64>().unwrap()) + 1;
        let id = format!("d_{n:04x}");
        let record = dir.join(format!("{id}.obi"));
        fs::write(
            &record,
            format!("{{\"jobs\":[\"{job}\"],\"preferences\":{{}}}}\n{doc}"),
        )
        .unwrap();
        fs::write(&sequence, n.to_string()).unwrap();
        private(&dir, 0o700);
        private(&record, 0o600);
        private(&sequence, 0o600);
        id
    }
}
/// Give a part of a store the mode ob gives it.
fn private(path: &std::path::Path, mode: u32) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }
    #[cfg(not(unix))]
    let _ = (path, mode);
}
/// Whether a delegate with a higher preference takes the kind, only the delegate could say.
#[test]
fn a_delegate_that_may_come_first_stops_a_call_with_native_references() {
    let s = Install::new();
    let source = json!({"kind": "local.openapi-3.1.r4", "data": {"document": {
        "openapi": "3.1.0", "info": {"title": "T", "version": "1"},
        "servers": [{"url": CLOSED}],
        "paths": {"/x": {"get": {"responses": {"200": {"description": "ok"}}}}}}}});
    let root = json!({"openbindings": "0.2.0", "operations": {"run": {"$ref": "urn:library#/op"}},
        "sources": {"api": source},
        "bindings": {"b": {"operation": "run", "source": "api",
            "data": {"path": "/x", "method": "get"}}}});
    s.file("root", root.to_string());
    s.file("lib", r#"{"op": {}}"#);
    let mut call = vec!["invoke", "root", "run", "--native", "--preflight"];
    call.extend(["--native-file", "urn:library", "lib"]);
    let id = s.seed("invoke", job_contract::invoke());
    s.call(&call, 0);
    let record = s.0.join(format!("config/delegates/{id}.obi"));
    let equal = fs::read_to_string(&record).unwrap();
    let above = equal.replacen("\"preferences\":{}", "\"preferences\":{\"invoke\":1}", 1);
    assert_ne!(above, equal);
    fs::write(&record, above).unwrap();
    let refused = s.call(&call, 3);
    for part in [
        "error: a provider can come before the built-in support, and ob cannot give a provider a document with native references, so the call was not sent (ERR_UNSUPPORTED_NATIVE_REFERENCES)",
        "hint: look at ob provider list for a preference above 0",
    ] {
        assert!(text(&refused.stderr).contains(part), "{refused:?}");
    }
}
/// An API on a loopback port nothing listens on: a call to it fails at
/// once, sending nothing.
const CLOSED: &str = "http://127.0.0.1:9";
/// A delegate OBI this ob could call for pull: `contract`'s text, every
/// token as written, with each operation bound through the built-in
/// OpenAPI kind, whose calls do not execute, to `POST /<name>` at
/// [CLOSED], the bindings added before its closing brace. Registering it
/// calls nothing, and asking it fails at once.
fn callable(contract: &str) -> String {
    let mut doc: Value = serde_json::from_str(contract).unwrap();
    let ops: Vec<String> = doc["operations"]
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect();
    let paths: Vec<(&str, &str)> = ops
        .iter()
        .map(|op| (op.as_str(), op.rsplit('.').next().unwrap()))
        .collect();
    bound(&mut doc, CLOSED, &paths);
    let end = contract.rfind('}').unwrap();
    format!(
        "{},\n  \"sources\": {},\n  \"bindings\": {}\n{}",
        contract[..end].trim_end(),
        doc["sources"],
        doc["bindings"],
        &contract[end..]
    )
}
impl Drop for Install {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}
fn text(b: &[u8]) -> &str {
    std::str::from_utf8(b).unwrap()
}
/// JSON text without the whitespace between its tokens, every token as spelled.
fn tokens(json: &str) -> String {
    let (mut out, mut string, mut escaped) = (String::new(), false, false);
    for c in json.chars() {
        if string {
            string = escaped || c != '"';
            escaped = !escaped && c == '\\';
        } else if c.is_whitespace() {
            continue;
        } else {
            string = c == '"';
        }
        out.push(c);
    }
    out
}

fn combined() -> Value {
    let mut invoke: Value = serde_json::from_str(job_contract::invoke()).unwrap();
    let pull: Value = serde_json::from_str(job_contract::pull()).unwrap();
    for field in ["operations", "schemas"] {
        invoke[field]
            .as_object_mut()
            .unwrap()
            .extend(pull[field].as_object().unwrap().clone());
    }
    invoke
}

#[test]
fn j28_the_group_states_each_job_and_refuses_an_invoke_bridge() {
    let s = Install::new();
    // The delegate group states the jobs, the interfaces each accepts and
    // the job rule, which ob provider jobs printed (choice 70, as revised
    // by choice 73: each job's operations and the interface and version
    // each comes from).
    let page = text(&s.call(&["help", "delegation"], 0).stdout).replace('\n', " ");
    for said in [
        "for pull, the Source Puller 0.1's pullSource; for invoke, the Binding Invoker 0.1's \
         invokeBinding and preflightBinding; and for both, the Kind Descriptor 0.1's \
         listKinds and describeKind",
        "   eligible ",
        "   rank ",
        "   unreachable ",
        "   use ",
    ] {
        assert!(page.contains(said), "{said}");
    }
    assert_eq!(
        s.json(&["provider", "list"]),
        json!({"formatVersion":1,"delegates":[],"warnings":[]})
    );
    // J28's transcript: the bridge, its operations bound through the
    // built-in kind, is refused for invoke, and nothing is registered.
    let empty = "ID   INTERFACE   JOBS   PREFERENCES\n";
    assert_eq!(text(&s.call(&["provider", "list"], 0).stdout), empty);
    let mut bridge = bound_through_openapi(job_contract::invoke());
    let bindings: serde_json::Map<String, Value> = bridge["bindings"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(op, b)| {
            (
                format!("{}.http", op.rsplit('.').next().unwrap()),
                b.clone(),
            )
        })
        .collect();
    bridge["bindings"] = bindings.into();
    bridge["name"] = "gRPC Bridge".into();
    let refused = s.input(
        &["provider", "add", "-", "--job", "invoke"],
        bridge.to_string().as_bytes(),
        3,
    );
    assert_eq!(
        (text(&refused.stdout), text(&refused.stderr)),
        (
            "",
            "error: cannot register for invoke: openbindings.binding-invoker.invokeBinding exchanges a stream of frames, but the binding ob would call it through, invokeBinding.http, uses local.openapi-3.1.r4, which carries no such stream; nothing was registered (ERR_DELEGATE)\n"
        )
    );
    assert_eq!(text(&s.call(&["provider", "list"], 0).stdout), empty);
    assert_eq!(
        text(&s.call(&["kind", "example.grpc@1"], 1).stdout),
        "example.grpc@1\n\nSupports   none\n"
    );
}

/// Invoke registrations an earlier ob wrote, which this ob's delegate add
/// refuses as no kind it invokes built in carries invokeBinding's frames
/// (choice 74): ob provider list shows them, and ob kind <kind> applies the
/// job rule to every candidate, naming each that could not be asked. They
/// stand for no session.
#[test]
fn invoke_registrations_from_an_earlier_ob_are_listed_and_cannot_be_asked() {
    let s = Install::new();
    let mut doc: Value = serde_json::from_str(job_contract::invoke()).unwrap();
    doc["name"] = "MCP Bridge".into();
    doc["version"] = "1.2.0".into();
    let mcp = s.seed("invoke", &doc.to_string());
    assert_eq!(
        text(&s.call(&["provider", "list"], 0).stdout),
        format!(
            "ID       INTERFACE          JOBS     PREFERENCES\n{mcp}   MCP Bridge 1.2.0   invoke   none\n"
        )
    );
    doc["name"] = "gRPC Bridge".into();
    doc["version"] = "0.4.0".into();
    let grpc = s.seed("invoke", &doc.to_string());
    assert_ne!(mcp, grpc);
    // ob kind <kind> applies the job rule to every candidate (choice 68).
    // Neither delegate can be asked, since their listKinds is bound through
    // no kind this ob invokes built in; the job table with an advertising
    // bridge is exercised with the test-only host
    // (the_job_rule_selects_the_advertised_bridge_byte_for_byte).
    let result = s.call(&["kind", "local.openapi-3.1.r4", "-F", "json"], 0);
    let report: Value = serde_json::from_slice(&result.stdout).unwrap();
    let cause = "no binding of its openbindings.kind-descriptor.listKinds uses a kind this ob invokes built in";
    assert_eq!(
        report["jobs"],
        json!([
            {"job":"pull","provider":"built-in","reason":"only-supporter","candidates":[
                {"provider":"built-in","preference":0,"supported":true}]},
            {"job":"invoke","provider":"built-in","reason":"only-supporter","candidates":[
                {"provider":"built-in","preference":0,"supported":true},
                {"provider":mcp,"preference":0,"answered":false,"reason":"delegate-unavailable","message":cause},
                {"provider":grpc,"preference":0,"answered":false,"reason":"delegate-unavailable","message":cause}]}
        ])
    );
    assert_eq!(
        text(&result.stderr),
        format!(
            "warning: provider {mcp} could not be asked: {cause}\nwarning: provider {grpc} could not be asked: {cause}\n"
        )
    );
    // A kind only a delegate that could not be asked might support: no
    // verdict, and no report.
    let none = s.call(&["kind", "example.grpc@1"], 4);
    assert!(none.stdout.is_empty());
}

/// ob kind <kind> over delegates that could not be asked, where nothing
/// known supports the kind: no report, and an error that names each of them
/// and why, in the bridge's own words, with the command that shows the
/// registrations (choice 75). It has no code of ob's.
#[test]
fn ob_kind_names_each_delegate_it_could_not_ask_and_why() {
    let closed = "its openbindings.kind-descriptor.listKinds call failed: the call was not sent to http://127.0.0.1:9: connection refused (ERR_EXECUTION_FAILED)";
    let unbound = "no binding of its openbindings.kind-descriptor.listKinds uses a kind this ob \
         invokes built in";
    let refused = |s: &Install, warnings: &str, who: &str| {
        for args in [
            vec!["kind", "example.grpc@1"],
            vec!["kind", "example.grpc@1", "-F", "json"],
        ] {
            let none = s.call(&args, 4);
            assert!(none.stdout.is_empty(), "{args:?}");
            assert_eq!(
                text(&none.stderr),
                format!("{warnings}error: could not establish support for example.grpc@1: {who}\n"),
                "{args:?}"
            );
        }
    };
    let s = Install::new();
    let first = s.seed("pull", &callable(job_contract::pull()));
    let one = format!(
        "warning: provider {first} could not be asked: {closed}\nhint: ask the owner of {first} to check the service before you retry the command\n"
    );
    refused(
        &s,
        &one,
        &format!("provider {first} could not be asked, {closed}"),
    );
    let second = s.seed("invoke", job_contract::invoke());
    let two = format!("{one}warning: provider {second} could not be asked: {unbound}\n");
    refused(
        &s,
        &two,
        &format!("providers {first} and {second} could not be asked, {closed}; {unbound}"),
    );
    // A record ob cannot read is a delegate it could not ask, for why the
    // record could not be read, which its warning gives too.
    let third = s.seed("pull", &callable(job_contract::pull()));
    let damaged =
        s.0.join("config")
            .join("delegates")
            .join(format!("{third}.obi"));
    fs::write(&damaged, b"PRIVATE_CORRUPT_CONTENT").unwrap();
    let record = format!("{} is not a valid registration record", damaged.display());
    refused(
        &s,
        &format!(
            "warning: skipped registration {third}: {record}\nhint: ob provider remove {third} removes it\n{two}"
        ),
        &format!(
            "providers {first}, {second} and {third} could not be asked, {closed}; {unbound}; {record}"
        ),
    );
}

/// A registration a newer ob wrote is skipped with no advice to remove it,
/// whatever else it holds, and its bytes stay; the others are listed and
/// added as ever, and removing it by its ID still does.
#[test]
fn a_registration_a_newer_ob_wrote_is_left_alone() {
    let s = Install::new();
    let first = s.add(&callable(job_contract::pull()), "pull");
    let newer = s.add(&callable(job_contract::pull()), "pull");
    let record =
        s.0.join("config")
            .join("delegates")
            .join(format!("{newer}.obi"));
    let written = fs::read_to_string(&record).unwrap();
    let (head, body) = written.split_once('\n').unwrap();
    assert_eq!(head, r#"{"version":1,"jobs":["pull"],"preferences":{}}"#);
    let later = r#"{"version":2,"jobs":["pull"],"preferences":{},"owner":"x"}"#;
    let mut document: Value = serde_json::from_str(body).unwrap();
    document["openbindings"] = "0.3.0".into();
    for bytes in [
        format!("{later}\n{body}"),
        format!("{later}\nnot a document this ob knows"),
        // One whose settings gave a newer ob nothing to raise the version for.
        format!("{head}\n{document}"),
    ] {
        fs::write(&record, &bytes).unwrap();
        let listed = s.call(&["provider", "list", "-F", "json"], 0);
        let rows: Value = serde_json::from_slice(&listed.stdout).unwrap();
        assert_eq!(rows["delegates"].as_array().unwrap().len(), 1);
        assert_eq!(rows["delegates"][0]["id"], json!(first));
        assert_eq!(
            text(&listed.stderr),
            format!(
                "warning: skipped registration {newer}: {} was written by a newer ob\nhint: use the ob that wrote it, or update this one\n",
                record.display()
            )
        );
        let added = s.add(&callable(job_contract::pull()), "pull");
        s.call(&["provider", "remove", &added], 0);
        assert_eq!(fs::read_to_string(&record).unwrap(), bytes);
    }
    s.call(&["provider", "remove", &newer], 0);
    assert!(!record.exists());
}

/// Each delegate ob kind could not ask carries in JSON what the line about
/// it says: message, ob's sentence with the relayed words, and code, where
/// the failure has one; in the listing's unasked, and on each candidate
/// that did not answer (choice 76). The published schema asks for message.
#[test]
fn ob_kinds_json_says_why_each_delegate_could_not_be_asked() {
    use openbindings::{ExternalSchema, ExternalSchemas, JsonValue, ValueOutcome};
    const KIND: &str = "https://example.test/reports/1/kind.json";
    let schemas = ExternalSchemas::new([
        ExternalSchema {
            uri: KIND.into(),
            document: JsonValue::parse(include_str!("../schemas/reports/1/kind.json")).unwrap(),
        },
        ExternalSchema {
            uri: "https://example.test/reports/1/common.json".into(),
            document: JsonValue::parse(include_str!("../schemas/reports/1/common.json")).unwrap(),
        },
    ])
    .unwrap();
    let conforms = |report: &Value| {
        let schema = schemas
            .prepare(
                KIND,
                &openbindings_json_schema_evaluator::DefaultEvaluator::new(),
            )
            .unwrap();
        let outcome = schema.evaluate(&JsonValue::parse(report.to_string()).unwrap());
        assert!(
            matches!(
                outcome,
                ValueOutcome::Satisfies | ValueOutcome::Fails { .. }
            ),
            "{outcome:?}"
        );
        matches!(outcome, ValueOutcome::Satisfies)
    };
    let s = Install::new();
    // One whose listKinds call fails with a code, one ob has no call to
    // make to, and one whose record ob cannot read.
    let failed = s.seed("pull", &callable(job_contract::pull()));
    let unbound = s.seed("invoke", job_contract::invoke());
    let unread = s.seed("pull", &callable(job_contract::pull()));
    let damaged =
        s.0.join("config")
            .join("delegates")
            .join(format!("{unread}.obi"));
    fs::write(&damaged, b"damaged").unwrap();
    let call = "its openbindings.kind-descriptor.listKinds call failed: the call was not sent to http://127.0.0.1:9: connection refused";
    let code = "ERR_EXECUTION_FAILED";
    let binding = "no binding of its openbindings.kind-descriptor.listKinds uses a kind this ob \
         invokes built in";
    let record = format!("{} is not a valid registration record", damaged.display());
    let listed = s.call(&["kind", "-F", "json"], 0);
    let mut listing: Value = serde_json::from_slice(&listed.stdout).unwrap();
    assert_eq!(
        listing["unasked"],
        json!([
            {"delegate":failed,"reason":"delegate-unavailable","message":call,"code":code},
            {"delegate":unbound,"reason":"delegate-unavailable","message":binding},
            {"delegate":unread,"reason":"delegate-unavailable","message":record}
        ])
    );
    let warnings = format!(
        "warning: skipped registration {unread}: {record}\nhint: ob provider remove {unread} removes it\n\
         warning: provider {failed} could not be asked: {call} ({code})\nhint: ask the owner of {failed} to check the service before you retry the command\n\
         warning: provider {unbound} could not be asked: {binding}\n"
    );
    assert_eq!(text(&listed.stderr), warnings);
    let described = s.call(&["kind", "local.openapi-3.1.r4", "-F", "json"], 0);
    let mut description: Value = serde_json::from_slice(&described.stdout).unwrap();
    let builtin = json!({"provider":"built-in","preference":0,"supported":true});
    assert_eq!(
        [
            &description["jobs"][0]["candidates"],
            &description["jobs"][1]["candidates"]
        ],
        [
            &json!([builtin, {"provider":failed,"preference":0,"answered":false,
                "reason":"delegate-unavailable","message":call,"code":code}]),
            &json!([builtin, {"provider":unbound,"preference":0,"answered":false,
                "reason":"delegate-unavailable","message":binding}])
        ]
    );
    assert_eq!(text(&described.stderr), warnings);
    assert!(conforms(&listing) && conforms(&description));
    // The schema asks for the cause, and takes none of it from a candidate
    // that answered.
    listing["unasked"][1]
        .as_object_mut()
        .unwrap()
        .remove("message");
    assert!(!conforms(&listing));
    let candidates = &mut description["jobs"][0]["candidates"];
    candidates[1].as_object_mut().unwrap().remove("message");
    assert!(!conforms(&description));
    description["jobs"][0]["candidates"] = json!([
        {"provider":"built-in","preference":0,"supported":true,"message":call}]);
    assert!(!conforms(&description));
}

/// The reason for a provider where a delegate registered for the job, or
/// one whose record ob cannot read, could not be asked: the only one that
/// answered for the kind, since ob cannot say no other supports it. JSON
/// keeps the part of the rule that decided (choice 75).
#[test]
fn the_only_provider_to_answer_is_not_said_to_be_the_only_one_that_supports_the_kind() {
    let reasons = |s: &Install, pull: &str, invoke: &str| {
        let page = s.call(&["kind", "local.openapi-3.1.r4"], 0);
        assert!(
            text(&page.stdout).ends_with(&format!(
                "\nJOB      PROVIDER   REASON\npull     built in   {pull}\ninvoke   built in   {invoke}\n"
            )),
            "{}",
            text(&page.stdout)
        );
        let report = s.json(&["kind", "local.openapi-3.1.r4"]);
        for job in [0, 1] {
            assert_eq!(report["jobs"][job]["provider"], "built-in");
            assert_eq!(report["jobs"][job]["reason"], "only-supporter");
        }
    };
    let supports = "the only one that supports the kind";
    let answered = "the only one that answered for the kind";
    let s = Install::new();
    reasons(&s, supports, supports);
    // Registered for pull alone, it is no candidate for invoke.
    let id = s.seed("pull", &callable(job_contract::pull()));
    reasons(&s, answered, supports);
    // A record ob cannot read does not say which jobs it is for.
    let damaged =
        s.0.join("config")
            .join("delegates")
            .join(format!("{id}.obi"));
    fs::write(&damaged, b"damaged").unwrap();
    reasons(&s, answered, answered);
    s.call(&["provider", "remove", &id], 0);
    reasons(&s, supports, supports);
}

#[test]
fn describe_writes_the_builtin_interface_or_one_local_files_commands() {
    let s = Install::new();
    let own = s.call(&["describe"], 0);
    assert!(own.stderr.is_empty());
    let doc: Value = serde_json::from_slice(&own.stdout).unwrap();
    assert_eq!(doc["openbindings"], "0.2.0");
    let binding = &doc["bindings"]["describeInterface"];
    assert_eq!(binding["operation"], "describeInterface");
    assert_eq!(binding["data"]["command"], "describe");
    assert_eq!(doc["sources"]["ob"]["kind"], "local.usage-7.7.r2");

    // A command named describe in a file belongs to that file.
    let file = "source file.json";
    let source = json!({
        "openbindings": "0.2.0",
        "operations": {"describe": {}},
        "bindings": {"read": {"operation": "describe", "source": "cmd",
                              "data": {"command": "list"}}},
        "sources": {"cmd": {"kind": "local.usage-7.7.r2",
                            "data": {"document": "bin \"ob\"\ncmd \"list\"\n"}}}
    })
    .to_string();
    s.file(file, &source);
    // Describe only a command available to this invocation of ob.
    let programs = PathBuf::from(env!("CARGO_BIN_EXE_ob"));
    let call = |args: &[&str], code: i32| {
        let out = s
            .command(args)
            .env("PATH", programs.parent().unwrap())
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(code), "{args:?}: {out:?}");
        warnings::check(&out.stdout, &out.stderr);
        out
    };
    let reserved = call(&["shortcut", "add", "describe", file], 2);
    assert!(reserved.stdout.is_empty());
    assert!(text(&reserved.stderr).contains("describe is a command of ob"));
    call(&["shortcut", "add", "ledger", file], 0);
    let direct = call(&["describe", file], 0);
    let via = call(&["describe", "ledger"], 0);
    assert!(direct.stderr.is_empty() && via.stderr.is_empty());
    assert_eq!(via.stdout, direct.stdout);
    let saved: Value = serde_json::from_slice(&via.stdout).unwrap();
    assert_eq!(saved["operations"], json!({"describe": {}}));
    let bindings = saved["bindings"].as_object().unwrap();
    assert_eq!(bindings.len(), 1);
    let binding = bindings.values().next().unwrap();
    assert_eq!(binding["operation"], "describe");
    let words = binding["data"]["command"].as_array().unwrap();
    assert_eq!(words.len(), 2);
    assert_eq!(words[1], "describe");
    let path = PathBuf::from(words[0].as_str().unwrap());
    assert!(path.is_absolute());
    assert_eq!(
        fs::canonicalize(path).unwrap(),
        fs::canonicalize(s.0.join(file)).unwrap()
    );
    s.file("saved.json", via.stdout);
    call(&["validate", "saved.json", "--kinds"], 0);
    assert_eq!(fs::read_to_string(s.0.join(file)).unwrap(), source);
    assert_eq!(s.call(&["describe"], 0).stdout, own.stdout);
}

#[test]
fn the_version_has_one_line() {
    let s = Install::new();
    for version in ["--version", "-V"] {
        assert_eq!(
            text(&s.call(&[version], 0).stdout),
            format!(
                "ob {} (OpenBindings {}, revision {})\n",
                env!("CARGO_PKG_VERSION"),
                openbindings::APPLIED_SPEC_RELEASE,
                &openbindings::APPLIED_SPEC_REVISION[..7]
            )
        );
    }
    let missing = s.call(&["version"], 2);
    assert!(missing.stdout.is_empty());
    assert_eq!(missing.stderr,b"error: ob has no version command\nhint: ob --version prints ob's version and the OpenBindings release it applies\n");
}

#[test]
fn retained_obi_and_preferences_keep_their_exact_spelling() {
    let s = Install::new();
    let original = format!(
        " \n{}\n",
        callable(job_contract::pull()).replacen(
            '{',
            r#"{ "x-opaque": [1.2000000000000000000e+88, "\u0061",null, false],"#,
            1
        )
    );
    s.file("bridge", &original);
    let out = s.call(
        &[
            "provider",
            "add",
            "bridge",
            "--job",
            "pull",
            "--preference",
            "pull=-0.000",
            "-F",
            "json",
        ],
        0,
    );
    let report = text(&out.stdout);
    // Every token as given; the layout is the report's, each line of the
    // retained OBI indented to its depth (S12).
    assert!(tokens(report).contains(&tokens(&original)));
    assert!(report.contains(
        "\n    \"interface\": { \"x-opaque\": [1.2000000000000000000e+88, \"\\u0061\",null, false],\n"
    ));
    assert!(report.contains("\n    },\n    \"jobs\": [\"pull\"],\n"));
    assert!(report.contains("\"pull\": -0.000"));
    let id = serde_json::from_str::<Value>(report).unwrap()["delegate"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    fs::remove_file(s.0.join("bridge")).unwrap();
    // The list carries each registration whole, as add reported it.
    let listed = s.call(&["provider", "list", "-F", "json"], 0);
    let added: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&listed.stdout).unwrap()["delegates"][0],
        added["delegate"]
    );
    assert!(tokens(text(&listed.stdout)).contains(&tokens(&original)));
    assert!(text(&listed.stdout).contains("\"pull\": -0.000"));
    let record = fs::read(
        s.0.join("config")
            .join("delegates")
            .join(format!("{id}.obi")),
    )
    .unwrap();
    assert!(record.ends_with(original.as_bytes()));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let metadata = fs::metadata(
            s.0.join("config")
                .join("delegates")
                .join(format!("{id}.obi")),
        )
        .unwrap();
        assert_eq!(metadata.permissions().mode() & 0o077, 0);
    }
    s.file("bridge", &original);
    s.call(
        &[
            "provider",
            "add",
            "bridge",
            "--job",
            "pull",
            "--preference",
            "pull=900719925474099312345.00000",
        ],
        0,
    );
    assert!(
        text(&s.call(&["provider", "list", "-F", "json"], 0).stdout)
            .contains("\"pull\": 900719925474099312345.00000")
    );
}

#[test]
fn admission_uses_keys_and_provider_aliases_and_both_schema_directions() {
    let s = Install::new();
    let mut doc: Value = serde_json::from_str(job_contract::pull()).unwrap();
    let key = "openbindings.kind-descriptor.describeKind";
    let mut operation = doc["operations"]
        .as_object_mut()
        .unwrap()
        .remove(key)
        .unwrap();
    operation["aliases"] = json!([key]);
    doc["operations"]["describeOne"] = operation;
    let doc: Value = serde_json::from_str(&callable(&doc.to_string())).unwrap();
    let id = s.add(&doc.to_string(), "pull");
    let before = s.json(&["provider", "list"]);
    // Refuse a narrower input and a broader output, registering nothing,
    // each difference in compat's words with the interface it comes from
    // named (choice 73).
    for (bad, difference) in [
        (
            json!({"input": {"type":"null"}}),
            "input: <stdin> does not allow the type \"object\", which Kind Descriptor 0.1 allows, at /",
        ),
        (
            json!({"output": {"type":"string"}}),
            "output: <stdin> may produce the type \"string\", which Kind Descriptor 0.1 does not allow, at /",
        ),
    ] {
        let mut changed = doc.clone();
        for (slot, schema) in bad.as_object().unwrap() {
            changed["operations"]["describeOne"][slot] = schema.clone();
        }
        let output = s.input(
            &[
                "provider",
                "add",
                "-",
                "--job",
                "pull",
                "--preference",
                "pull=3",
            ],
            changed.to_string().as_bytes(),
            3,
        );
        assert_eq!(
            text(&output.stderr),
            format!(
                "error: cannot register for pull: describeOne ({key}) is incompatible with Kind Descriptor 0.1; nothing was registered (ERR_DELEGATE)\n  {difference}\nhint: make the listed inputs accept the job inputs and restrict the outputs to those allowed by the job, then register the corrected document\n"
            )
        );
        assert!(output.stdout.is_empty());
        assert_eq!(s.json(&["provider", "list"]), before);
    }
    assert_eq!(before["delegates"][0]["id"], id);
    let mut doc = doc;
    doc["operations"]["describeOne"]["aliases"] = json!(["different"]);
    let no = s.input(
        &["provider", "add", "-", "--job", "pull"],
        doc.to_string().as_bytes(),
        3,
    );
    // No code outside R7's classes, and the hint that lists each job's keys
    // and the commands that copy them in, for a file as for standard input.
    let missing = "error: cannot register for pull: missing operation openbindings.kind-descriptor.describeKind; nothing was registered (ERR_DELEGATE)\n\
         hint: ob help delegation lists each job's operation keys and the commands that copy them in\n";
    assert_eq!(text(&no.stderr), missing);
    s.file("-bridge.json", doc.to_string());
    let named = s.call(
        &["provider", "add", "--job", "pull", "--", "-bridge.json"],
        3,
    );
    assert_eq!(text(&named.stderr), missing);
    let mut undecidable: Value = serde_json::from_str(&callable(job_contract::pull())).unwrap();
    undecidable["operations"][key]["input"] =
        json!({"$ref":"https://schemas.example.invalid/missing"});
    let yes = s.input(
        &["provider", "add", "-", "--job", "pull"],
        undecidable.to_string().as_bytes(),
        0,
    );
    // A comparison that cannot decide warns, with the cause in compat's
    // words.
    assert!(
        text(&yes.stderr).contains(&format!(
            "warning: could not establish compatibility of {key} with Kind Descriptor 0.1 for pull; \
             accepting the provider's correspondence claim\n  \
             input: <stdin> references the external schema https://schemas.example.invalid/missing \
             at /operations/{key}/input/$ref, and ob does not fetch it\n"
        )),
        "{}",
        text(&yes.stderr)
    );
    assert!(!yes.stdout.is_empty());
}

/// ob asks no delegate by running a program, so a binding that would run one
/// neither takes the place of an API nor competes with it.
#[test]
fn a_delegate_may_also_offer_a_command_line_tool() {
    let api: Value = serde_json::from_str(&callable(job_contract::pull())).unwrap();
    // A graph can run programs too.
    let tool = json!({"kind": "local.usage-7.7.r2", "data": {"document": "bin \"notes\""}});
    let graphs = json!({"kind": "local.operation-graph.r1"});
    let steps = json!({"nodes": {"step": {"operation": "step"}}, "edges": [["$input", "step"], ["step", "$output"]]});
    // An MCP server can be a program, so none counts, also not one at an address.
    let server = json!({"server": {"url": "http://127.0.0.1:9/mcp"}, "revisions": ["2025-11-25"]});
    let server = json!({"kind": MCP_KIND, "data": server});
    let call = json!({"tool": "ask", "input": "none", "output": "text"});
    for (source, data) in [(tool, None), (graphs, Some(steps)), (server, Some(call))] {
        let mut both = api.clone();
        both["sources"]["other"] = source.clone();
        for key in api["operations"].as_object().unwrap().keys() {
            let mut binding = json!({"operation": key, "source": "other", "preference": 1});
            if let Some(data) = &data {
                binding["data"] = data.clone();
            }
            both["bindings"][format!("{key}.other")] = binding;
        }
        both["operations"]["step"] = json!({});
        let mut only = both.clone();
        let bindings = only["bindings"].as_object_mut().unwrap();
        bindings.retain(|_, binding| binding["source"] == "other");

        let s = Install::new();
        let add = ["provider", "add", "-", "--job", "pull"];
        s.input(&add, both.to_string().as_bytes(), 0);
        let refused = s.input(&add, only.to_string().as_bytes(), 3);
        let why = format!(
            "is bound through {}, whose calls execute, and ob runs nothing to ask a provider",
            source["kind"].as_str().unwrap()
        );
        assert!(
            text(&refused.stderr).contains(&why),
            "{}",
            text(&refused.stderr)
        );
    }
}

/// Choice 76: delegate add's report carries each warning it prints: the
/// comparisons it could not decide, their causes as details, and that ob
/// could never ask the delegate to describe a kind.
#[test]
fn delegate_add_reports_every_warning_it_prints() {
    let s = Install::new();
    let key = "openbindings.kind-descriptor.describeKind";
    let mut doc: Value = serde_json::from_str(&callable(job_contract::pull())).unwrap();
    let missing = "https://schemas.example.invalid/missing";
    doc["operations"][key]["input"] = json!({ "$ref": missing });
    doc["operations"][key]["output"] = json!({ "$ref": missing });
    let bindings = doc["bindings"].as_object_mut().unwrap();
    bindings.remove("describeKind.http");
    let out = s.input(
        &["provider", "add", "-", "--job", "pull", "-F", "json"],
        doc.to_string().as_bytes(),
        0,
    );
    assert_eq!(
        warnings::check(&out.stdout, &out.stderr),
        [
            format!(
                "could not establish compatibility of {key} with Kind Descriptor 0.1 for pull; accepting the provider's correspondence claim"
            ),
            format!(
                "ob cannot ask this provider to describe a kind: no binding of its {key} uses a kind this ob invokes built in"
            ),
        ]
    );
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    let cause = |slot: &str| {
        format!(
            "{slot}: <stdin> references the external schema {missing} at /operations/{key}/{slot}/$ref, and ob does not fetch it"
        )
    };
    assert_eq!(
        report["warnings"][0]["details"],
        json!([cause("input"), cause("output")])
    );
}

/// Choice 76: and the warning of the discovery read that gave it the OBI.
#[test]
#[ignore = "requires permission to bind a loopback socket"]
fn delegate_add_reports_the_warning_of_its_discovery_read() {
    use std::{
        io::{BufRead, BufReader},
        net::TcpListener,
    };
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let body = callable(job_contract::pull());
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
        while !lines.next().unwrap().unwrap().is_empty() {}
        write!(stream,"HTTP/1.1 200 Test\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
    });
    let s = Install::new();
    let args = ["provider", "add", &origin, "--job", "pull", "-F", "json"];
    let out = s.call(&args, 0);
    server.join().unwrap();
    assert_eq!(
        warnings::check(&out.stdout, &out.stderr),
        [format!(
            "{origin}/.well-known/openbindings served the OBI as text/plain; HTTP Discovery (DISC-S-02) asks for application/vnd.openbindings+json, or application/json"
        )]
    );
}

/// Choice 76: every report of a command that reads the registrations carries
/// what it printed of them: a file that is no record, a record ob cannot
/// read and a delegate ob cannot ask. The harness checks the entries.
#[test]
fn reports_carry_every_warning_about_a_registration() {
    let s = Install::new();
    let unbound = s.seed("pull", job_contract::pull());
    let unread = s.seed("pull", &callable(job_contract::pull()));
    let dir = s.0.join("config").join("delegates");
    let damaged = dir.join(format!("{unread}.obi"));
    fs::write(&damaged, b"damaged").unwrap();
    fs::write(dir.join("stray.obi"), b"{}").unwrap();
    let ignored = format!(
        "ignored {}: its name is not a registration ID, so ob did not write it",
        dir.join("stray.obi").display()
    );
    let skipped = format!(
        "skipped registration {unread}: {} is not a valid registration record",
        damaged.display()
    );
    let unasked = format!(
        "provider {unbound} could not be asked: no binding of its openbindings.kind-descriptor.listKinds uses a kind this ob invokes built in"
    );
    s.file(
        "doc",
        r#"{"openbindings":"0.2.0","operations":{},"sources":{"s":{"kind":"other@1"}}}"#,
    );
    let found = |args: &[&str], code: i32| {
        let out = s.call(&[args, &["-F", "json"]].concat(), code);
        warnings::check(&out.stdout, &out.stderr)
    };
    let all = [ignored.clone(), skipped.clone(), unasked.clone()];
    assert_eq!(found(&["provider", "list"], 0), all[..2]);
    assert_eq!(found(&["kind"], 0), all);
    assert_eq!(found(&["kind", "local.openapi-3.1.r4"], 0), all);
    assert_eq!(found(&["source", "pull", "doc", "--check"], 4), all);
    assert_eq!(found(&["source", "pull", "doc", "--dry-run"], 4), all);
    let document =
        r#"{"document":{"openapi":"3.1.0","info":{"title":"t","version":"1"},"paths":{}}}"#;
    let add = ["source", "add", "doc", "t", "--kind"];
    let add = [&add[..], &["local.openapi-3.1.r4", "--data", document]].concat();
    let add = [&add[..], &["--dry-run"]].concat();
    // Built-in support outranks the delegate, which is not asked.
    assert_eq!(found(&add, 0), all[..2]);
    // -q answers through the exit status alone (STYLE S11).
    let quiet = s.call(&["source", "pull", "doc", "--check", "-q"], 4);
    assert!(quiet.stdout.is_empty() && quiet.stderr.is_empty());
    let quiet = s.call(&["validate", "doc", "--kinds", "-q"], 4);
    assert!(quiet.stdout.is_empty() && quiet.stderr.is_empty());
    // Its preference above built-in support's, the delegate could decide.
    let rank = dir.join(format!("{unbound}.obi"));
    let record = fs::read_to_string(&rank).unwrap();
    fs::write(&rank, record.replacen("{}}", "{\"pull\":\"1\"}}", 1)).unwrap();
    assert_eq!(
        found(&["kind", "local.openapi-3.1.r4"], 0)[2],
        format!("{unasked}; it might have ranked above the provider chosen")
    );
    // Every other command that chose a provider says who served in its
    // place, and for what (choice 79).
    let instead = |what: &str| {
        let mut all = all.clone();
        all[2] = format!("{unasked}; using built-in support for {what}");
        all
    };
    assert_eq!(found(&add, 0), instead("local.openapi-3.1.r4"));
    s.file(
        "api.obi.json",
        format!(r#"{{"openbindings":"0.2.0","operations":{{}},"sources":{{"api":{{"kind":"local.openapi-3.1.r4","data":{document}}}}}}}"#),
    );
    let pull = ["source", "pull", "api.obi.json", "--check"];
    assert_eq!(found(&pull, 0), instead("pull"));
    // A definite no is a report too.
    fs::remove_file(&rank).unwrap();
    fs::remove_file(&damaged).unwrap();
    assert_eq!(found(&["kind", "other@1"], 1), all[..1]);
}

#[test]
fn registrations_are_added_and_removed_idempotently() {
    let s = Install::new();
    let puller = callable(job_contract::pull());
    let id = s.add(&puller, "pull");
    // delegate add prints the ID as its result, and its summary (S1, S7),
    // with -F json too; a warning follows the summary (S2): here, that ob
    // could never ask the delegate to describe a kind.
    let mut undescribed: Value = serde_json::from_str(&puller).unwrap();
    undescribed["bindings"]
        .as_object_mut()
        .unwrap()
        .remove("describeKind.http");
    let undescribed = undescribed.to_string();
    let added = s.input(
        &["provider", "add", "-", "--job", "pull"],
        undescribed.as_bytes(),
        0,
    );
    let other = text(&added.stdout).trim().to_owned();
    assert!(
        text(&added.stderr).starts_with(&format!(
            "added registration {other} (Source Puller with Kind Descriptor)\n\
             warning: ob cannot ask this provider"
        )),
        "{}",
        text(&added.stderr)
    );
    let added = s.input(
        &["provider", "add", "-", "--job", "pull", "-F", "json"],
        undescribed.as_bytes(),
        0,
    );
    let third = serde_json::from_slice::<Value>(&added.stdout).unwrap()["delegate"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        text(&added.stderr).starts_with(&format!(
            "added registration {third} (Source Puller with Kind Descriptor)\n\
             warning: ob cannot ask this provider"
        )),
        "{}",
        text(&added.stderr)
    );
    for added in [other, third] {
        s.call(&["provider", "remove", &added], 0);
    }
    let removed = s.call(&["provider", "remove", &id], 0);
    assert!(removed.stdout.is_empty());
    assert_eq!(
        text(&removed.stderr),
        format!("removed registration {id} (Source Puller with Kind Descriptor)\n")
    );
    // An ID no registration has is named as already absent (e2e6-ci).
    assert_eq!(
        text(&s.call(&["provider", "remove", &id], 0).stderr),
        format!("already absent: registration {id}\n")
    );
    assert!(
        s.json(&["provider", "list"])["delegates"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert_ne!(s.add(&puller, "pull"), id);
}

#[test]
fn a_left_out_or_mistyped_job_gets_a_suggestion() {
    let s = Install::new();
    for (args, expected) in [
        (
            vec!["provider", "add", "bridge.obi.json", "invoke"],
            "error: ob provider add takes no further argument \"invoke\"\n\
             hint: did you mean --job invoke?\n",
        ),
        (
            vec!["provider", "add", "bridge.obi.json", "--job", "invok"],
            "error: --job takes pull or invoke, not \"invok\"\n\
             hint: did you mean --job invoke?\n",
        ),
        (
            vec!["provider", "list", "-F", "jsn"],
            "error: -F takes text or json, not \"jsn\"\nhint: did you mean -F json?\n",
        ),
        // Nothing close: the syntax hint, as before.
        (
            vec!["provider", "list", "-F", "yaml"],
            "error: -F takes text or json, not \"yaml\"\n\
             hint: ob provider list --help shows the syntax\n",
        ),
    ] {
        assert_eq!(text(&s.call(&args, 2).stderr), expected, "{args:?}");
    }
}

#[test]
fn the_version_line_takes_nothing_beside_it() {
    let s = Install::new();
    assert_eq!(
        text(&s.call(&["--version", "-F", "json"], 2).stderr),
        "error: ob --version takes no -F option\nhint: ob --help shows the syntax\n"
    );
    assert_eq!(
        text(&s.call(&["-V", "extra"], 2).stderr),
        "error: ob --version takes no further argument \"extra\"\nhint: ob --help shows the syntax\n"
    );
    let alone = s.call(&["--version"], 0);
    assert_eq!(
        text(&alone.stdout),
        format!(
            "ob {} (OpenBindings {}, revision {})\n",
            env!("CARGO_PKG_VERSION"),
            openbindings::APPLIED_SPEC_RELEASE,
            &openbindings::APPLIED_SPEC_REVISION[..7]
        )
    );
}

#[test]
fn an_admission_refusal_names_every_missing_operation() {
    let s = Install::new();
    let empty = r#"{"openbindings":"0.2.0","operations":{}}"#;
    let refused = s.input(
        &["provider", "add", "-", "--job", "invoke"],
        empty.as_bytes(),
        3,
    );
    assert!(
        text(&refused.stderr).starts_with(
            "error: cannot register for invoke: missing operations \
             openbindings.binding-invoker.invokeBinding, \
             openbindings.binding-invoker.preflightBinding, \
             openbindings.kind-descriptor.describeKind and \
             openbindings.kind-descriptor.listKinds; nothing was registered (ERR_DELEGATE)\n\
             hint: ob help delegation lists each job's operation keys"
        ),
        "{}",
        text(&refused.stderr)
    );
}

/// A refusal names every difference ob found, across operations and slots,
/// in the words compat prints for a realized check, with the interface each
/// operation comes from named in place of a shared contract's file
/// (choice 73). Several operations are each a detail line, their
/// differences under them; nothing points elsewhere to see them.
#[test]
fn an_admission_refusal_names_every_difference_in_compats_words() {
    let s = Install::new();
    let mut doc: Value = serde_json::from_str(job_contract::pull()).unwrap();
    let operations = &mut doc["operations"];
    operations["openbindings.kind-descriptor.describeKind"]["output"] = json!({"type":"string"});
    operations["openbindings.source-puller.pullSource"]["input"] = json!({"type":"null"});
    operations["openbindings.source-puller.pullSource"]["output"] = json!({"type":"number"});
    s.file("toy.obi.json", doc.to_string());
    let refused = s.call(&["provider", "add", "toy.obi.json", "--job", "pull"], 3);
    assert_eq!(
        text(&refused.stderr),
        "error: cannot register for pull: 2 operations are incompatible with the interfaces the job accepts; nothing was registered (ERR_DELEGATE)\n  openbindings.kind-descriptor.describeKind is incompatible with Kind Descriptor 0.1\n    output: toy.obi.json may produce the type \"string\", which Kind Descriptor 0.1 does not allow, at /\n  openbindings.source-puller.pullSource is incompatible with Source Puller 0.1\n    input: toy.obi.json does not allow the type \"object\", which Source Puller 0.1 allows, at /\nhint: make the listed inputs accept the job inputs and restrict the outputs to those allowed by the job, then register the corrected document\n"
    );
    assert!(refused.stdout.is_empty());
    assert_eq!(s.json(&["provider", "list"])["delegates"], json!([]));
    // The words are compat's own for the same pair, checked as realized.
    s.file("pull.obi.json", job_contract::pull());
    let compat = s.call(
        &[
            "compat",
            "toy.obi.json",
            "pull.obi.json",
            "--check-as",
            "realized",
        ],
        1,
    );
    for line in [
        "output: toy.obi.json may produce the type \"string\", which pull.obi.json does not allow",
        "input: toy.obi.json does not allow the type \"object\", which pull.obi.json allows",
    ] {
        assert!(
            text(&compat.stdout).contains(line),
            "{}",
            text(&compat.stdout)
        );
    }
}

#[test]
fn bad_arguments_and_refusals_leave_no_partial_enrollment() {
    let s = Install::new();
    s.file("bridge", job_contract::invoke());
    for flags in [
        vec![],
        vec!["--job", "pull", "--job", "pull"],
        vec!["--job", "unknown"],
        vec!["--job", "invoke", "--preference", "pull=1"],
        vec!["--job", "invoke", "--preference", "invoke=NaN"],
        vec!["--job", "invoke", "--preference", "invoke=Infinity"],
        vec![
            "--job",
            "invoke",
            "--preference",
            "invoke=0",
            "--preference",
            "invoke=1",
        ],
    ] {
        let mut args = vec!["provider", "add", "bridge"];
        args.extend(flags);
        assert!(s.call(&args, 2).stdout.is_empty());
    }
    // No registration exists yet: the message names the option instead.
    assert_eq!(
        text(
            &s.call(
                &[
                    "provider",
                    "add",
                    "bridge",
                    "--job",
                    "invoke",
                    "--preference",
                    "pull=1"
                ],
                2
            )
            .stderr
        ),
        "error: --preference is for job pull, which --job does not request\n\
         hint: ob provider add --help shows the syntax\n"
    );
    s.call(&["provider", "add", "missing", "--job", "pull"], 2);
    s.call(
        &[
            "provider", "add", "bridge", "--job", "invoke", "--job", "pull",
        ],
        3,
    );
    for (bad, code) in [
        (b"not JSON".as_slice(), "ERR_DOCUMENT_NON_CONFORMANT"),
        (br#"{"openbindings":"0.3.0"}"#, "ERR_UNSUPPORTED_VERSION"),
    ] {
        assert!(
            text(
                &s.input(&["provider", "add", "-", "--job", "invoke"], bad, 3)
                    .stderr
            )
            .contains(code)
        );
    }
    assert_eq!(s.json(&["provider", "list"])["delegates"], json!([]));
    s.add(&callable(job_contract::pull()), "pull");
    let before = s.json(&["provider", "list"]);
    s.call(&["provider", "remove", "../../other"], 0);
    assert_eq!(s.json(&["provider", "list"]), before);
}

#[test]
fn concurrent_registrations_are_not_lost() {
    let s = Install::new();
    s.file("bridge", callable(job_contract::pull()));
    let ids: Vec<_> = thread::scope(|scope| {
        let handles: Vec<_> = (0..4)
            .map(|_| scope.spawn(|| s.call(&["provider", "add", "bridge", "--job", "pull"], 0)))
            .collect();
        handles
            .into_iter()
            .map(|h| {
                String::from_utf8(h.join().unwrap().stdout)
                    .unwrap()
                    .trim()
                    .to_owned()
            })
            .collect()
    });
    assert_eq!(
        s.json(&["provider", "list"])["delegates"]
            .as_array()
            .unwrap()
            .len(),
        4
    );
    let mut unique = ids.clone();
    unique.sort();
    unique.dedup();
    assert_eq!(unique.len(), 4, "{ids:?}");
}

#[test]
fn source_add_help_points_to_the_shared_document_limits() {
    let s = Install::new();
    let adding = s.call(&["help", "adding-sources"], 0).stdout;
    let adding = std::str::from_utf8(&adding).unwrap().replace('\n', " ");
    assert!(adding.contains(
        "The description, checked source entry and resulting OBI share the document limits (ob help documents)."
    ));
    assert!(!adding.contains("72 MiB"));
    let documents = s.call(&["help", "documents"], 0).stdout;
    let documents = std::str::from_utf8(&documents).unwrap().replace('\n', " ");
    assert!(documents.contains("72 MiB (75,497,472 bytes), 3,000,000 JSON values"));
    assert!(documents.contains("Other tools built on the SDK may use its defaults"));
}

#[test]
fn help_topics_and_full_and_short_command_pages() {
    let s = Install::new();
    for (name, expected) in [
        ("obi", include_str!("../src/install/help/obi.txt")),
        (
            "documents",
            include_str!("../src/install/help/documents.txt"),
        ),
        (
            "exit-codes",
            include_str!("../src/install/help/exit-codes.txt"),
        ),
        ("output", include_str!("../src/install/help/output.txt")),
        (
            "interfaces",
            include_str!("../src/install/help/interfaces.txt"),
        ),
    ] {
        for args in [vec!["help", name], vec!["help", name, "-h"]] {
            assert_eq!(s.call(&args, 0).stdout, expected.as_bytes());
        }
        s.call(&[name], 2);
    }
    assert_eq!(s.call(&["help"], 0).stdout, s.call(&["--help"], 0).stdout);
    assert_eq!(
        s.call(&["help", "help"], 0).stdout,
        s.call(&["help", "--help"], 0).stdout
    );
    assert_eq!(
        s.call(&["help", "--help"], 0).stdout,
        include_bytes!("../src/install/help/help.txt")
    );
    assert_eq!(
        s.call(&["completion", "--help"], 0).stdout,
        include_bytes!("../src/install/help/completion.txt")
    );
    for parts in [
        vec!["kind"],
        vec!["provider"],
        vec!["provider", "add"],
        vec!["provider", "list"],
        vec!["provider", "remove"],
        vec!["completion"],
        vec!["source", "pull"],
    ] {
        let mut full = parts.clone();
        full.push("--help");
        let mut alias = vec!["help"];
        alias.extend(&parts);
        assert_eq!(
            s.call(&alias, 0).stdout,
            s.call(&full, 0).stdout,
            "{alias:?}"
        );
        let mut short = parts.clone();
        short.push("-h");
        alias.push("-h");
        assert_eq!(s.call(&alias, 0).stdout, s.call(&short, 0).stdout);
    }
    s.call(&["help", "absent", "-h"], 2);
    s.call(&["completion", "unknown"], 2);
    // Parser errors are ob's own lines (STYLE S4): <shell> is one argument
    // with four values, and every word after help names a command or a
    // topic.
    for (args, expected) in [
        (
            vec!["completion"],
            "error: ob completion needs <shell>\nhint: ob completion --help shows the syntax\n",
        ),
        (
            vec!["completion", "tcsh"],
            "error: <shell> takes bash, zsh, fish or powershell, not \"tcsh\"\nhint: ob completion --help shows the syntax\n",
        ),
        (
            vec!["help", "nonexistent"],
            "error: ob help has no topic or command named \"nonexistent\"\nhint: ob help lists them\n",
        ),
        (
            vec!["help", "source", "nonexistent"],
            "error: ob help has no topic or command named \"source nonexistent\"\nhint: ob help lists them\n",
        ),
        (
            vec!["help", "completion", "bash"],
            "error: ob help has no topic or command named \"completion bash\"\nhint: ob help lists them\n",
        ),
        (
            vec!["help", "obi", "extra"],
            "error: ob help has no topic or command named \"obi extra\"\nhint: ob help lists them\n",
        ),
    ] {
        let out = s.call(&args, 2);
        assert!(out.stdout.is_empty());
        assert_eq!(text(&out.stderr), expected, "{args:?}");
    }
}

/// What choice 76 changed in the help page and the interfaces topic, which
/// no frozen description records.
#[test]
fn the_help_page_and_the_interfaces_topic_say_what_choice_76_ruled() {
    let s = Install::new();
    for (page, says) in [
        (
            "help",
            "a summary cut from it: its usage, its first paragraph, its commands on a\n\
             group's page, its arguments, options and examples.",
        ),
        (
            "interfaces",
            "ERR_DOCUMENT_CHANGED for a file that changed after ob read it;\n",
        ),
    ] {
        let printed = s.call(&["help", page], 0);
        assert!(text(&printed.stdout).contains(says), "ob help {page}");
    }
}

#[test]
fn completion_covers_the_generated_tree_in_all_four_shells() {
    let s = Install::new();
    let surface: Value = serde_json::from_str(include_str!("fixtures/surface.json")).unwrap();
    fn visit(node: &Value, rows: &mut Vec<(String, Vec<String>)>) {
        let mut flags = vec!["-h".to_owned(), "--help".to_owned()];
        for flag in node["flags"].as_array().into_iter().flatten() {
            flags.push(format!("--{}", flag["name"].as_str().unwrap()));
            if let Some(short) = flag["short"].as_str() {
                flags.push(format!("-{short}"));
            }
        }
        rows.push((node["path"].as_str().unwrap().to_owned(), flags));
        for child in node["children"].as_array().into_iter().flatten() {
            visit(child, rows);
        }
    }
    let mut commands = Vec::new();
    visit(&surface, &mut commands);
    for shell in ["bash", "zsh", "fish", "powershell"] {
        let output = s.call(&["completion", shell], 0);
        let script = text(&output.stdout);
        assert!(output.stderr.is_empty());
        if shell == "zsh" {
            // Every value has a hint: no generic completion falls back to files.
            assert!(
                !script.contains("_default"),
                "zsh completes files for a value"
            );
        }
        assert!(!script.contains("createTask.http"));
        for topic in ["obi", "documents", "exit-codes", "output", "interfaces"] {
            assert!(script.contains(topic), "{shell}: {topic}");
        }
        for (path, flags) in &commands {
            let mut words = path.split_whitespace().skip(1);
            let mut fish_condition = words.next().map_or_else(
                || "__fish_ob_needs_command".to_owned(),
                |root| format!("__fish_ob_using_subcommand {root}"),
            );
            for word in words {
                fish_condition.push_str(&format!("; and __fish_seen_subcommand_from {word}"));
            }
            let fish_prefix = format!("complete -c ob -n \"{fish_condition}");
            let in_fish_context = |line: &str| {
                line.strip_prefix(&fish_prefix).is_some_and(|rest| {
                    rest.starts_with("\" ")
                        || rest.starts_with("; and not __fish_seen_subcommand_from ")
                })
            };
            for flag in flags {
                let spelling = if shell == "fish" {
                    if let Some(long) = flag.strip_prefix("--") {
                        format!("-l {long} ")
                    } else {
                        format!("-s {} ", &flag[1..])
                    }
                } else {
                    flag.to_string()
                };
                if shell == "fish" {
                    assert!(
                        script
                            .lines()
                            .filter(|line| in_fish_context(line))
                            .any(|line| line.contains(&spelling)),
                        "{shell}: {path} {flag}"
                    );
                } else {
                    assert!(script.contains(&spelling), "{shell}: {path} {flag}");
                }
            }
        }
        // Execute bash's completer in every command context. Also verify the
        // powershell completer's per-command model (pwsh is optional).
        if shell == "bash" && installed("bash") {
            s.file("ob.bash", script);
            let mut calls = String::from("source ob.bash\n");
            for (path, flags) in &commands {
                if let Some((parent, child)) = path.rsplit_once(' ') {
                    calls.push_str(&format!(
                        "COMP_WORDS=({parent} {child}); COMP_CWORD={}; _ob ob {child} ''; case \" ${{COMPREPLY[*]}} \" in *' {child} '*) ;; *) echo '{parent} lacks {child}'; exit 1;; esac\n",
                        parent.split_whitespace().count()
                    ));
                }
                calls.push_str(&format!(
                    "COMP_WORDS=({path} -); COMP_CWORD={}; _ob ob - ''; ",
                    path.split_whitespace().count()
                ));
                for flag in flags {
                    calls.push_str(&format!("case \" ${{COMPREPLY[*]}} \" in *' {flag} '*) ;; *) echo '{path} lacks {flag}'; exit 1;; esac\n"));
                }
            }
            calls.push_str("COMP_WORDS=(ob provider add --job in); COMP_CWORD=4; _ob ob in --job; [[ \"${COMPREPLY[*]}\" == invoke ]] || exit 1\n");
            calls.push_str("COMP_WORDS=(ob help ex); COMP_CWORD=2; _ob ob ex help; [[ \"${COMPREPLY[*]}\" == exit-codes ]] || exit 1\n");
            calls.push_str("COMP_WORDS=(ob completion p); COMP_CWORD=2; _ob ob p completion; [[ \"${COMPREPLY[*]}\" == powershell ]] || exit 1\n");
            // A value that is no path offers no file names; a document's does.
            for (words, word, previous) in [
                ("ob provider add --preference ''", "''", "--preference"),
                ("ob source add x.json k --kind ''", "''", "--kind"),
                ("ob validate x.json --input ''", "''", "--input"),
            ] {
                calls.push_str(&format!("COMP_WORDS=({words}); COMP_CWORD=$((${{#COMP_WORDS[@]}} - 1)); _ob ob {word} {previous}; [[ -z \"${{COMPREPLY[*]}}\" ]] || {{ echo '{previous} offers files'; exit 1; }}\n"));
            }
            calls.push_str("COMP_WORDS=(ob provider add ob.ba); COMP_CWORD=3; _ob ob ob.ba add; [[ \"${COMPREPLY[*]}\" == ob.bash ]] || exit 1\n");
            // A value attached with = is its option's, as zsh has it
            // (e2e6-ci step 1). bash 4 and later split --format=json at the
            // =, which is then the word being completed or the one before
            // it; bash 3 keeps the word whole.
            for (words, word, previous, expected) in [
                ("ob validate --format = ''", "''", "=", "text json"),
                ("ob validate --format = j", "j", "=", "json"),
                ("ob validate --format =", "''", "--format", "text json"),
                ("ob validate -F = ''", "''", "=", "text json"),
                ("ob validate --format = ob.ba", "ob.ba", "=", ""),
                ("ob show --format = json ob.ba", "ob.ba", "json", "ob.bash"),
                ("ob source pull x.json k --apply = ''", "''", "=", ""),
            ] {
                calls.push_str(&format!("COMP_WORDS=({words}); COMP_CWORD=$((${{#COMP_WORDS[@]}} - 1)); _ob ob {word} {previous}; [[ \"${{COMPREPLY[*]}}\" == \"{expected}\" ]] || {{ echo '[{words}] offers '\"${{COMPREPLY[*]}}\"; exit 1; }}\n"));
            }
            calls.push_str("if ((BASH_VERSINFO[0] < 4)); then COMP_WORDS=(ob validate --format=j); COMP_CWORD=2; _ob ob j validate; [[ \"${COMPREPLY[*]}\" == json ]] || exit 1; fi\n");
            s.file("check.bash", calls);
            let run = Command::new("bash")
                .current_dir(&s.0)
                .arg("check.bash")
                .output()
                .unwrap();
            assert!(
                run.status.success(),
                "{}{}",
                text(&run.stdout),
                text(&run.stderr)
            );
        }
        if shell == "powershell" {
            let model = script
                .lines()
                .find_map(|l| l.strip_prefix("$obCommands = ConvertFrom-Json -InputObject '"))
                .unwrap()
                .trim_end_matches('\'')
                .replace("''", "'");
            let model: Value = serde_json::from_str(&model).unwrap();
            for (path, flags) in &commands {
                if let Some((parent, child)) = path.rsplit_once(' ') {
                    assert!(
                        model[parent]["commands"]
                            .as_array()
                            .unwrap()
                            .contains(&json!(child)),
                        "{parent} lacks {child}"
                    );
                }
                let present = model[path]["flags"].as_array().unwrap();
                for f in flags {
                    assert!(present.contains(&json!(f)), "{path} {f}");
                }
            }
            assert_eq!(
                model["ob provider add"]["choices"]["--job"],
                json!(["pull", "invoke"])
            );
            assert_eq!(
                model["ob completion"]["values"],
                json!(["bash", "zsh", "fish", "powershell"])
            );
            assert_eq!(model["ob completion"]["commands"], json!([]));
        }
        if shell == "powershell" && installed("pwsh") {
            s.file("ob.ps1", script);
            s.file(
                "check.ps1",
                r#"
$ErrorActionPreference = 'Stop'
. ./ob.ps1
foreach ($case in @(
    @{ line = 'ob help ex'; expected = 'exit-codes' },
    @{ line = 'ob provider add bridge --jo'; expected = '--job' },
    @{ line = 'ob provider add bridge --job in'; expected = 'invoke' },
    @{ line = 'ob kind --format=j'; expected = '--format=json' }
)) {
    $matches = (TabExpansion2 $case.line ($case.line.Length)).CompletionMatches.CompletionText
    if ($matches -cnotcontains $case.expected) { throw "Completion failed for $($case.line)" }
}
"#,
            );
            let mut directories = vec![
                std::path::Path::new(env!("CARGO_BIN_EXE_ob"))
                    .parent()
                    .unwrap()
                    .to_owned(),
            ];
            directories.extend(std::env::split_paths(
                &std::env::var_os("PATH").unwrap_or_default(),
            ));
            let run = Command::new("pwsh")
                .current_dir(&s.0)
                .env("OB_CONFIG_DIR", s.0.join("config"))
                .env("PATH", std::env::join_paths(directories).unwrap())
                .args(["-NoProfile", "-File", "check.ps1"])
                .output()
                .unwrap();
            assert!(run.status.success(), "{}", text(&run.stderr));
        }
        if shell == "zsh" && installed("zsh") {
            s.file("_ob", script);
            let mut check = include_str!("support/completion.zsh").to_owned();
            for (path, flags) in &commands {
                if let Some((parent, child)) = path.rsplit_once(' ') {
                    let function = format!("_{}_commands", parent.replace(' ', "__subcmd__"));
                    check.push_str(&format!("check_child {function} {child} || exit 1\n"));
                }
                check.push_str(&format!(
                    "check_case '{path}' {} || exit 1\n",
                    flags.join(" ")
                ));
            }
            s.file("check.zsh", check);
            let run = Command::new("zsh")
                .current_dir(&s.0)
                .args(["-f", "check.zsh"])
                .output()
                .unwrap();
            assert!(run.status.success(), "{}", text(&run.stderr));
        }
        if shell == "fish" && installed("fish") {
            s.file("ob.fish", script);
            let output = Command::new("fish")
                .args([
                    "--no-config",
                    "-c",
                    "source ob.fish; complete -C 'ob provider add --job in'",
                ])
                .current_dir(&s.0)
                .output()
                .unwrap();
            assert!(output.status.success() && text(&output.stdout).contains("invoke"));
        }
    }
}

#[test]
fn undetermined_refusal_names_the_rules_and_changes_nothing() {
    let s = Install::new();
    let too_deep = format!(
        r#"{{"openbindings":"0.2.0","operations":{{}},"x-nested":{}0{}}}"#,
        "[".repeat(10_001),
        "]".repeat(10_001)
    );
    let out = s.input(
        &["provider", "add", "-", "--job", "pull"],
        too_deep.as_bytes(),
        3,
    );
    assert!(out.stdout.is_empty());
    let err = text(&out.stderr);
    assert!(
        err.contains("OBI-01") && err.contains("ERR_DOCUMENT_UNDETERMINED"),
        "{err}"
    );
    assert_eq!(s.json(&["provider", "list"])["delegates"], json!([]));
}

#[test]
fn exact_preferences_sort_and_unknown_support_stays_distinct() {
    let s = Install::new();
    let puller = callable(job_contract::pull());
    let mut ids = Vec::new();
    for pref in [
        "9007199254740992",
        "9007199254740993",
        "1e9999",
        "-1e-9999",
        "-0.00",
    ] {
        let flag = format!("pull={pref}");
        let out = s.input(
            &[
                "provider",
                "add",
                "-",
                "--job",
                "pull",
                "--preference",
                &flag,
            ],
            puller.as_bytes(),
            0,
        );
        ids.push(text(&out.stdout).trim().to_owned());
    }
    // Parse as exact JSON: this report includes a finite number outside
    // binary64. ob kind <kind> lists every candidate in rank order.
    let out = s.call(&["kind", "local.openapi-3.1.r4", "-F", "json"], 0);
    let value = openbindings::JsonValue::parse(out.stdout).unwrap();
    let pull = value.at("/jobs/0").unwrap();
    let order: Vec<_> = pull
        .get("candidates")
        .unwrap()
        .elements()
        .unwrap()
        .map(|c| {
            (
                c.get("provider").unwrap().as_str().unwrap(),
                c.get("preference").unwrap().number_text().unwrap(),
            )
        })
        .collect();
    let order: Vec<_> = order.iter().map(|(p, n)| (&**p, *n)).collect();
    assert_eq!(
        order,
        [
            (&*ids[2], "1e9999"),
            (&*ids[1], "9007199254740993"),
            (&*ids[0], "9007199254740992"),
            ("built-in", "0"),
            (&*ids[4], "-0.00"),
            (&*ids[3], "-1e-9999")
        ]
    );
    // Only built-in support could be asked; the three that rank above it
    // could not, nothing answering where they are, and might have been
    // chosen.
    assert_eq!(
        pull.get("provider").unwrap().as_str().as_deref(),
        Some("built-in")
    );
    assert_eq!(
        text(&out.stderr).matches("might have ranked above").count(),
        3
    );
}

#[test]
#[ignore = "requires permission to bind a loopback socket"]
fn j28_registration_fetches_the_obi_once_and_preserves_origin_statuses() {
    use std::{
        io::{BufRead, BufReader},
        net::TcpListener,
    };
    fn serve(
        status: u16,
        body: String,
        expected: &'static str,
    ) -> (String, thread::JoinHandle<()>) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
            assert_eq!(
                lines.next().unwrap().unwrap(),
                format!("GET {expected} HTTP/1.1")
            );
            for line in lines {
                let line = line.unwrap();
                if line.is_empty() {
                    break;
                }
                assert!(!line.to_ascii_lowercase().starts_with("authorization:"));
            }
            write!(stream,"HTTP/1.1 {status} Test\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
        });
        (origin, handle)
    }
    let s = Install::new();
    let puller = callable(job_contract::pull());
    for (path, request, status, code) in [
        ("/grpc-bridge.obi.json", "/grpc-bridge.obi.json", 200, 0),
        ("", "/.well-known/openbindings", 200, 0),
        ("", "/.well-known/openbindings", 404, 1),
        ("/", "/.well-known/openbindings", 401, 2),
        ("/?v=2#section", "/?v=2", 200, 0),
        ("/missing", "/missing", 404, 2),
        ("/gated", "/gated", 403, 2),
    ] {
        let (origin, server) = serve(status, puller.clone(), request);
        let result = s.call(
            &[
                "provider",
                "add",
                &format!("{origin}{path}"),
                "--job",
                "pull",
            ],
            code,
        );
        server.join().unwrap();
        if code == 0 {
            let id = text(&result.stdout).trim();
            let listed = s.json(&["provider", "list"]);
            let row = listed["delegates"]
                .as_array()
                .unwrap()
                .iter()
                .find(|d| d["id"] == id)
                .unwrap();
            assert_eq!(
                row["interface"],
                serde_json::from_str::<Value>(&puller).unwrap()
            );
        }
    }
    // The signed URL is sent as supplied, but is never echoed in an error or hint.
    for body in [
        r#"{"openbindings":"9.0.0"}"#,
        r#"{"openbindings":"0.2.0","operations":null}"#,
    ] {
        let path = "/doc?sig=DO_NOT_ECHO";
        let (origin, server) = serve(200, body.to_owned(), path);
        let error = s.call(
            &[
                "provider",
                "add",
                &format!("{origin}{path}"),
                "--job",
                "invoke",
            ],
            3,
        );
        server.join().unwrap();
        assert!(!text(&error.stderr).contains("DO_NOT_ECHO"));
    }
}

#[test]
fn published_schemas_accept_the_actual_delegate_reports() {
    use openbindings::{ExternalSchema, ExternalSchemas, JsonValue, ValueOutcome};
    use openbindings_json_schema_evaluator::DefaultEvaluator;
    let s = Install::new();
    let added = s.input(
        &["provider", "add", "-", "--job", "pull", "-F", "json"],
        callable(job_contract::pull()).as_bytes(),
        0,
    );
    let listed = s.call(&["provider", "list", "-F", "json"], 0);
    let cases = [
        (
            "delegate",
            include_str!("../schemas/reports/1/delegate.json"),
            added.stdout,
        ),
        (
            "delegate-list",
            include_str!("../schemas/reports/1/delegate-list.json"),
            listed.stdout,
        ),
    ];
    let uri = |name: &str| format!("https://example.test/reports/1/{name}.json");
    let common = include_str!("../schemas/reports/1/common.json");
    let documents = cases.iter().map(|(name, data, _)| (*name, *data));
    let resources =
        ExternalSchemas::new(documents.chain([("common", common)]).map(|(name, data)| {
            ExternalSchema {
                uri: uri(name),
                document: JsonValue::parse(data).unwrap(),
            }
        }))
        .unwrap();
    for (name, _, report) in cases {
        let json = JsonValue::parse(report).unwrap();
        let schema = resources
            .prepare(&uri(name), &DefaultEvaluator::new())
            .unwrap();
        assert!(
            matches!(schema.evaluate(&json), ValueOutcome::Satisfies),
            "{name}"
        );
    }
}

#[test]
fn document_url_credentials_are_refused_without_disclosure() {
    let s = Install::new();
    for (url, expected) in [
        (
            "http://user:DO_NOT_ECHO@localhost",
            "error: cannot fetch http://localhost: ob fetches only http and https URLs without credentials (ERR_DOCUMENT_UNREADABLE)\nhint: give the document's final URL or a local document file\n",
        ),
        (
            "ftp://user:DO_NOT_ECHO@localhost/doc",
            "error: ftp://localhost/doc is not an http or https URL\n\
             hint: ob provider add --help shows the syntax\n",
        ),
    ] {
        let refused = s.call(&["provider", "add", url, "--job", "invoke"], 2);
        assert!(refused.stdout.is_empty());
        assert_eq!(text(&refused.stderr), expected);
    }
    assert_eq!(s.json(&["provider", "list"])["delegates"], json!([]));
    // A report names a refused URL as every message does, its userinfo and
    // query left out, and a hint never repeats them.
    let url = "http://user:DO_NOT_ECHO@localhost/doc?token=DO_NOT_ECHO";
    let refused = s.call(&["validate", url, "-F", "json"], 2);
    let report: Value = serde_json::from_slice(&refused.stdout).unwrap();
    assert_eq!(report["documents"][0]["document"], "http://localhost/doc");
    assert!(!text(&refused.stdout).contains("DO_NOT_ECHO"));
    assert!(!text(&refused.stderr).contains("DO_NOT_ECHO"));
    let canonical = s.call(
        &[
            "fmt",
            "--canonical",
            "http://user:DO_NOT_ECHO@localhost/doc",
        ],
        2,
    );
    assert_eq!(
        text(&canonical.stderr),
        "error: ob fmt --canonical reads a path or -, not a URL\n\
         hint: ob show '<url>' -F json | ob fmt --canonical -\n"
    );
}

#[test]
fn one_damaged_record_is_skipped_with_a_warning_and_its_id_never_reused() {
    let s = Install::new();
    let puller = callable(job_contract::pull());
    let first = s.add(&puller, "pull");
    let second = s.add(&puller, "pull");
    let dir = s.0.join("config").join("delegates");
    let damaged = dir.join(format!("{second}.obi"));
    fs::write(&damaged, b"PRIVATE_CORRUPT_CONTENT").unwrap();
    fs::write(dir.join("stray.obi"), b"{}").unwrap();
    let skipped = format!(
        "warning: skipped registration {second}: {} is not a valid registration record\nhint: ob provider remove {second} removes it\n",
        damaged.display()
    );
    let stray = format!(
        "warning: ignored {}: its name is not a registration ID, so ob did not write it\nhint: move that file out of the registration directory\n",
        dir.join("stray.obi").display()
    );
    // Every listing and every assembly of the installed kinds goes on.
    for args in [
        vec!["provider", "list", "-F", "json"],
        vec!["kind", "local.openapi-3.1.r4"],
        vec!["kind"],
    ] {
        let out = s.call(&args, 0);
        let err = text(&out.stderr);
        assert!(
            err.starts_with(&format!("{stray}{skipped}")),
            "{args:?}: {err}"
        );
        assert!(!err.contains("PRIVATE_CORRUPT_CONTENT"));
    }
    assert_eq!(
        s.json(&["provider", "list"])["delegates"][0]["id"],
        first.as_str()
    );
    // It might have supported the kind, so nothing supports it is no verdict.
    s.call(&["kind", "x@1"], 4);
    s.call(&["provider", "remove", &first], 0);
    fs::remove_file(dir.join("sequence")).unwrap();
    let add = s.input(
        &["provider", "add", "-", "--job", "pull"],
        puller.as_bytes(),
        2,
    );
    assert!(text(&add.stderr).contains("registration sequence is missing"));
    assert!(!dir.join(format!("{first}.obi")).exists());
    s.call(&["provider", "remove", &second], 0);
    assert!(
        s.call(&["provider", "list"], 0)
            .stderr
            .starts_with(stray.as_bytes())
    );
}

/// A delegate OBI whose operations are bound through the built-in OpenAPI
/// kind, whose calls do not execute, except invokeBinding's frames, which
/// go through `frames`, a kind only a delegate might support.
fn framed_elsewhere() -> Value {
    let mut doc = bound_through_openapi(job_contract::invoke());
    doc["sources"]["frames"] = json!({"kind": "example.frames@1"});
    doc["bindings"]["openbindings.binding-invoker.invokeBinding"]["source"] = "frames".into();
    doc
}
/// The hint after delegate add warns or refuses because of how ob reaches
/// a delegate.
/// It says what the delegate pages say, in their words (choice 74).
const REACH: &str = "hint: registering invokes no job; ob reaches a provider only through bindings of a kind it invokes built in, which ob kind lists\n";
/// A delegate OBI with every operation bound through the built-in OpenAPI
/// 3.1 kind, which cannot carry a two-way invocation frame stream.
fn bound_through_openapi(contract: &str) -> Value {
    let mut doc: Value = serde_json::from_str(contract).unwrap();
    let ok = json!({"responses": {"200": {"description": "ok"}}});
    doc["sources"] = json!({"api": {"kind": openbindings_openapi::KIND_31, "data": {"document": {
        "openapi": "3.1.0", "info": {"title": "Tools", "version": "1"},
        "servers": [{"url": "https://tools.example.com"}],
        "paths": {"/kinds": {"get": ok}, "/b": {"post": ok}}}}}});
    let mut bindings = serde_json::Map::new();
    for op in doc["operations"].as_object().unwrap().keys() {
        bindings.insert(
            op.clone(),
            json!({"operation": op, "source": "api", "data": {"path": "/kinds", "method": "get"}}),
        );
    }
    doc["bindings"] = bindings.into();
    doc
}

/// A fixed answer is right for the list of a delegate's kinds. It cannot carry a call.
#[test]
fn a_fixed_answer_lists_kinds_and_carries_no_call() {
    let fix = |doc: &mut Value, operation: &str, data: Value| {
        doc["sources"]["fixed"] = json!({"kind": LITERAL_KIND});
        let bindings = doc["bindings"].as_object_mut().unwrap();
        bindings.retain(|_, binding| binding["operation"] != operation);
        let fixed = json!({"operation": operation, "source": "fixed", "data": data});
        bindings.insert("fixed".into(), fixed);
    };
    let s = Install::new();
    let mut invoker = bound_through_openapi(job_contract::invoke());
    let invoke = "openbindings.binding-invoker.invokeBinding";
    fix(&mut invoker, invoke, json!({"kind": "complete"}));
    let add = ["provider", "add", "-", "--job", "invoke"];
    let refused = s.input(&add, invoker.to_string().as_bytes(), 3);
    assert_eq!(
        text(&refused.stderr),
        format!(
            "error: cannot register for invoke: {invoke} exchanges a stream of frames, but the \
             binding ob would call it through, fixed, uses {LITERAL_KIND}, which takes no input \
             and gives one fixed answer; nothing was registered (ERR_DELEGATE)\n"
        )
    );
    let mut puller = serde_json::from_str(&callable(job_contract::pull())).unwrap();
    let kinds = serde_json::from_str(MINI_TEXT).unwrap();
    fix(&mut puller, "openbindings.kind-descriptor.listKinds", kinds);
    s.add(&puller.to_string(), "pull");
    let listed = s.call(&["kind"], 0);
    assert!(text(&listed.stdout).contains("mini.text@1"), "{listed:?}");
}

/// An invoke registration needs a binding of invokeBinding that ob would
/// call it through, as a call selects one, and that carries a stream of
/// frames. No kind built into this ob carries one, so it registers no
/// invoke delegate at all (choice 74).
#[test]
fn invoke_registration_needs_a_binding_that_can_carry_frames() {
    let s = Install::new();
    let frames = "openbindings.binding-invoker.invokeBinding exchanges a stream of frames, \
         but the binding ob would call it through";
    let one_input = "uses local.openapi-3.1.r4, which carries no such stream; \
         nothing was registered (ERR_DELEGATE)";
    // The binding already uses a kind ob invokes built in, and none carries
    // frames, so no step follows: no hint (S6).
    let refusal = format!(
        "error: cannot register for invoke: {frames}, openbindings.binding-invoker.invokeBinding, \
         {one_input}\n"
    );
    // Refused before anything is written, with no correspondence hint.
    let refused = s.input(
        &["provider", "add", "-", "--job", "invoke"],
        bound_through_openapi(job_contract::invoke())
            .to_string()
            .as_bytes(),
        3,
    );
    assert_eq!(text(&refused.stderr), refusal);
    assert!(refused.stdout.is_empty());
    assert_eq!(
        s.json(&["provider", "list"]),
        json!({"formatVersion":1,"delegates":[],"warnings":[]})
    );
    // A one-value built-in binding beside one only a delegate might carry:
    // a call would choose the built-in one, which cannot carry the frames.
    let mut mixed = bound_through_openapi(job_contract::invoke());
    mixed["sources"]["frames"] = json!({"kind": "example.frames@1"});
    mixed["bindings"]["framed"] =
        json!({"operation": "openbindings.binding-invoker.invokeBinding", "source": "frames"});
    let refused = s.input(
        &["provider", "add", "-", "--job", "invoke"],
        mixed.to_string().as_bytes(),
        3,
    );
    assert_eq!(text(&refused.stderr), refusal);
    // Beside a route failure, listKinds with no binding, the hint on how
    // ob reaches a delegate names that one's next step.
    let mut unlisted = bound_through_openapi(job_contract::invoke());
    unlisted["bindings"]
        .as_object_mut()
        .unwrap()
        .remove("openbindings.kind-descriptor.listKinds");
    let refused = s.input(
        &["provider", "add", "-", "--job", "invoke"],
        unlisted.to_string().as_bytes(),
        3,
    );
    let stderr = text(&refused.stderr);
    // The sentence counts the reasons, which differ, so it names none.
    assert!(
        stderr.starts_with(
            "error: cannot register for invoke: ob could not call 2 of the provider's \
             operations; nothing was registered (ERR_DELEGATE)\n"
        ),
        "{stderr}"
    );
    assert!(stderr.contains(&format!("\n  {frames}, ")), "{stderr}");
    assert!(
        stderr.contains(
            "\n  no binding of openbindings.kind-descriptor.listKinds uses a kind this ob invokes built in\n"
        ),
        "{stderr}"
    );
    assert!(stderr.ends_with(&format!("\n{REACH}")), "{stderr}");
    // Two built-in bindings that nothing chooses between: no call could
    // choose one. An alias names the operation by its key, then the
    // accepted key.
    let mut aliased = bound_through_openapi(job_contract::invoke());
    let ops = aliased["operations"].as_object_mut().unwrap();
    let mut op = ops
        .remove("openbindings.binding-invoker.invokeBinding")
        .unwrap();
    op["aliases"] = json!(["openbindings.binding-invoker.invokeBinding"]);
    ops.insert("invoke".into(), op);
    aliased["bindings"]["openbindings.binding-invoker.invokeBinding"]["operation"] =
        "invoke".into();
    aliased["bindings"]["second"] =
        json!({"operation": "invoke", "source": "api", "data": {"path": "/b", "method": "post"}});
    let refused = s.input(
        &["provider", "add", "-", "--job", "invoke"],
        aliased.to_string().as_bytes(),
        3,
    );
    assert_eq!(
        text(&refused.stderr),
        "error: cannot register for invoke: more than one binding of invoke \
         (openbindings.binding-invoker.invokeBinding) uses a kind this ob invokes built in, \
         and nothing chooses between them; nothing was registered (ERR_DELEGATE)\n\
         hint: keep one binding of invoke in the provider's OBI\n"
    );
    // Pull takes and returns one value per operation: the same route serves it.
    let combined_doc = {
        let mut doc = combined();
        let bound = bound_through_openapi(&doc.to_string());
        doc["sources"] = bound["sources"].clone();
        doc["bindings"] = bound["bindings"].clone();
        doc
    };
    let puller = s.input(
        &["provider", "add", "-", "--job", "pull"],
        combined_doc.to_string().as_bytes(),
        0,
    );
    let id = text(&puller.stdout).trim().to_owned();
    // The same OBI for invoke too gets the same check, and nothing is
    // registered.
    let both = s.input(
        &["provider", "add", "-", "--job", "pull", "--job", "invoke"],
        combined_doc.to_string().as_bytes(),
        3,
    );
    assert_eq!(text(&both.stderr), refusal);
    // Nor can a kind ob does not invoke built in carry them: ob reaches a
    // delegate through no other.
    let elsewhere = s.input(
        &["provider", "add", "-", "--job", "invoke"],
        framed_elsewhere().to_string().as_bytes(),
        3,
    );
    assert_eq!(
        text(&elsewhere.stderr),
        format!(
            "error: cannot register for invoke: no binding of openbindings.binding-invoker.invokeBinding \
             uses a kind this ob invokes built in; nothing was registered (ERR_DELEGATE)\n{REACH}"
        )
    );
    let listed = s.json(&["provider", "list"]);
    let jobs: Vec<_> = listed["delegates"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| (d["id"].as_str().unwrap().to_owned(), d["jobs"].clone()))
        .collect();
    assert_eq!(jobs, [(id, json!(["pull"]))]);
}

/// A registration an earlier ob admitted, whose invokeBinding is bound
/// through the built-in OpenAPI kind: the call fails in carrying it to the
/// delegate, and the error says so, naming the delegate and its binding.
type Asked = std::sync::Arc<std::sync::Mutex<Vec<String>>>;
/// A loopback delegate named Mini Invoker, for the invoke job, whose four
/// operations are bound through the built-in OpenAPI kind to `POST /<name>`.
/// `reply` gives each path's status and body; the paths asked are kept.
fn mini_invoker(reply: fn(&str) -> (u16, &'static str)) -> (Value, Asked) {
    let (origin, paths) = loopback(reply);
    let mut doc: Value = serde_json::from_str(job_contract::invoke()).unwrap();
    doc["name"] = "Mini Invoker".into();
    bound(
        &mut doc,
        &origin,
        &[
            ("openbindings.kind-descriptor.listKinds", "listKinds"),
            ("openbindings.kind-descriptor.describeKind", "describeKind"),
            (
                "openbindings.binding-invoker.preflightBinding",
                "preflightBinding",
            ),
            (
                "openbindings.binding-invoker.invokeBinding",
                "invokeBinding",
            ),
        ],
    );
    (doc, paths)
}
/// A loopback delegate named Mini Puller, for the pull job, carrying
/// checkSource too, bound as Mini Invoker is.
fn mini_puller(reply: fn(&str) -> (u16, &'static str)) -> (Value, Asked) {
    let (origin, paths) = loopback(reply);
    let mut doc: Value = serde_json::from_str(job_contract::pull()).unwrap();
    let check: Value =
        serde_json::from_str(include_str!("fixtures/install/check-source.json")).unwrap();
    for k in ["operations", "schemas"] {
        doc[k]
            .as_object_mut()
            .unwrap()
            .extend(check[k].as_object().unwrap().clone());
    }
    doc["name"] = "Mini Puller".into();
    bound(
        &mut doc,
        &origin,
        &[
            ("openbindings.kind-descriptor.listKinds", "listKinds"),
            ("openbindings.kind-descriptor.describeKind", "describeKind"),
            ("openbindings.kind-descriptor.checkSource", "checkSource"),
            ("openbindings.source-puller.pullSource", "pullSource"),
        ],
    );
    (doc, paths)
}
/// A loopback HTTP server: `reply` gives each path's status and body, and
/// the paths asked are kept.
fn loopback(reply: fn(&str) -> (u16, &'static str)) -> (String, Asked) {
    use std::{
        io::{BufRead, BufReader, Read},
        net::TcpListener,
    };
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let paths = Asked::default();
    let seen = paths.clone();
    thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let path = line.split(' ').nth(1).unwrap_or("").to_owned();
            let mut length = 0;
            loop {
                let mut header = String::new();
                reader.read_line(&mut header).unwrap();
                if header.trim().is_empty() {
                    break;
                }
                if let Some(n) = header.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = n.trim().parse().unwrap();
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            seen.lock().unwrap().push(path.clone());
            let (status, reply) = reply(&path);
            write!(stream, "HTTP/1.1 {status} Test\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}", reply.len()).unwrap();
        }
    });
    (origin, paths)
}
/// Bind each operation through the built-in OpenAPI 3.1 kind to
/// `POST /<path>` at `origin`, its input the request body; listKinds takes
/// no body.
fn bound(doc: &mut Value, origin: &str, operations: &[(&str, &str)]) {
    let any =
        json!({"200": {"description": "ok", "content": {"application/json": {"schema": {}}}}});
    let mut paths = serde_json::Map::new();
    let mut bindings = serde_json::Map::new();
    for (op, path) in operations {
        let mut post = json!({"responses": any});
        let mut data = json!({"path": format!("/{path}"), "method": "post", "input": {}});
        if *path != "listKinds" {
            post["requestBody"] = json!({"content": {"application/json": {"schema": {}}}});
            data["input"] = json!({"body": "*"});
        }
        paths.insert(format!("/{path}"), json!({ "post": post }));
        bindings.insert(
            format!("{path}.http"),
            json!({"operation": op, "source": "http", "data": data}),
        );
    }
    doc["sources"] = json!({"http": {"kind": openbindings_openapi::KIND_31, "data": {"document": {
        "openapi": "3.1.0", "info": {"title": "Mini", "version": "0.1.0"},
        "servers": [{"url": origin}], "paths": paths}}}});
    doc["bindings"] = bindings.into();
}
const MINI_ECHO: &str =
    r#"[{"kind":"mini.echo@1","supports":["openbindings.binding-invoker.invokeBinding"]}]"#;

#[test]
#[ignore = "requires permission to bind a loopback socket"]
fn a_call_a_delegates_own_binding_cannot_carry_names_that_binding() {
    let (doc, paths) = mini_invoker(|path| match path {
        "/listKinds" => (200, MINI_ECHO),
        "/describeKind" => (
            200,
            r#"{"kind":"mini.echo@1","description":"Echo.","supports":["openbindings.binding-invoker.invokeBinding"],"invoke":{"description":"Echoes.","executes":false}}"#,
        ),
        _ => (200, r#"{"kind":"complete"}"#),
    });
    let s = seeded(&doc);
    s.file(
        "echo.obi.json",
        r#"{"openbindings":"0.2.0","operations":{"echo":{"input":{"type":"string"}}},"sources":{"e":{"kind":"mini.echo@1"}},"bindings":{"echo.e":{"operation":"echo","source":"e"}}}"#,
    );
    let out = s.call(&["invoke", "echo.obi.json", "echo"], 3);
    // The refusal is of the delegate's input, so no hint shows echo's.
    assert_eq!(
        text(&out.stderr),
        "using binding echo.e\n\
         error: binding invokeBinding.http of provider d_0001 (Mini Invoker) refused the call \
         (ERR_REFUSED)\n"
    );
    // The delegate was asked about the kind, and never called.
    assert_eq!(*paths.lock().unwrap(), ["/listKinds", "/describeKind"]);
}

#[test]
#[ignore = "requires permission to bind a loopback socket"]
fn a_delegate_carrier_explains_its_406_without_attributing_it_to_the_operation() {
    let (doc, _) = mini_invoker(|path| match path {
        "/listKinds" => (200, MINI_ECHO),
        "/describeKind" => (
            200,
            r#"{"kind":"mini.echo@1","description":"Echo.","supports":["openbindings.binding-invoker.invokeBinding"],"invoke":{"description":"Echoes.","executes":false}}"#,
        ),
        "/preflightBinding" => (406, ""),
        _ => panic!("unexpected provider request {path}"),
    });
    let s = seeded(&doc);
    s.file("echo.obi.json", r#"{"openbindings":"0.2.0","operations":{"echo":{}},"sources":{"e":{"kind":"mini.echo@1"}},"bindings":{"echo.e":{"operation":"echo","source":"e"}}}"#);
    let mut args = vec!["invoke", "echo.obi.json", "echo", "--preflight"];
    let out = s.call(&args, 4);
    let stderr = text(&out.stderr);
    assert!(
        stderr.contains("binding preflightBinding.http of provider"),
        "{stderr}"
    );
    assert!(stderr.contains("answered with status 406"), "{stderr}");
    assert!(
        stderr.contains("request sent Accept: application/json, Accept-Encoding: gzip, identity"),
        "{stderr}"
    );
    args.push("-Fjson");
    let out = s.call(&args, 4);
    let report: Value = serde_json::from_str(text(&out.stderr).lines().last().unwrap()).unwrap();
    assert!(report["diagnostic"].get("sentAccept").is_none(), "{report}");
}

/// A preflight answer that is neither a challenge nor null is named by
/// where it fails preflightBinding's output schema, beside a code that
/// claims no cause: preflight exchanges no frames (choice 73).
#[test]
#[ignore = "requires permission to bind a loopback socket"]
fn a_malformed_preflight_answer_names_where_it_fails() {
    let (doc, _) = mini_invoker(|path| match path {
        "/listKinds" => (200, MINI_ECHO),
        "/describeKind" => (
            200,
            r#"{"kind":"mini.echo@1","description":"Echo.","supports":["openbindings.binding-invoker.invokeBinding"],"invoke":{"description":"Echoes.","executes":false}}"#,
        ),
        _ => (200, r#"{"schema":{}}"#),
    });
    let s = seeded(&doc);
    s.file(
        "echo.obi.json",
        r#"{"openbindings":"0.2.0","operations":{"echo":{}},"sources":{"e":{"kind":"mini.echo@1"}},"bindings":{"echo.e":{"operation":"echo","source":"e"}}}"#,
    );
    let out = s.call(&["invoke", "echo.obi.json", "echo", "--preflight"], 4);
    assert_eq!(
        text(&out.stderr),
        "error: binding preflightBinding.http of provider d_0001 (Mini Invoker) could not answer \
         preflight: its openbindings.binding-invoker.preflightBinding answer fails the \
         operation's output schema (ERR_EXECUTION_FAILED)\n  \
         at /: required: \"message\" is missing; in oneOf/0 at /, the closest of 2 failing \
         alternatives\n"
    );
}

/// A delegate that takes the call and exits before answering was reached:
/// the warning relays the carrying kind's words for the broken exchange,
/// never "could not be reached" (e2e7-ci F4). One nothing listens for
/// keeps the words for a connection never made.
#[test]
#[ignore = "requires permission to bind a loopback socket"]
fn a_delegate_that_exits_mid_call_is_not_said_to_be_unreachable() {
    use std::{
        io::{BufRead, BufReader},
        net::TcpListener,
    };
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    // Read each request whole, then close the connection unanswered, as a
    // process that exits mid-call does.
    thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { return };
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            while reader.read_line(&mut line).is_ok_and(|n| n > 2) {
                line.clear();
            }
        }
    });
    let mut doc: Value = serde_json::from_str(job_contract::pull()).unwrap();
    let listing = "openbindings.kind-descriptor.listKinds";
    for to in [origin.as_str(), CLOSED] {
        bound(
            &mut doc,
            to,
            &[
                (listing, "listKinds"),
                ("openbindings.kind-descriptor.describeKind", "describeKind"),
                ("openbindings.source-puller.pullSource", "pullSource"),
            ],
        );
        let s = Install::new();
        assert_eq!(s.add(&doc.to_string(), "pull"), "d_0001");
        let out = s.call(&["kind"], 0);
        let words = if to == CLOSED {
            format!("the call was not sent to {to}: connection refused (ERR_EXECUTION_FAILED)")
        } else {
            format!(
                "POST /listKinds: the request to {to} got no response: connection closed before a response was received (ERR_EXECUTION_FAILED)"
            )
        };
        assert_eq!(
            text(&out.stderr),
            format!(
                "warning: provider d_0001 could not be asked: its {listing} call failed: {words}\nhint: ask the owner of d_0001 to check the service before you retry the command\n"
            )
        );
    }
}

#[test]
#[ignore = "requires permission to bind a loopback socket"]
fn a_kind_a_delegate_cannot_describe_names_the_cause_and_the_registration() {
    let (doc, _) = mini_invoker(|path| match path {
        "/listKinds" => (200, MINI_ECHO),
        _ => (500, r#"{"message":"not implemented"}"#),
    });
    let s = seeded(&doc);
    // The failure as the binding carrying describeKind reports it, relayed
    // after ob's sentence, with the registration to look at.
    let describe = s.call(&["kind", "mini.echo@1"], 4);
    let stderr = text(&describe.stderr);
    let cause = "error: could not describe mini.echo@1 through provider d_0001: \
         its openbindings.kind-descriptor.describeKind call failed: ";
    assert!(stderr.starts_with(cause), "{stderr}");
    assert!(
        stderr.ends_with(
            " answered with status 500, so the call did not succeed (OA31-117). The service's response content may explain the status (openbindings.openapi.status)\n\
             hint: ask the owner of d_0001 to check the service before you retry the command\n"
        ),
        "{stderr}"
    );
    s.file("doc.obi.json", r#"{"openbindings":"0.2.0"}"#);
    let add = s.call(
        &[
            "source",
            "add",
            "doc.obi.json",
            "e",
            "--kind",
            "mini.echo@1",
            "--data",
            "{}",
        ],
        3,
    );
    assert_eq!(text(&add.stderr), stderr);
}
#[test]
#[ignore = "requires permission to bind a loopback socket"]
fn a_check_or_pull_a_delegate_fails_names_the_cause() {
    let (doc, paths) = mini_puller(|path| match path {
        "/listKinds" => (200, MINI_TEXT),
        "/describeKind" => (
            200,
            r#"{"kind":"mini.text@1","description":"Text.","supports":["openbindings.kind-descriptor.checkSource","openbindings.source-puller.pullSource"],"check":{"description":"Checks.","executes":false},"pull":{"description":"Reads.","executes":false}}"#,
        ),
        _ => (500, r#"{"message":"not implemented"}"#),
    });
    let s = seeded_for("pull", &doc);
    // The failure as the binding carrying the call reports it, relayed
    // after ob's sentence. The delegate answered, and may have said what is
    // wrong with the data, so its registration is not the next step
    // (choice 77, STYLE S6).
    let relayed = |stderr: &str, sentence: &str, op: &str| {
        let head = format!("error: {sentence} through provider d_0001: its {op} call failed: ");
        assert!(stderr.starts_with(&head), "{stderr}");
        assert!(
            stderr.ends_with(
                " answered with status 500, so the call did not succeed (OA31-117). The service's response content may explain the status (openbindings.openapi.status)\n\
                 hint: ask the owner of d_0001 to check the service before you retry the command\n"
            ),
            "{stderr}"
        );
    };
    s.file("doc.obi.json", r#"{"openbindings":"0.2.0"}"#);
    let add = s.call(
        &[
            "source",
            "add",
            "doc.obi.json",
            "t",
            "--kind",
            "mini.text@1",
        ],
        2,
    );
    relayed(
        text(&add.stderr),
        "mini.text@1 could not check the source",
        "openbindings.kind-descriptor.checkSource",
    );
    s.file(
        "doc.obi.json",
        r#"{"openbindings":"0.2.0","operations":{},"sources":{"t":{"kind":"mini.text@1"}}}"#,
    );
    let pull = s.call(&["source", "pull", "doc.obi.json", "t"], 2);
    relayed(
        text(&pull.stderr),
        "mini.text@1 could not read source t",
        "openbindings.source-puller.pullSource",
    );
    assert!(paths.lock().unwrap().contains(&"/pullSource".to_owned()));
    // A request that could not be sent still reports the connection failure.
    let mut away = doc.clone();
    away["sources"]["http"]["data"]["document"]["paths"]["/pullSource"]["servers"] =
        json!([{"url": CLOSED}]);
    let s = seeded_for("pull", &away);
    s.file(
        "doc.obi.json",
        r#"{"openbindings":"0.2.0","operations":{},"sources":{"t":{"kind":"mini.text@1"}}}"#,
    );
    let pull = s.call(&["source", "pull", "doc.obi.json", "t"], 2);
    assert_eq!(
        text(&pull.stderr),
        "error: mini.text@1 could not read source t through provider d_0001: its \
         openbindings.source-puller.pullSource call failed: the call was not sent to \
         http://127.0.0.1:9: connection refused (ERR_EXECUTION_FAILED)\n\
         hint: ask the owner of d_0001 to check the service before you retry the command\n"
    );
}
/// B-P3 of e2e10 (e2e10-delegate 2): a delegate that does not check a kind
/// says nothing of what this ob supports, so the refusal of an add names the
/// delegate. Where another provider checks the kind, the hint shows the
/// choice; otherwise it is the editor's route (the source add page).
#[test]
#[ignore = "requires permission to bind a loopback socket"]
fn an_add_names_the_delegate_that_does_not_check_the_kind() {
    const UNCHECKED: &str = r#"[{"kind":"local.openapi-3.1.r4","supports":["openbindings.source-puller.pullSource"]},{"kind":"mini.text@1","supports":["openbindings.source-puller.pullSource"]}]"#;
    let unchecked: Reply = |path| match path {
        "/listKinds" => (200, UNCHECKED),
        _ => (500, r#"{"message":"not asked"}"#),
    };
    let openapi: Reply = |path| match path {
        "/listKinds" => (200, UNCHECKED),
        "/describeKind" => (
            200,
            r#"{"kind":"local.openapi-3.1.r4","description":"Pulls.","supports":["openbindings.source-puller.pullSource"],"pull":{"description":"Reads.","executes":false}}"#,
        ),
        _ => (500, r#"{"message":"not asked"}"#),
    };
    let text_kind: Reply = |path| match path {
        "/listKinds" => (200, UNCHECKED),
        "/describeKind" => (
            200,
            r#"{"kind":"mini.text@1","description":"Pulls.","supports":["openbindings.source-puller.pullSource"],"pull":{"description":"Reads.","executes":false}}"#,
        ),
        _ => (500, r#"{"message":"not asked"}"#),
    };
    for (reply, kind, hint) in [
        (
            openapi,
            "local.openapi-3.1.r4",
            "ob kind local.openapi-3.1.r4 shows why",
        ),
        (
            text_kind,
            "mini.text@1",
            "write it in your editor, unchecked; ob validate --kinds checks its data",
        ),
    ] {
        let (s, _, _) = ranked("pull", mini_puller, reply, unchecked);
        s.file(
            "doc.obi.json",
            r#"{"openbindings":"0.2.0","operations":{}}"#,
        );
        let add = [
            "source",
            "add",
            "doc.obi.json",
            "t",
            "--kind",
            kind,
            "--data",
            r#"{"location":"http://127.0.0.1:9/openapi.json"}"#,
        ];
        let add = s.call(&add, 3);
        assert_eq!(
            text(&add.stderr),
            format!(
                "error: provider d_0001, whose descriptor ob consults for {kind}, does not check \
                 it, but adding a source needs the kind's check; nothing was written\n\
                 hint: {hint}\n"
            )
        );
    }
}
/// B-P8 of e2e10 (e2e10-delegate 14): a delegate may list a check its OBI
/// carries no operation or no one binding for, which no job requires. ob
/// refuses the add, having called nothing, with the cause.
#[test]
#[ignore = "requires permission to bind a loopback socket"]
fn an_add_says_why_a_listed_check_cannot_be_called() {
    const CHECK: &str = "openbindings.kind-descriptor.checkSource";
    let (doc, paths) = mini_puller(text_puller);
    let mut absent = doc.clone();
    absent["operations"].as_object_mut().unwrap().remove(CHECK);
    absent["bindings"]
        .as_object_mut()
        .unwrap()
        .remove("checkSource.http");
    let mut unbound = doc.clone();
    unbound["bindings"]
        .as_object_mut()
        .unwrap()
        .remove("checkSource.http");
    let mut ambiguous = doc.clone();
    ambiguous["bindings"]["checkSource.again"] = doc["bindings"]["checkSource.http"].clone();
    for (doc, cause) in [
        (absent, format!("no operation of its OBI is {CHECK}")),
        (
            unbound,
            format!("no binding of its {CHECK} uses a kind this ob invokes built in"),
        ),
        (
            ambiguous,
            format!(
                "more than one binding of its {CHECK} uses a kind this ob invokes built in, and \
                 nothing chooses between them"
            ),
        ),
    ] {
        let s = seeded_for("pull", &doc);
        let add = |code: i32| {
            let args = [
                "source",
                "add",
                "doc.obi.json",
                "t",
                "--kind",
                "mini.text@1",
            ];
            text(&s.call(&args, code).stderr).to_owned()
        };
        let empty = r#"{"openbindings":"0.2.0","operations":{}}"#;
        s.file("doc.obi.json", empty);
        assert_eq!(
            add(3),
            format!(
                "error: provider d_0001 cannot check mini.text@1: {cause}; nothing was written\n\
                 hint: ob provider list shows registration d_0001. Give checkSource a binding that uses a built-in invokable kind\n"
            )
        );
        assert_eq!(fs::read_to_string(s.0.join("doc.obi.json")).unwrap(), empty);
        // What needs no check is answered as it is with one.
        s.file(
            "doc.obi.json",
            r#"{"openbindings":"0.2.0","operations":{},"sources":{"t":{"kind":"mini.text@1"}}}"#,
        );
        assert_eq!(add(0), "no change\n");
        s.file(
            "doc.obi.json",
            r#"{"openbindings":"0.2.0","operations":{},"sources":{"t":{"kind":"mini.text@1","data":1}}}"#,
        );
        assert_eq!(
            add(3),
            "error: source t already exists\nhint: give --replace to replace this source\n"
        );
    }
    assert!(!paths.lock().unwrap().contains(&"/checkSource".to_owned()));
}
/// A kind check that gets no verdict because of a delegate says which, and
/// why: one warning for the delegate and kind, the cause in each row, and a
/// reason of section 5's (R11 I2, B-P1 and B-P2).
#[test]
#[ignore = "requires permission to bind a loopback socket"]
fn a_kind_check_names_the_delegate_that_could_not_describe_the_kind_and_why() {
    let checked = |doc: &Value| {
        let s = seeded_for("pull", doc);
        s.file(
            "doc.obi.json",
            r#"{"openbindings":"0.2.0","operations":{"o":{}},"sources":{"t":{"kind":"mini.text@1","data":{}}},"bindings":{"o.t":{"operation":"o","source":"t"}}}"#,
        );
        let text_run = s.call(&["validate", "doc.obi.json", "--kinds"], 4);
        let json = s.call(&["validate", "doc.obi.json", "--kinds", "-F", "json"], 4);
        let report: Value = serde_json::from_slice(&json.stdout).unwrap();
        (
            text(&text_run.stdout).to_owned(),
            text(&text_run.stderr).to_owned(),
            report,
        )
    };
    // An answer that describes another kind: the delegate answered.
    let (doc, _) = mini_puller(|path| match path {
        "/listKinds" => (200, MINI_TEXT),
        _ => (
            200,
            r#"{"kind":"mini.other@1","description":"Text.","supports":["openbindings.source-puller.pullSource"],"pull":{"description":"Reads.","executes":false}}"#,
        ),
    });
    let cause = "its openbindings.kind-descriptor.describeKind answer describes another kind";
    let (out, err, report) = checked(&doc);
    let row = |part: &str, at: &str, pointer: &str| {
        format!(
            "doc.obi.json:{at}: mini.text@1: {part} data: no verdict (delegate-unavailable): \
             provider d_0001 could not describe it: {cause} (at {pointer})\n"
        )
    };
    assert!(
        out.starts_with(&format!(
            "{}{}",
            row("source", "1:62", "/sources/t"),
            row("binding", "1:114", "/bindings/o.t")
        )),
        "{out}"
    );
    let warning = format!("could not describe mini.text@1 through provider d_0001: {cause}");
    assert_eq!(
        err,
        format!(
            "warning: {warning}\nhint: ask the owner of d_0001 to correct the operation's answer\n"
        )
    );
    assert_eq!(
        report["warnings"],
        json!([{"message": warning, "details": []}])
    );
    for row in report["documents"][0]["kinds"].as_array().unwrap() {
        assert_eq!(row["reason"], "delegate-unavailable");
        assert_eq!(
            row["message"],
            format!("provider d_0001 could not describe it: {cause}")
        );
    }
    // A delegate that could not be asked at all: its warning says why.
    let (doc, _) = mini_puller(|_| (500, r#"{"message":"not implemented"}"#));
    let (out, err, report) = checked(&doc);
    assert!(
        err.starts_with("warning: provider d_0001 could not be asked: ")
            && err.contains(
                "hint: ask the owner of d_0001 to check the service before you retry the command\n"
            )
            && err.ends_with("hint: restore the provider and retry ob validate --kinds\n"),
        "{err}"
    );
    let why =
        "nothing that could be asked describes mini.text@1; provider d_0001 could not be asked";
    assert_eq!(out.matches(why).count(), 2, "{out}");
    assert_eq!(report["documents"][0]["kinds"][0]["message"], why);
    // A data schema ob cannot use: a reason of section 5's, and whose it is.
    let (doc, _) = mini_puller(|path| match path {
        "/listKinds" => (200, MINI_TEXT),
        _ => (
            200,
            r#"{"kind":"mini.text@1","description":"Text.","supports":["openbindings.source-puller.pullSource"],"pull":{"description":"Reads.","executes":false},"sourceData":{"type":"strng"}}"#,
        ),
    });
    let (out, err, report) = checked(&doc);
    assert_eq!(
        err,
        "hint: ask its owner to correct that schema in describeKind\n"
    );
    assert!(
        out.contains(
            "source data: no verdict (schema-undetermined): the source-data schema provider \
             d_0001 gives for mini.text@1 is not one ob can use: schema preparation failed: \
             invalid external schema (at /sources/t)\n"
        ),
        "{out}"
    );
    assert_eq!(
        report["documents"][0]["kinds"][0]["reason"],
        "schema-undetermined"
    );
}

/// Choice 79 (e2e10-delegate 2): validate --kinds judged a document by a
/// delegate's schemas and named the delegate only in JSON's provider. Each
/// line of an entry a delegate's schema judged names it, as source add's
/// summary names the delegate that checked a source, and so does the
/// summary line.
#[test]
#[ignore = "requires permission to bind a loopback socket"]
fn validate_kinds_names_the_delegate_whose_schemas_judged() {
    let (doc, _) = mini_puller(|path| match path {
        "/listKinds" => (200, MINI_TEXT),
        _ => (
            200,
            r#"{"kind":"mini.text@1","description":"Text.","supports":["openbindings.source-puller.pullSource"],"pull":{"description":"Reads.","executes":false},"sourceData":{"type":"object"},"bindingData":{"type":"string"}}"#,
        ),
    });
    let s = seeded_for("pull", &doc);
    s.file(
        "doc.obi.json",
        r#"{"openbindings":"0.2.0","operations":{"o":{}},"sources":{"t":{"kind":"mini.text@1","data":{}}},"bindings":{"o.t":{"operation":"o","source":"t","data":5}}}"#,
    );
    let r = s.call(&["validate", "doc.obi.json", "--kinds"], 1);
    assert_eq!(
        text(&r.stdout),
        "doc.obi.json:1:151: mini.text@1: binding data, checked by provider d_0001: 5 is not a string (at /bindings/o.t/data)\n\
         doc.obi.json: conformant; of 1 source and 1 binding, 1 fails its kind's check; provider d_0001 gave the schemas of mini.text@1 (OpenBindings 0.2.0, revision 3d58b8d)\n"
    );
    s.file(
        "doc.obi.json",
        r#"{"openbindings":"0.2.0","operations":{"o":{}},"sources":{"t":{"kind":"mini.text@1","data":{}}},"bindings":{"o.t":{"operation":"o","source":"t","data":"x"}}}"#,
    );
    let r = s.call(&["validate", "doc.obi.json", "--kinds"], 0);
    assert_eq!(
        text(&r.stdout),
        "doc.obi.json: conformant; 1 source and 1 binding satisfy their kinds' schemas; provider d_0001 gave the schemas of mini.text@1 (OpenBindings 0.2.0, revision 3d58b8d)\n"
    );
}

const TEXT_DESCRIBED: &str = r#"{"kind":"mini.text@1","description":"Text.","supports":["openbindings.kind-descriptor.checkSource","openbindings.source-puller.pullSource"],"check":{"description":"Checks.","executes":false},"pull":{"description":"Reads.","executes":false}}"#;
/// What a working Mini Puller answers.
fn text_puller(path: &str) -> (u16, &'static str) {
    match path {
        "/listKinds" => (200, MINI_TEXT),
        "/describeKind" => (200, TEXT_DESCRIBED),
        "/checkSource" => (200, r#"{"kind":"mini.text@1"}"#),
        _ => (
            200,
            r#"{"additions":{},"report":{"exhaustive":true,"added":[]}}"#,
        ),
    }
}
type Reply = fn(&str) -> (u16, &'static str);
/// A store of two registrations for `job`, the first with a preference for
/// it and answering as `first`, the second as `second`.
fn ranked(
    job: &str,
    serve: fn(Reply) -> (Value, Asked),
    first: Reply,
    second: Reply,
) -> (Install, Asked, Asked) {
    let (preferred, first) = serve(first);
    let (next, second) = serve(second);
    let s = Install::new();
    s.seed(job, &preferred.to_string());
    s.seed(job, &next.to_string());
    let record = s.0.join("config").join("delegates").join("d_0001.obi");
    let set = format!(r#""preferences":{{"{job}":"5"}}"#);
    let text = fs::read_to_string(&record).unwrap();
    fs::write(&record, text.replacen(r#""preferences":{}"#, &set, 1)).unwrap();
    (s, first, second)
}
/// A delegate whose description of the kind fails, or lacks the job its
/// listing claims, is passed over with a warning, and the next in rank is
/// used, by every command that chooses one and by ob kind's rows alike: the
/// description, and not listKinds, decides support (choice 77).
#[test]
#[ignore = "requires permission to bind a loopback socket"]
fn a_delegate_whose_description_fails_or_lacks_the_job_is_passed_over() {
    let failing: Reply = |path| match path {
        "/listKinds" => (200, MINI_TEXT),
        "/describeKind" => (500, r#"{"message":"boom"}"#),
        _ => (500, r#"{"message":"not asked"}"#),
    };
    let lacking: Reply = |path| match path {
        "/listKinds" => (200, MINI_TEXT),
        "/describeKind" => (
            200,
            r#"{"kind":"mini.text@1","description":"Text.","supports":["openbindings.kind-descriptor.checkSource"],"check":{"description":"Checks.","executes":false}}"#,
        ),
        _ => (500, r#"{"message":"not asked"}"#),
    };
    for (first, why, reason) in [
        (
            failing,
            "could not describe mini.text@1 through provider d_0001: its openbindings.kind-descriptor.describeKind call failed: ",
            "the only one that answered for the kind",
        ),
        (
            lacking,
            "provider d_0001 lists mini.text@1 for pull, but its description does not",
            "the only one that supports the kind",
        ),
    ] {
        let (s, preferred, next) = ranked("pull", mini_puller, first, text_puller);
        s.file(
            "doc.obi.json",
            r#"{"openbindings":"0.2.0","operations":{},"sources":{"t":{"kind":"mini.text@1"}}}"#,
        );
        let warned = |out: &Output, what: &str| {
            let stderr = text(&out.stderr).to_owned();
            let warnings: Vec<_> = stderr
                .lines()
                .filter(|l| l.starts_with("warning: "))
                .collect();
            assert!(
                warnings.len() == 1 && warnings[0].starts_with(&format!("warning: {why}")),
                "{what}: {stderr}"
            );
            stderr
        };
        let kind = s.call(&["kind", "mini.text@1"], 0);
        let stderr = warned(&kind, "kind");
        assert!(
            stderr
                .lines()
                .next()
                .unwrap()
                .ends_with("; it might have ranked above the provider chosen"),
            "{stderr}"
        );
        assert!(
            text(&kind.stdout).starts_with("mini.text@1 (provider d_0002)\n")
                && text(&kind.stdout)
                    .contains(&format!("\npull     d_0002 (Mini Puller)   {reason}\n")),
            "{}",
            text(&kind.stdout)
        );
        // ob kind describes the kind with each delegate that lists it, once.
        assert_eq!(*preferred.lock().unwrap(), ["/listKinds", "/describeKind"]);
        preferred.lock().unwrap().clear();
        let json = s.json(&["kind", "mini.text@1"]);
        let candidate = &json["jobs"][0]["candidates"][0];
        assert_eq!(candidate["provider"], "d_0001");
        if why.starts_with("could not") {
            assert_eq!(candidate["answered"], false);
            assert_eq!(candidate["code"], "openbindings.openapi.status");
        } else {
            assert_eq!(candidate["supported"], false);
        }
        assert_eq!(json["provider"], "d_0002");
        assert_eq!(json["warnings"].as_array().unwrap().len(), 1);
        preferred.lock().unwrap().clear();
        // Every other command that chose a provider names who served in
        // its place, and for what (choice 79).
        let pull = s.call(&["source", "pull", "doc.obi.json", "t", "--check"], 0);
        let first = |out: &Output, what| warned(out, what).lines().next().unwrap().to_owned();
        let line = first(&pull, "pull");
        assert!(line.ends_with("; using provider d_0002 for pull"), "{line}");
        assert_eq!(
            s.json(&["source", "pull", "doc.obi.json", "--check"])["sources"][0]["provider"],
            "d_0002"
        );
        let add = s.call(
            &[
                "source",
                "add",
                "doc.obi.json",
                "u",
                "--kind",
                "mini.text@1",
                "--dry-run",
            ],
            0,
        );
        let described = "; using provider d_0002 for mini.text@1";
        let line = first(&add, "add");
        assert!(line.ends_with(described), "{line}");
        let checked = s.call(&["validate", "doc.obi.json", "--kinds"], 0);
        let line = first(&checked, "validate");
        assert!(line.ends_with(described), "{line}");
        // The one passed over is asked to describe the kind once each time,
        // and nothing else.
        let asked = preferred.lock().unwrap().clone();
        assert_eq!(asked, ["/listKinds", "/describeKind"].repeat(4));
        assert!(next.lock().unwrap().contains(&"/pullSource".to_owned()));
    }
    // With none left, the failure of the first is the command's error.
    let (s, ..) = ranked("pull", mini_puller, failing, failing);
    let kind = s.call(&["kind", "mini.text@1"], 4);
    let lines: Vec<_> = text(&kind.stderr).lines().collect();
    assert!(
        lines.len() == 4
            && lines[0]
                .starts_with("warning: could not describe mini.text@1 through provider d_0002: ")
            && lines[2]
                .starts_with("error: could not describe mini.text@1 through provider d_0001: ")
            && lines[1]
                == "hint: ask the owner of d_0002 to check the service before you retry the command"
            && lines[3]
                == "hint: ask the owner of d_0001 to check the service before you retry the command",
        "{lines:?}"
    );
    // Built-in support is the next in rank like any other.
    let (s, ..) = ranked(
        "pull",
        mini_puller,
        |path| match path {
            "/listKinds" => (
                200,
                r#"[{"kind":"local.openapi-3.1.r4","supports":["openbindings.source-puller.pullSource"]}]"#,
            ),
            _ => (500, r#"{"message":"boom"}"#),
        },
        text_puller,
    );
    let kind = s.call(&["kind", "local.openapi-3.1.r4"], 0);
    assert!(
        text(&kind.stdout).starts_with("local.openapi-3.1.r4 (built in)\n")
            && text(&kind.stdout).contains("\npull     built in"),
        "{}",
        text(&kind.stdout)
    );
    assert!(
        text(&kind.stderr)
            .lines()
            .next()
            .unwrap()
            .ends_with("; it might have ranked above the provider chosen"),
        "{}",
        text(&kind.stderr)
    );
    // A description that gives the job its listing leaves out gives support.
    let (doc, _) = mini_puller(|path| match path {
        "/listKinds" => (
            200,
            r#"[{"kind":"mini.text@1","supports":["openbindings.kind-descriptor.checkSource"]}]"#,
        ),
        path => text_puller(path),
    });
    let s = seeded_for("pull", &doc);
    s.file(
        "doc.obi.json",
        r#"{"openbindings":"0.2.0","operations":{},"sources":{"t":{"kind":"mini.text@1"}}}"#,
    );
    s.call(&["source", "pull", "doc.obi.json", "t", "--check"], 0);
    let kind = s.call(&["kind", "mini.text@1"], 0);
    assert!(text(&kind.stdout).contains("\npull     d_0001 (Mini Puller)   the only one"));
    assert_eq!(text(&kind.stderr), "");
    // Once a call began, ob never tries another.
    let (s, _, next) = ranked(
        "pull",
        mini_puller,
        |path| match path {
            "/pullSource" => (500, r#"{"message":"boom"}"#),
            path => text_puller(path),
        },
        text_puller,
    );
    s.file(
        "doc.obi.json",
        r#"{"openbindings":"0.2.0","operations":{},"sources":{"t":{"kind":"mini.text@1"}}}"#,
    );
    let pull = s.call(&["source", "pull", "doc.obi.json", "t"], 2);
    assert!(
        text(&pull.stderr)
            .starts_with("error: mini.text@1 could not read source t through provider d_0001: "),
        "{}",
        text(&pull.stderr)
    );
    assert!(next.lock().unwrap().is_empty());
}
/// The same for a call, for the kinds of the operation's own bindings: with
/// no other, the operation has no binding ob can invoke.
#[test]
#[ignore = "requires permission to bind a loopback socket"]
fn an_invoke_delegate_that_cannot_describe_the_kind_is_passed_over() {
    const DESCRIBED: &str = r#"{"kind":"mini.echo@1","description":"Echo.","supports":["openbindings.binding-invoker.invokeBinding"],"invoke":{"description":"Echoes.","executes":false}}"#;
    let failing: Reply = |path| match path {
        "/listKinds" => (200, MINI_ECHO),
        _ => (500, r#"{"message":"boom"}"#),
    };
    let (s, preferred, _) = ranked("invoke", mini_invoker, failing, |path| match path {
        "/listKinds" => (200, MINI_ECHO),
        _ => (200, DESCRIBED),
    });
    // Another operation's source, whose kind this call does not need.
    let document = r#"{"openbindings":"0.2.0","operations":{"echo":{},"other":{}},"sources":{"e":{"kind":"mini.echo@1"},"x":{"kind":"mini.other@1"}},"bindings":{"echo.e":{"operation":"echo","source":"e"},"other.x":{"operation":"other","source":"x"}}}"#;
    s.file("echo.obi.json", document);
    let call = s.call(&["invoke", "echo.obi.json", "echo"], 3);
    let stderr = text(&call.stderr);
    let warning = "warning: could not describe mini.echo@1 through provider d_0001: its openbindings.kind-descriptor.describeKind call failed: ";
    assert!(
        stderr.starts_with(warning)
            && stderr.contains(
                "\nusing binding echo.e\nerror: binding invokeBinding.http of provider d_0002 "
            ),
        "{stderr}"
    );
    assert_eq!(*preferred.lock().unwrap(), ["/listKinds", "/describeKind"]);
    let (doc, _) = mini_invoker(failing);
    let s = seeded(&doc);
    s.file("echo.obi.json", document);
    let call = s.call(&["invoke", "echo.obi.json", "echo"], 2);
    let stderr = text(&call.stderr);
    assert!(
        stderr.starts_with(warning)
            && stderr.ends_with(
                "\nerror: this ob cannot invoke echo.e, whose kind is mini.echo@1 \
                 (ERR_BINDING_NOT_FOUND)\n\
                 hint: ob kind shows the kinds this ob supports, and for what\n"
            ),
        "{stderr}"
    );
}

/// Require a header API key for the operations at `paths` of the API
/// [bound] wrote.
fn secured(doc: &mut Value, paths: &[&str]) {
    let document = &mut doc["sources"]["http"]["data"]["document"];
    document["components"] = json!({"securitySchemes": {"token": {"type": "apiKey", "in": "header", "name": "X-Token"}}});
    for path in paths {
        document["paths"][format!("/{path}")]["post"]["security"] = json!([{"token": []}]);
    }
}
/// What ob says of a delegate whose API at `doc`'s server asks for context.
fn unsupplied(doc: &Value) -> String {
    let server = &doc["sources"]["http"]["data"]["document"]["servers"][0]["url"];
    format!(
        "the API it is reached through needs context, which ob never sends a registered provider: Supply \
         the credentials of one security alternative for {}. \
         (CONTEXT_REQUIRED)\n",
        server.as_str().unwrap()
    )
}

/// The kind carrying ob's call to a delegate asks for context before the
/// call reaches the delegate. Stored context and --context never go to a
/// delegate (ob provider --help), so the delegate could not be asked: ob
/// neither says the delegate asks for context nor prompts for an answer
/// nothing would take (R11 I1).
#[test]
#[ignore = "requires permission to bind a loopback socket"]
fn a_delegate_whose_own_api_asks_for_context_could_not_be_asked() {
    let (mut doc, paths) = mini_puller(|path| match path {
        "/listKinds" => (200, MINI_TEXT),
        "/describeKind" => (
            200,
            r#"{"kind":"mini.text@1","description":"Text.","supports":["openbindings.kind-descriptor.checkSource","openbindings.source-puller.pullSource"],"check":{"description":"Checks.","executes":false},"pull":{"description":"Reads.","executes":false}}"#,
        ),
        _ => (500, r#"{"message":"not asked"}"#),
    });
    secured(&mut doc, &["checkSource", "pullSource"]);
    let s = seeded_for("pull", &doc);
    s.file(
        "doc.obi.json",
        r#"{"openbindings":"0.2.0","operations":{},"sources":{"t":{"kind":"mini.text@1"}}}"#,
    );
    let refused = format!(
        "error: provider d_0001 could not be asked: {}\
         hint: ask the owner of d_0001 to provide a binding ob can call without context\n",
        unsupplied(&doc).replace(". (CONTEXT_REQUIRED)", " (CONTEXT_REQUIRED)")
    );
    let pull = s.call(&["source", "pull", "doc.obi.json", "t"], 3);
    assert_eq!(text(&pull.stderr), refused);
    let add = ["source", "add", "doc.obi.json", "u", "--kind"];
    let add = s.call(&[&add[..], &["mini.text@1"]].concat(), 3);
    assert_eq!(text(&add.stderr), refused);
    // A pull of every source skips this one, as one whose delegate could
    // not be asked.
    let check = ["source", "pull", "doc.obi.json", "--check", "-F", "json"];
    let check = s.call(&check, 4);
    let report: Value = serde_json::from_slice(&check.stdout).unwrap();
    assert_eq!(report["sources"][0]["skipped"], "delegate-unavailable");
    assert_eq!(
        text(&check.stderr),
        "hint: ask the owner of d_0001 to provide a binding ob can call without context\n"
    );
    let asked = paths.lock().unwrap().clone();
    assert!(
        asked
            .iter()
            .all(|p| p == "/listKinds" || p == "/describeKind")
    );

    // The queries ob asks on its own behalf.
    for (secure, command, status) in [
        ("listKinds", vec!["kind"], 0),
        ("describeKind", vec!["kind", "mini.text@1"], 4),
    ] {
        let mut doc = doc.clone();
        doc["sources"]["http"]["data"]["document"]["paths"]["/listKinds"]["post"]
            .as_object_mut()
            .unwrap()
            .remove("security");
        secured(&mut doc, &[secure]);
        let s = seeded_for("pull", &doc);
        let out = s.call(&command, status);
        let expected = if secure == "listKinds" {
            format!(
                "warning: provider d_0001 could not be asked: {}hint: ask the owner of d_0001 to provide a binding ob can call without context\n",
                unsupplied(&doc).replace(". (CONTEXT_REQUIRED)", " (CONTEXT_REQUIRED)")
            )
        } else {
            format!(
                "error: could not describe mini.text@1 through provider d_0001: {}\
                 hint: ask the owner of d_0001 to provide a binding ob can call without context\n",
                unsupplied(&doc).replace(". (CONTEXT_REQUIRED)", " (CONTEXT_REQUIRED)")
            )
        };
        assert_eq!(text(&out.stderr), expected);
    }
}

/// The same for a preflight: preflightBinding ends in the carrying kind's
/// challenge, not in the delegate's answer. invokeBinding's wire call ends
/// sooner: the built-in kinds take one input value per call, so they
/// refuse its second frame before anything is sent (choice 74).
#[test]
#[ignore = "requires permission to bind a loopback socket"]
fn an_invoke_delegate_whose_own_api_asks_for_context_could_not_be_asked() {
    let (mut doc, paths) = mini_invoker(|path| match path {
        "/listKinds" => (200, MINI_ECHO),
        "/describeKind" => (
            200,
            r#"{"kind":"mini.echo@1","description":"Echo.","supports":["openbindings.binding-invoker.invokeBinding"],"invoke":{"description":"Echoes.","executes":false}}"#,
        ),
        _ => (500, r#"{"message":"not asked"}"#),
    });
    secured(&mut doc, &["invokeBinding", "preflightBinding"]);
    let s = seeded(&doc);
    s.file(
        "echo.obi.json",
        r#"{"openbindings":"0.2.0","operations":{"echo":{}},"sources":{"e":{"kind":"mini.echo@1"}},"bindings":{"echo.e":{"operation":"echo","source":"e"}}}"#,
    );
    let call = s.call(&["invoke", "echo.obi.json", "echo"], 3);
    assert_eq!(
        text(&call.stderr),
        "using binding echo.e\nerror: binding invokeBinding.http of provider d_0001 \
         (Mini Invoker) refused the call (ERR_REFUSED)\n"
    );
    // A preflight reports a requirement only as its result, so the failure
    // claims no cause and the binding could not answer.
    let preflight = s.call(&["invoke", "echo.obi.json", "echo", "--preflight"], 4);
    assert_eq!(
        text(&preflight.stderr),
        format!(
            "error: provider d_0001 could not be asked: {}",
            unsupplied(&doc)
        )
        .replace("CONTEXT_REQUIRED", "ERR_EXECUTION_FAILED")
    );
    let asked = paths.lock().unwrap().clone();
    assert!(
        asked
            .iter()
            .all(|p| p == "/listKinds" || p == "/describeKind")
    );
}
const MINI_TEXT: &str = r#"[{"kind":"mini.text@1","supports":["openbindings.kind-descriptor.checkSource","openbindings.source-puller.pullSource"]}]"#;

/// An answer that is not what its operation returns is named by where it
/// fails the operation's output schema, each problem a detail line in ob
/// validate's words (choice 79), and never as a bare ERR_FRAME_PROTOCOL
/// (choice 73). The delegate's own OBI states
/// the schemas, as one made by the delegate page's recipe does, so the
/// call itself catches the answer; a delegate whose OBI states none is
/// checked against the output schema ob holds.
#[test]
#[ignore = "requires permission to bind a loopback socket"]
fn a_malformed_answer_names_where_it_fails_the_output_schema() {
    // A listed kind lacking its name.
    let (doc, _) = mini_invoker(|path| match path {
        "/listKinds" => (200, r#"[{"supports":[]}]"#),
        _ => (500, r#"{"message":"not asked"}"#),
    });
    let s = seeded(&doc);
    let listed = s.call(&["kind"], 0);
    assert_eq!(
        text(&listed.stderr),
        "warning: provider d_0001 could not be asked: its openbindings.kind-descriptor.listKinds \
         answer fails the operation's output schema\n  at /0: required: \"kind\" is missing\nhint: ask the owner of d_0001 to correct the operation's answer\n"
    );
    assert_eq!(
        s.json(&["kind"])["warnings"][0]["details"],
        json!(["at /0: required: \"kind\" is missing"])
    );
    // A description whose description is a number, from a delegate whose
    // OBI states no output schema, so ob's own check names it with the
    // value at hand.
    let (mut doc, _) = mini_invoker(|path| match path {
        "/listKinds" => (200, MINI_ECHO),
        _ => (
            200,
            r#"{"kind":"mini.echo@1","description":5,"supports":["openbindings.binding-invoker.invokeBinding"],"invoke":{"description":"Echoes.","executes":false}}"#,
        ),
    });
    doc["operations"]["openbindings.kind-descriptor.describeKind"]
        .as_object_mut()
        .unwrap()
        .remove("output");
    let s = seeded(&doc);
    let described = s.call(&["kind", "mini.echo@1"], 4);
    assert_eq!(
        text(&described.stderr),
        "error: could not describe mini.echo@1 through provider d_0001: its \
         openbindings.kind-descriptor.describeKind answer fails the operation's output schema\n  \
         at /description: type: 5 is not a string\n\
         hint: ask the owner of d_0001 to correct the operation's answer\n"
    );
    // A pull whose report says nothing of whether it read the whole source.
    let (doc, _) = mini_puller(|path| match path {
        "/listKinds" => (200, MINI_TEXT),
        "/describeKind" => (
            200,
            r#"{"kind":"mini.text@1","description":"Text.","supports":["openbindings.kind-descriptor.checkSource","openbindings.source-puller.pullSource"],"check":{"description":"Checks.","executes":false},"pull":{"description":"Reads.","executes":false}}"#,
        ),
        _ => (200, r#"{"additions":{},"report":{"exhaustive":"yes"}}"#),
    });
    let s = seeded_for("pull", &doc);
    s.file(
        "doc.obi.json",
        r#"{"openbindings":"0.2.0","operations":{},"sources":{"t":{"kind":"mini.text@1"}}}"#,
    );
    let pull = s.call(&["source", "pull", "doc.obi.json", "t"], 2);
    assert_eq!(
        text(&pull.stderr),
        "error: mini.text@1 could not read source t through provider d_0001: its \
         openbindings.source-puller.pullSource answer fails the operation's output schema\n  \
         at /report: required: \"added\" is missing; in oneOf/0 at /, the closest of 2 failing alternatives\n  \
         at /report/exhaustive: const: the string is not the value the schema requires; in oneOf/0 at /, the closest of 2 failing alternatives; in \
         oneOf/0 at /report, the closest of 2 failing alternatives\n  \
         at /report/exhaustive: type: the string is not a boolean; in oneOf/0 at /, the closest of 2 failing alternatives\n\
         hint: ask the owner of d_0001 to correct the operation's answer\n"
    );
}

#[test]
#[ignore = "requires permission to bind a loopback socket"]
fn a_delegate_that_cannot_decide_support_for_the_kinds_used_is_not_asked() {
    let (doc, paths) = mini_invoker(|path| match path {
        "/listKinds" => (200, MINI_ECHO),
        _ => (500, r#"{"message":"not implemented"}"#),
    });
    let s = seeded(&doc);
    s.file(
        "api.obi.json",
        r##"{"openbindings":"0.2.0","operations":{"get":{}},"sources":{"api":{"kind":"local.openapi-3.1.r4","data":{"document":{"openapi":"3.1.0","info":{"title":"A","version":"1"},"servers":[{"url":"http://127.0.0.1:9"}],"paths":{"/get":{"get":{"responses":{"200":{"description":"ok"}}}}}}}}},"bindings":{"get.api":{"operation":"get","source":"api","data":{"path":"/get","method":"get"}}}}"##,
    );
    let run = |args: &[&str]| {
        s.command(args).output().unwrap();
    };
    // Built-in support serves local.openapi-3.1.r4 for invoke and wins at the
    // delegate's preference, 0, whatever the delegate would answer. (ob kind
    // <kind> asks every delegate: it lists every candidate.)
    for args in [
        &["validate", "--kinds", "api.obi.json"][..],
        &["invoke", "api.obi.json"],
        &["invoke", "api.obi.json", "get"],
    ] {
        run(args);
        assert!(paths.lock().unwrap().is_empty(), "{args:?}");
    }
    // A kind built-in support does not cover, or a preference above it,
    // can change the provider, so the delegate is asked.
    run(&["kind", "mini.echo@1"]);
    assert_eq!(
        paths.lock().unwrap().drain(..).next().unwrap(),
        "/listKinds"
    );
    // The registration as removed and added again with a preference.
    let record = s.0.join("config").join("delegates").join("d_0001.obi");
    let text = fs::read_to_string(&record).unwrap();
    fs::write(
        &record,
        text.replacen(
            "\"preferences\":{}",
            "\"preferences\":{\"invoke\":\"1\"}",
            1,
        ),
    )
    .unwrap();
    // What describes the kind is still what pulls it, built-in support.
    run(&["validate", "--kinds", "api.obi.json"]);
    assert!(paths.lock().unwrap().is_empty());
    run(&["invoke", "api.obi.json", "get"]);
    assert_eq!(*paths.lock().unwrap(), ["/listKinds"]);
}
#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn a_real_r3_binding_carries_delegate_queries_and_reports_connection_failure() {
    let (mut doc, paths) = mini_puller(|path| match path {
        "/listKinds" => (200, MINI_TEXT),
        "/describeKind" => (
            200,
            r#"{"kind":"mini.text@1","description":"Text.","supports":["openbindings.source-puller.pullSource"],"pull":{"description":"Reads.","executes":false}}"#,
        ),
        _ => (
            200,
            r#"{"additions":{},"report":{"exhaustive":true,"added":[]}}"#,
        ),
    });
    let s = Install::new();
    assert_eq!(s.add(&doc.to_string(), "pull"), "d_0001");
    let list = s.call(&["kind"], 0);
    assert!(text(&list.stdout).contains("mini.text@1"));
    let described = s.call(&["kind", "mini.text@1"], 0);
    assert!(text(&described.stdout).contains("Text."));
    s.file(
        "doc.obi.json",
        r#"{"openbindings":"0.2.0","operations":{},"sources":{"t":{"kind":"mini.text@1"}}}"#,
    );
    s.call(&["source", "pull", "doc.obi.json", "t"], 0);
    assert!(paths.lock().unwrap().contains(&"/pullSource".to_owned()));

    // The bridge relays the transport record when a kind's error has no data.
    let origin = "http://127.0.0.1:9";
    doc["sources"]["http"]["data"]["document"]["servers"] = json!([{"url":origin}]);
    let refused = seeded_for("pull", &doc).call(&["kind"], 0);
    let message = text(&refused.stderr);
    assert!(message.contains("could not be asked"), "{message}");
    assert!(message.contains("the call was not sent"), "{message}");
    assert!(message.contains("connection refused"), "{message}");
}

/// A kind a delegate supports for nothing has a cell and a row that say so
/// (STYLE S8, S9; R14 I4, B-P9), as a kind nothing supports has.
#[test]
#[ignore = "requires permission to bind a loopback socket"]
fn a_kind_supported_for_nothing_leaves_no_cell_or_row_empty() {
    let (doc, _) = mini_puller(|path| match path {
        "/listKinds" => (200, r#"[{"kind":"mini.none@1","supports":[]}]"#),
        _ => (
            200,
            r#"{"kind":"mini.none@1","description":"Nothing.","supports":[]}"#,
        ),
    });
    let s = seeded_for("pull", &doc);
    let list = s.call(&["kind"], 0);
    let mcp = openbindings_cli::kinds::MCP_KIND;
    let literal = openbindings_cli::kinds::LITERAL_KIND;
    assert_eq!(
        text(&list.stdout),
        format!(
            "KIND                       SUPPORTS               PROVIDER\n\
         local.openapi-3.2.r5       check, pull, invoke    built in\n\
         local.openapi-3.1.r4       check, pull, invoke    built in\n\
         local.openapi-3.0.r4       check, pull, invoke    built in\n\
         local.openapi-2.0.r4       check, pull, invoke    built in\n\
         local.usage-7.7.r2         check, invoke          built in\n\
         {mcp:<27}check, pull, invoke    built in\n\
         local.operation-graph.r1   invoke                 built in\n\
         {literal:<27}check, invoke          built in\n\
         local.jsonata.r2           check, invoke          built in\n\
         mini.none@1                -                      provider d_0001\n"
        )
    );
    let kind = s.call(&["kind", "mini.none@1"], 0);
    assert!(
        text(&kind.stdout)
            .starts_with("mini.none@1 (provider d_0001)\n  Nothing.\n\nSupports   none\n"),
        "{}",
        text(&kind.stdout)
    );
    for out in [&list, &kind] {
        assert!(text(&out.stdout).lines().all(|line| !line.ends_with(' ')));
    }
    // JSON says it as an empty array, as ever.
    let inventory = s.json(&["kind"]);
    let rows = inventory["kinds"].as_array().unwrap();
    assert_eq!(rows.len(), 10);
    assert_eq!(rows[8]["kind"], "local.jsonata.r2");
    let delegate = &rows[9];
    assert_eq!(delegate["kind"], "mini.none@1");
    assert_eq!(delegate["supports"], json!([]));
    assert_eq!(s.json(&["kind", "mini.none@1"])["supports"], json!([]));
}
/// A delegate ranked below the provider chosen cannot be chosen, so it is
/// not asked, and one that never answers costs nothing and is not reported
/// as unasked (R14 I3, B-P7). ob kind lists every candidate, so it asks.
#[test]
#[ignore = "requires permission to bind a loopback socket"]
fn a_delegate_that_cannot_be_chosen_is_not_asked() {
    let silent: Reply = |_| (500, r#"{"message":"not asked"}"#);
    let preferences = |s: &Install, first: &str, second: &str| {
        for (id, value) in [("d_0001", first), ("d_0002", second)] {
            let record =
                s.0.join("config")
                    .join("delegates")
                    .join(format!("{id}.obi"));
            let text = fs::read_to_string(&record).unwrap();
            let at = text.find(r#""preferences":{"#).unwrap() + r#""preferences":{"#.len();
            let end = at + text[at..].find('}').unwrap();
            let set = if value.is_empty() {
                String::new()
            } else {
                format!(r#""pull":"{value}""#)
            };
            fs::write(&record, format!("{}{set}{}", &text[..at], &text[end..])).unwrap();
        }
    };
    let commands = [
        &["source", "pull", "doc.obi.json", "--check"][..],
        &["source", "pull", "doc.obi.json", "--check", "-q"],
        &[
            "source",
            "add",
            "doc.obi.json",
            "u",
            "--kind",
            "mini.text@1",
            "--dry-run",
        ],
        &["validate", "--kinds", "doc.obi.json"],
    ];
    let document =
        r#"{"openbindings":"0.2.0","operations":{},"sources":{"t":{"kind":"mini.text@1"}}}"#;
    // Ranked by preference, or, at equal preference, registered later.
    for (first, second) in [("0", "-3"), ("", ""), ("2", "2.0"), ("1e9", "1")] {
        let (s, _, lower) = ranked("pull", mini_puller, text_puller, silent);
        preferences(&s, first, second);
        s.file("doc.obi.json", document);
        for args in commands {
            let out = s.call(args, 0);
            assert_eq!(text(&out.stderr).matches("warning").count(), 0, "{args:?}");
        }
        assert!(lower.lock().unwrap().is_empty(), "{first} {second}");
        let kind = s.call(&["kind", "mini.text@1"], 0);
        assert!(text(&kind.stderr).starts_with("warning: provider d_0002 could not be asked: "));
        assert_eq!(*lower.lock().unwrap(), ["/listKinds"]);
    }
    // The choice is the rank's alone, whichever was registered first.
    let (s, first, second) = ranked("pull", mini_puller, silent, text_puller);
    preferences(&s, "-3", "0");
    s.file("doc.obi.json", document);
    for args in commands {
        s.call(args, 0);
    }
    assert_eq!(
        s.json(&["source", "pull", "doc.obi.json", "--check"])["sources"][0]["provider"],
        "d_0002"
    );
    assert!(first.lock().unwrap().is_empty());
    assert!(second.lock().unwrap().contains(&"/pullSource".to_owned()));
    // The next in rank is asked where a higher one could not be asked, or
    // does not list the kind.
    for (higher, warned) in [
        (silent, true),
        (
            (|_| {
                (
                    200,
                    r#"[{"kind":"mini.other@1","supports":["openbindings.source-puller.pullSource"]}]"#,
                )
            }) as Reply,
            false,
        ),
    ] {
        let (s, asked, _) = ranked("pull", mini_puller, higher, text_puller);
        s.file("doc.obi.json", document);
        for args in commands {
            let out = s.call(args, 0);
            let warning = "warning: provider d_0001 could not be asked: ";
            let quiet = args.contains(&"-q");
            assert_eq!(
                text(&out.stderr).contains(warning),
                warned && !quiet,
                "{args:?}"
            );
        }
        assert_eq!(*asked.lock().unwrap(), ["/listKinds"].repeat(4));
        assert_eq!(
            s.json(&["source", "pull", "doc.obi.json", "--check"])["sources"][0]["provider"],
            "d_0002"
        );
    }
    // Several kinds: each is settled, and one lower in rank is asked for the
    // kind no higher one has.
    let (s, _, lower) = ranked("pull", mini_puller, text_puller, |path| match path {
        "/listKinds" => (
            200,
            r#"[{"kind":"mini.other@1","supports":["openbindings.source-puller.pullSource"]},{"kind":"mini.text@1","supports":["openbindings.source-puller.pullSource"]}]"#,
        ),
        "/describeKind" => (
            200,
            r#"{"kind":"mini.other@1","description":"Other.","supports":["openbindings.source-puller.pullSource"],"pull":{"description":"Reads.","executes":false}}"#,
        ),
        _ => (
            200,
            r#"{"additions":{},"report":{"exhaustive":true,"added":[]}}"#,
        ),
    });
    s.file(
        "doc.obi.json",
        r#"{"openbindings":"0.2.0","operations":{},"sources":{"o":{"kind":"mini.other@1"},"t":{"kind":"mini.text@1"}}}"#,
    );
    let report = s.json(&["source", "pull", "doc.obi.json", "--check"]);
    assert_eq!(report["sources"][0]["provider"], "d_0002");
    assert_eq!(report["sources"][1]["provider"], "d_0001");
    // Asked for the kind it alone lists, and to describe no other.
    assert_eq!(
        *lower.lock().unwrap(),
        ["/listKinds", "/describeKind", "/pullSource"]
    );
}
/// A kind its puller has no check for is refused in the name of the delegate
/// that describes it, so no other delegate is asked what it does.
#[test]
#[ignore = "requires permission to bind a loopback socket"]
fn an_add_refused_for_want_of_a_check_names_who_has_none() {
    let uncheckable: Reply = |path| match path {
        "/listKinds" => (
            200,
            r#"[{"kind":"mini.echo@1","supports":["openbindings.source-puller.pullSource"]}]"#,
        ),
        _ => (
            200,
            r#"{"kind":"mini.echo@1","description":"Echo.","supports":["openbindings.source-puller.pullSource"],"pull":{"description":"Reads.","executes":false}}"#,
        ),
    };
    let (puller, _) = mini_puller(uncheckable);
    let s = Install::new();
    s.seed("pull", &puller.to_string());
    let (invoker, asked) = mini_invoker(|path| match path {
        "/listKinds" => (200, MINI_ECHO),
        _ => (
            200,
            r#"{"kind":"mini.echo@1","description":"Echo.","supports":["openbindings.binding-invoker.invokeBinding"],"invoke":{"description":"Echoes.","executes":false}}"#,
        ),
    });
    s.seed("invoke", &invoker.to_string());
    s.file(
        "doc.obi.json",
        r#"{"openbindings":"0.2.0","operations":{}}"#,
    );
    let add = [
        "source",
        "add",
        "doc.obi.json",
        "e",
        "--kind",
        "mini.echo@1",
    ];
    let out = s.call(&add, 3);
    assert!(
        text(&out.stderr).starts_with(
            "error: provider d_0001, whose descriptor ob consults for mini.echo@1, does not check it, but adding a source needs the kind's check; nothing was written\n"
        ),
        "{}",
        text(&out.stderr)
    );
    assert!(asked.lock().unwrap().is_empty());
    // One passed over is said once.
    let (silent, failing) = mini_puller(|path| match path {
        "/listKinds" => (
            200,
            r#"[{"kind":"mini.echo@1","supports":["openbindings.source-puller.pullSource"]}]"#,
        ),
        _ => (500, r#"{"message":"boom"}"#),
    });
    let id = s.seed("pull", &silent.to_string());
    let record =
        s.0.join("config")
            .join("delegates")
            .join(format!("{id}.obi"));
    let held = fs::read_to_string(&record).unwrap();
    let held = held
        .replacen(r#""jobs":["pull"]"#, r#""jobs":["invoke","pull"]"#, 1)
        .replacen(
            r#""preferences":{}"#,
            r#""preferences":{"invoke":"9","pull":"9"}"#,
            1,
        );
    fs::write(&record, held).unwrap();
    let out = s.call(&add, 3);
    let stderr = text(&out.stderr);
    let warning = format!("warning: could not describe mini.echo@1 through provider {id}: ");
    assert!(
        stderr.starts_with(&warning) && stderr.matches("warning: ").count() == 1,
        "{stderr}"
    );
    assert!(
        stderr.contains("error: provider d_0001, whose descriptor ob consults"),
        "{stderr}"
    );
    assert_eq!(*failing.lock().unwrap(), ["/listKinds", "/describeKind"]);
}
/// A store holding one invoke registration of `doc`, written as an earlier
/// ob wrote it, so the test needs no admission.
fn seeded(doc: &Value) -> Install {
    seeded_for("invoke", doc)
}
/// A store holding `doc` as registration d_0001, for `job`.
fn seeded_for(job: &str, doc: &Value) -> Install {
    let s = Install::new();
    s.seed(job, &doc.to_string());
    s
}

/// A summary names the registration's OBI in parentheses only when the OBI
/// has a name: an unnamed one's list label, "(unnamed)", is parenthesized
/// already.
#[test]
fn an_unnamed_registration_is_summarized_by_its_id() {
    let s = Install::new();
    let mut doc: Value = serde_json::from_str(&callable(job_contract::pull())).unwrap();
    doc.as_object_mut().unwrap().remove("name");
    let added = s.input(
        &["provider", "add", "-", "--job", "pull"],
        doc.to_string().as_bytes(),
        0,
    );
    let stderr = text(&added.stderr);
    assert!(
        stderr.starts_with("added registration d_0001\n"),
        "{stderr}"
    );
    let removed = s.call(&["provider", "remove", "d_0001"], 0);
    assert_eq!(text(&removed.stderr), "removed registration d_0001\n");
}

/// delegate add refuses a job ob could not call the delegate for: one
/// whose operation, or listKinds, which choosing a delegate needs, has no
/// binding ob would call it through, as every later call selects one: none
/// of a kind ob invokes built in, the only route ob reaches a delegate by,
/// or two that nothing chooses between (choice 74; e2e7-newcomer F3,
/// e2e7-ci step 5). Each operation's reason is given, and nothing is
/// registered.
#[test]
fn registration_refuses_a_job_ob_could_not_call_the_delegate_for() {
    let s = Install::new();
    let none = json!({"formatVersion":1,"delegates":[],"warnings":[]});
    let pull = "openbindings.source-puller.pullSource";
    let list = "openbindings.kind-descriptor.listKinds";
    let built_in = "uses a kind this ob invokes built in";
    let refusal = |doc: &str, job: &str| {
        let out = s.input(&["provider", "add", "-", "--job", job], doc.as_bytes(), 3);
        assert!(out.stdout.is_empty());
        text(&out.stderr).to_owned()
    };
    // The delegate page's recipe, left unbound.
    assert_eq!(
        refusal(job_contract::pull(), "pull"),
        format!(
            "error: cannot register for pull: ob could not call 2 of the provider's \
             operations; nothing was registered (ERR_DELEGATE)\n  \
             no binding of {pull} {built_in}\n  no binding of {list} {built_in}\n{REACH}"
        )
    );
    assert_eq!(
        refusal(job_contract::invoke(), "invoke"),
        format!(
            "error: cannot register for invoke: ob could not call 2 of the provider's \
             operations; nothing was registered (ERR_DELEGATE)\n  \
             no binding of openbindings.binding-invoker.invokeBinding {built_in}\n  \
             no binding of {list} {built_in}\n{REACH}"
        )
    );
    // pullSource bound through a kind only a delegate might support, its
    // key an alias: the operation is named by its key, then the accepted one.
    let mut elsewhere: Value = serde_json::from_str(&callable(job_contract::pull())).unwrap();
    let ops = elsewhere["operations"].as_object_mut().unwrap();
    let mut op = ops.remove(pull).unwrap();
    op["aliases"] = json!([pull]);
    ops.insert("pullText".into(), op);
    elsewhere["sources"]["grpc"] = json!({"kind": "example.grpc@1"});
    elsewhere["bindings"]["pullSource.http"] = json!({"operation": "pullText", "source": "grpc"});
    assert_eq!(
        refusal(&elsewhere.to_string(), "pull"),
        format!(
            "error: cannot register for pull: no binding of pullText ({pull}) {built_in}; \
             nothing was registered (ERR_DELEGATE)\n{REACH}"
        )
    );
    // A listKinds with two built-in bindings that nothing chooses between:
    // no call could ask the delegate which kinds it supports.
    let mut twice: Value = serde_json::from_str(&callable(job_contract::pull())).unwrap();
    let bindings = twice["bindings"].as_object_mut().unwrap();
    let again = bindings["listKinds.http"].clone();
    bindings.insert("listKinds.again".into(), again);
    assert_eq!(
        refusal(&twice.to_string(), "pull"),
        format!(
            "error: cannot register for pull: more than one binding of {list} {built_in}, \
             and nothing chooses between them; nothing was registered (ERR_DELEGATE)\n\
             hint: keep one binding of {list} in the provider's OBI\n"
        )
    );
    // Both reasons, one detail line each.
    let bindings = twice["bindings"].as_object_mut().unwrap();
    bindings.remove("pullSource.http");
    assert_eq!(
        refusal(&twice.to_string(), "pull"),
        format!(
            "error: cannot register for pull: ob could not call 2 of the provider's \
             operations; nothing was registered (ERR_DELEGATE)\n  no binding of {pull} {built_in}\n  \
             more than one binding of {list} {built_in}, and nothing chooses between them\n\
             {REACH}hint: keep one binding of {list} in the provider's OBI\n"
        )
    );
    assert_eq!(s.json(&["provider", "list"]), none);
    // describeKind keeps its warning.
    let mut warned: Value = serde_json::from_str(&callable(job_contract::pull())).unwrap();
    let bindings = warned["bindings"].as_object_mut().unwrap();
    bindings.remove("describeKind.http");
    let added = s.input(
        &["provider", "add", "-", "--job", "pull"],
        warned.to_string().as_bytes(),
        0,
    );
    assert_eq!(
        text(&added.stderr),
        format!(
            "added registration d_0001 (Source Puller with Kind Descriptor)\n\
             warning: ob cannot ask this provider to describe a kind: no binding of its \
             openbindings.kind-descriptor.describeKind {built_in}\n{REACH}"
        )
    );
    s.call(&["provider", "remove", "d_0001"], 0);
    // Two bindings of it are already of a kind ob invokes: keep one (S6).
    let describe = "openbindings.kind-descriptor.describeKind";
    let mut doubled: Value = serde_json::from_str(&callable(job_contract::pull())).unwrap();
    let bindings = doubled["bindings"].as_object_mut().unwrap();
    let again = bindings["describeKind.http"].clone();
    bindings.insert("describeKind.again".into(), again);
    let added = s.input(
        &["provider", "add", "-", "--job", "pull"],
        doubled.to_string().as_bytes(),
        0,
    );
    assert_eq!(
        text(&added.stderr),
        format!(
            "added registration d_0002 (Source Puller with Kind Descriptor)\n\
             warning: ob cannot ask this provider to describe a kind: more than one binding of \
             its {describe} {built_in}, and nothing chooses between them\n\
             hint: keep one binding of {describe} in the provider's OBI\n"
        )
    );
    let fine = s.input(
        &["provider", "add", "-", "--job", "pull"],
        callable(job_contract::pull()).as_bytes(),
        0,
    );
    assert_eq!(
        text(&fine.stderr),
        "added registration d_0003 (Source Puller with Kind Descriptor)\n"
    );
}

#[test]
fn a_command_asks_only_the_delegates_registered_for_its_job() {
    let s = Install::new();
    let puller = s.add(&callable(job_contract::pull()), "pull");
    let invoker = s.seed("invoke", job_contract::invoke());
    s.file(
        "doc.obi.json",
        r#"{"openbindings":"0.2.0","operations":{"echo":{}},"sources":{"s":{"kind":"test.none@1"}},"bindings":{"echo.s":{"operation":"echo","source":"s"}}}"#,
    );
    let asked = |args: &[&str]| {
        let out = s.command(args).output().unwrap();
        let err = text(&out.stderr).to_owned();
        (err.contains(&puller), err.contains(&invoker))
    };
    assert_eq!(asked(&["invoke", "doc.obi.json", "echo"]), (false, true));
    assert_eq!(
        asked(&["source", "pull", "doc.obi.json", "s"]),
        (true, false)
    );
    assert_eq!(asked(&["kind"]), (true, true));
    assert_eq!(asked(&["kind", "test.none@1"]), (true, true));
}

#[test]
fn a_delegates_own_text_cannot_reorder_a_table_row() {
    let s = Install::new();
    let mut doc: Value = serde_json::from_str(job_contract::invoke()).unwrap();
    doc["name"] = "Bridge\u{202e}exe.\u{2066}x".into();
    doc["version"] = "1\u{200f}".into();
    let id = s.seed("invoke", &doc.to_string());
    let shown = "Bridge\\u202eexe.\\u2066x";
    let out = text(&s.call(&["provider", "list"], 0).stdout).to_owned();
    assert!(out.contains(&format!("{id}   {shown} 1\\u200f")), "{out}");
    assert!(!out.contains(['\u{202e}', '\u{2066}', '\u{200f}']), "{out}");
}

#[cfg(not(windows))]
#[test]
fn all_per_user_state_shares_one_base_directory() {
    let s = Install::new();
    let run = |env: &[(&str, &std::path::Path)], code| {
        let mut cmd = s.command(&["provider", "add", "-", "--job", "pull"]);
        cmd.env_remove("OB_CONFIG_DIR")
            .env_remove("XDG_CONFIG_HOME")
            .env("HOME", s.0.join("home"));
        for (name, value) in env {
            cmd.env(name, value);
        }
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // An invalid directory refuses before reading the registration.
        if code == 0 {
            child
                .stdin
                .take()
                .unwrap()
                .write_all(callable(job_contract::pull()).as_bytes())
                .unwrap();
        }
        let out = child.wait_with_output().unwrap();
        assert_eq!(out.status.code(), Some(code), "{}", text(&out.stderr));
        out
    };
    // ~/.config/ob on every platform but Windows, macOS included, where
    // stored context already lives; a relative XDG_CONFIG_HOME is ignored.
    run(&[], 0);
    run(&[("XDG_CONFIG_HOME", std::path::Path::new("relative"))], 0);
    let base =
        s.0.join("home")
            .join(".config")
            .join("ob")
            .join("delegates");
    assert!(base.join("d_0001.obi").is_file() && base.join("d_0002.obi").is_file());
    // One name for every store's lock: contexts/.lock and delegates/.lock.
    assert!(base.join(".lock").is_file() && !base.join("lock").exists());
    let xdg = s.0.join("xdg");
    run(&[("XDG_CONFIG_HOME", &xdg)], 0);
    assert!(
        xdg.join("ob")
            .join("delegates")
            .join("d_0001.obi")
            .is_file()
    );
    // An empty OB_CONFIG_DIR is a mistake, never a fallback to the user's store.
    let empty = run(&[("OB_CONFIG_DIR", std::path::Path::new(""))], 2);
    assert_eq!(
        text(&empty.stderr),
        "error: OB_CONFIG_DIR is empty (ERR_DELEGATE)\nhint: set OB_CONFIG_DIR to a private directory\n"
    );
}

/// The same on Windows, where the directory is one of the user's profile.
#[cfg(windows)]
#[test]
fn all_per_user_state_is_in_the_profile_on_windows() {
    let s = Install::new();
    let appdata = s.0.join("Roaming");
    fs::create_dir(&appdata).unwrap();
    s.file("d.obi.json", callable(job_contract::pull()));
    let run = |args: &[&str], base: Option<&str>| {
        let mut command = s.command(args);
        command.env_remove("OB_CONFIG_DIR").env("APPDATA", &appdata);
        if let Some(base) = base {
            command.env("OB_CONFIG_DIR", base);
        }
        let out = command.output().unwrap();
        (out.status.code().unwrap(), text(&out.stderr).to_owned())
    };
    let add = ["provider", "add", "d.obi.json", "--job", "pull"];
    let done = run(&add, None);
    assert_eq!(done.0, 0, "{done:?}");
    let shortcut = ["shortcut", "add", "acme", "d.obi.json"];
    let done = run(&shortcut, None);
    assert_eq!(done.0, 0, "{done:?}");
    let base = appdata.join("ob");
    assert!(base.join(r"delegates\d_0001.obi").is_file());
    let user = access_lists::user();
    for part in ["", "delegates", "shortcuts"] {
        let alone = [
            "True".to_owned(),
            format!("Allow {user} FullControl ContainerInherit, ObjectInherit"),
        ];
        assert_eq!(access_lists::listed(&base.join(part)), alone, "{part}");
    }
    assert_eq!(run(&["provider", "list"], None), (0, String::new()));
    // An empty OB_CONFIG_DIR is a mistake, never a fallback to the user's store.
    let refused = "error: OB_CONFIG_DIR is empty (ERR_DELEGATE)\nhint: set OB_CONFIG_DIR to a private directory\n";
    assert_eq!(run(&add, Some("")), (2, refused.to_owned()));
    assert!(!base.join(r"delegates\d_0002.obi").exists());
}

#[cfg(unix)]
#[test]
fn a_store_ob_cannot_write_is_named_with_where_it_came_from() {
    use std::os::unix::fs::PermissionsExt;
    let s = Install::new();
    let mode = |path: &std::path::Path, mode| {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    };
    let config = s.0.join("config");
    fs::create_dir(&config).unwrap();
    mode(&config, 0o555);
    let store = config.join("delegates");
    let refused = s.input(
        &["provider", "add", "-", "--job", "pull"],
        callable(job_contract::pull()).as_bytes(),
        2,
    );
    assert_eq!(
        text(&refused.stderr),
        format!(
            "error: cannot write {}: permission denied (ERR_DELEGATE)\n\
             hint: OB_CONFIG_DIR chose {}; point it at a directory ob can write\n",
            store.display(),
            config.display()
        )
    );
    // A store that cannot be read says read, and without OB_CONFIG_DIR
    // there is no hint about it.
    mode(&config, 0o755);
    s.add(&callable(job_contract::pull()), "pull");
    mode(&store, 0o000);
    let unreadable = s.call(&["provider", "list"], 2);
    assert_eq!(
        text(&unreadable.stderr),
        format!(
            "error: cannot read {}: permission denied (ERR_DELEGATE)\n\
             hint: OB_CONFIG_DIR chose {}; point it at a directory ob can read\n",
            store.display(),
            config.display()
        )
    );
    let home = s.0.join("home");
    let mut cmd = s.command(&["provider", "list"]);
    cmd.env_remove("OB_CONFIG_DIR")
        .env_remove("XDG_CONFIG_HOME")
        .env("HOME", &home);
    fs::create_dir_all(home.join(".config").join("ob").join("delegates")).unwrap();
    let delegates = home.join(".config").join("ob").join("delegates");
    mode(&delegates, 0o000);
    let out = cmd.output().unwrap();
    mode(&delegates, 0o755);
    mode(&store, 0o755);
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(
        text(&out.stderr),
        format!(
            "error: cannot read {}: permission denied (ERR_DELEGATE)\n",
            delegates.display()
        )
    );
}

/// A binding whose data its kind's check fails is registered with the
/// warning ob validate gives of the same file, calling nothing and asking
/// no delegate (choice 77).
#[test]
fn delegate_add_warns_of_data_a_built_in_kinds_check_fails() {
    let s = Install::new();
    s.file("good.obi.json", callable(job_contract::pull()));
    let add = |file: &str, more: &[&str]| {
        s.call(
            &[&["provider", "add", file, "--job", "pull"], more].concat(),
            0,
        )
    };
    assert!(!text(&add("good.obi.json", &[]).stderr).contains("warning"));
    let mut doc: Value = serde_json::from_str(&callable(job_contract::pull())).unwrap();
    let pull = doc["bindings"]
        .as_object_mut()
        .unwrap()
        .values_mut()
        .find(|b| b["operation"] == "openbindings.source-puller.pullSource")
        .unwrap();
    pull["data"]["target"] = "#/paths/~1gone/post".into();
    s.file("bad.obi.json", doc.to_string());
    let checked = s.call(&["validate", "bad.obi.json"], 0);
    let warning =
        "the data of 1 binding fails its kind's check; ob validate bad.obi.json --kinds lists it";
    assert!(text(&checked.stderr).contains(&format!("warning: {warning}\n")));
    let added = add("bad.obi.json", &[]);
    assert_eq!(text(&added.stdout), "d_0002\n");
    assert!(
        text(&added.stderr).ends_with(&format!(")\nwarning: {warning}\n")),
        "{}",
        text(&added.stderr)
    );
    let report: Value =
        serde_json::from_slice(&add("bad.obi.json", &["-F", "json"]).stdout).unwrap();
    assert_eq!(
        report["warnings"],
        json!([{"message": warning, "details": []}])
    );
    let piped = s.input(
        &["provider", "add", "-", "--job", "pull"],
        doc.to_string().as_bytes(),
        0,
    );
    assert!(text(&piped.stderr).ends_with("; ob validate '<provider-obi>' --kinds lists it\n"));
}

/// ob writes each part of its stores, delegate registrations and stored
/// context, with no access list, clearing the entries the directory above
/// passes on, and refuses a part whose list allows anyone but its owner, as
/// it refuses an open mode (choice 79): a macOS list does not show in the
/// mode. Entries that only deny, or allow the owner, are no exposure.
#[cfg(target_os = "macos")]
#[test]
fn store_parts_carry_no_access_list_and_one_that_shares_is_refused() {
    use std::path::Path;
    let s = Install::new();
    let config = s.0.join("config");
    fs::create_dir(&config).unwrap();
    let chmod = |args: &[&str], path: &Path| {
        let status = Command::new("/bin/chmod").args(args).arg(path).status();
        assert!(status.unwrap().success(), "chmod {args:?}");
    };
    let inherited = "everyone allow read,list,file_inherit,directory_inherit";
    chmod(&["+a", inherited], &config);
    s.add(&callable(job_contract::pull()), "pull");
    s.file(
        "d.obi.json",
        r#"{"openbindings":"0.2.0","operations":{},"sources":{"api":{"kind":"acme.thing@1"}}}"#,
    );
    let set = ["context", "set", "d.obi.json", "api", "-"];
    s.input(&set, br#"{"token":"secret"}"#, 0);
    // `ls -le` prints a part's access list, an entry a line, below it.
    let listed = |path: &Path| {
        let out = Command::new("/bin/ls").arg("-lde").arg(path).output();
        text(&out.unwrap().stdout)
            .lines()
            .skip(1)
            .collect::<Vec<_>>()
            .join("\n")
    };
    for store in ["delegates", "contexts"] {
        let dir = config.join(store);
        let parts = fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path());
        let parts: Vec<_> = std::iter::once(dir.clone()).chain(parts).collect();
        assert!(parts.len() >= 3, "{parts:?}");
        for part in parts {
            assert_eq!(listed(&part), "", "{}", part.display());
        }
    }
    let record = config.join("delegates").join("d_0001.obi");
    chmod(&["+a", "everyone allow read"], &record);
    let path = record.display();
    assert_eq!(
        text(&s.call(&["provider", "list"], 2).stderr),
        format!(
            "error: cannot read provider registrations: {path} is open to other users (ERR_DELEGATE)\n\
             hint: chmod -N {path}\n"
        )
    );
    chmod(&["-N"], &record);
    let me = Command::new("/usr/bin/id").arg("-un").output().unwrap();
    let owner = format!("user:{} allow read", text(&me.stdout).trim());
    chmod(&["+a", "everyone deny write"], &record);
    chmod(&["+a", &owner], &record);
    s.call(&["provider", "list"], 0);
    let contexts = config.join("contexts");
    chmod(&["+a", "everyone allow list"], &contexts);
    let shown = contexts.display();
    let refused = format!(
        "error: {shown} is open to other users; the context store must allow only its owner\n\
         hint: chmod -N {shown}\n"
    );
    assert_eq!(text(&s.call(&["context", "list"], 2).stderr), refused);
    assert_eq!(text(&s.input(&set, b"{}", 2).stderr), refused);
}

/// What Windows itself says of access lists, and does to them.
#[cfg(windows)]
mod access_lists {
    use super::text;
    use std::{path::Path, process::Command};

    pub const EVERYONE: &str = "*S-1-1-0";
    fn done(command: &mut Command) -> String {
        let out = command.output().unwrap();
        assert!(out.status.success(), "{command:?}: {out:?}");
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    }
    pub fn icacls(path: &Path, args: &[&str]) -> String {
        done(Command::new("icacls").arg(path).args(args))
    }
    /// Windows PowerShell, with its own modules: one PowerShell 7 started
    /// passes on the path to its own, which Windows PowerShell cannot load.
    pub fn powershell(command: &str, part: &Path) -> String {
        done(
            Command::new("powershell")
                .args(["-NoProfile", "-NonInteractive", "-Command", command])
                .env_remove("PSModulePath")
                .env("OB_TEST_PART", part),
        )
    }
    /// The user's SID.
    pub fn user() -> String {
        let out = Command::new("whoami")
            .args(["/user", "/fo", "csv", "/nh"])
            .output()
            .unwrap();
        let user = text(&out.stdout).trim().rsplit(',').next().unwrap();
        user.trim_matches('"').to_owned()
    }
    /// A part's access list: whether it ignores what its directory passes
    /// on, then each entry, its holder by SID, as .NET reads them. SDDL would
    /// name a well-known holder by an alias, such as LA for Administrator.
    pub fn listed(part: &Path) -> Vec<String> {
        let read = powershell(
            "$list = Get-Acl -LiteralPath $env:OB_TEST_PART; $list.AreAccessRulesProtected; \
             $list.GetAccessRules($true, $true, [Security.Principal.SecurityIdentifier]) | \
             ForEach-Object { \"$($_.AccessControlType) $($_.IdentityReference) $($_.FileSystemRights) $($_.InheritanceFlags)\" }",
            part,
        );
        read.lines().map(str::to_owned).collect()
    }
}

/// An edit puts a new file in the place of the document, and who may read or
/// write that is who could before: not all that may read its folder, and not
/// the user alone. An entry that the folder passes on stays one, so it goes
/// with the folder's later.
#[cfg(windows)]
#[test]
fn a_changed_document_keeps_its_access_list_on_windows() {
    use access_lists::*;
    const GUESTS: &str = "*S-1-5-32-546";
    let s = Install::new();
    let folder = s.0.join("open");
    fs::create_dir(&folder).unwrap();
    icacls(&folder, &["/grant", &format!("{EVERYONE}:(OI)(CI)R")]);
    let user = user();
    let packed = r#"{"openbindings":"0.2.0","operations":{}}"#;
    for (name, args) in [
        // As the folder gives it.
        ("passed", &[][..]),
        // For the user alone.
        (
            "alone",
            &["/inheritance:r", "/grant:r", &format!("*{user}:F")],
        ),
        // For one more reader, and closed to another.
        (
            "shared",
            &["/grant", &format!("{GUESTS}:R"), "/deny", "*S-1-5-7:R"],
        ),
    ] {
        let document = folder.join(format!("{name}.obi.json"));
        let path = document.to_str().unwrap();
        fs::write(&document, packed).unwrap();
        if !args.is_empty() {
            icacls(&document, args);
        }
        // icacls also marks what the folder passes on, with (I).
        let before = (listed(&document), icacls(&document, &[]));
        for change in [
            &["fmt", path][..],
            &["merge", path, "more.obi.json"],
            &["init", path, "--force"],
        ] {
            s.file(
                "more.obi.json",
                r#"{"openbindings":"0.2.0","operations":{"acme.more":{}}}"#,
            );
            let was = fs::read_to_string(&document).unwrap();
            s.call(change, 0);
            assert_ne!(fs::read_to_string(&document).unwrap(), was, "{change:?}");
            let after = (listed(&document), icacls(&document, &[]));
            assert_eq!(after, before, "{name}: {change:?}");
        }
    }
}

/// Without OB_CONFIG_DIR, where a login goes to a file that Windows encrypts.
#[cfg(windows)]
struct ByWindows(Install);
#[cfg(windows)]
impl ByWindows {
    const MARK: &[u8] = b"ob:windows-dpapi:1\n";
    /// A document with that many sources, and a login of 100 KB.
    fn new(sources: usize) -> (Self, String) {
        let s = Install::new();
        let each = |n| format!(r#""s{n}":{{"kind":"acme.thing@1"}}"#);
        let sources: Vec<_> = (0..sources).map(each).collect();
        let sources = sources.join(",");
        s.file(
            "d.obi.json",
            format!(r#"{{"openbindings":"0.2.0","operations":{{}},"sources":{{{sources}}}}}"#),
        );
        let secret = "s3cret".repeat(17_000);
        s.file("login.json", format!(r#"{{"token":"{secret}"}}"#));
        (Self(s), secret)
    }
    fn ob(&self, args: &[&str]) -> Command {
        let mut command = self.0.command(args);
        command
            .env_remove("OB_CONFIG_DIR")
            .env("APPDATA", self.0.0.join("roaming"));
        command
    }
    fn set(&self, source: &str) -> Command {
        self.ob(&["context", "set", "d.obi.json", source, "@login.json"])
    }
    /// What a list says that it could not read.
    fn unread(&self) -> String {
        let out = self.ob(&["context", "list", "d.obi.json"]).output();
        text(&out.unwrap().stderr).to_owned()
    }
    fn contexts(&self) -> PathBuf {
        self.0.0.join(r"roaming\ob\contexts")
    }
    fn records(&self) -> Vec<PathBuf> {
        (fs::read_dir(self.contexts()).unwrap())
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.is_file() && path.file_name().is_some_and(|name| name.len() == 64))
            .collect()
    }
    /// An identical document under a different name has its own sign-in.
    /// Removing that record works even if it can no longer be decrypted.
    fn can_be_removed_separately(
        &self,
        store: impl Fn(&[&str]),
        change: impl Fn(Vec<u8>) -> Vec<u8>,
    ) {
        let does = |args: &[&str]| {
            let out = self.ob(args).output().unwrap();
            assert!(out.status.success(), "{args:?}: {out:?}");
            text(&out.stderr).to_owned()
        };
        let before = self.records();
        let contents: Vec<_> = before.iter().map(|path| fs::read(path).unwrap()).collect();
        fs::copy(self.0.0.join("d.obi.json"), self.0.0.join("copy.obi.json")).unwrap();
        store(&["context", "set", "copy.obi.json", "s0", "@login.json"]);
        let mut new = self.records();
        new.retain(|record| !before.contains(record));
        assert_eq!(new.len(), 1, "{new:?}");
        let stored = fs::read(&new[0]).unwrap();
        assert!(stored.starts_with(ByWindows::MARK));
        let changed = change(stored.clone());
        fs::write(&new[0], &changed).unwrap();
        let said = self
            .ob(&["context", "list", "copy.obi.json"])
            .output()
            .unwrap();
        let shut = text(&said.stderr).contains("Windows does not decrypt");
        assert_eq!(shut, changed != stored, "{said:?}");
        assert_eq!(
            does(&["context", "remove", "copy.obi.json", "s0"]),
            "removed the context stored for copy.obi.json s0\n"
        );
        assert_eq!(self.records(), before);
        for (file, bytes) in before.iter().zip(contents) {
            assert_eq!(fs::read(file).unwrap(), bytes);
        }
    }
    /// The record in a file, as .NET opens it: ob adds no secret of its own.
    fn opened(&self, record: &std::path::Path) -> Vec<u8> {
        let copy = self.0.0.join("record");
        fs::copy(record, &copy).unwrap();
        access_lists::powershell(
            "$ErrorActionPreference = 'Stop'; \
             Add-Type -AssemblyName System.Security; \
             $all = [IO.File]::ReadAllBytes($env:OB_TEST_PART); \
             $sealed = [byte[]]$all[19..($all.Length - 1)]; \
             $user = [Security.Cryptography.DataProtectionScope]::CurrentUser; \
             $open = [Security.Cryptography.ProtectedData]::Unprotect($sealed, $null, $user); \
             [IO.File]::WriteAllBytes($env:OB_TEST_PART + '.open', $open)",
            &copy,
        );
        fs::read(self.0.0.join("record.open")).unwrap()
    }
}

/// A stored login is a file of the user alone that Windows encrypted for them, as
/// large as it may be. One that others may read, or that belongs to someone else,
/// is refused.
#[cfg(windows)]
#[test]
fn windows_encrypts_a_stored_login_for_its_user() {
    use access_lists::*;
    let (s, secret) = ByWindows::new(6);
    // Several programs at once, two for each source.
    let writers: Vec<_> = (0..12)
        .map(|n| {
            let mut set = s.set(&format!("s{}", n % 6));
            set.stdout(Stdio::null()).stderr(Stdio::piped());
            set.spawn().unwrap()
        })
        .collect();
    for writer in writers {
        let out = writer.wait_with_output().unwrap();
        assert!(out.status.success(), "{out:?}");
    }
    let (contexts, records) = (s.contexts(), s.records());
    assert_eq!(records.len(), 6, "{records:?}");
    let user = user();
    for part in [&contexts, &contexts.join(".lock")]
        .into_iter()
        .chain(&records)
    {
        let passed = match part.is_dir() {
            true => "ContainerInherit, ObjectInherit",
            false => "None",
        };
        let alone = format!("Allow {user} FullControl {passed}");
        assert_eq!(listed(part), ["True", &alone], "{}", part.display());
    }
    for record in &records {
        let bytes = fs::read(record).unwrap();
        assert!(bytes.starts_with(ByWindows::MARK));
        assert!(!bytes.windows(6).any(|part| part == b"s3cret"));
        let opened = s.opened(record);
        assert!(text(&opened).contains(&secret), "{}", record.display());
    }
    assert_eq!(s.unread(), "");
    icacls(&records[1], &["/grant", &format!("{EVERYONE}:R")]);
    let said = s.unread();
    assert!(said.contains("is open to other users"), "{said}");
    icacls(&records[1], &["/remove", EVERYONE]);
    assert_eq!(s.unread(), "");
    // Only an administrator can give a file away, as the hosted machines' user can.
    let given = Command::new("icacls")
        .arg(&records[0])
        .args(["/setowner", "*S-1-5-32-545"])
        .output()
        .unwrap();
    if given.status.success() {
        let said = s.unread();
        assert!(said.contains("belongs to another user"), "{said}");
    } else {
        assert!(
            std::env::var_os("GITHUB_ACTIONS").is_none(),
            "no file was given away: {given:?}"
        );
    }
}

/// A sign-in can be cleared even if Windows cannot decrypt it.
/// A previously plain record is encrypted on its next write.
#[cfg(windows)]
#[test]
fn what_windows_encrypted_can_be_removed_separately() {
    let (s, _) = ByWindows::new(1);
    assert!(s.set("s0").status().unwrap().success());
    let sets = |args: &[&str]| {
        let out = s.ob(args).output().unwrap();
        assert!(out.status.success(), "{out:?}");
    };
    s.can_be_removed_separately(sets, |stored| stored);
    s.can_be_removed_separately(sets, |mut stored| {
        *stored.last_mut().unwrap() ^= 1;
        stored
    });
    let plain_before = |args: &[&str]| {
        s.0.file("earlier.json", r#"{"token":"earlier"}"#);
        let earlier = [&args[..4], &["@earlier.json"]].concat();
        let mut command = s.ob(&earlier);
        command.env("OB_CONFIG_DIR", s.0.0.join(r"roaming\ob"));
        let out = command.output().unwrap();
        assert!(out.status.success(), "{out:?}");
        let has = |part: &PathBuf| {
            let bytes = fs::read(part).unwrap_or_default();
            bytes.windows(7).any(|it| it == b"earlier")
        };
        assert_eq!(s.records().iter().filter(|it| has(it)).count(), 1);
        sets(args);
        assert_eq!(s.records().iter().filter(|it| has(it)).count(), 0);
    };
    s.can_be_removed_separately(plain_before, |stored| stored);
}

/// The very same record, encrypted for another account of this machine. ob says
/// that Windows does not decrypt it and how to remove it, and leaves it there.
/// Removing another file’s unreadable login leaves the first intact.
#[cfg(windows)]
#[test]
#[ignore = "runs a task as the system's own account, which only an administrator can"]
fn a_login_that_windows_encrypted_for_another_account_stays_as_it_is() {
    let (s, _) = ByWindows::new(1);
    assert!(s.set("s0").status().unwrap().success());
    let record = s.records().remove(0);
    let own = fs::read(&record).unwrap();
    fs::write(s.0.0.join("open"), s.opened(&record)).unwrap();
    s.0.file(
        "seal.ps1",
        "Add-Type -AssemblyName System.Security
$open = [IO.File]::ReadAllBytes(\"$PSScriptRoot\\open\")
$user = [Security.Cryptography.DataProtectionScope]::CurrentUser
$sealed = [Security.Cryptography.ProtectedData]::Protect($open, $null, $user)
[IO.File]::WriteAllBytes(\"$PSScriptRoot\\sealed.part\", $sealed)
Move-Item \"$PSScriptRoot\\sealed.part\" \"$PSScriptRoot\\sealed\"
",
    );
    access_lists::powershell(
        "$ErrorActionPreference = 'Stop'; \
         $name = 'ob-test-' + [IO.Path]::GetFileName($env:OB_TEST_PART); \
         $run = '-NoProfile -ExecutionPolicy Bypass -File \"' + $env:OB_TEST_PART + '\\seal.ps1\"'; \
         $run = New-ScheduledTaskAction -Execute powershell.exe -Argument $run; \
         $system = New-ScheduledTaskPrincipal -UserId SYSTEM -LogonType ServiceAccount; \
         $null = Register-ScheduledTask $name -Action $run -Principal $system; \
         try { \
             Start-ScheduledTask $name; \
             $until = (Get-Date).AddMinutes(1); \
             while (-not (Test-Path ($env:OB_TEST_PART + '\\sealed')) -and (Get-Date) -lt $until) { \
                 Start-Sleep -Milliseconds 200 \
             } \
         } finally { Unregister-ScheduledTask $name -Confirm:$false }",
        &s.0.0,
    );
    let sealed = fs::read(s.0.0.join("sealed")).expect("the other account encrypted nothing");
    let others = [ByWindows::MARK, &sealed].concat();
    fs::write(&record, &others).unwrap();
    let set = s.set("s0").output().unwrap();
    assert_eq!(set.status.code(), Some(2), "{set:?}");
    for said in [text(&set.stderr), &s.unread()] {
        println!("{said}");
        assert!(said.contains("Windows does not decrypt"), "{said}");
        assert!(said.contains(" removes it"), "{said}");
    }
    assert!(fs::read(&record).unwrap() == others);
    let sets = |args: &[&str]| assert!(s.ob(args).status().unwrap().success());
    s.can_be_removed_separately(sets, |_| others.clone());
    assert!(fs::read(&record).unwrap() == others);
    // It was the encryption alone.
    fs::write(&record, own).unwrap();
    assert_eq!(s.unread(), "");
}

/// On Windows ob makes each part of its stores the user's alone: theirs,
/// with an access list that grants them everything and ignores what the
/// directory above passes on. It refuses a part whose list grants anyone
/// else anything, as OpenSSH for Windows refuses a private key, and names
/// the icacls command that repairs it, which PowerShell runs as printed.
/// Entries that only deny, or grant the system's own accounts, are no
/// exposure.
#[cfg(windows)]
#[test]
fn windows_store_parts_are_the_users_alone_and_one_that_shares_is_refused() {
    use access_lists::*;
    let s = Install::new();
    let config = s.0.join("config");
    fs::create_dir(&config).unwrap();
    // Everyone may read what the directory above holds.
    icacls(&config, &["/grant", &format!("{EVERYONE}:(OI)(CI)R")]);
    s.add(&callable(job_contract::pull()), "pull");
    s.file(
        "d.obi.json",
        r#"{"openbindings":"0.2.0","operations":{},"sources":{"api":{"kind":"acme.thing@1"}}}"#,
    );
    let set = ["context", "set", "d.obi.json", "api", "-"];
    s.input(&set, br#"{"token":"secret"}"#, 0);
    s.call(&["shortcut", "add", "acme", "d.obi.json"], 0);
    let user = user();
    for store in ["delegates", "contexts", "shortcuts"] {
        let dir = config.join(store);
        let parts = fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path());
        let parts: Vec<_> = std::iter::once(dir.clone()).chain(parts).collect();
        assert!(parts.len() >= 3, "{parts:?}");
        for part in parts {
            let passed = if part.is_dir() {
                "ContainerInherit, ObjectInherit"
            } else {
                "None"
            };
            let alone = [
                "True".to_owned(),
                format!("Allow {user} FullControl {passed}"),
            ];
            assert_eq!(listed(&part), alone, "{}", part.display());
        }
    }
    let record = config.join(r"delegates\d_0001.obi");
    icacls(&record, &["/grant", &format!("{EVERYONE}:(R)")]);
    let path = record.display();
    let repair =
        format!("icacls {path} /inheritance:r /remove:g '{EVERYONE}' /grant:r '*{user}:F'");
    assert_eq!(
        text(&s.call(&["provider", "list"], 2).stderr),
        format!(
            "error: cannot read provider registrations: {path} is open to other users (ERR_DELEGATE)\n\
             hint: {repair}\n"
        )
    );
    powershell(&repair, &record);
    s.call(&["provider", "list"], 0);
    icacls(&record, &["/deny", &format!("{EVERYONE}:(W)")]);
    icacls(&record, &["/grant", "*S-1-5-18:(R)", "*S-1-5-32-544:(R)"]);
    s.call(&["provider", "list"], 0);
    let contexts = config.join("contexts");
    icacls(&contexts, &["/grant", &format!("{EVERYONE}:(RD)")]);
    let shown = contexts.display();
    let repair = format!(
        "icacls {shown} /inheritance:r /remove:g '{EVERYONE}' /grant:r '*{user}:(OI)(CI)F'"
    );
    let refused = format!(
        "error: {shown} is open to other users; the context store must allow only its owner\n\
         hint: {repair}\n"
    );
    assert_eq!(text(&s.call(&["context", "list"], 2).stderr), refused);
    assert_eq!(text(&s.input(&set, b"{}", 2).stderr), refused);
    powershell(&repair, &contexts);
    s.call(&["context", "list"], 0);

    // A single damaged context record leaves the rest readable. Shortcuts
    // share a single file, so ob cannot list or follow them until repaired.
    let record_in = |store: &str| {
        let parts = fs::read_dir(config.join(store)).unwrap();
        parts
            .map(|part| part.unwrap().path())
            .find(|part| {
                fs::read_to_string(part)
                    .is_ok_and(|text| text.contains("acme.thing@1") || text.contains("d.obi.json"))
            })
            .unwrap()
    };
    for (store, list, used, code) in [
        (
            "contexts",
            &["context", "list"][..],
            &["context", "list", "d.obi.json", "api"][..],
            0,
        ),
        ("shortcuts", &["list"][..], &["show", "acme"][..], 2),
    ] {
        let record = record_in(store);
        let path = record.display();
        icacls(&record, &["/grant", &format!("{EVERYONE}:(R)")]);
        let repair =
            format!("icacls {path} /inheritance:r /remove:g '{EVERYONE}' /grant:r '*{user}:F'");
        let said = s.call(list, code);
        let said = text(&said.stderr);
        assert!(
            said.contains(&format!("{path} is open to other users")),
            "{said}"
        );
        assert!(said.contains(&repair), "{said}");
        let said = s.command(used).output().unwrap();
        assert_eq!(said.status.code(), Some(code), "{said:?}");
        assert!(text(&said.stderr).contains(&repair), "{said:?}");
        powershell(&repair, &record);
        assert_eq!(text(&s.call(list, 0).stderr), "");
        assert_eq!(text(&s.call(used, 0).stderr), "");
    }
    let record = record_in("contexts");
    fs::remove_file(&record).unwrap();
    fs::create_dir(&record).unwrap();
    fs::write(record.join("kept"), "").unwrap();
    let said = s.call(&["context", "list"], 0);
    let said = text(&said.stderr).trim_end();
    let removes = said
        .strip_suffix(" removes it")
        .and_then(|said| said.rsplit("; ").next())
        .unwrap_or_else(|| panic!("{said}"));
    powershell(removes, &record);
    assert!(!record.exists(), "{removes}");

    // What the test denied everyone, the user included, goes before the
    // directory does.
    let record = config.join(r"delegates\d_0001.obi");
    icacls(&record, &["/remove:d", EVERYONE]);
}

/// Registrations another user could have written are refused before any is
/// read, as the context store's records are, by every command that reads
/// them (choice 77): the directory, its lock, a record, the sequence.
#[cfg(unix)]
#[test]
fn registrations_open_to_other_users_are_refused() {
    let s = Install::new();
    s.add(&callable(job_contract::pull()), "pull");
    let store = s.0.join("config").join("delegates");
    let expected = |path: &std::path::Path, mode: &str| {
        let path = path.display();
        format!(
            "error: cannot read provider registrations: {path} is open to other users (ERR_DELEGATE)\n\
             hint: chmod {mode} {path}\n"
        )
    };
    let list: &[&str] = &["provider", "list"];
    private(&store, 0o777);
    let open = expected(&store, "700");
    for args in [list, &["provider", "remove", "d_0001"], &["kind"]] {
        assert_eq!(text(&s.call(args, 2).stderr), open, "{args:?}");
    }
    let add: &[&str] = &["provider", "add", "-", "--job", "pull"];
    let added = s.input(add, callable(job_contract::pull()).as_bytes(), 2);
    assert_eq!((text(&added.stdout), text(&added.stderr)), ("", &*open));
    private(&store, 0o700);
    for (name, args) in [(".lock", list), ("d_0001.obi", list), ("sequence", add)] {
        let path = store.join(name);
        private(&path, 0o666);
        let refused = s.input(args, callable(job_contract::pull()).as_bytes(), 2);
        assert_eq!(text(&refused.stderr), expected(&path, "600"));
        private(&path, 0o600);
    }
    // A symbolic link is not followed, whatever it names.
    let record = store.join("d_0001.obi");
    let elsewhere = s.0.join("elsewhere");
    fs::rename(&record, &elsewhere).unwrap();
    std::os::unix::fs::symlink(&elsewhere, &record).unwrap();
    assert_eq!(
        text(&s.call(list, 2).stderr),
        format!(
            "error: cannot read provider registrations: {} is not a regular file (ERR_DELEGATE)\n",
            record.display()
        )
    );
    fs::remove_file(&record).unwrap();
    fs::rename(&elsewhere, &record).unwrap();
    s.call(list, 0);
    fs::rename(&store, &elsewhere).unwrap();
    std::os::unix::fs::symlink(&elsewhere, &store).unwrap();
    assert_eq!(
        text(&s.call(list, 2).stderr),
        format!(
            "error: cannot read provider registrations: {0} is not a directory (ERR_DELEGATE)\n\
             hint: mv {0} {0}.old moves it aside; ob makes the directory again when it registers a provider\n",
            store.display()
        )
    );
}

/// A delegate's OBI comes from the tool, so a missing one is never a
/// document for ob init to start, whether typed as a path or as a command.
#[test]
fn a_missing_delegate_obi_does_not_suggest_ob_init() {
    let s = Install::new();
    for given in ["missing.obi.json", "exec:foo"] {
        let out = s.call(&["provider", "add", given, "--job", "pull"], 2);
        assert_eq!(
            text(&out.stderr),
            format!(
                "error: {given} does not exist (ERR_DOCUMENT_UNREADABLE)\n\
                 hint: check the path; a provider is registered by its OBI, given as a path, - or a URL, not by a command to run\n"
            )
        );
    }
}

/// An OBI from another line sends its reader to the tool's maker, not to
/// the commands that write a document.
#[test]
fn a_delegate_obi_of_another_version_names_the_tools_maker() {
    let s = Install::new();
    s.file("old.json", r#"{"openbindings": "0.1.0", "operations": {}}"#);
    let out = s.call(&["provider", "add", "old.json", "--job", "pull"], 3);
    assert_eq!(
        text(&out.stderr),
        "error: old.json declares OpenBindings 0.1.0, outside the 0.2 line this ob reads, so it is not checked (ERR_UNSUPPORTED_VERSION)\n\
         hint: a provider's OBI comes from the tool's maker; ask them for one this ob reads (ob help documents says which versions)\n"
    );
}

#[test]
fn registration_refusals_and_usage_errors_read_as_every_command_does() {
    let s = Install::new();
    let bad = r#"{"openbindings":"0.2.0","operations":{},"bindings":{"b":{"operation":"nope","source":"s"}}}"#;
    s.file("draft.obi.json", bad);
    // S4: the refusal names the consequence before the code, and the hint
    // says what ob validate shows; standard input is its placeholder (S6).
    let refused = s.call(&["provider", "add", "draft.obi.json", "--job", "invoke"], 3);
    assert_eq!(
        text(&refused.stderr),
        "error: draft.obi.json is non-conformant (OBI-06, OBI-07), so it cannot be registered (ERR_DOCUMENT_NON_CONFORMANT)\n  draft.obi.json:1:70: OBI-06: \"nope\" is not a key in operations (at /bindings/b/operation)\n  1 other finding\n\
         hint: ob validate draft.obi.json lists the findings\n"
    );
    let piped = s.input(
        &["provider", "add", "-", "--job", "invoke"],
        bad.as_bytes(),
        3,
    );
    assert_eq!(
        text(&piped.stderr),
        "error: <stdin> is non-conformant (OBI-06, OBI-07), so it cannot be registered (ERR_DOCUMENT_NON_CONFORMANT)\n  <stdin>:1:70: OBI-06: \"nope\" is not a key in operations (at /bindings/b/operation)\n  1 other finding\n\
         hint: ob validate '<provider-obi>' lists the findings\n"
    );
    let deep = format!(
        r#"{{"openbindings":"0.2.0","operations":{{}},"x-nested":{}0{}}}"#,
        "[".repeat(10_001),
        "]".repeat(10_001)
    );
    let undetermined = s.input(
        &["provider", "add", "-", "--job", "pull"],
        deep.as_bytes(),
        3,
    );
    let undetermined = text(&undetermined.stderr);
    assert!(
        undetermined.starts_with("error: <stdin> is undetermined (OBI-01, ")
            && undetermined.ends_with(
                "), so it cannot be registered (ERR_DOCUMENT_UNDETERMINED)\n\
                 hint: ob validate '<provider-obi>' lists the findings\n\
                 hint: reduce the nesting to stay within the admission limit of 10,000 levels. ob help documents gives the limits\n"
            ),
        "{undetermined}"
    );
    // S4: ob's own sentence for a value it cannot take, then the syntax hint.
    let add = "hint: ob provider add --help shows the syntax\n";
    for (flags, error) in [
        (
            vec!["--job", "invoke", "--job", "invoke"],
            "--job names invoke twice",
        ),
        (
            vec!["--job", "invoke", "--preference", "x=1"],
            r#"--preference takes pull=NUMBER or invoke=NUMBER, not "x=1""#,
        ),
        (
            vec!["--job", "invoke", "--preference", "invoke"],
            r#"--preference takes pull=NUMBER or invoke=NUMBER, not "invoke""#,
        ),
        (
            vec!["--job", "invoke", "--preference", "invoke=NaN"],
            r#"--preference takes a finite number for invoke, not "NaN""#,
        ),
        (
            vec![
                "--job",
                "invoke",
                "--preference",
                "invoke=1",
                "--preference",
                "invoke=2",
            ],
            "--preference sets the invoke preference twice",
        ),
    ] {
        let mut args = vec!["provider", "add", "draft.obi.json"];
        args.extend(flags);
        let out = s.call(&args, 2);
        assert_eq!(text(&out.stderr), format!("error: {error}\n{add}"));
    }
}

#[test]
fn registration_views_follow_the_list_form() {
    let s = Install::new();
    // S8: an empty list is its header row, as every other list prints it.
    let header = "ID   INTERFACE   JOBS   PREFERENCES\n";
    assert_eq!(text(&s.call(&["provider", "list"], 0).stdout), header);
    let mut doc: Value = serde_json::from_str(job_contract::invoke()).unwrap();
    doc["name"] = "Bridge".into();
    doc["version"] = "1.2.0".into();
    let id = s.seed("invoke", &doc.to_string());
    assert_eq!(
        text(&s.call(&["provider", "list"], 0).stdout),
        format!(
            "ID       INTERFACE      JOBS     PREFERENCES\n{id}   Bridge 1.2.0   invoke   none\n"
        )
    );
    // delegate list loses --job (choice 69).
    s.call(&["provider", "list", "--job", "pull"], 2);
    // S12: the retained OBI keeps every token, laid out at its depth.
    let listed = text(&s.call(&["provider", "list", "-F", "json"], 0).stdout).to_owned();
    assert!(tokens(&listed).contains(&tokens(&doc.to_string())));
}

#[cfg(unix)]
#[test]
fn completion_scripts_complete_ob_whatever_the_binary_is_called() {
    // A copy under another name, such as a versioned build, writes the
    // same scripts: they complete ob, and clap would otherwise name every
    // subcommand's case after the file the shell ran (e2e8 install seat).
    let s = Install::new();
    let renamed = s.0.join("ob-renamed");
    std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_ob"), &renamed).unwrap();
    for shell in ["bash", "zsh", "fish", "powershell"] {
        let expected = s.call(&["completion", shell], 0).stdout;
        let output = Command::new(&renamed)
            .current_dir(&s.0)
            .env("OB_CONFIG_DIR", s.0.join("config"))
            .args(["completion", shell])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(0), "{shell}");
        assert!(
            output.stdout == expected,
            "{shell}: the script names the binary"
        );
    }
}

#[test]
fn completion_offers_only_what_each_word_can_be() {
    let s = Install::new();
    let script = |shell: &str| text(&s.call(&["completion", shell], 0).stdout).to_owned();
    // bash: options only for a word that starts with -; file names only
    // where a file goes, never as a fallback (e2e3-ci F3), and after an @
    // for a value given as @FILE; no values after a flag whose value must
    // follow = (e2e-ci).
    if installed("bash") {
        let bash = script("bash");
        assert!(
            !bash.contains("-o default") && !bash.contains("-o bashdefault"),
            "bash falls back to file names"
        );
        fs::create_dir_all(s.0.join("comp").join("sub")).unwrap();
        for name in ["a.obi.json", "ctx.json"] {
            fs::write(s.0.join("comp").join(name), "{}").unwrap();
        }
        s.file("ob.bash", bash);
        let mut calls = String::from("source ob.bash\ncd comp\n");
        // bash 3 marks a directory itself; bash 4 and later have readline
        // mark it (bash_completion_inserts_file_names_as_typed).
        let version = Command::new("bash")
            .args(["-c", "echo ${BASH_VERSINFO[0]}"])
            .output()
            .unwrap();
        let files = if text(&version.stdout).trim().parse::<u32>().unwrap() >= 4 {
            "a.obi.json ctx.json sub"
        } else {
            "a.obi.json ctx.json sub/"
        };
        for (line, expected) in [
            ("ob show ''", files),
            ("ob show x.json ''", ""),
            ("ob validate x.json --examples ''", files),
            ("ob validate x.json -F json ''", files),
            ("ob init x.json --force ''", ""),
            ("ob kind ''", ""),
            ("ob invoke ''", files),
            ("ob invoke x.json ''", ""),
            ("ob invoke -- -x.json ''", ""),
            (
                "ob invoke x.json op --context ''",
                "@a.obi.json @ctx.json @sub/",
            ),
            ("ob invoke x.json op --context @c", "@ctx.json"),
            ("ob invoke x.json op --input @c", "@ctx.json"),
            ("ob invoke x.json op --input ''", ""),
            ("ob completion ''", "bash fish powershell zsh"),
            // A positional's fixed values only at its place (e2e4-ci step 1).
            ("ob completion zsh ''", ""),
            ("ob source ''", "add pull"),
            (
                "ob show -",
                "--effective --format --help --native --native-absent --native-file --part-json -F -h",
            ),
            ("ob show x.json --native --native-file urn:x ''", files),
            ("ob show --native --native-file urn:x ctx.json ''", files),
            (
                "ob show x.json --native --native-file urn:x ctx.json ''",
                "",
            ),
        ] {
            calls.push_str(&format!(
                "COMP_WORDS=({line}); COMP_CWORD=$((${{#COMP_WORDS[@]}} - 1)); COMPREPLY=(); \
                 _ob ob \"${{COMP_WORDS[COMP_CWORD]}}\" \"${{COMP_WORDS[COMP_CWORD-1]}}\"; \
                 got=$(printf '%s\\n' \"${{COMPREPLY[@]}}\" | LC_ALL=C sort | tr '\\n' ' ' | sed 's/ *$//; s/^ *//'); \
                 [[ \"$got\" == '{expected}' ]] || {{ echo \"{line}: $got\"; exit 1; }}\n"
            ));
        }
        calls.push_str(
            "COMP_WORDS=(ob help ''); COMP_CWORD=2; _ob ob '' help; \
             case \" ${COMPREPLY[*]} \" in *' exit-codes '*) ;; *) echo 'help lacks topics'; exit 1;; esac; \
             case \" ${COMPREPLY[*]} \" in *' -h '*|*' --help '*) echo 'help offers options'; exit 1;; esac\n",
        );
        s.file("words.bash", calls);
        let run = Command::new("bash")
            .current_dir(&s.0)
            .arg("words.bash")
            .output()
            .unwrap();
        assert!(run.status.success(), "{}", text(&run.stdout));
    }
    let zsh = script("zsh");
    assert!(zsh.contains("]:uri::file:_files'") && !zsh.contains("]:uri::uri:'"));
    assert!(
        !zsh.contains("_urls"),
        "zsh offers file:, ftp:// and gopher://"
    );
    assert!(
        zsh.contains("'--examples[Also check the examples")
            && !zsh.contains("'--examples=[Also check the examples")
            && !zsh.contains("::BOOL:(true false)")
    );
    assert!(zsh.contains("'*:obi -- The documents") && !zsh.contains("'*::obi"));
    let fish = script("fish");
    assert!(
        fish.lines()
            .filter(|line| line.contains("-l examples -d 'Check") || line.contains("-l force"))
            .all(|line| !line.contains(" -r")),
        "fish offers values after a flag"
    );
    // A real interactive zsh, pressing Tab.
    if cfg!(unix) && installed("zsh") && installed("python3") {
        fs::create_dir(s.0.join("functions")).unwrap();
        s.file("functions/_ob", &zsh);
        s.file("x.json", "{}");
        let lines = [
            "ob validate x.json --exa",
            "ob validate x.json -",
            "ob validate x.json --input @x",
            "ob invoke x.json op --context x",
            "ob invoke x.json op --input @x",
            "ob invoke x.json op --context ",
        ];
        let run = Command::new("python3")
            .arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/support/completion_terminal.py"
            ))
            .arg(s.0.join("functions"))
            .arg(&s.0)
            .args(lines)
            .output()
            .unwrap();
        assert!(run.status.success(), "{}", text(&run.stderr));
        let shown: Vec<String> = serde_json::from_slice(&run.stdout).unwrap();
        assert!(
            shown[0].contains("--examples ") && !shown[0].contains("true"),
            "{}",
            shown[0]
        );
        assert!(shown[1].contains("--kinds"), "{}", shown[1]);
        // A value given as @FILE completes file names after its @, and an
        // option whose value is always @FILE offers them with it (e2e4-ci).
        for shown in &shown[2..5] {
            assert!(shown.contains("@x.json"), "{shown}");
        }
        assert!(
            shown[5].contains("--context @") && shown[5].contains("x.json"),
            "{}",
            shown[5]
        );
    }
}

/// bash completes a file name as the word the user would have typed:
/// quoted for the shell, or for inside a quote the word opened, a leading
/// ~ left to expand, and a directory ending in /. bash 4 and later have
/// readline do it (compopt -o filenames); bash 3.2, macOS's /bin/bash, has
/// no compopt, so the script does (e2e8-ci F11). After an @ the script
/// quotes the name on every bash. Run on each bash installed.
#[test]
fn bash_completion_inserts_file_names_as_typed() {
    let s = Install::new();
    let mut shells = Vec::new();
    for path in [
        "/bin/bash",
        "/usr/bin/bash",
        "/usr/local/bin/bash",
        "/opt/homebrew/bin/bash",
    ] {
        if let Ok(real) = fs::canonicalize(path)
            && !shells.contains(&real)
        {
            shells.push(real);
        }
    }
    if shells.is_empty() {
        return;
    }
    s.file("ob.bash", text(&s.call(&["completion", "bash"], 0).stdout));
    let dir = s.0.join("odd");
    fs::create_dir_all(dir.join("a dir")).unwrap();
    for name in ["with space.obi.json", "it's.obi.json", "q\"d$x.json"] {
        fs::write(dir.join(name), "{}").unwrap();
    }
    // What _ob replies, sorted, for each line's last word.
    s.file(
        "replies.bash",
        r#"source ob.bash
cd odd
replies() {
    COMP_WORDS=("$@"); COMP_CWORD=$(($# - 1)); COMPREPLY=()
    _ob ob "${COMP_WORDS[COMP_CWORD]}" "${COMP_WORDS[COMP_CWORD-1]}" 2>/dev/null
    printf '%s\n' "${COMPREPLY[@]}" | LC_ALL=C sort
    echo --
}
replies ob show ''
replies ob invoke x.json op --context @
"#,
    );
    // Each name as a word of the shell, sorted.
    let names = [
        r"a\ dir/",
        r"it\'s.obi.json",
        r#"q\"d\$x.json"#,
        r"with\ space.obi.json",
    ];
    let home = format!("{}/with space.obi.json", dir.to_str().unwrap());
    let typed = [
        ("ob show wi", vec!["show", "with space.obi.json"]),
        ("ob show it", vec!["show", "it's.obi.json"]),
        ("ob show q", vec!["show", "q\"d$x.json"]),
        ("ob show a", vec!["show", "a dir/"]),
        ("ob show with\\ s", vec!["show", "with space.obi.json"]),
        ("ob show 'it", vec!["show", "it's.obi.json"]),
        ("ob show \"q", vec!["show", "q\"d$x.json"]),
        ("ob show 'a", vec!["show", "a dir/"]),
        // HOME is the folder: the ~ is left to expand.
        ("ob show ~/wi", vec!["show", &home]),
        (
            "ob invoke x.json op --context @wi",
            vec![
                "invoke",
                "x.json",
                "op",
                "--context",
                "@with space.obi.json",
            ],
        ),
        (
            "ob invoke x.json op --context @a",
            vec!["invoke", "x.json", "op", "--context", "@a dir/"],
        ),
        (
            "ob invoke x.json op --input @it",
            vec!["invoke", "x.json", "op", "--input", "@it's.obi.json"],
        ),
    ];
    for shell in &shells {
        let version = Command::new(shell)
            .args(["-c", "echo ${BASH_VERSINFO[0]}"])
            .output()
            .unwrap();
        let modern = text(&version.stdout).trim().parse::<u32>().unwrap() >= 4;
        let run = Command::new(shell)
            .current_dir(&s.0)
            .arg("replies.bash")
            .output()
            .unwrap();
        assert!(run.status.success(), "{}", text(&run.stderr));
        // bash 4 and later reply with the names as they are, for readline
        // to quote; bash 3 replies with the words themselves.
        let plain = if modern {
            "a dir\nit's.obi.json\nq\"d$x.json\nwith space.obi.json\n".to_owned()
        } else {
            names.map(|n| format!("{n}\n")).concat()
        };
        let at = names.map(|n| format!("@{n}\n")).concat();
        assert_eq!(
            text(&run.stdout),
            format!("{plain}--\n{at}--\n"),
            "{}",
            shell.display()
        );
        // A real interactive bash, pressing Tab, then Enter.
        if cfg!(unix) && installed("python3") {
            let run = Command::new("python3")
                .arg(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/tests/support/completion_bash.py"
                ))
                .arg(shell)
                .arg(s.0.join("ob.bash"))
                .arg(&dir)
                .args(typed.iter().map(|(line, _)| line))
                .output()
                .unwrap();
            assert!(run.status.success(), "{}", text(&run.stderr));
            let received: Vec<Option<Vec<String>>> = serde_json::from_slice(&run.stdout).unwrap();
            for ((line, expected), got) in typed.iter().zip(received) {
                assert_eq!(
                    got,
                    Some(expected.iter().map(|w| w.to_string()).collect()),
                    "{}: {line}",
                    shell.display()
                );
            }
        }
    }
}

#[test]
fn the_output_topic_names_where_the_report_schemas_are() {
    let s = Install::new();
    let page = text(&s.call(&["help", "output"], 0).stdout).to_owned();
    assert!(!page.contains("published with ob's source"), "{page}");
    // One folder for the one format version, one file per report, named
    // for its command, beside the definitions several reports share
    // (section 5).
    assert!(page.contains("under schemas/reports/1.\n"), "{page}");
    assert!(
        page.contains("ob invoke, ob source add and ob source pull"),
        "{page}"
    );
    assert!(
        page.contains("details and hints when present, even with -q for source commands"),
        "{page}"
    );
    let reports = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("schemas/reports");
    let folders: Vec<_> = fs::read_dir(&reports)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(folders, ["1"]);
    let mut files: Vec<_> = fs::read_dir(reports.join("1"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    files.sort();
    assert_eq!(
        files,
        [
            "bundle.json",
            "command-error.json",
            "common.json",
            "compat.json",
            "context-list.json",
            "delegate-list.json",
            "delegate.json",
            "fmt.json",
            "get.json",
            "invoke-note.json",
            "kind.json",
            "list.json",
            "merge.json",
            "source-add.json",
            "source-edit.json",
            "source-pull.json",
            "validate.json",
        ]
    );
}

/// delegate add's hint about how ob reaches a delegate uses the delegate
/// pages' words, never words they do not use, such as "without executing"
/// (choice 74).
#[test]
fn the_reach_hint_says_what_the_delegate_pages_say() {
    let s = Install::new();
    let page = |args: &[&str]| text(&s.call(args, 0).stdout).replace('\n', " ");
    let (group, add) = (
        page(&["help", "delegation"]),
        page(&["provider", "add", "--help"]),
    );
    assert!(
        add.contains("A URL fetches the document. Registration never calls a job."),
        "{add}"
    );
    assert!(
        group.contains("through bindings of a kind ob invokes built in"),
        "{group}"
    );
    assert!(REACH.starts_with("hint: registering invokes no job; "));
    assert!(REACH.contains(" through bindings of a kind it invokes built in"));
    assert!(!REACH.contains("execut") && !group.contains("without executing"));
}

/// The delegate pages say what delegate add refuses and warns of: a job
/// whose operation or listKinds has no binding ob would call it through,
/// as a call chooses one, which for invoke is every registration this ob
/// is given; a warning when describeKind has none (choice 74). The group's
/// sentence has one subject, ob provider add (e2e6-newcomer C15).
#[test]
fn the_delegate_page_says_what_delegate_add_refuses_and_warns_of() {
    let s = Install::new();
    let page = |args: &[&str]| {
        text(&s.call(args, 0).stdout)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    };
    let group = page(&["help", "delegation"]);
    for said in [
        "ob provider add refuses a registration ob could not call for a job: one where the \
         job's operation (pullSource, invokeBinding) or listKinds, which ob asks to choose a \
         provider, has no binding ob would call it through, as a call chooses one: none of a \
         kind ob invokes built in, two that nothing chooses between, or, for invokeBinding, \
         none that carries a stream of frames.",
        "No kind built into this ob carries one, so it registers no invoke provider yet. It \
         warns when describeKind has no such binding.",
    ] {
        assert!(group.contains(said), "{said}");
    }
    let add = page(&["provider", "add", "--help"]);
    for said in [
        "or when ob could not call the provider for the job: the job's operation, or \
         listKinds, has no binding ob would call it through,",
        "or ob could not call it for one (ERR_DELEGATE): the job's operation, or listKinds, \
         has no binding ob would call it through, which for invoke is every registration \
         this ob is given",
    ] {
        assert!(add.contains(said), "{said}");
    }
    assert!(!add.contains("--job invoke"), "{add}");
}

/// The delegate page names each job's operation keys, which are the keys
/// of the operations the job's slice holds (and both jobs' Kind Descriptor
/// keys), and the ob init and ob merge commands that copy them into a new
/// OBI; delegate add says a refusal names each missing key and each
/// difference (choice 73).
#[test]
fn the_delegate_page_names_each_jobs_keys_and_how_to_copy_them() {
    let s = Install::new();
    let page = text(&s.call(&["help", "delegation"], 0).stdout).to_owned();
    let table = page
        .split_once("Their keys:\n\n")
        .and_then(|(_, rest)| rest.split_once("\n\n"))
        .unwrap()
        .0;
    let mut job = "";
    let mut keys: std::collections::BTreeMap<&str, Vec<&str>> = Default::default();
    for line in table.lines() {
        let mut words = line.split_whitespace().rev();
        let key = words.next().unwrap();
        if let Some(name) = words.next() {
            job = name;
        }
        keys.entry(job).or_default().push(key);
    }
    let held = |contract: &str| -> Vec<String> {
        let doc: Value = serde_json::from_str(contract).unwrap();
        doc["operations"]
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect()
    };
    for (job, contract) in [
        ("pull", job_contract::pull()),
        ("invoke", job_contract::invoke()),
    ] {
        let mut named: Vec<&str> = keys[job].iter().chain(&keys["both"]).copied().collect();
        named.sort_unstable();
        assert_eq!(named, held(contract), "{job}");
    }
    for line in [
        "  ob init tool.obi.json\n",
        "  ob merge tool.obi.json \\\n      https://openbindings.com/interfaces/source-puller/0.1.json\n",
        "      --operation openbindings.kind-descriptor.listKinds \\\n      --operation openbindings.kind-descriptor.describeKind\n",
    ] {
        assert!(page.contains(line), "{line}");
    }
    let add = text(&s.call(&["provider", "add", "--help"], 0).stdout).replace('\n', " ");
    assert!(
        add.contains("A refusal names each missing key and each difference, in ob compat's words."),
        "{add}"
    );
}

/// The documents topic gives --dry-run and -F json to the commands that
/// change a document apart from ob init, which takes neither (R5, choice
/// 69; e2e6-ci C9).
#[test]
fn the_documents_topic_gives_dry_run_and_json_to_all_but_init() {
    let s = Install::new();
    let page = text(&s.call(&["help", "documents"], 0).stdout).replace('\n', " ");
    assert!(
        page.contains(
            "All but ob init take --dry-run and -F json: --dry-run prints the change instead of \
             writing it, a unified diff, or with -F json a report holding the RFC 6902 patch."
        ),
        "{page}"
    );
    for option in ["--dry-run", "-F"] {
        let mut args = vec!["init", "x.obi.json", option];
        if option == "-F" {
            args.push("json");
        }
        let refused = s.call(&args, 2);
        assert!(
            text(&refused.stderr)
                .starts_with(&format!("error: ob init takes no {option} option\n")),
            "{}",
            text(&refused.stderr)
        );
    }
}

#[test]
fn the_interfaces_topic_lists_every_code_ob_emits() {
    fn visit(dir: &std::path::Path, codes: &mut std::collections::BTreeSet<String>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.ends_with("contracts") {
                continue;
            } else if path.is_dir() {
                visit(&path, codes);
            } else if path.extension().is_some_and(|e| e == "rs") {
                let source = fs::read_to_string(&path).unwrap();
                for piece in source.split("\"ERR_").skip(1) {
                    let name: String = piece
                        .chars()
                        .take_while(|c| c.is_ascii_uppercase() || *c == '_')
                        .collect();
                    if piece[name.len()..].starts_with('"') {
                        codes.insert(format!("ERR_{name}"));
                    }
                }
            }
        }
    }
    let mut codes = std::collections::BTreeSet::new();
    for dir in ["src", "crates"] {
        visit(
            &PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(dir),
            &mut codes,
        );
    }
    assert!(codes.contains("ERR_DOCUMENT_UNREADABLE"), "{codes:?}");
    let s = Install::new();
    let page = text(&s.call(&["help", "interfaces"], 0).stdout).to_owned();
    let missing: Vec<_> = codes
        .iter()
        .filter(|c| !page.contains(c.as_str()))
        .collect();
    assert!(missing.is_empty(), "{missing:?}");
}

#[test]
fn the_root_summary_is_a_cut_of_the_root_page() {
    let s = Install::new();
    let short = text(&s.call(&["-h"], 0).stdout).to_owned();
    let full = text(&s.call(&["--help"], 0).stdout).to_owned();
    assert!(full.contains("Print help (see a summary with '-h')"));
    assert!(short.contains("Print help (see more with '--help')"));
    // The commands and topics stay; the examples and the later paragraph
    // print only with --help (e2e4-newcomer C-o, choice 42).
    for kept in [
        "Usage: ob <command>",
        "Documents:",
        "  init ",
        "Help topics:",
        "Run 'ob",
    ] {
        assert!(short.contains(kept), "{kept}: {short}");
    }
    for cut in ["Start here:", "Write and change a document in any editor"] {
        assert!(full.contains(cut) && !short.contains(cut), "{cut}");
    }
    let mut rest = full.lines();
    for line in short.lines().filter(|l| !l.contains("Print help")) {
        assert!(
            rest.any(|l| l == line),
            "{line} is not on the page in order"
        );
    }
}

#[test]
fn the_obi_topic_gives_the_route_to_publish_a_document() {
    let s = Install::new();
    let page = text(&s.call(&["help", "obi"], 0).stdout).replace('\n', " ");
    let page = page.split_whitespace().collect::<Vec<_>>().join(" ");
    // e2e4-provider F4: where a document is published, which every command
    // that reads a URL finds from the origin alone.
    assert!(
        page.contains("publish one serve it at /.well-known/openbindings"),
        "{page}"
    );
}

#[test]
fn provider_operations_and_consumer_uses_share_one_document() {
    let s = Install::new();
    let mut full: Value = serde_json::from_slice(&s.call(&["describe"], 0).stdout).unwrap();
    assert!(full["operations"]["openbindings.source-puller.pullSource"].is_object());
    assert_ne!(
        full["operations"]["openbindings.source-puller.pullSource"]["input"],
        full["operations"]["pullSource"]["input"]
    );
    for both in [false, true] {
        if both {
            full["dependencies"]["localList"] = json!({"operation":"listKinds"});
        }
        s.file("self.json", full.to_string());
        // The exported Usage bindings name ob. Resolve only the executable
        // under test, even when the caller has a different ob on PATH.
        let out = s
            .command(&["describe", "self.json"])
            .env(
                "PATH",
                std::path::Path::new(env!("CARGO_BIN_EXE_ob"))
                    .parent()
                    .unwrap(),
            )
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
        warnings::check(&out.stdout, &out.stderr);
        assert!(out.stderr.is_empty(), "{}", text(&out.stderr));
        let view: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(view["operations"].as_object().unwrap().len(), 22);
        assert!(view["operations"]["listKinds"].is_object());
        assert!(view["operations"]["pullSource"].is_object());
        assert!(
            view["operations"]
                .get("openbindings.source-puller.pullSource")
                .is_none()
        );
        for (key, old) in [
            ("addProvider", "addDelegate"),
            ("listProviders", "listDelegates"),
            ("removeProvider", "removeDelegate"),
        ] {
            assert_eq!(view["operations"][key]["aliases"], json!([old]));
        }
    }
}
