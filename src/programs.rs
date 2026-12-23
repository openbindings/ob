//! How ob runs the local tools that a call names: as programs on this computer.
use crate::{kinds, service, text};
use ob_tool::{Deliver, Limits, NotStarted, Outcome, Process, Run, Start};
use std::{cell::Cell, env, path::PathBuf};

pub(crate) struct Local;

fn delivery<A>(allow: A) -> Process<A> {
    Process {
        path: env::var_os("PATH").unwrap_or_default(),
        allow,
    }
}

impl kinds::Programs for Local {
    fn place(&self, run: &Run) -> Result<(PathBuf, PathBuf), NotStarted> {
        delivery(()).place(run)
    }
}

impl Deliver for Local {
    async fn deliver(&self, run: Run, limits: &Limits) -> Result<Outcome, NotStarted> {
        let starting = Cell::new(None);
        let delivery = delivery(async |start: &Start<'_>| {
            service::allow_program(start).await?;
            starting.set(Some(kinds::program_starting()));
            Ok(())
        });
        let ended = delivery.deliver(run, limits).await;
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
