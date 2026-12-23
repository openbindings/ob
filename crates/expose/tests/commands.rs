//! Hand-made documents that are hard to turn into commands. No operation here means anything to
//! the crate, and nothing is called.
use ob_expose::{Exposure, Input, Read, Refusal, Takes};
use openbindings::{JsonKind, PreparationLimits, validate_document};

fn expose(rest: &str) -> Exposure {
    let text = format!(r#"{{"openbindings":"0.2.0",{rest}}}"#);
    let document = validate_document(text.as_bytes())
        .unwrap()
        .conformant()
        .unwrap_or_else(|| panic!("not conformant: {text}"));
    Exposure::new(&document, PreparationLimits::default(), |_| Ok(()))
}
const BOUND: &str =
    r#""sources":{"s":{"kind":"x@1"}},"bindings":{"b":{"operation":"op","source":"s"}}"#;
/// One operation, `op`, with this input schema and shared schemas.
fn op(input: &str, schemas: &str) -> Exposure {
    expose(&format!(
        r#""operations":{{"op":{{"input":{input}}}}},"schemas":{{{schemas}}},{BOUND}"#
    ))
}
fn owned(words: &[&str]) -> Vec<String> {
    words.iter().map(|word| (*word).to_owned()).collect()
}
/// What the words ask for, as text.
fn read(all: &Exposure, words: &[&str]) -> Result<String, Refusal> {
    Ok(match all.read(&owned(words))? {
        Read::Help(key) => format!("help {key}"),
        Read::Call(key, Input::None) => format!("call {key}"),
        Read::Call(key, Input::Value(value)) => format!("call {key} {}", value.text()),
        Read::Call(key, Input::Structured(words)) => format!("call {key} given {words:?}"),
    })
}
/// The input as JSON text.
fn value(all: &Exposure, words: &[&str]) -> String {
    let read = read(all, &[&["op"], words].concat()).unwrap_or_else(|e| panic!("{words:?}: {e}"));
    read.strip_prefix("call op ").expect("a value").to_owned()
}
fn not(option: &str, takes: Takes, kinds: &[JsonKind]) -> Refusal {
    Refusal::Value(option.into(), takes, kinds.to_vec())
}
fn refused(all: &Exposure, words: &[&str]) -> Refusal {
    read(all, &[&["op"], words].concat()).expect_err("a refusal")
}
fn complete(all: &Exposure, words: &[&str]) -> Vec<String> {
    let found = all.complete(&owned(words));
    found.into_iter().map(|c| c.word).collect()
}

const ISSUE: &str = r##"{"type":"object","required":["owner","payload"],"properties":{
    "owner":{"type":"string"},
    "limit":{"type":"integer"},
    "draft":{"type":"boolean"},
    "status":{"type":"array","items":{"enum":["open","closed"]}},
    "payload":{"$ref":"#/schemas/Issue"}}}"##;
const ISSUES: &str = r##""Issue":{"type":"object","required":["title"],"properties":{
    "title":{"type":"string"},
    "labels":{"type":"array","items":{"type":"object"}},
    "parent":{"$ref":"#/schemas/Issue"}}}"##;

#[test]
fn a_schema_decides_how_words_become_values() {
    let all = op(ISSUE, ISSUES);
    let words = [
        "--owner",
        "123",
        "--limit",
        "-5",
        "--draft",
        "--status",
        "open",
        "--status=closed",
        "--payload.title",
        "a \"b\" = c",
        "--payload.labels",
        r#"{"n":1}"#,
        "--payload.parent.title=--x",
    ];
    assert_eq!(
        value(&all, &words),
        r#"{"owner":"123","limit":-5,"draft":true,"status":["open","closed"],"payload":{"title":"a \"b\" = c","labels":[{"n":1}],"parent":{"title":"--x"}}}"#
    );
    // Digits are never rounded, and text that looks like something else stays text.
    let words = [
        "--owner=true",
        "--limit=1e999999999",
        r#"--payload={"title":9007199254740993}"#,
    ];
    assert_eq!(
        value(&all, &words),
        r#"{"owner":"true","limit":1e999999999,"payload":{"title":9007199254740993}}"#
    );
    assert_eq!(
        value(
            &all,
            &["--draft=false", "--owner=", "--payload.title=@file"]
        ),
        r#"{"draft":false,"owner":"","payload":{"title":"@file"}}"#
    );
}

