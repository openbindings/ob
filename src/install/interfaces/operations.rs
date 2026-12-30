//! The operations of a document as commands: their help, and how words become a
//! call. It takes a loaded document and the words that led to it, and does not
//! know how they did.
use super::{ask, bundled::Bundled};
use crate::{
    document_limits, inside, installed_kinds,
    kinds::{BindingCheck, CallEnd, InvocationBindingCheck, Provider},
    service::store as contexts,
    syntax::Usage,
    text,
};
use clap::Command;
use ob_expose::{EXACT, Exposure, Input, Opt, Read, Refusal, Takes};
use openbindings::{Binding, ConformantDocument, Operation};
use openbindings_invocation::{BindingRequest, CancellationToken};
use std::collections::BTreeSet;

/// A document whose operations are commands, and the words that lead to it.
pub(super) struct Place<'a> {
    /// These words, as a person types them after `ob`.
    pub path: String,
    /// How `ob invoke` takes the document, and messages name it.
    pub name: String,
    /// The first line of the list of its commands.
    pub title: String,
    /// Where the document came from, where its name does not say it.
    pub from: Option<String>,
    /// The one operation that the words lead to. None for all of them.
    pub operation: Option<&'a str>,
    pub support: Supported,
}

pub(super) enum Asked {
    Page(String),
    /// The operation, and the values of `--input`.
    Call(Option<String>, Vec<String>),
}

pub(super) fn conformant(bytes: &[u8]) -> Option<ConformantDocument> {
    document_limits::validate(bytes).ok()?.conformant()
}

