//! Document findings as ob prints them (spine, R7): in document order, located
//! by line and character column, in the document's words where the SDK's
//! structured facts give them, and with the alias hint for OBI-06 and OBI-08,
//! the did-you-mean of a finding that names something close to what exists
//! (choice 74), or where an operation's idempotent belongs (choice 75).
use crate::{
    json::quoted,
    obi::{Loaded, Problem},
    text,
};
use openbindings::{
    Document, Edit, Finding, JsonKind, JsonValue, Pointer, RuleStatus, SourceLocation,
    ValueProblemDetails,
};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use std::collections::HashSet;

/// The adapter's location in a source description or a referenced resource.
pub(crate) fn source_location(
    remedy: &crate::kinds::BindingRemedy,
    source: &str,
) -> crate::json::Json {
    use crate::json::Json;
    let member = if remedy.kind == "resource" {
        "resource"
    } else {
        "pointer"
    };
    Json::Line(vec![
        ("source", Json::string(source)),
        (member, Json::string(&remedy.target)),
    ])
}

pub(crate) fn source_place(remedy: &crate::kinds::BindingRemedy) -> String {
    let target = if remedy.kind == "resource" {
        text::resource_url(&remedy.target)
    } else {
        text::visible(text::pointer_text(&remedy.target))
    };
    format!("{} {target}", remedy.kind)
}

/// A location as ob shows it: the SDK's pointer, line and byte offset, with
/// the column counted in characters of the text the location refers to.
pub(crate) struct Place {
    pub(crate) pointer: Option<Pointer>,
    pub(crate) line: usize,
    pub(crate) column: usize,
    pub(crate) offset: usize,
}

impl Place {
    pub(crate) fn new(text: &[u8], at: &SourceLocation) -> Self {
        Self::with_columns(text, at, &mut text::Columns::default())
    }

    fn with_columns(text: &[u8], at: &SourceLocation, columns: &mut text::Columns) -> Self {
        Self {
            pointer: at.pointer.clone(),
            line: at.line,
            column: columns.column(text, at),
            offset: at.byte_offset,
        }
    }
}

/// Where a document's text lies in the file it was selected from (ob
/// validate --at, choice 74): the pointer that selected it, and the file's
/// line, character column and byte offset of its first byte. A place in the
/// document is shown as the file's, so an editor and `jq` on the file reach
/// it as printed.
pub(crate) struct Within {
    pub(crate) pointer: Pointer,
    line: usize,
    column: usize,
    offset: usize,
}

impl Within {
    /// The document `pointer` selected, which begins at `at` in `file`.
    pub(crate) fn new(pointer: Pointer, file: &[u8], at: &SourceLocation) -> Self {
        Self {
            pointer,
            line: at.line,
            column: text::column(file, at),
            offset: at.byte_offset,
        }
    }

    /// A place in the document, as the file's: its position there, and its
    /// pointer from the file's root, the selecting pointer then its own.
    pub(crate) fn place(&self, place: Place) -> Place {
        let pointer = place.pointer.as_ref().map(|own| {
            let units: Vec<u16> = self
                .pointer
                .utf16_units()
                .chain(own.utf16_units())
                .collect();
            Pointer::from_utf16(&units).expect("two pointers joined are a pointer")
        });
        Place {
            pointer,
            ..self.position(place)
        }
    }

    /// The document as prose names it, in the file `name` names: the file,
    /// then the pointer, the root as `/` (`ob help output`), so a result
    /// never reads as the whole file's: `fixture.json at /left`.
    pub(crate) fn shown(&self, name: &str) -> String {
        format!("{} at {}", text::name(name), text::at(&self.pointer))
    }

    /// A place's position in the file, its pointer kept: an example value's
    /// problem, whose pointer is within the value (`ob help output`). A
    /// column on the document's first line counts from the file's line.
    pub(crate) fn position(&self, place: Place) -> Place {
        Place {
            line: self.line + place.line - 1,
            column: if place.line == 1 {
                self.column + place.column - 1
            } else {
                place.column
            },
            offset: self.offset + place.offset,
            pointer: place.pointer,
        }
    }
}

/// A joint contradiction can prove nonconformance even when no single
/// rule can be selected as the one that must fail.
pub(crate) fn reasons(report: &openbindings::ValidationReport, evidence: RuleStatus) -> String {
    let mut rules: Vec<_> = report
        .rules
        .iter()
        .filter(|(_, state)| **state == evidence)
        .map(|(rule, _)| *rule)
        .collect();
    if evidence == RuleStatus::Violated && report.contradiction {
        rules.push("joint contradiction");
    }
    rules.join(", ")
}

