//! PD-8 trial, gap G1: a value whose schema cannot decide it, beside one that
//! satisfies its schema and one that fails it, each given to `ob validate` and
//! to a registered command of the same built ob, as input and as output. It
//! tests an isolated prototype, not a feature of ob.
//!
//! G1 was a defect of the trial: it reported an undecided value as one that
//! fails its schema, which `ob validate` does not. The trial now says that the
//! value could not be decided, and still refuses it.
//!
//! Three tests, which say different things. All three are expected to pass, and
//! a failure of any is a regression:
//!
//! - `ordinary_validation_...` is the control: each OBI conforms, and each
//!   value has the outcome its case names. If it fails, the others show nothing.
//! - `historical_...` is named for that past defect, but asserts what the trial
//!   does now: the exact status, output, message and steps for each value.
//! - `intended_parity_...` is AC-14's comparison with the working CLI: what
//!   `ob validate` keeps apart, the trial keeps apart. It asks for no status and
//!   no wording, so it would also pass if the trial accepted an undecided value.
//!   `historical_...` is what rules that out, so run the two together.
//!
//! Nothing is fetched. The one external reference is never followed, and the
//! proxies named to every run are closed ports in case it were.
#![cfg(ob_runtime_trial)]
use serde_json::{Value, json};
use std::{
    fs,
    path::PathBuf,
    process::{Command, Stdio},
};

const TEXT: &str = "b\na\n";
const SORTED: &str = "a\nb\n";
const EXTERNAL: &str = "https://example.com/thing.json";

const CALLED: &str = "called\tmine\trevision 1\tsortLines\ttext.sort-lines\t";
const GRANTED: &str = "granted\tob:runtime-trial runtime sort-lines -";
const SELECTED: &str = "selected\tsortLines.cli";
const ENTERED: &str = "entered\tsort-lines";
const INPUT_REFUSED: &str =
    "error: mine sort was not called: the input does not satisfy its schema\n";
const OUTPUT_REFUSED: &str = "error: mine sort ran, but its answer is unusable: \
                              it does not satisfy the output schema\n";
const INPUT_UNDECIDED: &str = "error: mine sort was not called: \
                               whether the input satisfies its schema could not be decided\n";
const OUTPUT_UNDECIDED: &str = "error: mine sort ran, but its answer is unusable: \
                                whether it satisfies the output schema could not be decided\n";

/// One schema for the text on one side, and a text for the command. The other
/// side takes any string.
struct Case {
    name: &'static str,
    side: &'static str,
    schema: Value,
    text: &'static str,
    /// What `ob validate` calls the value, and its exit status.
    outcome: &'static str,
    status: i32,
    /// Its `reason`, its `code` and the code of its first problem.
    why: [Option<&'static str>; 3],
}

fn cases() -> Vec<Case> {
    let mut cases = Vec::new();
    for side in ["input", "output"] {
        let known = json!({"type": "string", "minLength": 1});
        cases.extend([
            Case {
                name: "satisfies",
                side,
                schema: known.clone(),
                text: TEXT,
                outcome: "satisfies",
                status: 0,
                why: [None; 3],
            },
            // No lines sort to an empty text, so either side can refuse it.
            Case {
                name: "fails",
                side,
                schema: known,
                text: "",
                outcome: "fails",
                status: 1,
                why: [None, None, Some("minLength")],
            },
            // The schema is prepared, and evaluating it gives no verdict.
            Case {
                name: "external",
                side,
                schema: json!({"$ref": EXTERNAL}),
                text: TEXT,
                outcome: "no-verdict",
                status: 4,
                why: [
                    Some("resource-unavailable"),
                    Some("resource-unavailable"),
                    None,
                ],
            },
            // Not a no-verdict but a word of its own, and not a failure either.
            Case {
                name: "pattern",
                side,
                schema: json!({"type": "string", "pattern": "\\p{Foo}"}),
                text: TEXT,
                outcome: "undefined",
                status: 4,
                why: [None, Some("invalid-pattern"), None],
            },
        ]);
    }
    cases
}

impl Case {
    fn label(&self) -> String {
        format!("{} {}", self.side, self.name)
    }

    fn obi(&self) -> Value {
        let object = |member: &str| {
            json!({
                "type": "object",
                "required": [member],
                "properties": {member: {"type": "string"}},
                "additionalProperties": false
            })
        };
        let mut obi = json!({
            "openbindings": "0.2.0",
            "operations": {
                "sortLines": {"input": object("text"), "output": object("sorted")}
            },
            "sources": {
                "ob": {"kind": "ob.trial.cli@1", "data": {"program": "ob:runtime-trial"}}
            },
            "bindings": {
                "sortLines.cli": {
                    "operation": "sortLines",
                    "source": "ob",
                    "data": {
                        "argv": ["runtime", "sort-lines", "-"],
                        "stdin": "/text",
                        "stdout": "sorted"
                    }
                }
            }
        });
        let schema = &mut obi["operations"]["sortLines"][self.side];
        schema["properties"][self.member()] = self.schema.clone();
        obi
    }

