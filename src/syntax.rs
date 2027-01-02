//! Argument grammar only. This module never opens files, reads stdin, or interprets an OBI.
use crate::command_id::CommandId;
use clap::{ArgMatches, Command, parser::ValueSource};
use std::ffi::OsString;

fn present(m: &ArgMatches, name: &str) -> bool {
    m.try_contains_id(name).unwrap_or(false)
        && m.value_source(name) == Some(ValueSource::CommandLine)
}
fn on(m: &ArgMatches, name: &str) -> bool {
    m.try_get_one::<bool>(name)
        .ok()
        .flatten()
        .copied()
        .unwrap_or(false)
}
fn values<'a>(m: &'a ArgMatches, name: &str) -> Vec<&'a str> {
    m.try_get_many::<String>(name)
        .ok()
        .flatten()
        .into_iter()
        .flatten()
        .map(String::as_str)
        .collect()
}
fn input_reference(value: &str) -> bool {
    value == "-" || value.strip_prefix('@').is_some_and(|path| !path.is_empty())
}
/// A context value, which may hold a secret, comes only from `-` or `@FILE`
/// (R9, R10): any other word given as `label` is refused, never repeated,
/// since it may be the secret itself. For a word that may be a path, the
/// hint says how to read a file (item 32); a JSON value or an empty one
/// names no file, so it gets the syntax hint any other usage error does
/// (STYLE S4, S6).
fn context_reference(label: &str, value: Option<&str>) -> Result<(), String> {
    match value {
        Some(value) if !input_reference(value) => {
            let mut message =
                format!("{label} takes @FILE or -; context values stay off the command line");
            if !value.is_empty() && openbindings::JsonValue::parse(value).is_err() {
                message.push_str("\nhint: to read a file, put @ before its path");
            }
            Err(message)
        }
        _ => Ok(()),
    }
}

/// Commands that change a document: `-F json` needs `--dry-run` when the
/// document is read from standard input, since standard output then carries
/// the document (spine, R5).
fn edits_document(id: CommandId) -> bool {
    use CommandId::*;
    matches!(id, Merge | Bundle | SourceAdd | SourcePull)
}

