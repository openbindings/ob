//! How ob runs the local tools that a call names: as programs on this computer,
//! or [inside itself](crate::inside) where the program is this ob.
use crate::{
    inside,
    json::quoted,
    kinds,
    output::{self, Tense, Warning},
    service, text,
};
use ob_tool::{Code, Deliver, Limits, Memory, NotStarted, Outcome, Process, Run, Start, Stream};
use ob_usage::Part;
use openbindings::{JsonRef, JsonValue};
use serde_json::{Value, json};
use std::{
    cell::Cell,
    collections::BTreeMap,
    env,
    ops::ControlFlow,
    path::{Path, PathBuf},
    rc::Rc,
};

pub(crate) struct Local;

/// The program file of a source whose tool is this ob: one that ob ships and
/// nobody has changed since. The tool of any other source is found as programs
/// are. `document` is how the call names the document that has it.
pub(crate) fn itself(document: &str, source: &openbindings::Source) -> Option<PathBuf> {
    let ships = crate::install::applications::is_run_by_ob(document, source);
    ships.then(inside::file).flatten()
}

/// Names the program file of a tool that is this ob. A file that the caller
/// names is the tool.
fn settle(mut run: Run) -> Run {
    if run.tool.program.is_none() {
        run.tool.program = service::itself();
    }
    run
}

fn process<A>(allow: A) -> Process<A> {
    Process {
        path: env::var_os("PATH").unwrap_or_default(),
        allow,
        // The thread that stops a program is the one of the run that started it.
        outlived: || crate::run::Run::here().gives_up(),
    }
}

/// What takes back that a program was about to start.
type Starting = Rc<Cell<Option<Box<dyn FnOnce()>>>>;

