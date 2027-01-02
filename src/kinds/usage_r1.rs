//! The kind `local.usage-7.7.r2`: a command-line tool described by a Usage file.
//! `ob_usage` holds its rules. This file gives them to the SDK's roles and
//! hands each run to the host's [`Programs`].
mod description;

use super::{
    BindingCheck, BindingProblem, CallData, CallEnd, Destination, Explanation, Held, Provider,
    Recalled, Registry, RunsFor, RunsPrograms, Uncallable, Unchecked, Unused,
};
use ob_tool::{Deliver, Limits, NotStarted, Run, Stream, Tail};
use ob_usage::{Allowance, Class, Cli, Failure, Framing, KIND, Outline, Refusal};
use openbindings::{ConformantDocument, JsonRef, JsonValue};
use openbindings_context::{Context, ContextChallenge};
use openbindings_invocation::{
    BindingInvoker, BindingRequest, CancellationToken, INVOKE_BINDING, InvocationError, ProviderIo,
};
use openbindings_kind_description::{
    CHECK_SOURCE, CheckDescription, CheckFailure, CheckRejection, CheckResult, CheckSourceRequest,
    DescribeKindRequest, InvokeDescription, KindDescription, KindDescriptor, KindSummary,
    SourceChecker, SourceEntry,
};
use serde_json::json;
use std::{
    cell::RefCell,
    collections::{BTreeSet, HashMap},
    future::{Future, Ready, ready},
    io,
    ops::ControlFlow::{Break, Continue},
    path::{Path, PathBuf},
    pin::Pin,
    rc::Rc,
    sync::Arc,
};

const SUMMARY: &str = "A command-line tool that a Usage 7.7 file describes.";
const INVOKES: &str = "Runs the program that the source's Usage file names, once, on this computer. The program can do whatever the person running ob can do.";

/// How the host runs the tools that calls name.
pub trait Programs: Deliver + Stream {
    /// The file that a run would start and the folder it would run in, without
    /// starting or asking anything.
    fn place(&self, run: &Run) -> Result<(PathBuf, PathBuf), NotStarted>;
    /// Whether the host would do the run itself, being the program at `file`, and
    /// else why the run needs a process.
    fn delivery(&self, run: &Run, file: &Path, folder: &Path) -> Result<(), String>;
}

/// What a call would run, for a person who wants to see it first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Planned {
    pub file: PathBuf,
    pub words: Vec<String>,
    pub folder: PathBuf,
    /// The names of all its variables, or none if it gets ob's own.
    pub environment: Option<Vec<String>>,
    /// Its standard input, or none if it gets no input.
    pub input: Option<String>,
    /// What it gets beside those, for a program that ob talks to while it runs. None for
    /// one that has all of its input from the start.
    pub talks: Option<Added>,
    /// Whether the host does it itself, in memory, and else why not.
    pub in_memory: Result<(), String>,
}

/// What is known of a call's program before there is an input value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outlined {
    pub file: PathBuf,
    pub folder: PathBuf,
    /// The names of all its variables, or none if it gets ob's own.
    pub environment: Option<Vec<String>>,
    /// As in [`Planned`].
    pub talks: Option<Added>,
    pub fixed: Outline,
}

/// The variables that a source adds to those of its program.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Added {
    /// The names of those whose values are the caller's, and can be secrets.
    pub from_context: Vec<String>,
    /// Those whose values stand in the source, by name and value. Everyone who can read
    /// the document can read them, and they can decide what the program does.
    pub fixed: Vec<(String, String)>,
}

