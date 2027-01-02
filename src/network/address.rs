//! The one rule for an interface that ob reads from an address: somebody else
//! can change it between two calls. So for one, ob starts no program and calls
//! nothing on this computer or in a private network. Only the host and port that
//! handed out the JSON are excepted, wherever in the same network that name leads.
//! No option turns this off; a saved file has no such rule.
//!
//! What counts is the address that is connected to. An address in a URL is judged
//! before the request. A name is judged where it is resolved, by the resolver that
//! the HTTP client connects with ([`Outside`]): the client gets only addresses that
//! may be called, so no other answer for the name can come in between. Before the first
//! step of a graph ob also looks up the names that are known by then ([`Lookups`]).
use super::proxy::Route;
use reqwest::{
    Url,
    dns::{Addrs, Name, Resolve, Resolving},
};
use std::{
    collections::{BTreeSet, HashMap},
    fmt,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::{Arc, Mutex, OnceLock, PoisonError},
    time::Duration,
};
use tokio::time::Instant;

/// Where an address leads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Reach {
    Outside,
    Computer,
    /// Only what is on the same link, which is also where clouds put the services
    /// that give a machine its keys.
    Link,
    /// A private network, or no single place outside.
    Network,
}
fn reach(ip: IpAddr) -> Reach {
    match ip {
        IpAddr::V4(ip) => reach_4(ip),
        IpAddr::V6(ip) => reach_6(ip),
    }
}
fn reach_4(ip: Ipv4Addr) -> Reach {
    let [a, b, ..] = ip.octets();
    // 0/8 is "this network", 100.64/10 is shared by the customers of a provider,
    // and 240/4 is reserved, with the broadcast address.
    if a == 0 || ip.is_loopback() {
        Reach::Computer
    } else if ip.is_link_local() {
        Reach::Link
    } else if ip.is_private() || (a == 100 && b & 0xc0 == 64) || ip.is_multicast() || a >= 240 {
        Reach::Network
    } else {
        Reach::Outside
    }
}
fn reach_6(ip: Ipv6Addr) -> Reach {
    let [a, b, c, .., y, z] = ip.segments();
    let v4 = |high: u16, low: u16| {
        let ([a, b], [c, d]) = (high.to_be_bytes(), low.to_be_bytes());
        reach_4(Ipv4Addr::new(a, b, c, d))
    };
    match ip.segments() {
        // Unspecified, loopback, IPv4-compatible and IPv4-mapped.
        [0, 0, 0, 0, 0, 0 | 0xffff, ..] => v4(y, z),
        // NAT64: the well-known prefix, and the one for a network's own use.
        [0x64, 0xff9b, 0, 0, 0, 0, ..] => v4(y, z),
        [0x64, 0xff9b, 1, ..] => Reach::Network,
        // 6to4, and Teredo with the client's address inverted.
        [0x2002, ..] => v4(b, c),
        [0x2001, 0, ..] => v4(!y, !z),
        _ if a & 0xffc0 == 0xfe80 => Reach::Link,
        // Unique-local, the former site-local, and multicast.
        _ if a & 0xfe00 == 0xfc00 || a & 0xffc0 == 0xfec0 || a >= 0xff00 => Reach::Network,
        _ => Reach::Outside,
    }
}
fn inside(ip: IpAddr) -> bool {
    reach(ip) != Reach::Outside
}

/// What handed out the JSON of an interface.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct HandedOut {
    host: String,
    port: u16,
    /// The address that it was read from, if that is inside. The name may lead to
    /// another one later, as where several machines answer in turn, but not from
    /// outside to inside, nor from a network to this computer.
    at: Option<IpAddr>,
}

/// Why ob makes no such call for an interface that it reads from an address.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Barred {
    Inside,
    /// A proxy resolves the name, so ob cannot see where the call goes.
    Unseen,
}
impl fmt::Display for Barred {
    /// After "an address" or "none".
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Inside => "that is on this computer or in a private network",
            Self::Unseen => "that a proxy resolves, as ob cannot see where the proxy connects to",
        })
    }
}
impl Barred {
    /// After "because".
    pub(crate) fn message(self) -> &'static str {
        match self {
            Self::Inside => {
                "for an interface read from an address, it calls nothing on this computer or in a private network"
            }
            Self::Unseen => {
                "a proxy would resolve that name, and for an interface read from an address, ob calls only what it can see to be outside this computer and private networks"
            }
        }
    }
}

