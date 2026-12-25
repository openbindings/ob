//! What ob promises on every system, and only the means of Windows can show there.
#![cfg(windows)]
use std::{
    fs,
    io::{self, Read, Write},
    os::windows::{ffi::OsStrExt, fs::OpenOptionsExt, io::AsRawHandle},
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
    sync::atomic::{AtomicUsize, Ordering::SeqCst},
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Storage::FileSystem::{
        FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, LOCKFILE_EXCLUSIVE_LOCK, LockFileEx,
        MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
    },
    System::IO::OVERLAPPED,
};

#[path = "support/programs.rs"]
#[allow(dead_code, reason = "tests/usage_kind.rs needs more of it")]
mod programs;

const PACKED: &str = r#"{"operations":{},"openbindings":"0.2.0"}"#;
const DOCUMENT: &str = "doc.obi.json";

/// A folder that holds a document and a file of somebody else's, and beside it
/// what the test needs itself.
struct Desk {
    /// Removed at the end, and on another volume in one test.
    _folders: Vec<tempfile::TempDir>,
    desk: PathBuf,
    work: PathBuf,
}
impl Desk {
    fn new() -> Self {
        Self::at(None)
    }
    fn at(volume: Option<&Path>) -> Self {
        let desk = tempfile::tempdir().unwrap();
        let work = match volume {
            Some(volume) => tempfile::tempdir_in(volume),
            None => tempfile::tempdir(),
        }
        .unwrap();
        let made = Self {
            desk: desk.path().into(),
            work: work.path().into(),
            _folders: vec![desk, work],
        };
        fs::write(made.document(), PACKED).unwrap();
        fs::write(made.work.join(".ob-other"), "another run's").unwrap();
        made
    }
    fn document(&self) -> PathBuf {
        self.work.join(DOCUMENT)
    }
    /// The same document for another program: by the same name, or by the one in the
    /// folder that is `behind` the share.
    fn elsewhere(&self, behind: bool) -> PathBuf {
        let document = self.document();
        if behind {
            Path::new(r"C:\").join(document.strip_prefix(SHARED).unwrap())
        } else {
            document
        }
    }
    fn text(&self) -> String {
        fs::read_to_string(self.document()).unwrap()
    }
    fn placed(&self, mut command: Command, args: &[&str]) -> Command {
        command
            .args(args)
            .current_dir(&self.work)
            .env("OB_CONFIG_DIR", self.desk.join("config"))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }
    fn ob(&self, args: &[&str]) -> Output {
        let command = Command::new(env!("CARGO_BIN_EXE_ob"));
        self.placed(command, args).output().unwrap()
    }
    fn with_ctrl_c(&self, args: &[&str]) -> Command {
        let ob = env!("CARGO_BIN_EXE_ob");
        self.placed(programs::with_ctrl_c(&self.desk, ob), args)
    }
    fn ctrl_c(&self, ob: Child) -> Output {
        programs::press_ctrl_c(&self.desk, ob.id());
        ob.wait_with_output().unwrap()
    }
    /// What lies beside the document that nobody put there.
    fn beside(&self) -> Vec<PathBuf> {
        fs::read_dir(&self.work)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| !path.ends_with(DOCUMENT) && !path.ends_with(".ob-other"))
            .collect()
    }
    /// Nothing is left of a change, and the file of somebody else is as it was.
    #[track_caller]
    fn is_tidy(&self, after: &str) {
        assert_eq!(self.beside(), Vec::<PathBuf>::new(), "{after}");
        let other = fs::read_to_string(self.work.join(".ob-other")).unwrap();
        assert_eq!(other, "another run's", "{after}");
    }
}

fn wait(for_what: &str, mut until: impl FnMut() -> bool) {
    let began = Instant::now();
    while !until() {
        assert!(began.elapsed() < Duration::from_secs(20), "{for_what}");
        thread::sleep(Duration::from_millis(5));
    }
}

