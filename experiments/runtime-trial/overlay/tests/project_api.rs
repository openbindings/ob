//! PD-8 trial: command names derived from the operation keys of an ordinary
//! interface to text operations. A table written by hand completes the grants,
//! and the built ob serves them beside commands a publisher designed. The
//! projection is this file's own and shares no code with ob. It is a
//! prototype, not a feature of ob or a rule for one.
//!
//! Where each part of a projected command comes from:
//!
//! - Derived here: its name alone, from the operation's key in `camelCase` to
//!   `kebab-case`. That is a convention chosen here. The OBI does not say it.
//! - Supplied here by hand: [TABLE], which chooses the operations to expose
//!   and the native of each, and what [KNOWN] and [PROGRAM] say of ob. A key
//!   never suggests a native, and names an operation in its own OBI alone, so
//!   a table is for one OBI. The OBI can only take an operation away from it.
//! - Read by ob from the OBI: its description, schemas and binding. Help shows
//!   at most 400 characters of the description, escaped.
//! - Fixed by ob: `<file>`, the rest of help, the member that takes the text
//!   and how an answer is printed.
//!
//! The slice is an operation with a description, an input object that requires
//! one string, and one binding of the trial's CLI kind that sends that string
//! to the table's native and puts its answer in a member of the right type.
//! Anything else is reported with a reason, and gets no grant. ob can still
//! refuse a grant that is made, as below.
//!
//! Left open:
//!
//! - An API's own protocol. The interface here is bound with the trial's kind.
//! - Schemas by reference, which are not followed, and what a schema says
//!   beyond those types. ob holds each call to the whole schema all the same.
//! - A name that is the key or alias of another operation of the OBI, exposed
//!   or not, and one of more than 64 bytes. The projection grants either, and
//!   ob then refuses the whole group.
//! - Whether designed grants do more than name and order commands. The two
//!   groups compared differ in their OBIs as well as their grants, and the one
//!   control for that projects the publisher's OBI.
//! - Who writes the table. Here it is this file, for the host.
//!
//! The two OBIs are the synthetic ones of api_vs_app.rs, as text. A third,
//! generated.obi.json, was generated from OpenAPI. Two tests read it as data,
//! and ob is never given it here. They assume what it now holds: two described
//! operations, `countWords` and `count-words`, whose inputs require nothing,
//! each with one binding to a source that is not of the trial's kind. The
//! reasons asserted are the first that the projection meets in that document,
//! and not all that keep it out, nor what another generated OBI would get.
//!
//! Run with `--nocapture` to see the help and answers compared.
#![cfg(ob_runtime_trial)]
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    process::{Command, Stdio},
};

const OB: &str = env!("CARGO_BIN_EXE_ob");
const KIND: &str = "ob.trial.cli@1";
const PROGRAM: &str = "ob:runtime-trial";

const TITLED: &str = "# Launch\nb two\na\n";
const UNTITLED: &str = "b two\na\n";

const REPORTS: &str = r#"{
  "openbindings": "0.2.0",
  "name": "Reports",
  "operations": {
    "countWords": {
      "description": "Count the words of a report.",
      "input": {
        "type": "object",
        "required": ["report"],
        "properties": {"report": {"type": "string"}},
        "additionalProperties": false
      },
      "output": {
        "type": "object",
        "required": ["words"],
        "properties": {"words": {"type": "integer", "minimum": 0}},
        "additionalProperties": false
      }
    },
    "sortLines": {
      "description": "Sort the lines of a report by their bytes.",
      "input": {
        "type": "object",
        "required": ["report"],
        "properties": {"report": {"type": "string"}},
        "additionalProperties": false
      },
      "output": {
        "type": "object",
        "required": ["sorted"],
        "properties": {"sorted": {"type": "string"}},
        "additionalProperties": false
      }
    },
    "validateReport": {
      "description": "Validate a report.",
      "input": {
        "type": "object",
        "required": ["report"],
        "properties": {"report": {"type": "string"}},
        "additionalProperties": false
      },
      "output": {"type": "object"}
    }
  },
  "sources": {
    "host": {"kind": "ob.trial.cli@1", "data": {"program": "ob:runtime-trial"}}
  },
  "bindings": {
    "countWords.host": {
      "operation": "countWords",
      "source": "host",
      "data": {"argv": ["runtime", "count-words", "-"], "stdin": "/report", "stdout": "words"}
    },
    "sortLines.host": {
      "operation": "sortLines",
      "source": "host",
      "data": {"argv": ["runtime", "sort-lines", "-"], "stdin": "/report", "stdout": "sorted"}
    },
    "validateReport.host": {
      "operation": "validateReport",
      "source": "host",
      "data": {"argv": ["runtime", "validate", "-"], "stdin": "/report"}
    }
  }
}
"#;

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

