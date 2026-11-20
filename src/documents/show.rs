use super::*;
use openbindings::{
    Conformance, ConformantDocument, JsonRef, ReferenceReport, ReferenceResolution,
};
use std::collections::HashMap;

pub(super) fn run(m: &ArgMatches) -> Result<Status> {
    let path = arg(m, "obi");
    let source = if obi::is_url(path) {
        crate::document_url::read(path)?
    } else {
        obi::Reader::default().versioned(path)?
    };
    let raw = arg(m, "format") == "json";
    if raw && source.validation.is_err() {
        io::stdout().lock().write_all(&source.text)?;
        return Ok(Status::Done);
    }
    let input = source.loaded(path)?;
    let doc = readable(&input, path)?;
    warn(&input, path)?;
    if raw {
        io::stdout().lock().write_all(&input.text)?;
    } else {
        overview(&input, doc, &mut io::stdout().lock())?;
    }
    Ok(Status::Done)
}

fn warn(input: &Loaded, path: &str) -> Result<()> {
    let report = input.validation.report();
    let state = match report.conclusion {
        Conformance::Conformant => return Ok(()),
        Conformance::NonConformant => "is non-conformant",
        Conformance::Undetermined => "has undetermined conformance",
    };
    let rules: Vec<_> = report
        .evidence
        .iter()
        .filter_map(|(r, e)| matches!(e, Evidence::Violated | Evidence::Inconclusive).then_some(*r))
        .collect();
    writeln!(
        io::stderr().lock(),
        "warning: {} {state} ({}); {}",
        input.name,
        rules.join(", "),
        hint(path)
    )?;
    Ok(())
}

fn unreadable(input: &Loaded, value: JsonRef<'_>) -> String {
    let at = value.location();
    let pointer = at
        .pointer
        .as_ref()
        .map(text::at)
        .unwrap_or_else(|| "/".to_owned());
    format!(
        "unreadable: {}:{}:{} (at {pointer})",
        input.name,
        at.line,
        text::column(&input.text, &at)
    )
}
fn label(s: &str) -> String {
    text::visible(s).into_owned()
}
/// A description keeps its line breaks, which an author writes to separate
/// paragraphs; every other control character stays escaped.
fn prose(s: &str) -> String {
    s.split('\n')
        .map(|line| label(line.strip_suffix('\r').unwrap_or(line)))
        .collect::<Vec<_>>()
        .join("\n")
}
fn metadata(input: &Loaded, value: JsonRef<'_>, field: &str) -> Option<String> {
    value.get(field).map(|v| {
        v.as_str()
            .map(label)
            .unwrap_or_else(|| unreadable(input, v))
    })
}
fn count(n: usize, noun: &str) -> String {
    format!("{n} {noun}{}", if n == 1 { "" } else { "s" })
}
fn members<'a>(v: JsonRef<'a>, map: &str) -> impl Iterator<Item = (&'a str, JsonRef<'a>)> {
    v.get(map)
        .and_then(|m| m.members())
        .into_iter()
        .flatten()
        .filter_map(|m| Some((m.name.as_str()?, m.value)))
}

