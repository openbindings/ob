//! `docs/examples/ob.usage.kdl`: ob's own commands as a Usage 7.7.0 file. Usage's own converter
//! reads them from the tree that ob parses with. The tests complete what clap does not tell it,
//! and compare the file.
use super::*;
use crate::{command_id::CommandId, syntax};
use clap::parser::ValueSource;
use clap_usage::usage::{
    Spec, SpecCommand, SpecExitCode, SpecOutput, UnknownFlags, spec::output::Framing as Written,
};
use openbindings::JsonValue;
use serde_json::{Map, Value, json};
use std::{collections::BTreeMap, fs, path::PathBuf};

/// One command as its parser takes it, asked with a value for each argument.
struct Leaf {
    /// The words after `ob`.
    path: Vec<String>,
    command: Command,
    /// The arguments that every call gives.
    needed: Vec<Arg>,
    /// The others. A set of them is a number with a bit for each.
    free: Vec<Arg>,
}

/// Every command that a person can run, without `ob help`.
fn leaves() -> Vec<Leaf> {
    fn below(command: &Command, path: &[String], found: &mut Vec<Leaf>) {
        for child in command.get_subcommands() {
            if child.is_hide_set() || child.get_name() == "help" {
                continue;
            }
            let path = [path, &[child.get_name().to_owned()]].concat();
            if child.has_subcommands() {
                below(child, &path, found);
                continue;
            }
            let args = child
                .get_arguments()
                .filter(|arg| !matches!(arg.get_action(), ArgAction::Help | ArgAction::Version));
            let (needed, free) = args.cloned().partition(Arg::is_required_set);
            found.push(Leaf {
                path,
                command: child.clone(),
                needed,
                free,
            });
        }
    }
    let mut root = root().mut_subcommand("help", |help| help.hide(true));
    root.build();
    let mut found = vec![];
    below(&root, &[], &mut found);
    found
}

/// A value that the parser takes for this argument.
fn sample(arg: &Arg) -> String {
    if let Some(choice) = arg.get_possible_values().first() {
        return choice.get_name().to_owned();
    }
    let value = match arg.get_id().as_str() {
        "at" => "/x",
        "context" | "value" => "@x",
        "location" => "https://a.test/x",
        "timeout" => "1s",
        _ => "x",
    };
    value.to_owned()
}
fn takes(arg: &Arg) -> usize {
    match arg.get_action().takes_values() {
        true => arg.get_num_args().map_or(1, |words| words.min_values()),
        false => 0,
    }
}
/// How a Usage file names an argument in a rule of another one.
fn named(arg: &Arg) -> String {
    match arg.get_long() {
        Some(long) => format!("--{long}"),
        None => arg.get_id().to_string(),
    }
}

impl Leaf {
    fn said(&self) -> String {
        format!("ob {}", self.path.join(" "))
    }
    fn of(&self, set: u32) -> impl Iterator<Item = &Arg> {
        let free = self.free.iter().enumerate();
        free.filter(move |(at, _)| set & (1 << at) != 0)
            .map(|(_, arg)| arg)
    }
    fn accepts(&mut self, set: u32) -> bool {
        let given: Vec<_> = self.needed.iter().chain(self.of(set)).collect();
        let (options, places): (Vec<&Arg>, _) =
            given.iter().partition(|arg| arg.get_long().is_some());
        let mut words = vec!["ob".to_owned()];
        for arg in options {
            words.push(named(arg));
            words.extend((0..takes(arg)).map(|_| sample(arg)));
        }
        words.extend(places.into_iter().map(sample));
        let ids: Vec<_> = given.iter().map(|arg| arg.get_id().clone()).collect();
        let Ok(matches) = self.command.try_get_matches_from_mut(words) else {
            return false;
        };
        // A second place without the first one takes the first.
        let typed =
            |id: &clap::Id| matches.value_source(id.as_str()) == Some(ValueSource::CommandLine);
        if !ids.iter().all(typed) {
            return false;
        }
        let id = CommandId::from_path(&self.said());
        id.is_none_or(|id| syntax::validate(id, &matches, &self.command).is_ok())
    }
    /// The sets without which the parser refuses `one`, each as small as it can be. With more
    /// than one, a call can choose.
    fn needs(&mut self, one: u32) -> Vec<u32> {
        let mut found: Vec<u32> = vec![];
        for size in 0..=3 {
            for set in 0..1u32 << self.free.len() {
                if set.count_ones() == size
                    && set & one == 0
                    && found.iter().all(|less| less & !set != 0)
                    && self.accepts(one | set)
                {
                    found.push(set);
                }
            }
            if found == [0] {
                break;
            }
        }
        assert!(!found.is_empty(), "{} {one:b}", self.said());
        found
    }
}

