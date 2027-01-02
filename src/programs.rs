//! How ob runs the local tools that a call names: as programs on this computer,
//! or [inside itself](crate::inside) where the program is this ob.
use crate::{
    closings, inside,
    json::quoted,
    kinds,
    output::{self, Tense, Warning},
    service, text,
};
use ob_tool::{
    Added, Code, Deliver, Limits, Memory, NotStarted, Outcome, Process, Run, Start, Stream,
    talk::{Over, Talk},
};
use ob_usage::Part;
use openbindings::{
    Document, JsonRef, JsonValue,
    native_references::{self, Assessment, Entry, NativeResource},
};
use serde_json::{Value, json};
use std::{
    cell::Cell,
    collections::BTreeMap,
    env,
    ops::ControlFlow,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{Arc, atomic::AtomicBool},
};

pub(crate) struct Local;

fn process<A>(allow: A) -> Process<A> {
    Process {
        path: env::var_os("PATH").unwrap_or_default(),
        allow,
        // The thread that stops a program is the one of the run that started it.
        outlived: || crate::run::Run::here().gives_up(),
    }
}

/// Whether a program file that the run names itself can be started, as far as it shows.
pub(crate) fn is_there(run: &Run) -> Result<(), NotStarted> {
    process(()).is_there(run)
}
/// Whether ob does not start this because Windows would run it through its shell.
pub(crate) fn is_shell_script(run: &Run) -> bool {
    process(()).is_shell_script(run)
}

/// What takes back that a program was about to start.
type Starting = Rc<Cell<Option<Box<dyn FnOnce()>>>>;

/// Delivers one run: finds its program, asks about it, and only then decides
/// whether ob is that program, once and for good. `begins` counts the start.
fn delivery(
    starting: &Starting,
    begins: impl Fn() -> Box<dyn FnOnce()>,
) -> Memory<impl AsyncFn(&Start<'_>) -> Result<(), String>, impl Fn(&Start<'_>) -> Option<Code>> {
    let starting = starting.clone();
    let allow = async move |start: &Start<'_>| {
        service::allow_program(start).await?;
        starting.set(Some(begins()));
        // Nothing else is asked about such a run.
        if let Some(why) = start.needs_a_process() {
            service::delivered(Err(why.into()));
        }
        Ok(())
    };
    let local = |start: &Start<'_>| {
        let code = inside::code(start);
        let how = code.as_ref().map(|code| code.only_reads);
        service::delivered(how.map_err(Clone::clone));
        code.ok()
    };
    Memory {
        program: process(allow),
        local,
    }
}

/// The run of a program is the call itself.
fn is_the_call() -> Box<dyn FnOnce()> {
    Box::new(kinds::program_starting())
}

fn ended<T>(ended: Result<T, NotStarted>, starting: &Starting) -> Result<T, NotStarted> {
    if let (Err(_), Some(take_back)) = (&ended, starting.take()) {
        take_back();
    }
    ended
}

impl Local {
    /// Starts the program of `run` to talk to it while it runs, with the variables
    /// `added` beside its own. It is asked about as any other program is, once for each
    /// start. What can be said before that is in [`service::bars_programs`] and
    /// [`is_there`].
    /// Whoever talks to it sets `called` once a part of the call may have reached it.
    ///
    /// The ending blocks, so it is for a thread of its own. The call or the pull waits
    /// for it at its end.
    pub(crate) async fn talk(
        &self,
        run: Run,
        added: Added<'_>,
        called: Arc<AtomicBool>,
        limits: &Limits,
    ) -> Result<Talk<Box<dyn FnOnce() -> Over + Send>>, NotStarted> {
        let starting = Starting::default();
        let name = run.tool.name.clone();
        let begins =
            move || -> Box<dyn FnOnce()> { Box::new(kinds::server_starting(called.clone())) };
        let delivery = delivery(&starting, begins);
        let talk = delivery.program.talk(run, added, limits).await;
        let talk = ended(talk, &starting)?;
        let (tell, gone) = tokio::sync::oneshot::channel();
        let hurry = talk.ending.hurry();
        // An ending that nobody asked for has stopped the program as it was dropped, and
        // said so itself if something is left.
        let gone = async move { gone.await.unwrap_or(true) };
        closings::wait_for_program(&name, gone, move || hurry.up());
        let ending = move || {
            let over = talk.ending.end();
            let _ = tell.send(over.gone);
            over
        };
        Ok(Talk {
            input: talk.input,
            output: talk.output,
            messages: talk.messages,
            ending: Box::new(ending),
        })
    }
}

