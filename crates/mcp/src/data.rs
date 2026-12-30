//! Source and binding data. A conformant document has already excluded repeated member names and
//! unpaired surrogates (OBI-01). The request form is read in [`crate::request`].
use crate::{
    Revision,
    request::{Emit, Shared, Task, shared},
    schema::is_object,
};
use openbindings::{JsonRef, JsonValue};
use std::{collections::BTreeSet, net::Ipv6Addr};

/// The extension of 2026-07-28 for tasks.
pub(crate) const TASKS: &str = "io.modelcontextprotocol/tasks";

/// Why data cannot be used. The caller sees only which data it was.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BadData {
    /// The kind does not define this source data.
    Source,
    /// The kind does not define this binding data.
    Binding,
    /// Valid data that this implementation cannot carry out. A limit and no rule.
    Unsupported,
}

/// The servers that this implementation can name to its connector. A custom transport is valid
/// source data that it refuses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Server {
    Command { command: String, args: Vec<String> },
    Url(String),
}

/// The side that a source describes, and that answers the requests of its bindings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Server,
    Client,
}

#[derive(Clone, Debug)]
pub struct SourceData {
    pub describes: Side,
    /// Always `None` for a client, to which nobody connects. `None` leaves the server to the host.
    pub server: Option<Server>,
    /// Never empty. The newer one comes first, whatever the document's order, which means nothing.
    /// For a followed call `prepare` puts the one first under which this implementation can follow.
    pub revisions: Vec<Revision>,
    /// For a shared session with a choice.
    pub(crate) votes: Option<Votes>,
    /// Environment variable or HTTP field name, then the context member it takes.
    pub context: Vec<(String, String)>,
    /// The same, with a value that stands in the document. Everyone who can read the document can
    /// read it, so nobody has to hide it. No name is in both lists.
    pub fixed: Vec<(String, String)>,
    /// The bindings rely on the state of one 2025-11-25 session.
    pub shared: bool,
}
impl SourceData {
    /// The names whose values come from the caller's context.
    pub(crate) fn names(&self) -> Vec<&str> {
        self.context.iter().map(|(name, _)| &**name).collect()
    }
}

/// Which revision a shared session should have: what the source permits, the newer one first, and
/// for each of its bindings those of them that define it.
#[derive(Clone, Debug)]
pub(crate) struct Votes {
    pub permitted: Vec<Revision>,
    pub each: Vec<Vec<Revision>>,
}
impl Votes {
    /// The permitted revisions, the one first that defines more bindings.
    pub fn order(&self, server: &Server) -> Vec<Revision> {
        // There such a binding goes by itself.
        let is_address = matches!(server, Server::Url(_));
        let counts = |vote: &&Vec<Revision>| !is_address || **vote != [Revision::Modern2026];
        let votes = |revision: &Revision| {
            self.each.iter().filter(counts).filter(|vote| vote.contains(revision)).count()
        };
        let mut order = self.permitted.clone();
        // The sort is stable, so the newer one stays first when they are equal.
        order.sort_by_key(|revision| std::cmp::Reverse(votes(revision)));
        order
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Input {
    Arguments,
    Member(String),
    None,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Output {
    Structured,
    Member(String),
    Text,
    Result,
    None,
}

#[derive(Clone, Debug)]
pub struct BindingData {
    pub tool: String,
    pub input: Input,
    pub output: Output,
    /// `Mcp-Param-` name, then a JSON Pointer into the arguments.
    pub parameter_headers: Vec<(String, String)>,
    /// `"errors": "include"`.
    pub include_errors: bool,
    /// Notifications that are outputs.
    pub emit: Vec<Emit>,
    /// Whether and how the call becomes a task.
    pub task: Option<Task>,
}

pub(crate) fn text(value: JsonRef<'_>) -> Option<String> {
    value.as_str().map(|text| text.into_owned())
}

/// Whether a member of the kind's own objects says something to people or tools and nothing to the
/// kind. In a map such a name is an entry like any other.
pub(crate) fn is_ignored(name: &str) -> bool {
    name.starts_with("x-")
}

fn all_names(value: JsonRef<'_>, is_known: impl Fn(&str) -> bool) -> bool {
    value.members().is_some_and(|mut members| {
        members.all(|member| member.name.as_str().is_some_and(|name| is_known(&name)))
    })
}

/// The value is an object of source or binding data, and its members are all among `allowed` or
/// ignored.
pub(crate) fn closed(value: JsonRef<'_>, allowed: &[&str]) -> bool {
    all_names(value, |name| allowed.contains(&name) || is_ignored(name))
}

/// The value is an object whose members are all among `allowed`. For what is not the kind's data.
pub(crate) fn has_only(value: JsonRef<'_>, allowed: &[&str]) -> bool {
    all_names(value, |name| allowed.contains(&name))
}

pub(crate) fn string_map(value: JsonRef<'_>) -> Option<Vec<(String, String)>> {
    value.members()?.map(|member| Some((text(member.name)?, text(member.value)?))).collect()
}

/// Names with the context member that supplies each value, and names with their fixed values.
type Supplied = (Vec<(String, String)>, Vec<(String, String)>);

/// The members of `env` or `headers`: the name of a context member, or `{"value": …}`.
fn supplied(entries: JsonRef<'_>, is_field: bool) -> Option<Supplied> {
    let (mut context, mut fixed) = (Vec::new(), Vec::new());
    for member in entries.members()? {
        let name = text(member.name)?;
        if let Some(from) = text(member.value) {
            context.push((name, from));
            continue;
        }
        let value = member.value.get("value").filter(|_| closed(member.value, &["value"]))?;
        fixed.push((name, text(value).filter(|value| can_carry(value, is_field))?));
    }
    Some((context, fixed))
}

/// Whether an HTTP field can have this value, or else an environment variable. In a field nothing
/// can then begin another one.
pub(crate) fn can_carry(value: &str, is_field: bool) -> bool {
    if is_field {
        value.bytes().all(|byte| byte == b'\t' || (0x20..=0x7e).contains(&byte))
            && value.trim_matches([' ', '\t']) == value
    } else {
        !value.contains('\0')
    }
}

/// HTTP field-name token syntax, `1*tchar`.
pub(crate) fn is_token(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte))
}

/// No two names are equal when compared without case.
pub(crate) fn distinct_without_case<'a>(names: impl Iterator<Item = &'a str>) -> bool {
    let mut seen = BTreeSet::new();
    names.map(str::to_ascii_lowercase).all(|name| seen.insert(name))
}

