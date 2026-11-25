//! A signal that ends ob takes the run's own temporary file with it, and
//! nothing else (choice 77).
#![cfg(unix)]
use std::{
    fs,
    os::unix::process::{CommandExt, ExitStatusExt},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

const READ: &str = "{\"openbindings\":\"0.2.0\",\"operations\":{}}\n";

fn fmt(dir: &Path, ignored: Option<libc::c_int>) -> Child {
    let mut command = Command::new(env!("CARGO_BIN_EXE_ob"));
    command
        .args(["fmt", "doc.obi.json"])
        .current_dir(dir)
        .env("OB_CONFIG_DIR", dir.join("config"))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // SAFETY: signal is async-signal-safe.
    unsafe {
        command.pre_exec(move || {
            // A run in the background starts its commands ignoring Ctrl-C.
            for signal in [libc::SIGHUP, libc::SIGINT, libc::SIGTERM] {
                let action = if ignored == Some(signal) {
                    libc::SIG_IGN
                } else {
                    libc::SIG_DFL
                };
                libc::signal(signal, action);
            }
            Ok(())
        });
    }
    command.spawn().unwrap()
}
fn send(child: &Child, signal: libc::c_int) {
    // SAFETY: the child is not waited for yet, so its id is its own.
    let sent = unsafe { libc::kill(child.id() as libc::pid_t, signal) };
    assert_eq!(sent, 0);
}
/// The files beside the document, but for the one that is not ob's.
fn beside(dir: &Path) -> Vec<PathBuf> {
    fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| !path.ends_with("doc.obi.json") && !path.ends_with(".ob-other"))
        .collect()
}
/// Wait until the run has written its text and waits for the document.
fn written(dir: &Path, child: &mut Child) {
    let start = Instant::now();
    while !beside(dir)
        .first()
        .is_some_and(|file| fs::metadata(file).is_ok_and(|meta| meta.len() > 0))
    {
        assert!(child.try_wait().unwrap().is_none(), "ob ended");
        assert!(start.elapsed() < Duration::from_secs(10), "no file");
        thread::sleep(Duration::from_millis(2));
    }
    // It has been there, under the lock this test holds.
    thread::sleep(Duration::from_millis(100));
}
fn directory() -> tempfile::TempDir {
    let temp = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
    fs::write(temp.path().join("doc.obi.json"), READ).unwrap();
    fs::write(temp.path().join(".ob-other"), "another run's").unwrap();
    temp
}

#[test]
fn a_signal_that_ends_a_change_removes_its_own_temporary_file_alone() {
    for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
        let temp = directory();
        let dir = temp.path();
        // Another writer has the document, so the change waits for it.
        let other = fs::File::open(dir.join("doc.obi.json")).unwrap();
        other.lock().unwrap();
        let mut child = fmt(dir, None);
        written(dir, &mut child);
        send(&child, signal);
        let out = child.wait_with_output().unwrap();
        // It dies of the signal, which a shell gives as 130 for Ctrl-C, and
        // says nothing.
        assert_eq!(out.status.signal(), Some(signal), "{:?}", out.status);
        assert_eq!(String::from_utf8_lossy(&out.stderr), "");
        assert_eq!(String::from_utf8_lossy(&out.stdout), "");
        assert_eq!(beside(dir), Vec::<PathBuf>::new());
        assert_eq!(fs::read(dir.join(".ob-other")).unwrap(), b"another run's");
        assert_eq!(fs::read_to_string(dir.join("doc.obi.json")).unwrap(), READ);
    }
}

/// A signal a command was started ignoring, as under nohup, stays ignored.
#[test]
fn an_ignored_signal_leaves_the_change_to_finish() {
    let temp = directory();
    let dir = temp.path();
    let other = fs::File::open(dir.join("doc.obi.json")).unwrap();
    other.lock().unwrap();
    let mut child = fmt(dir, Some(libc::SIGHUP));
    written(dir, &mut child);
    send(&child, libc::SIGHUP);
    other.unlock().unwrap();
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(0), "{:?}", out.status);
    assert_eq!(beside(dir), Vec::<PathBuf>::new());
    assert_ne!(fs::read_to_string(dir.join("doc.obi.json")).unwrap(), READ);
}
