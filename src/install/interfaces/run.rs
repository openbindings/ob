//! Commands and completion for a file, an address or a shortcut.
use super::{
    Taken, names,
    operations::{Asked, Place, Supported, command, conformant, own_option, refused},
    paths,
};
use crate::{
    commands, document_limits,
    install::shortcuts,
    obi,
    output::Warnings,
    service::prompt,
    syntax::{self, Usage},
    text,
};
use clap::Command;
use ob_expose::{Candidate, EXACT, Exposure};
use openbindings::{ConformantDocument, JsonValue, Operation};
use std::{ffi::OsString, time::Duration};

/// What ob's words are, once those of an interface are read.
pub(crate) enum Words {
    /// Words for ob's own commands.
    Ob(Vec<OsString>),
    /// Words of `ob invoke` for a command of a document, and the document that
    /// they were read with, or why ob could not read it.
    Call(Vec<OsString>, Option<Box<Taken>>),
    /// Help to print.
    Page(String),
    /// No command. `invoke` holds the words of `ob invoke` as far as they
    /// were read, which say how to report it.
    Refused { usage: Usage, invoke: Vec<String> },
}

/// Finds the command of a document that ob's words name.
pub(crate) fn words(root: &Command, args: Vec<OsString>) -> Words {
    let given: Vec<String> = (args.iter().skip(1))
        .map(|word| word.to_string_lossy().into_owned())
        .collect();
    let short = given == ["-h"];
    if short || given.is_empty() || given == ["--help"] || given == ["help"] {
        return Words::Ob(args);
    }
    let own = root.find_subcommand("invoke").expect("invoke command");
    let (options, named) = given.split_at(own_options(own, &given).min(given.len()));
    let known = |word: &String| root.find_subcommand(word).is_some();
    let (help, named) = after_help(options, named);
    let Some(first) = named.first() else {
        return Words::Ob(args);
    };
    // Check the caller's own word, before parsing either command's
    // arguments or rewriting a file invocation into an internal call.
    let page = help || matches!(named, [_, flag] if flag == "--help" || flag == "-h");
    if !page
        && known(first)
        && let Some(usage) = shortcuts::conflict(first)
    {
        return Words::Refused {
            usage,
            invoke: if options.is_empty() {
                given
            } else {
                let mut invoke = vec!["invoke".to_owned()];
                invoke.extend_from_slice(options);
                invoke
            },
        };
    }
    let file = paths::is_file(first);
    if !file && (paths::fixed(first) || !names::shaped(first)) {
        return Words::Ob(args);
    }
    let mut invoke = vec!["invoke".to_owned()];
    invoke.extend_from_slice(options);
    let asks = prompt::interactive() && !options.iter().any(|it| it == "--no-input");
    let native = options.iter().any(|it| it == "--native");
    if file {
        let asked = match all_unicode(&args, &text::shell(&obi::typed(first))) {
            Ok(()) => {
                let its = (None, first.as_str());
                of_a_file(root, options, its, &named[1..], help, (asks, native))
            }
            Err(usage) => Err(usage),
        };
        return asked_for(args, invoke, asked);
    }
    // No command of ob is ever a shortcut's.
    let shortcut = match known(first) {
        true => Ok(None),
        false => shortcuts::all().map(|mut all| all.remove(first)),
    };
    if let Ok(Some(target)) = &shortcut {
        let its = (Some(first.as_str()), target.as_str());
        let asked = all_unicode(&args, first)
            .and_then(|()| of_a_file(root, options, its, &named[1..], help, (asks, native)));
        return asked_for(args, invoke, asked);
    }
    let advised = |(words, _): &(&str, _)| words.split(' ').next() == Some(first);
    if let Err(problem) = shortcut
        && commands::topic(first).is_none()
    {
        let message = format!(
            "ob has no {first} command. If it is a shortcut: {}",
            problem.line()
        );
        // What ob advises for the word itself stays.
        let advice = crate::REMOVED.iter().find(|row| advised(row));
        let advice = advice.map(|(_, advice)| (*advice).to_owned());
        let hints: Vec<_> = advice.into_iter().chain(problem.hints).collect();
        let usage = refused(message, hints.join(". "));
        return Words::Refused { usage, invoke };
    }
    Words::Ob(args)
}

