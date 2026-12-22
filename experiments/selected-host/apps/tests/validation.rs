//! The validation supplier through the externally built host (HOST13), on
//! the reference trial's twelve differential controls: against the same
//! native implementation always, and against an ob baseline (OB_BASELINE,
//! ignored by default). Also rebinding, explicit exposure and host limits.
mod common;

use apps13::validate::{self, Format};
use common::{Run, Scratch, config, contains, entry, evidence, invoke, reference, run, with};
use ob_host_trial::{
    differential,
    native::{self, DocumentLimits},
    shared::render,
};
use serde_json::{Value, json};
use std::{ffi::OsStr, fs, io, path::PathBuf};

const EXPOSURE: &str = "check";

/// A document whose bytes are not UTF-8 (reference tests/common NON_UTF8).
const NON_UTF8: &[u8] = b"{\"openbindings\":\"0.2.0\",\"name\":\"\xff\xfe\",\"operations\":{}}";

fn program() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_validate13"))
}

fn obi() -> PathBuf {
    reference("validate/app.obi.json")
}

fn fixtures() -> PathBuf {
    reference("validate/tests/fixtures")
}

fn fixture(name: &str) -> Vec<u8> {
    fs::read(fixtures().join(name)).unwrap()
}

struct Control {
    label: String,
    argument: String,
    stdin: Vec<u8>,
    /// None for a command-only control: a path naming no file states no
    /// bytes, so the pipe contract cannot carry it.
    bytes: Option<Vec<u8>>,
}

/// The reference's controls, as its differential check lists them.
fn controls() -> Vec<Control> {
    let fixtures = fixtures();
    differential::cases(&fixtures)
        .unwrap()
        .into_iter()
        .map(|case| {
            let bytes = if case.argument == "-" {
                Some(case.stdin.clone())
            } else {
                match fs::read(fixtures.join(&case.argument)) {
                    Ok(bytes) => Some(bytes),
                    Err(error) if error.kind() == io::ErrorKind::NotFound => None,
                    Err(error) => panic!("{}: {error}", case.argument),
                }
            };
            Control {
                label: case.label,
                argument: case.argument,
                stdin: case.stdin,
                bytes,
            }
        })
        .collect()
}

/// Two host configs binding one exposure to the supplier, one per framing:
/// by alias for text, by key for json.
struct Bound {
    dir: Scratch,
    text: PathBuf,
    json: PathBuf,
}

fn bound(label: &str) -> Bound {
    let dir = Scratch::new(label);
    let text = dir.write(
        "text.json",
        config(&[entry(EXPOSURE, "validate", &program(), &["text"])]),
    );
    let json = dir.write(
        "json.json",
        config(&[entry(EXPOSURE, "validateDocument", &program(), &["json"])]),
    );
    Bound { dir, text, json }
}

/// What the native implementation gives for these bytes, read as the
/// supplier reads them.
fn expected(bytes: &[u8], format: Format) -> (Option<i32>, Vec<u8>, Vec<u8>) {
    let limits = DocumentLimits::ob_default();
    let bound = bytes.len().min(limits.read_bound());
    let validation = native::validate(&bytes[..bound], &limits);
    let (stdout, stderr) = validate::output(&validation, format);
    (Some(render::exit_code(&validation).into()), stdout, stderr)
}

