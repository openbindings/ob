//! Hand-made documents that are hard to turn into commands. No operation here means anything to
//! the crate, and nothing is called.
use ob_expose::{Command, Exposure, Input, Read, Refusal, Takes};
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
    let stray = |at, after_switch, fits: Option<&str>| Refusal::Stray {
        at,
        after_switch,
        fits: fits.map(Into::into),
    };
    assert_eq!(with(&["--draft", "false"]), stray(6, true, None));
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
        Refusal::Option("payload.titel".into(), vec![])
    );
    assert_eq!(
        with(&["--limit", "--draft"]),
        Refusal::NoValue("limit".into())
    );
    assert_eq!(
        with(&["--input", "{}"]),
        Refusal::InputAlone("owner".into())
    );
    assert_eq!(with(&["extra"]), stray(5, false, None));
    // The one option that a word can only be the value of. Another word may name it already.
    let title = &["--payload.title", "t"][..];
    assert_eq!(
        refused(&all, &[&["me"], title].concat()),
        stray(1, false, Some("owner"))
    );
    assert_eq!(
        refused(&all, &[&["me", "--owner", "o"], title].concat()),
        stray(1, false, None)
    );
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
        value(&all, &["--size", "10", "--note=n"]),
        r#"{"size":10,"note":"n"}"#
    );
    assert_eq!(
        refused(&all, &["--size", "tiny"]),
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
        assert_eq!(
            refused(&all, &["--x=1"]),
            Refusal::Option("x".into(), vec![])
        );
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
        Err(Refusal::Command(Some("issue".into()), vec![]))
    );
    assert_eq!(read(&all, &[]), Err(Refusal::Command(None, vec![])));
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
    let text = r#"{"openbindings":"0.2.0","operations":{"some":{},"op":{"input":{"type":"object","required":["a"]}}}}"#;
    let document = validate_document(text.as_bytes())
        .unwrap()
        .conformant()
        .unwrap();
    let all = Exposure::new(
        &document,
        PreparationLimits::default(),
        |operation| match operation.key() {
            "some" => Ok(()),
            key => Err(format!("no {key} here")),
        },
    );
    let reasons: Vec<_> = all
        .entries()
        .iter()
        .map(|e| e.unavailable.as_deref())
        .collect();
    assert_eq!(reasons, [Some("no op here"), None]);
    assert_eq!(
        refused(&all, &["--wrong"]),
        Refusal::Unavailable("no op here".into())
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
    assert!(matches!(refused(&all, &[&deep]), Refusal::Option(..)));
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

#[test]
fn a_word_with_one_reading_is_taken_and_one_with_two_is_refused() {
    let all = op(
        r#"{"type":"object","properties":{
            "title":{"oneOf":[{"type":"string"},{"type":"integer"}]},
            "size":{"anyOf":[{"enum":["small","10"]},{"type":"integer"}]},
            "body":{"type":["string","null"]},
            "count":{"type":["integer","null"]},
            "state":{"enum":["open",null]},
            "metadata":{"anyOf":[{"type":"object","additionalProperties":{"type":"string"}},{"enum":[""]}]},
            "label":{"type":["string","object"]}}}"#,
        "",
    );
    for (word, taken) in [
        ("--title=Bug", r#"{"title":"Bug"}"#),
        ("--title=05", r#"{"title":"05"}"#),
        ("--title=true", r#"{"title":"true"}"#),
        (
            r#"--title="Bug" is broken"#,
            r#"{"title":"\"Bug\" is broken"}"#,
        ),
        (r#"--title="404""#, r#"{"title":"404"}"#),
        (r#"--title="\"Bug\"""#, r#"{"title":"\"Bug\""}"#),
        ("--size=small", r#"{"size":"small"}"#),
        ("--size=12", r#"{"size":12}"#),
        (r#"--size="10""#, r#"{"size":"10"}"#),
        ("--body=404", r#"{"body":"404"}"#),
        (r#"--body="null""#, r#"{"body":"null"}"#),
        ("--count=null", r#"{"count":null}"#),
        ("--state=null", r#"{"state":null}"#),
        ("--state=open", r#"{"state":"open"}"#),
        ("--metadata=", r#"{"metadata":""}"#),
        (r#"--metadata={"a":"b"}"#, r#"{"metadata":{"a":"b"}}"#),
        (r#"--label="bug""#, r#"{"label":"bug"}"#),
    ] {
        assert_eq!(value(&all, &[word]), taken, "{word}");
    }
    for word in [
        "--title=404",
        "--title=1e5",
        "--title= 7",
        "--size=10",
        "--body=null",
    ] {
        assert!(
            matches!(refused(&all, &[word]), Refusal::Two { .. }),
            "{word}"
        );
    }
    // Quotes that the text does not need may belong to it.
    for word in [r#"--title="Bug""#, r#"--body="Bug""#] {
        assert!(
            matches!(refused(&all, &[word]), Refusal::Quotes(_)),
            "{word}"
        );
    }
    // Any text beside an object has to be JSON, so a slip in the JSON is not sent as text.
    for word in [r#"--label={"a":1"#, "--label=bug"] {
        assert!(
            matches!(refused(&all, &[word]), Refusal::Value(..)),
            "{word}"
        );
    }
    let message = refused(&all, &["--title", "404"]).to_string();
    assert_eq!(
        message,
        r#"the value of --title can be read as text or as a number. For the text, put double quotes inside the word: --title '"..."'. For a number, use --input '{"title": ...}'"#
    );
}

#[test]
fn every_suggested_value_is_taken() {
    let all = op(
        r#"{"type":"object","properties":{
            "sort":{"enum":["created","-created","x\n\u001b[2J","null",null]},
            "size":{"anyOf":[{"enum":["small","10"]},{"type":"integer"}]}}}"#,
        "",
    );
    assert_eq!(complete(&all, &["op", "--sort", ""]), ["created"]);
    assert_eq!(
        complete(&all, &["op", "--sort="]),
        ["--sort=created", "--sort=-created"]
    );
    assert_eq!(complete(&all, &["op", "--size", ""]), ["small"]);
    for option in all.command("op").unwrap().members(None).options {
        for choice in &option.choices {
            value(&all, &[&format!("--{}={choice}", option.name)]);
        }
    }
}

#[test]
fn names_are_spelled_for_a_command_line_and_the_exact_ones_work_too() {
    let all = expose(
        r#""operations":{
            "listTasks":{"input":{"type":"object","required":["dueDate"],"properties":{
                "dueDate":{"type":"string"},"teamID":{"type":"string"},"Input":{"type":"string"},
                "per_page":{"type":"integer"},"itemName":{"type":"string"},"item-name":{"type":"string"},
                "Owner":{"type":"object","properties":{"userName":{"type":"string"},"help":{"type":"string"}}}}}},
            "GetCharges":{},"issues_list-for-repo":{},"alerts.active":{},"listURLs":{},"getOAuth2Token":{},
            "makeOne":{},"make-one":{},"addUser":{},"other":{"aliases":["add-user"]}},
           "sources":{"s":{"kind":"x@1"}},"bindings":{"b":{"operation":"listTasks","source":"s"}}"#,
    );
    let named = |key: &str| {
        let entry = all.entries().iter().find(|e| e.key == key).unwrap();
        entry.name.clone()
    };
    for (key, name) in [
        ("listTasks", "list-tasks"),
        ("GetCharges", "get-charges"),
        ("issues_list-for-repo", "issues_list-for-repo"),
        ("alerts.active", "alerts.active"),
        ("listURLs", "list-urls"),
        ("getOAuth2Token", "get-oauth2token"),
        // Two that meet stay exact, and so does one that meets an alias.
        ("makeOne", "makeOne"),
        ("make-one", "make-one"),
        ("addUser", "addUser"),
    ] {
        assert_eq!(named(key), name);
        for word in [key, name] {
            assert_eq!(all.command(word).unwrap().entry.key, key);
        }
    }
    let command = all.command("list-tasks").unwrap();
    let options = command.members(None).options;
    let names: Vec<_> = options.iter().map(|o| o.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "due-date",
            "team-id",
            "Input",
            "per_page",
            "itemName",
            "item-name",
            "owner"
        ]
    );
    let given = [
        "list-tasks",
        "--dueDate=d",
        "--team-id=t",
        "--itemName=1",
        "--item-name=2",
        "--owner.userName=u",
        "--Owner.help=h",
        "--Input=i",
    ];
    assert_eq!(
        read(&all, &given).unwrap(),
        r#"call listTasks {"dueDate":"d","teamID":"t","itemName":"1","item-name":"2","Owner":{"userName":"u","help":"h"},"Input":"i"}"#
    );
    let twice = read(&all, &["listTasks", "--dueDate=d", "--due-date=e"]);
    assert_eq!(twice, Err(Refusal::Again("due-date".into())));
    assert_eq!(
        read(&all, &["listTasks"]),
        Err(Refusal::Missing(vec!["due-date".into()]))
    );
    // The exact name is the key or an alias, and never the way that ob spells it.
    let exact = read(&all, &["--exact", "listTasks", "--due-date=d"]);
    assert_eq!(exact.unwrap(), r#"call listTasks {"dueDate":"d"}"#);
    let refused = read(&all, &["--exact", "list-tasks", "--due-date=d"]).unwrap_err();
    assert_eq!(
        refused,
        Refusal::Exact("list-tasks".into(), vec!["listTasks".into()])
    );
    assert_eq!(
        refused.to_string(),
        r#"no operation has the exact key or alias "list-tasks", so nothing was called. There is listTasks"#
    );
    for none in [&["--exact"][..], &["--"], &["--exact", "--"]] {
        assert_eq!(read(&all, none), Err(Refusal::Command(None, vec![])));
    }
    assert_eq!(complete(&all, &["--e"]), ["--exact"]);
    assert_eq!(complete(&all, &["--exact", "list"])[0], "listTasks");
    assert_eq!(
        complete(&all, &["--exact", "listTasks", "--dueD"]),
        ["--dueDate"]
    );
    assert_eq!(complete(&all, &["--exact", "list-tasks", "--"]), [""; 0]);
    // Completion keeps to the spelling that was begun.
    assert_eq!(complete(&all, &["list"]), ["list-tasks", "list-urls"]);
    assert_eq!(complete(&all, &["listT"]), ["listTasks"]);
    assert_eq!(complete(&all, &["listTasks", "--dueD"]), ["--dueDate"]);
    assert_eq!(
        complete(&all, &["listTasks", "--Owner.u"]),
        ["--Owner.user-name"]
    );
    // A near miss names the command or option, and runs nothing.
    let near = |words: &[&str]| read(&all, words).unwrap_err().to_string();
    assert_eq!(
        near(&["getCharges"]),
        r#"there is no command "getCharges". There is get-charges"#
    );
    assert_eq!(
        near(&["Issues_List_For_Repo"]),
        r#"there is no command "Issues_List_For_Repo". There is issues_list-for-repo"#
    );
    assert_eq!(
        near(&["list-tasks", "--per-page=1"]),
        r#"this command has no option "--per-page". There is --per_page"#
    );
    assert_eq!(
        near(&["list-tasks", "--owner-username=1"]),
        r#"this command has no option "--owner-username". There is --owner.user-name"#
    );
    assert_eq!(
        near(&["list-tasks", "--due"]),
        r#"this command has no option "--due""#
    );
}

#[test]
fn one_operation_can_be_read_without_the_others() {
    let text = format!(
        r#"{{"openbindings":"0.2.0","operations":{{"listTasks":{{"aliases":["ls"],"input":{{"type":"object","properties":{{"n":{{"type":"integer"}}}}}}}},"op":{{}}}},{BOUND}}}"#
    )
    .replace(r#""operation":"op""#, r#""operation":"listTasks""#);
    let document = validate_document(text.as_bytes())
        .unwrap()
        .conformant()
        .unwrap();
    let limits = PreparationLimits::default();
    let command = |key: &str| Command::new(&document, key, &limits, |_| Ok(()));
    let one = command("listTasks").unwrap();
    assert_eq!(
        (one.entry.key.as_str(), one.entry.name.as_str()),
        ("listTasks", "list-tasks")
    );
    let all = Exposure::new(&document, limits, |_| Ok(()));
    for words in [
        &[][..],
        &["--n=1"],
        &["--help"],
        &["--n"],
        &["x"],
        &["--input", "-"],
    ] {
        let whole = [&["listTasks"], words].concat();
        assert_eq!(
            format!("{:?}", one.read(&owned(words))),
            format!("{:?}", all.read(&owned(&whole)))
        );
        assert_eq!(
            one.complete(&owned(words)),
            if words.is_empty() {
                vec![]
            } else {
                all.complete(&owned(&whole))
            }
        );
    }
    // A saved key never leads to another operation.
    for other in ["list-tasks", "ls", "gone"] {
        assert!(command(other).is_none());
    }
}

#[test]
fn a_required_member_is_missed_in_every_schema() {
    let all = op(
        r#"{"required":["id"],"properties":{"id":{"type":"string"}}}"#,
        "",
    );
    assert_eq!(refused(&all, &[]), Refusal::Missing(vec!["id".into()]));
    // Beyond the limit nothing is known, so nothing is sent without --input.
    let many: Vec<_> = (0..5_001)
        .map(|n| format!(r#""m{n}":{{"type":"string"}}"#))
        .collect();
    let all = op(
        &format!(
            r#"{{"type":"object","required":["m0"],"properties":{{{}}}}}"#,
            many.join(",")
        ),
        "",
    );
    assert!(all.command("op").unwrap().unread.is_some());
    for words in [&[][..], &["--m0=x"]] {
        assert!(matches!(refused(&all, words), Refusal::Unread(_)));
    }
    assert!(read(&all, &["op", "--input", "{}"]).is_ok());
}

#[test]
fn a_name_never_carries_control_characters() {
    let all = expose(&format!(
        r#""operations":{{"op":{{"input":{{"type":"object","required":["to\u202eken"],"properties":{{"to\u202eken":{{}},"na\u200bme":{{}},"name":{{}}}}}}}},
            "\u001b[2J":{{}},"list\n  wipe-all":{{}},"--yes":{{}}}},{BOUND}"#
    ));
    assert_eq!(complete(&all, &[""]), ["op"]);
    let members = all.command("op").unwrap().members(None);
    let names: Vec<_> = members.options.iter().map(|o| o.name.as_str()).collect();
    assert_eq!(names, ["name"]);
    let message = refused(&all, &[]).to_string();
    assert!(message.contains(r"to\u{202e}ken"), "{message}");
}

#[test]
fn help_and_completion_of_a_hostile_schema_are_bounded() {
    // Every member is the whole again, so two levels would look at 320 * 320 * 320 of them.
    let members: Vec<_> = (0..320)
        .map(|n| format!(r##""m{n}":{{"$ref":"#/schemas/L"}}"##))
        .collect();
    let all = op(
        r##"{"$ref":"#/schemas/L"}"##,
        &format!(
            r#""L":{{"type":"object","properties":{{{}}}}}"#,
            members.join(",")
        ),
    );
    let started = std::time::Instant::now();
    let members = all.command("op").unwrap().members(None);
    assert!(members.cut && members.options.len() > 100);
    // The two levels of a help page share one limit, and say which parts it cut.
    let (top, inner) = all.command("op").unwrap().two_levels(None);
    assert_eq!(top.options.len(), inner.len());
    assert!(top.cut && inner.iter().all(|members| members.cut));
    assert!(complete(&all, &["op", ""]).len() > 100);
    assert!(refused(&all, &["--x"]).to_string().contains("no option"));
    println!("{:?}", started.elapsed());
    // What is not listed still works.
    assert_eq!(value(&all, &["--m319.m0={}"]), r#"{"m319":{"m0":{}}}"#);
    // Nothing is listed that is too deep to be used.
    let deepest = vec!["m0"; 32].join(".");
    let below = all.command("op").unwrap().members(Some(&deepest));
    assert!(below.cut && below.options.is_empty());
}

#[test]
fn a_usage_file_gives_both_spellings_and_no_impossible_alias() {
    let all = expose(
        r#""operations":{"op":{},"listTasks":{"aliases":["list things","list\tthings","--input","ls"],
            "input":{"type":"object","properties":{"dueDate":{"type":"string"}}}}},
           "sources":{"s":{"kind":"x@1"}},
           "bindings":{"b":{"operation":"op","source":"s"},"c":{"operation":"listTasks","source":"s"}}"#,
    );
    let usage = all.usage("ob", &["acme"], 1);
    let text = &usage.text;
    // An alias with a space is one name, which a caller quotes.
    let named = "cmd \"listTasks\" {\nalias \"list-tasks\"\nalias \"list things\"\nalias \"ls\"\n";
    assert!(text.contains(named), "{text}");
    let flag = r#"flag "--due-date --dueDate <text>""#;
    assert!(text.contains(flag), "{text}");
    let quoted = all.read(&["list things".to_owned()]).unwrap();
    assert!(matches!(quoted, ob_expose::Read::Call(key, _) if key == "listTasks"));
    assert_eq!(
        usage.left_out,
        [
            r#"listTasks: the alias "list\tthings""#,
            r#"listTasks: the alias "--input""#
        ]
    );
}

/// A file with an alias that means two operations would send some callers to the wrong one.
#[test]
fn a_usage_file_names_each_command_by_its_exact_key() {
    let all = expose(
        r#""operations":{"list-orders":{},"listOrders":{},"addOrder":{},"cancel":{"aliases":["add-order"]}}"#,
    );
    let usage = all.usage("ob", &[], 1);
    let named = |line: &&str| line.starts_with("cmd ") || line.starts_with("alias ");
    let names: Vec<_> = usage.text.lines().filter(named).collect();
    assert_eq!(
        names,
        [
            r#"cmd "addOrder" {"#,
            r#"cmd "cancel" {"#,
            r#"alias "add-order""#,
            r#"cmd "list-orders" {"#,
            r#"cmd "listOrders" {"#
        ]
    );
    assert_eq!(
        usage.left_out,
        [
            r#"addOrder: the alias "add-order", which another operation has too"#,
            r#"listOrders: the alias "list-orders", which another operation has too"#
        ]
    );
    assert_eq!(read(&all, &["list-orders"]).unwrap(), "call list-orders");
}

#[test]
fn completion_offers_no_word_that_a_shell_acts_on() {
    let all = expose(&format!(
        r#""operations":{{"op":{{"aliases":["a;b","a/b:c"],"input":{{"type":"object","properties":{{
            "x$(touch${{IFS}}ran)":{{"enum":["v"]}},"y`ran`":{{"type":"object","properties":{{"z":{{}}}}}},
            "~":{{}},"*":{{}},"été":{{}},"@at,+%":{{}},
            "v":{{"enum":["ok","$(ran)","a b","a|b","'","\"","\\","{{a,b}}","a=b","!1"]}}}}}}}},
            "$(ran)":{{}},"%self":{{}}}},{BOUND}"#
    ));
    assert_eq!(complete(&all, &[""]), ["op", "a/b:c"]);
    assert_eq!(
        complete(&all, &["op", ""]),
        ["--@at,+%", "--v", "--input", "--help"]
    );
    assert_eq!(complete(&all, &["op", "--v", ""]), ["ok"]);
    assert_eq!(complete(&all, &["op", "--v="]), ["--v=ok"]);
    // Nothing goes back to the shell because it was typed before the Tab key.
    assert!(complete(&all, &["op", "--x$(touch${IFS}ran)="]).is_empty());
    assert!(complete(&all, &["op", "--y`ran`."]).is_empty());
    // Typed, each of them works.
    assert_eq!(
        value(
            &all,
            &[
                "--x$(touch${IFS}ran)=v",
                "--y`ran`.z=1",
                "--été=1",
                "--v=$(ran)"
            ]
        ),
        r#"{"x$(touch${IFS}ran)":"v","y`ran`":{"z":1},"été":1,"v":"$(ran)"}"#
    );
}

#[test]
fn the_other_way_to_give_an_item_of_a_list_is_a_list() {
    let all = op(
        r#"{"type":"object","properties":{"ids":{"type":"array","items":{"type":["string","integer"]}}}}"#,
        "",
    );
    let message = refused(&all, &["--ids", "5"]).to_string();
    assert!(
        message.ends_with(r#"use --input '{"ids": [...]}'"#),
        "{message}"
    );
}
