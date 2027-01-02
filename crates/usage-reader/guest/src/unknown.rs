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

/// Nodes that take only plain values, among those the reader uses or refuses. Usage does not look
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

/// Nodes that the reader does not use, whatever they hold. `schema` may name another file, which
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
            | ("" | "cmd" | "flag" | "arg", "effect")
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
    /// Command paths at which the upstream selector pass appended a flag.
    pub materialized: HashSet<Vec<String>>,
    /// Whether one is in `config`.
    pub setting: bool,
}

/// Why a part of the file cannot be read as it stands.
#[derive(Clone)]
pub struct Reason {
    /// `Unresolved` if the file has no known meaning there, and `ReaderLimit` at a limit of ours.
    pub class: Class,
    pub says: String,
}

impl Reason {
    fn unknown(word: &str) -> Self {
        Self {
            class: Class::Unresolved,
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
            if let Some(spec) = declarations(&rest, false) {
                break spec;
            }
            // Usage refuses more files than the reader's rules do, such as one that gives a word a
            // value it does not know.
            let reason = match error {
                UsageErr::InvalidInput(message, at, _) => at_line(text, at.offset(), &message),
                error => error.to_string(),
            };
            let message = format!("Usage's own reader does not accept this file: {reason}");
            // The page about sets of flags calls these errors too.
            let sets = ["unknown flagset", "flagset cycle", "a flagset "];
            let class = match sets.iter().any(|error| reason.contains(error)) {
                true => Class::Unresolved,
                false => Class::ReaderLimit,
            };
            return Err(Refusal::new(class, message));
        };
        take_out(&word, document, &mut Vec::new(), &mut rest, &mut found);
        words.push(word);
    };
    unclear(document, &mut Vec::new(), &mut found);
    found.sort_by_key(|(start, ..)| *start);
    let mut unknown = Unknown {
        materialized: inherited_copies(&spec, &rest)?,
        ..Unknown::default()
    };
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

/// Keep invalid values of these words with their owner.
/// Leave the other words, including duplicate checks, to Usage itself.
fn allowed(owner: &str, key: &str, entry: &KdlEntry) -> Option<bool> {
    use usage::SpecFlagAction::{Help, HelpAll, HelpLong, HelpShort, Set, Version};
    let value = entry.value();
    let text = value.as_string();
    Some(match (owner, key) {
        ("arg", "double_dash") => {
            text.is_some_and(|v| v.parse::<usage::SpecDoubleDashChoices>().is_ok())
        }
        ("output", "framing") => text.is_some_and(|v| v.parse::<usage::Framing>().is_ok()),
        ("flag", "count") => value.as_bool().is_some(),
        // Usage keeps the parser private, and exposes the spelling of each action.
        ("flag", "action") => [Set, Help, HelpShort, HelpLong, HelpAll, Version]
            .iter()
            .any(|a| Some(a.as_str()) == text),
        _ => return None,
    })
}

fn invalid_value(key: &str) -> Reason {
    Reason {
        class: Class::Unresolved,
        says: format!("Usage 7.7 does not allow this value for {key}"),
    }
}

/// Blank `word` out of `text` wherever it stands, and keep each place and the nodes around it.
/// Nodes that the reader does not use go too, and nothing in them counts.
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
            // Usage has its own words for a misplaced `prop`.
            Word::Short => {
                SHORT.contains(&parent) && (parent != "default" || above == "prop")
                    || (parent, own) == ("prop", "prop")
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
        if matches!(word, Word::Short)
            && matches!(node.entries(), [value] if value.name().is_none() && allowed(parent, own, value) == Some(false))
        {
            blank_node(text, node);
            found.push((node.span().offset(), around.clone(), invalid_value(own)));
            continue;
        }
        around.push(node);
        let mut seen = HashSet::new();
        for entry in node.entries().iter().rev() {
            let Some(property) = entry.name().map(|name| name.value()) else {
                continue;
            };
            if matches!(word, Word::Short) {
                // KDL gives the last property its value. Do not let a superseded
                // property fail the parse or reappear after blanking the last one.
                let valid = allowed(own, property, entry);
                let superseded = valid.is_some() && !seen.insert(property);
                let metadata = matches!((own, property), ("cmd" | "arg" | "flag", "effect"));
                if superseded || metadata || valid == Some(false) {
                    blank(text, entry.span().offset(), entry.span().len());
                    if !superseded && !metadata {
                        found.push((
                            entry.span().offset(),
                            around.clone(),
                            invalid_value(property),
                        ));
                    }
                    continue;
                }
            }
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
/// tools writes it. With it goes the form to write, where one is clear.
fn odd_form(own: &str, form: &str) -> Option<String> {
    let plain = form.replace('…', "...");
    let in_brackets = |text: &str| {
        text.strip_prefix('<')
            .is_some_and(|rest| rest.ends_with('>'))
            || text
                .strip_prefix('[')
                .is_some_and(|rest| rest.ends_with(']'))
    };
    let once = |text| str::strip_suffix(text, "...").unwrap_or(text);
    let words = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    let usual = if own == "flag" {
        plain
            .split_whitespace()
            .all(|part| match part.chars().next() {
                Some('-') => {
                    !part.contains(['=', '<', '[']) && !part.ends_with(',') && !part.contains(",-")
                }
                Some('<' | '[') => in_brackets(once(part)),
                _ => true,
            })
    } else {
        let names = plain
            .strip_prefix("-- ")
            .unwrap_or(&plain)
            .split_whitespace();
        // Several names of which one holds a space cannot be told from one name.
        let between = if plain.starts_with('<') { "> <" } else { "] [" };
        names.clone().count() > 1 && names.clone().all(in_brackets)
            || in_brackets(once(&plain)) && !words(&plain).contains(between)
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
                class: Class::Unresolved,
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
                    class: Class::ReaderLimit,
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

/// The pinned parser validates selectors for the entire command tree. Its
/// declaration facts are still useful when one choice is inconsistent.
/// Parse a second time with only those annotations withheld. Require an
/// unambiguous location for every restored annotation. Never change a flag,
/// its arity, a command name, an output name or its framing.
fn declarations(text: &str, before_resolution: bool) -> Option<Spec> {
    struct Mark {
        command: Vec<String>,
        output: Option<String>,
        selector: Option<String>,
    }
    // One pass to discover leaf flag shapes. Only declarations at these
    // exact paths may be withheld on the definitive upstream parse.
    enum Selectors<'a> {
        Keep,
        Inspect,
        // Comparing declaration positions only. No marking is restored
        // here, so duplicate siblings remain local to their own command.
        Origins,
        Local(&'a HashSet<Vec<String>>),
    }
    fn visit(
        doc: &KdlDocument,
        path: &mut Vec<String>,
        rest: &mut String,
        marks: &mut Vec<Mark>,
        selectors: &Selectors<'_>,
    ) -> Option<()> {
        let mut commands = HashSet::new();
        let mut outputs = HashSet::new();
        for node in doc.nodes() {
            match node.name().value() {
                "cmd" => {
                    let key = first(node);
                    if key.is_empty()
                        || (!commands.insert(key) && !matches!(selectors, Selectors::Origins))
                    {
                        return None;
                    }
                    if let Some(child) = node.children() {
                        path.push(key.into());
                        visit(child, path, rest, marks, selectors)?;
                        path.pop();
                    }
                }
                "output" => {
                    let name = first(node);
                    if name.is_empty()
                        || (!outputs.insert(name) && !matches!(selectors, Selectors::Origins))
                    {
                        return None;
                    }
                    let mut defaults = node
                        .entries()
                        .iter()
                        .filter(|e| e.name().is_some_and(|k| k.value() == "default"));
                    let Some(entry) = defaults.next() else {
                        continue;
                    };
                    if defaults.next().is_some() {
                        return None;
                    }
                    if entry.value().as_bool()? {
                        blank(rest, entry.span().offset(), entry.span().len());
                        marks.push(Mark {
                            command: path.clone(),
                            output: Some(name.into()),
                            selector: None,
                        });
                    }
                }
                "select" => {
                    match selectors {
                        Selectors::Keep => continue,
                        Selectors::Local(paths) if !paths.contains(path) => continue,
                        _ => {}
                    }
                    if node.entries().len() != 1
                        || node.children().is_some_and(|c| !c.nodes().is_empty())
                        || first(node).is_empty()
                    {
                        return None;
                    }
                    blank_node(rest, node);
                    marks.push(Mark {
                        command: path.clone(),
                        output: None,
                        selector: Some(first(node).into()),
                    });
                }
                _ => {}
            }
        }
        Some(())
    }
    let doc = text.parse::<KdlDocument>().ok()?;
    let mut local = HashSet::new();
    for pass in 0..3 {
        if before_resolution && pass != 1 {
            continue;
        }
        let selectors = match pass {
            0 => Selectors::Keep,
            1 if before_resolution => Selectors::Origins,
            1 => Selectors::Inspect,
            _ => Selectors::Local(&local),
        };
        let mut rest = text.to_owned();
        let mut marks = Vec::new();
        visit(&doc, &mut Vec::new(), &mut rest, &mut marks, &selectors)?;
        if !before_resolution
            && (marks.is_empty() || (pass != 0 && !marks.iter().any(|m| m.selector.is_some())))
        {
            continue;
        }
        let Ok(mut spec) = rest.parse::<Spec>() else {
            continue;
        };
        if before_resolution {
            return Some(spec);
        }
        for mark in marks {
            let mut cmd = &mut spec.cmd;
            for name in &mark.command {
                cmd = cmd.subcommands.get_mut(name)?;
            }
            let (outputs, select) = if mark.command.is_empty() {
                (&mut spec.outputs, &mut spec.select)
            } else {
                (&mut cmd.outputs, &mut cmd.select)
            };
            if let Some(name) = mark.output {
                let output = outputs.iter_mut().find(|o| o.name == name)?;
                output.default = true;
            } else if let Some(name) = mark.selector {
                // Only a local boolean flag on a leaf. Locating a global
                // or inherited selector also involves upstream narrowing.
                if !cmd.subcommands.is_empty() || select.is_some() {
                    if pass == 1 {
                        continue;
                    }
                    return None;
                }
                let bare = name.trim_start_matches('-');
                let mut flags = cmd.flags.iter().filter(|f| {
                    f.long.iter().any(|l| l == bare)
                        || f.short.iter().any(|s| s.to_string() == bare)
                        || f.name == bare
                });
                let local_switch = flags.next().is_some_and(|f| f.arg.is_none() && !f.global)
                    && flags.next().is_none();
                if pass == 1 {
                    if local_switch {
                        local.insert(mark.command);
                    }
                    continue;
                }
                if !local_switch {
                    return None;
                }
                *select = Some(name);
            }
        }
        if pass != 1 {
            return Some(spec);
        }
    }
    None
}

/// Usage 7.7.0 output::materialize appends a narrowed copy of an inherited
/// selector. It belongs to the original declaration for ordering and required
/// flags. Compare against the same parser without selector resolution, so a
/// matching local declaration or flagset expansion stays local.
fn inherited_copies(spec: &Spec, text: &str) -> Result<HashSet<Vec<String>>, Refusal> {
    use usage::SpecCommand;
    fn possible(c: &SpecCommand, inherited: bool) -> bool {
        c.subcommands.values().any(|sub| {
            let selects = inherited || sub.select.is_some();
            selects
                && sub
                    .flags
                    .iter()
                    .any(|f| f.global && f.arg.as_ref().is_some_and(|a| a.choices.is_some()))
                || possible(sub, selects)
        })
    }
    let mut copies = HashSet::new();
    if !possible(&spec.cmd, spec.select.is_some()) {
        return Ok(copies);
    }
    fn compare(
        a: &SpecCommand,
        b: &SpecCommand,
        path: &mut Vec<String>,
        copies: &mut HashSet<Vec<String>>,
    ) -> Option<()> {
        if a.flags.len() != b.flags.len() {
            if a.flags.len() != b.flags.len() + 1
                || !a.flags.last()?.global
                || !a
                    .flags
                    .iter()
                    .map(flag_name)
                    .take(b.flags.len())
                    .eq(b.flags.iter().map(flag_name))
            {
                return None;
            }
            copies.insert(path.clone());
        }
        for (key, sub) in &a.subcommands {
            path.push(sub.name.clone());
            compare(sub, b.subcommands.get(key)?, path, copies)?;
            path.pop();
        }
        Some(())
    }
    let missing = || {
        Refusal::new(
            Class::ReaderLimit,
            "could not locate a selector's original flag declaration".to_owned(),
        )
    };
    let plain = declarations(text, true).ok_or_else(missing)?;
    compare(&spec.cmd, &plain.cmd, &mut Vec::new(), &mut copies).ok_or_else(missing)?;
    Ok(copies)
}