/// An interface generated from OpenAPI, which this file does not compile
/// without. What is assumed of it is at the top.
const GENERATED: &str = include_str!("generated.obi.json");

/// What the projection is told of a native, copied from ob by hand: a grant's
/// name for it, where a binding has to go to reach it, and the JSON type of
/// its answer. Each takes one text.
struct Native {
    id: &'static str,
    argv: [&'static str; 3],
    answers: &'static str,
}

const KNOWN: [Native; 2] = [
    Native {
        id: "text.count-words",
        argv: ["runtime", "count-words", "-"],
        answers: "integer",
    },
    Native {
        id: "text.sort-lines",
        argv: ["runtime", "sort-lines", "-"],
        answers: "string",
    },
];

/// The host's choice, for one OBI, of the operations to expose by their exact
/// keys, and of the native for each.
type Table<'a> = &'a [(&'a str, &'a str)];

/// The table for [REPORTS].
const TABLE: Table = &[
    ("countWords", "text.count-words"),
    ("sortLines", "text.sort-lines"),
];

/// The grants for what `table` maps, in the order of the keys, and each
/// operation left out with its reason.
fn project(obi: &Value, table: Table) -> (Value, BTreeMap<String, String>) {
    let (mut expose, mut unmapped) = (Vec::new(), BTreeMap::new());
    let operations = obi["operations"].as_object().unwrap();
    let mut keys: Vec<&String> = operations.keys().collect();
    keys.sort_unstable();
    for key in keys {
        match grant(obi, key, table) {
            Ok(row) => expose.push(row),
            Err(why) => {
                unmapped.insert(key.clone(), why);
            }
        }
    }
    (json!({"expose": expose}), unmapped)
}

fn grant(obi: &Value, key: &str, table: Table) -> Result<Value, String> {
    let (_, id) = table
        .iter()
        .find(|(operation, _)| *operation == key)
        .ok_or("the table has no native for it")?;
    let native = KNOWN
        .iter()
        .find(|native| native.id == *id)
        .ok_or_else(|| format!("{id} is not a native known here"))?;
    let operation = &obi["operations"][key];
    let description = operation["description"].as_str().unwrap_or_default();
    if description.trim().is_empty() {
        return Err("it has no description for help".to_owned());
    }
    let name = command_name(key).ok_or("its key is not one camelCase name")?;
    let member = required_text(&operation["input"])
        .ok_or("its input schema does not itself say it is an object that requires one string")?;

    let bindings = obi["bindings"].as_object().into_iter().flatten();
    let own: Vec<&Value> = bindings
        .map(|(_, binding)| binding)
        .filter(|binding| binding["operation"] == key)
        .collect();
    let [binding] = own[..] else {
        return Err("it does not have exactly one binding".to_owned());
    };
    let source = &obi["sources"][binding["source"].as_str().unwrap_or_default()];
    let data = &binding["data"];
    if source["kind"] != KIND
        || source["data"] != json!({"program": PROGRAM})
        || data["argv"] != json!(native.argv)
    {
        return Err(format!("its binding does not reach {id}"));
    }
    let pointer = format!("/{}", member.replace('~', "~0").replace('/', "~1"));
    if data["stdin"] != pointer {
        return Err("its binding does not send the string it requires".to_owned());
    }
    let answered = data["stdout"]
        .as_str()
        .is_some_and(|member| operation["output"]["properties"][member]["type"] == native.answers);
    if !answered {
        return Err(format!(
            "its output schema does not itself say it has the {} that {id} answers",
            native.answers
        ));
    }
    // ob admits a binding with more than those three, and refuses its calls.
    if data.as_object().is_some_and(|data| data.len() > 3) {
        return Err("its binding has a member that ob does not read".to_owned());
    }
    Ok(json!({"name": name, "operation": key, "native": id}))
}

/// `countWords` as `count-words`. No two keys it accepts have one name, but it
/// does not look for a key it rejects, or an alias, that is that name already.
fn command_name(key: &str) -> Option<String> {
    let camel = key.starts_with(|c: char| c.is_ascii_lowercase())
        && key.bytes().all(|b| b.is_ascii_alphanumeric())
        && !key
            .as_bytes()
            .windows(2)
            .any(|pair| pair.iter().all(u8::is_ascii_uppercase));
    if !camel || key == "help" {
        return None;
    }
    let mut name = String::new();
    for c in key.chars() {
        if c.is_ascii_uppercase() {
            name.push('-');
        }
        name.push(c.to_ascii_lowercase());
    }
    Some(name)
}

/// The one member that `input` requires, if that is a string. No reference is
/// followed, so `None` is not that the input is something else.
fn required_text(input: &Value) -> Option<&str> {
    let [member] = input["required"].as_array()?.as_slice() else {
        return None;
    };
    let member = member.as_str()?;
    let fits = input["type"] == "object" && input["properties"][member]["type"] == "string";
    fits.then_some(member)
}

/// A command, and all that a call of it should go through.
struct Route {
    group: &'static str,
    command: &'static str,
    operation: &'static str,
    description: &'static str,
    /// Without the prefix that a grant has.
    native: &'static str,
    binding: &'static str,
}

/// What the projection of [REPORTS] should serve.
const PROJECTED: [Route; 2] = [
    Route {
        group: "reports",
        command: "count-words",
        operation: "countWords",
        description: "Count the words of a report.",
        native: "count-words",
        binding: "countWords.host",
    },
    Route {
        group: "reports",
        command: "sort-lines",
        operation: "sortLines",
        description: "Sort the lines of a report by their bytes.",
        native: "sort-lines",
        binding: "sortLines.host",
    },
];
/// The purpose-built command for each of those, with a name its grants chose.
const DESIGNED: [Route; 2] = [
    Route {
        group: "pressroom",
        command: "size",
        operation: "sizeRelease",
        description: "Check that a press release has a headline, and say how long it is.",
        native: "count-words",
        binding: "release.size",
    },
    Route {
        group: "pressroom",
        command: "index",
        operation: "indexRelease",
        description: "List a headlined press release from A to Z.",
        native: "sort-lines",
        binding: "release.index",
    },
];

fn designed_grants() -> Value {
    json!({"expose": [
        {"name": "size", "operation": "sizeRelease", "native": "text.count-words"},
        {"name": "index", "operation": "indexRelease", "native": "text.sort-lines"}
    ]})
}

struct Run {
    code: Option<i32>,
    out: String,
    err: String,
    /// The lines of the trace, split into fields.
    trace: Vec<Vec<String>>,
}

impl Run {
    /// The first field of each line of the trace.
    fn steps(&self) -> Vec<&str> {
        self.trace.iter().map(|line| &*line[0]).collect()
    }
}

struct Files(tempfile::TempDir);

impl Files {
    fn new() -> Self {
        let files = Self(tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap());
        files.write("titled", TITLED);
        files.write("untitled", UNTITLED);
        files
    }

