//! PD-8 trial, gap G2: whether the trial tells a caller where a nested input
//! fails its schema, and by which keyword. One OBI file and one JSON input file
//! go to `ob validate -F json` and to `--groups-trial <state> --json-input`,
//! from one built ob. It tests an isolated prototype, not a feature of ob.
//!
//! The oracle is the path and keyword in the report of `ob validate`. With
//! [DETAIL] set, the trial has to say [GENERIC] and then name both on standard
//! error, in any words and any order. Where an input has several faults or
//! lacks a member, each fault also has to have one line of its own. No other
//! wording, line, column or offset of the two is compared.
//!
//! The trial names them only where [DETAIL] is `1`, so each test sets it for
//! the runs that need it and removes it from every other, whatever the test
//! process itself was given. Each fault is also run without it and with each
//! other value in [OFF], and then the trial says only [GENERIC].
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
/// The one value that selects the detail.
const ON: Option<&str> = Some("1");
/// [DETAIL] unset, and values that do not select the detail.
const OFF: [Option<&str>; 4] = [None, Some(""), Some("0"), Some("true")];
/// The trial's whole standard error for any fault here without the detail, and
/// what comes before the detail with it.
const GENERIC: &str = "error: mine words was not called: the input does not satisfy its schema\n";
/// The trial's exit status for any fault here, with the detail or without it.
const NOT_CALLED: i32 = 2;

