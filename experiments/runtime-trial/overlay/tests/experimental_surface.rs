//! PD-8 trial isolation: an ordinary build of ob has neither trial, and one
//! built with `--cfg ob_runtime_trial` has both behind their markers. Cargo
//! gives this file and ob the same flags, so each build tests itself.
use std::process::{Command, Stdio};

const OB: &str = env!("CARGO_BIN_EXE_ob");
const OPTED_IN: bool = cfg!(ob_runtime_trial);

/// A run of each marker that is answered without reading a file, one more
/// with the options that follow a state directory, and a text of each answer.
const TRIALS: [(&[&str], &str); 4] = [
    (
        &["--groups-trial", "state", "--", "runtime", "obi"],
        "recoverToolkit",
    ),
    (
        &[
            "--groups-trial",
            "state",
            "--json-input",
            "--json-answer",
            "--",
            "toolkit",
            "words",
            "--help",
        ],
        "With --json-input, the file is read",
    ),
    (&["--groups-trial-export", "toolkit-obi"], "registerGroup"),
    (&["--runtime-trial", "--obi", "runtime"], "countWords"),
];

/// Text that only the trials put in ob: the markers, what bindings call the
/// host, a line of the export's help, what help says of each option, and
/// every embedded document whole.
const EMBEDDED: [&str; 12] = [
    "--groups-trial",
    "--groups-trial-export",
    "--runtime-trial",
    "ob:runtime-trial",
    "Print one text of the toolkit built into this ob.",
    "the file is read as the operation's whole input, in JSON.",
    "a call that is answered prints the whole answer as JSON.",
    include_str!("../src/groups_trial/runtime.obi.json"),
    include_str!("../src/groups_trial/runtime.grants.json"),
    include_str!("../src/groups_trial/toolkit.obi.json"),
    include_str!("../src/groups_trial/toolkit.grants.json"),
    include_str!("../src/runtime_trial/toolkit.obi.json"),
];

/// The status, standard output and standard error of ob in an empty directory.
fn ob(args: &[&str]) -> (Option<i32>, String, String) {
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let output = Command::new(OB)
        .args(args)
        .current_dir(dir.path())
        .env("OB_CONFIG_DIR", dir.path().join("config"))
        .env("NO_COLOR", "1")
        .env_remove("OB_GROUPS_TRIAL_TRACE")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let text = |bytes| String::from_utf8(bytes).unwrap();
    (
        output.status.code(),
        text(output.stdout),
        text(output.stderr),
    )
}

#[test]
fn version_and_help_are_the_ordinary_ones_in_either_build() {
    let version = format!(
        "ob {} (OpenBindings {}, revision {})\n",
        env!("CARGO_PKG_VERSION"),
        openbindings::APPLIED_SPEC_RELEASE,
        &openbindings::APPLIED_SPEC_REVISION[..7]
    );
    assert_eq!(ob(&["--version"]), (Some(0), version, String::new()));

    for args in [&["--help"][..], &["-h"], &["completion", "bash"]] {
        let (code, stdout, stderr) = ob(args);
        assert_eq!((code, stderr.as_str()), (Some(0), ""), "{args:?}");
        assert!(!stdout.is_empty(), "{args:?}");
        // The first is part of the export's marker too.
        for marker in ["groups-trial", "runtime-trial", "json-input", "json-answer"] {
            assert!(!stdout.contains(marker), "{args:?}: {marker}");
        }
    }
}

#[test]
fn trial_groups_are_not_ordinary_commands_in_either_build() {
    for args in [["runtime", "obi"], ["toolkit", "list"]] {
        let (code, stdout, stderr) = ob(&args);
        assert_eq!((code, stdout.as_str()), (Some(2), ""), "{args:?}");
        assert!(stderr.starts_with("error: "), "{args:?}: {stderr}");
    }
}

#[test]
fn markers_are_answered_only_in_an_opted_in_build() {
    for (args, answer) in TRIALS {
        let (code, stdout, stderr) = ob(args);
        if OPTED_IN {
            assert_eq!((code, stderr.as_str()), (Some(0), ""), "{args:?}");
            assert!(stdout.contains(answer), "{args:?}: {stdout}");
        } else {
            assert_eq!((code, stdout.as_str()), (Some(2), ""), "{args:?}");
            assert!(stderr.starts_with("error: "), "{args:?}: {stderr}");
        }
    }
}

/// Refusing the markers would not show that the trials were left out.
#[test]
fn trial_text_is_only_in_an_opted_in_executable() {
    let bytes = std::fs::read(OB).unwrap();
    let text = String::from_utf8_lossy(&bytes);
    for embedded in EMBEDDED {
        assert_eq!(text.contains(embedded), OPTED_IN, "{embedded}");
    }
}
