//! A person's shortcuts: words that stand for a file or an address. They are kept
//! in one small file of ob's per-user state, each a word and where it leads and no
//! more: nothing of a document, and no sign-in. What a word leads to is read where
//! it is, each time.
use super::{
    Answer, Problem, Result, arg,
    folder::{Folder, READ, Records, Unreadable, WRITE},
    interfaces::{names, operations, paths, run},
    list::{Judged, judged},
    read, uncoded,
};
use crate::{
    commands,
    exit::Status,
    json::quoted,
    obi::{self, Loaded, Unread, Versioned},
    output::{Warning, Warnings},
    run::Run,
    storage::RecordVersion,
    syntax::{self, Usage},
    text,
};
use clap::{ArgMatches, Command};
use openbindings::JsonLimits;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs,
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
};

const CODE: &str = "ERR_SHORTCUT";
static SHORTCUTS: Records = Records {
    folder: "shortcuts",
    named: "your shortcuts",
    made_when: "saves a shortcut",
    code: CODE,
};
/// Its one file, so that one rename saves a change whole.
const FILE: &str = "shortcuts.json";

/// Where each word leads: an absolute path or an address.
pub(super) type Shortcuts = BTreeMap<String, String>;

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    #[serde(default)]
    version: RecordVersion,
    shortcuts: Shortcuts,
}

pub(super) fn all() -> Result<Shortcuts> {
    read_in(&Folder::of(&SHORTCUTS)?)
}
fn read_in(folder: &Folder) -> Result<Shortcuts> {
    if !folder.exists()? {
        return Ok(Shortcuts::new());
    }
    folder.check()?;
    // Beside other readers, and never while another ob puts a new file in place.
    let _lock = folder.lock(false)?;
    Ok(load(folder)?.shortcuts)
}
/// Makes one change with the lock held from the read to the write, so that two
/// changes at once both count. `change` says whether there is one to save.
fn change<T>(
    folder: &Folder,
    change: impl FnOnce(&mut Shortcuts) -> Result<(T, bool)>,
) -> Result<T> {
    folder.make()?;
    let _lock = folder.lock(true)?;
    let mut record = load(folder)?;
    let (answer, changed) = change(&mut record.shortcuts)?;
    if changed {
        let path = folder.dir.join(FILE);
        let bytes = serde_json::to_vec_pretty(&record).map_err(io::Error::from);
        let bytes = bytes.map_err(folder.failed(&path, WRITE))?;
        let saved = folder.replace(&path, |file| file.write_all(&bytes));
        saved.map_err(folder.failed(&path, WRITE))?;
    }
    Ok(answer)
}
fn load(folder: &Folder) -> Result<Record> {
    let path = folder.dir.join(FILE);
    let mut file = match folder.open(&path)? {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Record::default()),
        opened => opened.map_err(folder.failed(&path, READ))?,
    };
    let limit = JsonLimits::default().max_bytes;
    let mut bytes = Vec::new();
    (Read::by_ref(&mut file).take(limit as u64 + 1))
        .read_to_end(&mut bytes)
        .map_err(folder.failed(&path, READ))?;
    let trouble = |why: String| {
        let message = format!("cannot read your shortcuts: {why}");
        Problem::new(Status::Trouble, CODE, message)
    };
    if crate::storage::newer(&bytes) {
        return Err(
            trouble(Unreadable::Newer.reason(&path)).hint(crate::storage::NEWER_HINT.into())
        );
    }
    (serde_json::from_slice::<Record>(&bytes).ok())
        .filter(|record| bytes.len() <= limit && record.is_whole())
        .ok_or_else(|| {
            let shown = super::folder::shown(&path);
            trouble(format!("{shown} is not as ob writes it")).hint(format!(
                "correct that file, or move it away and add your shortcuts again: ob makes a new one when it {}",
                SHORTCUTS.made_when
            ))
        })
}
impl Record {
    fn is_whole(&self) -> bool {
        (self.shortcuts.iter())
            .all(|(word, target)| names::shaped(word) && leads_somewhere(target, cfg!(windows)))
    }
}
/// Whether a target means the same in every folder.
fn leads_somewhere(target: &str, windows: bool) -> bool {
    let absolute = match target.as_bytes() {
        [b'\\' | b'/', b'\\' | b'/', ..] if windows => true,
        [drive, b':', b'\\' | b'/', ..] if windows => drive.is_ascii_alphabetic(),
        [b'/', ..] => !windows,
        _ => false,
    };
    obi::is_url(target) || absolute
}

