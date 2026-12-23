//! PD-8 trial: the CLI slice's toolkit OBI and natives, called through
//! `Route::call` and through a `DefaultOperationInvoker` that this file wires
//! by hand. Each native's standard input is checked byte for byte, apart from
//! what the call answers. `sort-lines` and `about` are called through the
//! runtime's own OBI: `about` reads none, and is called with no input.
//! Only these inputs are compared, in one process and with no failing native.
//!
//! The publisher's OBI of `project_api.rs` is called both ways too, with and
//! without the headline that its input schema wants. The SDK leaves that schema
//! to its caller: this file's does not check it, and `Route::call` does. With
//! `--cfg ob_runtime_trial` the built ob is given the same OBI and grants, and
//! each input both as JSON and as its text alone. It is another process, whose
//! trace names a native and not its standard input.
//!
//! That build also has the one wrong-shape answer. The OBI is installed, edited
//! so that a binding fills a member its output schema does not allow, and
//! refreshed. All three callers are then given the edited text as installed.
#[allow(dead_code)]
#[path = "../src/runtime_trial/host.rs"]
mod host;
#[path = "../src/runtime_trial/primitives.rs"]
mod primitives;

use host::{CLI_KIND, Destination, Exit, Exposure, Host, Primitive, RUNTIME, Run, Runtime};
use openbindings::{ConformantDocument, JsonValue};
use openbindings_invocation::{
    BindingInvoker, BindingRequest, CanActOnKind, CancellationToken, ContextChallenge,
    DefaultOperationInvoker, InvocationError, OperationRequest, OutputEvent, ProviderIo,
};
use serde_json::{Value, json};
use std::{
    future::{Ready, ready},
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

const TOOLKIT: &str = include_str!("../src/runtime_trial/toolkit.obi.json");
/// The CLI slice's `mod.rs` keeps its own to itself.
const PROGRAM: &str = "ob:runtime-trial";

type Running = Pin<Box<dyn Future<Output = Exit> + Send>>;
/// A native's command and the standard input it was given: `None` for one that
/// reads none, which is not the empty text a reader can be given.
type Entry = (&'static str, Option<Vec<u8>>);
type Entered = Arc<Mutex<Vec<Entry>>>;

/// One registered native, which both paths enter here.
struct Native {
    command: &'static str,
    run: Run,
    entered: Entered,
}
impl Native {
    fn enter(&self, stdin: Option<Vec<u8>>, token: CancellationToken) -> Running {
        let entry = (self.command, stdin.clone());
        self.entered.lock().unwrap().push(entry);
        // A native that reads none is not handed these bytes.
        self.run.start(stdin.unwrap_or_default(), token)
    }
}

/// The slice's registry once, for the host to own and the direct path to hold.
fn registry(entered: &Entered) -> (Vec<Primitive>, Vec<Arc<Native>>) {
    let share = |primitive: Primitive| {
        let native = Arc::new(Native {
            command: primitive.command,
            run: primitive.run,
            entered: entered.clone(),
        });
        let held = native.clone();
        // The host has to see the sort of native that the slice registers.
        let run = if native.run.reads_stdin() {
            host::native(move |stdin, token| held.enter(Some(stdin), token))
        } else {
            host::input_free(move |token| held.enter(None, token))
        };
        let shared = Primitive { run, ..primitive };
        (shared, native)
    };
    primitives::primitives().into_iter().map(share).unzip()
}

/// What a host exposes of a group's OBI, and where it lets that group go.
type Served = (Vec<Exposure>, Vec<Destination>);

/// The toolkit's, as the CLI slice's `mod.rs` has them.
fn toolkit() -> Served {
    let exposures = vec![
        Exposure::new("count-words", "countWords", Some("text")),
        Exposure::new("validate", "validateDocument", Some("document")),
    ];
    let grants = vec![
        Destination::new(PROGRAM, &["runtime", "count-words", "-"]),
        Destination::new(PROGRAM, &["runtime", "validate", "-"]),
    ];
    (exposures, grants)
}

/// The publisher's, read from the grants that the built ob is given.
fn pressroom() -> Served {
    let grants: Value = serde_json::from_str(PRESSROOM_GRANTS).unwrap();
    let served = |row: &Value| {
        let field = |name: &str| row[name].as_str().unwrap();
        let native = field("native").strip_prefix("text.").unwrap();
        let exposure = Exposure::new(field("name"), field("operation"), Some("release"));
        let grant = Destination::new(PROGRAM, &["runtime", native, "-"]);
        (exposure, grant)
    };
    let rows = grants["expose"].as_array().unwrap();
    rows.iter().map(served).unzip()
}

/// `obi` as `group`, registered as the CLI slice's `mod.rs` does.
fn host(primitives: Vec<Primitive>, group: &str, obi: &str, served: Served) -> Host {
    let mut host = Host::new(Runtime::new(PROGRAM, primitives).unwrap());
    let (exposures, grants) = served;
    let document = host::admit(obi.as_bytes()).unwrap();
    host.register(group, document, exposures, grants).unwrap();
    host
}

/// The trial's CLI kind again, written without the host's private one.
struct Direct {
    natives: Vec<Arc<Native>>,
    /// How many input values the SDK has handed it, whatever became of them.
    arrived: Arc<AtomicUsize>,
}
impl Direct {
    /// The native a binding names, the pointer to its standard input if it maps
    /// any, and the output member that takes its standard output.
    fn plan(
        &self,
        request: &BindingRequest,
    ) -> Option<(&Arc<Native>, Option<String>, Option<String>)> {
        let read = |data: Option<JsonValue>| serde_json::from_str::<Value>(&data?.text()).ok();
        let binding = request.interface.binding(&request.binding)?;
        let source = read(binding.source().data())?;
        let data = read(binding.data())?;
        let native = self.natives.iter().find(|native| {
            let argv = if native.run.reads_stdin() {
                json!(["runtime", native.command, "-"])
            } else {
                json!(["runtime", native.command])
            };
            source["program"] == PROGRAM && data["argv"] == argv
        })?;
        let member = |name: &str| data[name].as_str().map(str::to_owned);
        Some((native, member("stdin"), member("stdout")))
    }
}

impl CanActOnKind for Direct {
    fn can_act_on(&self, kind: &str) -> bool {
        kind == CLI_KIND
    }
}

impl BindingInvoker for Direct {
    type Invoke<'a> = Pin<Box<dyn Future<Output = Result<(), InvocationError>> + 'a>>;
    type Preflight<'a> = Ready<Result<Option<ContextChallenge>, InvocationError>>;

    fn handle_invoke(
        &self,
        request: BindingRequest,
        mut io: ProviderIo,
        control: CancellationToken,
    ) -> Self::Invoke<'_> {
        Box::pin(async move {
            let plan = self.plan(&request);
            let (native, pointer, stdout) = plan.ok_or_else(InvocationError::refused)?;
            let input = io.next().await;
            io.close_input();
            if input.is_some() {
                self.arrived.fetch_add(1, Ordering::Relaxed);
            }
            // A reader needs its text mapped, and any other native needs it not.
            let stdin = match (native.run.reads_stdin(), &pointer) {
                (true, Some(pointer)) => {
                    let text = input
                        .as_ref()
                        .and_then(|input| input.at(pointer))
                        .and_then(|text| text.as_str())
                        .map(|text| text.into_owned().into_bytes());
                    Some(text.ok_or_else(InvocationError::refused)?)
                }
                (false, None) => None,
                _ => return Err(InvocationError::refused()),
            };
            let exit = native.enter(stdin, control).await;
            if exit.status != 0 {
                return Err(InvocationError::execution_failed());
            }
            let printed =
                String::from_utf8(exit.stdout).map_err(|_| InvocationError::execution_failed())?;
            let value = match stdout {
                Some(member) => format!("{{{}:{}}}", json!(member), printed.trim_end()),
                None => printed,
            };
            let value = JsonValue::parse(value).map_err(|_| InvocationError::execution_failed())?;
            io.send(value).await
        })
    }

    fn handle_preflight(&self, _: BindingRequest, _: CancellationToken) -> Self::Preflight<'_> {
        ready(Ok(None))
    }
}

