//! PD-8 trial: a second consumer of the shared runtime and toolkit registration,
//! which takes `http` requests and gives `http` responses as values in memory.
//! Nothing here serves, connects or encodes a message. The word counts and
//! documents are among those of `host_values.rs`.
//!
//! The control is a separate host with new instances of the same natives. Its
//! `runtime` routes are called with no HTTP type and no toolkit OBI. The natives'
//! code, `Route::call` and the SDK are the same for both, so agreement shows the
//! wiring and not that a count or a judgement is right.
//!
//! The publisher's OBI of `project_api.rs` is requested too, with no control:
//! as it is, and with either of two edits. That of `same_sdk.rs` fills a member
//! the output schema does not allow, which `Route::call` refuses after the
//! native has run. The other maps no text, which the host's CLI kind refuses
//! before it. This consumer checks no schema. The route's check, the natives'
//! code and the SDK are those of `same_sdk.rs`, so this is no independent
//! enforcement. This consumer's own part is its types, status and empty body.
//!
//! The paths and statuses are this file's own illustration, not the trial's.
#[allow(dead_code)]
#[path = "../src/runtime_trial/host.rs"]
mod host;
#[path = "../src/runtime_trial/primitives.rs"]
mod primitives;
#[path = "../src/runtime_trial/toolkit.rs"]
mod toolkit;

use host::{Answer, Destination, EXITED, Exit, Host, Primitive, RUNTIME, Runtime, Stopped};
use http::{HeaderMap, Request, Response, StatusCode};
use openbindings::JsonValue;
use openbindings_invocation::{CancellationToken, InvocationError};
use primitives::primitives;
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};

const TOOLKIT: &[u8] = include_bytes!("../src/runtime_trial/toolkit.obi.json");
/// The trial's `mod.rs` keeps its own to itself.
const PROGRAM: &str = "ob:runtime-trial";

const WORDS: &str = "/words";
const JUDGEMENT: &str = "/judgement";
const SIZE: &str = "/size";

const CONFORMANT: &str = r#"{"openbindings":"0.2.0","operations":{}}"#;
const INVALID: &str = r#"{"name":"not-an-obi"}"#;
const FAULT: &str = "the synthetic native failed";

/// What the toolkit answers for a count. The runtime answers a bare integer.
#[derive(Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Words {
    words: u64,
}

/// What both groups answer for a document.
#[derive(Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Judgement {
    conclusion: String,
    findings: u64,
}

/// What the publisher's OBI answers for the size of a release.
#[derive(Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Size {
    length: u64,
}

/// One call on a host of its own: how it ended, and what that host recorded.
struct Seen {
    outcome: Result<Answer, Stopped>,
    entered: Vec<&'static str>,
    delivered: usize,
}

impl Seen {
    async fn call(host: &Host, group: &str, command: &str, value: JsonValue) -> Self {
        let route = host.route(group, command).unwrap();
        let outcome = route.call(value, CancellationToken::new()).await;
        Self {
            outcome,
            entered: host.entered(),
            delivered: host.delivered(),
        }
    }

    /// The typed answer of a call that entered `native` once, by `binding`.
    #[track_caller]
    fn answer<T: DeserializeOwned>(&self, native: &str, binding: &str) -> T {
        let answer = self.outcome.as_ref().unwrap();
        assert_eq!(answer.binding, binding);
        assert_eq!(self.entered, [native]);
        assert_eq!(self.delivered, 1);
        serde_json::from_str(&answer.value.text()).unwrap()
    }

    /// The input was malformed, so no value was delivered and no native entered.
    #[track_caller]
    fn is_malformed(&self) {
        let outcome = &self.outcome;
        assert!(matches!(outcome, Err(Stopped::Input)), "{outcome:?}");
        assert!(self.entered.is_empty(), "{:?}", self.entered);
        assert_eq!(self.delivered, 0);
    }