/// The byte that ob locks in a document it changes (src/storage/windows.rs). A
/// lock of the whole file would keep ob from reading it.
fn lock(document: &Path) -> fs::File {
    let file = fs::File::open(document).unwrap();
    let mut at = OVERLAPPED::default();
    at.Anonymous.Anonymous.OffsetHigh = 1 << 30;
    // SAFETY: the handle is open and synchronous, and `at` outlives the call.
    let locked = unsafe {
        LockFileEx(
            file.as_raw_handle(),
            LOCKFILE_EXCLUSIVE_LOCK,
            0,
            1,
            0,
            &mut at,
        )
    };
    assert_ne!(locked, 0, "{}", std::io::Error::last_os_error());
    file
}

/// Ctrl-C ends a change with 130, and takes ob's own temporary file along.
#[test]
fn ctrl_c_during_a_change_removes_its_own_temporary_file_alone() {
    for change in [&["fmt", DOCUMENT][..], &["init", DOCUMENT, "--force"]] {
        let desk = Desk::new();
        // Another ob has the document, so this one waits with its text written.
        let other = lock(&desk.document());
        let mut ob = desk.with_ctrl_c(change).spawn().unwrap();
        // With --force, ob asks for the lock before it writes anything.
        if change[0] == "fmt" {
            wait("no temporary file", || {
                assert!(ob.try_wait().unwrap().is_none(), "ob ended");
                let beside = desk.beside();
                (beside.first()).is_some_and(|new| fs::metadata(new).is_ok_and(|new| new.len() > 0))
            });
        }
        thread::sleep(Duration::from_millis(300));
        let out = desk.ctrl_c(ob);
        assert_eq!(out.status.code(), Some(130), "{change:?}: {out:?}");
        assert!(out.stdout.is_empty() && out.stderr.is_empty(), "{out:?}");
        desk.is_tidy(&format!("{change:?}"));
        assert_eq!(desk.text(), PACKED);
        drop(other);
        assert_eq!(desk.ob(change).status.code(), Some(0));
    }
}

/// So does the end of the console, as when somebody closes its window.
#[test]
fn the_end_of_a_console_removes_the_temporary_file_too() {
    let desk = Desk::new();
    let other = lock(&desk.document());
    let close = desk.desk.join("close");
    let mut command = programs::at_a_terminal();
    command.arg(env!("CARGO_BIN_EXE_ob"));
    let mut console = desk
        .placed(command, &["fmt", DOCUMENT])
        .env("OB_SERVICE_TTY_CLOSE", &close)
        .spawn()
        .unwrap();
    wait("no temporary file", || {
        assert!(console.try_wait().unwrap().is_none(), "ob ended");
        let beside = desk.beside();
        (beside.first()).is_some_and(|new| fs::metadata(new).is_ok_and(|new| new.len() > 0))
    });
    thread::sleep(Duration::from_millis(300));
    fs::write(&close, "").unwrap();
    let out = console.wait_with_output().unwrap();
    assert!(!out.status.success(), "{out:?}");
    desk.is_tidy(&format!("{out:?}"));
    assert_eq!(desk.text(), PACKED);
    drop(other);
}

/// Whatever ob is doing: here it reads.
#[test]
fn ctrl_c_ends_with_130_and_no_document() {
    let desk = Desk::new();
    let mut command = desk.with_ctrl_c(&["bundle", "-"]);
    let mut ob = command.stdin(Stdio::piped()).spawn().unwrap();
    let mut input = ob.stdin.take().unwrap();
    // More than a pipe holds: once it is written, ob reads.
    input.write_all(&vec![b' '; 1 << 20]).unwrap();
    let start = br#"{"openbindings":"0.2.0","operations":{"pending":"#;
    input.write_all(start).unwrap();
    let out = desk.ctrl_c(ob);
    drop(input);
    assert_eq!(out.status.code(), Some(130), "{out:?}");
    assert!(out.stdout.is_empty() && out.stderr.is_empty(), "{out:?}");
}

