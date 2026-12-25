//! Words that Usage 7.7.0 does not have. Its parser stops at the first one. Each may change what
//! a command line means, but only where it stands, so this takes them out of the text, reads the
//! rest and notes what each one can reach.
//!
//! The same is done for what the parser would change without a word: it keeps only the last of
//! two nodes that say the same thing, and only the low 32 bits of a number.
use crate::facts::{Class, Refusal};
use crate::{at_line, flag_name};
use std::collections::HashSet;
use usage::Spec;
use usage::error::UsageErr;
use usage::kdl::{KdlDocument, KdlEntry, KdlNode};

/// Nodes that take only plain values, among those the kind uses or refuses. Usage does not look
/// at what else is in most of them.
const SHORT: [&str; 40] = [
    "action",
    "alias",
    "allow_hyphen_values",
    "allow_missing_positional",
    "arg_required_else_help",
    "args_conflicts_with_subcommands",
    "bin",
    "bool_value",
    "cli",
    "count",
    "default",
    "default_if",
    "default_missing",
    "default_subcommand",
    "delimiter",
    "deprecated_env",
    "double_dash",
    "env",
    "env_fallback",
    "exclusive",
    "external_subcommand",
    "global",
    "min_usage_version",
    "multicall",
    "negate",
    "overrides",
    "require_equals",
    "required",
    "restart_token",
    "select",
    "sigil",
    "source",
    "subcommand_precedence_over_arg",
    "subcommand_required",
    "use",
    "value_names",
    "value_optional",
    "value_terminator",
    "var",
    "var_max",
];

/// Nodes that the kind does not use, whatever they hold. `schema` may name another file, which
/// Usage would open.
fn unused(parent: &str, name: &str) -> bool {
    matches!(
        (parent, name),
        ("" | "cmd", "complete" | "example" | "group" | "heading")
            | ("", "logo" | "unknown_env" | "view")
            | ("flag" | "arg", "choices" | "complete")
            | ("config", "file")
            | ("prop", "choices" | "example")
            | ("output", "schema")
    )
}

/// Whether this is `double_dash="automatic"`, as a node or a property. On the value of a flag it
/// says nothing. But Usage's parser would keep it as the flag's `allow_hyphen_values`, which
/// allows words that this does not, so it goes.
fn automatic(parent: &str, name: &str, values: &[KdlEntry]) -> bool {
    let is_automatic = |value: &KdlEntry| value.value().as_string() == Some("automatic");
    (parent, name) == ("arg", "double_dash") && values.len() == 1 && is_automatic(&values[0])
}

/// Words that say one thing about the node they stand in, as a node or as a property. Of two
/// equal properties the last counts, by KDL's own rule. Nothing says so for two nodes.
fn once(parent: &str, name: &str) -> bool {
    match parent {
        "" | "cmd" | "flag" | "arg" => match name {
            "alias" | "default_if" | "min_usage_version" | "use" => false,
            "env" => matches!(parent, "flag" | "arg"),
            "arg" => parent == "flag",
            _ => SHORT.contains(&name),
        },
        _ => false,
    }
}

/// What the unknown words of a file can reach.
#[derive(Default)]
pub struct Unknown {
    /// What reaches commands, in the order of the file.
    pub notes: Vec<Note>,
    /// Whether one is in `config`.
    pub setting: bool,
}

/// Why a part of the file cannot be read as it stands.
#[derive(Clone)]
pub struct Reason {
    /// `Unusable` if the file has no known meaning there, and `NotSupported` at a limit of ours.
    pub class: Class,
    pub says: String,
}

impl Reason {
    fn unknown(word: &str) -> Self {
        Self {
            class: Class::Unusable,
            says: format!("Usage 7.7 has no {word}"),
        }
    }

    /// The refusal of `what`, which this could change.
    pub fn refuse(&self, what: &str) -> Refusal {
        Refusal::new(
            self.class,
            format!("{}, and it could change {what}", self.says),
        )
    }
}

/// A reason, the command it stands in, and the part of that command.
pub struct Note {
    pub reason: Reason,
    pub path: Vec<String>,
    pub part: Part,
}

#[derive(Clone, PartialEq, Eq)]
pub enum Part {
    /// The command itself, and with it the commands below.
    Command,
    Flag(String),
    Arg,
    Output(String),
}

/// Words to take out of the text.
#[derive(PartialEq, Eq)]
enum Word {
    /// Everything but plain values in short nodes, and the properties of `config`.
    Short,
    /// A property of the nodes called `parent`, or a node below them.
    Named {
        parent: String,
        name: String,
        property: bool,
    },
}

