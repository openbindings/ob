//! The shape of a shortcut word.

pub(in crate::install) const LONGEST: usize = 64;

/// Whether a text is shaped as a name is.
pub(in crate::install) fn shaped(name: &str) -> bool {
    name.len() <= LONGEST
        && name.starts_with(|c: char| c.is_ascii_lowercase())
        && (name.bytes()).all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Whether ob keeps a word back for what may come with it later.
pub(super) fn kept(word: &str) -> bool {
    word.starts_with("ob-") || word == "runtime"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_lowercase_words() {
        for name in ["a", "acme", "acme-2", "a-", &"a".repeat(64)] {
            assert!(shaped(name), "{name}");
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
            assert!(!shaped(name), "{name}");
        }
    }
}
