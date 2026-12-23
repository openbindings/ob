//! PD-8 trial: the built-in toolkit judges an OpenBindings document through a
//! binding of its own, by the native that the runtime trial registers. Whatever
//! it concludes is a completed answer. No registered group can be granted it.
//! It tests an isolated prototype, not a feature of ob.
#![cfg(ob_runtime_trial)]
use serde_json::{Value, json};
use std::{
    fs::{self, File},
    path::PathBuf,
    process::{Command, Stdio},
};

const CALL: [&str; 3] = ["toolkit", "validate", "document"];
const CONFORMANT: &str = r#"{"openbindings":"0.2.0","operations":{}}"#;
const INVALID: &str = r#"{"name":"not-an-obi"}"#;
const INVALID_ANSWER: &str = "{\"conclusion\":\"non-conformant\",\"findings\":3}\n";
/// The first line of the trace, up to the digests.
const CALLED: &str = "called\ttoolkit\tbuilt in\tvalidateDocument\tdocument.validate\t";
const GRANTED: &str = "granted\tob:runtime-trial runtime validate -\n";
const ANSWERED: &str = "granted\tob:runtime-trial runtime validate -\n\
                        selected\tvalidateDocument.cli\n\
                        entered\tvalidate\n";

struct Files(tempfile::TempDir);

struct Run {
    code: Option<i32>,
    out: String,
    err: String,
    trace: String,
}

impl Run {
    /// Answered, with nothing on standard error, by the one native.
    #[track_caller]
    fn answered(&self, out: &str) {
        let given = (self.code, &*self.out, &*self.err);
        assert_eq!(given, (Some(0), out, ""));
        assert_eq!(self.steps(), ANSWERED);
    }

    /// The trace after the route, which must be the toolkit's validation.
    #[track_caller]
    fn steps(&self) -> &str {
        let (called, steps) = self.trace.split_once('\n').unwrap();
        assert!(called.starts_with(CALLED), "{called}");
        steps
    }

    /// Failed with nothing on standard output, and said `why`.
    #[track_caller]
    fn failed(&self, code: i32, why: &str) {
        let given = (self.code, &*self.out);
        assert_eq!(given, (Some(code), ""), "{}", self.err);
        assert!(self.err.contains(why), "{why:?} in {}", self.err);
    }
}

impl Files {
    fn new(document: impl AsRef<[u8]>) -> Self {
        let files = Self(tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap());
        files.write("document", document);
        files
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }

    fn write(&self, name: &str, bytes: impl AsRef<[u8]>) {
        fs::write(self.path(name), bytes).unwrap();
    }

    fn fed(&self, args: &[&str], stdin: Stdio) -> Run {
        let trace = self.path("trace");
        let run = Command::new(env!("CARGO_BIN_EXE_ob"))
            .current_dir(self.0.path())
            .args(args)
            .env("OB_CONFIG_DIR", self.path("config"))
            .env("NO_COLOR", "1")
            .env("OB_GROUPS_TRIAL_TRACE", &trace)
            .stdin(stdin)
            .output()
            .unwrap();
        // Only a run of the groups trial makes one.
        let traced = fs::read_to_string(&trace).unwrap_or_default();
        let _ = fs::remove_file(&trace);
        Run {
            code: run.status.code(),
            out: String::from_utf8(run.stdout).unwrap(),
            err: String::from_utf8(run.stderr).unwrap(),
            trace: traced,
        }
    }

    fn ob(&self, args: &[&str]) -> Run {
        self.fed(args, Stdio::null())
    }

    fn groups(&self, options: &[&str], words: &[&str]) -> Run {
        let mut args = vec!["--groups-trial", "state"];
        args.extend(options);
        args.push("--");
        args.extend(words);
        self.ob(&args)
    }
}

/// `ob validate` puts its conclusion in its status. Here the call succeeds, the
/// conclusion is in the answer, and the runtime trial has the same answer.
#[test]
fn every_conclusion_is_a_completed_answer() {
    for (document, status, conclusion, findings) in [
        (CONFORMANT, 0, "conformant", 0),
        (INVALID, 1, "non-conformant", 3),
        ("not json\n", 1, "non-conformant", 1),
        (
            r#"{"openbindings":"0.3.0","operations":{}}"#,
            3,
            "unsupported",
            0,
        ),
        (
            r#"{"openbindings":"0.2.0","operations":{"op":{"$ref":"urn:op"}}}"#,
            4,
            "undetermined",
            1,
        ),
    ] {
        let files = Files::new(document);
        assert_eq!(
            files.ob(&["validate", "document"]).code,
            Some(status),
            "{document}"
        );

        let expected = format!("{{\"conclusion\":\"{conclusion}\",\"findings\":{findings}}}\n");
        files.groups(&[], &CALL).answered(&expected);
        // It has two members, so it is printed whole without the option too.
        files.groups(&["--json-answer"], &CALL).answered(&expected);

        let runtime = files.ob(&["--runtime-trial", "toolkit", "validate", "document"]);
        assert_eq!((runtime.code, runtime.out), (Some(0), expected));
        assert!(!files.path("state").exists());
    }
}

