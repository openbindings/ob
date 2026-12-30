//! The address of an endpoint, read in one way for every host.
use std::{
    fmt,
    net::{Ipv4Addr, Ipv6Addr},
};

/// An `http` or `https` URL without user information and without a fragment.
#[derive(Clone, PartialEq, Eq)]
pub struct Address {
    /// As it was given, for a host that takes a URL. **`fetch` and other clients that read a URL ask another address for some of these:** they carry
    /// out the steps `.` and `..`, also when a dot is written `%2e`, and encode an apostrophe in a query. The policy was shown this text and not the
    /// other. Such a host has to compare the two and send nothing if they differ.
    pub url: String,
    pub secure: bool,
    /// Without the brackets of an IPv6 address.
    pub host: String,
    pub port: u16,
    /// For the `Host` field.
    pub authority: String,
    /// Path and query.
    pub target: String,
}

impl fmt::Debug for Address {
    /// Without the query, which can hold a key.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Address({})", shown(&self.url))
    }
}

impl Address {
    /// `None` for anything else, and for what no host here can ask: a port above 65535, or a server whose name has an escape. An address
    /// with characters that a URI has to encode is refused and not mended.
    pub fn parse(url: &str) -> Option<Self> {
        let (scheme, rest) = url.split_once("://")?;
        let secure = match scheme.to_ascii_lowercase().as_str() {
            "http" => false,
            "https" => true,
            _ => return None,
        };
        let end = rest.find(['/', '?']).unwrap_or(rest.len());
        let (authority, target) = rest.split_at(end);
        if !is_uri_text(target) {
            return None;
        }
        let (host, port) = match authority.strip_prefix('[') {
            Some(inner) => {
                let (host, port) = inner.split_once(']')?;
                host.parse::<Ipv6Addr>().ok()?;
                (host, if port.is_empty() { None } else { Some(port.strip_prefix(':')?) })
            }
            None => {
                let (host, port) = match authority.split_once(':') {
                    Some((host, port)) => (host, Some(port)),
                    None => (authority, None),
                };
                // This also refuses user information.
                if host.is_empty() || !host.bytes().all(is_plain) {
                    return None;
                }
                (host, port)
            }
        };
        let port = match port.filter(|port| !port.is_empty()) {
            None => [80, 443][usize::from(secure)],
            Some(port) if port.bytes().all(|byte| byte.is_ascii_digit()) => port.parse().ok()?,
            Some(_) => return None,
        };
        let target = if target.starts_with('/') { target.to_owned() } else { format!("/{target}") };
        let (host, authority) = (host.to_owned(), authority.to_owned());
        Some(Self { url: url.to_owned(), secure, host, port, authority, target })
    }

    /// The address that a `Location` names in an answer from here, as section 5.2 of RFC 3986 has it. Its characters are judged before
    /// a step can remove one, and those of a fragment as well, which is never sent.
    pub fn join(&self, reference: &str) -> Option<Self> {
        let (reference, fragment) = reference.split_once('#').unwrap_or((reference, ""));
        if !is_uri_text(fragment) {
            return None;
        }
        let here = format!("{}://{}", self.scheme(), self.authority);
        let (path, query) = split_query(&self.target);
        let first = reference.split(['/', '?']).next().unwrap_or_default();
        let url = if first.contains(':') {
            // A scheme, because no relative path may have a colon there.
            reference.to_owned()
        } else if reference.starts_with("//") {
            format!("{}:{reference}", self.scheme())
        } else if reference.is_empty() || reference.starts_with('?') {
            // Without a path the old one stays as it is, with its steps.
            let query = if reference.is_empty() { query } else { reference };
            return Self::parse(&format!("{here}{path}{query}"));
        } else if reference.starts_with('/') {
            format!("{here}{reference}")
        } else {
            let folder = path.rfind('/').map_or("/", |last| &path[..=last]);
            format!("{here}{folder}{reference}")
        };
        let mut next = Self::parse(&url)?;
        let (path, query) = split_query(&next.target);
        next.target = format!("{}{query}", without_dots(path));
        next.url = format!("{}://{}{}", next.scheme(), next.authority, next.target);
        Some(next)
    }

