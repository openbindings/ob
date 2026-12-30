//! What a built-in kind's transport recorded of the requests of the last
//! call it carried, which ob reads where the call's error says nothing of
//! them: that nothing was sent, the status a server answered with, or that
//! a server rejected the credentials a request carried, and where the
//! call's context held them, which of ob's limits ended a request, or the
//! diagnostics of the response the call ended on. No interface carries it:
//! the OpenAPI provider interprets it in [super::Provider::explain].

use super::diagnosed::{self, CONTENT_SHOWN, Content, Diagnosed, FIELD_SHOWN, Form, Shown};
use crate::text;
use openbindings::{Binding, JsonRef, JsonValue, Pointer};
use openbindings_invocation::InvocationError;
use serde_json::{Map, Value};
use std::{
    cell::{Cell, OnceCell, RefCell},
    future::Future,
    ops::Range,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

tokio::task_local! {
    static CURRENT: Record;
    static DISPATCHES: Rc<DispatchState>;
}

/// The client's words for a response that the adapter itself stopped reading.
pub(super) const OBSERVATION_STOPPED: &str = "response observation stopped";

/// What ob knows of what the operation's attempts sent. Nothing was sent only
/// where that is shown: no kind was given the call, or the one that has it
/// reports what it sends and reported nothing. A call given to any other kind
/// counts as sent, and as one that may have taken effect.
#[derive(Default)]
pub struct Dispatches(Rc<DispatchState>);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InFlight {
    pub origin: String,
    pub request: MaskedRequest,
    pub repeat_hint: Option<&'static str>,
    pub unsent: bool,
    pub status: Option<u16>,
    pub earlier: Vec<SentRequest>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SentRequest {
    pub origin: String,
    pub request: MaskedRequest,
    pub status: Option<u16>,
}

impl SentRequest {
    fn evidence(&self) -> Value {
        serde_json::json!({"origin": self.origin, "request": self.request.full, "status": self.status})
    }

    pub fn line(&self) -> String {
        let status = self.status.map_or_else(String::new, |status| {
            format!(" and answered with status {status}")
        });
        format!(
            "earlier request {} to {} was sent{status}",
            self.request.line(),
            self.origin
        )
    }
}

/// Describe the last sent request separately from a redirect that was never sent.
fn route_fields(
    last: Option<&SentRequest>,
    earlier: &[SentRequest],
    destination: Option<String>,
    observed: Option<(String, Option<u16>)>,
) -> Map<String, Value> {
    let mut fields = Map::new();
    if let Some((origin, status)) = last
        .map(|last| (last.origin.clone(), last.status))
        .or(observed)
    {
        fields.insert("origin".into(), origin.into());
        if let Some(last) = last {
            fields.insert("request".into(), last.request.full.clone().into());
        }
        if let Some(status) = status {
            fields.insert("status".into(), status.into());
        }
        if let Some(destination) = destination {
            fields.insert("redirectOrigin".into(), destination.into());
        }
    } else if let Some(destination) = destination {
        fields.insert("origin".into(), destination.into());
    }
    if !earlier.is_empty() {
        fields.insert(
            "redirectedFrom".into(),
            earlier.iter().map(SentRequest::evidence).collect(),
        );
    }
    fields
}

impl InFlight {
    pub fn route_fields(&self) -> Map<String, Value> {
        if self.unsent {
            let (last, earlier) = split_requests(&self.earlier);
            route_fields(last, earlier, Some(self.origin.clone()), None)
        } else {
            let last = SentRequest {
                origin: self.origin.clone(),
                request: self.request.clone(),
                status: self.status,
            };
            route_fields(Some(&last), &self.earlier, None, None)
        }
    }
}

fn split_requests(requests: &[SentRequest]) -> (Option<&SentRequest>, &[SentRequest]) {
    requests
        .split_last()
        .map_or((None, &[]), |(last, earlier)| (Some(last), earlier))
}

#[derive(Default)]
struct DispatchState {
    count: Cell<usize>,
    /// Those of `count` that only opened the exchange that the call needs, and whether the
    /// last is one.
    openings: Cell<usize>,
    last_opens: Cell<bool>,
    effects: Cell<usize>,
    last_may_have_taken_effect: Cell<bool>,
    in_flight: RefCell<Option<PendingDispatch>>,
    /// The attempt counted last is with a kind that does not report.
    unreported: Cell<bool>,
    /// Whether anyone takes a notice, and whether the call has given its one.
    listening: Cell<bool>,
    told: Cell<bool>,
    notice: RefCell<Option<String>>,
    /// Tells another thread that something was sent, or may have been.
    acts: OnceCell<Arc<AtomicBool>>,
    /// The program that serves the call started, and whether any of the call may have
    /// reached it by now. Kept only while that is not so.
    server: RefCell<Option<Arc<AtomicBool>>>,
}

struct PendingDispatch {
    report: InFlight,
    safe: bool,
    may_have_sent: Option<Box<dyn FnOnce() -> bool>>,
    finish_on_deadline: Option<Box<dyn FnOnce()>>,
}

impl DispatchState {
    /// Something that may have an effect was sent, or may have been.
    fn sent(&self) {
        self.acts();
        self.count.set(self.count.get() + 1);
        self.last_opens.set(false);
        self.effects.set(self.effects.get() + 1);
        self.last_may_have_taken_effect.set(true);
    }

    /// The last only opens the exchange.
    fn opens(&self) {
        if !self.last_opens.replace(true) {
            self.openings.set(self.openings.get() + 1);
        }
    }

    /// The last was the call after all, or is not counted any more.
    fn opens_nothing(&self) {
        if self.last_opens.replace(false) {
            self.openings.set(self.openings.get() - 1);
        }
    }

    /// Counts the call from when it may have reached the program that serves it.
    fn look_at_server(&self) {
        let called = (self.server.borrow_mut()).take_if(|called| called.load(Ordering::SeqCst));
        if called.is_some() {
            self.opens_nothing();
            self.effects.set(self.effects.get() + 1);
            self.last_may_have_taken_effect.set(true);
        }
    }

    fn acts(&self) {
        if let Some(acts) = self.acts.get() {
            acts.store(true, Ordering::SeqCst);
        }
    }

    fn unsent(&self) {
        self.count.set(self.count.get() - 1);
        self.opens_nothing();
        if self.last_may_have_taken_effect.replace(false) {
            self.effects.set(self.effects.get() - 1);
        }
    }
}

impl Dispatches {
    /// Sets this just before anything is sent or started. It is never taken back.
    pub fn tell(&self, acts: Arc<AtomicBool>) {
        let _ = self.0.acts.set(acts);
    }

    /// Whether anything was sent, or may have been.
    pub fn any(&self) -> bool {
        self.0.count.get() != 0
    }

    /// An output value arrived, so something was sent whatever was reported.
    pub fn output_arrived(&self) {
        self.0.unreported.set(false);
        if !self.any() {
            self.0.sent();
        }
    }

    /// The attempt ended with a code that asserts that it had no effect. Of one
    /// that the kind reported, the kind says that itself.
    pub fn ended_without_effect(&self) {
        if self.0.unreported.replace(false) {
            self.rejected_last();
        }
    }

    /// The kind says after all that its attempt sent nothing.
    pub fn never_left(&self) {
        if self.0.unreported.replace(false) {
            self.0.unsent();
        }
    }

    pub fn may_have_taken_effect(&self) -> bool {
        self.0.look_at_server();
        self.0.effects.get() != 0
    }

    /// Whether something was sent or started, and nothing of it was the call: it only opened
    /// the exchange that the call needs, such as a session. So the call did nothing.
    pub fn call_not_sent(&self) -> bool {
        self.0.look_at_server();
        self.any() && self.0.openings.get() == self.0.count.get()
    }

    /// Whether a program started to serve the call, and nothing of the call reached it.
    pub fn server_waits(&self) -> bool {
        self.0.look_at_server();
        self.0.server.borrow().is_some()
    }

    pub fn rejected_last(&self) {
        self.0.look_at_server();
        if self.0.last_may_have_taken_effect.replace(false) {
            self.0.effects.set(self.0.effects.get() - 1);
        }
    }

    pub fn in_flight(&self) -> Option<InFlight> {
        self.0
            .in_flight
            .borrow()
            .as_ref()
            .map(|flight| flight.report.clone())
    }

    pub fn finish_on_deadline(&self) -> bool {
        let finish = self
            .0
            .in_flight
            .borrow_mut()
            .as_mut()
            .and_then(|flight| flight.finish_on_deadline.take());
        if let Some(finish) = finish {
            finish();
            true
        } else {
            false
        }
    }

    /// Settle dispatch evidence after the caller dropped the send future.
    /// Keep the masked request for the interruption report.
    pub fn interrupted(&self) {
        if let Some(flight) = self.0.in_flight.borrow_mut().as_mut()
            && let Some(may_have_sent) = flight.may_have_sent.take()
            && flight.report.status.is_none()
            && !may_have_sent()
        {
            self.0.unsent();
            flight.report.unsent = true;
            if !self.any() || (!flight.safe && !self.may_have_taken_effect()) {
                flight.report.repeat_hint = None;
            }
        }
    }

    pub fn observe<F: Future>(&self, call: F) -> impl Future<Output = F::Output> {
        DISPATCHES.scope(self.0.clone(), call)
    }

    /// Run `call`, and give `say` what its transport tells of it before the
    /// transport goes on.
    pub async fn telling<F: Future>(&self, call: F, mut say: impl FnMut(String)) -> F::Output {
        self.0.listening.set(true);
        let mut call = std::pin::pin!(call);
        std::future::poll_fn(|cx| {
            if let Some(notice) = self.0.notice.take() {
                say(notice);
            }
            call.as_mut().poll(cx)
        })
        .await
    }
}

/// Tell whoever runs the operation's call something about it, before its
/// first request is sent. Later requests, of a redirect or a new attempt,
/// tell nothing more. The run's warnings are out of a transport's reach.
pub async fn tell_first(notice: impl FnOnce() -> Option<String>) {
    let Ok(state) = DISPATCHES.try_with(Rc::clone) else {
        return;
    };
    if !state.listening.get() || state.told.replace(true) {
        return;
    }
    state.notice.replace(notice());
    // However the call is polled, it goes on only when the notice is taken.
    while state.notice.borrow().is_some() {
        tokio::task::yield_now().await;
    }
}

/// Track a transport attempt. If ob drops the send, read the saved evidence
/// after the future releases it.
pub fn dispatch_started<F: FnOnce() -> bool + 'static>(
    origin: &str,
    request: &MaskedRequest,
    safe: bool,
    repeat_hint: Option<&'static str>,
    may_have_sent: F,
) -> impl FnOnce(bool) + use<F> {
    let state = DISPATCHES.try_with(Rc::clone).ok();
    if let Some(state) = &state {
        state.acts();
        state.count.set(state.count.get() + 1);
        state.last_opens.set(false);
        state.effects.set(state.effects.get() + usize::from(!safe));
        state.last_may_have_taken_effect.set(!safe);
        state.in_flight.replace(Some(PendingDispatch {
            report: InFlight {
                origin: origin.to_owned(),
                request: request.clone(),
                repeat_hint,
                unsent: false,
                status: None,
                earlier: Exchange::current()
                    .map_or_else(Vec::new, |exchange| exchange.sent_requests.clone()),
            },
            safe,
            may_have_sent: Some(Box::new(may_have_sent)),
            finish_on_deadline: None,
        }));
    }
    move |sent| {
        if let Some(state) = state {
            state.in_flight.take();
            if !sent {
                state.unsent();
            }
        }
    }
}

/// Record that the attempt which started last is not the call, and only opens the exchange
/// that the call needs.
pub fn dispatch_only_opens() {
    let _ = DISPATCHES.try_with(|state| state.opens());
}

/// Record that a kind which does not report what it sends has the call.
pub(super) fn unreported_attempt() {
    let _ = DISPATCHES.try_with(|state| {
        state.sent();
        state.unreported.set(true);
    });
}

/// Record that a program is about to start, which may have an effect whatever
/// it does. The returned function takes that back when it did not start.
pub fn program_starting() -> impl FnOnce() {
    let state = DISPATCHES.try_with(Rc::clone).ok();
    if let Some(state) = &state {
        state.sent();
    }
    move || {
        if let Some(state) = state {
            state.unsent();
        }
    }
}

/// Record that a program is about to start that serves the call. The call may have an
/// effect once `called` says that it may have reached the program, and that is looked up
/// as late as somebody asks. The returned function takes all of it back when the program
/// did not start.
pub fn server_starting(called: Arc<AtomicBool>) -> impl FnOnce() {
    let state = DISPATCHES.try_with(Rc::clone).ok();
    if let Some(state) = &state {
        state.acts();
        state.look_at_server();
        state.count.set(state.count.get() + 1);
        state.last_opens.set(false);
        state.opens();
        state.last_may_have_taken_effect.set(false);
        state.server.replace(Some(called));
    }
    move || {
        if let Some(state) = state {
            state.server.take();
            state.unsent();
        }
    }
}

/// Register the native client's cancellation step for the active dispatch.
pub fn finish_dispatch_on_deadline(finish: impl FnOnce() + 'static) {
    let _ = DISPATCHES.try_with(|state| {
        if let Some(flight) = state.in_flight.borrow_mut().as_mut() {
            flight.finish_on_deadline = Some(Box::new(finish));
        }
    });
}

pub fn dispatch_status(status: Option<u16>) {
    let _ = DISPATCHES.try_with(|state| {
        if let Some(flight) = state.in_flight.borrow_mut().as_mut() {
            flight.report.status = status;
        }
    });
}

/// Isolate a call's observations and masking, including nested delegate
/// calls, holding the context the call carries ([Exchange::hold]).
pub fn observe_call<F: Future>(
    may_ask: bool,
    context: Option<JsonValue>,
    call: F,
) -> impl Future<Output = F::Output> {
    Exchange::scope(may_ask, context, call)
}

/// Keep the invocation's credentials and sent values when starting a fresh attempt.
pub fn observe_attempt<F: Future>(
    may_ask: bool,
    context: Option<JsonValue>,
    call: F,
) -> impl Future<Output = F::Output> {
    let mut record = Record::new(may_ask, context);
    let _ = CURRENT.try_with(|previous| {
        record.credentials = Rc::clone(&previous.credentials);
        record.api_keys = Rc::clone(&previous.api_keys);
        record.sent = Rc::clone(&previous.sent);
        record.last_sent = Rc::clone(&previous.last_sent);
        record.exchange.get_mut().earlier_sent = previous.last_sent.get();
    });
    CURRENT.scope(record, call)
}

pub fn may_ask() -> bool {
    Exchange::may_ask()
}

pub fn field_display() -> impl Fn(&str) -> String {
    Exchange::field_display()
}

struct Record {
    key_input: RefCell<Option<(Binding, Option<JsonValue>)>>,
    api_keys: Rc<RefCell<Vec<String>>>,
    exchange: RefCell<Exchange>,
    response: RefCell<super::openapi_r3::ResponseFacts>,
    may_ask: bool,
    /// The context the call carried, which a request's credentials came
    /// from ([Carried::context]). Never part of the [Exchange] ob reads.
    held: RefCell<Option<JsonValue>>,
    unconfigured_source: RefCell<Option<UnconfiguredSource>>,
    credential_location: Cell<Option<&'static str>>,
    /// Credentials held or carried by any attempt, never part of the
    /// [Exchange] ob reads.
    credentials: Rc<RefCell<Vec<String>>>,
    /// What the call's requests sent in a header, cookie or query
    /// parameter, which a response can echo as it echoes a credential.
    /// Never part of the [Exchange] ob reads.
    sent: Rc<RefCell<Vec<String>>>,
    /// None until a request of the call was sent, then the status its last
    /// sent request was answered with, if any. Shared across attempts,
    /// never across calls; nothing of the request itself.
    last_sent: Rc<Cell<Option<Option<u16>>>>,
}

pub(super) struct UnconfiguredSource {
    pub key: String,
    pub stored_for_other_entry: bool,
    /// Look up the document only when the kind has a sending notice to print.
    pub stored_for_other_document: std::pin::Pin<Box<dyn Future<Output = Option<String>>>>,
}

impl Record {
    fn new(may_ask: bool, held: Option<JsonValue>) -> Self {
        Self {
            key_input: RefCell::default(),
            api_keys: Rc::default(),
            exchange: RefCell::default(),
            response: RefCell::default(),
            may_ask,
            held: RefCell::new(held),
            unconfigured_source: RefCell::default(),
            credential_location: Cell::default(),
            credentials: Rc::default(),
            sent: Rc::default(),
            last_sent: Rc::default(),
        }
    }

    /// Every credential the call held or its requests carried: each string
    /// the held context has at `held`, where the kind keeps credentials, or
    /// where a request's credential came from, and what the requests
    /// carried whole.
    fn credentials(&self, held: Option<&str>) -> Vec<String> {
        let mut values = self.credentials.borrow().clone();
        values.extend(self.api_keys.borrow().iter().cloned());
        if let Some(context) = self.held.borrow().as_ref() {
            let exchange = self.exchange.borrow();
            let carried = (exchange.hops.iter())
                .flat_map(|hop| &hop.credentials)
                .filter_map(|carried| carried.context.as_deref());
            let places = held.into_iter().chain(carried);
            for place in places.filter_map(|place| place.parse::<Pointer>().ok()) {
                strings(context.at_pointer(&place), &mut values);
            }
        }
        values.sort();
        values.dedup();
        values
    }

    fn mask_forms(&self, held: Option<&str>) -> Vec<Form> {
        self.credentials(held)
            .iter()
            .chain(self.sent.borrow().iter())
            .flat_map(|value| diagnosed::forms(value))
            .collect()
    }
}

/// The escape that a text begins with, as a URL, a string or a JSON Pointer has it: its length,
/// and whether it certainly stands for a letter or a digit.
fn escape(text: &str) -> Option<(usize, bool)> {
    let hex = |digits: Option<&str>| {
        let digits = digits.filter(|it| it.bytes().all(|digit| digit.is_ascii_hexdigit()));
        digits.and_then(|digits| u32::from_str_radix(digits, 16).ok())
    };
    match text.as_bytes() {
        [b'%', ..] => {
            // Up to four of them are one character.
            let byte = |at: usize| hex(text.get(at..at + 3)?.strip_prefix('%'));
            let bytes = (0..4).map_while(|nth| byte(3 * nth)?.try_into().ok());
            let bytes: Vec<u8> = bytes.collect();
            let one = (1..=bytes.len()).find_map(|count| {
                let one = std::str::from_utf8(&bytes[..count]).ok()?;
                Some((count, one.chars().all(char::is_alphanumeric)))
            });
            let (count, letter) = one.unwrap_or((bytes.len(), false));
            (count > 0).then_some((3 * count, letter))
        }
        [b'\\', second, ..] => {
            let end = match second {
                b'u' => 6,
                b'x' => 4,
                _ => 2,
            };
            let code = hex(text.get(2..end));
            code.map(|code| {
                let letter = char::from_u32(code).is_some_and(char::is_alphanumeric);
                (end, letter)
            })
            .or_else(|| Some((1 + text[1..].chars().next()?.len_utf8(), false)))
        }
        [b'~', b'0' | b'1', ..] => Some((2, false)),
        _ => None,
    }
}

fn begins_with_a_letter(text: &str) -> bool {
    text.starts_with(char::is_alphanumeric) || escape(text).is_some_and(|(_, letter)| letter)
}

/// Whether the text certainly ends in a letter or a digit, which can be the last one of an
/// escape. A percent sign can be escaped itself.
fn ends_in_a_letter(text: &str) -> bool {
    if !text.ends_with(char::is_alphanumeric) {
        return false;
    }
    // Longer than any escape. A character that is cut in two begins none.
    let from = (text.len().saturating_sub(24)..).find(|at| text.is_char_boundary(*at));
    let mut end = text[from.unwrap_or(0)..].to_owned();
    while end.contains("%25") {
        end = end.replace("%25", "%");
    }
    let last = end.char_indices().find_map(|(at, _)| {
        let (length, letter) = escape(&end[at..])?;
        (at + length == end.len()).then_some(letter)
    });
    last.unwrap_or_else(|| end.ends_with(char::is_alphanumeric))
}

/// What hides the call's credentials in words that somebody else chose.
pub struct CredentialMask(Vec<Form>);
impl CredentialMask {
    /// For what a call was given, where no record holds it.
    pub fn of(context: JsonRef<'_>) -> Self {
        let mut values = Vec::new();
        strings(Some(context), &mut values);
        Self(values.iter().flat_map(|v| diagnosed::forms(v)).collect())
    }

    /// These words, quoted, or their beginning and how long they are. The cut goes
    /// through no credential and no mask.
    pub fn excerpt(&self, words: &str) -> String {
        const SHOWN: usize = 120;
        let shown = Shown::of(words.as_bytes(), &self.0, SHOWN).expect("UTF-8");
        let quoted = text::quoted(&shown.text);
        if !shown.cut() {
            return quoted;
        }
        let length = text::grouped(words.chars().count());
        format!("{quoted}... ({length} characters)")
    }

    /// The error without the credentials in its data, which a server can have repeated
    /// there. A challenge says what a call needs, and stays as it is.
    #[must_use]
    pub fn error(&self, error: InvocationError) -> InvocationError {
        let data = (error.data()).filter(|_| error.code() != "CONTEXT_REQUIRED");
        let Some(masked) = data.and_then(|data| self.json(&data.text())) else {
            return error;
        };
        let data = JsonValue::parse(masked).or_else(|_| JsonValue::string(diagnosed::MASK));
        InvocationError::new(error.code(), data.ok()).expect("the code of an error")
    }

    /// What ob says of a call that did not reach a delegate, or of an answer that is none.
    /// What the kind of that call tells can hold all that the delegate said.
    #[must_use]
    pub fn carrier(&self, mut carrier: super::Carrier) -> super::Carrier {
        let own = carrier.why.iter_mut().chain(&mut carrier.unasked);
        for said in own.chain(&mut carrier.details) {
            *said = self.whole_words(said);
        }
        if let Some(it) = &mut carrier.explanation {
            let told = it.words.iter_mut().chain(&mut it.details);
            for said in told.chain(&mut it.json_details) {
                *said = (Shown::of(said.as_bytes(), &self.0, said.len()).expect("UTF-8")).text;
            }
        }
        carrier
    }

    /// A sentence of ob's with a name, a number or a JSON Pointer of somebody else's in it, or
    /// such a name alone. A credential can be as short as a part of `status`. So it is masked
    /// only as a whole word: no letter or digit of it goes on in one beside it. An escape there
    /// counts as what it stands for, and where that is not certain the credential is masked.
    fn whole_words(&self, said: &str) -> String {
        let in_a_pointer = self.0.iter().filter_map(|form| match form {
            Form::Literal(value) if value.contains(['~', '/']) => {
                Some(Form::Literal(value.replace('~', "~0").replace('/', "~1")))
            }
            _ => None,
        });
        let in_a_pointer: Vec<_> = in_a_pointer.collect();
        let whole = |at: usize| {
            let (before, rest) = said.split_at(at);
            (self.0.iter().chain(&in_a_pointer))
                .map(|form| diagnosed::match_length(std::slice::from_ref(form), rest))
                .filter(|end| {
                    let (value, after) = rest.split_at(*end);
                    let goes_on =
                        value.starts_with(char::is_alphanumeric) && ends_in_a_letter(before);
                    *end > 0
                        && !goes_on
                        && !(begins_with_a_letter(after) && ends_in_a_letter(value))
                })
                .max()
                .unwrap_or(0)
        };
        Shown::masked(said, said.len(), whole).text
    }

    /// A JSON text with each string and number masked by itself, so that it stays JSON. None
    /// where it holds nothing to mask. It can be nested too deep for a recursion.
    ///
    /// A credential can be as short as a part of `status` or of 401. So one is masked in a
    /// member's name only as a whole word, and a number only where it is the whole of it.
    fn json(&self, text: &str) -> Option<String> {
        if self.0.is_empty() {
            return None;
        }
        let quoted = |words: &str| Value::from(words).to_string();
        let masked = |words: &str| {
            let shown = Shown::of(words.as_bytes(), &self.0, words.len()).expect("UTF-8");
            Some(shown.text).filter(|shown| shown != words)
        };
        let is_one = |words: &str| {
            !words.is_empty() && diagnosed::match_length(&self.0, words) == words.len()
        };
        let (mut out, mut rest, mut holds) = (String::with_capacity(text.len()), text, false);
        while let Some(first) = rest.chars().next() {
            let is_number = |c: char| matches!(c, '0'..='9' | '-' | '+' | '.' | 'e' | 'E');
            let (token, instead) = match first {
                '"' => {
                    let token = &rest[..string_length(rest)];
                    let is_name = rest[token.len()..].trim_start().starts_with(':');
                    let instead = match serde_json::from_str::<String>(token) {
                        Ok(name) if is_name => Some(self.whole_words(&name))
                            .filter(|shown| *shown != name)
                            .map(|shown| quoted(&shown)),
                        Err(_) if is_name => None,
                        Ok(words) => masked(&words).map(|shown| quoted(&shown)),
                        // Half a character, so nobody can tell what else it says.
                        Err(_) => Some(quoted(diagnosed::MASK)),
                    };
                    (token, instead)
                }
                '0'..='9' | '-' => {
                    let end = rest.find(|c| !is_number(c)).unwrap_or(rest.len());
                    let token = &rest[..end];
                    (token, is_one(token).then(|| quoted(diagnosed::MASK)))
                }
                _ => (&rest[..first.len_utf8()], None),
            };
            holds |= instead.is_some();
            out.push_str(instead.as_deref().unwrap_or(token));
            rest = &rest[token.len()..];
        }
        holds.then_some(out)
    }
}
/// How long the JSON string is that this text begins with, with both quotes.
fn string_length(text: &str) -> usize {
    let mut escaped = false;
    for (at, byte) in text.bytes().enumerate().skip(1) {
        match byte {
            _ if escaped => escaped = false,
            b'\\' => escaped = true,
            b'"' => return at + 1,
            _ => {}
        }
    }
    text.len()
}

/// What hides the call's credentials and sent values in what ob says. Each
/// value is masked where it enters a sentence, and ob's own words are not: a
/// user name of one letter would else be cut out of them.
#[derive(Default)]
pub(super) struct MessageMask {
    credentials: Vec<Form>,
    sent: Vec<Form>,
}

impl MessageMask {
    pub(super) fn for_call(credentials: Option<JsonRef<'_>>) -> Self {
        Self::with_location(credentials, None)
    }

    fn with_location(credentials: Option<JsonRef<'_>>, location: Option<&str>) -> Self {
        let mut values = Vec::new();
        let mut sent = Vec::new();
        let _ = CURRENT.try_with(|record| {
            values = record.credentials(location.or(record.credential_location.get()));
            sent = record
                .sent
                .borrow()
                .iter()
                .flat_map(|v| diagnosed::forms(v))
                .collect();
        });
        // Preflight can have context before the transport has seen it.
        strings(credentials, &mut values);
        values.sort();
        values.dedup();
        Self {
            credentials: values.iter().flat_map(|v| diagnosed::forms(v)).collect(),
            sent,
        }
    }

    pub(super) fn words(&self, text: &str) -> String {
        if self.credentials.is_empty() {
            return text.to_owned();
        }
        Shown::of(text.as_bytes(), &self.credentials, text.len())
            .expect("UTF-8")
            .text
    }

    /// Replacing part of a JSON pointer with a marker can point to a
    /// different member. Stop before the first affected token, even
    /// when a match starts on a separator or spans multiple tokens.
    pub(super) fn context_pointer<'a>(&self, pointer: &'a str) -> &'a str {
        if self.credentials.is_empty() {
            return pointer;
        }
        let matches = |text: &str| diagnosed::match_length(&self.credentials, text) != 0;
        let mut parent = 0;
        for (at, ch) in pointer.char_indices() {
            if ch == '/' {
                // A reader also has the decoded token. A slash or a tilde
                // inside the protected text need not occur literally here.
                let token = pointer[at + 1..].split('/').next().unwrap_or_default();
                if token.contains('~') {
                    let name = token.replace("~1", "/").replace("~0", "~");
                    if name.char_indices().any(|(i, _)| matches(&name[i..])) {
                        return &pointer[..at];
                    }
                }
                parent = at;
            }
            if matches(&pointer[at..]) {
                return &pointer[..parent];
            }
        }
        pointer
    }

    // The URL parser canonicalizes the host's case. Other parts of an origin
    // and echoed request values retain the usual case-sensitive comparison.
    fn origin(&self, origin: &str, echoed: bool) -> String {
        if self.credentials.is_empty() && (!echoed || self.sent.is_empty()) {
            return origin.to_owned();
        }
        let host = origin.split_once("://").map(|(scheme, authority)| {
            let host = if authority.starts_with('[') {
                authority
                    .split_once(']')
                    .map_or(authority, |(host, _)| host)
            } else {
                authority
                    .split_once(':')
                    .map_or(authority, |(host, _)| host)
            };
            let start = scheme.len() + 3;
            start..start + host.len()
        });
        Shown::masked(origin, origin.len(), |at| {
            let tail = &origin[at..];
            let mut bytes = diagnosed::match_length(&self.credentials, tail);
            if let Some(host) = &host
                && host.contains(&at)
            {
                let tail = &origin.as_bytes()[at..host.end];
                for form in &self.credentials {
                    if let Form::Literal(value) = form
                        && tail
                            .get(..value.len())
                            .is_some_and(|s| s.eq_ignore_ascii_case(value.as_bytes()))
                    {
                        bytes = bytes.max(value.len());
                    }
                }
            }
            if echoed {
                bytes = bytes.max(diagnosed::match_length(&self.sent, tail));
            }
            bytes
        })
        .text
    }

    /// A sentence of fixed words and values. No ranges means no span
    /// information: search all bytes. An empty slice denotes fixed wording. A
    /// credential that only begins or ends in a value is masked whole. Both
    /// classes are compared on the original bytes, so replacements cannot split
    /// a credential across two spans.
    pub(super) fn sentence(
        &self,
        text: &str,
        values: Option<&[Range<usize>]>,
        limit: usize,
    ) -> Shown {
        let Some(values) = values else {
            return self.show(text, None, limit);
        };
        Shown::masked(text, limit, |at| {
            let credential = diagnosed::match_length(&self.credentials, &text[at..]);
            let is_said = next(values, at).is_some_and(|range| range.start < at + credential);
            (if is_said { credential } else { 0 }).max(diagnosed::match_length(
                &self.sent,
                value_at(text, values, at),
            ))
        })
    }

    /// Text that is not ob's: credentials are masked throughout, and other sent
    /// values in the ranges, or everywhere without any.
    pub(super) fn show(&self, text: &str, values: Option<&[Range<usize>]>, limit: usize) -> Shown {
        Shown::masked(text, limit, |at| self.match_length(text, values, at))
    }

    /// How many bytes at `at` echo a credential, or in a value a sent one.
    fn match_length(&self, text: &str, values: Option<&[Range<usize>]>, at: usize) -> usize {
        let value = match values {
            None => &text[at..],
            Some(values) => value_at(text, values, at),
        };
        diagnosed::match_length(&self.credentials, &text[at..])
            .max(diagnosed::match_length(&self.sent, value))
    }
}

