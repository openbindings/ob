use super::*;
use crate::{command_id::CommandId, syntax};
use serde_json::Value;

fn parsed(args: &[&str]) -> (CommandId, clap::ArgMatches, Command) {
    let mut command = root();
    let mut matches = command
        .try_get_matches_from_mut(args)
        .expect("valid parser input");
    let mut path = String::from("ob");
    while let Some((name, nested)) = matches.remove_subcommand() {
        path.push(' ');
        path.push_str(&name);
        command = command.find_subcommand(&name).unwrap().clone();
        matches = nested;
    }
    (CommandId::from_path(&path).unwrap(), matches, command)
}

#[test]
fn command_tree_is_well_formed() {
    root().debug_assert();
}

#[test]
fn every_domain_path_and_flag_matches_the_frozen_surface() {
    fn walk(reference: &Value, root: &Command, count: &mut usize) {
        if reference["id"].as_str().is_some_and(|id| !id.is_empty()) {
            let path = reference["path"].as_str().unwrap();
            let mut cmd = root;
            for name in path.split_whitespace().skip(1) {
                cmd = cmd
                    .find_subcommand(name)
                    .unwrap_or_else(|| panic!("missing {path}"));
            }
            assert!(
                CommandId::from_path(path).is_some(),
                "dispatch missing for {path}"
            );
            assert!(
                page_summary(cmd).contains("Print help (see more with '--help')"),
                "no -h summary for {path}"
            );
            let flags = reference["flags"].as_array().unwrap();
            let actual: Vec<_> = cmd
                .get_arguments()
                .filter(|a| a.get_long().is_some())
                .collect();
            assert_eq!(actual.len(), flags.len(), "flags for {path}");
            for f in flags {
                let name = f["name"].as_str().unwrap();
                let arg = actual
                    .iter()
                    .find(|a| a.get_long() == Some(name))
                    .unwrap_or_else(|| panic!("missing {path} --{name}"));
                assert_eq!(
                    arg.get_short().map(|c| c.to_string()),
                    f["short"].as_str().map(str::to_owned),
                    "{path} --{name} short form"
                );
                assert_eq!(
                    matches!(arg.get_action(), ArgAction::Append),
                    f["repeatable"].as_bool().unwrap(),
                    "{path} --{name} repeatable"
                );
                assert_eq!(
                    arg.is_required_set(),
                    f["required"].as_bool().unwrap(),
                    "{path} --{name} required"
                );
                let takes_value = f["takesValue"].as_bool().unwrap();
                let is_boolean = arg
                    .get_value_names()
                    .is_some_and(|names| names[0] == "BOOL");
                assert_eq!(takes_value, !is_boolean, "{path} --{name} takes a value");
            }
            let arguments = reference["arguments"].as_array().unwrap();
            let positions: Vec<_> = cmd
                .get_arguments()
                .filter(|a| a.get_long().is_none())
                .collect();
            assert_eq!(positions.len(), arguments.len(), "positions for {path}");
            for (arg, expected) in positions.iter().zip(arguments) {
                assert_eq!(
                    arg.get_id().as_str(),
                    expected["name"].as_str().unwrap(),
                    "{path}"
                );
                assert_eq!(
                    arg.is_required_set(),
                    expected["required"].as_bool().unwrap(),
                    "{path} <{}>",
                    arg.get_id()
                );
            }
            *count += 1;
        }
        if let Some(children) = reference["children"].as_array() {
            for child in children {
                walk(child, root, count);
            }
        }
    }
    let reference: Value =
        serde_json::from_str(include_str!("../../tests/fixtures/surface.json")).unwrap();
    let mut count = 0;
    walk(&reference, &root(), &mut count);
    assert_eq!(count, 48);
}