fn lossy(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[test]
fn the_twelve_controls_through_the_host_match_the_native_fixtures() {
    let bound = bound("native");
    let controls = controls();
    let labels: Vec<&str> = controls.iter().map(|c| c.label.as_str()).collect();
    assert_eq!(controls.len(), 12, "{labels:?}");
    let omitted: Vec<&str> = controls
        .iter()
        .filter(|c| c.bytes.is_none())
        .map(|c| c.label.as_str())
        .collect();
    assert_eq!(omitted, ["missing file"]);
    let mut inputs: Vec<(String, Vec<u8>)> = controls
        .iter()
        .filter_map(|c| Some((c.label.clone(), c.bytes.clone()?)))
        .collect();
    inputs.push(("non-UTF-8 standard input (extra)".into(), NON_UTF8.to_vec()));

    let (mut mismatches, mut notes, mut records) = (Vec::new(), Vec::new(), Vec::new());
    notes.push(
        "missing file: command-only control (a document path), omitted through the host".to_owned(),
    );
    for (label, bytes) in &inputs {
        for (format, config) in [(Format::Text, &bound.text), (Format::Json, &bound.json)] {
            let (code, stdout, stderr) = expected(bytes, format);
            let got = invoke(&obi(), config, EXPOSURE, bytes);
            if got.code != code {
                mismatches.push(format!(
                    "{label} {format:?}: host exits {:?}, native {code:?}",
                    got.code
                ));
            }
            if got.stdout != stdout {
                mismatches.push(format!(
                    "{label} {format:?}: stdout differs\n  host: {:?}\n  native: {:?}",
                    got.stdout_text(),
                    lossy(&stdout)
                ));
            }
            if !contains(&got.stderr, &stderr) {
                notes.push(format!(
                    "{label} {format:?}: the supplier's stderr {:?} is not in the host's {:?}",
                    lossy(&stderr),
                    got.stderr_text()
                ));
            }
            records.push(json!({
                "label": label,
                "format": format!("{format:?}"),
                "host": got.evidence(),
                "native": { "code": code, "stdout": lossy(&stdout), "stderr": lossy(&stderr) },
            }));
        }
    }
    evidence(
        "native",
        &json!({ "controls": labels, "records": records, "mismatches": mismatches, "notes": notes }),
    );
    for note in &notes {
        println!("note: {note}");
    }
    assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
}

#[test]
#[ignore = "needs OB_BASELINE, the path of a built ob (CLI 8fbbb86)"]
fn the_twelve_controls_through_the_host_match_the_ob_baseline() {
    let ob = std::env::var_os("OB_BASELINE").expect("OB_BASELINE names a built ob binary");
    let ob = fs::canonicalize(ob).expect("OB_BASELINE exists");
    let bound = bound("ob");
    // ob reads no configuration of the person running the check.
    let ob_config = bound.dir.path().join("unused-ob-config");
    let fixtures = fixtures();
    let envs = [
        ("NO_COLOR", OsStr::new("1")),
        ("OB_CONFIG_DIR", ob_config.as_os_str()),
    ];
    let ob_run = |args: &[&str], stdin: &[u8]| {
        let args: Vec<&OsStr> = args.iter().map(OsStr::new).collect();
        run(&ob, &args, stdin, Some(&envs[..]), &fixtures)
    };

    let (mut mismatches, mut notes, mut records) = (Vec::new(), Vec::new(), Vec::new());
    let controls = controls();
    assert_eq!(controls.len(), 12);
    for control in &controls {
        let label = control.label.as_str();
        let argument = control.argument.as_str();
        // The control as the reference runs it: by path or on standard input.
        let text_as_run = ob_run(&["validate", argument], &control.stdin);
        let json_as_run = ob_run(&["validate", "-F", "json", argument], &control.stdin);
        let mut record = json!({
            "label": label,
            "argument": argument,
            "ob": { "text": text_as_run.evidence(), "json": json_as_run.evidence() },
        });
        let Some(bytes) = &control.bytes else {
            let code = entry_of(&json_as_run).map_or(Value::Null, |e| e["error"]["code"].clone());
            notes.push(format!(
                "{label}: command-only control, omitted through the host (the pipe carries bytes, not a path); ob exits {:?} with {code}",
                text_as_run.code
            ));
            record["omitted"] = Value::Bool(true);
            records.push(record);
            continue;
        };
        // The same bytes on standard input, so ob names the document as the
        // supplier does.
        let (text_ob, json_ob) = if argument == "-" {
            (text_as_run.clone(), json_as_run.clone())
        } else {
            let text = ob_run(&["validate", "-"], bytes);
            let json = ob_run(&["validate", "-F", "json", "-"], bytes);
            let renamed = text_as_run.stdout_text().replace(argument, validate::NAME);
            if text.code != text_as_run.code || renamed != text.stdout_text() {
                notes.push(format!(
                    "{label}: ob by path and on standard input differ beyond the name\n  path: {:?} {renamed:?}\n  stdin: {:?} {:?}",
                    text_as_run.code,
                    text.code,
                    text.stdout_text()
                ));
            }
            record["obStdin"] = json!({ "text": text.evidence(), "json": json.evidence() });
            (text, json)
        };
        let text_host = invoke(&obi(), &bound.text, EXPOSURE, bytes);
        let json_host = invoke(&obi(), &bound.json, EXPOSURE, bytes);
        record["host"] = json!({ "text": text_host.evidence(), "json": json_host.evidence() });
        records.push(record);
        compare(
            label,
            (&text_ob, &json_ob),
            (&text_host, &json_host),
            &mut mismatches,
            &mut notes,
        );
    }
    evidence(
        "ob",
        &json!({ "ob": ob.to_string_lossy(), "records": records, "mismatches": mismatches, "notes": notes }),
    );
    for note in &notes {
        println!("note: {note}");
    }
    assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
}

fn entry_of(run: &Run) -> Option<Value> {
    serde_json::from_slice::<Value>(&run.stdout)
        .ok()
        .and_then(|report| report["documents"].get(0).cloned())
}

/// The reference differential's criteria, between ob on standard input and
/// the supplier through the host. Message wording is only noted.
fn compare(
    label: &str,
    (text_ob, json_ob): (&Run, &Run),
    (text, json): (&Run, &Run),
    mismatches: &mut Vec<String>,
    notes: &mut Vec<String>,
) {
    if text_ob.code != json_ob.code {
        mismatches.push(format!(
            "{label}: ob exits {:?} but {:?} with -F json",
            text_ob.code, json_ob.code
        ));
    }
    for (format, ours, theirs) in [("text", text, text_ob), ("json", json, json_ob)] {
        if ours.code != theirs.code {
            mismatches.push(format!(
                "{label}: ob exits {:?}, host {format} exits {:?}",
                theirs.code, ours.code
            ));
        }
    }
    let Some(entry) = entry_of(json_ob) else {
        mismatches.push(format!("{label}: ob -F json gave no document entry"));
        return;
    };
    let Ok(mine) = serde_json::from_slice::<Value>(&json.stdout) else {
        mismatches.push(format!(
            "{label}: host json stdout is not JSON: {:?}",
            json.stdout_text()
        ));
        return;
    };
    if entry["conclusion"] == "not-checked" {
        let code = entry["error"]["code"].as_str().unwrap_or("");
        if mine["conclusion"] != "not-checked" || mine["error"]["code"] != code {
            mismatches.push(format!(
                "{label}: ob refuses with {code}, host json gives {mine}"
            ));
        }
        if !text.stderr_text().contains(&format!("({code})")) {
            notes.push(format!(
                "{label}: host text stderr does not carry {code}: {:?}",
                text.stderr_text()
            ));
        }
        if text.stdout != text_ob.stdout {
            notes.push(format!(
                "{label}: stdout differs on refusal\n  ob: {:?}\n  host: {:?}",
                text_ob.stdout_text(),
                text.stdout_text()
            ));
        }
        return;
    }
    let (theirs, ours) = (text_ob.stdout_text(), text.stdout_text());
    if theirs.lines().last() != ours.lines().last() {
        mismatches.push(format!(
            "{label}: result lines differ\n  ob: {:?}\n  host: {:?}",
            theirs.lines().last(),
            ours.lines().last()
        ));
    }
    if heads(&theirs) != heads(&ours) {
        mismatches.push(format!(
            "{label}: finding lines differ\n  ob: {:?}\n  host: {:?}",
            heads(&theirs),
            heads(&ours)
        ));
    }
    compare_entries(label, &entry, &mine, mismatches, notes);
}

fn compare_entries(
    label: &str,
    ob: &Value,
    mine: &Value,
    mismatches: &mut Vec<String>,
    notes: &mut Vec<String>,
) {
    for member in ["specification", "conclusion", "rules", "findingsTruncated"] {
        if ob[member] != mine[member] {
            mismatches.push(format!(
                "{label}: {member} differs\n  ob: {}\n  host: {}",
                ob[member], mine[member]
            ));
        }
    }
    let project = |findings: &Value, member: Option<&str>| -> Vec<Value> {
        findings
            .as_array()
            .map(|findings| {
                findings
                    .iter()
                    .map(|f| match member {
                        Some(member) => f[member].clone(),
                        None => json!({ "rule": f["rule"], "status": f["status"], "code": f["code"], "location": f["location"] }),
                    })
                    .collect()
            })
            .unwrap_or_default()
    };
    let (theirs, ours) = (
        project(&ob["findings"], None),
        project(&mine["findings"], None),
    );
    if theirs != ours {
        mismatches.push(format!(
            "{label}: structured findings differ\n  ob: {}\n  host: {}",
            Value::from(theirs),
            Value::from(ours)
        ));
        return;
    }
    let theirs = project(&ob["findings"], Some("message"));
    let ours = project(&mine["findings"], Some("message"));
    for (theirs, ours) in theirs.iter().zip(&ours) {
        if theirs != ours {
            notes.push(format!(
                "{label}: message worded differently\n  ob: {theirs}\n  sdk: {ours}"
            ));
        }
    }
}

/// Each finding line through its rule list, the result line left out
/// (reference src/differential.rs `heads`).
fn heads(stdout: &str) -> Vec<&str> {
    let lines: Vec<&str> = stdout.lines().collect();
    lines[..lines.len().saturating_sub(1)]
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

#[test]
fn rebinding_the_exposure_is_a_trusted_config_change_only() {
    let dir = Scratch::new("rebind");
    let bytes = fixture("nonconformant.obi.json");
    let path = dir.write(
        "host.json",
        config(&[entry(EXPOSURE, "validate", &program(), &["text"])]),
    );
    let (code, stdout, _) = expected(&bytes, Format::Text);
    let text = invoke(&obi(), &path, EXPOSURE, &bytes);
    assert_eq!((text.code, &text.stdout), (code, &stdout), "{text:?}");

    // The same file now binds the same exposure to the other framing.
    fs::write(
        &path,
        config(&[entry(EXPOSURE, "validateDocument", &program(), &["json"])]),
    )
    .unwrap();
    let (code, stdout, _) = expected(&bytes, Format::Json);
    let json = invoke(&obi(), &path, EXPOSURE, &bytes);
    assert_eq!((json.code, &json.stdout), (code, &stdout), "{json:?}");

    // Renamed: the old exposure is gone, the new one serves.
    fs::write(
        &path,
        config(&[entry("lint", "validate", &program(), &["json"])]),
    )
    .unwrap();
    let old = invoke(&obi(), &path, EXPOSURE, &bytes);
    assert!(old.failed() && old.stdout.is_empty(), "{old:?}");
    let new = invoke(&obi(), &path, "lint", &bytes);
    assert_eq!((new.code, &new.stdout), (code, &stdout), "{new:?}");
}

#[test]
fn only_a_configured_exposure_dispatches() {
    let bound = bound("exposure");
    let bytes = fixture("valid.obi.json");
    assert_eq!(expected(&bytes, Format::Text).0, Some(0));
    // Operation keys and aliases are not exposures, and names are exact.
    for exposure in ["validate", "validateDocument", "Check", "check ", ""] {
        let run = invoke(&obi(), &bound.text, exposure, &bytes);
        assert!(
            run.failed() && run.stdout.is_empty(),
            "{exposure:?}: {run:?}"
        );
    }
    let empty = bound.dir.write("empty.json", config(&[]));
    let run = invoke(&obi(), &empty, EXPOSURE, &bytes);
    assert!(run.failed() && run.stdout.is_empty(), "{run:?}");
    // A non-conformant OBI dispatches nothing.
    let run = invoke(
        &fixtures().join("nonconformant.obi.json"),
        &bound.text,
        EXPOSURE,
        &bytes,
    );
    assert!(run.failed() && run.stdout.is_empty(), "{run:?}");
}

#[test]
fn host_limits_bound_the_supplier() {
    let dir = Scratch::new("limits");
    let bytes = fixture("valid.obi.json");
    let (code, stdout, _) = expected(&bytes, Format::Text);
    assert_eq!(code, Some(0));
    assert!(stdout.len() > 16 && bytes.len() > 8);
    let base = entry(EXPOSURE, "validate", &program(), &["text"]);

    let out = dir.write(
        "out.json",
        config(&[with(base.clone(), "maxOutputBytes", 16)]),
    );
    let run = invoke(&obi(), &out, EXPOSURE, &bytes);
    assert!(run.failed() && run.stdout.len() <= 16, "{run:?}");

    let input = dir.write("in.json", config(&[with(base.clone(), "maxInputBytes", 8)]));
    let run = invoke(&obi(), &input, EXPOSURE, &bytes);
    assert!(run.failed(), "{run:?}");

    // At the ceilings the output is the native one.
    let ceilings = with(
        with(
            with(base, "maxInputBytes", 75_497_473),
            "maxOutputBytes",
            8_388_608,
        ),
        "timeoutMs",
        30_000,
    );
    let at = dir.write("ceilings.json", config(&[ceilings]));
    let run = invoke(&obi(), &at, EXPOSURE, &bytes);
    assert_eq!((run.code, &run.stdout), (code, &stdout), "{run:?}");
}
