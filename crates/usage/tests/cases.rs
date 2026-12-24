//! The 313 cases that come with the rules, unchanged, from the data of a source
//! and a binding to the end of the call. First with a delivery that starts
//! nothing and acts as the case says, then with real programs.
use ob_tool::{Deliver, Limits, NotStarted, NotWhole, Outcome, Run, Status, Tail};
use ob_usage::{Binding, Class, Refusal, document, read, second_input};
use openbindings::{JsonLimits, JsonRef, JsonValue};
use std::{
    cell::RefCell,
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

/// The library that reads a file refuses one with two default outputs, which
/// rule 2.5 allows. So these cases do not apply.
const REFUSED_BY_USAGE: &str = "format-two-defaults";

fn cases() -> Vec<JsonValue> {
    let folder = files().join("..");
    let mut cases = Vec::new();
    for file in fs::read_dir(folder).unwrap() {
        let path = file.unwrap().path();
        if path.extension().is_some_and(|e| e == "json") {
            let list = JsonValue::parse(fs::read(path).unwrap()).unwrap();
            cases.extend(list.view().elements().unwrap().map(JsonRef::to_owned));
        }
    }
    assert_eq!(cases.len(), 313);
    cases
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
}

/// The names that an input schema declares. No case has a reference in one.
fn declared(schema: JsonRef<'_>, names: &mut BTreeSet<String>) {
    let text = |name: JsonRef<'_>| name.as_str().unwrap().into_owned();
    let properties = schema.get("properties").and_then(JsonRef::members);
    names.extend(
        properties
            .into_iter()
            .flatten()
            .map(|member| text(member.name)),
    );
    let required = schema.get("required").and_then(JsonRef::elements);
    names.extend(required.into_iter().flatten().map(text));
    for key in ["allOf", "anyOf", "oneOf"] {
        let branches = schema.get(key).and_then(JsonRef::elements);
        for branch in branches.into_iter().flatten() {
            declared(branch, names);
        }
    }
}

/// Make the call of a case with `delivery`, which gets the run.
async fn call(case: &JsonValue, context: Option<&JsonValue>, delivery: &impl Deliver) -> End {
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
    if let (Some(placed), Some(schema)) = (binding.placed(), case.get("operationInput")) {
        let mut names = BTreeSet::new();
        declared(schema, &mut names);
        if let Some(name) = names.iter().find(|name| !placed.contains(name.as_str())) {
            return End::Refused(Binding::unplaced(name));
        }
    }
    if case.get("secondInput").is_some() {
        return End::Refused(second_input());
    }
    let input = case.get("input").map(JsonRef::to_owned);
    let run = match binding.run(input.as_ref(), context.map(JsonValue::view)) {
        Ok(run) => run,
        Err(refusal) => return End::Refused(refusal),
    };
    match delivery.deliver(run, &Limits::default()).await {
        Err(NotStarted::NoTool) => End::ContextRequired,
        Err(NotStarted::Refused(message)) => End::Refused(Refusal {
            class: Class::NotSupported,
            message,
        }),
        Ok(outcome) => match binding.answer(&outcome, JsonLimits::default()) {
            Ok(value) => End::Value(value),
            Err(failure) => End::Failed(failure.code, failure.message),
        },
    }
}

/// Acts as `implementation` and `run` of a case say, and keeps the run.
struct AsTold<'a> {
    case: &'a JsonValue,
    runs: RefCell<Vec<Run>>,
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
                Class::NotSupported => "notSupported",
            };
            (text("refused"), class, &refusal.message)
        }
        End::ContextRequired => (
            text("contextRequired"),
            "program",
            &format!("no program file is known for {}", "t"),
        ),
        End::Failed(code, message) => (text("fails"), *code, message),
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
    let starts = text("messageStarts").is_none_or(|start| message.starts_with(&*start));
    let same = text("message").is_none_or(|expected| *message == expected);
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
        let expected = expected.members().map(|members| {
            let member = |m: openbindings::JsonMember<'_>| (text(m.name), text(m.value));
            members.map(member).collect::<Vec<_>>()
        });
        same("environment", expected == run.environment)?;
    }
    Ok(())
}

fn applies(case: &JsonValue) -> bool {
    !id(case).starts_with(REFUSED_BY_USAGE)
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
    for case in cases().iter().filter(|case| applies(case)) {
        checked += 1;
        let delivery = AsTold {
            case,
            runs: RefCell::default(),
        };
        let end = call(case, context(case, DIR).as_ref(), &delivery).await;
        let runs = delivery.runs.into_inner();
        let run = match (&runs[..], case.at("/expect/words")) {
            ([], None) => Ok(()),
            ([run], _) => check_run(case, run, DIR),
            _ => Err(format!("{} runs", runs.len())),
        };
        if let Err(why) = check_end(case, &end).and(run) {
            wrong.push(format!("{}: {why}", id(case)));
        }
    }
    assert!(
        wrong.is_empty(),
        "{} wrong:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
    assert_eq!(checked, 309);
}

/// Every case that says how a run ends, with a program that ends that way.
#[cfg(unix)]
#[tokio::test(flavor = "current_thread")]
async fn a_real_program_gives_the_same_ends() {
    let mut wrong = Vec::new();
    let mut started = 0;
    for case in cases().iter().filter(|case| applies(case)) {
        let told = |at: &str| case.at(at).is_some();
        // Nobody can stage these with a program on this system.
        let staged = !["/run/windowsStatus", "/run/unknown", "/implementation"]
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
    assert!(started > 60, "{started}");
}

#[cfg(unix)]
async fn with_a_program(case: &JsonValue) -> Result<(), String> {
    let folder = tempfile::tempdir().unwrap();
    let folder = folder.path().canonicalize().unwrap();
    let here = |name: &str| folder.join(name);
    let dir = folder.to_str().unwrap();
    let told = |at: &str| case.at(at);

    let end = match told("/run/signal") {
        Some(signal) => format!("signal {}", signal.text()),
        None => told("/run/status").map_or("0".into(), |status| status.text().into_owned()),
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
    let end = call(case, context(case, dir).as_ref(), &delivery).await;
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
    same("words", saw("words") == run.words.join("\0"))?;
    if !delivery.much_input {
        let input = String::from_utf8(run.input.clone().unwrap_or_default()).unwrap();
        same("input", saw("input") == input)?;
    }
    let own = std::env::current_dir().unwrap();
    let seen = run.folder.as_ref().unwrap_or(&own);
    same("folder", saw("folder") == seen.to_str().unwrap())?;
    if let Some(environment) = &run.environment {
        let given: BTreeSet<_> = environment
            .iter()
            .map(|(n, v)| format!("{n}={v}"))
            // The count of the programs around it, which ob adds.
            .chain([format!("{}=1", ob_tool::DEPTH)])
            .collect();
        let seen: BTreeSet<_> = saw("variables").split('\0').map(str::to_owned).collect();
        same("variables", given == seen)?;
    }
    check_run(case, &run, dir)
}

/// Runs the stand-in under the tool's name, or under the one in context.
#[cfg(unix)]
struct Real<'a> {
    folder: &'a Path,
    missing: bool,
    much_input: bool,
    runs: RefCell<Vec<Run>>,
}
#[cfg(unix)]
impl Deliver for Real<'_> {
    async fn deliver(&self, mut run: Run, limits: &Limits) -> Result<Outcome, NotStarted> {
        self.runs.borrow_mut().push(run.clone());
        let file = self.folder.join(&run.tool.name);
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
            allow: async |_: &ob_tool::Start<'_>| Ok(()),
        };
        delivery.deliver(run, limits).await
    }
}
