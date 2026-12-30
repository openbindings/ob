//! For a program that runs its tool again instead of waiting. It answers a call of 2026-07-28 with its
//! questions, forgets everything, and finds all that it needs in the client's repetition. So **the repetition can reach another process**, or
//! the same one after a restart, as long as both have the same key.
//!
//! ```text
//! let mut round = Round::begin(&keys, &settings, unix_ms, principal, &message)?;
//! // Run the tool. For each of its questions:
//! match round.ask("seats", "elicitation/create", params) { Asked::Answered(answer) => …, Asked::Pending => …, Asked::Over => … }
//! // It ended without an outcome: this goes to the client as the result.
//! server.conclude(now, call, Outcome::Result(&round.result(unix_ms)?))
//! ```
//!
//! [`crate::server::Config::application_states`] has to be on, because these states are the program's and not the engine's.
//!
//! **What protects what.** The state and the key of each question carry a digest that only the key of the host can make. The state is good for
//! the same principal, method and parameters, until it runs out. The key of a question is good for that question of that call. Neither hides
//! anything: a state holds the client's own answers and what the program wrote, and **the client can read both**.
//!
//! **What is left to the program:**
//!
//! - **The key is for this program alone and for nothing else.** Another program or a test system with the same key would accept the same states.
//! - **`_meta` is not protected**, because it changes in each round. Only the other parameters are. So a tool must not take from it on whose behalf it
//!   works, such as a tenant or a role: the second round can say something else than the first.
//! - **Check rights in every run.** The principal is that of the present request, and it may have lost a right since the last round. A check that only
//!   the first run makes, noted in the state, does not see that.
//! - **A state can come from an older version of the tool.** A question that has changed is asked anew. What the program wrote, and the answers to
//!   questions that have not changed, reach the new version. So put a version into the text of [`Round::set_state`] when its meaning changes.
//! - **Neither can be used only once.** Whoever sends a repetition twice runs the tool twice, also at the same moment. A client can go back to an
//!   earlier round and answer differently. So a tool acts last, and what must happen once needs a memory that all processes share. A random id
//!   that the first run writes with [`Round::set_state`] can be the key there, because every later round brings it. A note in the state that
//!   something was done does not help: a client that never got that result does not have it, and begins again.
//! - **What a client says its person answered is the client's word,** here as everywhere, and it may be older than [`Settings::lasts_ms`].
use crate::{
    Millis, json,
    message::{Kind, Message},
    server::{INTERACTIVE, NO_ANSWERS, NO_STATE, OF_A_ROUND},
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use hmac::{Hmac, Mac};
use sha2::Sha256;
use std::{collections::BTreeMap, fmt};

/// The beginning of every state from here. [`crate::server::OWN_STATE`] is the other one.
pub const PROGRAM_STATE: &str = "program-round.";

/// The keys of the host. Every process that a repetition can reach has the same.
///
/// **A key changes in three steps, each at every process before the next one begins.** In one step a process that has the new key would give out
/// states that the others refuse, and people's answers would be lost.
///
/// | Step | Every process has | How long |
/// | --- | --- | --- |
/// | 1 | `Keys::new(old)`, then `.accepting(new)` | until the last process has it |
/// | 2 | `Keys::new(new)`, then `.accepting(old)` | until the last process has it, and from then on for [`Settings::lasts_ms`] |
/// | 3 | `Keys::new(new)` | |
///
/// The first step gives out nothing new, it only teaches the new key. In the second one the last states of the old key run out. With
/// [`Settings::bare`] a first round has no state and never runs out: whoever answers one after the third step is asked again. **When the old key
/// became known to somebody, go to `Keys::new(new)` at once.** The open questions are lost then, and that is right.
#[derive(Clone)]
pub struct Keys(Vec<Vec<u8>>);

impl Keys {
    /// The shortest key that is taken, in bytes.
    pub const LEAST: usize = 32;

    /// `None` for a key of fewer than 32 bytes. They have to come from a source of randomness, and not from a word that somebody chose.
    pub fn new(key: &[u8]) -> Option<Self> {
        Self(Vec::new()).accepting(key)
    }

    /// Also accept what this key protected, but protect nothing with it. For the first two steps of a change.
    pub fn accepting(mut self, key: &[u8]) -> Option<Self> {
        self.0.push(key.to_vec());
        (key.len() >= Self::LEAST).then_some(self)
    }
}

impl fmt::Debug for Keys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Keys({})", self.0.len())
    }
}

