//! The guard (R3), which every command that changes a document applies
//! before it writes. It compares normative rule evidence, independent of how
//! many explanatory findings the SDK retained: an edit may not break a rule
//! the document met, so a rule met before that is violated or undecided
//! after refuses the edit (exit 3), naming the rules and the findings that
//! caused it. Every other new finding is written, with a warning in
//! validate's format. Examples are author claims, checked apart: one that
//! satisfied its schema before and fails after gets a warning, never a
//! refusal, and only where both documents conform (§10).
use super::*;
use crate::values::{Outcome, Side};
use openbindings::{ConformantDocument, Example, Operation};
use std::collections::HashMap;

/// The line for a finding the edit wrote outside the document's own text.
type Locate<'a> = &'a dyn Fn(&findings::Shown<'_>) -> Option<String>;

/// One edit command's change, as the guard needs to know it.
pub(crate) struct Guard<'a> {
    /// What messages call the change: the command that makes it, such as
    /// "pull" or "bundle", since "edit" is the word for what a person does
    /// in an editor ('ob help documents').
    noun: &'static str,
    /// The line for a finding the edit wrote outside the document's own
    /// text, such as inside a schema it fetched.
    locate: Option<Locate<'a>>,
}

impl<'a> Guard<'a> {
    /// ob merge judges rules itself, since both its documents conform, and
    /// asks the guard only for its example warnings.
    pub(crate) fn merge() -> Self {
        Self::named("merge")
    }
    /// The guard of the command `noun` names, as its messages call it:
    /// "pull", "source add" or "bundle".
    pub(crate) fn named(noun: &'static str) -> Self {
        Self { noun, locate: None }
    }
    #[must_use]
    pub(crate) fn locate(mut self, locate: Locate<'a>) -> Self {
        self.locate = Some(locate);
        self
    }

    /// Judge `doc`, the edit of `before`. Ok holds the warnings to give once
    /// the edit is written.
    pub(crate) fn check(&self, before: &Loaded, doc: &Document) -> Result<Vec<Warning>> {
        self.check_validated(before, doc)
            .map(|(warnings, _)| warnings)
    }

    /// Also return the conformant document for callers that need it after the guard.
    pub(crate) fn check_validated(
        &self,
        before: &Loaded,
        doc: &Document,
    ) -> Result<(Vec<Warning>, Option<ConformantDocument>)> {
        // Every edit refuses a document that declares no version, whichever
        // command composed the change (e2e2-newcomer).
        let argument = if before.name == "<stdin>" {
            "-"
        } else {
            &before.name
        };
        require_version(before, argument, "nothing was written")?;
        let validation = doc.validate().map_err(|refusal| {
            crate::obi::Problem::new(
                crate::exit::Status::Refused,
                "ERR_UNSUPPORTED_VERSION",
                format!(
                    "the {} would declare OpenBindings {}, outside the {} line this ob reads, so nothing was written",
                    self.noun,
                    text::visible(refusal.declared()), refusal.supported_line
                ),
            )
            .hint("ob help documents says which versions this ob reads".to_owned())
        })?;
        let after = Loaded {
            name: before.name.clone(),
            text: doc.as_bytes().into(),
            validation,
            within: None,
            origin: None,
            by: None,
        };
        let warnings = self.judge(before, &after)?;
        Ok((warnings, after.validation.conformant()))
    }

