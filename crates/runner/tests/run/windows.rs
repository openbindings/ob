//! What only Windows does, or does by other means.
use super::*;

/// The probe's other echo gives the words as Rust reads them.
#[test]
fn the_c_runtime_reads_each_word_as_it_was_given() {
    test(|| async {
        let folder = Folder::new();
        let given = [
            "a b",
            "",
            r#"""#,
            r#"a"b"#,
            r#""quoted""#,
            r"\",
            r"C:\a folder\",
            r#"\\" \""#,
            r#"a\\"#,
            "\t",
            "a\r\nb",
            "%PATH%",
            "^&|<>()!",
            "'a b'",
            "*",
            "@file",
            "héllo 🦀",
            "/c",
            "--",
        ];
        let words = [&["echo-c"], &given[..]].concat();
        let ended = probe(&folder, &words, b"", Limits::default()).await;
        let read = String::from_utf8(ended.unwrap().stdout).unwrap();
        let read: Vec<_> = read.split_terminator('\0').collect();
        assert_eq!(read, given);
        folder.assert_gone(1);
    });
}

#[test]
fn a_status_has_all_of_its_32_bits() {
    test(|| async {
        let folder = Folder::new();
        for status in [256, 0x7fff_ffff, 0xc000_0005, u32::MAX] {
            let step = format!("exit={}", status.cast_signed());
            let ended = probe(&folder, &[&step], b"", Limits::default()).await;
            let ended = ended.unwrap().status.code().map(i32::cast_unsigned);
            assert_eq!(ended, Some(status));
        }
        folder.assert_gone(4);
    });
}

#[test]
fn a_file_for_the_shell_is_refused_however_it_is_named() {
    test(|| async {
        let folder = Folder::new();
        let script = b"@echo ran> \"%~dp0proof\"\r\n";
        fs::write(folder.path().join("a.bat"), script).unwrap();
        fs::write(folder.path().join("b.cmd"), script).unwrap();
        // Windows takes the last three for the same two files.
        for name in ["a.bat", "b.cmd", "B.CMD", "a.bat.", "b.cmd. ."] {
            let program = Program {
                file: &folder.path().join(name),
                words: &words(&["a\" & echo b"]),
                stdin: None,
                folder: folder.path(),
                environment: None,
                nesting: None,
                mark: None,
            };
            let result = run(&program, &Limits::default()).await;
            assert!(
                matches!(result, Err(Failure::NotStarted(NotStarted::ShellScript))),
                "{name}: {result:?}"
            );
        }
        assert!(!folder.path().join("proof").exists());
    });
}

/// Whatever the system says of these names, it must not run the script.
#[test]
fn no_other_name_gets_a_file_for_the_shell_to_run() {
    test(|| async {
        let folder = Folder::new();
        let at = |name: &str| folder.path().join(name);
        let proof = at("proof");
        fs::write(at("a.bat"), "@echo ran> proof\r\n").unwrap();
        // Run as such a file should be, it leaves the proof.
        let mut shell = std::process::Command::new(at("a.bat"));
        let ran = shell.current_dir(folder.path()).output().unwrap();
        assert!(proof.exists(), "{ran:?}");
        fs::remove_file(&proof).unwrap();

        std::os::windows::fs::symlink_file(at("a.bat"), at("link.exe")).unwrap();
        fs::hard_link(at("a.bat"), at("same.exe")).unwrap();
        let verbatim = |name| PathBuf::from(format!(r"\\?\{}", at(name).display()));
        for file in [
            verbatim("a.bat"),
            verbatim("a.bat."),
            verbatim("a.bat "),
            at("a.bat::$DATA"),
            verbatim("a.bat::$DATA"),
            at("link.exe"),
            at("same.exe"),
        ] {
            let program = Program {
                file: &file,
                words: &words(&["a\" & echo b"]),
                stdin: None,
                folder: folder.path(),
                environment: None,
                nesting: None,
                mark: None,
            };
            let result = run(&program, &Limits::default()).await;
            let file = file.display();
            assert!(!proof.exists(), "{file} ran: {result:?}");
            assert!(result.is_err(), "{file}: {result:?}");
        }
    });
}

