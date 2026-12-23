//! PD-8 trial, section B of AC14-DELTA.md: values that only an older revision
//! was seen to answer, asked again of the current one. Four texts to count and
//! five documents to judge go to `Route::call` and to an SDK invoker wired by
//! hand here, both in this process. With `--cfg ob_runtime_trial` the built ob
//! is asked too, where no other test asks it.
//!
//! Each caller is held to one literal answer, so none is the measure of
//! another. The two in this process have separate instances of the natives and
//! separate records of what those were given. The natives' code and the SDK are
//! the same for all, and so is the OBI, but for `--groups-trial`, which has a
//! file of its own. Agreement does not show that a count or a judgement is
//! right. The invoker here checks no schema and no grant.
//!
//! The two in this process are also given natives that print their real answer
//! and then exit nonzero. The built ob has no such native to be asked for.
#[allow(dead_code)]
#[path = "../src/runtime_trial/host.rs"]
mod host;
#[path = "../src/runtime_trial/primitives.rs"]
mod primitives;
#[path = "../src/runtime_trial/toolkit.rs"]
mod toolkit;

use host::{Answer, CLI_KIND, Destination, EXITED, Exit, Host, Primitive, Runtime, Stopped};
use ob_validate::document_limits;
use openbindings::{ConformantDocument, Evidence, JsonValue};
use openbindings_invocation::{
    BindingInvoker, BindingRequest, CanActOnKind, CancellationToken, ContextChallenge,
    DefaultOperationInvoker, InvocationError, OperationRequest, OutputEvent, ProviderIo,
};
use serde_json::{Value, json};
use std::{
    fs,
    future::{Ready, ready},
    path::Path,
    pin::Pin,
    process::{Command, Stdio},
    sync::{Arc, Mutex},
};

const TOOLKIT: &str = include_str!("../src/runtime_trial/toolkit.obi.json");
/// The trial's `mod.rs` keeps its own to itself.
const PROGRAM: &str = "ob:runtime-trial";
const FILE: &str = "document.json";
const FAULT: &str = "the native failed after it printed";

/// One operation as one group exposes it. Its native has the command's name.
struct Call {
    group: &'static str,
    command: &'static str,
    operation: &'static str,
    binding: &'static str,
    /// The input member that takes the text, or none if the text is the input.
    member: Option<&'static str>,
}

const TOOLKIT_COUNT: Call = Call {
    group: "toolkit",
    command: "count-words",
    operation: "countWords",
    binding: "countWords.cli",
    member: Some("text"),
};
const RUNTIME_COUNT: Call = Call {
    group: "runtime",
    command: "count-words",
    operation: "countWords",
    binding: "countWords.native",
    member: None,
};
const TOOLKIT_VALIDATE: Call = Call {
    group: "toolkit",
    command: "validate",
    operation: "validateDocument",
    binding: "validateDocument.cli",
    member: Some("document"),
};
const RUNTIME_VALIDATE: Call = Call {
    group: "runtime",
    command: "validate",
    operation: "validateDocument",
    binding: "validateDocument.native",
    member: None,
};

impl Call {
    fn input(&self, text: &str) -> String {
        match self.member {
            Some(member) => json!({ (member): text }).to_string(),
            None => json!(text).to_string(),
        }
    }

    fn label(&self, text: &str) -> String {
        format!("{} {} {text:?}", self.group, self.command)
    }
}

