//! PD-8 trial, not an API: the compiled primitives, and the two groups built
//! into ob. What a primitive is handed is all it can reach of the host: a
//! text one gets a text, a runtime one never learns where registrations are.
use super::{
    group::{Group, Revision, admit},
    refused, store, trouble,
};
use crate::{
    obi::{self, Problem},
    runtime_trial::primitives,
    text,
};
use std::{
    cell::RefCell,
    fs::{self, File},
    io::Write,
    path::Path,
};

pub(super) const RUNTIME: &str = "runtime";
pub(super) const TOOLKIT: &str = "toolkit";
const RUNTIME_OBI: &str = include_str!("runtime.obi.json");
const RUNTIME_GRANTS: &str = include_str!("runtime.grants.json");
const TOOLKIT_OBI: &str = include_str!("toolkit.obi.json");
const TOOLKIT_GRANTS: &str = include_str!("toolkit.grants.json");

#[derive(Debug)]
pub(super) struct Native {
    pub(super) id: &'static str,
    /// The words a call takes, in order.
    pub(super) takes: &'static [&'static str],
    /// The flags a call can add, each with its help. One that is given
    /// follows the words, as `--` and its name.
    pub(super) flags: &'static [(&'static str, &'static str)],
    pub(super) run: Run,
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Run {
    /// One bounded text, and the command of the shared registry
    /// ([super::primitives]) that a grant of it reaches in an application with
    /// bindings, if there is one.
    Text(fn(&str) -> String, Option<&'static str>),
    /// One bounded text, for a command that the shared registry alone has.
    /// Nothing is compiled in here to run instead, so a call of it always
    /// follows a binding.
    Shared(&'static str),
    /// The state directory, and the words.
    Registry(fn(&Path, &[String]) -> Result<String, Problem>),
    /// The words.
    Runtime(fn(&[String]) -> Result<String, Problem>),
}

/// All that a registered group's grants can name.
pub(super) static TEXT: [Native; 3] = [
    Native {
        id: "text.count-words",
        takes: &["file"],
        flags: &[],
        run: Run::Text(count_words, Some("count-words")),
    },
    Native {
        id: "text.count-lines",
        takes: &["file"],
        flags: &[],
        run: Run::Text(count_lines, None),
    },
    Native {
        id: "text.sort-lines",
        takes: &["file"],
        flags: &[],
        run: Run::Text(sort_lines, Some("sort-lines")),
    },
];

impl Native {
    /// The shared registry's command for this, if it has one.
    pub(super) fn shared(&self) -> Option<&'static str> {
        match self.run {
            Run::Text(_, shared) => shared,
            Run::Shared(command) => Some(command),
            Run::Registry(_) | Run::Runtime(_) => None,
        }
    }
}

/// The toolkit's own, which no registered group's grants can name.
static DOCUMENT: [Native; 1] = [Native {
    id: "document.validate",
    takes: &["file"],
    flags: &[],
    run: Run::Shared("validate"),
}];

static REGISTRY: [Native; 4] = [
    Native {
        id: "registry.register",
        takes: &["name", "obi", "grants"],
        flags: &[],
        run: Run::Registry(register),
    },
    Native {
        id: "registry.refresh",
        takes: &["name", "revision", "obi", "grants"],
        flags: &[],
        run: Run::Registry(refresh),
    },
    Native {
        id: "registry.remove",
        takes: &["name"],
        flags: &[],
        run: Run::Registry(remove),
    },
    Native {
        id: "registry.list",
        takes: &[],
        flags: &[(
            "long",
            "Show each registered group's command count, origin, and OBI and grants digests",
        )],
        run: Run::Registry(list),
    },
];

static HOST: [Native; 3] = [
    Native {
        id: "runtime.show-runtime",
        takes: &[],
        flags: &[],
        run: Run::Runtime(show_runtime),
    },
    Native {
        id: "runtime.show-toolkit",
        takes: &[],
        flags: &[],
        run: Run::Runtime(show_toolkit),
    },
    Native {
        id: "runtime.recover-toolkit",
        takes: &["new-state"],
        flags: &[],
        run: Run::Runtime(recover_toolkit),
    },
];

/// The runtime's group, which needs nothing of the toolkit's.
pub(super) fn runtime() -> Group {
    built_in(RUNTIME, RUNTIME_OBI, RUNTIME_GRANTS, &[&HOST])
}

pub(super) fn toolkit() -> Group {
    let permitted: [&'static [Native]; 3] = [&REGISTRY, &TEXT, &DOCUMENT];
    built_in(TOOLKIT, TOOLKIT_OBI, TOOLKIT_GRANTS, &permitted)
}

fn built_in(name: &str, obi: &str, grants: &str, permitted: &[&'static [Native]]) -> Group {
    let (obi, grants) = (obi.to_owned(), grants.to_owned());
    admit(name, Revision::BuiltIn, obi, grants, permitted).expect("a built-in group is admitted")
}

thread_local! {
    static ENTERED: RefCell<Vec<&'static str>> = const { RefCell::new(Vec::new()) };
}

/// Test instrumentation. Each primitive says for itself that it was entered,
/// so the trace has the code that ran beside the route that was chosen.
fn enter(id: &'static str) {
    ENTERED.with_borrow_mut(|entered| entered.push(id));
}

/// The primitives entered on this thread since this was last asked.
pub(super) fn entered() -> Vec<&'static str> {
    ENTERED.take()
}

fn count_words(text: &str) -> String {
    enter("text.count-words");
    format!("{}\n", text.split_whitespace().count())
}

fn count_lines(text: &str) -> String {
    enter("text.count-lines");
    format!("{}\n", text.lines().count())
}

fn sort_lines(text: &str) -> String {
    enter("text.sort-lines");
    primitives::sorted_lines(text)
}

fn register(state: &Path, words: &[String]) -> Result<String, Problem> {
    enter("registry.register");
    let [name, obi, grants] = words else {
        unreachable!("a call has the words its primitive takes")
    };
    store::register(state, name, obi, grants)
}

fn refresh(state: &Path, words: &[String]) -> Result<String, Problem> {
    enter("registry.refresh");
    let [name, revision, obi, grants] = words else {
        unreachable!("a call has the words its primitive takes")
    };
    store::refresh(state, name, revision, obi, grants)
}

fn remove(state: &Path, words: &[String]) -> Result<String, Problem> {
    enter("registry.remove");
    let [name] = words else {
        unreachable!("a call has the words its primitive takes")
    };
    store::remove(state, name)
}

fn list(state: &Path, words: &[String]) -> Result<String, Problem> {
    enter("registry.list");
    // It takes no words and has one flag, so any word is that flag.
    store::list(state, !words.is_empty())
}

fn show_runtime(_: &[String]) -> Result<String, Problem> {
    enter("runtime.show-runtime");
    Ok(RUNTIME_OBI.to_owned())
}

fn show_toolkit(_: &[String]) -> Result<String, Problem> {
    enter("runtime.show-toolkit");
    Ok(TOOLKIT_OBI.to_owned())
}

/// The new directory must not exist, so nothing a person has is replaced.
fn recover_toolkit(words: &[String]) -> Result<String, Problem> {
    enter("runtime.recover-toolkit");
    let [new] = words else {
        unreachable!("a call has the words its primitive takes")
    };
    let shown = text::name(new);
    let dir = Path::new(new);
    if fs::symlink_metadata(dir).is_ok() {
        return Err(refused(format!(
            "{shown} already exists; recovery makes a new directory"
        )));
    }
    #[allow(unused_mut)]
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    let failed = |error| {
        trouble(format!(
            "cannot recover to {shown}: {}",
            obi::reason(&error)
        ))
    };
    builder.create(dir).map_err(failed)?;
    for (name, bytes) in [
        ("toolkit.obi.json", TOOLKIT_OBI),
        ("toolkit.grants.json", TOOLKIT_GRANTS),
    ] {
        File::create_new(dir.join(name))
            .and_then(|mut file| file.write_all(bytes.as_bytes()))
            .map_err(failed)?;
    }
    Ok(format!(
        "recovered the toolkit of this build to {shown}, with no registrations\n"
    ))
}
