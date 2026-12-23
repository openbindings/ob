//! PD-8 trial: the bundled toolkit's texts are printed with no state, and the
//! part of it that a registration can be granted is a copy that runs once a
//! person registers it. It tests an isolated prototype, not a feature of ob.
#![cfg(ob_runtime_trial)]
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::PathBuf,
    process::{Command, Output, Stdio},
};

const OB: &str = env!("CARGO_BIN_EXE_ob");
const TOOLKIT_OBI: &str = include_str!("../src/groups_trial/toolkit.obi.json");
const TOOLKIT_GRANTS: &str = include_str!("../src/groups_trial/toolkit.grants.json");
const TEXTS: [&str; 4] = [
    "toolkit-obi",
    "toolkit-grants",
    "application-obi",
    "application-grants",
];

struct Files(tempfile::TempDir);

impl Files {
    /// An empty directory.
    fn new() -> Self {
        Self(tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap())
    }

    /// Each text exported to a file of its name, and a text to count.
    fn exported() -> Self {
        let files = Self::new();
        for text in TEXTS {
            files.write(text, files.export(text));
        }
        files.write("text", "b two\na\n");
        files
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }

    fn write(&self, name: &str, bytes: impl AsRef<[u8]>) {
        fs::write(self.path(name), bytes).unwrap();
    }

    fn json(&self, name: &str) -> Value {
        serde_json::from_slice(&fs::read(self.path(name)).unwrap()).unwrap()
    }

    /// A run with nowhere to read a setting from and no network to ask.
    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(OB);
        command
            .current_dir(self.0.path())
            .args(args)
            .env("NO_COLOR", "1")
            .env_remove("OB_GROUPS_TRIAL_TRACE")
            .stdin(Stdio::null());
        for home in ["HOME", "OB_CONFIG_DIR", "XDG_CONFIG_HOME"] {
            command.env(home, self.path("absent"));
        }
        for proxy in ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY"] {
            command.env(proxy, "http://127.0.0.1:1");
        }
        command
    }

    fn ob(&self, args: &[&str]) -> Run {
        self.command(args).output().unwrap().into()
    }

    #[track_caller]
    fn export(&self, text: &str) -> String {
        let run = self.ob(&["--groups-trial-export", text]);
        assert_eq!((run.code, &*run.err), (Some(0), ""));
        run.out
    }

    fn groups(&self, args: &[&str]) -> Run {
        self.ob(&[&["--groups-trial", "state", "--"], args].concat())
    }

    /// [Self::groups], and the trace of it.
    fn traced(&self, args: &[&str]) -> (Run, String) {
        let trace = self.path("trace");
        let run = self
            .command(&[&["--groups-trial", "state", "--"], args].concat())
            .env("OB_GROUPS_TRIAL_TRACE", &trace)
            .output()
            .unwrap();
        let lines = fs::read_to_string(&trace).unwrap();
        fs::remove_file(&trace).unwrap();
        (run.into(), lines)
    }

    fn empty(&self) -> bool {
        fs::read_dir(self.0.path()).unwrap().next().is_none()
    }
}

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

fn digest(text: &str) -> String {
    format!("{:x}", Sha256::digest(text))
}

#[test]
fn an_export_is_the_build_s_own_text_and_touches_no_file() {
    let files = Files::new();
    assert_eq!(files.export("toolkit-obi"), TOOLKIT_OBI);
    assert_eq!(files.export("toolkit-grants"), TOOLKIT_GRANTS);
    for text in TEXTS {
        let again = files.export(text);
        // It calls nothing, so it makes no trace either.
        let traced: Run = files
            .command(&["--groups-trial-export", text])
            .env("OB_GROUPS_TRIAL_TRACE", files.path("trace"))
            .output()
            .unwrap()
            .into();
        traced.gave(0, &again);
        assert!(files.empty(), "{text}");
    }
}

