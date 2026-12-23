//! PD-8 trial, gap G2: what a caller is told where an input fails an `anyOf`
//! or a `oneOf`, or is a whole value of the wrong type. One OBI file and one
//! JSON input file go to `ob validate -F json` and to `--groups-trial <state>
//! --json-input`, from one built ob. It tests an isolated prototype, not a
//! feature of ob, and does not say what either should supply.
//!
//! The two answer differently in kind. `ob validate` completes: it exits 1
//! and its report has a result, `fails`. The trial rejects the call: it exits
//! 2, prints no result and enters no native. With [DETAIL] set, its message
//! has the path and keyword of that result. It leaves out which alternative
//! they came from and whether another came as close, which `ob validate` has
//! in its message.
#![cfg(ob_runtime_trial)]
use serde_json::{Value, json};
use std::{
    fs,
    process::{Command, Stdio},
};

const OBI: &str = "obi.json";
const GRANTS: &str = "grants.json";
const INPUT: &str = "input.json";
const OPERATION: &str = "countWords";

/// The trial's private instrumentation, which is off unless it is `1`.
const DETAIL: &str = "OB_GROUPS_TRIAL_INPUT_DETAIL";
/// The trial's whole standard error for a refused input without [DETAIL].
const GENERIC: &str = "error: mine words was not called: the input does not satisfy its schema\n";
/// The whole standard error of `ob validate` for every failure here.
const HINT: &str = "hint: correct the input value at the reported location to meet the schema of \
                    countWords\n";

const GRANTED: &str = "granted\tob:runtime-trial runtime count-words -";
const SELECTED: &str = "selected\tcountWords.cli";
const ENTERED: &str = "entered\tcount-words";

#[derive(Debug)]
struct Run {
    code: Option<i32>,
    out: String,
    err: String,
    /// Written only by the trial.
    trace: String,
}

impl Run {
    /// The trial's route to `mine`, and then exactly `steps`.
    #[track_caller]
    fn traced(&self, steps: &[&str]) {
        let mut lines = self.trace.lines();
        let route = lines.next().expect("a route");
        assert!(route.starts_with("called\tmine\t"), "{self:?}");
        assert_eq!(lines.collect::<Vec<_>>(), steps, "{self:?}");
    }
}

struct Files(tempfile::TempDir);

impl Files {
    /// The OBI both routes read, registered in the trial as `mine`, and the
    /// one input file both are given. The members `any` and `one` have the
    /// same three alternatives, and an integer satisfies the last two.
    fn given(input: &Value) -> Self {
        let files = Self(tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap());
        let named = json!({
            "type": "object",
            "required": ["name"],
            "properties": {"name": {"type": "string"}}
        });
        let alternatives = json!([named, {"type": "integer"}, {"type": "number"}]);
        let obi = json!({
            "openbindings": "0.2.0",
            "operations": {
                OPERATION: {
                    "input": {
                        "type": "object",
                        "required": ["text"],
                        "properties": {
                            "text": {"type": "string"},
                            "any": {"anyOf": alternatives},
                            "one": {"oneOf": alternatives}
                        }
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
                        "stdin": "/text",
                        "stdout": "words"
                    }
                }
            }
        });
        let row = json!({"name": "words", "operation": OPERATION, "native": "text.count-words"});
        let grants = json!({"expose": [row]});
        for (name, value) in [(OBI, &obi), (GRANTS, &grants), (INPUT, input)] {
            fs::write(files.0.path().join(name), value.to_string()).unwrap();
        }
        let words = ["toolkit", "register", "mine", OBI, GRANTS];
        let run = files.ob(
            &[&["--groups-trial", "state", "--"][..], &words].concat(),
            false,
        );
        assert_eq!(run.code, Some(0), "{run:?}");
        files
    }