/// Reads the words after those of the place. `help` is for `ob help <path>`: no
/// word of it, which could also be a command's name, says that it asks. With
/// `asks`, a person at a terminal is asked for what the words leave out.
/// `native` is for a call with --native that has read a document: it can use one
/// that has no commands here.
pub(super) fn command(
    place: &Place,
    document: Option<ConformantDocument>,
    root: &Command,
    words: &[String],
    help: bool,
    (asks, native): (bool, bool),
) -> Result<Asked, Usage> {
    let Place { path, support, .. } = place;
    let invoke = root.find_subcommand("invoke").expect("invoke command");
    let key = place.operation;
    let given = words;
    let (exact, words) = match words {
        [first, rest @ ..] if key.is_none() && first == EXACT => (true, rest),
        _ => (false, words),
    };
    // After either of the two a word names a command, whatever it starts with.
    let (named, words) = match words {
        [first, rest @ ..] if key.is_none() && first == "--" => (true, rest),
        _ => (exact, words),
    };
    let Some(document) = document else {
        let whole = !help
            && match (key, words) {
                (Some(_), []) => true,
                (None, [word]) => named || !like_an_option(word),
                _ => false,
            };
        if native && !whole {
            return Err(refused(
                format!(
                    "ob {path}: with --native, ob cannot read the options or the help of its commands"
                ),
                format!(
                    "ob invoke --native {} <operation> --input <value> gives it an input",
                    text::shell(&place.name)
                ),
            ));
        }
        // ob invoke has what was read here, and says what is wrong with it.
        // It calls nothing, so the words after the command are not missed.
        return Ok(Asked::Call(
            key.or(words.first().map(String::as_str)).map(str::to_owned),
            vec![],
        ));
    };
    // A call asks no more than this: ob invoke has more to go by, such as a
    // context that names the program, and says or asks what is missing.
    let callable = |operation: &Operation| {
        let kind = |binding: &Binding| support.kind(&binding.source().kind()).map(drop);
        usable(operation, kind)
    };
    let limits = document_limits::preparation();
    let own = |written: &str| {
        let written = written.split_once('=').map_or(written, |(name, _)| name);
        own_option(invoke, written).map(|_| written.to_owned())
    };
    let first_of_all = |option: &str| format!("ob's own options go first: ob {option} ... {path}");
    // The one operation, or the one of the group that the first word names.
    let (command, shown, words) = if let Some(key) = key {
        // A document can have the key as an alias by now.
        let now = document.operation_identified_by(key);
        let command = now.and_then(|operation| {
            ob_expose::Command::new(&document, operation.key(), &limits, callable)
        });
        let Some(command) = command else {
            // ob invoke says that the document has no such operation.
            return Ok(Asked::Call(Some(key.to_owned()), vec![]));
        };
        (command.bare_is_no_input(), path.clone(), words)
    } else {
        let lists = format!("ob {path} --help lists the commands");
        // A binding can pass the whole input on, where {} is not no input.
        let exposure = Exposure::new(&document, limits, callable).bare_is_no_input();
        match words.first().map(String::as_str) {
            word if (word.is_none() && help)
                || (matches!(word, Some("--help" | "-h")) && !named) =>
            {
                let exposure = Exposure::new(&document, limits, |o| support.operation(o));
                return Ok(Asked::Page(listing(place, invoke, &exposure)));
            }
            None => return Err(refused(format!("ob {path} needs a command"), lists)),
            Some(word) if !named && like_an_option(word) => {
                let message = format!("ob {path} takes only {EXACT} before the command");
                let hint = match own(word) {
                    Some(option) => first_of_all(&option),
                    None if exposure.command(word).is_some() => {
                        format!("{word} is also a command: ob {path} {}", typed(word))
                    }
                    None => format!("a command's own options follow it: ob {path} <command> ..."),
                };
                return Err(refused(message, hint));
            }
            Some(word) => {
                let command = match exact {
                    true => exposure.exact(word),
                    false => exposure.command(word),
                };
                let Some(command) = command else {
                    let refusal = exposure.read(given).err();
                    let refusal = refusal.map_or(String::new(), |refusal| refusal.to_string());
                    let hint = of_ob(root, word, &place.name).unwrap_or(lists);
                    return Err(refused(format!("ob {path}: {refusal}"), hint));
                };
                (command, format!("{path} {}", typed(word)), &words[1..])
            }
        }
    };
    let key = command.entry.key.clone();
    let read = if help {
        Ok(Read::Help(key.clone()))
    } else if asks {
        ask::read(place.from.as_deref(), &shown, &command, words)
    } else {
        command.read(words)
    };
    match read {
        Ok(Read::Help(_)) => {
            let shown = match place.operation {
                Some(_) => shown,
                None => format!("{path} {}", typed(&command.entry.name)),
            };
            let command =
                ob_expose::Command::new(&document, &key, &limits, |o| support.operation(o))
                    .unwrap_or(command)
                    .bare_is_no_input();
            let used = support.used(&document, &key);
            Ok(Asked::Page(page(place, &shown, &command, used.as_ref())))
        }
        Ok(Read::Call(key, input)) => {
            let inputs = match input {
                Input::None => vec![],
                Input::Value(value) => vec![value.text().to_string()],
                Input::Structured(words) => words,
            };
            Ok(Asked::Call(Some(key), inputs))
        }
        // ob invoke gives the reason, and the way out where there is one.
        Err(Refusal::Unavailable(_)) => Ok(Asked::Call(Some(key), vec![])),
        Err(refusal) => {
            let misplaced = match &refusal {
                Refusal::Option(option, _) => own(&format!("--{option}")),
                _ => None,
            };
            let hint = match misplaced {
                Some(option) => first_of_all(&option),
                None => format!("ob {shown} --help shows its options"),
            };
            Err(refused(format!("ob {shown}: {refusal}"), hint))
        }
    }
}

/// The option of a call that ob has under this name. The input is the
/// operation's, so it is none of ob's here.
pub(super) fn own_option<'a>(invoke: &'a Command, written: &str) -> Option<&'a clap::Arg> {
    (invoke.get_arguments())
        .find(|option| match written.strip_prefix("--") {
            Some(long) => option.get_long() == Some(long),
            None => (written.chars().nth(1)).is_some_and(|c| option.get_short() == Some(c)),
        })
        .filter(|option| option.get_id() != "input")
}

