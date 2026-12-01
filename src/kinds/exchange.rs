//! What a built-in kind's transport recorded of the requests of the last
//! call it carried, which ob reads where the call's error says nothing of
//! them: that nothing was sent, the status a server answered with, or that
//! a server rejected the credentials a request carried, and where the
//! call's context held them. No interface carries it: a kind supplies it
//! through [super::Provider::with_exchange].

use std::{cell::RefCell, future::Future};

tokio::task_local! {
    static CURRENT: Record;
}

struct Record {
    exchange: RefCell<Exchange>,
    may_ask: bool,
}

/// One request of a call: the first, or one a redirect led to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hop {
    /// Where it was sent: its origin, the scheme, host and port, never its
    /// path or query.
    pub origin: String,
    /// The status of the response it got, when it got one.
    pub status: Option<u16>,
    /// Whether any of it may have reached the server. One that was not
    /// dispatched sent nothing, as when no connection could be made.
    pub dispatched: bool,
    /// The transport's words for why it failed, when it did, such as
    /// `connection or TLS establishment failed`.
    pub failure: Option<String>,
    /// The credentials it carried.
    pub credentials: Vec<Carried>,
}

/// A credential a request carried.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Carried {
    /// The name of its security scheme, as a person knows it.
    pub scheme: String,
    /// Where the call's context held it, as a JSON Pointer (RFC 6901) into
    /// the context object; None when the context did not give it. Only the
    /// kind knows where it reads a credential, since the context interface
    /// names no member, so its record says. After a server rejected the
    /// request, ob reuses what it holds there no more, and asks again.
    pub context: Option<String>,
}

/// What a call's requests showed, in the order they were sent. A call that
/// sent no request, such as one refused first, has none.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Exchange {
    pub hops: Vec<Hop>,
}

impl Exchange {
    /// Scope a new record to polling one call. Independent calls may be
    /// interleaved on the same runtime, including delegate queries.
    pub async fn observe<F: Future>(may_ask: bool, call: F) -> F::Output {
        CURRENT
            .scope(
                Record {
                    exchange: RefCell::default(),
                    may_ask,
                },
                call,
            )
            .await
    }

    pub fn current() -> Option<Self> {
        CURRENT
            .try_with(|record| record.exchange.borrow().clone())
            .ok()
    }

    pub(super) fn is_observed() -> bool {
        CURRENT.try_with(|_| ()).is_ok()
    }

    pub fn may_ask() -> bool {
        CURRENT.try_with(|record| record.may_ask).unwrap_or(true)
    }

    pub fn redirected_from(origin: &str) -> Option<String> {
        CURRENT.with(|record| {
            let exchange = record.exchange.borrow();
            let previous = exchange.hops.last()?;
            (previous.origin != origin).then(|| previous.origin.clone())
        })
    }

    pub fn record(hop: Hop) {
        CURRENT.with(|record| record.exchange.borrow_mut().hops.push(hop));
    }

    /// The last request, when the call made requests and none of them was
    /// dispatched or answered: nothing was sent. After a request that
    /// reached a server, such as one a server redirected, something was.
    pub fn unsent(&self) -> Option<&Hop> {
        let last = self.hops.last()?;
        (self.hops.iter())
            .all(|hop| !hop.dispatched && hop.status.is_none())
            .then_some(last)
    }

    /// The request the call ended on, when a server answered it and it
    /// carried credentials, so a call that ends asking for them again was
    /// refused them.
    pub fn rejected(&self) -> Option<&Hop> {
        self.hops
            .last()
            .filter(|hop| hop.status.is_some() && !hop.credentials.is_empty())
    }

    /// Whether a server answered the request the call ended on.
    pub fn answered(&self) -> bool {
        self.hops.last().is_some_and(|hop| hop.status.is_some())
    }