pub(crate) fn validate(id: CommandId, m: &ArgMatches, command: &Command) -> Result<(), String> {
    use CommandId::*;
    let usage = |message: &str| Err(message.to_owned());
    if on(m, "native") && id == Validate && (present(m, "at") || on(m, "kinds")) {
        return usage("--native cannot be combined with --at or --kinds");
    }
    if present(m, "schema-file") && !on(m, "examples") && !present(m, "operation") {
        return usage("--schema-file needs --examples or an operation value check");
    }
    // Count input sources, not arbitrary '-' strings (a description, operation
    // name, or output path does not consume stdin).
    let mut stdin = 0;
    for arg in command.get_arguments() {
        let name = arg.get_id().as_str();
        if arg.get_index().is_none() && !present(m, name) {
            continue;
        }
        for value in values(m, name) {
            let source = if arg.get_index().is_some() {
                matches!(
                    name,
                    "obi" | "shared-contract" | "from" | "provider-obi" | "value"
                ) && id != Init
                    && !matches!(id, ContextSet | ContextList | ContextRemove if name == "obi")
            } else {
                matches!(
                    name,
                    "obi" | "input" | "output" | "data" | "context" | "from"
                )
            };
            if source && value == "-" {
                stdin += 1;
            }
        }
    }
    if stdin > 1 {
        return usage("only one argument can read standard input (-)");
    }
    if edits_document(id)
        && values(m, "obi").first() == Some(&"-")
        && values(m, "format").first() == Some(&"json")
        && !on(m, "dry-run")
        && !(matches!(id, SourceAdd | SourcePull) && on(m, "check"))
    {
        return usage(
            "-F json needs --dry-run when <obi> is -: standard output carries the document",
        );
    }
    if id == Get
        && values(m, "file").first() == Some(&"-")
        && values(m, "format").first() == Some(&"json")
    {
        return usage("-F json needs a file: with - standard output carries the document");
    }
    if matches!(id, SourceAdd | SourcePull)
        && let Some(prefix) = values(m, "prefix").first()
    {
        if !openbindings::is_valid_name(prefix) {
            return usage("--prefix takes a nonempty OpenBindings name (OBI-04)");
        }
        if id == SourceAdd && !on(m, "pull") {
            return usage("--prefix needs --pull on ob source add");
        }
        if id == SourcePull && on(m, "check") {
            return usage("--check writes nothing; set --prefix with a writing pull");
        }
        if id == SourcePull && values(m, "key").len() != 1 {
            return usage("--prefix requires exactly one source key");
        }
    }
    if matches!(id, SourceAdd | SourcePull) {
        context_reference("--context", values(m, "context").first().copied())?;
    }
    match id {
        SourceAdd => source_add(m)?,
        Validate => {
            let input = present(m, "input");
            let output = present(m, "output");
            let examples = on(m, "examples");
            if examples && (input || output) {
                return usage("--examples does not combine with --input or --output");
            }
            if (input || output) && !present(m, "operation") {
                return usage("--input and --output require --operation");
            }
            if present(m, "operation") && !(input || output || examples) {
                return usage("--operation requires --input, --output, or --examples");
            }
            if present(m, "operation") && values(m, "obi").len() > 1 {
                return usage("--operation takes one document");
            }
            // --kinds and --examples add to the document check; values
            // replace it (choice 67).
            if on(m, "kinds") && (input || output) {
                return usage("--kinds does not combine with --input or --output");
            }
            // --at selects the OBI a document check checks (choice 74).
            let at = values(m, "at");
            if !at.is_empty() && (input || output) {
                return usage("--at does not combine with --input or --output");
            }
            if let Some(bad) = at
                .iter()
                .find(|p| p.parse::<openbindings::Pointer>().is_err())
            {
                return Err(format!(
                    "--at takes a JSON Pointer, such as /left, not {}",
                    crate::json::quoted(bad)
                ));
            }
        }
        Compat => {
            if present(m, "dependency") && (present(m, "operation") || present(m, "check-as")) {
                return usage("--dependency does not combine with --operation or --check-as");
            }
        }
        ContextSet => {
            if present(m, "operation") && on(m, "all-operations") {
                return usage("choose --operation or --all-operations, not both");
            }
            context_reference("<value>", values(m, "value").first().copied())?;
        }
        Merge => {
            if on(m, "ours") && on(m, "theirs") {
                return usage("choose --ours or --theirs, not both");
            }
            if on(m, "no-bindings") && present(m, "attach") {
                return usage("choose --attach or --no-bindings, not both");
            }
        }
        Fmt => {
            if on(m, "quiet") && !on(m, "check") {
                return usage("ob fmt takes -q only with --check");
            }
            if on(m, "canonical") && (on(m, "check") || on(m, "dry-run")) {
                let other = if on(m, "check") {
                    "--check"
                } else {
                    "--dry-run"
                };
                return Err(format!(
                    "--canonical cannot be used with {other}: it writes nothing and prints other bytes"
                ));
            }
            let json = values(m, "format").first() == Some(&"json");
            if on(m, "canonical") && json {
                return usage(
                    "--canonical cannot be used with -F json: it prints the RFC 8785 bytes, not a report",
                );
            }
            if json && !on(m, "check") && !on(m, "dry-run") && values(m, "obi").contains(&"-") {
                return usage(
                    "-F json needs --check or --dry-run when an <obi> is -: standard output carries the document",
                );
            }
            if on(m, "canonical") && values(m, "obi").len() != 1 {
                let documents: Vec<_> = values(m, "obi")
                    .into_iter()
                    .map(crate::text::document_argument)
                    .collect();
                // PowerShell has no loop that digests each document's bytes
                // as they are, so on Windows each command is its own line.
                let commands = if cfg!(windows) {
                    documents
                        .iter()
                        .map(|document| format!("\n    ob fmt --canonical {document}"))
                        .collect()
                } else {
                    format!(
                        " for f in {}; do ob fmt --canonical \"$f\" | shasum -a 256; done",
                        documents.join(" ")
                    )
                };
                return Err(format!(
                    "--canonical prints the RFC 8785 bytes of one document, so it takes one <obi>\nhint: give it one document at a time:{commands}"
                ));
            }
        }
        SourcePull => {
            if present(m, "callback-use") && !on(m, "describe-service") {
                return usage("--callback-use requires --describe-service");
            }
            if on(m, "describe-service")
                && (values(m, "key").len() != 1
                    || present(m, "add")
                    || present(m, "apply")
                    || on(m, "prune")
                    || on(m, "check"))
            {
                return usage(
                    "--describe-service takes one source key on a plain pull or its --dry-run preview",
                );
            }
            // Only a check's answer is its exit status (R11).
            if on(m, "quiet") && !on(m, "check") {
                return usage("ob source pull takes -q only with --check");
            }
            if present(m, "add") && values(m, "key").len() != 1 {
                return usage("--add requires exactly one source key");
            }
            let apply = values(m, "apply");
            if on(m, "check")
                && (!apply.is_empty() || present(m, "add") || on(m, "prune") || on(m, "dry-run"))
            {
                return usage(
                    "--check writes nothing: it does not combine with --add, --apply, --prune, or --dry-run",
                );
            }
        }
        Invoke => {
            if values(m, "timeout")
                .first()
                .is_some_and(|v| duration_nanos(v).is_ok_and(|n| n <= 0))
            {
                return usage("--timeout takes a positive duration, such as 30s");
            }
            context_reference("--context", values(m, "context").first().copied())?;
            if on(m, "frames") && on(m, "preflight") {
                return usage("--preflight calls nothing, so it does not combine with --frames");
            }
        }
        _ => {}
    }
    Ok(())
}

/// Check the two input flags before asking the built-in readers about a location.
fn source_add(m: &ArgMatches) -> Result<(), String> {
    let check = on(m, "check");
    if on(m, "quiet") && !check {
        return Err("ob source add takes -q only with --check".into());
    }
    if check && !on(m, "replace") {
        return Err("ob source add --check needs --replace".into());
    }
    if check && (on(m, "dry-run") || on(m, "pull")) {
        return Err("ob source add --check does not combine with --dry-run or --pull".into());
    }
    let from = values(m, "from").first().copied();
    if from.is_some() && present(m, "data") {
        return Err("--from and --data both give the source's data; give one of them".into());
    }
    if present(m, "resource")
        && (from.is_none_or(|name| name == "-" || crate::obi::is_url(name))
            || !present(m, "location"))
    {
        return Err("--resource needs a local --from FILE and its base URI as --location".into());
    }
    let Some(location) = values(m, "location").first().copied() else {
        return Ok(());
    };
    if from.is_none() {
        return Err(
            "--location needs --from: it names where the description --from reads is served".into(),
        );
    }
    let readers =
        crate::installed_kinds::builtins().description_readers(values(m, "kind").first().copied());
    let mut rejected = None;
    for reader in readers {
        match reader.check_location(location) {
            Ok(()) => return Ok(()),
            Err(error) => {
                rejected.get_or_insert(error);
            }
        }
    }
    rejected.map_or(Ok(()), Err)
}