    /// The input was delivered and `native` entered, which then exited with 3.
    /// The error has that status as its data, and the fault is for the host.
    #[track_caller]
    fn is_failure_of(&self, native: &str) {
        let Err(Stopped::Invocation { error, diagnostic }) = &self.outcome else {
            panic!("{:?}", self.outcome);
        };
        assert_eq!(error.code(), EXITED);
        let data = error.data().map(|data| data.text().into_owned());
        let data: Value = serde_json::from_str(&data.unwrap()).unwrap();
        assert_eq!(data, json!({"status": 3}));
        assert_eq!(diagnostic.as_deref(), Some(FAULT));
        assert_eq!(self.entered, [native]);
        assert_eq!(self.delivered, 1);
    }
}

fn parsed(value: &Value) -> JsonValue {
    JsonValue::parse(value.to_string()).unwrap()
}

fn runtime(natives: Vec<Primitive>) -> Host {
    Host::new(Runtime::new(PROGRAM, natives).unwrap())
}

/// The consumer: a request's path picks a toolkit command, and its body is that
/// command's whole input.
async fn requested(natives: Vec<Primitive>, path: &str, value: &Value) -> Seen {
    let mut host = runtime(natives);
    let grant = |command| Destination::new(PROGRAM, &["runtime", command, "-"]);
    let grants = [grant("count-words"), grant("validate")];
    toolkit::register(&mut host, TOOLKIT, grants).unwrap();

    let request = Request::post(path).body(parsed(value)).unwrap();
    let command = match request.uri().path() {
        WORDS => "count-words",
        JUDGEMENT => "validate",
        other => panic!("no request here has the path {other}"),
    };
    Seen::call(&host, "toolkit", command, request.into_body()).await
}

/// The control: the same primitives, by the runtime's own route.
async fn controlled(natives: Vec<Primitive>, command: &str, value: &Value) -> Seen {
    Seen::call(&runtime(natives), RUNTIME, command, parsed(value)).await
}

/// The publisher's OBI, read from the text of `project_api.rs` and not copied.
fn pressroom() -> &'static str {
    let file = include_str!("project_api.rs");
    let (_, rest) = file.split_once("const PRESSROOM: &str = r##\"").unwrap();
    let (obi, _) = rest.split_once("\"##;").unwrap();
    obi
}

/// The consumer again, for one titled release and `obi` as the publisher's. The
/// exposure and the grant are for its `size` command alone.
async fn sized(obi: &str) -> Seen {
    let group = "pressroom";
    let mut host = runtime(primitives());
    let obi = host::admit(obi.as_bytes()).unwrap();
    let size = host::Exposure::new("size", "sizeRelease", Some("release"));
    let grant = Destination::new(PROGRAM, &["runtime", "count-words", "-"]);
    host.register(group, obi, vec![size], [grant]).unwrap();

    let value = json!({"release": "# Launch\nb two\na\n"});
    let request = Request::post(SIZE).body(parsed(&value)).unwrap();
    let command = match request.uri().path() {
        SIZE => "size",
        other => panic!("no request here has the path {other}"),
    };
    Seen::call(&host, group, command, request.into_body()).await
}

/// This consumer's own convention, applied after a call has ended. A status says
/// whether there is an answer, never what a document's judgement was. The body
/// is the answer or nothing: a diagnostic stays with the host.
fn respond(outcome: &Result<Answer, Stopped>) -> Response<Option<JsonValue>> {
    let status = match outcome {
        Ok(_) => StatusCode::OK,
        Err(Stopped::Input) => StatusCode::BAD_REQUEST,
        // No undecided input is tried here.
        Err(Stopped::InputUndecided | Stopped::Output(_) | Stopped::Invocation { .. }) => {
            StatusCode::INTERNAL_SERVER_ERROR
        }
    };
    let body = outcome.as_ref().ok().map(|answer| answer.value.clone());
    Response::builder().status(status).body(body).unwrap()
}

/// `count-words` alone, with work that always exits nonzero.
fn failing() -> Vec<Primitive> {
    let fail = |primitive: Primitive| Primitive {
        run: host::native(|_, _| async {
            Exit {
                status: 3,
                stdout: Vec::new(),
                stderr: FAULT.to_owned(),
            }
        }),
        ..primitive
    };
    let natives = primitives().into_iter();
    natives
        .filter(|primitive| primitive.command == "count-words")
        .map(fail)
        .collect()
}