/// Whether this part of a URI holds only letters, digits, escapes, the marks that may stand in
/// every part (RFC 3986, unreserved and sub-delims) and these others.
pub(crate) fn is_uri_text(text: &str, others: &[u8]) -> bool {
    let bytes = text.as_bytes();
    let digit = |byte: Option<&u8>| byte.is_some_and(u8::is_ascii_hexdigit);
    bytes.iter().enumerate().all(|(at, byte)| match byte {
        b'%' => digit(bytes.get(at + 1)) && digit(bytes.get(at + 2)),
        _ => {
            byte.is_ascii_alphanumeric()
                || b"-._~!$&'()*+,;=".contains(byte)
                || others.contains(byte)
        }
    })
}

/// Whether this is an absolute URI, as openbindings.md defines that term: with a scheme, and a
/// fragment is permitted. It is judged by RFC 3986 and never mended. The one exception is an
/// address of a later version than 6 in brackets, which is not taken.
pub(crate) fn is_absolute_uri(uri: &str) -> bool {
    let Some((scheme, rest)) = uri.split_once(':') else {
        return false;
    };
    let (rest, fragment) = rest.split_once('#').unwrap_or((rest, ""));
    let (server, target) = match rest.strip_prefix("//") {
        Some(rest) => rest.split_at(rest.find(['/', '?']).unwrap_or(rest.len())),
        None => ("", rest),
    };
    let (user, server) = server.split_once('@').unwrap_or(("", server));
    let (is_named, port) = match server.strip_prefix('[').and_then(|rest| rest.split_once(']')) {
        Some((address, port)) => (address.parse::<Ipv6Addr>().is_ok(), port),
        None => {
            let (name, port) = server.split_at(server.find(':').unwrap_or(server.len()));
            (is_uri_text(name, b""), port)
        }
    };
    let is_port = |port: &str| port.bytes().all(|byte| byte.is_ascii_digit());
    scheme.starts_with(|first: char| first.is_ascii_alphabetic())
        && scheme.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"+-.".contains(&byte))
        && is_uri_text(user, b":")
        && is_named
        && (port.is_empty() || port.strip_prefix(':').is_some_and(is_port))
        && is_uri_text(target, b"/?:@")
        && is_uri_text(fragment, b"/?:@")
}

/// Whether a client over HTTP can be given this address: an absolute URI with the scheme `http` or
/// `https` and a server, without user information or a fragment.
fn usable_url(url: &str) -> bool {
    let Some((scheme, rest)) = url.split_once("://") else {
        return false;
    };
    let server = rest.split(['/', '?']).next().unwrap_or_default();
    ["http", "https"].iter().any(|known| scheme.eq_ignore_ascii_case(known))
        && !server.is_empty()
        && !server.starts_with(':')
        && !server.contains('@')
        && !url.contains('#')
        && is_absolute_uri(url)
}

/// Fields that the exchange itself controls. Those beginning with `Mcp-` are too.
const CONTROLLED: [&str; 14] = [
    "accept",
    "connection",
    "content-encoding",
    "content-length",
    "content-type",
    "expect",
    "host",
    "keep-alive",
    "last-event-id",
    "proxy-connection",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
];