/// The first of `values`, which are in order, that does not end before `at`.
fn next(values: &[Range<usize>], at: usize) -> Option<&Range<usize>> {
    values.get(values.partition_point(|range| range.end <= at))
}

/// What is left from `at` on of the value there, if one of `values` is.
fn value_at<'a>(text: &'a str, values: &[Range<usize>], at: usize) -> &'a str {
    next(values, at)
        .filter(|range| range.start <= at)
        .map_or("", |range| &text[at..range.end])
}

/// Each string in `value`, at any depth, such as the username and the
/// password of a Basic credential; never a member's name.
fn strings(value: Option<JsonRef<'_>>, out: &mut Vec<String>) {
    let Some(value) = value else { return };
    if let Some(text) = value.as_str() {
        out.push(text.into_owned());
    } else if let Some(members) = value.members() {
        for member in members {
            strings(Some(member.value), out);
        }
    } else if let Some(elements) = value.elements() {
        for element in elements {
            strings(Some(element), out);
        }
    }
}

fn credential_forms() -> Vec<Form> {
    CURRENT
        .try_with(|record| {
            (record.credentials(Some(record.credential_location.get().unwrap_or(""))))
                .iter()
                .flat_map(|value| diagnosed::forms(value))
                .collect()
        })
        .unwrap_or_default()
}