#[test]
fn an_export_agrees_with_the_retrieval_there_was() {
    let files = Files::new();
    let shown = files.groups(&["runtime", "toolkit-obi"]);
    shown.gave(0, &files.export("toolkit-obi"));
    assert!(files.empty());
    let recovered = files.groups(&["runtime", "recover", "new"]);
    assert_eq!(recovered.code, Some(0), "{}", recovered.err);
    for (file, text) in [
        ("new/toolkit.obi.json", "toolkit-obi"),
        ("new/toolkit.grants.json", "toolkit-grants"),
    ] {
        let copy = fs::read_to_string(files.path(file)).unwrap();
        assert_eq!(copy, files.export(text));
    }
}

#[test]
fn the_application_copy_has_only_what_a_registration_can_be_granted() {
    let files = Files::exported();
    let (whole, copy) = (files.json("toolkit-obi"), files.json("application-obi"));
    let count = &whole["operations"]["countWords"];
    assert!(count.is_object());
    let source = json!({"kind": "ob.trial.cli@1", "data": {"program": "ob:runtime-trial"}});
    let binding = json!({
        "operation": "countWords",
        "source": "ob",
        "data": {"argv": ["runtime", "count-words", "-"], "stdin": "/text", "stdout": "words"},
    });
    // The description is the next test's.
    let expected = json!({
        "openbindings": whole["openbindings"],
        "description": copy["description"],
        "operations": {"countWords": count},
        "sources": {"ob": source},
        "bindings": {"countWords.cli": binding},
    });
    assert_eq!(copy, expected);
    let words = json!({"name": "words", "operation": "countWords", "native": "text.count-words"});
    let expected = json!({"expose": [words]});
    assert_eq!(files.json("application-grants"), expected);
    let valid = files.ob(&["validate", "application-obi"]);
    assert_eq!(valid.code, Some(0), "{}", valid.err);
}

/// The copy names the build and the exact OBI it came from, and every
/// operation it does not have.
#[test]
fn the_application_copy_says_where_it_came_from() {
    let files = Files::exported();
    let (whole, copy) = (files.json("toolkit-obi"), files.json("application-obi"));
    let version = files.ob(&["--version"]).out;
    let (ob, _) = version.split_once(" (").unwrap();
    let origin = copy["description"].as_str().unwrap();
    let digest = digest(TOOLKIT_OBI);
    let from =
        format!("Exported from the toolkit built into {ob}, whose OBI has SHA-256 {digest}.");
    assert!(origin.starts_with(&from), "{origin}");
    let (kept, left) = origin.split_once(" and left out ").unwrap();
    for operation in whole["operations"].as_object().unwrap().keys() {
        let has = copy["operations"].get(operation).is_some();
        assert_eq!(kept.contains(operation), has, "{operation}");
        assert_eq!(left.contains(operation), !has, "{operation}");
    }
    // It is the copy's alone: the original describes itself as before.
    assert_ne!(whole["description"], copy["description"]);
}

#[test]
fn help_describes_each_text_and_the_subset() {
    let files = Files::new();
    let help = files.ob(&["--groups-trial-export", "--help"]);
    assert_eq!((help.code, &*help.err), (Some(0), ""));
    for text in TEXTS {
        let row = format!("\n  {text} ");
        assert!(help.out.contains(&row), "{text} in {}", help.out);
    }
    let whole: Value = serde_json::from_str(TOOLKIT_OBI).unwrap();
    let copy: Value = serde_json::from_str(&files.export("application-obi")).unwrap();
    let (kept, left) = help.out.split_once("Left out: ").unwrap();
    for operation in whole["operations"].as_object().unwrap().keys() {
        let has = copy["operations"].get(operation).is_some();
        assert_eq!(kept.contains(operation), has, "{operation}");
        assert_eq!(left.contains(operation), !has, "{operation}");
    }
    files
        .ob(&["--groups-trial-export", "-h"])
        .gave(0, &help.out);
    assert!(files.empty());
}