#[derive(Clone, Debug)]
pub struct Settings {
    /// How long a state is good. A person may have to think. **Each round gives a new state its full time,** and the answers of earlier rounds go
    /// with it. So an answer can be older than this. A tool to which that matters writes the time into its own text and looks at it.
    pub lasts_ms: Millis,
    /// How many results with questions one call may have. A tool whose question differs in each run would ask for ever. A round without a
    /// question ([`Round::come_again`]) does not count.
    pub most_rounds: u32,
    /// The longest state in bytes. The client has to send it back.
    pub most_state: usize,
    /// Leave the state out as long as it would say nothing but the time: in the first round of a program that wrote none. Such a round never
    /// runs out.
    pub bare: bool,
}
impl Default for Settings {
    fn default() -> Self {
        Self { lasts_ms: 3_600_000, most_rounds: 10, most_state: 64 << 10, bare: false }
    }
}

/// Why no tool may run for this request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// Only `tools/call`, `prompts/get` and `resources/read` can be answered with questions.
    NotAskable,
    /// The state was changed, has run out, or belongs to another call or client.
    State,
    /// Answers without a state, or answers that are none.
    Answers,
}
impl Refused {
    /// The JSON-RPC error for the client. It says no more than that the state is not good.
    pub fn error(self) -> String {
        let why = match self {
            Self::NotAskable => "this request cannot be answered with questions",
            Self::State => NO_STATE,
            Self::Answers => NO_ANSWERS,
        };
        format!(r#"{{"code":-32602,"message":{}}}"#, json::quote(why))
    }
}

/// What became of a question.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Asked {
    /// The entry of `inputResponses`, a JSON object.
    Answered(String),
    /// It goes out with [`Round::result`].
    Pending,
    /// There were [`Settings::most_rounds`] rounds already. It is not asked.
    Over,
}

/// Why there is no result with questions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unsent {
    /// Nothing was asked, and nobody said that the client should come again.
    Nothing,
    /// The state would be longer than [`Settings::most_state`].
    TooLong,
}

/// Whose call this is, and which: the sender, the method and the parameters without `_meta`.
struct Bound([String; 3]);
impl Bound {
    /// A digest over the call and these parts. Each has its length before it, so that no two lists look alike.
    fn digest(&self, key: &[u8], parts: &[&str]) -> Hmac<Sha256> {
        let mut digest = Hmac::<Sha256>::new_from_slice(key).expect("a key of any length will do");
        for part in self.0.iter().map(String::as_str).chain(parts.iter().copied()) {
            digest.update(&(part.len() as u64).to_be_bytes());
            digest.update(part.as_bytes());
        }
        digest
    }
}

/// What a digest is for, so that one for a state is never one for a question.
const FOR_STATE: &str = "state/1";
const FOR_QUESTION: &str = "question/1";

