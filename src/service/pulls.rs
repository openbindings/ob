//! What a pull may start on this computer. ob asks before each program, also for a file
//! of the person's own. For a call of that file it would ask nothing, but who pulls
//! expects that something is read.
use super::{Error, OwnRequest, Result, prompt, without_a_call};
use crate::{programs, text};
use ob_tool::Start;
use std::{
    cell::{Cell, RefCell},
    io::Write,
    path::PathBuf,
    rc::Rc,
};

/// The programs that the pulls of one command may start.
pub(crate) struct Starts {
    /// Whether --yes was given.
    yes: bool,
    /// Whether -q was. Then ob says nothing where it does not ask.
    quiet: bool,
    /// A pull that the same command makes again starts these without another question.
    allowed: RefCell<Vec<Exactly>>,
    /// What to warn of once a pull is over.
    noticed: RefCell<Vec<String>>,
}

/// All that a person was shown of a program, so another one is not taken for it. Of a
/// variable they saw only the name, but another value counts as well. The values stay in
/// memory.
#[derive(PartialEq, Eq)]
struct Exactly {
    source: String,
    file: PathBuf,
    words: Vec<String>,
    folder: PathBuf,
    variables: Option<Vec<(String, String)>>,
    input: Option<Vec<u8>>,
    /// The variables beside those, if ob talks to it.
    talks: Option<Vec<(String, String)>>,
}
impl Exactly {
    fn of(source: &str, start: &Start<'_>) -> Self {
        Self {
            source: source.into(),
            file: start.file.into(),
            words: start.words.into(),
            folder: start.folder.into(),
            variables: start.environment.map(Into::into),
            input: start.input.map(Into::into),
            talks: start.talks.map(Into::into),
        }
    }
}

/// Why a program of a pull was not started.
pub(crate) enum NotAllowed {
    Refused,
    /// ob could not ask.
    Unasked(Error),
}

struct Pull {
    starts: Rc<Starts>,
    source: String,
    /// Held from the look at `no` to an answer. The kind may start several programs at
    /// once, and a no to one is a no to those that wait.
    asking: tokio::sync::Mutex<()>,
    no: Cell<Option<NotAllowed>>,
}
tokio::task_local! {
    static PULL: Rc<Pull>;
}

impl Starts {
    pub(crate) fn new(yes: bool, quiet: bool) -> Rc<Self> {
        Rc::new(Self {
            yes,
            quiet,
            allowed: RefCell::default(),
            noticed: RefCell::default(),
        })
    }

    /// What was noticed since this was asked last.
    pub(crate) fn noticed(&self) -> Vec<String> {
        self.noticed.take()
    }

    /// Does the pull of `source`. Where a program was not allowed, that is the end of it,
    /// whatever the kind made of it.
    pub(crate) async fn during<T>(
        self: &Rc<Self>,
        source: &str,
        pull: impl Future<Output = T>,
    ) -> std::result::Result<T, NotAllowed> {
        let here = Rc::new(Pull {
            starts: self.clone(),
            source: source.into(),
            asking: Default::default(),
            no: Cell::default(),
        });
        // Only a file of the person's own can be pulled into.
        let pull = without_a_call(OwnRequest::SourceCommand, pull);
        let done = PULL.scope(here.clone(), pull).await;
        here.no.take().map_or(Ok(done), Err)
    }

    async fn agreed(&self, source: &str, start: &Start<'_>) -> Result<bool> {
        let asks = !self.yes && prompt::interactive();
        if asks || !self.quiet {
            let about = format!("the pull of source {}", text::visible(source));
            let whole = "The source's data has all of them.";
            let shown = programs::shown(&about, start, asks, whole);
            writeln!(crate::output::stderr(), "{shown}")?;
        }
        if !asks {
            return Ok(self.yes);
        }
        prompt::confirm("Run it? [y/N] ", false, prompt::CONFIRM_HINT).await
    }
}

/// Keeps what the pull that this is part of noticed, each once.
pub(super) fn noticed(line: String) {
    let _ = PULL.try_with(|pull| {
        let mut noticed = pull.starts.noticed.borrow_mut();
        if !noticed.contains(&line) {
            noticed.push(line);
        }
    });
}

/// Whether a program of the pull that this is part of was not allowed. None if this is
/// part of none.
pub(super) fn said_no() -> Option<bool> {
    let pull = PULL.try_with(Rc::clone).ok()?;
    let no = pull.no.take();
    let said = no.is_some();
    pull.no.set(no);
    Some(said)
}

/// Whether the pull that this is part of may start a program. None if this is part of
/// none.
pub(super) async fn allow(start: &Start<'_>) -> Option<bool> {
    let pull = PULL.try_with(Rc::clone).ok()?;
    let Pull {
        starts,
        source,
        asking,
        no,
    } = &*pull;
    let _asking = asking.lock().await;
    // A no holds until the pull ends, however often the kind tries.
    if let Some(earlier) = no.take() {
        no.set(Some(earlier));
        return Some(false);
    }
    let exactly = Exactly::of(source, start);
    if starts.allowed.borrow().contains(&exactly) {
        return Some(true);
    }
    let agreed = starts.agreed(source, start).await;
    no.set(match agreed {
        Ok(true) => {
            starts.allowed.borrow_mut().push(exactly);
            return Some(true);
        }
        Ok(false) => Some(NotAllowed::Refused),
        Err(error) => Some(NotAllowed::Unasked(error)),
    });
    Some(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A person who allowed one program did not allow what differs in anything shown.
    #[test]
    fn another_program_is_not_taken_for_an_allowed_one() {
        let run = ob_tool::Run {
            tool: ob_tool::Tool {
                name: "noter".into(),
                program: None,
            },
            words: vec!["one".into()],
            input: None,
            folder: None,
            environment: None,
        };
        let start = || Start::of(&run, "noter".as_ref(), "/".as_ref());
        let named = |name: &str, value: &str| [(name.to_owned(), value.to_owned())];
        let (a, value, b) = (named("A", "1"), named("A", "2"), named("B", "1"));
        let talks = |added| {
            let mut start = start();
            start.talks = Some(added);
            Exactly::of("x", &start)
        };
        assert!(talks(&a[..]) == talks(&a[..]));
        assert!(talks(&a[..]) != talks(&value[..]));
        assert!(talks(&a[..]) != talks(&b[..]));
        assert!(talks(&a[..0]) != Exactly::of("x", &start()));
        assert!(Exactly::of("x", &start()) == Exactly::of("x", &start()));
        assert!(Exactly::of("x", &start()) != Exactly::of("y", &start()));
        let two = ["two".to_owned()];
        let mut other = start();
        other.words = &two;
        assert!(Exactly::of("x", &start()) != Exactly::of("x", &other));
    }
}