/// Help tells the recovered copy, which cannot be registered as supplied, from
/// the example that can, and each pair does as it says.
#[test]
fn help_tells_the_recovered_copy_from_the_example_to_register() {
    let files = Files::exported();
    // However the help is wrapped.
    let words = |run: Run| {
        assert_eq!((run.code, &*run.err), (Some(0), ""));
        run.out.split_whitespace().collect::<Vec<_>>().join(" ")
    };
    let recover = words(files.groups(&["runtime", "recover", "--help"]));
    for said in [
        "a copy of the toolkit's OBI and grants.",
        "The copy is to read and edit: the built-in toolkit does not use it,",
        "the pair as supplied cannot be registered.",
        "For a pair that can be, see ob --groups-trial-export --help.",
        // The last sentence, so the description is not cut short.
        "No existing state is read or changed.",
    ] {
        assert!(recover.contains(said), "{said:?} in {recover}");
    }
    assert!(!recover.contains("editable copy"), "{recover}");
    let export = words(files.ob(&["--groups-trial-export", "--help"]));
    for said in [
        "the toolkit texts cannot be registered as a pair.",
        "what runtime recover writes to a new state directory.",
        "the built-in toolkit does not use it.",
        "The application texts are the example to register:",
    ] {
        assert!(export.contains(said), "{said:?} in {export}");
    }

    let recovered = files.groups(&["runtime", "recover", "new"]);
    recovered.gave(
        0,
        "recovered the toolkit of this build to new, with no registrations\n",
    );
    let pair = ["new/toolkit.obi.json", "new/toolkit.grants.json"];
    let refused = files.groups(&[&["toolkit", "register", "mine"], &pair[..]].concat());
    refused.failed(3, "primitive");
    // The refusal leads to the pair that can be.
    refused.failed(
        3,
        "\nhint: a registered group can be granted text.count-words, text.count-lines and \
         text.sort-lines; ob --groups-trial-export --help describes a pair to register\n",
    );
    let example = ["application-obi", "application-grants"];
    files
        .groups(&[&["toolkit", "register", "mine"], &example[..]].concat())
        .gave(0, "registered mine at revision 1\n");
}

#[test]
fn the_application_copy_runs_and_is_edited_once_a_person_registers_it() {
    let files = Files::exported();
    // Exported is not registered.
    assert!(!files.path("state").exists());
    files.groups(&["mine", "words", "text"]).failed(2, "mine");
    let copy = ["application-obi", "application-grants"];
    files
        .groups(&[&["toolkit", "register", "mine"], &copy[..]].concat())
        .gave(0, "registered mine at revision 1\n");
    files.groups(&["mine", "words", "text"]).gave(0, "3\n");
    // What was registered is the exported text, its origin included.
    let exported = digest(&files.export(copy[0]));
    files
        .groups(&["toolkit", "list"])
        .gave(0, &format!("mine\trevision 1\tsha256:{exported}\n"));

    let mut obi = files.json(copy[0]);
    obi["name"] = json!("Mine");
    obi["operations"]["sortLines"] = json!({"description": "Sort the lines of a text."});
    let mut grants = files.json(copy[1]);
    let sort = json!({"name": "sort", "operation": "sortLines", "native": "text.sort-lines"});
    grants["expose"].as_array_mut().unwrap().push(sort);
    files.write(copy[0], obi.to_string());
    files.write(copy[1], grants.to_string());
    files
        .groups(&[&["toolkit", "refresh", "mine", "1"], &copy[..]].concat())
        .gave(0, "refreshed mine to revision 2\n");
    let edited = digest(&obi.to_string());
    files
        .groups(&["toolkit", "list"])
        .gave(0, &format!("mine\trevision 2\tsha256:{edited}\n"));
    // The new operation has no binding in an OBI that has one, so it is
    // admitted and its call is refused. Its grant reaches a registered native,
    // and neither that nor the compiled primitive is run instead.
    let (sort, trace) = files.traced(&["mine", "sort", "text"]);
    assert_ne!(sort.code, Some(0));
    assert_eq!(sort.out, "");
    let why = "mine sort did not complete";
    assert!(sort.err.contains(why), "{}", sort.err);
    let (called, steps) = trace.split_once('\n').unwrap();
    let route = "called\tmine\trevision 2\tsortLines\ttext.sort-lines\t";
    assert!(called.starts_with(route), "{called}");
    assert_eq!(steps.matches("entered\t").count(), 0, "{steps}");
    assert_eq!(steps, "granted\tob:runtime-trial runtime sort-lines -\n");
    files.groups(&["mine", "words", "text"]).gave(0, "3\n");
    // The build's own texts are what they were.
    assert_eq!(files.export("toolkit-obi"), TOOLKIT_OBI);
    assert_eq!(files.export("toolkit-grants"), TOOLKIT_GRANTS);
}