/// The exit statuses of a command's help page.
fn exit_codes(page: &str) -> Vec<SpecExitCode> {
    let (_, table) = page.split_once("\nExit status:\n").unwrap();
    let mut codes: Vec<SpecExitCode> = vec![];
    let mut open = false;
    for line in table.lines() {
        let text = line.trim_start();
        match line.len() - text.len() {
            2 => {
                // A line below the table can begin with a status too: "1, then 0."
                let row = text.split_once("  ");
                let row = row.and_then(|(code, help)| Some((code.parse().ok()?, help)));
                open = row.is_some();
                codes.extend(row.map(|(code, help)| {
                    let mut row = SpecExitCode::default();
                    row.code = code;
                    row.help = help.trim_start().to_owned();
                    row
                }));
            }
            7 if open => {
                let help = &mut codes.last_mut().unwrap().help;
                help.push(' ');
                help.push_str(text);
            }
            _ => open = false,
        }
    }
    codes
}

/// What a command writes to standard output. `-F` of `ob invoke` is for its
/// messages alone: it writes a line for each value.
fn outputs(leaf: &Leaf, spec: &mut SpecCommand) {
    let form = |name: &str, framing, default| {
        let mut output = SpecOutput::default();
        output.name = name.to_owned();
        output.framing = framing;
        output.default = default;
        output
    };
    if leaf.said() == "ob invoke" {
        spec.outputs = vec![form("values", Written::Jsonl, true)];
    } else if let Some(format) = leaf.free.iter().find(|arg| arg.get_id() == "format") {
        let choices = format.get_possible_values();
        let choices: Vec<_> = choices.iter().map(|choice| choice.get_name()).collect();
        assert_eq!(choices, ["text", "json"], "{}", leaf.said());
        spec.outputs = vec![
            form("text", Written::Text, true),
            form("json", Written::Json, false),
        ];
        spec.select = Some("--format".into());
    }
}