/// Why no shortcut can be `word`, whatever else is saved.
fn refusal(root: &Command, word: &str) -> Option<Problem> {
    if !names::shaped(word) {
        let problem = uncoded(format!(
            "a shortcut is one word of up to {} lowercase letters, digits and hyphens that starts with a letter, not {}",
            names::LONGEST,
            text::visible(&quoted(word))
        ));
        return Some(match paths::is_file_anywhere(word) {
            true => problem.hint("the word comes first: ob shortcut add <word> <obi>".into()),
            false => problem,
        });
    }
    // What ob has below `ob runtime` is a word of ob too.
    let below = || root.find_subcommand("runtime")?.find_subcommand(word);
    let why = if root.find_subcommand(word).is_some() {
        format!("{word} is a command of ob, which a shortcut never hides")
    } else if below().is_some() || paths::kept(word) {
        format!("ob keeps the word {word} for itself")
    } else if commands::topic(word).is_some() {
        format!("ob help {word} is a help topic")
    } else {
        return None;
    };
    Some(uncoded(why).hint("choose another word".into()))
}

/// The commands that change a document and do not always say which.
const CHANGES: [&str; 4] = ["ob merge", "ob bundle", "ob source add", "ob source pull"];

/// The words of ob with what each shortcut stands for in its place, wherever they
/// name an interface that the command reads. This is the one place that settles it,
/// so a command knows no shortcuts, and does the same as with the path or the
/// address. A file here of that name goes first. A folder is no interface, so it
/// does not. With them comes the line that names the file which a command changes, if
/// its own answer may not. The error is for a word that could be a shortcut, where ob
/// cannot read them.
pub(crate) fn settled(
    root: &Command,
    mut args: Vec<OsString>,
) -> (Vec<OsString>, std::result::Result<Option<String>, Usage>) {
    let words: Vec<_> = (args.iter().skip(1))
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let changes = CHANGES.contains(&&*syntax::command_named(root, &words).0);
    let (mut all, mut changed) = (None, None);
    for (at, argument) in syntax::interfaces_read(root, &words) {
        let word = &words[at];
        if !names::shaped(word) || argument != syntax::ADDRESS && obi::is_here(word) {
            continue;
        }
        match all.get_or_insert_with(self::all) {
            Ok(all) => {
                if let Some(target) = all.get(word) {
                    if obi::is_url(target) {
                        obi::given_as(target, word);
                    }
                    // Only the first is changed. An address is refused.
                    if changes && argument == "obi" && !obi::is_url(target) {
                        changed = Some(format!("{word} stands for {}", shown(target)));
                    }
                    args[at + 1] = target.into();
                }
            }
            Err(problem) => {
                let usage = Usage {
                    message: format!(
                        "there is no file {word} here. If it is a shortcut: {}",
                        problem.line()
                    ),
                    hint: Some(problem.hints.join(". ")),
                };
                return (args, Err(usage));
            }
        }
    }
    (args, Ok(changed))
}

/// A target as a line shows it. The query of an address can hold a secret.
pub(super) fn shown(target: &str) -> String {
    obi::label(target).into_owned()
}
fn taken(word: &str, target: &str, wanted: &str) -> Problem {
    let there = shown(target);
    // Else it would say that the word is taken by the very address that was typed.
    let query = match there == shown(wanted) {
        true => " with another query",
        false => "",
    };
    let message = format!("{word} already stands for {there}{query}");
    Problem::new(Status::Refused, CODE, message).hint(format!(
        "ob shortcut remove {word} frees the word. Then give the same command again"
    ))
}

/// Check before either command runs. If the store is unavailable, the
/// commands present when shortcuts were introduced remain usable. A later
/// command may have been a shortcut, so do not assume it is safe to run.
pub(crate) fn conflict(word: &str) -> Option<Usage> {
    let target = match all() {
        Ok(mut entries) => entries.remove(word)?,
        Err(_) if paths::fixed(word) || matches!(word, "get" | "list" | "shortcut") => return None,
        Err(problem) => {
            return Some(Usage {
                message: format!(
                    "cannot check whether ob {word} also names a shortcut. Nothing ran. {}",
                    problem.line()
                ),
                hint: Some("use the file path or address directly, or restore access to your shortcuts and try again".into()),
            });
        }
    };
    let label = shown(&target);
    let location = if obi::is_url(&target) {
        "the full address"
    } else {
        "the file path"
    };
    Some(Usage {
        message: format!(
            "ob {word} names both a built-in command and your shortcut {word} to {label}. Neither ran"
        ),
        hint: Some(format!(
            "use {location} directly. Run ob shortcut add <new-word> <location> with a free word and {location}, verify it, then run ob shortcut remove {word}"
        )),
    })
}