/// `programs` tells of each program before it starts ([super::program_starting]).
pub fn register<P: Programs + 'static>(registry: &mut Registry, programs: P) {
    let usage = Rc::new(Usage {
        programs,
        read: RefCell::default(),
        allowance: RefCell::default(),
    });
    let (check, used) = (usage.clone(), usage.clone());
    let (plan, look) = (usage.clone(), usage.clone());
    let (reach, recall) = (usage.clone(), usage.clone());
    let (framing, outline) = (usage.clone(), usage.clone());
    let cardinality = usage.clone();
    let static_input = usage.clone();
    let (named, unused) = (usage.clone(), usage.clone());
    let provider = Provider::new(KIND, "built-in", usage.clone())
        .with_checker(usage.clone())
        .with_description_reader(Rc::new(description::Reader))
        .with_invoker(usage, 0)
        .with_binding_check(Rc::new(move |document, key| {
            match check.with_binding(document, key, |_| Ok(())) {
                Ok(()) => BindingCheck::Met,
                Err(refusal) => problem(refusal),
            }
        }))
        .with_used_input(Rc::new(move |binding| {
            let placed = |usage: &ob_usage::Binding<'_>| {
                let names = usage.placed()?.into_iter();
                Some(names.map(str::to_owned).collect())
            };
            let read = used.with_binding(binding.document(), binding.key(), |u| Ok(placed(u)));
            read.ok().flatten()
        }))
        // Only maps that look up members require objects (US77-037).
        .with_unused_input(Rc::new(move |binding| {
            let none = |usage: &ob_usage::Binding<'_>| {
                Ok(usage.placed().is_some_and(|names| names.is_empty()))
            };
            let read = unused.with_binding(binding.document(), binding.key(), none);
            matches!(read, Ok(true)).then_some(Unused::UniqueNames)
        }))
        .with_single_input(Rc::new(move |binding| {
            cardinality
                .with_binding(binding.document(), binding.key(), |u| {
                    Ok(u.takes_at_most_one())
                })
                .unwrap_or(false)
        }))
        .with_several_outputs(Rc::new(move |binding| {
            let by_line = |usage: &ob_usage::Binding<'_>| Ok(usage.framing() == Framing::Jsonl);
            let read = framing.with_binding(binding.document(), binding.key(), by_line);
            read.ok()
        }))
        .with_programs(RunsPrograms {
            sources: RunsFor::All,
            // A file that ob cannot read can still name a program, for a call that
            // reads it alone or for another ob.
            named: Rc::new(move |source| {
                let read = named.cli(source).map_err(|_| "Usage file");
                read.map(|cli| cli.bin.clone())
            }),
            outline: Rc::new(move |request| outline.outlined(request)),
            plan: Rc::new(move |request, input| {
                let planned = plan.plan(request, input);
                planned.map_err(|(error, said)| Box::new((error, explanation(&said))))
            }),
            static_check: Some(Rc::new(move |binding| {
                // The Usage mapping is static only for a member map.
                let _members = binding.value().get("data")?.get("input")?.members()?;
                let cli = static_input
                    .cli(binding.source().value().get("data"))
                    .ok()?;
                let data = binding.data();
                let check = move |values: &[JsonValue], separate: bool, over: fn() -> bool| {
                    let binding =
                        ob_usage::Binding::new(&cli, data.as_ref().map(JsonValue::view)).ok()?;
                    // A complete member map has no dynamic input expression.
                    // A constant map needs no per-occurrence work. Admission
                    // already accounts for repeated names in supplied values.
                    let conflict = |group: &[JsonValue]| {
                        if over() {
                            return None;
                        }
                        let why = binding.check_map(group).err()?;
                        Some(match why.class {
                            Class::NotSupported | Class::NotRead => {
                                super::InputProblem::Host(why.message)
                            }
                            _ => super::InputProblem::Refused(why.message),
                        })
                    };
                    if separate {
                        for value in values {
                            if over() {
                                break;
                            }
                            if let Some(reason) = conflict(std::slice::from_ref(value)) {
                                return Some(reason);
                            }
                        }
                        None
                    } else {
                        conflict(values)
                    }
                };
                Some(Arc::new(check))
            })),
            plan_reads_input: true,
        })
        .with_reach(Rc::new(move |source, bindings| super::Reach {
            to: reach.reach(source, bindings),
            ..super::Reach::default()
        }))
        .with_held(held)
        .with_recall(Rc::new(move |was, is| recall.recalled(was, is)))
        .with_explanation(Rc::new(move |end, hints| match end {
            CallEnd::Invocation { control, .. } => {
                let Some(diagnostic) = control.diagnostic() else {
                    return Explanation::default();
                };
                let mut explained = Explanation::default();
                if let Some(said) = diagnostic.downcast_ref::<Said>() {
                    explained = explanation(said);
                } else if let Some(wrote) = diagnostic.downcast_ref::<Wrote>()
                    && let Some(binding) = hints.and_then(super::CallHints::binding)
                {
                    explained.left_out(
                        binding,
                        &wrote.to_string(),
                        "Check stdout framing and the selected output",
                    );
                }
                explained
            }
            CallEnd::Preflight(request, _) => match look.look(request) {
                Err((_, said)) => explanation(&said),
                Ok(()) => Explanation::default(),
            },
            CallEnd::Challenge(_) => Explanation::default(),
        }))
        .marked_local_preflight()
        .marked_own_errors()
        .marked_reporting()
        .marked_complete_input()
        .marked_preview();
    registry.register(provider);
}

