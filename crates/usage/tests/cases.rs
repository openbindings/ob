//! The 517 cases that come with the text of the kind, unchanged, from the data
//! of a source and a binding to the end of the call. First with a delivery that
//! starts nothing and acts as the case says, then with real programs.
//! `../usage-reader/tests/cases/README.md` says where they are from.
use ob_tool::{Deliver, Limits, NotStarted, NotWhole, Outcome, Run, Status, Stream, Tail};
use ob_usage::{Binding, Class, Refusal, document, read};
use openbindings::{JsonLimits, JsonRef, JsonValue};
use std::{
    cell::{Cell, RefCell},
    fs,
    ops::ControlFlow::{self, Break, Continue},
    path::{Path, PathBuf},
    sync::LazyLock,
};

fn cases() -> Vec<JsonValue> {
    let mut cases = Vec::new();
    for file in fs::read_dir(files().join("..")).unwrap() {
        let path = file.unwrap().path();
        if path.extension().is_some_and(|e| e == "json") && !path.ends_with("messages.json") {
            let list = JsonValue::parse(fs::read(path).unwrap()).unwrap();
            cases.extend(list.view().elements().unwrap().map(JsonRef::to_owned));
        }
    }
    assert_eq!(cases.len(), 517);
    cases
}

/// What ob says in the end of a case. The text of the kind has no words for it.
fn message(case: &JsonValue, member: &str) -> Option<String> {
    static MESSAGES: LazyLock<JsonValue> = LazyLock::new(|| {
        JsonValue::parse(fs::read(files().join("../messages.json")).unwrap()).unwrap()
    });
    let message = MESSAGES.get(&id(case))?.get(member)?;
    Some(message.as_str().unwrap().into_owned())
}

fn files() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../usage-reader/tests/cases/files")
}

