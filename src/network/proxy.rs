//! Loopback requests always go directly to their host. For other hosts,
//! ob uses hyper-util's proxy matcher with curl's names and rules.
//! The variable for the scheme is `HTTP_PROXY` or `HTTPS_PROXY`, else
//! `ALL_PROXY`, each spelled in capitals before lowercase, the first that is
//! set winning and an empty one counting as unset; `NO_PROXY` exempts a host
//! from all of them; and in a CGI request (`REQUEST_METHOD` set) none
//! applies, since a client's `Proxy` header arrives there as `HTTP_PROXY`.
//!
//! The matcher drops a value it cannot use, and the client then connects
//! directly, defeating a proxy set to control where requests go. So ob asks
//! the matcher itself about the variable that applies, before each request,
//! and refuses one that names no http or https proxy: ob's client has no
//! other kind. Both transports use the route ob selects.
use http::{HeaderValue, Uri};
use hyper_util::client::proxy::matcher::Matcher;
use std::ffi::OsString;

const HTTP: [&str; 2] = ["HTTP_PROXY", "http_proxy"];
const HTTPS: [&str; 2] = ["HTTPS_PROXY", "https_proxy"];
const ALL: [&str; 2] = ["ALL_PROXY", "all_proxy"];
const NO: [&str; 2] = ["NO_PROXY", "no_proxy"];
const CGI: &str = "REQUEST_METHOD";

/// Where a request goes.
#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub(crate) enum Route {
    /// Straight to its host.
    Direct,
    /// Through one explicitly selected HTTP or HTTPS proxy.
    Proxy(Endpoint),
}

/// The matcher's proxy URI has no userinfo. Its Basic authorization is
/// stored separately and only passed to the HTTP client's proxy machinery.
#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub(crate) struct Endpoint {
    pub uri: Uri,
    pub auth: Option<HeaderValue>,
}

impl Endpoint {
    /// The destination has already been routed. Only the proxy client gets
    /// the proxy's credentials.
    pub(crate) fn proxy(&self) -> Result<reqwest::Proxy, String> {
        let invalid = || format!("ob cannot use the proxy at {}", self.authority());
        let url = url::Url::parse(&self.uri.to_string()).map_err(|_| invalid())?;
        let mut proxy = reqwest::Proxy::all(url).map_err(|_| invalid())?;
        if let Some(auth) = &self.auth {
            proxy = proxy.custom_http_auth(auth.clone());
        }
        Ok(proxy)
    }

    pub(crate) fn authority(&self) -> &str {
        self.uri
            .authority()
            .expect("a matched proxy has a host")
            .as_str()
    }

    pub(super) fn host_port(&self) -> String {
        let authority = self.uri.authority().expect("a matched proxy has a host");
        let default = if self.uri.scheme_str() == Some("https") {
            443
        } else {
            80
        };
        let port = authority.port_u16().unwrap_or(default);
        format!("{}:{port}", authority.host())
    }
}

/// The route of a request to `url`, or, as the cause of a read failure, why
/// ob does not send it.
pub(crate) fn route(url: &str) -> Result<Route, String> {
    decide(url, |name| std::env::var_os(name))
}

pub(crate) fn loopback(url: &url::Url) -> bool {
    match url.host() {
        Some(url::Host::Domain("localhost")) => true,
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        _ => false,
    }
}

fn decide(url: &str, env: impl Fn(&str) -> Option<OsString>) -> Result<Route, String> {
    if env(CGI).is_some() {
        return Ok(Route::Direct);
    }
    // A URL the client cannot send fails before any connection.
    let Ok(uri) = url.parse::<http::Uri>() else {
        return Ok(Route::Direct);
    };
    let scheme = match uri.scheme_str() {
        Some("http") => HTTP,
        Some("https") => HTTPS,
        _ => return Ok(Route::Direct),
    };
    if url::Url::parse(url).is_ok_and(|url| loopback(&url)) {
        return Ok(Route::Direct);
    }
    // As the matcher reads a variable: the first spelling set as text.
    let first = |names: [&'static str; 2]| {
        names
            .into_iter()
            .find_map(|name| Some((name, env(name)?.into_string().ok()?)))
    };
    let set = |names| first(names).filter(|(_, value)| !value.is_empty());
    let Some((name, value)) = set(scheme).or_else(|| set(ALL)) else {
        return Ok(Route::Direct);
    };
    let exempt = first(NO).map(|(_, hosts)| hosts).unwrap_or_default();
    // The matcher answers NO_PROXY only beside a proxy it can use, so it is
    // asked with a stand-in that no request goes to.
    let stand_in = Matcher::builder().all("http://proxy.invalid").no(exempt);
    if stand_in.build().intercept(&uri).is_none() {
        return Ok(Route::Direct);
    }
    let named = Matcher::builder()
        .all(value.clone())
        .build()
        .intercept(&uri);
    match named {
        Some(found)
            if matches!(found.uri().scheme_str(), Some("http" | "https"))
                && found.uri().authority().is_some() =>
        {
            Ok(Route::Proxy(Endpoint {
                uri: found.uri().clone(),
                auth: found.basic_auth().cloned(),
            }))
        }
        _ => Err(unusable(name, &value)),
    }
}

