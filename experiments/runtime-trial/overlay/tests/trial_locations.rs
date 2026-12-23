//! PD-8 trial, gap G2: whether the trial tells a caller where a nested input
//! fails its schema, and by which keyword. One OBI file and one JSON input file
//! go to `ob validate -F json` and to `--groups-trial <state> --json-input`,
//! from one built ob. It tests an isolated prototype, not a feature of ob.
//!
//! The oracle is the path and keyword in the report of `ob validate`. With
//! [DETAIL] set, the trial has to name both on standard error, in any words and
//! any order. No other wording, line, column or offset of the two is compared.
//!
//! The trial names them only where [DETAIL] is `1`, so each test sets it for
//! the runs that need it and removes it from every other, whatever the test
//! process itself was given. Each fault is also run once without it, and then
//! the trial says only [GENERIC].
#![cfg(ob_runtime_trial)]
use serde_json::{Value, json};
use std::{
    fs,
    path::PathBuf,
    process::{Command, Stdio},
};

const OBI: &str = "obi.json";
const GRANTS: &str = "grants.json";
const INPUT: &str = "input.json";
const OPERATION: &str = "countWords";

/// The trial's private instrumentation, which is off unless it is `1`.
const DETAIL: &str = "OB_GROUPS_TRIAL_INPUT_DETAIL";
/// The trial's whole standard error for either fault without [DETAIL].
const GENERIC: &str = "error: mine words was not called: the input does not satisfy its schema\n";

/// Where a fault is and the keyword that failed. Neither keyword is a word
/// that a sentence would have by chance.
type Fault = (&'static str, &'static str);
const IN_AN_ARRAY: Fault = ("/request/parts/1/label", "minLength");
const IN_AN_OBJECT: Fault = ("/request/options/tags", "uniqueItems");

#[derive(Debug)]
struct Run {
    code: Option<i32>,
    out: String,
    err: String,
    /// What the trial says that it ran. `ob validate` writes none.
    trace: String,
}

struct Files(tempfile::TempDir);

impl Files {
    /// The OBI both routes read, registered in the trial as `mine`, and the
    /// one input file both are given.
    fn given(input: &Value) -> Self {
        let files = Self(tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap());
        let part = json!({
            "type": "object",
            "properties": {"label": {"type": "string", "minLength": 3}}
        });
        let options = json!({
            "type": "object",
            "properties": {"tags": {"type": "array", "uniqueItems": true}}
        });
        let request = json!({
            "type": "object",
            "required": ["text"],
            "properties": {
                "text": {"type": "string"},
                "parts": {"type": "array", "items": part},
                "options": options
            }
        });
        let obi = json!({
            "openbindings": "0.2.0",
            "operations": {
                OPERATION: {
                    "input": {
                        "type": "object",
                        "required": ["request"],
                        "properties": {"request": request}
                    },
                    "output": {
                        "type": "object",
                        "required": ["words"],
                        "properties": {"words": {"type": "integer"}}
                    }
                }
            },
            "sources": {
                "ob": {"kind": "ob.trial.cli@1", "data": {"program": "ob:runtime-trial"}}
            },
            "bindings": {
                "countWords.cli": {
                    "operation": OPERATION,
                    "source": "ob",
                    "data": {
                        "argv": ["runtime", "count-words", "-"],
                        "stdin": "/request/text",
                        "stdout": "words"
                    }
                }
            }
        });
        let row = json!({"name": "words", "operation": OPERATION, "native": "text.count-words"});
        files.write(OBI, &obi);
        files.write(GRANTS, &json!({"expose": [row]}));
        files.write(INPUT, input);
        let words = ["toolkit", "register", "mine", OBI, GRANTS];
        let run = files.ob(&[&["--groups-trial", "state", "--"][..], &words].concat());
        assert_eq!(run.code, Some(0), "{run:?}");
        files
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }

    fn write(&self, name: &str, value: &Value) {
        fs::write(self.path(name), value.to_string()).unwrap();
    }

    fn ob(&self, args: &[&str]) -> Run {
        self.run(args, false)
    }

    /// Run ob with [DETAIL] set only if `detail`, and never inherited.
    fn run(&self, args: &[&str], detail: bool) -> Run {
        let trace = self.path("trace");
        let mut command = Command::new(env!("CARGO_BIN_EXE_ob"));
        command
            .args(args)
            .current_dir(self.0.path())
            .env("NO_COLOR", "1")
            .env("OB_GROUPS_TRIAL_TRACE", &trace)
            .env_remove(DETAIL)
            .stdin(Stdio::null());
        if detail {
            command.env(DETAIL, "1");
        }
        for home in ["HOME", "OB_CONFIG_DIR", "XDG_CONFIG_HOME"] {
            command.env(home, self.path("absent"));
        }
        let run = command.output().unwrap();
        let lines = fs::read_to_string(&trace).unwrap_or_default();
        let _ = fs::remove_file(&trace);
        Run {
            code: run.status.code(),
            out: String::from_utf8(run.stdout).unwrap(),
            err: String::from_utf8(run.stderr).unwrap(),
            trace: lines,
        }
    }

