//! Real runs of the probe, the small program in tests/program. It records
//! every start, so each test knows the processes it caused and looks at, or
//! stops, no other. What a failed test leaves ends by itself.
mod common;
#[cfg(windows)]
#[path = "run/windows.rs"]
mod windows;
use common::Folder;
use ob_runner::{Cause, Ended, Failure, Limits, NotStarted, Program, run};
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
#[cfg(unix)]
use {
    common::pid,
    rustix::process::{Signal, kill_process},
    std::os::unix::{fs::PermissionsExt, process::ExitStatusExt},
};

const PROBE: &str = env!("CARGO_BIN_EXE_ob-runner-probe");
/// Waits long enough that a call which does not need them is told apart.
const PATIENT: Limits = Limits {
    stdout: 32 << 20,
    stderr: 64 << 10,
    stop: Duration::from_secs(15),
    linger: Duration::from_secs(15),
    outlived: || {},
};
const SOON: Duration = Duration::from_secs(5);

async fn wait_for(folder: &Folder, starts: usize) {
    while folder.started().len() < starts {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// Run one test under a time limit of its own, which holds even where the
/// code under test blocks the thread.
fn test<F: Future<Output = ()>>(body: impl FnOnce() -> F + Send + 'static) {
    let (done, finished) = mpsc::channel();
    let running = thread::spawn(move || {
        let mut runtime = tokio::runtime::Builder::new_current_thread();
        runtime.enable_all().build().unwrap().block_on(body());
        done.send(()).unwrap();
    });
    match finished.recv_timeout(Duration::from_secs(30)) {
        Err(mpsc::RecvTimeoutError::Timeout) => panic!("the test did not end in 30 seconds"),
        _ => running.join().unwrap(),
    }
}

fn words(words: &[&str]) -> Vec<String> {
    words.iter().map(|word| (*word).to_owned()).collect()
}

async fn probe(
    folder: &Folder,
    words: &[&str],
    stdin: &[u8],
    limits: Limits,
) -> Result<Ended, Failure> {
    let words = self::words(words);
    let program = Program {
        file: Path::new(PROBE),
        words: &words,
        stdin: Some(stdin),
        folder: folder.path(),
        environment: None,
        nesting: None,
        mark: None,
    };
    run(&program, &limits).await
}

/// Start the probe, drop the call a little after `starts` processes run in
/// the folder, and give how long the drop took.
async fn drop_midway(
    folder: &Folder,
    words: &[&str],
    stdin: &[u8],
    limits: Limits,
    starts: usize,
) -> Duration {
    let mut call = Box::pin(probe(folder, words, stdin, limits));
    let midway = async {
        wait_for(folder, starts).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    tokio::select! {
        ended = &mut call => panic!("ended by itself: {ended:?}"),
        () = midway => {}
    }
    let begun = Instant::now();
    drop(call);
    begun.elapsed()
}

#[test]
fn an_answer_has_the_exit_code_and_both_outputs() {
    test(|| async {
        let folder = Folder::new();
        let given = [
            "warn=careful",
            "exit=4",
            "two words",
            "",
            "$HOME `id` * \"' \\",
            "line\nend",
            "héllo 🦀",
            "--",
        ];
        // The steps after `echo` are words to repeat, not steps to take.
        let mut all = vec!["warn=careful", "echo"];
        all.extend(given);
        let ended = probe(&folder, &all, b"", Limits::default()).await.unwrap();
        assert_eq!(ended.status.code(), Some(0));
        let expected: String = given.iter().map(|word| format!("{word}\0")).collect();
        assert_eq!(ended.stdout, expected.as_bytes());
        assert_eq!(ended.stderr.bytes, b"careful");
        assert_eq!(ended.stderr.omitted, 0);
        folder.assert_gone(1);

        let ended = probe(&folder, &["say=no", "exit=4"], b"", Limits::default());
        let ended = ended.await.unwrap();
        assert_eq!(
            (ended.status.code(), &ended.stdout[..]),
            (Some(4), &b"no"[..])
        );
        folder.assert_gone(2);
    });
}

#[test]
fn large_input_and_both_outputs_pass_at_once() {
    test(|| async {
        let folder = Folder::new();
        let input: Vec<u8> = (0..8 << 20).map(|i: u32| (i % 251) as u8).collect();
        let limits = Limits {
            stderr: 1000,
            ..Limits::default()
        };
        let ended = probe(&folder, &["copy"], &input, limits).await.unwrap();
        assert!(ended.status.success());
        assert!(ended.stdout == input);
        let (omitted, kept) = input.split_at(input.len() - 1000);
        assert_eq!(ended.stderr.bytes, kept);
        assert_eq!(ended.stderr.omitted, omitted.len() as u64);
        folder.assert_gone(1);
    });
}

#[test]
fn output_past_the_limit_stops_the_program() {
    test(|| async {
        let folder = Folder::new();
        let limits = Limits {
            stdout: 300_000,
            ..Limits::default()
        };
        let ended = probe(&folder, &["fill=300000"], b"", limits).await.unwrap();
        assert_eq!(ended.stdout.len(), 300_000);
        for (runs, step) in [(2, "fill=300001"), (3, "flood")] {
            let result = probe(&folder, &["warn=oh", step, "sleep"], b"", limits).await;
            let Err(Failure::Started { cause, stderr }) = result else {
                panic!("{step}: {result:?}");
            };
            assert!(matches!(cause, Cause::TooMuchOutput), "{step}: {cause:?}");
            assert_eq!(stderr.omitted, 0, "{step}");
            folder.assert_gone(runs);
        }
    });
}

#[test]
fn endless_standard_error_holds_up_neither_the_answer_nor_the_caller() {
    test(|| async {
        let folder = Folder::new();
        // The caller, on the same thread, gets its turn to drop the call.
        let input = vec![b'x'; 10 << 20];
        drop_midway(&folder, &["flood-stderr"], &input, PATIENT, 1).await;
        folder.assert_gone(1);
        // So does the end of the program, though what it started goes on.
        let steps = ["child=flood-stderr", "say=done"];
        let result = probe(&folder, &steps, b"", Limits::default()).await;
        assert!(
            matches!(&result, Err(Failure::Started { cause: Cause::OutputHeld(_), stderr })
                if stderr.bytes.len() == 64 << 10 && stderr.omitted > 0),
            "{result:?}"
        );
        folder.assert_gone(3);
    });
}

#[test]
fn no_input_is_not_an_empty_input() {
    test(|| async {
        let folder = Folder::new();
        let words = words(&["input", "copy"]);
        for (stdin, expected) in [(Some(&b""[..]), "pipe"), (None, "device")] {
            let program = Program {
                file: Path::new(PROBE),
                words: &words,
                stdin,
                folder: folder.path(),
                environment: None,
                nesting: None,
                mark: None,
            };
            let ended = run(&program, &Limits::default()).await.unwrap();
            assert_eq!(ended.stdout, expected.as_bytes());
        }
        folder.assert_gone(2);
    });
}

#[cfg(unix)]
const PRINTS_VARIABLES: (&str, &str) = ("/usr/bin/env", "-0");
#[cfg(windows)]
const PRINTS_VARIABLES: (&str, &str) = (PROBE, "variables");

#[test]
fn a_given_environment_is_all_the_program_sees() {
    test(|| async {
        let folder = Folder::new();
        let given = [("ONLY", "this = one"), ("EMPTY", "")];
        let given = given.map(|(name, value)| (name.to_owned(), value.to_owned()));
        let mut own: Vec<_> = std::env::vars_os().collect();
        // macOS takes these away from its own programs, but not where its
        // protection is off, as on GitHub's machines. Cargo sets one.
        own.retain(|(name, _)| !name.to_string_lossy().starts_with("DYLD_"));
        let mut marked = own.clone();
        marked.push(("EMPTY".into(), "mark".into()));
        for (environment, mark, expected) in [
            (
                Some(&given[..]),
                None,
                b"EMPTY=\0ONLY=this = one\0".to_vec(),
            ),
            (Some(&[][..]), None, Vec::new()),
            (None, None, listed(own)),
            // In the place of one that was given, and beside the program's own.
            (
                Some(&given[..]),
                Some(("EMPTY", "mark")),
                b"EMPTY=mark\0ONLY=this = one\0".to_vec(),
            ),
            (None, Some(("EMPTY", "mark")), listed(marked)),
        ] {
            let program = Program {
                file: Path::new(PRINTS_VARIABLES.0),
                words: &words(&[PRINTS_VARIABLES.1]),
                stdin: None,
                folder: folder.path(),
                environment,
                nesting: None,
                mark,
            };
            let ended = run(&program, &Limits::default()).await.unwrap();
            let mut seen: Vec<_> = ended.stdout.split_inclusive(|&byte| byte == 0).collect();
            seen.retain(|line| !line.starts_with(b"DYLD_"));
            seen.sort_unstable();
            // An own variable can be a secret, so not both sides are shown.
            assert!(
                seen.concat() == expected,
                "{environment:?} {mark:?}: {} seen, {} expected",
                seen.len(),
                expected.iter().filter(|&&byte| byte == 0).count()
            );
        }
    });
}

/// Variables as they are printed, sorted.
fn listed(variables: Vec<(std::ffi::OsString, std::ffi::OsString)>) -> Vec<u8> {
    let line = |(name, value): (std::ffi::OsString, std::ffi::OsString)| {
        [
            name.as_encoded_bytes(),
            b"=",
            value.as_encoded_bytes(),
            b"\0",
        ]
        .concat()
    };
    let mut lines: Vec<_> = variables.into_iter().map(line).collect();
    lines.sort_unstable();
    lines.concat()
}

#[test]
fn a_program_may_leave_its_input_unread() {
    test(|| async {
        let folder = Folder::new();
        let input = vec![b'x'; 10 << 20];
        let ended = probe(&folder, &["say=ok"], &input, Limits::default()).await;
        assert_eq!(ended.unwrap().stdout, b"ok");
        folder.assert_gone(1);
    });
}

#[test]
fn dropping_the_call_leaves_no_process() {
    test(|| async {
        let folder = Folder::new();
        let input = vec![b'x'; 10 << 20];
        let steps = ["child=sleep", "sleep"];
        let took = drop_midway(&folder, &steps, &input, PATIENT, 2).await;
        folder.assert_gone(2);
        // Each ended when asked, so nothing waited for the time to kill.
        assert!(took < SOON, "{took:?}");
    });
}

#[test]
fn a_child_that_ignores_the_request_to_end_is_killed() {
    test(|| async {
        let folder = Folder::new();
        // Windows kills at once, and nothing is asked before.
        let asked = if cfg!(windows) {
            Duration::ZERO
        } else {
            Limits::default().stop
        };
        let steps = ["child=deaf,sleep", "sleep"];
        let took = drop_midway(&folder, &steps, b"", Limits::default(), 2).await;
        folder.assert_gone(2);
        assert!(took >= asked && took < SOON, "{took:?}");
        // So is one that holds no output and outlives the program.
        let steps = ["child-apart=deaf,sleep", "sleep"];
        let took = drop_midway(&folder, &steps, b"", Limits::default(), 4).await;
        folder.assert_gone(4);
        assert!(took >= asked && took < SOON, "{took:?}");
    });
}

/// The program ends at once, and the time is there for what it leaves too.
/// Unix only: Windows has no request to end that every program hears.
#[cfg(unix)]
#[test]
fn a_child_that_holds_no_output_has_time_to_end() {
    test(|| async {
        let folder = Folder::new();
        let script = r#"(trap 'sleep 0.4; echo > tidied; exit' TERM; echo > ready; while [ -e ready ]; do sleep 0.05; done) >/dev/null 2>&1 &
            until [ -e ready ]; do sleep 0.01; done; echo $$ > starts; exec sleep 20"#;
        let mut call = Box::pin(sh(&folder, script, &PATIENT));
        tokio::select! {
            ended = &mut call => panic!("ended by itself: {ended:?}"),
            () = wait_for(&folder, 1) => {}
        }
        let begun = Instant::now();
        drop(call);
        let took = begun.elapsed();
        assert!(folder.path().join("tidied").exists(), "{took:?}");
        assert!(took < SOON, "{took:?}");
    });
}

#[test]
fn a_stopped_call_never_makes_its_input_look_whole() {
    test(|| async {
        let folder = Folder::new();
        // It reads on while it is asked to end, and would note an end.
        let input = vec![b'x'; 10 << 20];
        drop_midway(&folder, &["deaf", "sip"], &input, Limits::default(), 1).await;
        folder.assert_gone(1);
        assert!(!folder.path().join("whole").exists());
    });
}

#[test]
fn output_that_something_left_behind_holds_is_no_answer() {
    test(|| async {
        let folder = Folder::new();
        let steps = ["child=deaf,sleep", "say=done", "exit=3"];
        let result = probe(&folder, &steps, b"", Limits::default()).await;
        assert!(
            matches!(&result, Err(Failure::Started { cause: Cause::OutputHeld(status), .. })
                if status.code() == Some(3)),
            "{result:?}"
        );
        folder.assert_gone(2);
    });
}

/// End a process that outlived its test's program.
fn end(process: u32) {
    #[cfg(unix)]
    kill_process(pid(process), Signal::KILL).unwrap();
    #[cfg(windows)]
    {
        let mut end = std::process::Command::new("taskkill");
        let end = end.args(["/F", "/PID", &process.to_string()]).output();
        let end = end.unwrap();
        assert!(end.status.success(), "{end:?}");
    }
}

#[test]
fn what_holds_no_standard_output_may_outlive_an_answer() {
    test(|| async {
        // Standard error is waited for a while, but it is no part of the answer.
        for (child, limits) in [
            ("child-apart=sleep", PATIENT),
            ("child-warns=warn=late,sleep", Limits::default()),
        ] {
            let folder = Folder::new();
            let begun = Instant::now();
            let ended = probe(&folder, &[child, "say=done"], b"", limits).await;
            assert_eq!(ended.unwrap().stdout, b"done", "{child}");
            assert!(begun.elapsed() < SOON, "{child}");
            wait_for(&folder, 2).await;
            let left = folder.alive();
            assert_eq!(left.len(), 1, "{child}");
            end(left[0]);
            folder.assert_gone(2);
        }
    });
}

/// Unix only: on Windows every end has a status.
#[cfg(unix)]
#[test]
fn an_end_by_a_signal_has_no_exit_code() {
    test(|| async {
        let folder = Folder::new();
        let call = probe(&folder, &["say=part", "sleep"], b"", Limits::default());
        let kill = async {
            wait_for(&folder, 1).await;
            kill_process(pid(folder.started()[0]), Signal::KILL).unwrap();
        };
        let (ended, ()) = tokio::join!(call, kill);
        let status = ended.unwrap().status;
        assert_eq!((status.code(), status.signal()), (None, Some(9)));
        folder.assert_gone(1);
    });
}

/// Unix only: sessions and `/dev/tty`. On Windows the program has a console
/// of its own, which has a test there.
#[cfg(unix)]
#[test]
fn the_program_has_no_terminal_to_ask_at() {
    test(|| async {
        let folder = Folder::new();
        let ended = probe(&folder, &["leads", "terminal"], b"", Limits::default()).await;
        assert_eq!(ended.unwrap().stdout, b"leads true terminal false");
        folder.assert_gone(1);
    });
}

#[test]
fn what_cannot_start_says_so() {
    async fn refused(file: &Path, words: &[&str], folder: &Path) -> NotStarted {
        let words = self::words(words);
        let program = Program {
            file,
            words: &words,
            stdin: Some(b"input"),
            folder,
            environment: None,
            nesting: None,
            mark: None,
        };
        match run(&program, &Limits::default()).await {
            Err(Failure::NotStarted(why)) => why,
            other => panic!("{other:?}"),
        }
    }
    fn file(why: &NotStarted) -> io::ErrorKind {
        match why {
            NotStarted::File(error) => error.kind(),
            other => panic!("{other:?}"),
        }
    }
    test(|| async {
        let folder = Folder::new();
        let here = folder.path();
        let probe = Path::new(PROBE);
        assert_eq!(
            file(&refused(&here.join("missing"), &[], here).await),
            io::ErrorKind::NotFound
        );
        let copy: PathBuf = here.join("copy");
        fs::copy(PROBE, &copy).unwrap();
        forbid(&copy, 0o644);
        for not_executable in [&copy, here] {
            assert_eq!(
                file(&refused(not_executable, &[], here).await),
                io::ErrorKind::PermissionDenied
            );
        }
        let relative = Path::new("copy");
        assert_eq!(
            file(&refused(relative, &[], here).await),
            io::ErrorKind::InvalidInput
        );
        assert_eq!(
            file(&refused(probe, &["say=a\0b"], here).await),
            io::ErrorKind::InvalidInput
        );
        let long = "x".repeat(8 << 20);
        assert_eq!(
            file(&refused(probe, &[&long], here).await),
            io::ErrorKind::ArgumentListTooLong
        );
        for no_folder in [&here.join("missing"), &copy] {
            let why = refused(probe, &[], no_folder).await;
            assert!(matches!(why, NotStarted::Folder(_)), "{why:?}");
        }
        folder.assert_gone(0);
    });
}

/// Nobody may execute this file or enter this folder any more.
#[cfg(unix)]
fn forbid(path: &Path, mode: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}
#[cfg(windows)]
fn forbid(path: &Path, _: u32) {
    let mut deny = std::process::Command::new("icacls");
    // Everyone, by the number that has no language.
    let deny = deny.arg(path).args(["/deny", "*S-1-1-0:(X)"]).output();
    let deny = deny.unwrap();
    assert!(deny.status.success(), "{deny:?}");
}

/// A file of `text` that this user may execute.
fn executable(folder: &Folder, name: &str, text: &[u8]) -> PathBuf {
    let file = folder.path().join(name);
    fs::write(&file, text).unwrap();
    #[cfg(unix)]
    fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
    file
}

#[cfg(unix)]
/// The process that the script `sh` starts noted in the file `noted`.
fn noted(folder: &Folder) -> Option<rustix::process::Pid> {
    let text = fs::read_to_string(folder.path().join("noted")).ok()?;
    Some(pid(text.strip_suffix('\n')?.parse().unwrap()))
}

#[cfg(unix)]
async fn sh(folder: &Folder, script: &str, limits: &Limits) -> Result<Ended, Failure> {
    let words = words(&["-c", script]);
    let program = Program {
        file: Path::new("/bin/sh"),
        words: &words,
        stdin: None,
        folder: folder.path(),
        environment: None,
        nesting: None,
        mark: None,
    };
    run(&program, limits).await
}

/// No shell is asked to make sense of it.
#[test]
fn a_file_that_is_no_program_is_refused() {
    test(|| async {
        let folder = Folder::new();
        // Windows says it of a program for a processor that nobody has.
        #[cfg(windows)]
        let other = {
            let mut other = fs::read(PROBE).unwrap();
            let header = u32::from_le_bytes(other[60..64].try_into().unwrap()) as usize;
            assert_eq!(&other[header..header + 4], b"PE\0\0");
            other[header + 4..header + 6].copy_from_slice(&[0xfe, 0xff]);
            other
        };
        // The start of a Linux program for such a processor.
        #[cfg(unix)]
        let other = b"\x7fELF\x02\x01\x01\0\0\0\0\0\0\0\0\0\x02\0\xff\xfe\x01\0\0\0";
        for (name, text) in [
            ("lines", &b"echo ran > proof\n"[..]),
            ("empty", b""),
            ("other", &other[..]),
        ] {
            let program = Program {
                file: &executable(&folder, name, text),
                words: &[],
                stdin: None,
                folder: folder.path(),
                environment: None,
                nesting: None,
                mark: None,
            };
            let result = run(&program, &Limits::default()).await;
            assert!(
                matches!(result, Err(Failure::NotStarted(NotStarted::NotAProgram))),
                "{name}: {result:?}"
            );
        }
        assert!(!folder.path().join("proof").exists());
    });
}

/// Unix only: no script is a program on Windows.
#[cfg(unix)]
#[test]
fn a_script_that_names_its_interpreter_is_a_program() {
    test(|| async {
        let folder = Folder::new();
        let program = Program {
            file: &executable(&folder, "script", b"#!/bin/sh\necho \"$0|$1|$X\"\n"),
            words: &words(&["a b"]),
            stdin: None,
            folder: folder.path(),
            environment: Some(&[("X".into(), "x".into())]),
            nesting: None,
            mark: None,
        };
        let ended = run(&program, &Limits::default()).await.unwrap();
        let script = format!("{}|a b|x\n", program.file.display());
        assert_eq!(String::from_utf8(ended.stdout).unwrap(), script);
    });
}

#[test]
fn a_folder_this_user_may_not_enter_is_to_blame() {
    test(|| async {
        let folder = Folder::new();
        let closed = folder.path().join("closed");
        fs::create_dir(&closed).unwrap();
        forbid(&closed, 0o600);
        let program = Program {
            file: Path::new(PROBE),
            words: &[],
            stdin: None,
            folder: &closed,
            environment: None,
            nesting: None,
            mark: None,
        };
        let result = run(&program, &Limits::default()).await;
        assert!(
            matches!(&result, Err(Failure::NotStarted(NotStarted::Folder(why)))
                if why.kind() == io::ErrorKind::PermissionDenied),
            "{result:?}"
        );
    });
}

/// The documented limit of a stop: ob stops the program and its group.
/// macOS reports a paused program where only an ended one is asked for.
/// Unix only: Windows pauses threads, not processes, and reports no end for it.
#[cfg(unix)]
#[test]
fn a_paused_program_has_not_ended() {
    test(|| async {
        let folder = Folder::new();
        let script = "echo $$ >> starts; kill -STOP $$; echo done";
        let brief = Limits {
            stop: Duration::from_millis(100),
            linger: Duration::from_millis(100),
            ..PATIENT
        };
        for goes_on in [true, false] {
            let mut call = Box::pin(sh(&folder, script, &brief));
            let paused = async {
                wait_for(&folder, 1).await;
                // Several times as long as the runner waits before it looks again.
                tokio::time::sleep(Duration::from_secs(1)).await;
            };
            tokio::select! {
                ended = &mut call => panic!("taken for ended: {ended:?}"),
                () = paused => {}
            }
            if goes_on {
                kill_process(pid(folder.started()[0]), Signal::CONT).unwrap();
                let ended = call.await.unwrap();
                assert_eq!(
                    (ended.status.code(), &*ended.stdout),
                    (Some(0), &b"done\n"[..])
                );
                fs::remove_file(folder.path().join("starts")).unwrap();
            }
        }
        folder.assert_gone(1);
    });
}

/// Unix only: nothing leaves a job on Windows, which has a test there.
#[cfg(unix)]
#[test]
fn what_has_a_group_of_its_own_outlives_the_stop() {
    test(|| async {
        let folder = Folder::new();
        // Not `set -m`: without a terminal, dash leaves its jobs in its group.
        let script = r#"perl -e 'setpgrp; open(F, ">noted"); print F "$$\n"; close F; exec "sleep", "20"' &
            until [ -s noted ]; do sleep 0.01; done; echo $$ > starts; exec yes"#;
        let result = sh(
            &folder,
            script,
            &Limits {
                stdout: 1000,
                ..PATIENT
            },
        )
        .await;
        assert!(
            matches!(
                result,
                Err(Failure::Started {
                    cause: Cause::TooMuchOutput,
                    ..
                })
            ),
            "{result:?}"
        );
        folder.assert_gone(1);
        kill_process(noted(&folder).unwrap(), Signal::KILL).expect("the job goes on");
    });
}

/// A program that starts so many processes and then sleeps. Each of them starts
/// the next and ends, again and again, all in the group or job of the program. One
/// that still runs once [look_for_survivors] was called adds to `survived`. So none
/// is counted that ended by itself before the stop did, however slow the computer.
/// Without that they end after a minute.
#[cfg(unix)]
async fn hopping(folder: &Folder, count: usize, limits: &Limits) -> Result<Ended, Failure> {
    let hop =
        br#"$SIG{TERM} = "IGNORE"; $end = time + 60; open(F, ">>starts"); print F "$$\n"; close F;
        while (!-e "stopped") { exit 0 if time > $end; my $next = fork; next unless defined $next; exit 0 if $next; }
        open(F, ">>survived"); print F "x";"#;
    fs::write(folder.path().join("hop.pl"), hop).unwrap();
    let one = "perl hop.pl >/dev/null 2>&1 </dev/null &\n";
    sh(folder, &(one.repeat(count) + "exec sleep 20"), limits).await
}
#[cfg(windows)]
async fn hopping(folder: &Folder, count: usize, limits: &Limits) -> Result<Ended, Failure> {
    let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    let end = since.unwrap().as_millis() + 60_000;
    let one = format!("child-apart=hop={end}");
    let mut steps = vec![one.as_str(); count];
    steps.push("sleep");
    probe(folder, &steps, b"", *limits).await
}
fn look_for_survivors(folder: &Folder) {
    fs::write(folder.path().join("stopped"), "").unwrap();
}
fn survived(folder: &Folder) -> usize {
    let survived = fs::metadata(folder.path().join("survived"));
    survived.map_or(0, |survived| survived.len() as usize)
}

/// A signal to the group misses some of them each time.
#[test]
fn many_processes_that_keep_starting_others_are_stopped() {
    test(|| async {
        let folder = Folder::new();
        let limits = Limits::default();
        let mut call = Box::pin(hopping(&folder, 20, &limits));
        tokio::select! {
            ended = &mut call => panic!("ended by itself: {ended:?}"),
            () = wait_for(&folder, 20) => {}
        }
        drop(call);
        look_for_survivors(&folder);
        tokio::time::sleep(Duration::from_millis(4500)).await;
        assert_eq!(survived(&folder), 0);
    });
}

#[test]
fn a_process_that_keeps_starting_another_is_stopped() {
    test(|| async {
        // It would be found if nobody stopped it.
        let left = Folder::new();
        let limits = Limits::default();
        let mut left_alone = Box::pin(hopping(&left, 1, &limits));
        let get_there = async {
            wait_for(&left, if cfg!(windows) { 2 } else { 1 }).await;
            look_for_survivors(&left);
            while survived(&left) == 0 {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        };
        tokio::select! {
            ended = &mut left_alone => panic!("ended by itself: {ended:?}"),
            () = get_there => {}
        }
        let folders: Vec<_> = (0..6).map(|_| Folder::new()).collect();
        for folder in &folders {
            let mut call = Box::pin(hopping(folder, 1, &limits));
            let midway = async {
                // The program notes itself only on Windows.
                wait_for(folder, if cfg!(windows) { 2 } else { 1 }).await;
                tokio::time::sleep(Duration::from_millis(150)).await;
            };
            tokio::select! {
                ended = &mut call => panic!("ended by itself: {ended:?}"),
                () = midway => {}
            }
            drop(call);
            look_for_survivors(folder);
        }
        tokio::time::sleep(Duration::from_millis(4500)).await;
        let survived: usize = folders.iter().map(survived).sum();
        assert_eq!(survived, 0);
    });
}

/// A read of no bytes is not the end of an output.
#[test]
fn a_write_of_nothing_does_not_end_an_output() {
    test(|| async {
        let folder = Folder::new();
        let mut steps = vec!["say=a"];
        steps.extend(["pause=50", "nothing", "nothing", "pause=50", "say=b"].repeat(3));
        let ended = probe(&folder, &steps, b"", Limits::default()).await;
        assert_eq!(ended.unwrap().stdout, b"abbb");
        folder.assert_gone(1);
    });
}