/// What a stored context chooses for the tool, and no value of a variable.
fn held(context: JsonRef<'_>, _: Option<JsonRef<'_>>) -> Option<Held> {
    let mut held = Held::default();
    for member in context.members()? {
        let name = member.name.as_str()?;
        let what = match &*name {
            "program" => "program file",
            "folder" => "folder",
            "environment" => {
                held.passed = true;
                held.choices.push("/environment".into());
                held.chosen.push("the environment that you chose".into());
                continue;
            }
            _ => {
                held.unread = true;
                continue;
            }
        };
        held.choices.push(format!("/{name}"));
        held.chosen.push(match member.value.as_str() {
            Some(path) => {
                let path = crate::text::excerpt(&path);
                format!("the {what} {path} that you chose")
            }
            None => super::unread_choice(what),
        });
    }
    Some(held)
}

/// The kind's name for a class of refusals.
fn code(class: Class) -> &'static str {
    match class {
        Class::NotValid => "openbindings.usage.notValid",
        Class::Unusable => "openbindings.usage.unusable",
        Class::Excluded => "openbindings.usage.excluded",
        Class::CannotBeSent => "openbindings.usage.cannotBeSent",
        Class::NotSupported | Class::NotRead => "openbindings.usage.notSupported",
    }
}

/// A binding that ob cannot call, or cannot tell, for `ob validate` and for
/// choosing among bindings.
fn problem(refusal: Refusal) -> BindingCheck {
    let problem = BindingProblem {
        code: code(refusal.class).into(),
        at: refusal.at.map(Into::into),
        message: refusal.message,
        // Nothing can be pulled again: the file does not hold the binding.
        hint: Some("correct the binding's data or the Usage file in its source".into()),
        explanation: None,
    };
    match refusal.class {
        Class::NotRead => BindingCheck::NotChecked(Unchecked {
            at: "",
            what: "data",
            why: format!(
                "has a Usage file that ob did not read, because {}; calling one of its bindings alone can still work",
                ob_usage::others_took_all()
            ),
            pull_checks: false,
            code: Some(problem.code),
        }),
        Class::NotValid | Class::Unusable => BindingCheck::Problem(problem),
        // The data may be right for another version or another ob.
        Class::Excluded | Class::NotSupported | Class::CannotBeSent => {
            BindingCheck::Uncallable(Uncallable {
                at: "",
                reason: problem.message.clone(),
                problem: Some(problem),
            })
        }
    }
}

struct Usage<P> {
    programs: P,
    /// The files that were read. Reading one starts a WebAssembly module, which
    /// can take seconds for a large file, and a command asks about the same
    /// source several times.
    read: RefCell<HashMap<String, Result<Arc<Cli>, Refusal>>>,
    /// What a command may still spend on reading files.
    allowance: RefCell<Allowance>,
}

impl<P: Programs> Usage<P> {
    fn cli(&self, source: Option<JsonRef<'_>>) -> Result<Arc<Cli>, Refusal> {
        let text = ob_usage::document(source)?;
        let mut files = self.read.borrow_mut();
        if let Some(read) = files.get(&text) {
            return read.clone();
        }
        let read = match self.allowance.borrow_mut().read(text.as_bytes()) {
            Some(read) => read.map(Arc::new).map_err(Refusal::from),
            None => Err(Refusal::not_read()),
        };
        files.insert(text, read.clone());
        read
    }

