//! The address that is asked is the address that was named.
//!
//! `fetch` and the `url` crate read an address by the URL Standard and mend it. They take `127.1` for an address,
//! carry out `.` and `..`, and encode some characters. Then another address would be asked than the author wrote, and
//! than a policy was asked about. So a host compares what its client makes of an address with the address itself, and
//! sends nothing if they differ.
use std::net::Ipv6Addr;

/// Whether these are two spellings of one address: RFC 3986, 6.2.2.1 (letters of scheme and server) and 6.2.3 (the
/// usual port, no path), and an IPv6 address written in another way. Everything else counts as another address.
pub fn is_same(one: &str, other: &str) -> bool {
    parts(one).is_some_and(|mine| Some(mine) == parts(other))
}

/// Scheme, server, port and the rest, in one spelling. Nothing is judged here: which text is an address at all,
/// somebody else has said before.
fn parts(url: &str) -> Option<(String, String, u16, String)> {
    let (scheme, rest) = url.split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    let (authority, target) = rest.split_at(rest.find(['/', '?']).unwrap_or(rest.len()));
    let end = authority.rfind(']').map_or(0, |end| end + 1);
    let colon = authority[end..].find(':').map(|colon| end + colon);
    let (host, port) = authority.split_at(colon.unwrap_or(authority.len()));
    let port = match port.strip_prefix(':').unwrap_or_default() {
        "" if scheme == "https" => 443,
        "" => 80,
        digits => digits.parse().ok()?,
    };
    let six =
        host.strip_prefix('[').and_then(|host| host.strip_suffix(']')).and_then(|six| six.parse::<Ipv6Addr>().ok());
    let host = six.map_or_else(|| host.to_ascii_lowercase(), |six| six.to_string());
    let slash = if target.starts_with('/') { "" } else { "/" };
    Some((scheme, host, port, format!("{slash}{target}")))
}

#[cfg(test)]
mod tests {
    use super::is_same;

    #[test]
    fn two_spellings_or_two_addresses() {
        for (one, other, same) in [
            ("http://h/a", "http://h/a", true),
            ("HTTP://H/a", "http://h/a", true),
            ("http://h", "http://h/", true),
            ("http://h?a=1", "http://h/?a=1", true),
            ("http://h:80/", "http://h/", true),
            ("https://h:443/", "https://h/", true),
            ("http://h:/", "http://h/", true),
            ("http://[0:0:0:0:0:0:0:1]:8080/", "http://[::1]:8080/", true),
            ("https://h:80/", "https://h/", false),
            ("http://h/", "https://h/", false),
            ("http://h/A", "http://h/a", false),
            ("http://h/a/../b", "http://h/b", false),
            ("http://h/%2e%2e/b", "http://h/b", false),
            ("http://h/?a='", "http://h/?a=%27", false),
            ("http://h/%7b", "http://h/%7B", false),
            ("http://127.1/", "http://127.0.0.1/", false),
            ("http://h", "", false),
        ] {
            assert_eq!(is_same(one, other), same, "{one} {other}");
            assert_eq!(is_same(other, one), same, "{other} {one}");
        }
    }
}