    /// The status of `ob validate -F json` and its one result for the input.
    fn ordinary(&self) -> (Option<i32>, Value) {
        let input = format!("@{INPUT}");
        let args = ["validate", OBI, "--operation", OPERATION, "--input", &input];
        let run = self.ob(&[&args[..], &["-F", "json"]].concat());
        let report: Value = serde_json::from_str(&run.out).unwrap();
        let document = &report["documents"][0];
        assert_eq!(document["conclusion"], "conformant", "{report}");
        let results = document["results"].as_array().unwrap();
        assert_eq!(results.len(), 1, "{report}");
        (run.code, results[0].clone())
    }

    fn trial(&self, detail: bool) -> Run {
        let state = ["--groups-trial", "state", "--json-input", "--"];
        let args = [&state[..], &["mine", "words", INPUT]].concat();
        self.run(&args, detail)
    }
}

/// An input that satisfies the schema, whose text has two words.
fn valid() -> Value {
    json!({
        "request": {
            "text": "two words",
            "parts": [{"label": "first"}, {"label": "second"}],
            "options": {"tags": ["a", "b"]}
        }
    })
}

/// Whether `text` has `token` whole, and not as part of a longer path or word.
/// What surrounds it is the trial's to choose.
fn names(text: &str, token: &str) -> bool {
    let part = |c: char| c.is_ascii_alphanumeric() || "/_-~".contains(c);
    text.match_indices(token)
        .any(|(at, _)| !text[..at].ends_with(part) && !text[at + token.len()..].starts_with(part))
}

/// [valid] with `bad` in place of the value at the fault's path is refused by
/// both, and with [DETAIL] the trial names what the ordinary report does. It
/// does not name the `other` fault, which this input does not have. Without
/// [DETAIL] the same call is refused alike, and says only [GENERIC].
#[track_caller]
fn located(fault: Fault, bad: Value, other: Fault) {
    let mut input = valid();
    *input.pointer_mut(fault.0).expect("a value to replace") = bad;
    let files = Files::given(&input);

    let (code, result) = files.ordinary();
    assert_eq!(code, Some(1), "{result}");
    assert_eq!(result["outcome"], "fails", "{result}");
    let [problem] = result["problems"].as_array().unwrap().as_slice() else {
        panic!("one problem in {result}");
    };
    let path = problem["location"]["pointer"].as_str().unwrap();
    let keyword = problem["code"].as_str().unwrap();
    // The input has the one fault it was made to have.
    assert_eq!((path, keyword), fault, "{result}");

    // Nothing was answered or entered, whatever the trial says of it.
    let run = files.trial(true);
    assert!(run.code.is_some_and(|code| code != 0), "{run:?}");
    assert_eq!(run.out, "", "{run:?}");
    assert!(run.trace.starts_with("called\tmine\t"), "{run:?}");
    assert!(!run.trace.contains("entered\t"), "{run:?}");

    let missing: Vec<&str> = [path, keyword]
        .into_iter()
        .filter(|token| !names(&run.err, token))
        .collect();
    assert!(
        missing.is_empty(),
        "the trial does not name {missing:?}: {}",
        run.err
    );
    for token in [other.0, other.1] {
        assert!(!names(&run.err, token), "{token} in {}", run.err);
    }

    let default = files.trial(false);
    assert_eq!(default.err, GENERIC, "{default:?}");
    assert_eq!(default.code, run.code, "{default:?}");
    assert_eq!(default.out, "", "{default:?}");
    assert_eq!(default.trace, run.trace, "{default:?}");
}

#[test]
fn a_fault_in_an_array_item_is_located() {
    located(IN_AN_ARRAY, json!("x"), IN_AN_OBJECT);
}

#[test]
fn a_fault_in_a_nested_object_is_located() {
    located(IN_AN_OBJECT, json!(["a", "a"]), IN_AN_ARRAY);
}

/// The control: the same schema and route answer an input with neither fault.
#[test]
fn a_valid_nested_input_is_answered() {
    let files = Files::given(&valid());
    let (code, result) = files.ordinary();
    assert_eq!(code, Some(0), "{result}");
    assert_eq!(result["outcome"], "satisfies", "{result}");

    let run = files.trial(true);
    assert_eq!((run.code, &*run.err), (Some(0), ""), "{run:?}");
    let answer: Value = serde_json::from_str(&run.out).unwrap();
    assert_eq!(answer, json!(2));
    assert!(run.trace.contains("entered\tcount-words\n"), "{run:?}");
}