#[test]
fn explicit_false_repetition_and_opaque_values_are_preserved() {
    let (id, matches, command) = parsed(&[
        "ob",
        "binding",
        "add",
        "any.filename",
        "odd.key",
        "--operation",
        "op",
        "--source",
        "src",
        "--idempotent=false",
        "--preference",
        "-7",
        "--data",
        "{\"n\":9007199254740993}",
    ]);
    assert_eq!(id, CommandId::BindingAdd);
    assert_eq!(matches.get_one::<bool>("idempotent"), Some(&false));
    assert_eq!(
        matches.value_source("idempotent"),
        Some(clap::parser::ValueSource::CommandLine)
    );
    assert_eq!(matches.get_one::<i64>("preference"), Some(&-7));
    assert_eq!(
        matches.get_one::<String>("data").unwrap(),
        "{\"n\":9007199254740993}"
    );
    syntax::validate(id, &matches, &command).unwrap();
    let (_, m, _) = parsed(&[
        "ob",
        "invoke",
        "-",
        "alias",
        "--input",
        "{\"n\":1.2300e+2}",
        "--input",
        "null",
        "--binding",
        "b2",
        "--binding",
        "b1",
    ]);
    assert_eq!(
        m.get_many::<String>("input")
            .unwrap()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        ["{\"n\":1.2300e+2}", "null"]
    );
    assert_eq!(
        m.get_many::<String>("binding")
            .unwrap()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        ["b2", "b1"]
    );
    // --apply alone and --apply=<entry> are distinct values of one option.
    let (id, m, command) = parsed(&["ob", "source", "pull", "x", "--apply=a.b", "--apply=Task"]);
    assert_eq!(
        m.get_many::<String>("apply")
            .unwrap()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        ["a.b", "Task"]
    );
    syntax::validate(id, &m, &command).unwrap();
    let (id, m, command) = parsed(&["ob", "source", "pull", "x", "httpApi", "--apply"]);
    assert_eq!(
        m.get_many::<String>("apply")
            .unwrap()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        [""]
    );
    assert_eq!(
        m.get_many::<String>("key")
            .unwrap()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        ["httpApi"]
    );
    syntax::validate(id, &m, &command).unwrap();
}

#[test]
fn missing_required_flags_invalid_types_and_repeated_singletons_refuse() {
    for args in [
        vec!["ob", "binding", "add", "x", "b", "--operation", "op"],
        vec!["ob", "delegate", "add", "x"],
        vec!["ob", "delegate", "resolve", "--job", "invoke"],
        vec!["ob", "show", "x", "-F", "yaml"],
        vec!["ob", "show", "x", "-F", "json", "-F", "text"],
        vec!["ob", "kind", "list", "--supports", "synthesize"],
        vec!["ob", "delegate", "add", "x", "--job", "inspect"],
        vec![
            "ob",
            "binding",
            "add",
            "x",
            "b",
            "--operation",
            "op",
            "--source",
            "s",
            "--preference",
            "1.5",
        ],
        vec![
            "ob",
            "binding",
            "add",
            "x",
            "b",
            "--operation",
            "op",
            "--source",
            "s",
            "--idempotent=maybe",
        ],
        vec!["ob", "invoke", "x", "op", "--timeout", "tomorrow"],
        vec!["ob", "context", "set", "x", "s"],
        vec!["ob", "help", "primer"],
        vec!["ob", "operation", "wat", "--help"],
    ] {
        assert!(root().try_get_matches_from(&args).is_err(), "{args:?}");
    }
}

