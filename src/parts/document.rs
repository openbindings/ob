use super::*;
use crate::{findings, json::quoted, obi::Loaded};
use openbindings::{Conformance, Document, Evidence, JsonKind, ValidationLimits, ValidationReport};
use std::{
    cell::{OnceCell, RefCell},
    collections::{HashMap, HashSet},
};

pub(super) fn load(
    command: crate::command_id::CommandId,
    argument: &str,
    editing: bool,
) -> Result<Loaded> {
    if editing && obi::is_url(argument) {
        // One sentence for one situation, as patch and the schema edits say it.
        return Err(Error::usage(format!(
            "the document to change must be a path or -\nhint: {} --help shows the syntax",
            command.path()
        )));
    }
    Ok(obi::Reader::default().read(argument)?)
}

pub(super) struct Parts<'a> {
    /// The command reading the document, for a hint that names it.
    pub command: crate::command_id::CommandId,
    pub loaded: &'a Loaded,
    pub argument: &'a str,
    pub doc: &'a Document,
    malformed: OnceCell<Malformed>,
    /// Rows are located in document order, so columns are counted once a pass.
    columns: RefCell<text::Columns>,
    bindings: HashMap<&'a str, Vec<&'a str>>,
    dependencies: HashMap<&'a str, Vec<&'a str>>,
}

impl<'a> Parts<'a> {
    pub fn new(
        command: crate::command_id::CommandId,
        loaded: &'a Loaded,
        argument: &'a str,
        editing: bool,
    ) -> Result<Self> {
        let report = loaded.validation.report();
        let doc = loaded
            .validation
            .document()
            .filter(|d| {
                report.evidence.get("OBI-01") == Some(&Evidence::Met)
                    && d.value().kind() == JsonKind::Object
            })
            .ok_or_else(|| {
                Error::usage(findings::unreadable(loaded, &text::hint_document(argument)))
            })?;
        if !editing && report.conclusion != Conformance::Conformant {
            let rules = report
                .evidence
                .iter()
                .filter(|(_, e)| matches!(e, Evidence::Violated | Evidence::Inconclusive))
                .map(|(&k, _)| k)
                .collect::<Vec<_>>()
                .join(", ");
            writeln!(
                io::stderr(),
                "warning: {} {} ({rules}); ob validate {} lists the findings",
                text::visible(&loaded.name),
                if report.conclusion == Conformance::NonConformant {
                    "is non-conformant"
                } else {
                    "is undetermined"
                },
                text::hint_document(argument)
            )?;
        }
        // A relation names an operation by its key, or, in a draft that breaks
        // OBI-06 or OBI-08, by an alias: a name identifies the operation when it
        // equals either (§5.1). A key wins over another operation's alias.
        let operations: Vec<_> = members(doc.value().get("operations")).collect();
        let keys: HashSet<&str> = operations.iter().map(|(k, _)| *k).collect();
        let mut aliases = HashMap::<&str, Vec<&str>>::new();
        for &(key, op) in &operations {
            for alias in strings(op, "aliases") {
                let named = aliases.entry(alias).or_default();
                if named.last() != Some(&key) {
                    named.push(key);
                }
            }
        }
        let index = |map| {
            let mut index = HashMap::<&str, Vec<&str>>::new();
            for (key, entry) in members(doc.value().get(map)) {
                let Some(name) = field(entry, "operation") else {
                    continue;
                };
                if keys.contains(name) {
                    index.entry(name).or_default().push(key);
                } else {
                    for op in aliases.get(name).into_iter().flatten() {
                        index.entry(*op).or_default().push(key);
                    }
                }
            }
            index
        };
        Ok(Self {
            command,
            loaded,
            argument,
            doc,
            malformed: OnceCell::new(),
            columns: RefCell::default(),
            bindings: index("bindings"),
            dependencies: index("dependencies"),
        })
    }