impl HandedOut {
    /// `peer` is the address that ob was connected to, and None through a proxy.
    pub(crate) fn by(url: &Url, peer: Option<IpAddr>) -> Option<Self> {
        Some(Self {
            host: url.host_str()?.to_owned(),
            port: url.port_or_known_default()?,
            at: peer.map(|ip| ip.to_canonical()).filter(|ip| inside(*ip)),
        })
    }
    pub(super) fn is_inside(&self) -> bool {
        self.at.is_some()
    }
    fn is_at(&self, url: &Url) -> bool {
        url.host_str() == Some(&self.host) && url.port_or_known_default() == Some(self.port)
    }
    /// What the URL alone shows, without a question to anybody.
    pub(crate) fn bars(&self, url: &Url) -> Option<Barred> {
        let shown = match url.host()? {
            url::Host::Ipv4(ip) => inside(ip.into()),
            url::Host::Ipv6(ip) => inside(ip.into()),
            url::Host::Domain(name) => {
                let name = name.strip_suffix('.').unwrap_or(name);
                name == "localhost" || name.ends_with(".localhost")
            }
        };
        (shown && !self.is_at(url)).then_some(Barred::Inside)
    }
    /// The same for a call on this route.
    pub(crate) fn bars_on(&self, url: &Url, route: &Route) -> Option<Barred> {
        let named = matches!(url.host(), Some(url::Host::Domain(_)));
        let unseen = matches!(route, Route::Proxy(_)) && named && !self.is_at(url);
        self.bars(url).or(unseen.then_some(Barred::Unseen))
    }
    /// Resolves the names of calls to `url`.
    pub(crate) fn resolver(&self, url: &Url) -> Outside {
        Outside {
            refused: Refused::default(),
            but: self.at.filter(|_| self.is_at(url)),
            #[cfg(test)]
            answers: None,
        }
    }
}

/// Which names lead inside, for the steps of one graph: each is looked up once, and all
/// of them in [`Self::LIMIT`] together. A step that connects later asks anew.
#[derive(Default)]
pub(crate) struct Lookups {
    known: tokio::sync::Mutex<HashMap<(String, bool), bool>>,
    until: OnceLock<Instant>,
}
impl Lookups {
    const LIMIT: Duration = Duration::from_secs(5);
    /// Whether a connection to `url` would be refused for its name. A name that gives no
    /// answer in time is left to that connection.
    pub(crate) async fn lead_inside(&self, from: &HandedOut, url: &Url) -> bool {
        self.ask(url, from.is_at(url), from.resolver(url)).await
    }
    async fn ask(&self, url: &Url, own: bool, resolver: Outside) -> bool {
        let Some(url::Host::Domain(host)) = url.host() else {
            return false;
        };
        let mut known = self.known.lock().await;
        if let Some(inside) = known.get(&(host.to_owned(), own)) {
            return *inside;
        }
        let until = *self.until.get_or_init(|| Instant::now() + Self::LIMIT);
        let inside = match host.parse() {
            Ok(name) => tokio::time::timeout_at(until, resolver.resolve(name)).await,
            Err(_) => return false,
        };
        let inside = matches!(inside, Ok(Err(why)) if why.is::<LeadsInside>());
        known.insert((host.to_owned(), own), inside);
        inside
    }
}