/// One exposed operation, the member its text goes in and its only binding. An
/// empty member is none: any text is the whole input.
struct Call {
    group: &'static str,
    command: &'static str,
    operation: &'static str,
    member: &'static str,
    binding: &'static str,
    /// The command of the native it enters, whatever the group calls its own.
    native: &'static str,
}
/// As the runtime OBI declares it. It takes no text, so it names no member.
const ABOUT: Call = Call {
    group: RUNTIME,
    command: "about",
    operation: "describeTrial",
    member: "",
    binding: "describeTrial.native",
    native: "about",
};
/// As the runtime OBI declares it too. Its input is the text itself.
const SORT_LINES: Call = Call {
    group: RUNTIME,
    command: "sort-lines",
    operation: "sortLines",
    member: "",
    binding: "sortLines.native",
    native: "sort-lines",
};
const COUNT_WORDS: Call = Call {
    group: "toolkit",
    command: "count-words",
    operation: "countWords",
    member: "text",
    binding: "countWords.cli",
    native: "count-words",
};
const VALIDATE: Call = Call {
    group: "toolkit",
    command: "validate",
    operation: "validateDocument",
    member: "document",
    binding: "validateDocument.cli",
    native: "validate",
};
/// The publisher's two, named by its grants and its OBI and not by the natives.
const SIZE: Call = Call {
    group: "pressroom",
    command: "size",
    operation: "sizeRelease",
    member: "release",
    binding: "release.size",
    native: "count-words",
};
const INDEX: Call = Call {
    group: "pressroom",
    command: "index",
    operation: "indexRelease",
    member: "release",
    binding: "release.index",
    native: "sort-lines",
};