#[test]
fn cross_argument_grammar_refuses_without_interpreting_documents() {
    for args in [
        vec!["ob", "validate", "x", "--input", "{}"],
        vec!["ob", "validate", "x", "--operation", "op"],
        vec![
            "ob",
            "validate",
            "x",
            "--operation",
            "op",
            "--examples",
            "--input",
            "0",
        ],
        vec![
            "ob",
            "validate",
            "x",
            "y",
            "--operation",
            "op",
            "--examples",
        ],
        vec!["ob", "validate", "-", "--operation", "op", "--input", "-"],
        vec!["ob", "validate", "x", "--kinds", "--examples"],
        vec![
            "ob",
            "validate",
            "x",
            "--kinds",
            "--operation",
            "op",
            "--input",
            "0",
        ],
        vec![
            "ob",
            "compat",
            "x",
            "c",
            "--dependency",
            "d",
            "--operation",
            "o",
        ],
        vec!["ob", "merge", "x", "y", "--ours", "--theirs"],
        vec!["ob", "merge", "x", "y", "--onto", "o"],
        vec!["ob", "merge", "-", "y", "-F", "json"],
        vec!["ob", "fmt", "x", "y", "--canonical"],
        vec!["ob", "fmt", "x", "--canonical", "--check"],
        vec!["ob", "source", "pull", "x", "--check", "--apply"],
        vec!["ob", "source", "pull", "x", "--check", "--dry-run"],
        vec!["ob", "source", "pull", "x", "--apply", "--apply=entry"],
        vec!["ob", "source", "rename", "-", "a", "b", "-F", "json"],
        vec!["ob", "invoke", "x", "op", "--frames", "--preflight"],
        vec![
            "ob",
            "invoke",
            "x",
            "op",
            "--context",
            "{\"token\":\"SECRET\"}",
        ],
        vec!["ob", "context", "set", "x", "s", "{\"token\":\"SECRET\"}"],
        vec![
            "ob",
            "delegate",
            "set",
            "d",
            "--add-job",
            "pull",
            "--remove-job",
            "pull",
        ],
    ] {
        let (id, matches, command) = parsed(&args);
        let error =
            syntax::validate(id, &matches, &command).expect_err("invalid argument relationship");
        assert!(!error.contains("SECRET"), "{args:?}: {error}");
    }
}

#[test]
fn duration_syntax_is_exact_and_bounded() {
    for value in [
        "0",
        "+0",
        "-0",
        "30s",
        ".5s",
        "1m30.5s",
        "100µs",
        "-1ns",
        "2562047h47m16.854775807s",
        "-2562047h47m16.854775808s",
    ] {
        assert!(syntax::duration(value).is_ok(), "{value}");
    }
    for value in [
        "",
        "1",
        "1d",
        "NaNs",
        "1..2s",
        "2e3s",
        "2562047h47m16.854775808s",
        "-2562047h47m16.854775809s",
    ] {
        assert!(syntax::duration(value).is_err(), "{value}");
    }
}

/// Every `-h` is the cut of its full page (choice 42): the summary's help
/// row points to `--help`, it has no Arguments, it ends with one newline,
/// and it keeps the page's own lines in the page's order.
#[test]
fn every_summary_is_the_cut_of_its_full_page() {
    fn walk(command: &Command, path: &str, count: &mut usize) {
        for sub in command.get_subcommands() {
            let path = format!("{path} {}", sub.get_name());
            if path == "ob help" {
                continue;
            }
            let mut page = sub.clone().disable_help_subcommand(true);
            let page = page.render_long_help().to_string();
            let short = page_summary(sub);
            assert!(
                short.contains("Print help (see more with '--help')")
                    && !short.contains("see a summary with '-h'"),
                "{path}: {short}"
            );
            assert!(!short.contains("\nArguments:"), "{path}");
            assert!(short.ends_with('\n') && !short.ends_with("\n\n"), "{path}");
            assert!(short.len() < page.len(), "{path}");
            let full: Vec<&str> = page.lines().collect();
            let mut at = 0;
            for line in short.lines().filter(|l| !l.is_empty()) {
                let line = line.replace("see more with '--help'", "see a summary with '-h'");
                at += full[at..]
                    .iter()
                    .position(|l| *l == line)
                    .unwrap_or_else(|| panic!("{path}: {line} is not on the page in order"));
            }
            *count += 1;
            walk(sub, &path, count);
        }
    }
    let mut count = 0;
    walk(&root(), "ob", &mut count);
    assert!(count > 55, "{count}");
    let root_short = root_summary();
    assert!(root_short.ends_with("for the full help.\n"));
    assert!(root_short.contains("Print help (see more with '--help')"));
}