    fn with_binding<T>(
        &self,
        document: &ConformantDocument,
        key: &str,
        with: impl FnOnce(&ob_usage::Binding<'_>) -> Result<T, Refusal>,
    ) -> Result<T, Refusal> {
        let binding = document
            .binding(key)
            .expect("ob asks about its own binding");
        let cli = self.cli(binding.source().value().get("data"))?;
        with(&ob_usage::Binding::new(&cli, binding.value().get("data"))?)
    }

    fn run(
        &self,
        request: &BindingRequest,
        input: &[JsonValue],
    ) -> Result<(Run, Framing, bool), Refusal> {
        let context = request.context.as_ref().map(context);
        self.with_binding(&request.interface, &request.binding, |usage| {
            Ok((
                usage.run_values(input, context)?,
                usage.framing(),
                usage.multicall(),
            ))
        })
    }

    /// Discovery alone still reports the file. Before planning or running a
    /// command, check the actual name the program would receive as argv[0].
    fn place(&self, run: &Run, multicall: bool) -> Result<(PathBuf, PathBuf), NotStarted> {
        let (file, folder) = self.programs.place(run)?;
        if multicall {
            let bin = &run.tool.name;
            let name = file.file_name().unwrap_or_default().to_string_lossy();
            if !ob_usage::dispatcher_name(bin, &name) {
                return Err(NotStarted::Refused(format!(
                    "{bin} takes a command from the name it is run under. The program found is called {name}. Give a program called {bin} in context"
                )));
            }
        }
        Ok((file, folder))
    }

    /// Everything that can be told without an input value.
    fn look(&self, request: &BindingRequest) -> Result<(), InvocationProblem> {
        let context = request.context.as_ref().map(context);
        let look =
            |usage: &ob_usage::Binding<'_>| Ok((usage.surroundings(context)?, usage.multicall()));
        let run = self.with_binding(&request.interface, &request.binding, look);
        let (run, multicall) = run.map_err(refused)?;
        let placed = self.place(&run, multicall);
        placed.map(drop).map_err(|why| not_started(&run, why))
    }

    /// What a call would start, as far as that is the same for every input.
    fn outlined(&self, request: &BindingRequest) -> Option<Outlined> {
        let context = request.context.as_ref().map(context);
        let look = |usage: &ob_usage::Binding<'_>| {
            Ok((
                usage.surroundings(context)?,
                usage.outline(),
                usage.multicall(),
            ))
        };
        let found = self.with_binding(&request.interface, &request.binding, look);
        let (run, fixed, multicall) = found.ok()?;
        let (file, folder) = self.place(&run, multicall).ok()?;
        Some(Outlined {
            file,
            folder,
            environment: names(run.environment),
            talks: None,
            fixed,
        })
    }

