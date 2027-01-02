//! Callers that have nothing but a description, and the program that it describes. They read it
//! with the kind's own rules, and what they ask for is compared with what the program calls.
#[path = "program/host.rs"]
mod host;

use ob_expose::{Input, reused};
use ob_tool::{Code, Entered, Limits, Memory, Process, Start, Status, Stream};
use openbindings::{ConformantDocument, JsonLimits, JsonValue};
use std::{
    collections::BTreeMap,
    fs,
    future::{Ready, ready},
    ops::ControlFlow,
    path::PathBuf,
};

/// A program in a folder of its own.
struct Program {
    folder: tempfile::TempDir,
    file: PathBuf,
}
impl Program {
    fn new(rest: &str, mounts: &str) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let name = format!("tool{}", std::env::consts::EXE_SUFFIX);
        let file = folder.path().join(name);
        fs::copy(env!("CARGO_BIN_EXE_ob-expose-host"), &file).unwrap();
        let program = Self { folder, file };
        program.becomes(rest, mounts);
        program
    }
    fn becomes(&self, rest: &str, mounts: &str) {
        let text = format!(r#"{{"openbindings":"0.2.0",{rest}}}"#);
        fs::write(self.at("document"), text).unwrap();
        fs::write(self.at("mounts"), mounts).unwrap();
    }
    fn at(&self, name: &str) -> PathBuf {
        self.folder.path().join(name)
    }
    fn described(&self) -> ob_expose::Description {
        host::described(self.folder.path(), "tool").unwrap_or_else(|why| panic!("{why}"))
    }
    /// The calls since the last look.
    fn calls(&self) -> Vec<String> {
        let calls = fs::read_to_string(self.at("calls")).unwrap_or_default();
        _ = fs::remove_file(self.at("calls"));
        calls.lines().map(str::to_owned).collect()
    }
}

#[derive(Clone, Copy, Debug)]
enum Way {
    Process,
    Memory,
}
const WAYS: [Way; 2] = [Way::Process, Way::Memory];

#[derive(Debug, PartialEq)]
enum End {
    /// Nothing was started.
    Refused(ob_usage::Class),
    /// With the kind's outcome, or a success.
    Ended(Option<String>),
    /// The caller stopped it.
    Stopped,
}
const DONE: End = End::Ended(None);
fn failed() -> End {
    End::Ended(Some(ob_usage::STATUS.into()))
}