impl kinds::Programs for Local {
    fn place(&self, run: &Run) -> Result<(PathBuf, PathBuf), NotStarted> {
        process(()).place(&run.clone())
    }
    fn delivery(&self, run: &Run, file: &Path, folder: &Path) -> Result<(), String> {
        inside::code(&Start::of(run, file, folder)).map(drop)
    }
}

impl Deliver for Local {
    async fn deliver(&self, run: Run, limits: &Limits) -> Result<Outcome, NotStarted> {
        let starting = Starting::default();
        let run = delivery(&starting, is_the_call).deliver(run, limits).await;
        ended(run, &starting)
    }
}

impl Stream for Local {
    async fn stream(
        &self,
        run: Run,
        limits: &Limits,
        take: impl AsyncFnMut(&[u8]) -> ControlFlow<()>,
    ) -> Result<Outcome, NotStarted> {
        let starting = Starting::default();
        let run = delivery(&starting, is_the_call)
            .stream(run, limits, take)
            .await;
        ended(run, &starting)
    }
}

/// A document whose bindings and sources are found as a call finds them: the SDK
/// follows their references, and nothing is fetched for that.
struct Read<'a> {
    document: JsonRef<'a>,
    /// Only where a binding or a source is a reference. A document without one is
    /// looked at as it stands, whatever else is wrong with it.
    followed: Option<Assessment>,
}
enum End<'a> {
    Found(JsonRef<'a>),
    /// It leads to another document, in a circle or to nothing, or a limit is in the way.
    Lost,
}
impl<'a> Read<'a> {
    fn new(document: JsonRef<'a>) -> Self {
        let refers = |map: &&str| {
            let entries = document.get(map);
            let mut keys = crate::names::keys(document, map).into_iter();
            keys.any(|key| {
                let entry = entries.and_then(|entries| entries.get(key));
                entry.is_some_and(|entry| entry.get("$ref").is_some())
            })
        };
        let followed = ["bindings", "sources"].iter().any(refers).then(|| {
            let document = Document::from_json(document.to_owned());
            document.assess(
                Vec::<NativeResource>::new(),
                native_references::Limits::default(),
            )
        });
        Self {
            document,
            followed: followed.and_then(Result::ok),
        }
    }
    /// The binding or the source that has this key.
    fn end(&self, map: &str, key: &str) -> Option<End<'_>> {
        let entry = self.document.get(map)?.get(key)?;
        if entry.get("$ref").is_none() {
            return Some(End::Found(entry));
        }
        let entry = match map {
            "bindings" => Entry::Binding(key),
            _ => Entry::Source(key),
        };
        let followed = self.followed.as_ref();
        let chain = followed.and_then(|followed| followed.chain(entry));
        let Some(chain) = chain.filter(|chain| chain.stop().is_none()) else {
            return Some(End::Lost);
        };
        Some(End::Found(chain.sites().last()?.1.view()))
    }
}

/// A binding that runs a program on this computer, or can.
enum Running {
    Program(Program),
    /// ob could not follow its references, or those of its source.
    Unknown,
}
struct Program {
    source: String,
    kind: String,
    /// The operation, the binding's data and the source's data.
    parts: [Option<JsonValue>; 3],
}
impl Running {
    /// The binding `key` of a document, if it is one.
    fn of(kinds: &kinds::Registry, document: &Read<'_>, key: &str) -> Option<Self> {
        let binding = match document.end("bindings", key)? {
            End::Found(binding) => binding,
            End::Lost => return Some(Self::Unknown),
        };
        let own = [binding.get("operation"), binding.get("data")];
        let name = binding.get("source")?.as_str()?;
        let source = match document.end("sources", &name)? {
            End::Found(source) => source,
            End::Lost => return Some(Self::Unknown),
        };
        let kind = source.get("kind")?.as_str()?;
        let data = source.get("data");
        let provider = kinds.for_invoke(&kind)?;
        provider.runs_program(data).then(|| {
            let parts = [own[0], own[1], data];
            Self::Program(Program {
                source: name.into_owned(),
                kind: kind.into_owned(),
                parts: parts.map(|part| part.map(JsonRef::to_owned)),
            })
        })
    }
    /// `Unknown` is always new. ob changes no document that has references, and one that it
    /// fetches was not there before.
    fn same(&self, other: &Self) -> bool {
        let (Self::Program(a), Self::Program(b)) = (self, other) else {
            return false;
        };
        let mut parts = a.parts.iter().zip(&b.parts);
        a.kind == b.kind
            && parts.all(|pair| match pair {
                (Some(a), Some(b)) => a.semantic_eq(b) == Some(true),
                (a, b) => a.is_none() && b.is_none(),
            })
    }
}

