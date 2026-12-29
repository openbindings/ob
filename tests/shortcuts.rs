//! `ob shortcut` and `ob list`: what they save, refuse and show. What a call through
//! a shortcut does is in tests/file_commands.rs, and Tab in
//! tests/interface_completion.rs.
use openbindings::{ExternalSchema, ExternalSchemas, JsonValue, ValueOutcome};
use openbindings_json_schema_evaluator::DefaultEvaluator;
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

#[path = "support/warnings.rs"]
mod warnings;

struct Work(tempfile::TempDir);
#[derive(Debug)]
struct Run {
    out: String,
    err: String,
}
impl Work {
    fn new() -> Self {
        Self(tempfile::tempdir().unwrap())
    }
    /// As ob names it: macOS keeps temporary files behind a link, and Windows
    /// answers with a prefix that ob does not show.
    fn path(&self, name: &str) -> PathBuf {
        let folder = self.0.path().canonicalize().unwrap();
        let folder = folder.to_str().unwrap();
        PathBuf::from(folder.strip_prefix(r"\\?\").unwrap_or(folder)).join(name)
    }
    fn shown(&self, name: &str) -> String {
        self.path(name).to_str().unwrap().to_owned()
    }
    fn file(&self, name: &str, text: impl AsRef<[u8]>) {
        fs::write(self.path(name), text).unwrap();
    }
    fn ob(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ob"));
        command
            .current_dir(self.path(""))
            .env("OB_CONFIG_DIR", self.path("config"))
            .stdin(Stdio::null())
            .args(args);
        for key in ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "NO_PROXY"] {
            command.env_remove(key).env_remove(key.to_lowercase());
        }
        command
    }
    #[track_caller]
    fn ends(&self, args: &[&str], code: i32) -> Run {
        let output = self.ob(args).output().unwrap();
        assert_eq!(output.status.code(), Some(code), "{args:?}: {output:?}");
        warnings::check(&output.stdout, &output.stderr);
        Run {
            out: String::from_utf8(output.stdout).unwrap(),
            err: String::from_utf8(output.stderr).unwrap(),
        }
    }
    #[track_caller]
    fn refuses(&self, args: &[&str], code: i32, says: &[&str]) {
        let saved = fs::read(self.saved()).ok();
        let run = self.ends(args, code);
        assert!(
            run.err.starts_with("error: ") && run.out.is_empty(),
            "{args:?}: {run:?}"
        );
        for text in says {
            assert!(run.err.contains(text), "{args:?}: no {text:?} in {run:?}");
        }
        assert_eq!(fs::read(self.saved()).ok(), saved, "{args:?}");
    }
    fn saved(&self) -> PathBuf {
        self.path("config").join("shortcuts").join("shortcuts.json")
    }
    /// Where each word leads, as it is saved.
    fn all(&self) -> Value {
        let record: Value = serde_json::from_slice(&fs::read(self.saved()).unwrap()).unwrap();
        assert_eq!(record["version"], 1);
        record["shortcuts"].clone()
    }
    fn json(&self, args: &[&str]) -> Value {
        let run = self.ends(&[&["list", "-F", "json"], args].concat(), 0);
        let uri = |name: &str| format!("https://example.test/reports/1/{name}.json");
        let schemas = [
            ("list", include_str!("../schemas/reports/1/list.json")),
            ("common", include_str!("../schemas/reports/1/common.json")),
        ];
        let schema = ExternalSchemas::new(schemas.map(|(name, text)| ExternalSchema {
            uri: uri(name),
            document: JsonValue::parse(text).unwrap(),
        }))
        .unwrap()
        .prepare(&uri("list"), &DefaultEvaluator::new())
        .unwrap();
        let outcome = schema.evaluate(&JsonValue::parse(run.out.as_bytes()).unwrap());
        assert!(matches!(outcome, ValueOutcome::Satisfies), "{}", run.out);
        serde_json::from_str(&run.out).unwrap()
    }
}
fn document(name: &str, operations: &[&str]) -> String {
    let operations: serde_json::Map<_, _> = (operations.iter())
        .map(|key| ((*key).to_owned(), json!({})))
        .collect();
    json!({"openbindings": "0.2.0", "name": name, "operations": operations}).to_string()
}

#[test]
fn a_shortcut_is_a_word_and_a_full_path() {
    let work = Work::new();
    work.file(
        "orders.obi.json",
        document("Acme Orders", &["list", "cancel"]),
    );
    work.file("other", document("Other", &["one"]));
    let whole = work.shown("orders.obi.json");
    let run = work.ends(&["shortcut", "add", "orders", "orders.obi.json"], 0);
    let said = format!("added shortcut orders for {whole}: Acme Orders, 2 operations\n");
    assert_eq!((&*run.err, &*run.out), (&*said, ""));
    assert_eq!(work.all(), json!({"orders": whole}));
    // Nothing of the document is anywhere in ob's folder.
    let mut files = vec![];
    let mut folders = vec![work.path("config")];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            match path.is_dir() {
                true => folders.push(path),
                false => files.push(path),
            }
        }
    }
    assert!(!files.is_empty());
    for file in files {
        let text = fs::read_to_string(&file).unwrap();
        assert!(
            !text.contains("Acme") && !text.contains("cancel"),
            "{file:?}"
        );
    }
    // Again, in another spelling, changes nothing.
    let saved = fs::read(work.saved()).unwrap();
    let run = work.ends(&["shortcut", "add", "orders", "./orders.obi.json"], 0);
    assert!(
        run.err.starts_with("already there: shortcut orders for "),
        "{run:?}"
    );
    assert_eq!(fs::read(work.saved()).unwrap(), saved);
    // Another target takes no word away.
    work.refuses(
        &["shortcut", "add", "orders", "other"],
        3,
        &[
            &format!("orders already stands for {whole} (ERR_SHORTCUT)"),
            "hint: ob shortcut remove orders frees the word",
        ],
    );
    let run = work.ends(&["shortcut", "remove", "orders"], 0);
    assert!(
        run.err
            .starts_with(&format!("removed shortcut orders; {whole}")),
        "{run:?}"
    );
    assert_eq!(work.all(), json!({}));
    assert!(work.path("orders.obi.json").exists());
    let run = work.ends(&["shortcut", "remove", "orders"], 0);
    assert_eq!(run.err, "already absent: shortcut orders\n");
    work.ends(&["shortcut", "add", "orders", "other"], 0);
    assert_eq!(work.all(), json!({"orders": work.shown("other")}));
}