    /// The program of a source. A file that context names is not looked at.
    fn reach(
        &self,
        source: Option<JsonRef<'_>>,
        bindings: Option<&[JsonRef<'_>]>,
    ) -> Option<BTreeSet<Destination>> {
        let cli = self.cli(source).ok()?;
        let mut runs = bindings.into_iter().flatten().filter_map(|binding| {
            let binding = ob_usage::Binding::new(&cli, Some(*binding)).ok()?;
            binding.surroundings(None).ok()
        });
        let place = |run: Run| Some(self.programs.place(&run).ok()?.0);
        Some(BTreeSet::from([Destination::Program {
            file: runs.next().and_then(place),
            name: cli.bin.clone(),
            with: vec![],
        }]))
    }

    /// Which command a binding runs, before and after a change.
    fn recalled(&self, was: CallData<'_>, is: CallData<'_>) -> Recalled {
        let (Ok(old), Ok(new)) = (self.cli(was.0), self.cli(is.0)) else {
            return Recalled::Untold;
        };
        let (Ok(before), Ok(now)) = (
            ob_usage::Binding::new(&old, was.1),
            ob_usage::Binding::new(&new, is.1),
        ) else {
            return Recalled::Untold;
        };
        let (runs, ran) = (now.command(), before.command());
        if runs != ran {
            let (runs, ran) = (crate::text::excerpt(runs), crate::text::excerpt(ran));
            return Recalled::Other(format!("now runs {runs}, and not {ran}"));
        }
        let same_data = match (was.1, is.1) {
            (Some(was), Some(is)) => was.to_owned().semantic_eq(&is.to_owned()) == Some(true),
            (was, is) => was.is_none() && is.is_none(),
        };
        if same_data && now.declared_as(&before) {
            return Recalled::Same;
        }
        let runs = crate::text::excerpt(runs);
        Recalled::Other(format!("still runs {runs}, and can pass it something else"))
    }

    /// What a call with these input values would run.
    fn plan(
        &self,
        request: &BindingRequest,
        input: &[JsonValue],
    ) -> Result<Planned, InvocationProblem> {
        let (run, _, multicall) = self.run(request, input).map_err(refused)?;
        let (file, folder) = (self.place(&run, multicall)).map_err(|why| not_started(&run, why))?;
        Ok(Planned {
            in_memory: self.programs.delivery(&run, &file, &folder),
            file,
            folder,
            environment: names(run.environment),
            talks: None,
            input: (run.input).map(|input| String::from_utf8_lossy(&input).into_owned()),
            words: run.words,
        })
    }

    async fn call(&self, request: BindingRequest, io: &mut ProviderIo) -> Result<(), Told> {
        if (request.interface.binding(&request.binding)).is_none() {
            return Err(InvocationError::binding_not_found().into());
        }
        let mut input = Vec::new();
        while let Some(value) = io.next().await {
            input.push(value);
        }
        let (mut run, framing, multicall) = self.run(&request, &input).map_err(refused)?;
        if multicall && run.tool.program.is_none() {
            // Keep the host's depth refusal ahead of any request for a file.
            ob_tool::has_room(&run.tool.name).map_err(|why| not_started(&run, why))?;
            // The result of a preview may have changed. Resolve now and pass
            // this exact file to either delivery, with no second PATH search.
            let (file, _) = self
                .place(&run, true)
                .map_err(|why| not_started(&run, why))?;
            run.tool.program = Some(file);
        }
        if framing == Framing::Jsonl {
            return self.call_by_line(&request, run, io).await;
        }
        let named = run.clone();
        let limits = Limits::default();
        let outcome = self.programs.deliver(run, &limits).await;
        let outcome = outcome.map_err(|why| not_started(&named, why))?;
        let answer = self.with_binding(&request.interface, &request.binding, |usage| {
            Ok(usage.answer(&outcome, openbindings::JsonLimits::default()))
        });
        match answer.map_err(refused)? {
            Ok(Some(value)) => io.send(value).await.map_err(Told::from),
            Ok(None) => {
                if outcome
                    .output
                    .as_ref()
                    .is_ok_and(|bytes| has_content(bytes))
                {
                    io.report_diagnostic(Arc::new(Wrote(named.tool.name)));
                }
                Ok(())
            }
            Err(failure) => Err(failed(failure, &named.tool.name, &outcome.messages).into()),
        }
    }

    /// A call whose tool gives one output value on each line. Each is on its way
    /// before the next line is looked at, so the tool waits for a slow caller.
    async fn call_by_line(
        &self,
        request: &BindingRequest,
        run: Run,
        io: &mut ProviderIo,
    ) -> Result<(), Told> {
        let binding = request.interface.binding(&request.binding);
        let binding = binding.expect("the call has looked for it");
        let cli = self.cli(binding.source().value().get("data"));
        let cli = cli.map_err(refused)?;
        let usage = ob_usage::Binding::new(&cli, binding.value().get("data"));
        let usage = usage.map_err(refused)?;
        let lines = usage.lines(openbindings::JsonLimits::default());
        let mut lines = lines.expect("the call has looked at the framing");
        let named = run.clone();
        let mut stopped = None;
        let mut gave = false;
        let limits = Limits::default();
        let outcome = self.programs.stream(run, &limits, async |mut piece| {
            while !piece.is_empty() {
                let sent = match lines.next(&mut piece) {
                    Ok(Some(value)) => {
                        gave = true;
                        io.send(value).await.map_err(Stopped::Gone)
                    }
                    // Nothing waits here, and a deadline or a signal must still
                    // get its turn before the next of thousands of lines.
                    Ok(None) => {
                        tokio::task::yield_now().await;
                        Ok(())
                    }
                    Err(failure) => Err(Stopped::Unread(failure)),
                };
                if let Err(why) = sent {
                    stopped = Some(why);
                    return Break(());
                }
            }
            Continue(())
        });
        let outcome = outcome.await.map_err(|why| not_started(&named, why))?;
        let last = match stopped {
            Some(Stopped::Gone(error)) => return Err(error.into()),
            Some(Stopped::Unread(failure)) => Err(failure),
            None => lines.finish(&outcome),
        };
        match last {
            Ok((Some(value), _)) => io.send(value).await.map_err(Told::from),
            Ok((None, decoded)) => {
                if decoded && !gave {
                    io.report_diagnostic(Arc::new(Wrote(named.tool.name)));
                }
                Ok(())
            }
            Err(failure) => Err(failed(failure, &named.tool.name, &outcome.messages).into()),
        }
    }
}

/// Suppress the notice for whitespace-only whole text. The binding still
/// receives the text unchanged, including an empty string or a newline.
fn has_content(bytes: &[u8]) -> bool {
    bytes.iter().any(|byte| !byte.is_ascii_whitespace())
}

fn names(environment: Option<Vec<(String, String)>>) -> Option<Vec<String>> {
    environment.map(|variables| variables.into_iter().map(|(name, _)| name).collect())
}

/// Why a tool was stopped before all of its lines were used.
enum Stopped {
    /// Nothing takes another value.
    Gone(InvocationError),
    Unread(Failure),
}

fn context(context: &Context) -> JsonRef<'_> {
    context.value().value().view()
}

