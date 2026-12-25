//! Text used in reports by both the CLI and its kind providers.
use std::{borrow::Cow, fmt::Write};

/// The help topic that gives ob's document admission limits.
pub const DOCUMENT_LIMIT_HINT: &str = "ob help documents gives the limits";

/// A URL without the parts that can hold a secret, as the fetcher gives a
/// URL it refuses: its userinfo (`user:password@`), its query and its
/// fragment, unescaped, for a report's exact string.
pub fn uncredentialed(url: &str) -> Cow<'_, str> {
    let url = url.split(['?', '#']).next().unwrap_or(url);
    // A server reference can begin with an authority and inherit its scheme.
    let authority_start = if url.starts_with("//") {
        Some(2)
    } else {
        url.find("://")
            .filter(|&index| !url[..index].contains('/'))
            .map(|index| index + 3)
    };
    if let Some(start) = authority_start {
        let (prefix, rest) = url.split_at(start);
        let authority = &rest[..rest.find('/').unwrap_or(rest.len())];
        if let Some(at) = authority.rfind('@') {
            return Cow::Owned(format!("{prefix}{}", &rest[at + 1..]));
        }
    }
    Cow::Borrowed(url)
}

/// A JSON string token: the form ob also uses to quote a name or value from a
/// document in a message, so control characters never reach the terminal raw.
pub fn quoted(value: &str) -> String {
    let mut text = String::with_capacity(value.len() + 2);
    text.push('"');
    for c in value.chars() {
        match c {
            '"' => text.push_str("\\\""),
            '\\' => text.push_str("\\\\"),
            '\n' => text.push_str("\\n"),
            '\r' => text.push_str("\\r"),
            '\t' => text.push_str("\\t"),
            c if needs_escape(c) => escape(&mut text, c),
            c => text.push(c),
        }
    }
    text.push('"');
    text
}

/// [quoted], or for a long name its beginning and how long it is. That is
/// said outside the quotes, where the name's author cannot write.
pub fn excerpt(name: &str) -> String {
    beginning(name, 120, quoted)
}
/// The same for an address, whose host is never cut.
pub fn address_excerpt(address: &str) -> String {
    beginning(address, 300, quoted)
}
/// The same for text that has its own quotes, such as a JSON value.
pub fn cut(text: &str) -> String {
    beginning(text, 200, |text| visible(text).into_owned())
}
/// As much of `text` as fits, by what is shown of it: an escape is up to
/// twelve characters.
fn beginning(text: &str, most: usize, show: impl Fn(&str) -> String) -> String {
    let around = show("").chars().count();
    let mut room = most;
    for (at, c) in text.char_indices() {
        let taken = show(c.encode_utf8(&mut [0; 4])).chars().count() - around;
        let Some(left) = room.checked_sub(taken) else {
            let length = grouped(text.chars().count());
            return format!("{}... ({length} characters)", show(&text[..at]));
        };
        room = left;
    }
    show(text)
}
/// A line that can be read at once, of one whose parts are escaped already.
pub fn short_line(line: &str) -> Cow<'_, str> {
    const LINE: usize = 500;
    match line.char_indices().nth(LINE) {
        Some((end, _)) => {
            let left = grouped(line[end..].chars().count());
            Cow::Owned(format!("{}... ({left} more characters)", &line[..end]))
        }
        None => Cow::Borrowed(line),
    }
}

/// `c` as a JSON string escapes it: `\u202e`, or two surrogates.
pub fn escape(out: &mut String, c: char) {
    for unit in c.encode_utf16(&mut [0; 2]) {
        let _ = write!(out, "\\u{unit:04x}");
    }
}

/// What a terminal would not show as it is (choice 77).
pub use ob_expose::unseen as needs_escape;

/// Display a URL as every message and hint ob prints gives it:
/// [uncredentialed], with control characters escaped.
pub fn public_url(url: &str) -> Cow<'_, str> {
    match uncredentialed(url) {
        Cow::Borrowed(url) => visible(url),
        Cow::Owned(url) => Cow::Owned(visible(&url).into_owned()),
    }
}

/// A resource URI for display, with query names and separators preserved.
pub fn resource_url(uri: &str) -> Cow<'_, str> {
    match without_values(uri.split('#').next().unwrap_or(uri)) {
        Cow::Borrowed(uri) => visible(uri),
        Cow::Owned(uri) => Cow::Owned(visible(&uri).into_owned()),
    }
}