impl Loaded {
    /// A location in the document as ob shows it: in the file it was read
    /// from, for one selected inside it.
    pub(crate) fn place(&self, at: &SourceLocation) -> Place {
        self.placed(Place::new(&self.text, at))
    }

    fn placed(&self, place: Place) -> Place {
        match &self.within {
            Some(within) => within.place(place),
            None => place,
        }
    }

    /// The document as prose names it (STYLE S3): its name, and for one
    /// selected inside a file, the pointer that selected it
    /// ([`Within::shown`]).
    pub(crate) fn shown(&self) -> String {
        match &self.within {
            Some(within) => within.shown(&self.name),
            None => text::name(&self.name).into_owned(),
        }
    }
}

pub(crate) struct Shown<'a> {
    pub(crate) finding: &'a Finding,
    pub(crate) place: Option<Place>,
    pub(crate) message: String,
    pub(crate) hint: Option<AliasHint>,
    /// The did-you-mean, for a finding no other hint explains.
    pub(crate) suggestion: Option<Suggestion>,
    /// What else a hint says of a field no did-you-mean answers: where it
    /// belongs, or what lists the fields an operation has. Text alone.
    field: Option<&'static str>,
}

pub(crate) struct AliasHint {
    pub(crate) operation: String,
    pub(crate) message: String,
}

/// The did-you-mean of a finding whose name is close, by R4's test, to one
/// name alone (crate::names::only_close) that would meet its rule (choice 74).
pub(crate) struct Suggestion {
    /// The name suggested, as JSON `suggestion` carries it: a field, an
    /// operation or source key, or a reference to a schema the document
    /// contains.
    pub(crate) name: String,
    pub(crate) message: String,
    /// The map and the key the finding names that the document lacks, such
    /// as `("schemas", "Tsak")`; none for a field.
    pub(crate) lacks: Option<(&'static str, String)>,
}

impl Suggestion {
    fn new(name: &str, lacks: Option<(&'static str, &str)>) -> Self {
        Self {
            name: name.to_owned(),
            message: format!("did you mean {}?", text::visible(name)),
            lacks: lacks.map(|(map, key)| (map, key.to_owned())),
        }
    }
}

impl Shown<'_> {
    /// The hint that follows the finding: the alias hint where it applies
    /// (R3), the did-you-mean, or what else it says of a field.
    pub(crate) fn hint_message(&self) -> Option<&str> {
        match (&self.hint, &self.suggestion) {
            (Some(hint), _) => Some(&hint.message),
            (None, Some(suggestion)) => Some(&suggestion.message),
            (None, None) => self.field,
        }
    }

    /// `<document>:<line>:<column>: <rule>: <message> (at <pointer>)`.
    pub(crate) fn line(&self, document: &str) -> String {
        self.line_for(document, self.finding.rule, &self.message)
    }

