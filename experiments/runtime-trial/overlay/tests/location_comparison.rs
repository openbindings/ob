//! PD-8 trial, gap G2 of AC14-MAP.md: what a caller is told of an input that
//! does not satisfy its operation's schema. One OBI file and one JSON input
//! file go to `--groups-trial <state> --json-input -- mine words` and to
//! `ob validate --operation countWords --input @<file>`, from one built ob.
//!
//! It records what each supplies and what it leaves out, and does not say
//! which there should be. It tests an isolated prototype, not a feature of ob.
//!
//! | Supplied for each fault | `ob validate`          | Trial             |
//! | ----------------------- | ---------------------- | ----------------- |
//! | Exit status             | 1                      | 2                 |
//! | Message                 | one for each fault     | one for them all  |
//! | Path into the input     | JSON and text          | omitted           |
//! | Line, column and offset | JSON only              | omitted           |
//! | Schema keyword          | JSON (`code`) and text | omitted           |
//! | Rule identifier         | omitted                | omitted           |
//!
//! The rules are OBI-01 and those after it, which are a document's. The
//! keyword is what `ob validate` gives of a value, and is not one of them.
#![cfg(ob_runtime_trial)]
use serde_json::{Value, json};
use std::{
    fs,
    path::PathBuf,
    process::{Command, Stdio},
};

const OBI: &str = "obi";
const INPUT: &str = "input.json";
const OPERATION: &str = "countWords";
/// The trial's options: its JSON input alone, and with its JSON answer.
const OPTIONS: [&[&str]; 2] = [&["--json-input"], &["--json-input", "--json-answer"]];

const CALLED: &str = "called\tmine\trevision 1\tcountWords\ttext.count-words\t";
const GRANTED: &str = "granted\tob:runtime-trial runtime count-words -";
const SELECTED: &str = "selected\tcountWords.cli";
const ENTERED: &str = "entered\tcount-words";

/// The trial's whole standard error for every fault here.
const TRIAL_SAID: &str =
    "error: mine words was not called: the input does not satisfy its schema\n";
/// The whole standard error of `ob validate` for every fault here.
const ORDINARY_SAID: &str = "hint: correct the input value at the reported location to meet \
                             the schema of countWords\n";

struct Fault {
    name: &'static str,
    input: &'static str,
    /// Where `ob validate` says the fault is, all on line 1.
    pointer: &'static str,
    offset: usize,
    /// The JSON Schema keyword that failed.
    code: &'static str,
    message: &'static str,
}

const FAULTS: [Fault; 3] = [
    // The place is the object that lacks the member.
    Fault {
        name: "missing member",
        input: "{}",
        pointer: "",
        offset: 0,
        code: "required",
        message: r#""text" is missing"#,
    },
    Fault {
        name: "wrong type",
        input: r#"{"text":5}"#,
        pointer: "/text",
        offset: 8,
        code: "type",
        message: "5 is not a string",
    },
    // The place is the extra member's value, not its name.
    Fault {
        name: "extra member",
        input: r#"{"text":"a","more":1}"#,
        pointer: "/more",
        offset: 19,
        code: "additionalProperties",
        message: r#"member "more" is not allowed"#,
    },
];

#[derive(Debug, PartialEq, Eq)]
struct Run {
    code: Option<i32>,
    out: String,
    err: String,
    /// Written only by the trial.
    trace: Vec<String>,
}

impl Run {
    #[track_caller]
    fn gave(&self, code: i32, out: &str, err: &str) {
        let given = (self.code, &*self.out, &*self.err);
        assert_eq!(given, (Some(code), out, err));
    }

    /// The trace is the route to `mine` and then exactly `steps`.
    #[track_caller]
    fn traced(&self, steps: &[&str]) {
        let (route, rest) = self.trace.split_first().expect("a route");
        assert!(route.starts_with(CALLED), "{route}");
        assert_eq!(rest, steps);
    }
}

struct Files(tempfile::TempDir);