/// What one call came to: every native entered with its exact input, every
/// binding reported and every output's exact text.
struct Seen {
    entries: Vec<Entry>,
    bindings: Vec<String>,
    outputs: Vec<String>,
}
impl Seen {
    /// One entry of the call's native with exactly `stdin`, by the call's only
    /// binding, and `output` alone.
    #[track_caller]
    fn came_to(&self, path: &str, call: &Call, stdin: Option<&[u8]>, output: &str) {
        // Different inputs share an output, so only this shows the input.
        let entry = (call.native, stdin.map(<[u8]>::to_vec));
        assert_eq!(self.entries, [entry], "{path}");
        assert_eq!(self.bindings, [call.binding], "{path}");
        assert_eq!(self.outputs, [output], "{path}");
        let given = match stdin {
            Some(stdin) => format!("\"{}\"", stdin.escape_ascii()),
            None => "no input".to_owned(),
        };
        println!("{path} {} {given} -> {output}", call.operation);
    }
}

/// Both ways to call one registered OBI and the runtime's, over one set of
/// natives. `document` is the registered one; the host makes the runtime's.
struct Paths {
    entered: Entered,
    arrived: Arc<AtomicUsize>,
    host: Host,
    invoker: DefaultOperationInvoker<Direct>,
    document: ConformantDocument,
}
impl Paths {
    fn new(group: &str, obi: &str, served: Served) -> Self {
        let entered = Entered::default();
        let (primitives, natives) = registry(&entered);
        let validation = openbindings::validate_document(obi).unwrap();
        let arrived = Arc::<AtomicUsize>::default();
        let direct = Direct {
            natives,
            arrived: arrived.clone(),
        };
        Self {
            entered,
            arrived,
            host: host(primitives, group, obi, served),
            invoker: DefaultOperationInvoker::new(direct),
            document: validation.conformant().unwrap(),
        }
    }

    /// How many input values have reached the direct kind, and the host's.
    fn arrivals(&self) -> (usize, usize) {
        let direct = self.arrived.load(Ordering::Relaxed);
        (direct, self.host.delivered())
    }

    fn take(&self) -> Vec<Entry> {
        std::mem::take(&mut *self.entered.lock().unwrap())
    }

    /// Read to the end of the stream, which must have one completion and have
    /// it last. A route's answer does not report its own.
    async fn direct(&self, call: &Call, value: Option<JsonValue>) -> Seen {
        let operation = call.operation;
        let document = match call.group {
            RUNTIME => self.host.document(RUNTIME).unwrap(),
            _ => &self.document,
        };
        let request = OperationRequest::operation(document.clone(), operation);
        let token = CancellationToken::new();
        let invocation = self.invoker.invoke(request, token).unwrap();
        let (mut input, mut output) = invocation.split();
        if let Some(value) = value {
            input.send(value).await.unwrap();
        }
        input.close();
        let (mut bindings, mut outputs) = (Vec::new(), Vec::new());
        let mut completed = 0;
        while let Some(frame) = output.next_frame().await {
            assert_eq!(completed, 0, "{operation}: a frame after completion");
            bindings.extend(frame.binding);
            match frame.event {
                OutputEvent::Output(value) => outputs.push(value.text().into_owned()),
                OutputEvent::Error(error) => panic!("{operation}: {error:?}"),
                OutputEvent::Complete => completed += 1,
                // `Direct` closes its input before the native has answered.
                OutputEvent::InputClosed => {}
                other => panic!("{operation}: unexpected event: {other:?}"),
            }
        }
        assert_eq!(completed, 1, "{operation}: completions");
        Seen {
            entries: self.take(),
            bindings,
            outputs,
        }
    }

