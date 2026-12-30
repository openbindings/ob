//! The second way to ask a client of 2026-07-28 (*A tool that runs again*). A tool that waits holds its call in the
//! memory of this process. **Here nothing waits.** The tool runs, its questions go out as the result of the call, and the client's repetition runs
//! it from its beginning, at this process or another one with the same key.
//!
//! ```text
//! let Some(run) = clients.run_again(call, &message, &reruns) else { continue }; // the client has its answer already
//! // The tool. Its question for seats goes through an invoker over `run.client("seats")`.
//! match tool(&run).await {
//!     Ok(result) => run.end(Some(Outcome::Result(&result))),
//!     // The invocation ended with `ANSWER_PENDING`, and the tool with it.
//!     Err(Pending) => run.end(None),
//! }
//! ```
//!
//! **The author of the tool chooses this way**, because the tool runs once for each round: it asks first and acts last, and whatever it does
//! before a question happens again. The same tool works in a session of 2025-11-25, where its first run gets every answer.
//!
//! [`mcp_streamable_http::rounds`] says what the state and the keys of the questions protect, **and what is left to the program**.
use crate::{
    Notice,
    clients::{Client, Clients, During},
};
use mcp_streamable_http::{
    Era, Millis,
    message::Message,
    rounds::{Asked, Keys, Refused, Round, Settings, Unsent},
    server::{CallId, Outcome},
};
use openbindings::JsonValue;
use openbindings_mcp::link::{self, Serving, Work};
use std::{
    future::ready,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

/// What a host needs for tools that run again. The same in every process that a repetition can reach.
#[derive(Clone)]
pub struct Reruns {
    pub keys: Keys,
    pub settings: Settings,
    /// The time in milliseconds since 1970. All processes have to agree on it, and so the clock of the engine will not do.
    pub unix_ms: Arc<dyn Fn() -> Millis + Send + Sync>,
}

/// Why a run did not end as the program wanted. The client was answered with an error, except when it is gone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unended {
    /// The tool gave no outcome, asked nothing, and did not say that the client should come again. So it is under 2025-11-25, where a tool gets
    /// its answers without another run.
    Nothing,
    /// The state is longer than [`Settings::most_state`].
    TooLong,
    /// `Config::application_states` is off, so the repetition would be refused.
    StatesOff,
    /// The call was cancelled or answered before, or its connection is lost.
    Gone,
}

/// One run of a tool, for one request of a client. **It has to end with [`Run::end`].** When it is dropped before, as by a tool that panics, the
/// client gets an error. Otherwise it would wait for ever.
#[must_use = "the client waits until `end` is called"]
pub struct Run {
    clients: Clients,
    call: CallId,
    client: Client,
    unix_ms: Arc<dyn Fn() -> Millis + Send + Sync>,
    /// Not there when the revision has no rounds, or when the request cannot be answered with questions.
    round: Option<Arc<Mutex<Round>>>,
    ended: bool,
}

const NO_RESULT: Outcome<'static> = Outcome::Error(r#"{"code":-32603,"message":"the call ended without a result"}"#);

impl Drop for Run {
    fn drop(&mut self) {
        if !self.ended {
            self.clients.with(|server, now| server.conclude(now, self.call, NO_RESULT));
        }
    }
}

fn locked(round: &Mutex<Round>) -> MutexGuard<'_, Round> {
    round.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Clients {
    /// Begin a run for a request that [`Clients::hear`] gave back, in place of [`Clients::during`]. `message` is its message. **`None`: do not run
    /// the tool.** The request came with a state or answers that are not good for it, and the client was told so.
    pub fn run_again(&self, call: CallId, message: &Message, reruns: &Reruns) -> Option<Run> {
        let client = self.during(call);
        // What the message says of itself does not decide: a server that has no 2026-07-28 serves it in a session all the same.
        let is_modern = self.with(|server, _| server.era(call)).flatten() == Some(Era::Modern);
        let round = if is_modern {
            let principal = self.with(|server, _| server.principal(call).map(str::to_owned)).flatten();
            let Reruns { keys, settings, unix_ms } = reruns;
            match Round::begin(keys, settings, unix_ms(), principal.as_deref(), message) {
                Ok(round) => Some(Arc::new(Mutex::new(round))),
                Err(Refused::NotAskable) => None,
                Err(refused) => {
                    let error = refused.error();
                    self.with(|server, now| server.conclude(now, call, Outcome::Error(&error)));
                    return None;
                }
            }
        } else {
            None
        };
        Some(Run { clients: self.clone(), call, client, unix_ms: reruns.unix_ms.clone(), round, ended: false })
    }
}

