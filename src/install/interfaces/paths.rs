//! The words after `ob` that lead to a registered interface.
use super::{exposure::Address, names};
use serde::{Deserialize, Serialize};
use std::fmt;

const MOST_WORDS: usize = 8;

/// ob's own commands when interfaces first got theirs. They always win, so
/// no record can take one of them, whoever wrote it. Never add a word here: ob
/// never takes a path away that a user has already given to an interface. Where
/// ob gains a command of that name later, either the path goes first, as with
/// `get`, `list` and `shortcut`, or neither runs until the user frees the word,
/// as with `describe`.
const FIXED: [&str; 15] = [
    "init",
    "show",
    "validate",
    "compat",
    "merge",
    "bundle",
    "fmt",
    "source",
    "invoke",
    "context",
    "kind",
    "delegate",
    "runtime",
    "completion",
    "help",
];
/// Words that people would take for ob's own, so no new path starts with one.
/// A path that an interface already has stays and goes first.
const KEPT: [&str; 10] = [
    "login", "logout", "auth", "account", "update", "upgrade", "install", "trust", "config",
    "version",
];

/// Whether a first word is ob's, whatever a record says.
pub(crate) fn fixed(word: &str) -> bool {
    FIXED.contains(&word)
}

/// Whether a first word is a file or an address. Neither a command nor the path of one can
/// hold what makes it one, so a file never hides either.
pub(super) fn is_file(word: &str) -> bool {
    is_file_on(word, cfg!(windows))
}
/// Whether it is one on some system.
pub(in crate::install) fn is_file_anywhere(word: &str) -> bool {
    is_file_on(word, true)
}
fn is_file_on(word: &str, windows: bool) -> bool {
    let drive = || matches!(word.as_bytes(), [drive, b':', ..] if drive.is_ascii_alphabetic());
    (word.contains(['.', '/']) || windows && (word.contains('\\') || drive()))
        // An option, and a name that ob gives.
        && !word.starts_with('-')
        && !super::is_interface(word)
}

/// Whether ob keeps a first word back that need be no command of its own.
pub(in crate::install) fn kept(word: &str) -> bool {
    KEPT.contains(&word) || names::kept(word)
}

