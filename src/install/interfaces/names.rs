//! The names ob takes for an interface: lowercase words, so that one is the
//! same file on every system. A name is no command, so ob's own words are
//! free: `interface:` always stands before it.

pub(in crate::install) const LONGEST: usize = 64;

/// Whether a text is shaped as a name is.
pub(in crate::install) fn shaped(name: &str) -> bool {
    name.len() <= LONGEST
        && name.starts_with(|c: char| c.is_ascii_lowercase())
        && (name.bytes()).all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Why ob registers no interface under `name`; None where it may.
pub(super) fn refusal(name: &str) -> Option<String> {
    if !shaped(name) {
        return Some(format!(
            "a registered interface's name is up to {LONGEST} lowercase letters, digits and hyphens, and starts with a letter, not {}",
            crate::json::quoted(name)
        ));
    }
    if device(name) {
        return Some(format!("Windows keeps the name {name} for a device"));
    }
    kept(name).then(|| format!("ob keeps the name {name} for itself"))
}
/// Whether ob keeps a word back for what may come with it later.
pub(super) fn kept(word: &str) -> bool {
    word.starts_with("ob-") || word == "runtime"
}

/// Windows opens a device for a file of one of these names, whatever its
/// extension.
fn device(name: &str) -> bool {
    matches!(name, "con" | "prn" | "aux" | "nul")
        || (name.strip_prefix("com").or(name.strip_prefix("lpt")))
            .is_some_and(|rest| rest.len() == 1 && rest.as_bytes()[0].is_ascii_digit())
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
        for name in ["runtime", "ob-documents", "ob-"] {
            assert!(refusal(name).unwrap().contains("for itself"), "{name}");
        }
        assert_eq!(refusal("ob"), None);
        assert_eq!(refusal("com"), None);
        assert_eq!(refusal("com10"), None);
        // A name is no command, so one of ob's is as good as another.
        assert_eq!(refusal("context"), None);
    }
}
