//! Usage's own two Rust parsers read the lines that the kind makes, and each has to bind
//! what the call gave.
use ob_usage::{Binding, read};
use openbindings::JsonValue;
use std::{collections::BTreeMap, ffi::OsStr};
use usage::parse::ParseValue;
use usage_argv::{Arg, Command, DoubleDash, Event};

/// The values of each argument, by its name.
type Bound = BTreeMap<String, Vec<String>>;

/// The words that the kind makes for the arguments of `t c`, or why it makes none.
fn words(file: &str, args: &str) -> Result<Vec<String>, String> {
    let cli = read(file.as_bytes()).unwrap();
    let data = JsonValue::parse(r#"{"command": "c"}"#).unwrap();
    let binding = Binding::new(&cli, Some(data.view())).unwrap();
    let input = JsonValue::parse(format!(r#"{{"args": {args}}}"#).into_bytes()).unwrap();
    let run = binding.run(Some(&input), None);
    run.map(|run| run.words).map_err(|refusal| refusal.message)
}

/// What usage-lib binds.
fn library(file: &str, words: &[String]) -> Bound {
    let file: usage::Spec = file.parse().unwrap();
    let line: Vec<_> = std::iter::once("t".to_owned())
        .chain(words.iter().cloned())
        .collect();
    let read = usage::parse(&file, &line).unwrap_or_else(|error| panic!("{words:?}: {error}"));
    assert!(read.flags.is_empty() && read.cmd.name == "c", "{words:?}");
    let values = |value: &ParseValue| match value {
        ParseValue::String(text) => vec![text.clone()],
        ParseValue::MultiString(texts) => texts.clone(),
        other => panic!("{other:?}"),
    };
    let args = read.args.iter();
    args.map(|(arg, value)| (arg.name.clone(), values(value)))
        .collect()
}

/// What usage-argv binds, the parser of the programs that Usage generates.
fn compiled(file: &str, words: &[String]) -> Bound {
    let file: usage::Spec = file.parse().unwrap();
    let args: Vec<_> = file.cmd.subcommands["c"]
        .args
        .iter()
        .map(|arg| Arg {
            name: &arg.name,
            var: arg.var,
            var_max: arg.var_max.map(|most| most.try_into().unwrap()),
            value_terminator: arg.value_terminator.as_deref().map(str::as_bytes),
            double_dash: match arg.double_dash {
                usage::SpecDoubleDashChoices::Automatic => DoubleDash::Automatic,
                usage::SpecDoubleDashChoices::Required => DoubleDash::Required,
                usage::SpecDoubleDashChoices::Preserve => DoubleDash::Preserve,
                _ => DoubleDash::Optional,
            },
            ..Arg::REQUIRED
        })
        .collect();
    let args: Vec<_> = args.iter().collect();
    let command = Command {
        name: "c",
        args: &args,
        ..Command::EMPTY
    };
    let line: Vec<_> = words[1..].iter().map(OsStr::new).collect();
    let mut parser = usage_argv::Parser::new(&command, &line);
    let mut bound = Bound::new();
    while let Some(event) = parser.next_event() {
        let Ok(Event::Arg { arg, value, .. }) = event else {
            panic!("{words:?}: {event:?}");
        };
        let value = String::from_utf8(value.to_vec()).unwrap();
        bound.entry(arg.name.to_owned()).or_default().push(value);
    }
    bound
}

const LIST: &str = r#"arg "<item>..." var_max=3 value_terminator=";"; arg "[after]""#;
const OPEN: &str = r#"arg "<item>..." value_terminator=";"; arg "[after]""#;
const LISTS: &str = r#"arg "<item>..." var_max=3 value_terminator=";"; arg "[next]..." var_max=2 value_terminator="/"; arg "[after]""#;
const AUTOMATIC: &str =
    r#"arg "<item>..." var_max=3 value_terminator=";" double_dash="automatic"; arg "[after]""#;
const LAST: &str = r#"arg "<item>..." value_terminator=";"; arg "[-- after]...""#;

const KEPT: &str =
    r#"arg "[item]..."; arg "[kept]..." double_dash="preserve"; arg "[-- after]...""#;

/// A word ends a list before another argument (US77-058 and US77-064).
#[test]
fn both_parsers_of_usage_bind_what_the_call_gave() {
    for (args, given, line) in [
        (LIST, r#"{"item": ["a"], "after": "tail"}"#, "a ; tail"),
        (
            LIST,
            r#"{"item": ["a", "b"], "after": "tail"}"#,
            "a b ; tail",
        ),
        // A full list ends by itself, and one more word would be the next argument's.
        (
            LIST,
            r#"{"item": ["a", "b", "c"], "after": "tail"}"#,
            "a b c tail",
        ),
        (
            LIST,
            r#"{"item": ["a", "b", "c"], "after": ";"}"#,
            "a b c ;",
        ),
        (LIST, r#"{"item": ["a"], "after": ";"}"#, "a ; ;"),
        // Nothing follows, so nothing has to end the list.
        (LIST, r#"{"item": ["a"]}"#, "a"),
        (
            OPEN,
            r#"{"item": ["a", "b", "c", "d"], "after": "tail"}"#,
            "a b c d ; tail",
        ),
        (
            LISTS,
            r#"{"item": ["a"], "next": ["b"], "after": "tail"}"#,
            "a ; b / tail",
        ),
        (
            LISTS,
            r#"{"item": ["a", "b", "c"], "next": [";"], "after": "tail"}"#,
            "a b c ; / tail",
        ),
        (
            LISTS,
            r#"{"item": ["a", "/"], "next": ["b", "c"], "after": "tail"}"#,
            "a / ; b c tail",
        ),
        // `--` leads to its argument from anywhere.
        (LAST, r#"{"item": ["a"], "after": ["b"]}"#, "a -- b"),
        (KEPT, r#"{"item": ["a"], "after": ["b"]}"#, "a -- b"),
    ] {
        let file = format!("bin \"t\"\ncmd \"c\" {{ {args}; }}");
        let words = words(&file, given).unwrap_or_else(|why| panic!("{given}: {why}"));
        assert_eq!(words.join(" "), format!("c {line}"), "{given}");
        let given = JsonValue::parse(given).unwrap();
        let given: Bound = (given.view().members().unwrap())
            .map(|member| {
                let text = |value: openbindings::JsonRef<'_>| value.as_str().unwrap().into_owned();
                let texts = match member.value.elements() {
                    Some(elements) => elements.map(text).collect(),
                    None => vec![text(member.value)],
                };
                (text(member.name), texts)
            })
            .collect();
        assert_eq!(library(&file, &words), given, "{words:?}");
        assert_eq!(compiled(&file, &words), given, "{words:?}");
    }
}

/// Usage's parsers do not agree on these lines, so the word is never sent there.
#[test]
fn where_options_are_not_read_only_one_parser_ends_the_list() {
    for (args, line) in [(LIST, "c -- a ; tail"), (AUTOMATIC, "c a ; tail")] {
        let file = format!("bin \"t\"\ncmd \"c\" {{ {args}; }}");
        let line: Vec<_> = line.split(' ').map(String::from).collect();
        assert_eq!(library(&file, &line)["after"], ["tail"]);
        assert_eq!(compiled(&file, &line)["item"], ["a", ";", "tail"]);
    }
}

#[test]
fn a_list_that_no_word_can_end_takes_what_follows() {
    let takes = "args.after cannot be given after args.item, which takes the words that follow";
    let ends = "args.item contains the word ;, which ends the list";
    let given = r#"{"item": ["a"], "after": "tail"}"#;
    for (command, args, given, why) in [
        (
            "",
            r#"arg "<item>..." var_max=3; arg "[after]""#,
            given,
            takes,
        ),
        ("", AUTOMATIC, given, takes),
        (
            "",
            r#"arg "[-- item]..." var_max=3 value_terminator=";"; arg "[after]""#,
            given,
            takes,
        ),
        // The word would be an option, `--`, a command, or the start of another reading.
        (
            "",
            r#"arg "<item>..." value_terminator="--end"; arg "[after]""#,
            given,
            takes,
        ),
        (
            "",
            r#"arg "<item>..." value_terminator="--"; arg "[after]""#,
            given,
            takes,
        ),
        (
            "subcommand_precedence_over_arg=#true",
            r#"arg "<item>..." value_terminator="run"; arg "[after]"; cmd "run""#,
            given,
            takes,
        ),
        ("restart_token=\";\"", LIST, given, takes),
        (
            "",
            LIST,
            r#"{"item": ["-a"], "after": "tail"}"#,
            "args.item would be misread without a -- before it, and after a -- the word ; does not end args.item",
        ),
        ("", LIST, r#"{"item": ["a", ";"], "after": "tail"}"#, ends),
        ("", LIST, r#"{"item": [";"], "after": "tail"}"#, ends),
        (
            "",
            LIST,
            r#"{"item": [], "after": "tail"}"#,
            "t c needs args.item",
        ),
    ] {
        let file = format!("bin \"t\"\ncmd \"c\" {command} {{ {args}; }}");
        assert_eq!(words(&file, given), Err(why.into()), "{args} {given}");
    }
}

/// The name of a flag means the nearest one (US77-044), and usage-lib reads its word so.
#[test]
fn a_word_after_the_name_of_a_command_is_its_own_flag() {
    let file = r#"
bin "t"
flag "--shell <name>" help="above"
cmd "env" { flag "--shell <name>" help="here"; cmd "deep"; }
"#;
    for (command, line) in [
        ("env", "env --shell bash"),
        ("env deep", "env --shell bash deep"),
    ] {
        let cli = read(file.as_bytes()).unwrap();
        let data = JsonValue::parse(format!(r#"{{"command": "{command}"}}"#).into_bytes()).unwrap();
        let binding = Binding::new(&cli, Some(data.view())).unwrap();
        let input = JsonValue::parse(r#"{"flags": {"shell": "bash"}}"#).unwrap();
        let words = binding.run(Some(&input), None).unwrap().words;
        assert_eq!(words.join(" "), line);
        let mut whole = vec!["t".to_owned()];
        whole.extend(words);
        let read = usage::parse(&file.parse().unwrap(), &whole).unwrap();
        let flags: Vec<_> = read.flags.keys().map(|flag| flag.help.as_deref()).collect();
        assert_eq!(flags, [Some("here")], "{line}");
    }
}

/// A number of times is that many words (US77-045), and Usage counts them, with var too.
#[test]
fn usage_counts_a_flag_as_often_as_the_call_gave_it() {
    let file = r#"
bin "t"
flag "-v --verbose" count=#true var=#true global=#true
flag "-q" count=#true
cmd "c" { arg "[item]..."; }
"#;
    let cli = read(file.as_bytes()).unwrap();
    let data = JsonValue::parse(r#"{"command": "c"}"#).unwrap();
    let binding = Binding::new(&cli, Some(data.view())).unwrap();
    for (verbose, quiet, line) in [
        (0, 0, "c -- -v"),
        (1, 0, "c --verbose -- -v"),
        (2, 3, "-q -q -q c --verbose --verbose -- -v"),
    ] {
        let input = format!(
            r#"{{"flags": {{"verbose": {verbose}, "q": {quiet}}}, "args": {{"item": ["-v"]}}}}"#
        );
        let input = JsonValue::parse(input.into_bytes()).unwrap();
        let words = binding.run(Some(&input), None).unwrap().words;
        assert_eq!(words.join(" "), line);
        let whole: Vec<_> = std::iter::once("t".to_owned()).chain(words).collect();
        let read = usage::parse(&file.parse().unwrap(), &whole).unwrap();
        let times = |name: &str| {
            let mut flags = read.flags.iter();
            match flags.find(|(flag, _)| flag.name == name) {
                None => 0,
                Some((_, ParseValue::MultiBool(times))) => times.len(),
                other => panic!("{other:?}"),
            }
        };
        assert_eq!((times("verbose"), times("q")), (verbose, quiet), "{line}");
    }
}

/// The bounds of a flag that counts are for the tool to check (US77-048). Usage holds the
/// number of times against them, and no use of the flag against neither.
#[test]
fn usage_checks_the_bounds_of_a_flag_that_counts() {
    let file = "bin \"t\"\nflag \"-v\" count=#true var=#true var_min=2 var_max=3";
    let cli = read(file.as_bytes()).unwrap();
    let binding = Binding::new(&cli, None).unwrap();
    for (times, says) in [
        (0, None),
        (1, Some("at least 2")),
        (2, None),
        (3, None),
        (4, Some("at most 3")),
    ] {
        let input = JsonValue::parse(format!(r#"{{"flags": {{"v": {times}}}}}"#).into_bytes());
        let words = binding.run(Some(&input.unwrap()), None).unwrap().words;
        assert_eq!(words, vec!["-v"; times]);
        let whole: Vec<_> = std::iter::once("t".to_owned()).chain(words).collect();
        let read = usage::parse(&file.parse().unwrap(), &whole);
        match (read, says) {
            (Ok(_), None) => {}
            (Err(error), Some(says)) => {
                let error = error.to_string();
                assert!(error.contains(says), "{times}: {error}");
            }
            (read, _) => panic!("{times}: {read:?}"),
        }
    }
}

/// A literal -- that belongs to a list never supplies or requires a separator.
#[test]
fn kept_words_are_data() {
    let file = r#"bin "t"
cmd "c" { arg "[kept]..." double_dash="preserve"; arg "[-- rest]..."; }"#;
    for (given, values) in [
        (r#"{"kept":["--"]}"#, vec!["--"]),
        (
            r#"{"kept":["foo","--","bar","--","baz"]}"#,
            vec!["foo", "--", "bar", "--", "baz"],
        ),
    ] {
        let line = words(file, given).unwrap();
        assert_eq!(line[1..], values);
        for read in [library, compiled] {
            let got = read(file, &line);
            assert_eq!(got.len(), 1);
            assert_eq!(got["kept"], values);
        }
    }
    // The open list would eat the separator required by rest.
    assert!(words(file, r#"{"kept":["item"],"rest":["x"]}"#).is_err());
    let ended = file.replace("double_dash", r#"value_terminator=";" double_dash"#);
    let line = words(&ended, r#"{"kept":["item"],"rest":["x"]}"#).unwrap();
    assert_eq!(line, ["c", "item", ";", "--", "x"]);
    for read in [library, compiled] {
        let got = read(&ended, &line);
        assert_eq!(got["kept"], ["item"]);
        assert_eq!(got["rest"], ["x"]);
    }
    let only = r#"bin "t"
cmd "c" { arg "[kept]..." double_dash="preserve"; }"#;
    // Prefixing a separator to protect an option-shaped word would add a value.
    assert!(words(only, r#"{"kept":["--help"]}"#).is_err());
    assert!(words(only, r#"{"kept":["--","--help"]}"#).is_err());
}

#[test]
fn a_separator_and_an_automatic_argument_have_different_effects() {
    let auto = r#"bin "t"
cmd "c" { arg "<front>" double_dash="automatic"; arg "<tail>..." double_dash="preserve"; }"#;
    let scalar = r#"bin "t"
cmd "c" { arg "<front>"; arg "<tail>" double_dash="preserve"; }"#;
    let line = words(auto, r#"{"front":"x","tail":["--"]}"#).unwrap();
    assert_eq!(line, ["c", "x", "--"]);
    let protected = words(scalar, r#"{"front":"--x","tail":"--"}"#).unwrap();
    assert_eq!(protected, ["c", "--", "--x", "--"]);
    for read in [library, compiled] {
        let first = read(auto, &line);
        assert_eq!(first["front"], ["x"]);
        assert_eq!(first["tail"], ["--"]);
        let second = read(scalar, &protected);
        assert_eq!(second["front"], ["--x"]);
        assert_eq!(second["tail"], ["--"]);
    }
    // With no separator the scalar is read differently by the two parsers.
    let why = words(scalar, r#"{"front":"x","tail":"--"}"#).unwrap_err();
    assert!(why.contains("parsers disagree"));
}

/// The same --force would be harmless data to one program and a flag to another.
#[test]
fn a_kept_word_does_not_portably_stop_flags() {
    let file = r#"bin "t"
cmd "c" { flag "--force"; arg "<item>..." double_dash="preserve"; }"#;
    let line = ["t", "c", "--", "--force"].map(String::from);
    let read = usage::parse(&file.parse().unwrap(), &line).unwrap();
    assert!(read.flags.is_empty());
    assert_eq!(read.args.values().next().unwrap().to_string(), "-- --force");
    let flag = usage_argv::Flag {
        name: "force",
        longs: &["force"],
        ..usage_argv::Flag::BOOL
    };
    let item = Arg {
        name: "item",
        double_dash: DoubleDash::Preserve,
        ..Arg::VAR
    };
    let cmd = Command {
        name: "c",
        flags: &[&flag],
        args: &[&item],
        ..Command::EMPTY
    };
    let args = [OsStr::new("--"), OsStr::new("--force")];
    let mut parser = usage_argv::Parser::new(&cmd, &args);
    assert!(matches!(parser.next_event(), Some(Ok(Event::Arg { .. }))));
    assert!(matches!(parser.next_event(), Some(Ok(Event::Flag { .. }))));
    assert!(words(file, r#"{"item":["--","--force"]}"#).is_err());
}

/// Usage reads these lines in another way than their calls meant, so none is sent.
#[test]
fn a_line_that_usage_reads_in_another_way_is_not_sent() {
    let line = |words: &str| -> Vec<_> { words.split(' ').map(String::from).collect() };
    let file = |body: &str| format!("bin \"t\"\ncmd \"c\" {{ {body}; }}");
    let kept = file(r#"arg "[kept]..." double_dash="preserve"; arg "[-- rest]...""#);
    for bound in [library, compiled] {
        let bound = bound(&kept, &line("c -- x"));
        assert_eq!(bound["kept"], ["--", "x"]);
        assert_eq!(bound.get("rest"), None);
    }
    assert!(words(&kept, r#"{"rest": ["x"]}"#).is_err());

    // The later flag drops the other, which `overrides` can name without dashes too.
    let bare = file(r#"flag "--file <f>"; flag "--stdin" overrides="file""#);
    let whole = line("t c --file f --stdin");
    let read = usage::parse(&bare.parse().unwrap(), &whole).unwrap();
    let flags: Vec<_> = read.flags.keys().map(|flag| &*flag.name).collect();
    assert_eq!(flags, ["stdin"]);

    // By a label too, and a repeated flag that overrides itself keeps its last value. Of two
    // flags with one label, one is kept.
    for (body, line, kept) in [
        (
            r#"flag "source: --file <f>"; flag "--stdin" overrides="source""#,
            "--file f --stdin",
            "--stdin",
        ),
        (
            r#"flag "--file <f>" var=#true overrides="--file""#,
            "--file f --file g",
            "--file g",
        ),
        (
            r#"flag "--loud" count=#true overrides="--loud""#,
            "--loud --loud",
            "--loud 1",
        ),
        (
            r#"flag "x: --from <a>"; flag "x: --to <b>""#,
            "--from f --to g",
            "--from g",
        ),
    ] {
        let whole: Vec<_> = format!("t c {line}").split(' ').map(String::from).collect();
        let read = usage::parse(&file(body).parse().unwrap(), &whole).unwrap();
        let env = read.flags.iter().map(|(flag, value)| match value {
            ParseValue::Bool(true) => format!("--{}", flag.long[0]),
            ParseValue::MultiString(values) => format!("--{} {}", flag.long[0], values.join(" ")),
            ParseValue::MultiBool(times) => format!("--{} {}", flag.long[0], times.len()),
            value => format!("--{} {value}", flag.long[0]),
        });
        assert_eq!(env.collect::<Vec<_>>(), [kept], "{line}");
    }

    // A required flag that is overridden is not asked for.
    for body in [
        r#"flag "--stdin" required=#true; flag "--file <f>" overrides="--stdin""#,
        r#"flag "--stdin" required=#true overrides="--file"; flag "--file <f>""#,
    ] {
        let read = usage::parse(&file(body).parse().unwrap(), &line("t c --file f"));
        assert_eq!(read.unwrap().flags.len(), 1);
    }

    let needed = file(r#"arg "<tool>" sigil="+"; arg "<command>""#);
    assert!(usage::parse(&needed.parse().unwrap(), &line("t c x")).is_err());
}

#[test]
fn a_zero_in_a_terminator_matters_only_when_it_would_be_sent() {
    let args = LIST.replace("\";\"", r#""a\u{0}b""#);
    let file = format!("bin \"t\"\ncmd \"c\" {{ {args}; }}");
    let error = words(&file, r#"{"item":["a"],"after":"tail"}"#).unwrap_err();
    assert!(error.contains("zero byte"), "{error}");
    assert_eq!(
        words(&file, r#"{"item":["a","b","c"],"after":"tail"}"#).unwrap(),
        ["c", "a", "b", "c", "tail"]
    );
    assert_eq!(words(&file, r#"{"item":["a"]}"#).unwrap(), ["c", "a"]);
}

/// Compare the planner with both 7.7.0 parsers. No operation input denotes the bare flag.
#[test]
fn optional_text_stays_attached() {
    for (feature, optional) in [
        ("value_optional=#true", true),
        (r#"default_missing="always""#, false),
    ] {
        let file = format!("bin \"t\"\nflag \"--label <item>\" {feature}");
        let cli = read(file.as_bytes()).unwrap();
        let binding = Binding::new(&cli, None).unwrap();
        let spec = file.parse().unwrap();
        let flag = usage_argv::Flag {
            name: "label",
            longs: &["label"],
            value_optional: optional,
            default_missing: if optional { None } else { Some(b"always") },
            ..usage_argv::Flag::VALUE
        };
        let cmd = Command {
            name: "t",
            flags: &[&flag],
            ..Command::EMPTY
        };
        for text in ["patch", "--help", "=", "", "two words"] {
            let input = format!(r#"{{"flags":{{"label":"{text}"}}}}"#);
            let input = JsonValue::parse(input).unwrap();
            let line = binding.run(Some(&input), None).unwrap().words;
            assert_eq!(line, [format!("--label={text}")]);
            let argv = ["t".to_owned(), line[0].clone()];
            let read = usage::parse(&spec, &argv).unwrap();
            assert_eq!(read.flags.len(), 1);
            let Some(ParseValue::String(value)) = read.flags.values().next() else {
                panic!("{argv:?}");
            };
            assert_eq!(value, text);
            let args = [OsStr::new(&line[0])];
            let mut parser = usage_argv::Parser::new(&cmd, &args);
            let Some(Ok(Event::Flag { value, .. })) = parser.next_event() else {
                panic!("{argv:?}");
            };
            assert_eq!(value, Some(text.as_bytes()));
            assert!(parser.next_event().is_none());
        }
    }
}
