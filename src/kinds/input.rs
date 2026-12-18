//! Whether an operation's declared input can be what a binding's target
//! takes. No interface carries the question: ob asks it of a built-in kind
//! that can say what its targets take, so a binding no call can use is
//! caught when it is added or validated rather than at its first call.

use openbindings::JsonRef;
use std::borrow::Cow;

/// What a binding's target takes as the operation's input value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Takes {
    /// The JSON types it takes, spelled as JSON Schema's `type` spells them.
    pub types: Vec<String>,
    /// How the value reaches the target, in ob's words: `the path
    /// parameter id itself`.
    pub what: String,
}

/// An operation whose declared input admits no value its binding's target
/// takes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputMismatch {
    pub operation: String,
    /// What the target takes, in words: `a string as its input (the path
    /// parameter id itself)`.
    pub takes: String,
    /// The JSON types the operation's input schema declares, in words.
    pub declared: String,
}

impl InputMismatch {
    /// The sentence about `subject`, such as `the target`, in ob's words:
    /// lowercase, no final period.
    pub fn sentence(&self, subject: &str) -> String {
        format!(
            "{subject} takes {}, but operation {}'s input is {}, so no input satisfies both",
            self.takes, self.operation, self.declared
        )
    }
}

/// The mismatch between `takes` and the input schema `document` declares
/// for `operation`, when both say which JSON types they admit and none is
/// shared.
pub(super) fn mismatch(
    takes: Takes,
    document: JsonRef<'_>,
    operation: &str,
) -> Option<InputMismatch> {
    let input = document.get("operations")?.get(operation)?.get("input")?;
    let declared = declared_types(input, document, &|r| r.strip_prefix('#').map(str::to_owned))?;
    let shared = declared.iter().any(|a| {
        takes.types.iter().any(|b| {
            a == b
                || matches!(
                    (a.as_str(), b.as_str()),
                    ("integer", "number") | ("number", "integer")
                )
        })
    });
    (!shared).then(|| InputMismatch {
        operation: operation.to_owned(),
        takes: format!("{} as its input ({})", words(&takes.types), takes.what),
        declared: words(&declared),
    })
}

/// How far `$ref` and `allOf` are followed to find a schema's types.
const DEPTH: usize = 8;

/// The JSON types `schema` admits, by its `type`, following a `$ref` that
/// `pointer` maps to a JSON Pointer into `root`, or the first `allOf`
/// member that says. None when the schema does not say.
pub(super) fn declared_types(
    schema: JsonRef<'_>,
    root: JsonRef<'_>,
    pointer: &dyn Fn(&str) -> Option<String>,
) -> Option<Vec<String>> {
    declared(schema, root, pointer, DEPTH)
}

fn declared(
    schema: JsonRef<'_>,
    root: JsonRef<'_>,
    pointer: &dyn Fn(&str) -> Option<String>,
    depth: usize,
) -> Option<Vec<String>> {
    let depth = depth.checked_sub(1)?;
    if let Some(ty) = schema.get("type") {
        return match ty.as_str() {
            Some(t) => Some(vec![t.into_owned()]),
            None => ty
                .elements()?
                .map(|t| t.as_str().map(Cow::into_owned))
                .collect::<Option<Vec<_>>>()
                .filter(|types| !types.is_empty()),
        };
    }
    if let Some(target) = schema.get("$ref").and_then(|r| r.as_str()) {
        let target = root.at_pointer(&pointer(&target)?.parse().ok()?)?;
        return declared(target, root, pointer, depth);
    }
    schema
        .get("allOf")?
        .elements()?
        .find_map(|member| declared(member, root, pointer, depth))
}

/// JSON types in words: `a string`, `an integer or null`.
fn words(types: &[String]) -> String {
    let word = |t: &str| match t {
        "object" | "array" | "integer" => format!("an {t}"),
        "null" => "null".to_owned(),
        _ => format!("a {t}"),
    };
    match types.split_last() {
        Some((last, [])) => word(last),
        Some((last, rest)) => format!(
            "{} or {}",
            rest.iter().map(|t| word(t)).collect::<Vec<_>>().join(", "),
            word(last)
        ),
        None => "nothing".to_owned(),
    }
}