/// Recognize Go-style duration syntax retained by the designed --timeout flag.
/// The string remains input to a future handler; no clock or timer is created.
pub(crate) fn duration(value: &str) -> Result<String, String> {
    duration_nanos(value).map(|_| value.to_owned())
}

pub(crate) fn duration_nanos(value: &str) -> Result<i64, String> {
    let invalid = || "takes a duration, such as 30s, 500ms or 1m30s".to_owned();
    let negative = value.starts_with('-');
    let mut rest = value.strip_prefix(['+', '-']).unwrap_or(value);
    if rest == "0" {
        return Ok(0);
    }
    let limit = i64::MAX as u128 + u128::from(negative);
    let mut total = 0u128;
    let mut count = 0;
    while !rest.is_empty() {
        let end = rest
            .find(|c: char| !c.is_ascii_digit() && c != '.')
            .unwrap_or(rest.len());
        let number = &rest[..end];
        rest = &rest[end..];
        let (whole, fraction) = number.split_once('.').unwrap_or((number, ""));
        if whole.is_empty() && fraction.is_empty()
            || !whole
                .bytes()
                .chain(fraction.bytes())
                .all(|c| c.is_ascii_digit())
        {
            return Err(invalid());
        }
        let units = [
            ("ns", 1u128),
            ("us", 1_000),
            ("µs", 1_000),
            ("μs", 1_000),
            ("ms", 1_000_000),
            ("s", 1_000_000_000),
            ("m", 60_000_000_000),
            ("h", 3_600_000_000_000),
        ];
        let Some((unit, scale)) = units.iter().find(|(unit, _)| rest.starts_with(unit)) else {
            return Err(invalid());
        };
        rest = &rest[unit.len()..];
        let mut integer = 0u128;
        for digit in whole.bytes() {
            integer = integer
                .checked_mul(10)
                .and_then(|n| n.checked_add(u128::from(digit - b'0')))
                .ok_or_else(invalid)?;
        }
        // Decimal multiplication from right to left retains exact nanoseconds,
        // even for a long fractional spelling, without a floating intermediate.
        let fractional = fraction.bytes().rev().fold(0u128, |carry, digit| {
            (u128::from(digit - b'0') * scale + carry) / 10
        });
        let part = integer
            .checked_mul(*scale)
            .and_then(|n| n.checked_add(fractional))
            .ok_or_else(invalid)?;
        total = total
            .checked_add(part)
            .filter(|n| *n <= limit)
            .ok_or_else(invalid)?;
        count += 1;
    }
    if count == 0 {
        return Err(invalid());
    }
    Ok(if negative {
        -(total as i128)
    } else {
        total as i128
    } as i64)
}

/// A usage error, in ob's own lines (STYLE S4): the `error:` message and
/// the `hint:` that follows it, if any.
pub(crate) struct Usage {
    pub(crate) message: String,
    pub(crate) hint: Option<String>,
}

impl Usage {
    fn new(message: impl Into<String>, hint: Option<String>) -> Self {
        Usage {
            message: message.into(),
            hint,
        }
    }
    fn syntax(message: impl Into<String>, path: &str) -> Self {
        Usage::new(message, Some(syntax_hint(path)))
    }
    /// A usage error of the command `path` names, with the hint every one
    /// gives: its syntax.
    pub(crate) fn named(message: impl Into<String>, path: &str) -> Self {
        Usage::syntax(message, path)
    }
}

pub(crate) fn syntax_hint(path: &str) -> String {
    format!("{path} --help shows the syntax")
}

/// A `validate` refusal of the command `path` names: a message that carries
/// its own hint keeps it in place of the syntax hint.
pub(crate) fn refusal(path: &str, message: String) -> Usage {
    let (message, hint) = match message.split_once("\nhint: ") {
        Some((message, hint)) => (message.to_owned(), hint.to_owned()),
        None => (message, syntax_hint(path)),
    };
    Usage::new(message, Some(hint))
}

/// The names `ob help` was given: each word after `help` but its options
/// and the `--` that ends them, after which every word is a name.
fn help_names<S: AsRef<str>>(words: &[S]) -> Vec<&str> {
    let mut ended = false;
    let mut names = Vec::new();
    for word in words.iter().skip(1).map(AsRef::as_ref) {
        if !ended && word == "--" {
            ended = true;
        } else if ended || !word.starts_with('-') {
            names.push(word);
        }
    }
    names
}

/// `ob help`'s words name a command or a topic, and it takes no option
/// with a value, so `--` there only ends its options: the names after it
/// are the ones it names without it, and the parser, which reads no
/// command name after `--`, is given them so. A word after `--` that
/// starts with `-` is a name no command or topic has; the `--` stays, and
/// the parser's error names it.
pub(crate) fn end_of_help_options(mut args: Vec<OsString>) -> Vec<OsString> {
    let words: Vec<_> = args.iter().skip(1).map(|a| a.to_string_lossy()).collect();
    if words.first().is_some_and(|w| w == "help")
        && let Some(end) = words.iter().position(|w| w == "--")
        && help_names(&words).iter().all(|name| !name.starts_with('-'))
    {
        args.remove(end + 1);
    }
    args
}

