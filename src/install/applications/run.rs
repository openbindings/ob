//! The commands of registered interfaces. The words a person gives are
//! looked up once, here, among the accepted paths. A call then becomes the
//! words of the compiled `ob invoke` it stands for, which knows no paths, so
//! there is one way to call, and each of ob's own options, messages and exit
//! statuses is that command's. Help and refusals are given here, and need no
//! more than the document.
use super::{
    Registration, Store, Taken, Unreadable, argument, ask, bundled,
    commands::{leads, registered},
    exactly,
    exposure::{Address, Exposure as Exposed},
    former::Names,
    key_of, names,
    paths::{self, Path},
    review::{Command as Called, Through, Unoffered, Use, Version},
    store::Facts,
};
use crate::{
    commands, document_limits, inside, installed_kinds,
    kinds::{
        BindingCheck, CallEnd, InvocationBindingCheck, KeptContext, Provider, Recalled, Registry,
    },
    service::{carry::Stored, prompt, store as contexts},
    syntax::Usage,
    text,
};
use clap::Command;
use ob_expose::{Candidate, EXACT, Exposure, Input, Opt, Read, Refusal, Takes};
use openbindings::{Binding, ConformantDocument, JsonValue, Operation};
use openbindings_invocation::{BindingRequest, CancellationToken};
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
};

/// What ob's words are, once those of an application are read.
pub(crate) enum Words {
    /// Words for ob's own commands.
    Ob(Vec<OsString>),
    /// Words of `ob invoke` for a registered interface's own command, and the
    /// document that they were read with, or why ob could not read it.
    Call(Vec<OsString>, Option<Box<Taken>>),
    /// Help to print.
    Page(String),
    /// No command. `invoke` holds the words of `ob invoke` as far as they
    /// were read, which say how to report it.
    Refused { usage: Usage, invoke: Vec<String> },
}

/// Finds the command of an application that ob's words name.
pub(crate) fn words(root: &Command, args: Vec<OsString>) -> Words {
    among(root, args, applications)
}
/// What ob can read of the applications, and why it cannot read another.
type Applications = (Vec<Facts>, Option<Unread>);
struct Unread {
    why: String,
    /// The names whose records a restore leaves alone: one that ob cannot open
    /// may be whole, and one may be a person's own.
    left_alone: Vec<String>,
}
impl Unread {
    fn of(why: String) -> Self {
        let left_alone = vec![];
        Self { why, left_alone }
    }
}
fn among(root: &Command, args: Vec<OsString>, applications: fn() -> Applications) -> Words {
    let given: Vec<String> = (args.iter().skip(1))
        .map(|word| word.to_string_lossy().into_owned())
        .collect();
    let short = given == ["-h"];
    if short || given.is_empty() || given == ["--help"] || given == ["help"] {
        let (all, unread) = applications();
        return match root_page(root, short, &all, unread.map(|unread| unread.why)) {
            Some(page) => Words::Page(page),
            None => Words::Ob(args),
        };
    }
    let own = root.find_subcommand("invoke").expect("invoke command");
    let (options, named) = given.split_at(own_options(own, &given).min(given.len()));
    let known = |word: &String| root.find_subcommand(word).is_some();
    let (help, named) = after_help(options, named);
    let Some(first) = named.first() else {
        return Words::Ob(args);
    };
    if paths::fixed(first) || !names::shaped(first) {
        return Words::Ob(args);
    }
    let mut invoke = vec!["invoke".to_owned()];
    invoke.extend_from_slice(options);
    let refused = |message: String, hint: String| Usage {
        message: text::visible(&message).into_owned(),
        hint: Some(text::visible(&hint).into_owned()),
    };
    let (all, unread) = applications();
    let asked = match find(&all, named) {
        Found::Nothing => {
            let idle =
                |facts: &&Facts| facts.registration.name == *first && facts.exposures.is_empty();
            if !known(first) && !paths::kept(first) && all.iter().any(|facts| idle(&facts)) {
                let usage = refused(
                    format!("app:{first} is registered, but it has no commands"),
                    format!(
                        "ob runtime expose {first} --at {first} gives it one for each operation"
                    ),
                );
                return Words::Refused { usage, invoke };
            }
            let advised = |(words, _): &(&str, _)| words.split(' ').next() == Some(first);
            // Its record may be gone, or may never have been there.
            if !known(first)
                && let Some((bundled, path)) = bundled::leading(named)
                && !(unread.iter().flat_map(|unread| &unread.left_alone))
                    .any(|name| name == bundled.name)
                && !(all.iter().map(|facts| &facts.registration))
                    .any(|its| its.name == bundled.name && its.origin != bundled.origin())
            {
                let mut message = format!(
                    "ob has no {path} command. The {} that comes with ob starts with one",
                    argument(bundled.name)
                );
                if let Some(Unread { why, .. }) = unread {
                    message.push_str(&format!(". Of those registered, {why}"));
                }
                let hint = format!("ob runtime restore {} registers that one", bundled.name);
                let usage = refused(message, hint);
                return Words::Refused { usage, invoke };
            }
            return match unread {
                // A command ob gained since may be an application's here.
                Some(Unread { why, .. })
                    if !paths::kept(first) && !crate::REMOVED.iter().any(advised) =>
                {
                    let message = if known(first) {
                        format!("ob {first} may be the command of a registered interface: {why}")
                    } else {
                        format!("ob has no {first} command that it can read: {why}")
                    };
                    let hint =
                        "ob runtime list shows each registered interface and what is wrong".into();
                    let usage = refused(message, hint);
                    Words::Refused { usage, invoke }
                }
                _ => Words::Ob(args),
            };
        }
        Found::Above(count) => {
            let path = named[..count].join(" ");
            let next = named.get(count).map(String::as_str);
            if help || matches!(next, Some("--help" | "-h")) {
                return Words::Page(below(&all, &named[..count]));
            }
            let message = match next {
                Some(next) if !next.starts_with('-') => {
                    format!("ob {path} has no command {}", crate::json::quoted(next))
                }
                _ => format!("ob {path} needs a command"),
            };
            Err(refused(
                message,
                format!("ob {path} --help lists the commands"),
            ))
        }
        Found::Two(one, two) => Err(refused(
            format!(
                "ob {} leads to {}, and ob {} to {}, so ob runs neither",
                one.1.address,
                leads(one.1.operation.as_deref(), &one.0.registration.name),
                two.1.address,
                leads(two.1.operation.as_deref(), &two.0.registration.name),
            ),
            format!(
                "ob runtime unexpose {} --at {} removes the first",
                one.0.registration.name,
                text::shell(&one.1.address.to_string())
            ),
        )),
        Found::One(facts, exposed) => {
            let after = &named[exposed.address.words().len()..];
            if args.iter().any(|word| word.to_str().is_none()) {
                let path = &exposed.address;
                Err(Usage::named(
                    "an argument is not valid Unicode",
                    &format!("ob {path}"),
                ))
            } else {
                let taken = Taken::by(&exactly(&facts.registration));
                let bytes = taken.as_ref().and_then(Taken::document);
                if bytes.is_some_and(|bytes| !facts.registration.is_of(bytes)) {
                    // An update was accepted since the paths were read, and it
                    // may have changed them.
                    return among(root, args, applications);
                }
                let document = bytes.and_then(conformant);
                let asks = prompt::interactive() && !options.iter().any(|it| it == "--no-input");
                command(facts, document, exposed, own, after, help, asks)
                    .map(|asked| (asked, exactly(&facts.registration), taken))
            }
        }
    };
    match asked {
        Err(usage) => Words::Refused { usage, invoke },
        Ok((Asked::Page(page), ..)) => Words::Page(page),
        Ok((Asked::Call(operation, inputs), registration, taken)) => {
            invoke.extend(inputs.iter().map(|input| format!("--input={input}")));
            // What follows is a name, whatever it starts with.
            invoke.extend(["--".to_owned(), registration]);
            invoke.extend(operation);
            let program = args.into_iter().take(1);
            Words::Call(
                program
                    .chain(invoke.into_iter().map(OsString::from))
                    .collect(),
                taken.map(Box::new),
            )
        }
    }
}