#[derive(Default)]
struct Links<'a> {
    bindings: HashMap<String, Vec<&'a str>>,
    consumers: HashMap<String, Vec<&'a str>>,
    source_counts: HashMap<String, usize>,
    references: HashMap<String, usize>,
    incomplete: bool,
}
impl<'a> Links<'a> {
    fn new(doc: &'a Document, proof: Option<&ConformantDocument>) -> Self {
        let root = doc.value().view();
        let mut links = Self::default();
        // Iterate the author's map for display order. A proof supplies the
        // relationships; on a draft only the literal, readable fields exist.
        for (key, v) in members(root, "bindings") {
            if let Some(b) = proof.and_then(|p| p.binding(key)) {
                links
                    .bindings
                    .entry(b.operation_key().into())
                    .or_default()
                    .push(key);
                *links
                    .source_counts
                    .entry(b.source_key().into())
                    .or_default() += 1;
            } else {
                if let Some(op) = v.get("operation").and_then(|v| v.as_str()) {
                    links.bindings.entry(op.into()).or_default().push(key);
                }
                if let Some(src) = v.get("source").and_then(|v| v.as_str()) {
                    *links.source_counts.entry(src.into()).or_default() += 1;
                }
            }
        }
        for (key, v) in members(root, "dependencies") {
            let op = proof
                .and_then(|p| p.dependency(key))
                .map(|d| d.operation_key().to_owned())
                .or_else(|| v.get("operation")?.as_str().map(str::to_owned));
            if let Some(op) = op {
                links.consumers.entry(op).or_default().push(key);
            }
        }
        if root.get("schemas").is_some() {
            let refs = match doc.references() {
                ReferenceReport::Complete { references } => references,
                ReferenceReport::Incomplete { retained, .. } => {
                    links.incomplete = true;
                    retained
                }
            };
            for r in refs {
                if let ReferenceResolution::Located { target, .. } = r.resolution
                    && target.retrieval_uri.is_none()
                    && let Some(path) = target
                        .pointer
                        .as_str()
                        .and_then(|s| s.strip_prefix("/schemas/"))
                    && let Some(key) = path.split('/').next()
                {
                    *links
                        .references
                        .entry(key.replace("~1", "/").replace("~0", "~"))
                        .or_default() += 1;
                }
            }
        }
        links
    }
    fn use_of(&self, key: &str) -> String {
        let mut uses = Vec::new();
        for (prefix, map) in [
            ("realized through", &self.bindings),
            ("consumed by", &self.consumers),
        ] {
            if let Some(keys) = map.get(key) {
                uses.push(format!(
                    "{prefix} {}",
                    keys.iter().map(|s| label(s)).collect::<Vec<_>>().join(", ")
                ));
            }
        }
        if uses.is_empty() {
            "neither realized nor consumed".to_owned()
        } else {
            uses.join("; ")
        }
    }
}

fn overview(input: &Loaded, doc: &Document, out: &mut impl Write) -> Result<()> {
    let root = doc.value().view();
    let mut title =
        vec![metadata(input, root, "name").unwrap_or_else(|| "Unnamed interface".into())];
    if let Some(v) = metadata(input, root, "version") {
        title.push(format!("version {v}"));
    }
    title.push(
        metadata(input, root, "openbindings")
            .map(|s| format!("declares OpenBindings {s}"))
            .unwrap_or_else(|| "no OpenBindings version declared".to_owned()),
    );
    writeln!(out, "{}", title.join(", "))?;
    if let Some(v) = root.get("description") {
        let text = v
            .as_str()
            .map(prose)
            .unwrap_or_else(|| unreadable(input, v));
        writeln!(out, "{text}")?;
    }
    let proof = input.validation.conformant();
    let links = Links::new(doc, proof.as_ref());
    let malformed = malformed_entries(input, doc);
    for (map, heading) in [
        ("operations", "Operations"),
        ("sources", "Sources"),
        ("bindings", "Bindings"),
        ("dependencies", "Dependencies"),
        ("schemas", "Schemas"),
    ] {
        let Some(collection) = root.get(map) else {
            continue;
        };
        writeln!(out, "\n{heading}")?;
        let Some(items) = collection.members() else {
            writeln!(out, "  {}", unreadable(input, collection))?;
            continue;
        };
        let rows = items
            .map(|m| {
                let key = m.name.as_str().expect("OBI-01 gives scalar member names");
                if let Some(&bad) = malformed.get(map).and_then(|entries| entries.get(key)) {
                    return vec![label(key), unreadable(input, bad)];
                }
                match row(map, key, m.value, &links) {
                    Ok(row) => row,
                    Err(bad) => vec![label(key), unreadable(input, bad)],
                }
            })
            .collect::<Vec<_>>();
        table(out, &rows)?;
    }
    Ok(())
}