/// The command the words name, as far as they go: its path (`ob source
/// pull`) and its definition. Options are skipped; the first word that
/// names no subcommand ends the walk.
pub(crate) fn command_named<'a, S: AsRef<str>>(
    root: &'a Command,
    words: &[S],
) -> (String, &'a Command) {
    let mut path = String::from("ob");
    let mut current = root;
    for word in words.iter().map(AsRef::as_ref) {
        if word == "--" || current.get_subcommands().next().is_none() {
            break;
        }
        if word.starts_with('-') {
            continue;
        }
        let Some(sub) = current.find_subcommand(word) else {
            break;
        };
        path.push(' ');
        path.push_str(word);
        current = sub;
    }
    (path, current)
}

/// [`command_named`] for words whose options come before the command: in
/// `ob -F json show x`, `json` names no command and follows an option, so it
/// is taken for the option's value and does not end the walk.
fn command_past_values<'a, S: AsRef<str>>(root: &'a Command, words: &[S]) -> (String, &'a Command) {
    let mut kept: Vec<&str> = Vec::new();
    let mut after_option = false;
    for word in words.iter().map(AsRef::as_ref) {
        let names_none = command_named(root, &kept).1.find_subcommand(word).is_none();
        let option = word.starts_with('-') && word != "--";
        if option || !after_option || !names_none {
            kept.push(word);
        }
        after_option = option;
    }
    command_named(root, &kept)
}

/// A usage failure can precede clap's matches. Find invoke's reporting
/// options, respecting attached values, other options' operands and `--`.
pub(crate) fn invoke_usage_options<S: AsRef<str>>(root: &Command, words: &[S]) -> (bool, bool) {
    if words.first().map(AsRef::as_ref) != Some("invoke") {
        return (false, false);
    }
    let invoke = root.find_subcommand("invoke").expect("invoke command");
    let mut args = words.iter().skip(1).map(AsRef::as_ref).peekable();
    let (mut json, mut frames) = (false, false);
    while let Some(word) = args.next() {
        match word {
            "--" => break,
            "--frames" => frames = true,
            "-Fjson" | "-F=json" | "--format=json" => json = true,
            "-F" | "--format" => {
                json |= args.next_if(|value| !value.starts_with("--")) == Some("json")
            }
            _ if word
                .strip_prefix("--")
                .is_some_and(|name| long_takes_value(invoke, name)) =>
            {
                args.next_if(|value| !value.starts_with("--"));
            }
            _ => {}
        }
    }
    (json, frames)
}

/// Read source reporting options even when parsing the command failed.
pub(crate) fn source_usage_options<S: AsRef<str>>(root: &Command, words: &[S]) -> (bool, bool) {
    if words.first().map(AsRef::as_ref) != Some("source") {
        return (false, false);
    }
    let (_, leaf) = command_named(root, words);
    let mut args = words.iter().skip(1).map(AsRef::as_ref).peekable();
    let (mut json, mut quiet) = (false, false);
    while let Some(word) = args.next() {
        if word == "--" {
            break;
        }
        if let Some(long) = word.strip_prefix("--") {
            match long {
                "quiet" => quiet = true,
                "format=json" => json = true,
                "format" => json |= args.next_if(|arg| !arg.starts_with('-')) == Some("json"),
                _ if long_takes_value(leaf, long) => {
                    args.next_if(|arg| !arg.starts_with('-'));
                }
                _ => {}
            }
        } else if let Some(short) = word.strip_prefix('-') {
            for (index, name) in short.char_indices() {
                if name == 'q' {
                    quiet = true;
                }
                if name == 'F' {
                    let attached = &short[index + 1..];
                    json |= if attached.is_empty() {
                        args.next_if(|arg| !arg.starts_with('-')) == Some("json")
                    } else {
                        attached.trim_start_matches('=') == "json"
                    };
                    break;
                }
                if short_takes_value(leaf, name) {
                    if index + name.len_utf8() == short.len() {
                        args.next_if(|arg| !arg.starts_with('-'));
                    }
                    break;
                }
                if !short_flag(leaf, name) && name != 'h' {
                    break;
                }
            }
        }
    }
    (json, quiet)
}

/// A dash argument the parser would misread, said before it parses: a
/// word such as a file named `-h.obi.json`, which it would take as the
/// cluster `-h`, and a value that starts with `-` given after an option,
/// which it would not take as the value. Negative numbers and `-` are
/// values, and a short option's attached value (`-Fjson`) is its own.
pub(crate) fn misread_dash<S: AsRef<str>>(root: &Command, words: &[S]) -> Option<Usage> {
    let (path, leaf) = command_named(root, words);
    let mut wants_value: Option<String> = None;
    for word in words.iter().map(AsRef::as_ref) {
        if word == "--" {
            break;
        }
        let dashed = word.len() > 1
            && word.starts_with('-')
            && !word[1..].starts_with(|c: char| c.is_ascii_digit());
        if let Some(option) = wants_value.take() {
            if dashed {
                return Some(Usage::new(
                    format!("{option} needs a value"),
                    Some(format!(
                        "write a value that starts with - as {option}=<value>"
                    )),
                ));
            }
            continue;
        }
        if let Some(name) = word.strip_prefix("--") {
            if !name.contains('=') && long_takes_value(leaf, name) {
                wants_value = Some(word.to_owned());
            }
            continue;
        }
        if !dashed {
            continue;
        }
        let cluster = &word[1..];
        let first = cluster.chars().next().unwrap_or_default();
        if cluster[first.len_utf8()..].starts_with('=') && short_flag(leaf, first) {
            return Some(Usage::syntax(takes_no_value(&format!("-{first}")), &path));
        }
        if short_takes_value(leaf, first) {
            if cluster.len() == 1 {
                wants_value = long_of(leaf, first);
            }
            continue;
        }
        let letters = cluster.chars().all(|c| c.is_ascii_alphanumeric());
        // A cluster of the command's own switches, -h among them, is those
        // switches, as -hq and -qh are: one that holds anything else after
        // h, such as a file named -h.obi.json, is refused.
        let switches = cluster.chars().all(|c| c == 'h' || short_flag(leaf, c));
        if cluster.len() == 1 || letters && (first != 'h' || switches) {
            continue;
        }
        return Some(unknown_option(&path, leaf, word));
    }
    None
}

