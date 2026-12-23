//! PD-8 trial: a value whose schema gives no verdict, at the `--runtime-trial`
//! entry. `no_verdict.rs` asks the same of `--groups-trial`. This entry takes
//! another toolkit OBI with `--toolkit`, so each case is the built-in OBI with
//! one schema changed, given to `ob validate` and to `toolkit count-words` of
//! the same built ob. It records what the trial does, and tests an isolated
//! prototype, not a feature of ob.
//!
//! Nothing is fetched. The one external reference is never followed, and the
//! proxies named to every run are closed ports in case it were.
#![cfg(ob_runtime_trial)]
use serde_json::{Value, json};
use std::{
    fs,
    process::{Command, Stdio},
};

const TOOLKIT: &str = include_str!("../src/runtime_trial/toolkit.obi.json");
const EXTERNAL: &str = "https://example.com/thing.json";

const ANSWERED: &str = "\
trace: binding: countWords.cli
trace: native calls: 1 count-words
trace: input values delivered: 1
";
/// The input was refused, so nothing was called.
const NOT_CALLED: &str = "\
trace: native calls: 0
trace: input values delivered: 0
";
/// The native ran once, and its answer was refused.
const CALLED: &str = "\
trace: native calls: 1 count-words
trace: input values delivered: 1
";

struct Case {
    side: &'static str,
    /// The schema of the side's one member. The other side keeps its own.
    schema: Value,
    text: &'static str,
    /// The value judged: the input made of the text, or the answer to it.
    value: Value,
    /// What `ob validate` calls the value, and its exit status.
    outcome: &'static str,
    status: i32,
    /// The trial's exit status, answer, error line and trace.
    trial: (i32, &'static str, &'static str, &'static str),
}

fn cases() -> [Case; 6] {
    let input = json!({"type": "string", "minLength": 1});
    let output = json!({"type": "integer", "minimum": 1});
    let external = json!({"$ref": EXTERNAL});
    let answered = (0, "{\"words\":2}\n", "", ANSWERED);
    [
        Case {
            side: "input",
            schema: input.clone(),
            text: "b a",
            value: json!({"text": "b a"}),
            outcome: "satisfies",
            status: 0,
            trial: answered,
        },
        Case {
            side: "input",
            schema: input,
            text: "",
            value: json!({"text": ""}),
            outcome: "fails",
            status: 1,
            trial: (
                2,
                "",
                "error: toolkit count-words was not called: \
                 the input does not satisfy its schema\n",
                NOT_CALLED,
            ),
        },
        Case {
            side: "input",
            schema: external.clone(),
            text: "b a",
            value: json!({"text": "b a"}),
            outcome: "no-verdict",
            status: 4,
            trial: (
                2,
                "",
                "error: toolkit count-words was not called: \
                 whether the input satisfies its schema could not be decided\n",
                NOT_CALLED,
            ),
        },
        Case {
            side: "output",
            schema: output.clone(),
            text: "b a",
            value: json!({"words": 2}),
            outcome: "satisfies",
            status: 0,
            trial: answered,
        },
        Case {
            side: "output",
            schema: output,
            text: "",
            value: json!({"words": 0}),
            outcome: "fails",
            status: 1,
            trial: (
                2,
                "",
                "error: toolkit count-words ran, but its answer is unusable: \
                 it does not satisfy the output schema\n",
                CALLED,
            ),
        },
        Case {
            side: "output",
            schema: external,
            text: "b a",
            value: json!({"words": 2}),
            outcome: "no-verdict",
            status: 4,
            trial: (
                2,
                "",
                "error: toolkit count-words ran, but its answer is unusable: \
                 whether it satisfies the output schema could not be decided\n",
                CALLED,
            ),
        },
    ]
}

impl Case {
    /// The built-in OBI with the case's schema, and without its example, which
    /// is of the schemas it had.
    fn obi(&self) -> Value {
        let mut obi: Value = serde_json::from_str(TOOLKIT).unwrap();
        let operation = &mut obi["operations"]["countWords"];
        operation.as_object_mut().unwrap().remove("examples");
        let member = if self.side == "input" {
            "text"
        } else {
            "words"
        };
        operation[self.side]["properties"][member] = self.schema.clone();
        obi
    }
}

struct Files(tempfile::TempDir);

impl Files {
    fn holding(case: &Case) -> Self {
        let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
        for (name, text) in [
            ("obi", case.obi().to_string()),
            ("text", case.text.to_owned()),
            ("value", case.value.to_string()),
        ] {
            fs::write(dir.path().join(name), text).unwrap();
        }
        Self(dir)
    }

    /// A run's status, standard output and standard error.
    fn ob(&self, args: &[&str]) -> (Option<i32>, String, String) {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ob"));
        command
            .current_dir(self.0.path())
            .args(args)
            .env("NO_COLOR", "1")
            .env_remove("NO_PROXY")
            .env_remove("no_proxy")
            .stdin(Stdio::null());
        for home in ["HOME", "OB_CONFIG_DIR", "XDG_CONFIG_HOME"] {
            command.env(home, self.0.path().join("absent"));
        }
        for proxy in ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY"] {
            command.env(proxy, "http://127.0.0.1:1");
        }
        let run = command.output().unwrap();
        (
            run.status.code(),
            String::from_utf8(run.stdout).unwrap(),
            String::from_utf8(run.stderr).unwrap(),
        )
    }
}

/// `ob validate` is the control: it shows that each value has the outcome its
/// case names. The trial then refuses an undecided value, as it does one that
/// fails, and its message says which of the two it was.
#[test]
fn the_runtime_entry_refuses_an_undecided_value_and_says_so() {
    for case in cases() {
        let label = format!("{} {}", case.side, case.outcome);
        let files = Files::holding(&case);

        let side = format!("--{}", case.side);
        let (code, out, err) = files.ob(&[
            "validate",
            "obi",
            "--operation",
            "countWords",
            &side,
            "@value",
            "-F",
            "json",
        ]);
        assert_eq!(code, Some(case.status), "{label}: {out}{err}");
        let report: Value = serde_json::from_str(&out).unwrap();
        let entry = &report["documents"][0];
        assert_eq!(entry["conclusion"], "conformant", "{label}: {entry}");
        assert_eq!(entry["results"].as_array().unwrap().len(), 1, "{label}");
        let result = &entry["results"][0];
        assert_eq!(result["side"], case.side, "{label}: {result}");
        assert_eq!(result["outcome"], case.outcome, "{label}: {result}");
        if case.outcome == "no-verdict" {
            assert_eq!(result["reason"], "resource-unavailable", "{label}");
        }

        // The host has the case's OBI, and not the one it is built with.
        let shown = files.ob(&["--runtime-trial", "--toolkit", "obi", "--obi", "toolkit"]);
        assert_eq!((shown.0, &*shown.2), (Some(0), ""), "{label}");
        let shown: Value = serde_json::from_str(&shown.1).unwrap();
        assert_eq!(shown, case.obi(), "{label}");

        let (code, out, err) = files.ob(&[
            "--runtime-trial",
            "--trace",
            "--toolkit",
            "obi",
            "toolkit",
            "count-words",
            "text",
        ]);
        let (status, answer, error, trace) = case.trial;
        let given = (code, &*out, &*err);
        let said = format!("{error}{trace}");
        assert_eq!(given, (Some(status), answer, &*said), "{label}");
    }
}
