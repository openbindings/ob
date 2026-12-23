//! PD-8 trial, gap G2: whether member names that a JSON Pointer or a byte
//! count could garble are told alike by `ob validate -F json` and by a named
//! group with [DETAIL] set. One OBI file and one JSON input file of several
//! lines go to both, from one built ob. It tests an isolated prototype, not a
//! feature of ob.
//!
//! Both give the path into the value. The path into the schema is a different
//! one, had here from the evaluator itself, and neither gives it. Line, column
//! and offset are `ob validate`'s alone and mean what `tests/validate.rs` has
//! them mean: where the value starts, in characters from 1 for a column and in
//! bytes from 0 for an offset.
#![cfg(ob_runtime_trial)]
use ob_validate::{document_limits, verdict};
use openbindings::{ExternalSchemas, JsonValue, ValueOutcome};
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
/// The trial's whole standard error for any fault without [DETAIL].
const GENERIC: &str = "error: mine words was not called: the input does not satisfy its schema\n";

/// The control, written to the file as it is here.
const VALID: &str = r#"{
  "request": {
    "text": "two words",
    "options": {
      "straße": "valid",
      "in/out~": [1, 2]
    }
  }
}
"#;

/// [VALID] with one value replaced by one that fails.
struct Fault {
    good: &'static str,
    /// It is in the input once.
    bad: &'static str,
    /// The path into the value, as a JSON Pointer.
    value: &'static str,
    /// The path into the OBI, which ends at the keyword.
    schema: &'static str,
    keyword: &'static str,
}

const NON_ASCII: Fault = Fault {
    good: r#""valid""#,
    bad: r#""x""#,
    value: "/request/options/straße",
    schema: "/operations/countWords/input/properties/request/properties/options/properties/straße/minLength",
    keyword: "minLength",
};
const SLASH_AND_TILDE: Fault = Fault {
    good: "[1, 2]",
    bad: "[1, 1]",
    value: "/request/options/in~1out~0",
    schema: "/operations/countWords/input/properties/request/properties/options/properties/in~1out~0/uniqueItems",
    keyword: "uniqueItems",
};

fn obi() -> Value {
    let options = json!({
        "type": "object",
        "properties": {
            "straße": {"type": "string", "minLength": 3},
            "in/out~": {"type": "array", "uniqueItems": true}
        }
    });
    let request = json!({
        "type": "object",
        "required": ["text"],
        "properties": {"text": {"type": "string"}, "options": options}
    });
    json!({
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
    })
}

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
    fn given(input: &str) -> Self {
        let files = Self(tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap());
        let row = json!({"name": "words", "operation": OPERATION, "native": "text.count-words"});
        files.write(OBI, &obi().to_string());
        files.write(GRANTS, &json!({"expose": [row]}).to_string());
        files.write(INPUT, input);
        let words = ["toolkit", "register", "mine", OBI, GRANTS];
        let args = [&["--groups-trial", "state", "--"][..], &words].concat();
        let run = files.ob(&args, false);
        assert_eq!(run.code, Some(0), "{run:?}");
        files
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }

    fn write(&self, name: &str, text: &str) {
        fs::write(self.path(name), text).unwrap();
    }

    /// Run ob with [DETAIL] set only if `detail`, and never inherited.
    fn ob(&self, args: &[&str], detail: bool) -> Run {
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

    /// `ob validate -F json`, and its one result for the input.
    fn ordinary(&self) -> (Run, Value) {
        let input = format!("@{INPUT}");
        let args = ["validate", OBI, "--operation", OPERATION, "--input", &input];
        let run = self.ob(&[&args[..], &["-F", "json"]].concat(), false);
        let report: Value = serde_json::from_str(&run.out).unwrap();
        let results = report["documents"][0]["results"].as_array().unwrap();
        assert_eq!(results.len(), 1, "{report}");
        let result = results[0].clone();
        (run, result)
    }

    fn trial(&self, detail: bool) -> Run {
        let state = ["--groups-trial", "state", "--json-input", "--"];
        let args = [&state[..], &["mine", "words", INPUT]].concat();
        self.ob(&args, detail)
    }
}