/// The arguments that name a document, which a name is never typed for.
const DOCUMENT_ARGUMENTS: [&str; 5] = ["obi", "shared-contract", "from", "patch", "provider-obi"];

/// The positional words of the command the words name, each with its
/// place in `words`: what is left after the command's own words, the
/// options and the values they take.
fn positional_words<S: AsRef<str>>(leaf: &Command, words: &[S], skip: usize) -> Vec<usize> {
    let mut found = Vec::new();
    let mut named = 0;
    let mut value_next = 0usize;
    let mut rest = false;
    for (at, word) in words.iter().map(AsRef::as_ref).enumerate() {
        if rest {
            found.push(at);
        } else if value_next > 0 {
            value_next -= 1;
        } else if word == "--" {
            rest = true;
        } else if let Some(name) = word.strip_prefix("--") {
            value_next = leaf
                .get_arguments()
                .find(|a| a.get_long() == Some(name) && needs_value(a))
                .map_or(0, |a| a.get_num_args().map_or(1, |n| n.min_values()));
        } else if word.len() > 1 && word.starts_with('-') {
            // Switches can be joined, and the value of the last option follows, or is
            // what is left of the word.
            let mut letters = word[1..].chars();
            let takes = letters.find(|&c| !short_flag(leaf, c));
            let takes = takes.is_some_and(|c| short_takes_value(leaf, c));
            value_next = usize::from(takes && letters.as_str().is_empty());
        } else if named < skip {
            named += 1;
        } else {
            found.push(at);
        }
    }
    found
}

/// Where in `words` an interface is named that the command reads, with the argument
/// it is for. `ob init` only writes the one it names.
pub(crate) fn interfaces_read<'a, S: AsRef<str>>(
    root: &'a Command,
    words: &[S],
) -> Vec<(usize, &'a str)> {
    let (path, leaf) = command_named(root, words);
    if path == "ob init" {
        return vec![];
    }
    let positionals: Vec<_> = leaf.get_positionals().collect();
    let named = |(nth, at): (usize, usize)| {
        // More words than arguments belong to the last one, if it can be repeated.
        let arg = positionals.get(nth).or_else(|| {
            let last = positionals.last();
            last.filter(|arg| arg.get_num_args().is_some_and(|n| n.max_values() > 1))
        })?;
        let id = arg.get_id().as_str();
        (id == ADDRESS || DOCUMENT_ARGUMENTS.contains(&id)).then_some((at, id))
    };
    let places = positional_words(leaf, words, path.split(' ').count() - 1);
    places.into_iter().enumerate().filter_map(named).collect()
}
/// The argument of `ob get`, which takes an address and no file.
pub(crate) const ADDRESS: &str = "address";

/// A name typed where the document goes and the document typed after it,
/// as in `ob invoke createTask tasks.obi.json`: the name names no file,
/// and the word in the name's place is a file or a URL. ob says what the
/// command would have said, that the first does not exist, with its code,
/// and gives the command with the two in their places. `exists` and
/// `is_file` ask the file system; the grammar itself opens nothing.
pub(crate) fn swapped_document<S: AsRef<str>>(
    root: &Command,
    words: &[S],
    exists: impl Fn(&str) -> bool,
    is_file: impl Fn(&str) -> bool,
) -> Option<Usage> {
    let (path, leaf) = command_named(root, words);
    let mut positionals = leaf.get_positionals();
    let first = positionals.next()?;
    let second = positionals.next()?;
    if first.get_id() != "obi" || DOCUMENT_ARGUMENTS.contains(&second.get_id().as_str()) {
        return None;
    }
    let places = positional_words(leaf, words, path.split(' ').count() - 1);
    let (&at, &other) = (places.first()?, places.get(1)?);
    let (name, document) = (words[at].as_ref(), words[other].as_ref());
    // A URL cannot name a writable file.
    let url = crate::obi::read_only;
    if name == "-" || url(name) || exists(name) || document == "-" {
        return None;
    }
    if !url(document) && !is_file(document) {
        return None;
    }
    let mut corrected: Vec<&str> = words.iter().map(AsRef::as_ref).collect();
    corrected.swap(at, other);
    let command: Vec<String> = corrected
        .iter()
        .map(|word| crate::text::shell(word).into_owned())
        .collect();
    Some(Usage::new(
        crate::obi::missing(name).line(),
        Some(format!(
            "the document comes first: ob {}",
            command.join(" ")
        )),
    ))
}

fn long_of(command: &Command, short: char) -> Option<String> {
    command
        .get_arguments()
        .find(|arg| arg.get_short() == Some(short))
        .and_then(|arg| arg.get_long())
        .map(|long| format!("--{long}"))
}

fn long_takes_value(command: &Command, name: &str) -> bool {
    command
        .get_arguments()
        .any(|arg| arg.get_long() == Some(name) && needs_value(arg))
}