    fn judge(&self, before: &Loaded, after: &Loaded) -> Result<Vec<Warning>> {
        let old = before.validation.report();
        let new = after.validation.report();
        // As ruled (R3): an edit may not break a rule the document met. A
        // rule it did not meet, including one not applicable behind OBI-01,
        // may gain findings, each written with a warning.
        let broken: Vec<_> = new
            .rules
            .iter()
            .filter(|&(&rule, &e)| old.rules.get(rule) == Some(&RuleStatus::Met) && unmet(e))
            .map(|(&rule, &e)| (rule, e))
            .collect();
        let shown = findings::shown(after);
        if !broken.is_empty() {
            return Err(self.refusal(before, after, &broken, &shown));
        }
        let earlier = findings::shown(before);
        let mut prior = HashMap::new();
        for item in &earlier {
            *prior.entry(identity(item)).or_insert(0usize) += 1;
        }
        let mut warnings = Vec::new();
        let mut hinted = Hinted::new(before);
        for item in shown.iter().filter(|s| unmet(s.finding.status)) {
            if let Some(left) = prior.get_mut(&identity(item))
                && *left > 0
            {
                *left -= 1;
                continue;
            }
            let warning = Warning::new(self.line(item, &text::name(&after.name)));
            warnings.push(warning.hints(hinted.new_hints(item)));
        }
        if new.findings_truncated {
            warnings.push(
                Warning::new(format!(
                    "the SDK retained at most {} findings",
                    crate::findings::grouped(
                        openbindings::ValidationLimits::default().max_findings
                    )
                ))
                .hints(vec![format!(
                    "run ob validate {} to list the findings",
                    text::hint_document(&after.name)
                )]),
            );
        }
        if let (Some(old), Some(new)) = (
            before.validation.conformant(),
            after.validation.conformant(),
        ) {
            self.examples(&old, (&new, &text::name(&after.name)), &mut warnings);
        }
        Ok(warnings)
    }