/// Delivers one run: finds its program, asks about it, and only then decides
/// whether ob is that program, once and for good.
fn delivery(
    starting: &Starting,
) -> Memory<impl AsyncFn(&Start<'_>) -> Result<(), String>, impl Fn(&Start<'_>) -> Option<Code>> {
    let starting = starting.clone();
    let allow = async move |start: &Start<'_>| {
        service::allow_program(start).await?;
        starting.set(Some(Box::new(kinds::program_starting())));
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

fn ended(ended: Result<Outcome, NotStarted>, starting: &Starting) -> Result<Outcome, NotStarted> {
    if let (Err(_), Some(take_back)) = (&ended, starting.take()) {
        take_back();
    }
    ended
}

impl kinds::Programs for Local {
    fn place(&self, run: &Run) -> Result<(PathBuf, PathBuf), NotStarted> {
        process(()).place(&settle(run.clone()))
    }
    fn delivery(&self, run: &Run, file: &Path, folder: &Path) -> Result<(), String> {
        inside::code(&Start::of(run, file, folder)).map(drop)
    }
}

impl Deliver for Local {
    async fn deliver(&self, run: Run, limits: &Limits) -> Result<Outcome, NotStarted> {
        let starting = Starting::default();
        let run = delivery(&starting).deliver(settle(run), limits).await;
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
        let run = delivery(&starting).stream(settle(run), limits, take).await;
        ended(run, &starting)
    }
}

/// A binding that runs a program on this computer.
struct Running {
    source: String,
    /// The operation, the binding's data and the source's data.
    parts: [Option<JsonValue>; 3],
}
impl Running {
    /// The binding `key` of a document, if it is one.
    fn of(document: JsonRef<'_>, key: &str) -> Option<Self> {
        let binding = document.get("bindings")?.get(key)?;
        let name = binding.get("source")?.as_str()?;
        let source = document.get("sources")?.get(&name)?;
        let parts = [
            binding.get("operation"),
            binding.get("data"),
            source.get("data"),
        ];
        (source.get("kind")?.as_str()? == ob_usage::KIND).then(|| Self {
            source: name.into_owned(),
            parts: parts.map(|part| part.map(JsonRef::to_owned)),
        })
    }
    fn same(&self, other: &Self) -> bool {
        (self.parts.iter().zip(&other.parts)).all(|pair| match pair {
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
    let new: Vec<_> = (crate::names::keys(after, "bindings").into_iter())
        .filter_map(|key| Some((key, Running::of(after, key)?)))
        .filter(|(key, new)| !Running::of(before, key).is_some_and(|old| old.same(new)))
        .map(|(_, new)| new)
        .collect();
    let count = new.len();
    if count == 0 {
        return None;
    }
    let sources: BTreeMap<_, _> = new.iter().map(|new| (&new.source, &new.parts[2])).collect();
    let mut allowance = ob_usage::Allowance::default();
    let (mut programs, mut unread) = (Vec::new(), Vec::new());
    for (name, data) in sources {
        let file = ob_usage::document(data.as_ref().map(JsonValue::view)).ok();
        match file.and_then(|file| allowance.read(file.as_bytes())) {
            Some(Ok(cli)) => programs.push(cli.bin.clone()),
            // It can still name a program, for a call that reads it alone or
            // for another ob, and nobody is asked then either.
            _ => unread.push(name.clone()),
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
    let (bindings, run) = match count {
        1 => ("binding", "that runs a program"),
        _ => ("bindings", "that run programs"),
    };
    let list = match programs.as_slice() {
        [] => String::new(),
        programs => format!(": {}", named(programs, true)),
    };
    let mut warning = Warning::new(format!(
        "{document} {has} {count} {bindings} of {about} {run} on this computer{list}"
    ));
    let (of, they) = match unread.len() {
        1 => ("file of source", "it"),
        _ => ("files of sources", "they"),
    };
    let not_read = |short| {
        format!(
            "ob could not read the Usage {of} {}; {they} can also run programs without another question",
            named(&unread, short)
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
    if !unread.is_empty() {
        cut |= not_read(true) != not_read(false);
        shown.push(not_read(true));
        warning.detail(not_read(false));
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
/// input stays out of what may be a log.
pub(crate) fn shown(about: &str, start: &Start<'_>, asks: bool) -> String {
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
    let (input, input_cut) = input(start.input, asks);
    shown.push_str(&format!("\n  {input}"));
    if let Some(width) = output::error_columns() {
        shown = fitted(&shown, width);
    }
    let cut = match (words_cut, input_cut) {
        (false, false) => return shown,
        (true, false) => "The words are",
        (false, true) => "The input is",
        (true, true) => "The words and the input are",
    };
    shown.push_str(&format!(
        "\n{cut} not shown in full. --preflight shows everything and runs nothing."
    ));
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
            Part::Expression(text) => json!({"expression": text}),
            Part::Input => json!({"input": true}),
        };
        match self {
            Self::Says(says) => json!({"operation": operation, "says": says}),
            Self::Program(it) => json!({
                "operation": operation,
                "file": it.file.to_string_lossy(),
                "words": it.fixed.words.iter().map(part).collect::<Vec<_>>(),
                "folder": it.folder.to_string_lossy(),
                "environment": it.environment,
                "stdin": it.fixed.stdin.as_ref().map(part),
            }),
        }
    }
}

/// What a person sees before the first step of a graph that the OBI that `about`
/// names has: everything that its steps, each with its operation, run here. As in
/// [`shown`], this says where something is left out.
pub(crate) fn steps_shown(about: &str, steps: &BTreeMap<String, Runs>, asks: bool) -> String {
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
        let variables = variables(names.map(|names| names.iter().map(String::as_str)));
        let (input, input_cut) = match &it.fixed.stdin {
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
        let mut parts = it.fixed.words.iter().chain(&it.fixed.stdin);
        open |= parts.any(|part| !matches!(part, Part::Fixed(_)));
        cut |= words_cut || input_cut;
    }
    if open {
        shown.push_str(
            "\nWhat stands in < > depends on what the step gets, often from an earlier step, so ob cannot show it yet.",
        );
    }
    if let Some(width) = output::error_columns() {
        shown = fitted(&shown, width);
    }
    if cut {
        shown.push_str("\nNot everything is shown in full. --preflight shows it and runs nothing.");
    }
    shown
}

/// The lines of `shown` in rows of at most `width` columns. A terminal starts
/// the rest of a longer line at its left edge, where only ob's own words may
/// stand, so each further row begins as the text of a document or input does.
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
            "    "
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
    let mut line = text::visible(&text::shell(&file.display().to_string())).into_owned();
    let mut cut = false;
    for (at, next) in words.iter().enumerate() {
        line.push(' ');
        if line.len() > WORDS {
            let left = words.len() - at;
            line.push_str(&format!("...[and {left} more]"));
            return (line, true);
        }
        let (word, word_cut) = piece(next);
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
        Part::Expression(text) => (text, Some("what this makes of what the step gets: ")),
    };
    let first = first(text, WORD);
    let mut shown = match before {
        None => text::visible(&text::shell(first)).into_owned(),
        Some(before) => format!("<{before}{}", text::visible(first)),
    };
    let cut = first.len() < text.len();
    if cut {
        shown.push_str(&format!("...[{} in all]", bytes(text.len())));
    }
    if before.is_some() {
        shown.push('>');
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