    /// The finding's line, naming `rule`: one rule, or several that report
    /// the same thing at the same place; `message` is the run's.
    fn line_for(&self, document: &str, rule: &str, message: &str) -> String {
        let Some(place) = &self.place else {
            return format!("{document}: {rule}: {message}");
        };
        let mut line = format!(
            "{document}:{}:{}: {rule}: {message}",
            place.line, place.column
        );
        if let Some(pointer) = &place.pointer {
            line.push_str(&format!(" (at {})", text::at(pointer)));
        }
        line
    }
}

/// A document's findings as ob counts them, one for each rule at each place
/// (e2e4-ci F10). A run of findings that differ only in their rule, as when
/// a document past an admission limit is inconclusive under every rule for
/// one reason, is one finding (e2e2-ci saw fourteen identical lines, e2e3-ci
/// fourteen identical JSON findings); the report's rule evidence still
/// gives each rule. The derived schema's required, which the SDK reports
/// once for each member it misses, is one finding at its object naming
/// every member, as JSON Schema's one keyword is. Two rules at one place,
/// such as OBI-02 and OBI-04 for a key outside the name grammar, stay two
/// findings: section 10 makes both.
pub(crate) fn runs<'a>(shown: &'a [Shown<'a>]) -> impl Iterator<Item = &'a [Shown<'a>]> {
    let same = |a: &Shown<'_>, b: &Shown<'_>| {
        a.finding.status == b.finding.status
            && a.finding.code == b.finding.code
            && (a.message == b.message
                || (a.finding.rule == b.finding.rule
                    && required(a).is_some()
                    && required(b).is_some()))
            && a.hint_message() == b.hint_message()
            && match (&a.place, &b.place) {
                (Some(x), Some(y)) => x.offset == y.offset && x.pointer == y.pointer,
                (None, None) => true,
                _ => false,
            }
    };
    shown.chunk_by(move |a, b| same(a, b))
}

/// The member a finding of the derived schema's required says is missing.
fn required<'a>(shown: &'a Shown<'_>) -> Option<&'a str> {
    match (shown.finding.keyword, &shown.finding.details) {
        (Some("required"), Some(ValueProblemDetails::Required { member })) => Some(member),
        _ => None,
    }
}

/// A run's message: its first finding's, or for the members one required
/// misses, each of them in one sentence.
pub(crate) fn run_message<'a>(run: &'a [Shown<'a>]) -> std::borrow::Cow<'a, str> {
    let mut members: Vec<String> = run.iter().filter_map(required).map(quoted).collect();
    members.dedup();
    // The finding's own pointer, within the document, names its part.
    let pointer = run[0]
        .finding
        .location
        .as_ref()
        .and_then(|l| l.pointer.as_ref());
    let at = pointer.map_or_else(|| Some(Vec::new()), segments);
    match (members.split_last(), at.as_deref().and_then(subject)) {
        (Some((last, rest)), Some(subject)) if !rest.is_empty() => {
            format!("{subject} needs the fields {} and {last}", rest.join(", ")).into()
        }
        _ => run[0].message.as_str().into(),
    }
}

/// The lines for a document's findings, with the hint each carries: one line
/// for each run, naming each of its rules once, `OBI-01 to OBI-16` for
/// consecutive rules.
pub(crate) fn lines<'a>(shown: &'a [Shown<'a>], document: &str) -> Vec<(String, Option<&'a str>)> {
    runs(shown)
        .map(|run| (run_line(run, document), run[0].hint_message()))
        .collect()
}

fn run_line(run: &[Shown<'_>], document: &str) -> String {
    let mut rules: Vec<_> = run.iter().map(|s| s.finding.rule).collect();
    rules.dedup();
    run[0].line_for(document, &rule_list(&rules), &run_message(run))
}

/// The first finding and how many other findings validate can show.
pub(crate) fn first(loaded: &Loaded) -> Vec<String> {
    if loaded.validation.report().conclusion != openbindings::Conformance::NonConformant {
        return Vec::new();
    }
    let shown = shown(loaded);
    first_prefer(loaded, &shown, None)
}

/// The first finding, preferring the one that stopped this command.
pub(crate) fn first_prefer(
    loaded: &Loaded,
    shown: &[Shown<'_>],
    preferred: Option<&Shown<'_>>,
) -> Vec<String> {
    let mut runs = runs(shown);
    let Some(first) = runs.next() else {
        return Vec::new();
    };
    let mut shown = first;
    let mut remaining = 0;
    for run in runs {
        remaining += 1;
        if preferred.is_some_and(|item| run.iter().any(|s| std::ptr::eq(s, item))) {
            shown = run;
        }
    }
    let mut details = vec![run_line(shown, &loaded.shown())];
    let truncated = loaded.validation.report().findings_truncated;
    if remaining > 0 || truncated {
        let bound = if truncated { "at least " } else { "" };
        let noun = if remaining == 1 && !truncated {
            "finding"
        } else {
            "findings"
        };
        let count = if remaining == 0 {
            "more findings were omitted from the report".to_owned()
        } else {
            format!("{bound}{remaining} other {noun}")
        };
        details.push(count);
    }
    details
}

/// The failure of a text that is not a JSON object meeting OBI-01, a
/// document ob could not read (ERR_DOCUMENT_UNREADABLE, exit 2), in one
/// sentence for every command that needs one (e2e3-ci C7): its first
/// findings, a line for each run, and the command that lists them all.
/// `operand` is the document as a copyable command names it.
pub(crate) fn unreadable(loaded: &Loaded, operand: &str) -> Problem {
    let mut problem = crate::obi::unread(
        crate::obi::Unread::NotReadable,
        None,
        format!(
            "cannot read {} as an OpenBindings document",
            text::name(&loaded.name)
        ),
    );
    if let Some(limit) = loaded.limit_hint() {
        problem.hints.push(limit);
    } else {
        problem.hints.push(format!("correct the reported JSON or give the path to a valid document. ob validate {operand} lists the findings"));
    }
    let shown = shown(loaded);
    for (line, _) in lines(&shown, &text::name(&loaded.name)).into_iter().take(3) {
        problem.details.push(line);
    }
    problem
}

/// Rules as a list: a run of three or more consecutive rules as its ends.
fn rule_list(rules: &[&str]) -> String {
    let numbers: Option<Vec<u32>> = rules
        .iter()
        .map(|rule| rule.strip_prefix("OBI-")?.parse().ok())
        .collect();
    match numbers {
        Some(n) if n.len() >= 3 && n.windows(2).all(|w| w[0].checked_add(1) == Some(w[1])) => {
            format!("{} to {}", rules[0], rules[rules.len() - 1])
        }
        _ => rules.join(", "),
    }
}

/// The report's findings, in document order.
pub(crate) fn shown(loaded: &Loaded) -> Vec<Shown<'_>> {
    let document = loaded.validation.document();
    let mut findings: Vec<_> = loaded.validation.report().findings.iter().collect();
    findings.sort_by_key(|f| {
        (
            f.location.as_ref().map_or(usize::MAX, |p| p.byte_offset),
            f.rule,
        )
    });
    let mut columns = text::Columns::default();
    let mut shown: Vec<_> = findings
        .into_iter()
        .map(|finding| Shown {
            finding,
            place: finding
                .location
                .as_ref()
                .map(|at| loaded.placed(Place::with_columns(&loaded.text, at, &mut columns))),
            message: document
                .and_then(|document| message(finding, document))
                .or_else(|| unadmitted(finding))
                .or_else(|| (finding.rule == "OBI-02").then(|| fixed_schema(finding, &[], None)))
                .unwrap_or_else(|| finding.message.clone()),
            hint: document.and_then(|document| alias_hint(finding, document)),
            suggestion: None,
            field: misplaced(finding),
        })
        .collect();
    if let Some(document) = document {
        suggest(&mut shown, document);
        list_fields(&mut shown);
    }
    shown
}

/// Where no did-you-mean answers a field an operation or an example does not
/// have, the topic that lists those they have, once, at the first such
/// finding, naming each object the run's findings concern (STYLE S6;
/// choices 77 and 79).
fn list_fields(shown: &mut [Shown<'_>]) {
    let unanswered = |s: &Shown<'_>| {
        s.hint_message()
            .is_none()
            .then(|| field_of(s.finding).map(|(object, _)| object))
            .flatten()
    };
    let objects: Vec<_> = shown.iter().filter_map(unanswered).collect();
    let hint = match (
        objects.contains(&"operations"),
        objects.contains(&"examples"),
    ) {
        (true, true) => "ob help obi lists an operation's fields and an example's",
        (true, false) => "ob help obi lists an operation's fields",
        (false, true) => "ob help obi lists an example's fields",
        (false, false) => return,
    };
    if let Some(item) = shown.iter_mut().find(|s| unanswered(s).is_some()) {
        item.field = Some(hint);
    }
}

/// The rules on what a schema's reference may be.
const REFERENCE: [&str; 2] = ["OBI-11", "OBI-12"];

/// The did-you-mean of each finding no other hint explains (choice 74). A
/// suggested reference is kept only where the SDK, judging the document with
/// every suggested reference in its place, finds that it meets OBI-11 and
/// identifies a schema the document contains (OBI-12), in the scope of any
/// `$id` around it: what a reference identifies rests on the document's
/// schemas and their identifiers, never on another reference, so one
/// judgement serves them all.
fn suggest(shown: &mut [Shown<'_>], document: &Document) {
    let mut references = Vec::new();
    for (index, item) in shown.iter_mut().enumerate() {
        if item.hint.is_some() || item.field.is_some() {
            continue;
        }
        item.suggestion = suggestion(item.finding, document);
        if item.suggestion.is_some() && REFERENCE.contains(&item.finding.rule) {
            references.push(index);
        }
    }
    if references.is_empty() {
        return;
    }
    let edits: Option<Vec<Edit>> = references
        .iter()
        .map(|&index| {
            let item = &shown[index];
            let at = item.finding.location.as_ref()?.pointer.as_ref()?;
            let name = &item.suggestion.as_ref()?.name;
            Some(Edit::set_at(at, JsonValue::string(name).ok()?))
        })
        .collect();
    let judged = edits
        .and_then(|edits| document.edit(&edits).ok())
        .and_then(|edited| edited.validate().ok());
    let report = judged.as_ref().map(|validation| validation.report());
    // A judgement that stopped short says nothing of the findings it left out.
    let report = report.filter(|report| {
        let met = |rule| report.rules.get(rule) == Some(&RuleStatus::Met);
        !report.findings_truncated || REFERENCE.into_iter().all(met)
    });
    for index in references {
        let at = shown[index]
            .finding
            .location
            .as_ref()
            .and_then(|l| l.pointer.as_ref());
        let resolves = report.is_some_and(|report| {
            !report.findings.iter().any(|finding| {
                REFERENCE.contains(&finding.rule)
                    && finding.location.as_ref().and_then(|l| l.pointer.as_ref()) == at
            })
        });
        if !resolves {
            shown[index].suggestion = None;
        }
    }
}

/// The one name close to the name a finding names that would meet its rule:
/// for an OBI-02 field, a field the specification defines for that object
/// and the object does not have; for OBI-06 and OBI-08, an operation key, for
/// OBI-06 one that no other binding through the binding's source realizes; for
/// OBI-07, a source key; for OBI-12, a reference of the same form to a
/// schema the document contains, and for OBI-11 and OBI-12, the reference to
/// the schema one of another shape names, both of which [suggest] confirms.
/// A key the document may not hold (OBI-04) is never one: naming it meets no
/// rule.
fn suggestion(finding: &Finding, document: &Document) -> Option<Suggestion> {
    let pointer = finding.location.as_ref()?.pointer.as_ref()?;
    let root = document.value().view();
    let named = |map: &'static str, taken: HashSet<std::borrow::Cow<'_, str>>| {
        let name = root.at_pointer(pointer)?.as_str()?;
        let keys = valid_keys(root, map).filter(|key| !taken.contains(*key));
        let close = crate::names::only_close(&name, keys)?;
        Some(Suggestion::new(close, Some((map, &*name))))
    };
    match (finding.rule, finding.code, finding.keyword) {
        ("OBI-02", _, Some("additionalProperties")) => {
            let at = segments(pointer)?;
            let (field, parent) = at.split_last()?;
            let fields = fields(defined(parent)?);
            let object = parent.iter().try_fold(root, |value, key| value.get(key))?;
            let absent = fields.iter().copied().filter(|f| object.get(f).is_none());
            Some(Suggestion::new(
                crate::names::only_close(field, absent)?,
                None,
            ))
        }
        ("OBI-06", "unknown-operation", _) => {
            let taken = realized_beside(root, pointer);
            named("operations", taken.unwrap_or_default())
        }
        ("OBI-08", "unknown-operation", _) => named("operations", HashSet::new()),
        ("OBI-07", "unknown-source", _) => named("sources", HashSet::new()),
        ("OBI-12", "reference-target", _) => {
            schema_suggestion(root, pointer).or_else(|| reshaped(root, pointer))
        }
        ("OBI-11", "reference-form", _) => reshaped(root, pointer),
        _ => None,
    }
}

/// The operations that other bindings through its source realize, for the
/// binding whose operation `pointer` is. A name left behind by a rename is
/// rarely one of these, and a binding that took it would realize that
/// operation through the source a second time in a document that conforms, a
/// mistake nothing could then find (choice 78).
fn realized_beside<'a>(
    root: openbindings::JsonRef<'a>,
    pointer: &Pointer,
) -> Option<HashSet<std::borrow::Cow<'a, str>>> {
    let at = segments(pointer)?;
    let bindings = root.get("bindings")?;
    let source = bindings.get(at.get(1)?)?.get("source")?.as_str()?;
    let beside = bindings.members()?.filter(|binding| {
        let through = binding.value.get("source").and_then(|s| s.as_str());
        through.as_deref() == Some(&*source)
            && binding.name.as_str().as_deref() != at.get(1).map(String::as_str)
    });
    Some(
        beside
            .filter_map(|binding| binding.value.get("operation")?.as_str())
            .collect(),
    )
}

/// The keys of the map `map` that meet OBI-04's grammar.
fn valid_keys<'a>(
    root: openbindings::JsonRef<'a>,
    map: &str,
) -> impl Iterator<Item = &'a str> + use<'a> {
    let keys = crate::names::keys(root, map);
    keys.into_iter()
        .filter(|key| openbindings::is_valid_name(key))
}

/// For a reference to a named schema the document lacks, `#/schemas/<name>`
/// and any pointer below it, the same reference to the closest name among
/// the document's schemas where it reaches a schema-shaped value, an object
/// or a boolean, such as #/schemas/Task for #/schemas/Tsak.
fn schema_suggestion(root: openbindings::JsonRef<'_>, pointer: &Pointer) -> Option<Suggestion> {
    let reference = root.at_pointer(pointer)?.as_str()?;
    let fragment = percent_encoding::percent_decode_str(reference.strip_prefix('#')?)
        .decode_utf8()
        .ok()?;
    let inside = fragment.strip_prefix("/schemas/")?;
    let (token, rest) = inside
        .find('/')
        .map_or((inside, ""), |i| inside.split_at(i));
    let name = token.replace("~1", "/").replace("~0", "~");
    if root.get("schemas")?.get(&name).is_some() {
        return None;
    }
    let reaches = |key: &str| {
        format!("/schemas/{}{rest}", escape(key))
            .parse::<Pointer>()
            .ok()
            .and_then(|at| root.at_pointer(&at))
            .is_some_and(|v| matches!(v.kind(), JsonKind::Object | JsonKind::Boolean))
    };
    let keys = valid_keys(root, "schemas").filter(|key| reaches(key));
    let key = crate::names::only_close(&name, keys)?;
    Some(Suggestion::new(
        &schema_reference(key, rest),
        Some(("schemas", &name)),
    ))
}

/// For a reference that names a schema of the document in another shape, as
/// OpenAPI or a bare name does, the reference that identifies it:
/// #/schemas/Task for #/components/schemas/Task, #/schema/Task,
/// #schemas/Task or Task (choice 77), and for a pointer's shape that lost its
/// `#`, such as /schemas/Task (choice 79). A relative path that lost it,
/// schemas/Task, is not taken for one: it may name a file.
fn reshaped(root: openbindings::JsonRef<'_>, pointer: &Pointer) -> Option<Suggestion> {
    const SHAPES: [&str; 4] = ["/schemas/", "/schema/", "schemas/", "/components/schemas/"];
    let reference = root.at_pointer(pointer)?.as_str()?;
    let (path, pointers) = match reference.strip_prefix('#') {
        Some(fragment) => (fragment, false),
        None => (&*reference, true),
    };
    let name = SHAPES
        .into_iter()
        .filter(|shape| !pointers || shape.starts_with('/'))
        .find_map(|shape| path.strip_prefix(shape))
        .unwrap_or(&reference);
    let key = valid_keys(root, "schemas").find(|key| *key == name)?;
    Some(Suggestion::new(&schema_reference(key, ""), None))
}

const FRAGMENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'/')
    .remove(b'~')
    .remove(b'.')
    .remove(b'_')
    .remove(b'-');

/// The same-document reference to the named schema, then `rest` of a
/// pointer inside it.
fn schema_reference(name: &str, rest: &str) -> String {
    // Escape the JSON Pointer token before URI encoding its fragment (§7.3).
    let pointer = format!("/schemas/{}{rest}", escape(name));
    format!("#{}", utf8_percent_encode(&pointer, FRAGMENT))
}

fn escape(token: &str) -> String {
    token.replace('~', "~0").replace('/', "~1")
}

/// The fields the specification defines for each object of the document
/// model (§5's tables), by the map that holds it, none for the root: the
/// fields a did-you-mean chooses among, in ob's field order (choice 54).
pub(crate) fn fields(map: Option<&str>) -> &'static [&'static str] {
    match map {
        None => &[
            "openbindings",
            "name",
            "version",
            "description",
            "operations",
            "sources",
            "bindings",
            "dependencies",
            "schemas",
        ],
        Some("operations") => &[
            "description",
            "deprecated",
            "tags",
            "aliases",
            "input",
            "output",
            "examples",
        ],
        Some("sources") => &["kind", "data", "description"],
        Some("bindings") => &[
            "operation",
            "source",
            "data",
            "idempotent",
            "preference",
            "description",
            "deprecated",
        ],
        Some("dependencies") => &["operation", "kinds", "description"],
        Some("examples") => &["description", "input", "output"],
        Some(_) => &[],
    }
}

