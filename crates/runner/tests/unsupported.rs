//! Where ob does not run programs yet, it says that nothing ran.
#![cfg(not(unix))]
use ob_runner::{Failure, Limits, NotStarted, Program, run};

#[test]
fn a_run_is_refused_before_it_starts() {
    let folder = tempfile::tempdir().unwrap();
    let program = Program {
        file: std::path::Path::new(env!("CARGO_BIN_EXE_ob-runner-probe")),
        words: &[],
        stdin: None,
        folder: folder.path(),
        environment: None,
        mark: None,
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let result = runtime.block_on(run(&program, &Limits::default()));
    assert!(matches!(
        result,
        Err(Failure::NotStarted(NotStarted::Unsupported))
    ));
    assert!(!folder.path().join("starts").exists());
}
