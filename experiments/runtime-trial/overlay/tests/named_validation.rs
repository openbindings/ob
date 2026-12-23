//! PD-8 trial: one document given to `ob validate`, to `--runtime-trial
//! toolkit validate` and to `--groups-trial <state> -- toolkit validate`, all
//! from one built ob. Both trials exit 0 with any conclusion, where
//! `ob validate` has a status for each, so a trial's status says whether the
//! call was answered and not what the answer is. It records the differences
//! in these cases and does not say which there should be. It tests an
//! isolated prototype, not a feature of ob.
#![cfg(ob_runtime_trial)]
use ob_validate::document_limits;
use serde_json::Value;
use std::{
    fs::{self, File},
    process::{Command, Stdio},
};
use tempfile::TempDir;

const FILE: &str = "document.json";
const CONFORMANT: &str = r#"{"openbindings":"0.2.0","operations":{}}"#;
/// The operation called and the primitive granted, by name, and then the
/// steps of an answered call.
const CALLED: &str = "called\ttoolkit\tbuilt in\tvalidateDocument\tdocument.validate\t";
const STEPS: [&str; 3] = [
    "granted\tob:runtime-trial runtime validate -",
    "selected\tvalidateDocument.cli",
    "entered\tvalidate",
];
const ANSWERED: &str = "\
trace: binding: validateDocument.cli
trace: native calls: 1 validate
trace: input values delivered: 1
";
const NOT_CALLED: &str = "\
trace: native calls: 0
trace: input values delivered: 0
";

struct Case {
    document: &'static str,
    /// The status and conclusion of `ob validate`.
    status: i32,
    conclusion: &'static str,
    /// What its text says of the reason, which no trial does.
    said: &'static [&'static str],
    /// Both trials' whole standard output.
    answer: &'static str,
}

const CASES: [Case; 5] = [
    Case {
        document: CONFORMANT,
        status: 0,
        conclusion: "conformant",
        said: &[],
        answer: "{\"conclusion\":\"conformant\",\"findings\":0}\n",
    },
    // The trials count each missing member, which ob groups into one finding.
    Case {
        document: r#"{"name":"not-an-obi"}"#,
        status: 1,
        conclusion: "non-conformant",
        said: &[": OBI-02: ", ": OBI-03: "],
        answer: "{\"conclusion\":\"non-conformant\",\"findings\":3}\n",
    },
    // Text that is not JSON is a document judged, not a call that failed.
    Case {
        document: "not json\n",
        status: 1,
        conclusion: "non-conformant",
        said: &[": OBI-01: "],
        answer: "{\"conclusion\":\"non-conformant\",\"findings\":1}\n",
    },
    Case {
        document: r#"{"openbindings":"0.3.0","operations":{}}"#,
        status: 3,
        conclusion: "not-checked",
        said: &["OpenBindings 0.3.0", "(ERR_UNSUPPORTED_VERSION)"],
        answer: "{\"conclusion\":\"unsupported\",\"findings\":0}\n",
    },
    Case {
        document: r#"{"openbindings":"0.2.0","operations":{"op":{"$ref":"urn:op"}}}"#,
        status: 4,
        conclusion: "undetermined",
        said: &[": incomplete [unavailable]"],
        answer: "{\"conclusion\":\"undetermined\",\"findings\":1}\n",
    },
];

#[derive(Debug, PartialEq, Eq)]
struct Run {
    code: Option<i32>,
    out: String,
    err: String,
}

impl Run {
    #[track_caller]
    fn gave(&self, code: i32, out: &str, err: &str) {
        let given = (self.code, &*self.out, &*self.err);
        assert_eq!(given, (Some(code), out, err));
    }
}

struct Files(TempDir);

impl Files {
    fn holding(document: impl AsRef<[u8]>) -> Self {
        let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
        fs::write(dir.path().join(FILE), document).unwrap();
        Self(dir)
    }

    /// A run of ob, whose standard input is the document where `-` names it,
    /// and the lines of its trace, which only the groups trial writes.
    fn ob(&self, args: &[&str]) -> (Run, Vec<String>) {
        let trace = self.0.path().join("trace");
        let stdin = if args.contains(&"-") {
            Stdio::from(File::open(self.0.path().join(FILE)).unwrap())
        } else {
            Stdio::null()
        };
        let output = Command::new(env!("CARGO_BIN_EXE_ob"))
            .args(args)
            .current_dir(self.0.path())
            .env("NO_COLOR", "1")
            .env("OB_CONFIG_DIR", self.0.path().join("config"))
            .env("OB_GROUPS_TRIAL_TRACE", &trace)
            .stdin(stdin)
            .output()
            .unwrap();
        let lines = fs::read_to_string(&trace).unwrap_or_default();
        let _ = fs::remove_file(&trace);
        let run = Run {
            code: output.status.code(),
            out: String::from_utf8(output.stdout).unwrap(),
            err: String::from_utf8(output.stderr).unwrap(),
        };
        (run, lines.lines().map(str::to_owned).collect())
    }

