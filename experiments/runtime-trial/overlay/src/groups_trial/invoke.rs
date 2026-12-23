//! PD-8 trial, not an API: the seam between routing and doing. Everything
//! before it chooses one row of one group; an [Invoker] performs that row and
//! chooses no other. [Bound] has the SDK follow the bindings of
//! `call.group.obi`, where [Compiled] runs the primitive the grants name.
use super::{
    Options,
    group::{Group, Row},
    host::{self, Answer, Destination, Exposure, Host, Runtime, Stopped},
    natives::Run,
    primitives, trouble,
};
use crate::{
    exit::Status,
    obi::{self, Problem},
    output, text,
    values::{self, Outcome, Side},
};
use openbindings::{ConformantDocument, JsonValue};
use openbindings_invocation::CancellationToken;
use std::{
    cell::RefCell,
    fs::File,
    io::{self, Read},
    path::Path,
};

const TEXT_BYTES: usize = 1 << 20;
/// What CLI bindings call this host. It is compared, never looked up.
const PROGRAM: &str = "ob:runtime-trial";
/// Trial instrumentation for gap G2: set to `1`, a JSON input that fails its
/// schema is refused with [faults] under the same message. Without it, nothing
/// that a run writes is different.
const INPUT_DETAIL: &str = "OB_GROUPS_TRIAL_INPUT_DETAIL";

pub(super) struct Call<'a> {
    pub(super) state: &'a Path,
    pub(super) group: &'a Group,
    pub(super) row: &'a Row,
    /// The words its primitive takes, and then the flags given.
    pub(super) words: &'a [String],
    /// An invoker that cannot do what one of these asks fails.
    pub(super) options: Options,
}

pub(super) trait Invoker {
    /// Perform the call once. A failure is the answer: nothing is retried or
    /// tried elsewhere.
    fn invoke(&self, call: &Call<'_>) -> Result<String, Problem>;
}

pub(super) struct Compiled;

impl Invoker for Compiled {
    fn invoke(&self, call: &Call<'_>) -> Result<String, Problem> {
        // A primitive takes and answers with text of its own, which is not
        // made JSON.
        if call.options != Options::default() {
            return Err(trouble(format!(
                "{} {} does not support {}: it is not called through a binding; nothing ran",
                call.group.name,
                call.row.command,
                text::series(&call.options.names(), "or")
            )));
        }
        match call.row.native.run {
            Run::Text(run, _) => {
                let [input] = call.words else {
                    unreachable!("a text primitive takes one word")
                };
                Ok(run(&bounded(input)?))
            }
            Run::Shared(_) => unreachable!("it is always called through a binding"),
            Run::Registry(run) => run(call.state, call.words),
            Run::Runtime(run) => run(call.words),
        }
    }
}

/// Calls the operation through [Host], which holds what the SDK selects to
/// the row's own grant. It keeps the steps of the call for the trace.
#[derive(Default)]
pub(super) struct Bound(RefCell<Vec<String>>);

impl Bound {
    pub(super) fn steps(&self) -> Vec<String> {
        self.0.take()
    }
}

impl Invoker for Bound {
    fn invoke(&self, call: &Call<'_>) -> Result<String, Problem> {
        let [file] = call.words else {
            unreachable!("a text primitive takes one word")
        };
        let given = bounded(file)?;
        let (group, row) = (call.group, call.row);
        let failed = |why: String| {
            let why = text::visible(&why);
            trouble(format!(
                "cannot call {} {}: {why}; nothing ran",
                group.name, row.command
            ))
        };
        let step = |step: String| self.0.borrow_mut().push(step);
        step(format!("granted\t{}", destination(row)));
        let host = serving(group, row).map_err(failed)?;
        let route = host
            .route(&group.name, &row.command)
            .expect("the row was registered");
        let input = if call.options.input {
            // The value goes as it was given: no carrier is chosen for it, and
            // the call holds it to the input schema as it does any other.
            let label = text::name(obi::name(file));
            values::parse(given.into_bytes(), &label).map_err(|why| {
                why.hint
                    .into_iter()
                    .fold(failed(why.message), Problem::hint)
            })?
        } else {
            route
                .text(&given)
                .ok_or_else(|| failed("the text is too large".to_owned()))?
        };
        // Kept only to explain a refusal: the call takes the value itself.
        let detailed =
            call.options.input && std::env::var_os(INPUT_DETAIL).is_some_and(|set| set == "1");
        let kept = detailed.then(|| input.clone());
        let token = CancellationToken::new();
        let answer = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|error| failed(obi::reason(&error)))?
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
        if let Ok(Answer { binding, .. }) = &answer {
            step(format!("selected\t{}", text::visible(binding)));
        }
        for command in host.entered() {
            step(format!("entered\t{command}"));
        }
        match answer {
            Ok(Answer { value, .. }) if call.options.answer => Ok(format!("{}\n", value.text())),
            Ok(Answer { value, .. }) => Ok(format!("{}\n", shown(&value))),
            Err(stopped) => {
                let details = match (&stopped, &kept, host.document(&group.name)) {
                    (Stopped::Input, Some(value), Some(document)) => {
                        faults(document, &row.operation, value)
                    }
                    _ => Vec::new(),
                };
                let mut problem = problem(call, stopped);
                problem.details.extend(details);
                Err(problem)
            }
        }
    }
}