/// ob help <command> is ob <command> --help, as it is for ob's own: whether
/// the words ask so, and those that name the command. A command that ob gained
/// later may be a person's here, so it is looked up as a call of it is.
fn after_help<'a>(options: &[String], named: &'a [String]) -> (bool, &'a [String]) {
    let ours = |word: &String| paths::fixed(word) || commands::topic(word).is_some();
    match named {
        [first, rest @ ..]
            if options.is_empty() && first == "help" && !rest.first().is_some_and(ours) =>
        {
            (true, rest)
        }
        _ => (false, named),
    }
}

/// What can stand in place of `last` after the words `before` it, from the
/// paths and the documents that help and a call read, and whether a word of
/// ob's own can stand there too. It asks no service and no program, and what
/// ob cannot read gives no word.
pub(crate) fn complete(root: &Command, before: &[String], last: &str) -> (Vec<Candidate>, bool) {
    let own = root.find_subcommand("invoke").expect("invoke command");
    let at = own_options(own, before);
    if at > before.len() {
        // The value of one of ob's own options.
        return (vec![], false);
    }
    let (options, named) = before.split_at(at);
    let (help, named) = after_help(options, named);
    let first = named.first();
    if first.is_some_and(|first| paths::fixed(first) || !names::shaped(first)) {
        return (vec![], true);
    }
    let (all, _) = applications();
    match find(&all, named) {
        Found::Nothing if first.is_some() => return (vec![], true),
        Found::Nothing => {}
        Found::Above(count) if count == named.len() => {}
        Found::Above(_) | Found::Two(..) => return (vec![], false),
        Found::One(facts, exposed) => {
            let mut words = named[exposed.address.words().len()..].to_vec();
            words.push(last.to_owned());
            return (within(facts, exposed, words, help), false);
        }
    }
    let mut next = BTreeMap::new();
    for (facts, exposed) in every(&all) {
        let path = exposed.address.words();
        if path.starts_with(named) && !paths::fixed(&path[0]) {
            let word = &path[named.len()];
            let ends = path.len() == named.len() + 1;
            let leads = ends.then(|| leads(exposed.operation.as_deref(), &facts.registration.name));
            next.insert(word.clone(), leads);
        }
    }
    let next = (next.into_iter())
        .filter(|(word, _)| word.starts_with(last))
        .map(|(word, description)| Candidate { word, description });
    (next.collect(), first.is_none())
}
/// The same after an accepted path. A command that ob cannot call is offered
/// too, as the listing names it.
fn within(
    facts: &Facts,
    exposed: &Exposed<Path>,
    words: Vec<String>,
    help: bool,
) -> Vec<Candidate> {
    let group = exposed.operation.is_none();
    // Help takes the command's name and nothing after it.
    let before_name = |word: &&String| *word == EXACT || *word == "--";
    let before = words.iter().take_while(before_name).count();
    if help && !(group && words.len() <= before + 1) {
        return vec![];
    }
    let taken = Taken::by(&exactly(&facts.registration));
    let Some(document) = taken
        .as_ref()
        .and_then(Taken::document)
        .and_then(conformant)
    else {
        return vec![];
    };
    let limits = document_limits::preparation();
    let any = |_: &Operation| Ok(());
    match &exposed.operation {
        Some(key) => ob_expose::Command::new(&document, key, &limits, any)
            .map_or_else(Vec::new, |command| command.complete(&words)),
        None => Exposure::new(&document, limits, any).complete(&words),
    }
}