/// Says that a new command of a registered interface goes before a shortcut.
pub(super) fn passed(first: &str) -> Option<Warning> {
    // Where ob cannot read them, the shortcut's own use says so.
    let target = all().ok()?.remove(first)?;
    let message = format!(
        "ob {first} no longer leads to {}: that command goes before the shortcut {first}",
        shown(&target)
    );
    let hint = "ob list shows your shortcuts, and how to free the word".to_owned();
    Some(Warning::new(message).hints(vec![hint]))
}

pub(super) fn add(args: &ArgMatches, warnings: &Warnings) -> Result<Answer> {
    let (word, given) = (arg(args, "word")?, arg(args, "obi")?);
    if let Some(refusal) = refusal(&commands::root(), word) {
        return Err(refusal);
    }
    if let Some((leads, free)) = run::holder(word) {
        let message = format!("{leads}, and that goes before a shortcut");
        return Err(uncoded(message).hint(format!("choose another word, or {free}")));
    }
    let target = target(given)?;
    // Before anything is read or fetched, and again where no other ob can write.
    let folder = Folder::of(&SHORTCUTS)?;
    let stands = |all: &Shortcuts| match all.get(word) {
        Some(other) if *other != target => Err(taken(word, other, &target)),
        same => Ok(same.is_some()),
    };
    stands(&read_in(&folder)?)?;
    let found = look(given, warnings)?;
    let _interfaces = run::reserve_shortcut(word)?;
    let was_there = change(&folder, |all| {
        let was_there = stands(all)?;
        all.insert(word.to_owned(), target.clone());
        Ok((was_there, !was_there))
    })?;
    let what = match was_there {
        true => "already there: shortcut",
        false => "added shortcut",
    };
    let mut summary = format!("{what} {word} for {}", shown(&target));
    let mut unread = vec![];
    match found {
        Ok(found) => summary.push_str(&format!(": {found}")),
        Err(problem) => {
            let kept = format!(
                "ob could not look at it, so nobody has checked that it is an interface: {}",
                problem.message
            );
            unread.push(Warning::new(kept).hints(vec![format!(
                "ob {word} reads it when you use the shortcut"
            )]));
        }
    }
    Ok(Answer::text(String::new())
        .summary(summary)
        .warnings(unread))
}

/// What a person's argument leads to from any folder.
pub(super) fn target(given: &str) -> Result<String> {
    let only = "a shortcut stands for a file or an address";
    if given == "-" {
        return Err(uncoded(format!("{only}, not for standard input"))
            .hint("save the document to a file first".into()));
    }
    if super::interfaces::is_interface(given) {
        return Err(uncoded(format!("{only}, not for a registered interface"))
            .hint("give the path of its file".into()));
    }
    if obi::is_url(given) {
        return Ok(given.to_owned());
    }
    full_path(given)
}
/// The full path of the file that a person's argument names.
pub(super) fn full_path(given: &str) -> Result<String> {
    // An empty one, and a URL that ob does not read, are no path.
    if given.is_empty() || given.contains("://") {
        return Err(obi::missing(given));
    }
    let whole = whole(Path::new(given)).map_err(|error| obi::unreadable(given, &error))?;
    whole.into_os_string().into_string().map_err(|_| {
        uncoded("the full path of that file is not valid Unicode, so ob cannot save it")
            .hint("move the file to a folder with another name".into())
    })
}
/// The path from the root that opens the same file as `given` does now. A link in
/// it stays a link, so the shortcut follows it as the path does. `..` goes with the
/// folder before it, as a person reads it, but stays after a link: the system goes
/// from where the link leads, which can be somewhere else.
fn whole(given: &Path) -> io::Result<PathBuf> {
    let mut path = PathBuf::new();
    for part in std::path::absolute(given)?.components() {
        if part != Component::ParentDir {
            path.push(part);
        } else if path.parent().is_some() {
            let folder = path.file_name().is_some()
                && fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_dir());
            if !(folder && path.pop()) {
                path.push(part);
            }
        }
    }
    Ok(path)
}

