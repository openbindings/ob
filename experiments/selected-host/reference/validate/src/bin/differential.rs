//! [CHECK] `OB_BASELINE=/path/to/ob differential`: compare a built ob with
//! the trial CLIs built beside this binary (`cargo build --bins` first).
//! Exits 0 when nothing differs but wording, 1 on a mismatch, 2 when it
//! cannot run.
use ob_host_trial::differential;
use std::{env::consts::EXE_SUFFIX, path::Path, process::ExitCode};

fn main() -> ExitCode {
    let Some(ob) = std::env::var_os("OB_BASELINE") else {
        eprintln!("error: set OB_BASELINE to the path of a built ob binary");
        return ExitCode::from(2);
    };
    let Some(here) = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
    else {
        eprintln!("error: cannot find the directory of this binary");
        return ExitCode::from(2);
    };
    let ours = [
        ("A", here.join(format!("trial-a{EXE_SUFFIX}"))),
        ("B", here.join(format!("trial-b{EXE_SUFFIX}"))),
    ];
    for (_, program) in &ours {
        if !program.is_file() {
            eprintln!(
                "error: {} is not built; run cargo build --bins first",
                program.display()
            );
            return ExitCode::from(2);
        }
    }
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let outcome = match differential::compare(Path::new(&ob), &ours, &fixtures) {
        Ok(outcome) => outcome,
        Err(error) => {
            eprintln!("error: the check could not run: {error}");
            return ExitCode::from(2);
        }
    };
    for note in &outcome.notes {
        println!("note: {note}");
    }
    for mismatch in &outcome.mismatches {
        println!("mismatch: {mismatch}");
    }
    println!(
        "{} cases, {} mismatches, {} wording notes",
        outcome.cases,
        outcome.mismatches.len(),
        outcome.notes.len()
    );
    ExitCode::from(u8::from(!outcome.mismatches.is_empty()))
}