/// A URI without a fragment: its userinfo removed, and the values of its query
/// masked.
fn without_values(resource: &str) -> Cow<'_, str> {
    let Some((base, query)) = resource.split_once('?') else {
        return uncredentialed(resource);
    };
    let mut shown = uncredentialed(base).into_owned();
    shown.push('?');
    for part in query.split_inclusive(['&', ';']) {
        let pair = part.strip_suffix(['&', ';']).unwrap_or(part);
        if let Some((name, value)) = pair.split_once('=') {
            shown.push_str(name);
            shown.push('=');
            if !value.is_empty() {
                shown.push_str("<masked>");
            }
        } else if !pair.is_empty() {
            shown.push_str("<masked>");
        }
        shown.push_str(&part[pair.len()..]);
    }
    Cow::Owned(shown)
}

/// The name of a login, for a person to read. OpenAPI 3.2 lets it be a URI
/// (OA32-022). That is shown without its userinfo and with the values of its
/// query masked. Its path and fragment stay, so that two logins of one host can
/// be told apart. A program gets the exact name, and never this one. Borrowed
/// where nothing is left out. Control characters are not escaped.
pub fn login_name(name: &str) -> Cow<'_, str> {
    let (address, fragment) = match name.split_once('#') {
        Some((address, fragment)) => (address, Some(fragment)),
        None => (name, None),
    };
    let mut shown = without_values(address).into_owned();
    // An authority that a browser reads and this does not find is left out whole.
    if let Some(origin) = member_without_userinfo(&shown) {
        shown = origin;
    }
    if shown == address && member_without_userinfo(name).is_none() {
        return name.into();
    }
    if let Some(fragment) = fragment {
        shown.push('#');
        shown.push_str(fragment);
    }
    // Text that is no URI can still have one with userinfo further on.
    member_without_userinfo(&shown).unwrap_or(shown).into()
}

/// A mark for each of several names that a person would read as the same one,
/// such as two logins whose URIs differ only in the values of a query. It says
/// nothing of what differs: " (1 of 2)" counts the exact names in the order in
/// which the question or list has them. All of them are given at once.
pub struct Alike<T>(std::collections::BTreeMap<T, String>);
impl<T: Ord + Copy> Alike<T> {
    /// Each exact name with how it is shown.
    pub fn of(names: impl IntoIterator<Item = (T, String)>) -> Self {
        let mut groups = std::collections::BTreeMap::<_, Vec<T>>::new();
        let mut met = std::collections::BTreeSet::new();
        for (name, shown) in names {
            if met.insert(name) {
                groups.entry(shown).or_default().push(name);
            }
        }
        let marks = groups.values().filter(|group| group.len() > 1);
        let marks = marks.flat_map(|group| {
            let of = grouped(group.len());
            let mark = move |n: usize| format!(" ({} of {of})", grouped(n + 1));
            (group.iter().enumerate()).map(move |(n, name)| (*name, mark(n)))
        });
        Self(marks.collect())
    }
    /// What to write after the shown name, outside its quotes. Empty where no
    /// other looks the same.
    pub fn mark(&self, name: T) -> &str {
        self.0.get(&name).map_or("", String::as_str)
    }
}
impl<'a> Alike<&'a str> {
    /// Logins, as [login_name] shows them.
    pub fn logins(names: impl IntoIterator<Item = &'a str>) -> Self {
        let shown = |name| (name, login_name(name).into_owned());
        Self::of(names.into_iter().map(shown))
    }
}

#[test]
fn logins_that_look_the_same_are_told_apart() {
    let [one, two, user, other] = [
        "https://docs.test/a?key=1#k",
        "https://docs.test/a?key=2#k",
        "https://u:pw@docs.test/a?key=2#k",
        "https://docs.test/a?key=1#other",
    ];
    // One that is named twice is one, and the order given is that of the list.
    let alike = Alike::logins([two, one, other, user, two]);
    let marks = [one, two, user, other].map(|name| alike.mark(name));
    assert_eq!(marks, [" (2 of 3)", " (1 of 3)", " (3 of 3)", ""]);
    // A name that is shown whole can look like one that is not.
    let alike = Alike::logins(["https://docs.test/a", "https://u:pw@docs.test/a"]);
    assert_eq!(alike.mark("https://docs.test/a"), " (1 of 2)");
    assert_eq!(Alike::logins(["a", "b", "a"]).mark("a"), "");
}