/// Gives the HTTP client only the addresses of a name that may be called. The
/// client does not ask it for an address that is written in the URL.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Outside {
    refused: Refused,
    /// The address inside that handed out the JSON, for its own host and port. The
    /// same name can lead to others there.
    but: Option<IpAddr>,
    #[cfg(test)]
    pub(super) answers: Option<Vec<IpAddr>>,
}
/// The names that were refused, for a client that does not hand on why a connection
/// failed. Two resolvers that refuse the same are the same, whatever they were asked.
#[derive(Clone, Debug, Default)]
struct Refused(Arc<Mutex<BTreeSet<String>>>);
impl PartialEq for Refused {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}
impl Eq for Refused {}
impl std::hash::Hash for Refused {
    fn hash<H: std::hash::Hasher>(&self, _: &mut H) {}
}
impl Outside {
    /// Whether the connection to this failed because its name leads inside. Says it
    /// once.
    pub(crate) fn has_refused(&self, url: &Url) -> bool {
        let mut names = self
            .refused
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        url.host_str().is_some_and(|name| names.remove(name))
    }
    async fn addresses(&self, name: &str) -> std::io::Result<Vec<SocketAddr>> {
        #[cfg(test)]
        if let Some(answers) = &self.answers {
            return Ok(answers.iter().map(|ip| (*ip, 0).into()).collect());
        }
        #[cfg(test)]
        if name == "leads-here.test" {
            return Ok(vec![(Ipv4Addr::LOCALHOST, 0).into()]);
        }
        #[cfg(test)]
        if name == "never-answers.test" {
            std::future::pending::<()>().await;
        }
        // The client puts in the port of the URL.
        Ok(tokio::net::lookup_host((name, 0)).await?.collect())
    }
}
impl Resolve for Outside {
    fn resolve(&self, name: Name) -> Resolving {
        let resolver = self.clone();
        Box::pin(async move {
            let mut all = resolver.addresses(name.as_str()).await?;
            let found = all.len();
            all.retain(|to| {
                let ip = to.ip().to_canonical();
                let there = reach(ip);
                there == Reach::Outside || resolver.but.is_some_and(|own| reach(own) == there)
            });
            if all.is_empty() && found > 0 {
                let mut names = resolver.refused.0.lock();
                let names = names.as_mut().unwrap_or_else(|poisoned| poisoned.get_mut());
                names.insert(name.as_str().to_owned());
                return Err(LeadsInside.into());
            }
            Ok(Box::new(all.into_iter()) as Addrs)
        })
    }
}

/// All the addresses of a name are inside.
#[derive(Debug)]
pub(crate) struct LeadsInside;
impl fmt::Display for LeadsInside {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{NAME_LEADS_INSIDE}")
    }
}
impl std::error::Error for LeadsInside {}
pub(super) const NAME_LEADS_INSIDE: &str = "the name leads to this computer or into a private network, which ob does not call for an interface that it reads from an address";

#[cfg(test)]
mod tests {
    use super::*;
    use crate::network::Client;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn url(text: &str) -> Url {
        Url::parse(text).unwrap()
    }
    fn from(text: &str, peer: &str) -> HandedOut {
        HandedOut::by(&url(text), Some(peer.parse().unwrap())).unwrap()
    }

    #[test]
    fn every_form_of_an_address_inside_is_known() {
        for ip in [
            "0.0.0.0",
            "0.1.2.3",
            "10.1.2.3",
            "100.64.0.1",
            "100.127.255.255",
            "127.0.0.1",
            "127.9.9.9",
            "169.254.169.254",
            "172.16.0.1",
            "172.31.255.255",
            "192.168.1.1",
            "224.0.0.1",
            "239.255.255.250",
            "240.0.0.1",
            "255.255.255.255",
            "::",
            "::1",
            "::127.0.0.1",
            "::ffff:127.0.0.1",
            "::ffff:10.0.0.1",
            "64:ff9b::7f00:1",
            "64:ff9b::192.168.0.1",
            "64:ff9b:1::1",
            "2002:7f00:1::",
            "2002:a00:1::1",
            "2001:0:102:304::80ff:fffe",
            "fc00::1",
            "fd12:3456::1",
            "fe80::1",
            "febf::1",
            "fec0::1",
            "ff02::1",
        ] {
            assert!(inside(ip.parse().unwrap()), "{ip}");
        }
        for ip in [
            "1.1.1.1",
            "9.255.255.255",
            "11.0.0.0",
            "100.63.255.255",
            "100.128.0.0",
            "126.255.255.255",
            "128.0.0.1",
            "169.253.0.1",
            "172.15.0.1",
            "172.32.0.1",
            "192.167.0.1",
            "223.255.255.255",
            "::ffff:1.1.1.1",
            "64:ff9b::1.1.1.1",
            "2002:101:101::1",
            "2606:4700::1111",
            "2001:4860::8888",
        ] {
            assert!(!inside(ip.parse().unwrap()), "{ip}");
        }
    }