/// A text the SDK could not admit as JSON. A syntax error says first, in
/// plain words, that the text is not JSON, then where the parser stopped
/// (e2e3-newcomer #35, F13). An admission limit reads in the words and
/// figures ob help documents gives (e2e3-ci C11).
fn unadmitted(finding: &Finding) -> Option<String> {
    const SYNTAX: [&str; 13] = [
        "colon",
        "comma-or-close",
        "escape",
        "exponent",
        "fraction",
        "literal",
        "number",
        "object-key",
        "string-control",
        "trailing-token",
        "unicode-escape",
        "unterminated-string",
        "value",
    ];
    if finding.rule == "OBI-01" && SYNTAX.contains(&finding.code) {
        return Some(format!("the text is not JSON: {}", finding.message));
    }
    let passed = admission_limit(finding.code)?;
    Some(format!("the document {} {}", passed.passes, passed.limit))
}

/// An admission limit every document is admitted under, by the SDK's code.
/// A document found past one and a change whose result would pass one say
/// it alike (STYLE S4).
pub(crate) struct Limit {
    /// How a document passes it: `exceeds`, `nests deeper than`.
    pub(crate) passes: &'static str,
    /// How a result would pass it: `would exceed`.
    pub(crate) would: &'static str,
    /// The limit, in the words and figures ob help documents gives: `the
    /// admission limit of 72 MiB (75,497,472 bytes)`.
    pub(crate) limit: String,
}