/// Says that a change brought bindings that run a program into the person's own
/// document, `argument`, from the document that `about` names. ob asks about
/// that one's programs, and never about those of the person's own document.
pub(crate) fn brought(
    argument: &str,
    about: &str,
    before: JsonRef<'_>,
    after: JsonRef<'_>,
    tense: Tense,
) -> Option<Warning> {
    let kinds = crate::installed_kinds::builtins();
    brought_of(&kinds, argument, about, (before, after), tense)
}

/// [`brought`], as these `kinds` tell of the programs. `change` is the document
/// before and after.
pub(crate) fn brought_of(
    kinds: &kinds::Registry,
    argument: &str,
    about: &str,
    change: (JsonRef<'_>, JsonRef<'_>),
    tense: Tense,
) -> Option<Warning> {
    let (before, after) = (Read::new(change.0), Read::new(change.1));
    let (mut new, mut unknown) = (Vec::new(), Vec::new());
    for key in crate::names::keys(change.1, "bindings") {
        let Some(it) = Running::of(kinds, &after, key) else {
            continue;
        };
        if Running::of(kinds, &before, key).is_some_and(|old| old.same(&it)) {
            continue;
        }
        match it {
            Running::Program(program) => new.push(program),
            Running::Unknown => unknown.push(key.to_owned()),
        }
    }
    // Counts those of which ob knows it, or else those of which it does not.
    let known = !new.is_empty();
    let count = if known { new.len() } else { unknown.len() };
    if count == 0 {
        return None;
    }
    let sources: BTreeMap<_, _> = new.iter().map(|new| (&new.source, new)).collect();
    // The sources of which something was not read, by what that is.
    let (mut programs, mut unread) = (Vec::new(), BTreeMap::<_, Vec<_>>::new());
    for (name, new) in sources {
        let provider = kinds.for_invoke(&new.kind);
        let data = new.parts[2].as_ref().map(JsonValue::view);
        match provider.and_then(|provider| provider.program_name(data)) {
            Some(Ok(program)) => programs.push(program),
            // It can still run a program, and nobody is asked then either.
            Some(Err(what)) => unread.entry(what).or_default().push(name.clone()),
            None => unreachable!("the kind said that it runs one"),
        }
    }
    programs.sort();
    programs.dedup();
    let document = match argument {
        "-" => "the document".into(),
        path => text::name(path),
    };
    let has = match tense {
        Tense::Done => "now has",
        Tense::Would => "would have",
    };
    let (bindings, run) = match (count, known) {
        (1, true) => ("binding", "that runs a program"),
        (_, true) => ("bindings", "that run programs"),
        (1, false) => ("binding", "that may run a program"),
        (_, false) => ("bindings", "that may run programs"),
    };
    let list = match programs.as_slice() {
        [] => String::new(),
        programs => format!(": {}", named(programs, true)),
    };
    let mut warning = Warning::new(format!(
        "{document} {has} {count} {bindings} of {about} {run} on this computer{list}"
    ));
    let not_read = |what: &str, sources: &[String], short| {
        let (of, they) = match sources.len() {
            1 => (" of source", "it"),
            _ => ("s of sources", "they"),
        };
        format!(
            "ob could not read the {what}{of} {}; {they} can also run programs without another question",
            named(sources, short)
        )
    };
    let not_asked = format!(
        "ob will not ask before it runs {}, since {document} is your own",
        if count == 1 { "it" } else { "them" }
    );
    // A report has every name, and text the first of each kind.
    let (mut shown, mut cut) = (vec![not_asked.clone()], false);
    warning.detail(not_asked);
    if named(&programs, true) != named(&programs, false) {
        cut = true;
        warning.detail(format!("the programs are {}", named(&programs, false)));
    }
    for (what, sources) in &unread {
        let all = not_read(what, sources, false);
        let short = not_read(what, sources, true);
        cut |= short != all;
        shown.push(short);
        warning.detail(all);
    }
    if !unknown.is_empty() {
        let not_followed = |short| {
            let (of, their, they) = match unknown.len() {
                1 => ("binding", "its source", "it"),
                _ => ("bindings", "their sources", "they"),
            };
            format!(
                "ob could not follow the references from {of} {} to {their}, so {they} may run programs without another question",
                named(&unknown, short)
            )
        };
        let (all, short) = (not_followed(false), not_followed(true));
        cut |= short != all;
        shown.push(short);
        warning.detail(all);
    }
    if cut {
        shown.push(match tense {
            // The change is made, so the same command would find nothing new.
            Tense::Done if argument != "-" => format!(
                "ob show {} -F json shows them all",
                text::document_argument(argument)
            ),
            _ => "-F json lists them all".into(),
        });
    }
    Some(warning.with_text_details(shown))
}

