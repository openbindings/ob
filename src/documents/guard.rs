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
use openbindings::{ConformantDocument, Example, Finding, Operation};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use std::collections::HashMap;

/// The line for a finding the edit wrote outside the document's own text.
type Locate<'a> = &'a dyn Fn(&findings::Shown<'_>) -> Option<String>;

/// One edit command's change, as the guard needs to know it.
pub(crate) struct Guard<'a> {
    /// What messages call the change: "patch" for ob patch, "merge" for ob
    /// merge, "edit" otherwise.
    noun: &'static str,
    /// A part the edit renamed, as its pointers before and after: findings
    /// under the old pointer moved with it, and so did its examples.
    renamed: Option<(String, String)>,
    /// The line for a finding the edit wrote outside the document's own
    /// text, such as inside a schema it fetched.
    locate: Option<Locate<'a>>,
}

impl<'a> Guard<'a> {
    pub(crate) fn patch() -> Self {
        Self::named("patch")
    }
    pub(crate) fn edit() -> Self {
        Self::named("edit")
    }
    /// ob merge judges rules itself, since both its documents conform, and
    /// asks the guard only for its example warnings.
    pub(crate) fn merge() -> Self {
        Self::named("merge")
    }
    fn named(noun: &'static str) -> Self {
        Self {
            noun,
            renamed: None,
            locate: None,
        }
    }
    #[must_use]
    pub(crate) fn renamed(mut self, from: String, to: String) -> Self {
        self.renamed = Some((from, to));
        self
    }
    #[must_use]
    pub(crate) fn locate(mut self, locate: Locate<'a>) -> Self {
        self.locate = Some(locate);
        self
    }

    /// Judge `doc`, the edit of `before`. Ok holds the lines to print on
    /// standard error once the edit is written: each warning and its hints.
    pub(crate) fn check(&self, before: &Loaded, doc: &Document) -> Result<Vec<String>> {
        // Every edit refuses a document that declares no version, whichever
        // command composed the change (e2e2-newcomer).
        let argument = if before.name == "<stdin>" {
            "-"
        } else {
            &before.name
        };
        require_version(before, argument, "nothing was written")?;
        let validation = doc.validate().map_err(|refusal| {
            Error::refused(format!(
                "the {} would declare OpenBindings {}, outside the 0.2 line this ob reads, so nothing was written (ERR_UNSUPPORTED_VERSION)\nhint: ob help documents says which versions this ob reads",
                self.noun,
                text::visible(refusal.declared())
            ))
        })?;
        let after = Loaded {
            name: before.name.clone(),
            text: doc.as_bytes().into(),
            validation,
        };
        self.judge(before, &after)
    }

    fn judge(&self, before: &Loaded, after: &Loaded) -> Result<Vec<String>> {
        let old = before.validation.report();
        let new = after.validation.report();
        // As ruled (R3): an edit may not break a rule the document met. A
        // rule it did not meet, including one not applicable behind OBI-01,
        // may gain findings, each written with a warning.
        let broken: Vec<_> = new
            .evidence
            .iter()
            .filter(|&(&rule, &e)| old.evidence.get(rule) == Some(&Evidence::Met) && unmet(e))
            .map(|(&rule, &e)| (rule, e))
            .collect();
        let shown = findings::shown(after);
        let doc = after.validation.document();
        if !broken.is_empty() {
            return Err(self.refusal(before, after, doc, &broken, &shown));
        }
        let earlier = findings::shown(before);
        let mut prior = HashMap::new();
        for item in &earlier {
            *prior.entry(self.identity(item, true)).or_insert(0usize) += 1;
        }
        let mut lines = Vec::new();
        let mut hinted = Hinted::new(before);
        for item in shown.iter().filter(|s| unmet(s.finding.status)) {
            if let Some(left) = prior.get_mut(&self.identity(item, false))
                && *left > 0
            {
                *left -= 1;
                continue;
            }
            lines.push(format!(
                "warning: {}",
                self.line(item, &text::name(&after.name))
            ));
            lines.extend(
                hinted
                    .new_hints(item, doc)
                    .into_iter()
                    .map(|h| format!("hint: {h}")),
            );
        }
        if new.findings_truncated {
            lines.push(
                "warning: the SDK reached its diagnostic limit; additional findings may be omitted"
                    .to_owned(),
            );
        }
        if let (Some(old), Some(new)) = (
            before.validation.conformant(),
            after.validation.conformant(),
        ) {
            self.examples(&old, (&new, &text::name(&after.name)), &mut lines);
        }
        Ok(lines)
    }