fn applications() -> Applications {
    let store = match Store::read() {
        Ok(Some(store)) => store,
        Ok(None) => return (vec![], None),
        Err(problem) => return (vec![], Some(Unread::of(problem.message))),
    };
    let (mut all, mut unread) = (vec![], None);
    match store.all(|_| ()) {
        Err(problem) => unread = Some(Unread::of(problem.message)),
        Ok(found) => {
            for (name, facts) in found {
                match facts {
                    Ok(facts) => all.push(facts),
                    Err(why) => {
                        let reason = why.reason(&store.path(&name));
                        let unread = unread.get_or_insert_with(|| Unread::of(String::new()));
                        unread.why = reason;
                        if !matches!(why, Unreadable::Invalid)
                            || store.is_a_persons(&name) == Some(true)
                        {
                            unread.left_alone.push(name);
                        }
                    }
                }
            }
        }
    }
    (all, unread)
}

type Accepted<'a> = (&'a Facts, &'a Exposed<Path>);
fn every(all: &[Facts]) -> impl Iterator<Item = Accepted<'_>> {
    (all.iter()).flat_map(|facts| facts.exposures.iter().map(move |exposed| (facts, exposed)))
}
enum Found<'a> {
    Nothing,
    /// The first words, this many of them, stand above longer paths.
    Above(usize),
    One(&'a Facts, &'a Exposed<Path>),
    /// Two that ob would not have accepted together. Which one a person
    /// means is not for ob to say.
    Two(Accepted<'a>, Accepted<'a>),
}
fn find<'a>(all: &'a [Facts], words: &[String]) -> Found<'a> {
    let Some(one) = every(all).find(|(_, exposed)| words.starts_with(exposed.address.words()))
    else {
        let shared = |(_, exposed): Accepted| {
            let path = exposed.address.words().iter();
            path.zip(words).take_while(|(one, two)| one == two).count()
        };
        return match every(all).map(shared).max() {
            None | Some(0) => Found::Nothing,
            Some(count) => Found::Above(count),
        };
    };
    let other = every(all).find(|(_, exposed)| {
        !std::ptr::eq(*exposed, one.1) && exposed.address.overlaps(&one.1.address)
    });
    match other {
        Some(two) => Found::Two(one, two),
        None => Found::One(one.0, one.1),
    }
}

/// ob's own page with the commands of applications, where there are any.
fn root_page(root: &Command, short: bool, all: &[Facts], unread: Option<String>) -> Option<String> {
    let mut end = String::new();
    if every(all).next().is_some() {
        let paths = paths_of(every(all));
        end = format!("\nCommands of registered interfaces:\n{paths}");
    }
    if let Some(why) = unread {
        let why = text::visible(&why);
        end.push_str(&format!("\nob cannot tell every command: {why}\n"));
    }
    if end.is_empty() {
        return None;
    }
    let page = if short {
        commands::root_summary()
    } else {
        root.clone().render_long_help().to_string()
    };
    Some(format!("{}\n{end}", replaced(root, page.trim_end(), all)))
}
/// ob's own page, where the row of each command that ob gained later says that
/// a person's runs in its place, if one does, and how to have ob's.
fn replaced(root: &Command, page: &str, all: &[Facts]) -> String {
    let mut taken: BTreeMap<&str, Vec<Accepted>> = BTreeMap::new();
    for one in every(all) {
        let first = &one.1.address.words()[0];
        if !paths::fixed(first) && root.find_subcommand(first).is_some() {
            taken.entry(first).or_default().push(one);
        }
    }
    let mut shown = String::new();
    let mut lines = page.lines().peekable();
    while let Some(line) = lines.next() {
        shown.push_str(line);
        shown.push('\n');
        let row = line.strip_prefix("  ").and_then(|row| row.split_once("  "));
        // The commands come before the topics, which can have the same names.
        let Some(yours) = row.and_then(|(name, _)| taken.remove(name)) else {
            continue;
        };
        while let Some(more) = lines.next_if(|line| line.starts_with("   ")) {
            shown.push_str(more);
            shown.push('\n');
        }
        let note = match &yours[..] {
            [(facts, exposed)] => format!(
                "yours takes its place; ob runtime unexpose {} --at {} frees it",
                facts.registration.name,
                text::shell(&exposed.address.to_string())
            ),
            _ => "yours take its place; ob runtime unexpose frees it once it has taken each away"
                .to_owned(),
        };
        shown.push_str(&format!("{:16}{note}\n", ""));
    }
    shown.truncate(shown.trim_end().len());
    shown
}
fn below(all: &[Facts], above: &[String]) -> String {
    let path = above.join(" ");
    let found = every(all).filter(|(_, exposed)| exposed.address.words().starts_with(above));
    format!(
        "Commands of registered interfaces\n\nUsage: ob [ob's options] {path} <command> [options]\n\nCommands:\n{}\nRun 'ob {path} <command> --help' for the options of a command.\n",
        paths_of(found)
    )
}
fn paths_of<'a>(found: impl Iterator<Item = Accepted<'a>>) -> String {
    let mut rows: Vec<_> = found
        .map(|(facts, exposed)| {
            let leads = leads(exposed.operation.as_deref(), &facts.registration.name);
            vec![format!("  {}", exposed.address), line(Some(&leads))]
        })
        .collect();
    rows.sort();
    rows_of(rows)
}