/// Where a fault is and the keyword that failed.
type Fault = (&'static str, &'static str);
/// Neither of these two keywords is a word that a sentence would have by chance.
const IN_AN_ARRAY: Fault = ("/request/parts/1/label", "minLength");
const IN_AN_OBJECT: Fault = ("/request/options/tags", "uniqueItems");
/// A second item that fails by the same keyword, so that only the path tells
/// it from [IN_AN_ARRAY].
const IN_ANOTHER_ITEM: Fault = ("/request/parts/0/label", "minLength");
/// A missing member is a fault of the object that lacks it.
const NO_TEXT: Fault = ("/request", "required");
const NO_REQUEST: Fault = ("", "required");
/// Every fault an input here can have. [located_each] holds a run to not
/// naming the others.
const FAULTS: [Fault; 5] = [
    IN_AN_ARRAY,
    IN_AN_OBJECT,
    IN_ANOTHER_ITEM,
    NO_TEXT,
    NO_REQUEST,
];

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
        self.run(args, None)
    }

    /// Run ob with [DETAIL] as `detail` gives it, or unset, and never inherited.
    fn run(&self, args: &[&str], detail: Option<&str>) -> Run {
        let trace = self.path("trace");
        let mut command = Command::new(env!("CARGO_BIN_EXE_ob"));
        command
            .args(args)
            .current_dir(self.0.path())
            .env("NO_COLOR", "1")
            .env("OB_GROUPS_TRIAL_TRACE", &trace)
            .env_remove(DETAIL)
            .stdin(Stdio::null());
        if let Some(value) = detail {
            command.env(DETAIL, value);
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

    fn trial(&self, detail: Option<&str>) -> Run {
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

/// [valid] with `bad` in place of the value at the path of each fault.
#[track_caller]
fn spoiled(faults: &[(Fault, Value)]) -> Value {
    let mut input = valid();
    for ((path, _), bad) in faults {
        *input.pointer_mut(path).expect("a value to replace") = bad.clone();
    }
    input
}

/// `input` is refused by both routes, and by `ob validate` for exactly `faults`
/// in any order. With [DETAIL] [ON] the trial says [GENERIC] first. With
/// [DETAIL] any of [OFF] the same call is refused alike, and says only
/// [GENERIC]. The one result of `ob validate` is returned, and then what the
/// trial says after [GENERIC], which is the caller's to check.
#[track_caller]
fn refused(input: &Value, faults: &[Fault]) -> (Value, String) {
    let files = Files::given(input);
    let (code, result) = files.ordinary();
    assert_eq!(code, Some(1), "{result}");
    assert_eq!(result["outcome"], "fails", "{result}");
    let mut reported: Vec<(&str, &str)> = Vec::new();
    for problem in result["problems"].as_array().unwrap() {
        let path = problem["location"]["pointer"].as_str().unwrap();
        reported.push((path, problem["code"].as_str().unwrap()));
    }
    reported.sort_unstable();
    let mut expected = faults.to_vec();
    expected.sort_unstable();
    // The input has the faults it was made to have, and no more.
    assert_eq!(reported, expected, "{result}");

    // Nothing was answered or entered, whatever the trial says of it.
    let run = files.trial(ON);
    assert_eq!(run.code, Some(NOT_CALLED), "{run:?}");
    assert_eq!(run.out, "", "{run:?}");
    assert!(run.trace.starts_with("called\tmine\t"), "{run:?}");
    assert!(!run.trace.contains("entered\t"), "{run:?}");

    let Some(detail) = run.err.strip_prefix(GENERIC) else {
        panic!("the general sentence does not come first: {run:?}");
    };
    let detail = detail.to_owned();

    for off in OFF {
        let general = files.trial(off);
        assert_eq!(general.err, GENERIC, "{off:?}: {general:?}");
        assert_eq!(general.code, Some(NOT_CALLED), "{off:?}: {general:?}");
        assert_eq!(general.out, "", "{off:?}: {general:?}");
        assert_eq!(general.trace, run.trace, "{off:?}: {general:?}");
    }
    (result, detail)
}

/// [valid] with `bad` at the fault's path is [refused] for that fault alone,
/// and the trial names what the ordinary report does. It does not name the
/// `other` fault, which this input does not have.
#[track_caller]
fn located(fault: Fault, bad: Value, other: Fault) {
    let (_, detail) = refused(&spoiled(&[(fault, bad)]), &[fault]);
    let missing: Vec<&str> = [fault.0, fault.1]
        .into_iter()
        .filter(|token| !names(&detail, token))
        .collect();
    assert!(
        missing.is_empty(),
        "the trial does not name {missing:?}: {detail}"
    );
    for token in [other.0, other.1] {
        assert!(!names(&detail, token), "{token} in {detail}");
    }
}

/// `input` is [refused] for exactly `faults`, and the trial gives each fault
/// one line, which has its path and its keyword and no other fault's. The one
/// result of `ob validate` is returned.
#[track_caller]
fn located_each(input: &Value, faults: &[Fault]) -> Value {
    let (result, detail) = refused(input, faults);
    for fault in FAULTS {
        // ob's text shows the root, whose pointer is empty, as `/`.
        let path = if fault.0.is_empty() { "/" } else { fault.0 };
        let lines: Vec<&str> = detail.lines().filter(|line| names(line, path)).collect();
        if !faults.contains(&fault) {
            assert!(lines.is_empty(), "{path} in {detail}");
            continue;
        }
        let [line] = lines.as_slice() else {
            panic!("one line for {path} in {detail}");
        };
        for (_, keyword) in FAULTS {
            assert_eq!(names(line, keyword), keyword == fault.1, "{line}");
        }
    }
    result
}

#[test]
fn a_fault_in_an_array_item_is_located() {
    located(IN_AN_ARRAY, json!("x"), IN_AN_OBJECT);
}

#[test]
fn a_fault_in_a_nested_object_is_located() {
    located(IN_AN_OBJECT, json!(["a", "a"]), IN_AN_ARRAY);
}

#[test]
fn two_faults_of_different_kinds_are_both_located() {
    let input = spoiled(&[(IN_AN_ARRAY, json!("x")), (IN_AN_OBJECT, json!(["a", "a"]))]);
    located_each(&input, &[IN_AN_ARRAY, IN_AN_OBJECT]);
}

#[test]
fn one_fault_in_two_array_items_is_located_in_each() {
    let input = spoiled(&[(IN_AN_ARRAY, json!("x")), (IN_ANOTHER_ITEM, json!("y"))]);
    located_each(&input, &[IN_AN_ARRAY, IN_ANOTHER_ITEM]);
}

/// A missing member is located at the object without it, and the two objects
/// here are told apart. Only the ordinary report is held to naming the member.
#[test]
fn a_missing_member_is_located_at_its_object() {
    for (object, member, fault) in [("/request", "text", NO_TEXT), ("", "request", NO_REQUEST)] {
        let mut input = valid();
        let members = input.pointer_mut(object).unwrap().as_object_mut().unwrap();
        assert!(members.remove(member).is_some());
        let result = located_each(&input, &[fault]);
        let message = result["problems"][0]["message"].as_str().unwrap();
        assert!(names(message, member), "{member} in {message}");
    }
}

/// The control: the same schema and route answer an input with no fault.
#[test]
fn a_valid_nested_input_is_answered() {
    let files = Files::given(&valid());
    let (code, result) = files.ordinary();
    assert_eq!(code, Some(0), "{result}");
    assert_eq!(result["outcome"], "satisfies", "{result}");

    let run = files.trial(ON);
    assert_eq!((run.code, &*run.err), (Some(0), ""), "{run:?}");
    let answer: Value = serde_json::from_str(&run.out).unwrap();
    assert_eq!(answer, json!(2));
    assert!(run.trace.contains("entered\tcount-words\n"), "{run:?}");
}