/// Read `text`, which `document` is the KDL of.
pub fn read(text: &str, document: &KdlDocument) -> Result<(Spec, Unknown), Refusal> {
    let mut rest = text.to_owned();
    let mut found = Vec::new();
    take_out(
        &Word::Short,
        document,
        &mut Vec::new(),
        &mut rest,
        &mut found,
    );
    let mut words = Vec::new();
    let spec = loop {
        let error = match rest.parse::<Spec>() {
            Ok(spec) => break spec,
            Err(error) => error,
        };
        let word = unknown(document, &error).filter(|word| !words.contains(word));
        let Some(word) = word else {
            // Usage refuses more files than the kind's rules do, such as one that gives a word a
            // value it does not know.
            let reason = match error {
                UsageErr::InvalidInput(message, at, _) => at_line(text, at.offset(), &message),
                error => error.to_string(),
            };
            let message = format!("Usage's own reader does not accept this file: {reason}");
            // The page about sets of flags calls these errors too (US77-043).
            let sets = ["unknown flagset", "flagset cycle", "a flagset may be"];
            let class = match sets.iter().any(|error| reason.contains(error)) {
                true => Class::Unusable,
                false => Class::NotSupported,
            };
            return Err(Refusal::new(class, message));
        };
        take_out(&word, document, &mut Vec::new(), &mut rest, &mut found);
        words.push(word);
    };
    unclear(document, &mut Vec::new(), &mut found);
    found.sort_by_key(|(start, ..)| *start);
    let mut unknown = Unknown::default();
    for (_, around, reason) in found {
        reach(document, &rest, &around, reason, &mut unknown)?;
    }
    Ok((spec, unknown))
}

/// The word that Usage refused, if that is why it stopped. It says `unsupported flag key shiny`,
/// and points at the property or the node, or at the node that has the property.
fn unknown(document: &KdlDocument, error: &UsageErr) -> Option<Word> {
    let UsageErr::InvalidInput(message, at, _) = error else {
        return None;
    };
    let ends = |name: &str| message.strip_suffix(name).is_some_and(|m| m.ends_with(' '));
    let holds = |start: usize, length: usize| (start..start + length).contains(&at.offset());
    let (mut parent, mut nodes) = ("", document.nodes());
    let mut node: Option<(&str, &KdlNode)> = None;
    while let Some(inner) = nodes
        .iter()
        .find(|n| holds(n.span().offset(), n.span().len()))
    {
        node = Some((parent, inner));
        parent = inner.name().value();
        nodes = inner.children().map_or(&[], KdlDocument::nodes);
    }
    // `unsupported flag action flag` is about a value.
    let names = message.starts_with("unsupported ") && !message.contains(" action ");
    let (parent, node) = node.filter(|_| names)?;
    let properties = node.entries().iter().filter_map(|e| Some((e, e.name()?)));
    let mut properties = properties.filter(|(_, name)| ends(name.value()));
    let here = |e: &KdlEntry| holds(e.span().offset(), e.span().len());
    let word = |parent: &str, name: &str, property| {
        Some(Word::Named {
            parent: parent.into(),
            name: name.into(),
            property,
        })
    };
    let own = node.name().value();
    match properties.clone().find(|(e, _)| here(e)) {
        Some((_, name)) => word(own, name.value(), true),
        None if ends(own) => word(parent, own, false),
        None => word(own, properties.next()?.1.value(), true),
    }
}

/// Blank `word` out of `text` wherever it stands, and keep each place and the nodes around it.
/// Nodes that the kind does not use go too, and nothing in them counts.
fn take_out<'a>(
    word: &Word,
    document: &'a KdlDocument,
    around: &mut Vec<&'a KdlNode>,
    text: &mut String,
    found: &mut Vec<(usize, Vec<&'a KdlNode>, Reason)>,
) {
    let parent = around.last().map_or("", |n| n.name().value());
    let above = around.iter().rev().nth(1).map_or("", |n| n.name().value());
    for node in document.nodes() {
        let own = node.name().value();
        if unused(parent, own) || above == "flag" && automatic(parent, own, node.entries()) {
            blank_node(text, node);
            continue;
        }
        let taken = match word {
            // The nodes in the `default` of a flag or an argument are its values.
            // Usage has its own words for two misplaced nodes.
            Word::Short => {
                SHORT.contains(&parent) && (parent != "default" || above == "prop")
                    || matches!((parent, own), ("flagset", "arg") | ("prop", "prop"))
            }
            Word::Named {
                parent: p,
                name,
                property,
            } => !property && p == parent && name == own,
        };
        if taken {
            blank_node(text, node);
            found.push((node.span().offset(), around.clone(), Reason::unknown(own)));
            continue;
        }
        around.push(node);
        for entry in node.entries() {
            let Some(property) = entry.name().map(|name| name.value()) else {
                continue;
            };
            if parent == "flag" && automatic(own, property, std::slice::from_ref(entry)) {
                blank(text, entry.span().offset(), entry.span().len());
                continue;
            }
            let taken = match word {
                Word::Short => {
                    let has = matches!(
                        (parent, own, property),
                        (_, "alias", "hide") | ("" | "cmd", "env", _) | ("config", "source", _)
                    );
                    own == "config" || SHORT.contains(&own) && !has
                }
                Word::Named {
                    parent,
                    name,
                    property: p,
                } => *p && parent == own && name == property,
            };
            if taken {
                blank(text, entry.span().offset(), entry.span().len());
                found.push((
                    entry.span().offset(),
                    around.clone(),
                    Reason::unknown(property),
                ));
            }
        }
        if let Some(below) = node.children() {
            take_out(word, below, around, text, found);
        }
        around.pop();
    }
}