/// How many words from the first on are ob's own options for a call and their
/// values, more than there are where the last one still lacks its value. Any
/// other option ends them, and ob's own parser judges it.
fn own_options(invoke: &Command, given: &[String]) -> usize {
    let mut at = 0;
    while let Some(word) = given.get(at).filter(|word| word.starts_with('-')) {
        let (written, attached) = match word.split_once('=') {
            Some((written, _)) => (written, true),
            None => (word.as_str(), false),
        };
        let Some(own) = own_option(invoke, written) else {
            break;
        };
        at += 1;
        let short = !written.starts_with("--");
        if own.get_action().takes_values() && !attached && !(short && written.len() > 2) {
            at += own.get_num_args().map_or(1, |number| number.max_values());
        }
    }
    at
}
/// The option of a call that ob has under this name. The input is the
/// operation's, so it is none of ob's here.
fn own_option<'a>(invoke: &'a Command, written: &str) -> Option<&'a clap::Arg> {
    (invoke.get_arguments())
        .find(|option| match written.strip_prefix("--") {
            Some(long) => option.get_long() == Some(long),
            None => (written.chars().nth(1)).is_some_and(|c| option.get_short() == Some(c)),
        })
        .filter(|option| option.get_id() != "input")
}

enum Asked {
    Page(String),
    /// The operation, and the values of `--input`.
    Call(Option<String>, Vec<String>),
}

pub(super) fn conformant(bytes: &[u8]) -> Option<ConformantDocument> {
    document_limits::validate(bytes).ok()?.conformant()
}

/// The exact key of an operation of a document, and why ob cannot call it if
/// it cannot.
pub(super) fn operation(
    registration: &Registration,
    bytes: &[u8],
    wanted: &str,
) -> Option<(String, Option<String>)> {
    let document = conformant(bytes)?;
    let key = document.operation_identified_by(wanted)?.key().to_owned();
    let supported = Supported::new(registration);
    let command = ob_expose::Command::new(
        &document,
        &key,
        &document_limits::preparation(),
        |operation| supported.operation(operation),
    )?;
    Some((key, command.entry.unavailable))
}

/// What each word that names an operation below a path leads to. A key or an
/// alias goes before the way that ob spells another operation.
pub(super) fn named(document: &ConformantDocument) -> Names {
    let limits = document_limits::preparation();
    let commands = Exposure::new(document, limits, |_| Ok(()));
    let entries = || commands.entries().iter().enumerate();
    let spelled = entries().map(|(at, entry)| (&entry.name, at));
    let exact = entries().flat_map(|(at, entry)| {
        let names = std::iter::once(&entry.key).chain(&entry.aliases);
        names.map(move |name| (name, at))
    });
    let leads: BTreeMap<_, _> = spelled.chain(exact).collect();
    let mut names = vec![vec![]; commands.entries().len()];
    for (name, at) in leads {
        names[at].push(name.clone());
    }
    let keys = commands.entries().iter().map(|entry| entry.key.clone());
    keys.zip(names).collect()
}

/// The commands of a registration as an OBI for others, and what it leaves out.
/// The kind's own reader has the last word on it. Nothing is called or asked.
pub(super) fn described(
    registration: &Registration,
    exposures: &[Exposed<Path>],
    bytes: &[u8],
) -> Result<(ConformantDocument, Vec<String>), String> {
    let document = conformant(bytes).ok_or("its document cannot be read")?;
    let supported = Supported::new(registration);
    let limits = document_limits::preparation();
    let commands = Exposure::new(&document, limits, |operation| {
        supported.operation(operation)
    })
    .bare_is_no_input();
    let mounts = exposures.iter().map(|exposed| ob_expose::Mount {
        words: exposed.address.words(),
        operation: exposed.operation.as_deref(),
    });
    let told = commands.describe("ob", &mounts.collect::<Vec<_>>())?;
    for source in told.document.sources().into_iter().flatten() {
        let data = source.data();
        let data = data.as_ref().map(JsonValue::view);
        let file = ob_usage::document(data).map_err(|refusal| refusal.message)?;
        let cli = ob_usage::read(file.as_bytes()).map_err(|refusal| refusal.message)?;
        for binding in told.document.bindings().into_iter().flatten() {
            let data = binding.data();
            ob_usage::Binding::new(&cli, data.as_ref().map(JsonValue::view))
                .map_err(|refusal| refusal.message)?;
        }
    }
    Ok((told.document, told.left_out))
}