impl Run {
    /// The client of this call, for the question at this place of the tool, such as `seats`, or `guest-2` in a loop. The next run finds the
    /// answer by the same place, the same method and the same parameters. It cannot come from the context of an invocation, which a caller writes.
    pub fn client(&self, place: &str) -> Client {
        self.client.at(self.round.clone().map(|round| (round, place.to_owned())))
    }

    /// What [`Run::set_state`] said in the run before.
    pub fn state(&self) -> Option<String> {
        locked(self.round.as_ref()?).state().map(str::to_owned)
    }

    /// Tell the next run something. **The client can read it, and cannot change it.** It stays until this is called again. Without rounds there is
    /// no next run, and this does nothing.
    pub fn set_state(&self, text: impl Into<String>) {
        if let Some(round) = &self.round {
            locked(round).set_state(text);
        }
    }

    /// Without any question, have the client repeat its call later. Then [`Run::end`] without an outcome.
    pub fn come_again(&self) {
        if let Some(round) = &self.round {
            locked(round).come_again();
        }
    }

    /// Whether a question waits to go out.
    pub fn is_asking(&self) -> bool {
        self.round.as_ref().is_some_and(|round| locked(round).is_asking())
    }

    /// `Some`: the outcome of the call. Questions of this run are not sent then. `None`: the tool ended because an answer is pending, or wants the
    /// client to come again.
    pub fn end(mut self, outcome: Option<Outcome<'_>>) -> Result<(), Unended> {
        self.ended = true;
        let (questions, failed) = match outcome.map_or_else(|| self.result().map(Some), |_| Ok(None)) {
            Ok(questions) => (questions, None),
            Err(why) => (None, Some(why)),
        };
        let outcome = outcome.or(questions.as_deref().map(Outcome::Result)).unwrap_or(NO_RESULT);
        let sent = self.clients.with(|server, now| server.conclude(now, self.call, outcome));
        // Nobody hears anything else about a call that is gone.
        sent.and_then(Result::ok).ok_or(Unended::Gone)?;
        failed.map_or(Ok(()), Err)
    }

    fn result(&self) -> Result<String, Unended> {
        let round = self.round.as_ref().ok_or(Unended::Nothing)?;
        if self.clients.with(|server, _| server.passes_states()) == Some(false) {
            return Err(Unended::StatesOff);
        }
        locked(round).result((self.unix_ms)()).map_err(|why| match why {
            Unsent::Nothing => Unended::Nothing,
            Unsent::TooLong => Unended::TooLong,
        })
    }
}

/// The question at one place of a tool.
pub(crate) struct Place {
    pub(crate) during: Arc<During>,
    pub(crate) round: Arc<Mutex<Round>>,
    pub(crate) name: String,
}

impl Serving for Place {
    /// At once, in every case. The question stays in the round when the invocation has ended.
    fn ask(&mut self, method: &str, params: &JsonValue) -> Work<'_, link::Asked> {
        if self.during.is_cancelled() {
            return Box::pin(ready(link::Asked::Over));
        }
        let asked = locked(&self.round).ask(&self.name, method, &params.text());
        Box::pin(ready(match asked {
            Asked::Answered(answer) => {
                JsonValue::parse(answer.as_bytes()).map_or(link::Asked::Over, link::Asked::Answered)
            }
            Asked::Pending => link::Asked::Pending,
            Asked::Over => {
                self.during.tell(&Notice::Limited { setting: "most_rounds" });
                link::Asked::Over
            }
        }))
    }
}