/// The evaluator's own paths for the input's one problem: into the value, and
/// into the OBI.
fn evaluated(input: &str) -> [String; 2] {
    let document = document_limits::validate(obi().to_string().as_bytes())
        .ok()
        .and_then(|validation| validation.conformant())
        .expect("a conformant OBI");
    let operation = document.operation(OPERATION).unwrap();
    let prepared = verdict::prepare(operation.input(), &ExternalSchemas::default());
    let Some(Ok(prepared)) = prepared else {
        panic!("the input schema is prepared");
    };
    let outcome = prepared.explain(&JsonValue::parse(input).unwrap());
    let ValueOutcome::Fails { problems, .. } = outcome else {
        panic!("the input fails");
    };
    assert_eq!(problems.len(), 1);
    let problem = &problems[0];
    [
        problem.instance.to_string(),
        problem.schema.pointer.to_string(),
    ]
}

#[track_caller]
fn told_alike(fault: &Fault) {
    let input = VALID.replace(fault.good, fault.bad);
    assert_eq!(input.matches(fault.bad).count(), 1, "{input}");

    // Each path reaches its own end in its own text, and nothing in the other.
    assert_eq!(evaluated(&input), [fault.value, fault.schema]);
    let (obi, value): (Value, Value) = (obi(), serde_json::from_str(&input).unwrap());
    let bad: Value = serde_json::from_str(fault.bad).unwrap();
    assert_eq!(value.pointer(fault.value), Some(&bad));
    assert!(obi.pointer(fault.schema).is_some());
    assert!(obi.pointer(fault.value).is_none());
    assert!(value.pointer(fault.schema).is_none());

    let files = Files::given(&input);
    let (run, result) = files.ordinary();
    assert_eq!(run.code, Some(1), "{run:?}");
    assert_eq!(result["outcome"], "fails", "{result}");
    let [problem] = result["problems"].as_array().unwrap().as_slice() else {
        panic!("one problem in {result}");
    };
    let offset = input.find(fault.bad).unwrap();
    let before = &input[..offset];
    let line = before.rsplit('\n').next().unwrap();
    let location = json!({
        "pointer": fault.value,
        "line": before.matches('\n').count() + 1,
        "column": line.chars().count() + 1,
        "offset": offset
    });
    assert_eq!(problem["location"], location, "{result}");
    assert_eq!(problem["code"], fault.keyword, "{result}");
    assert!(!run.out.contains("/properties/"), "{run:?}");

    // The whole of what the trial says, so it has no schema path and no line,
    // column or offset either.
    let detailed = files.trial(true);
    let path = problem["location"]["pointer"].as_str().unwrap();
    let keyword = problem["code"].as_str().unwrap();
    let said = format!("{GENERIC}  at {path}: {keyword}\n");
    let default = files.trial(false);
    for (run, said) in [(&detailed, &*said), (&default, GENERIC)] {
        let given = (run.code, &*run.out, &*run.err);
        assert_eq!(given, (Some(2), "", said));
        assert!(run.trace.starts_with("called\tmine\t"), "{run:?}");
        assert!(!run.trace.contains("entered\t"), "{run:?}");
    }
}

#[test]
fn a_fault_under_a_non_ascii_name_is_told_alike() {
    told_alike(&NON_ASCII);
}

#[test]
fn a_fault_under_a_name_with_a_slash_and_a_tilde_is_told_alike() {
    told_alike(&SLASH_AND_TILDE);
}

/// The control: the same names, schema and routes with neither fault.
#[test]
fn a_valid_input_with_both_names_is_accepted_by_both() {
    let files = Files::given(VALID);
    let (run, result) = files.ordinary();
    assert_eq!(run.code, Some(0), "{run:?}");
    assert_eq!(result["outcome"], "satisfies", "{result}");

    let run = files.trial(true);
    let given = (run.code, &*run.out, &*run.err);
    assert_eq!(given, (Some(0), "2\n", ""));
    assert!(run.trace.contains("entered\tcount-words\n"), "{run:?}");
}