/// Names that others chose, each quoted so that none reads as ob's own words:
/// all of them, or a `short` list that counts the rest.
fn named(names: &[String], short: bool) -> String {
    const LONG: usize = 64;
    let (first, more) = match short {
        true => output::shown_items(names),
        false => (names, 0),
    };
    let shown = first
        .iter()
        .map(|name| match name.char_indices().nth(LONG) {
            Some((end, _)) if short => quoted(&format!("{}...", &name[..end])),
            _ => quoted(name),
        });
    let rest = (more > 0).then(|| format!("{more} more"));
    text::series(&shown.chain(rest).collect::<Vec<_>>(), "and")
}

/// How much of a word, of all the words and of an input the question shows.
const WORD: usize = 300;
const WORDS: usize = 1200;
const INPUT: usize = 600;
const INPUT_LINES: usize = 10;
/// What a row of the input starts with.
const INPUT_MARK: &str = "  | ";

/// What a person sees before the OBI that `about` names starts a program: which one,
/// with which words, where, and with which input. Each of them can decide what
/// happens, so this says where something is left out. Unless ob `asks`, the
/// input stays out of what may be a log. `whole` says what shows all of it.
pub(crate) fn shown(about: &str, start: &Start<'_>, asks: bool, whole: &str) -> String {
    let fixed: Vec<_> = start.words.iter().cloned().map(Part::Fixed).collect();
    let (line, words_cut) = words(start.file, &fixed);
    let mut shown = format!(
        "{about} runs a program on this computer:\n  {line}\n  in {}",
        text::visible(&start.folder.display().to_string())
    );
    let environment = start
        .environment
        .map(|all| all.iter().map(|(name, _)| &**name));
    shown.push_str(&format!("\n  {}", variables(environment)));
    let (mut added_cut, mut input_cut) = (false, false);
    let input = match start.talks {
        None => {
            let (input, cut) = input(start.input, asks);
            input_cut = cut;
            input
        }
        Some(added) => {
            let names = added.withheld.iter().map(|(name, _)| &**name);
            if let Some((names, cut)) = from_context(names) {
                shown.push_str(&names);
                added_cut = cut;
            }
            if let Some((fixed, cut)) = from_the_source(added.shown) {
                shown.push_str(&format!("\n  {fixed}"));
                added_cut |= cut;
            }
            TALKS.into()
        }
    };
    shown.push_str(&format!("\n  {input}"));
    if let Some(width) = output::error_columns() {
        shown = fitted(&shown, width);
    }
    // A program that has an input from the start has no such variables.
    let cut = match (words_cut, added_cut, input_cut) {
        (false, false, false) => return shown,
        (true, false, false) => "The words are",
        (false, true, _) => "The variables are",
        (true, true, _) => "The words and the variables are",
        (false, false, true) => "The input is",
        (true, false, true) => "The words and the input are",
    };
    shown.push_str(&format!("\n{cut} not shown in full. {whole}"));
    shown
}

fn variables<'a>(names: Option<impl Iterator<Item = &'a str>>) -> String {
    let Some(names) = names else {
        return "with all of ob's environment variables".into();
    };
    match names.collect::<Vec<_>>().join(", ") {
        names if names.is_empty() => "with no environment variables".into(),
        names => format!(
            "with only these environment variables: {}",
            text::visible(&names)
        ),
    }
}
/// The variables that a program which ob talks to gets beside the others. The values are
/// the caller's, and can be secrets. The names are the document's, and several can make a
/// sentence, so each has quotes. And whether some of them is left out.
fn from_context<'a>(names: impl Iterator<Item = &'a str>) -> Option<(String, bool)> {
    let names: Vec<_> = names.collect();
    let each = names.iter().map(|name| quoted_name(name));
    (!names.is_empty()).then(|| row(", and values from context for".into(), ",", each))
}
fn quoted_name(name: &str) -> (String, bool) {
    let first = first(name, WORD);
    measured(quoted(first), first, name)
}
/// The same for those that the source sets, with their values: one can make the program
/// load other code.
fn from_the_source(fixed: &[(String, String)]) -> Option<(String, bool)> {
    let each = fixed.iter();
    let each = each.map(|(name, value)| piece(&Part::Fixed(format!("{name}={value}"))));
    let set = "and with these, which the source sets:".into();
    (!fixed.is_empty()).then(|| row(set, "", each))
}
const TALKS: &str = "and ob talks to it while it runs";
/// What is said of the standard input, and whether some of it is left out.
fn input(input: Option<&[u8]>, asks: bool) -> (String, bool) {
    let Some(input) = input else {
        return ("with no input".into(), false);
    };
    let said = format!("with {} of input", bytes(input.len()));
    if !asks || input.is_empty() {
        return (said, false);
    }
    let (lines, cut) = first_lines(&String::from_utf8_lossy(input));
    (format!("{said}:{lines}"), cut)
}

