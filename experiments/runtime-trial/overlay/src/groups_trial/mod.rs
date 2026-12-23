//! PD-8 trial: named groups of commands, served side by side. The first
//! argument opts one run in:
//!
//! ```text
//! ob --groups-trial <state> -- <group> <command> [<word>...]
//! ```
//!
//! prints as JSON the whole answer of a command called through a binding, where
//! without the option an answer's only member is printed alone:
//!
//! ```text
//! ob --groups-trial <state> --json-answer -- <group> <command> [<word>...]
//! ```
//!
//! reads the file of such a command as the operation's whole input in JSON,
//! where without the option it is a text: the value of the only member that
//! the input schema itself lists as required, or else the whole input. The
//! two options can be given together, in any order:
//!
//! ```text
//! ob --groups-trial <state> --json-input -- <group> <command> <file>
//! ```
//!
//! or lists every group and command as JSON, and runs none:
//!
//! ```text
//! ob --groups-trial <state> --catalogue
//! ```
//!
//! or prints as JSON the name, the revision and both exact texts of one
//! registered group, and runs none:
//!
//! ```text
//! ob --groups-trial <state> --copy <group>
//! ```
//!
//! or prints one text of the bundled toolkit, with no state to name:
//!
//! ```text
//! ob --groups-trial-export <text>
//! ```
//!
//! That is a harness for the trial and proposes no syntax for ob. This file
//! is the terminal edge. [group] admits, [invoke] performs, [natives] is what
//! is compiled in and [store] is what is registered. An application with
//! bindings is called through the runtime trial's [host] and its registry of
//! [primitives], which are used here as they are.
mod group;
mod invoke;
mod natives;
mod store;

use crate::{
    exit::Status,
    json::{self, Json},
    obi::Problem,
    output::{self, Warning, Warnings},
    runtime_trial::{host, primitives},
    text,
};
use clap::{Arg, ArgAction, Command};
use group::{Group, Row, Summary, digest};
use invoke::{Bound, Call, Compiled, Invoker};
use natives::{RUNTIME, TOOLKIT};
use serde_json::{Value, json};
use std::{
    ffi::OsString,
    fs::File,
    io::{self, IsTerminal, Write},
    path::Path,
};

const MARKER: &str = "--groups-trial";
const CATALOGUE: &str = "--catalogue";
const COPY: &str = "--copy";
/// These come before the `--`, so they take no name from a command's own flags.
const JSON_INPUT: &str = "--json-input";
const JSON_ANSWER: &str = "--json-answer";
const EXPORT: &str = "--groups-trial-export";
/// Test instrumentation: names a new file for [Trace].
const TRACE: &str = "OB_GROUPS_TRIAL_TRACE";
/// The most characters a help page shows of an OBI's description, or of an
/// operation's key in a list of them.
const DESCRIPTION: usize = 400;
/// What the file of a text command is, and what it is under [JSON_INPUT].
const TEXT_FILE: &str = "\
The input, as plain text: a path, or - for standard input.
An empty one is an empty text";
const JSON_FILE: &str = "\
The operation's whole input, as one JSON value: a path, or -
for standard input. An empty one is an error";

/// What a run is given before the `--`.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Options {
    /// [JSON_INPUT]: the file is the operation's whole input, as JSON.
    input: bool,
    /// [JSON_ANSWER]: the answer is to be the operation's whole one, as JSON.
    answer: bool,
}

impl Options {
    /// Each option at most once and in any order, and nothing else.
    fn read(given: &[OsString]) -> Result<Self, Problem> {
        let wrong = |what: String| {
            trouble(what).hint(format!(
                "the options there are {JSON_INPUT} and {JSON_ANSWER}, each at most once"
            ))
        };
        let mut options = Self::default();
        for flag in given {
            let (option, name) = match flag.to_str() {
                Some(JSON_INPUT) => (&mut options.input, JSON_INPUT),
                Some(JSON_ANSWER) => (&mut options.answer, JSON_ANSWER),
                _ => {
                    let flag = json::quoted(&flag.to_string_lossy());
                    return Err(wrong(format!(
                        "{MARKER} does not take {flag} between the state directory and --"
                    )));
                }
            };
            if std::mem::replace(option, true) {
                return Err(wrong(format!(
                    "{MARKER} was given {name} more than once before --"
                )));
            }
        }
        Ok(options)
    }

    fn names(self) -> Vec<&'static str> {
        let all = [(self.input, JSON_INPUT), (self.answer, JSON_ANSWER)];
        let given = all.into_iter().filter(|(given, _)| *given);
        given.map(|(_, name)| name).collect()
    }
}

/// The run's status, if its first argument opts it in.
pub(crate) fn run(args: &[OsString]) -> Option<io::Result<u8>> {
    match args.get(1)?.to_str()? {
        MARKER => Some(start(&args[2..])),
        EXPORT => Some(export(&args[2..])),
        _ => None,
    }
}

/// Print one text of the toolkit compiled in. No file is read or made, no
/// primitive is entered and nothing is registered.
fn export(args: &[OsString]) -> io::Result<u8> {
    let text = match args {
        [flag] if flag == "--help" || flag == "-h" => return crate::print(export_page()),
        [which] => which.to_str().and_then(exported),
        _ => None,
    };
    let Some(text) = text else {
        let usage = format!(
            "{EXPORT} needs one of toolkit-obi, toolkit-grants, application-obi and \
             application-grants; {EXPORT} --help describes them"
        );
        return fail(&trouble(usage));
    };
    let warnings = Warnings::new(false, io::stdout().is_terminal());
    let written = output::unless_gone(output::result(text, &warnings));
    let _ = warnings.print(&mut output::stderr());
    written.map(|()| Status::Done.code())
}

fn exported(which: &str) -> Option<String> {
    let toolkit = natives::toolkit();
    match which {
        "toolkit-obi" => Some(toolkit.obi),
        "toolkit-grants" => Some(toolkit.grants),
        "application-obi" => Some(application(&toolkit).obi),
        "application-grants" => Some(application(&toolkit).grants),
        _ => None,
    }
}