/// How one case ended.
#[derive(Debug)]
enum End {
    Refused(Refusal),
    ContextRequired,
    Failed(&'static str, String),
    Value(Option<JsonValue>),
    /// The values of an output in JSON Lines, and the failure after them.
    Lines(Vec<JsonValue>, Option<ob_usage::Failure>),
}

/// Make the call of a case with `delivery`, which gets the run.
async fn call(
    case: &JsonValue,
    context: Option<&JsonValue>,
    delivery: &(impl Deliver + Stream),
) -> End {
    let prepared = (|| {
        let text = match case.get("file") {
            Some(file) => fs::read_to_string(files().join(&*file.as_str().unwrap())).unwrap(),
            None => document(case.get("source"))?,
        };
        Ok(read(text.as_bytes())?)
    })();
    let cli = match prepared {
        Ok(cli) => cli,
        Err(refusal) => return End::Refused(refusal),
    };
    let binding = match Binding::new(&cli, case.get("binding")) {
        Ok(binding) => binding,
        Err(refusal) => return End::Refused(refusal),
    };
    let inputs: Vec<_> = ["input", "secondInput"]
        .into_iter()
        .filter_map(|key| case.get(key))
        .map(JsonRef::to_owned)
        .collect();
    let run = match binding.run_values(&inputs, context.map(JsonValue::view)) {
        Ok(run) => run,
        Err(refusal) => return End::Refused(refusal),
    };
    if let Some(lines) = binding.lines(limits(case)) {
        return read_lines(case, lines, run, delivery).await;
    }
    match delivery.deliver(run, &Limits::default()).await {
        Err(NotStarted::NoTool) => End::ContextRequired,
        Err(NotStarted::Refused(message)) => End::Refused(Refusal {
            class: Class::NotSupported,
            message,
            at: None,
        }),
        Ok(outcome) => match binding.answer(&outcome, JsonLimits::default()) {
            Ok(value) => End::Value(value),
            Err(failure) => End::Failed(failure.code, failure.message),
        },
    }
}

/// What the implementation of a case can hold.
fn limits(case: &JsonValue) -> JsonLimits {
    let mut limits = JsonLimits::default();
    if let Some(longest) = case.at("/implementation/longestLine") {
        let longest = longest.as_number().unwrap().to_u64().unwrap();
        limits.max_bytes = longest.try_into().unwrap();
    }
    limits
}

/// Take the lines of a run as the caller of a case does.
async fn read_lines(
    case: &JsonValue,
    mut lines: ob_usage::Lines<'_>,
    run: Run,
    delivery: &impl Stream,
) -> End {
    let most = case.at("/caller/stopsAfter");
    let most = most.map(|most| most.as_number().unwrap().to_u64().unwrap());
    let (mut given, mut failure) = (Vec::new(), None);
    let whole = Limits::default();
    let outcome = delivery.stream(run, &whole, async |mut piece| {
        while !piece.is_empty() {
            match lines.next(&mut piece) {
                Ok(None) => {}
                Ok(Some(value)) => given.push(value),
                Err(why) => {
                    failure = Some(why);
                    return Break(());
                }
            }
            if most == Some(given.len() as u64) {
                return Break(());
            }
        }
        Continue(())
    });
    let outcome = outcome.await.unwrap();
    if failure.is_none() && most.is_none() {
        match lines.end(&outcome) {
            Ok(value) => given.extend(value),
            Err(why) => failure = Some(why),
        }
    }
    End::Lines(given, failure)
}

/// Acts as `implementation` and `run` of a case say, and keeps the run.
struct AsTold<'a> {
    case: &'a JsonValue,
    runs: RefCell<Vec<Run>>,
    /// How many bytes of output it hands on at once.
    piece: usize,
    stopped: Cell<bool>,
}
impl<'a> AsTold<'a> {
    fn new(case: &'a JsonValue, piece: usize) -> Self {
        Self {
            case,
            runs: RefCell::default(),
            piece,
            stopped: Cell::new(false),
        }
    }
}
impl Stream for AsTold<'_> {
    async fn stream(
        &self,
        run: Run,
        limits: &Limits,
        mut take: impl AsyncFnMut(&[u8]) -> ControlFlow<()>,
    ) -> Result<Outcome, NotStarted> {
        let outcome = self.deliver(run, limits).await?;
        for piece in output(self.case).chunks(self.piece) {
            if take(piece).await.is_break() {
                self.stopped.set(true);
                break;
            }
        }
        Ok(Outcome {
            output: outcome.output.map(|_| Vec::new()),
            ..outcome
        })
    }
}
impl Deliver for AsTold<'_> {
    async fn deliver(&self, run: Run, _: &Limits) -> Result<Outcome, NotStarted> {
        let told = |at: &str| self.case.at(at);
        let refused = |why: String| Err(NotStarted::Refused(why));
        let name = run.tool.name.clone();
        if told("/implementation/program").is_some() && run.tool.program.is_none() {
            return match told("/implementation/takesProgram") {
                Some(_) => refused(format!("there is no {name} here")),
                None => Err(NotStarted::NoTool),
            };
        }
        for member in told("/implementation/doesNotUse")
            .and_then(JsonRef::elements)
            .into_iter()
            .flatten()
        {
            let member = member.as_str().unwrap();
            let given = match &*member {
                "program" => run.tool.program.is_some(),
                "folder" => run.folder.is_some(),
                _ => run.environment.is_some(),
            };
            if given {
                return refused(format!("{member} in context is not supported"));
            }
        }
        if let Some(why) = told("/implementation/refuses") {
            return refused(why.as_str().unwrap().into_owned());
        }
        if let Some(why) = told("/run/start") {
            return refused(format!("{name} did not start: {}", why.as_str().unwrap()));
        }
        self.runs.borrow_mut().push(run);
        let number = |at| told(at)?.as_number()?.to_u64();
        let status = if let Some(signal) = number("/run/signal") {
            Status::Unknown(format!("was ended by signal {signal}"))
        } else if told("/run/unknown").is_some() {
            Status::Unknown("may have started, and how it ended is not known".into())
        } else if let Some(status) = told("/run/windowsStatus") {
            let digits = status.as_str().unwrap().replace("0x", "");
            Status::Exit(u32::from_str_radix(&digits, 16).unwrap())
        } else {
            Status::Exit(number("/run/status").unwrap_or(0).try_into().unwrap())
        };
        Ok(Outcome {
            status,
            output: match told("/run/ended") {
                None => Ok(output(self.case)),
                Some(_) => Err(NotWhole::Open),
            },
            messages: Tail::default(),
        })
    }
}

fn output(case: &JsonValue) -> Vec<u8> {
    if let Some(hex) = case.at("/run/stdoutHex") {
        let hex = hex.as_str().unwrap().into_owned();
        let byte = |at: usize| u8::from_str_radix(&hex[at..at + 2], 16).unwrap();
        return (0..hex.len()).step_by(2).map(byte).collect();
    }
    let text = case.at("/run/stdout").and_then(JsonRef::as_str);
    text.map_or_else(Vec::new, |text| text.into_owned().into_bytes())
}

