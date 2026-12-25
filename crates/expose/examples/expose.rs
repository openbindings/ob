//! Try the commands of an interface document. Nothing is called.
//!
//! ```text
//! expose <obi> list | count | names | help <command> [option] | usage | describe | read <word>... | complete <word>...
//! ```
use ob_expose::{Command, Exposure, Input, Mount, Opt, Read, Takes};
use openbindings::{JsonKind, JsonLimits, PreparationLimits, validate_document_with_limits};
use std::{
    collections::{BTreeMap, BTreeSet},
    time::Instant,
};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let bytes = std::fs::read(&args[0]).expect("a readable file");
    let mut json = JsonLimits::default();
    json.max_bytes = 72 << 20;
    json.max_nodes = 3_000_000;
    let mut limits = PreparationLimits::default();
    limits.max_schema_nodes = 140_000;
    let document = validate_document_with_limits(&bytes, json)
        .expect("a supported version")
        .conformant()
        .expect("a conformant document");
    let started = Instant::now();
    let all = Exposure::new(&document, limits, |_| Ok(()));
    let listed = started.elapsed();
    match (args[1].as_str(), &args[2..]) {
        ("list", _) => {
            for entry in all.entries() {
                let text = entry.description.as_deref().unwrap_or_default();
                println!(
                    "{:40} {}",
                    entry.name,
                    text.lines().next().unwrap_or_default()
                );
            }
        }
        ("count", _) => {
            count(&all);
            println!("listed in {listed:?}, counted in {:?}", started.elapsed());
        }
        ("names", _) => names(&all),
        ("help", [name, below @ ..]) => {
            help(
                &all.command(name).expect("a command"),
                below.first().map(String::as_str),
            );
        }
        ("usage", _) => {
            let usage = all.usage("ob", &["acme"], 2);
            println!("{}", usage.text);
            for line in usage.left_out {
                eprintln!("{line}");
            }
        }
        ("describe", words) => {
            let mount = Mount {
                words,
                operation: None,
            };
            let told = all.describe("ob", &[mount]).expect("a description");
            println!("{}", String::from_utf8_lossy(&told.document.as_bytes()));
            for line in told.left_out {
                eprintln!("{line}");
            }
        }
        ("read", words) => match all.read(words) {
            Ok(Read::Call(key, Input::Value(value))) => println!("{key} {}", value.text()),
            Ok(other) => println!("{other:?}"),
            Err(refusal) => println!("refused: {refusal}"),
        },
        ("complete", words) => {
            for candidate in all.complete(words) {
                println!("{}", candidate.word);
            }
        }
        _ => panic!("unknown request"),
    }
}

fn help(command: &Command, below: Option<&str>) {
    let entry = &command.entry;
    println!("{}\n", entry.description.as_deref().unwrap_or(&entry.name));
    println!("Usage: {} [options]\n\nOptions:", entry.name);
    for option in command.members(below).options {
        line(&option);
        for inner in option
            .members
            .then(|| command.members(Some(&option.name)))
            .into_iter()
            .flat_map(|m| m.options)
        {
            line(&inner);
        }
    }
    println!("      --input <json>   The whole input");
}
fn line(option: &Opt) {
    let takes = match (option.takes, option.many) {
        (Takes::Boolean, false) => "[=true|false]".into(),
        (takes, many) => format!(" <{takes:?}>{}", if many { "..." } else { "" }).to_lowercase(),
    };
    let text = option.description.as_deref().unwrap_or_default();
    let text: String = text
        .lines()
        .next()
        .unwrap_or_default()
        .chars()
        .take(70)
        .collect();
    let mut notes = vec![];
    if option.takes == Takes::Json {
        notes.push(format!("{:?}", option.kinds));
    }
    if option.required {
        notes.push("required".to_owned());
    }
    if option.members {
        notes.push("or the options below it".to_owned());
    }
    if !option.choices.is_empty() && option.takes != Takes::Boolean {
        notes.push(option.choices.join(", "));
    }
    if let Some(default) = &option.default {
        notes.push(format!("default {}", default.text()));
    }
    let notes = if notes.is_empty() {
        String::new()
    } else {
        format!(" [{}]", notes.join("; "))
    };
    println!("      --{}{takes}   {text}{notes}", option.name);
}

/// How names are spelled, for commands and then for members at any depth.
fn names(all: &Exposure) {
    let commands = all
        .entries()
        .iter()
        .map(|e| (e.key.clone(), e.name.clone()));
    let mut members = BTreeSet::new();
    let mut options = (0, 0);
    let mut together = BTreeSet::new();
    for entry in all.entries() {
        let command = all.command(&entry.key).expect("a listed command");
        let mut walk = vec![(None, 0)];
        while let Some((below, deep)) = walk.pop() {
            for option in command.members(below.as_deref()).options {
                options.0 += 1;
                options.1 += usize::from(option.name != option.exact);
                let last = |path: &str| path.rsplit('.').next().unwrap_or_default().to_owned();
                let names = (last(&option.exact), last(&option.name));
                if names.0 == names.1 && names.0.contains(|c: char| c.is_ascii_uppercase()) {
                    together.insert(format!("{} --{}", entry.key, option.exact));
                }
                members.insert(names);
                if option.members && deep < 5 {
                    walk.push((Some(option.name), deep + 1));
                }
            }
        }
    }
    spelled("commands", commands.collect());
    spelled("distinct members", members);
    println!(
        "options {}, {} spelled differently; kept exact: {together:?}",
        options.0, options.1
    );
}
fn spelled(what: &str, names: BTreeSet<(String, String)>) {
    let capital = |key: &str| key.contains(|c: char| c.is_ascii_uppercase());
    let changed: Vec<_> = names.iter().filter(|(key, name)| key != name).collect();
    let kept: Vec<_> = names
        .iter()
        .filter(|(key, name)| key == name && capital(key))
        .collect();
    // Two capitals in a row, or one after a digit: the spelling may join words.
    let odd: Vec<_> = changed
        .iter()
        .filter(|(key, _)| {
            key.as_bytes().windows(2).any(|two| {
                two[1].is_ascii_uppercase()
                    && (two[0].is_ascii_uppercase() || two[0].is_ascii_digit())
            })
        })
        .collect();
    println!(
        "{what}: {}, {} change, {} kept exact {kept:?}",
        names.len(),
        changed.len(),
        kept.len()
    );
    println!("  look odd: {}", odd.len());
    for (key, name) in odd.iter().take(12) {
        println!("    {key} -> {name}");
    }
    for (key, name) in changed.iter().step_by(changed.len() / 5 + 1) {
        println!("  {key} -> {name}");
    }
}

