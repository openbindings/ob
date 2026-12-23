//! What the reader takes from a Usage file, and that a hostile one ends as an error.
use ob_usage_reader::{Class, Cli, Command, DoubleDash, Flag, Framing, read};
use std::path::PathBuf;

fn cli(file: &str) -> Cli {
    read(file.as_bytes()).unwrap_or_else(|e| panic!("{e}\n{file}"))
}

fn command<'a>(cli: &'a Cli, path: &[&str]) -> &'a Command {
    let found = cli.commands.iter().find(|c| c.path == path);
    found.unwrap_or_else(|| panic!("no command {path:?}"))
}

fn flag<'a>(command: &'a Command, name: &str) -> &'a Flag {
    command.flags.iter().find(|f| f.name == name).unwrap()
}

fn names(command: &Command) -> Vec<&str> {
    command.flags.iter().map(|f| f.name.as_str()).collect()
}

/// The refusal of a file, or of a command in it.
fn refused(file: &str, name: Option<&str>) -> Option<(Class, String)> {
    let cli = read(file.as_bytes());
    let refusal = cli.and_then(|cli| cli.command(name).cloned()).err()?;
    Some((refusal.class, refusal.message))
}

/// A file on disk, as a path that a KDL string can hold.
fn on_disk(name: &str, content: &str) -> (PathBuf, String) {
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    std::fs::write(&path, content).unwrap();
    let text = path.to_str().unwrap().replace('\\', "\\\\");
    (path, text)
}

#[test]
fn ob_validate_has_its_output_formats_and_exit_codes() {
    let cli = cli(include_str!("files/ob.usage.kdl"));
    assert_eq!(cli.bin, "ob");
    assert_eq!(cli.commands.len(), 2);
    let validate = command(&cli, &["validate"]);
    let format = flag(validate, "format");
    assert_eq!(
        (&format.short[..], &format.long[..]),
        (&['F'][..], &["format".to_string()][..])
    );
    assert_eq!(format.arg.as_ref().unwrap().name, "format");
    let obi = &validate.args[0];
    assert_eq!(
        (obi.name.as_str(), obi.required, obi.var),
        ("obi", true, true)
    );
    assert_eq!(validate.select.as_deref(), Some("--format"));
    let outputs: Vec<_> = validate
        .outputs
        .iter()
        .map(|o| (&*o.name, o.framing, o.default))
        .collect();
    assert_eq!(
        outputs,
        [
            ("text", Framing::Text, true),
            ("json", Framing::Json, false)
        ]
    );
    let codes: Vec<_> = validate.exit_codes.iter().map(|e| e.code).collect();
    assert_eq!(codes, [0, 1, 2, 3, 4]);
    assert_eq!(validate.exit_codes[1].help, "a document is non-conformant");
    assert!(command(&cli, &[]).outputs.is_empty());
}

#[test]
fn git_log_attaches_a_value_and_requires_the_separator() {
    let cli = cli(include_str!("files/git.usage.kdl"));
    let log = command(&cli, &["log"]);
    assert!(flag(log, "format").require_equals);
    assert_eq!(log.args[0].double_dash, DoubleDash::Required);
    assert!(!log.args[0].required && log.args[0].var);
}

#[test]
fn rg_and_curl_repeat_flags_whose_values_may_start_with_a_hyphen() {
    let rg = cli(include_str!("files/rg.usage.kdl"));
    let regexp = flag(command(&rg, &[]), "regexp");
    assert!(regexp.var);
    assert_eq!(
        regexp.arg.as_ref().unwrap().double_dash,
        DoubleDash::Automatic
    );
    let curl = cli(include_str!("files/curl.usage.kdl"));
    let declared = ["silent", "show-error", "fail", "header", "url"];
    assert_eq!(names(command(&curl, &[])), declared);
}

#[test]
fn jq_writes_json_lines_when_a_switch_selects_them() {
    let cli = cli(include_str!("files/jq.usage.kdl"));
    let compact = &command(&cli, &[]).outputs[1];
    assert_eq!(compact.framing, Framing::Jsonl);
    assert_eq!(compact.select.as_deref(), Some("--compact-output"));
}

