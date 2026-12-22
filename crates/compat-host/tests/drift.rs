//! What an embedder learns of another revision of a document it holds, with
//! nothing of ob's binary or clap in this package's graph.
use ob_compat_host::{Document as Operand, Refused, Unadmitted, Unlisted, answer, drift};
use openbindings::{Conformance, Document, Edit};

/// The changes, each value as its own token, once the SDK's editor has shown
/// that they make `offered` of `held`.
fn listed(held: &str, offered: &str) -> Vec<(&'static str, String, Option<String>)> {
    let changes = drift(held.as_bytes(), offered.as_bytes()).unwrap();
    let edits: Vec<_> = changes
        .iter()
        .map(|change| match &change.new {
            Some(new) => Edit::set_at(&change.pointer, new.clone()),
            None => Edit::remove_at(&change.pointer),
        })
        .collect();
    let made = Document::parse(held).unwrap().edit(&edits).unwrap();
    let offered = Document::parse(offered).unwrap();
    assert_eq!(made.value().semantic_eq(offered.value()), Some(true));
    changes
        .into_iter()
        .map(|c| (c.op, c.pointer, c.new.map(|new| new.text().into_owned())))
        .collect()
}
fn change(
    op: &'static str,
    pointer: &str,
    new: Option<&str>,
) -> (&'static str, String, Option<String>) {
    (op, pointer.to_owned(), new.map(str::to_owned))
}
/// A document whose `x-d` holds `members`.
fn data(members: &str) -> String {
    format!(r#"{{"openbindings":"0.2.0","operations":{{}},"x-d":{{{members}}}}}"#)
}

#[test]
fn revisions_that_differ_only_as_text_have_no_changes() {
    let held =
        r#"{"openbindings":"0.2.0","operations":{"get":{"x-n":1e2,"x-s":"A/"}},"x-l":[1.0,{}]}"#;
    let offered = r#" { "x-l" : [ 1, { } ],
        "operations": {"get": {"x-s": "A\/", "x-n": 100.0}},
        "openbindings": "0.2.0" }
"#;
    assert_eq!(listed(held, offered), []);
}