#[test]
fn a_login_named_by_a_uri_is_shown_without_what_can_hold_a_secret() {
    for (name, shown) in [
        (
            "https://u:pw@docs.test/a.json?key=pw&b=#/c/k",
            "https://docs.test/a.json?key=<masked>&b=#/c/k",
        ),
        ("//u:pw@docs.test/a.json", "//docs.test/a.json"),
        ("a.json?pw#k", "a.json?<masked>#k"),
        // Browsers read an authority here too.
        ("https:/u:pw@docs.test/a#k", "https://docs.test#k"),
        ("see #https://u:pw@docs.test", "<URL>"),
    ] {
        assert_eq!(login_name(name), shown);
    }
    for name in [
        "Key/~",
        "me@home",
        "https://docs.test/a.json#/c/k",
        "https://docs.test/a.json#me@home",
        "why?",
        "",
    ] {
        assert!(matches!(login_name(name), Cow::Borrowed(_)), "{name}");
    }
}

#[test]
fn resource_urls_hide_values_and_keep_query_names() {
    assert_eq!(
        resource_url(
            "https://user:pass@files.test/{name}/a@b?section=one;token=two&bare&empty=#item"
        ),
        "https://files.test/{name}/a@b?section=<masked>;token=<masked>&<masked>&empty="
    );
    assert_eq!(resource_url("//u:p@files.test/a#item"), "//files.test/a");
    assert_eq!(
        resource_url("path/{name}/https://a@b%3Fkey=value"),
        "path/{name}/https://a@b%3Fkey=value"
    );
    assert_eq!(resource_url("parts.yaml?"), "parts.yaml?");
}

/// Group public resource names and cap the list by the number of resources shown.
pub fn resource_lines(resources: &[String], cap: Option<(usize, &str)>) -> Vec<String> {
    let mut groups = std::collections::BTreeMap::<_, usize>::new();
    for uri in resources {
        *groups.entry(resource_url(uri)).or_default() += 1;
    }
    let mut shown = 0;
    let mut lines = Vec::new();
    for (label, count) in groups {
        if let Some((limit, suffix)) = cap
            && resources.len() > limit + 1
            && shown >= limit
        {
            lines.push(format!(
                "and {} more resources{suffix}",
                resources.len() - shown
            ));
            break;
        }
        lines.push(if count == 1 {
            label.into_owned()
        } else {
            format!("{label} ({count} resources)")
        });
        shown += count;
    }
    lines
}

/// A URL in a command a hint gives: quoted for the shell, or the
/// placeholder `'<url>'` for one whose query or fragment messages hide, as
/// every hint that repeats a URL has it.
pub fn hint_url(url: &str) -> Cow<'_, str> {
    if public_url(url) == url {
        shell(url)
    } else {
        Cow::Borrowed("'<url>'")
    }
}

/// An argument quoted where it needs it, for the shell a person types ob's
/// suggestions into: a POSIX shell, and on Windows PowerShell, the shell
/// it opens and one `ob completion` serves.
pub fn shell(argument: &str) -> Cow<'_, str> {
    if cfg!(windows) {
        powershell(argument)
    } else {
        posix(argument)
    }
}

/// An argument quoted for a POSIX shell where it needs it.
pub fn posix(argument: &str) -> Cow<'_, str> {
    if argument.chars().any(needs_escape) {
        // POSIX dollar-single-quotes keep control bytes out of the command
        // text, including a trailing newline in the argument.
        let mut word = String::from("$'");
        for byte in argument.bytes() {
            match byte {
                b'\'' | b'\\' => {
                    word.push('\\');
                    word.push(byte as char);
                }
                0x20..=0x7e => word.push(byte as char),
                _ => {
                    let _ = write!(word, "\\{byte:03o}");
                }
            }
        }
        word.push('\'');
        return Cow::Owned(word);
    }
    let plain = !argument.is_empty()
        && argument
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-./:@%+=,".contains(&b));
    if plain {
        Cow::Borrowed(argument)
    } else {
        Cow::Owned(format!("'{}'", argument.replace('\'', r"'\''")))
    }
}