/// Many programs open a file so that nobody else may change it, or put another
/// in its place, until they close it.
#[test]
fn a_document_that_another_program_has_open_stays_as_it_is() {
    for (shares, others) in [
        (FILE_SHARE_READ, "may read"),
        (FILE_SHARE_READ | FILE_SHARE_WRITE, "may read and write"),
    ] {
        for change in [&["fmt", DOCUMENT][..], &["init", DOCUMENT, "--force"]] {
            let desk = Desk::new();
            let open = fs::OpenOptions::new()
                .read(true)
                .share_mode(shares)
                .open(desk.document())
                .unwrap();
            let out = desk.ob(change);
            let said = String::from_utf8(out.stderr).unwrap();
            let case = format!("others {others}, {change:?}: {said}");
            assert_eq!(out.status.code(), Some(2), "{case}");
            assert_eq!(desk.text(), PACKED, "{case}");
            desk.is_tidy(&case);
            assert!(
                said.starts_with("error: cannot write doc.obi.json: "),
                "{case}"
            );
            // What helps is to close it there.
            let hint = said.lines().last().unwrap();
            assert!(hint.starts_with("hint: close it in "), "{case}");
            drop(open);
            assert_eq!(desk.ob(change).status.code(), Some(0), "{case}");
        }
    }
}