    fn refusal(
        &self,
        before: &Loaded,
        after: &Loaded,
        broken: &[(&str, RuleStatus)],
        shown: &[findings::Shown<'_>],
    ) -> Error {
        let named = |evidence: RuleStatus| {
            broken
                .iter()
                .filter(move |(_, e)| *e == evidence)
                .map(|(rule, _)| *rule)
                .collect::<Vec<_>>()
        };
        let mut effects = Vec::new();
        match named(RuleStatus::Violated).as_slice() {
            [] => {}
            [rule] => effects.push(format!("introduces a violation of {rule}")),
            rules => effects.push(format!("introduces violations of {}", rules.join(", "))),
        }
        let undecided = named(RuleStatus::Inconclusive);
        if !undecided.is_empty() {
            effects.push(format!("leaves {} undecided", undecided.join(", ")));
        }
        let met = if broken.len() == 1 {
            "a rule the document met"
        } else {
            "rules the document met"
        };
        let mut message = format!(
            "the {} {}, {met}, so nothing was written",
            self.noun,
            effects.join(" and ")
        );
        for (line, hints) in self.findings(before, after, shown, |rule| {
            broken.iter().any(|(r, _)| *r == rule)
        }) {
            message.push_str("\n  ");
            message.push_str(&line);
            for hint in hints {
                message.push_str(&format!("\nhint: {hint}"));
            }
        }
        if self.noun == "bundle" && !message.contains("\nhint:") {
            message.push_str("\nhint: ask the publisher to correct the schema at the reported URI, or point the reference at a valid schema and run ob bundle again");
        }
        Error::refused(message)
    }

    /// The findings that refuse `after`, a result of changing the
    /// conformant document `before` that another judged, such as the SDK a
    /// pull's, each as a refusal of the guard's own lists it: its line, and
    /// the hints that explain it.
    pub(crate) fn refused(&self, before: &Loaded, after: &Loaded) -> Vec<(String, Vec<String>)> {
        self.findings(before, after, &findings::shown(after), |_| true)
    }

    fn findings(
        &self,
        before: &Loaded,
        after: &Loaded,
        shown: &[findings::Shown<'_>],
        broken: impl Fn(&str) -> bool,
    ) -> Vec<(String, Vec<String>)> {
        let mut hinted = Hinted::new(before);
        shown
            .iter()
            .filter(|s| unmet(s.finding.status) && broken(s.finding.rule))
            .map(|item| {
                let line = self.refused_line(item, before, after);
                (line, hinted.new_hints(item))
            })
            .collect()
    }

    fn line(&self, item: &findings::Shown<'_>, document: &str) -> String {
        self.locate
            .and_then(|locate| locate(item))
            .unwrap_or_else(|| item.line(document))
    }

    /// A finding of a refused edit, whose result was never written: at its
    /// line and column in the document as it is, where the value it
    /// locates is there unchanged, such as a binding that names an
    /// operation the patch removed; otherwise in the result, by pointer
    /// alone, since no file holds the result's lines (e2e2-newcomer).
    fn refused_line(&self, item: &findings::Shown<'_>, before: &Loaded, after: &Loaded) -> String {
        if let Some(line) = self.locate.and_then(|locate| locate(item)) {
            return line;
        }
        let Some(pointer) = item.place.as_ref().and_then(|p| p.pointer.as_ref()) else {
            return item.line(&text::name(&after.name));
        };
        let now = after
            .validation
            .document()
            .and_then(|d| d.value().at_pointer(pointer));
        let was = before
            .validation
            .document()
            .zip(pointer.to_string().parse::<openbindings::Pointer>().ok())
            .and_then(|(d, p)| d.value().at_pointer(&p).map(|v| (v, p)));
        if let (Some(now), Some((was, p))) = (now, was)
            && now.text() == was.text()
        {
            let place = findings::Place::new(&before.text, &was.location());
            return format!(
                "{}:{}:{}: {}: {} (at {})",
                text::name(&before.name),
                place.line,
                place.column,
                item.finding.rule,
                item.message,
                text::at(&p)
            );
        }
        format!(
            "{} after the {}: {}: {} (at {})",
            text::name(&after.name),
            self.noun,
            item.finding.rule,
            item.message,
            text::at(pointer)
        )
    }

    /// The warnings for the examples a change of `old` into `new` makes
    /// fail, as [`Guard::check`] gives them: for ob merge, which judges
    /// rules itself. `name` is the document as given, or `<stdin>`.
    pub(crate) fn example_warnings(
        &self,
        old: &ConformantDocument,
        new: &ConformantDocument,
        name: &str,
    ) -> Vec<Warning> {
        let mut warnings = Vec::new();
        self.examples(old, (new, &text::name(name)), &mut warnings);
        warnings
    }

    /// The warnings for examples the edit makes fail; `name` is the edited
    /// document as a finding names it, where each problem is located.
    pub(crate) fn examples(
        &self,
        old: &ConformantDocument,
        (new, name): (&ConformantDocument, &str),
        warnings: &mut Vec<Warning>,
    ) {
        let operations: Vec<_> = new.operations().into_iter().collect();
        let values = ob_validate::verdict::example_values(&operations);
        for op in operations {
            let Some(examples) = op.examples().filter(|items| !items.is_empty()) else {
                continue;
            };
            // An operation the edit added has only new examples.
            let prior = old.operation(op.key());
            for side in ["input", "output"] {
                self.example_side(
                    (old, prior.as_ref()),
                    (new, &op, name),
                    (&examples, values),
                    side,
                    warnings,
                );
            }
        }
    }

    fn example_side(
        &self,
        (old, prior): (&ConformantDocument, Option<&Operation>),
        (new, op, document): (&ConformantDocument, &Operation, &str),
        (examples, values): (&[Example], usize),
        name: &str,
        warnings: &mut Vec<Warning>,
    ) {
        let prepare: fn(&Operation, usize) -> Side = if name == "input" {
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
            let side = new_side.get_or_insert_with(|| prepare(op, values));
            if !side.fails(&now) {
                continue;
            }
            // A value the edit added, in a new example or one that had none
            // on this side, is a claim the edit made: one that fails is
            // warned about at once, not first found by ob validate.
            let earlier = prior.and_then(|p| Some((p, value(&p.example(ex.key())?)?)));
            let Some((prior, was)) = earlier else {
                let warning = format!(
                    "example {} of {}: the {} added its {name} value, which fails the {name} schema",
                    text::visible(ex.key()),
                    text::visible(op.key()),
                    self.noun
                );
                warnings.push(failing(warning, side, &now, (new, document)));
                continue;
            };
            if !matches!(
                old_side
                    .get_or_insert_with(|| prepare(prior, values))
                    .check(&was, old),
                Outcome::Satisfies
            ) {
                continue;
            }
            let cause = if now.semantic_eq(&was) == Some(true) {
                format!(
                    "the {} changed the schema for its {name} value, which now fails the {name} schema",
                    self.noun
                )
            } else {
                format!(
                    "the {} changed its {name} value, which now fails the {name} schema",
                    self.noun
                )
            };
            let warning = format!(
                "example {} of {}: {cause}",
                text::visible(ex.key()),
                text::visible(op.key())
            );
            warnings.push(failing(warning, side, &now, (new, document)));
        }
    }
}

/// The warning `message` with why the value fails: each problem at its line
/// and column in the edited document and its place in the value, in the line
/// ob validate --examples prints for the same example (draft J14).
fn failing(
    message: String,
    side: &Side,
    value: &JsonValue,
    (doc, document): (&ConformantDocument, &str),
) -> Warning {
    let mut warning = Warning::new(message);
    if let Outcome::Fails { problems, .. } = side.check(value, doc) {
        for p in problems {
            warning.detail(p.line(Some(document)));
        }
    }
    warning
}

/// Evidence that a rule does not hold, or could not be shown to.
fn unmet(evidence: RuleStatus) -> bool {
    matches!(evidence, RuleStatus::Violated | RuleStatus::Inconclusive)
}

/// The hints a guard's findings take, each given once, after the first
/// finding it explains (STYLE S2, S6): one remedy for several findings is
/// one next step (e2e3-newcomer F9).
struct Hinted<'a> {
    /// The document before the edit.
    before: Option<&'a Document>,
    given: std::collections::HashSet<String>,
}

impl<'a> Hinted<'a> {
    fn new(before: &'a Loaded) -> Self {
        Self {
            before: before.validation.document(),
            given: std::collections::HashSet::new(),
        }
    }