#[test]
fn what_can_be_no_shortcut_is_refused_and_not_saved() {
    let work = Work::new();
    work.file("a.json", document("A", &[]));
    work.file("bad.json", r#"{"openbindings":"0.2.0"}"#);
    work.file("half.json", r#"{"openbindings":"0.2.0","#);
    work.file("old.json", r#"{"openbindings":"0.1.0","operations":{}}"#);
    work.file("package.json", "{}");
    for (word, says) in [
        ("list", "list is a command of ob"),
        ("shortcut", "is a command of ob"),
        ("validate", "is a command of ob"),
        ("register", "ob keeps the word register"),
        ("describe", "describe is a command of ob"),
        ("version", "ob keeps the word version"),
        ("commands", "ob help commands is a help topic"),
        ("a.b", "one word"),
        ("A", "one word"),
        ("a:b", "one word"),
        ("a/b", "the word comes first"),
        ("a.json", "the word comes first"),
    ] {
        work.refuses(&["shortcut", "add", word, "a.json"], 2, &[says]);
    }
    for (target, code, says) in [
        (
            "none.json",
            2,
            "none.json does not exist (ERR_DOCUMENT_UNREADABLE)",
        ),
        (".", 2, "cannot read"),
        ("-", 2, "not for standard input"),
        ("interface:a", 2, "not for a registered interface"),
        ("", 2, "the document argument is empty"),
        ("ftp://a.test/x", 2, "ob reads http and https URLs"),
        ("https://sam:pw@a.test/x", 2, "without credentials"),
        ("bad.json", 3, "ERR_DOCUMENT_NON_CONFORMANT"),
        ("half.json", 3, "ERR_DOCUMENT_NON_CONFORMANT"),
        ("package.json", 3, "it can have no shortcut"),
        ("old.json", 3, "ERR_UNSUPPORTED_VERSION"),
    ] {
        work.refuses(&["shortcut", "add", "x", target], code, &[says]);
    }
    let run = work.ends(&["shortcut", "add", "x", "https://sam:pw@a.test/x"], 2);
    assert!(!run.err.contains("pw@"), "{run:?}");
    assert!(!work.saved().exists());
    // A word that nobody saved is what it was before.
    let run = work.ends(&["x", "one"], 2);
    assert!(!run.err.contains("shortcut"), "{run:?}");
}

/// Without a connection the word is saved, and ob says that it did not look.
#[test]
fn an_address_out_of_reach_is_saved_with_a_warning() {
    let work = Work::new();
    let address = "http://127.0.0.1:9";
    let run = work.ends(&["shortcut", "add", "weather", address], 0);
    assert!(
        run.err
            .starts_with(&format!("added shortcut weather for {address}\n"))
            && run.err.contains("warning: ob could not look at it"),
        "{run:?}"
    );
    assert_eq!(work.all(), json!({"weather": address}));
    let listed = work.json(&[]);
    let expected = json!([{"word": "weather", "address": address, "state": "not-looked-at"}]);
    assert_eq!(listed["shortcuts"], expected);
}

#[test]
fn a_shortcut_whose_file_is_gone_names_the_path() {
    let work = Work::new();
    work.file("a.json", document("A", &["one"]));
    work.ends(&["shortcut", "add", "a", "a.json"], 0);
    fs::remove_file(work.path("a.json")).unwrap();
    let whole = work.shown("a.json");
    for args in [&["a"][..], &["a", "one"], &["a", "--help"], &["help", "a"]] {
        let run = work.ends(args, 2);
        assert!(
            run.out.is_empty()
                && run.err.contains(&format!("{whole} does not exist"))
                && run.err.contains("hint: a is a shortcut to it."),
            "{args:?}: {run:?}"
        );
    }
    let listed = work.ends(&["list"], 0).out;
    assert!(
        listed.contains("  a          (file missing)                "),
        "{listed}"
    );
    assert!(listed.contains(&whole), "{listed}");
    assert_eq!(work.json(&[])["shortcuts"][0]["state"], "missing");
}

/// ob's own commands and those of registered interfaces go first.
#[test]
fn a_shortcut_hides_nothing() {
    let work = Work::new();
    work.file("a.json", document("A", &["one"]));
    work.file("b.obi", document("B", &["two"]));
    work.ends(&["runtime", "register", "reg", "b.obi"], 0);
    work.ends(&["runtime", "expose", "reg", "--at", "shop orders"], 0);
    work.refuses(
        &["shortcut", "add", "shop", "a.json"],
        2,
        &[
            "ob shop orders leads to",
            "ob runtime unexpose reg --at 'shop orders'",
        ]
        .map(|text| {
            if cfg!(windows) {
                text.split(" '").next().unwrap()
            } else {
                text
            }
        }),
    );
    // A registered interface without a command has no claim to the word.
    work.ends(&["shortcut", "add", "reg", "a.json"], 0);
    assert!(work.ends(&["reg"], 0).out.contains("\n  one"));
    // The word got a command later.
    work.ends(&["runtime", "expose", "reg", "--at", "reg"], 0);
    assert!(work.ends(&["reg", "--help"], 0).out.contains("\n  two"));
    let run = work.ends(&["list"], 0);
    assert!(
        run.err
            .contains("warning: the shortcut reg is not used: ob reg leads to")
            && run.err.contains("ob runtime unexpose reg --at reg"),
        "{run:?}"
    );
    // One in the file that a later ob has a command for.
    let saved = fs::read_to_string(work.saved()).unwrap();
    work.file(
        "config/shortcuts/shortcuts.json",
        saved.replace("\"reg\"", "\"fmt\""),
    );
    let run = work.ends(&["list"], 0);
    assert!(
        run.err
            .contains("the shortcut fmt is not used: fmt is a command of ob"),
        "{run:?}"
    );
    assert!(
        work.ends(&["fmt", "--help"], 0)
            .out
            .starts_with("Format documents")
    );
}

#[test]
fn a_new_builtin_and_a_saved_shortcut_cannot_silently_trade_places() {
    let work = Work::new();
    work.file("a.json", document("A", &["one"]));
    work.refuses(
        &["shortcut", "add", "init", "./a.json"],
        2,
        &["init is a command of ob"],
    );
    work.ends(&["shortcut", "add", "orders", "./a.json"], 0);
    let saved = fs::read_to_string(work.saved()).unwrap();
    // Stand in for a later program that acquired this command.
    work.file(
        "config/shortcuts/shortcuts.json",
        saved.replace("\"orders\"", "\"init\""),
    );
    let original = fs::read(work.path("a.json")).unwrap();
    work.refuses(
        &["init", "created.json"],
        2,
        &[
            "ob init",
            "shortcut init",
            "a.json",
            "ob shortcut add",
            "ob shortcut remove init",
        ],
    );
    for words in [&["init"][..], &["init", "--exact", "one"]] {
        work.refuses(
            words,
            2,
            &["ob init", "shortcut init", "a.json", "ob shortcut add"],
        );
    }
    assert!(!work.path("created.json").exists());
    assert_eq!(fs::read(work.path("a.json")).unwrap(), original);
    assert!(work.ends(&["./a.json"], 0).out.contains("\n  one"));
    work.ends(&["validate", "./a.json"], 0);
    work.ends(&["shortcut", "add", "orders", "./a.json"], 0);
    assert!(work.ends(&["orders"], 0).out.contains("\n  one"));
    work.ends(&["shortcut", "remove", "init"], 0);
    work.ends(&["init", "created.json"], 0);
    assert!(work.path("created.json").exists());
    assert_eq!(fs::read(work.path("a.json")).unwrap(), original);
}

/// As a direct call does, and with the same words for a file and for a shortcut to it.
#[test]
fn describe_names_the_file_that_it_cannot_describe_and_why() {
    let work = Work::new();
    let dangling = json!({
        "openbindings": "0.2.0", "operations": {"read": {}},
        "bindings": {"read.api": {"operation": "read", "source": "gone"}}
    });
    for (word, content, code, says) in [
        (
            "gone",
            None,
            2,
            &["does not exist (ERR_DOCUMENT_UNREADABLE)"][..],
        ),
        (
            "broken",
            Some(r#"{"openbindings":"#.to_owned()),
            3,
            &["is non-conformant (OBI-01)", ":1:"],
        ),
        (
            "dangling",
            Some(dangling.to_string()),
            3,
            &["is non-conformant (", "/bindings/read.api/source"],
        ),
        (
            "older",
            Some(r#"{"openbindings": "0.1.0", "operations": {}}"#.to_owned()),
            3,
            &["declares OpenBindings 0.1.0"],
        ),
    ] {
        let file = format!("{word}.json");
        work.file(&file, document("A", &["one"]));
        work.ends(&["shortcut", "add", word, &file], 0);
        match content {
            Some(content) => work.file(&file, content),
            None => fs::remove_file(work.path(&file)).unwrap(),
        }
        work.refuses(
            &["describe", &file],
            code,
            &[&[&*format!("error: {file} ")][..], says].concat(),
        );
        let whole = format!("error: {} ", work.shown(&file));
        work.refuses(&["describe", word], code, &[&[&*whole][..], says].concat());
    }
}

#[cfg(unix)]
#[test]
fn describe_says_that_it_may_not_read_a_file() {
    use std::os::unix::fs::PermissionsExt;
    let work = Work::new();
    work.file("a.json", document("A", &["one"]));
    let closed = fs::Permissions::from_mode(0o000);
    fs::set_permissions(work.path("a.json"), closed).unwrap();
    if fs::read(work.path("a.json")).is_ok() {
        // Nothing is closed to this user.
        return;
    }
    let says = ["cannot read a.json: permission denied (ERR_DOCUMENT_UNREADABLE)"];
    work.refuses(&["describe", "a.json"], 2, &says);
}

#[test]
fn describe_gives_the_reasons_where_it_leaves_out_every_operation() {
    let work = Work::new();
    work.file("a.json", document("A", &["one", "two"]));
    let left_out = |operation: &str| {
        format!(
            "warning: left out {operation}: cannot be called: the document has no binding for it\n"
        )
    };
    let run = work.ends(&["describe", "a.json"], 2);
    assert_eq!(
        run.err,
        format!(
            "{}{}error: a.json has no command that can be described\nhint: ob show a.json shows its operations\n",
            left_out("one"),
            left_out("two")
        )
    );
    assert!(run.out.is_empty());

    let unknown = json!({
        "openbindings": "0.2.0", "operations": {"read": {}},
        "sources": {"api": {"kind": "acme.custom"}},
        "bindings": {"read.api": {"operation": "read", "source": "api"}}
    });
    work.file("b.json", unknown.to_string());
    let run = work.ends(&["describe", "b.json"], 2);
    let why = "warning: left out read: cannot be called: this ob does not support the kind ";
    assert!(run.err.starts_with(why), "{run:?}");
    assert!(run.err.contains("acme.custom"), "{run:?}");
}

/// Nobody asked for a shortcut there.
#[test]
fn describe_refuses_what_is_no_file_in_its_own_words() {
    let work = Work::new();
    for (given, says) in [
        (
            "-",
            [
                "ob describe needs a local file, not standard input",
                "hint: save the document to a file first",
            ],
        ),
        (
            "interface:tasks",
            [
                "ob describe needs a local file, not a registered interface",
                "hint: ob runtime describe <name> prints an interface for its commands",
            ],
        ),
    ] {
        work.refuses(&["describe", given], 2, &says);
        let run = work.ends(&["describe", given], 2);
        assert!(!run.err.contains("shortcut"), "{run:?}");
    }
}

#[test]
fn a_store_that_ob_cannot_read_is_named_and_kept() {
    let work = Work::new();
    work.file("a.json", document("A", &["one"]));
    work.ends(&["shortcut", "add", "a", "a.json"], 0);
    work.file("config/shortcuts/shortcuts.json", "{");
    for args in [
        &["shortcut", "add", "b", "a.json"][..],
        &["shortcut", "remove", "a"],
        &["list"],
        &["a", "one"],
    ] {
        work.refuses(
            args,
            2,
            &["cannot read your shortcuts", "ERR_SHORTCUT", "move it away"],
        );
    }
    work.refuses(
        &["describe"],
        2,
        &[
            "cannot check whether ob describe",
            "Nothing ran",
            "restore access",
        ],
    );
    // What needs no shortcut goes on.
    work.ends(&["list", "."], 0);
    work.ends(&["validate", "a.json"], 0);
    work.ends(&["./a.json"], 0);
    // A word that ob has advice for can be a shortcut too.
    let says = [
        "cannot read your shortcuts",
        "ob validate <obi> checks a document",
    ];
    work.refuses(&["lint"], 2, &says);
}

/// What ob may not read, or what another program on Windows keeps to itself, is
/// not the same as no shortcuts: ob names the file and the cause, and does nothing.
#[test]
fn a_file_of_shortcuts_that_ob_cannot_open_is_named() {
    let work = Work::new();
    work.file("a.json", document("A", &["one"]));
    work.ends(&["shortcut", "add", "a", "a.json"], 0);
    let saved = fs::read(work.saved()).unwrap();
    #[cfg(unix)]
    let mode = |mode| {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(work.saved(), fs::Permissions::from_mode(mode)).unwrap();
    };
    #[cfg(unix)]
    mode(0o000);
    #[cfg(windows)]
    let held = alone(&work.saved());
    let file = work.saved().to_str().unwrap().to_owned();
    let why = match cfg!(windows) {
        true => "another program has it open",
        false => "permission denied",
    };
    for args in [
        &["a"][..],
        &["a", "one"],
        &["lint"],
        // An interface that comes with ob starts with this one.
        &["docs"],
        &["show", "a"],
        &["validate", "a"],
        &["merge", "a", "a.json"],
        &["list"],
        &["shortcut", "add", "b", "a.json"],
        &["shortcut", "remove", "a"],
    ] {
        work.refuses(args, 2, &[&file, why]);
    }
    #[cfg(unix)]
    mode(0o600);
    #[cfg(windows)]
    drop(held);
    assert_eq!(fs::read(work.saved()).unwrap(), saved);
    work.ends(&["show", "a"], 0);
}
/// Opens a file as a program does that shares it with nobody.
#[cfg(windows)]
fn alone(path: &Path) -> fs::File {
    use std::os::windows::fs::OpenOptionsExt;
    (fs::File::options().read(true).share_mode(0).open(path)).unwrap()
}
/// A virus scanner, say, is soon done with a file, so ob waits for it.
#[cfg(windows)]
#[test]
fn a_file_that_is_busy_for_a_moment_is_read() {
    let work = Work::new();
    work.file("a.json", document("A", &["one"]));
    work.ends(&["shortcut", "add", "a", "a.json"], 0);
    let there = work.ends(&["show", "a"], 0);
    for _ in 0..5 {
        let held = alone(&work.saved());
        let ob = work.ob(&["show", "a"]).stdout(Stdio::piped()).spawn();
        std::thread::sleep(std::time::Duration::from_millis(300));
        drop(held);
        let run = ob.unwrap().wait_with_output().unwrap();
        assert!(run.status.success(), "{run:?}");
        assert_eq!(String::from_utf8(run.stdout).unwrap(), there.out);
    }
}

#[test]
fn processes_that_change_shortcuts_at_once_lose_nothing() {
    let work = Work::new();
    work.file("a.json", document("A", &[]));
    work.ends(&["shortcut", "add", "old", "a.json"], 0);
    let words: Vec<_> = (0..12).map(|n| format!("w{n}")).collect();
    let mut all: Vec<_> = (words.iter())
        .map(|word| {
            work.ob(&["shortcut", "add", word, "a.json"])
                .spawn()
                .unwrap()
        })
        .collect();
    all.push(work.ob(&["shortcut", "remove", "old"]).spawn().unwrap());
    for mut one in all {
        assert!(one.wait().unwrap().success());
    }
    let saved = work.all();
    let saved: Vec<_> = saved.as_object().unwrap().keys().cloned().collect();
    let mut expected = words;
    expected.sort();
    assert_eq!(saved, expected);
}

#[cfg(unix)]
#[test]
fn the_store_is_for_its_owner_alone() {
    use std::os::unix::fs::PermissionsExt;
    let work = Work::new();
    work.file("a.json", document("A", &[]));
    work.ends(&["shortcut", "add", "a", "a.json"], 0);
    let mode = |path: PathBuf| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(work.path("config/shortcuts")), 0o700);
    assert_eq!(mode(work.saved()), 0o600);
    // Another could have written where a word leads.
    fs::set_permissions(work.saved(), fs::Permissions::from_mode(0o666)).unwrap();
    work.refuses(&["a"], 2, &["cannot read your shortcuts", "ERR_SHORTCUT"]);
}

#[test]
fn an_empty_list_says_what_to_do_next() {
    let work = Work::new();
    let run = work.ends(&["list"], 0);
    assert_eq!(
        run.out,
        "In this folder\n  No interface in a .json file. ob init tasks.obi.json starts one.\n\nFrom anywhere\n  No shortcuts. ob shortcut add <word> <file or address> makes one.\n"
    );
    assert_eq!(run.err, "");
    assert!(!work.path("config").exists(), "a look saves nothing");
    let report = work.json(&[]);
    assert_eq!(report["interfaces"], json!([]));
    assert_eq!(report["shortcuts"], json!([]));
}

#[test]
fn the_list_has_two_whole_parts() {
    let work = Work::new();
    fs::create_dir(work.path("sub")).unwrap();
    work.file("orders.obi.json", document("Acme Orders", &["a", "b", "c"]));
    work.file("RETURNS.JSON", document("Acme Returns", &["a"]));
    work.file("sub/deep.json", document("Deep", &[]));
    work.file("noending", document("No ending", &["a"]));
    work.file(
        "unnamed.json",
        r#"{"openbindings":"0.2.0","operations":{}}"#,
    );
    work.file("next.json", r#"{"openbindings":"0.3.0"}"#);
    work.file("empty.json", r#"{"openbindings":"0.2.0"}"#);
    work.file("half.json", r#"{"openbindings":"0.2.0","operations":{"#);
    work.file(
        "network.json",
        r#"{"openbindings":"0.2.0","name":"Net","operations":{"a":{"input":{"$ref":"https://a.invalid/s.json"}}}}"#,
    );
    // None of these is an interface, whatever its name.
    work.file("something.obi.json", r#"{"openapi":"3.1.0"}"#);
    work.file("settings.json", r#"{"openbindings":{"folder":"api"}}"#);
    work.file("yes.json", r#"{"openbindings":"yes"}"#);
    work.file("nested.json", r#"{"a":{"openbindings":"0.2.0"}}"#);
    work.file("broken.json", "{");
    for (word, file) in [("orders", "orders.obi.json"), ("bare", "noending")] {
        work.ends(&["shortcut", "add", word, file], 0);
    }
    let run = work.ends(&["list"], 0);
    let (here, anywhere) = run.out.split_once("\n\n").unwrap();
    let files = [
        "In this folder",
        "  FILE              TITLE",
        "  RETURNS.JSON      Acme Returns ",
        "  empty.json        (invalid: OBI-02: ",
        "  half.json         (invalid: OBI-01: ",
        "  network.json      Net ",
        "  next.json         (OpenBindings 0.3.0)",
        "  orders.obi.json   Acme Orders ",
        "  unnamed.json      (unnamed) ",
    ];
    assert_eq!(here.lines().count(), files.len(), "{here}");
    for (line, start) in here.lines().zip(files) {
        assert!(line.starts_with(start), "{line:?} {start:?}");
        assert_eq!(line.trim_end(), line);
    }
    let whole = |name| work.shown(name);
    assert_eq!(
        anywhere,
        format!(
            "From anywhere\n  SHORTCUT   TITLE         OPERATIONS   FILE\n  bare       No ending     1            {}\n  orders     Acme Orders   3            {}\n",
            whole("noending"),
            whole("orders.obi.json")
        )
    );
    // Another folder, and nothing else.
    let run = work.ends(&["list", "sub"], 0);
    assert_eq!(
        run.out,
        "In sub\n  FILE        TITLE   OPERATIONS\n  deep.json   Deep    0\n"
    );
    let report = work.json(&["sub"]);
    assert_eq!(report["folder"], whole("sub"));
    assert_eq!(
        report["interfaces"],
        json!([{"file": "deep.json", "state": "interface", "title": "Deep", "operations": 0}])
    );
    assert!(report.get("shortcuts").is_none());
    // The same for a program.
    let report = work.json(&[]);
    let states: Vec<_> = (report["interfaces"].as_array().unwrap().iter())
        .map(|row| {
            (
                row["file"].as_str().unwrap(),
                row["state"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        states,
        [
            ("RETURNS.JSON", "interface"),
            ("empty.json", "invalid"),
            ("half.json", "invalid"),
            ("network.json", "interface"),
            ("next.json", "other-version"),
            ("orders.obi.json", "interface"),
            ("unnamed.json", "interface"),
        ]
    );
    assert_eq!(report["interfaces"][4]["openbindings"], "0.3.0");
    let reason = report["interfaces"][1]["reason"].as_str().unwrap();
    assert!(reason.contains("operations"), "{reason}");
    let validate = work.ends(&["validate", "empty.json"], 1);
    assert!((validate.out + &validate.err).contains(reason), "{reason}");
}

#[test]
fn a_shortcut_says_what_its_file_is_by_now() {
    let work = Work::new();
    for name in ["a", "b", "c", "d", "e"] {
        work.file(&format!("{name}.x"), document("X", &["one"]));
        work.ends(&["shortcut", "add", name, &format!("{name}.x")], 0);
    }
    work.file("a.x", "{}");
    work.file("b.x", r#"{"openbindings":"0.2.0"}"#);
    fs::remove_file(work.path("c.x")).unwrap();
    fs::create_dir(work.path("c.x")).unwrap();
    work.file("d.x", r#"{"openbindings":"0.1.0"}"#);
    let report = work.json(&[]);
    let states: Vec<_> = (report["shortcuts"].as_array().unwrap().iter())
        .map(|row| row["state"].as_str().unwrap())
        .collect();
    let expected = [
        "not-an-interface",
        "invalid",
        "not-a-file",
        "other-version",
        "interface",
    ];
    assert_eq!(states, expected);
    let shown = work.ends(&["list"], 0).out;
    for text in [
        "(not an interface)",
        "(invalid: ",
        "(not a file)",
        "(OpenBindings 0.1.0)",
    ] {
        assert!(shown.contains(text), "{text}: {shown}");
    }
}

/// Whoever wrote a document in the folder writes nothing to the terminal but text.
#[test]
fn a_strangers_text_reaches_no_terminal_raw() {
    let work = Work::new();
    let bad = "\u{1b}[31mred\u{7}\u{202e}\r\nsecond";
    work.file("a.json", document(bad, &["one"]));
    let key = json!({"openbindings": "0.2.0", "operations": {bad: 5}});
    work.file("b.json", key.to_string());
    work.file("c.json", document(&"long ".repeat(500), &[]));
    #[cfg(unix)]
    work.file("d\u{1b}[2J\n.json", document("D", &[]));
    work.ends(&["shortcut", "add", "a", "a.json"], 0);
    let list = work.ends(&["list"], 0).out;
    for text in [&list, &work.ends(&["list", "-F", "json"], 0).out] {
        let raw = |c: char| c != '\n' && c.is_control() || c == '\u{202e}';
        assert!(!text.contains(raw), "{text:?}");
    }
    assert!(list.contains(r"\u001b[31mred"), "{list}");
    assert!(!list.contains("second"), "{list}");
    assert!(
        list.lines().all(|line| line.chars().count() < 400),
        "{list}"
    );
}

#[cfg(unix)]
#[test]
fn the_list_opens_no_pipe_and_says_what_it_could_not_read() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let work = Work::new();
    // To open this one would wait for ever.
    let made = Command::new("mkfifo").arg(work.path("pipe.json")).status();
    assert!(made.unwrap().success());
    fs::create_dir(work.path("folder.json")).unwrap();
    symlink("/dev/zero", work.path("device.json")).unwrap();
    symlink("nowhere", work.path("broken.json")).unwrap();
    work.file("a.json", document("A", &[]));
    symlink("a.json", work.path("link.json")).unwrap();
    work.file("shut.json", document("Shut", &[]));
    fs::set_permissions(work.path("shut.json"), fs::Permissions::from_mode(0o000)).unwrap();
    let root = fs::read(work.path("shut.json")).is_ok();
    let report = work.json(&[]);
    let names: Vec<_> = (report["interfaces"].as_array().unwrap().iter())
        .map(|row| row["file"].as_str().unwrap())
        .filter(|name| *name != "shut.json")
        .collect();
    assert_eq!(names, ["a.json", "link.json"]);
    if !root {
        let run = work.ends(&["list"], 0);
        assert!(
            run.err
                .contains("warning: could not read 1 .json file here")
                && run.err.contains("shut.json: permission denied"),
            "{run:?}"
        );
    }
}

#[test]
fn a_folder_that_is_none_is_refused() {
    let work = Work::new();
    work.file("a.json", document("A", &[]));
    work.refuses(&["list", "none"], 2, &["none does not exist"]);
    work.refuses(
        &["list", "a.json"],
        2,
        &["a.json is not a folder", "ob show <obi>"],
    );
    work.refuses(&["list", ""], 2, &["the folder argument is empty"]);
    work.refuses(&["list", "https://a.test"], 2, &["not at an address"]);
    work.refuses(&["list", ".", "."], 2, &[]);
    // The name goes on a line as text.
    let run = work.ends(&["list", "a\u{1b}[2J"], 2);
    assert!(!run.err.contains('\u{1b}'), "{run:?}");
    assert!(Path::new(&work.shown("a.json")).exists());
}

/// To show help reads and saves nothing, and the word is always the same one.
#[test]
fn the_pages_say_shortcut() {
    let work = Work::new();
    for args in [
        &["list", "--help"][..],
        &["shortcut", "--help"],
        &["shortcut", "add", "--help"],
        &["shortcut", "remove", "--help"],
        &["shortcut", "-h"],
    ] {
        let page = work.ends(args, 0).out.to_lowercase();
        assert!(page.contains("shortcut"));
        for other in [
            "alias",
            "internet interface",
            "remote interface",
            "application",
            "\u{2014}",
        ] {
            assert!(!page.contains(other), "{args:?}: {other}");
        }
    }
    assert!(!work.path("config").exists());
}

/// Every command that reads an interface, with what is said of it: by the word it is
/// exactly the command with the path, from any folder.
#[test]
fn a_word_is_its_file_in_every_command() {
    let work = Work::new();
    work.file("contract.json", document("Contract", &["list"]));
    fs::create_dir_all(work.path("away/orders")).unwrap();
    let whole = work.shown("orders.obi.json");
    let contract = work.shown("contract.json");
    work.file("orders.obi.json", document("Orders", &["list", "cancel"]));
    work.ends(&["shortcut", "add", "orders", "orders.obi.json"], 0);
    work.ends(&["shortcut", "add", "contract", "contract.json"], 0);
    // A folder of that name is no interface, so it does not go first.
    let from_away = |args: &[&str]| {
        let ob = work
            .ob(args)
            .current_dir(work.path("away"))
            .output()
            .unwrap();
        let text = |bytes| String::from_utf8(bytes).unwrap();
        (ob.status.code(), text(ob.stdout), text(ob.stderr))
    };
    let start = || work.file("orders.obi.json", document("Orders", &["list", "cancel"]));
    let api = json!({"openapi": "3.1.0", "info": {"title": "A", "version": "1"},
        "paths": {"/a": {"get": {"operationId": "a", "responses": {"200": {"description": "ok"}}}}}});
    work.file("away/api.json", api.to_string());
    work.file("away/value.json", r#"{"security":[]}"#);
    let (with_source, pulled) = (
        "api.json",
        [
            "source", "add", &whole, "api", "--from", "api.json", "--pull",
        ],
    );
    for (args, code) in [
        (&["show", "orders"][..], 0),
        (&["show", "orders", "operations/list", "-F", "json"], 0),
        (&["validate", "orders", "contract"], 0),
        (&["validate", "-F", "json", "--", "orders"], 0),
        (&["compat", "orders", "contract"], 0),
        (&["compat", "contract", "orders", "-F", "json"], 1),
        (&["merge", "contract", "orders", "--operation", "cancel"], 0),
        (&["bundle", "orders"], 0),
        (&["fmt", "orders", "contract"], 0),
        (
            &["source", "add", "orders", "more", "--from", with_source],
            0,
        ),
        (&["source", "pull", "orders", "api", "--dry-run"], 0),
        (&["invoke", "orders", "list", "--no-input"], 2),
        (&["invoke", "orders", "a", "--preflight"], 3),
        (&["context", "set", "orders", "api", "@value.json"], 0),
        (&["context", "list", "orders", "-F", "json"], 0),
        (&["context", "remove", "orders", "api"], 0),
        (&["delegate", "add", "orders", "--job", "pull"], 3),
        (&["shortcut", "add", "third", "orders"], 0),
        (&["runtime", "register", "shop", "orders"], 0),
        (&["runtime", "update", "shop", "orders"], 0),
    ] {
        // Whatever the last run did to the files and the store is taken back.
        let run = |by_path: bool| {
            start();
            work.file("contract.json", document("Contract", &["list"]));
            assert_eq!(from_away(&pulled).0, Some(0));
            if args.contains(&"third") {
                work.ends(&["shortcut", "remove", "third"], 0);
            }
            if args.contains(&"register") {
                let _ = work.ob(&["runtime", "remove", "shop"]).output().unwrap();
            }
            if args[0] == "context" {
                let stored = from_away(&["context", "set", &whole, "api", "@value.json"]);
                assert_eq!(stored.0, Some(0), "{stored:?}");
            }
            if args[..2] == ["context", "set"] {
                let gone = from_away(&["context", "remove", &whole, "api"]);
                assert_eq!(gone.0, Some(0), "{gone:?}");
            }
            let words: Vec<_> = (args.iter())
                .map(|word| match *word {
                    "orders" if by_path => &*whole,
                    "contract" if by_path => &*contract,
                    word => word,
                })
                .collect();
            let ended = from_away(&words);
            let left = ["orders.obi.json", "contract.json"]
                .map(|file| fs::read_to_string(work.path(file)).unwrap());
            (ended, left)
        };
        let by_path = run(true);
        assert_eq!(by_path.0.0, Some(code), "{args:?}: {by_path:?}");
        let mut by_word = run(false);
        // The file that is changed is named, once, where the answer may not do it.
        let names = ["merge", "bundle", "source"].contains(&args[0]);
        if names {
            let word = args
                .iter()
                .find(|word| ["orders", "contract"].contains(word));
            let file = if word == Some(&"orders") {
                &whole
            } else {
                &contract
            };
            let line = format!("{} stands for {file}\n", word.unwrap());
            let rest = by_word.0.2.strip_prefix(&line).map(String::from);
            by_word.0.2 = rest.unwrap_or_else(|| panic!("{args:?}: {by_word:?}"));
        }
        assert_eq!(by_word, by_path, "{args:?}");
    }
    assert!(!work.path("away/contract").exists());
}

#[test]
fn a_file_of_that_name_and_a_path_are_no_shortcut() {
    let work = Work::new();
    work.file("a.json", document("Far", &["far"]));
    work.ends(&["shortcut", "add", "tasks", "a.json"], 0);
    let far = work.ends(&["show", "tasks"], 0).out;
    assert!(far.contains("Far"), "{far}");
    // Today's meaning stays.
    work.file("tasks", document("Near", &["near"]));
    assert!(work.ends(&["show", "tasks"], 0).out.contains("Near"));
    work.ends(&["fmt", "tasks"], 0);
    assert_eq!(
        fs::read_to_string(work.path("a.json")).unwrap(),
        document("Far", &["far"])
    );
    // The first word is no file, so it is the shortcut.
    assert!(work.ends(&["tasks"], 0).out.contains("\"Far\""));
    fs::remove_file(work.path("tasks")).unwrap();
    for path in ["./tasks", "tasks.json"] {
        let run = work.ends(&["show", path], 2);
        assert!(
            run.err
                .starts_with(&format!("error: {path} does not exist (")),
            "{run:?}"
        );
    }
    // Neither: both were looked for, in text and JSON alike.
    let both = "nope does not exist: there is no file of that name here, and no shortcut";
    for args in [
        &["show", "nope"][..],
        &["validate", "nope"],
        &["compat", "a.json", "nope"],
        &["merge", "nope", "a.json"],
        &["fmt", "nope"],
        &["invoke", "nope", "a", "-F", "json"],
        &["source", "pull", "nope"],
        &["shortcut", "add", "x", "nope"],
        &["runtime", "register", "x", "nope"],
        &["delegate", "add", "nope", "--job", "pull"],
    ] {
        let run = work.ends(args, 2);
        assert!(
            (run.out.clone() + &run.err).contains(both),
            "{args:?}: {run:?}"
        );
    }
    // What names no interface is not looked for among the shortcuts.
    work.ends(&["init", "tasks"], 0);
    assert!(work.path("tasks").exists());
    assert_eq!(
        fs::read_to_string(work.path("a.json")).unwrap(),
        document("Far", &["far"])
    );
    fs::remove_file(work.path("tasks")).unwrap();
    let run = work.ends(&["source", "add", "a.json", "s", "--from", "tasks"], 2);
    assert!(
        run.err.contains("tasks") && !run.err.contains("shortcut"),
        "{run:?}"
    );
    // Without the store, only a word that could be one is refused.
    work.file("config/shortcuts/shortcuts.json", "{");
    work.refuses(
        &["show", "tasks"],
        2,
        &["there is no file tasks here. If it is a shortcut:"],
    );
    work.ends(&["show", "a.json"], 0);
    work.ends(&["show", "--help"], 0);
}

/// Options can be joined, and the value of the last one is no interface.
#[test]
fn the_value_of_an_option_is_no_shortcut() {
    let work = Work::new();
    work.file("a.json", document("A", &["a"]));
    for word in ["tasks", "json"] {
        work.ends(&["shortcut", "add", word, "a.json"], 0);
    }
    for args in [
        &["validate", "-qF", "json", "tasks"][..],
        &["validate", "-q", "-F", "json", "tasks"],
        &["validate", "-qFjson", "tasks"],
        &["validate", "-q", "json"],
        &["compat", "-qF", "json", "tasks", "tasks"],
        &["compat", "tasks", "-qF", "json", "json"],
        &["fmt", "--check", "-qF", "json", "json"],
    ] {
        let mut with_path: Vec<_> = (args.iter())
            .map(|word| if *word == "tasks" { "a.json" } else { word })
            .collect();
        if args.last() == Some(&"json") {
            *with_path.last_mut().unwrap() = "a.json";
        }
        let by_word = work.ob(args).output().unwrap();
        let by_path = work.ob(&with_path).output().unwrap();
        assert_eq!(by_word.status, by_path.status, "{args:?}: {by_word:?}");
        assert!(matches!(by_word.status.code(), Some(0 | 1)), "{by_word:?}");
    }
}

/// It seems to be meant, and the shortcut would change a file elsewhere.
#[cfg(unix)]
#[test]
fn a_link_that_leads_nowhere_goes_before_a_shortcut() {
    let work = Work::new();
    let text = r#"{"operations":{},"openbindings":"0.2.0"}"#;
    work.file("a.json", text);
    work.ends(&["shortcut", "add", "tasks", "a.json"], 0);
    std::os::unix::fs::symlink("nowhere", work.path("tasks")).unwrap();
    for args in [
        &["fmt", "tasks"][..],
        &["show", "tasks"],
        &["merge", "tasks", "a.json"],
        &["source", "pull", "tasks"],
    ] {
        let run = work.ends(args, 2);
        assert!(run.err.contains("tasks does not exist"), "{run:?}");
        assert!(!run.err.contains("no shortcut"), "{run:?}");
    }
    assert_eq!(fs::read_to_string(work.path("a.json")).unwrap(), text);
    assert!(!work.path("nowhere").exists());
    // A link to a folder is a folder.
    fs::remove_file(work.path("tasks")).unwrap();
    fs::create_dir(work.path("folder")).unwrap();
    std::os::unix::fs::symlink("folder", work.path("tasks")).unwrap();
    work.ends(&["fmt", "tasks"], 0);
    assert_ne!(fs::read_to_string(work.path("a.json")).unwrap(), text);
}

/// What only reads an address fetches it, and what changes a document is refused as
/// with the address itself.
#[test]
fn a_word_for_an_address_is_refused_like_it() {
    let work = Work::new();
    let address = "http://127.0.0.1:9/a.json";
    work.file("a.json", document("A", &["a"]));
    work.ends(&["shortcut", "add", "far", address], 0);
    for (args, code) in [
        (&["show", "ADDRESS"][..], 2),
        (&["validate", "ADDRESS", "-F", "json"], 2),
        (&["compat", "a.json", "ADDRESS"], 2),
        (&["invoke", "ADDRESS", "a", "--no-input"], 2),
        (&["get", "ADDRESS", "new.json"], 2),
        (&["fmt", "ADDRESS"], 2),
        (&["merge", "ADDRESS", "a.json"], 2),
        (&["bundle", "ADDRESS"], 2),
        (&["source", "add", "ADDRESS", "s", "--kind", "x"], 2),
        (&["source", "pull", "ADDRESS"], 2),
    ] {
        let with = |given: &str| -> Vec<String> {
            (args.iter())
                .map(|word| word.replace("ADDRESS", given))
                .collect()
        };
        let run = |words: Vec<String>| {
            let words: Vec<_> = words.iter().map(String::as_str).collect();
            let run = work.ends(&words, code);
            (run.out, run.err)
        };
        assert_eq!(run(with("far")), run(with(address)), "{args:?}");
    }
    assert!(!work.path("new.json").exists());
    // ob get takes no file, so the word needs no way round one.
    work.ends(&["shortcut", "add", "near", "a.json"], 0);
    work.refuses(
        &["get", "near"],
        2,
        &["the address must be an http or https URL"],
    );
    work.refuses(&["get", "nope"], 2, &["nope is no address and no shortcut"]);
    work.file("far", "a file");
    let run = work.ends(&["get", "far", "new.json"], 2);
    assert!(run.err.contains("127.0.0.1:9/a.json"), "{run:?}");
}

#[test]
fn a_new_command_that_takes_a_shortcuts_word_says_so() {
    let work = Work::new();
    work.file("a.json", document("A", &["one"]));
    work.ends(&["shortcut", "add", "aa", "a.json"], 0);
    let whole = work.shown("a.json");
    let says = format!(
        "warning: ob aa no longer leads to {whole}: that command goes before the shortcut aa"
    );
    let run = work.ends(&["runtime", "register", "one", "a.json"], 0);
    assert!(!run.err.contains("warning"), "{run:?}");
    let run = work.ends(&["runtime", "expose", "one", "--at", "aa bb"], 0);
    assert!(run.err.contains(&says), "{run:?}");
    let run = work.ends(
        &["runtime", "register", "two", "a.json", "--at", "aa cc"],
        0,
    );
    assert!(run.err.contains(&says), "{run:?}");
    let run = work.ends(&["runtime", "expose", "one", "--at", "free"], 0);
    assert!(!run.err.contains("warning"), "{run:?}");
}

#[test]
fn another_query_is_told_without_being_shown() {
    let work = Work::new();
    let address = |secret: &str| format!("http://127.0.0.1:9/a?token={secret}");
    work.ends(&["shortcut", "add", "far", &address("old")], 0);
    let run = work.ends(&["shortcut", "add", "far", &address("new")], 3);
    assert!(
        run.err
            .contains("far already stands for http://127.0.0.1:9/a with another query (ERR_"),
        "{run:?}"
    );
    assert!(
        !run.err.contains("old") && !run.err.contains("new"),
        "{run:?}"
    );
}

/// Text that no reader of JSON takes, in the name of a member.
#[test]
fn an_interface_that_is_no_unicode_is_listed_as_invalid() {
    let work = Work::new();
    work.file(
        "latin.json",
        b"{\"openbindings\":\"0.2.0\",\"operations\":{},\"caf\xe9\":1}",
    );
    work.file(
        "surrogate.json",
        r#"{"openbindings":"0.2.0","operations":{},"\ud800":1}"#,
    );
    let report = work.json(&[]);
    for row in report["interfaces"].as_array().unwrap() {
        assert_eq!(row["state"], "invalid", "{report}");
        assert!(
            row["reason"].as_str().unwrap().starts_with("OBI-01"),
            "{report}"
        );
        work.ends(&["validate", row["file"].as_str().unwrap()], 1);
    }
    assert_eq!(report["interfaces"].as_array().unwrap().len(), 2);
}

/// Its beginning says nothing about the rest.
#[test]
fn a_file_past_the_limit_is_named_and_not_judged() {
    let work = Work::new();
    // Sparse, and with a nested member that a broken text would be listed for.
    let start = br#"{"rows":[{"openbindings":"0.2.0"}]"#;
    work.file("big.json", start);
    let file = fs::OpenOptions::new()
        .write(true)
        .open(work.path("big.json"))
        .unwrap();
    file.set_len((72 << 20) + 1).unwrap();
    let run = work.ends(&["list"], 0);
    assert!(run.out.contains("No interface in a .json file"), "{run:?}");
    assert!(
        run.err
            .contains("warning: did not look at 1 .json file here, larger than 72 MiB\n  big.json"),
        "{run:?}"
    );
    work.file("small.json", document("Small", &[]));
    work.ends(&["shortcut", "add", "big", "small.json"], 0);
    let file = fs::OpenOptions::new()
        .write(true)
        .open(work.path("small.json"))
        .unwrap();
    file.set_len((72 << 20) + 1).unwrap();
    assert!(
        work.ends(&["list"], 0)
            .out
            .contains("(not looked at: larger than 72 MiB)")
    );
    let row = &work.json(&[])["shortcuts"][0];
    assert_eq!(
        (&row["state"], &row["reason"]),
        (&json!("not-looked-at"), &json!("larger than 72 MiB"))
    );
}

/// Windows and Linux differ in what they do with the folder of a process, so this is
/// for the systems that let it go.
#[cfg(unix)]
#[test]
fn a_deleted_folder_hides_no_shortcut() {
    let work = Work::new();
    work.file("a.json", document("A", &[]));
    work.ends(&["shortcut", "add", "aa", "a.json"], 0);
    fs::create_dir(work.path("gone")).unwrap();
    let from_there = |more: &str| {
        let script = format!("rmdir ../gone; exec \"$0\" list {more}; mkdir ../gone");
        fs::create_dir_all(work.path("gone")).unwrap();
        let mut shell = Command::new("/bin/sh");
        shell.args(["-c", &script, env!("CARGO_BIN_EXE_ob")]);
        shell
            .env("OB_CONFIG_DIR", work.path("config"))
            .current_dir(work.path("gone"));
        let output = shell.output().unwrap();
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        warnings::check(&output.stdout, &output.stderr);
        let err = String::from_utf8(output.stderr).unwrap();
        assert!(
            err.starts_with("warning: ") && err.contains("this folder"),
            "{err}"
        );
        String::from_utf8(output.stdout).unwrap()
    };
    let shown = from_there("");
    assert!(
        shown.starts_with("In this folder\n  (not looked at)\n\nFrom anywhere\n"),
        "{shown}"
    );
    assert!(shown.contains("  aa "), "{shown}");
    let report: Value = serde_json::from_str(&from_there("-F json")).unwrap();
    assert_eq!(report["shortcuts"][0]["word"], "aa");
    assert!(
        report.get("interfaces").is_none() && report.get("folder").is_none(),
        "{report}"
    );
}

/// A competing exposure can appear while ob is reading the target. No lock
/// should be held over that read, and the new command keeps its word.
#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn a_command_exposed_during_a_fetch_prevents_the_shortcut() {
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
        time::{Duration, Instant},
    };
    let work = Work::new();
    work.file("b.obi", document("B", &["two"]));
    work.ends(&["runtime", "register", "reg", "b.obi"], 0);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("http://{}/a.json", listener.local_addr().unwrap());
    let mut child = work
        .ob(&["shortcut", "add", "shop", &url])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let began = Instant::now();
    let mut stream = loop {
        match listener.accept() {
            Ok((stream, _)) => break stream,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                assert!(
                    child.try_wait().unwrap().is_none()
                        && began.elapsed() < Duration::from_secs(15)
                );
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(e) => panic!("{e}"),
        }
    };
    stream.set_nonblocking(false).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let mut lines = BufReader::new(&stream).lines();
    assert_eq!(lines.next().unwrap().unwrap(), "GET /a.json HTTP/1.1");
    while !lines.next().unwrap().unwrap().is_empty() {}
    work.ends(&["runtime", "expose", "reg", "--at", "shop"], 0);
    let body = document("A", &["one"]);
    write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body).unwrap();
    drop(stream);
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("ob shop leads to"),
        "{output:?}"
    );
    assert!(!work.saved().exists());
}