/// Whether one of an operation's bindings can be called, or why none can.
pub(super) fn usable(
    operation: &Operation,
    callable: impl Fn(&Binding) -> Result<(), String>,
) -> Result<(), String> {
    let mut reasons: Vec<String> = vec![];
    for binding in operation.bindings() {
        match callable(&binding) {
            Ok(()) => return Ok(()),
            Err(reason) if reasons.contains(&reason) => {}
            Err(reason) => reasons.push(reason),
        }
    }
    if reasons.is_empty() {
        reasons.push("the document has no binding for it".into());
    }
    Err(reasons.join("; "))
}

/// What ob can say of a binding without starting or asking anything.
pub(super) struct Supported {
    /// The document as the context store looks it up.
    key: String,
    /// The one that comes with this ob and is this document.
    shipped: Option<&'static Bundled>,
    pub builtins: crate::kinds::Registry,
    /// A delegate that takes calls may support any kind, and only a call asks
    /// it.
    delegates: bool,
}
impl Supported {
    pub fn new(key: String, shipped: Option<&'static Bundled>) -> Self {
        Self {
            key,
            shipped,
            builtins: installed_kinds::builtins(),
            delegates: crate::install::resolve::may_invoke(),
        }
    }
    /// ob's own support for a kind. None where a delegate may have it instead.
    fn kind(&self, kind: &str) -> Result<Option<&Provider>, String> {
        if self.delegates {
            return Ok(None);
        }
        let provider = self.builtins.for_invoke(kind);
        let none = || {
            let kind = text::excerpt(kind);
            format!("this ob does not support the kind {kind}")
        };
        provider.map(Some).ok_or_else(none)
    }
    /// The same, and what the kind says of the binding itself. Context can
    /// change some of what it says, and that is no reason here.
    pub fn binding(&self, binding: &Binding) -> Result<(), String> {
        let Some(provider) = self.kind(&binding.source().kind())? else {
            return Ok(());
        };
        let check = provider.check_invocation_binding(binding.document(), binding.key(), None);
        match check {
            InvocationBindingCheck::Checked(BindingCheck::Problem(problem))
            | InvocationBindingCheck::Refused(BindingCheck::Problem(problem)) => {
                Err(problem.message().to_owned())
            }
            InvocationBindingCheck::Checked(BindingCheck::Uncallable(why))
            | InvocationBindingCheck::Refused(BindingCheck::Uncallable(why)) => {
                Err(match &why.problem {
                    Some(problem) => problem.message().to_owned(),
                    None => why.reason,
                })
            }
            // A Usage file may be unread because of the others: a call reads its
            // own alone, and only then is a program known.
            InvocationBindingCheck::Checked(BindingCheck::NotChecked(_))
            | InvocationBindingCheck::Refused(BindingCheck::NotChecked(_)) => Ok(()),
            InvocationBindingCheck::Checked(BindingCheck::Met)
            | InvocationBindingCheck::Refused(BindingCheck::Met)
            | InvocationBindingCheck::NeedsContext { .. } => self.program(provider, binding),
        }
    }
    /// The same of an operation, which one such binding is enough for.
    pub fn operation(&self, operation: &Operation) -> Result<(), String> {
        usable(operation, |binding| self.binding(binding))
    }
    /// The input members that some binding ob can call uses, or none where one
    /// uses all of them, ob cannot tell, or there is no such binding.
    fn used(&self, document: &ConformantDocument, key: &str) -> Option<BTreeSet<String>> {
        let mut all: Option<BTreeSet<String>> = None;
        for binding in document.operation(key)?.bindings() {
            if self.binding(&binding).is_ok() {
                let provider = self.kind(&binding.source().kind()).ok()??;
                all.get_or_insert_default()
                    .extend(provider.used_input(&binding)?);
            }
        }
        all
    }
    /// Whether the program of a binding that runs one is there. This ob is,
    /// and context stored for the source may name another file.
    fn program(&self, provider: &Provider, binding: &Binding) -> Result<(), String> {
        let source = binding.source();
        if !provider.runs_program(source.value().get("data"))
            || self
                .shipped
                .is_some_and(|bundled| bundled.is_run_by(&source) && inside::file().is_some())
            || contexts::may_hold(&self.key, &source)
        {
            return Ok(());
        }
        let request = BindingRequest::new(binding.document().clone(), binding.key());
        let end = CallEnd::Preflight(&request, &CancellationToken::new());
        provider.explain(end, None).words.map_or(Ok(()), Err)
    }
}