#[test]
fn nothing_is_guessed_or_dropped() {
    let all = op(ISSUE, ISSUES);
    let with = |more: &[&str]| {
        let given: &[&str] = &["--owner", "o", "--payload.title", "t"];
        refused(&all, &[given, more].concat())
    };
    let overlap = || Refusal::Overlap("payload".into(), "payload.title".into());
    assert_eq!(
        with(&["--limit", "many"]),
        not("limit", Takes::Number, &[JsonKind::Number])
    );
    assert_eq!(with(&["--draft", "false"]), Refusal::Stray(6));
    assert_eq!(
        with(&["--draft=yes"]),
        not("draft", Takes::Boolean, &[JsonKind::Boolean])
    );
    assert_eq!(with(&["--owner", "p"]), Refusal::Again("owner".into()));
    assert_eq!(
        with(&["--draft", "--draft"]),
        Refusal::Again("draft".into())
    );
    assert_eq!(with(&["--payload", "{}"]), overlap());
    assert_eq!(
        with(&["--payload.titel", "x"]),
        Refusal::Option("payload.titel".into())
    );
    assert_eq!(
        with(&["--limit", "--draft"]),
        Refusal::NoValue("limit".into())
    );
    assert_eq!(
        with(&["--input", "{}"]),
        Refusal::InputAlone("owner".into())
    );
    assert_eq!(with(&["extra"]), Refusal::Stray(5));
    assert_eq!(
        refused(&all, &["--payload", "{}", "--payload.title", "t"]),
        overlap()
    );
    assert_eq!(
        refused(&all, &[]),
        Refusal::Missing(vec!["owner".into(), "payload.title".into()])
    );
    assert_eq!(
        refused(
            &all,
            &[
                "--owner=o",
                "--payload.title=t",
                "--payload.parent.labels={}"
            ]
        ),
        Refusal::Missing(vec!["payload.parent.title".into()])
    );
    // Each use gives one item, so a whole list is refused where the items are no lists.
    assert_eq!(
        with(&["--payload.labels", "[{}]"]),
        not("payload.labels", Takes::Json, &[JsonKind::Object])
    );
    // A message names options and never repeats a value.
    assert!(
        !with(&["--limit", "hunter2"])
            .to_string()
            .contains("hunter2")
    );
}

#[test]
fn structured_input_is_handed_over_unread() {
    let all = op(ISSUE, ISSUES);
    assert_eq!(
        read(&all, &["op", "--input", "@values.json", "--input=-"]).unwrap(),
        r#"call op given ["@values.json", "-"]"#
    );
    assert_eq!(
        refused(&all, &["--input"]),
        Refusal::NoValue("input".into())
    );
}