    /// The hints for `item` not given yet.
    fn new_hints(&mut self, item: &findings::Shown<'_>) -> Vec<String> {
        hints(item, self.before)
            .into_iter()
            .filter(|hint| self.given.insert(hint.clone()))
            .collect()
    }
}

/// The hint ob validate gives the finding, the alias hint, where a misplaced
/// field belongs or the did-you-mean (findings::shown), unless the
/// did-you-mean is for a part the edit removed: a name left behind by a
/// deliberate removal is not a typo for a near one (e2e3-newcomer F9); then,
/// for a field the specification does not define, the extension a field of
/// the author's own would be.
fn hints(item: &findings::Shown<'_>, before: Option<&Document>) -> Vec<String> {
    let removed = item
        .suggestion
        .as_ref()
        .and_then(|s| s.lacks.as_ref())
        .is_some_and(|(map, key)| {
            before.is_some_and(|d| d.value().get(map).and_then(|m| m.get(key)).is_some())
        });
    let mut hints: Vec<_> = item
        .hint_message()
        .filter(|_| item.hint.is_some() || !removed)
        .map(str::to_owned)
        .into_iter()
        .collect();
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

/// A finding, by what it says and where.
fn identity<'s>(
    s: &'s findings::Shown<'s>,
) -> (
    &'static str,
    &'static str,
    Option<&'static str>,
    String,
    &'s str,
) {
    let pointer = s
        .place
        .as_ref()
        .and_then(|p| p.pointer.as_ref())
        .map(ToString::to_string)
        .unwrap_or_default();
    (
        s.finding.rule,
        s.finding.code,
        s.finding.keyword,
        pointer,
        &s.message,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::output::lines;

    fn loaded(text: &str) -> Loaded {
        obi::Versioned::from_bytes(text.as_bytes().to_vec())
            .loaded("doc")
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
        let Err(Error::Command(status, message)) = Guard::named("pull").judge(&before, &after)
        else {
            panic!("an undecided rule the document met was written");
        };
        assert_eq!(status, Status::Refused);
        assert!(
            message.starts_with("the pull leaves OBI-01, OBI-02,")
                && message.contains(" undecided, rules the document met, so nothing was written"),
            "{message}"
        );
    }

    // The documents review's m1, for every edit command: a rule the document
    // already broke is not "met", so more of it is written with a warning.
    #[test]
    fn a_rule_the_document_already_broke_gains_a_warning_not_a_refusal() {
        let before = loaded(r#"{"openbindings":"0.2.0","operations":{},"owner":1}"#);
        let after =
            Document::parse(r#"{"openbindings":"0.2.0","operations":{},"owner":1,"team":2}"#)
                .unwrap();
        assert_eq!(
            lines(&Guard::named("pull").check(&before, &after).unwrap()),
            [
                "warning: doc:1:51: OBI-02: \"team\" is not a field OpenBindings defines for the document (at /team)",
                "hint: a field of your own is an extension, named with x- (spec §12), such as /x-team",
            ]
        );
    }

    // Round two: an example the edit adds is a claim it makes, so one that
    // fails is warned about at once, its problems at their place in the value;
    // since round five's follow-up, at their line and column in the document
    // first, the line ob validate --examples prints for the same example.
    #[test]
    fn an_added_example_that_fails_warns_with_its_location() {
        let op = r#""input":{"type":"object","properties":{"n":{"type":"string"}},"additionalProperties":false}"#;
        let before = loaded(&format!(
            r#"{{"openbindings":"0.2.0","operations":{{"o":{{{op}}}}}}}"#
        ));
        let after = Document::parse(format!(
            r#"{{"openbindings":"0.2.0","operations":{{"o":{{{op},"examples":{{"e":{{"input":{{"notes":1}}}}}}}},"p":{{"input":{{"type":"string"}},"examples":{{"f":{{"input":5}}}}}}}}}}"#
        ))
        .unwrap();
        assert_eq!(
            lines(&Guard::named("pull").check(&before, &after).unwrap()),
            [
                "warning: example e of o: the pull added its input value, which fails the input schema",
                "  doc:1:170: additionalProperties: member \"notes\" is not allowed (at /notes)",
                "warning: example f of p: the pull added its input value, which fails the input schema",
                "  doc:1:232: type: 5 is not a string (at /)",
            ]
        );
    }

    // AL-006: an example that fails a failed anyOf is named at its deepest
    // failing location, in the alternative that came closest, located in
    // the document there, as ob validate and ob invoke name it.
    #[test]
    fn an_example_failing_its_alternatives_is_located_where_it_fails_deepest() {
        let op = r#""output":{"anyOf":[{"type":"object","properties":{"orbit":{"type":"object","properties":{"planet":{"type":"object"}}}}},{"type":"string"}]}"#;
        let before = loaded(&format!(
            r#"{{"openbindings":"0.2.0","operations":{{"o":{{{op}}}}}}}"#
        ));
        let after = Document::parse(format!(
            r#"{{"openbindings":"0.2.0","operations":{{"o":{{{op},"examples":{{"e":{{"output":{{"orbit":{{"planet":null}}}}}}}}}}}}}}"#
        ))
        .unwrap();
        assert_eq!(
            lines(&Guard::named("pull").check(&before, &after).unwrap()),
            [
                "warning: example e of o: the pull added its output value, which fails the output schema",
                "  doc:1:229: type: null is not an object; in anyOf/0 at /, the closest of 2 failing alternatives (at /orbit/planet)",
            ]
        );
    }

    // An example that satisfied its schema and fails after the edit keeps
    // the place in the value where it fails (e2e-provider: at /notes), and is
    // located in the edited document.
    #[test]
    fn an_example_an_edit_breaks_keeps_its_location() {
        let schema = |extra: &str| {
            format!(
                r##"{{"openbindings":"0.2.0","operations":{{"o":{{"input":{{"$ref":"#/schemas/T"}},"examples":{{"e":{{"input":{{"notes":"x"}}}}}}}}}},"schemas":{{"T":{{"type":"object","properties":{{{extra}"title":{{}}}},"additionalProperties":false}}}}}}"##
            )
        };
        let before = loaded(&schema(r#""notes":{},"#));
        let after = Document::parse(schema("")).unwrap();
        assert_eq!(
            lines(&Guard::named("pull").check(&before, &after).unwrap()),
            [
                "warning: example e of o: the pull changed the schema for its input value, which now fails the input schema",
                "  doc:1:109: additionalProperties: member \"notes\" is not allowed (at /notes)",
            ]
        );
        let unchanged = Document::parse(schema(r#""notes":{},"#)).unwrap();
        assert!(
            Guard::named("pull")
                .check(&before, &unchanged)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn a_missing_schema_reference_suggests_the_closest_name() {
        let before = loaded(r#"{"openbindings":"0.2.0","operations":{},"schemas":{"Task":{}}}"#);
        let after = Document::parse(
            r##"{"openbindings":"0.2.0","operations":{"o":{"input":{"$ref":"#/schemas/Tsk"}}},"schemas":{"Task":{}}}"##,
        )
        .unwrap();
        let Err(Error::Command(_, message)) = Guard::named("pull").check(&before, &after) else {
            panic!("a dangling reference was written");
        };
        assert!(
            message.ends_with("\nhint: did you mean #/schemas/Task?"),
            "{message}"
        );
    }

    // Choice 74: the guard prints validate's did-you-mean with its findings,
    // in a warning as in a refusal, before the extension hint.
    #[test]
    fn a_new_finding_whose_name_is_close_asks_did_you_mean() {
        let before = loaded(r#"{"openbindings":"0.2.0","operations":{},"owner":1}"#);
        let after = Document::parse(
            r#"{"openbindings":"0.2.0","operations":{},"owner":1,"descripton":"x"}"#,
        )
        .unwrap();
        assert_eq!(
            lines(&Guard::named("pull").check(&before, &after).unwrap()),
            [
                "warning: doc:1:51: OBI-02: \"descripton\" is not a field OpenBindings defines for the document (at /descripton)",
                "hint: did you mean description?",
                "hint: a field of your own is an extension, named with x- (spec §12), such as /x-descripton",
            ]
        );
        let ops = r#""operations":{"getTask":{}},"sources":{"s":{"kind":"k"}}"#;
        let before = loaded(&format!(r#"{{"openbindings":"0.2.0",{ops}}}"#));
        let after = Document::parse(format!(
            r#"{{"openbindings":"0.2.0",{ops},"bindings":{{"b":{{"operation":"getTsk","source":"s"}}}}}}"#
        ))
        .unwrap();
        let Err(Error::Command(_, message)) = Guard::named("pull").check(&before, &after) else {
            panic!("a binding of no operation was written");
        };
        assert!(
            message.ends_with("(at /bindings/b/operation)\nhint: did you mean getTask?"),
            "{message}"
        );
    }

    // A name the edit removed is not a typo for a near one, whatever the
    // part: the did-you-mean is the guard's to withhold.
    #[test]
    fn no_did_you_mean_names_a_near_part_when_the_edit_removed_the_one_named() {
        let doc = |operations: &str| {
            format!(
                r#"{{"openbindings":"0.2.0","operations":{{{operations}}},"sources":{{"s":{{"kind":"k"}}}},"bindings":{{"b":{{"operation":"getTasks","source":"s"}}}}}}"#
            )
        };
        let before = loaded(&doc(r#""getTask":{},"getTasks":{}"#));
        let after = Document::parse(doc(r#""getTask":{}"#)).unwrap();
        let Err(Error::Command(_, message)) = Guard::named("pull").check(&before, &after) else {
            panic!("a binding of a removed operation was written");
        };
        assert!(!message.contains("hint:"), "{message}");
    }

    // Round four (e2e3-newcomer F9): one remedy for several findings is
    // given once, and a reference the edit left by removing its schema is
    // not a typo for the nearest name.
    #[test]
    fn a_hint_is_given_once_and_never_for_a_schema_the_edit_removed() {
        let doc = |schemas: &str, to: &str| {
            format!(
                r##"{{"openbindings":"0.2.0","operations":{{"a":{{"input":{{"$ref":"#/schemas/{to}"}}}},"b":{{"input":{{"$ref":"#/schemas/{to}"}}}}}},"schemas":{{{schemas}}}}}"##
            )
        };
        let before = loaded(&doc(r#""TaskId":{},"Task":{}"#, "TaskId"));
        let refusal = |after: &str| {
            let Err(Error::Command(_, message)) =
                Guard::named("pull").check(&before, &Document::parse(after).unwrap())
            else {
                panic!("a dangling reference was written");
            };
            message
        };
        let removed = refusal(&doc(r#""Task":{}"#, "TaskId"));
        assert!(!removed.contains("hint:"), "{removed}");
        let typo = refusal(&doc(r#""TaskId":{},"Task":{}"#, "Tsk"));
        assert_eq!(
            typo.matches("\nhint: did you mean #/schemas/Task?").count(),
            1,
            "{typo}"
        );
        assert!(typo.ends_with("(at /operations/b/input/$ref)"), "{typo}");
    }
}