#[test]
fn a_command_has_what_reaches_it_from_above() {
    let cli = cli(r#"
bin "x"
flag "-q --quiet" global=#true
flag "--here"
exit_code 0 "done"
exit_code 1 "failed"
output "text" default=#true
cmd "a" {
  flag "--alpha <v>" global=#true env="ALPHA" default="1"
  exit_code 1 "a failed"
  cmd "b" {
    flag "--zeta"
    flag "--beta" overrides="--zeta"
    output "json" framing="json"
  }
}
"#);
    assert_eq!(names(command(&cli, &[])), ["quiet", "here"]);
    let b = command(&cli, &["a", "b"]);
    assert_eq!(names(b), ["zeta", "beta", "alpha", "quiet"]);
    assert_eq!(flag(b, "quiet").short, ['q']);
    assert_eq!(flag(b, "beta").overrides, ["--zeta"]);
    assert_eq!(flag(b, "alpha").env, ["ALPHA"]);
    assert_eq!(flag(b, "alpha").default, ["1"]);
    assert_eq!(b.exit_codes[1].help, "a failed");
    assert_eq!(b.outputs.len(), 2);
    let paths: Vec<_> = cli.commands.iter().map(|c| c.path.join(" ")).collect();
    assert_eq!(paths, ["", "a", "a b"]);
}

#[test]
fn what_decides_where_a_word_lands_is_there() {
    let cli = cli(r#"
bin "x"
flag "--check" negate="--no-check"
flag "-j <n>"
flag "--only" exclusive=#true
config {
  prop "check" type="bool" { cli "--no-check"; }
  prop "jobs" type="int" { cli "--jobs" "-j"; }
}
arg "<from> <to>"
cmd "run" subcommand_precedence_over_arg=#true arg_required_else_help=#true \
    allow_missing_positional=#true args_conflicts_with_subcommands=#true {
  alias "go"
  alias "r" hide=#true
  flag "--raw <r>" allow_hyphen_values=#true
  arg "[toolchain]" sigil="+"
  arg "[rest]..." value_terminator=";"
  cmd "again"
}
"#);
    let root = command(&cli, &[]);
    assert_eq!(flag(root, "check").config, ["check"]);
    assert_eq!(flag(root, "j").config, ["jobs"]);
    assert!(flag(root, "only").exclusive && !flag(root, "j").exclusive);
    assert_eq!(root.args[0].name, "from");
    assert!(!root.subcommand_precedence_over_arg && !root.arg_required_else_help);
    let run = command(&cli, &["run"]);
    assert_eq!(run.aliases, ["go", "r"]);
    assert!(run.subcommand_precedence_over_arg && run.arg_required_else_help);
    assert!(run.allow_missing_positional && run.args_conflicts_with_subcommands);
    let raw = flag(run, "raw").arg.as_ref().unwrap();
    assert_eq!(raw.double_dash, DoubleDash::Automatic);
    assert_eq!(run.args[0].sigil.as_deref(), Some("+"));
    assert_eq!(run.args[1].value_terminator.as_deref(), Some(";"));
}

#[test]
fn a_nearer_flag_replaces_a_global_one_and_is_not_merged_with_it() {
    let cli = cli(r#"
bin "x"
flag "-o --one" global=#true help="Above"
flag "--two" global=#true
flag "--three" global=#true
cmd "above" {
  flag "--two"
  flag "--one"
  cmd "below"
}
"#);
    let above = command(&cli, &["above"]);
    assert_eq!(names(above), ["two", "one", "three"]);
    assert!(flag(above, "one").short.is_empty() && !flag(above, "one").global);
    let below = command(&cli, &["above", "below"]);
    assert_eq!(names(below), ["one", "two", "three"]);
}

#[test]
fn two_flags_with_one_name_are_both_there() {
    let cli = cli("bin \"x\"\nflag \"n: --one\"\nflag \"--one -o\"\nflag \"n: --two\"\n");
    let root = command(&cli, &[]);
    assert_eq!(names(root), ["one", "one", "two"]);
    assert_eq!(root.flags[1].short, ['o']);
}

#[test]
fn a_flag_is_required_only_without_a_condition() {
    let cli = cli(r#"
bin "x"
flag "--always <v>" required=#true
flag "--unless <v>" required=#true required_unless="--always"
flag "--if <v>" required_if="--always"
arg "<a>" required_unless="--always"
arg "[b]"
arg "[c]" required=#true
"#);
    let root = command(&cli, &[]);
    let required: Vec<_> = root.flags.iter().map(|f| f.required).collect();
    assert_eq!(required, [true, false, false]);
    let required: Vec<_> = root.args.iter().map(|a| a.required).collect();
    assert_eq!(required, [false, false, true]);
}

#[test]
fn nothing_that_a_file_names_is_run_or_opened() {
    let (ran, path) = on_disk("ran", "");
    std::fs::remove_file(&ran).unwrap();
    let (_, other) = on_disk("other.kdl", "cmd \"from-another-file\"\n");
    let cli = cli(&format!(
        r#"
bin "x"
mount run="touch {path}"
complete "file" run="touch {path}"
cmd "m" {{ mount run="touch {path}"; }}
cmd "c" {{
  arg "<task>" {{ choices run="touch {path}"; }}
  output "j" {{ schema file="{other}"; }}
  output "k" {{ schema file="./missing.json"; }}
}}
"#
    ));
    assert_eq!(cli.commands.len(), 3);
    assert_eq!(command(&cli, &["c"]).outputs.len(), 2);
    assert!(!ran.exists(), "a command that the file names was run");
    for other in [&other, "./other.kdl", "../../other.kdl", "a: b"] {
        for file in [
            format!("bin \"x\"\ninclude file=\"{other}\"\n"),
            format!("bin \"x\"\ncmd \"c\" {{ include file=\"{other}\"; }}\n"),
            format!("bin \"x\"\ninclude \"{other}\"\n"),
        ] {
            let (class, message) = refused(&file, None).unwrap();
            assert_eq!(class, Class::Excluded);
            let other = other.replace("\\\\", "\\");
            let expected =
                format!("this file includes another file, {other}: include is not supported");
            assert_eq!(message, expected);
        }
    }
}

#[test]
fn a_file_that_cannot_be_read_says_what_is_wrong_and_where() {
    let refusal = read(b"bin \"x\"\n\xff\n").unwrap_err();
    assert_eq!(refusal.class, Class::NotValid);
    let (class, message) = refused("bin \"x\"\ncmd \"y\" {\n", None).unwrap();
    assert_eq!(class, Class::NotValid);
    let start = "document is not a Usage file: line 2: ";
    assert!(message.starts_with(start), "{message}");
    for (file, reason) in [
        ("bin \"x\"\nflag \"y\"\n", "Invalid flag `y`: "),
        (
            "bin \"x\"\noutput \"y\" framing=\"xml\"\n",
            "line 2: unsupported framing xml",
        ),
        // An unknown word of several lines goes, and the lines below it keep their numbers.
        (
            "bin \"x\"\ncmd \"a\" glow=\"\"\"\n  g\n  \"\"\" {\n}\noutput \"y\" framing=\"xml\"\n",
            "line 6: unsupported framing xml",
        ),
        (
            "bin \"x\"\noutput \"a\" default=#true\noutput \"b\" default=#true\n",
            "Invalid output declaration: ",
        ),
    ] {
        let (class, message) = refused(file, None).unwrap();
        assert_eq!(class, Class::NotSupported);
        let start = format!("Usage's own reader does not accept this file: {reason}");
        assert!(message.starts_with(&start), "{message}");
    }
}

#[test]
fn the_least_edition_is_compared_as_numbers() {
    let file = |least: &str| format!("bin \"x\"\nmin_usage_version \"{least}\"\n");
    for least in ["7.7.0", "7.7", "7", "7.6.9", "4.0", "7.7.0.0"] {
        assert_eq!(refused(&file(least), None), None, "{least}");
    }
    for least in ["7.7.1", "7.8", "7.10", "8", "8.0", "7.7.0.1"] {
        let message = format!("this file needs Usage {least}, and this kind reads 7.7.0");
        let expected = Some((Class::NotValid, message));
        assert_eq!(refused(&file(least), None), expected);
    }
    for least in ["new", "", "7.", "+7", "7.7.0-beta.1"] {
        let (class, message) = refused(&file(least), None).unwrap();
        assert_eq!(class, Class::NotValid);
        assert!(message.contains("is not a version"), "{message}");
    }
}

/// A place for one more node: the text around it, and what a word there that Usage does not have
/// refuses. The program is `x`, and the commands are `a` and `a b`.
struct Place {
    before: &'static str,
    after: &'static str,
    refuses: Refuses,
}

#[derive(Clone, Copy, PartialEq)]
enum Refuses {
    File,
    /// `a` and the commands below it.
    Command,
    /// `a` alone.
    A,
    /// The program itself, and not the commands.
    Program,
    /// Calls of `a` and `a b` that read their output.
    Output,
    /// Nothing, but any flag may have a setting.
    Setting,
}

const ROOT: Place = Place {
    before: "bin \"x\"; flag \"-f --flag <v>\"; ",
    after: "; cmd \"a\" { cmd \"b\"; }",
    refuses: Refuses::File,
};
const COMMAND: Place = Place {
    before: "bin \"x\"; flagset \"s\" { flag \"--set\"; }; cmd \"a\" { flag \"--flag <v>\"; ",
    after: "; cmd \"b\"; }",
    refuses: Refuses::Command,
};
const FLAG: Place = Place {
    before: "bin \"x\"; cmd \"a\" { flag \"--other\"; flag \"--flag <v>\" { ",
    after: "; }; cmd \"b\"; }",
    refuses: Refuses::A,
};
const SWITCH: Place = Place {
    before: "bin \"x\"; cmd \"a\" { flag \"--other\"; flag \"--switch\" { ",
    after: "; }; cmd \"b\"; }",
    refuses: Refuses::A,
};
const GLOBAL: Place = Place {
    before: "bin \"x\"; cmd \"a\" { flag \"--other\"; flag \"--flag <v>\" global=#true { ",
    after: "; }; cmd \"b\"; }",
    refuses: Refuses::Command,
};
const SET: Place = Place {
    before: "bin \"x\"; flagset \"s\" { flag \"--flag <v>\" { ",
    after: "; }; }; flagset \"t\" { use \"s\"; }; use \"t\"; cmd \"a\" { cmd \"b\"; }",
    refuses: Refuses::Program,
};
const ARG: Place = Place {
    before: "bin \"x\"; cmd \"a\" { arg \"[arg]...\" { ",
    after: "; }; cmd \"b\"; }",
    refuses: Refuses::A,
};
const OUTPUT: Place = Place {
    before: "bin \"x\"; cmd \"a\" { output \"o\" { ",
    after: "; }; cmd \"b\"; }",
    refuses: Refuses::Output,
};
const SETTING: Place = Place {
    before: "bin \"x\"; config { prop \"p\" { ",
    after: "; }; }; cmd \"a\" { cmd \"b\"; }",
    refuses: Refuses::Setting,
};

fn check(place: &Place, node: &str, word: &str) {
    let file = format!("{}{node}{}\n", place.before, place.after);
    let reaches = |command: &str| {
        let what = format!("Usage 7.7 has no {word}, and it could change what {command} means");
        Some((Class::Unusable, what))
    };
    let (program, a, b) = match place.refuses {
        Refuses::File => {
            let what =
                format!("Usage 7.7 has no {word}, and it could change any command in this file");
            let refusal = Some((Class::Unusable, what));
            assert_eq!(refused(&file, None), refusal, "{file}");
            return;
        }
        Refuses::Command => (None, reaches("x a"), reaches("x a b")),
        Refuses::A => (None, reaches("x a"), None),
        Refuses::Program => (reaches("x"), None, None),
        Refuses::Output | Refuses::Setting => (None, None, None),
    };
    assert_eq!(refused(&file, None), program, "{file}");
    assert_eq!(refused(&file, Some("a")), a, "{file}");
    assert_eq!(refused(&file, Some("a b")), b, "{file}");
    let cli = cli(&file);
    let setting = place.refuses == Refuses::Setting;
    assert_eq!(cli.unknown_setting, setting, "{file}");
    if place.refuses == Refuses::Output {
        for (path, typed) in [(&["a"][..], "x a"), (&["a", "b"], "x a b")] {
            let refusal = command(&cli, path).outputs[0].refusal.clone();
            let refusal = refusal.map(|r| (r.class, r.message));
            assert_eq!(refusal, reaches(typed), "{file}");
        }
    }
}

#[test]
fn an_unknown_word_in_a_short_node_is_found() {
    for (places, nodes) in [
        (
            &[ROOT][..],
            &[
                "default_subcommand \"a\"",
                "min_usage_version \"7.7\"",
                "multicall #false",
            ][..],
        ),
        (
            &[ROOT, COMMAND],
            &[
                "allow_missing_positional #true",
                "arg_required_else_help #true",
                "args_conflicts_with_subcommands #true",
                "external_subcommand #false",
                "select \"--flag\"",
                "subcommand_precedence_over_arg #true",
                "subcommand_required #false",
            ],
        ),
        (&[COMMAND], &["alias \"c\"", "alias \"c\" hide=#true"]),
        (
            &[FLAG, GLOBAL, SET],
            &[
                "allow_hyphen_values #true",
                "default_missing \"v\"",
                "require_equals #true",
                "value_optional #true",
            ],
        ),
        (
            &[FLAG, SWITCH, GLOBAL, SET],
            &[
                "action \"set\"",
                "alias \"-g\"",
                "count #false",
                "default \"v\"",
                "default_if \"--other\" \"v\"",
                "deprecated_env \"V\"",
                "env \"V\"",
                "env_fallback \"V\" \"W\"",
                "exclusive #true",
                "overrides \"--other\"",
                "required #false",
                "var #true",
            ],
        ),
        (&[FLAG, SWITCH], &["global #false"]),
        (
            &[ARG],
            &[
                "default \"v\"",
                "deprecated_env \"V\"",
                "double_dash \"optional\"",
                "env \"V\"",
                "env_fallback \"V\"",
                "required #true",
                "sigil \"+\"",
                "value_names \"n\"",
                "value_terminator \";\"",
                "var #true",
                "var_max 2",
            ],
        ),
        (
            &[SETTING],
            &[
                "alias \"q\"",
                "cli \"--flag\"",
                "default 1",
                "deprecated_env \"V\"",
                "env \"V\"",
                "source \"s\" \"k\"",
            ],
        ),
    ] {
        for place in places {
            for node in nodes {
                check(place, &format!("{node} glow=#true"), "glow");
                if !node.starts_with("default ") {
                    check(place, &format!("{node} {{ glow \"g\"; }}"), "glow");
                }
            }
        }
    }
    for place in [ROOT, COMMAND] {
        check(&place, "env \"V\" help=\"h\" glow=1", "glow");
        check(&place, "env \"V\" { glow; }", "glow");
    }
    let source = "bin \"x\"\nconfig { source \"s\" help=\"h\" { glow; }; }\n";
    assert!(read(source.as_bytes()).unwrap().unknown_setting);
    let config = "bin \"x\"\nconfig glow=1 { prop \"p\"; }\n";
    assert!(read(config.as_bytes()).unwrap().unknown_setting);
}

#[test]
fn an_unknown_word_anywhere_else_is_found_too() {
    for place in [
        ROOT, COMMAND, FLAG, SWITCH, GLOBAL, SET, ARG, OUTPUT, SETTING,
    ] {
        check(&place, "glow", "glow");
        check(&place, "glow \"g\" { flag \"--h\" more=1; }", "glow");
        // Usage does not find these in the order of the file.
        check(&place, "glow; shine; glow", "glow");
    }
    let mut above = FLAG;
    above.after = " glow=1; }; }; cmd \"b\"; }";
    check(&above, "arg \"<v>\" { env \"V\"", "glow");
}

#[test]
fn an_unknown_word_where_the_kind_does_not_look_changes_nothing() {
    for (place, node) in [
        (&ROOT, "complete \"v\" run=\"c\""),
        (&ROOT, "example \"x a\""),
        (&ROOT, "exit_code 3 \"why\""),
        (&ROOT, "heading \"h\" help=\"i\""),
        (&ROOT, "about \"h\""),
        (&ROOT, "unknown_env prefix=\"X_\""),
        (&ROOT, "view \"v\" root=\"a\""),
        (&COMMAND, "example \"x a\""),
        (&COMMAND, "exit_code 3 \"why\""),
        (&FLAG, "choices \"1\" \"2\""),
        (&FLAG, "complete run=\"c\""),
        (&ARG, "choices \"1\" \"2\""),
        (&ARG, "complete run=\"c\""),
        (&ARG, "help \"h\""),
        (&OUTPUT, "schema \"{}\""),
    ] {
        for node in [
            node.to_owned(),
            format!("{node} glow=1"),
            format!("{node} {{ glow; }}"),
        ] {
            let file = format!("{}{node}{}\n", place.before, place.after);
            for name in [None, Some("a"), Some("a b")] {
                assert_eq!(refused(&file, name), None, "{file}");
            }
            let mut outputs = cli(&file).commands.into_iter().flat_map(|c| c.outputs);
            assert!(outputs.all(|o| o.refusal.is_none()), "{file}");
        }
    }
}

#[test]
fn a_word_in_an_unknown_node_reaches_what_that_node_reaches() {
    let declared = "flagset \"s\" { flag \"--s\" glow=1; }";
    let unknown = "config { prop \"p\" { flag \"--n\" glow=1 global=#true; }; }";
    for (first, second) in [(declared, unknown), (unknown, declared)] {
        let cli = cli(&format!(
            "bin \"x\"; {first}; {second}; cmd \"a\" {{ use \"s\"; cmd \"b\"; }}"
        ));
        assert!(cli.unknown_setting);
        let refused = |path: &[&str]| command(&cli, path).refusal.is_some();
        assert!(!refused(&[]) && refused(&["a"]) && !refused(&["a", "b"]));
    }
}

#[test]
fn several_values_of_a_default_are_not_unknown_words() {
    let cli = cli("bin \"x\"\narg \"<a>...\" { default { \"glow\"; include }; }\n");
    assert_eq!(command(&cli, &[]).args[0].default, ["glow", "include"]);
}

#[test]
fn a_hostile_file_ends_at_a_limit() {
    let nested = |depth: usize| "a{\n".repeat(depth) + "a" + &"\n}".repeat(depth);
    let commands = |depth: usize| "cmd \"c\" {\n".repeat(depth) + &"}\n".repeat(depth);
    let set = (0..50)
        .map(|n| format!("flag \"--a{n}\"\n"))
        .collect::<String>();
    let uses = (0..2000)
        .map(|n| format!("cmd \"c{n}\" {{ use \"f\"; }}\n"))
        .collect::<String>();
    for (name, file) in [
        // 132 bytes that keep kdl-rs 6.7.1 busy for more than a minute (kdl-rs issue 177).
        ("exponential", "a /-{\n".repeat(22)),
        ("deep nesting", nested(100_000)),
        ("deep commands", commands(400)),
        ("deep comments", "/*".repeat(100_000)),
        (
            "large expansion",
            format!("flagset \"f\" {{\n{set}}}\n{uses}"),
        ),
        ("long", " ".repeat((512 << 10) + 1)),
    ] {
        let refusal = read(file.as_bytes()).unwrap_err();
        assert_eq!(refusal.class, Class::NotSupported, "{name}");
        assert!(refusal.message.contains("too complex"), "{name}: {refusal}");
    }
    // About 2 KB of nesting overflows the stack of a native build (kdl-rs issue 203).
    let (class, _) = refused(&nested(400), None).unwrap();
    assert_eq!(class, Class::Unusable);
    // Nothing stays from one file to the next.
    cli(include_str!("files/ob.usage.kdl"));
}

#[test]
fn a_file_as_large_as_the_largest_known_is_read() {
    let mut file = String::from("bin \"x\"\n");
    for n in 0..8 {
        file +=
            &format!("flag \"--global-{n} <value>\" global=#true help=\"Reaches every command\"\n");
    }
    for n in 0..500 {
        file += &format!("cmd \"command-{n}\" help=\"One of many commands\" {{\n");
        for f in 0..8 {
            file += &format!(
                "  flag \"--flag-{f} <value>\" help=\"One of the flags of this command\"\n"
            );
        }
        file += "}\n";
    }
    assert!(file.len() > 256_287, "{}", file.len());
    let cli = cli(&file);
    assert_eq!(cli.commands.len(), 501);
    assert_eq!(cli.commands[500].flags.len(), 16);
}
