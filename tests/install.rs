// Installation commands through the release CLI's actual entry point, with a
// private store per test. External mutable state is never consulted.
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::PathBuf,
    process::{Command, Output, Stdio},
    sync::atomic::{AtomicUsize, Ordering},
    thread,
};

const INVOKE: &str = include_str!("../src/install/contracts/invoke.json");
const PULL: &str = include_str!("../src/install/contracts/pull.json");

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
        child.stdin.take().unwrap().write_all(input).unwrap();
        let output = child.wait_with_output().unwrap();
        assert_eq!(
            output.status.code(),
            Some(code),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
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
        let result = self.input(&["delegate", "add", "-", "--job", job], doc.as_bytes(), 0);
        String::from_utf8(result.stdout).unwrap().trim().to_owned()
    }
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
    let mut invoke: Value = serde_json::from_str(INVOKE).unwrap();
    let pull: Value = serde_json::from_str(PULL).unwrap();
    for field in ["operations", "schemas"] {
        invoke[field]
            .as_object_mut()
            .unwrap()
            .extend(pull[field].as_object().unwrap().clone());
    }
    invoke
}

#[test]
fn j28_advertise_register_inspect_and_resolve() {
    let s = Install::new();
    assert_eq!(
        s.call(&["delegate", "jobs"], 0).stdout,
        include_bytes!("fixtures/install/jobs.txt")
    );
    let jobs = s.json(&["delegate", "jobs"]);
    assert_eq!(jobs["formatVersion"], 1);
    for (i, (id, contract)) in [("pull", PULL), ("invoke", INVOKE)].iter().enumerate() {
        let job = &jobs["jobs"][i];
        assert_eq!(job["id"], *id);
        assert!(
            job["description"]
                .as_str()
                .unwrap()
                .contains("earlier registration")
        );
        assert_eq!(
            job["acceptedInterfaces"],
            json!([serde_json::from_str::<Value>(contract).unwrap()])
        );
        // Prose for a program: no columns, no hard wraps inside a part.
        let description = job["description"].as_str().unwrap();
        assert!(!description.contains("  "), "{description}");
        assert_eq!(
            description
                .lines()
                .skip(1)
                .map(|l| l.split(':').next().unwrap())
                .collect::<Vec<_>>(),
            ["eligible", "rank", "unreachable", "use"]
        );
        assert!(description.contains("checkSource is optional"));
        let obi = &job["acceptedInterfaces"][0];
        assert!(obi.get("bindings").is_none() && obi.get("dependencies").is_none());
        // A slice of published interfaces claims no version of its own.
        assert!(obi.get("version").is_none());
        assert!(
            obi["description"]
                .as_str()
                .unwrap()
                .contains("No interface publishes this slice")
        );
        assert!(
            openbindings::validate_document(obi.to_string().as_bytes())
                .unwrap()
                .conformant()
                .is_some()
        );
    }
    assert_eq!(
        s.json(&["delegate", "list"]),
        json!({"formatVersion":1,"delegates":[]})
    );
    let mut doc: Value = serde_json::from_str(INVOKE).unwrap();
    doc["name"] = "MCP Bridge".into();
    doc["version"] = "1.2.0".into();
    let mcp = s.add(&doc.to_string(), "invoke");
    assert_eq!(
        text(&s.call(&["delegate", "list"], 0).stdout),
        format!(
            "ID       INTERFACE          JOBS     PREFERENCES\n{mcp}   MCP Bridge 1.2.0   invoke   none\n"
        )
    );
    doc["name"] = "gRPC Bridge".into();
    doc["version"] = "0.4.0".into();
    let grpc = s.add(&doc.to_string(), "invoke");
    assert_ne!(mcp, grpc);
    let result = s.call(
        &[
            "delegate",
            "resolve",
            "--job",
            "invoke",
            "--kind",
            "example.grpc@1",
            "-F",
            "json",
        ],
        0,
    );
    // The shipping stand-in has no bootstrap invoker. A successful descriptor
    // response and the exact J28 table are exercised with the test-only host.
    assert_eq!(
        serde_json::from_slice::<Value>(&result.stdout).unwrap(),
        json!({"formatVersion":1,"job":"invoke","kind":"example.grpc@1","candidates":[
        {"provider":"built-in","preference":0,"supported":false},{"provider":mcp,"preference":0,"answered":false,"reason":"delegate-unavailable"},{"provider":grpc,"preference":0,"answered":false,"reason":"delegate-unavailable"}]})
    );
    let cause = "no binding of its openbindings.kind-descriptor.listKinds uses a kind this ob invokes built in";
    assert_eq!(
        text(&result.stderr),
        format!(
            "warning: delegate {mcp} could not be asked: {cause}\nwarning: delegate {grpc} could not be asked: {cause}\n"
        )
    );
    assert!(
        s.json(&["delegate", "list", "--job", "pull"])["delegates"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn j29_build_identity_is_stable_and_version_has_one_line() {
    let s = Install::new();
    let before = s.call(&["describe"], 0);
    assert_eq!(
        before.stderr,
        b"hint: ob kind list shows current support, delegates included\n"
    );
    let expected = include_str!("fixtures/install/describe.txt").replacen(
        "ob 0.3.0",
        concat!("ob ", env!("CARGO_PKG_VERSION")),
        1,
    );
    assert_eq!(
        format!("{}{}", text(&before.stdout), text(&before.stderr)),
        expected
    );
    let descriptor = s.json(&["describe"]);
    assert_eq!(descriptor["name"], "ob");
    assert_eq!(descriptor["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(
        descriptor["repository"],
        "https://github.com/openbindings/ob"
    );
    assert_eq!(
        descriptor["openbindings"],
        json!({"line":"0.2","release":"0.2.0","revision":"c1419c9"})
    );
    assert_eq!(
        descriptor["profiles"],
        json!([{"name":"OB-2020-12","version":"0.1"}])
    );
    // Each contract with its canonical URL, which addresses it; a name is a
    // label. The context document has no contract, so no URL; each version
    // is spelled as its authority spells it.
    let url =
        |dir: &str, file: &str| format!("https://openbindings.com/interfaces/{dir}/{file}.json");
    assert_eq!(
        descriptor["interfaces"],
        json!([
            {"name":"Operation Invoker","version":"0.1.0","url":url("operation-invoker","0.1")},
            {"name":"Binding Invoker","version":"0.1.0","url":url("binding-invoker","0.1")},
            {"name":"Source Puller","version":"0.1.0","url":url("source-puller","0.1")},
            {"name":"Kind Descriptor","version":"0.1.0","url":url("kind-descriptor","0.1")},
            {"name":"the context document","version":"0.1"},
            {"name":"Delegate Manager","version":"0.1.0","url":url("delegate-manager","0.1")},
            {"name":"Software Descriptor","version":"0.2.0","url":url("software-descriptor","0.2")}
        ])
    );
    assert_eq!(
        descriptor["kinds"],
        json!([{"kind":"example.openapi@1","supports":[openbindings_kind_description::CHECK_SOURCE,openbindings_source_pull::PULL_SOURCE,openbindings_invocation::INVOKE_BINDING],"provider":"built-in","preview":true}])
    );
    // The hint's command exists in this build and answers.
    let listed = s.call(&["kind", "list"], 0);
    assert!(text(&listed.stdout).starts_with("KIND "));
    // Even unreadable state cannot change a description of this build.
    fs::write(s.0.join("config"), b"not a directory").unwrap();
    assert_eq!(s.call(&["describe"], 0).stdout, before.stdout);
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
        INVOKE.replacen(
            '{',
            r#"{ "x-opaque": [1.2000000000000000000e+88, "\u0061",null, false],"#,
            1
        )
    );
    s.file("bridge", &original);
    let out = s.call(
        &[
            "delegate",
            "add",
            "bridge",
            "--job",
            "invoke",
            "--preference",
            "invoke=-0.000",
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
        "\n    \"interface\": { \"x-opaque\": [1.2000000000000000000e+88, \"\\u0061\",null, false],\n      \"openbindings\": \"0.2.0\",\n"
    ));
    assert!(report.contains("\n    },\n    \"jobs\": [\"invoke\"],\n"));
    assert!(report.contains("\"invoke\": -0.000"));
    let id = serde_json::from_str::<Value>(report).unwrap()["delegate"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    fs::remove_file(s.0.join("bridge")).unwrap();
    let show = s.call(&["delegate", "show", &id, "-F", "json"], 0);
    assert_eq!(show.stdout, out.stdout);
    assert!(
        text(&s.call(&["delegate", "show", &id], 0).stdout)
            .contains("openbindings.kind-descriptor.listKinds")
    );
    let record = fs::read(s.0.join("config/delegates").join(format!("{id}.obi"))).unwrap();
    assert!(record.ends_with(original.as_bytes()));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let metadata =
            fs::metadata(s.0.join("config/delegates").join(format!("{id}.obi"))).unwrap();
        assert_eq!(metadata.permissions().mode() & 0o077, 0);
    }
    s.call(
        &[
            "delegate",
            "set",
            &id,
            "--preference",
            "invoke=900719925474099312345.00000",
        ],
        0,
    );
    assert!(
        text(&s.call(&["delegate", "list", "-F", "json"], 0).stdout)
            .contains("\"invoke\": 900719925474099312345.00000")
    );
    s.call(&["delegate", "set", &id, "--unset", "preference.invoke"], 0);
    assert_eq!(
        s.json(&["delegate", "show", &id])["delegate"]["jobPreferences"],
        json!({})
    );
}

#[test]
fn admission_uses_keys_and_provider_aliases_and_both_schema_directions() {
    let s = Install::new();
    let mut doc: Value = serde_json::from_str(INVOKE).unwrap();
    let key = "openbindings.kind-descriptor.describeKind";
    let mut operation = doc["operations"]
        .as_object_mut()
        .unwrap()
        .remove(key)
        .unwrap();
    operation["aliases"] = json!([key]);
    doc["operations"]["describeOne"] = operation;
    let id = s.add(&doc.to_string(), "invoke");
    // Refuse a narrower input and a broader output while preserving the original record.
    for (slot, bad) in [
        ("input", json!({"type":"null"})),
        ("output", json!({"type":"string"})),
    ] {
        let mut changed = doc.clone();
        changed["operations"]["describeOne"][slot] = bad;
        let output = s.input(
            &[
                "delegate",
                "set",
                &id,
                "--obi",
                "-",
                "--preference",
                "invoke=3",
            ],
            changed.to_string().as_bytes(),
            3,
        );
        assert!(text(&output.stderr).contains(&format!("the {slot} of {key} is incompatible")));
        assert!(output.stdout.is_empty());
        let kept = &s.json(&["delegate", "show", &id])["delegate"];
        assert_eq!(kept["interface"], doc);
        assert_eq!(kept["jobPreferences"], json!({}));
    }
    doc["operations"]["describeOne"]["aliases"] = json!(["different"]);
    let no = s.input(
        &["delegate", "add", "-", "--job", "invoke"],
        doc.to_string().as_bytes(),
        3,
    );
    // No code outside R7's classes, and a hint that shows every difference.
    assert_eq!(
        text(&no.stderr),
        "error: cannot register for invoke: missing operation openbindings.kind-descriptor.describeKind\n\
         hint: compare the OBI with the job's accepted interface to see each difference:\n    \
         ob delegate jobs -F json | jq '.jobs[] | select(.id == \"invoke\") | .acceptedInterfaces[0]' > invoke-job.obi.json\n    \
         ob compat <delegate-obi> invoke-job.obi.json\n"
    );
    s.file("-bridge.json", doc.to_string());
    let named = s.call(
        &["delegate", "add", "--job", "invoke", "--", "-bridge.json"],
        3,
    );
    assert!(
        text(&named.stderr).ends_with("    ob compat ./-bridge.json invoke-job.obi.json\n"),
        "{}",
        text(&named.stderr)
    );
    let mut undecidable: Value = serde_json::from_str(INVOKE).unwrap();
    undecidable["operations"][key]["input"] =
        json!({"$ref":"https://schemas.example.invalid/missing"});
    let yes = s.input(
        &["delegate", "add", "-", "--job", "invoke"],
        undecidable.to_string().as_bytes(),
        0,
    );
    assert!(text(&yes.stderr).contains("could not establish compatibility"));
    assert!(!yes.stdout.is_empty());
}

#[test]
fn edits_apply_atomically_preserve_identity_and_remove_idempotently() {
    let s = Install::new();
    let doc = combined();
    let id = s.add(&doc.to_string(), "invoke");
    let updated = s.json(&[
        "delegate",
        "set",
        &id,
        "--add-job",
        "pull",
        "--preference",
        "pull=-1.5",
        "--preference",
        "invoke=0",
    ]);
    assert_eq!(
        updated["delegate"]["jobPreferences"],
        json!({"pull":-1.5,"invoke":0})
    );
    assert_eq!(
        s.json(&["delegate", "list", "--job", "pull"])["delegates"][0],
        updated["delegate"]
    );
    // Summaries go to standard error and say what changed (R5, R7).
    let same = s.call(&["delegate", "set", &id, "--add-job", "pull"], 0);
    assert!(same.stdout.is_empty());
    assert_eq!(text(&same.stderr), "no change\n");
    let set = s.call(&["delegate", "set", &id, "--preference", "invoke=10"], 0);
    assert!(set.stdout.is_empty());
    assert_eq!(
        text(&set.stderr),
        format!("updated registration {id}; set the invoke preference to 10\n")
    );
    let set = s.call(
        &[
            "delegate",
            "set",
            &id,
            "--preference",
            "invoke=0",
            "--unset",
            "preference.pull",
        ],
        0,
    );
    assert_eq!(
        text(&set.stderr),
        format!(
            "updated registration {id}; set the invoke preference to 0; removed the explicit pull preference\n"
        )
    );
    s.call(&["delegate", "set", &id, "--preference", "pull=-1.5"], 0);
    s.call(
        &[
            "delegate",
            "set",
            &id,
            "--remove-job",
            "pull",
            "--remove-job",
            "invoke",
        ],
        2,
    );
    assert_eq!(s.json(&["delegate", "show", &id]), updated);
    s.call(&["delegate", "set", &id, "--remove-job", "pull"], 0);
    s.call(&["delegate", "set", &id, "--add-job", "pull"], 0);
    assert_eq!(
        s.json(&["delegate", "show", &id])["delegate"]["jobPreferences"],
        json!({"invoke":0})
    );
    let change = s.input(
        &[
            "delegate",
            "set",
            &id,
            "--obi",
            "-",
            "--remove-job",
            "invoke",
            "-F",
            "json",
        ],
        PULL.as_bytes(),
        0,
    );
    assert!(
        text(&change.stderr).contains(&format!(
            "updated registration {id}; replaced its OBI with Source Puller with Kind Descriptor; removed job invoke\n"
        )),
        "{}",
        text(&change.stderr)
    );
    let changed = serde_json::from_slice::<Value>(&change.stdout).unwrap();
    assert_eq!(changed["delegate"]["id"], id);
    assert_eq!(changed["delegate"]["jobs"], json!(["pull"]));
    assert_eq!(
        changed["delegate"]["interface"],
        serde_json::from_str::<Value>(PULL).unwrap()
    );
    // delegate add prints the ID as its result, and its summary (S1, S7),
    // with -F json too; a warning follows the summary (S2).
    let added = s.input(
        &["delegate", "add", "-", "--job", "pull"],
        PULL.as_bytes(),
        0,
    );
    let other = text(&added.stdout).trim().to_owned();
    assert!(
        text(&added.stderr).starts_with(&format!(
            "added registration {other} (Source Puller with Kind Descriptor)\n\
             warning: ob cannot ask this delegate"
        )),
        "{}",
        text(&added.stderr)
    );
    let added = s.input(
        &["delegate", "add", "-", "--job", "invoke", "-F", "json"],
        INVOKE.as_bytes(),
        0,
    );
    let third = serde_json::from_slice::<Value>(&added.stdout).unwrap()["delegate"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        text(&added.stderr).starts_with(&format!(
            "added registration {third} (Binding Invoker with Kind Descriptor)\n\
             warning: ob cannot ask this delegate"
        )),
        "{}",
        text(&added.stderr)
    );
    for added in [other, third] {
        s.call(&["delegate", "remove", &added], 0);
    }
    let removed = s.call(&["delegate", "remove", &id], 0);
    assert!(removed.stdout.is_empty());
    assert_eq!(
        text(&removed.stderr),
        format!("removed registration {id} (Source Puller with Kind Descriptor)\n")
    );
    assert_eq!(
        text(&s.call(&["delegate", "remove", &id], 0).stderr),
        "already absent\n"
    );
    assert!(
        s.json(&["delegate", "list"])["delegates"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    s.call(&["delegate", "set", &id, "--preference", "pull=9"], 2);
    s.call(&["delegate", "show", &id], 2);
    assert_ne!(s.add(PULL, "pull"), id);
}

#[test]
fn a_left_out_or_mistyped_job_gets_a_suggestion() {
    let s = Install::new();
    for (args, expected) in [
        (
            vec!["delegate", "resolve", "invoke", "example.openapi@1"],
            "error: ob delegate resolve takes no further argument \"invoke\"\n\
             hint: did you mean --job invoke?\n",
        ),
        (
            vec!["delegate", "resolve", "--job", "invok", "--kind", "k"],
            "error: --job takes pull or invoke, not \"invok\"\n\
             hint: did you mean --job invoke?\n",
        ),
        (
            vec!["delegate", "list", "-F", "jsn"],
            "error: -F takes text or json, not \"jsn\"\nhint: did you mean -F json?\n",
        ),
        // Nothing close: the syntax hint, as before.
        (
            vec!["delegate", "list", "-F", "yaml"],
            "error: -F takes text or json, not \"yaml\"\n\
             hint: ob delegate list --help shows the syntax\n",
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
        &["delegate", "add", "-", "--job", "invoke"],
        empty.as_bytes(),
        3,
    );
    assert!(
        text(&refused.stderr).starts_with(
            "error: cannot register for invoke: missing operations \
             openbindings.binding-invoker.invokeBinding, \
             openbindings.binding-invoker.preflightBinding, \
             openbindings.kind-descriptor.describeKind and \
             openbindings.kind-descriptor.listKinds\n\
             hint: compare the OBI"
        ),
        "{}",
        text(&refused.stderr)
    );
}

#[test]
fn bad_arguments_and_refusals_leave_no_partial_enrollment() {
    let s = Install::new();
    s.file("bridge", INVOKE);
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
        let mut args = vec!["delegate", "add", "bridge"];
        args.extend(flags);
        assert!(s.call(&args, 2).stdout.is_empty());
    }
    // No registration exists yet: the message names the option instead.
    assert_eq!(
        text(
            &s.call(
                &[
                    "delegate",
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
         hint: ob delegate add --help shows the syntax\n"
    );
    s.call(&["delegate", "add", "missing", "--job", "pull"], 2);
    s.call(
        &[
            "delegate", "add", "bridge", "--job", "invoke", "--job", "pull",
        ],
        3,
    );
    for (bad, code) in [
        (b"not JSON".as_slice(), "ERR_DOCUMENT_NON_CONFORMANT"),
        (br#"{"openbindings":"0.3.0"}"#, "ERR_UNSUPPORTED_VERSION"),
    ] {
        assert!(
            text(
                &s.input(&["delegate", "add", "-", "--job", "invoke"], bad, 3)
                    .stderr
            )
            .contains(code)
        );
    }
    assert_eq!(s.json(&["delegate", "list"])["delegates"], json!([]));
    let id = s.add(INVOKE, "invoke");
    let before = s.json(&["delegate", "show", &id]);
    for flags in [
        vec!["--add-job", "pull", "--remove-job", "pull"],
        vec!["--unset", "bad"],
        vec!["--unset", "preference.pull"],
        vec!["--unset", "preference.invoke", "--preference", "invoke=1"],
        vec!["--remove-job", "invoke"],
    ] {
        let mut args = vec!["delegate", "set", &id];
        args.extend(flags);
        s.call(&args, 2);
    }
    assert_eq!(s.json(&["delegate", "show", &id]), before);
    s.call(&["delegate", "remove", "../../other"], 0);
    assert_eq!(s.json(&["delegate", "show", &id]), before);
}

#[test]
fn concurrent_registrations_and_independent_preferences_are_not_lost() {
    let s = Install::new();
    s.file("bridge", combined().to_string());
    let ids: Vec<_> = thread::scope(|scope| {
        let handles: Vec<_> = (0..4)
            .map(|_| {
                scope.spawn(|| {
                    s.call(
                        &[
                            "delegate", "add", "bridge", "--job", "pull", "--job", "invoke",
                        ],
                        0,
                    )
                })
            })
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
        s.json(&["delegate", "list"])["delegates"]
            .as_array()
            .unwrap()
            .len(),
        4
    );
    let id = &ids[0];
    thread::scope(|scope| {
        for pref in ["pull=-13.5", "invoke=0"] {
            let s = &s;
            scope.spawn(move || s.call(&["delegate", "set", id, "--preference", pref], 0));
        }
    });
    assert_eq!(
        s.json(&["delegate", "show", id])["delegate"]["jobPreferences"],
        json!({"pull":-13.5,"invoke":0})
    );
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
        vec!["describe"],
        vec!["delegate"],
        vec!["delegate", "jobs"],
        vec!["delegate", "add"],
        vec!["delegate", "set"],
        vec!["delegate", "list"],
        vec!["delegate", "show"],
        vec!["delegate", "remove"],
        vec!["delegate", "resolve"],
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
        if shell == "bash" && Command::new("bash").arg("--version").output().is_ok() {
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
            calls.push_str("COMP_WORDS=(ob delegate add --job in); COMP_CWORD=4; _ob ob in --job; [[ \"${COMPREPLY[*]}\" == invoke ]] || exit 1\n");
            calls.push_str("COMP_WORDS=(ob help ex); COMP_CWORD=2; _ob ob ex help; [[ \"${COMPREPLY[*]}\" == exit-codes ]] || exit 1\n");
            calls.push_str("COMP_WORDS=(ob completion p); COMP_CWORD=2; _ob ob p completion; [[ \"${COMPREPLY[*]}\" == powershell ]] || exit 1\n");
            // A value that is no path offers no file names; a document's does.
            for (words, word, previous) in [
                ("ob delegate add --preference ''", "''", "--preference"),
                ("ob source add x.json k --kind ''", "''", "--kind"),
                ("ob validate x.json --input ''", "''", "--input"),
            ] {
                calls.push_str(&format!("COMP_WORDS=({words}); COMP_CWORD=$((${{#COMP_WORDS[@]}} - 1)); _ob ob {word} {previous}; [[ -z \"${{COMPREPLY[*]}}\" ]] || {{ echo '{previous} offers files'; exit 1; }}\n"));
            }
            calls.push_str("COMP_WORDS=(ob delegate set d_1 --obi ob.ba); COMP_CWORD=5; _ob ob ob.ba --obi; [[ \"${COMPREPLY[*]}\" == ob.bash ]] || exit 1\n");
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
                model["ob delegate resolve"]["choices"]["--job"],
                json!(["pull", "invoke"])
            );
            assert_eq!(
                model["ob completion"]["values"],
                json!(["bash", "zsh", "fish", "powershell"])
            );
            assert_eq!(model["ob completion"]["commands"], json!([]));
        }
        if shell == "powershell" && Command::new("pwsh").arg("--version").output().is_ok() {
            s.file("ob.ps1", script);
            s.file(
                "check.ps1",
                r#"
$ErrorActionPreference = 'Stop'
. ./ob.ps1
foreach ($case in @(
    @{ line = 'ob help ex'; expected = 'exit-codes' },
    @{ line = 'ob delegate add bridge --jo'; expected = '--job' },
    @{ line = 'ob delegate add bridge --job in'; expected = 'invoke' },
    @{ line = 'ob describe --format=j'; expected = '--format=json' }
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
                .env("PATH", std::env::join_paths(directories).unwrap())
                .args(["-NoProfile", "-File", "check.ps1"])
                .output()
                .unwrap();
            assert!(run.status.success(), "{}", text(&run.stderr));
        }
        if shell == "zsh" && Command::new("zsh").arg("--version").output().is_ok() {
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
        if shell == "fish" && Command::new("fish").arg("--version").output().is_ok() {
            s.file("ob.fish", script);
            let output = Command::new("fish")
                .args([
                    "--no-config",
                    "-c",
                    "source ob.fish; complete -C 'ob delegate add --job in'",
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
        &["delegate", "add", "-", "--job", "pull"],
        too_deep.as_bytes(),
        3,
    );
    assert!(out.stdout.is_empty());
    let err = text(&out.stderr);
    assert!(
        err.contains("OBI-01") && err.contains("ERR_DOCUMENT_UNDETERMINED"),
        "{err}"
    );
    assert_eq!(s.json(&["delegate", "list"])["delegates"], json!([]));
}

#[test]
fn exact_preferences_sort_and_unknown_support_stays_distinct() {
    let s = Install::new();
    let mut ids = Vec::new();
    for pref in [
        "9007199254740992",
        "9007199254740993",
        "1e9999",
        "-1e-9999",
        "-0.00",
    ] {
        let flag = format!("invoke={pref}");
        let out = s.input(
            &[
                "delegate",
                "add",
                "-",
                "--job",
                "invoke",
                "--preference",
                &flag,
            ],
            INVOKE.as_bytes(),
            0,
        );
        ids.push(text(&out.stdout).trim().to_owned());
    }
    // Parse as exact JSON: this report includes a finite number outside binary64.
    let out = s.call(
        &[
            "delegate", "resolve", "--job", "invoke", "--kind", "?", "-F", "json",
        ],
        0,
    );
    let value = openbindings::JsonValue::parse(out.stdout).unwrap();
    let order: Vec<_> = value
        .get("candidates")
        .unwrap()
        .elements()
        .unwrap()
        .map(|c| {
            (
                c.get("provider").unwrap().as_str().unwrap(),
                c.get("preference").unwrap().text(),
            )
        })
        .collect();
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
    assert!(value.get("provider").is_none() && value.get("reason").is_none());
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
        body: &'static str,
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
    for (path, request, status, code) in [
        ("/grpc-bridge.obi.json", "/grpc-bridge.obi.json", 200, 0),
        ("", "/.well-known/openbindings", 200, 0),
        ("", "/.well-known/openbindings", 404, 1),
        ("/", "/.well-known/openbindings", 401, 2),
        ("/?v=2#section", "/?v=2", 200, 0),
        ("/missing", "/missing", 404, 2),
        ("/gated", "/gated", 403, 2),
    ] {
        let (origin, server) = serve(status, INVOKE, request);
        let result = s.call(
            &[
                "delegate",
                "add",
                &format!("{origin}{path}"),
                "--job",
                "invoke",
            ],
            code,
        );
        server.join().unwrap();
        if code == 0 {
            let id = text(&result.stdout).trim();
            assert_eq!(
                s.json(&["delegate", "show", id])["delegate"]["interface"],
                serde_json::from_str::<Value>(INVOKE).unwrap()
            );
        }
    }
    // The signed URL is sent as supplied, but is never echoed in an error or hint.
    for body in [
        r#"{"openbindings":"9.0.0"}"#,
        r#"{"openbindings":"0.2.0","operations":null}"#,
    ] {
        let path = "/doc?sig=DO_NOT_ECHO";
        let (origin, server) = serve(200, body, path);
        let error = s.call(
            &[
                "delegate",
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
fn published_schemas_accept_the_actual_five_reports() {
    use openbindings::{ExternalSchema, ExternalSchemas, JsonValue, ValueOutcome};
    use openbindings_json_schema_evaluator::DefaultEvaluator;
    let s = Install::new();
    let id = s.add(INVOKE, "invoke");
    let cases: [(&str, &str, Vec<&str>); 5] = [
        (
            "describe",
            include_str!("../schemas/reports/1/describe.schema.json"),
            vec!["describe"],
        ),
        (
            "delegate",
            include_str!("../schemas/reports/1/delegate.schema.json"),
            vec!["delegate", "show", &id],
        ),
        (
            "delegate-list",
            include_str!("../schemas/reports/1/delegate-list.schema.json"),
            vec!["delegate", "list"],
        ),
        (
            "delegate-jobs",
            include_str!("../schemas/reports/1/delegate-jobs.schema.json"),
            vec!["delegate", "jobs"],
        ),
        (
            "delegate-resolve",
            include_str!("../schemas/reports/1/delegate-resolve.schema.json"),
            vec!["delegate", "resolve", "--job", "invoke", "--kind", "?"],
        ),
    ];
    let uri = |name: &str| format!("https://example.test/reports/1/{name}.schema.json");
    let resources = ExternalSchemas::new(cases.iter().map(|(name, data, _)| ExternalSchema {
        uri: uri(name),
        document: JsonValue::parse(data).unwrap(),
    }))
    .unwrap();
    for (name, _, mut args) in cases {
        args.extend(["-F", "json"]);
        let json = JsonValue::parse(s.call(&args, 0).stdout).unwrap();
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
fn invalid_replacement_options_are_rejected_before_document_acquisition() {
    let s = Install::new();
    let id = s.add(INVOKE, "invoke");
    for (flag, value, expected) in [
        ("--preference", "invoke=NaN", "finite number for invoke"),
        ("--remove-job", "invoke", "would leave"),
        (
            "--unset",
            "preference.pull",
            "--unset is for job pull, which",
        ),
    ] {
        let result = s.call(
            &["delegate", "set", &id, flag, value, "--obi", "missing"],
            2,
        );
        assert!(
            text(&result.stderr).contains(expected),
            "{}",
            text(&result.stderr)
        );
        assert!(!text(&result.stderr).contains("cannot read missing"));
    }
}

#[test]
fn document_url_credentials_are_refused_without_disclosure() {
    let s = Install::new();
    for (url, expected) in [
        (
            "http://user:DO_NOT_ECHO@localhost",
            "error: cannot fetch http://localhost: ob fetches only http and https URLs without credentials\n",
        ),
        (
            "ftp://user:DO_NOT_ECHO@localhost/doc",
            "error: ftp://localhost/doc is not an http or https URL\n\
             hint: ob delegate add --help shows the syntax\n",
        ),
    ] {
        let refused = s.call(&["delegate", "add", url, "--job", "invoke"], 2);
        assert!(refused.stdout.is_empty());
        assert_eq!(text(&refused.stderr), expected);
    }
    assert_eq!(s.json(&["delegate", "list"])["delegates"], json!([]));
}

#[test]
fn one_damaged_record_is_skipped_with_a_warning_and_its_id_never_reused() {
    let s = Install::new();
    let first = s.add(INVOKE, "invoke");
    let second = s.add(INVOKE, "invoke");
    let dir = s.0.join("config/delegates");
    let damaged = dir.join(format!("{second}.obi"));
    fs::write(&damaged, b"PRIVATE_CORRUPT_CONTENT").unwrap();
    fs::write(dir.join("stray.obi"), b"{}").unwrap();
    let skipped = format!(
        "warning: skipped registration {second}: {} is not a valid registration record; ob delegate remove {second} removes it\n",
        damaged.display()
    );
    let stray = format!(
        "warning: ignored {}: its name is not a registration ID, so ob did not write it\n",
        dir.join("stray.obi").display()
    );
    // Every listing and every assembly of the installed kinds goes on.
    for args in [
        vec!["delegate", "list", "-F", "json"],
        vec!["delegate", "resolve", "--job", "invoke", "--kind", "x@1"],
        vec!["kind", "list"],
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
        s.json(&["delegate", "list"])["delegates"][0]["id"],
        first.as_str()
    );
    // It might have supported the kind, so nothing supports it is no verdict.
    s.call(&["kind", "describe", "x@1"], 4);
    let show = s.call(&["delegate", "show", &second], 2);
    assert_eq!(
        text(&show.stderr),
        format!(
            "error: cannot read registration {second}: {} is not a valid registration record\nhint: ob delegate remove {second} removes it\n",
            damaged.display()
        )
    );
    s.call(&["delegate", "remove", &first], 0);
    fs::remove_file(dir.join("sequence")).unwrap();
    let add = s.input(
        &["delegate", "add", "-", "--job", "invoke"],
        INVOKE.as_bytes(),
        2,
    );
    assert!(text(&add.stderr).contains("registration sequence is missing"));
    assert!(!dir.join(format!("{first}.obi")).exists());
    s.call(&["delegate", "remove", &second], 0);
    assert!(
        s.call(&["delegate", "list"], 0)
            .stderr
            .starts_with(stray.as_bytes())
    );
}

/// A delegate OBI whose operations are bound through the built-in OpenAPI
/// kind, whose calls do not execute, except invokeBinding's frames, which
/// go through `frames`, a kind ob cannot judge.
fn reachable() -> Value {
    let mut doc = bound_through_openapi(INVOKE);
    doc["sources"]["frames"] = json!({"kind": "example.frames@1"});
    doc["bindings"]["openbindings.binding-invoker.invokeBinding"]["source"] = "frames".into();
    doc
}
/// A delegate OBI with every operation bound through the built-in OpenAPI
/// kind, which carries one value each way per call.
fn bound_through_openapi(contract: &str) -> Value {
    let mut doc: Value = serde_json::from_str(contract).unwrap();
    doc["sources"] = json!({"api": {"kind": "example.openapi@1", "data": {"origin": "https://tools.example.com"}}});
    let mut bindings = serde_json::Map::new();
    for op in doc["operations"].as_object().unwrap().keys() {
        bindings.insert(
            op.clone(),
            json!({"operation": op, "source": "api", "data": {"target": "#/paths/~1kinds/get"}}),
        );
    }
    doc["bindings"] = bindings.into();
    doc
}

#[test]
fn invoke_registration_needs_a_binding_that_can_carry_frames() {
    let s = Install::new();
    let refusal = "error: cannot register for invoke: openbindings.binding-invoker.invokeBinding \
         exchanges a stream of frames, but its binding openbindings.binding-invoker.invokeBinding \
         uses example.openapi@1, which carries one value each way per call\n";
    // Refused before anything is written, with no correspondence hint.
    let one_value = bound_through_openapi(INVOKE).to_string();
    let refused = s.input(
        &["delegate", "add", "-", "--job", "invoke"],
        one_value.as_bytes(),
        3,
    );
    assert_eq!(text(&refused.stderr), refusal);
    assert!(refused.stdout.is_empty());
    assert_eq!(
        s.json(&["delegate", "list"]),
        json!({"formatVersion":1,"delegates":[]})
    );
    // An alias names the operation by its key, then the accepted key.
    let mut aliased = bound_through_openapi(INVOKE);
    let ops = aliased["operations"].as_object_mut().unwrap();
    let mut op = ops
        .remove("openbindings.binding-invoker.invokeBinding")
        .unwrap();
    op["aliases"] = json!(["openbindings.binding-invoker.invokeBinding"]);
    ops.insert("invoke".into(), op);
    aliased["bindings"]["openbindings.binding-invoker.invokeBinding"]["operation"] =
        "invoke".into();
    aliased["bindings"]["second"] =
        json!({"operation": "invoke", "source": "api", "data": {"target": "#/paths/~1b/post"}});
    let refused = s.input(
        &["delegate", "add", "-", "--job", "invoke"],
        aliased.to_string().as_bytes(),
        3,
    );
    assert_eq!(
        text(&refused.stderr),
        "error: cannot register for invoke: invoke (openbindings.binding-invoker.invokeBinding) \
         exchanges a stream of frames, but its bindings openbindings.binding-invoker.invokeBinding \
         and second use example.openapi@1, which carries one value each way per call\n"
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
        &["delegate", "add", "-", "--job", "pull"],
        combined_doc.to_string().as_bytes(),
        0,
    );
    let id = text(&puller.stdout).trim().to_owned();
    // Gaining invoke, or a replacement OBI, gets the same check.
    let gained = s.call(&["delegate", "set", &id, "--add-job", "invoke"], 3);
    assert_eq!(text(&gained.stderr), refusal);
    let fine = s.input(
        &["delegate", "add", "-", "--job", "invoke"],
        reachable().to_string().as_bytes(),
        0,
    );
    let invoker = text(&fine.stdout).trim().to_owned();
    let replaced = s.input(
        &["delegate", "set", &invoker, "--obi", "-"],
        one_value.as_bytes(),
        3,
    );
    assert_eq!(text(&replaced.stderr), refusal);
    let kept = s.json(&["delegate", "show", &invoker]);
    assert_eq!(kept["delegate"]["jobs"], json!(["invoke"]));
    assert_eq!(
        kept["delegate"]["interface"]["sources"]["frames"]["kind"],
        "example.frames@1"
    );
    assert_eq!(
        s.json(&["delegate", "show", &id])["delegate"]["jobs"],
        json!(["pull"])
    );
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
    let mut doc: Value = serde_json::from_str(INVOKE).unwrap();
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
    let mut doc: Value = serde_json::from_str(PULL).unwrap();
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
/// Bind each operation through the built-in OpenAPI kind to `POST /<path>`
/// at `origin`; listKinds takes no body.
fn bound(doc: &mut Value, origin: &str, operations: &[(&str, &str)]) {
    let any =
        json!({"200": {"description": "ok", "content": {"application/json": {"schema": {}}}}});
    let mut paths = serde_json::Map::new();
    let mut bindings = serde_json::Map::new();
    for (op, path) in operations {
        let mut post = json!({"responses": any});
        if *path != "listKinds" {
            post["requestBody"] = json!({"content": {"application/json": {"schema": {}}}});
        }
        paths.insert(format!("/{path}"), json!({ "post": post }));
        bindings.insert(
            format!("{path}.http"),
            json!({"operation": op, "source": "http", "data": {"target": format!("#/paths/~1{path}/post")}}),
        );
    }
    doc["sources"] = json!({"http": {"kind": "example.openapi@1", "data": {"artifact": {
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
        r#"{"openbindings":"0.2.0","operations":{"echo":{}},"sources":{"e":{"kind":"mini.echo@1"}},"bindings":{"echo.e":{"operation":"echo","source":"e"}}}"#,
    );
    let out = s.call(&["invoke", "echo.obi.json", "echo"], 3);
    assert_eq!(
        text(&out.stderr),
        "using binding echo.e\n\
         error: binding invokeBinding.http of delegate d_0001 (Mini Invoker) refused the call: \
         The operation takes one input value, and a second one arrived. (ERR_REFUSED)\n"
    );
    // The delegate was asked about the kind, and never called.
    assert_eq!(*paths.lock().unwrap(), ["/listKinds", "/describeKind"]);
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
    let describe = s.call(&["kind", "describe", "mini.echo@1"], 4);
    let stderr = text(&describe.stderr);
    let cause = "error: could not describe mini.echo@1 through delegate d_0001: \
         its openbindings.kind-descriptor.describeKind call failed: ";
    assert!(stderr.starts_with(cause), "{stderr}");
    assert!(
        stderr.ends_with(
            " answered HTTP 500, which the operation does not declare: not implemented. \
             (example.openapi.status)\nhint: ob delegate show d_0001\n"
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
fn a_check_or_pull_a_delegate_fails_names_the_cause_and_the_registration() {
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
    // after ob's sentence, with the registration to look at: as for a kind
    // the delegate could not describe.
    let relayed = |stderr: &str, sentence: &str, op: &str| {
        let head = format!("error: {sentence} through delegate d_0001: its {op} call failed: ");
        assert!(stderr.starts_with(&head), "{stderr}");
        assert!(
            stderr.ends_with(
                " answered HTTP 500, which the operation does not declare: not implemented. \
                 (example.openapi.status)\nhint: ob delegate show d_0001\n"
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
}
const MINI_TEXT: &str = r#"[{"kind":"mini.text@1","supports":["openbindings.kind-descriptor.checkSource","openbindings.source-puller.pullSource"]}]"#;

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
        r##"{"openbindings":"0.2.0","operations":{"get":{}},"sources":{"api":{"kind":"example.openapi@1","data":{"origin":"http://127.0.0.1:9/openapi.json"}}},"bindings":{"get.api":{"operation":"get","source":"api","data":{"target":"#/paths/~1get/get"}}}}"##,
    );
    let run = |args: &[&str]| {
        s.command(args).output().unwrap();
    };
    // Built-in support serves example.openapi@1 for invoke and wins at the
    // delegate's preference, 0, whatever the delegate would answer.
    for args in [
        &["validate", "--kinds", "api.obi.json"][..],
        &["kind", "describe", "example.openapi@1"],
        &["source", "list", "api.obi.json"],
        &["invoke", "api.obi.json"],
        &["invoke", "api.obi.json", "get"],
    ] {
        run(args);
        assert!(paths.lock().unwrap().is_empty(), "{args:?}");
    }
    // A kind built-in support does not cover, or a preference above it,
    // can change the provider, so the delegate is asked.
    run(&["kind", "describe", "mini.echo@1"]);
    assert_eq!(
        paths.lock().unwrap().drain(..).next().unwrap(),
        "/listKinds"
    );
    s.call(
        &["delegate", "set", "d_0001", "--preference", "invoke=1"],
        0,
    );
    run(&["validate", "--kinds", "api.obi.json"]);
    assert_eq!(*paths.lock().unwrap(), ["/listKinds"]);
}
/// A store holding one invoke registration of `doc`, written as an earlier
/// ob wrote it, so the test needs no admission.
fn seeded(doc: &Value) -> Install {
    seeded_for("invoke", doc)
}
/// A store holding `doc` as registration d_0001, for `job`.
fn seeded_for(job: &str, doc: &Value) -> Install {
    let s = Install::new();
    let dir = s.0.join("config/delegates");
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("d_0001.obi"),
        format!("{{\"jobs\":[\"{job}\"],\"preferences\":{{}}}}\n{doc}"),
    )
    .unwrap();
    fs::write(dir.join("sequence"), "1").unwrap();
    s
}

#[test]
fn registration_says_when_ob_could_never_ask_the_delegate() {
    let s = Install::new();
    let unbound = s.input(
        &["delegate", "add", "-", "--job", "invoke"],
        INVOKE.as_bytes(),
        0,
    );
    assert_eq!(
        text(&unbound.stderr),
        "added registration d_0001 (Binding Invoker with Kind Descriptor)\n\
         warning: ob cannot ask this delegate which kinds it supports: no binding of its openbindings.kind-descriptor.listKinds uses a kind this ob invokes built in\n\
         warning: ob cannot ask this delegate to describe a kind: no binding of its openbindings.kind-descriptor.describeKind uses a kind this ob invokes built in\n\
         hint: ob reaches a delegate only through a kind it invokes built in without executing anything; ob describe lists the built-in kinds\n"
    );
    let id = text(&unbound.stdout).trim().to_owned();
    let replaced = s.input(
        &["delegate", "set", &id, "--obi", "-"],
        reachable().to_string().as_bytes(),
        0,
    );
    assert!(
        !text(&replaced.stderr).contains("warning:"),
        "{}",
        text(&replaced.stderr)
    );
    let fine = s.input(
        &["delegate", "add", "-", "--job", "invoke"],
        reachable().to_string().as_bytes(),
        0,
    );
    assert!(
        !text(&fine.stderr).contains("warning:"),
        "{}",
        text(&fine.stderr)
    );
    // Only --obi changes what can be reached; other edits do not recheck it.
    let back = s.input(
        &["delegate", "set", &id, "--obi", "-"],
        INVOKE.as_bytes(),
        0,
    );
    assert!(text(&back.stderr).contains("ob cannot ask this delegate"));
    let preference = s.call(&["delegate", "set", &id, "--preference", "invoke=1"], 0);
    assert!(!text(&preference.stderr).contains("warning:"));
}

#[test]
fn a_command_asks_only_the_delegates_registered_for_its_job() {
    let s = Install::new();
    let puller = s.add(PULL, "pull");
    let invoker = s.add(INVOKE, "invoke");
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
    assert_eq!(asked(&["kind", "list"]), (true, true));
    assert_eq!(asked(&["source", "list", "doc.obi.json"]), (true, true));
}

#[test]
fn a_delegates_own_text_cannot_reorder_a_table_row() {
    let s = Install::new();
    let mut doc: Value = serde_json::from_str(INVOKE).unwrap();
    doc["name"] = "Bridge\u{202e}exe.\u{2066}x".into();
    doc["version"] = "1\u{200f}".into();
    let id = s.add(&doc.to_string(), "invoke");
    let shown = "Bridge\\u202eexe.\\u2066x";
    for (args, expected) in [
        (vec!["delegate", "list"], format!("{shown} 1\\u200f")),
        (
            vec!["delegate", "show", &id],
            format!("{id} ({shown} 1\\u200f)"),
        ),
        (
            vec!["delegate", "resolve", "--job", "invoke", "--kind", "k"],
            format!("{id} ({shown})"),
        ),
    ] {
        let out = text(&s.call(&args, 0).stdout).to_owned();
        assert!(out.contains(&expected), "{args:?}: {out}");
        assert!(!out.contains(['\u{202e}', '\u{2066}', '\u{200f}']), "{out}");
    }
}

#[cfg(not(windows))]
#[test]
fn all_per_user_state_shares_one_base_directory() {
    let s = Install::new();
    let run = |env: &[(&str, &std::path::Path)], code| {
        let mut cmd = s.command(&["delegate", "add", "-", "--job", "invoke"]);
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
        child
            .stdin
            .take()
            .unwrap()
            .write_all(INVOKE.as_bytes())
            .unwrap();
        let out = child.wait_with_output().unwrap();
        assert_eq!(out.status.code(), Some(code), "{}", text(&out.stderr));
        out
    };
    // ~/.config/ob on every platform but Windows, macOS included, where
    // stored context already lives; a relative XDG_CONFIG_HOME is ignored.
    run(&[], 0);
    run(&[("XDG_CONFIG_HOME", std::path::Path::new("relative"))], 0);
    let base = s.0.join("home/.config/ob/delegates");
    assert!(base.join("d_0001.obi").is_file() && base.join("d_0002.obi").is_file());
    // One name for every store's lock: contexts/.lock and delegates/.lock.
    assert!(base.join(".lock").is_file() && !base.join("lock").exists());
    let xdg = s.0.join("xdg");
    run(&[("XDG_CONFIG_HOME", &xdg)], 0);
    assert!(xdg.join("ob/delegates/d_0001.obi").is_file());
    // An empty OB_CONFIG_DIR is a mistake, never a fallback to the user's store.
    let empty = run(&[("OB_CONFIG_DIR", std::path::Path::new(""))], 2);
    assert_eq!(text(&empty.stderr), "error: OB_CONFIG_DIR is empty\n");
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
        &["delegate", "add", "-", "--job", "pull"],
        PULL.as_bytes(),
        2,
    );
    assert_eq!(
        text(&refused.stderr),
        format!(
            "error: cannot write {}: permission denied\n\
             hint: OB_CONFIG_DIR chose {}; point it at a directory ob can write\n",
            store.display(),
            config.display()
        )
    );
    // A store that cannot be read says read, and without OB_CONFIG_DIR
    // there is no hint about it.
    mode(&config, 0o755);
    s.add(PULL, "pull");
    mode(&store, 0o000);
    let unreadable = s.call(&["delegate", "list"], 2);
    assert_eq!(
        text(&unreadable.stderr),
        format!(
            "error: cannot read {}: permission denied\n\
             hint: OB_CONFIG_DIR chose {}; point it at a directory ob can read\n",
            store.display(),
            config.display()
        )
    );
    let home = s.0.join("home");
    let mut cmd = s.command(&["delegate", "list"]);
    cmd.env_remove("OB_CONFIG_DIR")
        .env_remove("XDG_CONFIG_HOME")
        .env("HOME", &home);
    fs::create_dir_all(home.join(".config/ob/delegates")).unwrap();
    let delegates = home.join(".config/ob/delegates");
    mode(&delegates, 0o000);
    let out = cmd.output().unwrap();
    mode(&delegates, 0o755);
    mode(&store, 0o755);
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(
        text(&out.stderr),
        format!(
            "error: cannot read {}: permission denied\n",
            delegates.display()
        )
    );
}

#[test]
fn registration_refusals_and_usage_errors_read_as_every_command_does() {
    let s = Install::new();
    let bad = r#"{"openbindings":"0.2.0","operations":{},"bindings":{"b":{"operation":"nope","source":"s"}}}"#;
    s.file("draft.obi.json", bad);
    // S4: the refusal names the consequence before the code, and the hint
    // says what ob validate shows; standard input is its placeholder (S6).
    let refused = s.call(&["delegate", "add", "draft.obi.json", "--job", "invoke"], 3);
    assert_eq!(
        text(&refused.stderr),
        "error: draft.obi.json is non-conformant (OBI-06, OBI-07), so it cannot be registered (ERR_DOCUMENT_NON_CONFORMANT)\n\
         hint: ob validate draft.obi.json lists the findings\n"
    );
    let piped = s.input(
        &["delegate", "add", "-", "--job", "invoke"],
        bad.as_bytes(),
        3,
    );
    assert_eq!(
        text(&piped.stderr),
        "error: <stdin> is non-conformant (OBI-06, OBI-07), so it cannot be registered (ERR_DOCUMENT_NON_CONFORMANT)\n\
         hint: ob validate <delegate-obi> lists the findings\n"
    );
    let deep = format!(
        r#"{{"openbindings":"0.2.0","operations":{{}},"x-nested":{}0{}}}"#,
        "[".repeat(10_001),
        "]".repeat(10_001)
    );
    let undetermined = s.input(
        &["delegate", "add", "-", "--job", "pull"],
        deep.as_bytes(),
        3,
    );
    let undetermined = text(&undetermined.stderr);
    assert!(
        undetermined.starts_with("error: <stdin> is undetermined (OBI-01, ")
            && undetermined.ends_with(
                "), so it cannot be registered (ERR_DOCUMENT_UNDETERMINED)\n\
                 hint: ob validate <delegate-obi> lists the findings\n"
            ),
        "{undetermined}"
    );
    // S4: ob's own sentence for a value it cannot take, then the syntax hint.
    let add = "hint: ob delegate add --help shows the syntax\n";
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
        let mut args = vec!["delegate", "add", "draft.obi.json"];
        args.extend(flags);
        let out = s.call(&args, 2);
        assert_eq!(text(&out.stderr), format!("error: {error}\n{add}"));
    }
    // S3: an ID that identifies nothing is quoted as typed.
    for command in ["show", "set"] {
        assert_eq!(
            text(&s.call(&["delegate", command, "d_00ff"], 2).stderr),
            "error: no registration with ID \"d_00ff\"\n"
        );
    }
    let id = s.add(INVOKE, "invoke");
    let set = "hint: ob delegate set --help shows the syntax\n";
    for (flags, expected) in [
        (
            vec!["--preference", "pull=1"],
            format!(
                "error: --preference is for job pull, which {id} is not registered for\n\
                 hint: --add-job pull registers it for pull\n"
            ),
        ),
        (
            vec!["--unset", "preference.pull"],
            format!("error: --unset is for job pull, which {id} is not registered for\n{set}"),
        ),
        (
            vec![
                "--unset",
                "preference.invoke",
                "--unset",
                "preference.invoke",
            ],
            format!("error: --unset names preference.invoke twice\n{set}"),
        ),
        (
            vec!["--unset", "preference.invoke", "--preference", "invoke=1"],
            format!("error: --preference and --unset both change the invoke preference\n{set}"),
        ),
        (
            vec!["--remove-job", "invoke"],
            format!(
                "error: --remove-job would leave {id} with no job\n\
                 hint: ob delegate remove {id} removes the registration\n"
            ),
        ),
    ] {
        let mut args = vec!["delegate", "set", &id];
        args.extend(flags);
        assert_eq!(text(&s.call(&args, 2).stderr), expected);
    }
}

#[test]
fn registration_views_follow_the_show_and_list_forms() {
    let s = Install::new();
    // S8: an empty list is its header row, as every other list prints it.
    let header = "ID   INTERFACE   JOBS   PREFERENCES\n";
    assert_eq!(text(&s.call(&["delegate", "list"], 0).stdout), header);
    let mut doc: Value = serde_json::from_str(INVOKE).unwrap();
    doc["name"] = "Bridge".into();
    doc["version"] = "1.2.0".into();
    let id = s.add(&doc.to_string(), "invoke");
    assert_eq!(
        text(&s.call(&["delegate", "list", "--job", "pull"], 0).stdout),
        header
    );
    // S9: the key, a blank line, then rows whose values share one column.
    assert_eq!(
        text(&s.call(&["delegate", "show", &id], 0).stdout),
        format!(
            "{id} (Bridge 1.2.0)\n\
             \n\
             Jobs          invoke\n\
             Preferences   none\n\
             Operations    openbindings.binding-invoker.invokeBinding\n\
             \x20             openbindings.binding-invoker.preflightBinding\n\
             \x20             openbindings.kind-descriptor.describeKind\n\
             \x20             openbindings.kind-descriptor.listKinds\n"
        )
    );
    // S12: an accepted interface keeps every token, laid out at its depth.
    let jobs = text(&s.call(&["delegate", "jobs", "-F", "json"], 0).stdout).to_owned();
    assert!(
        jobs.contains(
            "\"acceptedInterfaces\": [\n        {\n          \"openbindings\": \"0.2.0\",\n"
        ),
        "{jobs}"
    );
    assert!(tokens(&jobs).contains(&tokens(INVOKE)) && tokens(&jobs).contains(&tokens(PULL)));
}

#[test]
fn completion_offers_only_what_each_word_can_be() {
    let s = Install::new();
    let script = |shell: &str| text(&s.call(&["completion", shell], 0).stdout).to_owned();
    // bash: options only for a word that starts with -; file names only
    // where a file goes, never as a fallback (e2e3-ci F3), and after an @
    // for a value given as @FILE; URL schemes for fetch; no values after a
    // flag whose value must follow = (e2e-ci).
    if Command::new("bash").arg("--version").output().is_ok() {
        let bash = script("bash");
        assert!(
            !bash.contains("-o default") && !bash.contains("-o bashdefault"),
            "bash falls back to file names"
        );
        fs::create_dir_all(s.0.join("comp/sub")).unwrap();
        for name in ["a.obi.json", "ctx.json"] {
            fs::write(s.0.join("comp").join(name), "{}").unwrap();
        }
        s.file("ob.bash", bash);
        let mut calls = String::from("source ob.bash\ncd comp\n");
        let files = "a.obi.json ctx.json sub";
        for (line, expected) in [
            ("ob show ''", files),
            ("ob show x.json ''", ""),
            ("ob validate x.json --examples ''", files),
            ("ob validate x.json -F json ''", files),
            ("ob init x.json --force ''", ""),
            ("ob describe ''", ""),
            ("ob kind describe ''", ""),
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
            ("ob fetch ''", "http:// https://"),
            ("ob fetch ht", "http:// https://"),
            ("ob completion ''", "bash fish powershell zsh"),
            // A positional's fixed values only at its place (e2e4-ci step 1).
            ("ob completion zsh ''", ""),
            ("ob source ''", "add list pull remove rename show"),
            ("ob show -", "--format --help -F -h"),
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
    assert!(
        !zsh.contains("_urls"),
        "zsh offers file:, ftp:// and gopher://"
    );
    assert!(zsh.contains(r#"{_wanted urls expl URL compadd -S "" -- http\:// https\://}"#));
    assert!(
        zsh.contains("'--examples[Check examples")
            && !zsh.contains("'--examples=[Check examples")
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
    assert!(fish.contains(
        "complete -c ob -n \"__fish_ob_using_subcommand fetch\" -f -a \"http:// https://\"\n"
    ));
    let powershell = script("powershell");
    let model: Value = serde_json::from_str(
        &powershell
            .lines()
            .find_map(|l| l.strip_prefix("$obCommands = ConvertFrom-Json -InputObject '"))
            .unwrap()
            .trim_end_matches('\'')
            .replace("''", "'"),
    )
    .unwrap();
    assert_eq!(model["ob fetch"]["values"], json!(["http://", "https://"]));
    // A real interactive zsh, pressing Tab.
    if cfg!(unix)
        && Command::new("zsh").arg("--version").output().is_ok()
        && Command::new("python3").arg("--version").output().is_ok()
    {
        fs::create_dir(s.0.join("functions")).unwrap();
        s.file("functions/_ob", &zsh);
        s.file("x.json", "{}");
        let lines = [
            "ob fetch ",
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
            shown[0].contains("http://") && shown[0].contains("https://"),
            "{}",
            shown[0]
        );
        assert!(
            !shown[0].contains("ftp://") && !shown[0].contains("file:"),
            "{}",
            shown[0]
        );
        assert!(
            shown[1].contains("--examples ") && !shown[1].contains("true"),
            "{}",
            shown[1]
        );
        assert!(shown[2].contains("--kinds"), "{}", shown[2]);
        // A value given as @FILE completes file names after its @, and an
        // option whose value is always @FILE offers them with it (e2e4-ci).
        for shown in &shown[3..6] {
            assert!(shown.contains("@x.json"), "{shown}");
        }
        assert!(
            shown[6].contains("--context @") && shown[6].contains("x.json"),
            "{}",
            shown[6]
        );
    }
}

#[test]
fn the_output_topic_names_where_the_report_schemas_are() {
    let s = Install::new();
    let page = text(&s.call(&["help", "output"], 0).stdout).to_owned();
    assert!(!page.contains("published with ob's source"), "{page}");
    for dir in ["schemas/reports/1", "schemas/reports/v1", "docs/reports/v1"] {
        assert!(page.contains(dir), "{dir}: {page}");
        let schemas = fs::read_dir(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(dir)).unwrap();
        assert!(
            schemas
                .map(|entry| entry.unwrap().file_name())
                .any(|name| name.to_string_lossy().ends_with(".json")),
            "{dir}"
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
    visit(
        &PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut codes,
    );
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
    let fetch = text(&s.call(&["fetch", "--help"], 0).stdout).to_owned();
    let fetch = fetch.split_whitespace().collect::<Vec<_>>().join(" ");
    // In the fetch page's words (e2e4-provider F4).
    for (words, topic) in [
        (
            "serve it at /.well-known/openbindings on the service's origin, with the media type application/vnd.openbindings+json",
            "serve it at /.well-known/openbindings on the service's origin, with the media type application/vnd.openbindings+json",
        ),
        (
            "find it from the origin alone",
            "finds it from the origin alone",
        ),
    ] {
        assert!(fetch.contains(words), "fetch: {words}");
        assert!(page.contains(topic), "obi: {topic}");
    }
    assert!(page.contains("publish one serve it at"), "{page}");
}