#[test]
fn an_invalid_document_is_judged_from_standard_input_and_from_json() {
    let files = Files::new(INVALID);
    let args = ["--groups-trial", "state", "--", "toolkit", "validate", "-"];
    let stdin = File::open(files.path("document")).unwrap();
    files.fed(&args, stdin.into()).answered(INVALID_ANSWER);

    files.write("document", json!({"document": INVALID}).to_string());
    files
        .groups(&["--json-input"], &CALL)
        .answered(INVALID_ANSWER);
}

/// What is no input of the operation is a failure, unlike a document that is
/// not conformant, and enters nothing.
#[test]
fn an_input_that_cannot_be_given_is_not_judged() {
    let files = Files::new(b"\xff");
    let run = files.groups(&[], &CALL);
    run.failed(2, "is not UTF-8; nothing ran");
    assert_eq!(run.steps(), "");
    let run = files.groups(&[], &["toolkit", "validate", "missing"]);
    run.failed(2, "cannot read missing");
    assert_eq!(run.steps(), "");

    // The document itself is not the operation's whole input.
    files.write("document", CONFORMANT);
    let run = files.groups(&["--json-input"], &CALL);
    run.failed(2, "the input does not satisfy its schema");
    assert_eq!(run.steps(), GRANTED);
}

#[test]
fn it_is_listed_beside_words_and_each_reaches_its_own_native() {
    let files = Files::new("b two\na\n");
    let catalogue = files.ob(&["--groups-trial", "state", "--catalogue"]);
    let report: Value = serde_json::from_str(&catalogue.out).unwrap();
    let toolkit = &report["groups"][1];
    assert_eq!(toolkit["name"], "toolkit");
    let commands = toolkit["commands"].as_array().unwrap();
    let listed: Vec<_> = commands
        .iter()
        .map(|entry| [&entry["name"], &entry["binding"]].map(|text| text.as_str().unwrap()))
        .collect();
    let bound = [["words", "declared"], ["validate", "declared"]];
    assert_eq!(listed[4..], bound);

    let help = files.groups(&[], &["toolkit", "validate", "--help"]);
    assert_eq!((help.code, &*help.trace), (Some(0), ""), "{}", help.err);
    for said in [
        "Operation: validateDocument\nPrimitive: document.validate\n",
        "Destination: ob:runtime-trial runtime validate -\n",
        "The input, as plain text",
    ] {
        assert!(help.out.contains(said), "{said:?} in {}", help.out);
    }

    let words = files.groups(&[], &["toolkit", "words", "document"]);
    assert_eq!((words.code, &*words.out), (Some(0), "3\n"), "{}", words.err);
    let (_, steps) = words.trace.split_once('\n').unwrap();
    let expected = "granted\tob:runtime-trial runtime count-words -\n\
                    selected\tcountWords.cli\n\
                    entered\tcount-words\n";
    assert_eq!(steps, expected);
}

/// A registration can be granted what it could before. The toolkit's own OBI
/// does not get it the primitive, and neither does a binding that goes there.
#[test]
fn a_registered_group_cannot_be_granted_it_or_bind_its_way_to_it() {
    let files = Files::new(CONFORMANT);
    let obi = files.ob(&["--groups-trial-export", "toolkit-obi"]);
    assert_eq!(obi.code, Some(0), "{}", obi.err);
    files.write("obi", &obi.out);
    let granted = |native: &str| {
        let row = json!({"name": "check", "operation": "validateDocument", "native": native});
        files.write("grants", json!({"expose": [row]}).to_string());
        files.groups(&[], &["toolkit", "register", "mine", "obi", "grants"])
    };
    for native in ["document.validate", "text.validate", "validate"] {
        granted(native).failed(3, "is not a primitive it can be granted");
    }
    assert!(!files.path("state").exists());

    assert_eq!(granted("text.count-words").code, Some(0));
    let run = files.groups(&[], &["mine", "check", "document"]);
    run.failed(3, "mine check did not complete");
    assert!(!run.trace.contains("entered\t"), "{}", run.trace);
}

/// The copy to register leaves the operation out, with its binding.
#[test]
fn the_application_copy_does_not_have_it() {
    let files = Files::new(CONFORMANT);
    for text in ["application-obi", "application-grants"] {
        let run = files.ob(&["--groups-trial-export", text]);
        assert_eq!(run.code, Some(0), "{}", run.err);
        let copy: Value = serde_json::from_str(&run.out).unwrap();
        for member in ["operations", "bindings"] {
            let entries = copy[member].as_object().into_iter().flatten();
            for (key, _) in entries {
                assert!(key.starts_with("countWords"), "{text}: {key}");
            }
        }
        assert!(!run.out.contains("document.validate"), "{}", run.out);
    }
}
