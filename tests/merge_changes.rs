//! The patch the actual ob merge reports and the changes an in-process
//! consumer lists (crates/compat-host) are the same: operations, order,
//! pointers, value tokens and the limit past which there are none.
use ob_compat::changes::Change;
use ob_compat_host::{Unlisted, drift};
use openbindings::{Document, JsonValue};
use std::{
    fs,
    process::{Command, Output},
};

type Listed = (String, String, Option<String>);

struct Files(tempfile::TempDir);
impl Files {
    fn new(ours: &str, from: &str) -> Self {
        let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
        fs::write(dir.path().join("a"), ours).unwrap();
        fs::write(dir.path().join("b"), from).unwrap();
        Self(dir)
    }
    fn ours(&self) -> String {
        fs::read_to_string(self.0.path().join("a")).unwrap()
    }
    fn merge(&self, code: i32) -> Output {
        let out = Command::new(env!("CARGO_BIN_EXE_ob"))
            .current_dir(self.0.path())
            .args(["merge", "a", "b", "--theirs", "-F", "json"])
            .env("OB_CONFIG_DIR", self.0.path().join("config"))
            .env("NO_COLOR", "1")
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(code));
        out
    }
}
/// A value's tokens as spelled, without the report's layout. No string here
/// holds whitespace.
fn tokens(value: &str) -> String {
    value.split_whitespace().collect()
}
fn printed(out: &Output) -> Vec<Listed> {
    let report = JsonValue::parse(&out.stdout).unwrap();
    let patch = report.get("patch").unwrap();
    patch
        .elements()
        .unwrap()
        .map(|change| {
            let text = |name: &str| change.get(name).unwrap().as_str().unwrap().into_owned();
            let value = change.get("value").map(|value| tokens(&value.text()));
            (text("op"), text("path"), value)
        })
        .collect()
}
fn listed(changes: &[Change]) -> Vec<Listed> {
    changes
        .iter()
        .map(|c| {
            let value = c.new.as_ref().map(|new| tokens(&new.text()));
            (c.op.to_owned(), c.pointer.clone(), value)
        })
        .collect()
}
fn change(op: &str, pointer: &str, value: Option<&str>) -> Listed {
    (op.into(), pointer.into(), value.map(str::to_owned))
}

#[test]
fn merge_reports_the_changes_a_consumer_lists() {
    let ours = r##"{"openbindings":"0.2.0","schemas":{"T":{"type":"string"}},"operations":{
        "get":{"input":{"type":"string"},"output":{"$ref":"#/schemas/T"},
            "x-d":{"a/b":1,"m~n":2.0,"":[1,2],"gone":true,"same":1e2}}}}"##;
    let from = r##"{"openbindings":"0.2.0","operations":{
        "get":{"x-d":{"same":100.0,"m~n":2,"":[2,1],"a/b":10000000000000000000000001,"~1":null},
            "output":{"$ref":"#/schemas/T"},"input":{"type":"number"}},
        "put":{"x-n":1.50}},"schemas":{"T":{"type":"number"}}}"##;
    let files = Files::new(ours, from);
    let patch = printed(&files.merge(0));
    assert_eq!(
        patch,
        [
            change("replace", "/operations/get/input/type", Some(r#""number""#)),
            change(
                "replace",
                "/operations/get/x-d/a~1b",
                Some("10000000000000000000000001")
            ),
            change("replace", "/operations/get/x-d/", Some("[2,1]")),
            change("remove", "/operations/get/x-d/gone", None),
            change("add", "/operations/get/x-d/~01", Some("null")),
            change("add", "/operations/put", Some(r#"{"x-n":1.50}"#)),
            change("replace", "/schemas/T/type", Some(r#""number""#)),
        ]
    );
    let written = files.ours();
    let changes = drift(ours.as_bytes(), written.as_bytes()).unwrap();
    assert_eq!(listed(&changes), patch);

    // The result says what <from> says, in another layout and order.
    assert_eq!(printed(&files.merge(0)), []);
    assert_eq!(files.ours(), written);
    let changes = drift(written.as_bytes(), from.as_bytes()).unwrap();
    assert_eq!(listed(&changes), []);

    // One edit by hand since is the one change, and parts the two lists.
    let edited = Document::parse(&written)
        .unwrap()
        .set("/operations/put/x-n", &JsonValue::parse("1.51").unwrap())
        .unwrap();
    let changes = drift(&edited.as_bytes(), from.as_bytes()).unwrap();
    let back = change("replace", "/operations/put/x-n", Some("1.50"));
    assert_eq!(listed(&changes), [back]);
    let changes = drift(ours.as_bytes(), &edited.as_bytes()).unwrap();
    assert_ne!(listed(&changes), patch);
}

/// Past the limit both name the same change, and merge writes nothing.
#[test]
fn merge_and_a_consumer_refuse_at_the_same_change() {
    let name = "n".repeat(1 << 20);
    let document = |input: &str, n: u8| {
        let members: Vec<_> = (0..70).map(|i| format!(r#""k{i}":{n}"#)).collect();
        let members = members.join(",");
        format!(
            r#"{{"openbindings":"0.2.0","operations":{{"get":{{"input":{{"type":"{input}"}},"x-d":{{"{name}":{{{members}}}}}}}}}}}"#
        )
    };
    let (ours, from) = (document("string", 1), document("number", 2));
    let files = Files::new(&ours, &from);
    let out = files.merge(2);
    let Unlisted::TooLarge(refused) = drift(ours.as_bytes(), from.as_bytes()).unwrap_err() else {
        panic!("expected the limit")
    };
    // Compared without printing the name.
    assert!(refused.pointer == format!("/operations/get/x-d/{name}/k63"));
    let said = format!(
        "error: the differences exceed the 64 MiB report memory limit at {}. Compare fewer entries at a time\n",
        refused.pointer
    );
    assert!(out.stderr == said.as_bytes());
    assert!(out.stdout.is_empty());
    assert!(files.ours() == ours);
}