    pub fn root(&self) -> JsonRef<'a> {
        self.doc.value().view()
    }
    pub fn entries(&self, map: &str) -> impl Iterator<Item = (&'a str, JsonRef<'a>)> {
        members(self.root().get(map))
    }
    /// The bindings or dependencies that name the operation `key`, by its key
    /// or by one of its aliases, in document order.
    pub fn related(&self, map: &str, key: &str) -> &[&'a str] {
        let index = if map == "bindings" {
            &self.bindings
        } else {
            &self.dependencies
        };
        index.get(key).map(Vec::as_slice).unwrap_or_default()
    }
    /// An entry ob cannot read at all: not an object, or wrong as a whole.
    pub fn unreadable(&self, map: &str, key: &str, v: JsonRef<'_>) -> bool {
        v.kind() != JsonKind::Object || self.malformed(map, key, &[])
    }
    /// A list row ob cannot show: the entry, or a field the row reads, is
    /// unreadable. A display of the entry alone shows its other fields.
    pub fn bad(&self, map: &str, key: &str, v: JsonRef<'_>) -> bool {
        let fields: &[&str] = match map {
            "operations" => &["/aliases", "/deprecated"],
            "bindings" => &[
                "/operation",
                "/source",
                "/idempotent",
                "/preference",
                "/deprecated",
            ],
            _ => &["/operation", "/kinds"],
        };
        v.kind() != JsonKind::Object
            || self.known(map, key, |below| {
                below.contains("") || fields.iter().any(|f| below.contains(*f))
            })
    }
    /// The entry under `key` in `map`, or the value `below` names inside it (a
    /// field, an example, or a field of an example), has the wrong shape.
    pub fn malformed(&self, map: &str, key: &str, below: &[&str]) -> bool {
        let below = below.iter().fold(String::new(), |at, s| path(&at, s));
        self.known(map, key, |units| units.contains(&below))
    }
    /// Ask `test` about what is unreadable in an entry, by pointer below it.
    fn known(&self, map: &str, key: &str, test: impl FnOnce(&HashSet<String>) -> bool) -> bool {
        let malformed = self
            .malformed
            .get_or_init(|| Malformed::new(self.doc, self.loaded));
        if malformed.checked.is_none() && malformed.units.borrow().is_empty() {
            return false;
        }
        if let Some(checked) = &malformed.checked
            && checked
                .borrow_mut()
                .insert((map.to_owned(), key.to_owned()))
        {
            // Some findings went unretained even so. Ask the same fixed schema
            // about this entry in isolation, once, before showing it as readable.
            let entry = path(&format!("/{map}"), key);
            let value = self.root().get(map).and_then(|m| m.get(key));
            let units = value.and_then(|v| isolated_pointers(map, &entry, v));
            let mut known = malformed.units.borrow_mut();
            for at in units.unwrap_or_else(|| vec![entry]) {
                insert(&mut known, &at);
            }
        }
        let units = malformed.units.borrow();
        units.get(map).and_then(|m| m.get(key)).is_some_and(test)
    }
    /// Where a value of the document is, as findings locate it (spine, R7).
    pub fn place(&self, value: JsonRef<'_>) -> Place {
        let at = value.location();
        Place {
            column: self.columns.borrow_mut().column(&self.loaded.text, &at),
            pointer: at.pointer,
            line: at.line,
            offset: at.byte_offset,
        }
    }
    pub fn kind(&self, binding: JsonRef<'_>) -> Option<&'a str> {
        field(
            self.root().get("sources")?.get(field(binding, "source")?)?,
            "kind",
        )
    }
    pub fn entry(&self, map: &str, key: &str, noun: &str) -> Result<JsonRef<'a>> {
        self.root()
            .get(map)
            .and_then(|m| m.get(key))
            .ok_or_else(|| {
                let keys: Vec<_> = self.entries(map).map(|(k, _)| k).collect();
                unknown(
                    format!(
                        "no {noun} named {} in {}",
                        quoted(key),
                        text::visible(&self.loaded.name)
                    ),
                    key,
                    keys.iter().copied(),
                    &keys,
                    &format!("ob {noun} list {}", hint_document(self.argument)),
                )
            })
    }

    pub fn identifying(&self, name: &str) -> impl Iterator<Item = &'a str> {
        self.entries("operations").filter_map(move |(k, v)| {
            (k == name || strings(v, "aliases").any(|a| a == name)).then_some(k)
        })
    }
    pub fn operation(&self, name: &str) -> Result<String> {
        let keys: Vec<_> = self.entries("operations").map(|(k, _)| k).collect();
        let list = format!("ob operation list {}", hint_document(self.argument));
        if let Some(proof) = self.loaded.validation.conformant() {
            return match crate::validate::operation(&proof, name, self.argument) {
                Ok(operation) => Ok(operation.key().to_owned()),
                // No close name: what there is, as every unknown name says.
                Err(problem) if problem.hints.is_empty() => Err(unknown(
                    problem.text(),
                    name,
                    std::iter::empty(),
                    &keys,
                    &list,
                )),
                Err(problem) => Err(problem.into()),
            };
        }
        let mut matches = self.identifying(name);
        match (matches.next(), matches.next()) {
            (Some(key), None) => Ok(key.into()),
            (Some(a), Some(b)) => Err(Error::refused(format!(
                "{} identifies both {} and {} (OBI-05)",
                quoted(name),
                text::visible(a),
                text::visible(b)
            ))),
            _ => Err(unknown(
                format!(
                    "no operation named {} in {}",
                    quoted(name),
                    text::visible(&self.loaded.name)
                ),
                name,
                self.entries("operations")
                    .flat_map(|(k, v)| std::iter::once(k).chain(strings(v, "aliases"))),
                &keys,
                &list,
            )),
        }
    }
}

