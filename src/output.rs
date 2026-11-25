//! Shared text output for the CLI. Callers choose stdout or stderr and
//! supply the content specific to the command.
use crate::{json::Json, text};
use std::{
    cell::{Cell, RefCell},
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
pub(crate) const KEEP: Verb = ("keep", "kept");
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

/// An `error:` or `hint:` line. A `warning:` line is [`Warnings`]'s alone.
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

/// A warning (STYLE S5): its sentence, the detail lines that belong to it
/// and the hints that explain it, none with its prefix or indent.
#[derive(Clone, Debug)]
pub(crate) struct Warning {
    message: String,
    details: Vec<String>,
    hints: Vec<String>,
}
impl Warning {
    pub(crate) fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            details: Vec::new(),
            hints: Vec::new(),
        }
    }
    pub(crate) fn detail(&mut self, line: impl Into<String>) {
        self.details.push(line.into());
    }
    pub(crate) fn hints(mut self, hints: Vec<String>) -> Self {
        self.hints = hints;
        self
    }
    /// The `warning:` line, its details and its hints (STYLE S2).
    fn print(&self, err: &mut impl Write) -> io::Result<()> {
        writeln!(err, "warning: {}", self.message)?;
        for detail in &self.details {
            writeln!(err, "  {detail}")?;
        }
        for hint in &self.hints {
            diagnostic(err, "hint", hint)?;
        }
        Ok(())
    }
    /// Its entry in a report, which has no hints (section 5).
    fn json(&self) -> Json {
        Json::Object(vec![
            ("message", Json::string(&self.message)),
            (
                "details",
                Json::Array(self.details.iter().map(Json::string).collect()),
            ),
        ])
    }
}
impl From<String> for Warning {
    fn from(message: String) -> Self {
        Self::new(message)
    }
}

/// Write what a command prints as it is (a diff, a value, a frame or a report):
/// its bytes, unless standard output is a terminal, where the characters a
/// text view escapes are JSON escapes and the run's last warning says so (R6,
/// choice 77).
pub(crate) fn display(
    out: &mut impl Write,
    text: impl AsRef<[u8]>,
    warnings: &Warnings,
) -> io::Result<()> {
    if !warnings.terminal {
        return out.write_all(text.as_ref());
    }
    let (shown, escaped) = text::displayed(&String::from_utf8_lossy(text.as_ref()));
    warnings.escaped.set(warnings.escaped.get() + escaped);
    out.write_all(shown.as_bytes())
}

/// The warnings of one run, in the order it prints them, made where the run
/// starts and passed to whatever may warn. A warning has one way out: added
/// here, it is printed as its line and is an entry of the JSON report, which
/// [`crate::json`] writes only with these (section 5, choice 76). Added, it
/// waits for [`Warnings::print`], so a report written before the line holds
/// it already (STYLE S2).
#[derive(Default)]
pub(crate) struct Warnings {
    quiet: bool,
    /// Whether standard output is a terminal.
    terminal: bool,
    /// The characters [display] escaped, until their warning is added.
    escaped: Cell<usize>,
    added: RefCell<Vec<Warning>>,
    printed: Cell<usize>,
    reported: Cell<bool>,
}
impl Warnings {
    /// With `quiet` (`-q`), a run prints no warning and no report (STYLE
    /// S11), so it takes none. `terminal` says whether standard output is one.
    pub(crate) fn new(quiet: bool, terminal: bool) -> Self {
        Self {
            quiet,
            terminal,
            ..Self::default()
        }
    }
    /// Takes a warning, which [`Warnings::print`] prints.
    pub(crate) fn add(&self, warning: impl Into<Warning>) {
        debug_assert!(
            !self.reported.get(),
            "a warning added after the report is written is not in it"
        );
        if !self.quiet {
            self.added.borrow_mut().push(warning.into());
        }
    }
    /// Takes a warning a command prints as it goes, on standard error at
    /// once: a closed standard error leaves nothing to tell.
    pub(crate) fn warn(&self, warning: impl Into<Warning>) {
        self.add(warning);
        let _ = self.print_added(&mut io::stderr().lock());
    }
    /// Prints the warnings not printed yet, in order: the run has shown what
    /// it shows.
    pub(crate) fn print(&self, err: &mut impl Write) -> io::Result<()> {
        self.add_escaped();
        self.print_added(err)
    }
    fn add_escaped(&self) {
        let shown = match self.escaped.take() {
            0 => return,
            1 => "1 character is".to_owned(),
            n => format!("{n} characters are"),
        };
        self.add(format!(
            "{shown} shown escaped; redirect standard output for the exact bytes"
        ));
    }
    fn print_added(&self, err: &mut impl Write) -> io::Result<()> {
        for warning in &self.added.borrow()[self.printed.get()..] {
            self.printed.set(self.printed.get() + 1);
            warning.print(err)?;
        }
        Ok(())
    }
    /// The last member of the run's report (section 5), complete: nothing
    /// is added once it is taken.
    pub(crate) fn report(&self) -> Json {
        self.add_escaped();
        self.reported.set(true);
        Json::Array(self.added.borrow().iter().map(Warning::json).collect())
    }
}

