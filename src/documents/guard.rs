//! The guard compares normative rule evidence, independent of how many
//! explanatory findings the SDK retained. Examples are checked separately.
use super::*;
use crate::values::{Outcome, Side};
use openbindings::{ConformantDocument, Example, Operation};
use std::collections::HashMap;

pub(super) fn check(before: &Loaded, after: &Loaded) -> Result<()> {
    let old = before.validation.report();
    let new = after.validation.report();
    let introduced: Vec<_> = new
        .evidence
        .iter()
        .filter_map(|(&rule, &e)| {
            (e == Evidence::Violated && old.evidence.get(rule) != Some(&Evidence::Violated))
                .then_some(rule)
        })
        .collect();
    let shown = findings::shown(after);
    if !introduced.is_empty() {
        return Err(refusal(before, after, &introduced, &shown));
    }
    let old_findings = findings::shown(before);
    let mut prior_counts = HashMap::new();
    for item in &old_findings {
        *prior_counts.entry(identity(item)).or_insert(0usize) += 1;
    }
    for item in shown
        .iter()
        .filter(|s| s.finding.status == Evidence::Violated)
    {
        if let Some(left) = prior_counts.get_mut(&identity(item))
            && *left > 0
        {
            *left -= 1;
            continue;
        }
        writeln!(io::stderr().lock(), "warning: {}", item.line(&after.name))?;
        if let Some(hint) = &item.hint {
            writeln!(io::stderr().lock(), "hint: {}", hint.message)?;
        }
    }
    if new.findings_truncated {
        writeln!(
            io::stderr().lock(),
            "warning: the SDK reached its diagnostic limit; additional findings may be omitted"
        )?;
    }
    if let (Some(old), Some(new)) = (
        before.validation.conformant(),
        after.validation.conformant(),
    ) {
        examples(&old, &new)?;
    }
    Ok(())
}
fn refusal(
    before: &Loaded,
    after: &Loaded,
    introduced: &[&str],
    shown: &[findings::Shown<'_>],
) -> Error {
    let old = before.validation.report();
    let mut message = if let [rule] = introduced {
        let state = if old.evidence[rule] == Evidence::Met {
            "met"
        } else {
            "did not already violate"
        };
        format!(
            "the patch introduces a violation of {rule}, a rule the document {state}, so nothing was written"
        )
    } else {
        format!(
            "the patch introduces violations of {}, rules the document did not already violate, so nothing was written",
            introduced.join(", ")
        )
    };
    for item in shown
        .iter()
        .filter(|s| introduced.contains(&s.finding.rule) && s.finding.status == Evidence::Violated)
    {
        message.push_str("\n  ");
        message.push_str(&item.line(&after.name));
        if let Some(hint) = &item.hint {
            message.push_str(&format!("\nhint: {}", hint.message));
        }
        if item.finding.keyword == Some("additionalProperties")
            && let Some(p) = item
                .place
                .as_ref()
                .and_then(|p| p.pointer.as_ref())
                .and_then(|p| p.as_str())
            && let Some((prefix, field)) = p.rsplit_once('/')
        {
            message.push_str(&format!(
                "\nhint: a field of your own is an extension, named with x- (spec §12), such as {}",
                text::visible(&format!("{prefix}/x-{field}"))
            ));
        }
    }
    Error::refused(message)
}

fn identity<'a>(
    s: &'a findings::Shown<'a>,
) -> (
    &'static str,
    &'static str,
    Option<&'static str>,
    Option<&'a openbindings::Pointer>,
    &'a str,
) {
    (
        s.finding.rule,
        s.finding.code,
        s.finding.keyword,
        s.place.as_ref().and_then(|p| p.pointer.as_ref()),
        &s.message,
    )
}

fn examples(old: &ConformantDocument, new: &ConformantDocument) -> Result<()> {
    for op in new.operations() {
        let Some(examples) = op.examples().filter(|items| !items.is_empty()) else {
            continue;
        };
        let Some(prior) = old.operation(op.key()) else {
            continue;
        };
        for side in ["input", "output"] {
            example_side((old, &prior), (new, &op), &examples, side)?;
        }
    }
    Ok(())
}
fn example_side(
    (old, prior): (&ConformantDocument, &Operation),
    (new, op): (&ConformantDocument, &Operation),
    examples: &[Example],
    name: &str,
) -> Result<()> {
    let prepare: fn(&Operation) -> Side = if name == "input" {
        Side::input
    } else {
        Side::output
    };
    let value: fn(&Example) -> Option<JsonValue> = if name == "input" {
        Example::input
    } else {
        Example::output
    };
    let mut new_side = None;
    let mut old_side = None;
    for ex in examples {
        let Some(now) = value(ex) else { continue };
        let side = new_side.get_or_insert_with(|| prepare(op));
        if !side.fails(&now) {
            continue;
        }
        let Some(was) = prior.example(ex.key()).and_then(|ex| value(&ex)) else {
            continue;
        };
        if !matches!(
            old_side
                .get_or_insert_with(|| prepare(prior))
                .check(&was, old),
            Outcome::Satisfies
        ) {
            continue;
        }
        let cause = if now.semantic_eq(&was) == Some(true) {
            format!(
                "the patch changed the schema for its {name} value, which now fails the {name} schema"
            )
        } else {
            format!("the patch changed its {name} value, which now fails the {name} schema")
        };
        let mut err = io::stderr().lock();
        writeln!(
            err,
            "warning: example {} of {}: {cause}",
            text::visible(ex.key()),
            text::visible(op.key())
        )?;
        if let Outcome::Fails(problems) = side.check(&now, new) {
            for p in problems {
                writeln!(
                    err,
                    "  at {}: {}: {}",
                    text::at(&p.pointer),
                    p.code,
                    p.message
                )?;
            }
        }
    }
    Ok(())
}