    fn ordinary(&self, file: &str) -> Run {
        self.ob(&["validate", file]).0
    }

    /// The status of `ob validate -F json`, and its entry for the document.
    fn entry(&self, file: &str) -> (Option<i32>, Value) {
        let (run, _) = self.ob(&["validate", file, "-F", "json"]);
        let mut report: Value = serde_json::from_str(&run.out).unwrap();
        (run.code, report["documents"][0].take())
    }

    fn runtime(&self, file: &str) -> Run {
        let args = ["--runtime-trial", "--trace", "toolkit", "validate", file];
        self.ob(&args).0
    }

    /// The groups trial's run. Its trace is the named route and then `steps`.
    #[track_caller]
    fn groups(&self, options: &[&str], file: &str, steps: &[&str]) -> Run {
        let words = ["--", "toolkit", "validate", file];
        let args = [&["--groups-trial", "state"][..], options, &words].concat();
        let (run, trace) = self.ob(&args);
        let (route, rest) = trace.split_first().expect("a route");
        assert!(route.starts_with(CALLED), "{route}");
        assert_eq!(rest, steps, "{}", run.err);
        // A built-in group needs no state, and none is made.
        assert!(!self.0.path().join("state").exists());
        run
    }
}

#[test]
fn every_conclusion_is_an_answer_of_both_trials_and_a_status_of_ob_validate() {
    for case in &CASES {
        let files = Files::holding(case.document);
        let (code, entry) = files.entry(FILE);
        assert_eq!(code, Some(case.status), "{entry}");
        assert_eq!(entry["conclusion"], case.conclusion, "{entry}");
        let ordinary = files.ordinary(FILE);
        assert_eq!(ordinary.code, Some(case.status), "{ordinary:?}");
        for said in case.said {
            let found = ordinary.out.contains(said) || ordinary.err.contains(said);
            assert!(found, "{said} in {ordinary:?}");
        }

        for file in [FILE, "-"] {
            files.runtime(file).gave(0, case.answer, ANSWERED);
            // An answer of two members is printed whole with or without the
            // option that asks for it.
            for options in [&["--json-answer"][..], &[]] {
                files.groups(options, file, &STEPS).gave(0, case.answer, "");
            }
        }
    }
}

/// What one report holds, and what `ob validate` shows of it.
struct Tally {
    case: &'static Case,
    /// The rule of each finding in the SDK's report, sorted.
    findings: &'static [&'static str],
    /// The code of each observation in it.
    observations: &'static [&'static str],
    /// The rule of each finding that `ob validate -F json` lists.
    listed: &'static [&'static str],
    /// How each line of its text starts. The last has the text's own count.
    lines: &'static [&'static str],
}

const TALLIES: [Tally; 2] = [
    // Three findings. The two missing members are one line, so ob counts two.
    Tally {
        case: &CASES[1],
        findings: &["OBI-02", "OBI-02", "OBI-03"],
        observations: &[],
        listed: &["OBI-02", "OBI-03"],
        lines: &[
            r#"document.json:1:1: OBI-02: the document needs the fields "openbindings" and "operations" (at /)"#,
            r#"document.json:1:1: OBI-03: the document has no field "openbindings""#,
            "document.json: non-conformant, 2 findings (",
        ],
    },
    // No finding and one observation, which both the trials and ob's text
    // count as a finding and ob's JSON leaves out.
    Tally {
        case: &CASES[4],
        findings: &[],
        observations: &["unavailable"],
        listed: &[],
        lines: &[
            "document.json:1:52: incomplete [unavailable] ",
            "document.json: conformance undetermined, 1 finding (",
        ],
    },
];