fn count(all: &Exposure) {
    let mut groups: BTreeMap<&str, usize> = BTreeMap::new();
    let mut reasons: BTreeMap<&str, usize> = BTreeMap::new();
    let mut host: BTreeMap<String, usize> = BTreeMap::new();
    let mut most = (0, String::new());
    for entry in all.entries() {
        let command = all.command(&entry.name).expect("a listed command");
        if command.unread.is_some() {
            *groups.entry("input schema not read").or_default() += 1;
            continue;
        }
        let walk = |needed| {
            let mut walk = Walk {
                command: &command,
                needed,
                options: 0,
                json: BTreeSet::new(),
            };
            walk.below(None, 0);
            walk
        };
        let (whole, needed) = (walk(false), walk(true));
        for why in &whole.json {
            *reasons.entry(*why).or_default() += 1;
        }
        let group = match (whole.json.is_empty(), needed.json.is_empty()) {
            (true, _) => "1 command, every value typed",
            (_, true) => "2a some optional value only as JSON",
            _ => "2b a required value only as JSON",
        };
        *groups.entry(group).or_default() += 1;
        if mixed(&command) {
            *groups
                .entry("(has an option for text or another type)")
                .or_default() += 1;
        }
        let members = command.members(None);
        for (name, _) in &members.others {
            *groups.entry("members without an option").or_default() += 1;
            println!("  no option: {} {name:?}", entry.name);
        }
        for option in &members.options {
            if TODAY.contains(&option.name.as_str()) {
                *host.entry(option.name.clone()).or_default() += 1;
            }
        }
        if whole.options > most.0 {
            most = (whole.options, entry.name.clone());
        }
    }
    println!("operations {}", all.entries().len());
    for (group, number) in groups {
        println!("  {group}: {number}");
    }
    println!("  operations with JSON because of: {reasons:?}");
    println!("  same name as an option of ob today: {host:?}");
    println!("  most options: {most:?}");
}
/// Long options of any `ob` command at 45333198, without the words of the crate itself.
const TODAY: &[&str] = &[
    "arg",
    "at",
    "binding",
    "canonical",
    "check",
    "check-as",
    "context",
    "data",
    "dependency",
    "dry-run",
    "examples",
    "force",
    "format",
    "frames",
    "from",
    "job",
    "keep-context",
    "kind",
    "kinds",
    "location",
    "name",
    "native",
    "native-absent",
    "native-file",
    "no-bindings",
    "no-input",
    "operation",
    "other-native-absent",
    "ours",
    "output",
    "preference",
    "prefix",
    "preflight",
    "pull",
    "quiet",
    "replace",
    "resource",
    "theirs",
    "timeout",
    "yes",
];

fn only_object(option: &Opt) -> bool {
    option
        .kinds
        .iter()
        .all(|k| matches!(k, JsonKind::Null | JsonKind::Object))
}
fn text_or_other(option: &Opt) -> bool {
    let has = |kind| option.kinds.contains(&kind);
    matches!(option.takes, Takes::Json | Takes::TextOrNumber)
        && has(JsonKind::String)
        && !has(JsonKind::Object)
}
/// How many operations have, among the options help shows, one that takes text or another type.
fn mixed(command: &Command) -> bool {
    command.members(None).options.iter().any(|option| {
        text_or_other(option)
            || option.members
                && command
                    .members(Some(&option.name))
                    .options
                    .iter()
                    .any(text_or_other)
    })
}

/// A walk over the options of one command.
struct Walk<'a> {
    command: &'a Command,
    /// Whether to look only at what must be given.
    needed: bool,
    options: usize,
    /// Why some values can only be given as JSON. Empty when every option is typed.
    json: BTreeSet<&'static str>,
}
impl Walk<'_> {
    fn below(&mut self, name: Option<&str>, deep: usize) {
        let members = self.command.members(name);
        if members.others.iter().any(|(_, r)| *r || !self.needed) {
            self.json.insert("a member without an option");
        }
        if members.cut {
            self.json.insert("not listed to the end");
        }
        for option in members.options {
            if self.needed && !option.required {
                continue;
            }
            // A schema that contains itself has options at every depth.
            if deep > 12 {
                return;
            }
            if self.options == MOST {
                self.json.insert("not counted to the end");
                return;
            }
            self.options += 1;
            // A union of an object with something else needs JSON for the something else.
            if option.members && only_object(&option) {
                self.below(Some(&option.name), deep + 1);
            } else if matches!(option.takes, Takes::Json | Takes::TextOrNumber) {
                self.json.insert(match (option.many, only_object(&option)) {
                    _ if option.kinds.len() == 6 => "a value without a stated type",
                    (true, true) => "a list of objects",
                    (true, false) => "a list of several types, or of lists",
                    (false, true) => "an object without declared members",
                    (false, false) => "several types",
                });
            }
        }
    }
}
const MOST: usize = 3_000;