/// Compare the end of a call with what its case expects.
fn check_end(case: &JsonValue, end: &End) -> Result<(), String> {
    let expect = case.get("expect").unwrap();
    let text = |member| expect.get(member).and_then(JsonRef::as_str);
    let (expected, given, message) = match end {
        End::Refused(refusal) => {
            let class = match refusal.class {
                Class::NotValid => "notValid",
                Class::Unusable => "unusable",
                Class::Excluded => "excluded",
                Class::CannotBeSent => "cannotBeSent",
                Class::NotSupported | Class::NotRead => "notSupported",
            };
            (text("refused"), class, &refusal.message)
        }
        End::ContextRequired => (
            text("contextRequired"),
            "program",
            &format!("no program file is known for {}", "t"),
        ),
        End::Failed(code, message) => (text("fails"), *code, message),
        End::Lines(given, failure) => {
            let expected = expect.get("outputs").and_then(JsonRef::elements);
            let expected: Vec<_> = expected.ok_or("it gave lines")?.collect();
            let same = |(&expected, given): (&JsonRef<'_>, &JsonValue)| {
                expected.to_owned().semantic_eq(given) == Some(true)
            };
            if expected.len() != given.len() || !expected.iter().zip(given).all(same) {
                return Err(format!("values {given:?}"));
            }
            match failure {
                Some(failure) => (text("fails"), failure.code, &failure.message),
                None if text("fails").is_none() => return Ok(()),
                None => return Err("it ended well".into()),
            }
        }
        End::Value(value) => {
            let Some(output) = expect.get("output") else {
                let ends = ["refused", "contextRequired", "fails"];
                let other = ends.iter().any(|end| expect.get(end).is_some());
                return match other || case.get("run").is_some() && text("words").is_some() {
                    true => Err("it gave a value".into()),
                    false => Ok(()),
                };
            };
            let same = match (output.get("value"), value) {
                (None, None) => true,
                (Some(expected), Some(value)) => {
                    expected.to_owned().semantic_eq(value) == Some(true)
                }
                _ => false,
            };
            return same.then_some(()).ok_or(format!("value {value:?}"));
        }
    };
    let starts = self::message(case, "messageStarts");
    let starts = starts.is_none_or(|start| message.starts_with(&start));
    let same = self::message(case, "message").is_none_or(|expected| *message == expected);
    match expected.as_deref() == Some(given) && starts && same {
        true => Ok(()),
        false => Err(format!("{given}: {message}")),
    }
}

/// Compare a run with what its case expects. `folder` stands for `<dir>`.
fn check_run(case: &JsonValue, run: &Run, folder: &str) -> Result<(), String> {
    let expect = case.get("expect").unwrap();
    let text = |value: JsonRef<'_>| value.as_str().unwrap().replace("<dir>", folder);
    let same = |what: &str, same: bool| match same {
        true => Ok(()),
        false => Err(format!("{what} of {run:?}")),
    };
    let words = expect.get("words").ok_or("it ran")?;
    let words: Vec<_> = words.elements().unwrap().map(text).collect();
    same("words", words == run.words)?;
    let input = run.input.as_deref();
    if let Some(stdin) = expect.get("stdin") {
        let stdin = stdin.as_str().map(|text| text.into_owned().into_bytes());
        same("input", stdin.as_deref() == input)?;
    }
    if let Some(stdin) = expect.get("stdinJson") {
        let given = JsonValue::parse(input.unwrap()).unwrap();
        same(
            "JSON input",
            given.semantic_eq(&stdin.to_owned()) == Some(true),
        )?;
        same("end of input", !input.unwrap().ends_with(b"\n"))?;
    }
    let own = "the implementation's own";
    let path = |path: &Option<PathBuf>| path.as_ref().map(|p| p.to_str().unwrap().to_owned());
    if let Some(expected) = expect.get("folder").map(text) {
        same(
            "folder",
            path(&run.folder).unwrap_or(own.into()) == expected,
        )?;
    }
    if let Some(expected) = expect.get("ran").map(text) {
        let ran = path(&run.tool.program);
        let unnamed = ["found by the implementation", "the tool itself"];
        let unnamed = ran.is_none() && unnamed.contains(&&*expected);
        same("tool", unnamed || ran == Some(expected))?;
    }
    if let Some(expected) = expect.get("environment") {
        if expected.members().is_none() && expected.as_str().as_deref() != Some("host default") {
            return Err("unknown environment expectation".into());
        }
        let expected = expected.members().map(|members| {
            let member = |m: openbindings::JsonMember<'_>| (text(m.name), text(m.value));
            members.map(member).collect::<Vec<_>>()
        });
        same("environment", expected == run.environment)?;
    }
    Ok(())
}