/// Why a variable names no proxy ob can use (STYLE S4), its value shown
/// without the userinfo that can hold a password.
fn unusable(name: &str, value: &str) -> String {
    let named = format!("{name} names the proxy {}", shown(value));
    match value.parse::<http::Uri>() {
        Ok(uri)
            if uri
                .scheme_str()
                .is_some_and(|s| s != "http" && s != "https") =>
        {
            format!("{named}, and ob uses only http and https proxies")
        }
        Ok(_) => format!("{named}, which names no host"),
        Err(_) => format!("{named}, which is not a valid URL"),
    }
}

/// A proxy value for a message: its userinfo left out, controls escaped.
fn shown(value: &str) -> String {
    let start = value.find("://").map_or(0, |at| at + 3);
    let (scheme, rest) = value.split_at(start);
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, path) = rest.split_at(end);
    let host = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    crate::text::visible(&format!("{scheme}{host}{path}")).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with(vars: &[(&str, &str)], url: &str) -> Result<Option<String>, String> {
        decide(url, |name| {
            vars.iter()
                .find(|(n, _)| *n == name)
                .map(|(_, v)| OsString::from(v))
        })
        .map(|route| match route {
            Route::Direct => None,
            Route::Proxy(proxy) => Some(proxy.authority().to_owned()),
        })
    }
    fn proxy(at: &str) -> Result<Option<String>, String> {
        Ok(Some(at.into()))
    }

    #[test]
    fn a_proxy_hint_uses_its_port_and_omits_userinfo() {
        for (configured, expected) in [
            ("http://user:password@proxy.example", "proxy.example:80"),
            ("https://user:password@[::1]", "[::1]:443"),
            ("http://proxy.example:3128", "proxy.example:3128"),
        ] {
            let route = decide("https://service.example/spec", |name| {
                (name == "HTTPS_PROXY").then(|| OsString::from(configured))
            })
            .unwrap();
            let Route::Proxy(proxy) = route else {
                panic!("expected a proxy")
            };
            assert_eq!(proxy.host_port(), expected);
        }
    }

    #[test]
    fn loopback_hosts_always_go_direct() {
        let vars = [("ALL_PROXY", "http://proxy.example")];
        for host in [
            "LOCALHOST",
            "127.0.0.1",
            "127.255.255.254",
            "[0:0:0:0:0:0:0:1]",
        ] {
            assert_eq!(
                with(&vars, &format!("http://{host}:8080/a")),
                Ok(None),
                "{host}"
            );
        }
        for host in [
            "localhost.example",
            "localhost.",
            "127.0.0.1.example",
            "128.0.0.1",
            "[::ffff:127.0.0.1]",
            "[::2]",
        ] {
            assert_eq!(
                with(&vars, &format!("http://{host}/localhost")),
                proxy("proxy.example"),
                "{host}"
            );
        }
    }

    // Panel r14 item 33: a value the client cannot use is refused, never
    // dropped for a direct connection.
    #[test]
    fn a_value_ob_cannot_use_is_refused_naming_the_variable() {
        let url = "http://test/d.json";
        for (value, message) in [
            (
                "ftp://proxy.example",
                "http_proxy names the proxy ftp://proxy.example, and ob uses only http and https proxies",
            ),
            (
                "gopher://x",
                "http_proxy names the proxy gopher://x, and ob uses only http and https proxies",
            ),
            (
                "socks5://127.0.0.1:1080",
                "http_proxy names the proxy socks5://127.0.0.1:1080, and ob uses only http and https proxies",
            ),
            (
                "http://",
                "http_proxy names the proxy http://, which is not a valid URL",
            ),
            (
                "http://joe:secret@",
                "http_proxy names the proxy http://, which is not a valid URL",
            ),
            (
                "/proxy",
                "http_proxy names the proxy /proxy, which names no host",
            ),
            (
                "http://pro xy:3128",
                "http_proxy names the proxy http://pro xy:3128, which is not a valid URL",
            ),
        ] {
            assert_eq!(with(&[("http_proxy", value)], url), Err(message.into()));
        }
        // The userinfo, which can hold a password, is never shown.
        let refused = with(
            &[("HTTPS_PROXY", "ftp://joe:secret@proxy.example")],
            "https://test",
        )
        .unwrap_err();
        assert_eq!(
            refused,
            "HTTPS_PROXY names the proxy ftp://proxy.example, and ob uses only http and https proxies"
        );
    }

    #[test]
    fn a_usable_value_routes_through_its_host_and_port() {
        let url = "http://test/d.json";
        assert_eq!(
            with(&[("http_proxy", "http://127.0.0.1:19612")], url),
            proxy("127.0.0.1:19612")
        );
        // A value without a scheme is an http proxy, as curl reads it.
        assert_eq!(
            with(&[("http_proxy", "proxy.example:3128")], url),
            proxy("proxy.example:3128")
        );
        assert_eq!(
            with(&[("http_proxy", "https://joe:secret@proxy.example")], url),
            proxy("proxy.example")
        );
        assert_eq!(with(&[], url), Ok(None));
    }

    // The variable that applies is the one the client reads: capitals before
    // lowercase, the scheme's before ALL_PROXY, an empty one as unset.
    #[test]
    fn the_variable_that_applies_follows_the_clients_precedence() {
        let good = "http://127.0.0.1:19612";
        let http = "http://test/d.json";
        let https = "https://test/d.json";
        // Another scheme's variable does not apply.
        assert_eq!(with(&[("https_proxy", "ftp://x")], http), Ok(None));
        assert_eq!(with(&[("http_proxy", "ftp://x")], https), Ok(None));
        // The scheme's variable before ALL_PROXY, even where ALL_PROXY could
        // be used: the matcher would fall back to it silently.
        let error = with(&[("http_proxy", "ftp://x"), ("ALL_PROXY", good)], http).unwrap_err();
        assert!(error.starts_with("http_proxy names"), "{error}");
        assert_eq!(
            with(&[("ALL_PROXY", good)], https),
            proxy("127.0.0.1:19612")
        );
        let error = with(&[("all_proxy", "ftp://x")], https).unwrap_err();
        assert!(error.starts_with("all_proxy names"), "{error}");
        // Capitals first: a set capital spelling hides the lowercase one,
        // and when it is empty the scheme has none, so ALL_PROXY applies.
        let error = with(&[("HTTP_PROXY", "ftp://x"), ("http_proxy", good)], http).unwrap_err();
        assert!(error.starts_with("HTTP_PROXY names"), "{error}");
        assert_eq!(
            with(&[("HTTP_PROXY", ""), ("http_proxy", "ftp://x")], http),
            Ok(None)
        );
        assert_eq!(
            with(&[("HTTP_PROXY", ""), ("ALL_PROXY", good)], http),
            proxy("127.0.0.1:19612")
        );
    }

    #[test]
    fn no_proxy_and_a_cgi_request_leave_no_variable_to_check() {
        let http = "http://internal.test:8080/d.json";
        let bad = ("http_proxy", "ftp://x");
        for exempt in ["internal.test", ".test", "*", "other.test, internal.test"] {
            assert_eq!(with(&[bad, ("NO_PROXY", exempt)], http), Ok(None));
        }
        assert_eq!(
            with(&[bad, ("no_proxy", "192.0.2.0/24")], "http://192.0.2.1/"),
            Ok(None)
        );
        assert!(with(&[bad, ("NO_PROXY", "nternal.test")], http).is_err());
        // NO_PROXY in capitals hides no_proxy, as the matcher reads it.
        assert!(with(&[bad, ("NO_PROXY", ""), ("no_proxy", "*")], http).is_err());
        assert_eq!(with(&[bad, ("REQUEST_METHOD", "GET")], http), Ok(None));
    }
}