/// A refusal of words, which quotes them.
pub(super) fn refused(message: String, hint: String) -> Usage {
    Usage {
        message: text::visible(&message).into_owned(),
        hint: Some(text::visible(&hint).into_owned()),
    }
}
/// What to type for a command of ob, where a person gave its name after the
/// document.
fn of_ob(root: &Command, word: &str, document: &str) -> Option<String> {
    let first = root.find_subcommand(word)?.get_positionals().next();
    let rest = match first.is_some_and(|first| first.get_id() == "obi") {
        true => text::shell(document),
        false => "--help".into(),
    };
    Some(format!(
        "{word} is a command of ob, which goes first: ob {word} {rest}"
    ))
}

/// Whether a word in a command's place is read as an option.
fn like_an_option(word: &str) -> bool {
    word.starts_with('-') && word.len() > 1
}
/// The name of a command as a person types it after an interface's path.
pub(super) fn typed(name: &str) -> String {
    let dashes = if like_an_option(name) { "-- " } else { "" };
    format!("{dashes}{}", text::shell(name))
}

/// The first line of a text the document's author wrote, as one line of a
/// page: nothing in it reaches the terminal raw, or makes a second line.
pub(crate) fn line(description: Option<&str>) -> String {
    const LONG: usize = 100;
    let first = (description.unwrap_or_default().lines())
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default();
    match first.char_indices().nth(LONG) {
        Some((end, _)) => format!("{}...", text::visible(&first[..end])),
        None => text::visible(first).into_owned(),
    }
}

fn listing(place: &Place, invoke: &Command, exposure: &Exposure) -> String {
    let path = text::visible(&place.path);
    let mut page = format!("{}\n", place.title);
    if let Some(from) = &place.from {
        page.push_str(&format!("{from}\n"));
    }
    page.push_str(&format!(
        "\nUsage: ob [ob's options] {path} [{EXACT}] <command> [options]\n"
    ));
    let (can, cannot): (Vec<_>, Vec<_>) =
        (exposure.entries().iter()).partition(|entry| entry.unavailable.is_none());
    for (heading, entries) in [("Commands", can), ("Commands ob cannot call", cannot)] {
        if entries.is_empty() {
            continue;
        }
        page.push_str(&format!("\n{heading}:\n"));
        let rows = entries.into_iter().map(|entry| {
            let names: Vec<_> = std::iter::once(&entry.name)
                .chain(entry.aliases.iter().filter(|alias| **alias != entry.name))
                .map(|name| text::visible(&typed(name)).into_owned())
                .collect();
            let mut said = match &entry.unavailable {
                Some(reason) => text::visible(reason).into_owned(),
                None => line(entry.description.as_deref()),
            };
            if entry.deprecated {
                said = format!("(deprecated) {said}");
            }
            vec![format!("  {}", names.join(", ")), said]
        });
        page.push_str(&rows_of(rows.collect()));
    }
    let own: Vec<_> = (invoke.get_arguments())
        .filter_map(|option| option.get_long())
        .filter(|option| !matches!(*option, "input" | "native") && !option.starts_with("native-"))
        .map(|option| format!("--{option}"))
        .collect();
    page.push_str(
        "\nBefore the command:
  --exact   Take the name only as an operation's exact key or alias. Use it in
            scripts: a changed interface may give a spelled name to another
            operation.\n",
    );
    page.push_str(&format!(
        "\nob's options go first, and 'ob invoke --help' describes them:\n  {}\n\nRun 'ob {path} <command> --help' for the options of a command.\n",
        own.join(", ")
    ));
    page
}