    fn member(&self) -> &'static str {
        if self.side == "input" {
            "text"
        } else {
            "sorted"
        }
    }

    /// The value judged: the input that the text becomes, or the answer to it.
    fn value(&self) -> Value {
        let text = match self.side {
            "output" if self.text == TEXT => SORTED,
            _ => self.text,
        };
        json!({ (self.member()): text })
    }
}

#[derive(Debug)]
struct Seen {
    code: Option<i32>,
    out: String,
    err: String,
    trace: Vec<String>,
}

impl Seen {
    /// The report's entry for the one document.
    #[track_caller]
    fn entry(&self) -> Value {
        let report: Value =
            serde_json::from_str(&self.out).unwrap_or_else(|why| panic!("{why} in {self:?}"));
        report["documents"][0].clone()
    }
}

struct Files(tempfile::TempDir);

impl Files {
    /// The case's OBI, registered as `mine`, with its text and its value.
    #[track_caller]
    fn registered(case: &Case) -> Self {
        let files = Self(tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap());
        let row = json!({"name": "sort", "operation": "sortLines", "native": "text.sort-lines"});
        for (name, text) in [
            ("obi", case.obi().to_string()),
            ("grants", json!({"expose": [row]}).to_string()),
            ("text", case.text.to_owned()),
            ("value", case.value().to_string()),
        ] {
            fs::write(files.path(name), text).unwrap();
        }
        let run = files.groups(&["toolkit", "register", "mine", "obi", "grants"]);
        let given = (run.code, &*run.out, &*run.err);
        let said = "registered mine at revision 1\n";
        assert_eq!(given, (Some(0), said, ""), "{}", case.label());
        files
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }

    fn ob(&self, args: &[&str]) -> Seen {
        let trace = self.path("trace");
        let mut command = Command::new(env!("CARGO_BIN_EXE_ob"));
        command
            .current_dir(self.0.path())
            .args(args)
            .env("NO_COLOR", "1")
            .env("OB_GROUPS_TRIAL_TRACE", &trace)
            .env_remove("NO_PROXY")
            .env_remove("no_proxy")
            .stdin(Stdio::null());
        for home in ["HOME", "OB_CONFIG_DIR", "XDG_CONFIG_HOME"] {
            command.env(home, self.path("absent"));
        }
        for proxy in ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY"] {
            command.env(proxy, "http://127.0.0.1:1");
        }
        let run = command.output().unwrap();
        // Only the trial makes a trace, and it never writes to an existing one.
        let lines = fs::read_to_string(&trace).unwrap_or_default();
        let _ = fs::remove_file(&trace);
        Seen {
            code: run.status.code(),
            out: String::from_utf8(run.stdout).unwrap(),
            err: String::from_utf8(run.stderr).unwrap(),
            trace: lines.lines().map(str::to_owned).collect(),
        }
    }

    fn groups(&self, words: &[&str]) -> Seen {
        self.ob(&[&["--groups-trial", "state", "--"], words].concat())
    }

    /// `ob validate` of the case's value, on its own side.
    fn ordinary(&self, case: &Case) -> Seen {
        let side = format!("--{}", case.side);
        self.ob(&[
            "validate",
            "obi",
            "--operation",
            "sortLines",
            &side,
            "@value",
            "-F",
            "json",
        ])
    }

    /// The trial's call with the case's text, its trace without the route.
    #[track_caller]
    fn trial(&self, case: &Case) -> Seen {
        let mut seen = self.groups(&["mine", "sort", "text"]);
        assert!(!seen.trace.is_empty(), "{}: {seen:?}", case.label());
        let route = seen.trace.remove(0);
        assert!(route.starts_with(CALLED), "{}: {route}", case.label());
        seen
    }
}