    fn scheme(&self) -> &'static str {
        if self.secure { "https" } else { "http" }
    }

    /// Whether this names the machine itself or something in its own network, as far as the text tells: such an address, a name without a
    /// dot, or one under `localhost`, `local` or `internal`. Nobody can tell from any other name where it leads.
    pub fn is_inside(&self) -> bool {
        let host = self.host.trim_end_matches('.').to_ascii_lowercase();
        if let Ok(address) = host.parse::<Ipv6Addr>() {
            let own = address.is_loopback() || address.is_unique_local() || address.is_unicast_link_local();
            return own || address.to_ipv4().is_some_and(near);
        }
        if let Ok(address) = host.parse::<Ipv4Addr>() {
            return near(address);
        }
        let last = host.rsplit('.').next().unwrap_or_default();
        // No name ends in a number, so this is an address in a notation such as `127.1`, which some hosts understand.
        let number = last.starts_with(|first: char| first.is_ascii_digit());
        number || !host.contains('.') || matches!(last, "localhost" | "local" | "internal")
    }

    /// Scheme, host and port, in one form for each origin.
    pub fn origin(&self) -> String {
        let scheme = self.scheme();
        match self.host.parse::<Ipv6Addr>() {
            Ok(host) => format!("{scheme}://[{host}]:{}", self.port),
            Err(_) => format!("{scheme}://{}:{}", self.host.to_ascii_lowercase(), self.port),
        }
    }

    /// The same as one writes it, such as `https://a.example`.
    pub fn server(&self) -> String {
        written(&self.origin()).to_owned()
    }
}

/// An origin of [`Address::origin`] without the port that belongs to its scheme.
pub fn written(origin: &str) -> &str {
    let usual = if origin.starts_with("https:") { ":443" } else { ":80" };
    origin.strip_suffix(usual).unwrap_or(origin)
}

/// A URL or a reference as a log may have it: without what follows `?` or `#`.
pub fn shown(url: &str) -> String {
    match url.find(['?', '#']) {
        Some(end) => format!("{}...", &url[..=end]),
        None => url.to_owned(),
    }
}

fn near(address: Ipv4Addr) -> bool {
    address.is_loopback() || address.is_private() || address.is_link_local() || address.is_unspecified()
}

/// The path, and the query with its `?`.
fn split_query(target: &str) -> (&str, &str) {
    target.split_at(target.find('?').unwrap_or(target.len()))
}

/// Whether path, query or fragment hold only what RFC 3986 permits there. The rest has to come as an escape, and nobody mends it.
fn is_uri_text(text: &str) -> bool {
    let bytes = text.as_bytes();
    let digit = |at: usize| bytes.get(at).is_some_and(u8::is_ascii_hexdigit);
    bytes.iter().enumerate().all(|(at, &byte)| match byte {
        b'%' => digit(at + 1) && digit(at + 2),
        _ => is_plain(byte) || b"/?:@".contains(&byte),
    })
}

/// What may stand in every part of an address as it is.
fn is_plain(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || b"-._~!$&'()*+,;=".contains(&byte)
}

/// Carry out the steps `.` and `..` of a path that begins with `/`.
fn without_dots(path: &str) -> String {
    let mut kept: Vec<&str> = Vec::new();
    let mut steps = path.split('/').skip(1).peekable();
    while let Some(step) = steps.next() {
        if step == ".." {
            kept.pop();
        }
        match step {
            // At the end they name the folder.
            "." | ".." if steps.peek().is_none() => kept.push(""),
            "." | ".." => {}
            _ => kept.push(step),
        }
    }
    format!("/{}", kept.join("/"))
}

#[cfg(test)]
mod tests {
    use super::Address;

