//! The changes between two documents as merge's report prints them (R5):
//! `ob_compat` decides what they are, for merge and an in-process consumer
//! alike; the patch's layout and the words of a refusal are ob's.
use super::*;
use crate::json::Json;
use ob_compat::changes::{Change, MAX_RETAINED, TooLarge};
use openbindings::JsonValue;

pub(super) use ob_compat::changes::differences;

impl From<TooLarge> for Error {
    fn from(refused: TooLarge) -> Self {
        trouble(format!(
            "the differences exceed the {} MiB report memory limit at {}. Compare fewer entries at a time",
            MAX_RETAINED >> 20,
            text::visible(&refused.pointer)
        ))
    }
}

fn operation(change: &Change, depth: usize) -> Json {
    let mut object = vec![
        ("op", Json::string(change.op)),
        ("path", Json::string(&change.pointer)),
    ];
    if let Some(new) = &change.new {
        object.push(("value", value(new, depth, "value")));
    }
    Json::Object(object)
}
/// A value copied from a document, laid out as every report ob prints lays
/// out its values (ob fmt's layout, two spaces a
/// level, every token as spelled), so a document's own indentation never
/// mixes with the report's (e2e4-dogfood F14, e2e4-contracts F9; STYLE
/// S12). `depth` is the depth of the member `name` it is the value of.
fn value(value: &JsonValue, depth: usize, name: &str) -> Json {
    let column = 2 * depth + name.len() + 4;
    crate::documents::report_value(value.view(), column, false)
}

/// The change as applied, as every edit's report records it: under the
/// report's `patch` member, so each operation's members are at depth 3.
pub(super) fn patch(changes: &[Change]) -> Json {
    Json::Array(changes.iter().map(|c| operation(c, 3)).collect())
}

#[cfg(test)]
#[test]
fn large_difference_reports_name_the_path_and_memory_bound() {
    let refused = TooLarge {
        pointer: "/schemas/A".into(),
    };
    let Error::Diagnostic(Status::Trouble, message) = refused.into() else {
        panic!("expected limit")
    };
    assert!(message.contains("64 MiB report memory limit at /schemas/A. Compare fewer entries"));
}

#[cfg(test)]
#[test]
fn a_refused_pointer_is_escaped_for_the_terminal() {
    let refused = TooLarge {
        pointer: "/x-a\u{1b}[31m\nhint: b".into(),
    };
    let Error::Diagnostic(_, message) = Error::from(refused) else {
        panic!("expected limit")
    };
    assert!(message.contains(r"at /x-a\u001b[31m\u000ahint: b. Compare"));
    assert!(!message.contains(['\u{1b}', '\n']));
}