/// The native transport's words for a connection, TLS included, that could
/// not be made, so nothing was sent, when it names no narrower cause. A
/// missed connect deadline reads this way too.
pub const CONNECT_FAILED: &str = "connection or TLS establishment failed";

/// Every one of the native transport's words for a connection that could
/// not be made, so nothing was sent: the narrower causes it names when it
/// can tell them apart, and [CONNECT_FAILED].
pub const CONNECT_FAILURES: [&str; 4] = [
    "DNS resolution failed",
    "connection refused",
    "TLS establishment failed",
    CONNECT_FAILED,
];

/// Whether the transport's words for a failure say that no connection
/// could be made, so nothing was sent.
pub fn unconnected(failure: Option<&str>) -> bool {
    failure.is_some_and(|failure| CONNECT_FAILURES.contains(&failure))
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
    /// `connection refused`.
    pub failure: Option<String>,
    /// The limit of ob's own that ended it, when one did, which ob names in
    /// place of the transport's words.
    pub bound: Option<Bound>,
    /// The credentials it carried.
    pub credentials: Vec<Carried>,
    /// The proxy it went through, by its host and port, when one carried
    /// it: a connection that could not be made was then the proxy's, or
    /// one through it.
    pub proxy: Option<String>,
}

impl Hop {
    /// Whether no connection to its origin could be made, TLS included: the
    /// service may be elsewhere.
    pub fn unconnected(&self) -> bool {
        unconnected(self.failure.as_deref()) || matches!(self.bound, Some(Bound::Connect(_)))
    }
}

