//! The guard compares normative rule evidence, independent of how many
//! explanatory findings the SDK retained. Examples are checked separately.
use super::*;
use crate::values::{Outcome, Side};
use openbindings::{ConformantDocument, Example, Operation};
use std::collections::HashMap;

pub(super) fn check(before: &Loaded, after: &Loaded) -> Result<()> {
    let old = before.validation.report();
    let new = after.validation.report();
    // As ruled (R3): an edit may not break a rule the document met. A rule
    // it did not meet, including one not applicable behind OBI-01, may gain
    // findings, each written with a warning.
    let broken: Vec<_> = new
        .evidence
        .iter()
        .filter(|&(&rule, &e)| old.evidence.get(rule) == Some(&Evidence::Met) && unmet(e))
        .map(|(&rule, &e)| (rule, e))
        .collect();
    let shown = findings::shown(after);
    if !broken.is_empty() {
        return Err(refusal(after, &broken, &shown));
    }
    let old_findings = findings::shown(before);
    let mut prior_counts = HashMap::new();
    for item in &old_findings {
        *prior_counts.entry(identity(item)).or_insert(0usize) += 1;
    }
    let mut err = io::stderr().lock();
    for item in shown.iter().filter(|s| unmet(s.finding.status)) {
        if let Some(left) = prior_counts.get_mut(&identity(item))
            && *left > 0
        {
            *left -= 1;
            continue;
        }
        writeln!(err, "warning: {}", item.line(&after.name))?;
        for hint in hints(item) {
            writeln!(err, "hint: {hint}")?;
        }
    }
    if new.findings_truncated {
        writeln!(
            err,
            "warning: the SDK reached its diagnostic limit; additional findings may be omitted"
        )?;
    }
    drop(err);
    if let (Some(old), Some(new)) = (
        before.validation.conformant(),
        after.validation.conformant(),
    ) {
        examples(&old, &new)?;
    }
    Ok(())
}
fn refusal(after: &Loaded, broken: &[(&str, Evidence)], shown: &[findings::Shown<'_>]) -> Error {
    let named = |evidence: Evidence| {
        broken
            .iter()
            .filter(move |(_, e)| *e == evidence)
            .map(|(rule, _)| *rule)
            .collect::<Vec<_>>()
    };
    let mut effects = Vec::new();
    match named(Evidence::Violated).as_slice() {
        [] => {}
        [rule] => effects.push(format!("introduces a violation of {rule}")),
        rules => effects.push(format!("introduces violations of {}", rules.join(", "))),
    }
    let undecided = named(Evidence::Inconclusive);
    if !undecided.is_empty() {
        effects.push(format!("leaves {} undecided", undecided.join(", ")));
    }
    let met = if broken.len() == 1 {
        "a rule the document met"
    } else {
        "rules the document met"
    };
    let mut message = format!(
        "the patch {}, {met}, so nothing was written",
        effects.join(" and ")
    );
    for item in shown
        .iter()
        .filter(|s| unmet(s.finding.status) && broken.iter().any(|(r, _)| *r == s.finding.rule))
    {
        message.push_str("\n  ");
        message.push_str(&item.line(&after.name));
        for hint in hints(item) {
            message.push_str(&format!("\nhint: {hint}"));
        }
    }
    Error::refused(message)
}

/// Evidence that a rule does not hold, or could not be shown to.
fn unmet(evidence: Evidence) -> bool {
    matches!(evidence, Evidence::Violated | Evidence::Inconclusive)
}

/// The alias hint (R3) and, for a field the specification does not define,
/// the extension a field of the author's own would be.
fn hints(item: &findings::Shown<'_>) -> Vec<String> {
    let mut hints: Vec<_> = item.hint.iter().map(|h| h.message.clone()).collect();
    if item.finding.keyword == Some("additionalProperties")
        && let Some(p) = item
            .place
            .as_ref()
            .and_then(|p| p.pointer.as_ref())
            .and_then(|p| p.as_str())
        && let Some((prefix, field)) = p.rsplit_once('/')
    {
        hints.push(format!(
            "a field of your own is an extension, named with x- (spec §12), such as {}",
            text::visible(&format!("{prefix}/x-{field}"))
        ));
    }
    hints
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

#[cfg(test)]
mod tests {
    use super::*;

    fn loaded(text: &str) -> Loaded {
        obi::Versioned::from_bytes(text.as_bytes().to_vec())
            .loaded("doc")
            .ok()
            .expect("a 0.2 document")
    }

    #[test]
    fn a_met_rule_that_can_no_longer_be_decided_refuses() {
        let before = loaded(r#"{"openbindings":"0.2.0","operations":{}}"#);
        // Past the SDK's nesting limit every rule is undecided.
        let deep = format!(
            r#"{{"openbindings":"0.2.0","operations":{{}},"x-d":{}0{}}}"#,
            "[".repeat(10_001),
            "]".repeat(10_001)
        );
        let after = loaded(&deep);
        assert_eq!(
            after.validation.report().evidence["OBI-02"],
            Evidence::Inconclusive
        );
        let Err(Error::Command(status, message)) = check(&before, &after) else {
            panic!("an undecided rule the document met was written");
        };
        assert_eq!(status, Status::Refused);
        assert!(
            message.starts_with("the patch leaves OBI-01, OBI-02,")
                && message.contains(" undecided, rules the document met, so nothing was written"),
            "{message}"
        );
    }
}