    fn write(&self, name: &str, text: &str) {
        fs::write(self.0.path().join(name), text).unwrap();
    }

    fn ob(&self, args: &[&str]) -> Run {
        let trace = self.0.path().join("trace");
        let mut command = Command::new(OB);
        command
            .current_dir(self.0.path())
            .args(["--groups-trial", "state"])
            .args(args)
            .env("NO_COLOR", "1")
            .env("OB_GROUPS_TRIAL_TRACE", &trace)
            .stdin(Stdio::null());
        for home in ["HOME", "OB_CONFIG_DIR", "XDG_CONFIG_HOME"] {
            command.env(home, self.0.path().join("absent"));
        }
        let run = command.output().unwrap();
        let lines = fs::read_to_string(&trace).unwrap();
        fs::remove_file(&trace).unwrap();
        let fields = |line: &str| line.split('\t').map(str::to_owned).collect();
        Run {
            code: run.status.code(),
            out: String::from_utf8(run.stdout).unwrap(),
            err: String::from_utf8(run.stderr).unwrap(),
            trace: lines.lines().map(fields).collect(),
        }
    }

    fn register(&self, name: &str, obi: &str, grants: &Value) -> Run {
        self.write("obi", obi);
        self.write("grants", &grants.to_string());
        self.ob(&["--", "toolkit", "register", name, "obi", "grants"])
    }

