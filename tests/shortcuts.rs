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
        self.path("config/shortcuts/shortcuts.json")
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
        ("describe", "ob keeps the word describe"),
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
    // What needs no shortcut goes on.
    work.ends(&["list", "."], 0);
    work.ends(&["validate", "a.json"], 0);
    work.ends(&["./a.json"], 0);
    let run = work.ends(&["lint"], 2);
    assert!(
        run.err.contains("ob validate <obi> checks a document"),
        "{run:?}"
    );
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
