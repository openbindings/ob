//! PD-8 trial: one built ob serves its runtime, its toolkit and applications
//! written after the build as equal named groups, and its runtime recovers
//! the toolkit when registrations are broken. It tests an isolated prototype,
//! not a feature of ob.
#![cfg(ob_runtime_trial)]
use std::{
    fs,
    path::{Path, PathBuf},
    process::{self, Command, Output, Stdio},
};

const OB: &str = env!("CARGO_BIN_EXE_ob");

/// Two unrelated applications that declare one operation key.
const NOTES: &str = r#"{"openbindings":"0.2.0","name":"Notes","operations":{
    "process":{"description":"Count the words of a note.","aliases":["wc"]},
    "publish":{"description":"Declared and never exposed."}}}"#;
const LISTS: &str = r#"{"openbindings":"0.2.0","name":"Lists","operations":{
    "process":{"description":"Sort a list,\u001b[31m one entry to a line."}}}"#;
const COUNT: [&str; 3] = ["run", "process", "text.count-words"];
const SORT: [&str; 3] = ["run", "process", "text.sort-lines"];
const TEXT: &str = "b two\na\n";

fn grants(rows: &[[&str; 3]]) -> String {
    let rows: Vec<_> = rows
        .iter()
        .map(|[name, operation, native]| {
            format!(r#"{{"name":"{name}","operation":"{operation}","native":"{native}"}}"#)
        })
        .collect();
    format!(r#"{{"expose":[{}]}}"#, rows.join(","))
}

struct Files(tempfile::TempDir);

impl Files {
    fn new() -> Self {
        let files = Self(tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap());
        files
            .write("notes", NOTES)
            .write("notes-grants", grants(&[COUNT]))
            .write("lists", LISTS)
            .write("lists-grants", grants(&[SORT]))
            .write("text", TEXT);
        files
    }

    /// [Files::new], with both applications registered.
    fn registered() -> Self {
        let files = Self::new();
        for name in ["notes", "lists"] {
            files
                .groups(&["toolkit", "register", name, name, &format!("{name}-grants")])
                .gave(0, &format!("registered {name} at revision 1\n"));
        }
        files
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }

    fn write(&self, name: &str, bytes: impl AsRef<[u8]>) -> &Self {
        fs::write(self.path(name), bytes).unwrap();
        self
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(OB);
        command
            .current_dir(self.0.path())
            .args(args)
            .env("OB_CONFIG_DIR", self.path("config"))
            .env("NO_COLOR", "1")
            .env_remove("OB_GROUPS_TRIAL_TRACE")
            .stdin(Stdio::null());
        command
    }

    fn ob(&self, args: &[&str]) -> Run {
        self.command(args).output().unwrap().into()
    }

    /// A run of the trial with its registrations in `state`.
    fn groups(&self, args: &[&str]) -> Run {
        self.ob(&[&["--groups-trial", "state", "--"], args].concat())
    }

    /// [Files::groups], and the lines of its trace, split into fields.
    fn traced(&self, args: &[&str]) -> (Run, Vec<Vec<String>>) {
        let trace = self.path("trace");
        let mut command = self.command(&[&["--groups-trial", "state", "--"], args].concat());
        let run = command
            .env("OB_GROUPS_TRIAL_TRACE", &trace)
            .output()
            .unwrap();
        // A run that called nothing leaves the file empty, not absent.
        let lines = fs::read_to_string(&trace).unwrap();
        fs::remove_file(&trace).unwrap();
        let fields = |line: &str| line.split('\t').map(str::to_owned).collect();
        (run.into(), lines.lines().map(fields).collect())
    }

    /// The bytes of every registration, to show that a refusal changed none.
    fn stored(&self) -> Vec<(PathBuf, Vec<u8>)> {
        let mut stored: Vec<_> = fs::read_dir(self.path("state"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .map(|path| (path.clone(), fs::read(path).unwrap()))
            .collect();
        stored.sort();
        stored
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Run {
    code: Option<i32>,
    out: String,
    err: String,
}

impl From<Output> for Run {
    fn from(run: Output) -> Self {
        Self {
            code: run.status.code(),
            out: String::from_utf8(run.stdout).unwrap(),
            err: String::from_utf8(run.stderr).unwrap(),
        }
    }
}

impl Run {
    #[track_caller]
    fn gave(&self, code: i32, out: &str) {
        assert_eq!((self.code, &*self.out), (Some(code), out), "{}", self.err);
    }

    /// Failed with nothing on standard output, and said `why`.
    #[track_caller]
    fn failed(&self, code: i32, why: &str) {
        self.gave(code, "");
        assert!(self.err.contains(why), "{:?} in {}", why, self.err);
    }
}

/// The names a help page lists as commands.
fn listed(help: &str) -> Vec<&str> {
    help.lines()
        .skip_while(|line| *line != "Commands:")
        .skip(1)
        .take_while(|line| !line.is_empty())
        .filter_map(|line| line.split_whitespace().next())
        .collect()
}

#[test]
fn one_build_serves_equal_groups_that_share_an_operation_key() {
    let built = fs::read(OB).unwrap();
    let files = Files::new();
    let help = files.groups(&["--help"]);
    assert_eq!(listed(&help.out), ["runtime", "toolkit"]);

    let files = Files::registered();
    let (help, trace) = files.traced(&["--help"]);
    assert_eq!((help.code, &*help.err), (Some(0), ""));
    assert_eq!(listed(&help.out), ["runtime", "toolkit", "lists", "notes"]);
    assert!(trace.is_empty());

    // One key and one command name, and each group's own primitive.
    for (group, native, answer) in [("notes", COUNT[2], "3\n"), ("lists", SORT[2], "a\nb two\n")] {
        let (run, trace) = files.traced(&[group, "run", "text"]);
        run.gave(0, answer);
        let [called, entered] = &trace[..] else {
            panic!("{trace:?}")
        };
        assert_eq!(
            called[..5],
            ["called", group, "revision 1", "process", native]
        );
        assert_eq!(entered[..], ["entered", native]);
    }
    let (run, trace) = files.traced(&["toolkit", "words", "text"]);
    run.gave(0, "3\n");
    assert_eq!(trace[0][1..3], ["toolkit", "built in"]);
    let (run, trace) = files.traced(&["runtime", "obi"]);
    assert_eq!(run.code, Some(0));
    assert_eq!(trace[0][1..3], ["runtime", "built in"]);
    assert!(fs::read(OB).unwrap() == built, "ob itself changed");
}

#[test]
fn accepted_exposure_is_all_that_help_lists_and_all_that_runs() {
    let files = Files::registered();
    let (help, trace) = files.traced(&["notes", "--help"]);
    assert_eq!(listed(&help.out), ["run"]);
    assert!(trace.is_empty());
    // Declared and not granted, an alias, and the key itself: none is a way in.
    for word in ["publish", "wc", "process", "help"] {
        let (run, trace) = files.traced(&["notes", word, "text"]);
        run.failed(2, word);
        assert!(trace.is_empty(), "{word}");
    }
    // Help names the operation and the primitive, and shows no raw escape.
    let (help, trace) = files.traced(&["lists", "run", "--help"]);
    assert_eq!(help.code, Some(0));
    assert!(help.out.contains("Operation: process") && help.out.contains(SORT[2]));
    assert!(help.out.contains("Sort a list,") && !help.out.contains('\u{1b}'));
    assert!(trace.is_empty());
    // Every listed command of every group has a page of its own.
    for group in ["runtime", "toolkit", "notes", "lists"] {
        for command in listed(&files.groups(&[group, "--help"]).out) {
            assert_eq!(files.groups(&[group, command, "--help"]).code, Some(0));
        }
    }
}

#[test]
fn a_name_that_ob_or_another_group_has_is_refused() {
    let files = Files::registered();
    let before = files.stored();
    let app = ["notes", "notes-grants"];
    // A command, a built-in group, a help topic, words ob answers with a
    // hint, a registration, and what is no name.
    for name in [
        "validate",
        "help",
        "completion",
        "runtime",
        "toolkit",
        "exit-codes",
        "set",
        "operation",
        "notes",
        "Notes",
        "../notes",
        "",
    ] {
        let run = files.groups(&[&["toolkit", "register", name], &app[..]].concat());
        assert_eq!((run.code, &*run.out), (Some(3), ""), "{name}: {}", run.err);
    }
    assert_eq!(files.stored(), before);

    // A registration put there by hand is held to the same rule.
    fs::copy(
        files.path("state/notes.group.json"),
        files.path("state/validate.group.json"),
    )
    .unwrap();
    files
        .groups(&["validate", "run", "text"])
        .failed(3, "ob's own command");
    let help = files.groups(&["--help"]);
    assert_eq!(listed(&help.out), ["runtime", "toolkit", "lists", "notes"]);
    assert!(help.err.contains("validate"));
}

#[test]
fn only_grants_give_a_primitive_and_names_give_none() {
    let files = Files::new();
    let obi = r#"{"openbindings":"0.2.0","operations":{
        "registerGroup":{},"process":{"aliases":["wc"]},"other":{}}}"#;
    files.write("app", obi);
    for (bad, why) in [
        // What the built-in groups are granted, which no registration can be.
        (
            grants(&[["register", "registerGroup", "registry.register"]]),
            "not a primitive",
        ),
        (
            grants(&[["recover", "process", "runtime.recover-toolkit"]]),
            "not a primitive",
        ),
        (
            grants(&[["run", "process", "text.none"]]),
            "not a primitive",
        ),
        (grants(&[["run", "wc", COUNT[2]]]), "not the key"),
        (grants(&[["run", "missing", COUNT[2]]]), "not the key"),
        // The OBI's name for one operation, given to another.
        (grants(&[["wc", "other", COUNT[2]]]), "another operation"),
        (
            grants(&[["process", "other", COUNT[2]]]),
            "another operation",
        ),
        (
            grants(&[COUNT, ["run", "other", COUNT[2]]]),
            "exposed twice",
        ),
        (
            grants(&[COUNT, ["again", "process", COUNT[2]]]),
            "exposed twice",
        ),
        (grants(&[["help", "process", COUNT[2]]]), "command name"),
        (grants(&[["--run", "process", COUNT[2]]]), "command name"),
        (grants(&[]), "must expose"),
        (r#"{"expose":[],"expose":[]}"#.to_owned(), "repeat"),
        (r#"{"expose":[],"all":true}"#.to_owned(), "other than"),
        ("{".to_owned(), "JSON"),
    ] {
        files.write("app-grants", &bad);
        let run = files.groups(&["toolkit", "register", "app", "app", "app-grants"]);
        run.failed(3, why);
    }
    assert!(!files.path("state").exists());

    // The toolkit's own words for a command and an operation reach a text
    // primitive when that is the grant.
    files.write(
        "app-grants",
        grants(&[["register", "registerGroup", COUNT[2]]]),
    );
    files
        .groups(&["toolkit", "register", "app", "app", "app-grants"])
        .gave(0, "registered app at revision 1\n");
    let (run, trace) = files.traced(&["app", "register", "text"]);
    run.gave(0, "3\n");
    assert_eq!(trace[1..], [["entered", COUNT[2]]]);
}

#[test]
fn a_refused_refresh_leaves_the_revision_that_was_active() {
    let files = Files::registered();
    let before = files.stored();
    files
        .write("later", r#"{"openbindings":"0.3.0","operations":{}}"#)
        .write(
            "broken",
            r#"{"openbindings":"0.2.0","operations":{"process":{"aliases":5}}}"#,
        )
        .write("bad-grants", grants(&[["run", "gone", COUNT[2]]]));
    for (revision, obi, grants, code) in [
        ("1", "later", "notes-grants", 3),
        ("1", "broken", "notes-grants", 3),
        ("1", "notes", "bad-grants", 3),
        ("1", "missing", "notes-grants", 2),
        // Not the revision that is active, and not one at all.
        ("2", "notes", "lists-grants", 3),
        ("0", "notes", "lists-grants", 2),
        ("latest", "notes", "lists-grants", 2),
    ] {
        let run = files.groups(&["toolkit", "refresh", "notes", revision, obi, grants]);
        let shown = format!("{revision} {obi} {grants}: {}", run.err);
        assert_eq!((run.code, &*run.out), (Some(code), ""), "{shown}");
        assert_eq!(files.stored(), before, "{shown}");
        files.groups(&["notes", "run", "text"]).gave(0, "3\n");
    }

    let (_, old) = files.traced(&["notes", "run", "text"]);
    files
        .groups(&["toolkit", "refresh", "notes", "1", "notes", "lists-grants"])
        .gave(0, "refreshed notes to revision 2\n");
    let (run, new) = files.traced(&["notes", "run", "text"]);
    run.gave(0, "a\nb two\n");
    assert_eq!(new[0][2], "revision 2");
    // The trace tells the revisions apart: the same OBI, and other grants.
    assert_eq!(old[0][5], new[0][5]);
    assert_ne!(old[0][6], new[0][6]);
    let (_, lists) = files.traced(&["lists", "run", "text"]);
    assert_eq!(lists[0][2], "revision 1");
}

#[test]
fn removing_a_group_leaves_the_others_and_the_runtime() {
    let files = Files::registered();
    files
        .groups(&["toolkit", "remove", "notes"])
        .gave(0, "removed notes\n");
    let help = files.groups(&["--help"]);
    assert_eq!(listed(&help.out), ["runtime", "toolkit", "lists"]);
    files.groups(&["notes", "run", "text"]).failed(2, "notes");
    files
        .groups(&["toolkit", "remove", "notes"])
        .failed(2, "no group");
    files
        .groups(&["lists", "run", "text"])
        .gave(0, "a\nb two\n");
    files.groups(&["runtime", "recover", "new"]).gave(
        0,
        "recovered the toolkit of this build to new, with no registrations\n",
    );
    // Built in, so nothing removes them.
    for name in ["runtime", "toolkit"] {
        files
            .groups(&["toolkit", "remove", name])
            .failed(2, "no group");
    }
}

#[test]
fn a_damaged_registration_is_its_own_group_s_trouble_alone() {
    let files = Files::registered();
    files.write("state/notes.group.json", "{");
    files.groups(&["notes", "run", "text"]).failed(3, "damaged");
    let run = files.groups(&["lists", "run", "text"]);
    run.gave(0, "a\nb two\n");
    assert_eq!(run.err, "");
    let help = files.groups(&["--help"]);
    assert_eq!(listed(&help.out), ["runtime", "toolkit", "lists"]);
    assert!(help.err.contains("notes"));
    let list = files.groups(&["toolkit", "list"]);
    assert!(list.out.contains("notes\tunavailable"));
    files
        .groups(&["toolkit", "remove", "notes"])
        .gave(0, "removed notes\n");
    assert_eq!(files.groups(&["--help"]).err, "");
}

/// Recover with `state` as it is, and use what was recovered.
fn recovers(files: &Files, new: &str) {
    let trial = ["--groups-trial", "state", "--"];
    let run = |args: &[&str]| -> Run {
        let mut command = files.command(&[&trial[..], args].concat());
        // Nowhere to read a setting from, and no network to ask.
        for home in ["HOME", "OB_CONFIG_DIR", "XDG_CONFIG_HOME"] {
            command.env(home, files.path("text"));
        }
        for proxy in ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY"] {
            command.env(proxy, "http://127.0.0.1:1");
        }
        command.output().unwrap().into()
    };
    let help = run(&["--help"]);
    assert_eq!(help.code, Some(0), "{}", help.err);
    assert_eq!(listed(&help.out)[..2], ["runtime", "toolkit"]);
    let runtime = run(&["runtime", "obi"]);
    assert_eq!((runtime.code, &*runtime.err), (Some(0), ""));
    assert!(runtime.out.contains("recoverToolkit"));
    let toolkit = run(&["runtime", "toolkit-obi"]);
    assert_eq!((toolkit.code, &*toolkit.err), (Some(0), ""));

    let recovered = run(&["runtime", "recover", new]);
    assert_eq!(recovered.code, Some(0), "{}", recovered.err);
    let copy = files.path(new).join("toolkit.obi.json");
    assert_eq!(fs::read_to_string(&copy).unwrap(), toolkit.out);
    // The copy is the person's own, and this build's is still what it was.
    fs::write(&copy, "changed").unwrap();
    assert_eq!(run(&["runtime", "toolkit-obi"]), toolkit);
    run(&["runtime", "recover", new]).failed(3, "already exists");
    assert_eq!(fs::read_to_string(&copy).unwrap(), "changed");

    // The new directory is a state in which registration works.
    let state = ["--groups-trial", new, "--"];
    let register = ["toolkit", "register", "notes", "notes", "notes-grants"];
    files
        .ob(&[&state[..], &register].concat())
        .gave(0, "registered notes at revision 1\n");
    files
        .ob(&[&state[..], &["notes", "run", "text"]].concat())
        .gave(0, "3\n");
}

#[test]
fn the_runtime_recovers_the_toolkit_whatever_became_of_the_state() {
    let files = Files::new();
    recovers(&files, "from-absent");
    assert!(!files.path("state").exists());

    files.write("state", "not a directory");
    recovers(&files, "from-a-file");
    assert_eq!(fs::read(files.path("state")).unwrap(), b"not a directory");

    let files = Files::registered();
    files.write("state/notes.group.json", [0xff, 0]);
    files.write("state/lists.group.json", "{}");
    let before = files.stored();
    recovers(&files, "from-damaged");
    assert_eq!(files.stored(), before);
}

#[cfg(unix)]
#[test]
fn the_runtime_recovers_the_toolkit_from_a_state_it_cannot_read() {
    use std::os::unix::fs::PermissionsExt;
    let mode = |path: &Path, mode| {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    };
    let files = Files::registered();
    let state = files.path("state");
    let before = files.stored();
    mode(&state, 0o000);
    // Root reads it all the same, and then this shows nothing.
    let unreadable = fs::read_dir(&state).is_err();
    let help = files.groups(&["--help"]);
    let user = files.groups(&["notes", "run", "text"]);
    let recovery = std::panic::catch_unwind(|| recovers(&files, "from-unreadable"));
    mode(&state, 0o700);
    if let Err(panic) = recovery {
        std::panic::resume_unwind(panic);
    }
    if unreadable {
        assert_eq!(listed(&help.out), ["runtime", "toolkit"]);
        assert!(help.err.contains("permission denied"), "{}", help.err);
        user.failed(2, "permission denied");
    }
    assert_eq!(files.stored(), before);
    let made = fs::metadata(files.path("from-unreadable")).unwrap();
    assert_eq!(made.permissions().mode() & 0o777, 0o700);
}

#[test]
fn an_input_no_primitive_takes_enters_none() {
    let files = Files::registered();
    files
        .write("full", vec![b'a'; 1 << 20])
        .write("over", vec![b'a'; (1 << 20) + 1])
        .write("bytes", [0xff]);
    files.groups(&["notes", "run", "full"]).gave(0, "1\n");
    for (input, why) in [
        ("over", "longer"),
        ("bytes", "UTF-8"),
        ("missing", "no such file"),
    ] {
        let (run, trace) = files.traced(&["notes", "run", input]);
        run.failed(2, why);
        // Routed, and then stopped before the primitive.
        assert_eq!(trace.len(), 1, "{trace:?}");
        assert_eq!(trace[0][0], "called");
    }
    // Standard input is `-`, here empty.
    files.groups(&["notes", "run", "-"]).gave(0, "0\n");
    // A trace that cannot be had stops the call.
    let mut command = files.command(&["--groups-trial", "state", "--", "notes", "run", "text"]);
    let run: Run = command
        .env("OB_GROUPS_TRIAL_TRACE", files.path("text"))
        .output()
        .unwrap()
        .into();
    assert!(run.code != Some(0) && run.out.is_empty());
    assert_eq!(fs::read_to_string(files.path("text")).unwrap(), TEXT);
}

#[test]
fn without_the_marker_first_ob_is_what_it_was() {
    let files = Files::registered();
    assert_eq!(files.ob(&["validate", "notes"]).code, Some(0));
    let help = files.ob(&["--help"]);
    assert_eq!(help.code, Some(0));
    assert!(!help.out.contains("groups-trial"));
    for args in [
        &["notes", "run", "text"][..],
        &["runtime", "obi"],
        &["validate", "--groups-trial", "state", "--", "notes"],
        // The marker, with no state or no end of it.
        &["--groups-trial"],
        &["--groups-trial", "state"],
        &["--groups-trial", "", "--", "runtime", "obi"],
        &["--groups-trial", "state", "runtime", "obi"],
    ] {
        let run = files.ob(args);
        assert_eq!(
            (run.code, &*run.out),
            (Some(2), ""),
            "{args:?}: {}",
            run.err
        );
    }
}

/// Two changes at once: one registers, the other is told that it exists.
#[test]
fn of_two_registrations_of_one_name_one_is_refused() {
    let files = Files::new();
    let start = |app: &str| -> process::Child {
        let grants = format!("{app}-grants");
        let words = ["toolkit", "register", "app", app, &grants];
        files
            .command(&[&["--groups-trial", "state", "--"], &words[..]].concat())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    };
    let runs = [start("notes"), start("lists")];
    let mut codes = runs.map(|run| run.wait_with_output().unwrap().status.code());
    codes.sort_unstable();
    assert_eq!(codes, [Some(0), Some(3)]);
}
