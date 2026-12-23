//! PD-8 trial: the terminal edge of a host with named groups. The first
//! argument opts one run in:
//!
//! ```text
//! ob --runtime-trial [--trace] [--toolkit <obi>] <group> <command> [<file>]
//! ob --runtime-trial [--toolkit <obi>] --obi <group>
//! ```
//!
//! A command that takes text requires the file, and one that takes none
//! refuses it. That is a harness for the trial and proposes no syntax for ob.
//! Arguments and files are read and answers shown here; what a command reaches
//! is [host]'s to decide. The groups trial uses the same [host] and
//! [primitives].
pub(crate) mod host;
pub(crate) mod primitives;
mod toolkit;

use crate::{
    exit::Status,
    obi::{self, Problem},
    output, text,
};
use clap::{Arg, Command};
use host::{Answer, Destination, Host, Route, Runtime, Stopped};
use openbindings::JsonValue;
use openbindings_invocation::CancellationToken;
use std::{
    ffi::OsString,
    io::{self, Write},
};

const MARKER: &str = "--runtime-trial";
/// What CLI bindings call this host. It is compared, never looked up. The
/// `argv` of a runtime binding is a command line of this ob after [MARKER].
const PROGRAM: &str = "ob:runtime-trial";
const TOOLKIT: &[u8] = include_bytes!("toolkit.obi.json");

/// The run's status, if its first argument opts it in.
pub(crate) fn run(args: &[OsString]) -> Option<io::Result<u8>> {
    let marked = args.get(1).is_some_and(|arg| arg == MARKER);
    marked.then(|| match Options::read(&args[2..]) {
        Ok(options) => start(&options),
        Err(problem) => fail(&problem),
    })
}

/// The harness's own options, which end at the first argument that is none.
#[derive(Default)]
struct Options {
    trace: bool,
    toolkit: Option<String>,
    obi: Option<String>,
    command: Vec<OsString>,
}
impl Options {
    fn read(args: &[OsString]) -> Result<Self, Problem> {
        let mut options = Self::default();
        let mut args = args.iter();
        while let Some(arg) = args.next() {
            let value = match arg.to_str() {
                Some("--trace") => {
                    options.trace = true;
                    continue;
                }
                Some("--toolkit") => &mut options.toolkit,
                Some("--obi") => &mut options.obi,
                _ => {
                    options.command.push(arg.clone());
                    options.command.extend(args.cloned());
                    break;
                }
            };
            let given = args.next().and_then(|arg| arg.to_str());
            *value = Some(given.map(str::to_owned).ok_or_else(|| {
                let option = arg.to_string_lossy();
                trouble(format!("{option} needs a value"))
            })?);
        }
        Ok(options)
    }
}

fn start(options: &Options) -> io::Result<u8> {
    let host = match host(options.toolkit.as_deref()) {
        Ok(host) => host,
        Err(problem) => return fail(&problem),
    };
    if let Some(group) = &options.obi {
        let Some(document) = host.document(group) else {
            return fail(&trouble(format!("there is no {group} group")));
        };
        return crate::print(format!("{}\n", document.value().text()));
    }
    let status = serve(&host, options);
    if options.trace {
        let entered = host.entered();
        let mut line = format!("trace: native calls: {}", entered.len());
        for command in entered {
            line.push_str(&format!(" {command}"));
        }
        output::summary(&mut output::stderr(), line)?;
        let line = format!("trace: input values delivered: {}", host.delivered());
        output::summary(&mut output::stderr(), line)?;
    }
    status
}

/// This ob's groups. Another toolkit OBI changes what the bindings say and
/// nothing else: the exposed commands and the grants stay the host's.
fn host(toolkit: Option<&str>) -> Result<Host, Problem> {
    let toolkit = match toolkit {
        Some(path) => obi::local_bytes(path)?,
        None => TOOLKIT.to_vec(),
    };
    let build = || -> Result<Host, String> {
        let mut host = Host::new(Runtime::new(PROGRAM, primitives::primitives())?);
        let grants = [
            Destination::new(PROGRAM, &["runtime", "count-words", "-"]),
            Destination::new(PROGRAM, &["runtime", "validate", "-"]),
        ];
        toolkit::register(&mut host, &toolkit, grants)?;
        Ok(host)
    };
    build().map_err(|why| trouble(format!("cannot register the groups: {why}")))
}

