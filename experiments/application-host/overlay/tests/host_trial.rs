//! AC-16: one built ob hosts the toolkit and an application written after the
//! build, and a nonterminal embedding hosts both through the same two files.
//! Everything but the first test needs `--cfg ob_host_trial`, which no ordinary
//! build sets: this tests an isolated prototype, not a feature of ob.
#![allow(unexpected_cfgs)]

#[cfg(ob_host_trial)]
extern crate ob_validate_host;
#[cfg(ob_host_trial)]
#[path = "../src/host_trial/app.rs"]
mod app;
#[cfg(ob_host_trial)]
#[path = "../src/host_trial/natives.rs"]
mod natives;

#[cfg(not(ob_host_trial))]
#[test]
fn an_ordinary_build_has_no_trial() {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_ob"))
        .args(["--host-trial", "--", "--help"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty());
}

#[cfg(ob_host_trial)]
mod trial {
    use super::{
        app::{self, Answer, Native, Refusal, Selected, Stopped},
        natives,
    };
    use openbindings::Conformance;
    use openbindings_kind_description::CancellationToken;
    use std::{
        fs,
        process::{self, Command, Output, Stdio},
        sync::atomic::{AtomicBool, AtomicUsize, Ordering},
        thread,
        time::{Duration, Instant},
    };

    const OB: &str = env!("CARGO_BIN_EXE_ob");
    const WAIT: Duration = Duration::from_secs(60);

    const NOTES: &str = r#"{"openbindings":"0.2.0","name":"Notes","operations":{
        "countWords":{"description":"Count the words of a note.","aliases":["wc"]},
        "sortLines":{"description":"Sort a list,\u001b[31m one entry to a line."},
        "publishNote":{"description":"Declared and never exposed."}}}"#;
    const COUNT: [&str; 3] = ["words", "countWords", "text.count-words"];
    /// COUNT in all but its supplier.
    const COUNT_STARTS: [&str; 3] = [COUNT[0], COUNT[1], "text.count-word-starts"];
    const SORT: [&str; 3] = ["tidy", "sortLines", "text.sort-lines"];
    /// Five words, between them white space of several kinds.
    const SPACES: &str = " a\u{a0}b\r\n\u{2003}c\u{85}d\te";

    const GOOD: &str = r#"{"openbindings":"0.2.0","operations":{"get":{}}}"#;
    const BAD: &str = r#"{"openbindings":"0.2.0","operations":{"get":{"inptu":{}}},
        "bindings":{"b":{"operation":"got","source":"s"}}}"#;
    const LATER: &str = r#"{"openbindings":"0.3.0","operations":{}}"#;
    const EXAMPLE: &str = r#"{"openbindings":"0.2.0","operations":{
        "get":{"input":{"type":"string"},"examples":{"first":{"input":1}}}}}"#;

    fn authority(rows: &[[&str; 3]]) -> String {
        let rows: Vec<_> = rows
            .iter()
            .map(|[name, operation, native]| {
                format!(r#"{{"name":"{name}","operation":"{operation}","native":"{native}"}}"#)
            })
            .collect();
        format!(r#"{{"expose":[{}]}}"#, rows.join(","))
    }

    /// A key NOTES does not declare, and NOTES with that operation added. The
    /// key is made as the test runs, so no build can hold it.
    fn added() -> (String, String) {
        let key = format!("arrangeNote{}", process::id());
        let operations = r#""operations":{"#;
        let operation =
            format!(r#"{operations}"{key}":{{"description":"Put lines in sequence."}},"#);
        assert!(!NOTES.contains(&key));
        let obi = NOTES.replacen(operations, &operation, 1);
        (key, obi)
    }

    struct Files(tempfile::TempDir);
    impl Files {
        fn new() -> Self {
            Self(tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap())
        }
        fn write(&self, name: &str, bytes: impl AsRef<[u8]>) -> &Self {
            fs::write(self.0.path().join(name), bytes).unwrap();
            self
        }
        fn command(&self, args: &[&str]) -> Command {
            let mut command = Command::new(OB);
            command
                .current_dir(self.0.path())
                .args(args)
                .env("OB_CONFIG_DIR", self.0.path().join("config"))
                .env("NO_COLOR", "1")
                .env_remove("OB_HOST_TRIAL_CALLS")
                .stdin(Stdio::null());
            command
        }
        fn ob(&self, args: &[&str]) -> Run {
            self.command(args).output().unwrap().into()
        }
        fn toolkit(&self, args: &[&str]) -> Run {
            self.ob(&[&["--host-trial", "--"], args].concat())
        }
        /// The application of the files `obi` and `authority`.
        fn app(&self, args: &[&str]) -> Run {
            self.ob(&[&["--host-trial", "obi", "authority", "--"], args].concat())
        }
        /// [Files::ob], and the implementations that ran in it, each as often
        /// as it was entered.
        fn traced(&self, args: &[&str]) -> (Run, Vec<String>) {
            let calls = self.0.path().join("calls");
            let mut command = self.command(args);
            let run = command.env("OB_HOST_TRIAL_CALLS", &calls).output().unwrap();
            // A run that entered none leaves the file empty, not absent.
            let entered = fs::read_to_string(&calls).unwrap();
            fs::remove_file(&calls).unwrap();
            (run.into(), entered.lines().map(str::to_owned).collect())
        }
        fn traced_app(&self, args: &[&str]) -> (Run, Vec<String>) {
            self.traced(&[&["--host-trial", "obi", "authority", "--"], args].concat())
        }
    }

    #[derive(Debug, PartialEq, Eq)]
    struct Run {
        code: Option<i32>,
        out: String,
        err: String,
    }
    impl From<Output> for Run {
        fn from(run: Output) -> Self {
            Self {
                code: run.status.code(),
                out: String::from_utf8(run.stdout).unwrap(),
                err: String::from_utf8(run.stderr).unwrap(),
            }
        }
    }
    impl Run {
        #[track_caller]
        fn gave(&self, code: i32, out: &str) {
            assert_eq!((self.code, &*self.out), (Some(code), out), "{}", self.err);
        }
    }

    #[test]
    fn one_executable_hosts_the_toolkit_and_an_application_it_was_not_built_with() {
        let built = fs::read(OB).unwrap();
        let files = Files::new();
        files.write("good", GOOD);
        let help = files.toolkit(&["--help"]);
        assert_eq!(help.code, Some(0));
        assert!(help.out.contains("validate") && !help.out.contains("words"));
        assert_eq!(files.toolkit(&["validate", "good"]).code, Some(0));

        // Only files from here on: an unrelated application, and then one
        // more of the operations its OBI already declares.
        files.write("obi", NOTES).write("note", "b two\na\n");
        files.write("authority", authority(&[COUNT]));
        let help = files.app(&["--help"]);
        assert_eq!(help.code, Some(0));
        assert!(help.out.contains("Count the words of a note."));
        for absent in ["validate", "tidy", "publish"] {
            assert!(!help.out.contains(absent), "{}", help.out);
        }
        files.app(&["words", "note"]).gave(0, "3\n");
        for absent in ["validate", "tidy", "publishNote", "wc", "countWords"] {
            files.app(&[absent, "note"]).gave(2, "");
        }

        files.write("authority", authority(&[COUNT, SORT]));
        let help = files.app(&["--help"]);
        assert!(help.out.contains("words") && help.out.contains("tidy"));
        assert!(help.out.contains("\\u001b") && !help.out.contains('\u{1b}'));
        files.app(&["tidy", "note"]).gave(0, "a\nb two\n");

        assert_eq!(files.toolkit(&["validate", "good"]).code, Some(0));
        assert!(fs::read(OB).unwrap() == built);
    }

    /// Replacement: the OBI's bytes, the name and the operation stay, and the
    /// supplier's ID in the authority is all that changes. The other code
    /// runs, once, and no call shows it. The command's own help page does, to
    /// whoever audits the selection: that ID is all that differs there.
    #[test]
    fn another_supplier_of_the_same_operation_is_chosen_by_its_id_alone() {
        let built = fs::read(OB).unwrap();
        let files = Files::new();
        files.write("obi", NOTES);
        files.write("note", "b two\na\n").write("spaces", SPACES);
        files.write("empty", "").write("bytes", b"a \xff");
        files.write("long", vec![b'a'; (1 << 20) + 1]);
        let [before, after] = [COUNT, COUNT_STARTS].map(|row| authority(&[row]));
        assert_eq!(before.replace(COUNT[2], COUNT_STARTS[2]), after);

        let helps = [&["--help"][..], &["words", "--help"]];
        // Where the second of those is in what is seen.
        let page = 1;
        let cases = [
            ("note", 0, "3\n", 1),
            ("spaces", 0, "5\n", 1),
            ("empty", 0, "0\n", 1),
            ("bytes", 2, "", 1),
            ("long", 2, "", 0),
        ];
        let [first, second] = [(before, COUNT[2]), (after, COUNT_STARTS[2])].map(|(row, id)| {
            files.write("authority", row);
            let mut seen = Vec::new();
            for args in helps {
                let (run, entered) = files.traced_app(args);
                assert_eq!(run.code, Some(0));
                assert!(entered.is_empty(), "{entered:?}");
                seen.push(run);
            }
            for (input, code, out, times) in cases {
                let (run, entered) = files.traced_app(&["words", input]);
                run.gave(code, out);
                assert_eq!(entered, vec![id; times], "{input}");
                // Watching a run does not change what it shows.
                assert_eq!(files.app(&["words", input]), run);
                seen.push(run);
            }
            seen
        });

        for (seen, id) in [(&first, COUNT[2]), (&second, COUNT_STARTS[2])] {
            assert_eq!(seen.len(), helps.len() + cases.len());
            let bound = format!("Operation: {}\nImplementation: {id}\n", COUNT[1]);
            for shown in ["Count the words of a note.", &*bound] {
                assert!(seen[page].out.contains(shown), "{:?}", seen[page]);
            }
            // The page has the one ID, once, and nothing else has any.
            for (at, run) in seen.iter().enumerate() {
                for part in ["text.", "count-word"] {
                    let times = usize::from(at == page);
                    assert_eq!(run.out.matches(part).count(), times, "{run:?}");
                    assert!(!run.err.contains(part), "{run:?}");
                }
            }
        }
        // With that ID exchanged, all that was seen is the same.
        let mut expected = first;
        expected[page].out = expected[page].out.replace(COUNT[2], COUNT_STARTS[2]);
        assert_eq!(expected, second);

        let obi = fs::read(files.0.path().join("obi")).unwrap();
        assert_eq!(obi, NOTES.as_bytes());
        assert!(fs::read(OB).unwrap() == built);
    }

    /// Not replacement: the name stays and its operation changes, so what the
    /// name promises changes too, and help says so.
    #[test]
    fn a_name_given_another_operation_has_another_contract() {
        let files = Files::new();
        files.write("obi", NOTES).write("note", "b two\na\n");
        files.write("authority", authority(&[COUNT]));
        let counts = files.app(&["words", "--help"]);
        assert!(counts.out.contains("Operation: countWords"));
        files.app(&["words", "note"]).gave(0, "3\n");

        files.write("authority", authority(&[["words", SORT[1], SORT[2]]]));
        let sorts = files.app(&["words", "--help"]);
        assert!(sorts.out.contains("Operation: sortLines"), "{}", sorts.out);
        assert_ne!(counts, sorts);
        let (run, entered) = files.traced_app(&["words", "note"]);
        run.gave(0, "a\nb two\n");
        assert_eq!(entered, [SORT[2]]);
    }

    /// The OBI itself changes, by an operation no build has heard of. Neither
    /// file is enough alone; with both, help and dispatch follow together.
    #[test]
    fn an_operation_added_to_the_obi_after_the_build_is_listed_and_run() {
        let built = fs::read(OB).unwrap();
        let files = Files::new();
        let (key, later) = added();
        let count = authority(&[COUNT]);
        let both = authority(&[COUNT, ["arrange", key.as_str(), SORT[2]]]);
        files.write("note", "b two\na\n");
        files.write("obi", NOTES).write("authority", &count);
        let before = files.app(&["--help"]);
        assert_eq!(before.code, Some(0));

        // Granted and not declared: the whole selection is refused.
        files.write("authority", &both);
        for args in [&["--help"][..], &["arrange", "note"], &["words", "note"]] {
            let (run, entered) = files.traced_app(args);
            run.gave(3, "");
            assert!(run.err.contains("is not the key"), "{}", run.err);
            assert!(entered.is_empty(), "{entered:?}");
        }

        // Declared and not granted: nothing changes.
        files.write("obi", &later).write("authority", &count);
        assert_eq!(files.app(&["--help"]), before);
        let (run, entered) = files.traced_app(&["arrange", "note"]);
        run.gave(2, "");
        assert!(entered.is_empty(), "{entered:?}");

        files.write("authority", &both);
        let (help, entered) = files.traced_app(&["--help"]);
        assert_eq!(help.code, Some(0));
        for shown in ["words", "arrange", "Put lines in sequence."] {
            assert!(help.out.contains(shown), "{}", help.out);
        }
        assert!(entered.is_empty(), "{entered:?}");
        let (help, entered) = files.traced_app(&["arrange", "--help"]);
        assert_eq!(help.code, Some(0));
        assert!(help.out.contains(&format!("Operation: {key}")));
        assert!(entered.is_empty(), "{entered:?}");
        let (run, entered) = files.traced_app(&["arrange", "note"]);
        run.gave(0, "a\nb two\n");
        assert_eq!(entered, [SORT[2]]);
        files.app(&["words", "note"]).gave(0, "3\n");
        assert!(fs::read(OB).unwrap() == built);
    }

    #[test]
    fn the_hosted_operation_answers_as_the_same_executables_ob_validate() {
        let files = Files::new();
        let long = vec![b' '; ob_validate::document_limits::BYTES + 2];
        files.write("good", GOOD).write("example", EXAMPLE);
        files.write("bad", BAD).write("later", LATER);
        files.write("cut", &GOOD[..20]).write("long", long);
        for (name, code) in [
            ("good", Some(0)),
            ("example", Some(0)),
            ("bad", Some(1)),
            ("later", Some(3)),
            ("cut", None),
            ("long", None),
            ("absent", Some(2)),
        ] {
            let hosted = files.toolkit(&["validate", name]);
            let plain = files.ob(&["validate", name]);
            assert_eq!((hosted.code, &hosted.out), (plain.code, &plain.out));
            match code {
                Some(_) => assert_eq!(hosted.code, code, "{name}"),
                None => assert_ne!(hosted.code, Some(0), "{name}"),
            }
            // A document not judged is an error alone, the same one.
            if matches!(name, "later" | "absent") {
                assert_eq!(hosted, plain);
            }
        }
        // What the outcome holds beyond conformance is shown, and what it
        // does not hold is said.
        let example = files.toolkit(&["validate", "example"]);
        assert!(example.err.contains("get first input"), "{}", example.err);
        assert!(example.err.contains("kind data was not checked"));

        let (run, entered) = files.traced(&["--host-trial", "--", "validate", "good"]);
        assert_eq!(run.code, Some(0));
        assert_eq!(entered, ["ob.validate-document"]);

        let piped = |args: &[&str]| -> Run {
            let input = fs::File::open(files.0.path().join("bad")).unwrap();
            let mut command = files.command(args);
            command.stdin(input).output().unwrap().into()
        };
        let hosted = piped(&["--host-trial", "--", "validate", "-"]);
        hosted.gave(1, &piped(&["validate", "-"]).out);
    }

    /// Standard input stays open and silent, so a run that read it would not
    /// end. That help enters no implementation is traced above.
    #[test]
    fn help_reads_no_input() {
        let files = Files::new();
        files.write("obi", NOTES);
        files.write("authority", authority(&[COUNT]));
        for args in [
            &["--host-trial", "--", "validate", "-", "--help"][..],
            &["--host-trial", "obi", "authority", "--", "words", "--help"],
            &["--host-trial", "obi", "authority", "--", "--help"],
        ] {
            let mut command = files.command(args);
            command.stdin(Stdio::piped()).stdout(Stdio::null());
            let mut child = command.spawn().unwrap();
            let open = child.stdin.take();
            let start = Instant::now();
            let status = loop {
                if let Some(status) = child.try_wait().unwrap() {
                    break status;
                }
                if start.elapsed() > WAIT {
                    child.kill().unwrap();
                    panic!("{args:?} waits for input");
                }
                thread::sleep(Duration::from_millis(10));
            };
            assert_eq!(status.code(), Some(0));
            drop(open);
        }
    }

    #[test]
    fn a_selection_in_doubt_runs_nothing_and_the_way_back_is_explicit() {
        let files = Files::new();
        files.write("note", "a b\n").write("good", GOOD);
        let count = authority(&[COUNT]);
        let extra = count.replace("\"name\"", "\"program\":\"/bin/sh\",\"name\"");
        let twice = count.replace("\"name\"", "\"name\":\"other\",\"name\"");
        let same_name = authority(&[COUNT, ["words", SORT[1], SORT[2]]]);
        let same_operation = authority(&[COUNT, ["again", COUNT[1], COUNT[2]]]);
        // Two suppliers of one operation are not a choice ob makes.
        let two_suppliers = authority(&[COUNT, ["again", COUNT[1], COUNT_STARTS[2]]]);
        let option = authority(&[["--help", COUNT[1], COUNT[2]]]);
        let alias = authority(&[["words", "wc", COUNT[2]]]);
        let undeclared = authority(&[["words", "erase", COUNT[2]]]);
        let program = authority(&[["words", COUNT[1], "sh"]]);
        for (obi, authority, why) in [
            (NOTES, "", "not admissible JSON"),
            (NOTES, r#"{"expose":[]}"#, "1 to 64 entries"),
            (NOTES, &*extra, "has a field other than"),
            (NOTES, &*twice, "a member name is repeated"),
            (NOTES, &*same_name, "is exposed twice"),
            (NOTES, &*same_operation, "is exposed twice"),
            (NOTES, &*two_suppliers, "is exposed twice"),
            (NOTES, &*option, "is not a command name"),
            (NOTES, &*alias, "is not the key"),
            (NOTES, &*undeclared, "is not the key"),
            (NOTES, &*program, "is not an implementation"),
            (GOOD, &*count, "is not the key"),
            (BAD, &*count, "is not conformant"),
            (LATER, &*count, "0.3.0"),
        ] {
            files.write("obi", obi).write("authority", authority);
            // Help is refused too: there is nothing it could truly list.
            for args in [&["words", "note"][..], &["--help"]] {
                let (run, entered) = files.traced_app(args);
                run.gave(3, "");
                assert!(run.err.contains(why), "{why}: {}", run.err);
                assert!(run.err.contains("hint: nothing ran."));
                assert!(entered.is_empty(), "{why}: {entered:?}");
            }
            // An embedding admits no more than the executable does.
            let embedded = app::select(obi.as_bytes(), authority.as_bytes(), natives::PERMITTED);
            assert!(embedded.is_err(), "{why}");
        }
        // Less than a selection is not the lack of one.
        files.write("obi", NOTES).write("authority", &count);
        for args in [
            &["--host-trial", "obi", "--", "words", "note"][..],
            &["--host-trial", "obi", "gone", "--", "words", "note"],
            &["--host-trial", "obi", "-", "--", "words", "note"],
            &["--host-trial", "obi", "authority", "words", "note"],
        ] {
            files.ob(args).gave(2, "");
        }
        assert_eq!(files.toolkit(&["validate", "good"]).code, Some(0));
        assert_eq!(files.ob(&["validate", "good"]).code, Some(0));
        files.app(&["words", "note"]).gave(0, "2\n");
    }

    #[test]
    fn a_failing_or_too_long_call_is_an_error_without_an_answer() {
        let files = Files::new();
        files.write("obi", NOTES);
        files.write("authority", authority(&[COUNT]));
        files.write("bytes", b"a \xff");
        files.write("long", vec![b'a'; (1 << 20) + 1]);
        for (name, why) in [("bytes", "not UTF-8"), ("long", "limited to 1048576 bytes")] {
            let run = files.app(&["words", name]);
            run.gave(2, "");
            assert!(run.err.contains(why), "{}", run.err);
        }
    }

    fn select(obi: &str, rows: &[[&str; 3]]) -> Selected {
        let rows = authority(rows);
        app::select(obi.as_bytes(), rows.as_bytes(), natives::PERMITTED).unwrap()
    }
    fn call(app: &Selected, name: &str, input: &str) -> Result<Answer, Stopped> {
        let row = app.row(name).unwrap();
        row.call(input.as_bytes(), &CancellationToken::new())
    }
    fn said(answer: Result<Answer, Stopped>) -> Result<String, Stopped> {
        answer.map(|answer| match answer {
            Answer::Text(text) => text,
            Answer::Validation(_) => panic!("a text was expected"),
        })
    }
    fn text(answer: Result<Answer, Stopped>) -> String {
        said(answer).unwrap()
    }

    #[test]
    fn an_embedding_lists_and_answers_as_the_executable() {
        let files = Files::new();
        files.write("obi", NOTES).write("note", "b two\na\n");
        files.write("authority", authority(&[COUNT, SORT]));
        let notes = select(NOTES, &[COUNT, SORT]);
        let help = files.app(&["--help"]).out;
        for row in notes.rows() {
            assert!(help.contains(&row.name) && row.description.is_some());
            let page = files.app(&[&row.name, "--help"]).out;
            assert!(page.contains(&format!("Operation: {}", row.operation)));
            let bound = format!("Implementation: {}\n", row.implementation());
            assert!(page.contains(&bound), "{page}");
            let answer = text(call(&notes, &row.name, "b two\na\n"));
            files.app(&[&row.name, "note"]).gave(0, &answer);
        }

        let toolkit = app::select(
            ob_validate_host::OBI,
            natives::TOOLKIT_AUTHORITY,
            natives::PERMITTED,
        )
        .unwrap();
        for (document, conclusion, code) in [
            (GOOD, Conformance::Conformant, 0),
            (BAD, Conformance::NonConformant, 1),
        ] {
            let Ok(Answer::Validation(outcome)) = call(&toolkit, "validate", document) else {
                panic!("a judgement was expected")
            };
            let ob_validate_host::Outcome::Judged { validation, .. } = *outcome else {
                panic!("a judged document was expected")
            };
            assert_eq!(validation.report().conclusion, conclusion);
            files.write("document", document);
            assert_eq!(files.toolkit(&["validate", "document"]).code, Some(code));
        }
    }

    /// The two suppliers agree with each other and with the executable, and
    /// each side enters the one its authority names, once. The embedding is
    /// told which that is before it calls.
    #[test]
    fn an_embedding_replaces_a_supplier_as_the_executable_does() {
        let files = Files::new();
        files.write("obi", NOTES);
        // Another test may have run on this thread.
        natives::entered();
        for supplier in [COUNT, COUNT_STARTS] {
            files.write("authority", authority(&[supplier]));
            let notes = select(NOTES, &[supplier]);
            let [row] = notes.rows() else {
                panic!("one row was expected")
            };
            assert_eq!([&*row.name, &*row.operation], [COUNT[0], COUNT[1]]);
            assert_eq!(row.implementation(), supplier[2]);
            let description = row.description.as_deref();
            assert_eq!(description, Some("Count the words of a note."));
            assert!(natives::entered().is_empty());
            for (input, answer) in [("b two\na\n", "3\n"), (SPACES, "5\n"), ("", "0\n")] {
                assert_eq!(text(call(&notes, "words", input)), answer);
                assert_eq!(natives::entered(), [supplier[2]]);
                files.write("note", input);
                let (run, entered) = files.traced_app(&["words", "note"]);
                run.gave(0, answer);
                assert_eq!(entered, [supplier[2]]);
            }
        }

        // Alike where a row would not take them, too: cancelled once started.
        let [first, second] = [COUNT[2], COUNT_STARTS[2]].map(|id| {
            let mut permitted = natives::PERMITTED.iter();
            permitted.find(|native| native.id == id).unwrap()
        });
        assert_eq!(first.input_bytes, second.input_bytes);
        let cancelled = CancellationToken::new();
        cancelled.cancel();
        let stopped = said((first.run)(b"a b\nc", &cancelled));
        assert_eq!(stopped, Err(Stopped::Cancelled));
        for control in [&CancellationToken::new(), &cancelled] {
            for input in [&b"a b\nc"[..], b"", b"a \xff"] {
                let answers = [first, second].map(|native| said((native.run)(input, control)));
                assert_eq!(answers[0], answers[1]);
            }
        }
    }

    #[test]
    fn an_embedding_admits_an_added_operation_as_the_executable_does() {
        let files = Files::new();
        let (key, later) = added();
        let rows = [COUNT, ["arrange", key.as_str(), SORT[2]]];
        let mut held = select(NOTES, &[COUNT]);
        natives::entered();

        let early = app::select(
            NOTES.as_bytes(),
            authority(&rows).as_bytes(),
            natives::PERMITTED,
        );
        assert_eq!(early.err(), Some(Refusal::Undeclared(key.clone())));
        assert!(select(&later, &[COUNT]).row("arrange").is_none());
        assert!(held.row("arrange").is_none());

        held = select(&later, &rows);
        let row = held.row("arrange").unwrap();
        assert_eq!(row.operation, key);
        assert_eq!(row.description.as_deref(), Some("Put lines in sequence."));
        assert!(natives::entered().is_empty());

        files.write("obi", &later).write("note", "b two\na\n");
        files.write("authority", authority(&rows));
        let help = files.app(&["--help"]).out;
        for row in held.rows() {
            assert!(help.contains(&row.name));
            let answer = text(call(&held, &row.name, "b two\na\n"));
            let (run, entered) = files.traced_app(&[&row.name, "note"]);
            run.gave(0, &answer);
            assert_eq!(entered, natives::entered());
            assert_eq!(entered.len(), 1);
        }
    }

    #[test]
    fn an_embedding_rebinds_whole_or_keeps_what_it_has() {
        let mut held = select(NOTES, &[COUNT]);
        let next = authority(&[COUNT, ["tidy", "sortLines", "sh"]]);
        let refused = app::select(NOTES.as_bytes(), next.as_bytes(), natives::PERMITTED);
        assert_eq!(refused.err(), Some(Refusal::Unpermitted("sh".to_owned())));
        assert_eq!(held.rows().len(), 1);
        assert_eq!(text(call(&held, "words", "b a\n")), "2\n");

        held = select(NOTES, &[["words", SORT[1], SORT[2]]]);
        assert_eq!(held.rows()[0].operation, "sortLines");
        assert_eq!(text(call(&held, "words", "b\na\n")), "a\nb\n");
    }

    static CALLS: AtomicUsize = AtomicUsize::new(0);
    static WAITING: AtomicBool = AtomicBool::new(false);

    fn failing(_: &[u8], _: &CancellationToken) -> Result<Answer, Stopped> {
        CALLS.fetch_add(1, Ordering::SeqCst);
        Err(Stopped::Failed("no".to_owned()))
    }
    fn waiting(_: &[u8], control: &CancellationToken) -> Result<Answer, Stopped> {
        WAITING.store(true, Ordering::SeqCst);
        let start = Instant::now();
        while start.elapsed() < WAIT {
            if control.is_cancelled() {
                return Err(Stopped::Cancelled);
            }
            thread::sleep(Duration::from_millis(1));
        }
        Err(Stopped::Failed("never cancelled".to_owned()))
    }

    #[test]
    fn a_call_is_bounded_cancellable_and_made_once() {
        let permitted = [
            Native {
                id: "failing",
                input_bytes: 4,
                run: failing,
            },
            Native {
                id: "waiting",
                input_bytes: 4,
                run: waiting,
            },
        ];
        let rows = authority(&[
            ["fail", "countWords", "failing"],
            ["wait", "sortLines", "waiting"],
        ]);
        let app = app::select(NOTES.as_bytes(), rows.as_bytes(), &permitted).unwrap();
        let fail = app.row("fail").unwrap();

        // Neither listing, nor a long input, nor a cancelled call starts it.
        assert_eq!(app.rows().len(), 2);
        let control = CancellationToken::new();
        let long = fail.call(b"12345", &control).err();
        assert_eq!(long, Some(Stopped::TooLong { limit: 4 }));
        control.cancel();
        assert_eq!(fail.call(b"1234", &control).err(), Some(Stopped::Cancelled));
        assert_eq!(CALLS.load(Ordering::SeqCst), 0);

        let failed = fail.call(b"1234", &CancellationToken::new()).err();
        assert_eq!(failed, Some(Stopped::Failed("no".to_owned())));
        assert_eq!(CALLS.load(Ordering::SeqCst), 1);

        let control = CancellationToken::new();
        let canceller = {
            let control = control.clone();
            thread::spawn(move || {
                while !WAITING.load(Ordering::SeqCst) {
                    thread::sleep(Duration::from_millis(1));
                }
                control.cancel();
            })
        };
        let stopped = app.row("wait").unwrap().call(b"", &control).err();
        assert_eq!(stopped, Some(Stopped::Cancelled));
        canceller.join().unwrap();
    }
}