fn export_page() -> String {
    let toolkit = natives::toolkit();
    let (kept, left) = parted(&toolkit);
    let (kept, left) = (operations(&kept), operations(&left));
    let reached = natives::TEXT.iter().filter(|text| text.shared().is_some());
    let reached: Vec<&str> = reached.map(|text| text.id).collect();
    let reached = text::series(&reached, "and");
    format!(
        "\
Print one text of the toolkit built into this ob. No file is read or made, and
nothing is registered.

Usage: ob {EXPORT} <text>

Texts:
  toolkit-obi         The toolkit's OBI, byte for byte
  toolkit-grants      The toolkit's grants, byte for byte
  application-obi     An editable OBI with part of the toolkit's operations, and
                      the bindings and sources of those. Its description says
                      which ob it came from
  application-grants  The grants for application-obi

The application texts are a subset because a registered group can be granted
only text.* primitives. The toolkit's own registry.* and document.validate are
not among them, so the toolkit texts cannot be registered as a pair.

The toolkit texts are also what runtime recover writes to a new state directory.
That copy is to read and edit, and the built-in toolkit does not use it. The
application texts are the example to register: toolkit register takes them as
they are, and toolkit refresh replaces them with an edit.

An operation added to application-obi needs a grant and, while that OBI has any
binding, a binding of its own. Without the binding it can be registered and is
listed, but a call of it fails: the primitive granted is not run instead. The
primitives that a binding can reach are {reached}.

In this build:
  Kept:     {kept}
  Left out: {left}
"
    )
}

/// The toolkit's rows that a registration can be granted, and the others.
fn parted(toolkit: &Group) -> (Vec<&Row>, Vec<&Row>) {
    let grantable = |row: &&Row| natives::TEXT.iter().any(|text| text.id == row.native.id);
    toolkit.rows.iter().partition(grantable)
}

fn operations(rows: &[&Row]) -> String {
    let names: Vec<&str> = rows.iter().map(|row| row.operation.as_str()).collect();
    text::series(&names, "and")
}

/// Where the application copy came from, in words that an edit of the copy
/// does not make untrue.
fn origin(toolkit: &Group) -> String {
    let (kept, left) = parted(toolkit);
    format!(
        "Exported from the toolkit built into ob {}, whose OBI has SHA-256 {}. The export kept \
         {} and left out {}, whose primitives a registered group cannot be granted.",
        env!("CARGO_PKG_VERSION"),
        digest(&toolkit.obi),
        operations(&kept),
        operations(&left)
    )
}

/// The part of the toolkit that a registration can be granted, admitted as
/// one would be. It leaves out the OBI's name and version, which are those of
/// the whole toolkit, and its description is its origin.
fn application(toolkit: &Group) -> Group {
    let (rows, _) = parted(toolkit);
    let kept = |operation: &str| rows.iter().any(|row| row.operation == operation);
    let mut obi: Value = serde_json::from_str(&toolkit.obi).expect("an admitted OBI is JSON");
    let root = obi.as_object_mut().expect("an admitted OBI is an object");
    root.retain(|member, _| member != "name" && member != "version");
    root.insert("description".to_owned(), origin(toolkit).into());
    let operations = root.get_mut("operations").and_then(Value::as_object_mut);
    operations
        .expect("an admitted OBI has operations")
        .retain(|key, _| kept(key));
    retain_bindings(root, kept);
    let grant = |row: &&Row| {
        let (name, operation, native) = (&row.command, &row.operation, row.native.id);
        json!({"name": name, "operation": operation, "native": native})
    };
    let expose: Vec<Value> = rows.iter().map(grant).collect();
    let [obi, grants] = [obi, json!({"expose": expose})].map(|value| format!("{value:#}\n"));
    let revision = group::Revision::Registered(1);
    group::admit("application", revision, obi, grants, &[&natives::TEXT])
        .expect("what a registration can be granted is admitted")
}

/// Keep the bindings of the operations that are `kept` and the sources those
/// name, and neither member where it would be empty.
fn retain_bindings(root: &mut serde_json::Map<String, Value>, kept: impl Fn(&str) -> bool) {
    let mut used: Vec<String> = Vec::new();
    if let Some(bindings) = root.get_mut("bindings").and_then(Value::as_object_mut) {
        bindings.retain(|_, binding| binding["operation"].as_str().is_some_and(&kept));
        let source = |binding: &Value| binding["source"].as_str().map(str::to_owned);
        used.extend(bindings.values().filter_map(source));
    }
    if let Some(sources) = root.get_mut("sources").and_then(Value::as_object_mut) {
        sources.retain(|key, _| used.contains(key));
    }
    root.retain(|member, value| {
        !matches!(member.as_str(), "bindings" | "sources")
            || value.as_object().is_some_and(|entries| !entries.is_empty())
    });
}

fn trouble(message: String) -> Problem {
    Problem::new(Status::Trouble, "", message)
}

fn refused(message: String) -> Problem {
    Problem::new(Status::Refused, "", message)
}

/// One of the trial's own flags where the state directory goes: the directory
/// was left out. Taken as its name, the flag would be ignored in silence.
fn stateless(args: &[OsString]) -> Option<Problem> {
    let first = args.first()?;
    let flags = [JSON_INPUT, JSON_ANSWER, CATALOGUE, COPY];
    let flag = flags.into_iter().find(|flag| first == flag)?;
    let missing = format!("{MARKER} needs a state directory before {flag}");
    let hint = format!("a state directory of that name is given as ./{flag}");
    Some(trouble(missing).hint(hint))
}

/// The state directory, the options between it and the first `--` after it,
/// and the words that follow.
fn parts(args: &[OsString]) -> Result<(&Path, Options, &[OsString]), Problem> {
    let split = args.split_first().and_then(|(state, rest)| {
        let end = rest.iter().position(|arg| arg == "--")?;
        (!state.is_empty()).then(|| (Path::new(state), &rest[..end], &rest[end + 1..]))
    });
    let Some((state, given, words)) = split else {
        return Err(trouble(format!(
            "{MARKER} needs a state directory and -- before the group, or a state directory \
             and {CATALOGUE} alone, or a state directory, {COPY} and one registered group"
        )));
    };
    Ok((state, Options::read(given)?, words))
}

fn start(args: &[OsString]) -> io::Result<u8> {
    if let Some(problem) = stateless(args) {
        return fail(&problem);
    }
    if let [state, flag] = args
        && !state.is_empty()
        && flag == CATALOGUE
    {
        return catalogue(Path::new(state));
    }
    if let [state, flag, name] = args
        && !state.is_empty()
        && flag == COPY
    {
        return copy(Path::new(state), &name.to_string_lossy());
    }
    let (state, options, words) = match parts(args) {
        Ok(parts) => parts,
        Err(problem) => return fail(&problem),
    };
    // Opened first, so that a trace that cannot be had stops the call.
    let mut trace = Trace::requested()?;
    let warnings = Warnings::new(false, io::stdout().is_terminal());
    let groups = match present(state, words, &warnings) {
        Ok(groups) => groups,
        Err(problem) => return fail(&problem),
    };
    let status = match resolve(&groups, words, options) {
        Ok((group, row, words)) => {
            let call = Call {
                state,
                group,
                row,
                words: &words,
                options,
            };
            trace.called(&call)?;
            // One or the other, whatever becomes of the call.
            let bound = Bound::default();
            let invoker: &dyn Invoker = if row.bound { &bound } else { &Compiled };
            let status = match invoker.invoke(&call) {
                Ok(answer) => output::unless_gone(output::result(answer, &warnings))
                    .map(|()| Status::Done.code()),
                Err(problem) => fail(&problem),
            };
            trace.entered(&bound.steps()).and(status)
        }
        Err(error) if !error.use_stderr() => crate::print(error),
        Err(error) => {
            let (shown, _) = text::displayed(&error.to_string());
            output::stderr().write_all(shown.as_bytes())?;
            Ok(Status::Trouble.code())
        }
    };
    let _ = warnings.print(&mut output::stderr());
    status
}

