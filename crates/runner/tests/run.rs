//! Real runs of the probe, the small program in tests/program. It records
//! every start, so each test knows the processes it caused and looks at, or
//! stops, no other. What a failed test leaves ends by itself.
#![cfg(unix)]
use ob_runner::{Cause, Ended, Failure, Limits, NotStarted, Program, run};
use rustix::process::{Pid, Signal, kill_process, test_kill_process};
use std::{
    fs, io,
    os::unix::{fs::PermissionsExt, process::ExitStatusExt},
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

const PROBE: &str = env!("CARGO_BIN_EXE_ob-runner-probe");
/// Waits long enough that a call which does not need them is told apart.
const PATIENT: Limits = Limits {
    stdout: 32 << 20,
    stderr: 64 << 10,
    stop: Duration::from_secs(15),
    linger: Duration::from_secs(15),
};
const SOON: Duration = Duration::from_secs(5);

/// A folder for one test's program to run in.
struct Folder(tempfile::TempDir);
impl Folder {
    fn new() -> Self {
        Self(tempfile::tempdir().unwrap())
    }
    fn path(&self) -> &Path {
        self.0.path()
    }
    /// The process each start recorded, in order.
    fn started(&self) -> Vec<Pid> {
        let starts = fs::read_to_string(self.path().join("starts")).unwrap_or_default();
        let complete = starts.split_inclusive('\n').filter(|l| l.ends_with('\n'));
        complete
            .map(|line| Pid::from_raw(line.trim().parse().unwrap()).unwrap())
            .collect()
    }
    fn alive(&self) -> Vec<Pid> {
        let mut started = self.started();
        started.retain(|&process| test_kill_process(process).is_ok());
        started
    }
    /// Nothing that started here is left, give or take the moment the system
    /// takes to collect a process whose parent has gone.
    fn assert_gone(&self, starts: usize) {
        assert_eq!(self.started().len(), starts);
        let limit = Instant::now() + Duration::from_secs(2);
        while !self.alive().is_empty() {
            assert!(Instant::now() < limit, "left: {:?}", self.alive());
            thread::sleep(Duration::from_millis(5));
        }
    }
    async fn wait_for(&self, starts: usize) {
        while self.started().len() < starts {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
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
        folder.wait_for(starts).await;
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
                mark: None,
            };
            let ended = run(&program, &Limits::default()).await.unwrap();
            assert_eq!(ended.stdout, expected.as_bytes());
        }
        folder.assert_gone(2);
    });
}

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
                file: Path::new("/usr/bin/env"),
                words: &words(&["-0"]),
                stdin: None,
                folder: folder.path(),
                environment,
                mark,
            };
            let ended = run(&program, &Limits::default()).await.unwrap();
            let mut seen: Vec<_> = ended.stdout.split_inclusive(|&byte| byte == 0).collect();
            seen.retain(|line| !line.starts_with(b"DYLD_"));
            seen.sort_unstable();
            assert!(seen.concat() == expected, "{environment:?}");
        }
    });
}

/// Variables as `env -0` prints them, sorted.
fn listed(variables: Vec<(std::ffi::OsString, std::ffi::OsString)>) -> Vec<u8> {
    use std::os::unix::ffi::OsStringExt;
    let line = |(name, value): (std::ffi::OsString, std::ffi::OsString)| {
        [name.into_vec(), b"=".into(), value.into_vec(), b"\0".into()].concat()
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
        let steps = ["child=deaf,sleep", "sleep"];
        let took = drop_midway(&folder, &steps, b"", Limits::default(), 2).await;
        folder.assert_gone(2);
        assert!(took >= Limits::default().stop && took < SOON, "{took:?}");
        // So is one that holds no output and outlives the program.
        let steps = ["child-apart=deaf,sleep", "sleep"];
        let took = drop_midway(&folder, &steps, b"", Limits::default(), 4).await;
        folder.assert_gone(4);
        assert!(took >= Limits::default().stop && took < SOON, "{took:?}");
    });
}

/// The program ends at once, and the time is there for what it leaves too.
#[test]
fn a_child_that_holds_no_output_has_time_to_end() {
    test(|| async {
        let folder = Folder::new();
        let script = r#"(trap 'sleep 0.4; echo > tidied; exit' TERM; echo > ready; while :; do sleep 0.05; done) >/dev/null 2>&1 &
            until [ -e ready ]; do sleep 0.01; done; echo $$ > starts; exec sleep 20"#;
        let mut call = Box::pin(sh(&folder, script, &PATIENT));
        tokio::select! {
            ended = &mut call => panic!("ended by itself: {ended:?}"),
            () = folder.wait_for(1) => {}
        }
        let begun = Instant::now();
        drop(call);
        let took = begun.elapsed();
        assert!(folder.path().join("tidied").exists(), "{took:?}");
        assert!(took < SOON, "{took:?}");
    });
}

/// Nobody is waited for where nobody is left.
#[test]
fn a_program_alone_that_ends_when_asked_holds_up_nobody() {
    test(|| async {
        let mut quickest = Duration::MAX;
        for _ in 0..5 {
            let folder = Folder::new();
            let took = drop_midway(&folder, &["sleep"], b"", PATIENT, 1).await;
            folder.assert_gone(1);
            quickest = quickest.min(took);
        }
        // Mostly the five signals to kill, with 5 ms between them.
        assert!(quickest < Duration::from_millis(100), "{quickest:?}");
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
            folder.wait_for(2).await;
            let left = folder.alive();
            assert_eq!(left.len(), 1, "{child}");
            kill_process(left[0], Signal::KILL).unwrap();
            folder.assert_gone(2);
        }
    });
}