/// The form of a `flag` or an `arg`, if Usage's pages do not have it and none of Usage's own
/// tools writes it (US77-041). With it goes the form to write, where one is clear.
fn odd_form(own: &str, form: &str) -> Option<String> {
    let plain = form.replace('…', "...");
    let bracketed = |text: &str| {
        let inside = match text.strip_prefix('<') {
            Some(text) => text.strip_suffix('>'),
            None => text
                .strip_prefix('[')
                .and_then(|text| text.strip_suffix(']')),
        };
        inside.is_some_and(|name| !name.contains(['<', '>', '[', ']']) && !name.ends_with("..."))
    };
    let once = |text: &str| bracketed(text.strip_suffix("...").unwrap_or(text));
    let usual = if own == "flag" {
        plain
            .split_whitespace()
            .all(|part| match part.chars().next() {
                Some('-') => !part.contains(['=', ',', '<', '[']),
                Some('<' | '[') => once(part),
                _ => true,
            })
    } else {
        // Its converter for Cobra writes `[file...]`.
        let inside = plain.ends_with("...>") || plain.ends_with("...]");
        let outside = plain.replace("...>", ">").replace("...]", "]");
        // Its library writes several names after `--` when they need it before them.
        let names = plain.strip_prefix("-- ").unwrap_or(&plain);
        once(&plain)
            || inside && bracketed(&outside)
            || names.split_whitespace().count() > 1 && names.split_whitespace().all(bracketed)
    };
    if usual {
        return None;
    }
    let write = if own == "flag" && plain.contains("=<") {
        format!("{} with require_equals=#true", plain.replace("=<", " <"))
    } else if own == "arg" && !plain.contains(['<', '[']) {
        let (name, dots) = match plain.strip_suffix("...") {
            Some(name) => (name, "..."),
            None => (&*plain, ""),
        };
        format!("<{name}>{dots} or [{name}]{dots}")
    } else {
        return Some(format!("form {form}"));
    };
    Some(format!("form {form} (write {write})"))
}

/// Find what Usage would drop or change without saying so, and forms that only Usage's parser
/// knows.
fn unclear<'a>(
    document: &'a KdlDocument,
    around: &mut Vec<&'a KdlNode>,
    found: &mut Vec<(usize, Vec<&'a KdlNode>, Reason)>,
) {
    let parent = around.last().map_or("", |n| n.name().value());
    let properties = around.last().map_or(&[][..], |n| n.entries()).iter();
    let properties = properties.filter_map(|e| Some((e.name()?.value(), "")));
    let mut seen: HashSet<(&str, &str)> = properties.collect();
    for node in document.nodes() {
        let own = node.name().value();
        if unused(parent, own) {
            continue;
        }
        let at = node.span().offset();
        let output = own == "output" && matches!(parent, "" | "cmd");
        let name = if output { first(node) } else { "" };
        if (output || once(parent, own)) && !seen.insert((own, name)) {
            let what = if output {
                format!("the output {name}")
            } else {
                own.into()
            };
            let reason = Reason {
                class: Class::Unusable,
                says: format!("the file gives {what} more than once in one place"),
            };
            found.push((at, around.clone(), reason));
        }
        around.push(node);
        let declares = matches!(
            (parent, own),
            ("" | "cmd" | "flagset", "flag") | ("" | "cmd" | "flag", "arg")
        );
        if let Some(form) = odd_form(own, first(node)).filter(|_| declares) {
            found.push((at, around.clone(), Reason::unknown(&form)));
        }
        let most = node.entries().iter().filter(|e| match e.name() {
            Some(name) => matches!(own, "flag" | "arg") && name.value() == "var_max",
            None => own == "var_max",
        });
        for most in most.filter_map(|e| e.value().as_integer()) {
            if u32::try_from(most).is_err() {
                let reason = Reason {
                    class: Class::NotSupported,
                    says: format!("this reader cannot hold var_max {most}"),
                };
                found.push((at, around.clone(), reason));
            }
        }
        if let Some(below) = node.children() {
            unclear(below, around, found);
        }
        around.pop();
    }
}

