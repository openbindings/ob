//! Shared text output for the CLI. Callers choose stdout or stderr and
//! supply the content specific to the command.
use std::{
    fmt,
    io::{self, Write},
};

pub(crate) fn summary(out: &mut impl Write, message: impl fmt::Display) -> io::Result<()> {
    writeln!(out, "{message}")
}

/// A verb of a change summary, its base form and its past tense.
pub(crate) type Verb = (&'static str, &'static str);
pub(crate) const ADD: Verb = ("add", "added");
pub(crate) const APPLY: Verb = ("apply", "applied");
pub(crate) const DROP: Verb = ("drop", "dropped");
pub(crate) const EMBED: Verb = ("embed", "embedded");
pub(crate) const FORMAT: Verb = ("format", "formatted");
pub(crate) const PRUNE: Verb = ("prune", "pruned");
pub(crate) const REPLACE: Verb = ("replace", "replaced");
pub(crate) const SKIP: Verb = ("skip", "skipped");

/// Whether a change summary says what a change did or, for `--dry-run`,
/// what it would do: one summary, its verbs in the past tense or in the
/// conditional (R5, STYLE S7 and S10).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tense {
    Done,
    Would,
}
impl Tense {
    pub(crate) fn of(dry: bool) -> Self {
        if dry { Self::Would } else { Self::Done }
    }
    /// `added`, or `would add`.
    pub(crate) fn verb(self, (base, past): Verb) -> String {
        match self {
            Self::Done => past.to_owned(),
            Self::Would => format!("would {base}"),
        }
    }
}

pub(crate) fn diagnostic(
    out: &mut impl Write,
    label: &str,
    message: impl fmt::Display,
) -> io::Result<()> {
    writeln!(out, "{label}: {message}")
}

/// The text of an `error:` line (R7, STYLE S4): ob's sentence, then the
/// failure's code in a final parenthesis when it has one, an interface's,
/// a kind's or one of ob's, as the JSON carries it. A usage error has none
/// (an empty code) and stays bare. Every error line is made here.
pub(crate) fn error_line(message: &str, code: &str) -> String {
    if code.is_empty() {
        message.to_owned()
    } else {
        format!("{message} ({})", crate::text::visible(code))
    }
}

/// Only padding is bounded. A long key or value still appears in full.
pub(crate) fn measure(widths: &mut Vec<usize>, cells: &[String]) {
    if widths.len() < cells.len() {
        widths.resize(cells.len(), 0);
    }
    for (width, cell) in widths.iter_mut().zip(cells) {
        *width = (*width).max(cell.chars().take(80).count());
    }
}

pub(crate) fn widths<'a>(rows: impl IntoIterator<Item = &'a [String]>) -> Vec<usize> {
    let mut result = Vec::new();
    for row in rows {
        measure(&mut result, row);
    }
    result
}

pub(crate) fn row(cells: &[String], widths: &[usize]) -> String {
    row_with_gaps(cells, widths, &[])
}

pub(crate) fn row_with_gaps(cells: &[String], widths: &[usize], gaps: &[usize]) -> String {
    let mut line = String::new();
    for (i, cell) in cells.iter().enumerate() {
        line.push_str(cell);
        if i + 1 < cells.len() {
            let padding =
                widths[i].saturating_sub(cell.chars().count()) + gaps.get(i).copied().unwrap_or(3);
            line.extend(std::iter::repeat_n(' ', padding));
        }
    }
    line
}