    fn refusal(
        &self,
        before: &Loaded,
        after: &Loaded,
        doc: Option<&Document>,
        broken: &[(&str, Evidence)],
        shown: &[findings::Shown<'_>],
    ) -> Error {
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
            "the {} {}, {met}, so nothing was written",
            self.noun,
            effects.join(" and ")
        );
        let mut hinted = Hinted::new(before);
        for item in shown
            .iter()
            .filter(|s| unmet(s.finding.status) && broken.iter().any(|(r, _)| *r == s.finding.rule))
        {
            message.push_str("\n  ");
            message.push_str(&self.refused_line(item, before, after));
            for hint in hinted.new_hints(item, doc) {
                message.push_str(&format!("\nhint: {hint}"));
            }
        }
        Error::refused(message)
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
        let earlier = self.earlier_pointer(&pointer.to_string());
        let was = before
            .validation
            .document()
            .zip(earlier.parse::<openbindings::Pointer>().ok())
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

    /// Where a pointer of the edited document was before the edit, across
    /// the part the edit renamed.
    fn earlier_pointer(&self, pointer: &str) -> String {
        if let Some((from, to)) = &self.renamed
            && let Some(rest) = pointer.strip_prefix(to.as_str())
            && (rest.is_empty() || rest.starts_with('/'))
        {
            return format!("{from}{rest}");
        }
        pointer.to_owned()
    }

    /// A finding, by what it says and where; one from before the edit is
    /// placed where a rename moved it.
    fn identity<'s>(
        &self,
        s: &'s findings::Shown<'s>,
        earlier: bool,
    ) -> (
        &'static str,
        &'static str,
        Option<&'static str>,
        String,
        &'s str,
    ) {
        let mut pointer = s
            .place
            .as_ref()
            .and_then(|p| p.pointer.as_ref())
            .map(ToString::to_string)
            .unwrap_or_default();
        if earlier
            && let Some((from, to)) = &self.renamed
            && let Some(rest) = pointer.strip_prefix(from.as_str())
            && (rest.is_empty() || rest.starts_with('/'))
        {
            pointer = format!("{to}{rest}");
        }
        (
            s.finding.rule,
            s.finding.code,
            s.finding.keyword,
            pointer,
            &s.message,
        )
    }