/// The file, and each rule that it cannot say.
fn made() -> (String, Vec<String>) {
    let mut unsaid = vec![];
    // The tree of ob help has a command named help, which described does not take.
    let mut tree = root().mut_subcommands(|command| match command.get_name() {
        "help" => command,
        _ => described(command),
    });
    let mut spec = clap_usage::spec(&mut tree, "ob");
    spec.min_usage_version = Some("7.7.0".into());
    // It would be another file with each version.
    spec.version = None;
    spec.cmd.subcommands.shift_remove("help");
    for group in spec.cmd.subcommands.values_mut() {
        group.subcommands.retain(|_, command| !command.hide);
    }
    for mut leaf in leaves() {
        let mut found = &mut spec.cmd;
        for word in &leaf.path {
            found = found.subcommands.get_mut(word).unwrap();
        }
        let page = leaf.command.clone().render_long_help().to_string();
        found.exit_codes = exit_codes(&page);
        outputs(&leaf, found);
        // The converter has every option that can be given again take several words each time, and
        // lets a command with an option such as --input take unknown options too.
        for flag in &mut found.flags {
            let args = leaf.needed.iter().chain(&leaf.free);
            let mut args = args.filter(|arg| arg.get_long() == Some(&flag.name));
            let words = args.next().unwrap().get_num_args();
            if let Some(value) = &mut flag.arg
                && words.is_none_or(|words| words.max_values() == 1)
            {
                value.var = false;
            }
        }
        let unknown = leaf
            .command
            .try_get_matches_from_mut(["ob", "--no-such-option"]);
        assert_eq!(
            unknown.unwrap_err().kind(),
            clap::error::ErrorKind::UnknownArgument
        );
        found.unknown_flags = Some(UnknownFlags::Error);
        // Clap tells nobody which options need another one, and ob has more rules of its own.
        let count = leaf.free.len();
        let needs: Vec<_> = (0..count).map(|at| leaf.needs(1 << at)).collect();
        for (at, choices) in needs.iter().enumerate() {
            let Some(flag) = leaf.free[at].get_long() else {
                continue;
            };
            let flag = found.flags.iter_mut().find(|had| had.name == flag).unwrap();
            let all = |set| leaf.of(set).map(named).collect::<Vec<_>>();
            match choices[..] {
                [set] => flag.requires = all(set),
                _ => {
                    let choices = choices.iter().map(|set| all(*set).join(" and "));
                    let choices = choices.collect::<Vec<_>>().join(", or ");
                    unsaid.push(format!("{} --{}: {choices}", leaf.said(), flag.name));
                }
            }
        }
        // Two options conflict if no call with both is accepted. The pair is not said where the
        // file says it already of an option that one of them needs.
        let mut apart = |one: usize, other: usize| {
            let both = 1 << one | 1 << other;
            let mut ways =
                (needs[one].iter()).flat_map(|a| needs[other].iter().map(move |b| a | b));
            !ways.any(|set| leaf.accepts(both | set))
        };
        let mut pairs = vec![];
        for one in 0..count {
            pairs.extend(
                (one + 1..count)
                    .filter(|&other| apart(one, other))
                    .map(|other| (one, other)),
            );
        }
        let always = |at: usize| needs[at].iter().fold(u32::MAX, |all, set| all & set) | 1 << at;
        for &(one, other) in &pairs {
            let [left, right] = [one, other].map(always);
            let said = |&(a, b): &(usize, usize)| {
                let [a, b] = [a, b].map(|at| 1u32 << at);
                (left & a != 0 && right & b != 0) || (left & b != 0 && right & a != 0)
            };
            if pairs.iter().any(|pair| *pair != (one, other) && said(pair)) {
                continue;
            }
            let [one, other] = [one, other].map(|at| named(&leaf.free[at]));
            let mut flags = found.flags.iter_mut();
            let flag = flags.find(|had| format!("--{}", had.name) == one);
            let flag = flag.unwrap_or_else(|| panic!("{} {one} {other}", leaf.said()));
            if !flag.conflicts.contains(&other) {
                flag.conflicts.push(other);
            }
        }
    }
    let mut text = String::from(
        "// The commands of ob, made from ob itself. After a change of a command, run
// OB_WRITE_USAGE_FILE=1 cargo test --bin ob the_usage_file
//
// Left out are ob help, which has pages for people, and what only ob calls. Rules that depend on
// a value are not here. These options need others in more than one way, and the file cannot say so:
",
    );
    for line in &unsaid {
        text.push_str(&format!("//   {line}\n"));
    }
    text.push_str(&format!("{spec}\n"));
    (text, unsaid)
}

fn path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("docs/examples/ob.usage.kdl")
}
fn file() -> String {
    fs::read_to_string(path()).unwrap()
}

#[test]
fn the_usage_file_is_what_the_commands_give() {
    let (made, unsaid) = made();
    if std::env::var_os("OB_WRITE_USAGE_FILE").is_some() {
        fs::write(path(), &made).unwrap();
    }
    let kept = file();
    for (made, kept) in made.lines().zip(kept.lines()) {
        assert_eq!(
            made, kept,
            "see the first lines of docs/examples/ob.usage.kdl"
        );
    }
    assert_eq!(made, kept);
    // A new one is a rule that a reader of the file will not know.
    assert_eq!(
        unsaid,
        [
            "ob validate --schema-file: --native and --examples, or --native and --operation and --input, or --native and --operation and --output",
            "ob validate --operation: --input, or --output, or --examples",
        ]
    );
    // Usage's own parser reads the same from it.
    let read: Spec = kept.parse().unwrap();
    assert!(kept.ends_with(&format!("{read}\n")));
}

/// What the converter says it lost: the option stands alone or with a value.
/// The file says so all the same.
#[test]
fn the_converter_loses_nothing_else() {
    let (_, report) = clap_usage::spec_with_report(&mut root(), "ob");
    let lost = report.losses().iter();
    let lost: Vec<_> = lost
        .filter(|loss| loss.command[1] != "help")
        .map(|loss| (loss.command[1..].join(" "), loss.argument.clone().unwrap()))
        .collect();
    assert_eq!(lost, [("source pull".to_owned(), "apply".to_owned())]);
}

