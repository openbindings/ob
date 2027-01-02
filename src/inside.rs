//! The commands that ob runs inside itself. Where a call is about to start this
//! very ob, for one of them, ob enters its own code in place of a second process
//! ([`ob_tool::Memory`]). The caller gets the same result either way.
//!
//! Only what would start decides: the program file, and the command its words
//! lead to. Which document names them does not matter.
//!
//! One difference is left. A crash that no code can catch, such as a stack that
//! overflows, ends this ob too, and not the called command alone. That is ob's
//! own choice, because one process of ob serves one command line. It is no rule
//! for another host.
use crate::{Asked, command_id::CommandId, install::interfaces, obi, run::Run, values};
use clap::parser::ValueSource;
use ob_tool::{Code, Entered, Start};
use std::{
    env, fs, io,
    path::{Path, PathBuf},
    sync::OnceLock,
    time::SystemTime,
};

/// The program file of this ob.
struct Own {
    /// Held open, so that no other file can take its identity.
    file: Option<(same_file::Handle, State)>,
}
/// What a change of a file's content changes too.
type State = (u64, Option<SystemTime>);
fn state(file: &fs::File) -> io::Result<State> {
    let read = file.metadata()?;
    Ok((read.len(), read.modified().ok()))
}
fn open(path: &Path) -> io::Result<(same_file::Handle, State)> {
    let file = same_file::Handle::from_path(path)?;
    let state = state(file.as_file())?;
    Ok((file, state))
}

static OWN: OnceLock<Option<Own>> = OnceLock::new();

/// Notes the file that this ob was started from, as ob starts: what is there
/// later can be another.
pub(crate) fn remember(path: Option<PathBuf>) {
    let own = path.map(|path| Own {
        file: open(&path).ok(),
    });
    let _ = OWN.set(own);
}

/// Whether `path` is the file that this ob runs from, by whichever name or link,
/// with nothing changed since.
fn runs_from(path: &Path) -> bool {
    let own = OWN.get().and_then(Option::as_ref);
    own.and_then(|own| own.file.as_ref())
        .is_some_and(|own| is(own, path))
}
fn is(file: &(same_file::Handle, State), path: &Path) -> bool {
    open(path).is_ok_and(|now| now == *file)
}

/// More than this in all goes to a process, which a system may refuse to start
/// with so much.
const WORDS: usize = 64 << 10;

/// The code of this ob that `start` would lead to, or why it needs a process of
/// its own.
pub(crate) fn code(start: &Start<'_>) -> Result<Code, String> {
    #[cfg(any(feature = "measure", test))]
    if env::var_os("OB_MEASURE_DELIVERY").is_some_and(|forced| forced == "process") {
        return Err("OB_MEASURE_DELIVERY asks for a process".into());
    }
    if let Some(why) = start.needs_a_process() {
        return Err(why.into());
    }
    if !runs_from(start.file) {
        return Err("it is another program than this ob".into());
    }
    if start.words.iter().map(String::len).sum::<usize>() > WORDS {
        return Err("its words are very long".into());
    }
    let is_here = || match env::current_dir().is_ok_and(|here| here == start.folder) {
        true => Ok(()),
        false => Err("it runs in another folder than this ob"),
    };
    // Such words mean something only once the document is read. That of an address
    // is for the process: nothing is fetched before a program starts.
    if let Some(document) = interfaces::run::document_named_first(start.words) {
        is_here()?;
        if !is_a_file_here(&document) {
            return Err("its first word is an address, or no file that ob can read here".into());
        }
    }
    let asked = Asked::by(start.words).ok_or("its words lead to no command")?;
    let only_reads = asked.only_reads()?;
    is_here()?;
    let around = Run::here();
    let enter = move |entered: Entered| {
        let input = io::Cursor::new(entered.input.unwrap_or_default());
        let run = Run::given(entered.folder, input, entered.output, entered.messages);
        let run = run.stopped_by(entered.stop).inside(around);
        asked.enter(run).into()
    };
    Ok(Code {
        enter: Box::new(enter),
        only_reads,
    })
}

/// Whether a document argument is a file that this ob reads as another process
/// would, at once and as often as it likes.
fn is_a_file_here(argument: &str) -> bool {
    argument != "-" && !obi::is_url(argument) && obi::is_plain_file(Path::new(argument))
}

