mod native;
use super::*;
use crate::output;
use openbindings::{Conformance, ConformantDocument, JsonRef};
use std::{borrow::Cow, collections::HashMap, io::IsTerminal};

pub(super) fn run(m: &ArgMatches, warnings: &Warnings) -> Result<Status> {
    if crate::native::enabled(m) {
        return native::run(m, warnings);
    }
    let path = arg(m, "obi");
    let part = m.get_one::<String>("part");
    let source = if obi::is_url(path) {
        obi::Reader::new(warnings).versioned(path)?
    } else {
        storage::versioned(path)?
    };
    let raw = arg(m, "format") == "json";
    // The bytes of a text of another line are printed as stored; every
    // other use of one, a part of it included, is refused (R2).
    if raw && part.is_none() && source.validation.is_err() {
        output::result(&source.text, warnings)?;
        return Ok(Status::Done);
    }
    let input = source.loaded(path)?;
    let doc = readable(&input, path).map_err(|error| described(error, &input, path))?;
    if let Some(warning) = diagnosis(&input, path) {
        warnings.warn(warning);
    }
    if let Some(proof) = input.validation.conformant()
        && let Some(barred) = crate::installed_kinds::barred(&proof, input.by.as_ref(), path)
    {
        warnings.add(barred);
    }
    // The literal part renderer would mistake a reference object for an
    // operation with no fields. Keep raw whole-document reads byte exact.
    if (!raw || part.is_some())
        && let Some(proof) = input.validation.conformant()
        && proof.uses_native_references()
    {
        return native::show(m, warnings, proof);
    }
    if let Some(part) = part {
        crate::parts::show(&input, path, part, raw, warnings)?;
    } else if raw {
        output::result(&input.text, warnings)?;
    } else {
        let proof = input.validation.conformant();
        let links = Links::new(doc, proof.as_ref());
        if let Some(warning) = &links.uncounted {
            warnings.warn(warning.clone());
        }
        let mut hints = Vec::new();
        let mut stdout = output::stdout();
        let piped = !std::io::stdout().is_terminal();
        overview(&input, doc, &links, &mut stdout, &mut hints, piped)?;
        let mut stderr = output::stderr();
        warnings.print(&mut stderr)?;
        for hint in hints {
            output::diagnostic(&mut stderr, "hint", hint)?;
        }
    }
    if let Some(route) = description_hint(&input, path) {
        warnings.print(&mut output::stderr())?;
        output::diagnostic(&mut output::stderr(), "hint", route)?;
    }
    Ok(Status::Done)
}

/// The warning about a document that is shown although it does not conform
/// (R3).
pub(super) fn diagnosis(input: &Loaded, path: &str) -> Option<String> {
    let report = input.validation.report();
    let state = match report.conclusion {
        Conformance::Conformant => return None,
        Conformance::NonConformant => "is non-conformant",
        Conformance::Undetermined => "has undetermined conformance",
    };
    let rules: Vec<_> = report
        .rules
        .iter()
        .filter_map(|(r, e)| {
            matches!(e, RuleStatus::Violated | RuleStatus::Inconclusive).then_some(*r)
        })
        .collect();
    Some(format!(
        "{} {state} ({}); {}",
        text::name(&input.name),
        rules.join(", "),
        hint(path)
    ))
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
        text::name(&input.name),
        at.line,
        text::column(&input.text, &at)
    )
}
fn label(s: &str) -> String {
    text::visible(s).into_owned()
}
fn metadata(
    input: &Loaded,
    value: JsonRef<'_>,
    field: &str,
    hints: &mut Vec<String>,
) -> Option<String> {
    value.get(field).map(|v| {
        v.as_str().as_deref().map(label).unwrap_or_else(|| {
            warn_unreadable(
                input,
                v,
                "a string",
                format!("give {field} a string value"),
                hints,
            )
        })
    })
}
fn warn_unreadable(
    input: &Loaded,
    value: JsonRef<'_>,
    expected: &str,
    hint: String,
    hints: &mut Vec<String>,
) -> String {
    let cause = format!(
        "{}: expected {expected}, found {}",
        unreadable(input, value),
        format!("{:?}", value.kind()).to_ascii_lowercase()
    );
    hints.push(hint);
    cause
}

fn members<'a>(v: JsonRef<'a>, map: &str) -> impl Iterator<Item = (&'a str, JsonRef<'a>)> {
    v.get(map)
        .and_then(|m| m.members())
        .into_iter()
        .flatten()
        .filter_map(|m| Some((crate::names::member_name(m.name.as_str()?), m.value)))
}

