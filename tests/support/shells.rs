//! Whether a test can use a shell, or the interpreter that drives one.
use std::{
    io::{self, Write},
    process::Command,
};

/// Whether `program` is here: it answers --version. On Windows `bash` names
/// WSL's launcher, which fails with no Linux installed. A test without its
/// shell checks nothing, so it says that on standard error, past the test
/// harness, which shows nothing of a test that passes. On GitHub the shells
/// that its machines have, or that ci.yml installs, must be there.
pub fn installed(program: &str) -> bool {
    let version = Command::new(program).arg("--version").output();
    if version.is_ok_and(|run| run.status.success()) {
        return true;
    }
    let promised = match program {
        "pwsh" => true,
        "bash" | "python3" => cfg!(unix),
        "zsh" => cfg!(target_os = "macos"),
        "fish" => cfg!(target_os = "linux"),
        _ => panic!("no rule for {program}"),
    };
    assert!(
        !promised || std::env::var_os("GITHUB_ACTIONS").is_none(),
        "{program} is missing on a GitHub machine that should have it"
    );
    let _ = writeln!(io::stderr(), "skipped: {program} is not installed here");
    false
}