    #[test]
    fn a_url_is_judged_as_the_client_reads_it() {
        let outside = from("https://api.example.com/obi.json", "93.184.215.14");
        for barred in [
            "http://127.0.0.1/",
            "http://127.1/",
            "http://2130706433/",
            "http://0x7f.0.0.1/",
            "http://0177.0.0.1/",
            "http://[::1]/",
            "http://[::ffff:127.0.0.1]/",
            "http://[64:ff9b::7f00:1]/",
            "http://localhost:8080/",
            "http://LOCALHOST./",
            "http://a.localhost/",
            "https://169.254.169.254/latest",
        ] {
            assert_eq!(outside.bars(&url(barred)), Some(Barred::Inside), "{barred}");
        }
        for free in ["https://api.example.com/", "https://1.1.1.1/"] {
            assert_eq!(outside.bars(&url(free)), None, "{free}");
        }
    }

    #[test]
    fn only_the_same_host_and_port_are_excepted() {
        let own = from("http://localhost:8080/obi.json", "::1");
        assert_eq!(own.bars(&url("http://localhost:8080/tasks")), None);
        for other in [
            "http://localhost:8081/",
            "http://localhost/",
            "http://127.0.0.1:8080/",
            "http://[::1]:8080/",
        ] {
            assert_eq!(own.bars(&url(other)), Some(Barred::Inside), "{other}");
        }
        let but = |from: &HandedOut, to| from.resolver(&url(to)).but;
        let one = "::1".parse().ok();
        assert_eq!(but(&own, "http://localhost:8080/"), one);
        assert_eq!(but(&own, "http://localhost:8081/"), None);
        // One that was read from outside has no address inside.
        let outside = from("http://api.example.com/obi.json", "93.184.215.14");
        assert_eq!(but(&outside, "http://api.example.com/"), None);
    }

    #[test]
    fn a_proxy_gets_no_name_that_ob_cannot_judge() {
        let proxy = Route::Proxy(super::super::proxy::Endpoint {
            uri: "http://proxy.example:3128".parse().unwrap(),
            auth: None,
        });
        let from = HandedOut::by(&url("https://api.example.com/obi.json"), None).unwrap();
        let bars = |to| from.bars_on(&url(to), &proxy);
        assert_eq!(bars("https://other.example.com/"), Some(Barred::Unseen));
        assert_eq!(bars("https://api.example.com/tasks"), None);
        assert_eq!(bars("https://1.1.1.1/"), None);
        assert_eq!(bars("https://10.0.0.1/"), Some(Barred::Inside));
        let direct = from.bars_on(&url("https://other.example.com/"), &Route::Direct);
        assert_eq!(direct, None);
    }

    async fn resolved(but: Option<&str>, answers: &[&str]) -> Result<Vec<IpAddr>, String> {
        let resolver = Outside {
            refused: Refused::default(),
            but: but.map(|ip| ip.parse().unwrap()),
            answers: Some(answers.iter().map(|ip| ip.parse().unwrap()).collect()),
        };
        let found = resolver.resolve("a.example".parse().unwrap()).await;
        found
            .map(|all| all.map(|to| to.ip()).collect())
            .map_err(|error| error.to_string())
    }
    #[tokio::test]
    async fn a_name_gives_only_the_addresses_that_may_be_called() {
        let ips =
            |all: &[&str]| -> Vec<IpAddr> { all.iter().map(|ip| ip.parse().unwrap()).collect() };
        let mixed = [
            "127.0.0.1",
            "1.1.1.1",
            "::1",
            "::ffff:10.0.0.1",
            "2606:4700::1111",
        ];
        let free = ips(&["1.1.1.1", "2606:4700::1111"]);
        assert_eq!(resolved(None, &mixed).await, Ok(free));
        let why = resolved(None, &["127.0.0.1", "::1"]).await.unwrap_err();
        assert_eq!(why, NAME_LEADS_INSIDE);
        // The host that handed out the JSON can have several machines in its network,
        // which answer in turn. It leads to no other place inside.
        let all = ["10.0.0.6", "127.0.0.1", "169.254.169.254", "fd00::5"];
        let own = resolved(Some("10.0.0.5"), &all).await;
        assert_eq!(own, Ok(ips(&["10.0.0.6", "fd00::5"])));
        for there in ["127.0.0.1", "::1", "::ffff:127.0.0.1", "169.254.169.254"] {
            assert!(resolved(Some("10.0.0.5"), &[there]).await.is_err());
        }
        assert!(resolved(Some("127.0.0.1"), &["10.0.0.5"]).await.is_err());
        assert!(resolved(Some("127.0.0.1"), &["::1"]).await.is_ok());
    }

