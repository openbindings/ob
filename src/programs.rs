//! How ob runs the local tools that a call names: as programs on this computer,
//! or inside itself where the tool is this ob by the host's own word.
use crate::{kinds, run, service, text};
use ob_tool::{Deliver, Entered, Limits, Memory, NotStarted, Outcome, Process, Run, Start};
use std::{cell::Cell, env, io, path::PathBuf};

pub(crate) struct Local;

/// This ob as the tool of a source, and how a run reaches it.
#[derive(Clone, Debug)]
pub(crate) struct Itself {
    /// The program file of this ob, which a process is started from and which a
    /// person is shown either way.
    pub file: PathBuf,
    pub in_memory: bool,
}

/// What the host registered as this ob: the tool of source `source` of the
/// document `obi`, by the name that the person or the host gave it. Only the
/// host's own record may say so. The tool's name, a file and what the document
/// holds say nothing about it.
#[cfg(not(all(unix, test)))]
pub(crate) fn registered(_obi: &str, _source: &str) -> Option<Itself> {
    None
}
#[cfg(all(unix, test))]
pub(crate) use crate::loopback::registered;

/// Turns the tool into a program file if it is this ob, and says whether ob may
/// run it inside itself. A program file that the caller names is the tool.
fn settle(mut run: Run) -> (Run, bool) {
    match service::itself() {
        Some(itself) if run.tool.program.is_none() => {
            run.tool.program = Some(itself.file);
            (run, itself.in_memory)
        }
        _ => (run, false),
    }
}

/// The commands that [`crate::enter`] takes in memory.
fn enterable(run: &Run) -> bool {
    run.words.first().is_some_and(|word| word == "validate")
}

fn enter(entered: Entered) -> i32 {
    let args = std::iter::once("ob".to_owned()).chain(entered.words);
    let input = io::Cursor::new(entered.input.unwrap_or_default());
    let run = run::Run::given(entered.folder, input, entered.output, entered.messages);
    crate::enter(args.map(Into::into).collect(), run).into()
}

fn delivery<A>(allow: A) -> Process<A> {
    Process {
        path: env::var_os("PATH").unwrap_or_default(),
        allow,
    }
}

impl kinds::Programs for Local {
    fn place(&self, run: &Run) -> Result<(PathBuf, PathBuf), NotStarted> {
        delivery(()).place(&settle(run.clone()).0)
    }
}

impl Deliver for Local {
    async fn deliver(&self, run: Run, limits: &Limits) -> Result<Outcome, NotStarted> {
        let (run, in_memory) = settle(run);
        let starting = Cell::new(None);
        let delivery = delivery(async |start: &Start<'_>| {
            service::allow_program(start).await?;
            starting.set(Some(kinds::program_starting()));
            Ok(())
        });
        let memory = Memory {
            program: delivery,
            enter,
        };
        // Chosen here, before anything starts, and never again for this run.
        let in_memory = in_memory && enterable(&run) && memory.takes(&run);
        service::runs_inside(in_memory);
        let ended = if in_memory {
            memory.deliver(run, limits).await
        } else {
            memory.program.deliver(run, limits).await
        };
        if let (Err(_), Some(take_back)) = (&ended, starting.take()) {
            take_back();
        }
        ended
    }
}

/// How much of a word, of all the words and of an input the question shows.
const WORD: usize = 300;
const WORDS: usize = 1200;
const INPUT: usize = 600;
const INPUT_LINES: usize = 10;

/// What a person sees before an OBI from `url` starts a program: which one,
/// with which words, where, and with which input. Each of them can decide what
/// happens, so this says where something is left out. Unless ob `asks`, the
/// input stays out of what may be a log.
pub(crate) fn shown(url: &str, start: &Start<'_>, asks: bool) -> String {
    let (line, words_cut) = words(start);
    let folder = start.folder.display().to_string();
    let mut shown = format!(
        "{url} runs a program on this computer:\n  {line}\n  in {}",
        text::visible(&folder)
    );
    if let Some(environment) = start.environment {
        let names: Vec<_> = environment.iter().map(|(name, _)| &**name).collect();
        shown.push_str(&match names.is_empty() {
            true => "\n  with no environment variables".to_owned(),
            false => format!(
                "\n  with only these environment variables: {}",
                text::visible(&names.join(", "))
            ),
        });
    }
    let mut input_cut = false;
    match start.input {
        None => shown.push_str("\n  with no input"),
        Some(input) => {
            shown.push_str(&format!("\n  with {} of input", bytes(input.len())));
            if asks && !input.is_empty() {
                let lines;
                (lines, input_cut) = first_lines(&String::from_utf8_lossy(input));
                shown.push(':');
                shown.push_str(&lines);
            }
        }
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

/// The program's file and its words, and whether some of it is left out.
fn words(start: &Start<'_>) -> (String, bool) {
    let mut line = text::visible(&text::shell(&start.file.display().to_string())).into_owned();
    let mut cut = false;
    for (at, next) in start.words.iter().enumerate() {
        line.push(' ');
        if line.len() > WORDS {
            let left = start.words.len() - at;
            line.push_str(&format!("...[and {left} more]"));
            return (line, true);
        }
        let first = first(next, WORD);
        line.push_str(&text::visible(&text::shell(first)));
        if first.len() < next.len() {
            line.push_str(&format!("...[{} in all]", bytes(next.len())));
            cut = true;
        }
    }
    (line, cut)
}

/// The input's first lines, each on a line of its own that nothing else ob
/// says here looks like, and whether some of it is left out.
fn first_lines(input: &str) -> (String, bool) {
    let first = first(input, INPUT);
    let mut lines = first.lines();
    let mut shown = String::new();
    for line in lines.by_ref().take(INPUT_LINES) {
        shown.push_str("\n  | ");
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