    #[test]
    fn addresses() {
        let parts = |url| Address::parse(url).map(|a| (a.secure, a.host, a.port, a.authority, a.target));
        let is = |secure, host: &str, port, authority: &str, target: &str| {
            Some((secure, host.to_owned(), port, authority.to_owned(), target.to_owned()))
        };
        assert_eq!(parts("http://127.0.0.1:8080/mcp?a=1"), is(false, "127.0.0.1", 8080, "127.0.0.1:8080", "/mcp?a=1"));
        assert_eq!(parts("https://example.com"), is(true, "example.com", 443, "example.com", "/"));
        assert_eq!(parts("http://[::1]:9/x"), is(false, "::1", 9, "[::1]:9", "/x"));
        assert_eq!(parts("http://h?q"), is(false, "h", 80, "h", "/?q"));
        assert_eq!(parts("http://h:/"), is(false, "h", 80, "h:", "/"));
        for bad in [
            "ftp://h/",
            "http:///x",
            "http://u:p@h/",
            "http://u@h/",
            "http://h/#f",
            "http://h:x/",
            "http://h:+1/",
            "http://h:65536/",
            "http://[::1/",
            "http://[h]/",
            "http://a<b/",
            "h/x",
            "http://h/a b",
            "http://h#f",
            "http://h:8#f",
            "http://[::1]#f",
            "http://h\\x",
            "http://hä/",
            "",
            "http://h:70000/",
            "http://h%2Eexample/",
            "http://[v1.a]/",
        ] {
            assert_eq!(parts(bad), None, "{bad}");
        }
    }

    const FOREIGN: [&str; 19] =
        [" ", "ä", "\"", "<", ">", "\\", "^", "`", "{", "|", "}", "[", "]", "\u{7f}", "\t", "%", "%4", "%4g", "%g4"];

    /// CONTROL: what else RFC 3986 permits.
    #[test]
    fn what_a_uri_does_not_hold() {
        for foreign in FOREIGN {
            for url in
                [format!("http://h/a{foreign}"), format!("http://h/a?b{foreign}/c"), format!("http://h?{foreign}")]
            {
                assert_eq!(Address::parse(&url), None, "{url}");
            }
        }
        let every = "/a-b._~!$&'()*+,;=:@/%7Bt%7d?to=/x?y&q='a'%7C";
        assert_eq!(Address::parse(&format!("http://h{every}")).unwrap().target, every);
    }

    #[test]
    fn what_is_no_reference() {
        let from = Address::parse("http://h/a/mcp").unwrap();
        for foreign in FOREIGN {
            for to in [
                format!("/x{foreign}"),
                format!("x{foreign}/"),
                format!("?x{foreign}"),
                format!("//h/x{foreign}"),
                format!("http://h/x{foreign}/"),
                format!("/{foreign}/../x"),
                format!("{foreign}/../x"),
                format!("/x#{foreign}"),
                format!("#{foreign}"),
            ] {
                assert_eq!(from.join(&to), None, "{to}");
            }
        }
        for to in ["/x#f#g", "##", "2:mcp", ":x", "a%41:b", "2:mcp/x", "x:?y", "https:/v2/mcp"] {
            assert_eq!(from.join(to), None, "{to}");
        }
        // CONTROL
        for (to, target) in [
            ("/x%7B", "/x%7B"),
            ("/b/../x", "/x"),
            ("/x#f?g/h:i@%41", "/x"),
            ("./2:mcp", "/a/2:mcp"),
            ("/2:mcp", "/2:mcp"),
            ("?a:b", "/a/mcp?a:b"),
            ("x?a:b", "/a/x?a:b"),
        ] {
            assert_eq!(from.join(to).map(|address| address.target).as_deref(), Some(target), "{to}");
        }
    }

    /// CONTROL: a path.
    #[test]
    fn without_a_path_the_old_one_stays() {
        let from = Address::parse("http://h/a/../mcp?v=1").unwrap();
        for (to, target) in [
            ("?v=2", "/a/../mcp?v=2"),
            ("?", "/a/../mcp?"),
            ("", "/a/../mcp?v=1"),
            ("#f", "/a/../mcp?v=1"),
            ("mcp", "/mcp"),
            ("//h", "/"),
        ] {
            let next = from.join(to).unwrap();
            assert_eq!((next.target.as_str(), next.url), (target, format!("http://h{target}")), "{to}");
        }
    }