/// A limit ob keeps on one request of a built-in kind, its host policy
/// (OA31-112 leaves timeouts and size bounds to the host), named when a
/// request reaches it so the failure says which one ended it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bound {
    /// No connection, TLS included, was made: it failed, or took longer
    /// than this. Nothing was sent.
    Connect(Duration),
    /// The status and headers of a response were not there within this long,
    /// counted from connecting.
    Answer(Duration),
    /// The response body passed this many bytes.
    Body(usize),
}

impl Bound {
    /// ob's words for it, after what the request showed.
    pub(super) fn words(self) -> String {
        match self {
            Self::Connect(limit) => format!(
                "{CONNECT_FAILED} or took longer than {}, ob's limit on connecting",
                span(limit)
            ),
            Self::Answer(limit) => format!(
                "no response came within {}, ob's limit on waiting for one",
                span(limit)
            ),
            Self::Body(bytes) => {
                let size = match bytes.is_multiple_of(1 << 20) {
                    true => format!("{} MiB", bytes >> 20),
                    false => format!("{bytes} bytes"),
                };
                format!("its body exceeds {size}, ob's limit on a response body")
            }
        }
    }
}

/// A duration in whole seconds, or else in milliseconds: `30 seconds`.
fn span(limit: Duration) -> String {
    let (n, unit) = if limit.subsec_nanos() == 0 {
        (limit.as_secs(), "second")
    } else {
        (limit.as_millis() as u64, "millisecond")
    };
    let plural = if n == 1 { "" } else { "s" };
    format!("{n} {unit}{plural}")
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RedirectConsent {
    NeedsTerminal,
    Declined,
    TerminalClosed,
    TerminalUnavailable,
    /// It leads where an interface read from an address may not.
    Barred(&'static str),
}

impl RedirectConsent {
    pub(crate) fn reason(self) -> &'static str {
        match self {
            Self::NeedsTerminal => "body-resend-needs-confirmation",
            Self::Declined => "body-resend-declined",
            Self::TerminalClosed => "body-resend-confirmation-closed",
            Self::TerminalUnavailable => "body-resend-confirmation-unreadable",
            Self::Barred(_) => "not-from-an-address",
        }
    }

    pub fn message(self) -> &'static str {
        match self {
            Self::NeedsTerminal => "resending the request body needs confirmation at a terminal",
            Self::Declined => "you declined to resend the request body",
            Self::TerminalClosed => {
                "terminal input ended before you confirmed resending the request body"
            }
            Self::TerminalUnavailable => {
                "ob could not read confirmation to resend the request body"
            }
            Self::Barred(why) => why,
        }
    }
}

/// What a call's requests showed, in the order they were sent. A call that
/// sent no request, such as one refused first, has none.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Exchange {
    /// The host policy that stopped this attempt before its next request.
    pub stop_reason: Option<RedirectConsent>,
    /// What to do about it, where the host says that.
    pub stop_hint: Option<String>,
    pub hops: Vec<Hop>,
    /// Method and masked target of the last dispatched request.
    pub request: Option<MaskedRequest>,
    /// Dispatched requests of this attempt, including those before a redirect.
    pub sent_requests: Vec<SentRequest>,
    /// Some when an earlier attempt of the call sent a request, with the
    /// status the last one was answered with, if any, so a retry that sent
    /// nothing is not said to be all the call sent.
    pub earlier_sent: Option<Option<u16>>,
    /// The diagnostics of the response the call ended on, when its kind
    /// gave them: for the OpenAPI kinds, a status the binding does not map
    /// or a response that cannot become a value (OA31-134).
    pub diagnosed: Option<Box<Diagnosed>>,
    /// The redirect in place of the last answer, where ob did not follow it.
    pub refused_redirect: Option<RefusedRedirect>,
    /// The question that a server of a pull did not answer in ob's time.
    pub unanswered: Option<Unanswered>,
    /// What went wrong with a program that ob talks to.
    pub program_trouble: Option<ProgramTrouble>,
}

/// A question that was open for too long, whatever came before its answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unanswered {
    /// Who was asked, for a person.
    pub server: String,
    pub question: String,
    pub limit: Duration,
}
impl Unanswered {
    pub(super) fn words(&self) -> String {
        format!(
            "{} did not answer {} within {}, ob's limit on each answer in a pull",
            text::excerpt(&self.server),
            text::excerpt(&self.question),
            span(self.limit)
        )
    }
}

/// Why a program that ob talks to gave no answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProgramTrouble {
    NotStarted(NoStart),
    /// It ended, or wrote something that is no message. This is the end of what it wrote
    /// to standard error.
    Silent(ob_tool::Tail),
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoStart {
    pub why: ob_tool::NotStarted,
    /// Windows would run it through its shell.
    pub shell_script: bool,
}

/// A redirect that ob did not follow to another origin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefusedRedirect {
    /// The method of the message that was redirected.
    pub request: Option<String>,
    pub from: String,
    pub to: String,
    /// Where the address rule says no, after "because". Otherwise nobody has allowed it.
    pub barred: Option<&'static str>,
    pub hint: String,
}

/// The fields ob masks before displaying the kind's response diagnostic.
pub struct Response<'a> {
    /// The canonical origin of the request it answered.
    pub origin: &'a str,
    pub status: u16,
    /// The kind's reason, masked at its marked value spans.
    pub reason: Option<Shown>,
    /// Whether the reason began by saying that the status made the call fail.
    /// Those words are not in `reason`.
    pub failed: bool,
    /// Its `Retry-After` field value, when it has one.
    pub retry_after: Option<&'a str>,
    /// Its content, when it has some the kind could give.
    pub content: Option<&'a [u8]>,
    /// The proxy whose response it is, when a proxy answered.
    pub proxy: Option<String>,
    /// Where the context the call carried keeps credentials under the
    /// kind's definition, as a JSON Pointer: every string there is masked.
    pub credentials: Option<&'a str>,
}

/// The full masked request for JSON and its shorter form for text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MaskedRequest {
    pub full: String,
    pub preview: Option<String>,
    /// The masked method and path when the original target had a query.
    pub without_query: Option<String>,
}

impl MaskedRequest {
    pub fn line(&self) -> &str {
        self.preview.as_deref().unwrap_or(&self.full)
    }
}

impl Exchange {
    /// Scope a new record to polling one call. Independent calls may be
    /// interleaved on the same runtime, including delegate queries.
    pub fn observe<F: Future>(may_ask: bool, call: F) -> impl Future<Output = F::Output> {
        Self::scope(may_ask, None, call)
    }

    /// The record's future is the call's own, beside the record: no async
    /// layer of its own, which would keep a second copy of the call's
    /// future (rust-lang/rust#62958) and, in a build without optimization,
    /// add frames sized to it on every poll.
    fn scope<F: Future>(
        may_ask: bool,
        held: Option<JsonValue>,
        call: F,
    ) -> impl Future<Output = F::Output> {
        CURRENT.scope(Record::new(may_ask, held), call)
    }

    /// Record why the first request of this attempt has no context for its source.
    pub fn unconfigured_source(
        source: &str,
        stored_for_other_entry: bool,
        stored_for_other_document: impl Future<Output = Option<String>> + 'static,
    ) {
        let _ = CURRENT.try_with(|record| {
            record.unconfigured_source.replace(Some(UnconfiguredSource {
                key: source.to_owned(),
                stored_for_other_entry,
                stored_for_other_document: Box::pin(stored_for_other_document),
            }))
        });
    }

    pub(super) fn take_unconfigured_source() -> Option<UnconfiguredSource> {
        CURRENT
            .try_with(|record| record.unconfigured_source.take())
            .ok()
            .flatten()
    }

    /// Hold the context the call carries, where its requests' credentials
    /// come from, retaining those credentials for diagnostics across attempts.
    pub fn hold(context: Option<JsonValue>, credential_location: &'static str) {
        let _ = CURRENT.try_with(|record| {
            let mut credentials = record.credentials.borrow_mut();
            if let Some(context) = &context {
                strings(context.at(credential_location), &mut credentials);
            }
            *record.held.borrow_mut() = context;
            record.credential_location.set(Some(credential_location));
        });
    }