impl Files {
    /// The OBI both routes read, registered in the trial as `mine`.
    fn registered() -> Self {
        let files = Self(tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap());
        let obi = json!({
            "openbindings": "0.2.0",
            "operations": {
                OPERATION: {
                    "input": {
                        "type": "object",
                        "required": ["text"],
                        "properties": {"text": {"type": "string"}},
                        "additionalProperties": false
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
        files.write(OBI, &obi.to_string());
        files.write("grants", &json!({"expose": [row]}).to_string());
        let words = ["toolkit", "register", "mine", OBI, "grants"];
        let run = files.ob(&[&["--groups-trial", "state", "--"][..], &words].concat());
        run.gave(0, "registered mine at revision 1\n", "");
        files
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }

    fn write(&self, name: &str, text: &str) {
        fs::write(self.path(name), text).unwrap();
    }

    fn ob(&self, args: &[&str]) -> Run {
        let trace = self.path("trace");
        let run = Command::new(env!("CARGO_BIN_EXE_ob"))
            .args(args)
            .current_dir(self.0.path())
            .env("NO_COLOR", "1")
            .env("OB_CONFIG_DIR", self.path("config"))
            .env("OB_GROUPS_TRIAL_TRACE", &trace)
            .env_remove("OB_GROUPS_TRIAL_INPUT_DETAIL")
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let lines = fs::read_to_string(&trace).unwrap_or_default();
        let _ = fs::remove_file(&trace);
        Run {
            code: run.status.code(),
            out: String::from_utf8(run.stdout).unwrap(),
            err: String::from_utf8(run.stderr).unwrap(),
            trace: lines.lines().map(str::to_owned).collect(),
        }
    }

    fn trial(&self, options: &[&str]) -> Run {
        let words = ["--", "mine", "words", INPUT];
        self.ob(&[&["--groups-trial", "state"][..], options, &words].concat())
    }

    fn ordinary(&self, format: &[&str]) -> Run {
        let input = format!("@{INPUT}");
        let args = ["validate", OBI, "--operation", OPERATION, "--input", &input];
        self.ob(&[&args[..], format].concat())
    }

    /// `ob validate -F json`, its report parsed.
    fn reported(&self) -> (Run, Value) {
        let run = self.ordinary(&["-F", "json"]);
        let report = serde_json::from_str(&run.out).unwrap();
        (run, report)
    }
}

/// The whole report of `ob validate -F json` with this one result.
fn report(result: Value) -> Value {
    json!({
        "formatVersion": 1,
        "documents": [{
            "document": OBI,
            "conclusion": "conformant",
            "operation": OPERATION,
            "identifiedBy": "key",
            "results": [result]
        }],
        "warnings": []
    })
}

#[test]
fn a_valid_input_is_accepted_by_both() {
    let files = Files::registered();
    files.write(INPUT, r#"{"text":"a b"}"#);

    for (options, out) in OPTIONS.into_iter().zip(["2\n", "{\"words\":2}\n"]) {
        let run = files.trial(options);
        run.gave(0, out, "");
        run.traced(&[GRANTED, SELECTED, ENTERED]);
    }

    let (run, given) = files.reported();
    assert_eq!((run.code, &*run.err), (Some(0), ""), "{given}");
    let result = json!({"side": "input", "index": 0, "outcome": "satisfies"});
    assert_eq!(given, report(result));
    let said = "countWords\n  input 1    satisfies\n";
    files.ordinary(&[]).gave(0, said, "");
}

/// Everything `ob validate` supplies of each fault, by the whole of what it
/// writes.
#[test]
fn ob_validate_places_each_fault_and_names_no_rule() {
    let files = Files::registered();
    for fault in &FAULTS {
        let name = fault.name;
        files.write(INPUT, fault.input);

        let (run, given) = files.reported();
        assert_eq!((run.code, &*run.err), (Some(1), ORDINARY_SAID), "{name}");
        let problem = json!({
            "location": {
                "pointer": fault.pointer,
                "line": 1,
                "column": fault.offset + 1,
                "offset": fault.offset
            },
            "code": fault.code,
            "message": fault.message
        });
        let result = json!({
            "side": "input", "index": 0, "outcome": "fails", "problems": [problem]
        });
        // Whole, so there is no `rule` member in it.
        assert_eq!(given, report(result), "{name}");

        // The path and the offset reach the same value of the input.
        let whole: Value = serde_json::from_str(fault.input).unwrap();
        let at: Value = serde_json::from_str(match fault.pointer {
            "" => fault.input,
            _ => &fault.input[fault.offset..fault.input.len() - 1],
        })
        .unwrap();
        assert_eq!(whole.pointer(fault.pointer), Some(&at), "{name}");

        // Text writes the root as `/`, and has no line, column or offset.
        let at = if fault.pointer.is_empty() {
            "/"
        } else {
            fault.pointer
        };
        let said = format!(
            "countWords\n  input 1    fails\n             at {at}: {}: {}\n",
            fault.code, fault.message
        );
        files.ordinary(&[]).gave(1, &said, ORDINARY_SAID);
    }
}

/// The trial's whole output is one sentence that is the same for every fault,
/// so nothing in it tells one from another. Each fact `ob validate` supplies
/// is printed with the label `omitted`, for a run with `--nocapture`.
#[test]
fn the_trial_says_the_same_of_every_fault() {
    let files = Files::registered();
    for fault in &FAULTS {
        let name = fault.name;
        files.write(INPUT, fault.input);
        for options in OPTIONS {
            // The JSON answer has no form for this: standard output is empty.
            let run = files.trial(options);
            run.gave(2, "", TRIAL_SAID);
            // The input is refused before a binding is selected.
            run.traced(&[GRANTED]);
        }

        let (ordinary, given) = files.reported();
        let problem = &given["documents"][0]["results"][0]["problems"][0];
        let location = &problem["location"];
        println!("{name}: status: ob validate {:?}, trial 2", ordinary.code);
        println!("{name}: trial message: {}", TRIAL_SAID.trim_end());
        for (fact, value) in [
            ("path", &location["pointer"]),
            ("line", &location["line"]),
            ("column", &location["column"]),
            ("offset", &location["offset"]),
            ("schema keyword", &problem["code"]),
            ("message for this fault", &problem["message"]),
        ] {
            assert!(!value.is_null(), "{name}: {fact} in {given}");
            println!("{name}: {fact}: ob validate {value}, trial omitted");
        }
        assert!(problem.get("rule").is_none(), "{name}: {given}");
        println!("{name}: rule identifier: ob validate omitted, trial omitted");
    }
}