/// List the groups and commands for a program, such as one that completes
/// words. They are read from the [page] that prints help and parses a call,
/// so the three cannot differ. What a command needs of its OBI's bindings is
/// told from its row. A group that cannot be served is a warning.
fn catalogue(state: &Path) -> io::Result<u8> {
    let mut trace = Trace::requested()?;
    let warnings = Warnings::new(false, io::stdout().is_terminal());
    let groups = match present(state, &[], &warnings) {
        Ok(groups) => groups,
        Err(problem) => return fail(&problem),
    };
    let page = page(&groups, Options::default());
    let members = vec![("groups", entries(&page, &groups))];
    let written = json::report(&mut output::stdout(), members, &warnings);
    let _ = warnings.print(&mut output::stderr());
    // No step was taken, and a primitive entered all the same would show.
    trace.entered(&[])?;
    output::unless_gone(written).map(|()| Status::Done.code())
}

/// Give a registered group back to a program, which can make files of its
/// texts, edit them and refresh the revision that came with them. A built-in
/// group is not registered, and [export] has the toolkit's texts.
fn copy(state: &Path, name: &str) -> io::Result<u8> {
    let mut trace = Trace::requested()?;
    let copied = match store::copy(state, name) {
        Ok(copied) => copied,
        Err(problem) => return fail(&problem),
    };
    let warnings = Warnings::new(false, io::stdout().is_terminal());
    let written = output::result(copied, &warnings);
    let _ = warnings.print(&mut output::stderr());
    // As for the catalogue: a primitive entered all the same would show.
    trace.entered(&[])?;
    output::unless_gone(written).map(|()| Status::Done.code())
}

/// The groups of `page`, which was made from `groups` and has their order and
/// that of their rows, each with its commands.
fn entries(page: &Command, groups: &[Group]) -> Json {
    let command = |(command, row): (&Command, &Row)| {
        let mut members = entry(command);
        members.push(("binding", Json::string(binding(row))));
        Json::Object(members)
    };
    let group = |(page, group): (&Command, &Group)| {
        let commands = page.get_subcommands().zip(&group.rows).map(command);
        let mut members = entry(page);
        members.push(("commands", Json::Array(commands.collect())));
        Json::Object(members)
    };
    Json::Array(page.get_subcommands().zip(groups).map(group).collect())
}

/// The name of a group or command, and the line help has for it.
fn entry(command: &Command) -> json::Members {
    let about = command.get_about().map(ToString::to_string);
    vec![
        ("name", Json::string(command.get_name())),
        ("description", Json::string(about.unwrap_or_default())),
    ]
}

/// Whether a call of `row` needs a binding and its OBI declares one, which is
/// not to say that the binding is usable. A description can imitate the label
/// that help adds, and cannot change this.
fn binding(row: &Row) -> &'static str {
    match (row.bound, row.declares_binding) {
        (false, _) => "not-required",
        (true, true) => "declared",
        (true, false) => "missing",
    }
}

/// The groups this run needs. One named by the first word is all that is
/// read, so the built-in ones read no state, the runtime's does not admit the
/// toolkit, and a registered one does not depend on another. Otherwise it is
/// every group that can be served, and a warning for each that cannot.
fn present(state: &Path, words: &[OsString], warnings: &Warnings) -> Result<Vec<Group>, Problem> {
    let named = words.first().and_then(|word| word.to_str());
    match named {
        Some(RUNTIME) => return Ok(vec![natives::runtime()]),
        Some(TOOLKIT) => return Ok(vec![natives::toolkit()]),
        Some(name) if group::is_name(name) => {
            if let Some(group) = store::load(state, name)? {
                return Ok(vec![group]);
            }
        }
        _ => {}
    }
    let mut groups = vec![natives::runtime(), natives::toolkit()];
    match store::names(state) {
        Err(problem) => warnings.add(warning(problem)),
        Ok(names) => {
            for name in names {
                match store::load(state, &name) {
                    Ok(group) => groups.extend(group),
                    Err(problem) => warnings.add(warning(problem)),
                }
            }
        }
    }
    Ok(groups)
}

/// The same words where the run goes on. A report has the message and not the
/// hints, which are for a person.
fn warning(problem: Problem) -> Warning {
    Warning::new(problem.message).hints(problem.hints)
}

/// The one row the words name, and the words for it, or the help or usage
/// error that the same rows make.
fn resolve<'g>(
    groups: &'g [Group],
    words: &[OsString],
    options: Options,
) -> Result<(&'g Group, &'g Row, Vec<String>), clap::Error> {
    let matches = page(groups, options).try_get_matches_from(words)?;
    let (name, nested) = matches.subcommand().expect("a group is required");
    let (command, leaf) = nested.subcommand().expect("a command is required");
    let group = groups.iter().find(|group| group.name == name);
    let group = group.expect("each group's command is a group");
    let row = group.row(command).expect("each command is a row");
    let word = |name: &&str| leaf.get_one::<String>(name).cloned();
    let mut given: Vec<String> = row.native.takes.iter().filter_map(word).collect();
    let flags = row.native.flags.iter().map(|(flag, _)| *flag);
    given.extend(
        flags
            .filter(|flag| leaf.get_flag(flag))
            .map(|flag| format!("--{flag}")),
    );
    Ok((group, row, given))
}

/// How to get texts back, for the page that lists the groups: [COPY] and
/// [EXPORT] are no group's commands, so no list of those has them.
fn guide() -> String {
    format!(
        "\
Copy and recover:
  ob {MARKER} <state> {COPY} <group>
      Print a registered group's name, revision and both texts as one line of
      JSON. To edit it, save its strings obi and grants as two files of decoded
      text, not of quoted and escaped JSON, and give both and that revision to
      toolkit refresh
  ob {EXPORT} --help
      Describe the built-in toolkit's texts and an editable example to register
  ob {MARKER} <state> -- runtime recover <new-state>
      Write the built-in toolkit's texts to a new directory. No registration is
      restored or changed"
    )
}