#[test]
fn a_union_is_typed_only_when_every_branch_reads_the_word_alike() {
    let all = op(
        r##"{"type":"object","properties":{
            "area":{"oneOf":[{"$ref":"#/schemas/State"},{"enum":["AM"]}]},
            "size":{"anyOf":[{"enum":["small"]},{"type":"integer"}]},
            "note":{"type":["string","null"]},
            "ids":{"oneOf":[{"type":"string"},{"type":"array","items":{"type":"string"}}]},
            "pair":{"type":"array","prefixItems":[{"type":"string"},{"type":"integer"}]},
            "made":{"anyOf":[{"type":"object","properties":{"gt":{"type":"integer"}}},{"type":"integer"}]},
            "any":{},
            "body":{"oneOf":[
                {"type":"object","required":["kind","a"],"properties":{"kind":{"const":"a"},"a":{"type":"string"}}},
                {"type":"object","required":["kind","b"],"properties":{"kind":{"const":"b"},"b":{"type":"integer"}}}]}}}"##,
        r#""State":{"type":"string","enum":["AL","AK"]}"#,
    );
    let options = all.command("op").unwrap().members(None).options;
    let takes: Vec<_> = options.iter().map(|o| (o.name.as_str(), o.takes)).collect();
    assert_eq!(
        takes,
        [
            ("area", Takes::Text),
            ("size", Takes::Json),
            ("note", Takes::Text),
            ("ids", Takes::Json),
            ("pair", Takes::Json),
            ("made", Takes::Json),
            ("any", Takes::Json),
            ("body", Takes::Json),
        ]
    );
    assert!(options.iter().all(|o| !o.many));
    assert_eq!(options[1].kinds, [JsonKind::Number, JsonKind::String]);
    assert_eq!(options[0].choices, ["AL", "AK", "AM"]);
    assert_eq!(
        value(&all, &["--size", "10", "--note=null"]),
        r#"{"size":10,"note":"null"}"#
    );
    assert_eq!(
        refused(&all, &["--size", "small"]),
        not("size", Takes::Json, &[JsonKind::Number, JsonKind::String])
    );
    assert_eq!(value(&all, &["--made.gt", "3"]), r#"{"made":{"gt":3}}"#);
    // Each branch's members have an option, and only what every branch requires is required.
    assert_eq!(
        value(&all, &["--body.kind=b", "--body.b=1"]),
        r#"{"body":{"kind":"b","b":1}}"#
    );
    assert_eq!(
        refused(&all, &["--body.b=1"]),
        Refusal::Missing(vec!["body.kind".into()])
    );
    assert_eq!(complete(&all, &["op", "--body.kind", ""]), ["a", "b"]);
}

#[test]
fn schemas_that_apply_together_are_read_together() {
    let all = op(
        r##"{"allOf":[{"$ref":"#/schemas/Base"},{"required":["b"],"properties":{"b":{"type":"string"},"a":{"maxLength":3}}}],
            "properties":{"a":{"$ref":"#/schemas/Word","description":"Nearer text"}}}"##,
        r#""Base":{"type":"object","properties":{"a":{"type":"string"}}},"Word":{"type":"string","description":"Farther text"}"#,
    );
    let options = all.command("op").unwrap().members(None).options;
    let seen: Vec<_> = options
        .iter()
        .map(|o| (o.name.as_str(), o.takes, o.required))
        .collect();
    assert_eq!(seen, [("a", Takes::Text, false), ("b", Takes::Text, true)]);
    assert_eq!(options[0].description.as_deref(), Some("Nearer text"));
}