fn short_takes_value(command: &Command, short: char) -> bool {
    command
        .get_arguments()
        .any(|arg| arg.get_short() == Some(short) && needs_value(arg))
}

/// Whether the command's option written `name` (`--dry-run`, `-q`) is a flag,
/// which takes no value.
fn flag(command: &Command, name: &str) -> bool {
    command.get_arguments().any(|arg| {
        let named = match name.strip_prefix("--") {
            Some(long) => arg.get_long() == Some(long),
            None => name.strip_prefix('-').and_then(|s| s.chars().next()) == arg.get_short(),
        };
        named && !arg.is_positional() && !arg.get_action().takes_values()
    })
}
fn short_flag(command: &Command, short: char) -> bool {
    flag(command, &format!("-{short}"))
}
/// A value given to a flag (section 3, choice 79): `--dry-run=false`.
fn takes_no_value(typed: &str) -> String {
    format!("{} takes no value", crate::text::visible(typed))
}

/// An option that takes the next word as its value: not a flag, and not
/// one whose value follows `=` (`--apply=<entry>`).
fn needs_value(arg: &clap::Arg) -> bool {
    arg.get_action().takes_values()
        && arg.get_num_args().is_none_or(|n| n.min_values() > 0)
        && !arg.is_require_equals_set()
}

/// The value name of the option the parser refused, `display` as clap
/// shows it (`--apply[=<entry>]`), when its value is optional and follows
/// `=`: `entry`.
fn optional_value<'a>(command: &'a Command, display: &str) -> Option<&'a str> {
    let long = display
        .trim_start_matches('-')
        .split(['=', '[', ' '])
        .next()?;
    let arg = command
        .get_arguments()
        .find(|arg| arg.get_long() == Some(long))?;
    let optional =
        arg.is_require_equals_set() && arg.get_num_args().is_some_and(|n| n.min_values() == 0);
    optional
        .then(|| arg.get_value_names().and_then(|names| names.first()))?
        .map(|name| name.as_str())
}

/// How an option is written in a message: its short form when it has one,
/// as the pages and the draft write `-F`.
fn option_name(command: &Command, display: &str) -> String {
    let long = display
        .trim_start_matches('-')
        .split([' ', '=', '['])
        .next()
        .unwrap_or_default();
    if !display.starts_with("--") {
        return display.to_owned();
    }
    command
        .get_arguments()
        .find(|arg| arg.get_long() == Some(long))
        .and_then(|arg| arg.get_short())
        .map_or_else(|| format!("--{long}"), |short| format!("-{short}"))
}

/// Several things in prose: `a`, `a or b`, `a, b or c`.
fn either(items: &[String], last: &str) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., final_item] => format!("{} {last} {final_item}", rest.join(", ")),
    }
}

/// A suggestion that names something that exists, when the typed word is
/// close to it: within a third of its length, one swap of neighbours, or
/// the start, two characters or more, of exactly one name (`ob operation
/// ad` means add).
fn close<'a>(word: &str, names: &[&'a str]) -> Option<&'a str> {
    crate::validate::suggest_key(word, names.iter().copied())
        .or_else(|| {
            names.iter().copied().find(|name| {
                let (a, b): (Vec<char>, Vec<char>) =
                    (word.chars().collect(), name.chars().collect());
                a.len() == b.len() && {
                    let differ: Vec<usize> = (0..a.len()).filter(|&i| a[i] != b[i]).collect();
                    matches!(differ[..], [i, j] if j == i + 1 && a[i] == b[j] && a[j] == b[i])
                }
            })
        })
        .or_else(|| {
            if word.chars().count() < 2 {
                return None;
            }
            let mut starting = names
                .iter()
                .copied()
                .filter(|name| name.len() > word.len() && name.starts_with(word));
            let first = starting.next()?;
            starting.next().is_none().then_some(first)
        })
}

/// One argument more than `path` takes. After ob invoke's operation it can
/// only be meant as a value to send, so it is never repeated, as no value
/// is, since it may be a secret; the line says how a value is given.
fn no_further_argument(path: &str, arg: &str) -> String {
    if CommandId::from_path(path) == Some(CommandId::Invoke) {
        return format!("{path} takes no further argument; a value to send is given with --input");
    }
    format!(
        "{path} takes no further argument {}",
        crate::json::quoted(arg)
    )
}

