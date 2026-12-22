//! [CHECK] The differential check: run an externally built `ob validate` and
//! both trial CLIs on the same real inputs, and compare exit statuses, the
//! result line, each finding line up to its message, the structured findings
//! of `ob validate -F json` and error codes. Messages are compared but only
//! reported, since ob words most findings anew (reference src/findings.rs).
use crate::{
    native::{self, DocumentLimits},
    shared::render,
};
use serde_json::{Value, json};
use std::{
    fs, io,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

/// The operation the trial CLIs are asked for.
pub const OPERATION: &str = "validateDocument";

pub struct Case {
    pub label: String,
    /// The document argument, relative to the fixtures directory, or `-`.
    pub argument: String,
    pub stdin: Vec<u8>,
}

/// Every fixture, the application OBI, a missing file, empty standard input
/// and a document nested one level past the default depth on standard input.
pub fn cases(fixtures: &Path) -> io::Result<Vec<Case>> {
    let mut names: Vec<String> = fs::read_dir(fixtures)?
        .filter_map(Result::ok)
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| name.ends_with(".json"))
        .collect();
    names.sort();
    let file = |label: &str, argument: &str| Case {
        label: label.to_owned(),
        argument: argument.to_owned(),
        stdin: Vec::new(),
    };
    let mut cases: Vec<Case> = names.iter().map(|name| file(name, name)).collect();
    cases.push(file("app.obi.json", "../../app.obi.json"));
    cases.push(file("missing file", "missing.obi.json"));
    cases.push(file("empty standard input", "-"));
    cases.push(Case {
        label: "deep standard input".to_owned(),
        argument: "-".to_owned(),
        stdin: deep(),
    });
    Ok(cases)
}

/// ob's own too-deep document (reference tests/validate.rs `too_deep`).
pub fn deep() -> Vec<u8> {
    format!(
        r#"{{"openbindings":"0.2.0","operations":{{"a":{{"input":{}{}}}}}}}"#,
        "[".repeat(10_001),
        "]".repeat(10_001)
    )
    .into_bytes()
}