/// Once it is bound, the sort prints one line, whose JSON string has every
/// sorted line and its ending. `bound_sort` compares it with the compiled one.
#[test]
fn a_bound_sort_added_to_the_application_copy_prints_its_lines_as_one() {
    let files = Files::exported();
    let copy = ["application-obi", "application-grants"];
    let mut obi = files.json(copy[0]);
    obi["operations"]["sortLines"] = json!({
        "input": {
            "type": "object",
            "required": ["text"],
            "properties": {"text": {"type": "string"}},
        },
        "output": {
            "type": "object",
            "required": ["sorted"],
            "properties": {"sorted": {"type": "string"}},
        },
    });
    obi["bindings"]["sortLines.cli"] = json!({
        "operation": "sortLines",
        "source": "ob",
        "data": {"argv": ["runtime", "sort-lines", "-"], "stdin": "/text", "stdout": "sorted"},
    });
    let mut grants = files.json(copy[1]);
    let sort = json!({"name": "sort", "operation": "sortLines", "native": "text.sort-lines"});
    grants["expose"].as_array_mut().unwrap().push(sort);
    files.write(copy[0], obi.to_string());
    files.write(copy[1], grants.to_string());
    files
        .groups(&[&["toolkit", "register", "mine"], &copy[..]].concat())
        .gave(0, "registered mine at revision 1\n");

    // Both line endings, a quote to escape, and no final newline.
    files.write("text", "say \"b\"\nb two\r\na");
    let (run, trace) = files.traced(&["mine", "sort", "text"]);
    run.gave(0, "\"a\\nb two\\nsay \\\"b\\\"\\n\"\n");
    let (_, steps) = trace.split_once('\n').unwrap();
    let expected = "granted\tob:runtime-trial runtime sort-lines -\n\
                    selected\tsortLines.cli\n\
                    entered\tsort-lines\n";
    assert_eq!(steps, expected);
}

/// Renaming what the copy already binds is an edit of its two texts alone: the
/// command and operation change, and the binding is followed as before.
#[test]
fn a_bound_command_of_the_application_copy_is_renamed_and_still_called() {
    let files = Files::exported();
    let copy = ["application-obi", "application-grants"];
    files
        .groups(&[&["toolkit", "register", "mine"], &copy[..]].concat())
        .gave(0, "registered mine at revision 1\n");

    let mut obi = files.json(copy[0]);
    let operations = obi["operations"].as_object_mut().unwrap();
    let mut count = operations.remove("countWords").unwrap();
    count["description"] = json!("Count the words of a draft.");
    operations.insert("measureDraft".to_owned(), count);
    obi["bindings"]["countWords.cli"]["operation"] = json!("measureDraft");
    let mut grants = files.json(copy[1]);
    grants["expose"][0]["name"] = json!("measure");
    grants["expose"][0]["operation"] = json!("measureDraft");
    let (obi, grants) = (obi.to_string(), grants.to_string());
    files.write(copy[0], &obi);
    files.write(copy[1], &grants);
    files
        .groups(&[&["toolkit", "refresh", "mine", "1"], &copy[..]].concat())
        .gave(0, "refreshed mine to revision 2\n");

    let steps = "granted\tob:runtime-trial runtime count-words -\n\
                 selected\tcountWords.cli\n\
                 entered\tcount-words\n";
    let called = |route: &str, obi: &str, grants: &str| {
        let (obi, grants) = (digest(obi), digest(grants));
        format!("called\t{route}\ttext.count-words\t{obi}\t{grants}\n{steps}")
    };
    let (run, trace) = files.traced(&["mine", "measure", "text"]);
    run.gave(0, "3\n");
    let route = "mine\trevision 2\tmeasureDraft";
    assert_eq!(trace, called(route, &obi, &grants));
    let help = files.groups(&["mine", "--help"]);
    let about = "Count the words of a draft.";
    assert!(help.out.contains(about), "{}", help.out);
    // The old name went with the edit.
    files.groups(&["mine", "words", "text"]).failed(2, "words");

    // The original has its own name for it, and its own texts, as before.
    let (run, trace) = files.traced(&["toolkit", "words", "text"]);
    run.gave(0, "3\n");
    let route = "toolkit\tbuilt in\tcountWords";
    assert_eq!(trace, called(route, TOOLKIT_OBI, TOOLKIT_GRANTS));
    assert_eq!(files.export("toolkit-obi"), TOOLKIT_OBI);
    assert_eq!(files.export("toolkit-grants"), TOOLKIT_GRANTS);
}