/// `count-words` alone, doing the trial's own work on `hello world` and only
/// then exiting nonzero. What it prints would be a valid answer, so a caller
/// that ignores the exit status has one to give.
fn failing_with_output() -> Vec<Primitive> {
    let fail = |primitive: Primitive| {
        let Primitive { run, .. } = primitive;
        let run = host::native(move |stdin, token| {
            let running = run.start(stdin, token);
            async move {
                let exit = running.await;
                assert_eq!(exit.status, 0);
                assert_eq!(exit.stdout, b"2\n");
                Exit {
                    status: 3,
                    stdout: exit.stdout,
                    stderr: FAULT.to_owned(),
                }
            }
        });
        Primitive { run, ..primitive }
    };
    let natives = primitives().into_iter();
    natives
        .filter(|primitive| primitive.command == "count-words")
        .map(fail)
        .collect()
}

#[tokio::test]
async fn a_request_and_the_runtime_route_count_the_same_words() {
    for (text, words) in [("hello world", 2), ("café 😀 naïve", 3), ("", 0)] {
        let seen = requested(primitives(), WORDS, &json!({"text": text})).await;
        let answer: Words = seen.answer("count-words", "countWords.cli");
        assert_eq!(answer, Words { words }, "{text:?}");

        let seen = controlled(primitives(), "count-words", &json!(text)).await;
        let answer: u64 = seen.answer("count-words", "countWords.native");
        assert_eq!(answer, words, "{text:?}");
    }
}

/// An invalid document is an ordinary input, and its verdict an answer.
#[tokio::test]
async fn a_request_and_the_runtime_route_judge_documents_alike() {
    for (document, conclusion, findings) in [
        (CONFORMANT, "conformant", 0),
        (INVALID, "non-conformant", 3),
    ] {
        let expected = Judgement {
            conclusion: conclusion.to_owned(),
            findings,
        };
        let value = json!({"document": document});
        let seen = requested(primitives(), JUDGEMENT, &value).await;
        let answer: Judgement = seen.answer("validate", "validateDocument.cli");
        assert_eq!(answer, expected, "{document}");

        let seen = controlled(primitives(), "validate", &json!(document)).await;
        let answer: Judgement = seen.answer("validate", "validateDocument.native");
        assert_eq!(answer, expected, "{document}");
    }
}

/// The invalid document is judged above as text. As an object it is malformed
/// input, and so it is never judged.
#[tokio::test]
async fn a_malformed_value_enters_no_native() {
    let object: Value = serde_json::from_str(INVALID).unwrap();
    for (path, command, member, value) in [
        (WORDS, "count-words", "text", json!(7)),
        (JUDGEMENT, "validate", "document", object),
    ] {
        let input = json!({ (member): value });
        requested(primitives(), path, &input).await.is_malformed();
        let seen = controlled(primitives(), command, &value).await;
        seen.is_malformed();
    }
}

/// Whether or not the native printed an answer before it failed.
#[tokio::test]
async fn a_failure_is_a_well_formed_value_whose_native_was_entered() {
    let input = json!({"text": "hello world"});
    let natives: [fn() -> Vec<Primitive>; 2] = [failing, failing_with_output];
    for natives in natives {
        let seen = requested(natives(), WORDS, &input).await;
        seen.is_failure_of("count-words");
        let seen = controlled(natives(), "count-words", &input["text"]).await;
        seen.is_failure_of("count-words");
    }
}

