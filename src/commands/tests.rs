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
                // A flag takes no value (section 3, choice 79).
                let takes_value = f["takesValue"].as_bool().unwrap();
                let flag = matches!(arg.get_action(), ArgAction::SetTrue);
                assert_eq!(takes_value, !flag, "{path} --{name} takes a value");
                assert_eq!(flag, !arg.get_action().takes_values(), "{path} --{name}");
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
    assert_eq!(count, 21);
}

/// What a completion script says of an argument is its row in its page: each
/// row describes an argument, each argument has one, and the rows hold every
/// word of the page's arguments and options, as the page gives them.
#[test]
fn every_argument_is_described_by_its_pages_row() {
    fn walk(command: &Command, count: &mut usize) {
        let page = command.clone().render_long_help().to_string();
        let words = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
        let mut section: String = ["Arguments:", "Options:"]
            .iter()
            .filter_map(|heading| page.split_once(&format!("\n{heading}\n")))
            .filter_map(|(_, rest)| rest.split("\n\n").next())
            .map(|rows| words(rows) + " ")
            .collect();
        let rows = help::rows(&page);
        let path = command.get_bin_name().unwrap();
        for arg in command.get_arguments() {
            let name = match arg.get_long() {
                Some(long) => format!("--{long}"),
                None => format!("<{}>", arg.get_id()),
            };
            let mut named = rows.iter().filter(|(row, _)| *row == name);
            let (_, text) = named
                .next()
                .unwrap_or_else(|| panic!("{path} {name}: no row"));
            assert!(named.next().is_none(), "{path} {name}: two rows");
            assert!(!text.is_empty(), "{path} {name}: no text");
            assert_eq!(arg.get_help().unwrap().to_string(), *text, "{path} {name}");
            assert!(section.contains(text), "{path} {name}: {text}");
            section = section.replacen(&format!(" {text} "), " ", 1);
            *count += 1;
        }
        assert_eq!(rows.len(), command.get_arguments().count(), "{path}");
        // What is left is the rows' other column: the names alone.
        let left = section.replace("-F, ", "").replace("-h, ", "");
        for word in left.replace("-V, ", "").replace("-q, ", "").split(' ') {
            assert!(
                word.is_empty() || word.starts_with(['-', '<']) || word == "JOB=NUMBER",
                "{path}: {word} of {section}"
            );
        }
        for sub in command.get_subcommands().filter(|c| c.get_name() != "help") {
            walk(sub, count);
        }
    }
    let mut command = root();
    command.build();
    let mut count = 0;
    walk(&help::described(command), &mut count);
    assert!(count > 80, "{count}");
}