/// A type/required finding in an entry can be on a field the overview
/// normally elides. Unknown extension-like fields or dangling references do
/// not make its readable fields disappear (J5).
fn malformed_entries<'a>(
    input: &'a Loaded,
    doc: &'a Document,
) -> HashMap<&'a str, HashMap<String, JsonRef<'a>>> {
    let mut entries = HashMap::new();
    for f in &input.validation.report().findings {
        if f.rule != "OBI-02" || !matches!(f.keyword, Some("type" | "anyOf" | "required")) {
            continue;
        }
        let Some(pointer) = f.location.as_ref().and_then(|l| l.pointer.as_ref()) else {
            continue;
        };
        let Some(path) = pointer.as_str() else {
            continue;
        };
        let mut segments = path.split('/').skip(1);
        if let (Some(map), Some(key), Some(value)) = (
            segments.next(),
            segments.next(),
            doc.value().at_pointer(pointer),
        ) {
            entries
                .entry(map)
                .or_insert_with(HashMap::new)
                .entry(key.replace("~1", "/").replace("~0", "~"))
                .or_insert(value);
        }
    }
    entries
}

type Field<'a, T> = std::result::Result<T, JsonRef<'a>>;
fn string<'a>(entry: JsonRef<'a>, field: &str) -> Field<'a, String> {
    let v = entry.get(field).ok_or(entry)?;
    v.as_str().map(label).ok_or(v)
}
fn strings<'a>(entry: JsonRef<'a>, field: &str) -> Field<'a, Option<String>> {
    let Some(v) = entry.get(field) else {
        return Ok(None);
    };
    v.elements()
        .ok_or(v)?
        .map(|v| v.as_str().map(label).ok_or(v))
        .collect::<Field<Vec<_>>>()
        .map(|names| Some(names.join(", ")))
}
fn row<'a>(map: &str, key: &str, v: JsonRef<'a>, links: &Links<'_>) -> Field<'a, Vec<String>> {
    let mut cells = vec![label(key)];
    if map == "schemas" {
        if !matches!(v.kind(), JsonKind::Object | JsonKind::Boolean) {
            return Err(v);
        }
        let n = links.references.get(key).copied().unwrap_or(0);
        let prefix = if links.incomplete { "at least " } else { "" };
        cells.push(format!("{prefix}{}", count(n, "reference")));
        return Ok(cells);
    }
    if v.kind() != JsonKind::Object {
        return Err(v);
    }
    match map {
        "operations" => {
            if let Some(aliases) = strings(v, "aliases")?
                && !aliases.is_empty()
            {
                cells[0].push_str(&format!(" ({aliases})"));
            }
            cells.push(links.use_of(key));
        }
        "sources" => {
            cells.push(string(v, "kind")?);
            cells.push(count(
                links.source_counts.get(key).copied().unwrap_or(0),
                "binding",
            ));
        }
        "bindings" => {
            cells.push(string(v, "operation")?);
            cells.push(string(v, "source")?);
            let mut claims = Vec::new();
            for (field, kind) in [
                ("idempotent", JsonKind::Boolean),
                ("preference", JsonKind::Number),
                ("deprecated", JsonKind::Boolean),
            ] {
                if let Some(c) = v.get(field) {
                    if c.kind() != kind {
                        return Err(c);
                    }
                    claims.push(format!("{field} {}", c.text()));
                }
            }
            if !claims.is_empty() {
                cells.push(claims.join(", "));
            }
        }
        "dependencies" => {
            cells.push(string(v, "operation")?);
            if let Some(kinds) = strings(v, "kinds")? {
                cells.push(format!("kinds {kinds}"));
            }
        }
        _ => unreachable!("overview section"),
    }
    Ok(cells)
}
fn table(out: &mut impl Write, rows: &[Vec<String>]) -> io::Result<()> {
    if rows.is_empty() {
        return writeln!(out, "  (none)");
    }
    let mut widths = [0; 4];
    for row in rows {
        for (width, cell) in widths.iter_mut().zip(row) {
            // A long key still prints in full. Do not pad every other row
            // by an unbounded amount because one identifier is very long.
            *width = (*width).max(cell.chars().take(80).count());
        }
    }
    for row in rows {
        write!(out, "  ")?;
        for (i, cell) in row.iter().enumerate() {
            if i + 1 == row.len() {
                writeln!(out, "{cell}")?;
            } else {
                write!(out, "{cell:<w$}   ", w = widths[i])?;
            }
        }
    }
    Ok(())
}