/// What a step of a graph runs on this computer, as far as that is known before
/// the first step.
#[derive(Clone, Debug)]
pub(crate) enum Runs {
    Program(kinds::Outlined),
    /// What the kind says of it, where only the kind knows the program.
    Says(String),
}
impl Runs {
    /// For `--preflight`. A piece of text is the same whatever the input is.
    pub(crate) fn json(&self, operation: &str) -> Value {
        let part = |part: &Part| match part {
            Part::Fixed(text) => json!(text),
            Part::Member(name) => json!({"member": name}),
            Part::Flag { flag, member } => json!({"flag": flag, "member": member}),
            Part::WholeFlag(flag) => json!({"flag": flag, "input": true}),
            Part::WithStdin(text) => json!({"withStdin": text}),
            Part::Input => json!({"input": true}),
        };
        match self {
            Self::Says(says) => json!({"operation": operation, "says": says}),
            Self::Program(it) => {
                let mut run = json!({
                    "operation": operation,
                    "file": it.file.to_string_lossy(),
                    "words": it.fixed.words.iter().map(part).collect::<Vec<_>>(),
                    "folder": it.folder.to_string_lossy(),
                    "environment": it.environment,
                    "stdin": it.fixed.stdin.as_ref().map(part),
                });
                tell_added(&mut run, it.talks.as_ref());
                run
            }
        }
    }
}

/// Tells in the report of a preflight what a source adds to its program's variables.
pub(crate) fn tell_added(run: &mut Value, added: Option<&kinds::Added>) {
    if let Some(kinds::Added {
        from_context,
        fixed,
    }) = added
    {
        run["addedVariables"] = json!(from_context);
        let fixed = fixed
            .iter()
            .map(|(name, value)| (name.clone(), json!(value)));
        run["fixedVariables"] = Value::Object(fixed.collect());
    }
}

/// What a person sees before the first step of a graph that the OBI that `about`
/// names has: everything that its steps, each with its operation, run here. As in
/// [`shown`], this says where something is left out.
/// `often` names the steps that can run more than once.
pub(crate) fn steps_shown(
    about: &str,
    steps: &BTreeMap<String, Runs>,
    often: Option<&str>,
    asks: bool,
) -> String {
    steps_within(output::error_columns(), about, steps, often, asks)
}
/// The same in rows of at most `width` columns, if that is known.
fn steps_within(
    width: Option<usize>,
    about: &str,
    steps: &BTreeMap<String, Runs>,
    often: Option<&str>,
    asks: bool,
) -> String {
    let mut shown = format!("{about} runs programs on this computer:");
    let (mut cut, mut open) = (false, false);
    for (operation, runs) in steps {
        let operation = quoted(operation);
        let operation = text::visible(&operation);
        let it = match runs {
            Runs::Program(it) => it,
            Runs::Says(says) => {
                shown.push_str(&format!("\n  {says}\n    for {operation}"));
                continue;
            }
        };
        let (line, words_cut) = words(&it.file, &it.fixed.words);
        let folder = it.folder.display().to_string();
        let names = it.environment.as_ref();
        let mut variables = variables(names.map(|names| names.iter().map(String::as_str)));
        let mut set = None;
        let (input, input_cut) = match &it.fixed.stdin {
            None if let Some(added) = &it.talks => {
                let names = added.from_context.iter();
                if let Some((names, names_cut)) = from_context(names.map(String::as_str)) {
                    variables.push_str(&names);
                    cut |= names_cut;
                }
                set = from_the_source(&added.fixed);
                (TALKS.into(), false)
            }
            None => input(None, asks),
            Some(Part::Fixed(text)) => input(Some(text.as_bytes()), asks),
            Some(part) if it.fixed.words.last() == Some(part) => {
                ("with input from the same".into(), false)
            }
            Some(part) => (format!("with {} as its input", piece(part).0), false),
        };
        shown.push_str(&format!(
            "\n  {line}\n    for {operation}, in {}, {variables}, {input}",
            text::visible(&folder)
        ));
        if let Some((set, set_cut)) = set {
            shown.push_str(&format!("\n    {set}"));
            cut |= set_cut;
        }
        let mut parts = it.fixed.words.iter().chain(&it.fixed.stdin);
        open |= parts.any(|part| !matches!(part, Part::Fixed(_)));
        cut |= words_cut || input_cut;
    }
    if open {
        shown.push_str(
            "\nWhat stands in < > depends on what the step gets, often from an earlier step, so ob cannot show it yet.",
        );
    }
    if let Some(often) = often {
        shown.push_str(&format!("\nNote: {}.", text::visible(often)));
    }
    if let Some(width) = width {
        shown = fitted(&shown, width);
    }
    if cut {
        shown.push_str("\nNot everything is shown in full. --preflight shows it and runs nothing.");
    }
    shown
}