/// The words of one shell command line, as a POSIX shell splits them
/// (quotes and backslashes; nothing the examples do not use).
fn shell_words(line: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            ' ' => words.extend(word.take()),
            '\'' => {
                let w = word.get_or_insert_with(String::new);
                w.extend(chars.by_ref().take_while(|c| *c != '\''));
            }
            '"' => {
                let w = word.get_or_insert_with(String::new);
                while let Some(c) = chars.next() {
                    match c {
                        '"' => break,
                        '\\' => w.extend(chars.next()),
                        c => w.push(c),
                    }
                }
            }
            '\\' => word.get_or_insert_with(String::new).extend(chars.next()),
            c => word.get_or_insert_with(String::new).push(c),
        }
    }
    words.extend(word);
    words
}

/// Each example group of a page: its comment lines and the ob commands
/// it runs, continuation lines joined and pipelines split.
fn example_groups(page: &str) -> Vec<(String, Vec<Vec<String>>)> {
    let lines: Vec<&str> = page.lines().collect();
    let Some(start) = lines.iter().position(|l| *l == "Examples:") else {
        return Vec::new();
    };
    let body: Vec<&str> = lines[start + 1..]
        .iter()
        .take_while(|l| l.is_empty() || l.starts_with(' '))
        .copied()
        .collect();
    let joined = body.join("\n").replace("\\\n", " ").replace("|\n", "| ");
    joined
        .split("\n\n")
        .filter(|group| !group.trim().is_empty())
        .map(|group| {
            let (comments, commands): (Vec<&str>, Vec<&str>) = group
                .lines()
                .map(str::trim)
                .partition(|l| l.starts_with('#'));
            let runs = commands
                .iter()
                .flat_map(|l| l.split(" | ").flat_map(|s| s.split(" && ")))
                .map(str::trim)
                .filter(|s| s.starts_with("ob "))
                .map(|s| {
                    let command = s.split(" > ").next().unwrap_or(s);
                    shell_words(command.split(" < ").next().unwrap_or(command))
                })
                .collect();
            (comments.join(" "), runs)
        })
        .collect()
}

/// Help examples are runnable as written (STYLE S14): every group says
/// what it does in a comment, every command parses, and a kind an example
/// names is one this build has, or the example says a delegate provides
/// it (the built-in example.openapi@1 is the only kind built in).
#[test]
fn every_help_example_is_commented_parses_and_names_a_kind_this_build_has() {
    fn walk(command: &Command, path: &str, out: &mut Vec<(String, String)>) {
        for sub in command.get_subcommands() {
            let path = format!("{path} {}", sub.get_name());
            if path.starts_with("ob help ") {
                continue;
            }
            let mut page = sub.clone().disable_help_subcommand(true);
            out.push((path.clone(), page.render_long_help().to_string()));
            walk(sub, &path, out);
        }
    }
    let mut pages = Vec::new();
    walk(&root(), "ob", &mut pages);
    let mut checked = 0;
    for (path, page) in &pages {
        for (comment, runs) in example_groups(page) {
            assert!(!comment.is_empty(), "{path}: an example without a comment");
            for words in runs {
                if let Err(error) = root().try_get_matches_from(&words) {
                    assert!(
                        error.kind() == clap::error::ErrorKind::DisplayHelp,
                        "{path}: {words:?}: {error}"
                    );
                }
                for (i, word) in words.iter().enumerate() {
                    let named = word.starts_with("example.") && word.contains('@');
                    let kind = named
                        && (words[i - 1] == "--kind"
                            || words[i - 1] == "describe"
                            || words[i - 1].starts_with("--kind"));
                    if kind && word != "example.openapi@1" {
                        assert!(
                            comment.contains("delegate"),
                            "{path}: {word} is not built in: {comment}"
                        );
                    }
                }
                checked += 1;
            }
            assert!(
                !comment.contains("mcp") || comment.contains("delegate"),
                "{path}: {comment}"
            );
        }
        for line in page.lines().filter(|l| l.trim_start().starts_with("ob ")) {
            assert!(
                !line.contains(".mcp") && !line.contains("mcpServer"),
                "{path}: {line}"
            );
        }
    }
    assert!(checked > 100, "{checked}");
}