/// Reads the words after an accepted path. `help` is for `ob help <path>`: no
/// word of it, which could also be a command's name, says that it asks. With
/// `asks`, a person at a terminal is asked for what the words leave out.
fn command(
    facts: &Facts,
    document: Option<ConformantDocument>,
    exposed: &Exposed<Path>,
    invoke: &Command,
    words: &[String],
    help: bool,
    asks: bool,
) -> Result<Asked, Usage> {
    let path = &exposed.address;
    let key = exposed.operation.as_ref();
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
        // ob invoke has what was read here, and says what is wrong with it.
        // It calls nothing, so the words after the command are not missed.
        return Ok(Asked::Call(key.or(words.first()).cloned(), vec![]));
    };
    let supported = Supported::new(&facts.registration);
    // A call asks no more than this: ob invoke has more to go by, such as a
    // context that names the program, and says or asks what is missing.
    let callable = |operation: &Operation| {
        let kind = |binding: &Binding| supported.kind(&binding.source().kind()).map(drop);
        usable(operation, kind)
    };
    let limits = document_limits::preparation();
    let refused = |message: String, hint: String| Usage {
        message: text::visible(&message).into_owned(),
        hint: Some(text::visible(&hint).into_owned()),
    };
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
            return Ok(Asked::Call(Some(key.clone()), vec![]));
        };
        (command.bare_is_no_input(), path.to_string(), words)
    } else {
        let lists = format!("ob {path} --help lists the commands");
        // A binding can pass the whole input on, where {} is not no input.
        let exposure = Exposure::new(&document, limits, callable).bare_is_no_input();
        match words.first().map(String::as_str) {
            word if (word.is_none() && help)
                || (matches!(word, Some("--help" | "-h")) && !named) =>
            {
                let exposure = Exposure::new(&document, limits, |o| supported.operation(o));
                return Ok(Asked::Page(listing(facts, path, invoke, &exposure)));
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
                    return Err(refused(format!("ob {path}: {refusal}"), lists));
                };
                (command, format!("{path} {}", typed(word)), &words[1..])
            }
        }
    };
    let key = command.entry.key.clone();
    let read = if help {
        Ok(Read::Help(key.clone()))
    } else if asks {
        ask::read(&facts.registration, &shown, &command, words)
    } else {
        command.read(words)
    };
    match read {
        Ok(Read::Help(_)) => {
            let shown = match exposed.operation {
                Some(_) => shown,
                None => format!("{path} {}", typed(&command.entry.name)),
            };
            let command =
                ob_expose::Command::new(&document, &key, &limits, |o| supported.operation(o))
                    .unwrap_or(command)
                    .bare_is_no_input();
            let used = supported.used(&document, &key);
            Ok(Asked::Page(page(
                &facts.registration,
                &shown,
                &command,
                used.as_ref(),
            )))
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

/// What a document's commands lead to where a registration has these paths,
/// and what ob and each kind can tell of it. Nothing is called or asked.
pub(super) fn version(
    registration: &Registration,
    exposures: &[Exposed<Path>],
    document: &ConformantDocument,
) -> Version {
    let supported = Supported::new(registration);
    let limits = document_limits::preparation();
    let callable = RefCell::new(BTreeMap::new());
    let commands = Exposure::new(document, limits, |operation| {
        usable(operation, |binding| {
            let found = supported.binding(binding);
            (callable.borrow_mut()).insert(binding.key().to_owned(), found.is_ok());
            found
        })
    });
    // As ob invoke takes one: the only binding, or the only one it can call.
    let mut taken = BTreeMap::new();
    for operation in document.operations() {
        let bindings = operation.bindings();
        let can = |binding: &&Binding| match callable.borrow().get(binding.key()) {
            Some(can) => *can,
            None => supported.binding(binding).is_ok(),
        };
        let mut can = bindings.iter().filter(can);
        if let (Some(one), None) = (can.next(), can.next()) {
            taken.insert(operation.key().to_owned(), one.key().to_owned());
        }
    }
    let (mut groups, mut single) = (vec![], vec![]);
    for exposed in exposures {
        let path = &exposed.address;
        if let Some(operation) = &exposed.operation {
            single.push(Called {
                name: format!("ob {path}"),
                operation: operation.clone(),
            });
            continue;
        }
        for entry in commands.entries() {
            let others = entry.aliases.iter().filter(|alias| **alias != entry.name);
            groups.extend(
                std::iter::once(&entry.name)
                    .chain(others)
                    .map(|name| Called {
                        name: format!("ob {path} {}", typed(name)),
                        operation: entry.key.clone(),
                    }),
            );
        }
    }
    let mut used: BTreeMap<String, Vec<_>> = BTreeMap::new();
    for binding in document.bindings().into_iter().flatten() {
        let data = used.entry(binding.source_key().into_owned()).or_default();
        data.extend(binding.data());
    }
    let reach = |(key, bindings): (String, Vec<openbindings::JsonValue>)| {
        let source = document.source(&key).expect("a binding's source");
        let bindings: Vec<_> = bindings.iter().map(openbindings::JsonValue::view).collect();
        let provider = supported.builtins.for_invoke(&source.kind());
        let told =
            |provider: &Provider| provider.reach(source.value().get("data"), Some(&bindings));
        (key, provider.map_or_else(Default::default, told))
    };
    Version {
        document: document.clone(),
        groups,
        single,
        unavailable: (commands.entries().iter())
            .filter_map(|entry| Some((entry.key.clone(), entry.unavailable.clone()?)))
            .collect(),
        reach: used.into_iter().map(reach).collect(),
        used: taken,
    }
}

/// What is stored for a source of the document with this key in the context
/// store. The outer None is where ob cannot tell without asking a person.
pub(super) fn stored(document: &str, source: &openbindings::Source) -> Option<Option<Stored>> {
    let found = contexts::stored(document, source)?;
    let builtins = installed_kinds::builtins();
    let provider = builtins.for_invoke(&source.kind());
    Some(found.map(|found| Stored::read(provider, &found, source.value().get("data"))))
}

/// Whether something can be stored for a source of the document with this key,
/// whichever version of the source it is for.
pub(super) fn left(document: &str, source: &openbindings::Source) -> bool {
    contexts::may_hold(document, source)
}

/// What a person chose, and is stored for this source, that these uses of it do
/// not have in the later version. A choice for one operation goes before the one
/// for all of the source, as in a call. The credentials at the places in `left`
/// stay behind, so the calls do not have them.
pub(super) fn not_offered(
    document: &str,
    (old, new): (&ConformantDocument, &ConformantDocument),
    source: &openbindings::Source,
    uses: &[Use],
    left: &[String],
) -> Vec<Unoffered> {
    let Some(Some(found)) = contexts::stored(document, source) else {
        return vec![];
    };
    let (was, is) = (old.source(source.key()), new.source(source.key()));
    let data = |of: &Option<openbindings::Source>| {
        let data = of.as_ref().and_then(|of| of.value().get("data"));
        data.map(|data| data.to_owned())
    };
    let (was, is) = (data(&was), data(&is));
    let builtins = installed_kinds::builtins();
    let check = (builtins.for_invoke(&source.kind()))
        .and_then(Provider::description_reader)
        .zip(was.as_ref().zip(is.as_ref()))
        .and_then(|(reader, (was, is))| reader.kept_context_check(was.view(), is.view()));
    let Some(check) = check else {
        return vec![];
    };
    // The bindings that a call can use: the one it uses, or each of several
    // where the caller has a choice.
    let bindings = |document: &ConformantDocument, operation: Option<&str>, used: Option<&str>| {
        let operation = operation.and_then(|key| document.operation(key));
        let all = operation.iter().flat_map(openbindings::Operation::bindings);
        let all: Vec<_> = (all.filter(|binding| binding.source_key() == source.key()))
            .filter_map(|binding| Some((binding.key().to_owned(), binding.data()?)))
            .collect();
        match all.iter().find(|(key, _)| Some(&**key) == used) {
            Some(one) => vec![one.clone()],
            None => all,
        }
    };
    let mut all: Vec<Unoffered> = vec![];
    for one in uses {
        let stored = one.stored.as_deref().unwrap_or(&one.is);
        let Ok(held) = found.for_operation(stored) else {
            continue;
        };
        let Ok(context) = crate::service::context::without(&held, left) else {
            continue;
        };
        let own = (found.choices.get(stored))
            .is_some_and(|own| own.value().value().get("security").is_some());
        let [was, is] = [
            bindings(old, one.was.as_deref(), one.through[0].as_deref()),
            bindings(new, Some(&one.is), one.through[1].as_deref()),
        ];
        let was: Vec<_> = was.iter().map(|(_, data)| data.view()).collect();
        let each: Vec<_> = (is.iter())
            .map(|(key, data)| {
                let found = check(KeptContext {
                    contexts: [held.value().value().view(), context.value().value().view()],
                    targets: Some([&was, &[data.view()]]),
                    own,
                });
                (key, found)
            })
            .collect();
        let alike = each.iter().all(|(_, found)| *found == each[0].1);
        for (key, found) in each.iter().take(if alike { 1 } else { each.len() }) {
            for not in found {
                let call = Through {
                    operation: one.is.clone(),
                    binding: (!alike).then(|| (*key).clone()),
                };
                let as_one = |it: &&mut Unoffered| {
                    (&it.said, it.then, it.before) == (&not.said, not.then, not.before)
                };
                match all.iter_mut().find(as_one) {
                    Some(it) => it.calls.push(call),
                    None => all.push(Unoffered {
                        said: not.said.clone(),
                        then: not.then,
                        before: not.before,
                        calls: vec![call],
                    }),
                }
            }
        }
    }
    all
}

/// What the kind of a binding says of its call, as it was with the first of
/// these keys and as it is with the second. None where the two are not of one kind, and where the kind has no words for it.
pub(super) fn recalled(
    builtins: &Registry,
    (old, new): (&ConformantDocument, &ConformantDocument),
    (before, now): (&str, &str),
) -> Option<Recalled> {
    let (was, is) = (old.binding(before)?, new.binding(now)?);
    let (before, now) = (was.source(), is.source());
    if before.kind() != now.kind() {
        return None;
    }
    let (was, is) = (was.data(), is.data());
    let view = openbindings::JsonValue::view;
    builtins.for_invoke(&now.kind())?.recalled(
        (before.value().get("data"), was.as_ref().map(view)),
        (now.value().get("data"), is.as_ref().map(view)),
    )
}

/// What a binding calls, in the words of its kind.
pub(super) fn call_name(
    builtins: &Registry,
    document: &ConformantDocument,
    binding: &str,
) -> Option<String> {
    let binding = document.binding(binding)?;
    let data = binding.data()?;
    (builtins.for_invoke(&binding.source().kind())?).call_name(data.view())
}

/// Whether one of an operation's bindings can be called, or why none can.
fn usable(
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
struct Supported<'a> {
    registration: &'a Registration,
    builtins: crate::kinds::Registry,
    /// A delegate that takes calls may support any kind, and only a call asks
    /// it.
    delegates: bool,
}
impl<'a> Supported<'a> {
    fn new(registration: &'a Registration) -> Self {
        Self {
            registration,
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
    fn binding(&self, binding: &Binding) -> Result<(), String> {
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
    fn operation(&self, operation: &Operation) -> Result<(), String> {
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
        let (key, source) = (key_of(&self.registration.id), binding.source());
        if !provider.runs_programs()
            || bundled::shipped(self.registration)
                .is_some_and(|bundled| bundled.is_run_by(&source) && inside::file().is_some())
            || contexts::may_hold(&key, &source)
        {
            return Ok(());
        }
        let request = BindingRequest::new(binding.document().clone(), binding.key());
        let end = CallEnd::Preflight(&request, &CancellationToken::new());
        provider.explain(end, None).words.map_or(Ok(()), Err)
    }
}

/// Whether a word in a command's place is read as an option.
fn like_an_option(word: &str) -> bool {
    word.starts_with('-') && word.len() > 1
}
/// The name of a command as a person types it after an application's path.
fn typed(name: &str) -> String {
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

fn listing(facts: &Facts, path: &Path, invoke: &Command, exposure: &Exposure) -> String {
    let name = &facts.registration.name;
    let claimed = super::commands::title(&facts.registration).map_or(String::new(), |title| {
        format!(", which calls itself {title}")
    });
    let mut page = format!(
        "The registered interface {name}{claimed}\n{}\n\nUsage: ob [ob's options] {path} [{EXACT}] <command> [options]\n",
        registered(&facts.registration)
    );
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
    registration: &Registration,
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
        "\n\nUsage: ob [ob's options] {} [options]\n\nIt calls {}.\n{}\n",
        text::visible(shown),
        leads(Some(&entry.key), &registration.name),
        registered(registration)
    ));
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
fn rows_of(rows: Vec<Vec<String>>) -> String {
    let table = crate::install::table(&rows, &[]);
    (table.lines())
        .map(|line| format!("{}\n", line.trim_end()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn applications() -> Applications {
        let facts = |name: &str, paths: &[&str]| -> Facts {
            let exposures: Vec<_> = (paths.iter())
                .map(|path| serde_json::json!({"address": path.split(' ').collect::<Vec<_>>()}))
                .collect();
            serde_json::from_value(serde_json::json!({
                "id": name, "name": name, "claims": {}, "origin": {"type": "piped"},
                "digest": "", "registered": "", "exposures": exposures
            }))
            .unwrap()
        };
        let all = vec![
            facts("mine", &["trace one", "trace two", "validate it"]),
            facts("theirs", &["twice"]),
            facts("edited", &["twice again"]),
        ];
        (all, None)
    }
    fn read(root: &Command, words: &[&str]) -> Words {
        let args = std::iter::once("ob").chain(words.iter().copied());
        among(root, args.map(OsString::from).collect(), applications)
    }

    /// A saved key can be an alias in a later document of the application. The
    /// call is of that operation, with its input, and a gone one calls nothing.
    #[test]
    fn a_saved_key_that_is_an_alias_keeps_the_input() {
        let (all, _) = applications();
        let root = commands::root();
        let invoke = root.find_subcommand("invoke").unwrap();
        let called = |key: &str, words: &[&str]| {
            let document = conformant(
                br#"{"openbindings":"0.2.0","operations":{"new":{"aliases":["old"],"input":{}}},
                    "sources":{"s":{"kind":"local.usage-7.7.r1","data":{"document":"bin \"b\""}}},
                    "bindings":{"b":{"operation":"new","source":"s","data":{}}}}"#,
            );
            let exposed = Exposed {
                address: Path::read("one").unwrap(),
                operation: Some(key.into()),
            };
            let words: Vec<_> = words.iter().map(|word| (*word).to_owned()).collect();
            match command(&all[0], document, &exposed, invoke, &words, false, false) {
                Ok(Asked::Call(key, input)) => (key.unwrap(), input),
                Ok(Asked::Page(page)) => panic!("{page}"),
                Err(refused) => panic!("{}", refused.message),
            }
        };
        for key in ["old", "new"] {
            assert_eq!(called(key, &[]), ("new".into(), vec![]));
            let given = called(key, &["--input", "[1]"]);
            assert_eq!(given, ("new".into(), vec!["[1]".into()]));
        }
        assert_eq!(called("gone", &["--input", "[1]"]).0, "gone");
    }

    /// A later ob may gain a command where a person has one. Theirs stays,
    /// and those of today's ob are never taken.
    #[test]
    fn a_command_ob_gains_takes_no_path() {
        let now = commands::root();
        let later = commands::root().subcommand(Command::new("trace"));
        for root in [&now, &later] {
            let Words::Page(page) = read(root, &["trace", "--help"]) else {
                panic!("the person's commands");
            };
            assert!(
                page.contains("\n  trace two   every operation of app:mine\n"),
                "{page}"
            );
            // Its help is that of the command that runs.
            let Words::Page(help) = read(root, &["help", "trace"]) else {
                panic!("the person's commands");
            };
            assert_eq!(help, page);
            for words in [&["validate", "it"][..], &["help", "validate", "it"]] {
                assert!(matches!(read(root, words), Words::Ob(args) if args[1..] == *words));
            }
        }
        // One that no person has is ob's, and so is its help.
        let later = later.subcommand(Command::new("free"));
        let words = ["help", "free"];
        assert!(matches!(read(&later, &words), Words::Ob(args) if args[1..] == words));
    }

    /// The person's command runs on, so ob's page does not offer its own of
    /// that name as if it could be called.
    #[test]
    fn a_command_that_a_person_has_is_marked_on_the_page_of_ob() {
        let own = "  trace         Follow a call\n                and what it sends\n";
        let again = "  again         Call once more\n";
        let topic = "  trace            What a trace holds\n";
        let page = |notes: [&str; 2]| {
            let [one, two] = notes;
            format!("Calls:\n{own}{one}{again}{two}  kind          See\n\nHelp topics:\n{topic}")
        };
        let later = commands::root()
            .subcommand(Command::new("trace"))
            .subcommand(Command::new("again"));
        let of = |paths: &[&str]| {
            let (mut all, _) = applications();
            all.truncate(1);
            let path = |path: &&str| Exposed {
                address: Path::read(path).unwrap(),
                operation: None,
            };
            all[0].exposures = paths.iter().map(path).collect();
            all
        };
        let said = |all: &[Facts]| replaced(&later, &page(["", ""]), all) + "\n";
        let single =
            "                yours takes its place; ob runtime unexpose mine --at trace frees it\n";
        assert_eq!(said(&of(&["trace"])), page([single, ""]));
        let below = "                yours takes its place; ob runtime unexpose mine --at 'again now' frees it\n";
        assert_eq!(said(&of(&["again now"])), page(["", below]));
        let several = "                yours take its place; ob runtime unexpose frees it once it has taken each away\n";
        assert_eq!(said(&of(&["trace one", "trace two"])), page([several, ""]));
        // Those of today's ob are never taken, so nothing is said of them.
        assert_eq!(said(&of(&["kind", "other"])), page(["", ""]));
        // It is on the page that ob prints.
        let root = later
            .clone()
            .override_help(format!("ob\n\n{}", page(["", ""])));
        let Words::Page(shown) = read(&root, &["--help"]) else {
            panic!("a page");
        };
        assert!(shown.contains(&format!("{own}{several}")), "{shown}");
    }

    /// What a record that ob cannot read may hold is never run as another
    /// thing, and the list of commands says that it is not whole.
    #[test]
    fn a_command_ob_gains_is_not_taken_for_one_it_cannot_read() {
        let unread = || (vec![], Some(Unread::of("mine.obi is damaged".to_owned())));
        let later = commands::root()
            .subcommand(Command::new("trace"))
            .subcommand(Command::new("login"));
        let read = |words: &[&str]| {
            let args = std::iter::once("ob").chain(words.iter().copied());
            among(&later, args.map(OsString::from).collect(), unread)
        };
        let Words::Refused { usage, .. } = read(&["trace"]) else {
            panic!("a refusal");
        };
        assert_eq!(
            usage.message,
            "ob trace may be the command of a registered interface: mine.obi is damaged"
        );
        // No application can have these.
        for words in [&["login"][..], &["validate", "it"]] {
            assert!(matches!(read(words), Words::Ob(_)), "{words:?}");
        }
        let Words::Page(page) = read(&["--help"]) else {
            panic!("a page");
        };
        assert!(
            page.ends_with("\nob cannot tell every command: mine.obi is damaged\n"),
            "{page}"
        );
    }

    #[test]
    fn two_records_that_claim_one_command_run_neither() {
        for words in [&["twice"][..], &["twice", "again"]] {
            let Words::Refused { usage, .. } = read(&commands::root(), words) else {
                panic!("a refusal");
            };
            assert!(
                usage.message.contains("so ob runs neither"),
                "{}",
                usage.message
            );
        }
    }
}