/// The lines `warnings` print, for a test of what makes them.
#[cfg(test)]
pub(crate) fn lines(warnings: &[Warning]) -> Vec<String> {
    let mut text = Vec::new();
    for warning in warnings {
        warning.print(&mut text).unwrap();
    }
    let text = String::from_utf8(text).unwrap();
    text.lines().map(str::to_owned).collect()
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

#[cfg(test)]
mod tests {
    use super::*;

    fn report(warnings: &Warnings) -> String {
        let mut out = Vec::new();
        crate::json::report(&mut out, vec![], warnings).unwrap();
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn each_warning_is_printed_once_and_reported_in_that_order() {
        let warnings = Warnings::default();
        let mut err = Vec::new();
        warnings.add("a".to_owned());
        warnings.print(&mut err).unwrap();
        let mut b = Warning::new("b \"x\"").hints(vec!["h".into()]);
        b.detail("one");
        b.detail("  further in");
        warnings.add(b);
        assert_eq!(
            report(&warnings),
            r#"{
  "formatVersion": 1,
  "warnings": [
    {
      "message": "a",
      "details": []
    },
    {
      "message": "b \"x\"",
      "details": ["one", "  further in"]
    }
  ]
}
"#
        );
        for _ in 0..2 {
            warnings.print(&mut err).unwrap();
        }
        assert_eq!(
            String::from_utf8(err).unwrap(),
            "warning: a\nwarning: b \"x\"\n  one\n    further in\nhint: h\n"
        );
    }

    /// What the run shows is one warning, after the others, however often it
    /// shows something and whatever warning it prints meanwhile.
    #[test]
    fn what_a_terminal_shows_escaped_is_one_warning() {
        let shown = |warnings: &Warnings, text: &str| {
            let mut out = Vec::new();
            display(&mut out, text, warnings).unwrap();
            String::from_utf8(out).unwrap()
        };
        let printed = |warnings: &Warnings| {
            let mut err = Vec::new();
            warnings.print(&mut err).unwrap();
            String::from_utf8(err).unwrap()
        };
        let warnings = Warnings::new(false, true);
        assert_eq!(shown(&warnings, "\u{202e}\u{9b}\n"), "\\u202e\\u009b\n");
        warnings.add("as it goes".to_owned());
        warnings.print_added(&mut Vec::new()).unwrap();
        assert_eq!(shown(&warnings, "\u{200b}"), "\\u200b");
        warnings.add("last".to_owned());
        assert_eq!(
            printed(&warnings),
            "warning: last\nwarning: 3 characters are shown escaped; redirect standard output for the exact bytes\n"
        );
        assert_eq!(printed(&warnings), "");
        let warnings = Warnings::new(false, true);
        shown(&warnings, "\u{200b}");
        let one = "1 character is shown escaped; redirect standard output for the exact bytes";
        assert!(report(&warnings).contains(one));
        assert_eq!(printed(&warnings), format!("warning: {one}\n"));
        // Nothing to escape, or no terminal, and nothing to say.
        let warnings = Warnings::new(false, true);
        shown(&warnings, "a\tb\r\n\u{200d}");
        assert_eq!(printed(&warnings), "");
        let warnings = Warnings::new(false, false);
        assert_eq!(shown(&warnings, "\u{202e}"), "\u{202e}");
        assert_eq!(printed(&warnings), "");
    }

    #[test]
    fn a_quiet_run_takes_no_warning() {
        let warnings = Warnings::new(true, false);
        warnings.add("a".to_owned());
        let mut err = Vec::new();
        warnings.print(&mut err).unwrap();
        assert!(err.is_empty());
        assert!(report(&warnings).ends_with("  \"warnings\": []\n}\n"));
    }
}