fn usable_field(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    is_token(name) && !lower.starts_with("mcp-") && !CONTROLLED.contains(&&*lower)
}

/// One of the three server forms. `Some(None)` is a custom transport.
fn server(server: JsonRef<'_>) -> Option<Option<Server>> {
    match (server.get("command"), server.get("url"), server.get("transport")) {
        (Some(command), None, None) if closed(server, &["command", "args"]) => {
            let args = match server.get("args") {
                None => Vec::new(),
                Some(args) => args.elements()?.map(text).collect::<Option<_>>()?,
            };
            let command = text(command).filter(|command| !command.is_empty())?;
            Some(Some(Server::Command { command, args }))
        }
        (None, Some(url), None) if closed(server, &["url"]) => {
            Some(Some(Server::Url(text(url).filter(|url| usable_url(url))?)))
        }
        (None, None, Some(name)) if closed(server, &["transport", "details"]) => {
            is_absolute_uri(&text(name)?).then_some(None)
        }
        _ => None,
    }
}

/// `{prefix}/{name}`, where the prefix is one or more labels separated by dots. As for a key of
/// `_meta`, the name may be empty (`basic/versioning`, `basic/index`).
pub(crate) fn is_extension_identifier(identifier: &str) -> bool {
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

/// `None` for unusable data, `Some(None)` for valid data beyond this implementation.
fn source(data: JsonRef<'_>) -> Option<Option<SourceData>> {
    let members = [
        "describes",
        "server",
        "revisions",
        "env",
        "headers",
        "context",
        "session",
        "extensions",
        "experimental",
        "capabilities",
    ];
    if !closed(data, &members) {
        return None;
    }
    let describes = match data.get("describes").map(text) {
        None => Side::Server,
        Some(Some(side)) if side == "server" => Side::Server,
        Some(Some(side)) if side == "client" => Side::Client,
        Some(_) => return None,
    };
    let named = data.get("server");
    if describes == Side::Client
        && (named.is_some() || data.get("env").is_some() || data.get("headers").is_some())
    {
        return None;
    }
    // Names for a custom transport's own definition. This client knows no such transport, so it
    // checks the form and refuses the source below.
    if let Some(context) = data.get("context") {
        let custom = named.is_some_and(|named| named.get("transport").is_some());
        if !custom || string_map(context).is_none() {
            return None;
        }
    }
    let mut custom = false;
    let server = match named {
        None => None,
        Some(named) => {
            let server = server(named)?;
            custom = server.is_none();
            server
        }
    };
    let permitted = match data.get("revisions") {
        None => Revision::ALL.to_vec(),
        Some(list) => {
            let mut found = Vec::new();
            for item in list.elements()? {
                let revision = Revision::parse(&item.as_str()?)?;
                if found.contains(&revision) {
                    return None;
                }
                found.push(revision);
            }
            if found.is_empty() {
                return None;
            }
            found
        }
    };
    let newer_first = [Revision::Modern2026, Revision::Legacy2025].into_iter();
    let revisions = newer_first.filter(|revision| permitted.contains(revision)).collect();
    let (context, fixed) = match (&server, data.get("env"), data.get("headers")) {
        (_, None, None) => Supplied::default(),
        (Some(Server::Command { .. }), Some(env), None) => supplied(env, false)?,
        (Some(Server::Url(_)), None, Some(headers)) => supplied(headers, true)?,
        _ => return None,
    };
    let mut names = context.iter().chain(&fixed).map(|(name, _)| &**name);
    let are_usable = match &server {
        Some(Server::Url(_)) => names.clone().all(usable_field) && distinct_without_case(names),
        // An operating system cannot carry these names.
        _ => !names.any(|name| name.is_empty() || name.contains(['=', '\0'])),
    };
    if !are_usable {
        return None;
    }
    let shared = match data.get("session").map(text) {
        None => false,
        Some(Some(word)) if word == "shared" => true,
        Some(_) => return None,
    };
    // What there is. Whether a binding needs any of it, the binding says (`requires`).
    if let Some(experimental) = data.get("experimental")
        && !experimental.members()?.all(|member| is_object(member.value))
    {
        return None;
    }
    if let Some(own) = data.get("capabilities")
        && !own
            .members()?
            .all(|member| member.name.as_str().is_some_and(|name| !is_upstreams(describes, &name)))
    {
        return None;
    }
    if let Some(extensions) = data.get("extensions") {
        let sound = extensions.members()?.all(|member| {
            is_object(member.value)
                && member.name.as_str().is_some_and(|name| is_extension_identifier(&name))
        });
        if !sound {
            return None;
        }
    }
    if custom {
        return Some(None);
    }
    Some(Some(SourceData { describes, server, revisions, votes: None, context, fixed, shared }))
}

/// Read source data. Absent data is unusable: the kind reads an object.
///
/// # Errors
/// [`BadData::Source`] when the kind does not define the data, and [`BadData::Unsupported`] when it
/// is valid and this implementation cannot use it.
pub fn read_source(data: Option<&JsonValue>) -> Result<SourceData, BadData> {
    data.and_then(|data| source(data.view())).ok_or(BadData::Source)?.ok_or(BadData::Unsupported)
}

/// Whether either revision gives this name to a capability of this side.
pub(crate) fn is_upstreams(side: Side, name: &str) -> bool {
    let of_side: &[&str] = match side {
        Side::Server => &["logging", "completions", "prompts", "resources", "tools"],
        Side::Client => &["roots", "sampling", "elicitation"],
    };
    ["experimental", "extensions", "tasks"].iter().chain(of_side).any(|known| *known == name)
}

/// Whether the binding names an extension or a capability that it needs (`requires`). This
/// implementation has none that could stand there, so nobody asks which. `None` when the member is
/// unusable.
pub(crate) fn requires(data: JsonRef<'_>) -> Option<bool> {
    let Some(stated) = data.get("requires") else {
        return Some(false);
    };
    let kinds = ["extensions", "experimental", "capabilities"];
    if !closed(stated, &kinds) || kinds.iter().all(|kind| stated.get(kind).is_none()) {
        return None;
    }
    let extensions = stated.get("extensions");
    let mut others = ["experimental", "capabilities"].iter().filter_map(|kind| stated.get(kind));
    (extensions.is_none_or(|names| names_once(names, is_extension_identifier))
        && others.all(|names| names_once(names, |_| true)))
    .then_some(true)
}

/// Whether this is a nonempty array of usable names, none of them twice.
fn names_once(names: JsonRef<'_>, is_usable: impl Fn(&str) -> bool) -> bool {
    let mut seen = BTreeSet::new();
    let all_new = names.elements().is_some_and(|mut names| {
        names.all(|name| text(name).is_some_and(|name| is_usable(&name) && seen.insert(name)))
    });
    all_new && !seen.is_empty()
}

fn member_choice(choice: JsonRef<'_>) -> Option<String> {
    if closed(choice, &["member"]) { text(choice.get("member")?) } else { None }
}

/// Split an RFC 6901 pointer into decoded tokens. `None` when it is malformed or empty.
pub(crate) fn pointer_tokens(pointer: &str) -> Option<Vec<String>> {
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

/// The `parameterHeaders` member. Absent means none.
pub(crate) fn parameter_headers(data: JsonRef<'_>) -> Option<Vec<(String, String)>> {
    let Some(map) = data.get("parameterHeaders") else {
        return Some(Vec::new());
    };
    let map = string_map(map)?;
    let sound =
        map.iter().all(|(name, pointer)| is_token(name) && pointer_tokens(pointer).is_some());
    (sound && distinct_without_case(map.iter().map(|(name, _)| &**name))).then_some(map)
}

/// The tool form. `None` for unusable data, `Some(None)` for valid data beyond this implementation.
pub(crate) fn tool_form(data: JsonRef<'_>) -> Option<Option<BindingData>> {
    let members =
        ["tool", "input", "output", "parameterHeaders", "errors", "emit", "task", "requires"];
    if !closed(data, &members) {
        return None;
    }
    let shared = shared(data)?;
    let tool = text(data.get("tool")?).filter(|tool| !tool.is_empty())?;
    let input = data.get("input")?;
    let input = match input.as_str().as_deref() {
        Some("arguments") => Input::Arguments,
        Some("none") => Input::None,
        Some(_) => return None,
        None => Input::Member(member_choice(input)?),
    };
    let output = data.get("output")?;
    let output = match output.as_str().as_deref() {
        Some("structured") => Output::Structured,
        Some("text") => Output::Text,
        Some("result") => Output::Result,
        Some("none") => Output::None,
        Some(_) => return None,
        None => Output::Member(member_choice(output)?),
    };
    let parameter_headers = parameter_headers(data)?;
    let Shared { include_errors, emit, task, beyond } = shared;
    let binding =
        BindingData { tool, input, output, parameter_headers, include_errors, emit, task };
    Some((!beyond).then_some(binding))
}

/// Read binding data of the tool form alone. [`crate::request::read_request`] reads every form.
///
/// # Errors
/// As [`crate::request::read_request`], and [`BadData::Binding`] for any other form.
pub fn read_binding(data: Option<&JsonValue>) -> Result<BindingData, BadData> {
    data.and_then(|data| tool_form(data.view()))
        .ok_or(BadData::Binding)?
        .ok_or(BadData::Unsupported)
}