/// What an OBI-02 finding at `pointer` makes unreadable: a part collection,
/// an entry, one field of an entry, or an operation's example or one field of
/// it (R3).
fn unit(pointer: &str) -> String {
    let segments: Vec<_> = pointer.split('/').skip(1).take(5).collect();
    let depth = match segments.as_slice() {
        ["operations", _, "examples", ..] => segments.len(),
        s => s.len().min(3),
    };
    segments[..depth]
        .iter()
        .fold(String::new(), |unit, s| format!("{unit}/{s}"))
}

/// The OBI-02 findings of a document, by what each makes unreadable. SDK
/// finding retention does not change rule evidence, so a report that omits
/// findings is assessed once more, keeping every finding the SDK's pointer
/// allowance admits; entries are asked about one by one only past that.
struct Malformed {
    units: RefCell<Units>,
    /// The entries already asked about, when findings are still omitted.
    checked: Option<RefCell<HashSet<(String, String)>>>,
}

impl Malformed {
    fn new(doc: &Document, loaded: &Loaded) -> Self {
        let report = loaded.validation.report();
        if report.evidence.get("OBI-02") != Some(&Evidence::Violated) {
            return Self {
                units: RefCell::default(),
                checked: None,
            };
        }
        let full = report
            .findings_truncated
            .then(|| doc.validate_with_limits(every_finding()).ok())
            .flatten();
        let report = full.as_ref().map_or(report, |v| v.report());
        let mut units = Units::new();
        for at in pointers(report, "", "") {
            insert(&mut units, &at);
        }
        Self {
            units: RefCell::new(units),
            checked: report.findings_truncated.then(RefCell::default),
        }
    }
}

/// By map and entry key, the pointers below the entry that are unreadable;
/// the entry itself is "".
type Units = HashMap<String, HashMap<String, HashSet<String>>>;

/// Record what an OBI-02 finding at `pointer` inside an entry makes unreadable.
fn insert(units: &mut Units, pointer: &str) {
    let unit = unit(pointer);
    let mut segments = unit.splitn(4, '/').skip(1);
    let (Some(map), Some(key)) = (segments.next(), segments.next()) else {
        return;
    };
    let below = segments.next().map(|s| format!("/{s}")).unwrap_or_default();
    let token = |s: &str| s.replace("~1", "/").replace("~0", "~");
    units
        .entry(token(map))
        .or_default()
        .entry(token(key))
        .or_default()
        .insert(below);
}