/// Where an input that was refused fails its schema, and the keyword that
/// failed there, from the check that `ob validate` words. That check's own
/// messages can repeat the input's values, so they are left out; a path still
/// has the names of the members it goes through. It is empty where the check
/// explains no failure, and then the refusal is the general one.
fn faults(document: &ConformantDocument, operation: &str, value: &JsonValue) -> Vec<String> {
    let Some(operation) = document.operation(operation) else {
        return Vec::new();
    };
    let Outcome::Fails { problems, complete } = Side::input(&operation).check(value, document)
    else {
        return Vec::new();
    };
    let lines: Vec<String> = problems
        .iter()
        .map(|fault| {
            let (at, keyword) = (text::at(&fault.pointer), text::visible(&fault.keyword));
            format!("at {at}: {keyword}")
        })
        .collect();
    let mut shown = output::capped(&lines, |more| format!("and {more} more")).into_owned();
    if !complete && !shown.is_empty() {
        shown.push("the evaluator's detail is incomplete".to_owned());
    }
    shown
}

/// The exact arguments the row's grant reaches, if it reaches any.
fn granted(row: &Row) -> Option<[&'static str; 3]> {
    row.native
        .shared()
        .map(|command| [host::RUNTIME, command, "-"])
}

/// [granted], for help, a refusal and the trace.
pub(super) fn destination(row: &Row) -> String {
    granted(row).map_or_else(
        || "none".to_owned(),
        |argv| format!("{PROGRAM} {}", argv.join(" ")),
    )
}

/// A host with the row alone. A host's grants are its whole group's, and
/// another row's must not serve this one.
fn serving(group: &Group, row: &Row) -> Result<Host, String> {
    let document = host::admit(group.obi.as_bytes())?;
    let member = carrier(&document, &row.operation);
    let exposure = Exposure::new(&row.command, &row.operation, member.as_deref());
    let grants = granted(row).map(|argv| Destination::new(PROGRAM, &argv));
    let mut host = Host::new(Runtime::new(PROGRAM, primitives::primitives())?);
    host.register(&group.name, document, vec![exposure], grants)?;
    Ok(host)
}

/// The input member that takes the text: the one the operation requires, or
/// none, and then the text is the whole input. The call is held to the input
/// schema, so where neither fits nothing runs.
fn carrier(document: &ConformantDocument, operation: &str) -> Option<String> {
    let operation = document.operation(operation)?;
    let required = operation.value().get("input")?.get("required")?;
    let mut names = required.elements()?;
    match (names.next(), names.next()) {
        (Some(name), None) => name.as_str().map(|name| name.into_owned()),
        _ => None,
    }
}

/// The value of an answer's only member, or else the whole answer, as JSON
/// text in which no number is rewritten.
fn shown(value: &JsonValue) -> String {
    let mut members = value.view().members().into_iter().flatten();
    match (members.next(), members.next()) {
        (Some(member), None) => member.value.text().into_owned(),
        _ => value.view().text().into_owned(),
    }
}

fn problem(call: &Call<'_>, stopped: Stopped) -> Problem {
    let command = format!("{} {}", call.group.name, call.row.command);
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
            if status == Status::Refused {
                let reached = destination(call.row);
                return problem.hint(format!(
                    "its grant reaches {reached}; nothing else was tried"
                ));
            }
            problem
        }
    }
}

/// The text of a local file, or of standard input for `-`.
fn bounded(input: &str) -> Result<String, Problem> {
    let limit = TEXT_BYTES as u64 + 1;
    let mut bytes = Vec::new();
    let read = if input == "-" {
        io::stdin().lock().take(limit).read_to_end(&mut bytes)
    } else {
        File::open(input).and_then(|file| file.take(limit).read_to_end(&mut bytes))
    };
    let shown = text::name(obi::name(input));
    read.map_err(|error| trouble(format!("cannot read {shown}: {}", obi::reason(&error))))?;
    if bytes.len() > TEXT_BYTES {
        return Err(trouble(format!(
            "{shown} is longer than {TEXT_BYTES} bytes; nothing ran"
        )));
    }
    String::from_utf8(bytes).map_err(|_| trouble(format!("{shown} is not UTF-8; nothing ran")))
}
