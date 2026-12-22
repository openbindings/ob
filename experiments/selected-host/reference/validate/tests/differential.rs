//! The differential check against an externally built ob, given as
//! OB_BASELINE. Ignored by default because it needs that binary; run with
//! `cargo test --test differential -- --ignored`. It fails, rather than
//! passes, when OB_BASELINE is unset.
use ob_host_trial::differential;
use std::path::{Path, PathBuf};

#[test]
#[ignore = "needs OB_BASELINE, the path of a built ob"]
fn both_designs_match_the_ob_baseline() {
    let ob = std::env::var_os("OB_BASELINE").expect("OB_BASELINE names a built ob binary");
    let ours = [
        ("A", PathBuf::from(env!("CARGO_BIN_EXE_trial-a"))),
        ("B", PathBuf::from(env!("CARGO_BIN_EXE_trial-b"))),
    ];
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let outcome = differential::compare(Path::new(&ob), &ours, &fixtures).unwrap();
    for note in &outcome.notes {
        println!("note: {note}");
    }
    assert!(outcome.cases > 0);
    assert!(
        outcome.mismatches.is_empty(),
        "{}",
        outcome.mismatches.join("\n")
    );
}

/// The cases themselves need no ob: every fixture, and the inputs only
/// standard input or a missing file give.
#[test]
fn the_cases_cover_every_fixture_and_the_streams() {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let cases = differential::cases(&fixtures).unwrap();
    let labels: Vec<_> = cases.iter().map(|case| case.label.as_str()).collect();
    for expected in [
        "valid.obi.json",
        "malformed.json",
        "unsupported.obi.json",
        "app.obi.json",
        "missing file",
        "empty standard input",
        "deep standard input",
    ] {
        assert!(labels.contains(&expected), "{expected} in {labels:?}");
    }
}