/// The root page's Start here commands parse as written, and teach no
/// kind this build lacks.
#[test]
fn start_here_commands_parse() {
    let start = ROOT_HELP
        .split("Start here:\n")
        .nth(1)
        .and_then(|rest| rest.split("\n\n").next())
        .unwrap();
    let mut count = 0;
    for line in start.lines().filter(|l| l.starts_with("  ob ")) {
        let command = line.trim().split("   ").next().unwrap();
        let words = shell_words(command);
        assert!(root().try_get_matches_from(&words).is_ok(), "{command}");
        assert!(!command.contains("mcp"), "{command}");
        count += 1;
    }
    assert!(count >= 8, "{count}");
}

/// invoke parses without an operation, so its handler can list the
/// document's operations instead of the parser refusing (e2e-consumer).
#[test]
fn invoke_parses_without_an_operation() {
    let (id, matches, command) = parsed(&["ob", "invoke", "tasks.obi.json"]);
    assert_eq!(id, CommandId::Invoke);
    assert!(matches.get_one::<String>("operation").is_none());
    syntax::validate(id, &matches, &command).unwrap();
}

/// validate's page shows its result line and explains the revision in it
/// (e2e2-newcomer), with the release and revision this build applies.
#[test]
fn validate_page_explains_the_revision_this_build_applies() {
    let page = page_text(&["validate"]);
    let line = format!(
        "  tasks.obi.json: conformant (OpenBindings {}, revision {})",
        openbindings::APPLIED_SPEC_RELEASE,
        &openbindings::APPLIED_SPEC_REVISION[..7]
    );
    let at = page.find(&line).unwrap_or_else(|| panic!("{line}"));
    let after = &page[at..];
    assert!(after.contains(&format!(
        "{} the\nrevision of its text that this ob applies",
        &openbindings::APPLIED_SPEC_REVISION[..7]
    )));
    // The first mention of the result line is where it is explained.
    assert!(!page[..at].contains("revision"), "{}", &page[..at]);
}

fn page_text(path: &[&str]) -> String {
    let mut command = root();
    for name in path {
        command = command.find_subcommand(name).unwrap().clone();
    }
    command
        .disable_help_subcommand(true)
        .render_long_help()
        .to_string()
}

/// Command pages are CLI-shaped (e2e2-newcomer): no section numbers and
/// no interface operation names outside ob help interfaces, and the
/// pages for the delegate jobs and ob describe, whose subject the
/// interfaces are; and no page of 180 lines or more.
#[test]
fn command_pages_use_plain_words_and_stay_short() {
    fn walk(command: &Command, path: &str, out: &mut Vec<(String, String)>) {
        for sub in command.get_subcommands() {
            let path = format!("{path} {}", sub.get_name());
            if path.starts_with("ob help") {
                continue;
            }
            let mut page = sub.clone().disable_help_subcommand(true);
            out.push((path.clone(), page.render_long_help().to_string()));
            walk(sub, &path, out);
        }
    }
    let mut pages = vec![("ob".to_owned(), ROOT_HELP.to_owned())];
    walk(&root(), "ob", &mut pages);
    let jargon = [
        "§",
        "checkSource",
        "pullSource",
        "describeKind",
        "listKinds",
        "Kind Descriptor's",
        "Source Puller's",
        "Binding Invoker's",
        "Operation Invoker's",
    ];
    for (path, page) in &pages {
        let about_interfaces = path.starts_with("ob delegate") || path == "ob describe";
        for word in jargon {
            assert!(
                about_interfaces || !page.contains(word),
                "{path} says {word}"
            );
        }
        let lines = page.lines().count();
        assert!(lines < 180, "{path}: {lines} lines");
    }
    for (topic, text) in TOPICS {
        if topic != "interfaces" {
            assert!(!text.contains('§'), "ob help {topic}");
        }
    }
}