fn id(case: &JsonValue) -> String {
    case.get("id").unwrap().as_str().unwrap().into_owned()
}

/// Stands for `<dir>` where nothing runs. On Windows a path without a drive is
/// not absolute.
const DIR: &str = if cfg!(windows) { "C:/dir" } else { "/dir" };

/// The context of a case, with `folder` for `<dir>`.
fn context(case: &JsonValue, folder: &str) -> Option<JsonValue> {
    let mut context = case.get("context")?.text().replace("<dir>", folder);
    if cfg!(windows) {
        context = context.replace("\"/", "\"C:/");
    }
    Some(JsonValue::parse(context).unwrap())
}

#[tokio::test(flavor = "current_thread")]
async fn every_case_ends_as_the_rules_say() {
    let mut wrong = Vec::new();
    let mut checked = 0;
    for case in &cases() {
        checked += 1;
        // Wherever the pieces of an output in lines end, the values are the same.
        let lines = id(case).starts_with("lines") || id(case) == "wide-line";
        let pieces: &[usize] = if lines {
            &[1, 2, 7, usize::MAX]
        } else {
            &[usize::MAX]
        };
        for &piece in pieces {
            if let Err(why) = as_told(case, piece).await {
                wrong.push(format!("{} in pieces of {piece}: {why}", id(case)));
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "{} wrong:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
    assert_eq!(checked, 517);
}

async fn as_told(case: &JsonValue, piece: usize) -> Result<(), String> {
    let delivery = AsTold::new(case, piece);
    let end = call(case, context(case, DIR).as_ref(), &delivery).await;
    let runs = delivery.runs.into_inner();
    match (&runs[..], case.at("/expect/words")) {
        ([], None) => {}
        ([run], _) => check_run(case, run, DIR)?,
        _ => return Err(format!("{} runs", runs.len())),
    }
    // A words-only case ends at the start. No synthetic output is specified.
    if case.at("/expect/words").is_some() && case.get("run").is_none() {
        return Ok(());
    }
    // Preserve the adapter's previous checks on early breaks after a bad line.
    // Only caller cancellation still has a stopped expectation in the new corpus.
    let local_stop = matches!(
        id(case).as_str(),
        "wide-line"
            | "lines-output-fails"
            | "lines-missing-location"
            | "lines-not-json"
            | "lines-not-text"
            | "lines-too-long"
    );
    if (local_stop || case.at("/expect/stopped").is_some()) && !delivery.stopped.get() {
        return Err("the tool was not stopped".into());
    }
    check_end(case, &end)
}

/// Exercise the actual child, including the exact bytes read back from its stdin.
#[tokio::test(flavor = "current_thread")]
async fn native_selection_preserves_adjacent_ids_and_exit_timing() {
    let ids = r#"{"id":"two-ids","file":"t.usage.kdl",
        "binding":{"command":"flags","stdinFraming":"json","input":{"stdin":{"whole":true}}},
        "input":{"n":9007199254740993,"m":9007199254740992},
        "run":{"status":0,"stdout":"ok"},
        "expect":{"words":["flags"],"stdinJson":{"n":9007199254740993,"m":9007199254740992},
                  "output":{"value":"ok"}}}"#;
    let ids = JsonValue::parse(ids).unwrap();
    as_told(&ids, usize::MAX).await.unwrap();
    with_a_program(&ids).await.unwrap();

    for (status, lf, outputs, failure) in [
        (1, "", "[1,2]", ""),
        (3, "", "[1]", r#","fails":"openbindings.usage.status""#),
        (3, r"\n", "[1,2]", r#","fails":"openbindings.usage.status""#),
    ] {
        let case = r#"{"id":"lines-exit-tail","file":"outputs.usage.kdl",
            "binding":{"command":"events","failure":[1],"output":{"pointer":"/n"}},
            "run":{"status":EXIT,"stdout":"{\"n\":1}\n{\"n\":2}LF"},
            "expect":{"words":["events"],"outputs":VALUESFAIL}}"#
            .replace("EXIT", &status.to_string())
            .replace("LF", lf)
            .replace("VALUES", outputs)
            .replace("FAIL", failure);
        let case = JsonValue::parse(case.into_bytes()).unwrap();
        for piece in [1, 2, 7, usize::MAX] {
            as_told(&case, piece).await.unwrap();
        }
        with_a_program(&case).await.unwrap();
    }
}

/// Every case that says how a run ends, with a program that ends that way.
#[tokio::test(flavor = "current_thread")]
async fn a_real_program_gives_the_same_ends() {
    let mut wrong = Vec::new();
    let mut started = 0;
    for case in &cases() {
        let told = |at: &str| case.at(at).is_some();
        // Nobody can stage these with a program, or not on this system.
        let other = match cfg!(windows) {
            true => "/run/signal",
            false => "/run/windowsStatus",
        };
        let staged = !["/run/unknown", "/implementation", other]
            .iter()
            .any(|at| told(at));
        if told("/run") && staged {
            started += 1;
            if let Err(why) = with_a_program(case).await {
                wrong.push(format!("{}: {why}", id(case)));
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "{} wrong:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
    assert_eq!(started, if cfg!(windows) { 126 } else { 128 });
}

/// By Usage's pages a program need not take `-x` as a value after `--k`, whatever the `double_dash`
/// of that value. `allow_hyphen_values` says that it does.
#[tokio::test(flavor = "current_thread")]
async fn a_program_gets_a_value_with_a_hyphen_attached_unless_its_flag_allows_one() {
    for (flag, words) in [
        (r#"{ arg "<k>" double_dash="automatic"; }"#, r#"["--k=-x"]"#),
        (
            r#"{ arg "<k>" { double_dash "automatic"; }; }"#,
            r#"["--k=-x"]"#,
        ),
        (
            r#"allow_hyphen_values=#true { arg "<k>"; }"#,
            r#"["--k","-x"]"#,
        ),
    ] {
        let file = JsonValue::string(&format!("bin \"a\"\nflag \"--k\" {flag}")).unwrap();
        let case = format!(
            r#"{{"id": "", "source": {{"document": {}}}, "input": {{"flags": {{"k": "-x"}}}},
                "run": {{}}, "expect": {{"words": {words}, "output": {{"value": ""}}}}}}"#,
            file.view().text()
        );
        let case = JsonValue::parse(case.into_bytes()).unwrap();
        assert_eq!(with_a_program(&case).await, Ok(()), "{flag}");
    }
}

/// Exercise exact and case-equivalent names on a real child, apart from the corpus.
#[tokio::test(flavor = "current_thread")]
async fn explicit_depth_names_reach_the_program_unchanged() {
    let mut wrong = Vec::new();
    for name in ["OB_PROGRAM_DEPTH", "ob_program_depth"] {
        let case = r#"{"id":"explicit-depth","file":"t.usage.kdl","binding":{"command":"flags"},
            "context":{"environment":{"VARIABLE":"caller"}},
            "run":{"status":0,"stdout":"ok"},
            "expect":{"words":["flags"],"environment":{"VARIABLE":"caller"},"output":{"value":"ok"}}}"#;
        let case = JsonValue::parse(case.replace("VARIABLE", name).into_bytes()).unwrap();
        if let Err(why) = with_a_program(&case).await {
            wrong.push(format!("{name}: {why}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

async fn with_a_program(case: &JsonValue) -> Result<(), String> {
    let folder = tempfile::tempdir().unwrap();
    // As the program will see it. macOS has a link in the way.
    let folder = match cfg!(windows) {
        // It stands in JSON, where a backslash would be read as more.
        true => folder.path().to_str().unwrap().replace('\\', "/").into(),
        false => folder.path().canonicalize().unwrap(),
    };
    let here = |name: &str| folder.join(name);
    let dir = folder.to_str().unwrap();
    let told = |at: &str| case.at(at);

    let end = match told("/run/signal") {
        Some(signal) => format!("signal {}", signal.text()),
        None => (told("/run/status").or(told("/run/windowsStatus")))
            .map_or("0".into(), |status| status.text().into_owned()),
    };
    fs::write(here("end"), end).unwrap();
    fs::write(here("output"), output(case)).unwrap();
    let terminal = told("/run/stdoutOnTerminal").and_then(JsonRef::as_str);
    fs::write(here("terminal"), terminal.unwrap_or_default().as_bytes()).unwrap();
    if told("/run/readsStdin").is_some() {
        fs::write(here("ignores-input"), "").unwrap();
    }
    if told("/run/ended").is_some() {
        fs::write(here("leaves-output-open"), "").unwrap();
    }
    let delivery = Real {
        folder: &folder,
        missing: told("/run/start").is_some(),
        much_input: told("/run/readsStdin").is_some(),
        runs: RefCell::default(),
    };
    let mut end = call(case, context(case, dir).as_ref(), &delivery).await;
    let why = told("/run/start").and_then(JsonRef::as_str);
    if let (Some(why), End::Refused(refusal)) = (why, &mut end) {
        // The case has the words of one system. This one has its own.
        let missing = std::io::Error::from_raw_os_error(2).to_string();
        let missing = missing.replace(" (os error 2)", "");
        refusal.message = refusal.message.replace(&missing, &why);
    }
    check_end(case, &end)?;
    let starts = fs::read(here("starts")).unwrap_or_default().len();
    let Some(run) = delivery.runs.take().pop() else {
        return Err("no run".into());
    };
    if delivery.missing {
        return (starts == 0).then_some(()).ok_or("it started".into());
    }
    if starts != 1 {
        return Err(format!("{starts} starts"));
    }
    // What the program saw is what the run says.
    let saw = |name: &str| fs::read_to_string(here(name)).unwrap_or_default();
    let same = |what: &str, same: bool| same.then_some(()).ok_or(format!("saw other {what}"));
    same(
        "word count",
        saw("word-count") == run.words.len().to_string(),
    )?;
    same("words", saw("words") == run.words.join("\0"))?;
    if !delivery.much_input {
        let input = String::from_utf8(run.input.clone().unwrap_or_default()).unwrap();
        same("input", saw("input") == input)?;
    }
    let own = std::env::current_dir().unwrap();
    let seen = run.folder.as_ref().unwrap_or(&own);
    let seen = seen.to_str().unwrap();
    let seen = match cfg!(windows) {
        true => seen.replace('/', "\\"),
        false => seen.to_owned(),
    };
    same("folder", saw("folder") == seen)?;
    if let Some(environment) = &run.environment {
        // The child must see exactly the supplied variables, including none for {}.
        // A zero-length file records no variables. A missing record proves nothing.
        let mut given: Vec<_> = environment
            .iter()
            .map(|(n, v)| format!("{n}={v}"))
            .collect();
        let variables = fs::read_to_string(here("variables")).map_err(|e| e.to_string())?;
        let mut seen: Vec<_> = if variables.is_empty() {
            Vec::new()
        } else {
            variables.split('\0').map(str::to_owned).collect()
        };
        given.sort_unstable();
        seen.sort_unstable();
        same("variables", given == seen)?;
    }
    check_run(case, &run, dir)
}

/// Runs the stand-in under the tool's name, or under the one in context.
struct Real<'a> {
    folder: &'a Path,
    missing: bool,
    much_input: bool,
    runs: RefCell<Vec<Run>>,
}
impl Deliver for Real<'_> {
    async fn deliver(&self, run: Run, limits: &Limits) -> Result<Outcome, NotStarted> {
        let (run, delivery) = self.prepare(run);
        delivery.deliver(run, limits).await
    }
}
impl Stream for Real<'_> {
    async fn stream(
        &self,
        run: Run,
        limits: &Limits,
        take: impl AsyncFnMut(&[u8]) -> ControlFlow<()>,
    ) -> Result<Outcome, NotStarted> {
        let (run, delivery) = self.prepare(run);
        delivery.stream(run, limits, take).await
    }
}
impl Real<'_> {
    fn prepare(&self, mut run: Run) -> (Run, impl Deliver + Stream) {
        self.runs.borrow_mut().push(run.clone());
        let file = self.folder.join(&run.tool.name);
        let file = file.with_extension(std::env::consts::EXE_EXTENSION);
        if self.missing {
            run.tool.program = Some(file);
        } else {
            let file = run.tool.program.clone().unwrap_or(file);
            fs::copy(env!("CARGO_BIN_EXE_ob-usage-stand-in"), file).unwrap();
        }
        if self.much_input {
            // More than a pipe holds.
            run.input = Some(vec![b'x'; 1 << 20]);
        }
        let delivery = ob_tool::Process {
            path: self.folder.into(),
            outlived: || {},
            allow: async |_: &ob_tool::Start<'_>| Ok(()),
        };
        (run, delivery)
    }
}