#[test]
fn an_input_that_is_no_object_is_given_whole() {
    for input in [
        r#"{"type":"string"}"#,
        "true",
        "false",
        r#"{"type":"array","items":{}}"#,
    ] {
        let all = op(input, "");
        assert_eq!(read(&all, &["op"]).unwrap(), "call op", "{input}");
        assert_eq!(refused(&all, &["--x=1"]), Refusal::Option("x".into()));
        let given = read(&all, &["op", "--input", "1"]).unwrap();
        assert_eq!(given, r#"call op given ["1"]"#);
    }
    // No schema is stated: no input is not an empty object.
    let all = expose(&format!(r#""operations":{{"op":{{}}}},{BOUND}"#));
    assert_eq!(read(&all, &["op"]).unwrap(), "call op");
    // An object without any member given is still an object.
    assert_eq!(value(&op(r#"{"type":"object"}"#, ""), &[]), "{}");
}

#[test]
fn names_are_the_documents_own() {
    let all = expose(
        r#""operations":{
            "issues.list-for-repo":{"aliases":["acme.issues.list"]},
            "issues.list":{},"issues":{},"help":{},"Help":{},"list things":{},"-x":{},"--input":{}},
           "sources":{"s":{"kind":"x@1"}},
           "bindings":{"b":{"operation":"help","source":"s"},"c":{"operation":"issues.list-for-repo","source":"s"}}"#,
    );
    let names: Vec<_> = all.entries().iter().map(|e| e.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "--input",
            "-x",
            "Help",
            "help",
            "issues",
            "issues.list",
            "issues.list-for-repo",
            "list things"
        ]
    );
    for name in &names {
        assert_eq!(
            read(&all, &[name, "--help"]).unwrap(),
            format!("help {name}")
        );
    }
    // An operation called help is called like any other.
    assert_eq!(read(&all, &["help"]).unwrap(), "call help");
    assert_eq!(
        read(&all, &["acme.issues.list"]).unwrap(),
        "call issues.list-for-repo"
    );
    assert_eq!(
        read(&all, &["issue"]),
        Err(Refusal::Command(Some("issue".into())))
    );
    assert_eq!(read(&all, &[]), Err(Refusal::Command(None)));
    assert_eq!(
        complete(&all, &["issues.list"]),
        ["issues.list", "issues.list-for-repo"]
    );
}

#[test]
fn only_two_names_are_the_hosts_and_only_at_the_top() {
    let members = r#""timeout":{"type":"string"},"per_page":{"type":"integer"},"per-page":{"type":"integer"},"match[]":{"type":"string"},
        "in":{"type":"object","properties":{"help":{"type":"boolean"},"input":{"type":"string"}}}"#;
    let all = op(
        &format!(
            r#"{{"type":"object","required":["a.b"],"properties":{{
                "help":{{"type":"string"}},"input":{{"type":"string"}},"a.b":{{"type":"string"}},{members}}}}}"#
        ),
        "",
    );
    let others = all.command("op").unwrap().members(None).others;
    let others: Vec<_> = others
        .iter()
        .map(|(name, needed)| (name.as_str(), *needed))
        .collect();
    assert_eq!(others, [("help", false), ("input", false), ("a.b", true)]);
    assert_eq!(
        refused(&all, &["--timeout=1"]),
        Refusal::NoOption("a.b".into())
    );
    let all = op(
        &format!(r#"{{"type":"object","properties":{{{members}}}}}"#),
        "",
    );
    let words = [
        "--timeout",
        "30s",
        "--per_page=1",
        "--per-page=2",
        "--match[]=x",
        "--in.help",
        "--in.input=y",
    ];
    assert_eq!(
        value(&all, &words),
        r#"{"timeout":"30s","per_page":1,"per-page":2,"match[]":"x","in":{"help":true,"input":"y"}}"#
    );
}

#[test]
fn an_operation_that_cannot_be_called_is_listed_with_the_reason() {
    let text = r#"{"openbindings":"0.2.0","operations":{"none":{},"some":{},"op":{"input":{"type":"object","required":["a"]}}},
        "sources":{"s":{"kind":"x@1"},"t":{"kind":"y@1"}},
        "bindings":{"a":{"operation":"some","source":"s"},"b":{"operation":"some","source":"t"},"c":{"operation":"op","source":"s"}}}"#;
    let document = validate_document(text.as_bytes())
        .unwrap()
        .conformant()
        .unwrap();
    let all = Exposure::new(
        &document,
        PreparationLimits::default(),
        |binding| match &*binding.source().kind() {
            "y@1" => Ok(()),
            kind => Err(format!("no kind {kind} here")),
        },
    );
    let reasons: Vec<_> = all
        .entries()
        .iter()
        .map(|e| e.unavailable.as_deref())
        .collect();
    assert_eq!(
        reasons,
        [
            Some("the document has no binding for it"),
            Some("no kind x@1 here"),
            None
        ]
    );
    assert_eq!(
        refused(&all, &["--wrong"]),
        Refusal::Unavailable("no kind x@1 here".into())
    );
    assert_eq!(read(&all, &["op", "--help"]).unwrap(), "help op");
}

