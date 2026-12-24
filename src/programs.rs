//! How ob runs the local tools that a call names: as programs on this computer,
//! or inside itself where the tool is this ob by the host's own word.
use crate::{
    json::quoted,
    kinds,
    output::{self, Tense, Warning},
    run, service, text,
};
use ob_tool::{Deliver, Entered, Limits, Memory, NotStarted, Outcome, Process, Run, Start, Stream};
use openbindings::{JsonRef, JsonValue};
use std::{cell::Cell, collections::BTreeMap, env, io, ops::ControlFlow, path::PathBuf};

pub(crate) struct Local;

/// This ob as the tool of a source, and how a run reaches it.
#[derive(Clone, Debug)]
pub(crate) struct Itself {
    /// The program file of this ob, which a process is started from and which a
    /// person is shown either way.
    pub file: PathBuf,
    pub in_memory: bool,
}

/// What the host registered as this ob: the tool of `source`, in the document
/// at `document`. Only the host's own record may say so. The tool's name, a file
/// and what the document holds say nothing about it.
///
/// `document` is an address, or an absolute path in which no link was followed.
/// `source` is what ob read there for this call. A record must match both, the
/// source by its key, its kind and its data: a document can change where it is.
#[cfg(not(all(unix, test)))]
pub(crate) fn registered(document: &str, source: &openbindings::Source) -> Option<Itself> {
    if !crate::install::applications::is_run_by_ob(document, source) {
        return None;
    }
    Some(Itself {
        file: env::current_exe().ok()?,
        in_memory: false,
    })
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

/// The runs that [`crate::enter`] takes in memory: the check of the document in
/// the run's own input. A run in memory ends only by itself, so it must have
/// nothing to wait for, and this command opens nothing else. ob validate can
/// name a pipe, an address or this ob's own input, so it always is a process.
fn enterable(run: &Run) -> bool {
    let words: Vec<_> = run.words.iter().map(String::as_str).collect();
    words == ["runtime", "validate-document"]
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

impl Stream for Local {
    async fn stream(
        &self,
        run: Run,
        limits: &Limits,
        take: impl AsyncFnMut(&[u8]) -> ControlFlow<()>,
    ) -> Result<Outcome, NotStarted> {
        // Only a process can be read while it runs, also where the tool is this ob.
        let (run, _) = settle(run);
        service::runs_inside(false);
        let starting = Cell::new(None);
        let delivery = delivery(async |start: &Start<'_>| {
            service::allow_program(start).await?;
            starting.set(Some(kinds::program_starting()));
            Ok(())
        });
        let ended = delivery.stream(run, limits, take).await;
        if let (Err(_), Some(take_back)) = (&ended, starting.take()) {
            take_back();
        }
        ended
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
    let (line, words_cut) = words(start);
    let folder = start.folder.display().to_string();
    let mut shown = format!(
        "{about} runs a program on this computer:\n  {line}\n  in {}",
        text::visible(&folder)
    );
    shown.push_str(&match start.environment {
        None => "\n  with all of ob's environment variables".to_owned(),
        Some([]) => "\n  with no environment variables".to_owned(),
        Some(environment) => {
            let names: Vec<_> = environment.iter().map(|(name, _)| &**name).collect();
            format!(
                "\n  with only these environment variables: {}",
                text::visible(&names.join(", "))
            )
        }
    });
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
