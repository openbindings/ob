//! What supplies a flag that a call leaves out can stand on the flag or on its
//! value (US77-024, US77-047 and US77-049).
use ob_usage::{Binding, Part, read};
use openbindings::JsonValue;

/// The words of a call that gives nothing, or why there is none.
fn words(file: &str, data: &str) -> Result<Vec<String>, String> {
    let cli = read(file.as_bytes()).unwrap();
    let data = JsonValue::parse(data).unwrap();
    let binding = Binding::new(&cli, Some(data.view())).map_err(|refusal| refusal.message)?;
    let run = binding.run(None, None).map_err(|refusal| refusal.message)?;
    Ok(run.words)
}

#[test]
fn a_required_flag_that_something_else_supplies_can_be_left_out() {
    let call = |flag: &str| words(&format!("bin \"t\"\nflag {flag}"), "{}");
    let needed = Err("t needs flags.level".into());
    assert_eq!(call(r#""--level <n>" required=#true"#), needed);
    for supplied in [
        r#""--level <n>" required=#true default="1""#,
        r#""--level <n>" required=#true default="""#,
        r#""--level <n>" required=#true env="LEVEL""#,
        r#""--level" required=#true { arg "<n>" default="1"; }"#,
        r#""--level" required=#true { arg "<n>" env="LEVEL"; }"#,
    ] {
        assert_eq!(call(supplied), Ok(vec![]), "{supplied}");
    }
}

/// A variable can choose another output, so the call says which it wants.
#[test]
fn an_output_that_something_else_could_change_is_asked_for() {
    for flag in [
        r#""--format <name>" env="FORMAT""#,
        r#""--format" { arg "<name>" env="FORMAT"; }"#,
        r#""--format" { arg "<name>" default="json"; }"#,
    ] {
        let file = format!(
            "bin \"t\"\nflag {flag}\noutput \"text\" default=#true\n\
             output \"json\" framing=\"json\"\nselect \"--format\"\n"
        );
        let asked = vec!["--format".into(), "text".into()];
        assert_eq!(words(&file, "{}"), Ok(asked), "{flag}");
    }
}

/// Such a program takes the name that it is run under for a command, unless that
/// is `bin`.
#[test]
fn a_multicall_program_runs_only_under_its_own_name() {
    let root = if cfg!(windows) { "C:/" } else { "/" };
    let call = |file: &str, name: &str| {
        let cli = read(file.as_bytes()).unwrap();
        let binding = Binding::new(&cli, None).unwrap();
        let context = format!(r#"{{"program": "{root}{name}"}}"#);
        let context = JsonValue::parse(context.into_bytes()).unwrap();
        binding
            .run(None, Some(context.view()))
            .map(drop)
            .map_err(|refusal| refusal.message)
    };
    let multicall = "bin \"box\"\nmulticall #true\ncmd \"ls\"";
    for name in ["box", "bin/box", "box.exe"] {
        assert_eq!(call(multicall, name), Ok(()), "{name}");
    }
    // Usage strips one suffix on each side. With two suffixes
    // on the program but only one on bin, it sees an applet.
    for bin in ["box.exe", "box.ExE", "box.exe.exe"] {
        let file = format!("name \"box\"\nbin \"{bin}\"\nmulticall #true\ncmd \"ls\"");
        assert_eq!(call(&file, bin), Ok(()));
        let other = format!("{bin}.exe");
        let message = format!(
            "{bin} takes a command from the name it is run under, and program in context is called {other}: give one called {bin}"
        );
        assert_eq!(call(&file, &other), Err(message));
        assert_eq!(call(&file.replace("#true", "#false"), &other), Ok(()));
    }
    for name in ["ls", "box-2"] {
        let message = format!(
            "box takes a command from the name it is run under, and program in context is called {name}: give one called box"
        );
        assert_eq!(call(multicall, name), Err(message));
        assert_eq!(call("bin \"box\"\ncmd \"ls\"", name), Ok(()));
    }
}

/// Usage finds the called command first, and only its word starts the arguments again.
#[test]
fn the_word_that_starts_again_is_no_value_anywhere_in_the_line() {
    let file = r#"
bin "t"
flag "--k <v>"
cmd "run" restart_token=":::" {
    flag "--n <v>"
    arg "[task]"
    cmd "all" { arg "<task>"; }
}
"#;
    let cli = read(file.as_bytes()).unwrap();
    let call = |command: &str, input: &str| {
        let data = JsonValue::parse(format!(r#"{{"command": "{command}"}}"#)).unwrap();
        let binding = Binding::new(&cli, Some(data.view())).unwrap();
        let input = JsonValue::parse(input).unwrap();
        let run = binding.run(Some(&input), None);
        run.map(|run| run.words.join(" "))
            .map_err(|refusal| refusal.message)
    };
    for input in [
        r#"{"flags": {"k": ":::"}, "args": {"task": "x"}}"#,
        r#"{"flags": {"n": ":::"}, "args": {"task": "x"}}"#,
        r#"{"args": {"task": ":::"}}"#,
    ] {
        let message = call("run", input).unwrap_err();
        let says = "a value is :::, the word that starts the arguments again";
        assert!(message.contains(says), "{input}: {message}");
    }
    for (command, input, words) in [
        (
            "run",
            r#"{"flags": {"k": "x"}, "args": {"task": "y"}}"#,
            "--k x run y",
        ),
        ("run all", r#"{"args": {"task": ":::"}}"#, "run all :::"),
    ] {
        assert_eq!(call(command, input), Ok(words.into()));
    }
}

/// What a person can be shown before there is an input value.
#[test]
fn the_outline_has_what_every_run_has() {
    let file = r#"
bin "t"
flag "-c <script>"
flag "--all" global=#true
cmd "go" { flag "-n <n>"; arg "<first>"; arg "[rest]" var=#true; }
"#;
    let cli = read(file.as_bytes()).unwrap();
    let outline = |data: &str| {
        let data = JsonValue::parse(data).unwrap();
        Binding::new(&cli, Some(data.view())).unwrap().outline()
    };
    let fixed = |text: &str| Part::Fixed(text.into());
    let member = |name: &str| Part::Member(name.into());
    // In the order of a run, whatever the order of the map is.
    let given = outline(
        r#"{"command": "go", "input": {
            "args": {"rest": {"const": ["b", "c d"]}, "first": "word"},
            "flags": {"n": "count", "all": {"const": true}, "c": {"const": "rm -r x"}},
            "stdin": {"const": "in"}
        }}"#,
    );
    let words = [
        fixed("-c"),
        fixed("rm -r x"),
        fixed("go"),
        Part::Flag {
            flag: "n".into(),
            member: "count".into(),
        },
        fixed("--all"),
        member("word"),
        fixed("b"),
        fixed("c d"),
    ];
    assert_eq!(given.words, words);
    assert_eq!(given.stdin, Some(fixed("in")));
    let legacy = JsonValue::parse(r#"{"command":"go","input":"$"}"#).unwrap();
    assert!(Binding::new(&cli, Some(legacy.view())).is_err());
    let given = outline(
        r#"{"command":"go","input":{"args":{"first":{"whole":true}},"stdin":{"whole":true}}}"#,
    );
    assert_eq!(given.words, [fixed("go"), Part::Input]);
    assert_eq!(given.stdin, Some(Part::Input));
    let given = outline(r#"{"command": "go"}"#);
    assert_eq!(given.words, [fixed("go"), Part::Input]);
    assert_eq!(given.stdin, Some(Part::Input));
    let given = outline(r#"{"input": {}}"#);
    assert_eq!((given.words, given.stdin), (vec![], None));
}

#[test]
fn a_required_global_declared_again_belongs_to_the_selected_command() {
    let call = |above: &str, here: &str| {
        words(
            &format!("bin \"t\"\n{above}\ncmd \"work\" {{\n{here}\n}}"),
            r#"{"command":"work"}"#,
        )
    };
    let flag = r#"flag "--confirm" global=#true required=#true"#;
    let shared = format!("flagset \"common\" {{ {flag}; }}\nuse \"common\"");
    let needed = Err("t work needs flags.confirm".into());
    assert_eq!(call(flag, flag), needed);
    assert_eq!(call(&shared, r#"use "common""#), needed);
    assert_eq!(call(flag, &format!("{flag} help=\"confirm here\"")), needed);
    let inherited = Ok(vec!["work".to_owned()]);
    assert_eq!(call(flag, ""), inherited);
    assert_eq!(call(&shared, ""), inherited);
    assert_eq!(call(flag, &format!("{flag} default=#true")), inherited);
}

/// The number is read exactly, and no word is formed for more than a line can carry (US77-045).
#[test]
fn a_flag_that_counts_takes_a_number_of_times() {
    let file = "bin \"t\"\nflag \"-v --verbose\" count=#true\nflag \"-q\" count=#true";
    let cli = read(file.as_bytes()).unwrap();
    let number = "flags.q counts how often the flag is given: it must be a whole number from 0 up";
    let many = "flags.q asks for more words than a command line can carry";
    // One word of -q is 3 bytes with its end, and one of --verbose is 10.
    for (verbose, quiet, given) in [
        ("0", "-0", Ok(0)),
        ("0", "20e-1", Ok(2)),
        ("0", "349525", Ok(349_525)),
        ("0", "349526", Err(many)),
        ("100000", "10000", Ok(110_000)),
        ("100000", "20000", Err(many)),
        ("0", "9007199254740993", Err(many)),
        ("0", "18446744073709551616", Err(many)),
        ("0", "1e1000000000", Err(many)),
        ("0", "-1e1000000000", Err(number)),
        ("0", "1e-1000000000", Err(number)),
        ("0", "1.0000000000000000000001", Err(number)),
    ] {
        let flags = format!(r#"{{"verbose": {verbose}, "q": {quiet}}}"#);
        let input = JsonValue::parse(format!(r#"{{"flags": {flags}}}"#).into_bytes()).unwrap();
        let binding = Binding::new(&cli, None).unwrap();
        let run = binding.run(Some(&input), None);
        let words = run.as_ref().map(|run| run.words.len());
        let words = words.map_err(|refusal| refusal.message.as_str());
        assert_eq!(words, given, "{flags}");
        // Constants that no run can have are not shown, and take no memory either.
        let fixed = format!(
            r#"{{"input": {{"flags": {{"verbose": {{"const": {verbose}}}, "q": {{"const": {quiet}}}}}}}}}"#
        );
        let fixed = JsonValue::parse(fixed.into_bytes()).unwrap();
        let checked = Binding::new(&cli, Some(fixed.view()));
        if given == Err(number) {
            let Err(why) = checked else {
                panic!("invalid constant admitted: {fixed:?}")
            };
            assert_eq!(why.class, ob_usage::Class::Unusable);
            assert!(why.message.contains("whole number from 0 up"));
            continue;
        }
        let binding = checked.unwrap();
        if given == Err(many) {
            let Err(why) = binding.run(None, None) else {
                panic!("oversized run admitted")
            };
            assert_eq!(why.message, many);
        }
        let shown = binding.outline();
        let left = verbose.parse().unwrap();
        assert_eq!(shown.words.len(), given.unwrap_or(left), "{fixed:?}");
    }
}

#[test]
fn dynamic_stdin_leaves_the_fixed_word_list_intact() {
    let file = r#"bin "t"; arg "<item>..." var_max=3 value_terminator=";"; arg "[after]""#;
    let cli = read(file.as_bytes()).unwrap();
    let data = JsonValue::parse(
        r#"{"input":{"args":{"item":{"const":["a"]},"after":{"const":"tail"}},"stdin":"body"}}"#,
    )
    .unwrap();
    let binding = Binding::new(&cli, Some(data.view())).unwrap();
    let outline = binding.outline();
    assert_eq!(
        outline.words,
        ["a", ";", "tail"].map(|w| Part::Fixed(w.into()))
    );
    assert_eq!(outline.stdin, Some(Part::Member("body".into())));
    let absent = binding.run(None, None).unwrap();
    assert_eq!(absent.words, ["a", ";", "tail"]);
    assert_eq!(absent.input, None);
    let supplied = JsonValue::parse(r#"{"body":"raw"}"#).unwrap();
    let run = binding.run(Some(&supplied), None).unwrap();
    assert_eq!(run.words, ["a", ";", "tail"]);
    assert_eq!(run.input.as_deref(), Some(b"raw".as_slice()));
    for whole in [r#"{"whole":true}"#, r#"{"whole":true,"required":true}"#] {
        let data = JsonValue::parse(data.text().replace(r#""body""#, whole)).unwrap();
        let b = Binding::new(&cli, Some(data.view())).unwrap();
        assert_eq!(b.outline().words, outline.words);
        assert_eq!(b.outline().stdin, Some(Part::Input));
        let text = JsonValue::parse(r#""raw""#).unwrap();
        assert_eq!(b.run(Some(&text), None).unwrap().words, run.words);
    }
}

#[test]
fn competing_same_name_defaults_must_not_depend_on_declaration_order() {
    let bare = r#"flag "--as <f>" global=#true"#;
    for (setting, competing) in [
        ("", false),
        (r#" default="a""#, false),
        (r#" default="b""#, true),
        (r#" env="MODE""#, true),
    ] {
        let marked = format!("{bare}{setting}");
        for (first, second) in [(bare, marked.as_str()), (marked.as_str(), bare)] {
            let file = format!(
                "bin \"d\"\nflag \"--as <f>\" global=#true\nselect \"--as\"\ncmd \"x\" {{ {first}; {second}; output \"a\" default=#true; output \"b\"; }}"
            );
            let result = words(&file, r#"{"command":"x"}"#);
            if competing {
                assert!(result.unwrap_err().contains("two flags called as"));
            } else {
                assert_eq!(result.unwrap(), ["x"]);
            }
        }
    }
}

#[test]
fn compose_before_rendering_the_command() {
    let cli = read(br#"bin "t";arg "<file>..." var_max=3"#).unwrap();
    let map = JsonValue::parse(
        r#"{"input":{"args":{"file":"file"},"stdin":"data"},"stdinFraming":"json"}"#,
    )
    .unwrap();
    let expr = JsonValue::parse(
        r#"{"input":"{\"args\":{\"file\":file},\"stdin\":data}","stdinFraming":"json"}"#,
    )
    .unwrap();
    assert!(Binding::new(&cli, Some(expr.view())).is_err());
    {
        let data = map;
        let b = Binding::new(&cli, Some(data.view())).unwrap();
        let run = |values: &[&str]| {
            let inputs: Vec<_> = values
                .iter()
                .map(|s| JsonValue::parse(s).unwrap())
                .collect();
            b.run_values(&inputs, None)
        };
        let r = run(&[r#"{"file":["a","a"]}"#, r#"{"file":"b c","data":null}"#]).unwrap();
        assert_eq!(r.words, ["a", "a", "b c"]);
        assert_eq!(r.input.as_deref(), Some(b"null".as_slice()));
        let r = run(&[r#"{"file":"a"}"#, r#"{"file":"-b"}"#]).unwrap();
        assert_eq!(r.words, ["--", "a", "-b"]);
        assert!(run(&[r#"{"file":["a","a"]}"#, r#"{"file":["b","c"]}"#]).is_err());
        assert!(run(&[r#"{"file":"a"}"#, r#"{"file":null}"#]).is_err());
        assert!(run(&[r#"{"file":"a","data":1}"#, r#"{"file":"b","data":1}"#]).is_err());
    }
}

#[test]
fn counts_are_composed_before_the_native_byte_budget() {
    let cli = read(br#"bin "t"; flag "-v --verbose" count=#true"#).unwrap();
    let map = JsonValue::parse(r#"{"input":{"flags":{"verbose":"n"}}}"#).unwrap();
    let b = Binding::new(&cli, Some(map.view())).unwrap();
    let count = |xs: &[&str]| {
        let inputs: Vec<_> = xs
            .iter()
            .map(|n| JsonValue::parse(format!(r#"{{"n":{n}}}"#)).unwrap())
            .collect();
        b.run_values(&inputs, None).map(|r| r.words)
    };
    assert_eq!(count(&["1", "2.0"]).unwrap(), count(&["3"]).unwrap());
    assert_eq!(count(&["0", "1"]).unwrap(), ["--verbose"]);
    assert!(count(&["1e9999", "1"]).is_err());
}

#[test]
fn join_text_as_bytes_before_start_and_preserve_presence() {
    let cli = read(br#"bin "t"; arg "<file>..." var_max=3"#).unwrap();
    for raw in [
        r#"{"input":{"args":{"file":"file"},"stdin":"body"}}"#,
        r#"{"input":{"args":{"file":"file"},"stdin":"body"},"stdinFraming":"text"}"#,
    ] {
        let data = JsonValue::parse(raw).unwrap();
        let binding = Binding::new(&cli, Some(data.view())).unwrap();
        let run = |parts: &[&str]| {
            let values: Vec<_> = parts.iter().map(|s| JsonValue::parse(s).unwrap()).collect();
            binding.run_values(&values, None).map(|run| run.input)
        };
        let a = r#"{"file":"a","body":"A"}"#;
        let absent = r#"{"file":"b"}"#;
        let empty = r#"{"file":"c","body":""}"#;
        assert_eq!(run(&[a, absent, a]).unwrap(), Some(b"AA".to_vec()));
        assert_eq!(run(&[absent, absent]).unwrap(), None);
        assert_eq!(run(&[empty, empty]).unwrap(), Some(Vec::new()));
        assert_eq!(
            run(&[a, r#"{"file":"d","body":"\n雪"}"#]).unwrap(),
            Some("A\n雪".as_bytes().to_vec())
        );
        assert!(run(&[a, r#"{"file":"b","body":false}"#]).is_err());
    }
    let map =
        JsonValue::parse(r#"{"input":{"args":{"file":"file"},"stdin":{"const":"once"}}}"#).unwrap();
    let binding = Binding::new(&cli, Some(map.view())).unwrap();
    let values = [r#"{"file":"a"}"#, r#"{"file":"b"}"#].map(|s| JsonValue::parse(s).unwrap());
    let run = binding.run_values(&values, None).unwrap();
    assert_eq!(run.words, ["a", "b"]);
    assert_eq!(run.input, Some(b"once".to_vec()));
}

#[test]
fn single_argument_proof_depends_on_both_mapping_and_command() {
    for (spec, data, expected) in [
        ("[x]", r#"{"input":{"args":{"x":{"whole":true}}}}"#, true),
        ("<x>", r#"{"input":{"args":{"x":"x"}}}"#, false),
        (
            "[x]",
            r#"{"input":{"args":{"x":{"const":"literal"}}}}"#,
            false,
        ),
        (
            "<x>...",
            r#"{"input":{"args":{"x":{"whole":true}}}}"#,
            false,
        ),
        (
            "[x]",
            r#"{"input":{"stdin":{"whole":true}},"stdinFraming":"json"}"#,
            true,
        ),
        (
            "[x]",
            r#"{"input":{"stdin":{"whole":true}},"stdinFraming":"text"}"#,
            false,
        ),
    ] {
        let cli = read(format!("bin \"t\"; arg \"{spec}\"").as_bytes()).unwrap();
        let value = JsonValue::parse(data).unwrap();
        let binding = Binding::new(&cli, Some(value.view())).unwrap();
        assert_eq!(binding.takes_at_most_one(), expected, "{spec} {data}");
        let vs = [r#""a""#, r#""b""#].map(|v| JsonValue::parse(v).unwrap());
        if expected {
            assert!(binding.run_values(&vs, None).is_err());
        }
    }
}

#[test]
fn native_whole_stdin_keeps_array_and_reserved_looking_names() {
    let cli = read(br#"bin "t"; arg "[x]""#).unwrap();
    let data =
        JsonValue::parse(r#"{"input":{"stdin":{"whole":true}},"stdinFraming":"json"}"#).unwrap();
    let binding = Binding::new(&cli, Some(data.view())).unwrap();
    for text in [
        "[]",
        r#"{"tupleStream":true}"#,
        r#"{"accountId":9007199254740993}"#,
    ] {
        let supplied = JsonValue::parse(text).unwrap();
        let run = binding.run_values(&[supplied], None).unwrap();
        assert_eq!(run.input.as_deref(), Some(text.as_bytes()));
    }
}