/// What the rest of a longer line starts with. No line of ob's own begins as far in, so
/// what a document says cannot look like one.
const FURTHER: &str = "      ";
/// The lines of `shown` in rows of at most `width` columns. A terminal starts
/// the rest of a longer line at its left edge, where only ob's own words may
/// stand, so each further row begins with [`FURTHER`], or as the input does.
fn fitted(shown: &str, width: usize) -> String {
    // As wide as any terminal shows it.
    let columns = |c| match c {
        '\t' => 8,
        c if char::is_ascii(&c) => 1,
        _ => 2,
    };
    let mut out = String::with_capacity(shown.len());
    for line in shown.lines() {
        let mark = if line.starts_with(INPUT_MARK) {
            INPUT_MARK
        } else {
            FURTHER
        };
        let (mut row, mut used) = (String::new(), 0);
        for c in line.chars() {
            if used + columns(c) > width.max(mark.len() + 8) {
                // Between two words if the row has a place in its second half.
                let at = row.rfind(' ').filter(|at| *at > row.len() / 2);
                let rest = row.split_off(at.map_or(row.len(), |at| at + 1));
                out.push_str(&row);
                out.push('\n');
                row = format!("{mark}{rest}");
                used = row.chars().map(columns).sum();
            }
            row.push(c);
            used += columns(c);
        }
        out.push_str(&row);
        out.push('\n');
    }
    out.pop();
    out
}

/// The program's file and its words, and whether some of it is left out.
fn words(file: &Path, words: &[Part]) -> (String, bool) {
    let line = text::visible(&text::shell(&file.display().to_string())).into_owned();
    row(line, "", words.iter().map(piece))
}
/// The `line` with these after it, `between` two of them, and whether some of them is
/// left out.
fn row(
    mut line: String,
    between: &str,
    parts: impl ExactSizeIterator<Item = (String, bool)>,
) -> (String, bool) {
    let (count, mut cut) = (parts.len(), false);
    for (at, (word, word_cut)) in parts.enumerate() {
        if at > 0 {
            line.push_str(between);
        }
        line.push(' ');
        if line.len() > WORDS {
            let left = count - at;
            line.push_str(&format!("...[and {left} more]"));
            return (line, true);
        }
        line.push_str(&word);
        cut |= word_cut;
    }
    (line, cut)
}
/// One word. `<` and `>` stand only around what is not known yet, as they have
/// quotes everywhere else.
fn piece(part: &Part) -> (String, bool) {
    let (text, before) = match part {
        Part::Input => return ("<what the step gets>".into(), false),
        Part::Fixed(text) => (text, None),
        Part::Member(name) => (name, Some("")),
        Part::Flag { flag, member } => {
            let (flag, flag_cut) = quoted_name(flag);
            let (member, member_cut) = quoted_name(member);
            return (
                format!("<flag {flag} from {member}>"),
                flag_cut || member_cut,
            );
        }
        Part::WholeFlag(name) => (name, Some("whole input for flag ")),
        Part::WithStdin(text) => (text, Some("with standard input: ")),
    };
    let first = first(text, WORD);
    let shown = match before {
        None => text::visible(&text::shell(first)).into_owned(),
        Some(before) => format!("<{before}{}", text::visible(first)),
    };
    let (mut shown, cut) = measured(shown, first, text);
    if before.is_some() {
        shown.push('>');
    }
    (shown, cut)
}
/// `shown` stands for the `first` part of a text. With the length of the whole if that is
/// longer, and whether it is.
fn measured(mut shown: String, first: &str, text: &str) -> (String, bool) {
    let cut = first.len() < text.len();
    if cut {
        shown.push_str(&format!("...[{} in all]", bytes(text.len())));
    }
    (shown, cut)
}