/// What a state holds.
#[derive(Default)]
struct Carried {
    until: Millis,
    round: u32,
    program: Option<String>,
    /// The keys of the questions that went out with it.
    waiting: Vec<String>,
    answers: BTreeMap<String, String>,
}
impl Carried {
    fn write(&self) -> String {
        let program = self.program.as_deref().map(|text| format!(r#""program":{},"#, json::quote(text)));
        let waiting: Vec<String> = self.waiting.iter().map(|key| json::quote(key)).collect();
        let answers: Vec<String> =
            self.answers.iter().map(|(key, answer)| format!("{}:{answer}", json::quote(key))).collect();
        format!(
            r#"{{"until":{},"round":{},{}"waiting":[{}],"answers":{{{}}}}}"#,
            self.until,
            self.round,
            program.unwrap_or_default(),
            waiting.join(","),
            answers.join(",")
        )
    }

    fn read(text: &str) -> Option<Self> {
        let state = json::object(text).ok()??;
        let number = |name: &str| json::integer(state.get(name)?);
        let answers = json::object(state.get("answers")?).ok()??;
        Some(Self {
            until: number("until")?.try_into().ok()?,
            round: number("round")?.try_into().ok()?,
            program: state.get("program").and_then(json::string),
            waiting: json::elements(state.get("waiting")?)?.into_iter().filter_map(json::string).collect(),
            answers: owned(&answers),
        })
    }
}

/// One run of a tool, from the client's request to its result.
pub struct Round {
    keys: Keys,
    settings: Settings,
    bound: Bound,
    /// What the program wrote.
    program: Option<String>,
    /// How many results with questions the client had already.
    round: u32,
    /// By the key of the question. These go into the next state.
    answers: BTreeMap<String, String>,
    /// Those that came without a state. One counts once its question was asked, because the client can write any key.
    brought: BTreeMap<String, String>,
    /// The key and the entry of `inputRequests`.
    asked: Vec<(String, String)>,
    /// How often each question was asked in this run.
    counts: BTreeMap<[String; 3], u32>,
    again: bool,
}

impl Round {
    /// The first run or a further one, which the request shows. `principal` is the sender as [`crate::server::Server::principal`] says.
    /// **`Err`: do not run the tool**, and answer with [`Refused::error`].
    pub fn begin(
        keys: &Keys,
        settings: &Settings,
        unix_ms: Millis,
        principal: Option<&str>,
        message: &Message,
    ) -> Result<Self, Refused> {
        let method = match &message.kind {
            Kind::Request { method, .. } if INTERACTIVE.contains(&method.as_str()) => method.clone(),
            _ => return Err(Refused::NotAskable),
        };
        let who = principal.map_or_else(|| "nobody".to_owned(), |name| format!("principal {name}"));
        let bound = Bound([who, method, own_params(message)]);
        let given = |name: &str| message.at(&["params", name]).ok().flatten();
        let mut brought = BTreeMap::new();
        if let Some(text) = given("inputResponses") {
            brought = owned(&json::object(text).ok().flatten().ok_or(Refused::Answers)?);
        }
        let mut carried = Carried::default();
        match given("requestState") {
            Some(state) => {
                let state = json::string(state).ok_or(Refused::State)?;
                let good = |carried: &Carried| carried.until > unix_ms;
                carried = open(keys, &bound, &state).filter(good).ok_or(Refused::State)?;
                brought.retain(|key, _| carried.waiting.contains(key));
            }
            None if given("inputResponses").is_some() => {
                if !settings.bare {
                    return Err(Refused::Answers);
                }
                carried.round = 1;
            }
            None => {}
        }
        if brought.values().any(|answer| !matches!(json::object(answer), Ok(Some(_)))) {
            return Err(Refused::Answers);
        }
        let Carried { round, program, mut answers, .. } = carried;
        // Their keys are known already, and a run that ends early must not lose any of them.
        if given("requestState").is_some() {
            answers.append(&mut brought);
        }
        Ok(Self {
            keys: keys.clone(),
            settings: settings.clone(),
            bound,
            program,
            round,
            answers,
            brought,
            asked: Vec::new(),
            counts: BTreeMap::new(),
            again: false,
        })
    }

    /// Ask the client, or get its answer when it is here already. `place` names the question in the program, such as `seats`, or `guest-2` in a
    /// loop. **The same place, method and parameters in the next run are the same question.** When one run asks the same twice, these are two, in
    /// their order. `params` is a JSON object.
    pub fn ask(&mut self, place: &str, method: &str, params: &str) -> Asked {
        let question = [place.to_owned(), method.to_owned(), json::canonical(params)];
        let count = self.counts.entry(question.clone()).or_default();
        *count += 1;
        let nth = count.to_string();
        // The first is made with the present key of the host.
        let names: Vec<String> = self.keys.0.iter().map(|key| self.name(key, &nth, &question)).collect();
        for name in &names {
            if let Some((name, answer)) = self.brought.remove_entry(name) {
                self.answers.insert(name, answer);
            }
            if let Some(answer) = self.answers.get(name) {
                return Asked::Answered(answer.clone());
            }
        }
        if self.round >= self.settings.most_rounds {
            return Asked::Over;
        }
        let entry = format!(r#"{{"method":{},"params":{params}}}"#, json::quote(method)).replace(['\r', '\n'], " ");
        self.asked.extend(names.into_iter().next().map(|name| (name, entry)));
        Asked::Pending
    }

    /// The key of the question in `inputRequests`.
    fn name(&self, key: &[u8], nth: &str, [place, method, params]: &[String; 3]) -> String {
        let digest = self.bound.digest(key, &[FOR_QUESTION, place, nth, method, params]).finalize().into_bytes();
        format!("{place}.{}", URL_SAFE_NO_PAD.encode(&digest[..16]))
    }

    /// What the program wrote in the run before.
    pub fn state(&self) -> Option<&str> {
        self.program.as_deref()
    }

    /// Give the next run something. **The client can read it.** What is there stays until this is called again.
    pub fn set_state(&mut self, text: impl Into<String>) {
        self.program = Some(text.into());
    }

    /// Without any question, let the client repeat its request later. MCP lets it come back at once, and nothing here counts how often.
    pub fn come_again(&mut self) {
        self.again = true;
    }

    /// Whether a question waits to be sent.
    pub fn is_asking(&self) -> bool {
        !self.asked.is_empty()
    }

    /// The result for the client, with all questions of this run. Its call is over then, and its repetition is a new one.
    pub fn result(&self, unix_ms: Millis) -> Result<String, Unsent> {
        if !self.is_asking() && !self.again {
            return Err(Unsent::Nothing);
        }
        let mut members = vec![r#""resultType":"input_required""#.to_owned()];
        if self.is_asking() {
            let entries: Vec<String> =
                self.asked.iter().map(|(key, entry)| format!("{}:{entry}", json::quote(key))).collect();
            members.push(format!(r#""inputRequests":{{{}}}"#, entries.join(",")));
        }
        let says_something = self.again || self.round > 0 || self.program.is_some();
        if says_something || !self.settings.bare {
            let state = self.seal(&Carried {
                until: unix_ms.saturating_add(self.settings.lasts_ms),
                round: self.round + u32::from(self.is_asking()),
                program: self.program.clone(),
                waiting: self.asked.iter().map(|(key, _)| key.clone()).collect(),
                answers: self.answers.clone(),
            });
            if state.len() > self.settings.most_state {
                return Err(Unsent::TooLong);
            }
            members.push(format!(r#""requestState":{}"#, json::quote(&state)));
        }
        Ok(format!("{{{}}}", members.join(",")))
    }

    fn seal(&self, carried: &Carried) -> String {
        let text = URL_SAFE_NO_PAD.encode(carried.write());
        let digest = self.bound.digest(&self.keys.0[0], &[FOR_STATE, &text]).finalize().into_bytes();
        format!("{PROGRAM_STATE}{text}.{}", URL_SAFE_NO_PAD.encode(digest))
    }
}

/// What a state holds, if one of these keys protected it for this call. **Nothing of it is read before that is known.**
fn open(keys: &Keys, bound: &Bound, state: &str) -> Option<Carried> {
    let (text, digest) = state.strip_prefix(PROGRAM_STATE)?.split_once('.')?;
    let digest = URL_SAFE_NO_PAD.decode(digest).ok()?;
    // The comparison takes the same time wherever the two differ.
    let is_ours = |key: &Vec<u8>| bound.digest(key, &[FOR_STATE, text]).verify_slice(&digest).is_ok();
    if !keys.0.iter().any(is_ours) {
        return None;
    }
    Carried::read(std::str::from_utf8(&URL_SAFE_NO_PAD.decode(text).ok()?).ok()?)
}

fn owned(object: &json::Object<'_>) -> BTreeMap<String, String> {
    object.members().map(|(name, value)| (name.to_owned(), value.to_owned())).collect()
}

/// The parameters that are the same in every round, written in one way.
fn own_params(message: &Message) -> String {
    let params = message.at(&["params"]).ok().flatten().unwrap_or("{}");
    let Ok(Some(object)) = json::object(params) else { return json::canonical(params) };
    let own = object.members().filter(|(name, _)| !OF_A_ROUND.contains(name));
    let own: Vec<String> = own.map(|(name, value)| format!("{}:{value}", json::quote(name))).collect();
    json::canonical(&format!("{{{}}}", own.join(",")))
}