/// `-h` lists the groups and has the [guide], and `--help` adds the details of
/// each group: the same ones that its own page has. Only a run that is given
/// one of `options` has help that mentions it.
fn page(groups: &[Group], options: Options) -> Command {
    let names = options.names();
    let given: String = names.iter().map(|name| format!("{name} ")).collect();
    let mut details = "Details:".to_owned();
    let mut pages = Vec::new();
    for group in groups {
        let summary = group.summary();
        for line in summary.entry(&group.name) {
            details.push_str(&format!("\n  {line}"));
        }
        pages.push(
            Command::new(group.name.clone())
                .about(summary.to_string())
                .after_help(accepted(group, &summary))
                .subcommand_required(true)
                .subcommands(
                    group
                        .rows
                        .iter()
                        .map(|row| with_contracts(group, row, row_page(row, options))),
                ),
        );
    }
    Command::new("ob")
        .bin_name(format!("ob {MARKER} <state> {given}--"))
        .no_binary_name(true)
        .disable_help_subcommand(true)
        .subcommand_required(true)
        .after_help(guide())
        .after_long_help(format!("{}\n\n{details}", guide()))
        .subcommands(pages)
}

/// The group's origin, the digests of both texts, and every grant: what a
/// group may run is seen without running it, and a change of it shows. A row
/// that is called through a binding says whether the OBI declares one, and
/// whether its primitive [lacks_destination], so that none could be followed.
/// The catalogue has neither that mark nor its explanation. Last is how the
/// texts of a registered group are had again.
fn accepted(group: &Group, summary: &Summary) -> String {
    let mut shown = summary.details().join("\n");
    for row in &group.rows {
        let binding = match (row.bound, row.declares_binding) {
            (false, _) => "",
            (true, true) => ", binding declared",
            (true, false) => ", no binding declared",
        };
        let unreached = if lacks_destination(row) {
            ", no destination"
        } else {
            ""
        };
        shown.push_str(&format!(
            "\n  {}: operation {}, primitive {}{binding}{unreached}",
            row.command,
            clipped(&row.operation),
            row.native.id
        ));
    }
    if group.rows.iter().any(Row::lacks_binding) {
        shown.push_str(
            "\n\nA text.* primitive needs a binding where the OBI has any. This OBI has bindings,\n\
             so a command with no binding declared fails when called.\n\
             The primitive granted is not run instead.",
        );
    }
    if group.rows.iter().any(lacks_destination) {
        shown.push_str(
            "\n\nA call follows a binding only to the destination granted. A command marked\n\
             \"no destination\" is granted none, so it fails when called, whatever binding\n\
             the OBI declares. Its primitive is not run instead. It runs only where the\n\
             OBI has no bindings.",
        );
    }
    if matches!(group.revision, group::Revision::Registered(_)) {
        shown.push_str(&format!(
            "\n\nTo get both texts back, with the revision that a refresh replaces:\n  \
             ob {MARKER} <state> {COPY} {}",
            group.name
        ));
    } else if group.name == TOOLKIT {
        shown.push_str(&format!(
            "\n\nTo get a registered group's texts back before a refresh or a removal:\n  \
             ob {MARKER} <state> {COPY} <group>"
        ));
    }
    shown
}

/// An OBI's text for a help page, of at most [DESCRIPTION] characters before
/// it is escaped.
fn clipped(given: &str) -> String {
    let mut shown: String = given.chars().take(DESCRIPTION).collect();
    if shown.len() < given.len() {
        shown.push_str("...");
    }
    text::visible(&shown).into_owned()
}

/// The page of a registered group's command, with how to get its contracts put
/// before its route. The page shows no schema and has no revision, so it can be
/// the same page after a refresh that changed them. A built-in group has no
/// registration to copy, and its pages are as they were. Only [Bound] holds a
/// call to the schemas, so the page says whether this row's calls are. Where the
/// binding is missing, or the primitive [lacks_destination], no call is answered,
/// and the page says that instead, with both reasons where there are both. An
/// operation need not declare either schema, and each sentence allows for it.
fn with_contracts(group: &Group, row: &Row, page: Command) -> Command {
    if !matches!(group.revision, group::Revision::Registered(_)) {
        return page;
    }
    let held = if row.lacks_binding() && lacks_destination(row) {
        "A call of this command fails, whatever schemas are declared: the OBI has no\n\
         binding of the operation below, and the primitive below has no destination\n\
         for a binding to reach."
    } else if row.lacks_binding() {
        "A call of this command fails, whatever schemas are declared: the OBI has no\n\
         binding of the operation below."
    } else if lacks_destination(row) {
        "A call of this command fails, whatever schemas are declared: the primitive\n\
         below has no destination for a binding to reach. The input is still checked\n\
         first against any schema declared for it, so a call can fail there instead."
    } else if row.bound {
        "A call's input and answer must each satisfy the schema declared for it, if any."
    } else {
        "A call of this command does not check any declared schema. If it runs, it\n\
         gives the file's text to the primitive below and prints what that answers."
    };
    let route = page.get_after_help().map(ToString::to_string);
    page.after_help(format!(
        "\
A refresh can add, change or remove this command's input and output schemas,
and leave its names and this page as they are. To copy its current contracts
exactly:
  ob {MARKER} <state> {COPY} {}
That prints one line of JSON. Its string obi, once decoded, is the registered
OBI, which has any input and output schemas declared for the operation below.
{held}

{}",
        group.name,
        route.unwrap_or_default()
    ))
}

/// Whether calls of `row` follow bindings and its primitive has no command in
/// the shared registry, so that no binding, however right, can be followed.
fn lacks_destination(row: &Row) -> bool {
    row.bound && row.native.shared().is_none()
}