/// Two ob change the document at once, again and again. Each change that ob says
/// it made is in the document. A run that finds the document changed since it read
/// it is refused and writes nothing. It is then started again, reads the document
/// as it is now and adds its operation to that. Each makes 25 changes, and more
/// until a run was refused so, since the two have not met before that.
fn at_once(volume: Option<&Path>) {
    const CHANGES: usize = 25;
    let desk = Desk::at(volume);
    let refused = AtomicUsize::new(0);
    let run = |who: &str| {
        let (mut made, mut failed) = (0, 0);
        while made < CHANGES || refused.load(SeqCst) == 0 {
            assert!(made < 20 * CHANGES, "{volume:?}: the two never met");
            let more = desk.desk.join(format!("{who}{made}.obi.json"));
            let operation =
                format!(r#"{{"openbindings":"0.2.0","operations":{{"acme.{who}{made}":{{}}}}}}"#);
            fs::write(&more, operation).unwrap();
            loop {
                let out = desk.ob(&["merge", DOCUMENT, more.to_str().unwrap()]);
                if out.status.success() {
                    break;
                }
                let said = String::from_utf8_lossy(&out.stderr);
                assert!(said.starts_with("error: "), "{who}{made}: {out:?}");
                if said.contains("(ERR_DOCUMENT_CHANGED)") {
                    refused.fetch_add(1, SeqCst);
                } else {
                    // Such as a document that is being replaced right now.
                    println!("{who}{made}: {}", said.lines().next().unwrap());
                    failed += 1;
                    assert!(failed < 20 * CHANGES, "{volume:?}: {who} gets nowhere");
                }
            }
            made += 1;
        }
        (made, failed)
    };
    let (a, b) = thread::scope(|scope| {
        let other = scope.spawn(|| run("b"));
        (run("a"), other.join().unwrap())
    });
    let document: serde_json::Value = serde_json::from_str(&desk.text()).unwrap();
    let there = document["operations"].as_object().unwrap();
    let lost: Vec<_> = [("a", a.0), ("b", b.0)]
        .into_iter()
        .flat_map(|(who, made)| (0..made).map(move |n| format!("acme.{who}{n}")))
        .filter(|name| !there.contains_key(name))
        .collect();
    assert_eq!((lost, there.len()), (vec![], a.0 + b.0), "{volume:?}");
    desk.is_tidy(&format!("{volume:?}"));
    println!(
        "{volume:?}: {} changes made, {} runs refused since the document had changed, {} failed otherwise",
        a.0 + b.0,
        refused.load(SeqCst),
        a.1 + b.1
    );
}

#[test]
fn changes_made_at_once_are_all_kept() {
    at_once(None);
}

/// A file system can lack the rename that puts a file in the place of one that is
/// open: FAT32 and exFAT, as on many USB sticks, and a share. CI makes one of each
/// (tests/support/volumes.ps1).
fn volumes() -> Vec<String> {
    let volumes = std::env::var("OB_TEST_VOLUMES").expect("OB_TEST_VOLUMES names the folders");
    volumes.split(';').map(str::to_owned).collect()
}

/// The share, on this computer. A program that opens a file by its name there is known
/// to the same client as ob, which could refuse ob by itself. One that opens it in the
/// folder behind the share is not, so the server decides, as it does for a program on
/// another computer.
const SHARED: &str = r"\\localhost\C$\";

/// Runs `on` on each volume, on the share once with the other program in the folder
/// behind it. One that fails keeps no other from being run.
fn with_another_program(on: impl Fn(&str, bool) + Sync) {
    let mut runs: Vec<_> = volumes()
        .into_iter()
        .map(|volume| (volume, false))
        .collect();
    let share = runs.iter().find(|(volume, _)| volume.starts_with(SHARED));
    runs.push((share.expect("no share").0.clone(), true));
    let mut failed = runs.clone();
    failed.retain(|(volume, behind)| {
        let on = &on;
        thread::scope(|scope| scope.spawn(move || on(volume, *behind)).join()).is_err()
    });
    assert!(failed.is_empty(), "volume, behind the share: {failed:?}");
}

#[test]
#[ignore = "needs the folders in OB_TEST_VOLUMES"]
fn a_volume_without_the_newer_rename_keeps_all_changes_made_at_once() {
    for volume in volumes() {
        at_once(Some(Path::new(&volume)));
    }
}

/// There ob holds a file while it replaces a document. One that nobody has open
/// keeps nobody out. One that somebody has open does, for 20 seconds.
#[test]
#[ignore = "needs the folders in OB_TEST_VOLUMES"]
fn a_volume_without_the_newer_rename_is_blocked_only_by_who_is_there() {
    let on = |volume: &str| {
        let desk = Desk::at(Some(Path::new(volume)));
        let turn = desk.work.join(".ob-turn");
        // Left behind, as after a power cut.
        fs::write(&turn, "").unwrap();
        let out = desk.ob(&["fmt", DOCUMENT]);
        assert_eq!(out.status.code(), Some(0), "{volume}: {out:?}");
        assert_ne!(desk.text(), PACKED, "{volume}");
        desk.is_tidy(volume);

        // The document and its folder are as before.
        let fails = |seconds: std::ops::Range<u64>, says: [&str; 3]| {
            fs::write(desk.document(), PACKED).unwrap();
            let began = Instant::now();
            let out = desk.ob(&["fmt", DOCUMENT]);
            let took = began.elapsed().as_secs();
            let said = String::from_utf8(out.stderr).unwrap();
            let case = format!("{volume}, {took} s: {said}");
            assert_eq!(out.status.code(), Some(2), "{case}");
            assert!(seconds.contains(&took), "{case}");
            for part in says {
                assert!(said.contains(part), "{part:?} is missing: {case}");
            }
            assert_eq!(desk.text(), PACKED, "{case}");
            assert_eq!(desk.beside(), std::slice::from_ref(&turn), "{case}");
        };
        fs::write(&turn, "").unwrap();
        let mode = fs::metadata(&turn).unwrap().permissions();
        let mut read_only = mode.clone();
        read_only.set_readonly(true);
        fs::set_permissions(&turn, read_only).unwrap();
        fails(0..10, ["ob cannot use ", ".ob-turn", "hint: remove "]);
        fs::set_permissions(&turn, mode).unwrap();

        let mut open = fs::OpenOptions::new();
        let open = open.write(true).share_mode(0).open(&turn).unwrap();
        fails(
            18..40,
            [
                "another ob is probably at work",
                ".ob-turn",
                "hint: run the command again",
            ],
        );
        drop(open);
        let out = desk.ob(&["fmt", DOCUMENT]);
        assert_eq!(out.status.code(), Some(0), "{volume}: {out:?}");
        desk.is_tidy(volume);
    };
    thread::scope(|scope| {
        for volume in volumes() {
            scope.spawn(move || on(&volume));
        }
    });
}

const SAVED: &str = r#"{"openbindings":"0.2.0","operations":{"acme.saved":{}}}"#;

/// Another program, such as a virus scanner, can have a new file for a moment.
fn put(file: &Path, text: &str) {
    wait("the file stays in use", || fs::write(file, text).is_ok());
}

/// An editor that has the document open. It saves and closes it at `when`.
fn editor(document: &Path) -> fs::File {
    let mut options = fs::OpenOptions::new();
    let options = (options.write(true)).share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE);
    let mut editor = None;
    wait("the document stays in use", || {
        editor = options.open(document).ok();
        editor.is_some()
    });
    editor.unwrap()
}
fn save(mut editor: fs::File, when: Instant) {
    // A sleep alone can end a millisecond late.
    thread::sleep(when.saturating_duration_since(Instant::now() + Duration::from_millis(2)));
    while Instant::now() < when {
        std::hint::spin_loop();
    }
    editor.write_all(SAVED.as_bytes()).unwrap();
}

