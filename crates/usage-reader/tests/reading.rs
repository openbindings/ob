//! What the reader takes from a Usage file, and that a hostile one ends as an error.
use serde_json::{Value, json};
use std::path::PathBuf;
use usage_plan::{Allowance, Class, Cli, Command, DoubleDash, Flag, Framing, read};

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
    let names: Vec<_> = name.into_iter().flat_map(|name| name.split(' ')).collect();
    let refusal = cli.and_then(|cli| cli.command(&names).cloned()).err()?;
    Some((refusal.class, refusal.message))
}

/// Own only the directory this test creates, including during unwinding.
struct TestFiles(PathBuf);

impl TestFiles {
    fn new() -> Self {
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("usage-reading-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        Self(dir)
    }

    /// A file on disk, as a path that a KDL string can hold.
    fn on_disk(&self, name: &str, content: &str) -> (PathBuf, String) {
        let path = self.0.join(name);
        std::fs::write(&path, content).unwrap();
        let text = path.to_str().unwrap().replace('\\', "\\\\");
        (path, text)
    }
}

impl Drop for TestFiles {
    fn drop(&mut self) {
        let result = std::fs::remove_dir_all(&self.0);
        if !std::thread::panicking() {
            result.unwrap();
        }
    }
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
fn optional_values_are_distinct_from_requiring_equals() {
    let cli = cli(r#"bin "t"
flag "--bump [level]" value_optional=#true
flag "--when <value>" default_missing="always"
flag "--color <value>" require_equals=#true
flag "--label [text]""#);
    let cmd = command(&cli, &[]);
    for name in ["bump", "when", "color", "label"] {
        let declaration = flag(cmd, name);
        assert_eq!(declaration.optional_value, matches!(name, "bump" | "when"));
        assert_eq!(declaration.require_equals, name == "color");
    }
}

/// Usage's parser keeps both words in one place.
#[test]
fn only_allow_hyphen_values_lets_the_value_of_a_flag_start_with_a_hyphen() {
    for (flag, expected) in [
        (
            r#"{ arg "<v>" double_dash="automatic"; }"#,
            DoubleDash::Optional,
        ),
        (
            r#"{ arg "<v>" { double_dash "automatic"; }; }"#,
            DoubleDash::Optional,
        ),
        (r#"{ arg "<v>"; }"#, DoubleDash::Optional),
        (
            r#"allow_hyphen_values=#true { arg "<v>"; }"#,
            DoubleDash::Automatic,
        ),
        (
            r#"allow_hyphen_values=#true { arg "<v>" double_dash="automatic"; }"#,
            DoubleDash::Automatic,
        ),
    ] {
        let cli = cli(&format!(
            "bin \"x\"\nflag \"--f\" {flag}\narg \"<a>\" double_dash=\"automatic\"\n"
        ));
        let root = command(&cli, &[]);
        assert_eq!(flag_value(root).double_dash, expected, "{flag}");
        assert_eq!(root.args[0].double_dash, DoubleDash::Automatic);
    }
}

fn flag_value(command: &Command) -> &usage_plan::Arg {
    command.flags[0].arg.as_ref().unwrap()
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
cmd "run" subcommand_precedence_over_arg=#true restart_token=":::" external_subcommand=#true \
    allow_missing_positional=#true args_conflicts_with_subcommands=#true {
  alias "go"
  alias "r" hide=#true
  flag "--raw <r>" allow_hyphen_values=#true
  arg "[toolchain]" sigil="+"
  arg "[rest]..." value_terminator=";"
  cmd "again" dont_delimit_trailing_values=#true { cmd "deep"; }
}
"#);
    assert!(!cli.multicall);
    let root = command(&cli, &[]);
    assert_eq!(flag(root, "check").config, ["check"]);
    assert_eq!(flag(root, "j").config, ["jobs"]);
    assert!(flag(root, "only").exclusive && !flag(root, "j").exclusive);
    assert_eq!(root.args[0].name, "from");
    assert!(!root.subcommand_precedence_over_arg && !root.external_subcommand);
    let run = command(&cli, &["run"]);
    assert_eq!(run.aliases, ["go", "r"]);
    assert!(run.subcommand_precedence_over_arg && run.external_subcommand);
    assert_eq!(run.restart_token.as_deref(), Some(":::"));
    assert!(!run.dont_delimit_trailing_values);
    for below in [&["run", "again"][..], &["run", "again", "deep"]] {
        assert!(command(&cli, below).dont_delimit_trailing_values);
    }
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
cmd "other" { cmd "below"; }
"#);
    let above = command(&cli, &["above"]);
    assert_eq!(names(above), ["two", "one", "three"]);
    assert_eq!(above.declared_flags, 2);
    assert!(flag(above, "one").short.is_empty() && !flag(above, "one").global);
    // It replaces it for the commands below too, though it is not global itself.
    let below = command(&cli, &["above", "below"]);
    assert_eq!(names(below), ["three"]);
    assert_eq!(below.declared_flags, 0);
    let below = command(&cli, &["other", "below"]);
    assert_eq!(names(below), ["one", "two", "three"]);
}

#[test]
fn two_flags_with_one_name_are_both_there() {
    let cli = cli("bin \"x\"\nflag \"n: --one\"\nflag \"--one -o\"\nflag \"n: --two\"\n");
    let root = command(&cli, &[]);
    assert_eq!(names(root), ["one", "one", "two"]);
    assert_eq!(root.flags[1].short, ['o']);
    let labels: Vec<_> = root.flags.iter().map(|flag| &*flag.label).collect();
    assert_eq!(labels, ["n", "one", "n"]);
}

#[test]
fn a_condition_waives_nothing_that_is_required() {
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
    assert_eq!(required, [true, true, false]);
    let required: Vec<_> = root.args.iter().map(|a| a.required).collect();
    assert_eq!(required, [true, false, true]);
}

#[test]
fn nothing_that_a_file_names_is_run_or_opened() {
    let files = TestFiles::new();
    let (ran, path) = files.on_disk("ran", "");
    std::fs::remove_file(&ran).unwrap();
    let (_, other) = files.on_disk("other.kdl", "cmd \"from-another-file\"\n");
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
            assert_eq!(class, Class::UnsupportedFeature);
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
    assert_eq!(refusal.class, Class::Invalid);
    let (class, message) = refused("bin \"x\"\ncmd \"y\" {\n", None).unwrap();
    assert_eq!(class, Class::Invalid);
    let start = "document is not a Usage file: line 2: ";
    assert!(message.starts_with(start), "{message}");
    for (file, reason) in [
        ("bin \"x\"\nflag \"y\"\n", "Invalid flag `y`: "),
        ("bin \"x\"\nuse \"missing\"\n", "line 2: unknown flagset"),
        // An unknown word of several lines goes, and the lines below it keep their numbers.
        (
            "bin \"x\"\ncmd \"a\" glow=\"\"\"\n  g\n  \"\"\" {\n}\nuse \"missing\"\n",
            "line 6: unknown flagset",
        ),
        ("bin \"x\"\nuse \"none\"\n", "line 2: unknown flagset"),
        (
            "bin \"x\"\nflagset \"a\" { use \"b\"; }\nflagset \"b\" { use \"a\"; }\n",
            "line 3: flagset cycle",
        ),
        (
            "bin \"x\"\nflagset \"a\" { flag \"--b\"; }\nflagset \"a\" { flag \"--c\"; }\n",
            "line 3: a flagset may be declared only once",
        ),
    ] {
        let (class, message) = refused(file, None).unwrap();
        let set = message.contains("flagset");
        let expected = if set {
            Class::Unresolved
        } else {
            Class::ReaderLimit
        };
        assert_eq!(class, expected, "{message}");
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
        let message = format!("this file needs Usage {least}, and this reader supports 7.7.0");
        let expected = Some((Class::Invalid, message));
        assert_eq!(refused(&file(least), None), expected);
    }
    for least in ["new", "", "7.", "+7", "7.7.0-beta.1"] {
        let (class, message) = refused(&file(least), None).unwrap();
        assert_eq!(class, Class::Invalid);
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

/// Check that `node`, which has the word `word` that Usage does not have, refuses what it can
/// reach and nothing else.
fn check(place: &Place, node: &str, word: &str) {
    let says = format!("Usage 7.7 has no {word}");
    check_says(place, node, Class::Unresolved, &says);
}

fn check_says(place: &Place, node: &str, class: Class, says: &str) {
    let file = format!("{}{node}{}\n", place.before, place.after);
    let reaches = |command: &str| {
        Some((
            class,
            format!("{says}, and it could change what {command} means"),
        ))
    };
    let (program, a, b) = match place.refuses {
        Refuses::File => {
            let what = format!("{says}, and it could change any command in this file");
            let refusal = Some((class, what));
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
        ("long", " ".repeat((1280 << 10) + 1)),
    ] {
        let refusal = read(file.as_bytes()).unwrap_err();
        assert_eq!(refusal.class, Class::ReaderLimit, "{name}");
        assert!(refusal.message.contains("too complex"), "{name}: {refusal}");
    }
    // About 2 KB of nesting overflows the stack of a native build (kdl-rs issue 203).
    let (class, _) = refused(&nested(400), None).unwrap();
    assert_eq!(class, Class::Unresolved);
    // Nothing stays from one file to the next.
    cli(include_str!("files/ob.usage.kdl"));
}

#[test]
fn files_as_large_as_the_largest_known_are_read() {
    // As long as the published files of mise and of seleniumbase-rs, with as many commands, and
    // with flags enough to need at least the work of the first and the memory of the second.
    // The numbers are bytes, commands, flags that all commands share, and flags of each.
    // One document may hold them both.
    let mut allowance = Allowance::default();
    for (bytes, commands, global, own) in [(639_945, 365, 8, 12), (172_994, 160, 145, 1)] {
        let mut file = String::from("bin \"x\"\n");
        for n in 0..global {
            file += &format!("flag \"--global-{n} <value>\" global=#true help=\"For all\"\n");
        }
        let each = (bytes - file.len()) / (commands - 1);
        for n in 1..commands {
            let mut command = format!("cmd \"command-{n}\" {{\n");
            for f in 0..own {
                command += &format!("  flag \"--flag-{f} <value>\" help=\"One of its flags\"\n");
            }
            let room = each.saturating_sub(command.len() + "  long_help \"\"\n}\n".len());
            file += &format!("{command}  long_help \"{}\"\n}}\n", "x".repeat(room + 1));
        }
        assert!(file.len() >= bytes, "{} of {bytes}", file.len());
        let cli = allowance.read(file.as_bytes()).unwrap().unwrap();
        assert_eq!(cli.commands.len(), commands);
        assert_eq!(cli.commands[commands - 1].flags.len(), global + own);
    }
}

const EVERY_FACT: &str = r#"
bin "x"
config { prop "level" { cli "--level"; }; }
cmd "all" allow_missing_positional=#true external_subcommand=#true restart_token=":::" \
    args_conflicts_with_subcommands=#true subcommand_precedence_over_arg=#true \
    dont_delimit_trailing_values=#true {
  alias "every"
  flag "-l --level <n>" global=#true required=#true var=#true require_equals=#true \
      exclusive=#true env="LEVEL" overrides="--color" {
    default_if "--color" "9"
    arg "<n>..." var=#false delimiter="," double_dash="automatic" env="N"
  }
  flag "--color" negate="--no-color" bool_value=#true default=#true
  flag "--manual" action="help_long"
  flag "-v" count=#true
  flag "--mode" required=#true {
    required_if_eq_all "--level" "1" "--color" "true"
    arg "<m>" default="z"
  }
  arg "<file>..." required=#true var_max=7 delimiter="," value_terminator=";" env="FILE" {
    env_fallback "FILE_2" "FILE_3"
  }
  arg "[last]" sigil="+" required=#true { required_if_eq_all "--level" "1" "--color" "true"; }
  select "--level"
  output "text" default=#true
  output "json" framing="json" select="--color"
  exit_code 3 "nothing found"
}
"#;

#[test]
fn every_fact_of_a_command_is_there() {
    let with = |facts: &Value, others: Value| {
        let mut facts = facts.clone();
        for (name, fact) in others.as_object().unwrap() {
            assert!(facts.get(name).is_some(), "{name}");
            facts[name] = fact.clone();
        }
        facts
    };
    let arg = json!({
        "name": "", "refusal": null, "required": false, "var": false, "var_max": null,
        "delimiter": null, "value_terminator": null, "sigil": null, "double_dash": "Optional",
        "default": [], "env": [],
    });
    let flag = json!({
        "name": "", "label": "", "long": [], "short": [], "negate": null, "refusal": null, "unclear": null,
        "global": false, "required": false, "var": false, "count": false, "arg": null, "require_equals": false,
        "optional_value": false, "bool_value": false, "default": [], "default_if": false, "env": [], "config": [],
        "overrides": [], "exclusive": false, "action": false,
    });
    let sigil = "args.last is marked by a prefix: sigil is not supported";
    let expected = json!({
        "path": ["all"],
        "aliases": ["every"],
        "declared_flags": 5,
        "refusal": null,
        "mount": false,
        "flags": [
            with(&flag, json!({
                "name": "level", "label": "level", "long": ["level"], "short": ["l"], "global": true,
                "required": true, "var": true, "require_equals": true, "default_if": true,
                "env": ["LEVEL"], "config": ["level"], "overrides": ["--color"],
                "exclusive": true,
                "arg": with(&arg, json!({
                    "name": "n", "required": true, "delimiter": ",", "env": ["N"],
                })),
            })),
            with(&flag, json!({
                "name": "color", "label": "color", "long": ["color"], "negate": "--no-color", "bool_value": true,
                "default": ["true"],
            })),
            with(&flag, json!({
                "name": "manual", "label": "manual", "long": ["manual"], "action": true,
            })),
            with(&flag, json!({ "name": "v", "label": "v", "short": ["v"], "count": true })),
            with(&flag, json!({
                "name": "mode", "label": "mode", "long": ["mode"], "required": true,
                "arg": with(&arg, json!({ "name": "m", "default": ["z"] })),
            })),
        ],
        "args": [
            with(&arg, json!({
                "name": "file", "required": true, "var": true, "var_max": 7, "delimiter": ",",
                "value_terminator": ";", "env": ["FILE", "FILE_2", "FILE_3"],
            })),
            with(&arg, json!({
                "name": "last", "sigil": "+", "required": true,
                "refusal": { "class": "UnsupportedFeature", "message": sigil },
            })),
        ],
        "outputs": [
            { "name": "text", "refusal": null, "framing": "Text", "default": true, "select": null },
            { "name": "json", "refusal": null, "framing": "Json", "default": false, "select": "--color" },
        ],
        "select": "--level",
        "exit_codes": [{ "code": 3, "help": "nothing found" }],
        "allow_missing_positional": true,
        "args_conflicts_with_subcommands": true,
        "external_subcommand": true,
        "restart_token": ":::",
        "subcommand_precedence_over_arg": true,
        "dont_delimit_trailing_values": true,
    });
    let given = serde_json::to_value(command(&cli(EVERY_FACT), &["all"])).unwrap();
    for (name, fact) in expected.as_object().unwrap() {
        assert_eq!(&given[name], fact, "{name}");
    }
    assert_eq!(given, expected);
}

/// Two nodes of which Usage keeps the last. The rules and Usage's pages do not say what they
/// mean together.
#[test]
fn a_part_that_is_there_twice_refuses_what_it_can_reach() {
    for (place, node, word) in [
        (&ROOT, "bin \"y\"", "bin"),
        (&ROOT, "multicall #true; multicall #false", "multicall"),
        (&ROOT, "select \"--flag\"; select \"--flag\"", "select"),
        (
            &ROOT,
            "subcommand_required #true; subcommand_required #false",
            "subcommand_required",
        ),
        (
            &ROOT,
            "output \"o\"; output \"o\" framing=\"json\"",
            "the output o",
        ),
        (
            &COMMAND,
            "output \"o\"; output \"o\" hide=#true",
            "the output o",
        ),
        (&COMMAND, "select \"--flag\"; select \"--set\"", "select"),
        (
            &FLAG,
            "overrides \"--other\"; overrides \"--gone\"",
            "overrides",
        ),
        (&FLAG, "arg \"<v>\"; arg \"<w>\"", "arg"),
        (&SWITCH, "default #true; default #false", "default"),
        (&SWITCH, "env \"A\"; env \"B\"", "env"),
        (
            &GLOBAL,
            "require_equals #true; require_equals #false",
            "require_equals",
        ),
        (
            &SET,
            "value_optional #true; value_optional #false",
            "value_optional",
        ),
        (
            &ARG,
            "double_dash \"preserve\"; double_dash \"optional\"",
            "double_dash",
        ),
        (&ARG, "var_max 2; var_max 3", "var_max"),
    ] {
        let says = format!("the file gives {word} more than once in one place");
        check_says(place, node, Class::Unresolved, &says);
    }
    // As a property and as a node.
    let file =
        "bin \"x\"; cmd \"a\" { flag \"--f\" default=#true { default #false; }; cmd \"b\"; }";
    let (class, message) = refused(file, Some("a")).unwrap();
    assert_eq!(class, Class::Unresolved);
    assert!(message.contains("default more than once"), "{message}");
    // A command below can give the flag of `a`.
    let cli = cli(file);
    let flag = &command(&cli, &["a"]).flags[0];
    let says = "the file gives default more than once in one place";
    assert_eq!(flag.unclear.as_deref(), Some(says));
}

/// Usage's parser reads more forms of a flag and an argument than its pages have.
#[test]
fn only_forms_that_usages_pages_or_its_own_tools_write_are_read() {
    let usual = [
        r#"flag "-u --user <user>""#,
        r#"flag "--all --every""#,
        r#"flag "--include... <pattern>""#,
        r#"flag "--include… <pattern>""#,
        r#"flag "--include <pattern>...""#,
        r#"flag "--range <start> <end>""#,
        r#"flag "--at" { arg "[time]"; }"#,
        r#"flag "id: --user <user>""#,
        r#"arg "<file>""#,
        r#"arg "[file]...""#,
        r#"arg "[file]…""#,
        r#"arg "<my file>""#,
        r#"arg "[-- file]""#,
        r#"arg "<-- file>...""#,
        r#"arg "<from> <to>""#,
        r#"arg "-- <from> <to>""#,
        r#"arg "-- [from] [to]""#,
        r#"arg "[+tool]..." sigil="+""#,
        r#"arg "<+tool>" sigil="+""#,
        r#"arg "[file...]" required=#false"#,
        r#"arg "<file…>""#,
        r#"flag "--file" { arg "<file...>"; }"#,
        r#"arg "<file...>…""#,
        r#"arg "<from...> <to>""#,
        r#"arg "[<id>]""#,
        r#"arg "[<id>...]""#,
        r#"arg "[<a>|<b>]""#,
        r#"arg "[-- [id]]""#,
        r#"arg "[file]" { default { arg "a"; flag "--b=<c>"; }; }"#,
    ];
    for node in usual {
        assert_eq!(
            refused(&format!("bin \"x\"\n{node}\n"), None),
            None,
            "{node}"
        );
    }
    for (node, says) in [
        (
            r#"flag "--as=<n>""#,
            "--as=<n> (write --as <n> with require_equals=#true)",
        ),
        (r#"flag "--as[=n]""#, "--as[=n]"),
        (r#"flag "--as, --is""#, "--as, --is"),
        (r#"flag "--as" { arg "n"; }"#, "n (write <n> or [n])"),
        (r#"arg "<my file> <to>""#, "<my file> <to>"),
        (r#"arg "[my file] [to]…""#, "[my file] [to]…"),
        (r#"arg "<my file>  <to>""#, "<my file>  <to>"),
        (r#"arg "n""#, "n (write <n> or [n])"),
        (r#"arg "n...""#, "n... (write <n>... or [n]...)"),
        (r#"arg "-- <n>""#, "-- <n>"),
        (r#"arg "<n]""#, "<n]"),
        (r#"arg "<n> <m>...""#, "<n> <m>..."),
    ] {
        let (class, message) = refused(&format!("bin \"x\"\n{node}\n"), None).unwrap();
        assert_eq!(class, Class::Unresolved, "{node}");
        let expected = format!("Usage 7.7 has no form {says}, and it could change what x means");
        assert_eq!(message, expected);
    }
    // They reach what an unknown word in that place reaches.
    let file = "bin \"x\"; cmd \"a\" { flag \"--n=<n>\"; cmd \"b\"; }";
    assert!(refused(file, Some("a")).is_some());
    assert_eq!(refused(file, Some("a b")), None);
    let cli = cli(file);
    assert!(flag(command(&cli, &["a"]), "n").unclear.is_some());
}

/// Its name would be a label that Usage's pages do not know, and `true` would switch it off.
#[test]
fn a_flag_with_nothing_but_negate_cannot_be_given() {
    let cli = cli("bin \"x\"\nflag \"color:\" negate=\"--no-color\"\n");
    let refusal = command(&cli, &[]).flags[0].refusal.clone().unwrap();
    assert_eq!(refusal.class, Class::UnsupportedFeature);
}

#[test]
fn a_part_that_may_be_there_twice_is_read() {
    // By KDL's own rule the last of two equal properties counts.
    let cli = cli(r#"
bin "x"
cmd "a" help="one" help="two" {
  help "three"
  env "V"; env "W"
  use "s"; use "t"
  alias "b"; alias "c"
  flag "--f <v>" env="ONE" env="TWO" { alias "-f"; alias "-g"; default_if "--s" "1"; default_if "--t" "2"; }
  arg "<v>" { note "one"; note "two"; }
}
flagset "s" { flag "--s"; }
flagset "t" { flag "--t"; }
"#);
    let a = cli.command(&["a"]).unwrap();
    assert_eq!(a.aliases, ["b", "c"]);
    let f = flag(a, "f");
    assert_eq!(
        (&f.short[..], &f.env[..]),
        (&['f', 'g'][..], &["TWO".to_string()][..])
    );
}

#[test]
fn a_setting_counts_in_every_config() {
    let one = "config { prop \"p\" { cli \"--f\"; }; }";
    for file in [
        format!("bin \"x\"; {one}; config {{ prop \"q\"; }}; flag \"--f\""),
        "bin \"x\"; config { prop \"p\" { cli \"--f\"; }; prop \"p\"; }; flag \"--f\"".into(),
    ] {
        let cli = cli(&file);
        assert_eq!(command(&cli, &[]).flags[0].config, ["p"], "{file}");
    }
}

#[test]
fn a_number_that_does_not_fit_is_refused() {
    for most in ["4294967298", "-1", "18446744073709551618"] {
        let says = format!("this reader cannot hold var_max {most}");
        check_says(&ARG, &format!("var_max {most}"), Class::ReaderLimit, &says);
        let file = format!("bin \"x\"; arg \"<a>...\" var_max={most}");
        let (class, message) = refused(&file, None).unwrap();
        assert_eq!(class, Class::ReaderLimit);
        assert!(message.starts_with(&says), "{message}");
    }
    let cli = cli("bin \"x\"; arg \"<a>...\" var_max=4294967295");
    assert_eq!(command(&cli, &[]).args[0].var_max, Some(4294967295));
}

#[test]
fn words_where_usage_does_not_allow_them_are_found() {
    let set = "bin \"x\"; flagset \"s\" { arg \"<a>\"; }; cmd \"a\" { use \"s\"; }; cmd \"b\"";
    for command in ["a", "b"] {
        let (class, message) = refused(set, Some(command)).unwrap();
        assert_eq!(class, Class::Unresolved);
        let says = "a flagset holds flags, not arguments";
        assert!(message.contains(says), "{message}");
    }
    check(&SETTING, "prop \"q\"", "prop");
}

#[test]
fn a_long_name_is_looked_up_and_shown_in_little_time_and_space() {
    let mut file = String::from("bin \"x\"\n");
    for n in 0..1000 {
        file += &format!("cmd \"c{n}\" {{ cmd \"d\"; }}\n");
    }
    let cli = cli(&file);
    // With a search of all commands for each of its beginnings, this one takes hours.
    let name = format!("c999{}", " \u{e9}".repeat(1_000_000));
    let names: Vec<_> = name.split(' ').collect();
    let refusal = cli.command(&names).unwrap_err();
    assert!(refusal.message.starts_with("x has no command c999 \u{e9} "));
    assert!(refusal.message.len() < 300, "{}", refusal.message.len());
    let refusal = cli.command(&["c1", "e"]).unwrap_err();
    assert_eq!(refusal.message, "x has no command c1 e");
}

#[test]
fn a_bad_value_reaches_only_the_declarations_it_can_change() {
    for body in [
        r#"flag "--n" action="restart""#,
        r#"flag "--n" { count "yes"; }"#,
        r#"flag "--n" count=#true count="no""#,
        r#"arg "[p]" { double_dash "last"; }"#,
    ] {
        let file = format!(r#"bin "x"; cmd "bad" {{ {body}; cmd "below"; }}; cmd "ok""#);
        let (class, why) = refused(&file, Some("bad")).unwrap();
        assert_eq!(class, Class::Unresolved);
        assert!(why.contains("does not allow this value"), "{why}");
        assert_eq!(refused(&file, Some("bad below")), None);
        assert_eq!(refused(&file, Some("ok")), None);
    }
    let file =
        r#"bin "x"; cmd "bad" { flag "--n" global=#true count="yes"; cmd "below"; }; cmd "ok""#;
    assert_eq!(
        refused(file, Some("bad below")).unwrap().0,
        Class::Unresolved
    );
    assert_eq!(refused(file, Some("ok")), None);
    let file = r#"bin "x"; output "bad" framing="xml"; output "good" framing="json""#;
    let cli = cli(file);
    let outputs = &command(&cli, &[]).outputs;
    assert_eq!(
        outputs[0].refusal.as_ref().unwrap().class,
        Class::Unresolved
    );
    assert!(outputs[1].refusal.is_none());
}

#[test]
fn unused_effects_and_superseded_properties_leave_the_command_usable() {
    let file = r#"bin "x"; cmd "ok" effect="huge" {
        flag "--n" count="invalid" count=#true effect="huge"
        arg "[p]" { effect "huge"; }
    }"#;
    assert_eq!(refused(file, Some("ok")), None);
    assert!(flag(command(&cli(file), &["ok"]), "n").count);
}

#[test]
fn usage_still_refuses_a_repeated_overrides_property() {
    let file = r#"bin "t"; flag "--x" overrides="--a" overrides="--b"; flag "--a"; flag "--b""#;
    let (_, why) = refused(file, None).expect("Usage rejects both overrides together");
    assert!(why.contains("overrides"), "{why}");
}

#[test]
fn a_bad_output_selector_does_not_erase_a_siblings_valid_one() {
    let doc = cli(r#"bin "d"
cmd "bad" { flag "--json"; output "json"; select "--json"; }
cmd "ok" { flag "--as <format>"; output "json" framing="json"; select "--as"; }
"#);
    let good = command(&doc, &["ok"]);
    assert_eq!(good.select.as_deref(), Some("--as"));
    assert!(flag(good, "as").arg.is_some());
    let bad = command(&doc, &["bad"]);
    assert_eq!(bad.select.as_deref(), Some("--json"));
    assert!(flag(bad, "json").arg.is_none());
}

#[test]
fn defaults_belong_to_their_declarations_after_inheritance() {
    let doc = cli(r#"bin "d"
output "a" default=#true
output "b" default=#true
cmd "x" { output "b" default=#false; }
cmd "y" { output "a" default=#false; }
"#);
    let marked = |name: &str| {
        command(&doc, &[name])
            .outputs
            .iter()
            .filter(|o| o.default)
            .map(|o| o.name.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(marked("x"), ["a"]);
    assert_eq!(marked("y"), ["b"]);
}

#[test]
fn inherited_selectors_keep_their_place_without_losing_the_selection() {
    for default in ["", "default=#true"] {
        let file = format!(
            r#"bin "d"
flag "--verbose" global=#true
flag "--as <f>" global=#true
select "--as"
cmd "x" {{ output "a" default=#true; output "b" {default}; }}
"#
        );
        let doc = cli(&file);
        let x = command(&doc, &["x"]);
        assert_eq!(names(x), ["verbose", "as"]);
        assert_eq!(x.declared_flags, 0);
        assert_eq!(x.select.as_deref(), Some("--as"));
    }
}

#[test]
fn two_defaults_are_retained_for_the_format_choice() {
    // The binding can name a format. Ambiguity without a choice is
    // exercised separately by the format-two-defaults case.
    let doc = cli("bin \"x\"\noutput \"a\" default=#true\noutput \"b\" default=#true\n");
    let selected = command(&doc, &[])
        .outputs
        .iter()
        .filter(|o| o.default)
        .map(|o| o.name.as_str())
        .collect::<Vec<_>>();
    assert_eq!(selected, ["a", "b"]);
}

#[test]
fn the_source_of_the_selector_survives_empty_children_and_local_flags() {
    for suffix in [" {}", " { /* comment */ }"] {
        for local in [false, true] {
            let flag = if local { r#"flag "--as <f>";"# } else { "" };
            let file = format!(
                r#"bin "d"
flag "--verbose" global=#true
flag "--as <f>" global=#true
select "--as"{suffix}
cmd "x" {{ {flag} output "a" default=#true; output "b"; }}
"#
            );
            let doc = cli(&file);
            let x = command(&doc, &["x"]);
            assert_eq!(x.declared_flags, usize::from(local));
            assert_eq!(
                names(x),
                if local {
                    ["as", "verbose"]
                } else {
                    ["verbose", "as"]
                }
            );
        }
    }
}

#[test]
fn selector_origins_do_not_make_an_unrelated_duplicate_global() {
    for bad in [
        r#"cmd "bad"; cmd "bad""#,
        r#"cmd "bad" { output "q"; output "q"; }"#,
    ] {
        for again in [false, true] {
            let near = if again {
                r#"flag "--as <f>" global=#true;"#
            } else {
                ""
            };
            let file = format!(
                r#"bin "d"
flag "--verbose" global=#true
flag "--as <f>" global=#true
select "--as"
cmd "x" {{ {near} output "a" default=#true; output "b"; }}
{bad}
"#
            );
            let doc = cli(&file);
            let x = command(&doc, &["x"]);
            assert_eq!(x.declared_flags, usize::from(again));
            assert_eq!(
                names(x),
                if again {
                    ["as", "verbose"]
                } else {
                    ["verbose", "as"]
                }
            );
        }
    }
}