#[derive(Default)]
struct Links<'a> {
    bindings: HashMap<String, Vec<&'a str>>,
    consumers: HashMap<String, Vec<&'a str>>,
    source_counts: HashMap<String, usize>,
    references: HashMap<String, usize>,
    /// Why the references counted are not all the document's.
    uncounted: Option<crate::output::Warning>,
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
                .map(|d| d.operation_key().into_owned())
                .or_else(|| v.get("operation")?.as_str().map(Cow::into_owned));
            if let Some(op) = op {
                links.consumers.entry(op).or_default().push(key);
            }
        }
        if members(root, "schemas").any(|(_, v)| schema_shape(v)) {
            let (references, uncounted) = crate::schema::known_references(doc);
            links.uncounted = uncounted;
            for key in references.iter().filter_map(crate::schema::reached) {
                *links.references.entry(key).or_default() += 1;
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

fn overview(
    input: &Loaded,
    doc: &Document,
    links: &Links<'_>,
    out: &mut impl Write,
    hints: &mut Vec<String>,
    piped: bool,
) -> Result<()> {
    let root = doc.value().view();
    let mut title =
        vec![metadata(input, root, "name", hints).unwrap_or_else(|| "Unnamed interface".into())];
    if let Some(v) = metadata(input, root, "version", hints) {
        title.push(format!("version {v}"));
    }
    title.push(
        metadata(input, root, "openbindings", hints)
            .map(|s| format!("declares OpenBindings {s}"))
            .unwrap_or_else(|| "no OpenBindings version declared".to_owned()),
    );
    writeln!(out, "{}", title.join(", "))?;
    // A description keeps its line breaks, which an author writes to
    // separate paragraphs, indented as the description's place is, and so is
    // the location of one ob cannot read (STYLE S9).
    if let Some(v) = root.get("description") {
        match v.as_str() {
            Some(text) => {
                for line in description(&text) {
                    writeln!(out, "{line}")?;
                }
            }
            None => writeln!(
                out,
                "  {}",
                warn_unreadable(
                    input,
                    v,
                    "a string",
                    "give description a string value".into(),
                    hints
                )
            )?,
        }
    }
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
            writeln!(
                out,
                "  {}",
                warn_unreadable(
                    input,
                    collection,
                    "an object",
                    format!("make {map} an object keyed by entry name"),
                    hints
                )
            )?;
            continue;
        };
        let rows = items
            .map(|m| {
                let key = crate::names::member_name(
                    m.name.as_str().expect("OBI-01 gives scalar member names"),
                );
                if let Some(&bad) = malformed.get(map).and_then(|entries| entries.get(key)) {
                    return (vec![label(key), unreadable(input, bad)], None);
                }
                match row(map, key, m.value, links) {
                    Ok(row) => {
                        let description = (map == "operations")
                            .then(|| first_line(m.value.get("description")?.as_str()?))
                            .flatten()
                            .filter(|line| !line.trim().is_empty());
                        (row, description)
                    }
                    Err(bad) => (vec![label(key), unreadable(input, bad)], None),
                }
            })
            .collect::<Vec<_>>();
        table(out, &rows, piped)?;
    }
    Ok(())
}

/// The first line of a text, lent from the document where the text is.
fn first_line(text: Cow<'_, str>) -> Option<Cow<'_, str>> {
    match text {
        Cow::Borrowed(text) => text.lines().next().map(Cow::Borrowed),
        Cow::Owned(text) => text.lines().next().map(|line| Cow::Owned(line.to_owned())),
    }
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

/// Whether a schema's row can be read: an object, or a boolean schema.
fn schema_shape(v: JsonRef<'_>) -> bool {
    matches!(v.kind(), JsonKind::Object | JsonKind::Boolean)
}

type Field<'a, T> = std::result::Result<T, JsonRef<'a>>;
fn string<'a>(entry: JsonRef<'a>, field: &str) -> Field<'a, String> {
    let v = entry.get(field).ok_or(entry)?;
    v.as_str().as_deref().map(label).ok_or(v)
}
fn strings<'a>(entry: JsonRef<'a>, field: &str) -> Field<'a, Option<String>> {
    let Some(v) = entry.get(field) else {
        return Ok(None);
    };
    v.elements()
        .ok_or(v)?
        .map(|v| v.as_str().as_deref().map(label).ok_or(v))
        .collect::<Field<Vec<_>>>()
        .map(|names| Some(names.join(", ")))
}
fn row<'a>(map: &str, key: &str, v: JsonRef<'a>, links: &Links<'_>) -> Field<'a, Vec<String>> {
    let mut cells = vec![label(key)];
    if map == "schemas" {
        if !schema_shape(v) {
            return Err(v);
        }
        let n = links.references.get(key).copied().unwrap_or(0);
        cells.push(match (&links.uncounted, n) {
            (None, _) => count(n, "reference"),
            (Some(_), 0) => "references not counted".to_owned(),
            (Some(_), _) => format!("at least {}", count(n, "reference")),
        });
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
            if let Some(deprecated) = v.get("deprecated") {
                if deprecated.kind() != JsonKind::Boolean {
                    return Err(deprecated);
                }
                // Said as a binding's is, where it is (choice 77).
                if deprecated.as_bool() == Some(true) {
                    cells.push("deprecated true".to_owned());
                }
            }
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
fn table(
    out: &mut impl Write,
    rows: &[(Vec<String>, Option<Cow<'_, str>>)],
    piped: bool,
) -> io::Result<()> {
    if rows.is_empty() {
        // An empty list in a show view is none (STYLE S9).
        return writeln!(out, "  none");
    }
    let widths = crate::output::widths(rows.iter().map(|(cells, _)| cells.as_slice()));
    if rows.iter().all(|(_, description)| description.is_none()) {
        for (cells, _) in rows {
            writeln!(out, "  {}", output::row(cells, &widths))?;
        }
        return Ok(());
    }
    let rendered: Vec<_> = rows
        .iter()
        .map(|(cells, description)| (crate::output::row(cells, &widths), description))
        .collect();
    let column = rendered
        .iter()
        .map(|(line, _)| line.chars().count())
        .max()
        .unwrap_or(0);
    let room = output::columns().saturating_sub(5 + column);
    for (row, description) in rendered {
        write!(out, "  {row}")?;
        if let Some(description) = description.as_deref().filter(|_| piped || room >= 20) {
            write!(
                out,
                "{:padding$}",
                "",
                padding = column - row.chars().count()
            )?;
            let visible = text::visible(description);
            if room < 20 || visible.chars().count() <= room {
                write!(out, "   {visible}")?;
            } else {
                let first: String = visible.chars().take(room - 3).collect();
                write!(out, "   {}...", first.trim_end())?;
            }
        }
        writeln!(out)?;
    }
    Ok(())
}