/// Whoever has the document open can be saving it. ob tries again after a pause of
/// 5 ms, and keeps what was saved. The save comes a quarter of a millisecond later in
/// each round, and so at every point of that.
#[test]
#[ignore = "needs the folders in OB_TEST_VOLUMES"]
fn a_volume_without_the_newer_rename_keeps_a_save_made_between_two_tries() {
    with_another_program(|volume, behind| {
        let desk = Desk::at(Some(Path::new(volume)));
        let turn = desk.work.join(".ob-turn");
        for round in 0..40 {
            put(&desk.document(), PACKED);
            let editor = editor(&desk.elsewhere(behind));
            let ob = Command::new(env!("CARGO_BIN_EXE_ob"));
            let ob = desk.placed(ob, &["fmt", DOCUMENT]).spawn().unwrap();
            // From here on ob has its turn, and tries for 2 seconds.
            wait("no turn", || desk.beside().contains(&turn));
            let later = Duration::from_millis(50) + round * Duration::from_micros(250);
            save(editor, Instant::now() + later);
            let out = ob.wait_with_output().unwrap();
            let case = format!("{volume}, editor behind it {behind}, round {round}: {out:?}");
            assert_eq!(desk.text(), SAVED, "{case}");
            assert_eq!(out.status.code(), Some(3), "{case}");
            let said = String::from_utf8_lossy(&out.stderr);
            assert!(said.contains("(ERR_DOCUMENT_CHANGED)"), "{case}");
            desk.is_tidy(&case);
        }
    });
}