    async fn routed(&self, call: &Call, value: Option<JsonValue>) -> Seen {
        let route = self.host.route(call.group, call.command).unwrap();
        let token = CancellationToken::new();
        let answer = route.call(value, token).await.unwrap();
        Seen {
            entries: self.take(),
            bindings: vec![answer.binding],
            outputs: vec![answer.value.text().into_owned()],
        }
    }

    /// Send `value`, or no input at all, each way. The native must get exactly
    /// `stdin`, whatever it then answers, and the call must come to `output`.
    /// Each kind must receive one value if one was sent, and otherwise none.
    async fn check(
        &self,
        call: &Call,
        value: Option<JsonValue>,
        stdin: Option<&[u8]>,
        output: &str,
    ) {
        let operation = call.operation;
        let sent = usize::from(value.is_some());
        let (arrived, delivered) = self.arrivals();
        let mut entered = self.host.entered();
        let by_hand = self.direct(call, value.clone()).await;
        // The direct call went nowhere near the host's own record.
        assert_eq!(self.host.entered(), entered);
        assert_eq!(self.arrivals(), (arrived + sent, delivered), "{operation}");
        let by_host = self.routed(call, value).await;
        entered.push(call.native);
        assert_eq!(self.host.entered(), entered);
        let both = (arrived + sent, delivered + sent);
        assert_eq!(self.arrivals(), both, "{operation}");

        for (path, seen) in [("direct", by_hand), ("host", by_host)] {
            seen.came_to(path, call, stdin, output);
        }
    }

    /// Send each way a `value` that the input schema refuses. The direct call
    /// is answered like any other. The route stops as its input's failure, with
    /// no value given to its kind and no native entered.
    async fn check_stopped(&self, call: &Call, value: JsonValue, stdin: &[u8], output: &str) {
        let operation = call.operation;
        let (arrived, delivered) = self.arrivals();
        let entered = self.host.entered();
        let by_hand = self.direct(call, Some(value.clone())).await;
        by_hand.came_to("direct", call, Some(stdin), output);

        let route = self.host.route(call.group, call.command).unwrap();
        let stopped = route.call(value, CancellationToken::new()).await;
        assert!(matches!(stopped, Err(host::Stopped::Input)), "{stopped:?}");
        assert!(self.take().is_empty(), "{operation}");
        assert_eq!(self.host.entered(), entered);
        assert_eq!(self.arrivals(), (arrived + 1, delivered), "{operation}");
        println!("host {operation} -> input refused, nothing entered");
    }
}

const CONFORMANT: &str = r#"{"openbindings":"0.2.0","operations":{}}"#;
/// Conformant but for its repeated member, which reading and rewriting the
/// document would lose along with its layout.
const REPEATED: &str = "{\r\n\t\"openbindings\":\"0.2.0\",\"operations\":{},\r\n\
    \t\"x-empty\":\"\",\"x-note\":\"café\",\"x-note\":\"😀\"\r\n}\r\n ";
const REPEATED_BYTES: &[u8] = b"{\r\n\t\"openbindings\":\"0.2.0\",\"operations\":{},\r\n\
    \t\"x-empty\":\"\",\"x-note\":\"caf\xC3\xA9\",\"x-note\":\"\xF0\x9F\x98\x80\"\r\n}\r\n ";
const NON_CONFORMANT: &str = r#"{"conclusion":"non-conformant","findings":1}"#;

/// A call, the text it is sent if any, the exact standard input its native must
/// then get and the output it must come to.
type ByteCase<'a> = (&'a Call, Option<&'a str>, Option<&'a [u8]>, &'a str);