fn row_page(row: &Row, options: Options) -> Command {
    let mut about = clipped(row.description.as_deref().unwrap_or("No description"));
    if row.lacks_binding() {
        about.push_str(" [no binding declared]");
    }
    // The OBI's words and the grants' choice, side by side: ob does not know
    // that they agree, and says so.
    let mut route = format!(
        "Operation: {}\nPrimitive: {}\n",
        text::visible(&row.operation),
        row.native.id
    );
    let destination = invoke::destination(row);
    if row.lacks_binding() {
        // Adding the binding is no repair where it could not be followed.
        let unreached = if lacks_destination(row) {
            "Adding a binding would not be enough: the primitive granted has no destination\n\
             in this ob for a binding to reach. It runs only where the OBI has no bindings.\n"
        } else {
            ""
        };
        route.push_str(&format!(
            "Binding: none declared\n\
             Granted destination: {destination}\n\
             \nA text.* primitive needs a binding where the OBI has any. This OBI has bindings\n\
             and none is of this operation, so a call of it fails.\n\
             {unreached}The primitive granted is not run instead.\n"
        ));
    } else if lacks_destination(row) {
        route.push_str(&format!(
            "Binding: declared, not checked here\n\
             Destination: {destination}\n\
             \nA call follows a declared binding only to the destination granted. The\n\
             primitive granted has none in this ob, so every call fails. That does not\n\
             mean that the binding is wrong: no binding could be followed.\n\
             The primitive is not run instead. It runs only where the OBI has no bindings.\n"
        ));
    } else if row.bound {
        route.push_str(&format!(
            "Binding: declared, not checked here\n\
             Destination: {destination}\n\
             \nA call follows a declared binding only to the destination granted.\n\
             A call that is refused runs nothing in its place.\n"
        ));
    }
    route.push_str(
        "\nThe OBI describes the operation and the grants chose the primitive.\n\
         ob does not check that one does what the other says.",
    );
    let names = options.names();
    if row.bound {
        for name in names {
            let effect = if name == JSON_INPUT {
                "the file is read as the operation's whole input, in JSON."
            } else {
                "a call that is answered prints the whole answer as JSON."
            };
            route.push_str(&format!("\n\nWith {name}, {effect}"));
        }
    } else if !names.is_empty() {
        let which = match names.len() {
            1 => "that option",
            _ => "either",
        };
        route.push_str(&format!(
            "\n\nThis command is not called through a binding, so it does not support\n\
             {}: a call with {which} fails and runs nothing.",
            text::series(&names, "or")
        ));
    }
    let file = file_help(row, options);
    Command::new(row.command.clone())
        .about(about)
        .after_help(route)
        .args(row.native.takes.iter().map(|name| {
            let word = Arg::new(*name).value_name(*name).required(true);
            match file {
                Some(help) => word.help(help),
                None => word,
            }
        }))
        .args(row.native.flags.iter().map(|(flag, help)| {
            Arg::new(*flag)
                .long(*flag)
                .action(ArgAction::SetTrue)
                .help(*help)
        }))
}

/// The help of the one word a text primitive takes. The words of any other
/// are not files of its input, and have none. A command that is not called
/// through a binding has no JSON input to describe.
fn file_help(row: &Row, options: Options) -> Option<&'static str> {
    match row.native.run {
        natives::Run::Text(..) | natives::Run::Shared(_) if row.bound && options.input => {
            Some(JSON_FILE)
        }
        natives::Run::Text(..) | natives::Run::Shared(_) => Some(TEXT_FILE),
        _ => None,
    }
}

/// What ran, for whoever starts ob and asks: the route chosen, with the
/// revision and texts it came from, and then each primitive entered. Before
/// those, a call that follows bindings has the destination granted and, if
/// it was answered, the binding selected, and its primitives have the shared
/// registry's names. A run that called nothing leaves the file empty, and an
/// existing file is never written.
struct Trace(Option<File>);

impl Trace {
    fn requested() -> io::Result<Self> {
        let path = std::env::var_os(TRACE);
        Ok(Self(path.map(File::create_new).transpose()?))
    }

    fn called(&mut self, call: &Call<'_>) -> io::Result<()> {
        let Some(file) = &mut self.0 else {
            return Ok(());
        };
        writeln!(
            file,
            "called\t{}\t{}\t{}\t{}\t{}\t{}",
            call.group.name,
            call.group.revision,
            text::visible(&call.row.operation),
            call.row.native.id,
            digest(&call.group.obi),
            digest(&call.group.grants)
        )
    }

    fn entered(&mut self, steps: &[String]) -> io::Result<()> {
        let Some(file) = &mut self.0 else {
            return Ok(());
        };
        for step in steps {
            writeln!(file, "{step}")?;
        }
        for id in natives::entered() {
            writeln!(file, "entered\t{id}")?;
        }
        Ok(())
    }
}

fn fail(problem: &Problem) -> io::Result<u8> {
    output::message(
        &mut output::stderr(),
        "error",
        problem.line(),
        &problem.details,
        &problem.hints,
    )?;
    Ok(problem.status.code())
}

#[cfg(test)]
mod tests {
    use super::{
        group::Revision,
        host::{Destination, Exposure, Host, Primitive, Runtime},
        *,
    };
    use openbindings::JsonValue;
    use openbindings_invocation::{
        BindingInvoker, BindingRequest, CanActOnKind, CancellationToken, ContextChallenge,
        DefaultOperationInvoker, InvocationError, OperationRequest, OutputEvent, ProviderIo,
    };
    use std::{
        cell::RefCell,
        fs,
        future::{Ready, ready},
        path::PathBuf,
        pin::Pin,
    };

    /// Stands where the SDK's invoker would.
    #[derive(Default)]
    struct Other(RefCell<Vec<String>>);
    impl Invoker for Other {
        fn invoke(&self, call: &Call<'_>) -> Result<String, Problem> {
            let route = format!("{} {}", call.group.name, call.row.operation);
            self.0.borrow_mut().push(route);
            Err(trouble("unavailable".to_owned()))
        }
    }