/// What that rests on, without ob: nobody opens a document alone while somebody has
/// it open. So a save by who had it open before is not lost if the document is compared
/// so before each rename. How many are lost if it is compared while others can have it
/// open is printed: about as often would the test above fail in one round without that.
#[test]
#[ignore = "needs the folders in OB_TEST_VOLUMES"]
fn a_volume_without_the_newer_rename_opens_no_document_alone_that_somebody_has() {
    const ROUNDS: u32 = 100;
    fn rename(folder: &Path) -> io::Result<()> {
        let wide = |name: &str| -> Vec<u16> {
            let path = folder.join(name);
            path.as_os_str().encode_wide().chain([0]).collect()
        };
        let (from, to) = (wide("new"), wide(DOCUMENT));
        let how = MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH;
        // SAFETY: both names end with a nul and live until it returns.
        match unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), how) } {
            0 => Err(io::Error::last_os_error()),
            _ => Ok(()),
        }
    }
    let open = |folder: &Path, share| {
        let mut options = fs::OpenOptions::new();
        (options.read(true).share_mode(share)).open(folder.join(DOCUMENT))
    };
    // ob tries again after these: access denied, a sharing violation and a lock
    // violation.
    let again = |e: &io::Error| matches!(e.raw_os_error(), Some(5 | 32 | 33));
    let all = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
    with_another_program(|volume, behind| {
        let place = format!("{volume}, editor behind it {behind}");
        let desk = Desk::at(Some(Path::new(volume)));
        put(&desk.work.join("new"), "new");
        let there = editor(&desk.elsewhere(behind));
        let began = Instant::now();
        let renamed = rename(&desk.work);
        println!("{place}: rename: {renamed:?}, {:?}", began.elapsed());
        let began = Instant::now();
        let alone = open(&desk.work, 0);
        println!("{place}: open alone: {alone:?}, {:?}", began.elapsed());
        assert!(alone.is_err_and(|e| again(&e)), "{place}");
        drop(there);

        for (how, share) in [("alone", 0), ("with others", all)] {
            let compared = || {
                let mut text = String::new();
                open(&desk.work, share)?.read_to_string(&mut text)?;
                Ok(text == PACKED)
            };
            let (mut lost, mut longest) = (0, Duration::ZERO);
            for round in 0..ROUNDS {
                put(&desk.document(), PACKED);
                put(&desk.work.join("new"), "new");
                let editor = editor(&desk.elsewhere(behind));
                let later = Duration::from_millis(10) + round * Duration::from_micros(100);
                let when = Instant::now() + later;
                thread::scope(|scope| {
                    scope.spawn(move || save(editor, when));
                    loop {
                        let began = Instant::now();
                        let same = compared();
                        let took = began.elapsed();
                        let done = same.and_then(|same| match same {
                            true => rename(&desk.work),
                            false => Ok(()),
                        });
                        let Err(e) = done else {
                            longest = longest.max(took);
                            break;
                        };
                        assert!(again(&e), "{place}, {how}: {e}");
                        assert!(when.elapsed() < Duration::from_secs(20), "{place}, {how}");
                        thread::sleep(Duration::from_millis(5));
                    }
                });
                lost += u32::from(desk.text() != SAVED);
            }
            println!(
                "{place}, compared {how}: {lost} of {ROUNDS} saves lost, a comparison takes {longest:?} at most"
            );
            assert!(share != 0 || lost == 0, "{place}: {lost} saves lost");
        }
    });
}

/// Ctrl-C ends the wait for a turn at once, and takes ob's own temporary file along.
#[test]
#[ignore = "needs the folders in OB_TEST_VOLUMES"]
fn a_volume_without_the_newer_rename_ends_its_wait_at_ctrl_c() {
    for volume in &volumes() {
        let desk = Desk::at(Some(Path::new(volume)));
        let turn = desk.work.join(".ob-turn");
        let mut other = fs::OpenOptions::new();
        let other = (other.write(true).create_new(true).share_mode(0))
            .open(&turn)
            .unwrap();
        let mut ob = desk.with_ctrl_c(&["fmt", DOCUMENT]).spawn().unwrap();
        wait("no temporary file", || {
            assert!(ob.try_wait().unwrap().is_none(), "ob ended");
            desk.beside().len() == 2
        });
        thread::sleep(Duration::from_millis(500));
        let pressed = Instant::now();
        let out = desk.ctrl_c(ob);
        let case = format!("{volume}, after {:?}: {out:?}", pressed.elapsed());
        assert_eq!(out.status.code(), Some(130), "{case}");
        assert!(pressed.elapsed() < Duration::from_secs(5), "{case}");
        assert_eq!(desk.beside(), std::slice::from_ref(&turn), "{case}");
        assert_eq!(desk.text(), PACKED, "{case}");
        drop(other);
    }
}

