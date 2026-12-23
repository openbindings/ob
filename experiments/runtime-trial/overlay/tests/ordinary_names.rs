//! PD-8 trial: `ob validate` gives one document the same verdict before two
//! groups are registered, once they are, and once a registration under its own
//! name is refused. That refusal changes neither group. It tests an isolated
//! prototype, not a feature of ob.
#![cfg(ob_runtime_trial)]
use serde_json::Value;
use std::{
    fs,
    process::{Command, Output, Stdio},
};
use tempfile::TempDir;

/// What `ob validate` finds non-conformant, with four findings.
const DRAFT: &str = include_str!("fixtures/validate/draft.obi.json");
/// Each application's name, native, and answer for [TEXT].
const APPS: [[&str; 3]; 2] = [
    ["lists", "text.sort-lines", "a\nb two\n"],
    ["notes", "text.count-words", "3\n"],
];
const TEXT: &str = "b two\na\n";

struct Files(TempDir);

impl Files {
    fn new() -> Self {
        let files = Self(tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap());
        files.write("draft.obi.json", DRAFT);
        files.write("text", TEXT);
        for [name, native, _] in APPS {
            let obi = r#"{"openbindings":"0.2.0","operations":{"process":{}}}"#;
            let row = format!(r#"{{"name":"run","operation":"process","native":"{native}"}}"#);
            files.write(name, obi);
            files.write(
                &format!("{name}-grants"),
                &format!(r#"{{"expose":[{row}]}}"#),
            );
        }
        files
    }

    fn write(&self, name: &str, text: &str) {
        fs::write(self.0.path().join(name), text).unwrap();
    }

    fn ob(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_ob"))
            .args(args)
            .current_dir(self.0.path())
            .env("OB_CONFIG_DIR", self.0.path().join("config"))
            .env("NO_COLOR", "1")
            .env_remove("OB_GROUPS_TRIAL_TRACE")
            .stdin(Stdio::null())
            .output()
            .unwrap()
    }

    /// The ordinary command's verdict as text and as JSON, with no marker.
    fn verdict(&self) -> [Output; 2] {
        [
            self.ob(&["validate", "draft.obi.json"]),
            self.ob(&["validate", "draft.obi.json", "-F", "json"]),
        ]
    }

    fn groups(&self, args: &[&str]) -> Output {
        self.ob(&[&["--groups-trial", "state", "--"], args].concat())
    }

    /// Register the texts of `app` as `name`.
    fn register(&self, name: &str, app: &str) -> Output {
        let grants = format!("{app}-grants");
        self.groups(&["toolkit", "register", name, app, &grants])
    }

    /// Both listings, which have each group's revision, and a call of each.
    fn served(&self) -> [Output; 4] {
        [
            self.groups(&["toolkit", "list", "--long"]),
            self.groups(&["--help"]),
            self.groups(&[APPS[0][0], "run", "text"]),
            self.groups(&[APPS[1][0], "run", "text"]),
        ]
    }
}

/// Standard output of a run that succeeded and said nothing else.
#[track_caller]
fn answer(run: &Output) -> &str {
    assert_eq!(run.status.code(), Some(0), "{run:?}");
    assert!(run.stderr.is_empty(), "{run:?}");
    std::str::from_utf8(&run.stdout).unwrap()
}

#[test]
fn ob_validate_is_the_same_beside_two_groups_and_a_refused_claim_to_its_name() {
    let files = Files::new();
    let before = files.verdict();
    // A verdict on the document, and not a failure that would also repeat.
    for run in &before {
        assert_eq!(run.status.code(), Some(1), "{run:?}");
    }
    let text = std::str::from_utf8(&before[0].stdout).unwrap();
    assert!(
        text.contains("draft.obi.json: non-conformant, 4 findings ("),
        "{text}"
    );
    let report: Value = serde_json::from_slice(&before[1].stdout).unwrap();
    assert_eq!(report["documents"][0]["conclusion"], "non-conformant");

    for [name, ..] in APPS {
        let registered = files.register(name, name);
        let said = format!("registered {name} at revision 1\n");
        assert_eq!(answer(&registered), said);
    }
    // Status, standard output and standard error, byte for byte.
    assert_eq!(files.verdict(), before);
    let served = files.served();
    let listed: Vec<_> = answer(&served[0])
        .lines()
        .filter(|line| !line.starts_with(' '))
        .collect();
    let expected = APPS.map(|[name, ..]| format!("{name}: revision 1, 1 commands"));
    assert_eq!(listed, expected);
    answer(&served[1]);
    for ([.., expected], call) in APPS.iter().zip(&served[2..]) {
        assert_eq!(answer(call), *expected);
    }

    // The texts just accepted as notes, so only the name can be at fault.
    let refused = files.register("validate", "notes");
    assert_eq!(refused.status.code(), Some(3), "{refused:?}");
    assert!(refused.stdout.is_empty(), "{refused:?}");
    let why = String::from_utf8_lossy(&refused.stderr);
    assert!(why.contains("it is ob's own command"), "{why}");
    assert_eq!(files.verdict(), before);
    assert_eq!(files.served(), served);
}