    #[track_caller]
    fn registers(&self, name: &str, obi: &str, grants: &Value) {
        let run = self.register(name, obi, grants);
        assert_eq!(run.code, Some(0), "{name}: {}", run.err);
    }

    /// The commands that the catalogue has for `group`. Listing calls nothing.
    #[track_caller]
    fn listed(&self, group: &str) -> Value {
        let run = self.ob(&["--catalogue"]);
        assert_eq!((run.code, &*run.err), (Some(0), ""));
        assert!(run.trace.is_empty());
        let report: Value = serde_json::from_str(&run.out).unwrap();
        let mut groups = report["groups"].as_array().unwrap().iter();
        let found = groups.find(|listed| listed["name"] == group);
        found.unwrap()["commands"].clone()
    }

    /// The command's help, with what is its own replaced by a word for it.
    #[track_caller]
    fn help(&self, route: &Route) -> String {
        let (group, command) = (route.group, route.command);
        let run = self.ob(&["--", group, command, "--help"]);
        assert_eq!((run.code, &*run.err), (Some(0), ""));
        assert!(run.trace.is_empty());
        println!("$ {group} {command} --help\n{}", run.out);
        let mut help = run.out;
        for (own, word) in [
            (format!("{}\n", route.description), "DESCRIPTION\n"),
            (format!(" {group} {command} <file>\n"), " COMMAND <file>\n"),
            (
                format!("Operation: {}\n", route.operation),
                "Operation: KEY\n",
            ),
            (
                format!("\n  ob --groups-trial <state> --copy {group}\n"),
                "\n  ob --groups-trial <state> --copy GROUP\n",
            ),
        ] {
            assert_eq!(help.matches(&own).count(), 1, "{own} in {help}");
            help = help.replace(&own, word);
        }
        assert!(help.starts_with("DESCRIPTION\n"), "{help}");
        let native = route.native;
        for shown in [
            format!("Primitive: text.{native}\n"),
            format!("Destination: {PROGRAM} runtime {native} -\n"),
        ] {
            assert!(help.contains(&shown), "{shown} in {help}");
        }
        help
    }

    /// What a call prints by default: the value of the answer's only member.
    #[track_caller]
    fn answer(&self, route: &Route, file: &str) -> Value {
        self.routed(&["--"], route, file)
    }

    /// The whole answer, with the member its binding maps.
    #[track_caller]
    fn whole_answer(&self, route: &Route, file: &str) -> Value {
        self.routed(&["--json-answer", "--"], route, file)
    }