    /// The key an operation had before the edit.
    fn earlier<'k>(&self, key: &'k str) -> std::borrow::Cow<'k, str> {
        if let Some((from, to)) = &self.renamed
            && let (Some(from), Some(to)) = (
                from.strip_prefix("/operations/"),
                to.strip_prefix("/operations/"),
            )
            && to == escape(key)
        {
            return unescape(from).into();
        }
        key.into()
    }

    /// The lines for the examples a change of `old` into `new` makes fail,
    /// each warning followed by its problems, as [`Guard::check`] gives
    /// them: for ob merge, which judges rules itself. `name` is the
    /// document as given, or `<stdin>`.
    pub(crate) fn example_warnings(
        &self,
        old: &ConformantDocument,
        new: &ConformantDocument,
        name: &str,
    ) -> Vec<String> {
        let mut lines = Vec::new();
        self.examples(old, (new, &text::name(name)), &mut lines);
        lines
    }

    /// The warnings for examples the edit makes fail; `name` is the edited
    /// document as a finding names it, where each problem is located.
    fn examples(
        &self,
        old: &ConformantDocument,
        (new, name): (&ConformantDocument, &str),
        lines: &mut Vec<String>,
    ) {
        for op in new.operations() {
            let Some(examples) = op.examples().filter(|items| !items.is_empty()) else {
                continue;
            };
            // An operation the edit added has only new examples.
            let prior = old.operation(&self.earlier(op.key()));
            for side in ["input", "output"] {
                self.example_side(
                    (old, prior.as_ref()),
                    (new, &op, name),
                    &examples,
                    side,
                    lines,
                );
            }
        }
    }

    fn example_side(
        &self,
        (old, prior): (&ConformantDocument, Option<&Operation>),
        (new, op, document): (&ConformantDocument, &Operation, &str),
        examples: &[Example],
        name: &str,
        lines: &mut Vec<String>,
    ) {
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
            // A value the edit added, in a new example or one that had none
            // on this side, is a claim the edit made: one that fails is
            // warned about at once, not first found by ob validate.
            let earlier = prior.and_then(|p| Some((p, value(&p.example(ex.key())?)?)));
            let Some((prior, was)) = earlier else {
                lines.push(format!(
                    "warning: example {} of {}: the {} added its {name} value, which fails the {name} schema",
                    text::visible(ex.key()),
                    text::visible(op.key()),
                    self.noun
                ));
                problems(side, &now, (new, document), lines);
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
                    "the {} changed the schema for its {name} value, which now fails the {name} schema",
                    self.noun
                )
            } else {
                format!(
                    "the {} changed its {name} value, which now fails the {name} schema",
                    self.noun
                )
            };
            lines.push(format!(
                "warning: example {} of {}: {cause}",
                text::visible(ex.key()),
                text::visible(op.key())
            ));
            problems(side, &now, (new, document), lines);
        }
    }
}

/// Why a value fails: each problem at its line and column in the edited
/// document and its place in the value, in the line ob validate --examples
/// prints for the same example (draft J14).
fn problems(
    side: &Side,
    value: &JsonValue,
    (doc, document): (&ConformantDocument, &str),
    lines: &mut Vec<String>,
) {
    if let Outcome::Fails(problems) = side.check(value, doc) {
        for p in problems {
            lines.push(format!("  {}", p.line(Some(document))));
        }
    }
}

/// Evidence that a rule does not hold, or could not be shown to.
fn unmet(evidence: Evidence) -> bool {
    matches!(evidence, Evidence::Violated | Evidence::Inconclusive)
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
    fn new_hints(&mut self, item: &findings::Shown<'_>, doc: Option<&Document>) -> Vec<String> {
        hints(item, doc, self.before)
            .into_iter()
            .filter(|hint| self.given.insert(hint.clone()))
            .collect()
    }
}

/// The alias hint (R3); for a field the specification does not define, the
/// extension a field of the author's own would be; and for a reference to a
/// named schema the document lacks, the closest one it has (R4), unless the
/// edit removed the schema it names: a reference left behind by a
/// deliberate removal is not a typo for a near name (e2e3-newcomer F9).
fn hints(
    item: &findings::Shown<'_>,
    doc: Option<&Document>,
    before: Option<&Document>,
) -> Vec<String> {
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
    if let Some(doc) = doc
        && let Some(hint) = schema_suggestion(doc, before, item.finding)
    {
        hints.push(hint);
    }
    hints
}