pub struct Run {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

pub fn run(
    program: &Path,
    args: &[&str],
    dir: &Path,
    stdin: &[u8],
    envs: &[(&str, &Path)],
) -> io::Result<Run> {
    let mut command = Command::new(program);
    command
        .args(args)
        .current_dir(dir)
        .env("NO_COLOR", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (name, value) in envs {
        command.env(name, value);
    }
    let mut child = command.spawn()?;
    let mut input = child.stdin.take().expect("standard input is piped");
    let bytes = stdin.to_vec();
    let writer = std::thread::spawn(move || {
        let _ = input.write_all(&bytes);
    });
    let output = child.wait_with_output()?;
    let _ = writer.join();
    Ok(Run {
        code: output.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    })
}

#[derive(Default)]
pub struct Outcome {
    pub cases: usize,
    pub mismatches: Vec<String>,
    pub notes: Vec<String>,
}

/// Compare `ob` with each of `ours`, labelled programs taking
/// `<operation> <document>`, on every case.
pub fn compare(ob: &Path, ours: &[(&str, PathBuf)], fixtures: &Path) -> io::Result<Outcome> {
    let ob = fs::canonicalize(ob)?;
    let fixtures = fs::canonicalize(fixtures)?;
    // ob reads no configuration of the person running the check.
    let config = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/differential-ob-config");
    let envs = [("OB_CONFIG_DIR", config.as_path())];
    let mut outcome = Outcome::default();
    for case in cases(&fixtures)? {
        outcome.cases += 1;
        let label = &case.label;
        let argument = case.argument.as_str();
        let text = run(&ob, &["validate", argument], &fixtures, &case.stdin, &envs)?;
        let report = run(
            &ob,
            &["validate", "-F", "json", argument],
            &fixtures,
            &case.stdin,
            &envs,
        )?;
        if text.code != report.code {
            outcome.mismatches.push(format!(
                "{label}: ob exits {} but {} with -F json",
                text.code, report.code
            ));
        }
        let entry = serde_json::from_str::<Value>(&report.stdout)
            .ok()
            .and_then(|report| report["documents"].get(0).cloned());
        let Some(entry) = entry else {
            outcome
                .mismatches
                .push(format!("{label}: ob -F json gave no document entry"));
            continue;
        };
        let not_checked = entry["conclusion"] == "not-checked";
        for (name, program) in ours {
            let our = run(program, &[OPERATION, argument], &fixtures, &case.stdin, &[])?;
            if our.code != text.code {
                outcome.mismatches.push(format!(
                    "{label}: ob exits {}, {name} exits {}",
                    text.code, our.code
                ));
            }
            if not_checked {
                let code = entry["error"]["code"].as_str().unwrap_or("");
                if !our.stderr.contains(&format!("({code})")) {
                    outcome.mismatches.push(format!(
                        "{label}: ob refuses with {code}, {name} says {:?}",
                        our.stderr
                    ));
                }
                continue;
            }
            if text.stdout.lines().last() != our.stdout.lines().last() {
                outcome.mismatches.push(format!(
                    "{label}: result lines differ\n  ob: {:?}\n  {name}: {:?}",
                    text.stdout.lines().last(),
                    our.stdout.lines().last()
                ));
            }
            let (theirs, mine) = (heads(&text.stdout), heads(&our.stdout));
            if theirs != mine {
                outcome.mismatches.push(format!(
                    "{label}: finding lines differ\n  ob: {theirs:?}\n  {name}: {mine:?}"
                ));
            }
        }
        if !not_checked {
            let bytes = if argument == "-" {
                case.stdin.clone()
            } else {
                fs::read(fixtures.join(argument))?
            };
            let limits = DocumentLimits::ob_default();
            let bound = bytes.len().min(limits.read_bound());
            let mine = render::json(&native::validate(&bytes[..bound], &limits));
            compare_entries(label, &entry, &mine, &mut outcome);
        }
    }
    Ok(outcome)
}

fn compare_entries(label: &str, ob: &Value, mine: &Value, outcome: &mut Outcome) {
    for member in ["specification", "conclusion", "rules", "findingsTruncated"] {
        if ob[member] != mine[member] {
            outcome.mismatches.push(format!(
                "{label}: {member} differs\n  ob: {}\n  native: {}",
                ob[member], mine[member]
            ));
        }
    }
    let project = |findings: &Value| -> Vec<Value> {
        findings
            .as_array()
            .map(|findings| {
                findings
                    .iter()
                    .map(|f| json!({ "rule": f["rule"], "status": f["status"], "code": f["code"], "location": f["location"] }))
                    .collect()
            })
            .unwrap_or_default()
    };
    let (theirs, ours) = (project(&ob["findings"]), project(&mine["findings"]));
    if theirs != ours {
        outcome.mismatches.push(format!(
            "{label}: structured findings differ\n  ob: {}\n  native: {}",
            Value::from(theirs),
            Value::from(ours)
        ));
        return;
    }
    let messages = |findings: &Value| -> Vec<Value> {
        findings
            .as_array()
            .map(|findings| findings.iter().map(|f| f["message"].clone()).collect())
            .unwrap_or_default()
    };
    for (theirs, ours) in messages(&ob["findings"])
        .iter()
        .zip(messages(&mine["findings"]).iter())
    {
        if theirs != ours {
            outcome.notes.push(format!(
                "{label}: message worded differently\n  ob: {theirs}\n  sdk: {ours}"
            ));
        }
    }
}

/// Each finding line through its rule list, `name:line:column: RULES:`, the
/// result line left out.
fn heads(stdout: &str) -> Vec<&str> {
    let lines: Vec<&str> = stdout.lines().collect();
    let findings = &lines[..lines.len().saturating_sub(1)];
    findings
        .iter()
        .copied()
        .map(|line| {
            let Some(at) = line.find(": OBI-") else {
                return line;
            };
            let after = at + 2;
            match line[after..].find(": ") {
                Some(end) => &line[..after + end + 1],
                None => line,
            }
        })
        .collect()
}