/// How a call ends without a result, and what ob tells the person who made it.
/// Only the error reaches a caller.
type InvocationProblem = (InvocationError, Said);

/// The end of a call that may have said nothing.
struct Told(InvocationError, Option<Said>);
impl From<InvocationError> for Told {
    fn from(error: InvocationError) -> Self {
        Self(error, None)
    }
}
impl From<InvocationProblem> for Told {
    fn from((error, said): InvocationProblem) -> Self {
        Self(error, Some(said))
    }
}

#[derive(Clone, Debug)]
struct Said {
    message: String,
    /// The last lines that the tool wrote on standard error.
    messages: Vec<String>,
}
impl std::fmt::Display for Said {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for Said {}

/// Of a call that ended well without a value: this tool did write something.
#[derive(Clone, Debug)]
struct Wrote(String);
impl std::fmt::Display for Wrote {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} wrote to its standard output", self.0)
    }
}
impl std::error::Error for Wrote {}

fn said(message: String) -> Said {
    Said {
        message,
        messages: Vec::new(),
    }
}

fn refused(refusal: Refusal) -> InvocationProblem {
    (InvocationError::refused(), said(refusal.message))
}

fn not_started(run: &Run, why: NotStarted) -> InvocationProblem {
    match why {
        NotStarted::Refused(message) => (InvocationError::refused(), said(message)),
        NotStarted::NoTool => {
            let message = format!(
                "no program file is known for {}: ob looked for it on PATH",
                run.tool.name
            );
            let challenge = no_tool(&run.tool.name, &message);
            (InvocationError::challenge(challenge), said(message))
        }
    }
}

/// Asks for the program file, which is context for this source.
fn no_tool(name: &str, message: &str) -> ContextChallenge {
    let challenge = json!({
        "message": message,
        "schema": {
            "type": "object",
            "properties": {"program": {
                "type": "string",
                "description": format!("The absolute path of the program file of {name}."),
            }},
            "required": ["program"],
        },
    });
    let challenge = JsonValue::parse(challenge.to_string()).expect("ob wrote this JSON");
    ContextChallenge::try_from(challenge).expect("ob wrote this challenge")
}