/// The pages describe what the round-three service and compare seats
/// changed: ERR_BINDING_NOT_FOUND and an unreachable service exit 2, a
/// file's input values are checked before the call opens, an error
/// frame carries no message of ob's, context set lists sources instead
/// of hinting ob source add, compat's JSON issue carries its pointer, and
/// validate shares one line among rules.
#[test]
fn pages_describe_the_merged_service_and_compare_behaviour() {
    let invoke = page_text(&["invoke"]);
    let exit = invoke.split("Exit status:").nth(1).unwrap();
    let (two, three) = (
        exit.split("\n  3 ").next().unwrap(),
        exit.split("\n  3 ").nth(1).unwrap(),
    );
    assert!(two.contains("no binding ob can invoke"));
    assert!(two.contains("a service the binding could not reach"));
    assert!(!three.contains("no binding ob can invoke"));
    assert!(three.contains("an inline or file input\n       value that failed"));
    assert!(invoke.contains("Inline values and a file's values are\nall checked before"));
    // e2e5 consumer F8: every failure with a code has its frame.
    assert!(invoke.contains(
        "Every failure with a code ends with its\nerror frame, carrying the code and any data, such as a CONTEXT_REQUIRED\nchallenge, but not ob's message; one with none prints no frame."
    ));
    assert!(invoke.contains("error: listTasks.http needs context that is not stored"));
    let set = page_text(&["context", "set"]);
    assert!(!set.contains("which the hint names"));
    assert!(set.contains("lists the document's\nsources"));
    // Round four: compat's JSON issue says what the text says, with its
    // parts as members, and each side names whose callers it breaks;
    // diff's hint gives compat's default, which hides no break.
    let compat = page_text(&["compat"]);
    assert!(!compat.contains("detail carries it verbatim"));
    assert!(!compat.contains("candidate does not allow"));
    assert!(compat.contains("detail (the words the text prints)"));
    assert!(compat.contains("breaks the callers of <shared-contract> served by <obi>"));
    assert!(compat.contains("input-incompatible"));
    assert!(page_text(&["validate"]).contains("such as OBI-01 to OBI-14"));
    assert!(!page_text(&["diff"]).contains("add --check-as realized"));
}

/// The pages describe what the round-four service seat changed: an error
/// ends with a code only when it has one (consumer C4), list and show
/// judge staleness alike (consumer F4, C12), fetch says orphaned context
/// once (consumer C6) and warns about a media type HTTP Discovery does
/// not name (provider F6).
#[test]
fn pages_describe_the_round_four_service_behaviour() {
    let words = |path: &[&str]| {
        page_text(path)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    };
    let invoke = words(&["invoke"]);
    assert!(invoke.contains("when the failure has a code, ends with it"));
    assert!(!invoke.contains("and ends with its code"));
    assert!(invoke.contains("the hint names the stored members to keep"));
    let list = words(&["context", "list"]);
    assert!(list.contains("STALE says whether a call would still use each record"));
    assert!(list.contains("not checked for a URL"));
    let show = words(&["context", "show"]);
    assert!(show.contains("ob context show shows any record ob context list lists"));
    assert!(show.contains("0 shown, a stale record included"));
    let fetch = words(&["fetch"]);
    assert!(!fetch.contains("the summary ends with the sources"));
    assert!(fetch.contains("serves the document as another media type, or names none"));
}