pub(crate) fn admission_limit(code: &str) -> Option<Limit> {
    admission_limit_for(code, crate::document_limits::json())
}

pub(crate) fn admission_limit_for(code: &str, limits: openbindings::JsonLimits) -> Option<Limit> {
    let (passes, would, limit) = match code {
        "byte-limit" => (
            "exceeds",
            "would exceed",
            format!(
                "the admission limit of {} MiB ({} bytes)",
                limits.max_bytes >> 20,
                grouped(limits.max_bytes)
            ),
        ),
        "node-limit" => (
            "exceeds",
            "would exceed",
            format!(
                "the admission limit of {} JSON values",
                grouped(limits.max_nodes)
            ),
        ),
        "depth-limit" => (
            "nests deeper than",
            "would nest deeper than",
            format!(
                "the admission limit of {} levels",
                grouped(limits.max_depth)
            ),
        ),
        _ => return None,
    };
    Some(Limit {
        passes,
        would,
        limit,
    })
}

pub(crate) use openbindings_cli::text::grouped;

/// The finding in the document's words, from the SDK's code, keyword and
/// facts and the value at its pointer; `None` keeps the SDK's message.
fn message(finding: &Finding, document: &Document) -> Option<String> {
    let pointer = finding.location.as_ref()?.pointer.as_ref()?;
    let at = segments(pointer)?;
    let found = document.value().at_pointer(pointer);
    let value = || found?.as_str();
    if finding.rule == "OBI-02" {
        return Some(fixed_schema(finding, &at, found));
    }
    match finding.code {
        // OBI-02 words the same absence through the schema's required.
        "missing-version" => Some(format!(
            "the document has no field {}, which declares its version",
            quoted("openbindings")
        )),
        "duplicate-operation-name" => Some(repeated_identifier(document, &at, &value()?)),
        "unknown-operation" => Some(format!("{} is not a key in operations", quoted(&value()?))),
        "unknown-source" => Some(format!("{} is not a key in sources", quoted(&value()?))),
        "reference-target" => Some(format!(
            "{} identifies no schema",
            quoted(&openbindings_cli::text::without_userinfo(&value()?))
        )),
        _ => None,
    }
}