fn every_finding() -> ValidationLimits {
    ValidationLimits {
        max_findings: usize::MAX,
        ..ValidationLimits::default()
    }
}

/// The pointers of the OBI-02 findings under `from`, moved under `to`.
fn pointers(report: &ValidationReport, from: &str, to: &str) -> Vec<String> {
    report
        .findings
        .iter()
        .filter(|f| f.rule == "OBI-02")
        .filter_map(|f| f.location.as_ref()?.pointer.as_ref()?.as_str())
        .filter_map(|p| {
            let rest = p.strip_prefix(from)?;
            (rest.is_empty() || rest.starts_with('/')).then(|| format!("{to}{rest}"))
        })
        .collect()
}

/// An entry's OBI-02 finding pointers, from the same fixed schema asked about
/// it alone, or `None` when even that leaves findings unretained.
fn isolated_pointers(map: &str, entry: &str, value: JsonRef<'_>) -> Option<Vec<String>> {
    let mut stub = Document::new();
    if map != "operations" {
        let map_value = openbindings::JsonValue::parse("{}").ok()?;
        stub = stub.set(format!("/{map}").as_str(), &map_value).ok()?;
    }
    let at = format!("/{map}/entry");
    let validation = stub
        .set(at.as_str(), &value.to_owned())
        .ok()?
        .validate_with_limits(every_finding())
        .ok()?;
    let report = validation.report();
    (!report.findings_truncated).then(|| pointers(report, &at, entry))
}

/// Up to this many keys are listed when a name is close to none of them.
const LISTED: usize = 20;

/// The refusal of a name that identifies nothing (R4): the suggestion among
/// `candidates` when one is close; otherwise what there is, as ob invoke
/// lists operations: each of `keys` on a detail line, or past a screenful,
/// the `list` command that lists them (e2e2-consumer, e2e2-ci).
pub(super) fn unknown<'a>(
    mut message: String,
    name: &str,
    candidates: impl Iterator<Item = &'a str>,
    keys: &[&str],
    list: &str,
) -> Error {
    let Fallback { details, hints } = fallback(name, candidates, keys, list);
    for detail in details {
        message.push_str("\n  ");
        message.push_str(&detail);
    }
    for hint in hints {
        message.push_str("\nhint: ");
        message.push_str(&hint);
    }
    Error::usage(message)
}

/// What follows the refusal of a name that identifies nothing, as
/// [`unknown`] gives it, in its parts: the detail lines and the hints. A
/// command whose errors keep those apart (ob invoke, ob context) takes
/// them here, so every not-found name reads one way.
pub(crate) struct Fallback {
    pub(crate) details: Vec<String>,
    pub(crate) hints: Vec<String>,
}

pub(crate) fn fallback<'a>(
    name: &str,
    candidates: impl Iterator<Item = &'a str>,
    keys: &[&str],
    list: &str,
) -> Fallback {
    let (mut details, mut hints) = (vec![], vec![]);
    if let Some(key) = closest(name, candidates) {
        hints.push(format!("did you mean {}?", text::visible(key)));
    } else if keys.len() <= LISTED {
        details.extend(keys.iter().map(|key| text::visible(key).into_owned()));
    } else {
        hints.push(format!("{list} lists them"));
    }
    Fallback { details, hints }
}

/// The name among `keys` close enough to `name` to suggest (spine, R4).
pub(super) fn closest<'a>(name: &str, keys: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    let length = name.chars().count();
    keys.filter(|k| k.len().abs_diff(name.len()) <= name.len())
        .map(|k| (crate::validate::distance(name, k), k))
        .filter(|(d, _)| *d <= length / 3)
        .min_by_key(|(d, _)| *d)
        .map(|(_, k)| k)
}