    /// ob's words for what the requests showed, relayed after its sentence
    /// about a call whose error says nothing of them: lowercase, no final
    /// period. None for a call that sent no request.
    pub fn said(&self) -> Option<String> {
        let last = self.hops.last()?;
        let with_failure = |said: String| match &last.failure {
            Some(failure) => format!("{said}: {failure}"),
            None => said,
        };
        Some(match last.status {
            _ if self.unsent().is_some() => {
                with_failure(format!("nothing was sent to {}", last.origin))
            }
            Some(status) => format!("{} answered with status {status}", last.origin),
            None if !last.dispatched => with_failure(format!(
                "stopped before sending the request to {}",
                last.origin
            )),
            None => with_failure(format!("the request to {} got no response", last.origin)),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hop(origin: &str, status: Option<u16>, dispatched: bool) -> Hop {
        Hop {
            origin: origin.into(),
            status,
            dispatched,
            failure: None,
            credentials: Vec::new(),
        }
    }
    const CONNECT: &str = "connection or TLS establishment failed";

    #[tokio::test]
    async fn two_interleaved_calls_keep_separate_records() {
        async fn call(origin: &str) {
            assert!(Exchange::current().unwrap().hops.is_empty());
            Exchange::record(hop(origin, Some(307), true));
            tokio::task::yield_now().await;
            assert_eq!(
                Exchange::redirected_from("https://elsewhere.test").as_deref(),
                Some(origin)
            );
            assert_eq!(
                Exchange::current().unwrap().hops,
                vec![hop(origin, Some(307), true)]
            );
        }
        tokio::join!(
            Exchange::observe(false, call("https://a.test")),
            Exchange::observe(false, call("https://b.test")),
        );
        Exchange::observe(false, async {
            assert!(Exchange::current().unwrap().hops.is_empty());
        })
        .await;
    }

    /// Nothing was sent only when no request reached a server: one that
    /// could not connect after a redirect followed one that was answered.
    #[test]
    fn nothing_was_sent_only_when_no_request_reached_a_server() {
        let unconnected = Hop {
            failure: Some(CONNECT.into()),
            ..hop("https://api.test", None, false)
        };
        let alone = Exchange {
            hops: vec![unconnected.clone()],
        };
        assert_eq!(alone.unsent(), Some(&unconnected));
        assert_eq!(
            alone.said().as_deref(),
            Some("nothing was sent to https://api.test: connection or TLS establishment failed")
        );
        let redirected = Exchange {
            hops: vec![
                hop("https://api.test", Some(307), true),
                Hop {
                    origin: "https://b.test".into(),
                    ..unconnected
                },
            ],
        };
        assert_eq!(redirected.unsent(), None);
        assert_eq!(
            redirected.said().as_deref(),
            Some(
                "stopped before sending the request to https://b.test: connection or TLS establishment failed"
            )
        );
        assert!(!redirected.answered());
        let none = Exchange::default();
        assert_eq!(
            (none.unsent(), none.said(), none.answered()),
            (None, None, false)
        );
    }

    /// The status a server answered the last request with is said; a
    /// challenge after it rejected credentials only if it carried some.
    #[test]
    fn a_status_is_said_and_credentials_are_rejected_only_when_carried() {
        let answered = Exchange {
            hops: vec![hop("https://api.test", Some(404), true)],
        };
        assert!(answered.answered());
        assert_eq!(
            answered.said().as_deref(),
            Some("https://api.test answered with status 404")
        );
        assert_eq!(answered.rejected(), None);
        let carried = Hop {
            credentials: vec![Carried {
                scheme: "api_key".into(),
                context: Some("/credentials/https:~1~1api.test/api_key".into()),
            }],
            ..hop("https://api.test", Some(401), true)
        };
        let rejected = Exchange {
            hops: vec![carried.clone()],
        };
        assert_eq!(rejected.rejected(), Some(&carried));
        let unanswered = Exchange {
            hops: vec![Hop {
                status: None,
                ..carried
            }],
        };
        assert_eq!(unanswered.rejected(), None);
    }
}