/// The control. Each OBI conforms whatever its schemas can decide, and the
/// outcome of each value is genuine: a verdict, no verdict or an undefined one.
#[test]
fn ordinary_validation_tells_satisfied_failing_and_undecided_values_apart() {
    for case in cases() {
        let label = case.label();
        let files = Files::registered(&case);

        let document = files.ob(&["validate", "obi", "-F", "json"]);
        let entry = document.entry();
        assert_eq!(document.code, Some(0), "{label}: {}", document.err);
        assert_eq!(entry["conclusion"], "conformant", "{label}: {entry}");
        let external: Vec<_> = (entry["externalSchemas"].as_array().unwrap().iter())
            .map(|schema| schema["uri"].as_str().unwrap())
            .collect();
        let expected: &[&str] = if case.name == "external" {
            &[EXTERNAL]
        } else {
            &[]
        };
        assert_eq!(external, expected, "{label}");

        let run = files.ordinary(&case);
        let entry = run.entry();
        assert_eq!(run.code, Some(case.status), "{label}: {entry}");
        assert_eq!(entry["results"].as_array().unwrap().len(), 1, "{label}");
        let result = &entry["results"][0];
        assert_eq!(result["side"], case.side, "{label}: {result}");
        assert_eq!(result["outcome"], case.outcome, "{label}: {result}");
        let problem = &result["problems"][0]["code"];
        let why = [&result["reason"], &result["code"], problem].map(Value::as_str);
        assert_eq!(why, case.why, "{label}: {result}");
        assert!(run.trace.is_empty(), "{label}: {:?}", run.trace);
    }
}

/// Before G1 was fixed, the trial said that an undecided value does not satisfy
/// its schema. This asserts the behavior since: the trial says that it could not
/// be decided, and still refuses the value. An undecided input stops the call
/// before the native. An undecided output is refused after the native has run,
/// and the answer is not shown.
#[test]
fn historical_the_trial_refuses_an_undecided_value_without_saying_it_fails() {
    for case in cases() {
        let label = case.label();
        let seen = Files::registered(&case).trial(&case);
        let answer = format!("{}\n", json!(SORTED));
        let (code, out, err, steps): (_, _, _, &[&str]) = match (case.outcome, case.side) {
            ("satisfies", _) => (0, &*answer, "", &[GRANTED, SELECTED, ENTERED]),
            ("fails", "input") => (2, "", INPUT_REFUSED, &[GRANTED]),
            ("fails", _) => (2, "", OUTPUT_REFUSED, &[GRANTED, ENTERED]),
            (_, "input") => (2, "", INPUT_UNDECIDED, &[GRANTED]),
            _ => (2, "", OUTPUT_UNDECIDED, &[GRANTED, ENTERED]),
        };
        let given = (seen.code, &*seen.out, &*seen.err);
        assert_eq!(given, (Some(code), out, err), "{label}");
        assert_eq!(seen.trace, steps, "{label}");
    }
}

/// Intended parity: where `ob validate` gives a value another status than one
/// that fails, the trial's status or message differs from its own for one that
/// fails. Before G1 was fixed, the undecided values did not match. Now every
/// value is expected to, and a mismatch is a regression. Every mismatch is
/// listed, with what makes it again.
#[test]
fn intended_parity_an_undecided_value_is_not_reported_as_one_that_fails() {
    let (failing, others): (Vec<_>, Vec<_>) =
        (cases().into_iter()).partition(|case| case.name == "fails");
    let mut compared = 0;
    let mut mismatches = Vec::new();
    for fails in &failing {
        let files = Files::registered(fails);
        let (ordinary_fails, trial_fails) = (files.ordinary(fails), files.trial(fails));
        for case in others.iter().filter(|case| case.side == fails.side) {
            let files = Files::registered(case);
            let (ordinary, trial) = (files.ordinary(case), files.trial(case));
            assert_ne!(ordinary.code, ordinary_fails.code, "{}", case.label());
            compared += 1;
            if (trial.code, &trial.err) != (trial_fails.code, &trial_fails.err) {
                continue;
            }
            mismatches.push(format!(
                "{label}: {outcome} is reported as a value that fails\n  \
                 obi:      {obi}\n  \
                 grants:   {{\"expose\":[{{\"name\":\"sort\",\"operation\":\"sortLines\",\
                 \"native\":\"text.sort-lines\"}}]}}\n  \
                 text:     {text:?}\n  \
                 value:    {value}\n  \
                 register: ob --groups-trial state -- toolkit register mine obi grants\n  \
                 ordinary: ob validate obi --operation sortLines --{side} @value -F json\n    \
                 exit {ordinary_code:?}, where a failing value has {failing_code:?}\n    \
                 {result}\n  \
                 trial:    ob --groups-trial state -- mine sort text\n    \
                 exit {trial_code:?}, as for a failing value\n    \
                 {err:?}, as for a failing value\n    \
                 steps {steps:?}",
                label = case.label(),
                outcome = case.outcome,
                obi = case.obi(),
                text = case.text,
                value = case.value(),
                side = case.side,
                ordinary_code = ordinary.code,
                failing_code = ordinary_fails.code,
                result = ordinary.entry()["results"][0],
                trial_code = trial.code,
                err = trial.err,
                steps = trial.trace,
            ));
        }
    }
    assert!(
        mismatches.is_empty(),
        "G1: {} of {compared} comparisons do not match ob validate\n\n{}",
        mismatches.len(),
        mismatches.join("\n\n")
    );
}
