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
        fixed("-n"),
        member("count"),
        fixed("--all"),
        member("word"),
        fixed("b"),
        fixed("c d"),
    ];
    assert_eq!(given.words, words);
    assert_eq!(given.stdin, Some(fixed("in")));
    let made = Part::Expression("$".into());
    let given = outline(r#"{"command": "go", "input": "$"}"#);
    assert_eq!(given.words, [fixed("go"), made.clone()]);
    assert_eq!(given.stdin, Some(made));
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