/// Blank a node, and the `;` that ends it.
fn blank_node(text: &mut String, node: &KdlNode) {
    let (start, length) = (node.span().offset(), node.span().len());
    let rest = &text[start + length..];
    let next = rest.trim_start_matches([' ', '\t']);
    let end = if next.starts_with(';') {
        rest.len() - next.len() + 1
    } else {
        0
    };
    blank(text, start, length + end);
}

fn blank(text: &mut String, start: usize, length: usize) {
    text.replace_range(start..start + length, &" ".repeat(length));
}

/// Add what `reason`, which stands in the nodes `around` it, can reach. The innermost of them that
/// says so decides.
fn reach(
    document: &KdlDocument,
    text: &str,
    around: &[&KdlNode],
    reason: Reason,
    unknown: &mut Unknown,
) -> Result<(), Refusal> {
    // A node that was taken out itself is an unknown word, and stands for all that is in it.
    let blank = |n: &&KdlNode| {
        let span = n.span();
        text[span.offset()..][..span.len()].trim().is_empty()
    };
    if around.iter().any(blank) {
        return Ok(());
    }
    let is = |name: &'static str| move |n: &&&KdlNode| n.name().value() == name;
    let mut part = None;
    for (at, node) in around.iter().enumerate().rev() {
        part = match node.name().value() {
            "config" => {
                unknown.setting = true;
                return Ok(());
            }
            "exit_code" => return Ok(()),
            "cmd" | "flagset" => Some(Part::Command),
            "flag" => {
                let start = node.span().offset();
                let alone = text[start..start + node.span().len()].parse::<Spec>();
                let flag = alone
                    .ok()
                    .and_then(|spec| spec.cmd.flags.first().map(flag_name));
                Some(flag.map_or(Part::Command, Part::Flag))
            }
            "arg" if around[..at].iter().any(|n| is("flag")(&n)) => None,
            "arg" => Some(Part::Arg),
            "output" => Some(Part::Output(first(node).into())),
            _ => None,
        };
        if part.is_some() {
            break;
        }
    }
    let Some(part) = part else {
        return Err(reason.refuse("any command in this file"));
    };
    let commands = around.iter().filter(is("cmd"));
    let paths = match around.iter().find(is("flagset")) {
        Some(set) => users_of(document, first(set)),
        None => vec![commands.map(|n| first(n).to_owned()).collect()],
    };
    unknown.notes.extend(paths.into_iter().map(|path| Note {
        reason: reason.clone(),
        path,
        part: part.clone(),
    }));
    Ok(())
}

/// The first argument of a node, which is its name.
pub fn first(node: &KdlNode) -> &str {
    node.get(0).and_then(|name| name.as_string()).unwrap_or("")
}

/// The commands that use a set of flags, directly or through another set.
fn users_of(document: &KdlDocument, set: &str) -> Vec<Vec<String>> {
    let mut sets = vec![set];
    let mut next = 0;
    while let Some(&set) = sets.get(next) {
        let named = document
            .nodes()
            .iter()
            .filter(|n| n.name().value() == "flagset");
        for user in named.filter(|n| n.children().is_some_and(|below| uses(below, &[set]))) {
            if !sets.contains(&first(user)) {
                sets.push(first(user));
            }
        }
        next += 1;
    }
    let mut users = Vec::new();
    find_users(document, &sets, &mut Vec::new(), &mut users);
    users
}

fn find_users(
    document: &KdlDocument,
    sets: &[&str],
    path: &mut Vec<String>,
    users: &mut Vec<Vec<String>>,
) {
    if uses(document, sets) {
        users.push(path.clone());
    }
    for node in document
        .nodes()
        .iter()
        .filter(|n| n.name().value() == "cmd")
    {
        if let Some(below) = node.children() {
            path.push(first(node).into());
            find_users(below, sets, path, users);
            path.pop();
        }
    }
}

fn uses(document: &KdlDocument, sets: &[&str]) -> bool {
    let mut named = document
        .nodes()
        .iter()
        .filter(|n| n.name().value() == "use");
    named.any(|n| {
        let mut names = n.entries().iter().filter_map(|e| e.value().as_string());
        names.any(|name| sets.contains(&name))
    })
}