    fn group(name: &str, native: &str) -> Group {
        let obi = r#"{"openbindings":"0.2.0","operations":{"run":{}}}"#;
        let grants =
            format!(r#"{{"expose":[{{"name":"go","operation":"run","native":"{native}"}}]}}"#);
        let revision = Revision::Registered(1);
        group::admit(name, revision, obi.to_owned(), grants, &[&natives::TEXT]).unwrap()
    }

    /// Routing hands another invoker one row of the group named, and a
    /// failure of it enters no compiled primitive instead.
    #[test]
    fn an_invoker_is_given_one_route_and_has_no_fallback() {
        let groups = [
            group("one", "text.count-words"),
            group("two", "text.sort-lines"),
        ];
        natives::entered();
        let words = ["two", "go", "note"].map(OsString::from);
        let options = Options::default();
        let (group, row, words) = resolve(&groups, &words, options).unwrap();
        assert_eq!(row.native.id, "text.sort-lines");
        assert_eq!(words, ["note"]);
        let other = Other::default();
        let call = Call {
            state: Path::new("unused"),
            group,
            row,
            words: &words,
            options,
        };
        assert!(other.invoke(&call).is_err());
        assert_eq!(*other.0.borrow(), ["two run"]);
        assert!(natives::entered().is_empty());
    }

    #[test]
    fn the_built_in_groups_are_admitted_with_every_command_well_formed() {
        for (input, answer) in [(false, false), (false, true), (true, false), (true, true)] {
            let options = Options { input, answer };
            page(&[natives::runtime(), natives::toolkit()], options).debug_assert();
        }
    }

    #[test]
    fn a_flag_where_the_state_goes_is_not_a_directory() {
        let given = |args: &[&str]| -> Vec<OsString> { args.iter().map(OsString::from).collect() };
        for flag in [JSON_INPUT, JSON_ANSWER, CATALOGUE, COPY] {
            for rest in [&["--", "toolkit", "words", "in"][..], &["state", "--"], &[]] {
                let problem = stateless(&given(&[&[flag], rest].concat())).unwrap();
                let missing = format!("--groups-trial needs a state directory before {flag}");
                assert_eq!(problem.message, missing);
                assert!(problem.hints[0].ends_with(&format!(" ./{flag}")));
            }
            let path = format!("./{flag}");
            let args = given(&[&path, JSON_INPUT, "--", "toolkit"]);
            assert!(stateless(&args).is_none());
            let (state, options, words) = parts(&args).ok().unwrap();
            assert_eq!((state, words), (Path::new(&path), &args[3..]));
            assert!(options.input && !options.answer);
        }
    }

    #[test]
    fn an_option_that_is_not_taken_is_named_with_those_that_are() {
        for (options, named) in [
            (&["--json-inptu"][..], "\"--json-inptu\""),
            (&[JSON_ANSWER, CATALOGUE], "\"--catalogue\""),
            (&[JSON_INPUT, JSON_INPUT], "--json-input more than once"),
            (
                &[JSON_ANSWER, JSON_INPUT, JSON_ANSWER],
                "--json-answer more than once",
            ),
        ] {
            let args = [&["state"], options, &["--", "toolkit"]].concat();
            let args: Vec<OsString> = args.iter().map(OsString::from).collect();
            let problem = parts(&args).err().unwrap();
            assert!(problem.message.contains(named), "{}", problem.message);
            let hint = &problem.hints[0];
            assert!(
                hint.contains(JSON_INPUT) && hint.contains(JSON_ANSWER),
                "{hint}"
            );
        }
    }

    #[test]
    fn help_says_once_that_neither_option_is_supported() {
        let toolkit = natives::toolkit();
        let row = toolkit.rows.iter().find(|row| !row.bound).unwrap();
        let [input, answer] = [true; 2];
        let options = Options { input, answer };
        let help = row_page(row, options).render_long_help().to_string();
        assert_eq!(
            help.matches("not called through a binding").count(),
            1,
            "{help}"
        );
        let both = "--json-input or --json-answer: a call with either fails and runs nothing.";
        assert!(help.contains(both), "{help}");
    }

    /// Two commands described alike, of which one fails and one works, differ
    /// in the catalogue, and so does one that is granted no text primitive.
    #[test]
    fn the_catalogue_tells_a_missing_binding_from_one_not_required() {
        let listed = |group: Group, command: &str| {
            let groups = [group];
            let report = entries(&page(&groups, Options::default()), &groups).compact();
            let report: Value = serde_json::from_str(&report).unwrap();
            let commands = report[0]["commands"].as_array().unwrap();
            let found = commands.iter().find(|entry| entry["name"] == command);
            let found = found.unwrap();
            [&found["binding"], &found["description"]].map(|text| text.as_str().unwrap().to_owned())
        };
        let copy = application(&natives::toolkit());
        let mut obi: Value = serde_json::from_str(&copy.obi).unwrap();
        let mut grants: Value = serde_json::from_str(&copy.grants).unwrap();
        let sort = json!({"name": "sort", "operation": "sortLines", "native": "text.sort-lines"});
        grants["expose"].as_array_mut().unwrap().push(sort);
        let admitted = |obi: &Value| {
            let (obi, grants) = (obi.to_string(), grants.to_string());
            group::admit(
                "mine",
                Revision::Registered(1),
                obi,
                grants,
                &[&natives::TEXT],
            )
            .unwrap()
        };

        obi["operations"]["sortLines"] = json!({"description": "Sort."});
        let label = "Sort. [no binding declared]";
        assert_eq!(listed(admitted(&obi), "sort"), ["missing", label]);
        assert_eq!(listed(admitted(&obi), "words")[0], "declared");

        obi["operations"]["sortLines"]["description"] = label.into();
        for member in ["bindings", "sources"] {
            obi.as_object_mut().unwrap().remove(member).unwrap();
        }
        assert_eq!(listed(admitted(&obi), "sort"), ["not-required", label]);
        assert_eq!(listed(natives::toolkit(), "list")[0], "not-required");
    }

    #[test]
    fn an_application_copy_has_the_bindings_and_sources_of_its_operations_alone() {
        let mut toolkit = natives::toolkit();
        let whole: Value = serde_json::from_str(&toolkit.obi).unwrap();
        let mut more = whole.clone();
        more["sources"]["other"] = json!({"kind": "example.other@1"});
        more["bindings"]["listGroups.other"] =
            json!({"operation": "listGroups", "source": "other"});
        toolkit.obi = more.to_string();
        let copy = application(&toolkit);
        assert!(copy.rows.iter().all(|row| row.bound));
        let copy: Value = serde_json::from_str(&copy.obi).unwrap();
        assert_eq!(copy["sources"], whole["sources"]);
        // The toolkit binds its validation too, which the copy leaves out.
        let count = &whole["bindings"]["countWords.cli"];
        assert_eq!(copy["bindings"], json!({"countWords.cli": count}));

        // With no binding to keep, there is neither member.
        let bindings = more["bindings"].as_object_mut().unwrap();
        bindings.remove("countWords.cli");
        toolkit.obi = more.to_string();
        let copy = application(&toolkit);
        assert!(copy.rows.iter().all(|row| !row.bound));
        let copy: Value = serde_json::from_str(&copy.obi).unwrap();
        assert!(copy.get("sources").is_none() && copy.get("bindings").is_none());
    }

    /// An OBI's name and the primitive granted. An edit changes both, so each
    /// text tells whose it is.
    type Variant = [&'static str; 2];
    const SHARED: Variant = ["as shared", "text.count-words"];
    const NEIGHBOR: Variant = ["neighbor", "text.sort-lines"];
    const BY_A: Variant = ["edited by A", "text.count-lines"];
    const BY_B: Variant = ["edited by B", "text.sort-lines"];

    fn texts([name, native]: Variant) -> [String; 2] {
        [
            format!(r#"{{"openbindings":"0.2.0","name":"{name}","operations":{{"run":{{}}}}}}"#),
            format!(r#"{{"expose":[{{"name":"go","operation":"run","native":"{native}"}}]}}"#),
        ]
    }

    /// A state directory and the callers' files, in a directory of their own.
    struct Files(tempfile::TempDir);
    impl Files {
        /// `notes` is [SHARED] and `lists` is [NEIGHBOR], both at revision 1.
        fn registered() -> Self {
            let files = Self(tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap());
            fs::write(files.path("text"), "b two\na\n").unwrap();
            for (name, variant) in [("notes", SHARED), ("lists", NEIGHBOR)] {
                let [obi, grants] = files.given(texts(variant));
                let registered = store::register(&files.state(), name, &obi, &grants).unwrap();
                assert_eq!(registered, format!("registered {name} at revision 1\n"));
            }
            files
        }

        fn path(&self, name: &str) -> String {
            self.0.path().join(name).to_str().unwrap().to_owned()
        }

        fn state(&self) -> PathBuf {
            self.0.path().join("state")
        }

        /// The paths of the two files a caller gives, which hold `texts`.
        fn given(&self, texts: [String; 2]) -> [String; 2] {
            let paths = ["obi", "grants"].map(|name| self.path(name));
            for (path, text) in paths.iter().zip(&texts) {
                fs::write(path, text).unwrap();
            }
            paths
        }

        fn copied(&self, name: &str) -> Value {
            serde_json::from_str(&store::copy(&self.state(), name).unwrap()).unwrap()
        }

        /// Give `notes` back at the revision and with the texts that `copy`
        /// has, edited from one variant to another.
        fn refresh(&self, copy: &Value, from: Variant, to: Variant) -> Result<String, Problem> {
            let edit = |member: &str, at: usize| {
                let text = copy[member].as_str().unwrap();
                text.replace(from[at], to[at])
            };
            let edited = [edit("obi", 0), edit("grants", 1)];
            assert_eq!(edited, texts(to));
            let [obi, grants] = self.given(edited);
            let revision = copy["revision"].to_string();
            store::refresh(&self.state(), "notes", &revision, &obi, &grants)
        }

        /// Every byte in the state directory.
        fn stored(&self) -> Vec<(PathBuf, Vec<u8>)> {
            let mut stored: Vec<_> = fs::read_dir(self.state())
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .map(|path| (path.clone(), fs::read(path).unwrap()))
                .collect();
            stored.sort();
            stored
        }

        /// The primitives that a call of `name` enters, and its answer.
        fn answered(&self, name: &str) -> (Vec<&'static str>, String) {
            let (state, warnings) = (self.state(), Warnings::new(false, false));
            let words = [name, "go", &self.path("text")].map(OsString::from);
            let groups = present(&state, &words, &warnings).unwrap();
            let options = Options::default();
            let (group, row, words) = resolve(&groups, &words, options).unwrap();
            assert!(!row.bound);
            let call = Call {
                state: &state,
                group,
                row,
                words: &words,
                options,
            };
            natives::entered();
            let answer = Compiled.invoke(&call).unwrap();
            (natives::entered(), answer)
        }

        /// The files, the copies, the calls, the list and the catalogue all
        /// have `notes` as given here, and `lists` as it was registered.
        #[track_caller]
        fn hold(&self, revision: u64, variant: Variant, answer: &str) {
            let state = self.state();
            let (mut listing, mut catalogue) = (String::new(), Vec::new());
            for (name, revision, variant, answer) in [
                ("lists", 1, NEIGHBOR, "a\nb two\n"),
                ("notes", revision, variant, answer),
            ] {
                let [obi, grants] = texts(variant);
                let mut kept = json!({"revision": revision, "obi": obi, "grants": grants});
                let file = fs::read(state.join(format!("{name}.group.json"))).unwrap();
                let file: Value = serde_json::from_slice(&file).unwrap();
                assert_eq!(file, kept);
                kept["name"] = name.into();
                assert_eq!(self.copied(name), kept);
                let answered = (vec![variant[1]], answer.to_owned());
                assert_eq!(self.answered(name), answered, "{name}");

                let summary = format!("revision {revision}, 1 commands");
                let (obi, grants) = (digest(&obi), digest(&grants));
                listing.push_str(&format!(
                    "{name}: {summary}\n  Origin: registered\n  OBI: sha256:{obi}\n  \
                     Grants: sha256:{grants}\n"
                ));
                catalogue.push([name.to_owned(), summary]);
            }
            assert_eq!(store::list(&state, true).unwrap(), listing);

            let warnings = Warnings::new(false, false);
            let groups = present(&state, &[], &warnings).unwrap();
            let report = entries(&page(&groups, Options::default()), &groups).compact();
            let report: Vec<Value> = serde_json::from_str(&report).unwrap();
            // After the two that are built in.
            assert_eq!(report.len(), 2 + catalogue.len());
            for (group, [name, summary]) in report[2..].iter().zip(&catalogue) {
                assert_eq!(group["name"], name.as_str());
                assert_eq!(group["description"], summary.as_str());
            }
        }
    }

    /// Two callers copy one revision and one of them refreshes it. The other's
    /// old copy is refused and changes nothing, and a new copy is taken.
    #[test]
    fn a_stale_copy_does_not_replace_a_newer_revision() {
        let files = Files::registered();
        files.hold(1, SHARED, "3\n");
        let (a, b) = (files.copied("notes"), files.copied("notes"));
        assert_eq!(a, b);

        let refreshed = files.refresh(&b, SHARED, BY_B).unwrap();
        assert_eq!(refreshed, "refreshed notes to revision 2\n");
        files.hold(2, BY_B, "a\nb two\n");

        let before = files.stored();
        let refused = files.refresh(&a, SHARED, BY_A).unwrap_err();
        assert_eq!(refused.status, Status::Refused);
        assert_eq!(
            refused.message,
            "notes is at revision 2, not revision 1; nothing changed"
        );
        assert_eq!(files.stored(), before);
        files.hold(2, BY_B, "a\nb two\n");

        let a = files.copied("notes");
        let refreshed = files.refresh(&a, BY_B, BY_A).unwrap();
        assert_eq!(refreshed, "refreshed notes to revision 3\n");
        files.hold(3, BY_A, "2\n");
    }

    /// The runtime trial's own toolkit, whose bindings its [Host] can follow.
    const TRIAL_TOOLKIT: &str = include_str!("../runtime_trial/toolkit.obi.json");
    const PROGRAM: &str = "ob:runtime-trial";

    /// The CLI kind read without the host's code for it, over natives of its
    /// own. It checks no schema and no grant.
    struct ByHand(Vec<Primitive>);

    impl CanActOnKind for ByHand {
        fn can_act_on(&self, kind: &str) -> bool {
            kind == host::CLI_KIND
        }
    }

    impl BindingInvoker for ByHand {
        type Invoke<'a> = Pin<Box<dyn Future<Output = Result<(), InvocationError>> + 'a>>;
        type Preflight<'a> = Ready<Result<Option<ContextChallenge>, InvocationError>>;

        fn handle_invoke(
            &self,
            request: BindingRequest,
            mut io: ProviderIo,
            control: CancellationToken,
        ) -> Self::Invoke<'_> {
            Box::pin(async move {
                let binding = request.interface.binding(&request.binding);
                let data = binding.and_then(|binding| binding.data());
                let data = data.ok_or_else(InvocationError::refused)?;
                let data: Value = serde_json::from_str(&data.text()).unwrap();
                let reached =
                    |native: &&Primitive| data["argv"] == json!(["runtime", native.command, "-"]);
                let native = self.0.iter().find(reached);
                let native = native.ok_or_else(InvocationError::refused)?;
                let input = io.next().await;
                io.close_input();
                let stdin = input
                    .as_ref()
                    .and_then(|input| input.at(data["stdin"].as_str()?))
                    .and_then(|text| text.as_str())
                    .map(|text| text.into_owned().into_bytes())
                    .ok_or_else(InvocationError::refused)?;
                let exit = native.run.start(stdin, control).await;
                assert_eq!(exit.status, 0, "{}", exit.stderr);
                let printed = String::from_utf8(exit.stdout).unwrap();
                let value = match data["stdout"].as_str() {
                    Some(member) => format!("{{{}:{}}}", json!(member), printed.trim_end()),
                    None => printed,
                };
                io.send(JsonValue::parse(value).unwrap()).await
            })
        }

        fn handle_preflight(&self, _: BindingRequest, _: CancellationToken) -> Self::Preflight<'_> {
            ready(Ok(None))
        }
    }

    /// `host` has the groups of `expected` and no others. A caller of its
    /// routes and the SDK wired by hand, given only its documents, each look
    /// every group up again and count by the binding, and with the answer,
    /// that are expected.
    async fn both_count(
        host: &Host,
        by_hand: &DefaultOperationInvoker<ByHand>,
        expected: &[[&str; 3]],
    ) {
        let names: Vec<&str> = expected.iter().map(|[group, ..]| *group).collect();
        assert_eq!(host.groups().collect::<Vec<_>>(), names);
        for &[group, binding, answer] in expected {
            let route = host.route(group, "count-words").unwrap();
            let input = route.text("hello world").unwrap();
            let value = input.clone();
            let called = route.call(value, CancellationToken::new()).await.unwrap();
            assert_eq!(called.binding, binding, "host: {group}");
            assert_eq!(called.value.text(), answer, "host: {group}");

            let document = host.document(group).unwrap().clone();
            let request = OperationRequest::operation(document, "countWords");
            let invocation = by_hand.invoke(request, CancellationToken::new()).unwrap();
            let (mut sent, mut output) = invocation.split();
            sent.send(input).await.unwrap();
            sent.close();
            let (mut bindings, mut outputs) = (Vec::new(), Vec::new());
            let mut completed = false;
            while let Some(frame) = output.next_frame().await {
                bindings.extend(frame.binding);
                match frame.event {
                    OutputEvent::Output(value) => outputs.push(value.text().into_owned()),
                    OutputEvent::Error(error) => panic!("by hand: {group}: {error:?}"),
                    OutputEvent::Complete => completed = true,
                    _ => {}
                }
            }
            assert!(completed, "by hand: {group}");
            assert_eq!(bindings, [binding], "by hand: {group}");
            assert_eq!(outputs, [answer], "by hand: {group}");
        }
    }

    /// One host answers, is given a group, and refuses a taken name and a
    /// group that is only partly valid. Neither refusal leaves a trace.
    #[tokio::test]
    async fn a_live_host_adds_one_group_and_keeps_it_through_two_refusals() {
        let mut host = Host::new(Runtime::new(PROGRAM, primitives::primitives()).unwrap());
        let by_hand = DefaultOperationInvoker::new(ByHand(primitives::primitives()));
        let exposures = || {
            vec![
                Exposure::new("count-words", "countWords", Some("text")),
                Exposure::new("validate", "validateDocument", Some("document")),
            ]
        };
        let grant = |command| Destination::new(PROGRAM, &["runtime", command, "-"]);
        let grants = || [grant("count-words"), grant("validate")];
        let admitted = |obi: &str| host::admit(obi.as_bytes()).unwrap();
        // The source and the commands that the host has for its toolkit.
        let given: Value = serde_json::from_str(TRIAL_TOOLKIT).unwrap();
        let kept = |host: &Host| {
            let document = host.document("toolkit").unwrap();
            let source: Value = serde_json::from_str(&document.value().text()).unwrap();
            assert_eq!(source, given);
            let routes = host.routes("toolkit");
            let commands: Vec<&str> = routes.iter().map(|route| route.command()).collect();
            assert_eq!(commands, ["count-words", "validate"]);
        };
        let runtime = ["runtime", "countWords.native", "2"];
        let toolkit = ["toolkit", "countWords.cli", r#"{"words":2}"#];

        both_count(&host, &by_hand, &[runtime]).await;
        assert!(host.document("toolkit").is_none());
        assert!(host.routes("toolkit").is_empty());

        let document = admitted(TRIAL_TOOLKIT);
        host.register("toolkit", document, exposures(), grants())
            .unwrap();
        kept(&host);
        both_count(&host, &by_hand, &[runtime, toolkit]).await;

        // The binding's key alone would tell that this one had been taken.
        let other = TRIAL_TOOLKIT.replace("countWords.cli", "countWords.other");
        assert_ne!(other, TRIAL_TOOLKIT);
        let refused = host.register("toolkit", admitted(&other), exposures(), grants());
        assert_eq!(
            refused.unwrap_err(),
            r#""toolkit" is taken or is not a group name"#
        );
        kept(&host);

        let mut partly = exposures();
        partly.push(Exposure::new("gone", "missing", None));
        let refused = host.register("other", admitted(TRIAL_TOOLKIT), partly, grants());
        assert_eq!(
            refused.unwrap_err(),
            r#"other declares no operation "missing""#
        );
        assert!(host.document("other").is_none());
        assert!(host.routes("other").is_empty());

        kept(&host);
        both_count(&host, &by_hand, &[runtime, toolkit]).await;
        // The host's own natives ran for its routes alone.
        assert_eq!(host.entered(), ["count-words"; 5]);
    }
}