/// A page's description as the frozen surface records it: its paragraphs
/// after the usage, up to its first heading (STYLE S14).
fn described(page: &str) -> String {
    const HEADINGS: [&str; 5] = [
        "Arguments:",
        "Options:",
        "Examples:",
        "Exit status:",
        "Commands:",
    ];
    page.trim_end()
        .split("\n\n")
        .skip(2)
        .take_while(|paragraph| !HEADINGS.contains(&paragraph.lines().next().unwrap_or_default()))
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// Every entry's description, examples and exit status are its page's, so a
/// page that changes without its entry fails here, as the flags' and
/// arguments' checks fail.
#[test]
fn every_frozen_description_is_its_pages() {
    fn walk(reference: &Value, root: &Command, count: &mut usize) {
        if let Some(description) = reference["description"].as_str() {
            let path = reference["path"].as_str().unwrap();
            let mut cmd = root.clone();
            for name in path.split_whitespace().skip(1) {
                cmd = cmd.find_subcommand(name).unwrap().clone();
            }
            let page = cmd.render_long_help().to_string();
            assert_eq!(described(&page), description, "{path}");
            for member in ["examples", "exitStatus"] {
                if let Some(text) = reference[member].as_str() {
                    assert!(page.contains(text), "{path} {member}");
                }
            }
            *count += 1;
        }
        for child in reference["children"].as_array().into_iter().flatten() {
            walk(child, root, count);
        }
    }
    let reference: Value =
        serde_json::from_str(include_str!("../../tests/fixtures/surface.json")).unwrap();
    let mut count = 0;
    walk(&reference, &root(), &mut count);
    assert_eq!(count, 25);
}

#[test]
fn repetition_and_opaque_values_are_preserved() {
    let (id, matches, command) = parsed(&[
        "ob",
        "bundle",
        "any.filename",
        "https://schemas.test/a.json#",
        "urn:x",
    ]);
    assert_eq!(id, CommandId::Bundle);
    assert_eq!(
        matches
            .get_many::<String>("uri")
            .unwrap()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        ["https://schemas.test/a.json#", "urn:x"]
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
        vec!["ob", "provider", "add", "x"],
        vec!["ob", "show", "x", "-F", "yaml"],
        vec!["ob", "show", "x", "-F", "json", "-F", "text"],
        vec!["ob", "kind", "local.openapi-3.1.r4", "local.openapi-3.0.r4"],
        vec!["ob", "provider", "add", "x", "--job", "inspect"],
        vec!["ob", "show", "x", "createTask", "extra"],
        vec!["ob", "bundle"],
        vec!["ob", "bundle", "x", "--dry-run=maybe"],
        vec!["ob", "invoke", "x", "op", "--timeout", "tomorrow"],
        vec!["ob", "context", "set", "x", "s"],
        vec!["ob", "help", "primer"],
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
        vec!["ob", "merge", "-", "y", "-F", "json"],
        vec!["ob", "fmt", "x", "y", "--canonical"],
        vec!["ob", "fmt", "x", "--canonical", "--check"],
        vec!["ob", "source", "pull", "x", "--check", "--apply"],
        vec!["ob", "source", "pull", "x", "--check", "--dry-run"],
        vec![
            "ob",
            "source",
            "pull",
            "x",
            "--check",
            "--apply",
            "--apply=entry",
        ],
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
            "context",
            "set",
            "x",
            "s",
            "--operation",
            "op",
            "--all-operations",
            "-",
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

/// A page's section under `heading`, through its last line, where it has one.
fn section<'a>(page: &'a str, heading: &str) -> Option<&'a str> {
    let start = page.find(&format!("\n{heading}\n"))? + 1;
    let rest = &page[start + heading.len() + 1..];
    let end = rest
        .match_indices("\n")
        .map(|(i, _)| i + 1)
        .find(|&i| !rest[i..].starts_with([' ', '\n']))
        .unwrap_or(rest.len());
    Some(page[start..start + heading.len() + 1 + end].trim_end())
}

/// Every `-h` is the cut of its full page (choices 42 and 76): the
/// summary's help row points to `--help`, it ends with one newline, and it
/// keeps the page's own lines in the page's order: the sections STYLE S14
/// names, whole, and in place of an exit table the line pointing to
/// ob help exit-codes, which ends the summary as it ends the page.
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
            assert!(!short.contains("Exit status:"), "{path}: {short}");
            const POINTER: &str = "  See 'ob help exit-codes'.\n";
            let table = section(&page, "Exit status:");
            assert!(
                table.is_none_or(|table| format!("{table}\n").ends_with(POINTER)),
                "{path}: {table:?}"
            );
            let cut = match table {
                Some(_) => short.strip_suffix(&format!("\n{POINTER}")),
                None => Some(short.as_str()),
            }
            .unwrap_or_else(|| panic!("{path}: {short}"));
            assert!(!cut.contains(POINTER), "{path}: {short}");
            for heading in ["Commands:", "Arguments:", "Options:", "Examples:"] {
                assert_eq!(
                    section(cut, heading).map(str::to_owned),
                    section(&page, heading)
                        .map(|s| s.replace("see a summary with '-h'", "see more with '--help'")),
                    "{path} {heading}"
                );
            }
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
    assert!(count >= 20, "{count}");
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
    let joined = body
        .join("\n")
        .replace("\\\n", " ")
        .replace("|\n", "| ")
        .replace("&&\n", "&& ");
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
/// it (the built-in OpenAPI kinds are the only kinds built in).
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
        let mut shortcuts = Vec::new();
        for (comment, runs) in example_groups(page) {
            assert!(!comment.is_empty(), "{path}: an example without a comment");
            for words in runs {
                if let [_, shortcut, add, word, _] = &words[..]
                    && (shortcut, add) == (&"shortcut".into(), &"add".into())
                {
                    shortcuts.push(word.clone());
                }
                // The word of a shortcut that the page made is no command of ob.
                if words.get(1).is_some_and(|word| shortcuts.contains(word)) {
                    checked += 1;
                    continue;
                }
                if let Err(error) = root().try_get_matches_from(&words) {
                    assert!(
                        error.kind() == clap::error::ErrorKind::DisplayHelp,
                        "{path}: {words:?}: {error}"
                    );
                }
                for (i, word) in words.iter().enumerate().skip(1) {
                    let kind = !word.starts_with('-')
                        && (words[i - 1] == "--kind" || words[i - 1] == "kind");
                    if kind
                        && !crate::kinds::OPENAPI_EDITIONS
                            .iter()
                            .any(|(_, built_in)| built_in == word)
                    {
                        assert!(
                            comment.contains("provider"),
                            "{path}: {word} is not built in: {comment}"
                        );
                    }
                }
                checked += 1;
            }
            assert!(
                !comment.contains("mcp") || comment.contains("provider"),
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
    // 71 example runs on the eighteen commands' pages (2026-11-23).
    assert!(checked > 60, "{checked}");
}

/// The root page's Start here commands parse as written, and teach no
/// kind this build lacks.
#[test]
fn start_here_commands_parse() {
    let start = ROOT_HELP
        .split("Start here:\n")
        .nth(1)
        .and_then(|rest| rest.split("\n\n").next())
        .unwrap()
        // A command continued on the next line, indented as pages indent
        // one, is one command.
        .replace(" \\\n      ", " ");
    let mut count = 0;
    for line in start.lines().filter(|l| l.starts_with("  ob ")) {
        let command = line.trim().split("   ").next().unwrap();
        let words = shell_words(command);
        assert!(root().try_get_matches_from(&words).is_ok(), "{command}");
        assert!(!command.contains("mcp"), "{command}");
        count += 1;
    }
    assert_eq!(count, 6, "the six Start here commands");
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

/// validate's page shows its result line and says what the release and
/// revision in it are (e2e2-newcomer), those this build applies.
#[test]
fn validate_page_explains_the_revision_this_build_applies() {
    let page = page_text(&["validate"]);
    let line = format!(
        "the rules ob used:\n\n  tasks.obi.json: conformant (OpenBindings {}, revision {})",
        openbindings::APPLIED_SPEC_RELEASE,
        &openbindings::APPLIED_SPEC_REVISION[..7]
    );
    let at = page.find(&line).unwrap_or_else(|| panic!("{line}"));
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

fn full_help_pages() -> Vec<(String, String)> {
    fn walk(command: &Command, path: &str, out: &mut Vec<(String, String)>) {
        for sub in command.get_subcommands() {
            let path = format!("{path} {}", sub.get_name());
            let mut page = sub.clone().disable_help_subcommand(true);
            out.push((path.clone(), page.render_long_help().to_string()));
            if path != "ob help" {
                walk(sub, &path, out);
            }
        }
    }
    let mut pages = vec![("ob".to_owned(), ROOT_HELP.to_owned())];
    walk(&root(), "ob", &mut pages);
    pages
}

/// Each command page uses plain language and fits under 100 lines.
#[test]
fn command_pages_use_plain_words_and_stay_short() {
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
        "neither realized nor consumed",
        "consumption point",
        "as a realization of",
        "dependencies that consume it",
    ];
    for (path, page) in full_help_pages() {
        let about_interfaces = path.starts_with("ob provider");
        for word in jargon {
            assert!(
                about_interfaces || !page.contains(word),
                "{path} says {word}"
            );
        }
        let lines = page.lines().count();
        assert!(lines < 100, "{path}: {lines} lines");
    }
    for &(topic, text) in TOPICS {
        if topic != "interfaces" {
            assert!(!text.contains('§'), "ob help {topic}");
        }
        let lines = text.lines().count();
        assert!(lines <= 150, "ob help {topic}: {lines} lines");
    }
}

#[test]
fn help_describes_renewal_and_the_choices_an_operation_accepts() {
    let words = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    let openapi = words(&topic("openapi").unwrap());
    for phrase in [
        "only from an HTTPS token endpoint",
        "Plain HTTP keeps none, even on loopback",
        "renews it once at the original",
        "Local removal leaves the provider's grant in effect",
        "ob never sends another login's. It asks for them again at a terminal if it can ask for those alone, or returns the challenge.",
        "A security choice that the operation does not offer is replaced by no other",
        "Only a choice for the whole source can give way to no login, with a warning, if none is needed and nothing is stored for another one offered.",
        "does not wait on Retry-After",
    ] {
        assert!(openapi.contains(phrase), "{phrase}");
    }
    assert!(!openapi.contains("makes no retry"));
    let remove = words(&page_text(&["context", "remove"]));
    assert!(remove.contains("Removing the record also deletes any renewal token kept with it"));
}

#[test]
fn help_lines_fit_in_eighty_columns() {
    let pages = full_help_pages();
    let commands = pages
        .iter()
        .map(|(name, page)| (name.as_str(), page.as_str()));
    for (name, page) in commands.chain(TOPICS.iter().copied()) {
        for (line_number, line) in page.lines().enumerate() {
            assert!(
                line.chars().count() <= 80,
                "{name}: line {} exceeds 80 columns: {line}",
                line_number + 1
            );
        }
    }
}

#[test]
fn help_references_resolve_and_topics_are_listed() {
    let root = root();
    let help = root.find_subcommand("help").unwrap();
    let mut pages = full_help_pages();
    for &(name, text) in TOPICS {
        assert!(root.find_subcommand(name).is_none(), "topic shadows {name}");
        assert!(
            help.find_subcommand(name).is_some(),
            "missing ob help {name}"
        );
        assert!(
            ROOT_HELP
                .lines()
                .any(|line| line.split_whitespace().next() == Some(name)),
            "{name} missing from the root page"
        );
        pages.push((format!("ob help {name}"), text.to_owned()));
    }
    for (page, text) in pages {
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        for reference in text.split("ob help ").skip(1) {
            let name = reference
                .split(|c: char| !(c.is_ascii_alphanumeric() || c == '-'))
                .next()
                .unwrap();
            if name.is_empty() {
                continue;
            }
            assert!(
                help.find_subcommand(name).is_some(),
                "{page} points to missing help: {reference}"
            );
        }
    }
}

#[test]
fn root_help_topic_descriptions_align() {
    let (_, topics) = ROOT_HELP.split_once("\nHelp topics:\n").unwrap();
    let mut columns = topics
        .lines()
        .take_while(|line| !line.is_empty())
        .map(|line| {
            let (_, description) = line.trim_start().split_once(' ').unwrap();
            let description = description.trim_start();
            assert!(!description.is_empty(), "{line}: missing description");
            (line, line.len() - description.len())
        });
    let (_, column) = columns.next().unwrap();
    for (line, start) in columns {
        assert_eq!(start, column, "{line}");
    }
}

/// The pages describe what the round-three service and compare seats
/// changed: ERR_BINDING_NOT_FOUND and an unreachable service exit 2, a
/// file's input values, and a stream's first (choice 75), are parsed
/// before the call opens, an error frame carries its code and data, context set
/// lists sources, compat's JSON issue carries its pointer, and
/// validate shares one line among rules.
#[test]
fn pages_describe_the_merged_service_and_compare_behaviour() {
    let invoke = page_text(&["invoke"]);
    let exit = invoke.split_once("Exit status:").unwrap().1;
    let (two, three) = exit.split_once("\n  3 ").unwrap();
    assert!(two.contains("no usable binding"));
    assert!(two.contains("a service the binding could not reach"));
    assert!(!three.contains("no usable binding"));
    assert!(three.contains("the document failed a check"));

    let invoking = topic("invoking").unwrap();
    assert!(invoking.contains("Malformed JSON at this point stops"));
    assert!(invoking.contains("ob invoke does not evaluate operation input or output schemas"));
    assert!(invoking.contains("ob validate tasks.obi.json --operation createTask --input"));
    assert!(invoking.contains("error frame even if no call opened."));
    assert!(invoking.contains("including a context store failure after completion."));
    assert!(invoking.contains("ob uses the first callable binding and gives the reason for\neach unsupported kind or failed binding check it skips."));
    assert!(invoking.contains("binding listTasks.httpApi"));
    let set = page_text(&["context", "set"]);
    assert!(!set.contains("which the hint names"));
    assert!(set.contains("lists the document's\nsources"));
    assert!(set.contains("counts a removed top-level member once."));
    assert!(set.contains("is replaced by no other: ob asks, or returns the challenge."));

    let compatibility = topic("compatibility").unwrap();
    assert!(!compatibility.contains("detail carries it verbatim"));
    assert!(compatibility.contains("detail (the text's words)"));
    assert!(compatibility.contains("breaks the callers of <shared-contract> served by <obi>"));
    assert!(compatibility.contains("input-incompatible"));
    assert!(page_text(&["validate"]).contains("naming the rules\n(OBI-01 to OBI-16)"));
}

/// The pages describe what the round-four service seat changed: an error
/// ends with a code only when it has one (consumer C4), and list judges
/// staleness (consumer F4, C12).
#[test]
fn pages_describe_the_round_four_service_behaviour() {
    let words = |path: &[&str]| {
        page_text(path)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    };
    let invoke = topic("invoking")
        .unwrap()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    assert!(invoke.contains("when the failure has a code, ends with it"));
    assert!(!invoke.contains("and ends with its code"));
    // A stored member the challenge does not ask for is named as such, not
    // as one to keep, beside what the object lacks (panel g16 Opus 3).
    assert!(invoke.contains(
        "the hint names the members the stored object lacks and those it holds that the challenge does not ask for"
    ));
    let list = words(&["context", "list"]);
    assert!(list.contains("STALE is yes when the document or source is gone"));
    assert!(list.contains("no when the record still matches"));
    assert!(list.contains("(staleChoices in JSON)"));
    assert!(list.contains("not checked for a URL"));
}

/// Stopping for want of context, ob source add and ob source pull print the
/// challenge's schema, while ob invoke gives the --preflight command that
/// prints it; the context pages say which does which (panel g16 Astra 9).
#[test]
fn the_context_pages_say_what_each_command_prints_when_it_stops() {
    let words = |path: &[&str]| {
        page_text(path)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    };
    let set = words(&["context", "set"]);
    assert!(set.contains("suggests the command that adds the missing source"));
    assert!(!set.contains("ob invoke, ob source add and ob source pull print"));
    assert!(set.contains(
        "ob invoke --preflight prints it, ob source add and ob source pull print it when they stop for want of context, and ob invoke, when it stops, gives the --preflight command"
    ));
    let context = words(&["context"]);
    assert!(!context.contains("with the schema ob invoke --preflight prints"));
    assert!(context.contains("and the ob invoke --preflight command that prints the schema"));
}

/// The pages describe what the round-three safety, kinds and sources
/// seats changed: edits and fmt refuse a file that declares no version,
/// the built-in kind is marked a preview, and source pull reports in one
/// shape, fails --check on a conflict and moves context on rename.
#[test]
fn pages_describe_the_merged_safety_kinds_and_sources_behaviour() {
    let documents = TOPICS
        .iter()
        .find(|(name, _)| *name == "documents")
        .unwrap()
        .1;
    let documents = documents.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(documents.contains("refuse a file that declares no OpenBindings version"));
    assert!(documents.contains("<doc> after the change"));
    assert!(page_text(&["fmt"]).contains("ob formats OBIs only"));
    let kind = topic("kind-support").unwrap();
    assert!(kind.contains("(executes nothing on this machine)"));
    let summary = kind.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(summary.contains("Use -F json for the full schemas."));
    assert!(summary.contains("ob source add uses the source-data schema for prompts."));
    assert!(summary.contains("ob validate --kinds checks both."));
    let commands = topic("commands").unwrap();
    let (_, rest) = commands.split_once("\nAn address\n").unwrap();
    let (address, _) = rest.split_once("\nA shortcut\n").unwrap();
    for page in [kind.as_ref(), address] {
        let words = page
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_ascii_lowercase();
        assert!(
            words.contains("from an address ob starts no program, even with --yes"),
            "{page}"
        );
        assert!(words.contains("ob help programs"), "{page}");
    }
    let pull = page_text(&["source", "pull"]);
    assert!(
        topic("pulling-sources")
            .unwrap()
            .contains("left out as a conflict")
    );
    // The CI example checks in a second step, after && (item 47), once a
    // replacement check finds the source unchanged.
    assert!(pull.contains("--replace --check &&\n"));
    assert!(pull.contains("    ob source pull tasks.obi.json httpApi --check"));
    let add = page_text(&["source", "add"]);
    assert!(add.contains("--replace --check &&\n"));
    assert!(help::rows(&add).iter().any(|row| row.0 == "--check"));
    // --pull writes additions alone, so its row says where the rest waits.
    let row = help::rows(&add).into_iter().find(|row| row.0 == "--pull");
    assert!(row.is_some_and(|row| {
        row.1
            .contains("Changes and removals wait for ob source pull")
    }));
    assert!(pull.contains("Use --dry-run to preview the combined edit in source order"));
    for page in ["exit-codes", "pulling-sources"] {
        let prose = topic(page)
            .unwrap()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        assert!(prose.contains("exit 0 with a \"read in part\" warning"));
        assert!(prose.contains(".sources[].report.exhaustive is false"));
    }
    assert!(!pull.contains("headed as --check heads its report"));
    assert!(topic("adding-sources").unwrap().contains("did-you-mean"));
}

/// ob help documents says what a name that identifies nothing gets.
#[test]
fn pages_describe_the_round_five_edits_behaviour() {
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
/// ob fmt says what it writes without claiming the edits write it (e2e5-
/// dogfood F1, F3), and, since choice 73, agrees with ob help documents
/// that fmt and the edits both lay out in the document's own whitespace.
#[test]
fn pages_describe_the_round_five_follow_up_edits_behaviour() {
    let words = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    let fmt = words(&topic("formatting").unwrap());
    assert!(!fmt.contains("the one ob's edits write"));
    assert!(
        words(&page_text(&["fmt"]))
            .contains("Rewrite each document in its own whitespace and ob's field order")
    );
    assert!(
        fmt.contains("do not reformat it: they lay out only what they insert, in its whitespace")
    );
    let documents = TOPICS
        .iter()
        .find(|(name, _)| *name == "documents")
        .unwrap()
        .1;
    assert!(
        words(documents)
            .contains("in the document's own whitespace, as ob fmt lays out a whole document")
    );
}