/// The copy keeps the binding of what it kept, with its source, and a call of
/// it goes the way that the toolkit's own does.
#[test]
fn the_application_copy_is_called_through_the_toolkit_s_own_binding() {
    let files = Files::exported();
    let (whole, copy) = (files.json("toolkit-obi"), files.json("application-obi"));
    let binding = &whole["bindings"]["countWords.cli"];
    assert_eq!(copy["bindings"], json!({"countWords.cli": binding}));
    assert_eq!(copy["sources"], json!({"ob": whole["sources"]["ob"]}));

    let texts = ["application-obi", "application-grants"];
    files
        .groups(&[&["toolkit", "register", "mine"], &texts[..]].concat())
        .gave(0, "registered mine at revision 1\n");
    let steps = |group: &str| {
        let (run, lines) = files.traced(&[group, "words", "text"]);
        run.gave(0, "3\n");
        // The first line is the route, which names the group.
        let (_, steps) = lines.split_once('\n').unwrap();
        steps.to_owned()
    };
    let mine = steps("mine");
    assert!(mine.contains("selected\tcountWords.cli\n"), "{mine}");
    assert_eq!(mine, steps("toolkit"));
}

#[test]
fn an_export_brings_no_privilege_and_no_name() {
    let files = Files::exported();
    let register = |name: &str, obi: &str, grants: &str| {
        files.groups(&["toolkit", "register", name, obi, grants])
    };
    // The whole toolkit is a document to read and edit, not one to register.
    register("mine", "toolkit-obi", "toolkit-grants").failed(3, "primitive");
    // Neither does the copy take the toolkit's place.
    register("toolkit", "application-obi", "application-grants").failed(3, "built into ob");
    // Granting it what was left out is refused like any other such grant.
    let mut grants = files.json("application-grants");
    grants["expose"][0]["native"] = json!("registry.list");
    files.write("more-grants", grants.to_string());
    register("mine", "application-obi", "more-grants").failed(3, "primitive");
    assert!(!files.path("state").exists());

    // The original OBI is admissible with the narrower grants, and then only
    // what they expose is a command.
    register("mine", "toolkit-obi", "application-grants")
        .gave(0, "registered mine at revision 1\n");
    files.groups(&["mine", "words", "text"]).gave(0, "3\n");
    files.groups(&["mine", "list"]).failed(2, "list");
}

#[test]
fn an_export_that_names_no_one_text_is_a_usage_error() {
    let files = Files::new();
    for args in [
        &["--groups-trial-export"][..],
        &["--groups-trial-export", ""],
        &["--groups-trial-export", "toolkit"],
        &["--groups-trial-export", "toolkit-obi", "toolkit-grants"],
        &["--groups-trial-export", "toolkit-obi", "new"],
        &["--groups-trial-export", "toolkit-obi", "--help"],
    ] {
        files.ob(args).failed(2, "application-grants");
    }
    // It counts only as the first argument.
    files
        .ob(&["validate", "--groups-trial-export", "toolkit-obi"])
        .failed(2, "");
    assert!(files.empty());
}