/// An argument quoted for PowerShell where it needs it. A backslash is a
/// path's separator there and plain, as is the tilde of a short name such
/// as `RUNNER~1`; a leading `@` would splat a variable, a leading `~` name a
/// home directory and a comma make a list, so they are quoted. Single quotes
/// keep the rest as it is, a quote doubled, and PowerShell reads the
/// typographic single quotes as quotes too.
pub fn powershell(argument: &str) -> Cow<'_, str> {
    if argument.chars().any(needs_escape) {
        // Double quotes, in which a subexpression gives each UTF-16 unit of a
        // control character, in every PowerShell version; a backtick escapes
        // what would otherwise end or expand the string.
        let mut word = String::from("\"");
        for c in argument.chars() {
            if needs_escape(c) {
                for unit in c.encode_utf16(&mut [0; 2]) {
                    let _ = write!(word, "$([char]0x{unit:04x})");
                }
                continue;
            }
            if matches!(c, '`' | '$' | '"' | '\u{201c}' | '\u{201d}' | '\u{201e}') {
                word.push('`');
            }
            word.push(c);
        }
        word.push('"');
        return Cow::Owned(word);
    }
    let plain = !argument.is_empty()
        && !argument.starts_with(['@', '~'])
        && argument
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-./:\\@~%+=".contains(&b));
    if plain {
        return Cow::Borrowed(argument);
    }
    let mut word = String::from("'");
    for c in argument.chars() {
        if matches!(c, '\'' | '\u{2018}' | '\u{2019}' | '\u{201a}' | '\u{201b}') {
            word.push(c);
        }
        word.push(c);
    }
    word.push('\'');
    Cow::Owned(word)
}

/// Text from a document, with control characters escaped so one finding stays
/// one line and nothing reaches the terminal raw.
pub fn visible(text: &str) -> Cow<'_, str> {
    if !text.chars().any(needs_escape) {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if needs_escape(c) {
            escape(&mut out, c);
        } else {
            out.push(c);
        }
    }
    Cow::Owned(out)
}

/// A count with its thousands grouped: 1,000,000.
pub fn grouped(n: usize) -> String {
    let digits = n.to_string();
    let mut text = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            text.push(',');
        }
        text.push(digit);
    }
    text
}

pub fn is_url(argument: &str) -> bool {
    let lower = argument.get(..8).unwrap_or(argument).to_ascii_lowercase();
    lower.starts_with("https://") || lower.starts_with("http://")
}

/// A public label for a member name containing URL userinfo.
pub fn member_without_userinfo(name: &str) -> Option<String> {
    if !name.contains('@') {
        return None;
    }
    let name = name.trim();
    let relative = name.starts_with("//");
    let url = if relative {
        url::Url::parse(&format!("https:{name}"))
    } else {
        url::Url::parse(name)
    };
    if let Ok(url) = url
        && (!url.username().is_empty() || url.password().is_some())
    {
        let origin = url.origin();
        return Some(if relative {
            format!(
                "//{}",
                &url[url::Position::BeforeHost..url::Position::AfterPort]
            )
        } else if origin.is_tuple() {
            origin.ascii_serialization()
        } else {
            format!(
                "{}://{}",
                url.scheme(),
                &url[url::Position::BeforeHost..url::Position::AfterPort]
            )
        });
    }
    // A name can contain a URL with userinfo even when it is not itself a URL.
    let authority_has_userinfo = |rest: &str| {
        rest.split(['/', '?', '#'])
            .next()
            .is_some_and(|authority| authority.contains('@'))
    };
    (name.strip_prefix("//").is_some_and(authority_has_userinfo)
        || name
            .match_indices("://")
            .any(|(at, separator)| authority_has_userinfo(&name[at + separator.len()..])))
    .then(|| "<URL>".into())
}

/// A name or a reference from a document, as a message gives it: without the
/// userinfo of a URL in it, which can hold a password.
pub fn without_userinfo(name: &str) -> Cow<'_, str> {
    match member_without_userinfo(name) {
        Some(public) => Cow::Owned(format!("{public} [userinfo removed]")),
        None => Cow::Borrowed(name),
    }
}

/// Names joined as prose with `conjunction`: `a`, `a and b`, `a, b and c`.
pub fn series<S: AsRef<str>>(names: &[S], conjunction: &str) -> String {
    match names {
        [] => String::new(),
        [one] => one.as_ref().to_owned(),
        [rest @ .., last] => {
            let rest: Vec<&str> = rest.iter().map(AsRef::as_ref).collect();
            format!("{} {conjunction} {}", rest.join(", "), last.as_ref())
        }
    }
}