#[test]
fn hostile_schemas_end() {
    // Each level doubles the work, so the whole would be 2^40 schemas.
    let doubling: Vec<_> = (0..40)
        .map(|n| {
            let next = format!(r##"{{"$ref":"#/schemas/S{}"}}"##, n + 1);
            format!(r#""S{n}":{{"allOf":[{next},{next}]}}"#)
        })
        .collect();
    let all = op(
        r##"{"type":"object","properties":{"wide":{"$ref":"#/schemas/S0"},"loop":{"$ref":"#/schemas/L"}}}"##,
        &format!(
            r##"{},"S40":{{"type":"string"}},"L":{{"anyOf":[{{"$ref":"#/schemas/L"}},{{"type":"string"}}]}}"##,
            doubling.join(",")
        ),
    );
    let options = all.command("op").unwrap().members(None).options;
    assert_eq!(options.len(), 2);
    assert!(
        options.iter().all(|o| o.takes == Takes::Json),
        "{options:?}"
    );
    // A chain of references is followed only so far.
    let chain: Vec<_> = (0..3_000)
        .map(|n| format!(r##""S{n}":{{"$ref":"#/schemas/S{}"}}"##, n + 1))
        .collect();
    let all = op(
        r##"{"type":"object","properties":{"far":{"$ref":"#/schemas/S0"},"near":{"$ref":"#/schemas/S2990"}}}"##,
        &format!(r#"{},"S3000":{{"type":"string"}}"#, chain.join(",")),
    );
    assert_eq!(
        value(&all, &["--near=x", "--far=1"]),
        r#"{"near":"x","far":1}"#
    );
    let all = op(ISSUE, ISSUES);
    // Every depth that an option takes is either one input or refused.
    for depth in 1..2_000 {
        let nested = format!("{}1{}", r#"{"a":"#.repeat(depth), "}".repeat(depth));
        let words = [
            "op",
            "--owner=o",
            "--payload.title=t",
            "--payload.labels",
            &nested,
        ];
        let read = read(&all, &words);
        assert!(matches!(
            read,
            Ok(_) | Err(Refusal::Limit | Refusal::Value(..))
        ));
    }
    let deep = format!("--payload.{}title=x", "parent.".repeat(100));
    assert!(matches!(refused(&all, &[&deep]), Refusal::Option(_)));
}

#[test]
fn completion_offers_what_can_still_be_given() {
    let all = op(ISSUE, ISSUES);
    assert_eq!(
        complete(&all, &["op", ""]),
        [
            "--owner",
            "--limit",
            "--draft",
            "--status",
            "--payload",
            "--payload.title",
            "--payload.labels",
            "--payload.parent",
            "--input",
            "--help",
        ]
    );
    assert_eq!(
        complete(&all, &["op", "--status", "open", "--status", "c"]),
        ["closed"]
    );
    assert_eq!(complete(&all, &["op", "--status=o"]), ["--status=open"]);
    assert_eq!(complete(&all, &["op", "--draft=f"]), ["--draft=false"]);
    assert_eq!(
        complete(
            &all,
            &["op", "--owner=o", "--payload.title", "t", "--payload.p"]
        ),
        [
            "--payload.parent",
            "--payload.parent.title",
            "--payload.parent.labels",
            "--payload.parent.parent"
        ]
    );
    assert_eq!(
        complete(&all, &["op", "--payload.parent.t"]),
        ["--payload.parent.title"]
    );
    let after = complete(&all, &["op", "--payload", "{}", "--p"]);
    assert!(after.is_empty(), "{after:?}");
    assert_eq!(
        complete(&all, &["op", "--input", "x", ""]),
        ["--input", "--help"]
    );
}

#[test]
fn operations_supplied_by_reference_keep_their_own_schemas() {
    let all = expose(
        r##""operations":{"op":{"$ref":"#/x-shared"}},"schemas":{"T":{"type":"string"}},
           "x-shared":{"input":{"type":"object","properties":{"n":{"$ref":"#/x-shared/input/$defs/T"}},"$defs":{"T":{"type":"number"}}}},
           "sources":{"s":{"kind":"x@1"}},"bindings":{"b":{"operation":"op","source":"s"}}"##,
    );
    assert_eq!(value(&all, &["--n", "1.50"]), r#"{"n":1.50}"#);
}

#[test]
fn a_usage_file_describes_the_commands_and_says_what_it_lacks() {
    let usage = op(ISSUE, ISSUES).usage("ob", &["acme"], 2);
    for line in [
        r#"cmd "acme" subcommand_required=#true {"#,
        r#"flag "--draft" bool_value=#true help="""#,
        "flag \"--payload.title <text>\" help=\"\" {\nrequired_unless \"--input\" \"--payload\"\nconflicts \"--payload\"\n}",
        r#"choices strict=#false "open" "closed""#,
    ] {
        assert!(
            usage.text.contains(line),
            "{line}\nis not in\n{}",
            usage.text
        );
    }
    assert_eq!(usage.left_out, ["op: options below --payload.parent"]);
}