/// One or more words, each shaped as an interface's name is.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Vec<String>", into = "Vec<String>")]
pub(crate) struct Path(Vec<String>);
impl Path {
    /// The words of one argument, separated by single spaces.
    pub fn read(text: &str) -> Result<Self, String> {
        Self::try_from(text.split(' ').map(str::to_owned).collect::<Vec<_>>())
    }
    pub fn words(&self) -> &[String] {
        &self.0
    }
    /// Whether ob has a command there now, or keeps the words for one.
    pub fn reserved(&self) -> bool {
        let first = self.0[0].as_str();
        fixed(first) || kept(first) || crate::commands::root().find_subcommand(first).is_some()
    }
}
impl TryFrom<Vec<String>> for Path {
    type Error = String;
    fn try_from(words: Vec<String>) -> Result<Self, String> {
        if (1..=MOST_WORDS).contains(&words.len()) && words.iter().all(|word| names::shaped(word)) {
            return Ok(Self(words));
        }
        Err(format!(
            "the path of a command is up to {MOST_WORDS} words with one space between them, each of lowercase letters, digits and hyphens that start with a letter, not {}",
            crate::json::quoted(&words.join(" "))
        ))
    }
}
impl From<Path> for Vec<String> {
    fn from(path: Path) -> Self {
        path.0
    }
}
impl Address for Path {
    /// A command takes every word that follows it, so none can stand below
    /// another.
    fn overlaps(&self, other: &Self) -> bool {
        self.0.iter().zip(&other.0).all(|(one, two)| one == two)
    }
}
impl fmt::Display for Path {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0.join(" "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path(text: &str) -> Path {
        Path::read(text).unwrap()
    }

    #[test]
    fn a_path_is_words_a_person_can_type() {
        for text in ["acme", "docs validate", "a b c d e f g h", "list-tasks"] {
            assert_eq!(path(text).to_string(), text);
        }
        for text in [
            "",
            " ",
            "a  b",
            " a",
            "a ",
            "A",
            "-a",
            "a --b",
            "a\tb",
            "a b c d e f g h i",
        ] {
            assert!(Path::read(text).is_err(), "{text:?}");
        }
        let saved = serde_json::to_string(&path("docs validate")).unwrap();
        assert_eq!(saved, r#"["docs","validate"]"#);
        assert!(serde_json::from_str::<Path>(r#"["docs","--yes"]"#).is_err());
        assert!(serde_json::from_str::<Path>("[]").is_err());
    }

    #[test]
    fn a_dot_or_a_slash_makes_a_first_word_a_file() {
        for (word, unix, windows) in [
            ("orders.obi.json", true, true),
            ("./orders", true, true),
            ("api/orders", true, true),
            ("/orders", true, true),
            (".", true, true),
            ("..", true, true),
            ("~/orders", true, true),
            ("https://a.test/x", true, true),
            (r"api\orders", false, true),
            (r"\\computer\share\orders", false, true),
            (r"C:\orders", false, true),
            ("C:orders", false, true),
            ("c:orders", false, true),
            ("C:/orders.obi.json", true, true),
            ("orders", false, false),
            ("validate", false, false),
            ("ab:orders", false, false),
            ("1:orders", false, false),
            ("", false, false),
            ("-", false, false),
            ("--x.y", false, false),
            ("-C:x", false, false),
            ("interface:orders", false, false),
            ("interface:orders.obi", false, false),
        ] {
            assert_eq!(is_file_on(word, false), unix, "{word}");
            assert_eq!(is_file_on(word, true), windows, "{word} on Windows");
        }
        // No command of ob is one, so none is hidden.
        for command in crate::commands::root().get_subcommands() {
            assert!(!is_file_on(command.get_name(), true));
        }
    }

    #[test]
    fn a_path_overlaps_itself_and_what_is_above_or_below_it() {
        for (one, two, overlap) in [
            ("docs", "docs", true),
            ("docs", "docs validate", true),
            ("docs validate", "docs validate all", true),
            ("docs validate", "docs format", false),
            ("docs", "doc", false),
            ("a docs", "docs", false),
        ] {
            assert_eq!(path(one).overlaps(&path(two)), overlap, "{one}, {two}");
            assert_eq!(path(two).overlaps(&path(one)), overlap, "{two}, {one}");
        }
    }

    /// The words are written out again on purpose, so that a longer list needs a
    /// second change, here, where it says why not.
    #[test]
    fn ob_takes_no_further_word_from_a_person() {
        let always = [
            "init",
            "show",
            "validate",
            "compat",
            "merge",
            "bundle",
            "fmt",
            "source",
            "invoke",
            "context",
            "kind",
            "delegate",
            "runtime",
            "completion",
            "help",
        ];
        assert_eq!(
            FIXED[..],
            always[..],
            "FIXED must stay as it is, also when ob gains a command. A word in it takes that \
             command from everyone who has already given it to a registered interface. A new \
             command needs no entry: no new path can start with it. Where a path is already \
             there, the command yields to it, or ob runs neither, as with describe."
        );
    }

    /// The commands are the real ones, so one that ob gains is refused to a
    /// new path too, and only that.
    #[test]
    fn no_path_starts_with_a_command_of_ob() {
        let root = crate::commands::root();
        let mut count = 0;
        for command in root.get_subcommands() {
            for word in std::iter::once(command.get_name()).chain(command.get_all_aliases()) {
                assert!(path(word).reserved(), "{word}");
                assert!(path(&format!("{word} more")).reserved(), "{word}");
                count += 1;
            }
        }
        assert!(count >= FIXED.len(), "{count}");
        for word in FIXED {
            assert!(root.find_subcommand(word).is_some(), "{word}");
        }
        for word in KEPT {
            assert!(path(word).reserved() && !fixed(word), "{word}");
        }
        assert!(path("ob-documents check").reserved());
        for text in ["acme", "docs validate", "status", "acme login"] {
            assert!(!path(text).reserved(), "{text}");
        }
    }
}
