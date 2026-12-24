//! The names ob takes for an application: lowercase words, so that one is the
//! same file on every system and reads as a command does, and none that ob
//! uses itself.

const LONGEST: usize = 64;

/// Whether a text is shaped as a name is.
pub(super) fn shaped(name: &str) -> bool {
    name.len() <= LONGEST
        && name.starts_with(|c: char| c.is_ascii_lowercase())
        && (name.bytes()).all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Why ob registers no application under `name`; None where it may.
pub(super) fn refusal(name: &str) -> Option<String> {
    if !shaped(name) {
        return Some(format!(
            "an application's name is up to {LONGEST} lowercase letters, digits and hyphens, and starts with a letter, not {}",
            crate::json::quoted(name)
        ));
    }
    if device(name) {
        return Some(format!("Windows keeps the name {name} for a device"));
    }
    taken(name).then(|| format!("{name} is a word ob uses itself"))
}

/// Windows opens a device for a file of one of these names, whatever its
/// extension.
fn device(name: &str) -> bool {
    matches!(name, "con" | "prn" | "aux" | "nul")
        || (name.strip_prefix("com").or(name.strip_prefix("lpt")))
            .is_some_and(|rest| rest.len() == 1 && rest.as_bytes()[0].is_ascii_digit())
}

/// Whether ob uses the word as a command or one it had, as a help topic, or
/// to name what comes with it.
fn taken(name: &str) -> bool {
    matches!(name, "app" | "toolkit")
        || crate::commands::topic(name).is_some()
        || (crate::REMOVED.iter()).any(|(words, _)| words.split(' ').next() == Some(name))
        || (crate::commands::root().get_subcommands()).any(|command| {
            command.get_name() == name || command.get_all_aliases().any(|a| a == name)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_lowercase_words() {
        for name in ["a", "acme", "acme-2", "a-", &"a".repeat(64)] {
            assert_eq!(refusal(name), None, "{name}");
        }
        for name in [
            "",
            "-",
            "2nd",
            "-a",
            "Acme",
            "a.b",
            "a/b",
            "a b",
            "a:b",
            "é",
            "a_b",
            "..",
            &"a".repeat(65),
        ] {
            assert!(refusal(name).unwrap().contains("lowercase"), "{name}");
        }
        for name in ["con", "nul", "com1", "lpt0"] {
            assert!(refusal(name).unwrap().contains("Windows"), "{name}");
        }
        assert_eq!(refusal("com"), None);
        assert_eq!(refusal("com10"), None);
    }

    /// The words are the tables' own, so a word ob gains is refused too.
    #[test]
    fn no_word_ob_uses_names_an_application() {
        let root = crate::commands::root();
        let commands = root.get_subcommands().map(|c| c.get_name().to_owned());
        let removed =
            (crate::REMOVED.iter()).map(|(words, _)| words.split(' ').next().unwrap().to_owned());
        let more = ["runtime", "toolkit", "app", "help", "exit-codes"].map(str::to_owned);
        let mut count = 0;
        for word in commands.chain(removed).chain(more) {
            assert!(refusal(&word).is_some(), "{word}");
            count += 1;
        }
        assert!(count > 50, "{count}");
    }
}