#[test]
fn an_end_by_a_signal_has_no_exit_code() {
    test(|| async {
        let folder = Folder::new();
        let call = probe(&folder, &["say=part", "sleep"], b"", Limits::default());
        let kill = async {
            folder.wait_for(1).await;
            kill_process(folder.started()[0], Signal::KILL).unwrap();
        };
        let (ended, ()) = tokio::join!(call, kill);
        let status = ended.unwrap().status;
        assert_eq!((status.code(), status.signal()), (None, Some(9)));
        folder.assert_gone(1);
    });
}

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
        fs::set_permissions(&copy, fs::Permissions::from_mode(0o644)).unwrap();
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

/// A file of `text` that this user may execute.
fn executable(folder: &Folder, name: &str, text: &[u8]) -> PathBuf {
    let file = folder.path().join(name);
    fs::write(&file, text).unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
    file
}

/// The process that the script `sh` starts noted in the file `noted`.
fn noted(folder: &Folder) -> Option<Pid> {
    let text = fs::read_to_string(folder.path().join("noted")).ok()?;
    let id = text.strip_suffix('\n')?.parse().unwrap();
    Pid::from_raw(id)
}

async fn sh(folder: &Folder, script: &str, limits: &Limits) -> Result<Ended, Failure> {
    let words = words(&["-c", script]);
    let program = Program {
        file: Path::new("/bin/sh"),
        words: &words,
        stdin: None,
        folder: folder.path(),
        environment: None,
        mark: None,
    };
    run(&program, limits).await
}

/// No shell is asked to make sense of it.
#[test]
fn a_file_that_is_no_program_is_refused() {
    test(|| async {
        let folder = Folder::new();
        for (name, text) in [
            ("lines", &b"echo ran > proof\n"[..]),
            ("empty", b""),
            // The start of a Linux program for a processor that nobody has.
            (
                "other",
                b"\x7fELF\x02\x01\x01\0\0\0\0\0\0\0\0\0\x02\0\xff\xfe\x01\0\0\0",
            ),
        ] {
            let program = Program {
                file: &executable(&folder, name, text),
                words: &[],
                stdin: None,
                folder: folder.path(),
                environment: None,
                mark: None,
            };
            let result = run(&program, &Limits::default()).await;
            assert!(
                matches!(result, Err(Failure::NotStarted(NotStarted::NotAProgram))),
                "{name}: {result:?}"
            );
        }
        assert!(!folder.path().join("proof").exists());
        // A script that names its interpreter is one.
        let program = Program {
            file: &executable(&folder, "script", b"#!/bin/sh\necho \"$0|$1|$X\"\n"),
            words: &words(&["a b"]),
            stdin: None,
            folder: folder.path(),
            environment: Some(&[("X".into(), "x".into())]),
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
        fs::set_permissions(&closed, fs::Permissions::from_mode(0o600)).unwrap();
        let program = Program {
            file: Path::new(PROBE),
            words: &[],
            stdin: None,
            folder: &closed,
            environment: None,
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
                folder.wait_for(1).await;
                // Several times as long as the runner waits before it looks again.
                tokio::time::sleep(Duration::from_secs(1)).await;
            };
            tokio::select! {
                ended = &mut call => panic!("taken for ended: {ended:?}"),
                () = paused => {}
            }
            if goes_on {
                kill_process(folder.started()[0], Signal::CONT).unwrap();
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

/// Each of many starts the next and ends, for at most three seconds, all in the
/// group of one program. A signal to the group misses some of them each time.
#[test]
fn many_processes_that_keep_starting_others_are_stopped() {
    test(|| async {
        let hop = br#"$SIG{TERM} = "IGNORE"; $end = time + 3; open(F, ">>starts"); print F "$$\n"; close F;
            while (time < $end) { my $next = fork; next unless defined $next; exit 0 if $next; }
            open(F, ">>survived"); print F "$$\n";"#;
        let script = "for one in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20; do
            perl hop.pl >/dev/null 2>&1 </dev/null & done; exec sleep 20";
        let folder = Folder::new();
        fs::write(folder.path().join("hop.pl"), hop).unwrap();
        let limits = Limits::default();
        let mut call = Box::pin(sh(&folder, script, &limits));
        tokio::select! {
            ended = &mut call => panic!("ended by itself: {ended:?}"),
            () = folder.wait_for(20) => {}
        }
        drop(call);
        tokio::time::sleep(Duration::from_millis(4500)).await;
        let survived = fs::read_to_string(folder.path().join("survived")).unwrap_or_default();
        assert_eq!(survived.lines().count(), 0);
    });
}

/// Each generation starts the next and ends, for at most three seconds.
#[test]
fn a_process_that_keeps_starting_another_is_stopped() {
    test(|| async {
        let hop = br#"$SIG{TERM} = "IGNORE"; $end = time + 3; open(F, ">>starts"); print F "$$\n"; close F;
            while (time < $end) { my $next = fork; next unless defined $next; exit 0 if $next; }
            open(F, ">survived");"#;
        let script = "perl hop.pl >/dev/null 2>&1 </dev/null & exec sleep 20";
        let folders: Vec<_> = (0..6).map(|_| Folder::new()).collect();
        for folder in &folders {
            fs::write(folder.path().join("hop.pl"), hop).unwrap();
            let limits = Limits::default();
            let mut call = Box::pin(sh(folder, script, &limits));
            let midway = async {
                folder.wait_for(1).await;
                tokio::time::sleep(Duration::from_millis(150)).await;
            };
            tokio::select! {
                ended = &mut call => panic!("ended by itself: {ended:?}"),
                () = midway => {}
            }
            drop(call);
        }
        tokio::time::sleep(Duration::from_millis(4500)).await;
        let survived = |folder: &&Folder| folder.path().join("survived").exists();
        assert_eq!(folders.iter().filter(survived).count(), 0);
    });
}