    /// Check a choice without handing the context or its credentials to diagnostics.
    pub(super) fn held_choice_matches(
        name: &str,
        matches: impl FnOnce(JsonRef<'_>) -> bool,
    ) -> bool {
        CURRENT
            .try_with(|record| {
                record
                    .held
                    .borrow()
                    .as_ref()
                    .and_then(|context| context.get(name))
                    .is_some_and(matches)
            })
            .unwrap_or(false)
    }

    pub fn capture_key_input(binding: &Binding) {
        let _ = CURRENT.try_with(|record| record.key_input.replace(Some((binding.clone(), None))));
    }

    pub fn accepted_key_input(value: &JsonValue) {
        let _ = CURRENT.try_with(|record| {
            if let Some((_, first)) = record.key_input.borrow_mut().as_mut() {
                first.get_or_insert_with(|| value.clone());
            }
        });
    }

    pub fn take_key_input() -> Option<(Binding, Option<JsonValue>)> {
        CURRENT
            .try_with(|record| record.key_input.take())
            .ok()
            .flatten()
    }

    pub fn withhold_input_keys(values: Vec<String>) {
        let _ = CURRENT.try_with(|record| record.api_keys.borrow_mut().extend(values));
    }

    /// Redact the call's credentials, the keys a caller gave as input among
    /// them, from words ob prints about a call. A result the service returned
    /// is the caller's and is never changed.
    pub fn mask_credential_text(text: &str) -> String {
        let forms = credential_forms();
        if forms.is_empty() {
            return text.to_owned();
        }
        Shown::of(text.as_bytes(), &forms, text.len())
            .expect("UTF-8")
            .text
    }

    /// What the call holds back by now, for a task that is not the call's own.
    pub fn credential_mask() -> CredentialMask {
        CredentialMask(credential_forms())
    }

    /// Note values a request of the call carried as credentials beyond what
    /// its context held, so what ob keeps of a response never shows them.
    pub fn withhold(values: impl IntoIterator<Item = String>) {
        let _ = CURRENT.try_with(|record| record.credentials.borrow_mut().extend(values));
    }

    /// With dispatch observations, check that a request using the answer was
    /// sent. A credential answer must have been carried by that request.
    pub fn sent_with_answer(answer: &JsonValue) -> Option<bool> {
        CURRENT
            .try_with(|record| {
                let location = record.credential_location.get()?;
                let credential_answer = answer.at(location).is_some();
                Some(record.exchange.borrow().hops.iter().any(|hop| {
                    (hop.dispatched || hop.status.is_some())
                        && (!credential_answer
                            || hop.credentials.iter().any(|carried| {
                                carried
                                    .context
                                    .as_deref()
                                    .is_some_and(|at| answer.at(at).is_some())
                            }))
                }))
            })
            .ok()
            .flatten()
    }

    /// Note values a request of the call sent in a header, cookie or query
    /// parameter, so what ob keeps of a response never shows them: a key a
    /// description declares as a parameter is input, not a credential, and
    /// a server can echo it as it echoes one (the kinds' section 13). Length
    /// says nothing about whether a value is secret, so a short one counts
    /// too. Body values are never noted: they are what an error message
    /// usefully repeats. Nothing outside a record.
    pub fn sent(values: impl IntoIterator<Item = String>) {
        let _ = CURRENT.try_with(|record| record.sent.borrow_mut().extend(values));
    }

    /// Keep the diagnostics of the response the call ends on, masked and
    /// cut as ob shows them: every credential the call held or its
    /// requests carried, in the context where the kind keeps credentials
    /// or a request's came from, or carried whole, and every value they
    /// sent in a header, cookie or query parameter ([Exchange::sent]), is
    /// masked in each form a response repeats it in, and at most
    /// [CONTENT_SHOWN] bytes of content and [FIELD_SHOWN] of `Retry-After`
    /// are kept. Nothing outside a record.
    pub(super) fn masked_response(response: Response<'_>) -> Option<Diagnosed> {
        CURRENT
            .try_with(|record| {
                let forms = record.mask_forms(response.credentials);
                let shown = |value: &[u8], bound| Shown::of(value, &forms, bound);
                Diagnosed {
                    origin: response.origin.to_owned(),
                    status: response.status,
                    reason: response.reason,
                    failed: response.failed,
                    retry_after: (response.retry_after)
                        .and_then(|value| shown(value.as_bytes(), FIELD_SHOWN)),
                    content: response.content.map(|content| {
                        shown(content, CONTENT_SHOWN)
                            .map_or(Content::Octets(content.len()), Content::Text)
                    }),
                    proxy: response.proxy,
                }
            })
            .ok()
    }

    #[cfg(test)]
    fn diagnose(response: Response<'_>) {
        let diagnosed = Self::masked_response(response).map(Box::new);
        let _ = CURRENT.try_with(|record| record.exchange.borrow_mut().diagnosed = diagnosed);
    }

    /// Interpret the host's observations before leaving this kind.
    pub fn explanation(
        &self,
        error: Option<&InvocationError>,
        unmapped: bool,
        hints: Option<&dyn super::CallHints>,
    ) -> super::Explanation {
        let mut explanation = super::Explanation {
            notes: self.redirected_content().into_iter().collect(),
            service_answered: self.answered(),
            ..Default::default()
        };
        let Some(error) = error else {
            return explanation;
        };
        if error.context_required().is_some()
            && let Some(hop) = self.rejected()
        {
            let mask = MessageMask::for_call(None);
            let schemes = || hop.credentials.iter().map(|c| c.scheme.as_str());
            let alike = crate::text::Alike::logins(schemes());
            let shown: Vec<_> = schemes()
                .map(|name| mask.words(&crate::text::login_name(name)) + alike.mark(name))
                .collect();
            let names = match shown.split_last() {
                Some((last, [])) => last.clone(),
                Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
                None => String::new(),
            };
            explanation.rejected = Some(super::Rejected {
                said: self.status_line(format!(
                    "the server at {} rejected the credentials for {names}, answering {}",
                    self.shown_origin(&hop.origin, &mask),
                    hop.status.expect("answered")
                )),
                carried: schemes().map(str::to_owned).collect(),
                held: hop
                    .credentials
                    .iter()
                    .filter_map(|c| c.context.clone())
                    .collect(),
            });
        }
        explanation.attempt_timed_out = matches!(self.bound(), Some(Bound::Answer(_)));
        let unsent = self.unsent();
        explanation.unreached = unsent.is_some()
            && !matches!(
                error.code(),
                "ERR_REFUSED" | "ERR_CANCELLED" | "CONTEXT_REQUIRED"
            );
        if error.data().is_none() {
            explanation.words = self.said();
            explanation.names_unsent = unsent.is_some();
            explanation.details.extend(self.content());
            if unmapped
                && self
                    .hops
                    .last()
                    .is_some_and(|h| h.status.is_some() && h.bound.is_none() && h.failure.is_none())
            {
                explanation.outcome = self.ending(true).map(|mut end| {
                    end.why.truncate(end.why.trim_end_matches('.').len());
                    end
                });
            }
        }
        if explanation.attempt_timed_out {
            explanation.hints.push("--timeout gives the call a deadline of its own, such as --timeout 2m, in place of ob's limit on waiting for a response".into());
        }
        if let Some(hints) = hints
            && unsent.is_some_and(|h| h.unconnected() && h.proxy.is_none())
        {
            explanation.hints.extend(hints.destination());
        }
        explanation
    }

    /// Display one field of a rejected output with the same bound and
    /// masking as a response header. Until the kind names its credential
    /// location, mask every string it was given in context.
    pub fn field_display() -> impl Fn(&str) -> String {
        Self::field_display_with_limit(FIELD_SHOWN)
    }

    pub(super) fn field_display_with_limit(bound: usize) -> impl Fn(&str) -> String {
        let forms = CURRENT
            .try_with(|record| {
                record.mask_forms(Some(record.credential_location.get().unwrap_or("")))
            })
            .unwrap_or_default();
        move |field| {
            Shown::of(field.as_bytes(), &forms, bound)
                .expect("a string is UTF-8")
                .line()
        }
    }

    /// Mask a value supplied by another service against both the invocation's
    /// credentials and secrets from the exchange that produced it.
    pub fn masked_field(text: &str, extra: &[&str], bound: usize) -> Shown {
        let mut forms = CURRENT
            .try_with(|record| record.mask_forms(None))
            .unwrap_or_default();
        forms.extend(extra.iter().flat_map(|value| diagnosed::forms(value)));
        Shown::of(text.as_bytes(), &forms, bound).expect("a string is UTF-8")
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

    /// Origins for notices about the next request. Compare the actual origins
    /// before masking either one for display.
    pub fn request_origins(origin: &str) -> (Option<String>, String) {
        let mask = MessageMask::for_call(None);
        CURRENT.with(|record| {
            let exchange = record.exchange.borrow();
            let Some(last) = exchange.hops.last() else {
                return (None, mask.origin(origin, false));
            };
            let previous =
                (last.origin != origin).then(|| exchange.shown_origin(&last.origin, &mask));
            (previous, mask.origin(origin, true))
        })
    }

    pub fn stopped(reason: RedirectConsent, hint: Option<String>) {
        CURRENT.with(|record| {
            let mut exchange = record.exchange.borrow_mut();
            exchange.stop_reason = Some(reason);
            exchange.stop_hint = hint;
        });
    }

    pub fn record(hop: Hop) {
        CURRENT.with(|record| record.exchange.borrow_mut().hops.push(hop));
    }

    /// The same for a call that can have any number of requests to one server: one that
    /// ended as the last one did is not kept beside it. Nothing outside a record.
    pub fn record_change(hop: Hop) {
        let _ = CURRENT.try_with(|record| {
            let hops = &mut record.exchange.borrow_mut().hops;
            if hops.last() != Some(&hop) {
                hops.push(hop);
            }
        });
    }

    /// None where another exchange begins, which can end for another reason.
    pub fn refuse_redirect(refused: Option<RefusedRedirect>) {
        let _ = CURRENT.try_with(|record| {
            record.exchange.borrow_mut().refused_redirect = refused;
        });
    }

    /// Nothing outside a record.
    pub fn gave_up_on(unanswered: Unanswered) {
        let _ = CURRENT.try_with(|record| {
            record.exchange.borrow_mut().unanswered = Some(unanswered);
        });
    }

    pub fn program_failed(trouble: ProgramTrouble) {
        let _ = CURRENT.try_with(|record| {
            record.exchange.borrow_mut().program_trouble = Some(trouble);
        });
    }

    /// How a call or a pull ended whose last answer was such a redirect. It names the message
    /// that was redirected, unless `what` stands for it.
    pub(super) fn refused_redirect_ending(&self, what: Option<&str>) -> Option<super::Ending> {
        let refused = self.refused_redirect.as_ref()?;
        let what = what.or(refused.request.as_deref()).unwrap_or("a request");
        let mask = MessageMask::for_call(None);
        let (from, to) = (
            mask.origin(&refused.from, false),
            mask.origin(&refused.to, true),
        );
        let since = match refused.barred {
            Some(why) => format!("because {why}"),
            None => "since nobody has allowed that address".into(),
        };
        Some(super::Ending {
            how: format!(
                "{from} redirects {what} to {to}, and ob does not follow it there, {since}"
            ),
            why: ". This request was not sent".into(),
        })
    }

    pub(super) fn response_facts() -> super::openapi_r3::ResponseFacts {
        CURRENT
            .try_with(|r| r.response.borrow().clone())
            .unwrap_or_default()
    }

    pub(super) fn set_response(facts: super::openapi_r3::ResponseFacts) {
        let _ = CURRENT.try_with(|r| r.response.replace(facts));
    }

    pub fn record_request(hop: Hop, request: MaskedRequest) {
        let origin = Self::request_origins(&hop.origin).1;
        CURRENT.with(|record| {
            let mut exchange = record.exchange.borrow_mut();
            exchange.request = (hop.dispatched || hop.status.is_some()).then_some(request);
            if let Some(request) = exchange.request.clone() {
                record.last_sent.set(Some(hop.status));
                exchange.sent_requests.push(SentRequest {
                    origin,
                    request,
                    status: hop.status,
                });
            }
            exchange.hops.push(hop);
        });
    }

    /// The first request's names and path come from the binding. In a
    /// redirect, the responder chose the whole target and can echo values
    /// anywhere in it. Credentials are masked throughout either target, and
    /// not in the method before it, which is `method` bytes with its space.
    pub fn request_mask<'a>(
        text: &'a str,
        method: usize,
        credentials: &str,
        values: Vec<Range<usize>>,
    ) -> impl Fn(usize) -> Shown + use<'a> {
        let mask = MessageMask::with_location(None, Some(credentials));
        let values = CURRENT
            .try_with(|record| record.exchange.borrow().hops.is_empty())
            .unwrap_or(true)
            .then_some(values);
        move |limit| {
            Shown::masked(text, limit, |at| match at < method {
                true => 0,
                false => mask.match_length(text, values.as_deref(), at),
            })
        }
    }

