use super::*;
use crate::{findings, json::quoted, obi::Loaded};
use openbindings::{Conformance, Document, Evidence, JsonKind};
use std::collections::{HashMap, HashSet};

pub(super) fn load(argument: &str, editing: bool) -> Result<Loaded> {
    if obi::is_url(argument) {
        if editing {
            return Err(Error::usage("a document to change must be a path or -"));
        }
        return Ok(crate::document_url::read(argument)?.loaded(argument)?);
    }
    Ok(obi::Reader::default().read(argument)?)
}

pub(super) struct Parts<'a> {
    pub loaded: &'a Loaded,
    pub argument: &'a str,
    pub doc: &'a Document,
    malformed: HashSet<String>,
    bindings: HashMap<&'a str, Vec<&'a str>>,
    dependencies: HashMap<&'a str, Vec<&'a str>>,
}

impl<'a> Parts<'a> {
    pub fn new(loaded: &'a Loaded, argument: &'a str, editing: bool) -> Result<Self> {
        let report = loaded.validation.report();
        let doc = loaded
            .validation
            .document()
            .filter(|d| {
                report.evidence.get("OBI-01") == Some(&Evidence::Met)
                    && d.value().kind() == JsonKind::Object
            })
            .ok_or_else(|| {
                let first = findings::shown(loaded)
                    .first()
                    .map(|f| format!("\n  {}", f.line(&loaded.name)))
                    .unwrap_or_default();
                Error::usage(format!(
                    "cannot read {} as a document{first}\nhint: ob validate {} lists the findings",
                    text::visible(&loaded.name),
                    text::shell(argument)
                ))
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
                    "does not conform"
                } else {
                    "is undetermined"
                },
                text::shell(argument)
            )?;
        }
        let mut malformed = HashSet::new();
        if report.evidence.get("OBI-02") == Some(&Evidence::Violated) {
            for finding in report.findings.iter().filter(|f| f.rule == "OBI-02") {
                if let Some(p) = finding
                    .location
                    .as_ref()
                    .and_then(|l| l.pointer.as_ref())
                    .and_then(|p| p.as_str())
                {
                    malformed.insert(unit(p));
                }
            }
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
            loaded,
            argument,
            doc,
            malformed,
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
        if v.kind() != JsonKind::Object {
            return true;
        }
        let report = self.loaded.validation.report();
        if report.evidence.get("OBI-02") != Some(&Evidence::Violated) {
            return false;
        }
        if self.malformed.contains(&path(&format!("/{map}"), key)) {
            return true;
        }
        // SDK finding retention does not change normative rule evidence. If the
        // row's position might have been omitted, ask the same fixed schema
        // about this row in isolation before displaying it as readable.
        report.findings_truncated && invalid_entry_shape(map, v)
    }
    /// A list row ob cannot show: the entry, or a field the row reads, is
    /// unreadable. A display of the entry alone shows its other fields.
    pub fn bad(&self, map: &str, key: &str, v: JsonRef<'_>) -> bool {
        let fields: &[&str] = match map {
            "operations" => &["aliases", "deprecated"],
            "bindings" => &[
                "operation",
                "source",
                "idempotent",
                "preference",
                "deprecated",
            ],
            _ => &["operation", "kinds"],
        };
        self.unreadable(map, key, v) || fields.iter().any(|f| self.malformed(map, key, f))
    }
    /// A field of a readable entry whose shape is wrong.
    pub fn malformed(&self, map: &str, key: &str, field: &str) -> bool {
        self.malformed_at(&path(&path(&format!("/{map}"), key), field))
    }
    /// The value at `pointer`, an example or a field of one, has the wrong shape.
    pub fn malformed_at(&self, pointer: &str) -> bool {
        self.malformed.contains(pointer)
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
                missing(
                    format!(
                        "no {noun} named {} in {}",
                        quoted(key),
                        text::visible(&self.loaded.name)
                    ),
                    key,
                    self.entries(map).map(|(k, _)| k),
                )
            })
    }

    pub fn identifying(&self, name: &str) -> impl Iterator<Item = &'a str> {
        self.entries("operations").filter_map(move |(k, v)| {
            (k == name || strings(v, "aliases").any(|a| a == name)).then_some(k)
        })
    }
    pub fn operation(&self, name: &str) -> Result<String> {
        if let Some(proof) = self.loaded.validation.conformant() {
            return Ok(crate::validate::operation(&proof, name, self.argument)?
                .key()
                .to_owned());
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
            _ => Err(missing(
                format!(
                    "no operation named {} in {}",
                    quoted(name),
                    text::visible(&self.loaded.name)
                ),
                name,
                self.entries("operations")
                    .flat_map(|(k, v)| std::iter::once(k).chain(strings(v, "aliases"))),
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

fn invalid_entry_shape(map: &str, value: JsonRef<'_>) -> bool {
    let mut stub = Document::new();
    if map != "operations" {
        let Ok(map_value) = openbindings::JsonValue::parse("{}") else {
            return true;
        };
        let Ok(doc) = stub.set(format!("/{map}").as_str(), &map_value) else {
            return true;
        };
        stub = doc;
    }
    stub.set(format!("/{map}/entry").as_str(), &value.to_owned())
        .ok()
        .and_then(|d| d.validate().ok())
        .is_none_or(|v| v.report().evidence.get("OBI-02") != Some(&Evidence::Met))
}

pub(super) fn missing<'a>(
    mut message: String,
    name: &str,
    keys: impl Iterator<Item = &'a str>,
) -> Error {
    let length = name.chars().count();
    if let Some((_, key)) = keys
        .filter(|k| k.len().abs_diff(name.len()) <= name.len())
        .map(|k| (crate::validate::distance(name, k), k))
        .filter(|(d, _)| *d <= length / 3)
        .min_by_key(|(d, _)| *d)
    {
        message.push_str(&format!("\nhint: did you mean {}?", text::visible(key)));
    }
    Error::usage(message)
}