/// An OBI-02 finding: the derived JSON Schema (§10) is the document's own,
/// so its parts have names. Where ob has no words for the keyword, the
/// finding names it and the schema.
fn fixed_schema(
    finding: &Finding,
    at: &[String],
    found: Option<openbindings::JsonRef<'_>>,
) -> String {
    let named = || subject(at).unwrap_or_else(|| "the value".to_owned());
    let fallback = || match finding.keyword {
        Some(keyword) => format!(
            "{} does not satisfy the derived JSON Schema's {keyword}",
            named()
        ),
        None => format!("{} does not satisfy the derived JSON Schema", named()),
    };
    let worded = match (finding.keyword, &finding.details) {
        // A field the part's table does not list (section 5): said so, as
        // "has no field" read as the field missing (e2e4-newcomer F4).
        (Some("additionalProperties"), _) => at.split_last().and_then(|(field, parent)| {
            Some(format!(
                "{} is not a field OpenBindings defines for {}",
                quoted(field),
                part(parent)?
            ))
        }),
        (Some("type"), Some(ValueProblemDetails::Type { expected })) => {
            subject(at).map(|subject| format!("{subject} must be {}", types(expected)))
        }
        (Some("required"), Some(ValueProblemDetails::Required { member })) => {
            subject(at).map(|subject| format!("{subject} needs the field {}", quoted(member)))
        }
        // A map key: the schema's pattern for names, which OBI-04 states.
        (Some("pattern"), _) if part(at).is_some() => at.last().map(|key| {
            format!(
                "the key {} does not match the derived JSON Schema's pattern for names",
                quoted(key)
            )
        }),
        (Some("uniqueItems"), _) => found
            .and_then(repeat)
            .map(|item| format!("{} repeats {item}", named())),
        _ => None,
    };
    worded.unwrap_or_else(fallback)
}