    pub fn status_line(&self, message: String) -> String {
        match &self.request {
            Some(request) => format!("{}: {message}", request.line()),
            None => message,
        }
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

    pub(super) fn earlier_lines(&self) -> impl Iterator<Item = String> + '_ {
        let earlier = if self.request.is_some() {
            split_requests(&self.sent_requests).1
        } else {
            &self.sent_requests
        };
        earlier.iter().map(SentRequest::line)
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

    /// The limit of ob's own that ended the request the call ended on, when
    /// one did.
    pub fn bound(&self) -> Option<Bound> {
        self.hops.last()?.bound
    }

    /// The `Retry-After` value of the response the call ended on, as given,
    /// after the status: `, Retry-After: 7`. ob never waits on it.
    fn retry_after(&self) -> String {
        let shown = self.diagnosed.as_ref().and_then(|d| d.retry_after.as_ref());
        shown.map_or_else(String::new, |value| {
            format!(", Retry-After: {}", value.line())
        })
    }

    /// Only the initial request supplies its own origin. A later hop can
    /// echo a sent value even if a redirect led back to the initial origin.
    pub(super) fn shown_origin(&self, origin: &str, mask: &MessageMask) -> String {
        mask.origin(
            origin,
            !matches!(self.hops.first(), Some(first) if first.origin == origin)
                || self.hops.len() > 1,
        )
    }

    pub(super) fn route_fields(
        &self,
        redirect: Option<&str>,
        response: Option<(&str, u16)>,
        mask: &MessageMask,
    ) -> Map<String, Value> {
        let (last, earlier) = split_requests(&self.sent_requests);
        let hop = self.hops.last();
        let destination = hop
            .filter(|hop| !hop.dispatched && hop.status.is_none())
            .map(|hop| self.shown_origin(&hop.origin, mask))
            .or_else(|| redirect.map(|origin| mask.origin(origin, true)));
        // Other hosts can report a hop without providing the request target.
        let observed = if last.is_none() {
            hop.filter(|hop| hop.dispatched || hop.status.is_some())
                .map(|hop| (hop.origin.as_str(), hop.status))
                .or_else(|| response.map(|(origin, status)| (origin, Some(status))))
                .map(|(origin, status)| (self.shown_origin(origin, mask), status))
        } else {
            None
        };
        route_fields(last, earlier, destination, observed)
    }

    fn redirect_source(&self, final_origin: &str) -> Option<String> {
        let first = &self.hops.first()?.origin;
        (first != final_origin).then(|| {
            let mask = MessageMask::for_call(None);
            format!(
                " from {}, where a redirect from {} led",
                self.shown_origin(final_origin, &mask),
                mask.origin(first, false)
            )
        })
    }

    pub fn redirected_content(&self) -> Option<String> {
        let source = self.redirect_source(&self.hops.last()?.origin)?;
        Some(format!("content{source}"))
    }

    /// The line below ob's sentence about the call that shows the content
    /// of the response it ended on, as ob keeps it after masking,
    /// saying whose it is when it is not that of the origin the call was
    /// sent to: another origin's, where a redirect led, or a proxy's. None
    /// without content.
    pub fn content(&self) -> Option<String> {
        let diagnosed = self.diagnosed.as_ref()?;
        let whose = match &diagnosed.proxy {
            Some(proxy) => {
                let proxy = MessageMask::for_call(None).words(proxy);
                format!(" from the proxy at {proxy}")
            }
            None => self.redirect_source(&diagnosed.origin).unwrap_or_default(),
        };
        Some(match diagnosed.content.as_ref()? {
            Content::Octets(1) => format!("content{whose}: 1 byte that is not UTF-8 text"),
            Content::Octets(bytes) => {
                format!("content{whose}: {bytes} bytes that are not UTF-8 text")
            }
            Content::Text(shown) if shown.bytes == 0 => return None,
            Content::Text(shown) if shown.cut() => format!(
                "content{whose} ({} bytes, cut at ob's limit of {CONTENT_SHOWN}): {}",
                shown.bytes,
                shown.line()
            ),
            Content::Text(shown) => format!("content{whose}: {}", shown.line()),
        })
    }

    /// ob's words for what the requests showed, relayed after its sentence
    /// about a call whose error says nothing of them: lowercase, no final
    /// period. None for a call that sent no request. A limit of ob's that
    /// ended the last request is named in place of the transport's words,
    /// a proxy that a connection which could not be made went through is
    /// named, and the `Retry-After` value of the response the call ended on
    /// follows its status.
    pub fn said(&self) -> Option<String> {
        self.ending(false).map(|end| end.how + &end.why)
    }
    /// The same, saying first that the call failed where the last status alone
    /// made it fail.
    fn ending(&self, failed: bool) -> Option<super::Ending> {
        let last = self.hops.last()?;
        let mask = MessageMask::for_call(None);
        let origin = self.shown_origin(&last.origin, &mask);
        let through = match &last.proxy {
            Some(proxy) if last.unconnected() => {
                format!(" through the proxy {}", mask.words(proxy))
            }
            _ => String::new(),
        };
        let reason = self.diagnosed.as_ref().and_then(|d| d.reason.as_ref());
        let goes_on = self.diagnosed.as_ref().is_some_and(|d| d.failed);
        let failure = match (last.bound, &last.failure) {
            (Some(bound), _) => format!(": {}", bound.words()),
            // The adapter's reason already says why it read no further.
            (None, Some(failure))
                if failure.as_str() == OBSERVATION_STOPPED && reason.is_some() =>
            {
                String::new()
            }
            (None, Some(failure)) => {
                let spans = last.failure_reason().map(|_| [].as_slice());
                let failure = mask.sentence(failure, spans, CONTENT_SHOWN).line();
                format!(": {failure}")
            }
            (None, None) => String::new(),
        };
        let (how, why) = match last.status {
            _ if self.unsent().is_some() => match self.earlier_sent {
                // Only this retry sent nothing: an earlier attempt's request may have.
                Some(status) => {
                    let earlier = match status {
                        Some(status) => {
                            format!("an earlier request was answered with status {status}")
                        }
                        None => "an earlier request may have been sent".into(),
                    };
                    let retry = if last.unconnected() {
                        "could not connect to"
                    } else {
                        "sent nothing to"
                    };
                    let how = format!("{earlier}. The retry {retry} {origin}{through}");
                    (how, failure)
                }
                None => (
                    format!("the call was not sent to {origin}{through}"),
                    failure,
                ),
            },
            Some(status) => {
                let how = format!(
                    "{origin} answered with status {status}{}{}",
                    self.retry_after(),
                    if failed || goes_on {
                        ", so the call did not succeed"
                    } else {
                        ""
                    }
                );
                let why = match reason {
                    Some(reason) if goes_on => reason.line() + &failure,
                    Some(reason) => format!(": {}{failure}", reason.line()),
                    None => failure,
                };
                (how, why)
            }
            None if !last.dispatched => {
                let how = format!("stopped before sending the request to {origin}{through}");
                (how, failure)
            }
            None => match last.bound {
                Some(Bound::Answer(limit)) => {
                    let how = format!(
                        "the request to {origin} got no response within {}, ob's limit on waiting for one",
                        span(limit)
                    );
                    (how, String::new())
                }
                _ => (format!("the request to {origin} got no response"), failure),
            },
        };
        Some(super::Ending {
            how: self.status_line(how),
            why,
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
            bound: None,
            credentials: Vec::new(),
            proxy: None,
        }
    }
    const CONNECT: &str = CONNECT_FAILED;

    #[tokio::test]
    async fn a_refusal_or_safe_request_clears_only_its_own_possible_effect() {
        let dispatches = Dispatches::default();
        dispatches
            .observe(async {
                let request = MaskedRequest {
                    full: "write items".into(),
                    preview: None,
                    without_query: None,
                };
                let start = || dispatch_started("service", &request, false, None, || true);
                let finish = start();
                assert_eq!(
                    dispatches.in_flight(),
                    Some(InFlight {
                        origin: "service".into(),
                        request: request.clone(),
                        repeat_hint: None,
                        unsent: false,
                        status: None,
                        earlier: Vec::new(),
                    })
                );
                finish(false);
                assert!(!dispatches.any());
                assert!(!dispatches.may_have_taken_effect());
                assert!(dispatches.in_flight().is_none());

                start()(true);
                dispatches.rejected_last();
                assert!(dispatches.any());
                assert!(!dispatches.may_have_taken_effect());

                start()(true);
                let safe = dispatch_started("service", &request, true, None, || true);
                assert!(dispatches.any());
                assert!(dispatches.may_have_taken_effect());
                safe(true);
                dispatches.rejected_last();
                assert!(dispatches.may_have_taken_effect());
            })
            .await;
    }

    /// Only what is shown is said: a kind that does not report may have sent
    /// something, until the attempt's end rules an effect or a request out.
    #[tokio::test]
    async fn an_attempt_that_nobody_reports_is_never_said_to_have_sent_nothing() {
        let dispatches = Dispatches::default();
        let known = || {
            let of = &dispatches;
            (of.any(), of.may_have_taken_effect(), of.0.unreported.get())
        };
        let attempt = || dispatches.observe(async { unreported_attempt() });
        assert_eq!(known(), (false, false, false));
        attempt().await;
        assert_eq!(known(), (true, true, true));
        dispatches.never_left();
        assert_eq!(known(), (false, false, false));
        attempt().await;
        dispatches.ended_without_effect();
        assert_eq!(known(), (true, false, false));
        // The next attempt is judged by itself, and the earlier one stays.
        attempt().await;
        assert_eq!(known(), (true, true, true));
        dispatches.never_left();
        assert_eq!(known(), (true, false, false));
        // What a kind reported is not for these to take back.
        let finish = dispatches.observe(async { program_starting() }).await;
        drop(finish);
        dispatches.ended_without_effect();
        dispatches.never_left();
        assert_eq!(known(), (true, true, false));

        let dispatches = Dispatches::default();
        let called = Arc::<AtomicBool>::default();
        let known = || {
            let (any, effect) = (dispatches.any(), dispatches.may_have_taken_effect());
            let waits = dispatches.server_waits();
            assert_eq!(dispatches.call_not_sent(), waits);
            (any, effect, waits)
        };
        let starts = async { server_starting(called.clone()) };
        let take_back = dispatches.observe(starts).await;
        assert_eq!(known(), (true, false, true));
        take_back();
        assert_eq!(known(), (false, false, false));
        let starts = async { server_starting(called.clone()) };
        drop(dispatches.observe(starts).await);
        // A program that only started was not asked for anything that it could reject.
        dispatches.rejected_last();
        assert_eq!(known(), (true, false, true));
        called.store(true, Ordering::SeqCst);
        assert_eq!(known(), (true, true, false));
        dispatches.rejected_last();
        assert_eq!(known(), (true, false, false));

        let dispatches = Dispatches::default();
        dispatches.output_arrived();
        assert!(dispatches.any() && dispatches.may_have_taken_effect());
        // One value or several, it is one call.
        dispatches.output_arrived();
        dispatches.rejected_last();
        assert!(!dispatches.may_have_taken_effect());
    }

    /// A question without an effect can be the call itself, so only what opened the exchange
    /// says that the call was not sent.
    #[tokio::test]
    async fn only_what_opens_the_exchange_says_that_the_call_was_not_sent() {
        let request = MaskedRequest {
            full: "write items".into(),
            preview: None,
            without_query: None,
        };
        let dispatches = Dispatches::default();
        dispatches
            .observe(async {
                let start = || dispatch_started("service", &request, true, None, || true);
                assert!(!dispatches.call_not_sent());
                start()(true);
                assert!(dispatches.any() && !dispatches.may_have_taken_effect());
                assert!(!dispatches.call_not_sent());
            })
            .await;

        let dispatches = Dispatches::default();
        dispatches
            .observe(async {
                let start = || dispatch_started("service", &request, true, None, || true);
                for sent in [true, false, true] {
                    let settle = start();
                    dispatch_only_opens();
                    settle(sent);
                    assert!(dispatches.call_not_sent());
                }
                // A call that never left changes nothing.
                start()(false);
                assert!(dispatches.call_not_sent());
                start()(true);
                assert!(!dispatches.call_not_sent());
                // What opens the next exchange does not hide that one.
                drop(start());
                dispatch_only_opens();
                assert!(!dispatches.call_not_sent());
            })
            .await;
    }

    #[tokio::test]
    async fn an_interrupted_send_keeps_evidence_from_an_earlier_hop() {
        let request = MaskedRequest {
            full: "write items".into(),
            preview: None,
            without_query: None,
        };
        let dispatches = Dispatches::default();
        dispatches
            .observe(async {
                let repeat_hint = Some("check whether the request took effect");
                let start = || dispatch_started("service", &request, false, repeat_hint, || false);

                // The current request never left.
                drop(start());
                dispatches.interrupted();
                assert!(!dispatches.any());
                assert!(!dispatches.may_have_taken_effect());
                let flight = dispatches.in_flight().unwrap();
                assert_eq!(flight.request, request);
                assert_eq!(flight.repeat_hint, None);
                assert!(flight.unsent);

                // An earlier hop was sent before setup stalled on this hop.
                start()(true);
                drop(start());
                dispatches.interrupted();
                assert!(dispatches.any());
                assert!(dispatches.may_have_taken_effect());
                assert_eq!(dispatches.in_flight().unwrap().repeat_hint, repeat_hint);
            })
            .await;
    }

    #[tokio::test]
    async fn two_interleaved_calls_keep_separate_records() {
        async fn call(origin: &str) {
            assert!(Exchange::current().unwrap().hops.is_empty());
            Exchange::record(hop(origin, Some(307), true));
            tokio::task::yield_now().await;
            assert_eq!(
                Exchange::request_origins("https://elsewhere.test")
                    .0
                    .as_deref(),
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

    #[tokio::test]
    async fn a_redirect_masks_values_from_a_previous_attempt() {
        Exchange::observe(false, async {
            observe_attempt(false, None, async {
                Exchange::sent(["earlier-value".into()]);
                Exchange::record(hop("https://api.test", Some(401), true));
            })
            .await;
            observe_attempt(false, None, async {
                let target = "GET /read?earlier-value=1";
                let shown =
                    || Exchange::request_mask(target, 4, "/credentials", vec![])(target.len());
                assert_eq!(shown().text, target);
                Exchange::record(hop("https://api.test", Some(302), true));
                assert_eq!(shown().text, "GET /read?<masked>=1");
            })
            .await;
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
            ..Default::default()
        };
        assert_eq!(alone.unsent(), Some(&unconnected));
        assert_eq!(
            alone.said().as_deref(),
            Some(
                "the call was not sent to https://api.test: connection or TLS establishment failed"
            )
        );
        let redirected = Exchange {
            hops: vec![
                hop("https://api.test", Some(307), true),
                Hop {
                    origin: "https://b.test".into(),
                    ..unconnected.clone()
                },
            ],
            ..Default::default()
        };
        assert_eq!(redirected.unsent(), None);
        assert_eq!(
            redirected.said().as_deref(),
            Some(
                "stopped before sending the request to https://b.test: connection or TLS establishment failed"
            )
        );
        assert!(!redirected.answered());
        // A connection through a proxy is the proxy's to make.
        let proxied = Exchange {
            hops: vec![Hop {
                proxy: Some("127.0.0.1:3128".into()),
                ..unconnected.clone()
            }],
            ..Default::default()
        };
        assert_eq!(
            proxied.said().as_deref(),
            Some(
                "the call was not sent to https://api.test through the proxy 127.0.0.1:3128: connection or TLS establishment failed"
            )
        );
        let none = Exchange::default();
        assert_eq!(
            (none.unsent(), none.said(), none.answered()),
            (None, None, false)
        );
    }

    /// A retry that sent nothing after an earlier attempt's request was
    /// answered says the status that request got, when it got one, and
    /// scopes the failure to the retry, never that the call was not sent. A lone
    /// attempt, or another call, keeps its words.
    #[tokio::test]
    async fn an_unsent_retry_names_what_the_earlier_attempt_sent() {
        async fn attempt(hop: Hop) -> Exchange {
            observe_attempt(false, None, async {
                let request = MaskedRequest {
                    full: "POST /probe".into(),
                    preview: None,
                    without_query: None,
                };
                Exchange::record_request(hop, request);
                Exchange::current().unwrap()
            })
            .await
        }
        let origin = "http://127.0.0.1:9";
        let failed = |failure: &str| Hop {
            failure: Some(failure.into()),
            ..hop(origin, None, false)
        };
        let alone = format!("the call was not sent to {origin}: connection refused");
        Exchange::observe(false, async {
            let first = attempt(hop(origin, Some(401), true)).await;
            assert_eq!(first.earlier_sent, None);
            for (failure, retry) in [
                ("connection refused", "could not connect to"),
                ("proxy settings were rejected", "sent nothing to"),
            ] {
                let retried = attempt(failed(failure)).await;
                assert_eq!(retried.earlier_sent, Some(Some(401)));
                assert!(retried.unsent().is_some());
                let said = retried.said().unwrap();
                assert_eq!(
                    said,
                    format!(
                        "an earlier request was answered with status 401. The retry {retry} {origin}: {failure}"
                    )
                );
                assert!(!said.contains("the call was not sent"), "{said}");
                let explained = retried.explanation(
                    Some(&InvocationError::execution_failed()),
                    false,
                    None,
                );
                assert!(explained.unreached);
                assert_eq!(explained.words, Some(said));
            }
            // A call nested in this one keeps its own record.
            let nested = observe_call(false, None, attempt(failed("connection refused"))).await;
            assert_eq!(nested.said(), Some(alone.clone()));
        })
        .await;
        // A status is said only when one was observed.
        Exchange::observe(false, async {
            attempt(hop(origin, None, true)).await;
            let retried = attempt(failed("connection refused")).await;
            assert_eq!(
                retried.said(),
                Some(format!(
                    "an earlier request may have been sent. The retry could not connect to {origin}: connection refused"
                ))
            );
        })
        .await;
        Exchange::observe(false, async {
            let lone = attempt(failed("connection refused")).await;
            assert_eq!(lone.earlier_sent, None);
            assert_eq!(lone.said(), Some(alone.clone()));
        })
        .await;
    }

    /// A limit of ob's that ended the last request is named in place of the
    /// transport's words, which follow a status too when there are some.
    #[test]
    fn a_limit_of_obs_is_named_in_place_of_the_transports_words() {
        let s = Duration::from_secs;
        let ended = |status, dispatched, failure: Option<&str>, bound| Exchange {
            hops: vec![Hop {
                failure: failure.map(str::to_owned),
                bound,
                ..hop("https://api.test", status, dispatched)
            }],
            ..Default::default()
        };
        let deadline = Some("request deadline exceeded");
        let unconnected = ended(None, false, Some(CONNECT), Some(Bound::Connect(s(10))));
        assert!(unconnected.unsent().is_some());
        let waited = ended(None, true, deadline, Some(Bound::Answer(s(30))));
        let large = ended(Some(200), true, None, Some(Bound::Body(32 << 20)));
        let broken = ended(Some(200), true, Some("response body delivery failed"), None);
        let cases = [
            (
                unconnected,
                "the call was not sent to https://api.test: connection or TLS establishment failed or took longer than 10 seconds, ob's limit on connecting",
            ),
            (
                waited.clone(),
                "the request to https://api.test got no response within 30 seconds, ob's limit on waiting for one",
            ),
            (
                large,
                "https://api.test answered with status 200: its body exceeds 32 MiB, ob's limit on a response body",
            ),
            (
                broken,
                "https://api.test answered with status 200: response body delivery failed",
            ),
        ];
        for (exchange, said) in cases {
            assert_eq!(exchange.said().as_deref(), Some(said));
        }
        assert_eq!(waited.bound(), Some(Bound::Answer(s(30))));
        let explained = waited.explanation(Some(&InvocationError::execution_failed()), false, None);
        assert!(explained.words.unwrap().contains("within 30 seconds"));
        assert!(
            explained
                .hints
                .iter()
                .any(|s| s.contains("such as --timeout 2m"))
        );
        assert_eq!(
            Bound::Body(1000).words(),
            "its body exceeds 1000 bytes, ob's limit on a response body"
        );
    }

    /// The status a server answered the last request with is said; a
    /// challenge after it rejected credentials only if it carried some.
    #[test]
    fn a_status_is_said_and_credentials_are_rejected_only_when_carried() {
        let answered = Exchange {
            hops: vec![hop("https://api.test", Some(404), true)],
            ..Default::default()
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
            ..Default::default()
        };
        assert_eq!(rejected.rejected(), Some(&carried));
        let unanswered = Exchange {
            hops: vec![Hop {
                status: None,
                ..carried
            }],
            ..Default::default()
        };
        assert_eq!(unanswered.rejected(), None);
    }

    /// The response a call ended on, as a transport is given it.
    fn response<'a>(origin: &'a str, status: u16, content: &'a [u8]) -> Response<'a> {
        Response {
            origin,
            status,
            reason: None,
            failed: false,
            retry_after: None,
            content: Some(content),
            proxy: None,
            credentials: Some("/credentials"),
        }
    }

    /// What ob keeps of the diagnostics of the response a call ended on
    /// (OA31-134), recorded after `hops` with `context` held and `whole`
    /// carried whole.
    async fn kept(hops: Vec<Hop>, context: &str, whole: &[&str], ended: Response<'_>) -> Exchange {
        let context = JsonValue::parse(context).unwrap();
        Exchange::observe(false, async {
            Exchange::hold(Some(context), "/credentials");
            Exchange::withhold(whole.iter().map(|value| value.to_string()));
            hops.into_iter().for_each(Exchange::record);
            Exchange::diagnose(ended);
            Exchange::current().unwrap()
        })
        .await
    }

    /// A server can repeat what it got anywhere in the data, which stays JSON.
    #[test]
    fn an_error_s_data_loses_a_credential_in_any_form() {
        let forms = ["t0k/2", "77", "us"].map(diagnosed::forms);
        let mask = CredentialMask(forms.into_iter().flatten().collect());
        let error = |code: &str, data: &str| {
            let data = JsonValue::parse(data).unwrap();
            mask.error(InvocationError::new(code, Some(data)).unwrap())
        };
        let deep = |word: &str| format!("{}{word}{}", "[".repeat(9_999), "]".repeat(9_999));
        for (data, shown) in [
            (
                r#"{"t0k/2":["a t0k\/2 b",77,7,true]}"#,
                r#"{"<masked>":["a <masked> b","<masked>",7,true]}"#,
            ),
            // A name and a number that only hold a short one stay, and text does not.
            (
                r#"{"status":1775,"more" : "status 1775","77":-77}"#,
                r#"{"status":1775,"more" : "stat<masked> 1<masked>5","<masked>":-77}"#,
            ),
            // A name with one or two in it as whole words.
            (
                r#"{"Bearer t0k/2":1,"https://a.example/?k=t0k%2F2&u=us":2,"us-1":3}"#,
                r#"{"Bearer <masked>":1,"https://a.example/?k=<masked>&u=<masked>":2,"<masked>-1":3}"#,
            ),
            // A name in another form, and one with half a character.
            (
                r#"{"t0k%2f2":1,"dDBrLzI=":2,"\ud800us":3,"":4}"#,
                r#"{"<masked>":1,"<masked>":2,"\ud800us":3,"":4}"#,
            ),
            (
                r#"["t0k%2F2","dDBrLzI=","t0\u006b/2"]"#,
                r#"["<masked>","<masked>","<masked>"]"#,
            ),
            // Half a character, which hides what stands beside it.
            (r#"["\ud800 t0k/2","ok"]"#, r#"["<masked>","ok"]"#),
            (&deep(r#""t0k/2""#), &deep(r#""<masked>""#)),
            (r#"{"scope":"notes.write"}"#, r#"{"scope":"notes.write"}"#),
        ] {
            assert_eq!(error("odd", data).data().unwrap().text(), shown);
        }
        // What a call needs is said in names that a short value can be a part of.
        let asks = r#"{"message":"give 77","schema":{"required":["77"]}}"#;
        assert_eq!(error("CONTEXT_REQUIRED", asks).data().unwrap().text(), asks);
    }

    /// Beside a credential an escape is the sign or the letter that it stands for, in a name of
    /// somebody else's as well as in a sentence of ob's.
    #[test]
    fn an_escape_beside_a_credential_counts_as_what_it_stands_for() {
        let forms = ["t0k-9a7", "t0k9==", "us"].map(diagnosed::forms);
        let mask = CredentialMask(forms.into_iter().flatten().collect());
        for (said, shown) in [
            // Before it, and at both ends.
            ("bearer%20t0k-9a7", "bearer%20<masked>"),
            ("a%3dt0k-9a7%26b", "a%3d<masked>%26b"),
            (r"a\nt0k-9a7\tb", r"a\n<masked>\tb"),
            (r"a\u003Dus\u0026b", r"a\u003D<masked>\u0026b"),
            ("a~1us~1b~0us", "a~1<masked>~1b~0<masked>"),
            // At its own end, and at the end of all.
            ("t0k9%3D%3Dabc", "<masked>abc"),
            ("us%20t0k9%3d%3d", "<masked>%20<masked>"),
            // Escaped twice.
            ("a%2520us%2520b", "a%2520<masked>%2520b"),
            (r"a\\nus", r"a\\n<masked>"),
            ("5%25us", "5%25<masked>"),
            // No character, or not certainly one.
            ("%A9us", "%A9<masked>"),
            (r"\ud83d\ude00us", r"\ud83d\ude00<masked>"),
            (r"\x20us", r"\x20<masked>"),
            ("us%2541", "<masked>%2541"),
            // A letter goes on in the word before it, and after it.
            ("%41us %c3%a9us %2541us", "%41us %c3%a9us %2541us"),
            (r"\u0041us \u00E9us", r"\u0041us \u00E9us"),
            ("us%41 us%C3%A9", "us%41 us%C3%A9"),
            (r"us\u0041 us\u00e9", r"us\u0041 us\u00e9"),
            // An escape that is none.
            ("a%2us a%+4us \u{e9}%us", "a%2us a%+4us \u{e9}%<masked>"),
        ] {
            assert_eq!(mask.whole_words(said), shown, "{said}");
            let named = |name: &str| Value::from_iter([(name, 1)]).to_string();
            let data = JsonValue::parse(named(said)).unwrap();
            let error = mask.error(InvocationError::new("odd", Some(data)).unwrap());
            assert_eq!(error.data().unwrap().text(), named(shown), "{said}");
        }
    }

    /// A short credential hides no part of ob's own words, and a whole name wherever it is.
    #[test]
    fn a_sentence_of_ob_loses_a_credential_that_is_a_whole_word() {
        let forms = ["t0k/2~", "us", "5"].map(diagnosed::forms);
        let mask = CredentialMask(forms.into_iter().flatten().collect());
        for (said, shown) in [
            (
                "at /us/status: 5 is not us",
                "at /<masked>/status: <masked> is not <masked>",
            ),
            (
                "at /t0k~12~0/a: type: 15 must",
                "at /<masked>/a: type: 15 must",
            ),
            (r#"member "t0k/2~" is"#, r#"member "<masked>" is"#),
            ("us-t0k%2F2~", "<masked>-<masked>"),
            // A letter and a digit of any script, and a credential that ends in neither.
            ("ñus us² t0k/2~a", "ñus us² <masked>a"),
            ("", ""),
        ] {
            assert_eq!(mask.whole_words(said), shown);
        }
        let words = || Some("bonus".to_owned());
        let carrier = mask.carrier(crate::kinds::Carrier {
            subject: "us".into(),
            kind: "us".into(),
            why: words(),
            details: vec!["/us".into()],
            unasked: Some("us".into()),
            explanation: Some(crate::kinds::Explanation {
                words: words(),
                ..Default::default()
            }),
        });
        assert_eq!((&*carrier.subject, &*carrier.kind), ("us", "us"));
        assert_eq!(carrier.why, words());
        assert_eq!(carrier.details, ["/<masked>"]);
        assert_eq!(carrier.unasked.unwrap(), "<masked>");
        assert_eq!(carrier.explanation.unwrap().words.unwrap(), "bon<masked>");
    }

    /// The status a server answered with is followed by its Retry-After as
    /// given, and the content below it masks every credential the call
    /// held where the kind keeps them, a Basic pair's members included, or
    /// carried whole, such as an Authorization value. Values elsewhere in
    /// the context, such as a base URL, and member names stay.
    #[tokio::test]
    async fn diagnostics_mask_every_credential_the_call_held_or_carried() {
        let context = r#"{"server":{"baseUrl":"https://api.test"},"credentials":{
            "https://api.test":{"key":"k-1","basic":{"username":"ann","password":"pw/2"}},
            "https://other.test":{"key":"elsewhere"}}}"#;
        let content = br#"{"key":"k-1","user":"ann","pass":"pw\/2","other":"elsewhere",
            "auth":"Bearer t0k","url":"https://api.test/read?key=k-1","basic":"basic"}"#;
        let ended = Response {
            retry_after: Some("Wed, 21 Oct 2026 07:28:00 GMT"),
            ..response("https://api.test", 503, content)
        };
        let exchange = kept(
            vec![hop("https://api.test", Some(503), true)],
            context,
            &["Bearer t0k", "t0k"],
            ended,
        )
        .await;
        assert_eq!(
            exchange.said().as_deref(),
            Some(
                "https://api.test answered with status 503, Retry-After: Wed, 21 Oct 2026 07:28:00 GMT"
            )
        );
        assert_eq!(
            exchange.content().as_deref(),
            Some(
                r#"content: {"key":"<masked>","user":"<masked>","pass":"<masked>","other":"<masked>", "auth":"<masked>","url":"https://api.test/read?key=<masked>","basic":"basic"}"#
            )
        );
        // Outside a record, nothing is kept.
        Exchange::diagnose(response("https://api.test", 503, b"x"));
        assert_eq!(Exchange::current(), None);
    }

    /// The content says whose it is when it is not that of the origin the
    /// call was sent to: another origin's, where a redirect led, or a
    /// proxy's after a 407. A credential the context held where a request's
    /// came from is masked though the kind names no place for them.
    #[tokio::test]
    async fn content_says_whose_it_is_after_a_redirect_or_from_a_proxy() {
        let carried = Hop {
            credentials: vec![Carried {
                scheme: "key".into(),
                context: Some("/keys/b".into()),
            }],
            ..hop("https://b.test", Some(404), true)
        };
        let redirected = kept(
            vec![hop("https://a.test", Some(307), true), carried],
            r#"{"keys":{"b":"s3cret"}}"#,
            &[],
            Response {
                credentials: None,
                ..response("https://b.test", 404, b"no s3cret here")
            },
        )
        .await;
        assert_eq!(
            redirected.content().as_deref(),
            Some(
                "content from https://b.test, where a redirect from https://a.test led: no <masked> here"
            )
        );
        let proxied = kept(
            vec![hop("http://api.test", Some(407), true)],
            "{}",
            &["Basic dXNlcjpwYXNz", "dXNlcjpwYXNz"],
            Response {
                proxy: Some("proxy.test:3128".into()),
                ..response(
                    "http://api.test",
                    407,
                    b"Proxy-Authorization: Basic dXNlcjpwYXNz",
                )
            },
        )
        .await;
        assert_eq!(
            proxied.content().as_deref(),
            Some("content from the proxy at proxy.test:3128: Proxy-Authorization: <masked>")
        );
    }

    /// Content past ob's bound is cut and the line says so; content that is
    /// not UTF-8 is counted, not shown; and an empty one, or none, gives no
    /// line.
    #[tokio::test]
    async fn content_past_obs_bound_is_cut_and_octets_are_counted() {
        let ended = |content: &'static [u8]| response("https://api.test", 500, content);
        let answered = || vec![hop("https://api.test", Some(500), true)];
        let long = "x".repeat(CONTENT_SHOWN + 1);
        let long: &'static [u8] = Box::leak(long.into_bytes().into_boxed_slice());
        let cut = kept(answered(), "{}", &[], ended(long)).await;
        assert_eq!(
            cut.content(),
            Some(format!(
                "content ({} bytes, cut at ob's limit of {CONTENT_SHOWN}): {}...",
                CONTENT_SHOWN + 1,
                "x".repeat(CONTENT_SHOWN)
            ))
        );
        let octets = kept(answered(), "{}", &[], ended(&[0xff, 0xfe])).await;
        assert_eq!(
            octets.content().as_deref(),
            Some("content: 2 bytes that are not UTF-8 text")
        );
        let empty = kept(answered(), "{}", &[], ended(b"")).await;
        assert_eq!(empty.content(), None);
        let none = kept(
            answered(),
            "{}",
            &[],
            Response {
                content: None,
                ..ended(b"")
            },
        )
        .await;
        assert_eq!(none.content(), None);
        assert!(none.diagnosed.is_some());
    }
}