/// What is there now, in a few words, once it is known to be an interface. The
/// inner error is for an address that ob cannot reach at the moment: whether it is
/// one shows when it is used, as it is read afresh then.
fn look(given: &str, warnings: &Warnings) -> Result<std::result::Result<String, Problem>> {
    let loaded = if obi::is_url(given) {
        match obi::Reader::new(warnings).read(given) {
            Err(problem) if passing(&problem) => return Ok(Err(problem)),
            read => read?,
        }
    } else {
        file(given)?
    };
    match describe(&loaded) {
        Some(found) => Ok(Ok(found)),
        None => Err(read::unfit(
            &loaded,
            given,
            "<obi>",
            "it can have no shortcut",
        )),
    }
}
/// A file as a command takes it that opens no pipe and no device: what it says, or
/// why ob cannot read it.
pub(super) fn file(given: &str) -> Result<Loaded> {
    Versioned::from_bytes(obi::file_bytes(given, &Run::here())?).loaded(given)
}
/// Whether the same address could give a document at another time.
fn passing(problem: &Problem) -> bool {
    let why = problem.unread.as_ref().map(|unread| unread.reason);
    matches!(
        why,
        Some(Unread::Unreachable | Unread::Deadline | Unread::HttpStatus)
    )
}
/// None where it breaks a rule or could not be judged at all. A rule that needs the
/// network to decide is no reason against it, as in the list.
fn describe(loaded: &Loaded) -> Option<String> {
    let Judged::Interface { name, operations } = judged(loaded) else {
        return None;
    };
    let title = operations::line(name.as_deref());
    let count = counted(operations);
    Some(match title.is_empty() {
        true => count,
        false => format!("{title}, {count}"),
    })
}
fn counted(count: usize) -> String {
    let plural = if count == 1 { "" } else { "s" };
    format!("{count} operation{plural}")
}

