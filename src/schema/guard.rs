use super::{Error, Result, edit::Change, schema_path};
use crate::{
    findings,
    obi::Loaded,
    text,
    values::{Outcome, Side},
};
use openbindings::{ConformantDocument, Evidence, Finding};
use std::collections::{BTreeSet, HashSet};

pub(super) fn check(before: &Loaded, change: &Change) -> Result<Vec<String>> {
    let after = Loaded {
        name: before.name.clone(),
        text: change.doc.as_bytes().into(),
        validation: change
            .doc
            .validate()
            .map_err(|_| Error::refused("the edit changed the declared OpenBindings version"))?,
    };
    let old = before.validation.report();
    let new = after.validation.report();
    let newly_broken = new
        .evidence
        .iter()
        .filter(|(r, e)| {
            **e == Evidence::Violated && old.evidence.get(*r) != Some(&Evidence::Violated)
        })
        .map(|(r, _)| *r)
        .collect::<BTreeSet<_>>();
    if !newly_broken.is_empty() {
        // The same words as ob patch's guard and the draft's sessions.
        let rules: Vec<_> = newly_broken.iter().copied().collect();
        let message = if let [rule] = rules[..] {
            let state = if old.evidence.get(rule) == Some(&Evidence::Met) {
                "met"
            } else {
                "did not already violate"
            };
            format!(
                "the edit introduces a violation of {rule}, a rule the document {state}, so nothing was written"
            )
        } else {
            format!(
                "the edit introduces violations of {}, rules the document did not already violate, so nothing was written",
                rules.join(", ")
            )
        };
        let mut error = Error::refused(message);
        for shown in findings::shown(&after).iter().filter(|s| {
            newly_broken.contains(s.finding.rule) && s.finding.status == Evidence::Violated
        }) {
            error
                .lines
                .push(format!("  {}", line(shown, &after.name, change)));
            if let Some(hint) = &shown.hint {
                error.lines.push(format!("hint: {}", hint.message));
            }
        }
        return Err(error);
    }
    let mut warnings = Vec::new();
    if new.findings.iter().any(|f| f.status == Evidence::Violated) {
        let moved = change
            .renamed
            .as_ref()
            .map(|(old, new)| (schema_path(old), schema_path(new)));
        let known: HashSet<_> = old
            .findings
            .iter()
            .map(|f| signature(f, moved.as_ref()))
            .collect();
        for shown in findings::shown(&after) {
            if shown.finding.status == Evidence::Violated
                && !known.contains(&signature(shown.finding, None))
            {
                warnings.push(format!("warning: {}", line(&shown, &after.name, change)));
                if let Some(hint) = shown.hint {
                    warnings.push(format!("hint: {}", hint.message));
                }
            }
        }
    }
    if let (Some(old), Some(new)) = (
        before.validation.conformant(),
        after.validation.conformant(),
    ) {
        warn_examples(&old, &new, &mut warnings);
    }
    Ok(warnings)
}

/// A finding inside a schema the edit embeds has no line in a file on disk.
/// It is placed in the schema fetched, at a pointer from that schema's root.
fn line(shown: &findings::Shown<'_>, document: &str, change: &Change) -> String {
    let pointer = shown
        .place
        .as_ref()
        .and_then(|place| place.pointer.as_ref())
        .map(ToString::to_string)
        .unwrap_or_default();
    for (key, uri) in &change.fetched {
        let Some(inside) = pointer
            .strip_prefix(&schema_path(key))
            .filter(|rest| rest.is_empty() || rest.starts_with('/'))
        else {
            continue;
        };
        return format!(
            "in the schema fetched from {}: {}: {} (at {})",
            text::visible(uri),
            shown.finding.rule,
            shown.message,
            text::visible(if inside.is_empty() { "/" } else { inside })
        );
    }
    shown.line(document)
}

fn signature(
    f: &Finding,
    renamed: Option<&(String, String)>,
) -> (
    &'static str,
    &'static str,
    Option<&'static str>,
    String,
    String,
) {
    let mut path = f
        .location
        .as_ref()
        .and_then(|at| at.pointer.as_ref())
        .map(ToString::to_string)
        .unwrap_or_default();
    if let Some((old, new)) = renamed
        && let Some(suffix) = path.strip_prefix(old)
        && (suffix.is_empty() || suffix.starts_with('/'))
    {
        path = format!("{new}{suffix}");
    }
    // Fixed-schema required-member findings can share rule, keyword and path.
    let details = f
        .details
        .as_ref()
        .and_then(|d| serde_json::to_string(d).ok())
        .unwrap_or_default();
    (f.rule, f.code, f.keyword, path, details)
}

fn warn_examples(old: &ConformantDocument, new: &ConformantDocument, warnings: &mut Vec<String>) {
    for op in new.operations() {
        let Some(examples) = op.examples() else {
            continue;
        };
        let Some(prior) = old.operation(op.key()) else {
            continue;
        };
        for side in ["input", "output"] {
            let values = examples.iter().filter_map(|example| {
                let v = if side == "input" {
                    example.input()
                } else {
                    example.output()
                }?;
                Some((example.key(), v))
            });
            let mut prepared = None;
            let mut previous = None;
            for (key, value) in values {
                let now = prepared.get_or_insert_with(|| {
                    if side == "input" {
                        Side::input(&op)
                    } else {
                        Side::output(&op)
                    }
                });
                if !now.fails(&value) {
                    continue;
                }
                let was = previous.get_or_insert_with(|| {
                    if side == "input" {
                        Side::input(&prior)
                    } else {
                        Side::output(&prior)
                    }
                });
                if matches!(was.check(&value, old), Outcome::Satisfies)
                    && let Outcome::Fails(problems) = now.check(&value, new)
                {
                    let mut line = format!(
                        "warning: example {} of {}: its {side} now fails the {side} schema",
                        text::visible(key),
                        text::visible(op.key())
                    );
                    if let Some(p) = problems.first() {
                        line.push_str(&format!(" at {}: {}", text::at(&p.pointer), p.message));
                    }
                    warnings.push(line);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openbindings::JsonValue;
    #[test]
    fn a_previously_satisfying_example_gets_a_located_warning_without_refusal() {
        let bytes=br##"{"openbindings":"0.2.0","operations":{"op":{"input":{"$ref":"#/schemas/Slot"},"examples":{"e":{"input":"old"}}}},"schemas":{"Slot":{"const":"old"}}}"##;
        let original = crate::obi::Versioned::from_bytes(bytes.to_vec())
            .loaded("draft.obi")
            .unwrap_or_else(|e| panic!("{}", e.text()));
        let doc = original.validation.document().unwrap();
        let after = doc
            .set("/schemas/Slot", &JsonValue::boolean(false))
            .unwrap();
        let warnings = check(&original, &Change::new(after)).unwrap();
        assert_eq!(warnings.len(), 1);
        assert!(
            warnings[0].contains("example e of op: its input now fails the input schema at /:")
        );
        let after = doc.set("/schemas/Slot", &JsonValue::boolean(true)).unwrap();
        assert!(check(&original, &Change::new(after)).unwrap().is_empty());
    }
}