/// The pages describe what the round-three safety, kinds and sources
/// seats changed: edits and fmt refuse a file that declares no version,
/// ob patch keeps the document's indent unit and tallies its summary,
/// adds give one next-step hint, the built-in kind is marked a preview
/// and binding add warns about input types, and source pull reports in
/// one shape, fails --check on a conflict and moves context on rename.
#[test]
fn pages_describe_the_merged_safety_kinds_and_sources_behaviour() {
    let documents = TOPICS
        .iter()
        .find(|(name, _)| *name == "documents")
        .unwrap()
        .1;
    assert!(documents.contains("refuse a file that\ndeclares no OpenBindings version"));
    assert!(documents.contains("<doc> after the edit"));
    assert!(page_text(&["fmt"]).contains("ob formats OBIs only"));
    let patch = page_text(&["patch"]);
    assert!(patch.contains("document's own indent unit"));
    assert!(patch.contains("applied 3 changes: 2 add, 1 replace (1 test held)"));
    for path in [
        &["operation", "add"][..],
        &["schema", "add"],
        &["dependency", "add"],
    ] {
        let page = page_text(path);
        assert!(page.contains("a hint gives"), "{path:?}");
        let words = page.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(
            words.contains("declares no OpenBindings version"),
            "{path:?}"
        );
    }
    assert!(page_text(&["kind", "list"]).contains("listed as built in\n(preview)"));
    assert!(page_text(&["kind", "describe"]).contains("(executes nothing on this machine)"));
    assert!(page_text(&["binding", "add"]).contains("share no JSON type"));
    let pull = page_text(&["source", "pull"]);
    assert!(pull.contains("left out as a conflict"));
    assert!(pull.contains("ob source pull - httpApi --check"));
    assert!(!pull.contains("headed as --check heads its report"));
    let rename = page_text(&["source", "rename"]);
    assert!(rename.contains("contextMoved") && !rename.contains("contextRemoved"));
    assert!(page_text(&["source", "add"]).contains("did-you-mean"));
}

/// The pages describe what the round-five edits seat changed: ob patch
/// says which forms <patch> takes without claiming every value argument
/// takes a path (e2e4-newcomer C-f), explains when an add warns, and sets
/// the version label with a replace, which never warns (e2e4-newcomer F6).
#[test]
fn pages_describe_the_round_five_edits_behaviour() {
    let words = |path: &[&str]| {
        page_text(path)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    };
    let patch = words(&["patch"]);
    assert!(!patch.contains("every value argument"));
    assert!(patch.contains("A value option such as --data takes a file only as @FILE"));
    assert!(patch.contains("a replace expects a value there and never warns"));
    assert!(patch.contains(r#"'[{"op":"replace","path":"/version","value":"1.5.0"}]'"#));
    assert!(!patch.contains(r#""op":"add","path":"/version""#));
    // A name that identifies nothing (e2e4-dogfood F8, e2e4-newcomer C-c).
    let documents = TOPICS
        .iter()
        .find(|(name, _)| *name == "documents")
        .unwrap()
        .1
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    assert!(documents.contains("such as get for openbindings.document-store.get"));
    assert!(documents.contains("the error says how many of that part the document has"));
}

/// The pages describe what the round-five follow-up edits seat changed:
/// ob fmt says what it writes without claiming the edits write it, and
/// agrees with ob help documents that an edit keeps the document's own
/// indent unit (e2e5-dogfood F1, F3); ob patch says it removes the context
/// stored for a source entry it changes (e2e5-newcomer F5).
#[test]
fn pages_describe_the_round_five_follow_up_edits_behaviour() {
    let words = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    let fmt = words(&page_text(&["fmt"]));
    assert!(!fmt.contains("the one ob's edits write"));
    assert!(fmt.contains("Rewrite each document in ob's layout: two-space indentation"));
    assert!(fmt.contains("The edits do not reformat a document: they keep its own indent unit"));
    let documents = TOPICS
        .iter()
        .find(|(name, _)| *name == "documents")
        .unwrap()
        .1;
    assert!(words(documents).contains("as ob fmt does, in the document's own indent unit"));
    let patch = words(&page_text(&["patch"]));
    assert!(patch.contains("starts with no stored context"));
    assert!(patch.contains("contextRemoved is true when stored context went with a source entry"));
    assert!(!patch.contains("adds no summary members"));
}
