//! How a name in the document is spelled on a command line.
use std::collections::BTreeMap;

/// Names at the top of an input that the host keeps.
const HOST: [&str; 2] = ["help", "input"];

/// `listTasks` as `list-tasks`: a hyphen where a capital follows a small letter, and no
/// capitals. Only the letters A to Z count, so every host gives the same spelling.
pub(crate) fn spelled(exact: &str) -> String {
    let mut name = String::with_capacity(exact.len() + 4);
    let mut before = ' ';
    for c in exact.chars() {
        if c.is_ascii_uppercase() && before.is_ascii_lowercase() {
            name.push('-');
        }
        name.push(c.to_ascii_lowercase());
        before = c;
    }
    name
}
/// The spelling of each name. One that another of them has too, or that `kept` holds, is not
/// used: every name that would share it stays exact. Each item is a name and its aliases.
pub(crate) fn shown<'a>(
    names: impl Iterator<Item = (&'a str, &'a [String])> + Clone,
    kept: &[&str],
) -> Vec<String> {
    let mut holders: BTreeMap<String, (usize, bool)> = BTreeMap::new();
    for (at, (exact, aliases)) in names.clone().enumerate() {
        let own = [exact.to_owned(), spelled(exact)];
        for name in own.into_iter().chain(aliases.iter().cloned()) {
            let holder = holders.entry(name).or_insert((at, false));
            holder.1 |= holder.0 != at;
        }
    }
    names
        .map(|(exact, _)| {
            let name = spelled(exact);
            match holders[&name].1 || kept.contains(&name.as_str()) {
                true => exact.to_owned(),
                false => name,
            }
        })
        .collect()
}
/// The spellings of the members of one object.
pub(crate) fn members<T>(members: &[(String, T)], top: bool) -> Vec<String> {
    let kept: &[&str] = if top { &HOST } else { &[] };
    shown(
        members.iter().map(|(name, _)| (name.as_str(), &[][..])),
        kept,
    )
}
/// A name without the differences that are easy to get wrong.
pub(crate) fn folded(name: &str) -> String {
    let kept = name.chars().filter(|c| !"-_.".contains(*c));
    kept.map(|c| c.to_ascii_lowercase()).collect()
}
/// Whether a terminal would not show this character as it is: a line break, a part of an escape
/// sequence, or a mark that is invisible or changes the direction of text. The joiners U+200C and
/// U+200D are text, which Persian, Hindi and emoji use.
pub fn unseen(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{61c}' | '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{feff}'
            | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{e0000}'..='\u{e007f}')
}
/// Whether a terminal shows this text as it is.
pub(crate) fn plain(text: &str) -> bool {
    !text.chars().any(unseen)
}
/// Whether no shell reads anything into this text, even one that is given it as code, as bash's
/// `compgen -W` is. Any other word works when it is typed, but is never suggested.
pub(crate) fn inert(text: &str) -> bool {
    let own = |c: char| c.is_ascii_alphanumeric() || "-_./:@%+,".contains(c);
    // fish puts the number of its process in place of this one.
    text.chars().all(own) && text != "%self"
}
/// Whether a member's name can be part of an option's.
pub(crate) fn nameable(name: &str, top: bool) -> bool {
    !name.is_empty()
        && plain(name)
        && !name
            .chars()
            .any(|c| c == '.' || c == '=' || c.is_whitespace())
        && !(top && HOST.contains(&name))
}