pub(super) fn remove(args: &ArgMatches) -> Result<Answer> {
    let word = arg(args, "word")?;
    let folder = Folder::of(&SHORTCUTS)?;
    // Without the folder there is nothing to remove, and none is made for it.
    let removed = match folder.exists()? {
        true => change(&folder, |all| {
            let removed = all.remove(word);
            let changed = removed.is_some();
            Ok((removed, changed))
        })?,
        false => None,
    };
    let word = text::visible(word);
    let summary = match removed {
        Some(target) => format!(
            "removed shortcut {word}; {} and what is stored for it stay as they are",
            shown(&target)
        ),
        None => format!("already absent: shortcut {word}"),
    };
    Ok(Answer::text(String::new()).summary(summary))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(dir: &tempfile::TempDir) -> Folder {
        Folder::at(dir.path().join("shortcuts"), &SHORTCUTS)
    }
    fn put(folder: &Folder, word: &str, target: &str) {
        let change = change(folder, |all| {
            all.insert(word.into(), target.into());
            Ok(((), true))
        });
        change.unwrap_or_else(|problem| panic!("{}", problem.message));
    }
    const TARGET: &str = if cfg!(windows) {
        r"C:\a.json"
    } else {
        "/a.json"
    };

    /// The words of ob are the real ones, so one that ob gains is refused too.
    #[test]
    fn no_shortcut_is_a_word_of_ob_or_looks_like_a_file() {
        let root = commands::root();
        let refused = |word: &str| refusal(&root, word).map(|problem| problem.message);
        for word in ["orders", "a", "acme-2", "check", "tasks"] {
            assert_eq!(refused(word), None, "{word}");
        }
        for command in root.get_subcommands() {
            let word = command.get_name();
            assert!(refused(word).unwrap().contains("command of ob"), "{word}");
        }
        let below = root.find_subcommand("runtime").unwrap();
        assert!(below.get_subcommands().count() > 8);
        for word in below.get_subcommands().map(Command::get_name) {
            assert!(refused(word).is_some(), "{word}");
        }
        for word in ["get", "version", "login", "ob-tools", "runtime"] {
            assert!(refused(word).is_some(), "{word}");
        }
        for word in ["obi", "commands", "sign-ins"] {
            assert!(refused(word).unwrap().contains("help topic"), "{word}");
        }
        // The rule is the same on every system: a word saved on one is no file on
        // another.
        for word in [
            "", "a.b", "a/b", r"a\b", "a:b", "c:", "C:orders", "..", "~", "-a", "a b", "A", "2",
            "é", "a$b", "a;b", "a*", "a'b", "a\"b", "a`b", "a&b", "a|b", "a\nb", "@a", "%a", "#a",
            "!a", "a=b", "a,b", "a(b", "a{b", "a[b", "a<b", "a_b",
        ] {
            assert!(refused(word).unwrap().contains("one word"), "{word:?}");
        }
        assert!(refused(&"a".repeat(65)).is_some());
        assert_eq!(refused(&"a".repeat(64)), None);
        // What a word is not shows no control character raw.
        assert!(!refused("a\u{1b}[2J").unwrap().contains('\u{1b}'));
    }

    #[test]
    fn a_target_means_the_same_in_every_folder() {
        for (target, unix, windows) in [
            ("/a/orders.obi.json", true, false),
            (r"C:\orders.json", false, true),
            ("c:/orders.json", false, true),
            (r"\\server\share\orders.json", false, true),
            ("//server/share/orders.json", true, true),
            (r"\\?\C:\orders.json", false, true),
            ("https://a.test", true, true),
            ("http://a.test/x", true, true),
            // Each of these depends on the folder or the drive one is in.
            ("orders.json", false, false),
            ("./orders.json", false, false),
            (r"C:orders.json", false, false),
            (r"\orders.json", false, false),
            ("1:/orders.json", false, false),
            ("~/orders.json", false, false),
            ("ftp://a.test/x", false, false),
            ("", false, false),
        ] {
            assert_eq!(leads_somewhere(target, false), unix, "{target}");
            assert_eq!(
                leads_somewhere(target, true),
                windows,
                "{target} on Windows"
            );
        }
    }

    #[test]
    fn changes_at_once_all_count() {
        let dir = tempfile::tempdir().unwrap();
        std::thread::scope(|scope| {
            for thread in ["a", "b", "c", "d"] {
                let folder = folder(&dir);
                scope.spawn(move || {
                    for n in 0..10 {
                        put(&folder, &format!("{thread}{n}"), TARGET);
                    }
                });
            }
        });
        let all = read_in(&folder(&dir)).unwrap_or_else(|problem| panic!("{}", problem.message));
        assert_eq!(all.len(), 40);
    }

    #[test]
    fn a_change_that_stopped_halfway_leaves_what_was_there() {
        let dir = tempfile::tempdir().unwrap();
        let folder = folder(&dir);
        put(&folder, "orders", TARGET);
        fs::write(folder.dir.join(".pending"), "{\"version\":1,\"short").unwrap();
        assert_eq!(read_in(&folder).ok().unwrap().len(), 1);
        put(&folder, "tasks", TARGET);
        assert_eq!(read_in(&folder).ok().unwrap().len(), 2);
        assert!(!folder.dir.join(".pending").exists());
    }

    #[test]
    fn a_file_that_ob_did_not_write_so_is_neither_used_nor_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let folder = folder(&dir);
        put(&folder, "orders", TARGET);
        let path = folder.dir.join(FILE);
        for (record, why) in [
            (r#"{"version":2,"shortcuts":[]}"#, "a newer ob"),
            (
                r#"{"version":1,"shortcuts":{"orders":"a.json"}}"#,
                "not as ob",
            ),
            (
                r#"{"version":1,"shortcuts":{"a.b":"https://a.test"}}"#,
                "not as ob",
            ),
            (r#"{"version":1,"shortcuts":{},"more":1}"#, "not as ob"),
            ("{", "not as ob"),
            ("", "not as ob"),
        ] {
            fs::write(&path, record).unwrap();
            let read = read_in(&folder).err().unwrap();
            assert!(read.message.contains(why), "{record}: {}", read.message);
            assert_eq!(read.code, CODE);
            let changed = change(&folder, |all| {
                all.clear();
                Ok(((), true))
            });
            assert!(changed.is_err(), "{record}");
            assert_eq!(fs::read_to_string(&path).unwrap(), record);
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_full_path_opens_the_file_that_was_named() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        for folder in ["shop", "work/deep"] {
            fs::create_dir_all(base.join(folder)).unwrap();
        }
        fs::write(base.join("shop/orders.json"), "shop").unwrap();
        fs::write(base.join("work/orders.json"), "work").unwrap();
        std::os::unix::fs::symlink(base.join("work/deep"), base.join("shop/link")).unwrap();
        for (given, path, text) in [
            ("shop/orders.json", "shop/orders.json", "shop"),
            ("./shop/./orders.json", "shop/orders.json", "shop"),
            (
                "work/deep/../../shop/orders.json",
                "shop/orders.json",
                "shop",
            ),
            // By name this would be the file of the shop.
            (
                "shop/link/../orders.json",
                "shop/link/../orders.json",
                "work",
            ),
            (
                "shop/link/../../shop/orders.json",
                "shop/link/../../shop/orders.json",
                "shop",
            ),
        ] {
            let whole = whole(&base.join(given)).unwrap();
            assert_eq!(whole.as_os_str(), base.join(path).as_os_str(), "{given}");
            assert_eq!(fs::read_to_string(whole).unwrap(), text, "{given}");
        }
        assert_eq!(whole(Path::new("/../../x")).unwrap(), Path::new("/x"));
    }
}