/// The parser's error, said in ob's words (STYLE S4).
pub(crate) fn parser_error<S: AsRef<str>>(
    root: &Command,
    words: &[S],
    error: &clap::Error,
) -> Usage {
    use clap::error::{ContextKind, ContextValue, ErrorKind};
    let (path, leaf) = command_named(root, words);
    let string = |kind| match error.get(kind) {
        Some(ContextValue::String(s)) => Some(s.clone()),
        _ => None,
    };
    let strings = |kind| match error.get(kind) {
        Some(ContextValue::Strings(s)) => s.clone(),
        Some(ContextValue::String(s)) => vec![s.clone()],
        _ => Vec::new(),
    };
    let arg = string(ContextKind::InvalidArg).unwrap_or_default();
    let in_help = path == "ob help" || path.starts_with("ob help ");
    match error.kind() {
        ErrorKind::InvalidSubcommand => {
            let word = string(ContextKind::InvalidSubcommand).unwrap_or_default();
            unknown_command(&path, leaf, words, &word)
        }
        // After `--` every word is an argument, so the word is one too many
        // and no option is suggested for it.
        ErrorKind::UnknownArgument if !in_help && after_options(&path, leaf, words, &arg) => {
            Usage::syntax(no_further_argument(&path, &arg), &path)
        }
        // After `--`, a word of ob help's that starts with - is a name too.
        ErrorKind::UnknownArgument if in_help && help_names(words).contains(&arg.as_str()) => {
            unknown_command(&path, leaf, words, &arg)
        }
        ErrorKind::UnknownArgument if arg.starts_with('-') => {
            let typed = typed_argument(words, &arg);
            let (named, command) = command_past_values(root, words);
            if takes(command, &typed) {
                return unknown_option(&named, command, &typed);
            }
            unknown_option(&path, leaf, &typed)
        }
        ErrorKind::UnknownArgument => {
            let message = no_further_argument(&path, &arg);
            // A word one of the command's options takes as a value, such
            // as invoke for --job: the option was left out.
            match option_taking(leaf, &arg) {
                Some(name) => Usage::new(message, Some(format!("did you mean {name} {arg}?"))),
                None => Usage::syntax(message, &path),
            }
        }
        // A flag takes no value, so `--dry-run=false` is refused, never read
        // as a switch (section 3, choice 79).
        ErrorKind::TooManyValues if flag(leaf, &arg) => {
            Usage::syntax(takes_no_value(&typed_argument(words, &arg)), &path)
        }
        // An option whose value is optional, given an empty one after `=`,
        // names nothing: it is not the option alone, which may do more.
        ErrorKind::InvalidValue if let Some(value) = optional_value(leaf, &arg) => {
            let name = option_name(leaf, &arg);
            Usage::new(
                format!("{name}= is empty, so it names no {value}"),
                Some(format!(
                    "give one after =, as {name}=<{value}>, or {name} alone, with no ="
                )),
            )
        }
        ErrorKind::InvalidValue => {
            let name = option_name(leaf, &arg);
            let valid = strings(ContextKind::ValidValue);
            let bad = string(ContextKind::InvalidValue).unwrap_or_default();
            let message = match (bad.is_empty(), valid.is_empty()) {
                (true, true) => format!("{name} needs a value"),
                (true, false) => format!("{name} needs a value: {}", either(&valid, "or")),
                (false, _) => format!(
                    "{name} takes {}, not {}",
                    either(&valid, "or"),
                    crate::json::quoted(&bad)
                ),
            };
            let valid: Vec<&str> = valid.iter().map(String::as_str).collect();
            match close(&bad, &valid).filter(|_| !bad.is_empty()) {
                Some(value) => Usage::new(message, Some(format!("did you mean {name} {value}?"))),
                None => Usage::syntax(message, &path),
            }
        }
        ErrorKind::ValueValidation => {
            let name = option_name(leaf, &arg);
            let bad = string(ContextKind::InvalidValue).unwrap_or_default();
            let message = if name == "--timeout" {
                format!("{name} {}", duration_nanos("").unwrap_err())
            } else if bad.parse::<i128>().is_ok() {
                format!("{name} takes an integer from -9007199254740991 to 9007199254740991")
            } else {
                format!("{name} takes an integer, such as 10 or -5")
            };
            Usage::syntax(message, &path)
        }
        ErrorKind::MissingRequiredArgument => {
            let missing = strings(ContextKind::InvalidArg);
            Usage::syntax(format!("{path} needs {}", either(&missing, "and")), &path)
        }
        ErrorKind::ArgumentConflict => {
            let name = option_name(leaf, &arg);
            let prior = strings(ContextKind::PriorArg);
            let message = match prior.first() {
                Some(other) if *other != arg => {
                    format!("{name} does not combine with {}", option_name(leaf, other))
                }
                _ => format!("{name} can be given only once"),
            };
            Usage::syntax(message, &path)
        }
        ErrorKind::NoEquals => {
            let name = option_name(leaf, &arg);
            Usage::syntax(
                format!("{name} takes its value after =, as {name}=<value>"),
                &path,
            )
        }
        ErrorKind::InvalidUtf8 => Usage::syntax("an argument is not valid UTF-8", &path),
        _ => Usage::syntax(fallback(error), &path),
    }
}

/// Whether the argument the parser refused is a word typed after the `--`
/// that ends the options, where no word is an option (`ob help
/// documents`): the word in the place past the command's last positional
/// argument, as [`positional_words`] counts them, and not an option the
/// command does not take typed before the `--`, which the parser would have
/// refused first. The first `--` ends the options, as in [`misread_dash`].
fn after_options<S: AsRef<str>>(path: &str, leaf: &Command, words: &[S], refused: &str) -> bool {
    let Some(end) = words.iter().position(|w| w.as_ref() == "--") else {
        return false;
    };
    let slots = leaf.get_positionals().fold(0usize, |n, arg| {
        n.saturating_add(arg.get_num_args().map_or(1, |r| r.max_values()))
    });
    let places = positional_words(leaf, words, path.split(' ').count() - 1);
    let extra = places
        .get(slots)
        .is_some_and(|&at| at > end && words[at].as_ref() == refused);
    // The parser reports a long option without the value given after `=`.
    let typed_before = words[..end].iter().map(AsRef::as_ref).any(|w| {
        w == refused
            || refused.starts_with("--")
                && w.strip_prefix(refused).is_some_and(|v| v.starts_with('='))
    });
    extra && !(typed_before && !takes(leaf, refused))
}

/// Whether the command takes the option the parser reports as `option`,
/// such as `--name` or `-F`.
fn takes(command: &Command, option: &str) -> bool {
    command
        .get_arguments()
        .any(|arg| match option.strip_prefix("--") {
            Some(long) => arg.get_long() == Some(long),
            None => arg.get_short().is_some_and(|c| option == format!("-{c}")),
        })
}