type Allow = fn(&Start<'_>) -> Ready<Result<(), String>>;

/// Calls an operation through its binding in a description, and gives the outputs and the end.
/// `most` is how many outputs the caller takes.
async fn call(
    program: &Program,
    told: &ConformantDocument,
    (key, input): (&str, Option<&str>),
    way: Way,
    most: usize,
) -> (Vec<String>, End) {
    let operation = told.operation(key).expect("a described operation");
    let [binding] = &operation.bindings()[..] else {
        panic!("{key} has another number of bindings than one");
    };
    let source = binding.source();
    assert_eq!(source.kind(), ob_usage::KIND);
    let source = source.data();
    let file = ob_usage::document(source.as_ref().map(JsonValue::view)).unwrap();
    let cli = ob_usage::read(file.as_bytes()).unwrap();
    let data = binding.data();
    let binding = ob_usage::Binding::new(&cli, data.as_ref().map(JsonValue::view)).unwrap();
    let file = JsonValue::string(program.file.to_str().unwrap()).unwrap();
    let context = JsonValue::parse(format!(r#"{{"program":{}}}"#, file.text())).unwrap();
    let input = input.map(|input| JsonValue::parse(input).unwrap());
    let run = match binding.run(input.as_ref(), Some(context.view())) {
        Ok(run) => run,
        Err(refusal) => return (vec![], End::Refused(refusal.class)),
    };

    let mut lines = binding.lines(JsonLimits::default()).expect("JSON Lines");
    let (mut outputs, mut stopped) = (vec![], false);
    let take = async |mut piece: &[u8]| {
        while !piece.is_empty() {
            let output = lines.next(&mut piece).expect("a line of JSON");
            outputs.extend(output.map(|output| output.text().into_owned()));
            if outputs.len() == most {
                stopped = true;
                return ControlFlow::Break(());
            }
        }
        ControlFlow::Continue(())
    };
    let allow: Allow = |_| ready(Ok(()));
    let process = Process {
        path: std::ffi::OsString::new(),
        allow,
        outlived: || panic!("some of the program outlived its stop"),
    };
    let limits = Limits::default();
    let outcome = match way {
        Way::Process => process.stream(run, &limits, take).await,
        Way::Memory => {
            let folder = program.folder.path().to_owned();
            let memory = Memory {
                program: process,
                local: move |_: &Start<'_>| Some(entered(folder.clone())),
            };
            memory.stream(run, &limits, take).await
        }
    };
    let outcome = outcome.unwrap_or_else(|_| panic!("the program did not start"));
    if stopped {
        return (outputs, End::Stopped);
    }
    let how = lines.end(&outcome).map(|last| assert!(last.is_none()));
    let how = how.err().map(|failure| failure.code.to_string());
    assert_eq!(how.is_none(), matches!(outcome.status, Status::Exit(0)));
    (outputs, End::Ended(how))
}
fn entered(folder: PathBuf) -> Code {
    let enter = move |mut given: Entered| {
        let mut input = std::io::Cursor::new(given.input.unwrap_or_default());
        let (out, messages) = (&mut given.output, &mut given.messages);
        host::run(&folder, &given.words, &mut input, out, messages).into()
    };
    Code {
        enter: Box::new(enter),
        only_reads: false,
    }
}

/// Names and values that a shell, a command line of Windows, KDL or JSON could change.
const KEYS: [&str; 14] = [
    "listOrders",
    "list-orders",
    "help",
    "a.b/c~d",
    r#"say"hi""#,
    r"C:\new\",
    r#"\\"x\\"#,
    "%PATH%",
    "$HOME;&|<>^",
    "it's*?[a]",
    "größe",
    "{}#//",
    "two  words ",
    "no\u{a0}break",
];
const INPUTS: [&str; 18] = [
    "null",
    "{}",
    "[]",
    "[[]]",
    "[1]",
    "[null]",
    "false",
    "0",
    "1.50",
    "-0.0",
    "1e400",
    "12345678901234567890.10",
    r#""""#,
    r#""two\nlines, \"quoted\" \\ and \u2028""#,
    r#"{"flags":{"input":"x"},"stdin":[1]}"#,
    r#"{"a":[],"b":[[1]],"c":null,"d":1.0}"#,
    r#""{}""#,
    r#""--help""#,
];

#[tokio::test(flavor = "current_thread")]
async fn a_described_call_is_the_call_that_was_asked_for() {
    let named = |key: &&str| format!("{}:{{}}", JsonValue::string(key).unwrap().text());
    let keys: Vec<_> = KEYS.iter().map(named).collect();
    let all = format!(r#""operations":{{{}}}"#, keys.join(","));
    for mount in ["", "shop v1"] {
        let program = Program::new(&all, &format!("{mount}\n"));
        let told = program.described();
        assert_eq!(told.left_out, [""; 0]);
        for key in KEYS {
            let given = (key, Some("[1.5]"));
            let ended = call(&program, &told.document, given, Way::Process, 9).await;
            assert_eq!(ended, (vec!["[1.5]".into()], DONE), "{mount} {key}");
            assert_eq!(program.calls(), [format!("{key}\t[1.5]")]);
        }
        for (input, way) in INPUTS
            .iter()
            .flat_map(|input| WAYS.map(|way| (*input, way)))
        {
            let ended = call(&program, &told.document, ("help", Some(input)), way, 9).await;
            // The binding's expression may write a number in other digits, never another number.
            let calls = program.calls();
            let [("help", got)] = calls
                .iter()
                .filter_map(|c| c.split_once('\t'))
                .collect::<Vec<_>>()[..]
            else {
                panic!("{calls:?}");
            };
            let value = |text: &str| JsonValue::parse(text).unwrap();
            assert_eq!(
                value(got).semantic_eq(&value(input)),
                Some(true),
                "{got} {input}"
            );
            assert_eq!(ended, (vec![got.to_owned()], DONE), "{way:?}");
        }
    }
}

/// Kilnbook A11. 450,000 UTF-8 bytes in a note, 600,000 bytes once
/// quoted for JSON. Both ways must deliver it once and without loss.
#[tokio::test(flavor = "current_thread")]
async fn a_large_whole_value_reaches_the_described_command() {
    let note = JsonValue::string(&"é\"".repeat(150_000)).unwrap();
    let input = format!(r#"{{"member":9007199254740993,"note":{}}}"#, note.text());
    let program = Program::new(
        r#""operations":{"add":{"input":{"type":"object","required":["note"],"properties":{"note":{"type":"string"}}}}}"#,
        "op\n",
    );
    let told = program.described();
    for way in WAYS {
        let (outputs, end) = call(&program, &told.document, ("add", Some(&input)), way, 9).await;
        assert_eq!(end, DONE, "{way:?}");
        assert_eq!(outputs.len(), 1);
        assert!(outputs[0] == input, "{way:?} changed the value");
        let calls = program.calls();
        assert_eq!(calls.len(), 1);
        assert!(
            calls[0].strip_prefix("add\t") == Some(&*input),
            "{way:?} changed the call"
        );
    }
}

/// No input is not `{}` and not `null`. Where the command could not tell, nothing starts.
#[tokio::test(flavor = "current_thread")]
async fn no_input_is_never_made_into_one() {
    let program = Program::new(
        r##""operations":{"none":{},"any":{"input":true},"empty":{"input":{"type":["object","null"]}},
            "optional":{"input":{"type":"object","properties":{"n":{"type":"number"}}}},
            "shared":{"input":{"$ref":"#/schemas/Wanted"}},
            "wanted":{"input":{"type":"object","required":["n"],"properties":{"n":{}}}}},
           "schemas":{"Wanted":{"type":"object","required":["n"]}}"##,
        "\n",
    );
    let told = program.described().document;
    for way in WAYS {
        for key in ["none", "any"] {
            let ended = call(&program, &told, (key, None), way, 9).await;
            assert_eq!(ended, (vec![], DONE), "{key}");
            assert_eq!(program.calls(), [format!("{key}\tno input")]);
        }
        for key in ["empty", "optional", "shared", "wanted"] {
            let ended = call(&program, &told, (key, None), way, 9).await;
            let refused = End::Refused(ob_usage::Class::CannotBeSent);
            assert_eq!(ended, (vec![], refused), "{key}");
            assert_eq!(program.calls(), [""; 0]);
            for input in ["{}", "null"] {
                call(&program, &told, (key, Some(input)), way, 9).await;
                assert_eq!(program.calls(), [format!("{key}\t{input}")]);
            }
        }
    }
}

/// A host whose operations tell no input from `{}` says so once, for its words and its callers.
#[test]
fn no_words_can_mean_no_input() {
    let program = Program::new(
        r#""operations":{"optional":{"input":{"type":"object","properties":{"n":{}}}},
            "wanted":{"input":{"type":"object","required":["n"],"properties":{"n":{}}}}}"#,
        "",
    );
    let commands = host::exposure(&host::document(program.folder.path())).bare_is_no_input();
    let read =
        |words: &[&str]| commands.read(&words.iter().map(|w| w.to_string()).collect::<Vec<_>>());
    let none = |words: &[&str]| matches!(read(words), Ok(ob_expose::Read::Call(_, Input::None)));
    assert!(none(&["optional"]));
    assert!(!none(&["optional", "--n", "1"]));
    assert!(!none(&["optional", "--input", "{}"]));
    assert!(read(&["wanted"]).is_err());
    let one = commands.command("optional").unwrap().read(&[]);
    assert!(matches!(one, Ok(ob_expose::Read::Call(_, Input::None))));

    let mount = ob_expose::Mount {
        words: &[],
        operation: None,
    };
    let told = commands.describe("tool", &[mount]).unwrap().document;
    let source = told.source("program").unwrap().data();
    let file = ob_usage::document(source.as_ref().map(JsonValue::view)).unwrap();
    let cli = ob_usage::read(file.as_bytes()).unwrap();
    let sent = |key: &str, input: Option<&str>| {
        let data = told.operation(key).unwrap().bindings()[0].data();
        let binding = ob_usage::Binding::new(&cli, data.as_ref().map(JsonValue::view)).unwrap();
        let input = input.map(|input| JsonValue::parse(input).unwrap());
        let run = binding.run(input.as_ref(), None).ok()?;
        Some((
            run.words,
            run.input.map(|bytes| String::from_utf8(bytes).unwrap()),
        ))
    };
    let words = |words: &[&str]| words.iter().map(|w| w.to_string()).collect::<Vec<_>>();
    let bare = words(&["--exact", "optional"]);
    assert_eq!(sent("optional", None), Some((bare, None)));
    let whole = words(&["--exact", "optional", "--input", "-"]);
    assert_eq!(
        sent("optional", Some("{}")),
        Some((whole, Some("{}".into())))
    );
    assert_eq!(sent("wanted", None), None);
}

#[tokio::test(flavor = "current_thread")]
async fn outputs_stand_whatever_comes_after_them() {
    let program = Program::new(r#""operations":{"op":{}}"#, "=op\n");
    let told = program.described().document;
    for way in WAYS {
        let given =
            |input: &'static str, most| call(&program, &told, ("op", Some(input)), way, most);
        let two = || vec!["[1]".to_owned(), r#"{"a":1.0}"#.to_owned()];
        let input = r#"{"say":[" [ 1 ]","{\"a\" :\n 1.0}"]}"#;
        assert_eq!(given(input, 9).await, (two(), DONE));
        assert_eq!(given(r#"{"say":[]}"#, 9).await, (vec![], DONE));
        let input = r#"{"say":["[1]","{\"a\":1.0}"],"then":"fail"}"#;
        assert_eq!(given(input, 9).await, (two(), failed()));
        let input = r#"{"say":[],"then":"fail"}"#;
        assert_eq!(given(input, 9).await, (vec![], failed()));
        // The program would go on for ever.
        let input = r#"{"say":["[1]","{\"a\":1.0}"],"then":"go on"}"#;
        assert_eq!(given(input, 2).await, (two(), End::Stopped));
    }
}

#[tokio::test(flavor = "current_thread")]
async fn an_old_call_reaches_its_operation_or_is_told_to_the_host() {
    let one = r#""operations":{"list-orders":{}}"#;
    let both = r#""operations":{"list-orders":{},"listOrders":{}}"#;
    let other = r#""operations":{"listOrders":{}}"#;
    let program = Program::new(one, "shop\n");
    let old = program.described();
    let ask = async || {
        let given = ("list-orders", Some("1"));
        let (_, end) = call(&program, &old.document, given, Way::Process, 9).await;
        (end, program.calls())
    };
    // Where a command of the old description leads now, by the program's own rules.
    let now = |words: &[String]| {
        let mounts = host::mounts(program.folder.path());
        let (above, one) = mounts.iter().find(|(above, _)| words.starts_with(above))?;
        let commands = host::exposure(&host::document(program.folder.path()));
        let command = match one {
            Some(key) => commands.command(key),
            None => commands.exact(words.get(above.len())?),
        };
        Some(command?.entry.key)
    };
    let changed = || reused(&old.commands, now);
    let same = || (DONE, vec!["list-orders\t1".to_owned()]);
    assert_eq!((ask().await, changed().len()), (same(), 0));
    program.becomes(both, "shop\n");
    assert_eq!((ask().await, changed().len()), (same(), 0));
    // The place has moved: nothing is called.
    program.becomes(both, "store\n");
    assert_eq!((ask().await, changed().len()), ((failed(), vec![]), 0));
    // The operation is gone, and its name is now a spelling of another.
    program.becomes(other, "shop\n");
    assert_eq!((ask().await, changed().len()), ((failed(), vec![]), 0));
    // The words are a place of its own now, which the exact call does not name.
    program.becomes(both, "shop list-orders=listOrders\n");
    let command = ["shop", "list-orders"].map(str::to_owned);
    assert_eq!(ask().await, (failed(), vec![]));
    assert_eq!(changed(), [&command[..]]);
    // An alias says that it is the same operation.
    let alias = r#""operations":{"listOrders":{"aliases":["list-orders"]}}"#;
    program.becomes(alias, "shop\n");
    let (end, calls) = ask().await;
    assert_eq!((end, calls), (DONE, vec!["listOrders\t1".to_owned()]));
    // A place of its own holds no key, so there the host is told and the call is not refused.
    program.becomes(both, "shop=list-orders\n");
    let single = program.described();
    program.becomes(both, "shop=listOrders\n");
    assert_eq!(reused(&single.commands, now), [&command[..1]]);
    let given = ("list-orders", Some("1"));
    call(&program, &single.document, given, Way::Process, 9).await;
    assert_eq!(program.calls(), ["listOrders\t1"]);

    // An operation that came later has the spelled name of the one that was described.
    program.becomes(other, "shop\n");
    let old = program.described();
    program.becomes(both, "shop\n");
    let given = ("listOrders", Some("1"));
    let (_, end) = call(&program, &old.document, given, Way::Process, 9).await;
    assert_eq!(
        (end, program.calls()),
        (DONE, vec!["listOrders\t1".to_owned()])
    );
}

#[test]
fn another_interface_at_an_old_place_is_told() {
    let command = |words: &str| words.split(' ').map(str::to_owned).collect::<Vec<_>>();
    let before = ["a run", "b run", "c run"].map(|words| (command(words), ("first", "run")));
    let before = BTreeMap::from(before);
    let now = |words: &[String]| match &*words[0] {
        "a" => Some(("first", "run")),
        "b" => Some(("second", "run")),
        _ => None,
    };
    assert_eq!(reused(&before, now), [&command("b run")[..]]);
}

const FULL: &str = r##"
    "name":"Shop","description":"What it sells","x-mine":"hidden",
    "operations":{
        "add":{"description":"Adds","tags":["t"],"aliases":["plus"],"x-route":"hidden",
            "input":{"$ref":"#/schemas/Item"},"output":{"type":"number","multipleOf":0.10},
            "examples":{"one":{"input":{"n":1.50}}}},
        "with\ttab":{},"-x":{},"offer":{},
        "far":{"input":{"$ref":"#/operations/add/output"}},
        "away":{"output":{"$ref":"#/schemas/Away"}},
        "lent":{"$ref":"#/x-lent"}},
    "x-lent":{"description":"hidden"},
    "schemas":{"Item":{"x-note":"told","type":"object","properties":{"n":{"$ref":"#/schemas/a~1b"},"up":{"$ref":"#/schemas/Item"}}},
        "a/b":{"minimum":1.50},"Away":{"$ref":"https://me:hidden@schemas.example/s"},"Unused":{"title":"hidden"}},
    "sources":{"s":{"kind":"x@1","data":{"location":"https://hidden.example"}}},
    "bindings":{"b":{"operation":"add","source":"s","data":{"hidden":1}}},
    "dependencies":{"d":{"operation":"add"}}"##;

#[test]
fn a_description_tells_the_interface_and_nothing_of_its_supplier() {
    let program = Program::new(FULL, "a b\n");
    let told = program.described();
    let text = String::from_utf8(told.document.as_bytes().into_owned()).unwrap();
    assert!(!text.contains("hidden"), "{text}");
    let value = |at: &str| told.document.value().at(at).map(|v| v.text().into_owned());
    for (at, exact) in [
        ("/name", r#""Shop""#),
        ("/operations/add/output/multipleOf", "0.10"),
        ("/operations/add/examples/one/input/n", "1.50"),
        ("/operations/add/aliases", r#"["plus"]"#),
        // What stands in a schema can change its meaning, so all of it is told.
        ("/schemas/Item/x-note", r#""told""#),
        ("/schemas/a~1b", r#"{"minimum":1.50}"#),
    ] {
        assert_eq!(value(at).as_deref(), Some(exact), "{at}");
    }
    assert_eq!(value("/schemas/Unused"), None);
    let command = ["a", "b", "add"].map(str::to_owned).to_vec();
    assert_eq!(told.commands, BTreeMap::from([(command, "add".into())]));
    assert_eq!(
        told.left_out,
        [
            "-x: a binding could not name this command",
            "away: the reference at /schemas/Away/$ref leads to what a copy would lack",
            "far: the reference at /operations/far/input/$ref leads to what a copy would lack",
            "lent: it is in the document by reference only",
            "offer: cannot be called: it is switched off",
            "with\ttab: a binding could not name this command",
            "the member x-route, in 1 of the operations",
        ]
    );
}

/// A place of its own gives an operation words that a binding can name.
#[tokio::test(flavor = "current_thread")]
async fn an_operation_with_a_place_of_its_own_needs_no_name() {
    let program = Program::new(FULL, "tasks tabbed=with\ttab\ntasks add=add\nabc=-x\n");
    let told = program.described();
    assert_eq!(told.commands.len(), 3);
    for key in ["with\ttab", "add", "-x"] {
        let given = (key, Some("{}"));
        let ended = call(&program, &told.document, given, Way::Process, 9).await;
        assert_eq!(ended, (vec!["{}".into()], DONE));
        assert_eq!(program.calls(), [format!("{key}\t{{}}")]);
    }
}

/// A place whose operation went is named, and the others are described. An alias still leads to
/// its operation.
#[test]
fn a_place_without_its_operation_leaves_the_others() {
    let own = r#""operations":{"op":{"aliases":["was"]},"two":{}}"#;
    let told = Program::new(own, "=gone\n").described();
    assert_eq!(told.left_out, [r#"tool: there is no operation "gone""#]);
    assert!(told.commands.is_empty());
    let told = Program::new(own, "all\none now=gone\nold=was\n").described();
    let gone = r#"tool one now: there is no operation "gone""#;
    assert_eq!(told.left_out, [gone]);
    let commands = told
        .commands
        .iter()
        .map(|(words, key)| (words.join(" "), &**key));
    let all = [("all op", "op"), ("all two", "two"), ("old", "op")];
    assert_eq!(
        commands.collect::<Vec<_>>(),
        all.map(|(at, key)| (at.to_owned(), key))
    );
}

/// A name with a space is another command than two names, and has another binding.
#[tokio::test(flavor = "current_thread")]
async fn a_name_with_a_space_is_one_name() {
    let program = Program::new(r#""operations":{"a b":{},"two":{}}"#, "\na b=two\n");
    let told = program.described();
    for (key, name) in [("a b", r#"tool "a b""#), ("two", "tool a b")] {
        let place = format!("/bindings/{name}/operation");
        let named = told
            .document
            .value()
            .at(&place)
            .map(|v| v.text().into_owned());
        assert_eq!(named, Some(format!("{key:?}")));
    }
    let given = ("a b", Some("1"));
    let ended = call(&program, &told.document, given, Way::Process, 9).await;
    assert_eq!(
        (ended, program.calls()),
        ((vec!["1".into()], DONE), vec!["a b\t1".into()])
    );
}

#[test]
fn places_that_cannot_all_be_described_are_refused() {
    let place = Program::new(r#""operations":{"op":{},"o2":{}}"#, "");
    let refused = |program: &str, mounts: &str| {
        fs::write(place.at("mounts"), mounts).unwrap();
        host::described(place.folder.path(), program).unwrap_err()
    };
    for program in ["", "bin/tool", r"bin\tool"] {
        assert!(refused(program, "a\n").contains("not the name of a program"));
    }
    assert!(refused("tool", "a -b\n").contains("cannot name the word"));
    assert!(refused("tool", "a=op\na=o2\n").contains("have the command"));
    assert!(refused("tool", "a\na\n").contains("have the command"));
    assert!(refused("tool", "a\na b\n").contains("is below the group"));
    assert!(refused("tool", "a=op\na b\n").contains("is below the command"));
    assert!(refused("tool", "=op\na=o2\n").contains("is below the command"));
}

/// The expression that places an input has limits. What is past them is refused, and not cut.
/// The first input is within what the text of the crate says, the second far past it.
#[tokio::test(flavor = "current_thread")]
async fn an_input_that_is_too_large_starts_nothing() {
    let program = Program::new(r#""operations":{"op":{}}"#, "=op\n");
    let told = program.described().document;
    for (length, arrives) in [(4_000, true), (100_000, false)] {
        let input = format!("[{}{{}}]", "{},".repeat(length - 1));
        let (outputs, end) = call(&program, &told, ("op", Some(&input)), Way::Process, 9).await;
        let what = format!("a list of {length} times {{}}, which ended as {end:?}");
        let (wanted, times) = match arrives {
            true => (DONE, 1),
            false => (End::Refused(ob_usage::Class::NotSupported), 0),
        };
        assert_eq!(end, wanted, "{what}");
        let same = outputs.iter().all(|output| *output == input);
        let came = (outputs.len(), program.calls().len(), same);
        assert_eq!(came, (times, times, true), "{what}");
    }
}

#[test]
fn an_input_is_read_whole_or_not_at_all() {
    let words = |words: &[&str]| Input::Structured(words.iter().map(|&w| w.to_owned()).collect());
    let mut limits = JsonLimits::default();
    limits.max_bytes = 8;
    let read = |input: Input, mut stdin: &[u8]| {
        let value = input.value(&mut stdin, limits);
        value.map(|value| value.map(|value| value.text().into_owned()))
    };
    assert_eq!(read(Input::None, b"1"), Ok(None));
    assert_eq!(read(words(&["-"]), b" 1.50\n"), Ok(Some("1.50".into())));
    assert_eq!(read(words(&["null"]), b"1"), Ok(Some("null".into())));
    for (given, stdin) in [
        (&["-"][..], &b""[..]),
        (&["-"], b"1 2"),
        (&["-"], b"1       2"),
        (&["-"], b"\"\xff\""),
        (&["{"], b""),
        (&["1", "2"], b""),
    ] {
        assert!(read(words(given), stdin).is_err(), "{given:?} {stdin:?}");
    }
}

/// Reading words needs no description, and a description needs no command that was ever run.
#[test]
fn each_half_works_alone() {
    let program = Program::new(FULL, "a\n");
    let commands = host::exposure(&host::document(program.folder.path()));
    let words = ["plus", "--n", "1.50"].map(str::to_owned);
    let Ok(ob_expose::Read::Call(key, Input::Value(value))) = commands.read(&words) else {
        panic!("not read");
    };
    assert_eq!((&*key, &*value.text()), ("add", r#"{"n":1.50}"#));
    let place = ["never".to_owned(), "built".to_owned()];
    let mount = ob_expose::Mount {
        words: &place,
        operation: Some("add"),
    };
    let told = commands.describe("other", &[mount]).unwrap();
    assert_eq!(told.commands[&place[..]], "add");
}