/// For a reference to a named schema the document lacks, and lacked
/// nothing of before the edit, the reference to the closest name it has,
/// such as #/schemas/Task for #/schemas/Tsk.
fn schema_suggestion(
    doc: &Document,
    before: Option<&Document>,
    finding: &Finding,
) -> Option<String> {
    if finding.code != "reference-target" {
        return None;
    }
    let pointer = finding.location.as_ref()?.pointer.as_ref()?;
    let reference = doc.value().at_pointer(pointer)?.as_str()?;
    let fragment = percent_encoding::percent_decode_str(reference.strip_prefix('#')?)
        .decode_utf8()
        .ok()?;
    let inside = fragment.strip_prefix("/schemas/")?;
    let (token, rest) = inside
        .find('/')
        .map_or((inside, ""), |i| inside.split_at(i));
    let name = unescape(token);
    let schemas = doc.value().get("schemas");
    let named = |d: &Document| {
        d.value()
            .get("schemas")
            .and_then(|s| s.get(&name))
            .is_some()
    };
    if named(doc) || before.is_some_and(named) {
        return None;
    }
    let keys = schemas
        .and_then(|s| s.members())
        .into_iter()
        .flatten()
        .filter_map(|m| m.name.as_str());
    let key = crate::validate::suggest_key(&name, keys)?;
    Some(format!(
        "did you mean {}?",
        text::visible(&schema_reference(key, rest))
    ))
}

const FRAGMENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'/')
    .remove(b'~')
    .remove(b'.')
    .remove(b'_')
    .remove(b'-');

/// The same-document reference to the named schema, then `rest` of a
/// pointer inside it.
pub(crate) fn schema_reference(name: &str, rest: &str) -> String {
    // Escape the JSON Pointer token before URI encoding its fragment (§7.3).
    let pointer = format!("/schemas/{}{rest}", escape(name));
    format!("#{}", utf8_percent_encode(&pointer, FRAGMENT))
}

fn escape(token: &str) -> String {
    token.replace('~', "~0").replace('/', "~1")
}
fn unescape(token: &str) -> String {
    token.replace("~1", "/").replace("~0", "~")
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
        let Err(Error::Command(status, message)) = Guard::patch().judge(&before, &after) else {
            panic!("an undecided rule the document met was written");
        };
        assert_eq!(status, Status::Refused);
        assert!(
            message.starts_with("the patch leaves OBI-01, OBI-02,")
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
        let lines = Guard::edit().check(&before, &after).unwrap();
        assert_eq!(
            lines,
            [
                "warning: doc:1:51: OBI-02: \"team\" is not a field OpenBindings defines for the document (at /team)",
                "hint: a field of your own is an extension, named with x- (spec §12), such as /x-team",
            ]
        );
    }

    #[test]
    fn findings_a_rename_moved_are_not_new() {
        let before = loaded(r#"{"openbindings":"0.2.0","operations":{"a":{"x":1}},"bindings":{}}"#);
        let after =
            Document::parse(r#"{"openbindings":"0.2.0","operations":{"b":{"x":1}},"bindings":{}}"#)
                .unwrap();
        let guard = Guard::edit().renamed("/operations/a".into(), "/operations/b".into());
        assert_eq!(guard.check(&before, &after).unwrap(), Vec::<String>::new());
        assert!(!Guard::edit().check(&before, &after).unwrap().is_empty());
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
            Guard::edit().check(&before, &after).unwrap(),
            [
                "warning: example e of o: the edit added its input value, which fails the input schema",
                "  doc:1:170: falseSchema: member \"notes\" is not allowed (at /notes)",
                "warning: example f of p: the edit added its input value, which fails the input schema",
                "  doc:1:232: type: 5 is not a string (at /)",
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
            Guard::patch().check(&before, &after).unwrap(),
            [
                "warning: example e of o: the patch changed the schema for its input value, which now fails the input schema",
                "  doc:1:109: falseSchema: member \"notes\" is not allowed (at /notes)",
            ]
        );
        let unchanged = Document::parse(schema(r#""notes":{},"#)).unwrap();
        assert!(
            Guard::patch()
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
        let Err(Error::Command(_, message)) = Guard::edit().check(&before, &after) else {
            panic!("a dangling reference was written");
        };
        assert!(
            message.ends_with("\nhint: did you mean #/schemas/Task?"),
            "{message}"
        );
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
                Guard::patch().check(&before, &Document::parse(after).unwrap())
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
