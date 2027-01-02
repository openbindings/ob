use exact_json_value::JsonRef;
/// The extension of 2026-07-28 for tasks.
pub const TASKS: &str = "io.modelcontextprotocol/tasks";
/// Built-in endpoints. A host can supply a Link directly for another transport.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Server {
    Command { command: String, args: Vec<String> },
    Url(String),
}

/// The peer that answers a request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Server,
    Client,
}
pub fn text(value: JsonRef<'_>) -> Option<String> {
    value.as_str().map(|text| text.into_owned())
}
pub fn all_names(value: JsonRef<'_>, is_known: impl Fn(&str) -> bool) -> bool {
    value.members().is_some_and(|mut members| {
        members.all(|member| member.name.as_str().is_some_and(|name| is_known(&name)))
    })
}
/// The value is an object whose members are all among `allowed`.
pub fn has_only(value: JsonRef<'_>, allowed: &[&str]) -> bool {
    all_names(value, |name| allowed.contains(&name))
}
/// `{prefix}/{name}`, where the prefix is one or more labels separated by dots. As for a key of
/// `_meta`, the name may be empty (`basic/versioning`, `basic/index`).
pub fn is_extension_identifier(identifier: &str) -> bool {
    let ends = |part: &str, first: fn(u8) -> bool| {
        part.bytes().next().is_some_and(first)
            && part.bytes().next_back().is_some_and(|byte| byte.is_ascii_alphanumeric())
    };
    identifier.split_once('/').is_some_and(|(prefix, name)| {
        prefix.split('.').all(|label| {
            ends(label, |byte| byte.is_ascii_alphabetic())
                && label.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        }) && (name.is_empty() || ends(name, |byte| byte.is_ascii_alphanumeric()))
            && name.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte))
    })
}
/// Whether either revision gives this name to a capability of this side.
pub fn is_upstreams(side: Side, name: &str) -> bool {
    let of_side: &[&str] = match side {
        Side::Server => &["logging", "completions", "prompts", "resources", "tools"],
        Side::Client => &["roots", "sampling", "elicitation"],
    };
    ["experimental", "extensions", "tasks"].iter().chain(of_side).any(|known| *known == name)
}
/// Split an RFC 6901 pointer into decoded tokens. `None` when it is malformed or empty.
pub fn pointer_tokens(pointer: &str) -> Option<Vec<String>> {
    pointer
        .strip_prefix('/')?
        .split('/')
        .map(|token| {
            let mut decoded = String::new();
            let mut rest = token.chars();
            while let Some(character) = rest.next() {
                decoded.push(match character {
                    '~' => match rest.next()? {
                        '0' => '~',
                        '1' => '/',
                        _ => return None,
                    },
                    other => other,
                });
            }
            Some(decoded)
        })
        .collect()
}