    /// The examples of section 5.4 of RFC 3986, as far as they lead to a server over HTTP.
    #[test]
    fn the_steps_of_a_path() {
        let from = Address::parse("http://a/b/c/d;p?q").unwrap();
        for (to, expected) in [
            ("g", "/b/c/g"),
            ("./g", "/b/c/g"),
            ("g/", "/b/c/g/"),
            ("/g", "/g"),
            ("?y", "/b/c/d;p?y"),
            ("g?y", "/b/c/g?y"),
            ("#s", "/b/c/d;p?q"),
            ("g#s", "/b/c/g"),
            ("g?y#s", "/b/c/g?y"),
            (";x", "/b/c/;x"),
            ("g;x", "/b/c/g;x"),
            ("g;x?y#s", "/b/c/g;x?y"),
            ("", "/b/c/d;p?q"),
            (".", "/b/c/"),
            ("./", "/b/c/"),
            ("..", "/b/"),
            ("../", "/b/"),
            ("../g", "/b/g"),
            ("../..", "/"),
            ("../../", "/"),
            ("../../g", "/g"),
            ("../../../g", "/g"),
            ("../../../../g", "/g"),
            ("/./g", "/g"),
            ("/../g", "/g"),
            ("g.", "/b/c/g."),
            (".g", "/b/c/.g"),
            ("g..", "/b/c/g.."),
            ("..g", "/b/c/..g"),
            ("./../g", "/b/g"),
            ("./g/.", "/b/c/g/"),
            ("g/./h", "/b/c/g/h"),
            ("g/../h", "/b/c/h"),
            ("g;x=1/./y", "/b/c/g;x=1/y"),
            ("g;x=1/../y", "/b/c/y"),
            ("g?y/./x", "/b/c/g?y/./x"),
            ("g?y/../x", "/b/c/g?y/../x"),
            ("g#s/./x", "/b/c/g"),
            ("g#s/../x", "/b/c/g"),
            ("//a/x/../g", "/g"),
            ("http://a/x/../g?y/../x", "/g?y/../x"),
            ("/x/%2e%2e/g", "/x/%2e%2e/g"),
        ] {
            let next = from.join(to).unwrap();
            assert_eq!((next.target.as_str(), next.url), (expected, format!("http://a{expected}")), "{to}");
        }
        assert_eq!(from.join("//g").map(|address| address.url).as_deref(), Some("http://g/"));
        assert_eq!(from.join("g:h"), None);
    }

    #[test]
    fn the_address_of_a_redirect() {
        let join = |from: &str, to: &str| Address::parse(from).unwrap().join(to).map(|address| address.url);
        let from = "http://h:8080/a/b/mcp?q=1";
        for (to, expected) in [
            ("/x", "http://h:8080/x"),
            ("x", "http://h:8080/a/b/x"),
            ("./x?y=/../z", "http://h:8080/a/b/x?y=/../z"),
            ("../x/", "http://h:8080/a/x/"),
            ("../../../x", "http://h:8080/x"),
            ("..", "http://h:8080/a/"),
            ("/a/./b/../c//d", "http://h:8080/a/c//d"),
            ("?q=2", "http://h:8080/a/b/mcp?q=2"),
            ("", "http://h:8080/a/b/mcp?q=1"),
            ("#f", "http://h:8080/a/b/mcp?q=1"),
            ("/x#f?g", "http://h:8080/x"),
            ("//other/x", "http://other/x"),
            ("https://other", "https://other/"),
            ("HTTPS://other/../x", "https://other/x"),
            ("x/y:z", "http://h:8080/a/b/x/y:z"),
        ] {
            assert_eq!(join(from, to).as_deref(), Some(expected), "{to}");
        }
        for to in
            ["ftp://h/", "mailto:a", "http:x", "x:y", "http://u:p@h/", "http://u@h/", "//u@h/", "/a b", "/ä", "\\\\h"]
        {
            assert_eq!(join(from, to), None, "{to}");
        }
        assert_eq!(join("http://h", "x").as_deref(), Some("http://h/x"));
        assert_eq!(join("http://h?q", "?r").as_deref(), Some("http://h/?r"));
    }

    #[test]
    fn origins() {
        let origin = |url| Address::parse(url).unwrap().origin();
        assert_eq!(origin("http://H.example/a"), origin("HTTP://h.example:80/b?c"));
        assert_eq!(origin("https://h"), origin("https://h:443/"));
        assert_eq!(origin("http://[::1]/"), origin("http://[0:0:0:0:0:0:0:1]:80/"));
        for other in ["https://h/", "http://h:81/", "http://h./", "http://a.h/", "http://[::1]/"] {
            assert_ne!(origin("http://h/"), origin(other), "{other}");
        }
    }
}
