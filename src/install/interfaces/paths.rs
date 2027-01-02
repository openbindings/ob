//! Recognition of file arguments and reserved shortcut words.
use super::names;
const FIXED: [&str; 14] = [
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
    "completion",
    "help",
];
/// Words that people would take for ob's own, so no new path starts with one.
/// A path that an interface already has stays and goes first.
// A retired built-in must not become the target of an old scripted call.
const KEPT: [&str; 11] = [
    "delegate", "login", "logout", "auth", "account", "update", "upgrade", "install", "trust",
    "config", "version",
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
}

/// Whether ob keeps a first word back that need be no command of its own.
pub(in crate::install) fn kept(word: &str) -> bool {
    KEPT.contains(&word) || names::kept(word)
}

#[cfg(test)]
mod tests {
    use super::*;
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
            ("interface:orders.obi", true, true),
        ] {
            assert_eq!(is_file_on(word, false), unix, "{word}");
            assert_eq!(is_file_on(word, true), windows, "{word} on Windows");
        }
        // No command of ob is one, so none is hidden.
        for command in crate::commands::root().get_subcommands() {
            assert!(!is_file_on(command.get_name(), true));
        }
    }
}