/// The words that a binding builds from the file say to ob what its input said:
/// every argument, alone and with what it needs.
#[test]
fn every_argument_in_the_file_reaches_its_command() {
    let cli = ob_usage::read(file().as_bytes()).unwrap();
    let selects = |path: &[String]| {
        let command = cli.commands.iter().find(|command| command.path == path);
        command.unwrap().select.is_some()
    };
    let mut refused = BTreeMap::new();
    let mut leaves = leaves();
    for leaf in &mut leaves {
        for at in 0..leaf.free.len() {
            let with = leaf.needs(1 << at)[0];
            let given: Vec<_> = leaf.needed.iter().chain(leaf.of(with | 1 << at)).collect();
            let mut data = json!({"command": leaf.path, "input": "$"});
            let (mut flags, mut args) = (Map::new(), Map::new());
            for arg in &given {
                let value = match arg.get_action().takes_values() {
                    true => json!(sample(arg)),
                    false => json!(true),
                };
                match arg.get_long() {
                    // The option that chooses the output is the binding's.
                    Some("format") if selects(&leaf.path) => {
                        data["format"] = value;
                        None
                    }
                    Some(long) => flags.insert(long.into(), value),
                    None => args.insert(arg.get_id().to_string(), value),
                };
            }
            let input = json!({"args": args, "flags": flags}).to_string();
            let (input, data) = [input, data.to_string()]
                .map(|text| JsonValue::parse(text).unwrap())
                .into();
            let binding = ob_usage::Binding::new(&cli, Some(data.view())).unwrap();
            let words = match binding.run(Some(&input), None) {
                Ok(run) => run.words,
                Err(why) => {
                    refused.insert(
                        format!("{} {}", leaf.said(), named(&leaf.free[at])),
                        why.message,
                    );
                    continue;
                }
            };
            let words = [vec!["ob".to_owned()], words].concat();
            let mut matches = root().try_get_matches_from(&words).unwrap();
            for word in &leaf.path {
                let (name, below) = matches.remove_subcommand().unwrap();
                assert_eq!(name, *word, "{words:?}");
                matches = below;
            }
            for arg in leaf.needed.iter().chain(&leaf.free) {
                let id = arg.get_id().as_str();
                let typed = Some(ValueSource::CommandLine);
                let there = matches.value_source(id) == typed;
                assert_eq!(
                    there,
                    given.iter().any(|had| had.get_id() == id),
                    "{words:?} {id}"
                );
                if there && arg.get_action().takes_values() {
                    let values: Vec<_> = matches.get_raw(id).unwrap().collect();
                    assert_eq!(values, [&*sample(arg)], "{words:?} {id}");
                }
            }
        }
    }
    let several = "takes several words at once: that is not supported";
    let either = "can be given with or without a value: value_optional is not supported";
    let mut expected = BTreeMap::new();
    for leaf in &leaves {
        for arg in &leaf.free {
            let why = match (arg.get_long(), takes(arg)) {
                (Some(_), 2) => several,
                (Some(_), 0) if arg.get_action().takes_values() => either,
                _ => continue,
            };
            let name = named(arg);
            let why = format!("flags.{} {why}", &name[2..]);
            expected.insert(format!("{} {name}", leaf.said()), why);
        }
    }
    assert_eq!(refused, expected);
}

/// The file has the statuses of the help pages, and a page can be wrong. So each
/// status that the refusal catalog gets from ob is in the file, or among those that
/// ob help exit-codes gives for a signal.
#[test]
fn the_file_has_every_status_that_ob_is_seen_to_give() {
    let lines = |name: &str| {
        let folder = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/refusals");
        let text = fs::read_to_string(folder.join(name)).unwrap();
        let lines = text.lines().map(|line| serde_json::from_str(line).unwrap());
        lines.collect::<Vec<Value>>()
    };
    let cases = lines("cases.jsonl").into_iter();
    let cases: BTreeMap<String, Value> = cases
        .map(|case| (case["name"].as_str().unwrap().into(), case["args"].clone()))
        .collect();
    let spec: Spec = file().parse().unwrap();
    let mut seen = 0;
    for row in lines("catalog.jsonl") {
        for check in row["cli"].as_array().into_iter().flatten() {
            let args = &cases[check["case"].as_str().unwrap()];
            let mut words = args.as_array().unwrap().iter().filter_map(Value::as_str);
            let mut command = &spec.cmd;
            while let Some(below) = words.next().and_then(|word| command.subcommands.get(word)) {
                command = below;
            }
            // Another command, or a group without one.
            if command.exit_codes.is_empty() {
                continue;
            }
            let status = check["exit"].as_i64().unwrap();
            let said = command.exit_codes.iter().any(|row| row.code == status);
            assert!(said || status > 128, "ob {args}: {status}");
            seen += 1;
        }
    }
    assert!(seen > 500, "{seen}");
}