const SPACED: &str = " \tone\r\n\r\n  two\tthree\nfour \n";
/// A text, the toolkit's answer and the runtime's own. No two answers are
/// alike, so each tells which text was counted.
const TEXTS: [(&str, &str, &str); 4] = [
    ("hello world", r#"{"words":2}"#, "2"),
    ("café 😀 naïve", r#"{"words":3}"#, "3"),
    (SPACED, r#"{"words":4}"#, "4"),
    ("", r#"{"words":0}"#, "0"),
];

/// A document, and the one answer that both groups have for it.
type Judged = (&'static str, &'static str);

const CONFORMANT: Judged = (
    r#"{"openbindings":"0.2.0","operations":{}}"#,
    r#"{"conclusion":"conformant","findings":0}"#,
);
const MISSING: Judged = (
    r#"{"name":"not-an-obi"}"#,
    r#"{"conclusion":"non-conformant","findings":3}"#,
);
const UNSUPPORTED: Judged = (
    r#"{"openbindings":"0.3.0","operations":{}}"#,
    r#"{"conclusion":"unsupported","findings":0}"#,
);
const UNDETERMINED: Judged = (
    r#"{"openbindings":"0.2.0","operations":{"op":{"$ref":"urn:op"}}}"#,
    r#"{"conclusion":"undetermined","findings":1}"#,
);
/// The fifth: a contradiction, beside a `$ref` to what is unavailable.
const CONTRADICTORY: Judged = (
    concat!(
        r#"{"openbindings":"0.2.0","operations":{},"sources":{"api":{"kind":"demo"}},"#,
        r#""bindings":{"use":{"$ref":"urn:unknown"}}}"#
    ),
    r#"{"conclusion":"non-conformant","findings":2}"#,
);
const DOCUMENTS: [Judged; 5] = [
    CONFORMANT,
    MISSING,
    UNSUPPORTED,
    UNDETERMINED,
    CONTRADICTORY,
];

/// The natives entered, each with the exact standard input it was given.
type Entries = Vec<(&'static str, Vec<u8>)>;
type Record = Arc<Mutex<Entries>>;

/// New instances of the slice's natives, which write to `record`.
fn natives(record: &Record) -> Vec<Primitive> {
    let recorded = |primitive: Primitive| {
        let Primitive { command, run, .. } = primitive;
        let record = record.clone();
        let run = host::native(move |stdin, token| {
            record.lock().unwrap().push((command, stdin.clone()));
            run.start(stdin, token)
        });
        Primitive { run, ..primitive }
    };
    // `about` takes no text, and nothing here calls it.
    let readers = primitives::primitives().into_iter();
    readers
        .filter(|primitive| primitive.run.reads_stdin())
        .map(recorded)
        .collect()
}

/// [natives] that do the slice's own work and only then exit nonzero. What each
/// prints is its real answer, so a caller that ignores the status has one.
fn failing(record: &Record) -> Vec<Primitive> {
    let fail = |primitive: Primitive| {
        let Primitive { run, .. } = primitive;
        let run = host::native(move |stdin, token| {
            let running = run.start(stdin, token);
            async move {
                let exit = running.await;
                assert_eq!(exit.status, 0);
                assert!(!exit.stdout.is_empty());
                Exit {
                    status: 3,
                    stdout: exit.stdout,
                    stderr: FAULT.to_owned(),
                }
            }
        });
        Primitive { run, ..primitive }
    };
    natives(record).into_iter().map(fail).collect()
}

fn take(record: &Record) -> Entries {
    std::mem::take(&mut *record.lock().unwrap())
}

/// The trial's CLI kind, read from the binding without the host's code for it.
struct Wired(Vec<Primitive>);

impl Wired {
    /// The native a binding names, the pointer to its standard input and the
    /// output member that takes its standard output, if one does.
    fn plan(&self, request: &BindingRequest) -> Option<(&Primitive, String, Option<String>)> {
        let read = |data: Option<JsonValue>| serde_json::from_str::<Value>(&data?.text()).ok();
        let binding = request.interface.binding(&request.binding)?;
        let source = read(binding.source().data())?;
        let data = read(binding.data())?;
        let native = self.0.iter().find(|native| {
            source["program"] == PROGRAM && data["argv"] == json!(["runtime", native.command, "-"])
        })?;
        let pointer = data["stdin"].as_str()?.to_owned();
        Some((native, pointer, data["stdout"].as_str().map(str::to_owned)))
    }
}

impl CanActOnKind for Wired {
    fn can_act_on(&self, kind: &str) -> bool {
        kind == CLI_KIND
    }
}

impl BindingInvoker for Wired {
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
            let stdin = input
                .as_ref()
                .and_then(|input| input.at(&pointer))
                .and_then(|text| text.as_str())
                .map(|text| text.into_owned().into_bytes())
                .ok_or_else(InvocationError::refused)?;
            let exit = native.run.start(stdin, control).await;
            if exit.status != 0 {
                let status = json!({"status": exit.status}).to_string();
                let status = JsonValue::parse(status).unwrap();
                return Err(InvocationError::new(EXITED, Some(status)).unwrap());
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

/// A call's one terminal frame: a completion, or an error's code and data.
type Ended = Result<(), (String, Option<Value>)>;

/// An error as every caller must report it for a native of [failing].
fn exited() -> Ended {
    Err(("CLI_EXIT".to_owned(), Some(json!({"status": 3}))))
}

fn ended(error: &InvocationError) -> Ended {
    let data = error.data().map(|data| data.text().into_owned());
    let data = data.map(|data| serde_json::from_str(&data).unwrap());
    Err((error.code().to_owned(), data))
}

/// Every frame of one call by hand.
struct Frames {
    bindings: Vec<String>,
    outputs: Vec<String>,
    ended: Ended,
}

/// The two callers in this process, each over natives of its own.
struct Callers {
    host: Host,
    by_host: Record,
    invoker: DefaultOperationInvoker<Wired>,
    by_hand: Record,
    toolkit: ConformantDocument,
}

impl Callers {
    /// Each caller has what `make` gives for its own record.
    fn new(make: fn(&Record) -> Vec<Primitive>) -> Self {
        let (by_host, by_hand) = (Record::default(), Record::default());
        let mut host = Host::new(Runtime::new(PROGRAM, make(&by_host)).unwrap());
        let grant = |command| Destination::new(PROGRAM, &["runtime", command, "-"]);
        let grants = [grant("count-words"), grant("validate")];
        toolkit::register(&mut host, TOOLKIT.as_bytes(), grants).unwrap();
        let validation = openbindings::validate_document(TOOLKIT).unwrap();
        Self {
            host,
            invoker: DefaultOperationInvoker::new(Wired(make(&by_hand))),
            by_host,
            by_hand,
            toolkit: validation.conformant().unwrap(),
        }
    }

    /// One call by hand, read to the end of its stream. It must have exactly
    /// one terminal frame, and have it last.
    async fn wired(&self, call: &Call, value: JsonValue) -> Frames {
        // Only the host has the runtime's document, which it makes itself.
        let document = match call.group {
            "toolkit" => &self.toolkit,
            group => self.host.document(group).unwrap(),
        };
        let request = OperationRequest::operation(document.clone(), call.operation);
        let token = CancellationToken::new();
        let invocation = self.invoker.invoke(request, token).unwrap();
        let (mut input, mut output) = invocation.split();
        input.send(value).await.unwrap();
        input.close();
        let (mut bindings, mut outputs) = (Vec::new(), Vec::new());
        let mut terminal = None;
        while let Some(frame) = output.next_frame().await {
            let after = &frame.event;
            assert!(terminal.is_none(), "{}: then {after:?}", call.binding);
            bindings.extend(frame.binding);
            match frame.event {
                OutputEvent::Output(value) => outputs.push(value.text().into_owned()),
                OutputEvent::Error(error) => terminal = Some(ended(&error)),
                OutputEvent::Complete => terminal = Some(Ok(())),
                // `Wired` closes its input before the native has answered.
                OutputEvent::InputClosed => {}
                other => panic!("{}: unexpected event: {other:?}", call.binding),
            }
        }
        Frames {
            bindings,
            outputs,
            ended: terminal.expect("a stream ends with a terminal frame"),
        }
    }

    /// Call by hand. It must select the call's binding, enter its own native
    /// once with the text's exact bytes, and leave the host as it was.
    async fn ask_by_hand(&self, call: &Call, text: &str) -> Frames {
        let label = call.label(text);
        let value = JsonValue::parse(call.input(text)).unwrap();
        let entries = [(call.command, text.as_bytes().to_vec())];
        let before = (self.host.entered(), self.host.delivered());

        let frames = self.wired(call, value).await;
        assert_eq!(frames.bindings, [call.binding], "by hand: {label}");
        assert_eq!(take(&self.by_hand), entries, "by hand: {label}");
        assert!(take(&self.by_host).is_empty(), "by hand: {label}");
        let after = (self.host.entered(), self.host.delivered());
        assert_eq!(after, before, "by hand: {label}");
        frames
    }

    /// Call the host's route. The host must take one value and enter its own
    /// native once with the text's exact bytes, by its record and by ours.
    async fn ask_host(&self, call: &Call, text: &str) -> Result<Answer, Stopped> {
        let label = call.label(text);
        let value = JsonValue::parse(call.input(text)).unwrap();
        let entries = [(call.command, text.as_bytes().to_vec())];
        let (mut entered, delivered) = (self.host.entered(), self.host.delivered());

        let route = self.host.route(call.group, call.command).unwrap();
        let outcome = route.call(value, CancellationToken::new()).await;
        assert_eq!(take(&self.by_host), entries, "host: {label}");
        assert!(take(&self.by_hand).is_empty(), "host: {label}");
        entered.push(call.command);
        assert_eq!(self.host.entered(), entered, "host: {label}");
        assert_eq!(self.host.delivered(), delivered + 1, "host: {label}");
        outcome
    }

    /// Both callers are given the same input. Each must answer with exactly
    /// `answer`, and the call by hand must then complete.
    async fn agree(&self, call: &Call, text: &str, answer: &str) {
        let label = call.label(text);
        let frames = self.ask_by_hand(call, text).await;
        assert_eq!(frames.outputs, [answer], "by hand: {label}");
        assert_eq!(frames.ended, Ok(()), "by hand: {label}");

        let answered = self.ask_host(call, text).await.unwrap();
        assert_eq!(answered.binding, call.binding, "host: {label}");
        assert_eq!(answered.value.text(), answer, "host: {label}");
    }

    /// Both callers are given the same input, over natives of [failing]. Each
    /// must give the native's status as its error and nothing that it printed.
    async fn fail_alike(&self, call: &Call, text: &str) {
        let label = call.label(text);
        let frames = self.ask_by_hand(call, text).await;
        assert!(frames.outputs.is_empty(), "{label}: {:?}", frames.outputs);
        assert_eq!(frames.ended, exited(), "by hand: {label}");

        let outcome = self.ask_host(call, text).await;
        let Err(Stopped::Invocation { error, diagnostic }) = &outcome else {
            panic!("host: {label}: {outcome:?}");
        };
        assert_eq!(ended(error), exited(), "host: {label}");
        assert_eq!(diagnostic.as_deref(), Some(FAULT), "host: {label}");
    }
}

#[tokio::test]
async fn the_host_and_the_sdk_wired_by_hand_count_the_same_words() {
    let callers = Callers::new(natives);
    for (text, words, count) in TEXTS {
        callers.agree(&TOOLKIT_COUNT, text, words).await;
        callers.agree(&RUNTIME_COUNT, text, count).await;
    }
}

#[tokio::test]
async fn the_host_and_the_sdk_wired_by_hand_judge_documents_alike() {
    let callers = Callers::new(natives);
    for (document, answer) in DOCUMENTS {
        callers.agree(&RUNTIME_VALIDATE, document, answer).await;
    }
    // `same_sdk.rs` has the toolkit's answer for the first.
    for (document, answer) in &DOCUMENTS[1..] {
        callers.agree(&TOOLKIT_VALIDATE, document, answer).await;
    }
}

/// The tests above have the answers that these natives print before they fail.
#[tokio::test]
async fn the_host_and_the_sdk_wired_by_hand_give_a_failure_and_not_what_it_printed() {
    let callers = Callers::new(failing);
    let (text, _, _) = TEXTS[0];
    let (document, _) = MISSING;
    for (call, text) in [
        (&TOOLKIT_COUNT, text),
        (&RUNTIME_COUNT, text),
        (&TOOLKIT_VALIDATE, document),
        (&RUNTIME_VALIDATE, document),
    ] {
        callers.fail_alike(call, text).await;
    }
}

/// An invoker that takes its input, sends this answer and only then fails. It
/// enters no native.
struct Early(&'static str);

impl CanActOnKind for Early {
    fn can_act_on(&self, kind: &str) -> bool {
        kind == CLI_KIND
    }
}

impl BindingInvoker for Early {
    type Invoke<'a> = Pin<Box<dyn Future<Output = Result<(), InvocationError>> + 'a>>;
    type Preflight<'a> = Ready<Result<Option<ContextChallenge>, InvocationError>>;

    fn handle_invoke(
        &self,
        _: BindingRequest,
        mut io: ProviderIo,
        _: CancellationToken,
    ) -> Self::Invoke<'_> {
        Box::pin(async move {
            io.next()
                .await
                .ok_or_else(InvocationError::execution_failed)?;
            io.close_input();
            // A send that fails ends the call with its own error, not EXITED.
            io.send(JsonValue::parse(self.0).unwrap()).await?;
            let status = JsonValue::parse(r#"{"status":3}"#).unwrap();
            Err(InvocationError::new(EXITED, Some(status)).unwrap())
        })
    }

    fn handle_preflight(&self, _: BindingRequest, _: CancellationToken) -> Self::Preflight<'_> {
        ready(Ok(None))
    }
}

/// Two independent calls of one invoker, with the same input. The first is read
/// by hand, and is seen to give the answer and then the error. The second is
/// read by `one_value`, as `Route::call` reads its own, and must end in the same
/// error. Only that outcome is seen, not the frames that `one_value` was given.
///
/// That it was given an answer and dropped it is inferred from the first call.
/// `Early` makes its error only after its send succeeds, but a send that
/// succeeds does not prove receipt. Nor does this show whether the host's own
/// invoker ever sends an answer before it fails.
#[tokio::test]
async fn the_hosts_reader_gives_the_error_where_a_like_call_by_hand_gave_an_answer_first() {
    let validation = openbindings::validate_document(TOOLKIT).unwrap();
    let toolkit = validation.conformant().unwrap();
    // The host accepts this answer to this text in the first test above.
    let (text, answer, _) = TEXTS[0];
    let value = JsonValue::parse(TOOLKIT_COUNT.input(text)).unwrap();
    let invoker = DefaultOperationInvoker::new(Early(answer));
    let begin = || {
        let request = OperationRequest::operation(toolkit.clone(), TOOLKIT_COUNT.operation);
        let invocation = invoker.invoke(request, CancellationToken::new()).unwrap();
        invocation.split()
    };

    let (mut input, mut output) = begin();
    input.send(value.clone()).await.unwrap();
    input.close();
    let mut events = Vec::new();
    while let Some(frame) = output.next_frame().await {
        match frame.event {
            OutputEvent::Output(value) => events.push(Ok(value.text().into_owned())),
            OutputEvent::Error(error) => events.push(Err(ended(&error))),
            OutputEvent::InputClosed => {}
            other => panic!("unexpected event: {other:?}"),
        }
    }
    assert_eq!(events, [Ok(answer.to_owned()), Err(exited())]);

    let (mut input, mut output) = begin();
    input.send(value).await.unwrap();
    input.close();
    let outcome = host::one_value(&mut output).await;
    let Err(Stopped::Invocation { error, .. }) = &outcome else {
        panic!("{outcome:?}");
    };
    assert_eq!(ended(error), exited());
}

/// A run of ob in `dir`, which has its input and any trace: its status,
/// standard output and standard error.
fn ob(dir: &Path, args: &[&str]) -> (Option<i32>, String, String) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_ob"));
    command
        .current_dir(dir)
        .args(args)
        .env("NO_COLOR", "1")
        .env("OB_GROUPS_TRIAL_TRACE", dir.join("trace"))
        .stdin(Stdio::null());
    for home in ["HOME", "OB_CONFIG_DIR", "XDG_CONFIG_HOME"] {
        command.env(home, dir.join("absent"));
    }
    let run = command.output().unwrap();
    (
        run.status.code(),
        String::from_utf8(run.stdout).unwrap(),
        String::from_utf8(run.stderr).unwrap(),
    )
}

fn holding(text: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    fs::write(dir.path().join(FILE), text).unwrap();
    dir
}

/// What the SDK reports of a document, and what `ob validate` makes of it.
struct Tally {
    judged: Judged,
    findings: usize,
    /// Observations, which are apart from findings in the report.
    contradictions: usize,
    incomplete: usize,
    /// How many findings `ob validate -F json` lists.
    listed: usize,
    /// How many its text says there are.
    said: usize,
}

/// The `findings` that the callers above answer is a raw total: findings and
/// observations, ungrouped. `ob validate` groups findings, so its count for
/// missing members is lower. It never groups observations, so its text has the
/// raw total for the fifth document, while its JSON lists none of it.
#[test]
fn the_callers_total_is_raw_and_ob_validate_groups_findings_alone() {
    for tally in [
        Tally {
            judged: MISSING,
            findings: 3,
            contradictions: 0,
            incomplete: 0,
            listed: 2,
            said: 2,
        },
        Tally {
            judged: CONTRADICTORY,
            findings: 0,
            contradictions: 1,
            incomplete: 1,
            listed: 0,
            said: 2,
        },
    ] {
        let (document, answer) = tally.judged;
        let Ok(validation) = document_limits::validate(document.as_bytes()) else {
            panic!("unsupported: {document}");
        };
        let report = validation.report();
        let observed = report.observations.len();
        let incomplete = (report.observations.iter())
            .filter(|observation| observation.status == Evidence::Inconclusive)
            .count();
        assert_eq!(report.findings.len(), tally.findings, "{document}");
        assert_eq!(incomplete, tally.incomplete, "{document}");
        assert_eq!(observed - incomplete, tally.contradictions, "{document}");
        let contradicts = tally.contradictions > 0;
        assert_eq!(report.contradiction, contradicts, "{document}");
        let answer: Value = serde_json::from_str(answer).unwrap();
        assert_eq!(answer["findings"], tally.findings + observed, "{document}");

        let files = holding(document);
        let (code, out, _) = ob(files.path(), &["validate", FILE, "-F", "json"]);
        assert_eq!(code, Some(1), "{out}");
        let given: Value = serde_json::from_str(&out).unwrap();
        let entry = &given["documents"][0];
        assert_eq!(entry["conclusion"], answer["conclusion"], "{entry}");
        let listed = entry["findings"].as_array().unwrap().len();
        assert_eq!(listed, tally.listed, "{entry}");
        assert!(entry.get("observations").is_none(), "{entry}");

        let (code, out, _) = ob(files.path(), &["validate", FILE]);
        assert_eq!(code, Some(1), "{out}");
        for (mark, count) in [
            (": contradiction [", tally.contradictions),
            (": incomplete [", tally.incomplete),
        ] {
            let lines = out.lines().filter(|line| line.contains(mark));
            assert_eq!(lines.count(), count, "{mark} in {out}");
        }
        let total = format!("{FILE}: non-conformant, {} findings (", tally.said);
        assert!(out.lines().last().unwrap().starts_with(&total), "{out}");
    }
}

/// The third caller, which only a build with the trials has. It is another
/// process, and its trace names a native and not what that was given.
#[cfg(ob_runtime_trial)]
mod built {
    use super::*;

    /// A command of the groups trial's toolkit, and the ID of the primitive
    /// that its row grants.
    type Row = (&'static str, &'static str);
    const WORDS: Row = ("words", "text.count-words");
    const VALIDATE: Row = ("validate", "document.validate");

    /// `toolkit <command>` of the groups trial, whose file is `content`.
    fn groups(call: &Call, row: Row, options: &[&str], content: &str, answer: &str) {
        let (command, id) = row;
        let files = holding(content);
        let words = ["--", "toolkit", command, FILE];
        let args = [&["--groups-trial", "state"][..], options, &words].concat();
        let answered = (Some(0), format!("{answer}\n"), String::new());
        assert_eq!(ob(files.path(), &args), answered, "{content}");

        let trace = fs::read_to_string(files.path().join("trace")).unwrap();
        let (called, steps) = trace.split_once('\n').unwrap();
        let route = format!("called\ttoolkit\tbuilt in\t{}\t{id}\t", call.operation);
        assert!(called.starts_with(&route), "{called}");
        let (native, binding) = (call.command, call.binding);
        let expected = format!(
            "granted\t{PROGRAM} runtime {native} -\nselected\t{binding}\nentered\t{native}\n"
        );
        assert_eq!(steps, expected, "{content}");
    }

    /// The runtime trial's command for `call`, whose file is `text`.
    fn runtime(call: &Call, text: &str, answer: &str) {
        let files = holding(text);
        let (group, command, binding) = (call.group, call.command, call.binding);
        let args = ["--runtime-trial", "--trace", group, command, FILE];
        let traced = format!(
            "trace: binding: {binding}\n\
             trace: native calls: 1 {command}\n\
             trace: input values delivered: 1\n"
        );
        let answered = (Some(0), format!("{answer}\n"), traced);
        assert_eq!(ob(files.path(), &args), answered, "{group} {text}");
    }

    /// The toolkit's input is the one that the callers in process are given.
    #[test]
    fn the_built_ob_counts_the_same_words() {
        let options = ["--json-input", "--json-answer"];
        for (text, words, _) in TEXTS {
            let input = TOOLKIT_COUNT.input(text);
            groups(&TOOLKIT_COUNT, WORDS, &options, &input, words);
        }
    }

    /// `named_validation.rs` has the toolkit's answers for the first four, and
    /// no other test calls the runtime's own command.
    #[test]
    fn the_built_ob_judges_documents_alike() {
        for (document, answer) in DOCUMENTS {
            runtime(&RUNTIME_VALIDATE, document, answer);
        }
        let (document, answer) = CONTRADICTORY;
        runtime(&TOOLKIT_VALIDATE, document, answer);
        groups(&TOOLKIT_VALIDATE, VALIDATE, &[], document, answer);
    }
}