fn all_unicode(args: &[OsString], path: &str) -> Result<(), Usage> {
    match args.iter().all(|word| word.to_str().is_some()) {
        true => Ok(()),
        false => Err(Usage::named(
            "an argument is not valid Unicode",
            &format!("ob {path}"),
        )),
    }
}
/// What the words after a file or an address ask for, or after the shortcut that
/// stands for it. The document is read once: for its help and options here, and for
/// the call. With no words after it, that is its help.
fn of_a_file(
    root: &Command,
    options: &[String],
    (shortcut, file): (Option<&str>, &str),
    after: &[String],
    help: bool,
    (asks, native): (bool, bool),
) -> Result<(Asked, String, Option<Taken>), Usage> {
    let is_url = obi::is_url(file);
    let mut taken = if !is_url {
        Taken::of_file(file)
    } else if let Some(timeout) = timeout(root, options) {
        Taken::of_address(file, timeout)
    } else {
        // Nothing is fetched: ob invoke says what is wrong with the options.
        let asked = Asked::Call(after.first().cloned(), vec![]);
        return Ok((asked, file.to_owned(), None));
    };
    if !is_url
        && let (Some(word), Err(problem)) = (shortcut, &mut taken.read)
        && let Some(obi::Unread::NotFound) = problem.unread.as_ref().map(|unread| unread.reason)
    {
        problem.hints.push(format!(
            "{word} is a shortcut to it. ob shortcut remove {word} removes the shortcut"
        ));
    }
    let document = taken.conformant();
    let name = document.as_ref().and_then(|document| document.name());
    let claimed = name.map_or(String::new(), |name| {
        let name = crate::json::quoted(&name);
        format!(", which calls itself {}", text::visible(&name))
    });
    let at = if is_url { "at" } else { "in" };
    if let Some(word) = shortcut {
        obi::given_by_shortcut(file, word);
    }
    let typed = obi::typed(file);
    let place = Place {
        path: shortcut.map_or_else(|| text::shell(&typed).into_owned(), str::to_owned),
        name: typed.into_owned(),
        title: format!("The interface {at} {}{claimed}", obi::label(file)),
        from: None,
        operation: None,
        support: Supported::new(file.to_owned()),
    };
    let help = help || after.is_empty();
    let how = (asks, native && taken.document().is_some());
    let asked = command(&place, document, root, after, help, how)?;
    // A call takes what was served itself, with its warnings.
    if matches!(asked, Asked::Page(_))
        && let Some(Ok(served)) = taken.served()
    {
        let warnings = Warnings::default();
        for warning in served.warnings() {
            warnings.warn(warning);
        }
    }
    Ok((asked, file.to_owned(), Some(taken)))
}
/// A place's words as those of the `ob invoke` that they stand for.
fn asked_for(
    args: Vec<OsString>,
    mut invoke: Vec<String>,
    asked: Result<(Asked, String, Option<Taken>), Usage>,
) -> Words {
    match asked {
        Err(usage) => Words::Refused { usage, invoke },
        Ok((Asked::Page(page), ..)) => Words::Page(page),
        Ok((Asked::Call(operation, inputs), document, taken)) => {
            invoke.extend(inputs.iter().map(|input| format!("--input={input}")));
            // What follows is a name, whatever it starts with.
            invoke.extend(["--".to_owned(), document]);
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
/// ob cannot read gives no word. Nor does a file that is not at hand.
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
    if options.is_empty() && !help {
        let words = [named, &[last.to_owned()]].concat();
        let read = syntax::interfaces_read(root, &words).pop();
        // `ob shortcut add` takes one too, but what it is for is a file or an address.
        if let Some((_, argument)) = read.filter(|(at, _)| *at == named.len())
            && first.is_some_and(|first| first != "shortcut")
        {
            let mut all = shortcuts::all().unwrap_or_default();
            all.retain(|_, target| argument != syntax::ADDRESS || obi::is_url(target));
            return (led_to(all, last), true);
        }
    }
    if let Some(file) = first.filter(|first| paths::is_file(first)) {
        // As a shell passes it on where it does not say what it stands for.
        let home = file.strip_prefix("~/").zip(std::env::home_dir());
        let path = home.map_or_else(|| file.into(), |(rest, home)| home.join(rest));
        let mut words = named[1..].to_vec();
        words.push(last.to_owned());
        // To press Tab fetches nothing.
        let bytes = (!obi::is_url(file)).then(|| obi::at_hand(&path).ok());
        return (within(bytes.flatten().as_deref(), None, words, help), false);
    }
    if first.is_some_and(|first| paths::fixed(first) || !names::shaped(first)) {
        return (vec![], true);
    }
    let shortcuts = || shortcuts::all().unwrap_or_default();
    if let Some(first) = first {
        if named == ["shortcut", "remove"] {
            return (led_to(shortcuts(), last), true);
        }
        let target = match root.find_subcommand(first) {
            Some(_) => None,
            None => shortcuts().remove(first),
        };
        let Some(target) = target else {
            return (vec![], true);
        };
        let mut words = named[1..].to_vec();
        words.push(last.to_owned());
        let bytes = (!obi::is_url(&target)).then(|| obi::at_hand(target.as_ref()).ok());
        return (within(bytes.flatten().as_deref(), None, words, help), false);
    }
    let mut free = shortcuts();
    free.retain(|word, _| root.find_subcommand(word).is_none());
    (led_to(free, last), true)
}
/// The shortcuts that begin so, each with where it leads.
fn led_to(shortcuts: shortcuts::Shortcuts, start: &str) -> Vec<Candidate> {
    (shortcuts.into_iter())
        .filter(|(word, _)| word.starts_with(start))
        .map(|(word, target)| Candidate {
            word,
            description: Some(shortcuts::shown(&target)),
        })
        .collect()
}
/// The same after the words that lead to a document or one operation of it. A
/// command that ob cannot call is offered too, as the listing names it.
fn within(
    bytes: Option<&[u8]>,
    operation: Option<&str>,
    words: Vec<String>,
    help: bool,
) -> Vec<Candidate> {
    let group = operation.is_none();
    // Help takes the command's name and nothing after it.
    let before_name = |word: &&String| *word == EXACT || *word == "--";
    let before = words.iter().take_while(before_name).count();
    if help && !(group && words.len() <= before + 1) {
        return vec![];
    }
    let Some(document) = bytes.and_then(conformant) else {
        return vec![];
    };
    let limits = document_limits::preparation();
    let any = |_: &Operation| Ok(());
    match operation {
        Some(key) => ob_expose::Command::new(&document, key, &limits, any)
            .map_or_else(Vec::new, |command| command.complete(&words)),
        None => {
            super::commands_of(&document, Exposure::new(&document, limits, any)).complete(&words)
        }
    }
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

/// The time that ob's own `options` give a call of the document at an address. None
/// where `ob invoke` refuses them before it reads anything, and --native always.
fn timeout(root: &Command, options: &[String]) -> Option<Option<Duration>> {
    let before = ["ob", "invoke"].into_iter();
    let words =
        (before.chain(options.iter().map(String::as_str))).chain(["--", "obi", "operation"]);
    let given = root.clone().try_get_matches_from(words).ok()?;
    let (_, given) = given.subcommand()?;
    if crate::native::enabled(given) {
        return None;
    }
    let Some(timeout) = given.get_one::<String>("timeout") else {
        return Some(None);
    };
    let nanos = u64::try_from(syntax::duration_nanos(timeout).ok()?).ok()?;
    (nanos > 0).then(|| Some(Duration::from_nanos(nanos)))
}

/// The file or address that the first of ob's `words` after its options is, or
/// that it is a shortcut to. Where ob cannot read the shortcuts, a word that may be
/// one stands for itself. This reads no document.
pub(crate) fn document_named_first(words: &[String]) -> Option<String> {
    let shortcuts = shortcuts::all();
    let leads = |word: &String| match &shortcuts {
        _ if paths::is_file(word) => Some(word.clone()),
        _ if paths::fixed(word) => None,
        Ok(all) => all.get(word).cloned(),
        Err(_) => names::shaped(word).then(|| word.clone()),
    };
    // To know the options takes ob's commands, and few words need that.
    words.iter().find_map(leads)?;
    let root = commands::root();
    let own = root.find_subcommand("invoke").expect("invoke command");
    let (options, named) = words.split_at(own_options(own, words).min(words.len()));
    let (_, named) = after_help(options, named);
    named.first().and_then(leads)
}

/// The commands of a file in the same way. `path` leads to it from any folder.
pub(in crate::install) fn described_file(
    path: &str,
    document: &ConformantDocument,
) -> Result<(ConformantDocument, Vec<String>), String> {
    let support = Supported::new(path.to_owned());
    let commands = super::commands_of(
        document,
        Exposure::new(document, document_limits::preparation(), |operation| {
            support.operation(operation)
        }),
    )
    .bare_is_no_input();
    let words = [path.to_owned()];
    let mount = ob_expose::Mount {
        words: &words,
        operation: None,
    };
    checked_description(commands.describe("ob", &[mount])?)
}

fn checked_description(
    told: ob_expose::Description,
) -> Result<(ConformantDocument, Vec<String>), String> {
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