/// The help tells people so. It is why a binding must give cmd no word from the
/// input.
#[test]
fn cmd_can_run_a_part_of_a_word() {
    test(|| async {
        let folder = Folder::new();
        let shell = std::env::var_os("ComSpec").unwrap();
        let program = Program {
            file: Path::new(&shell),
            words: &words(&["/c", "echo", "x\" & echo ran> proof & \""]),
            stdin: None,
            folder: folder.path(),
            environment: None,
            nesting: None,
            mark: None,
        };
        let result = run(&program, &Limits::default()).await;
        assert!(folder.path().join("proof").exists(), "{result:?}");
    });
}

#[test]
fn a_program_runs_in_a_folder_that_is_named_with_the_verbatim_start() {
    test(|| async {
        let folder = Folder::new();
        let verbatim = format!(r"\\?\{}", folder.path().display());
        let run_in = async |here: &str| {
            let program = Program {
                file: Path::new(PROBE),
                words: &words(&["folder"]),
                stdin: None,
                folder: Path::new(here),
                environment: None,
                nesting: None,
                mark: None,
            };
            run(&program, &Limits::default()).await
        };
        let ended = run_in(&verbatim).await.unwrap();
        let said = String::from_utf8(ended.stdout).unwrap();
        assert_eq!(Path::new(&said), folder.path());

        // Without its start this would be the folder beside it.
        fs::create_dir(folder.path().join("a")).unwrap();
        let dot = format!(r"{verbatim}\a.");
        fs::create_dir(&dot).unwrap();
        let result = run_in(&dot).await;
        let refused = matches!(
            &result,
            Err(Failure::NotStarted(NotStarted::Folder(why)))
                if why.kind() == io::ErrorKind::InvalidFilename
        );
        assert!(refused, "{result:?}");
        folder.assert_gone(1);
        assert!(!folder.path().join("a").join("starts").exists());
        fs::remove_dir(dot).unwrap();
    });
}

/// Another part of this process has a handle that any program could inherit.
#[test]
fn the_program_has_no_handle_but_its_streams() {
    use std::{io::Read, os::windows::io::AsRawHandle};
    use windows_sys::Win32::Foundation::{HANDLE_FLAG_INHERIT, SetHandleInformation};
    test(|| async {
        let folder = Folder::new();
        let (mut held, holds) = io::pipe().unwrap();
        // SAFETY: the handle is open.
        let set = unsafe {
            SetHandleInformation(
                holds.as_raw_handle(),
                HANDLE_FLAG_INHERIT,
                HANDLE_FLAG_INHERIT,
            )
        };
        assert_ne!(set, 0, "{}", io::Error::last_os_error());
        let mut call = Box::pin(probe(&folder, &["sleep"], b"", Limits::default()));
        tokio::select! {
            ended = &mut call => panic!("ended by itself: {ended:?}"),
            () = wait_for(&folder, 1) => {}
        }
        drop(holds);
        // It has an end only if the program holds no other end of it.
        let (tell, told) = mpsc::channel();
        thread::spawn(move || tell.send(held.read(&mut [0])));
        let end = told.recv_timeout(SOON);
        assert_eq!(
            folder.alive().len(),
            1,
            "it must still run for this to count"
        );
        assert!(matches!(end, Ok(Ok(0))), "{end:?}");
        drop(call);
        folder.assert_gone(1);
    });
}

#[test]
fn a_child_that_left_everything_else_is_still_stopped() {
    test(|| async {
        let folder = Folder::new();
        let steps = ["child-detached=sleep", "sleep"];
        drop_midway(&folder, &steps, b"", PATIENT, 2).await;
        folder.assert_gone(2);
        // It asks to be started outside, and Windows does not do it.
        let ended = probe(&folder, &["child-outside=sleep"], b"", PATIENT).await;
        assert_eq!(ended.unwrap().stdout, b"Err(PermissionDenied)");
        folder.assert_gone(3);
    });
}

/// The documented difference: Windows hands on more than the child was given.
#[test]
fn a_child_with_other_streams_can_still_hold_the_output() {
    test(|| async {
        let folder = Folder::new();
        let steps = ["child-careless=sleep", "say=done"];
        let result = probe(&folder, &steps, b"", Limits::default()).await;
        assert!(
            matches!(
                result,
                Err(Failure::Started {
                    cause: Cause::OutputHeld(_),
                    ..
                })
            ),
            "{result:?}"
        );
        folder.assert_gone(2);
    });
}

#[test]
fn the_program_has_a_console_of_its_own() {
    test(|| async {
        let folder = Folder::new();
        let ended = probe(&folder, &["console"], b"", Limits::default()).await;
        let ended = String::from_utf8(ended.unwrap().stdout).unwrap();
        assert_eq!(ended, "1, alone true");
        folder.assert_gone(1);
    });
}