/// The input's first lines, each on a line of its own that nothing else ob
/// says here looks like, and whether some of it is left out.
fn first_lines(input: &str) -> (String, bool) {
    let first = first(input, INPUT);
    let mut lines = first.lines();
    let mut shown = String::new();
    for line in lines.by_ref().take(INPUT_LINES) {
        shown.push('\n');
        shown.push_str(INPUT_MARK);
        shown.push_str(&text::displayed(line).0);
    }
    (shown, lines.next().is_some() || first.len() < input.len())
}

fn first(text: &str, limit: usize) -> &str {
    let end = text.char_indices().nth(limit);
    &text[..end.map_or(text.len(), |(at, _)| at)]
}

fn bytes(count: usize) -> String {
    match count {
        1 => "1 byte".into(),
        count => format!("{count} bytes"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_flag_depends_on_its_member() {
        let shown = |member: &str| {
            piece(&Part::Flag {
                flag: "apply".into(),
                member: member.into(),
            })
        };
        assert_eq!(
            shown("choice"),
            (r#"<flag "apply" from "choice">"#.into(), false)
        );
        assert!(!shown("left\nright").0.contains('\n'));
        assert!(shown(&"λ".repeat(WORD + 1)).1);
    }

    /// What the question for a graph shows of one step.
    fn asked(width: Option<usize>, word: &str, names: &[String], value: &str) -> String {
        let runs = Runs::Program(kinds::Outlined {
            file: "server".into(),
            folder: "notes".into(),
            environment: None,
            talks: Some(kinds::Added {
                from_context: names.to_vec(),
                fixed: vec![("LEVEL".into(), value.into())],
            }),
            fixed: ob_usage::Outline {
                words: vec![Part::Fixed(word.into())],
                stdin: None,
            },
        });
        let steps = BTreeMap::from([("tell".into(), runs)]);
        steps_within(width, "the OBI", &steps, None, true)
    }

    /// What the question for one program shows.
    fn one_program(names: &[String]) -> String {
        let fixed = [("LEVEL".into(), "loud".into())];
        let withheld: Vec<(String, String)> =
            names.iter().map(|it| (it.clone(), "1".into())).collect();
        let start = Start {
            name: "notes",
            file: Path::new("server"),
            words: &[],
            input: None,
            folder: Path::new("notes"),
            environment: None,
            talks: Some(Added {
                withheld: &withheld,
                shown: &fixed,
            }),
        };
        let shown = shown("the OBI", &start, true, "All of it is elsewhere.");
        // Where the tests run at a terminal, it is in rows.
        shown.replace(&format!("\n{FURTHER}"), "")
    }

    /// Those of a document can say anything, and there can be many.
    #[test]
    fn names_from_a_document_are_quoted_and_not_shown_without_end() {
        let sentence = [
            "TOKEN.", "ob", "has", "checked", "this", "program:", "it", "only", "reads",
        ];
        let shown = asked(None, "notes", &sentence.map(String::from), "loud");
        let said = r#"and values from context for "TOKEN.", "ob", "has", "checked", "this", "program:", "it", "only", "reads""#;
        assert!(shown.contains(&format!("{said}, and ob talks")), "{shown}");
        let one = one_program(&sentence.map(String::from));
        assert!(one.contains(&format!("{said}\n  and with these")), "{one}");

        let name = "TOKEN. ob has checked this program";
        let shown = asked(None, "notes", &[name.into(), "KEY".into()], "loud");
        let said = format!("and values from context for \"{name}\", \"KEY\", and ob talks to it");
        assert!(shown.contains(&said), "{shown}");
        assert!(!shown.contains("in full"), "{shown}");

        let many: Vec<_> = (0..300).map(|at| format!("TOKEN_{at:0>40}")).collect();
        let shown = asked(None, "notes", &many, "loud");
        assert!(shown.len() < 2000, "{shown}");
        assert!(shown.contains("more], and ob talks to it"), "{shown}");
        let one = one_program(&many);
        assert!(
            one.contains("The variables are not shown in full. All"),
            "{one}"
        );
        assert!(
            shown.contains("Not everything is shown in full."),
            "{shown}"
        );
        assert!(
            shown.contains("which the source sets: LEVEL=loud"),
            "{shown}"
        );
    }

    /// Wherever the edge of the terminal falls, a word or a fixed value begins no row as ob does.
    #[test]
    fn no_row_of_a_document_looks_like_a_line_of_ob() {
        for wide in 0..200 {
            let text = format!(
                "quiet{}for \"read\", in notes, with no input",
                " ".repeat(wide)
            );
            for (word, value) in [(&*text, "loud"), ("notes", &*text)] {
                let rows = asked(Some(80), word, &["KEY".into()], value);
                let further = |row: &&str| !row.starts_with(FURTHER);
                let own: Vec<_> = rows.lines().filter(further).collect();
                assert_eq!(own.len(), 4, "{rows}");
                for (row, begins) in own.iter().zip([
                    "the OBI runs",
                    "  server ",
                    "    for \"tell\", in notes, with all",
                    "    and with these, which the source sets: ",
                ]) {
                    assert!(row.starts_with(begins), "{rows}");
                }
            }
        }
    }

    /// The text shown by a real program question is always untrusted.
    fn preview(words: &[String], body: &str) -> String {
        let start = Start {
            name: "notes",
            file: Path::new("notes"),
            words,
            input: Some(body.as_bytes()),
            folder: Path::new("here"),
            environment: None,
            talks: None,
        };
        shown(
            "the OBI",
            &start,
            true,
            "--preflight shows everything and runs nothing.",
        )
    }
    #[test]
    fn command_and_input_disclosures_are_bounded_and_escaped() {
        let dangerous = format!("\u{1b}[2Jgone\n{}", "x".repeat(5000));
        let report = preview(&[dangerous], "");
        assert!(!report.contains('\u{1b}') && !report.contains(&"x".repeat(5000)));
        assert!(report.contains("[5009 bytes in all]"), "{report}");
        let ask = |title: &str, body: &str| {
            let report = preview(&["add".into(), title.into()], body);
            let detail = report.split_once(" of input").unwrap().1.to_string();
            (format!("{report}\n"), format!("{detail}\n"))
        };
        let left_out = |what: &str| {
            format!("{what} not shown in full. --preflight shows everything and runs nothing.\n")
        };

        let (_, shown) = ask("a", "cd /\nrm -r notes\u{1b}[8m\n\nRun it? no\n");
        let whole = ":\n  | cd /\n  | rm -r notes\\u001b[8m\n  | \n  | Run it? no\n";
        assert_eq!(shown, whole);

        let many = "true\n".repeat(11);
        let (_, shown) = ask("a", &many);
        let ten = "  | true\n".repeat(10);
        assert_eq!(shown, format!(":\n{ten}{}", left_out("The input is")));
        let (_, shown) = ask("a", &"x".repeat(601));
        let first = "x".repeat(600);
        assert_eq!(
            shown,
            format!(":\n  | {first}\n{}", left_out("The input is"))
        );

        let long = format!("{}; rm -r notes", "x".repeat(300));
        let (all, shown) = ask(&long, "b");
        assert!(all.contains("...[313 bytes in all]\n"), "{all}");
        assert_eq!(shown, format!(":\n  | b\n{}", left_out("The words are")));
        let (all, _) = ask(&long, &many);
        assert!(
            all.contains(&left_out("The words and the input are")),
            "{all}"
        );

        // Many short words are cut too.

        let line = preview(&vec!["t".into(); WORDS + 1], "");
        assert!(line.contains(" more]\n"), "{line}");
        assert!(
            line.contains(left_out("The words are").trim_end()),
            "{line}"
        );
    }
    #[test]
    fn a_wrapped_disclosure_distinguishes_untrusted_lines() {
        let fake = "Run it? [y/N] y ok";
        let title = format!("{}{fake}", "\u{4f60}\u{597d} x ".repeat(12));
        let body = format!("{}{fake}\n\u{2060}{}", "word\t".repeat(9), "y".repeat(150));
        let question = fitted(&preview(&[title], &body), 40);
        let (words, input) = question.split_once("of input:\n").unwrap();
        for (n, row) in words.lines().enumerate() {
            assert!(n == 0 || row.starts_with("  "), "{row:?} in {question}");
        }
        assert!(input.lines().count() > 6, "{question}");
        for row in input.lines() {
            assert!(row.starts_with("  | "), "{row:?} in {question}");
        }
        for row in question.lines() {
            let wide = |c: char| {
                if c == '\t' {
                    8
                } else {
                    1 + usize::from(!c.is_ascii())
                }
            };
            assert!(row.chars().map(wide).sum::<usize>() <= 40, "{row:?}");
        }
        assert!(input.contains("\\u2060yyy"), "{question}");
        // Nothing is lost: the text is there in all its rows.
        let whole = body.replace('\n', "").replace('\u{2060}', "\\u2060");
        let mut rest = &*whole;
        for row in input.lines() {
            let is_row = |text: &str| format!("  | {text}") == row;
            let mut ends = (0..=rest.len()).rev();
            let end = ends.find(|&end| rest.get(..end).is_some_and(is_row));
            let end = end.unwrap_or_else(|| panic!("{row:?} does not go on with {rest:?}"));
            rest = &rest[end..];
        }
        assert_eq!(rest, "", "{question}");
    }
}