#[test]
fn own_fields_come_first_and_then_the_maps_in_the_specifications_order() {
    let held = r#"{"openbindings":"0.2.0","schemas":{"S":{"type":"string"}},
        "bindings":{"b":{"operation":"get","source":"s"}},"sources":{"s":{"kind":"k"}},
        "operations":{"get":{},"old":{}},"x-z":1,"x-a":1}"#;
    let offered = r#"{"openbindings":"0.2.0","version":"2","x-z":2,
        "schemas":{"S":{"type":"number"}},"dependencies":{"d":{"operation":"get"}},
        "bindings":{"b":{"operation":"get","source":"s","x-n":1}},"sources":{"s":{"kind":"q"}},
        "operations":{"new":{},"get":{}}}"#;
    assert_eq!(
        listed(held, offered),
        [
            change("replace", "/x-z", Some("2")),
            change("remove", "/x-a", None),
            change("add", "/version", Some(r#""2""#)),
            change("remove", "/operations/old", None),
            change("add", "/operations/new", Some("{}")),
            change("replace", "/sources/s/kind", Some(r#""q""#)),
            change("add", "/bindings/b/x-n", Some("1")),
            change("add", "/dependencies", Some(r#"{"d":{"operation":"get"}}"#)),
            change("replace", "/schemas/S/type", Some(r#""number""#)),
        ]
    );
}

#[test]
fn names_are_escaped_as_pointers_and_an_array_changes_whole() {
    let held = data(r#""a/b":1,"m~n":1,"~1":1,"":1,"é \"q\"":1,"list":[1,{"k":1}]"#);
    let offered = data(r#""a/b":2,"m~n":2,"~1":2,"":2,"é \"q\"":2,"list":[1,{"k":2}]"#);
    assert_eq!(
        listed(&held, &offered),
        [
            change("replace", "/x-d/a~1b", Some("2")),
            change("replace", "/x-d/m~0n", Some("2")),
            change("replace", "/x-d/~01", Some("2")),
            change("replace", "/x-d/", Some("2")),
            change("replace", "/x-d/é \"q\"", Some("2")),
            change("replace", "/x-d/list", Some(r#"[1,{"k":2}]"#)),
        ]
    );
}

/// Numbers no double tells apart, or holds.
#[test]
fn numbers_are_compared_exactly_and_keep_their_spelling() {
    let held = data(r#""i":9007199254740992,"f":0.1,"e":1e999"#);
    let offered = data(r#""i":9007199254740993,"f":0.10000000000000000000010,"e":1.00e999"#);
    assert_eq!(
        listed(&held, &offered),
        [
            change("replace", "/x-d/i", Some("9007199254740993")),
            change("replace", "/x-d/f", Some("0.10000000000000000000010")),
        ]
    );
}

/// Each document ob's ordinary reader would not admit, and why.
fn unadmitted() -> [(String, Unadmitted); 4] {
    let deep = format!(r#""n":{}{}"#, "[".repeat(10_001), "]".repeat(10_001));
    let declared = "9.0.0".to_owned();
    [
        (
            data("").replace("0.2.0", &declared),
            Unadmitted::Unsupported { declared },
        ),
        ("{".into(), Unadmitted::Malformed),
        (
            r#"{"openbindings":"0.2.0"}"#.into(),
            Unadmitted::NotConformant(Conformance::NonConformant),
        ),
        (
            data(&deep),
            Unadmitted::NotConformant(Conformance::Undetermined),
        ),
    ]
}

#[test]
fn a_revision_not_admitted_is_named_with_the_reason() {
    let good = data("");
    let refused =
        |held: &str, offered: &str| drift(held.as_bytes(), offered.as_bytes()).unwrap_err();
    for (text, why) in unadmitted() {
        assert_eq!(refused(&text, &good), Unlisted::Held(why.clone()));
        assert_eq!(refused(&good, &text), Unlisted::Offered(why.clone()));
        assert_eq!(refused(&text, "{"), Unlisted::Held(why));
    }
}

/// `answer` admits by the same rule, and counts malformed as non-conformant.
#[test]
fn an_answer_is_refused_for_the_same_reasons() {
    let good = data("");
    for (text, why) in unadmitted() {
        let refused = |document| match why.clone() {
            Unadmitted::Unsupported { declared } => Refused::Unsupported { document, declared },
            Unadmitted::Malformed => Refused::NotConformant {
                document,
                conclusion: Conformance::NonConformant,
            },
            Unadmitted::NotConformant(conclusion) => Refused::NotConformant {
                document,
                conclusion,
            },
        };
        let answer = |candidate: &str, declaring: &str| {
            answer(candidate.as_bytes(), declaring.as_bytes(), "d").err()
        };
        assert_eq!(answer(&text, &good), Some(refused(Operand::Candidate)));
        assert_eq!(answer(&good, &text), Some(refused(Operand::Declaring)));
    }
}

/// A name of 1 MiB over 63 changes stays within the 64 MiB, and over 64
/// passes it at the last.
#[test]
fn a_list_past_the_limit_is_refused_at_the_change_that_passes_it() {
    let name = "n".repeat(1 << 20);
    let revision = |count: usize, n: u8| {
        let members: Vec<_> = (0..count).map(|i| format!(r#""k{i}":{n}"#)).collect();
        data(&format!(r#""{name}":{{{}}}"#, members.join(",")))
    };
    let drift = |count| drift(revision(count, 1).as_bytes(), revision(count, 2).as_bytes());
    assert_eq!(drift(63).unwrap().len(), 63);
    let Unlisted::TooLarge(refused) = drift(64).unwrap_err() else {
        panic!("expected the limit")
    };
    assert!(refused.pointer == format!("/x-d/{name}/k63"));
}