/// The first item of an array that repeats an earlier one, as written. Two
/// strings compare by their text, other items by their tokens.
fn repeat(array: openbindings::JsonRef<'_>) -> Option<String> {
    let items: Vec<_> = array.elements()?.collect();
    let same = |a: &openbindings::JsonRef<'_>, b: &openbindings::JsonRef<'_>| match (
        a.as_str(),
        b.as_str(),
    ) {
        (Some(x), Some(y)) => x == y,
        _ => a.text() == b.text(),
    };
    items
        .iter()
        .enumerate()
        .find(|(index, item)| items[..*index].iter().any(|earlier| same(earlier, item)))
        .map(|(_, item)| match item.as_str() {
            Some(text) => quoted(&text),
            None => item.text().into_owned(),
        })
}

/// OBI-05 at an alias: the operation whose key, or whose earlier alias, the
/// alias repeats.
fn repeated_identifier(document: &Document, at: &[String], alias: &str) -> String {
    let operations = document.value().get("operations").and_then(|o| o.members());
    let mut earlier = None;
    for operation in operations.into_iter().flatten() {
        let Some(key) = operation.name.as_str() else {
            continue;
        };
        if key == alias {
            return format!("{} is also the key of operation {key}", quoted(alias));
        }
        let aliases = operation.value.get("aliases").and_then(|a| a.elements());
        for (index, other) in aliases.into_iter().flatten().enumerate() {
            let here =
                at.len() == 4 && at[1] == key && at[3].parse::<usize>().is_ok_and(|i| i == index);
            if here {
                break;
            }
            if earlier.is_none() && other.as_str().as_deref() == Some(alias) {
                earlier = Some(key.clone());
            }
        }
    }
    match earlier {
        Some(key) => format!("{} is also an alias of operation {key}", quoted(alias)),
        None => format!("{} identifies more than one operation", quoted(alias)),
    }
}