    /// What cannot be known before the first step refuses nothing by itself.
    #[tokio::test(start_paused = true)]
    async fn a_name_is_looked_up_once_and_in_its_time() {
        let to = |answers: &[&str]| Outside {
            refused: Refused::default(),
            but: None,
            answers: Some(answers.iter().map(|ip| ip.parse().unwrap()).collect()),
        };
        let (inside, mixed) = (to(&["10.0.0.5"]), to(&["10.0.0.5", "1.1.1.1"]));
        let names = Lookups::default();
        let (a, b) = (url("http://a.example/"), url("http://b.example/"));
        assert!(!names.ask(&b, false, mixed.clone()).await);
        assert!(names.ask(&a, false, inside.clone()).await);
        // It would have another answer now.
        assert!(names.ask(&a, false, to(&["1.1.1.1"])).await);
        assert!(!names.ask(&b, false, inside.clone()).await);
        // Without an answer.
        let unknown = url("http://unknown.invalid/");
        assert!(!names.ask(&unknown, false, to(&[])).await);
        // The last one has what is left of the time.
        let begun = Instant::now();
        let slow = Outside {
            answers: None,
            ..mixed
        };
        assert!(
            !names
                .ask(&url("http://never-answers.test/"), false, slow)
                .await
        );
        let took = begun.elapsed().as_secs_f64() - Lookups::LIMIT.as_secs_f64();
        assert!(took.abs() < 0.1, "{took}");
    }

    /// A service on this computer that counts its requests, and its port.
    async fn service() -> (u16, Arc<AtomicUsize>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let count = Arc::new(AtomicUsize::new(0));
        let requests = count.clone();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                requests.fetch_add(1, Ordering::SeqCst);
                let _ = stream.read(&mut [0; 4096]).await;
                let answer = b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{}";
                let _ = stream.write_all(answer).await;
            }
        });
        (port, count)
    }
    /// What the client that ob uses says of a call of `name`, which leads to this
    /// computer when it connects.
    async fn call(name: &str, port: u16, but: Option<IpAddr>) -> Result<u16, String> {
        let client = reqwest::Client::builder()
            .no_proxy()
            .dns_resolver(Arc::new(Outside {
                refused: Refused::default(),
                but,
                answers: Some(vec![Ipv4Addr::LOCALHOST.into()]),
            }))
            .build()
            .unwrap();
        let answer = client.get(format!("http://{name}:{port}/")).send().await;
        answer
            .map(|answer| answer.status().as_u16())
            .map_err(|error| crate::network::transport(error).message)
    }
    #[tokio::test]
    async fn a_name_that_leads_to_this_computer_gets_no_connection() {
        let (port, count) = service().await;
        let why = call("rebound.example", port, None).await.unwrap_err();
        assert_eq!(why, NAME_LEADS_INSIDE);
        assert_eq!(count.load(Ordering::SeqCst), 0);
        let own = Some(Ipv4Addr::LOCALHOST.into());
        assert_eq!(call("rebound.example", port, own).await, Ok(200));
        assert_eq!(count.load(Ordering::SeqCst), 1);
    }
    #[tokio::test]
    async fn one_pool_never_serves_a_call_that_has_the_rule_and_one_that_has_not() {
        let client = Client::default();
        let own = from("http://a.example:81/obi.json", "10.0.0.5");
        for from in [None, Some(&own)] {
            for to in ["http://a.example:81/", "http://a.example:82/"] {
                client.for_url(to, from).unwrap();
            }
        }
        assert_eq!(client.clients.borrow().len(), 3);
    }
    #[tokio::test]
    async fn no_redirect_from_outside_leads_to_this_computer() {
        let (port, count) = service().await;
        let read = async |last: &str, peer: &str| {
            let last = std::cell::RefCell::new(Some(from(last, peer)));
            let to = format!("http://127.0.0.1:{port}/obi.json");
            crate::network::request(&Client::default(), to, None, false, Some(&last)).await
        };
        let refused = read("http://api.example.com/obi.json", "93.184.215.14").await;
        let why = refused.err().unwrap().into_request_error().message;
        assert!(
            why.starts_with("ob follows no redirect from outside"),
            "{why}"
        );
        assert_eq!(count.load(Ordering::SeqCst), 0);
        // A person who gave an address here is led on as before.
        assert!(
            read("http://127.0.0.1:9/obi.json", "127.0.0.1")
                .await
                .is_ok()
        );
        assert_eq!(count.load(Ordering::SeqCst), 1);
    }
}