fn failed(failure: Failure, tool: &str, messages: &Tail) -> InvocationProblem {
    let error = InvocationError::new(failure.code, None).expect("a kind's code is not empty");
    let mut said = said(failure.message);
    said.messages = last_lines(tool, messages);
    (error, said)
}

/// At most 1 KiB from the end of what the tool said, in whole lines if it can.
pub(super) fn last_lines(tool: &str, tail: &Tail) -> Vec<String> {
    const SHOWN: usize = 1024;
    let text = String::from_utf8_lossy(&tail.bytes);
    let text = text.trim_end();
    if text.is_empty() {
        return Vec::new();
    }
    let mut from = text.len().saturating_sub(SHOWN);
    while !text.is_char_boundary(from) {
        from += 1;
    }
    let mut shown = &text[from..];
    let cut = from > 0 || tail.omitted > 0;
    if from > 0
        && let Some((_, rest)) = shown.split_once('\n')
    {
        shown = rest;
    }
    let first = match cut {
        true => format!("{tool} ended by saying:"),
        false => format!("{tool} said:"),
    };
    let lines = shown.lines().map(|line| format!("  {line}"));
    std::iter::once(first).chain(lines).collect()
}

fn explanation(said: &Said) -> Explanation {
    Explanation {
        words: Some(said.message.clone()),
        details: said.messages.clone(),
        ..Default::default()
    }
}

impl<P: Programs + 'static> BindingInvoker for Usage<P> {
    type Invoke<'a> = Pin<Box<dyn Future<Output = Result<(), InvocationError>> + 'a>>;
    type Preflight<'a> = Ready<Result<Option<ContextChallenge>, InvocationError>>;

    fn handle_invoke(
        &self,
        request: BindingRequest,
        io: ProviderIo,
        _: CancellationToken,
    ) -> Self::Invoke<'_> {
        Box::pin(async move {
            let mut io = io;
            self.call(request, &mut io)
                .await
                .map_err(|Told(error, said)| {
                    if let Some(said) = said {
                        io.report_diagnostic(Arc::new(said));
                    }
                    error
                })
        })
    }

    fn handle_preflight(
        &self,
        request: BindingRequest,
        _: CancellationToken,
    ) -> Self::Preflight<'_> {
        if (request.interface.binding(&request.binding)).is_none() {
            return ready(Err(InvocationError::binding_not_found()));
        }
        ready(match self.look(&request) {
            Ok(()) => Ok(None),
            Err((error, _)) => error.context_required().map(Some).ok_or(error),
        })
    }
}

impl<P: Programs + 'static> KindDescriptor for Usage<P> {
    type Error = io::Error;
    type List<'a> = Ready<io::Result<Vec<KindSummary>>>;
    type Describe<'a> = Ready<io::Result<KindDescription>>;

    fn handle_list_kinds(&self, _: CancellationToken) -> Self::List<'_> {
        let summary = KindSummary::builder(KIND)
            .description(SUMMARY)
            .supports([INVOKE_BINDING, CHECK_SOURCE])
            .build();
        ready(
            summary
                .map(|summary| vec![summary])
                .map_err(io::Error::other),
        )
    }

    fn handle_describe_kind(
        &self,
        _: DescribeKindRequest,
        _: CancellationToken,
    ) -> Self::Describe<'_> {
        let describe = || {
            let json = |value: serde_json::Value| {
                JsonValue::parse(value.to_string()).expect("ob wrote this JSON")
            };
            let reads = "Reads the Usage file in the source's data and returns the source unchanged. It runs nothing and fetches nothing.";
            KindDescription::builder(KIND, SUMMARY)
                .supports([INVOKE_BINDING, CHECK_SOURCE])
                .check(CheckDescription::new(reads, false)?)
                .invoke(InvokeDescription::new(INVOKES, true)?)
                .source_data(json(source_data()))
                .binding_data(json(binding_data()))
                .build()
        };
        ready(describe().map_err(io::Error::other))
    }
}