    /// Run ob with [DETAIL] set only if `detail`, and never inherited.
    fn ob(&self, args: &[&str], detail: bool) -> Run {
        let trace = self.0.path().join("trace");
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
            command.env(home, self.0.path().join("absent"));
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

    /// The run of `ob validate -F json`, and its one result for the input.
    #[track_caller]
    fn ordinary(&self) -> (Run, Value) {
        let input = format!("@{INPUT}");
        let args = ["validate", OBI, "--operation", OPERATION, "--input", &input];
        let run = self.ob(&[&args[..], &["-F", "json"]].concat(), false);
        let report: Value = serde_json::from_str(&run.out).unwrap();
        // The document is sound, so a failure is the value's.
        let document = &report["documents"][0];
        assert_eq!(document["conclusion"], "conformant", "{report}");
        let results = document["results"].as_array().unwrap();
        assert_eq!(results.len(), 1, "{report}");
        (run, results[0].clone())
    }

    fn trial(&self, detail: bool) -> Run {
        let state = ["--groups-trial", "state", "--json-input", "--"];
        let args = [&state[..], &["mine", "words", INPUT]].concat();
        self.ob(&args, detail)
    }
}

/// `ob validate` completes with a result that `input` fails, whose one problem
/// is this one. The trial rejects the call, with the general sentence and, only
/// if asked, the same path and keyword and nothing else.
#[track_caller]
fn fails(input: &Value, pointer: &str, keyword: &str, message: &str) {
    let files = Files::given(input);

    let (run, result) = files.ordinary();
    assert_eq!((run.code, &*run.err), (Some(1), HINT), "{result}");
    assert_eq!(result["outcome"], "fails", "{result}");
    let [problem] = result["problems"].as_array().unwrap().as_slice() else {
        panic!("one problem in {result}");
    };
    assert_eq!(problem["location"]["pointer"], pointer, "{result}");
    assert_eq!(problem["code"], keyword, "{result}");
    assert_eq!(problem["message"], message, "{result}");

    // The trial writes the root as `/`.
    let at = if pointer.is_empty() { "/" } else { pointer };
    let detailed = format!("{GENERIC}  at {at}: {keyword}\n");
    for (detail, said) in [(true, &*detailed), (false, GENERIC)] {
        let run = files.trial(detail);
        let given = (run.code, &*run.out, &*run.err);
        assert_eq!(given, (Some(2), "", said), "detail: {detail}");
        // Refused before a binding is selected.
        run.traced(&[GRANTED]);
    }
}

/// The first alternative reaches deepest into the value, so both routes give
/// its problem. Only `ob validate` says that it is one alternative's.
#[test]
fn the_closest_failing_alternative_is_located_and_only_ob_validate_names_it() {
    fails(
        &json!({"text": "two words", "any": {"name": 5}}),
        "/any/name",
        "type",
        "5 is not a string; in anyOf/0 at /any, the closest of 3 failing alternatives",
    );
    fails(
        &json!({"text": "two words", "one": {"name": 5}}),
        "/one/name",
        "type",
        "5 is not a string; in oneOf/0 at /one, the closest of 3 failing alternatives",
    );
}

/// No alternative is closer than another, and the first is given. The trial's
/// line is the one it would have for a member with a single type.
#[test]
fn equally_close_alternatives_are_told_apart_from_one_type_only_by_ob_validate() {
    fails(
        &json!({"text": "two words", "any": true}),
        "/any",
        "type",
        "true is not an object; in anyOf/0 at /any, one of 3 failing alternatives",
    );
}

/// The value fails by satisfying too much. Both name `oneOf` itself, and only
/// `ob validate` says which alternatives it satisfies.
#[test]
fn a_one_of_satisfied_twice_is_named_by_its_own_keyword() {
    fails(
        &json!({"text": "two words", "one": 1}),
        "/one",
        "oneOf",
        "the value satisfies oneOf/1 and oneOf/2, and must satisfy only one",
    );
}

/// The file is well-formed JSON, and its whole value is a string where the
/// operation takes an object. Neither route takes it for the text to count.
#[test]
fn a_whole_value_of_the_wrong_type_fails_at_the_root() {
    fails(
        &json!("two words"),
        "",
        "type",
        "the string is not an object",
    );
}

/// The controls: the same schema and route, with [DETAIL] set. An integer
/// satisfies two alternatives, which `anyOf` allows and `oneOf` does not.
#[test]
fn inputs_that_satisfy_their_alternatives_are_answered() {
    for input in [
        json!({"text": "two words", "any": {"name": "a"}}),
        json!({"text": "two words", "any": 1}),
        json!({"text": "two words", "one": {"name": "a"}}),
        json!({"text": "two words", "one": 1.5}),
    ] {
        let files = Files::given(&input);
        let (run, result) = files.ordinary();
        assert_eq!((run.code, &*run.err), (Some(0), ""), "{input}: {result}");
        assert_eq!(result["outcome"], "satisfies", "{input}: {result}");

        let run = files.trial(true);
        let given = (run.code, &*run.out, &*run.err);
        assert_eq!(given, (Some(0), "2\n", ""), "{input}");
        run.traced(&[GRANTED, SELECTED, ENTERED]);
    }
}
