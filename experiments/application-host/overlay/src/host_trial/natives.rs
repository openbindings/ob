//! AC-16 trial, not an API: the implementations this build permits, and the
//! authority of the toolkit's own application. A selection can name one of
//! these and can bring none of its own.
use super::app::{Answer, Native, Stopped};
use crate::ob_validate_host;
use openbindings_kind_description::CancellationToken;
use std::cell::RefCell;

/// What the toolkit exposes of `ob_validate_host::OBI`. It goes through the
/// same `select` as any other application.
pub const TOOLKIT_AUTHORITY: &[u8] = br#"{"expose":[
    {"name":"validate","operation":"validateDocument","native":"ob.validate-document"}
]}"#;

pub const PERMITTED: &[Native] = &[
    Native {
        id: "ob.validate-document",
        // One byte past admission, by which ob's judgement of a longer
        // document says that it is too long.
        input_bytes: ob_validate::document_limits::BYTES + 1,
        run: validate_document,
    },
    Native {
        id: "text.count-words",
        input_bytes: 1 << 20,
        run: count_words,
    },
    Native {
        id: "text.count-word-starts",
        input_bytes: 1 << 20,
        run: count_word_starts,
    },
    Native {
        id: "text.sort-lines",
        input_bytes: 1 << 20,
        run: sort_lines,
    },
];

thread_local! {
    static ENTERED: RefCell<Vec<&'static str>> = const { RefCell::new(Vec::new()) };
}

/// Test instrumentation. Each implementation says for itself that it was
/// entered, so the record is of the code that ran and not of what the
/// authority asked for. Nothing here reads it to decide anything.
fn enter(id: &'static str) {
    ENTERED.with_borrow_mut(|entered| entered.push(id));
}

/// The implementations entered on this thread since this was last asked, in
/// order.
pub fn entered() -> Vec<&'static str> {
    ENTERED.take()
}

/// Synchronous: once started it is not cancelled.
fn validate_document(input: &[u8], _: &CancellationToken) -> Result<Answer, Stopped> {
    enter("ob.validate-document");
    let outcome = ob_validate_host::validate(input);
    Ok(Answer::Validation(Box::new(outcome)))
}

fn count_words(input: &[u8], control: &CancellationToken) -> Result<Answer, Stopped> {
    enter("text.count-words");
    let mut words = 0;
    for line in text(input)?.lines() {
        if control.is_cancelled() {
            return Err(Stopped::Cancelled);
        }
        words += line.split_whitespace().count();
    }
    Ok(Answer::Text(format!("{words}\n")))
}

/// [count_words] by another algorithm, with the same answers, failures and
/// points of cancellation: it splits nothing and counts where words start.
fn count_word_starts(input: &[u8], control: &CancellationToken) -> Result<Answer, Stopped> {
    enter("text.count-word-starts");
    let mut words = 0;
    for line in text(input)?.lines() {
        if control.is_cancelled() {
            return Err(Stopped::Cancelled);
        }
        let mut between = true;
        for c in line.chars() {
            words += usize::from(between && !c.is_whitespace());
            between = c.is_whitespace();
        }
    }
    Ok(Answer::Text(format!("{words}\n")))
}

fn sort_lines(input: &[u8], _: &CancellationToken) -> Result<Answer, Stopped> {
    enter("text.sort-lines");
    let mut lines: Vec<_> = text(input)?.lines().collect();
    lines.sort_unstable();
    Ok(Answer::Text(
        lines.iter().flat_map(|line| [*line, "\n"]).collect(),
    ))
}

fn text(input: &[u8]) -> Result<&str, Stopped> {
    std::str::from_utf8(input).map_err(|_| Stopped::Failed("the input is not UTF-8".to_owned()))
}