fn source_data() -> serde_json::Value {
    json!({
        "type": "object",
        "properties": {
            "document": {
                "type": "string",
                "description": "The text of a Usage 7.7 file, in KDL."
            }
        },
        "required": ["document"],
        "patternProperties": {"^x-": true},
        "additionalProperties": false
    })
}

fn binding_data() -> serde_json::Value {
    let slot = json!({
        "oneOf": [
            {"type": "string", "description": "A member of the operation's input."},
            {"type":"object","properties":{"whole":{"const":true},"required":{"type":"boolean"}},
             "required":["whole"],"additionalProperties":false},
            {
                "type": "object",
                "properties": {"const": true},
                "required": ["const"],
                "additionalProperties": false,
                "description": "This value in every call."
            }
        ]
    });
    let repeated = json!({"type":"object","properties":{"nonempty":{"const":true},"member":{"type":"string"}},
        "required":["nonempty","member"],"additionalProperties":false});
    let framing = |of: &[&str], what: &str| json!({"enum": of, "description": what});
    json!({
        "type": "object",
        "properties": {
            "command": {
                "description": "The command. Without it, the program itself.",
                "oneOf": [
                    {"type": "string", "pattern": "^[^ ]+( [^ ]+)*$", "description": "Its names from the program down, with single spaces between them."},
                    {"type": "array", "items": {"type": "string"}, "minItems": 1, "description": "The same names in a list, where one of them holds a space."}
                ]
            },
            "format": {
                "type": "string",
                "description": "One of the outputs that the file declares for the command."
            },
            "stdinFraming": framing(&["text", "json"], "How a value becomes standard input. The usual is text."),
            "stdoutFraming": framing(&["text", "json", "jsonl"], "How standard output is read when the file declares no outputs. The usual is text. With jsonl, each line is a JSON value and gives an output of its own while the tool runs."),
            "input": {
                "description": "How the operation's input becomes the tool's flags, arguments and standard input. Without it, the input has these three as its members.",
                "type": "object",
                "properties": {
                    "closed":{"const":true,"description":"Require an object containing only members named by this placement."},
                    "flags": {"type":"object","additionalProperties":{"oneOf":[
                        repeated.clone(),
                        {"$ref":"#/$defs/slot"},
                        {"type":"object","properties":{"withStdin":true},"required":["withStdin"],"additionalProperties":false}
                    ]}},
                    "args":{"type":"object","additionalProperties":{"oneOf":[{"$ref":"#/$defs/slot"},repeated]}},
                    "stdin": {"$ref": "#/$defs/slot"}
                },
                "additionalProperties": false
            },
            "output": {
                "oneOf":[
                {"type":"object","required":["omitEmptyText"],"properties":{"omitEmptyText":{"const":true}},"additionalProperties":false},
                {"type":"object","minProperties":1,"additionalProperties":false,
                "properties":{
                    "pointer":{"type":"string","pattern":"^(?:/(?:[^~/]|~[01])*)*$"},
                    "receipt":{"const":true}
                }}]
            },
            "failure": {"type":"array","items":{"type":"integer","minimum":1}}
        },
        "patternProperties": {"^x-": true},
        "additionalProperties": false,
        "$defs": {"slot": slot}
    })
}

impl<P: Programs + 'static> SourceChecker for Usage<P> {
    type Error = io::Error;
    type Check<'a> = Ready<Result<CheckResult, CheckFailure<io::Error>>>;

    fn handle_check_source(
        &self,
        request: CheckSourceRequest,
        _: CancellationToken,
    ) -> Self::Check<'_> {
        let data = request.data();
        let checked = match self.cli(data.as_ref().map(JsonValue::view)) {
            Ok(_) => {
                let limits = crate::document_limits::json();
                SourceEntry::new_with_limits(KIND, data, limits).map(CheckResult::Checked)
            }
            Err(refusal) => CheckRejection::new(code(refusal.class), refusal.message, None)
                .map(CheckResult::Rejected),
        };
        ready(checked.map_err(|error| CheckFailure::Operational(io::Error::other(error))))
    }
}

#[cfg(test)]
mod dispatch;