/// For a binding or dependency that names its operation by an alias, the key
/// that alias identifies (spine, R3 and choice 31).
fn alias_hint(finding: &Finding, document: &Document) -> Option<AliasHint> {
    let parts = match (finding.rule, finding.code) {
        ("OBI-06", "unknown-operation") => "bindings",
        ("OBI-08", "unknown-operation") => "dependencies",
        _ => return None,
    };
    let pointer = finding.location.as_ref()?.pointer.as_ref()?;
    let alias = document.value().at_pointer(pointer)?.as_str()?;
    let mut keys = document
        .value()
        .get("operations")?
        .members()?
        .filter(|operation| {
            operation
                .value
                .get("aliases")
                .and_then(|aliases| aliases.elements())
                .is_some_and(|mut aliases| aliases.any(|a| a.as_str().as_deref() == Some(&*alias)))
        })
        .filter_map(|operation| operation.name.as_str());
    let key = keys.next()?;
    if keys.next().is_some() {
        return None;
    }
    Some(AliasHint {
        operation: key.to_string(),
        message: format!(
            "{} is an alias of {}; {parts} name operations by key",
            text::visible(&alias),
            text::visible(&key)
        ),
    })
}

/// Where an operation's unknown field idempotent belongs (STYLE S6, choice
/// 75): the claim is each binding's (§5.3), and the one misplaced field ob
/// says so of.
fn misplaced(finding: &Finding) -> Option<&'static str> {
    let (object, field) = field_of(finding)?;
    (object == "operations" && field == "idempotent")
        .then_some("idempotent is a field of a binding")
}

/// The field an OBI-02 finding says OpenBindings does not define for an
/// operation or an example, with which of the two it is in, as `defined`
/// names them: `operations` or `examples`.
fn field_of(finding: &Finding) -> Option<(&'static str, String)> {
    if (finding.rule, finding.keyword) != ("OBI-02", Some("additionalProperties")) {
        return None;
    }
    let mut at = segments(finding.location.as_ref()?.pointer.as_ref()?)?;
    let field = at.pop()?;
    match defined(&at)? {
        Some(object @ ("operations" | "examples")) => Some((object, field)),
        _ => None,
    }
}

/// A pointer's decoded segments, or `None` through an unpaired surrogate.
pub(crate) fn segments(pointer: &Pointer) -> Option<Vec<String>> {
    let text = pointer.as_str()?;
    Some(
        text.split('/')
            .skip(1)
            .map(|s| s.replace("~1", "/").replace("~0", "~"))
            .collect(),
    )
}

/// The part of the document a pointer names, in the specification's words.
fn part(at: &[String]) -> Option<&'static str> {
    Some(match defined(at)? {
        None => "the document",
        Some("operations") => "an operation",
        Some("sources") => "a source",
        Some("bindings") => "a binding",
        Some("dependencies") => "a dependency",
        Some(_) => "an example",
    })
}

/// Which object of the document model a pointer names, as [fields] takes
/// it: the root, or an entry of the map named.
fn defined(at: &[String]) -> Option<Option<&'static str>> {
    match at {
        [] => Some(None),
        [map, _] => ["operations", "sources", "bindings", "dependencies"]
            .into_iter()
            .find(|m| m == map)
            .map(Some),
        [operations, _, examples, _] if operations == "operations" && examples == "examples" => {
            Some(Some("examples"))
        }
        _ => None,
    }
}

/// A part, or a field of one.
fn subject(at: &[String]) -> Option<String> {
    if let Some(part) = part(at) {
        return Some(part.to_owned());
    }
    let (field, parent) = at.split_last()?;
    Some(format!("{}'s field {}", part(parent)?, quoted(field)))
}

/// JSON Schema type names as a phrase: "an object", "a string or null".
pub(crate) fn types(expected: &[String]) -> String {
    expected
        .iter()
        .map(|name| match name.as_str() {
            "object" => "an object".to_owned(),
            "array" => "an array".to_owned(),
            "string" => "a string".to_owned(),
            "integer" => "an integer".to_owned(),
            "number" => "a number".to_owned(),
            "boolean" => "a boolean".to_owned(),
            "null" => "null".to_owned(),
            other => quoted(other),
        })
        .collect::<Vec<_>>()
        .join(" or ")
}