    /// The answer of a call that goes by the route's own binding and enters
    /// its native once.
    #[track_caller]
    fn routed(&self, options: &[&str], route: &Route, file: &str) -> Value {
        let (group, command, native) = (route.group, route.command, route.native);
        let run = self.ob(&[options, &[group, command, file]].concat());
        assert_eq!(
            (run.code, &*run.err),
            (Some(0), ""),
            "{group} {command} {file}"
        );
        let options = options.join(" ");
        println!("$ {options} {group} {command} {file}\n{}", run.out);
        assert_eq!(
            run.trace[0][..5],
            [
                "called",
                group,
                "revision 1",
                route.operation,
                &format!("text.{native}")
            ]
        );
        assert_eq!(
            run.trace[1..],
            [
                ["granted", &format!("{PROGRAM} runtime {native} -")],
                ["selected", route.binding],
                ["entered", native]
            ]
        );
        serde_json::from_str(&run.out).unwrap()
    }

    /// The call is refused for its input, before any native.
    #[track_caller]
    fn not_called(&self, route: &Route, file: &str) {
        let (group, command) = (route.group, route.command);
        let run = self.ob(&["--", group, command, file]);
        assert_eq!((run.code, &*run.out), (Some(2), ""), "{group} {command}");
        assert!(run.err.contains("was not called"), "{}", run.err);
        assert_eq!(run.steps(), ["called", "granted"], "{group} {command}");
        println!("$ {group} {command} {file}\n{}", run.err);
    }
}

#[test]
fn a_projected_interface_is_served_beside_a_purpose_built_cli() {
    let binary = fs::read(OB).unwrap();
    let files = Files::new();
    let (grants, unmapped) = project(&serde_json::from_str(REPORTS).unwrap(), TABLE);
    assert_eq!(
        grants,
        json!({"expose": [
            {"name": "count-words", "operation": "countWords", "native": "text.count-words"},
            {"name": "sort-lines", "operation": "sortLines", "native": "text.sort-lines"}
        ]})
    );
    files.registers("reports", REPORTS, &grants);
    files.registers("pressroom", PRESSROOM, &designed_grants());
    let listing = |route: &Route| json!({"name": route.command, "description": route.description, "binding": "declared"});
    for routes in [&PROJECTED, &DESIGNED] {
        let commands: Vec<Value> = routes.iter().map(listing).collect();
        assert_eq!(files.listed(routes[0].group), json!(commands));
    }

    // Help differs in the description, the command, the key and the group to
    // copy alone. ob fixes most of the rest, so that does not make the two
    // designs equivalent. One native gives both one value, printed alike by
    // default, and the whole answers have each OBI's member.
    let answers = [
        (json!(5), json!(3), ["words", "length"]),
        (
            json!("# Launch\na\nb two\n"),
            json!("a\nb two\n"),
            ["sorted", "index"],
        ),
    ];
    for ((projected, designed), (titled, untitled, members)) in
        PROJECTED.iter().zip(&DESIGNED).zip(answers)
    {
        assert_eq!(files.help(projected), files.help(designed));
        assert_eq!(files.answer(projected, "titled"), titled);
        assert_eq!(files.answer(designed, "titled"), titled);
        let [api, app] = members.map(|member| json!({(member): titled}));
        assert_eq!(files.whole_answer(projected, "titled"), api);
        assert_eq!(files.whole_answer(designed, "titled"), app);

        // Only the publisher's command wants a headline. That is the pattern
        // in its OBI and not its grants, as the next test shows.
        assert_eq!(files.answer(projected, "untitled"), untitled);
        files.not_called(designed, "untitled");
    }

    // Validation is declared, described and bound like the others, and the
    // table has nothing for it. The refusal below shows only that an unknown
    // native cannot be granted. That none a group can be granted reaches
    // `validate` is read from ob's source, and not shown here.
    let why = "the table has no native for it".to_owned();
    assert_eq!(unmapped, [("validateReport".to_owned(), why)].into());
    println!("unmapped: {unmapped:?}");
    let run = files.ob(&["--", "reports", "validate-report", "titled"]);
    assert_eq!((run.code, &*run.out), (Some(2), ""));
    assert!(run.err.contains("unrecognized subcommand"), "{}", run.err);
    assert!(run.trace.is_empty());
    let by_hand = json!({"expose": [
        {"name": "validate-report", "operation": "validateReport", "native": "text.validate"}
    ]});
    let run = files.register("by-hand", REPORTS, &by_hand);
    assert_eq!((run.code, &*run.out), (Some(3), ""));
    let why = "is not a primitive it can be granted";
    assert!(run.err.contains(why), "{}", run.err);

    assert!(
        fs::read(OB).unwrap() == binary,
        "ob was rebuilt between runs"
    );
}

/// The control for the OBI: the publisher's own, under projected grants and
/// under the designed ones. It gives the projection its keys and not the names
/// or the order it was designed with, which are in its grants. What a command
/// accepts and answers goes with the OBI and is the same under both.
#[test]
fn projecting_the_purpose_built_obi_does_not_recover_its_command_names() {
    let table = &[
        ("sizeRelease", "text.count-words"),
        ("indexRelease", "text.sort-lines"),
    ];
    let (grants, unmapped) = project(&serde_json::from_str(PRESSROOM).unwrap(), table);
    assert!(unmapped.is_empty(), "{unmapped:?}");
    assert_eq!(
        grants,
        json!({"expose": [
            {"name": "index-release", "operation": "indexRelease", "native": "text.sort-lines"},
            {"name": "size-release", "operation": "sizeRelease", "native": "text.count-words"}
        ]})
    );

    let files = Files::new();
    files.registers("projected", PRESSROOM, &grants);
    files.registers("pressroom", PRESSROOM, &designed_grants());
    let names = |group: &str| -> Vec<Value> {
        let commands = files.listed(group);
        let commands = commands.as_array().unwrap().iter();
        commands.map(|command| command["name"].clone()).collect()
    };
    assert_eq!(names("projected"), ["index-release", "size-release"]);
    assert_eq!(names("pressroom"), ["size", "index"]);
    let [size, index] = &DESIGNED;
    for (designed, command) in [(size, "size-release"), (index, "index-release")] {
        let projected = &Route {
            group: "projected",
            command,
            ..*designed
        };
        assert_eq!(files.help(projected), files.help(designed));
        assert_eq!(
            files.whole_answer(projected, "titled"),
            files.whole_answer(designed, "titled")
        );
        files.not_called(projected, "untitled");
        files.not_called(designed, "untitled");
    }
}

/// What the projection does not look for. One name that ob refuses costs the
/// group its other command too.
#[test]
fn a_projected_name_that_ob_refuses_is_the_whole_group_s_refusal() {
    let reports: Value = serde_json::from_str(REPORTS).unwrap();
    let mut key = reports.clone();
    key["operations"]["count-words"] = json!({});
    let mut alias = reports;
    alias["operations"]["validateReport"]["aliases"] = json!(["count-words"]);
    // Its hyphen makes a key of 64 bytes a name of 65.
    let long = format!("countWords{}", "s".repeat(54));
    let too_long = serde_json::from_str(&REPORTS.replace("countWords", &long)).unwrap();
    let table = [(&*long, "text.count-words"), TABLE[1]];
    for (obi, table, why) in [
        (key, TABLE, "name for another operation"),
        (alias, TABLE, "name for another operation"),
        (too_long, &table[..], "cannot be a command name"),
    ] {
        let (grants, _) = project(&obi, table);
        assert_eq!(grants["expose"].as_array().unwrap().len(), 2, "{grants}");
        let run = Files::new().register("reports", &obi.to_string(), &grants);
        assert_eq!((run.code, &*run.out), (Some(3), ""), "{}", run.err);
        assert!(run.err.contains(why), "{}", run.err);
    }
}

/// The projection passes over how long a description is, and ob cuts it.
#[test]
fn a_long_description_is_projected_and_ob_shows_its_start() {
    let mut obi: Value = serde_json::from_str(REPORTS).unwrap();
    obi["operations"]["countWords"]["description"] = json!("x".repeat(401));
    let (grants, _) = project(&obi, TABLE);
    let files = Files::new();
    files.registers("reports", &obi.to_string(), &grants);
    let shown = format!("{}...", "x".repeat(400));
    assert_eq!(files.listed("reports")[0]["description"], shown);
}

/// The control for a binding with more than ob reads: granted by hand, it is
/// admitted, and its call is refused before any native.
#[test]
fn a_binding_with_a_member_ob_does_not_read_is_left_out() {
    let mut obi: Value = serde_json::from_str(REPORTS).unwrap();
    let (by_hand, _) = project(&obi, TABLE);
    obi["bindings"]["countWords.host"]["data"]["note"] = json!("unread");
    let (_, unmapped) = project(&obi, TABLE);
    let why = "its binding has a member that ob does not read";
    assert_eq!(unmapped["countWords"], why);

    let files = Files::new();
    files.registers("reports", &obi.to_string(), &by_hand);
    let run = files.ob(&["--", "reports", "count-words", "titled"]);
    assert_eq!((run.code, &*run.out), (Some(3), ""), "{}", run.err);
    assert!(run.err.contains("ERR_REFUSED"), "{}", run.err);
    assert_eq!(run.steps(), ["called", "granted"]);
}

/// The control for the table: the interface with its first two keys exchanged,
/// so that each is the name of what the other does.
#[test]
fn a_key_that_reads_like_a_native_does_not_choose_it() {
    let swapped = REPORTS
        .replace("countWords", "KEY")
        .replace("sortLines", "countWords")
        .replace("KEY", "sortLines");
    let obi: Value = serde_json::from_str(&swapped).unwrap();

    // The table for the other interface is wrong for this one, and is not
    // corrected from the bindings.
    let (grants, unmapped) = project(&obi, TABLE);
    assert_eq!(grants, json!({"expose": []}));
    for (key, id) in TABLE {
        assert_eq!(unmapped[*key], format!("its binding does not reach {id}"));
    }

    let table = &[
        ("countWords", "text.sort-lines"),
        ("sortLines", "text.count-words"),
    ];
    let (grants, _) = project(&obi, table);
    let files = Files::new();
    files.registers("reports", &swapped, &grants);
    let [count, sort] = &PROJECTED;
    let misnamed = Route {
        native: count.native,
        description: count.description,
        ..*sort
    };
    assert_eq!(files.answer(&misnamed, "titled"), 5);
    files.help(&misnamed);
}

/// An ordinary consumer can read the generated interface and its keys, and the
/// projection grants nothing from it, with a table or without. Nothing here
/// runs ob, so this does not show what ob makes of the same document.
#[test]
fn a_generated_openapi_interface_is_readable_and_gets_no_grants() {
    let obi: Value = serde_json::from_str(GENERATED).unwrap();
    assert!(obi["openbindings"].is_string());
    let operations = obi["operations"].as_object().unwrap();
    let mut keys: Vec<&str> = operations.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(keys, ["count-words", "countWords"]);
    for (name, source) in obi["sources"].as_object().into_iter().flatten() {
        println!("source {name}: {}", source["kind"]);
        assert_ne!(source["kind"], KIND, "{name}");
    }

    // The one name that the convention derives is the other operation's key.
    assert_eq!(command_name("countWords").as_deref(), Some("count-words"));
    assert_eq!(command_name("count-words"), None);

    let none = json!({"expose": []});
    let (grants, unmapped) = project(&obi, &[]);
    assert_eq!(grants, none);
    assert_eq!(unmapped.len(), 2);
    for key in keys {
        assert_eq!(unmapped[key], "the table has no native for it");
    }

    // A sample written here, which is not a permission from the OBI or a host.
    // The control is that its first row is enough for [REPORTS].
    let sample: Table = &[
        ("countWords", "text.count-words"),
        ("count-words", "text.count-words"),
    ];
    let (control, _) = project(&serde_json::from_str(REPORTS).unwrap(), sample);
    assert_eq!(
        control,
        json!({"expose": [
            {"name": "count-words", "operation": "countWords", "native": "text.count-words"}
        ]})
    );
    let (grants, unmapped) = project(&obi, sample);
    assert_eq!(grants, none);
    assert_eq!(unmapped.len(), 2);

    // Neither gets as far as its binding, which the next test is for.
    for (key, why) in [
        ("count-words", "its key is not one camelCase name"),
        (
            "countWords",
            "its input schema does not itself say it is an object that requires one string",
        ),
    ] {
        println!("{key}: {}", unmapped[key]);
        assert_eq!(unmapped[key], why, "{key}");
    }
}

/// The control for the binding: `countWords` of [REPORTS], which is projected
/// until the generated binding and its source take the place of its own. No
/// other operation has its command's name, and it still requires one string.
#[test]
fn a_generated_binding_alone_keeps_an_operation_out() {
    let generated: Value = serde_json::from_str(GENERATED).unwrap();
    let mut obi: Value = serde_json::from_str(REPORTS).unwrap();
    let (before, _) = project(&obi, TABLE);
    assert_eq!(before["expose"][0]["operation"], "countWords");

    obi["sources"]["api"] = generated["sources"]["api"].clone();
    obi["bindings"]["countWords.host"] = generated["bindings"]["countWords.api"].clone();
    assert!(obi["sources"]["api"]["kind"].is_string());
    let (after, unmapped) = project(&obi, TABLE);
    let why = "its binding does not reach text.count-words";
    assert_eq!(unmapped["countWords"], why);
    assert_eq!(after["expose"], json!([before["expose"][1]]));
}

#[test]
fn what_is_outside_the_slice_is_left_out_with_its_reason() {
    let reports: Value = serde_json::from_str(REPORTS).unwrap();
    let input = "its input schema does not itself say it is an object that requires one string";
    let output =
        "its output schema does not itself say it has the integer that text.count-words answers";
    let reach = "its binding does not reach text.count-words";
    for (at, value, why) in [
        (
            "/operations/countWords/description",
            json!(" "),
            "it has no description for help",
        ),
        (
            "/operations/countWords/input",
            json!({"$ref": "#/schemas/Report"}),
            input,
        ),
        (
            "/operations/countWords/input/required",
            json!(["report", "phrase"]),
            input,
        ),
        (
            "/operations/countWords/input/properties/report/type",
            json!("integer"),
            input,
        ),
        (
            "/operations/countWords/output/properties/words/type",
            json!("string"),
            output,
        ),
        (
            "/operations/countWords/output",
            json!({"$ref": "#/schemas/Words"}),
            output,
        ),
        ("/sources/host/kind", json!("example.http@1"), reach),
        (
            "/bindings/countWords.host/data/argv/1",
            json!("sort-lines"),
            reach,
        ),
        (
            "/bindings/countWords.host/data/stdin",
            json!("/title"),
            "its binding does not send the string it requires",
        ),
    ] {
        let mut obi = reports.clone();
        *obi.pointer_mut(at).unwrap() = value;
        let (grants, unmapped) = project(&obi, TABLE);
        assert_eq!(unmapped["countWords"], why, "{at}");
        let mut exposed = grants["expose"].as_array().unwrap().iter();
        assert!(exposed.all(|row| row["operation"] != "countWords"), "{at}");
    }

    // One operation with no binding, and one with two.
    let mut obi = reports.clone();
    obi["bindings"]["countWords.host"]["operation"] = json!("sortLines");
    let (grants, unmapped) = project(&obi, TABLE);
    assert_eq!(grants, json!({"expose": []}));
    for (key, _) in TABLE {
        assert_eq!(unmapped[*key], "it does not have exactly one binding");
    }

    // A group can be granted this one, but no binding can reach it.
    let (_, unmapped) = project(&reports, &[("countWords", "text.count-lines")]);
    let why = "text.count-lines is not a native known here";
    assert_eq!(unmapped["countWords"], why);

    assert_eq!(command_name("sortLines2").as_deref(), Some("sort-lines2"));
    for key in ["", "help", "Sort", "sort_lines", "item.show", "readURL"] {
        assert_eq!(command_name(key), None, "{key}");
    }
}