/// `used` holds the input members that a call uses, if ob can tell.
fn page(
    place: &Place,
    shown: &str,
    command: &ob_expose::Command,
    used: Option<&BTreeSet<String>>,
) -> String {
    let entry = &command.entry;
    let mut page = match line(entry.description.as_deref()) {
        described if described.is_empty() => text::visible(&entry.name).into_owned(),
        described => described,
    };
    page.push_str(&format!(
        "\n\nUsage: ob [ob's options] {} [options]\n\nIt calls {} of {}.\n",
        text::visible(shown),
        text::visible(&crate::json::quoted(&entry.key)),
        text::name(&place.name)
    ));
    if let Some(from) = &place.from {
        page.push_str(&format!("{from}\n"));
    }
    if entry.deprecated {
        page.push_str("\nIts author advises against using it.\n");
    }
    if let Some(reason) = &entry.unavailable {
        page.push_str(&format!("\nob cannot call it: {}\n", text::visible(reason)));
    }
    if let Some(reason) = &command.unread {
        page.push_str(&format!(
            "\nob cannot read what its input takes, so only --input gives one: {}\n",
            text::visible(reason)
        ));
    }
    let mut rows = Vec::new();
    let mut without = Vec::new();
    let (members, below) = command.two_levels(None);
    let cut = members.cut || below.iter().any(|below| below.cut);
    without.extend(members.others);
    for (option, below) in members.options.iter().zip(&below) {
        let unused = used.is_some_and(|used| !used.contains(&option.exact));
        rows.push(row(option, unused));
        rows.extend(below.options.iter().map(|below| row(below, unused)));
    }
    rows.push(vec![
        "      --input <value>".into(),
        "The whole input as JSON, @FILE or -, in place of the options above".into(),
    ]);
    page.push_str("\nOptions:\n");
    page.push_str(&rows_of(rows));
    let bare = matches!(command.read(&[]), Ok(Read::Call(_, Input::None)));
    if bare && !(members.options.is_empty() && without.is_empty()) {
        page.push_str(&format!(
            "\nWithout options the call has no input. --input {} gives an empty object.\n",
            text::shell("{}")
        ));
    }
    if cut {
        page.push_str("\nThere are more options than these, and each of them works.\n");
    }
    if !without.is_empty() {
        let names: Vec<_> = (without.iter())
            .map(|(name, required)| {
                let required = if *required { " (required)" } else { "" };
                format!("{}{required}", crate::json::quoted(name))
            })
            .collect();
        page.push_str(&format!(
            "\nOnly --input can give {}.\n",
            text::series(&names, "and")
        ));
    }
    page
}

pub(super) fn row(option: &Opt, unused: bool) -> Vec<String> {
    let takes = match option.takes {
        Takes::Boolean if !option.many => "[=true|false]",
        Takes::Boolean => " <true|false>",
        Takes::Text => " <text>",
        Takes::TextOrNumber => " <text or number>",
        Takes::Number => " <number>",
        Takes::Json => " <json>",
    };
    let mut notes = Vec::new();
    if option.required {
        notes.push("required".to_owned());
    }
    if unused {
        notes.push("a call does not use it".into());
    }
    if option.deprecated {
        notes.push("deprecated".into());
    }
    if option.many {
        notes.push("repeat for each item".into());
    }
    if option.members {
        notes.push("or the options below it".into());
    }
    if !option.choices.is_empty() && option.takes != Takes::Boolean {
        let (choices, more) = crate::output::shown_items(&option.choices);
        let more = if more > 0 { ", ..." } else { "" };
        notes.push(format!("such as {}{more}", choices.join(", ")));
    }
    if let Some(default) = &option.default {
        notes.push(format!(
            "default {}, which ob does not send",
            default.text()
        ));
    }
    let mut said = line(option.description.as_deref());
    if !notes.is_empty() {
        let gap = if said.is_empty() { "" } else { " " };
        said = format!("{said}{gap}({})", text::visible(&notes.join("; ")));
    }
    vec![
        format!("      --{}{takes}", text::visible(&option.name)),
        said,
    ]
}

/// Two columns, with nothing after an empty second one.
pub(in crate::install) fn rows_of(rows: Vec<Vec<String>>) -> String {
    let table = crate::install::table(&rows, &[]);
    (table.lines())
        .map(|line| format!("{}\n", line.trim_end()))
        .collect()
}
