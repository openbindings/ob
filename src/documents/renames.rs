//! The hint a source rename gives for binding keys that still spell the old
//! source key.
use super::*;
use crate::json;

/// The hint after a rename of the key `old` to `new` leaves binding keys
/// that spell `old`, `stale`, in `doc`: binding keys are names, not
/// references, so they keep it. It gives the ob patch command that renames
/// each one, with `new` where `old` stood (STYLE S6), unless a new key is
/// already another binding's, which the move would replace: then the names
/// are the author's to choose. Operation rename and source rename give it.
pub(crate) fn stale_binding_keys(
    argument: &str,
    doc: &Document,
    stale: &[&str],
    old: &str,
    new: &str,
) -> String {
    let one = stale.len() == 1;
    let listed = |keys: &mut dyn Iterator<Item = &str>| {
        keys.map(text::visible).collect::<Vec<_>>().join(", ")
    };
    let said = format!(
        "binding keys are names, so {} still {} {}",
        listed(&mut stale.iter().copied()),
        if one { "says" } else { "say" },
        text::visible(old),
    );
    let pronoun = if one { "it" } else { "them" };
    let renames: Vec<(&str, String)> = stale
        .iter()
        .map(|&key| (key, key.replacen(old, new, 1)))
        .collect();
    let bindings = doc.value().get("bindings");
    let taken = |to: &str| {
        bindings.and_then(|b| b.get(to)).is_some()
            || renames.iter().filter(|(_, other)| other == to).count() > 1
    };
    if renames.iter().any(|(_, to)| taken(to)) {
        return format!("{said}; change {pronoun} in your editor or with ob patch");
    }
    format!(
        "{said}; to rename {pronoun} to {}:\n    {}",
        listed(&mut renames.iter().map(|(_, to)| to.as_str())),
        renames_command(argument, "bindings", &renames)
    )
}

/// The ob patch command a hint gives to rename members of the root map
/// `map`, each `(from, to)`, as RFC 6902 renames a member: a move, which ob
/// patch applies where the member stands. The patch is the argument itself,
/// as ob patch takes one, so the command runs as copied (STYLE S6).
fn renames_command(argument: &str, map: &str, renames: &[(&str, String)]) -> String {
    let pointer = |key: &str| {
        json::quoted(&format!(
            "/{map}/{}",
            key.replace('~', "~0").replace('/', "~1")
        ))
    };
    let moves: Vec<_> = renames
        .iter()
        .map(|(from, to)| {
            format!(
                r#"{{"op":"move","from":{},"path":{}}}"#,
                pointer(from),
                pointer(to)
            )
        })
        .collect();
    format!(
        "ob patch {} {}",
        text::hint_document(argument),
        text::shell(&format!("[{}]", moves.join(",")))
    )
}
