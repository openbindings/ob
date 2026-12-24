//! The cases that come with the kind's rules, unchanged, as far as reading the file and finding
//! the command decide them. Every case is checked: the reader gives the refusal that the case
//! expects, or gives none.
use ob_usage_reader::{Class, Cli, Command, Refusal, read};
use serde_json::Value;
use std::path::Path;

/// Cases with a refusal of the file or the binding that whoever builds the words decides, with
/// the facts that the reader gives.
const DECIDED_LATER: [&str; 33] = [
    // The source's data, before there is a file.
    "file-absent",
    "file-location",
    "file-not-text",
    "file-other-member",
    // The binding's data.
    "jsonl-in",
    "jsonl-out",
    "member-expression-wrong",
    "member-failure-fraction",
    "member-failure-zero",
    "member-format-wrong",
    "member-input-slot-wrong",
    "member-input-wrong",
    "member-output-wrong",
    "member-stdinFraming-wrong",
    "member-stdoutFraming-wrong",
    "member-unknown",
    "output-map",
    // The reader gives an output in JSON Lines like any other.
    "output-jsonl",
    "output-jsonl-usual",
    "stdin-star",
    // The names in a map.
    "map-unknown-argument",
    "map-unknown-flag",
    "map-unknown-member",
    // The choice of an output, which can set a flag.
    "format-hidden",
    "format-no-way",
    "format-none-usual",
    "format-only-selected",
    "format-select-above",
    "format-unknown",
    "format-variable-stuck",
    "format-without-outputs",
    "framing-with-outputs",
    // Which arguments the call leaves out.
    "missing-positional",
];

/// Usage's own reader refuses a file with two default outputs, and so this one does too. The
/// rules allow it (2.5).
const REFUSED_BY_USAGE: &str = "format-two-defaults";

fn cases() -> Vec<Value> {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/cases");
    let mut cases = Vec::new();
    for file in std::fs::read_dir(folder).unwrap() {
        let path = file.unwrap().path();
        if path.extension().is_some_and(|e| e == "json") {
            // Two inputs are half a surrogate pair, which `Value` cannot hold. No input value
            // reaches the reader.
            let text = std::fs::read_to_string(path).unwrap();
            let text = text.replace(r#""\ud800""#, r#""\ufffd""#);
            cases.extend(serde_json::from_str::<Vec<Value>>(&text).unwrap());
        }
    }
    cases
}

/// The file of a case, or nothing where the source data is refused before it is read.
fn document(case: &Value) -> Option<Vec<u8>> {
    if let Some(name) = case["file"].as_str() {
        let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/cases/files");
        return Some(std::fs::read(folder.join(name)).unwrap());
    }
    let source = case["source"].as_object()?;
    let known = source
        .keys()
        .all(|k| k == "document" || k.starts_with("x-"));
    let document = source.get("document").and_then(Value::as_str);
    document
        .filter(|_| known)
        .map(|text| text.as_bytes().to_vec())
}

/// What the reader says about a case: a refusal of the file or the command, or of a flag, an
/// argument or an output that the call uses.
fn refusal(case: &Value) -> Option<Refusal> {
    let binding = &case["binding"];
    let cli = match read(&document(case)?) {
        Ok(cli) => cli,
        Err(refusal) => return Some(refusal),
    };
    let command = match cli.command(binding["command"].as_str()) {
        Ok(command) => command,
        Err(refusal) => return Some(refusal),
    };
    used(&cli, command, case)
}

fn used(cli: &Cli, command: &Command, case: &Value) -> Option<Refusal> {
    let binding = &case["binding"];
    let output = command
        .outputs
        .iter()
        .find(|o| match binding["format"].as_str() {
            Some(name) => o.name == name,
            None => o.default,
        });
    let output = output.and_then(|o| o.refusal.clone());
    if output.is_some() || binding.get("input").is_some() {
        return output;
    }
    let given = |group: &str| {
        case["input"][group]
            .as_object()
            .cloned()
            .unwrap_or_default()
    };
    let (flags, args) = (given("flags"), given("args"));
    let above = |c: &&Command| command.path.starts_with(&c.path);
    let mut scope = cli.commands.iter().filter(above).flat_map(|c| &c.flags);
    let flag = scope.find(|f| flags.contains_key(&f.name) && f.refusal.is_some());
    let mut args = command.args.iter().filter(|a| args.contains_key(&a.name));
    let arg = args.find_map(|a| a.refusal.clone());
    flag.and_then(|f| f.refusal.clone()).or(arg)
}

#[test]
fn every_case_has_the_refusal_it_expects_from_the_reader_or_none() {
    let cases = cases();
    let mut later = Vec::new();
    for case in &cases {
        let id = case["id"].as_str().unwrap();
        let expect = &case["expect"];
        let class = match id.starts_with(REFUSED_BY_USAGE) {
            true => Some("notSupported"),
            false => expect["refused"].as_str(),
        };
        let Some(given) = refusal(case) else {
            if matches!(class, Some("notValid" | "unusable" | "excluded")) {
                later.push(id);
            }
            continue;
        };
        let name = match given.class {
            Class::NotValid => "notValid",
            Class::Unusable => "unusable",
            Class::Excluded => "excluded",
            Class::NotSupported => "notSupported",
        };
        assert_eq!(Some(name), class, "{id}: {given}");
        if class == Some("notSupported") {
            continue;
        }
        match expect["message"].as_str() {
            Some(message) => assert_eq!(given.message, message, "{id}"),
            None => {
                let start = expect["messageStarts"].as_str().unwrap();
                assert!(given.message.starts_with(start), "{id}: {given}");
            }
        }
    }
    assert_eq!(cases.len(), 315);
    let mut expected = DECIDED_LATER.to_vec();
    expected.sort_unstable();
    later.sort_unstable();
    assert_eq!(later, expected);
}
