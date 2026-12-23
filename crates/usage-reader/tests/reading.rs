//! What the reader takes from a Usage file, and that a hostile one ends as an error.
use ob_usage_reader::{Cli, Command, DoubleDash, Error, Flag, Framing, read};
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

fn invalid(file: &[u8]) -> (Option<usize>, String) {
    match read(file) {
        Err(Error::Invalid { line, message }) => (line, message),
        other => panic!("{other:?}"),
    }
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
    assert_eq!(cli.bin.as_deref(), Some("ob"));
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
cmd "a" subcommand_required=#true {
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
    assert_eq!(flag(b, "beta").overrides, ["--zeta"]);
    assert_eq!(flag(b, "alpha").env, ["ALPHA"]);
    assert_eq!(flag(b, "alpha").default, ["1"]);
    assert_eq!(b.exit_codes[1].help, "a failed");
    assert_eq!(b.outputs.len(), 2);
    assert!(command(&cli, &["a"]).subcommand_required);
    let paths: Vec<_> = cli.commands.iter().map(|c| c.path.join(" ")).collect();
    assert_eq!(paths, ["", "a", "a b"]);
}

#[test]
fn of_two_declarations_of_a_command_the_later_one_counts() {
    let cli = cli("bin \"x\"\ncmd \"c\" { flag \"--one\"; }\ncmd \"c\" { flag \"--two\"; }\n");
    assert_eq!(cli.commands.len(), 2);
    let c = command(&cli, &["c"]);
    assert_eq!((names(c), c.repeated), (vec!["two"], true));
    assert!(!command(&cli, &[]).repeated);
}

#[test]
fn what_decides_where_a_word_lands_is_there() {
    let cli = cli(r#"
bin "x"
multicall #true
flag "--check" negate="--no-check"
flag "-j <n>"
flag "--only" exclusive=#true
config {
  prop "check" type="bool" { cli "--no-check"; }
  prop "jobs" type="int" { cli "--jobs" "-j"; }
}
arg "<from> <to>"
cmd "run" subcommand_precedence_over_arg=#true arg_required_else_help=#true {
  alias "go"
  alias "r" hide=#true
  flag "--raw <r>" allow_hyphen_values=#true
  arg "[toolchain]" sigil="+"
  arg "[rest]..." value_terminator=";"
  cmd "again"
}
"#);
    assert!(cli.multicall);
    let root = command(&cli, &[]);
    assert_eq!(flag(root, "check").config, ["check"]);
    assert_eq!(flag(root, "j").config, ["jobs"]);
    assert!(flag(root, "only").exclusive && !flag(root, "j").exclusive);
    assert_eq!(root.args[0].name, "from");
    assert!(!root.subcommand_precedence_over_arg && !root.arg_required_else_help);
    let run = command(&cli, &["run"]);
    assert_eq!(run.aliases, ["go", "r"]);
    assert!(run.subcommand_precedence_over_arg && run.arg_required_else_help);
    let raw = flag(run, "raw").arg.as_ref().unwrap();
    assert_eq!(raw.double_dash, DoubleDash::Automatic);
    assert_eq!(run.args[0].sigil.as_deref(), Some("+"));
    assert_eq!(run.args[1].value_terminator.as_deref(), Some(";"));
}

#[test]
fn inherited_flags_keep_the_order_of_the_command_that_declares_them() {
    let cli = cli(r#"
bin "x"
flag "--one" global=#true
flag "--two" global=#true
cmd "above" {
  flag "--two"
  cmd "below"
}
"#);
    assert_eq!(names(command(&cli, &["above", "below"])), ["one", "two"]);
}

#[test]
fn two_flags_with_one_name_are_both_there() {
    let cli = cli("bin \"x\"\nflag \"n: --one\"\nflag \"--other\"\nflag \"n: --two\"\n");
    let root = command(&cli, &[]);
    assert_eq!(names(root), ["n", "other", "n"]);
    assert_eq!(root.flags[2].long, ["two"]);
}

#[test]
fn constructs_that_change_a_word_are_named() {
    let (ran, path) = on_disk("ran", "");
    std::fs::remove_file(&ran).unwrap();
    let cli = cli(&format!(
        r#"
bin "x"
default_subcommand "m"
flag "--level <n>" {{
  default_if "--fast" "9"
}}
flag "--fast"
flag "--manual" action="help"
cmd "m" {{ mount run="touch {path}"; }}
cmd "r" restart_token=":::" {{
  arg "<task>" {{ choices run="touch {path}"; }}
}}
cmd "e" external_subcommand=#true
"#
    ));
    let root = command(&cli, &[]);
    assert_eq!(root.undescribed, ["default_subcommand"]);
    assert_eq!(flag(root, "level").undescribed, ["default_if"]);
    assert_eq!(flag(root, "manual").undescribed, ["action"]);
    assert_eq!(command(&cli, &["m"]).undescribed, ["mount"]);
    assert_eq!(command(&cli, &["r"]).undescribed, ["restart_token"]);
    assert_eq!(command(&cli, &["e"]).undescribed, ["external_subcommand"]);
    assert!(!ran.exists(), "a command that the file names was run");
}

#[test]
fn an_unreadable_file_says_what_is_wrong_and_where() {
    let (line, message) = invalid(b"bin \"x\"\n\nnonsense \"y\"\n");
    assert_eq!(line, Some(3));
    assert!(message.contains("nonsense"), "{message}");
    assert_eq!(invalid(b"bin \"x\"\ncmd \"y\" {\n").0, Some(2));
    assert_eq!(invalid(b"bin \"x\"\n\xff\n").0, Some(2));
    assert_eq!(cli("").bin, None);
}

#[test]
fn a_file_for_a_later_usage_is_refused() {
    let file = |least: &str| format!("bin \"x\"\nmin_usage_version \"{least}\"\n");
    for least in ["7.7.0", "7.7", "7", "4.0", "7.7.0-beta.1"] {
        cli(&file(least));
    }
    for least in ["7.7.1", "7.8", "8", "8.0", "8.0.0-beta.1", "new", ""] {
        let refused = read(file(least).as_bytes());
        assert_eq!(refused, Err(Error::Version(least.into())));
    }
}

#[test]
fn no_other_file_is_opened() {
    let (_, include) = on_disk("include.kdl", "cmd \"from-another-file\"\n");
    let (_, schema) = on_disk("schema.json", "{}");
    let (_, itself) = on_disk("itself.kdl", "");
    let content = format!("bin \"x\"\ninclude file=\"{itself}\"\n");
    on_disk("itself.kdl", &content);
    let output = |file: &str| format!("bin \"x\"\noutput \"j\" {{ schema file=\"{file}\"; }}\n");
    for file in [
        content,
        format!("bin \"x\"\ninclude file=\"{include}\"\n"),
        "bin \"x\"\ninclude file=\"./include.kdl\"\n".into(),
        "bin \"x\"\ninclude file=\"../../include.kdl\"\n".into(),
        output(&schema),
        output("schema.json"),
    ] {
        let refused = read(file.as_bytes());
        assert!(
            matches!(refused, Err(Error::OtherFile(_))),
            "{refused:?}\n{file}"
        );
    }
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
        assert_eq!(read(file.as_bytes()), Err(Error::Limit), "{name}");
    }
    // About 2 KB of nesting overflows the stack of a native build (kdl-rs issue 203).
    let (_, message) = invalid(nested(400).as_bytes());
    assert!(message.contains('a'), "{message}");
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