/// The trials' `findings` is the report's findings and observations in one
/// number, before ob groups them. It is not always the count ob's text gives,
/// nor the length of the list in its JSON.
#[test]
fn the_trials_count_the_raw_report_and_ob_validate_shows_it_grouped() {
    for tally in &TALLIES {
        let case = tally.case;
        let Ok(validation) = document_limits::validate(case.document.as_bytes()) else {
            panic!("unsupported: {}", case.document);
        };
        let report = validation.report();
        let mut findings: Vec<_> = report.findings.iter().map(|f| f.rule).collect();
        findings.sort_unstable();
        assert_eq!(findings, tally.findings);
        let observations: Vec<_> = report.observations.iter().map(|o| o.code).collect();
        assert_eq!(observations, tally.observations);

        // Both trials exit 0 with that total and nothing that divides it.
        let files = Files::holding(case.document);
        let answer: Value = serde_json::from_str(case.answer).unwrap();
        assert_eq!(answer["findings"], findings.len() + observations.len());
        files.runtime(FILE).gave(0, case.answer, ANSWERED);
        files.groups(&[], FILE, &STEPS).gave(0, case.answer, "");

        // ob validate has the conclusion's status and a line for each group.
        let (code, entry) = files.entry(FILE);
        assert_eq!(code, Some(case.status), "{entry}");
        let listed: Vec<_> = (entry["findings"].as_array().unwrap().iter())
            .map(|finding| finding["rule"].as_str().unwrap())
            .collect();
        assert_eq!(listed, tally.listed, "{entry}");
        assert!(entry.get("observations").is_none(), "{entry}");
        let ordinary = files.ordinary(FILE);
        assert_eq!(ordinary.code, Some(case.status), "{ordinary:?}");
        let lines: Vec<_> = ordinary.out.lines().collect();
        assert_eq!(lines.len(), tally.lines.len(), "{ordinary:?}");
        for (line, start) in lines.iter().zip(tally.lines) {
            assert!(line.starts_with(start), "{start} in {ordinary:?}");
        }
    }
}

/// All three exit 2 here. It is the status of no conclusion, and neither trial
/// prints an answer or enters the primitive.
#[test]
fn a_document_that_is_not_there_fails_all_three() {
    let files = Files::holding(CONFORMANT);
    let missing = "missing.json";
    let (code, entry) = files.entry(missing);
    assert_eq!(code, Some(2), "{entry}");
    assert_eq!(entry["conclusion"], "not-checked", "{entry}");
    assert_eq!(entry["error"]["code"], "ERR_DOCUMENT_UNREADABLE", "{entry}");

    let said = "\
error: missing.json does not exist (ERR_DOCUMENT_UNREADABLE)
hint: check the path, or run ob init missing.json to start a new document
";
    files.ordinary(missing).gave(2, "", said);
    // The runtime trial reads as ob does. The groups trial has a reader of its
    // own, whose sentence has no code and no hint.
    let traced = format!("{said}{NOT_CALLED}");
    files.runtime(missing).gave(2, "", &traced);
    let said = "error: cannot read missing.json: no such file\n";
    files.groups(&[], missing, &[]).gave(2, "", said);
}

/// `ob validate` takes bytes and judges these. The operation takes a text, so
/// both trials fail before they call it. They name standard input differently.
#[test]
fn bytes_that_are_no_text_are_judged_by_ob_validate_alone() {
    let files = Files::holding(b"{\"openbindings\":\"0.2.0\",\"operations\":{},\"x-n\":\"\xff\"}");
    for (file, named) in [(FILE, FILE), ("-", "<stdin>")] {
        let (code, entry) = files.entry(file);
        assert_eq!(code, Some(1), "{entry}");
        assert_eq!(entry["conclusion"], "non-conformant", "{entry}");
        assert_eq!(entry["findings"][0]["code"], "utf8", "{entry}");

        let said = format!("error: {file} is not UTF-8\n{NOT_CALLED}");
        files.runtime(file).gave(2, "", &said);
        let said = format!("error: {named} is not UTF-8; nothing ran\n");
        files.groups(&[], file, &[]).gave(2, "", &said);
    }
}

/// The groups trial reads at most 1 MiB for any text command, where the other
/// two read under ob's own admission limit. So the same operation answers one
/// document in one trial and not in the other.
#[test]
fn only_the_groups_trial_refuses_a_conformant_document_past_its_own_limit() {
    let limit = 1 << 20;
    let padded = |bytes: usize| CONFORMANT.to_owned() + &" ".repeat(bytes - CONFORMANT.len());
    let files = Files::holding(padded(limit));
    let answer = CASES[0].answer;
    files.groups(&[], FILE, &STEPS).gave(0, answer, "");

    let files = Files::holding(padded(limit + 1));
    let (code, entry) = files.entry(FILE);
    assert_eq!(code, Some(0), "{entry}");
    assert_eq!(entry["conclusion"], "conformant", "{entry}");
    files.runtime(FILE).gave(0, answer, ANSWERED);
    let said = format!("error: {FILE} is longer than {limit} bytes; nothing ran\n");
    files.groups(&[], FILE, &[]).gave(2, "", &said);
}