/// The commands are the host's routes and no others.
fn commands(host: &Host) -> Command {
    let group = |name: &str| {
        let about = host.document(name).and_then(|obi| obi.description());
        let routes = host.routes(name).into_iter().map(|route| {
            let command =
                Command::new(route.command().to_owned()).about(shown(route.description()));
            if !route.takes_text() {
                return command;
            }
            command.arg(
                Arg::new("file")
                    .value_name("file")
                    .required(true)
                    .help("The text to read, or - for standard input"),
            )
        });
        parent(Command::new(name.to_owned()))
            .about(shown(about))
            .subcommands(routes)
    };
    parent(Command::new("ob"))
        .bin_name(format!("ob {MARKER}"))
        .no_binary_name(true)
        .subcommands(host.groups().map(group))
}

fn parent(command: Command) -> Command {
    command
        .disable_help_subcommand(true)
        .subcommand_required(true)
}

fn shown(description: Option<impl AsRef<str>>) -> String {
    let description = description.as_ref().map_or("No description", AsRef::as_ref);
    text::visible(description).into_owned()
}

fn serve(host: &Host, options: &Options) -> io::Result<u8> {
    let matches = match commands(host).try_get_matches_from(&options.command) {
        Ok(matches) => matches,
        Err(error) if !error.use_stderr() => return crate::print(error),
        Err(error) => {
            let (shown, _) = text::displayed(&error.to_string());
            output::stderr().write_all(shown.as_bytes())?;
            return Ok(Status::Trouble.code());
        }
    };
    let (group, leaf) = matches.subcommand().expect("a group is required");
    let (command, leaf) = leaf.subcommand().expect("a command is required");
    let route = host.route(group, command).expect("a command is a route");
    let input = if route.takes_text() {
        let file = leaf.get_one::<String>("file").expect("file is required");
        match read(&route, file) {
            Ok(input) => Some(input),
            Err(problem) => return fail(&problem),
        }
    } else {
        None
    };

    let token = CancellationToken::new();
    let answer = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let call = route.call(input, token.clone());
            tokio::pin!(call);
            tokio::select! {
                answer = &mut call => answer,
                Ok(()) = tokio::signal::ctrl_c() => {
                    token.cancel();
                    call.await
                }
            }
        });
    match answer {
        Ok(Answer { binding, value }) => {
            if options.trace {
                let line = format!("trace: binding: {}", text::visible(&binding));
                output::summary(&mut output::stderr(), line)?;
            }
            crate::print(format!("{}\n", value.text()))
        }
        Err(stopped) => fail(&problem(&format!("{group} {command}"), stopped)),
    }
}

/// The route's input from the text of a local file, or of standard input.
fn read(route: &Route<'_>, file: &str) -> Result<JsonValue, Problem> {
    let input = String::from_utf8(obi::local_bytes(file)?)
        .map_err(|_| trouble(format!("{} is not UTF-8", text::name(file))))?;
    let too_large = || trouble(format!("{} is too large", text::name(file)));
    route.text(&input).ok_or_else(too_large)
}

fn problem(command: &str, stopped: Stopped) -> Problem {
    match stopped {
        Stopped::Input => trouble(format!(
            "{command} was not called: the input does not satisfy its schema"
        )),
        Stopped::InputUndecided => trouble(format!(
            "{command} was not called: whether the input satisfies its schema could not be decided"
        )),
        Stopped::Output(why) => {
            trouble(format!("{command} ran, but its answer is unusable: {why}"))
        }
        Stopped::Invocation { error, diagnostic } => {
            let status = match error.code() {
                "ERR_REFUSED" => Status::Refused,
                "ERR_CANCELLED" => Status::Cancelled,
                _ => Status::Trouble,
            };
            let message = format!("{command} did not complete");
            let mut problem = Problem::new(status, "", output::error_line(&message, error.code()));
            let details = diagnostic.iter().map(|why| text::visible(why).into_owned());
            problem.details.extend(details);
            problem
        }
    }
}

fn trouble(message: String) -> Problem {
    Problem::new(Status::Trouble, "", message)
}

fn fail(problem: &Problem) -> io::Result<u8> {
    output::message(
        &mut output::stderr(),
        "error",
        text::visible(&problem.line()),
        &problem.details,
        &problem.hints,
    )?;
    Ok(problem.status.code())
}
