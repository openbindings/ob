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

/// The question's text: which program an OBI from `url` starts, with which
/// words, where, and with how much input.
pub(crate) fn shown(url: &str, start: &Start<'_>) -> String {
    let mut line = word(&start.file.display().to_string());
    for next in start.words {
        line.push(' ');
        line.push_str(&word(next));
    }
    let input = match start.input {
        None => "with no input".into(),
        Some(input) => format!("with {} of input", bytes(input.len())),
    };
    let folder = start.folder.display().to_string();
    let mut shown = format!(
        "{url} runs a program on this computer:\n  {line}\n  in {}, {input}",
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
    shown
}

/// A word as a shell would need it. A long one is cut, and its size is said.
fn word(word: &str) -> String {
    const LONG: usize = 300;
    match word.char_indices().nth(LONG) {
        None => text::visible(&text::shell(word)).into_owned(),
        Some((end, _)) => format!(
            "{}...[{} in all]",
            text::visible(&text::shell(&word[..end])),
            bytes(word.len())
        ),
    }
}

fn bytes(count: usize) -> String {
    match count {
        1 => "1 byte".into(),
        count => format!("{count} bytes"),
    }
}