/// Where a test that started itself again finds its folder.
const HERE: &str = "OB_RUNNER_TEST_FOLDER";
/// This test program again, for the test `name` alone.
fn again(name: &str, folder: &Folder) -> std::process::Command {
    let mut host = std::process::Command::new(std::env::current_exe().unwrap());
    host.args(["--exact", &format!("windows::{name}"), "--nocapture"]);
    host.env(HERE, folder.path());
    host
}

/// This test starts itself again to have a process that it can kill.
#[test]
fn what_runs_ends_with_the_process_that_ran_it() {
    const STEPS: [&str; 2] = ["child-apart=sleep", "sleep"];
    if let Some(folder) = std::env::var_os(HERE) {
        test(|| async move {
            let program = Program {
                file: Path::new(PROBE),
                words: &words(&STEPS),
                stdin: None,
                folder: Path::new(&folder),
                environment: None,
                nesting: None,
                mark: None,
            };
            panic!("{:?}", run(&program, &PATIENT).await);
        });
    }
    test(|| async {
        let folder = Folder::new();
        let mut host = std::process::Command::new(std::env::current_exe().unwrap());
        host.args([
            "--exact",
            "windows::what_runs_ends_with_the_process_that_ran_it",
        ]);
        let mut host = host.env(HERE, folder.path()).spawn().unwrap();
        let begun = Instant::now();
        while folder.started().len() < 2 && begun.elapsed() < SOON * 2 {
            assert_eq!(host.try_wait().unwrap(), None, "the host ended by itself");
            thread::sleep(Duration::from_millis(5));
        }
        let ran = folder.alive().len();
        host.kill().unwrap();
        host.wait().unwrap();
        assert_eq!(ran, 2);
        folder.assert_gone(2);
    });
}

/// Some terminals and build machines run everything in a job of their own that
/// lets nothing out. This test starts itself again to be in one.
#[test]
fn a_program_starts_from_inside_another_job() {
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    use windows_sys::Win32::System::{
        JobObjects::{AssignProcessToJobObject, CreateJobObjectW},
        Threading::GetCurrentProcess,
    };
    if std::env::var_os(HERE).is_none() {
        let folder = Folder::new();
        let mut host = again("a_program_starts_from_inside_another_job", &folder);
        let host = host.output().unwrap();
        assert!(host.status.success(), "{host:?}");
        return folder.assert_gone(3);
    }
    // SAFETY: the job is new and has no name, and the process is this one.
    let _job = unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        assert!(!job.is_null(), "{}", io::Error::last_os_error());
        let put = AssignProcessToJobObject(job, GetCurrentProcess());
        assert_ne!(put, 0, "{}", io::Error::last_os_error());
        OwnedHandle::from_raw_handle(job)
    };
    test(|| async {
        let folder = Folder::given(std::env::var_os(HERE).unwrap().into());
        let ended = probe(&folder, &["say=ran"], b"", Limits::default()).await;
        assert_eq!(ended.unwrap().stdout, b"ran");
        // A stop still ends all of it, and not this process.
        drop_midway(&folder, &["child-apart=sleep", "sleep"], b"", PATIENT, 3).await;
        folder.assert_gone(3);
    });
}

#[test]
fn a_path_that_is_too_long_is_said_to_be() {
    test(|| async {
        let folder = Folder::new();
        let part = "x".repeat(100);
        let deep = folder.path().join(&part).join(&part).join(&part);
        fs::create_dir_all(&deep).unwrap();
        let file = deep.join("probe.exe");
        fs::copy(PROBE, &file).unwrap();
        for (what, file, here) in [
            ("file", &*file, folder.path()),
            ("folder", Path::new(PROBE), &deep),
        ] {
            let program = Program {
                file,
                words: &words(&["say=ran"]),
                stdin: None,
                folder: here,
                environment: None,
                nesting: None,
                mark: None,
            };
            let result = run(&program, &Limits::default()).await;
            let says = format!("the path of the {what} is longer than Windows allows");
            match &result {
                Err(Failure::NotStarted(NotStarted::File(why) | NotStarted::Folder(why))) => {
                    assert!(why.to_string().starts_with(&says), "{result:?}");
                }
                _ => panic!("{what}: {result:?}"),
            }
        }
        folder.assert_gone(0);
    });
}