/// `ob --version` with anything else, which the parser would ignore: the
/// version line has no other form, so a word beside it is refused (S4).
pub(crate) fn version_with<S: AsRef<str>>(words: &[S]) -> Option<Usage> {
    let extra = words
        .iter()
        .map(AsRef::as_ref)
        .find(|w| !matches!(*w, "--version" | "-V"))?;
    let (message, hint) = if extra.starts_with('-') {
        let option = extra.split('=').next().unwrap_or(extra);
        (
            format!(
                "ob --version takes no {} option",
                crate::text::visible(option)
            ),
            syntax_hint("ob"),
        )
    } else {
        (
            format!(
                "ob --version takes no further argument {}",
                crate::json::quoted(extra)
            ),
            syntax_hint("ob"),
        )
    };
    Some(Usage::new(message, Some(hint)))
}

/// The one option of `leaf` that takes `word` as one of its fixed values,
/// as written in a message.
fn option_taking(leaf: &Command, word: &str) -> Option<String> {
    let mut taking = leaf.get_arguments().filter(|a| {
        !a.is_positional()
            && a.get_possible_values()
                .iter()
                .any(|v| !v.is_hide_set() && v.get_name() == word)
    });
    let option = taking.next()?;
    if taking.next().is_some() {
        return None;
    }
    let long = option.get_long()?;
    Some(option_name(leaf, &format!("--{long}")))
}

/// Any other parser error: its first line, without the parser's layout.
fn fallback(error: &clap::Error) -> String {
    let rendered = error.render().to_string();
    let line = rendered.lines().next().unwrap_or_default();
    let line = line.strip_prefix("error: ").unwrap_or(line);
    crate::text::visible(&line.replace('\'', "")).into_owned()
}

/// The commands below `leaf` that its page lists.
fn shown_commands(leaf: &Command) -> Vec<&str> {
    let shown = leaf.get_subcommands().filter(|sub| !sub.is_hide_set());
    shown.map(Command::get_name).collect()
}

/// A word that names no command: `ob has no <words> command` (spine,
/// section 3), with a suggestion only when one is close.
fn unknown_command<S: AsRef<str>>(path: &str, leaf: &Command, words: &[S], word: &str) -> Usage {
    if path == "ob help" || path.starts_with("ob help ") {
        let named = help_names(words);
        let names = shown_commands(leaf);
        let hint = match close(word, &names) {
            Some(name) => format!("did you mean {} {name}?", path.trim_start_matches("ob ")),
            None => "ob help lists them".to_owned(),
        };
        return Usage::new(
            format!(
                "ob help has no topic or command named {}",
                crate::json::quoted(&named.join(" "))
            ),
            Some(hint),
        );
    }
    let names = shown_commands(leaf);
    let hint = close(word, &names).map(|name| {
        let group = path.strip_prefix("ob").unwrap_or(path).trim_start();
        let suggested = if group.is_empty() {
            name.to_owned()
        } else {
            format!("{group} {name}")
        };
        format!("did you mean {suggested}?")
    });
    // With no name close to it, the page that lists the commands.
    let hint = hint.or_else(|| Some(format!("{path} --help lists the commands")));
    let group = &path["ob".len()..];
    let shown = crate::text::visible(word);
    Usage::new(format!("ob has no{group} {shown} command"), hint)
}

/// An option the command does not take: a mistyped option gets the one it
/// is close to, `--json` gets `-F json`, and a word that looks like a file
/// name gets the two ways to name a file that starts with `-`. One that the
/// command does take was typed before its name, as in `ob --quiet show`, and
/// options follow the command (`ob <command> [options]`).
fn unknown_option(path: &str, leaf: &Command, typed: &str) -> Usage {
    let shown = crate::text::visible(typed);
    if takes(leaf, typed) {
        return Usage::new(
            format!("{shown} is given before the command that takes it"),
            Some(format!("options follow the command: {path} {shown} ...")),
        );
    }
    let message = format!("{path} takes no {shown} option");
    let has_format = leaf.get_arguments().any(|a| a.get_long() == Some("format"));
    let longs: Vec<&str> = leaf.get_arguments().filter_map(|a| a.get_long()).collect();
    let hint = if typed == "--json" && has_format {
        "did you mean -F json?".to_owned()
    } else if let Some(name) = typed
        .strip_prefix("--")
        .and_then(|name| close(name.split('=').next().unwrap_or(name), &longs))
    {
        format!("did you mean --{name}?")
    } else if looks_like_a_file(typed) && leaf.get_positionals().next().is_some() {
        format!(
            "to name the file {shown}, write {} or put -- before it",
            crate::text::document_argument(typed)
        )
    } else {
        syntax_hint(path)
    };
    Usage::new(message, Some(hint))
}

fn looks_like_a_file(word: &str) -> bool {
    word.contains(['.', '/'])
}

/// The argument as typed: the parser reports a long option without the
/// value given to it after `=`.
fn typed_argument<S: AsRef<str>>(words: &[S], reported: &str) -> String {
    let Some(long) = reported.strip_prefix("--") else {
        return reported.to_owned();
    };
    let long = long.split([' ', '=']).next().unwrap_or(long);
    words
        .iter()
        .map(AsRef::as_ref)
        .take_while(|w| *w != "--")
        .find_map(|w| {
            let name = w.strip_prefix("--")?.split('=').next()?;
            (name == long).then(|| format!("--{name}"))
        })
        .unwrap_or_else(|| reported.to_owned())
}