#[tokio::test]
async fn both_paths_give_the_native_the_users_exact_bytes() {
    let paths = Paths::new("toolkit", TOOLKIT, toolkit());
    let rows: [ByteCase<'_>; 13] = [
        (
            &COUNT_WORDS,
            Some("hello world\n"),
            Some(b"hello world\n"),
            r#"{"words":2}"#,
        ),
        (
            &COUNT_WORDS,
            Some(" \thello\r\n\r\n  world \r\n"),
            Some(b" \thello\r\n\r\n  world \r\n"),
            r#"{"words":2}"#,
        ),
        (
            &COUNT_WORDS,
            Some("café 😀"),
            Some(b"caf\xC3\xA9 \xF0\x9F\x98\x80"),
            r#"{"words":2}"#,
        ),
        // A combining accent, then a no-break space and an em space.
        (
            &COUNT_WORDS,
            Some("cafe\u{301}\u{a0}\u{2003}x"),
            Some(b"cafe\xCC\x81\xC2\xA0\xE2\x80\x83x"),
            r#"{"words":2}"#,
        ),
        // Empty text is an input, unlike the none that `about` is sent.
        (&COUNT_WORDS, Some(""), Some(b""), r#"{"words":0}"#),
        // The native is given the CRLF, and its answer has none.
        (
            &SORT_LINES,
            Some("b two\r\na"),
            Some(b"b two\r\na"),
            r#""a\nb two\n""#,
        ),
        (&SORT_LINES, Some(""), Some(b""), r#""""#),
        (&ABOUT, None, None, r#"{"trial":"PD-8"}"#),
        (
            &VALIDATE,
            Some(CONFORMANT),
            Some(CONFORMANT.as_bytes()),
            r#"{"conclusion":"conformant","findings":0}"#,
        ),
        (
            &VALIDATE,
            Some(r#"{"openbindings":"0.2.0"}"#),
            Some(br#"{"openbindings":"0.2.0"}"#),
            NON_CONFORMANT,
        ),
        (
            &VALIDATE,
            Some(r#"{"openbindings":"9.0.0"}"#),
            Some(br#"{"openbindings":"9.0.0"}"#),
            r#"{"conclusion":"unsupported","findings":0}"#,
        ),
        (&VALIDATE, Some(""), Some(b""), NON_CONFORMANT),
        (
            &VALIDATE,
            Some(REPEATED),
            Some(REPEATED_BYTES),
            NON_CONFORMANT,
        ),
    ];
    for (call, text, stdin, output) in rows {
        let value = text.map(|text| {
            let value = match call.member {
                "" => json!(text),
                member => json!({ (member): text }),
            };
            JsonValue::parse(value.to_string()).unwrap()
        });
        paths.check(call, value, stdin, output).await;
    }
}

/// The toolkit, its validation bound to a nested field whose name needs
/// escaping in a pointer. The field it usually reads is still required.
fn remapped() -> String {
    let mut toolkit: Value = serde_json::from_str(TOOLKIT).unwrap();
    toolkit["operations"]["validateDocument"]["input"] = json!({
        "type": "object",
        "required": ["document", "draft"],
        "properties": {
            "document": {"type": "string"},
            "draft": {
                "type": "object",
                "required": ["text/plain"],
                "properties": {"text/plain": {"type": "string"}}
            }
        }
    });
    toolkit["bindings"]["validateDocument.cli"]["data"]["stdin"] = json!("/draft/text~1plain");
    toolkit.to_string()
}

#[tokio::test]
async fn both_paths_read_the_field_the_binding_maps() {
    let paths = Paths::new("toolkit", &remapped(), toolkit());
    // `document` would be conformant, so reading it changes the output too.
    let value = json!({"document": CONFORMANT, "draft": {"text/plain": REPEATED}});
    // The sender may escape what it likes: the native gets the text it means.
    let value = value.to_string().replace('é', concat!(r"\u", "00e9"));
    let value = value.replace('😀', concat!(r"\u", "d83d", r"\u", "de00"));
    assert!(value.is_ascii());
    let value = JsonValue::parse(value).unwrap();
    paths
        .check(&VALIDATE, Some(value), Some(REPEATED_BYTES), NON_CONFORMANT)
        .await;
}

/// The publisher's OBI and grants, copied from `project_api.rs`. The test below
/// fails if either text is no longer there.
const PRESSROOM: &str = r##"{
  "openbindings": "0.2.0",
  "name": "Pressroom",
  "operations": {
    "sizeRelease": {
      "description": "Check that a press release has a headline, and say how long it is.",
      "input": {
        "type": "object",
        "required": ["release"],
        "properties": {"release": {"type": "string", "pattern": "^# "}},
        "additionalProperties": false
      },
      "output": {
        "type": "object",
        "required": ["length"],
        "properties": {"length": {"type": "integer", "minimum": 0}},
        "additionalProperties": false
      }
    },
    "indexRelease": {
      "description": "List a headlined press release from A to Z.",
      "input": {
        "type": "object",
        "required": ["release"],
        "properties": {"release": {"type": "string", "pattern": "^# "}},
        "additionalProperties": false
      },
      "output": {
        "type": "object",
        "required": ["index"],
        "properties": {"index": {"type": "string"}},
        "additionalProperties": false
      }
    }
  },
  "sources": {
    "host": {"kind": "ob.trial.cli@1", "data": {"program": "ob:runtime-trial"}}
  },
  "bindings": {
    "release.size": {
      "operation": "sizeRelease",
      "source": "host",
      "data": {"argv": ["runtime", "count-words", "-"], "stdin": "/release", "stdout": "length"}
    },
    "release.index": {
      "operation": "indexRelease",
      "source": "host",
      "data": {"argv": ["runtime", "sort-lines", "-"], "stdin": "/release", "stdout": "index"}
    }
  }
}
"##;
const PRESSROOM_GRANTS: &str = r#"{"expose": [
        {"name": "size", "operation": "sizeRelease", "native": "text.count-words"},
        {"name": "index", "operation": "indexRelease", "native": "text.sort-lines"}
    ]}"#;

/// One input to the publisher's OBI. Every caller is sent `input` as it is.
struct Release {
    call: &'static Call,
    input: &'static str,
    /// Whether it has the headline that the input schema wants.
    headline: bool,
    /// The text of the input's one member, and so what a native entered in this
    /// process gets.
    stdin: &'static [u8],
    /// What the call comes to, where it is made.
    output: &'static str,
}

const TITLED: &str = r##"{"release":"# Launch\nb two\na\n"}"##;
/// A headline with no words. The schema wants its mark alone, so this has one.
const BLANK: &str = r##"{"release":"# \nb two\na\n"}"##;
/// The same lines with no headline at all.
const UNTITLED: &str = r#"{"release":"b two\na\n"}"#;
const RELEASES: [Release; 6] = [
    Release {
        call: &SIZE,
        input: TITLED,
        headline: true,
        stdin: b"# Launch\nb two\na\n",
        output: r#"{"length":5}"#,
    },
    Release {
        call: &INDEX,
        input: TITLED,
        headline: true,
        stdin: b"# Launch\nb two\na\n",
        output: r##"{"index":"# Launch\na\nb two\n"}"##,
    },
    // The mark counts as a word, and its line is kept.
    Release {
        call: &SIZE,
        input: BLANK,
        headline: true,
        stdin: b"# \nb two\na\n",
        output: r#"{"length":4}"#,
    },
    Release {
        call: &INDEX,
        input: BLANK,
        headline: true,
        stdin: b"# \nb two\na\n",
        output: r##"{"index":"# \na\nb two\n"}"##,
    },
    Release {
        call: &SIZE,
        input: UNTITLED,
        headline: false,
        stdin: b"b two\na\n",
        output: r#"{"length":3}"#,
    },
    Release {
        call: &INDEX,
        input: UNTITLED,
        headline: false,
        stdin: b"b two\na\n",
        output: r#"{"index":"a\nb two\n"}"#,
    },
];

/// With a headline both paths come to one thing. Without one, only the route
/// holds the call to the publisher's rule.
#[tokio::test]
async fn both_paths_follow_the_publishers_obi_and_the_route_alone_wants_its_headline() {
    let published = include_str!("project_api.rs");
    assert!(published.contains(PRESSROOM));
    assert!(published.contains(PRESSROOM_GRANTS));

    let paths = Paths::new("pressroom", PRESSROOM, pressroom());
    for release in RELEASES {
        let (call, stdin, output) = (release.call, release.stdin, release.output);
        let value = JsonValue::parse(release.input).unwrap();
        // An adapter with only the text has the route make this same input, so
        // the calls below are its calls too.
        let route = paths.host.route(call.group, call.command).unwrap();
        let carried = route.text(std::str::from_utf8(stdin).unwrap()).unwrap();
        assert_eq!(carried.text(), release.input);
        if release.headline {
            paths.check(call, Some(value), Some(stdin), output).await;
        } else {
            paths.check_stopped(call, value, stdin, output).await;
        }
    }
}

/// The third caller, which only a build with the trials has.
#[cfg(ob_runtime_trial)]
mod built {
    use super::{
        CancellationToken, JsonValue, PRESSROOM, PRESSROOM_GRANTS, PROGRAM, Paths, RELEASES,
        host::Stopped, pressroom,
    };
    use serde_json::{Value, json};
    use std::{
        fs,
        path::Path,
        process::{Command, Stdio},
    };

    struct Ran {
        code: Option<i32>,
        out: String,
        err: String,
        trace: Vec<String>,
    }

    /// Run ob in `dir`, which has its state and all that it is given.
    fn ob(dir: &Path, args: &[&str]) -> Ran {
        let trace = dir.join("trace");
        let mut command = Command::new(env!("CARGO_BIN_EXE_ob"));
        command
            .current_dir(dir)
            .args(["--groups-trial", "state"])
            .args(args)
            .env("NO_COLOR", "1")
            .env("OB_GROUPS_TRIAL_TRACE", &trace)
            .env_remove("OB_GROUPS_TRIAL_INPUT_DETAIL")
            .stdin(Stdio::null());
        for home in ["HOME", "OB_CONFIG_DIR", "XDG_CONFIG_HOME"] {
            command.env(home, dir.join("absent"));
        }
        let run = command.output().unwrap();
        let lines = fs::read_to_string(&trace).unwrap();
        fs::remove_file(&trace).unwrap();
        Ran {
            code: run.status.code(),
            out: String::from_utf8(run.stdout).unwrap(),
            err: String::from_utf8(run.stderr).unwrap(),
            trace: lines.lines().map(str::to_owned).collect(),
        }
    }

    /// The outcomes that `Route::call` has above, for the same inputs, whether
    /// ob is given one whole or its text alone. Only its answer, its errors and
    /// the names in its trace are seen, and not what its native was given.
    #[test]
    fn the_built_ob_comes_to_what_the_route_does() {
        let files = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
        let dir = files.path();
        fs::write(dir.join("obi"), PRESSROOM).unwrap();
        fs::write(dir.join("grants"), PRESSROOM_GRANTS).unwrap();
        let register = ["--", "toolkit", "register", "pressroom", "obi", "grants"];
        let run = ob(dir, &register);
        let said = "registered pressroom at revision 1\n";
        assert_eq!((run.code, &*run.out, &*run.err), (Some(0), said, ""));

        for release in RELEASES {
            let call = release.call;
            let (group, command, native) = (call.group, call.command, call.native);
            fs::write(dir.join("input"), release.input).unwrap();
            fs::write(dir.join("text"), release.stdin).unwrap();
            let whole: &[&str] = &["--json-input", "--json-answer", "--"];
            let text: &[&str] = &["--json-answer", "--"];
            for (options, file) in [(whole, "input"), (text, "text")] {
                let run = ob(dir, &[options, &[group, command, file]].concat());

                let mut steps = vec![format!("granted\t{PROGRAM} runtime {native} -")];
                let (code, out, err) = if release.headline {
                    steps.push(format!("selected\t{}", call.binding));
                    steps.push(format!("entered\t{native}"));
                    (0, format!("{}\n", release.output), String::new())
                } else {
                    let why = "was not called: the input does not satisfy its schema";
                    (
                        2,
                        String::new(),
                        format!("error: {group} {command} {why}\n"),
                    )
                };
                assert_eq!((run.code, run.out, run.err), (Some(code), out, err));
                let (route, rest) = run.trace.split_first().unwrap();
                let operation = call.operation;
                let called = format!("called\t{group}\trevision 1\t{operation}\ttext.{native}\t");
                assert!(route.starts_with(&called), "{route}");
                assert_eq!(rest, steps);
                println!("ob {command} {file} {} -> {code} {rest:?}", release.input);
            }
        }
    }

    /// The edit has `release.size` fill `size`, where the output schema wants
    /// `length` alone. The native is as it was, and answers each caller. The
    /// SDK hands on the wrong shape and completes. The route and ob refuse it,
    /// but only once the native has run.
    #[tokio::test]
    async fn a_wrong_shape_reaches_the_sdks_caller_and_is_refused_by_the_route_and_ob() {
        let files = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
        let dir = files.path();
        let toolkit = |words: &[&str], said: &str| {
            let run = ob(dir, &[&["--", "toolkit"], words].concat());
            assert_eq!((run.code, &*run.out, &*run.err), (Some(0), said, ""));
        };
        // What ob gives back, once it is found to be this revision of `text`.
        let copied = |revision: u64, text: &str| {
            let run = ob(dir, &["--copy", "pressroom"]);
            assert_eq!((run.code, &*run.err), (Some(0), ""));
            assert!(run.trace.is_empty(), "{:?}", run.trace);
            let copy: Value = serde_json::from_str(&run.out).unwrap();
            let expected = json!({
                "name": "pressroom",
                "revision": revision,
                "obi": text,
                "grants": PRESSROOM_GRANTS
            });
            assert_eq!(copy, expected);
            copy["obi"].as_str().unwrap().to_owned()
        };

        fs::write(dir.join("obi"), PRESSROOM).unwrap();
        fs::write(dir.join("grants"), PRESSROOM_GRANTS).unwrap();
        let register = ["register", "pressroom", "obi", "grants"];
        toolkit(&register, "registered pressroom at revision 1\n");
        let published = copied(1, PRESSROOM);
        let filled = r#""stdout": "length""#;
        assert_eq!(published.matches(filled).count(), 1);
        let edited = published.replace(filled, r#""stdout": "size""#);
        fs::write(dir.join("edited"), &edited).unwrap();
        let refresh = ["refresh", "pressroom", "1", "edited", "grants"];
        toolkit(&refresh, "refreshed pressroom to revision 2\n");
        let installed = copied(2, &edited);

        // The titled release, whose input every caller accepts.
        let [release, ..] = RELEASES;
        let (call, stdin) = (release.call, release.stdin);
        let paths = Paths::new("pressroom", &installed, pressroom());
        let value = JsonValue::parse(release.input).unwrap();
        // This also holds the stream to one output and then one completion.
        let by_hand = paths.direct(call, Some(value.clone())).await;
        by_hand.came_to("direct", call, Some(stdin), r#"{"size":5}"#);
        assert_eq!(paths.arrivals(), (1, 0));
        assert!(paths.host.entered().is_empty());

        let why = "it does not satisfy the output schema";
        let route = paths.host.route(call.group, call.command).unwrap();
        let stopped = route.call(value, CancellationToken::new()).await;
        assert!(
            matches!(stopped, Err(Stopped::Output(said)) if said == why),
            "{stopped:?}"
        );
        assert_eq!(paths.take(), [(call.native, Some(stdin.to_vec()))]);
        assert_eq!(paths.host.entered(), [call.native]);
        assert_eq!(paths.arrivals(), (1, 1));
        println!("host {} -> entered, then: {why}", call.operation);

        let (group, command, native) = (call.group, call.command, call.native);
        fs::write(dir.join("input"), release.input).unwrap();
        fs::write(dir.join("text"), stdin).unwrap();
        let whole: &[&str] = &["--json-input", "--json-answer", "--"];
        let text: &[&str] = &["--json-answer", "--"];
        for (options, file) in [(whole, "input"), (text, "text")] {
            let run = ob(dir, &[options, &[group, command, file]].concat());
            let err = format!("error: {group} {command} ran, but its answer is unusable: {why}\n");
            assert_eq!((run.code, &*run.out, &*run.err), (Some(2), "", &*err));
            let (route, rest) = run.trace.split_first().unwrap();
            let operation = call.operation;
            let called = format!("called\t{group}\trevision 2\t{operation}\ttext.{native}\t");
            assert!(route.starts_with(&called), "{route}");
            // It has no `selected`, which is written only for an answered call.
            let steps = [
                format!("granted\t{PROGRAM} runtime {native} -"),
                format!("entered\t{native}"),
            ];
            assert_eq!(rest, steps);
            println!("ob {command} {file} -> {:?} {rest:?} {err:?}", run.code);
        }
    }
}