#[test]
#[ignore = "needs the folders in OB_TEST_VOLUMES"]
fn a_volume_without_the_newer_rename_takes_each_change() {
    let mut failed = Vec::new();
    for volume in &volumes() {
        let more = r#"{"openbindings":"0.2.0","operations":{"acme.more":{}}}"#;
        for (change, read_only) in [
            (&["fmt", DOCUMENT][..], false),
            (&["merge", DOCUMENT, "more.obi.json"], false),
            (&["init", DOCUMENT, "--force"], false),
            (&["init", DOCUMENT, "--force"], true),
            (&["init", "new.obi.json"], false),
        ] {
            let desk = Desk::at(Some(Path::new(volume)));
            let mut mode = fs::metadata(desk.document()).unwrap().permissions();
            mode.set_readonly(read_only);
            fs::set_permissions(desk.document(), mode.clone()).unwrap();
            fs::write(desk.work.join("more.obi.json"), more).unwrap();
            let out = desk.ob(change);
            let new = change[1] != DOCUMENT;
            let changed = new && desk.work.join(change[1]).is_file() || desk.text() != PACKED;
            // The other document is there too.
            let left = desk.beside().len() - 1 - usize::from(new && changed);
            let said = String::from_utf8_lossy(&out.stderr);
            // One that is read-only stays, and ob says that it is.
            let right = if read_only {
                let still = fs::metadata(desk.document()).unwrap().permissions();
                out.status.code() == Some(2)
                    && !changed
                    && still.readonly()
                    && said.contains("cannot write doc.obi.json: it is read-only")
            } else {
                out.status.code() == Some(0) && changed
            };
            if !right || left != 0 {
                failed.push(format!(
                    "{volume}: {change:?}, read-only {read_only}: {}, changed {changed}, {left} left beside: {said}",
                    out.status,
                ));
            }
            #[allow(clippy::permissions_set_readonly_false, reason = "Windows has one bit")]
            mode.set_readonly(false);
            fs::set_permissions(desk.document(), mode).unwrap();
        }
        // The other way refuses what another program has open, as everywhere.
        let desk = Desk::at(Some(Path::new(volume)));
        let open = fs::File::open(desk.document()).unwrap();
        let out = desk.ob(&["fmt", DOCUMENT]);
        let tidy = desk.beside().is_empty();
        println!("{volume}: open elsewhere: {out:?}, tidy: {tidy}");
        drop(open);
        if !tidy || out.status.success() == (desk.text() == PACKED) {
            failed.push(format!("{volume}: open elsewhere: {out:?}, tidy: {tidy}"));
        }
    }
    assert!(failed.is_empty(), "\n{}", failed.join("\n"));
}

/// A character that would change or hide what a console shows is shown as an
/// escape there. A pipe gets it as it is.
#[test]
fn a_console_shows_hidden_characters_as_escapes() {
    const HIDDEN: &str = "a\u{202e}b";
    const WARNING: &str = "1 character is shown escaped";
    let desk = Desk::new();
    let document =
        format!(r#"{{"openbindings":"0.2.0","description":"{HIDDEN}","operations":{{}}}}"#);
    fs::write(desk.document(), document).unwrap();
    for args in [
        &["show", DOCUMENT, "-F", "json"][..],
        &["fmt", DOCUMENT, "--dry-run"],
    ] {
        let piped = desk.ob(args);
        let said = String::from_utf8(piped.stderr).unwrap();
        assert_eq!(piped.status.code(), Some(0), "{args:?}: {said}");
        let piped = String::from_utf8(piped.stdout).unwrap();
        let characters = piped.matches('\u{202e}').count();
        assert!(
            characters > 0 && !said.contains("shown escaped"),
            "{args:?}: {piped}{said}"
        );

        let mut command = programs::at_a_terminal();
        command.arg(env!("CARGO_BIN_EXE_ob"));
        let shown = desk
            .placed(command, args)
            .env("OB_SERVICE_TTY_STDOUT", "1")
            .env("OB_SERVICE_TTY_STEPS", "[]")
            .output()
            .unwrap();
        let screen = String::from_utf8(shown.stderr).unwrap();
        assert_eq!(shown.status.code(), Some(0), "{args:?}: {screen}");
        assert_eq!(
            screen.matches(r"a\u202eb").count(),
            characters,
            "{args:?}: {screen}"
        );
        assert!(!screen.contains('\u{202e}'), "{args:?}: {screen}");
        let warning = if characters == 1 {
            WARNING.to_owned()
        } else {
            format!("{characters} characters are shown escaped")
        };
        assert!(screen.contains(&warning), "{args:?}: {screen}");
    }
}