/// Apart from the tests above, which read no status. A failure has no body,
/// even where its native printed what would have been one.
#[tokio::test]
async fn this_consumers_statuses_tell_answers_from_malformed_input_and_failure() {
    let words = json!({"text": "hello world"});
    let invalid = json!({"document": INVALID});
    let judged = r#"{"conclusion":"non-conformant","findings":3}"#;
    let malformed = json!({"text": 7});
    for (natives, path, value, status, body) in [
        (primitives(), WORDS, &words, 200, Some(r#"{"words":2}"#)),
        (primitives(), JUDGEMENT, &invalid, 200, Some(judged)),
        (primitives(), WORDS, &malformed, 400, None),
        (failing(), WORDS, &words, 500, None),
        (failing_with_output(), WORDS, &words, 500, None),
    ] {
        let seen = requested(natives, path, value).await;
        let response = respond(&seen.outcome);
        assert_eq!(response.status().as_u16(), status, "{value}");
        let given = response.body().as_ref().map(|value| value.text());
        assert_eq!(given.as_deref(), body, "{value}");
    }
}

/// The two requests are the same, and so are the natives. Only the member that
/// the binding fills differs. The native is entered both times, so the refusal
/// keeps its answer from the response and does not keep it from running.
#[tokio::test]
async fn a_response_has_the_publishers_answer_and_none_that_its_schema_refuses() {
    let published = pressroom();
    let seen = sized(published).await;
    let size: Size = seen.answer("count-words", "release.size");
    assert_eq!(size, Size { length: 5 });
    let response = respond(&seen.outcome);
    assert_eq!(response.status(), StatusCode::OK);
    let body = response.into_body().unwrap();
    assert_eq!(body.text(), r#"{"length":5}"#);

    // The edit of `same_sdk.rs`, whose SDK caller is given `{"size":5}`.
    let filled = r#""stdout": "length""#;
    assert_eq!(published.matches(filled).count(), 1);
    let edited = published.replace(filled, r#""stdout": "size""#);
    let seen = sized(&edited).await;
    let Err(Stopped::Output(why)) = &seen.outcome else {
        panic!("{:?}", seen.outcome);
    };
    assert_eq!(*why, "it does not satisfy the output schema");
    assert_eq!(seen.entered, ["count-words"]);
    assert_eq!(seen.delivered, 1);
    let response = respond(&seen.outcome);
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert!(response.body().is_none());
}

/// The same request twice, over a binding with one member edited each time. A
/// `stdin` that finds no text stops the call before the native, and a `stdout`
/// that fills the wrong member stops it after. The host can tell which it was,
/// by the outcome and by its record of entries. The two responses are equal, so
/// whoever has only a response cannot tell whether the native was entered.
#[tokio::test]
async fn a_response_does_not_say_whether_a_failed_call_entered_its_native() {
    let published = pressroom();
    let edited = |from: &str, to: &str| {
        assert_eq!(published.matches(from).count(), 1);
        published.replace(from, to)
    };
    // The input schema allows no `headline`, so no accepted input has one.
    let mapped = r#""stdin": "/release", "stdout": "length""#;
    let unmapped = edited(mapped, &mapped.replace("/release", "/headline"));
    let misfilled = edited(r#""stdout": "length""#, r#""stdout": "size""#);
    let before = sized(&unmapped).await;
    let after = sized(&misfilled).await;

    let Err(Stopped::Invocation { error, diagnostic }) = &before.outcome else {
        panic!("{:?}", before.outcome);
    };
    assert_eq!(error.code(), InvocationError::refused().code());
    let why = "the input has no text for standard input";
    assert_eq!(diagnostic.as_deref(), Some(why));
    assert!(before.entered.is_empty(), "{:?}", before.entered);

    let Err(Stopped::Output(why)) = &after.outcome else {
        panic!("{:?}", after.outcome);
    };
    assert_eq!(*why, "it does not satisfy the output schema");
    assert_eq!(after.entered, ["count-words"]);

    // Both inputs reached the CLI kind, so delivery does not show entry.
    assert_eq!((before.delivered, after.delivered), (1, 1));

    let given = |seen: &Seen| {
        let (parts, body) = respond(&seen.outcome).into_parts();
        let body = body.map(|value| value.text().into_owned());
        (parts.status, parts.headers, body)
    };
    assert_eq!(given(&before), given(&after));
    let bare = (StatusCode::INTERNAL_SERVER_ERROR, HeaderMap::new(), None);
    assert_eq!(given(&after), bare);
}