/// Adds how a run is delivered to the file that the measurement names.
#[cfg(feature = "measure")]
pub(crate) fn record(inside: Result<(), &str>) {
    let Some(file) = env::var_os("OB_MEASURE_RECORD") else {
        return;
    };
    let line = match inside {
        Ok(()) => "memory\n".to_owned(),
        Err(why) => format!("process\t{why}\n"),
    };
    let file = fs::OpenOptions::new().create(true).append(true).open(file);
    let written = file.and_then(|mut file| io::Write::write_all(&mut file, line.as_bytes()));
    written.expect("the measurement's own file can be written");
}

impl Asked {
    /// Whether the command changes nothing, if it is one of those that ob runs
    /// inside itself, and else why it is not.
    ///
    /// Each was compared with a process (`tests/support/loopback.rs`). For
    /// another one to join them, it must read and write only through its run,
    /// name nothing that belongs to the process, such as `/dev/stdin`, and stop
    /// when its run is stopped or change nothing.
    pub(crate) fn only_reads(&self) -> Result<bool, String> {
        let text = |name| self.leaf.get_one::<String>(name).map(String::as_str);
        let mut given = (self.leaf.ids())
            .filter(|id| self.leaf.value_source(id.as_str()) == Some(ValueSource::CommandLine));
        let mut only = |allowed: &[&str]| given.all(|id| allowed.contains(&id.as_str()));
        let all = |name, holds: fn(&str) -> bool| {
            let mut values = self.leaf.get_many::<String>(name).into_iter().flatten();
            values.all(|value| holds(value))
        };
        let inside = match self.id {
            // The document is its input. The other options can name files, or ask
            // a delegate.
            CommandId::Validate => (only(&["obi", "examples", "operation", "quiet", "format"])
                && all("obi", |obi| obi == "-"))
            .then_some(true),
            // The command of a file here.
            CommandId::Invoke => {
                let named = text("obi").is_some_and(is_a_file_here);
                let options = [
                    "obi",
                    "operation",
                    "input",
                    "binding",
                    "yes",
                    "no-input",
                    "format",
                    "frames",
                    "preflight",
                    "timeout",
                ];
                let inputs = all("input", |input| values::file(input).is_none());
                (named && only(&options) && inputs).then_some(false)
            }
            _ => None,
        };
        inside.ok_or_else(|| format!("{} with these words does not run inside ob", self.path))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every name of the file is the file, a copy of it is not, and neither is what
    /// has its name later.
    #[test]
    fn a_file_is_known_by_what_it_is_and_not_by_its_name() {
        let folder = tempfile::tempdir().unwrap();
        let at = |name: &str| folder.path().join(name);
        let file = at("a program of a long name.exe");
        fs::write(&file, "one").unwrap();
        let own = open(&file).unwrap();
        fs::hard_link(&file, at("linked.exe")).unwrap();
        fs::create_dir(at("sub")).unwrap();
        #[allow(unused_mut, reason = "Windows has more names for a file")]
        let mut names = vec![at("linked.exe"), at("sub/../linked.exe")];
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&file, at("symbolic")).unwrap();
            names.push(at("symbolic"));
        }
        #[cfg(windows)]
        {
            names.push(at("A PROGRAM of a long name.EXE"));
            names.push(short(&file));
            names.push(file.canonicalize().unwrap());
        }
        for name in names {
            assert!(is(&own, &name), "{}", name.display());
        }
        fs::copy(&file, at("copy.exe")).unwrap();
        assert!(!is(&own, &at("copy.exe")));

        // The program can be moved while it runs, also on Windows.
        fs::rename(&file, at("moved.exe")).unwrap();
        assert!(is(&own, &at("moved.exe")));
        assert!(!is(&own, &file));
        fs::write(&file, "one").unwrap();
        assert!(!is(&own, &file));
        fs::write(at("moved.exe"), "three").unwrap();
        assert!(!is(&own, &at("moved.exe")));
    }

    /// The name of 8 and 3 characters that Windows gives a file beside a longer
    /// one. A disk can be without them, and then this is the longer one.
    #[cfg(windows)]
    fn short(file: &Path) -> PathBuf {
        use std::os::windows::process::CommandExt;
        let mut shell = std::process::Command::new("cmd");
        let said = shell.raw_arg(format!(
            "/d /c for %I in (\"{}\") do @echo %~sI",
            file.display()
        ));
        let said = String::from_utf8(said.output().unwrap().stdout).unwrap();
        said.trim_end().into()
    }
}
