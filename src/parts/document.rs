use super::*;
use crate::{
    findings,
    json::quoted,
    names,
    obi::{Loaded, Problem},
};
use openbindings::{Document, Evidence, JsonKind, ValidationLimits, ValidationReport};
use std::{
    cell::{OnceCell, RefCell},
    collections::{HashMap, HashSet},
};

pub(super) struct Parts<'a> {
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
    /// The parts of a document ob can read: a JSON object meeting OBI-01
    /// (spine, R3). The caller has warned about one that does not conform.
    pub fn new(loaded: &'a Loaded, argument: &'a str) -> Result<Self> {
        let report = loaded.validation.report();
        let doc = loaded
            .validation
            .document()
            .filter(|d| {
                report.evidence.get("OBI-01") == Some(&Evidence::Met)
                    && d.value().kind() == JsonKind::Object
            })
            .ok_or_else(|| findings::unreadable(loaded, &text::hint_document(argument)))?;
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
    /// The entry `key` of `map`. A key that names none gets a did-you-mean
    /// in the form the part was typed in, `form` and the key, such as
    /// `bindings/createTask.http`, or what there is.
    pub fn entry(&self, map: &str, key: &str, noun: &str, form: &str) -> Result<JsonRef<'a>> {
        self.root()
            .get(map)
            .and_then(|m| m.get(key))
            .ok_or_else(|| {
                let keys: Vec<_> = self.entries(map).map(|(k, _)| k).collect();
                let message = format!(
                    "no {noun} named {} in {}",
                    quoted(key),
                    text::visible(&self.loaded.name)
                );
                let refusal = Problem::new(Status::Trouble, "", message);
                self.unknown(refusal, key, keys.iter().copied(), map, &keys, form)
                    .into()
            })
    }

    /// The refusal of `name`, which identifies nothing in `map`: `problem`,
    /// its sentence, then a did-you-mean naming the part `form` and `name`
    /// may have meant ([Parts::meant]), or the closest of `candidates` after
    /// `form`, or what there is.
    fn unknown<'k>(
        &self,
        problem: Problem,
        name: &str,
        candidates: impl IntoIterator<Item = &'k str>,
        map: &str,
        keys: &[&str],
        form: &str,
    ) -> Problem {
        let close = self
            .meant(&format!("{form}{name}"))
            .or_else(|| names::closest(name, candidates).map(|close| format!("{form}{close}")));
        match close {
            Some(close) => problem.hint(format!("did you mean {}?", text::visible(&close))),
            None => self.listed(problem, map, keys),
        }
    }

    /// `problem`, a name close to none of `map`, with what there is.
    fn listed(&self, mut problem: Problem, map: &str, keys: &[&str]) -> Problem {
        let there = self.there(map, keys).fallback();
        problem.message.push_str(&there.clause);
        problem.details.extend(there.details);
        problem.hints.extend(there.hint);
        problem
    }

    /// The part a name that names none may have meant beyond a typo, as
    /// `typed` (crate::names::meant): every part of the document is one ob
    /// show takes, and a bare name names an operation (R4). A name the
    /// document holds as given, in another map or as an operation's key, is
    /// surer than a typo, so it is offered first.
    pub fn meant(&self, typed: &str) -> Option<String> {
        let parts: Vec<_> = super::show::MAPS
            .iter()
            .flat_map(|&(map, _)| {
                self.entries(map).map(move |(key, v)| names::Part {
                    map,
                    key,
                    operation: (map == "bindings").then(|| field(v, "operation")).flatten(),
                })
            })
            .collect();
        names::meant(typed, "operations", &parts)
    }

    /// What the document has under `map`, for a name close to none of it.
    pub fn there<'k>(&'k self, map: &'k str, keys: &'k [&'k str]) -> names::There<'k> {
        names::There {
            holder: "it",
            noun: (singular(map), map),
            names: keys,
            list: Some(format!("ob show {}", hint_document(self.argument))),
        }
    }

    pub fn identifying(&self, name: &str) -> impl Iterator<Item = &'a str> {
        self.entries("operations").filter_map(move |(k, v)| {
            (k == name || strings(v, "aliases").any(|a| a == name)).then_some(k)
        })
    }
    /// The key of the operation `name` identifies, by its key or an alias
    /// (§5.1), typed after `form`: nothing, or `operations/`.
    pub fn operation(&self, name: &str, form: &str) -> Result<String> {
        let keys: Vec<_> = self.entries("operations").map(|(k, _)| k).collect();
        if let Some(proof) = self.loaded.validation.conformant() {
            return crate::validate::resolved(&proof, name, self.argument)
                .map(|operation| operation.key().to_owned())
                .map_err(|mut problem| {
                    // The did-you-mean in the form the name was typed in;
                    // the part the name may have meant comes first.
                    for hint in &mut problem.hints {
                        if let Some(rest) = hint.strip_prefix("did you mean ") {
                            *hint = format!("did you mean {form}{rest}");
                        }
                    }
                    if let Some(meant) = self.meant(&format!("{form}{name}")) {
                        problem.hints = vec![format!("did you mean {}?", text::visible(&meant))];
                    }
                    // No close name: what there is, as every unknown name says.
                    if problem.hints.is_empty() {
                        problem = self.listed(problem, "operations", &keys);
                    }
                    problem.into()
                });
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
            _ => Err(self
                .unknown(
                    crate::validate::not_found(name, &self.loaded.name),
                    name,
                    self.entries("operations")
                        .flat_map(|(k, v)| std::iter::once(k).chain(strings(v, "aliases"))),
                    "operations",
                    &keys,
                    form,
                )
                .into()),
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

/// The part a map holds one of: `operation` for `operations`.
fn singular(map: &str) -> &str {
    match map {
        "dependencies" => "dependency",
        other => other.strip_suffix('s').unwrap_or(other),
    }
}
