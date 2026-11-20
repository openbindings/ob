use super::*;
use crate::json::quoted;
use openbindings::{Document, JsonValue};
use std::ops::Range;

pub(super) struct Change {
    pub doc: Document,
    pub summary: String,
    pub patch: Vec<Json>,
    pub fields: Vec<(&'static str, Json)>,
    pub renamed: Option<(String, String)>,
}

impl Change {
    pub fn new(doc: &Document) -> Self {
        Self {
            doc: doc.clone(),
            summary: "no change".into(),
            patch: vec![],
            fields: vec![],
            renamed: None,
        }
    }
    pub fn record(&mut self, op: &str, target: &str, value: Option<Json>) {
        let mut f = vec![("op", Json::string(op)), ("path", Json::string(target))];
        if let Some(v) = value {
            f.push(("value", v));
        }
        self.patch.push(Json::Object(f));
    }
}

/// Name-token edits and layout-sensitive insertions have no equivalent SDK edit.
/// All offsets refer to the same SDK revision; SDK admission checks the result.
struct Splice {
    range: Range<usize>,
    text: String,
}
impl Splice {
    pub fn replace(v: JsonRef<'_>, text: String) -> Self {
        let at = v.location().byte_offset;
        Self {
            range: at..at + v.text().len(),
            text,
        }
    }

    pub fn append(parent: JsonRef<'_>, name: Option<&str>, value: &str) -> Result<Self> {
        let original = parent.text();
        let base = parent.location().byte_offset;
        let multiline = original.contains('\n');
        let (first, last) = if let Some(mut m) = parent.members() {
            let first = m.next();
            (first.map(|x| x.name), m.last().or(first).map(|x| x.value))
        } else if let Some(mut items) = parent.elements() {
            let first = items.next();
            (first, items.last().or(first))
        } else {
            return Err(Error::refused("the destination is not an object or array"));
        };
        let at = last.map_or(base + 1, |x| x.location().byte_offset + x.text().len());
        let separator = if multiline {
            let newline = if original.contains("\r\n") {
                "\r\n"
            } else {
                "\n"
            };
            let indent = first
                .map(|x| indent_before(original, x.location().byte_offset - base).to_owned())
                .unwrap_or_else(|| format!("{}  ", indent_before(original, original.len() - 1)));
            format!("{newline}{indent}")
        } else if original == "{}" || original == "[]" {
            "".into()
        } else if original.as_bytes().get(1) == Some(&b' ')
            || original.contains(", ")
            || name.is_none()
        {
            " ".into()
        } else {
            "".into()
        };
        let comma = if last.is_some() { "," } else { "" };
        let member = name
            .map(|n| {
                format!(
                    "{}:{}",
                    quoted(n),
                    if separator.is_empty() { "" } else { " " }
                )
            })
            .unwrap_or_default();
        Ok(Self {
            range: at..at,
            text: format!("{comma}{separator}{member}{value}"),
        })
    }
}
fn indent_before(source: &str, offset: usize) -> &str {
    let prefix = source[..offset].rsplit('\n').next().unwrap_or("");
    &prefix[..prefix.len() - prefix.trim_start_matches([' ', '\t']).len()]
}

/// Indentation of the first root member and the document's line ending.
pub(super) fn whitespace(root: JsonRef<'_>) -> (&str, &'static str) {
    let source = root.text();
    let newline = if source.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let indent = root
        .members()
        .and_then(|mut m| m.next())
        .map(|first| {
            indent_before(
                source,
                first.name.location().byte_offset - root.location().byte_offset,
            )
        })
        .filter(|indent| !indent.is_empty())
        .unwrap_or("  ");
    (indent, newline)
}

pub(super) struct ByteEdits<'a> {
    doc: &'a Document,
    edits: Vec<Splice>,
    inserted_bytes: usize,
}

impl<'a> ByteEdits<'a> {
    pub fn new(doc: &'a Document) -> Self {
        Self {
            doc,
            edits: Vec::new(),
            inserted_bytes: 0,
        }
    }

    pub fn replace(&mut self, v: JsonRef<'_>, raw: String) -> Result<()> {
        self.add(Splice::replace(v, raw))
    }
    pub fn append(&mut self, parent: JsonRef<'_>, name: Option<&str>, raw: &str) -> Result<()> {
        if let Some(name) = name
            && let Some(splice) = self.first_member(parent, name, raw)
        {
            return self.add(splice);
        }
        self.add(Splice::append(parent, name, raw)?)
    }
    /// An empty object written `{}` inside a container laid out one member per
    /// line takes its first member on a line of its own, one level deeper,
    /// as the rest of the document is laid out.
    fn first_member(&self, parent: JsonRef<'_>, name: &str, raw: &str) -> Option<Splice> {
        if parent.members()?.len() != 0 || parent.text().contains('\n') {
            return None;
        }
        let at = parent.location();
        let pointer = at.pointer.as_ref()?.as_str()?;
        let enclosing = self.doc.value().at(&pointer[..pointer.rfind('/')?])?;
        if !enclosing.text().contains('\n') {
            return None;
        }
        let source = std::str::from_utf8(self.doc.as_bytes()).ok()?;
        let line = indent_before(source, at.byte_offset);
        let (unit, newline) = whitespace(self.doc.value().view());
        Some(Splice {
            range: at.byte_offset..at.byte_offset + parent.text().len(),
            text: format!(
                "{{{newline}{line}{unit}{}: {raw}{newline}{line}}}",
                quoted(name)
            ),
        })
    }
    /// Insert a member before an existing name without moving any original bytes.
    pub fn before_member(
        &mut self,
        parent: JsonRef<'_>,
        next: JsonRef<'_>,
        name: &str,
        raw: &str,
    ) -> Result<()> {
        let start = next.location().byte_offset;
        let source = parent.text();
        let prefix = &source[..start - parent.location().byte_offset];
        let gap = &prefix[prefix.trim_end_matches([' ', '\t', '\r', '\n']).len()..];
        let colon = if gap.is_empty() { ":" } else { ": " };
        self.add(Splice {
            range: start..start,
            text: format!("{}{colon}{raw},{gap}", quoted(name)),
        })
    }
    fn add(&mut self, splice: Splice) -> Result<()> {
        // Non-overlapping replacement texts all survive in the final document.
        // Stop while planning if those texts alone cannot fit SDK admission.
        self.inserted_bytes = self.inserted_bytes.saturating_add(splice.text.len());
        if self.inserted_bytes > self.doc.limits().max_bytes {
            return Err(Error::refused("the edited document exceeds the byte limit"));
        }
        self.edits.push(splice);
        Ok(())
    }

    pub fn apply(self) -> Result<Document> {
        let Self { doc, mut edits, .. } = self;
        edits.sort_by_key(|s| (s.range.start, s.range.end));
        let old = doc.as_bytes();
        let mut bytes = Vec::new();
        let mut previous = 0;
        for s in edits {
            if s.range.start < previous {
                return Err(Error::refused("the requested edits overlap"));
            }
            bytes.extend_from_slice(&old[previous..s.range.start]);
            bytes.extend_from_slice(s.text.as_bytes());
            previous = s.range.end;
            if bytes.len() > doc.limits().max_bytes {
                return Err(Error::refused("the edited document exceeds the byte limit"));
            }
        }
        bytes.extend_from_slice(&old[previous..]);
        Document::parse_owned_with_limits(bytes, doc.limits())
            .map_err(|e| Error::refused(format!("cannot admit the edited document: {e}")))
    }
}

pub(super) fn locations(d: &Document, pointers: &[String]) -> Result<Json> {
    pointers
        .iter()
        .map(|at| {
            d.value()
                .at(at)
                .map(|v| location(d.as_bytes(), v))
                .ok_or_else(|| Error::refused("cannot locate the edited part"))
        })
        .collect::<Result<Vec<_>>>()
        .map(Json::Array)
}

/// A patch value for a report: every token spelled as written, on one line in
/// the report's own style, since the document's indentation would not fit it.
pub(super) fn exact(raw: &str) -> Result<Json> {
    let value =
        JsonValue::parse(raw).map_err(|e| Error::usage(format!("invalid JSON value: {e}")))?;
    exact_value(value.view())
}

pub(super) fn exact_value(value: JsonRef<'_>) -> Result<Json> {
    JsonValue::parse(inline(value))
        .map(Json::Exact)
        .map_err(|e| Error::usage(format!("invalid JSON value: {e}")))
}

pub(super) fn finish(parts: &Parts<'_>, m: &ArgMatches, change: Change) -> Result<()> {
    finish_to(
        parts,
        m,
        change,
        &mut io::stdout().lock(),
        &mut io::stderr().lock(),
    )
}

pub(super) fn finish_to(
    parts: &Parts<'_>,
    m: &ArgMatches,
    change: Change,
    out: &mut impl Write,
    err: &mut impl Write,
) -> Result<()> {
    let dry = m.get_flag("dry-run");
    let changed = !change.patch.is_empty();
    if changed {
        guard(parts, &change, err)?;
    }
    let new = change.doc.as_bytes();
    if !dry && parts.argument != "-" && changed {
        crate::storage::replace(parts.argument, &parts.loaded.text, new)?;
    }
    if arg(m, "format") == "json" {
        let report = json::edit_report(
            &parts.loaded.name,
            changed,
            !dry && changed,
            Json::Array(change.patch),
            change.fields,
        );
        json::write(out, &report)?;
    } else if dry && changed {
        let old = std::str::from_utf8(&parts.loaded.text)
            .map_err(|_| Error::usage("document is not UTF-8"))?;
        let next =
            std::str::from_utf8(new).map_err(|_| Error::refused("edited document is not UTF-8"))?;
        crate::storage::diff_to(out, &parts.loaded.name, old, next)?;
    } else if !dry && parts.argument == "-" {
        out.write_all(new)?;
    }
    if !dry || !changed {
        crate::output::summary(err, change.summary)?;
    }
    Ok(())
}

/// The shared guard (R3), told which operation a rename moved.
fn guard(parts: &Parts<'_>, change: &Change, err: &mut impl Write) -> Result<()> {
    let mut guard = crate::documents::Guard::edit();
    if let Some((old, new)) = &change.renamed {
        guard = guard.renamed(path("/operations", old), path("/operations", new));
    }
    for line in guard.check(parts.loaded, &change.doc)? {
        writeln!(err, "{line}")?;
    }
    Ok(())
}
pub(super) fn remap(pointer: &str, old: &str, new: &str) -> Option<String> {
    let prefix = path("/operations", old);
    let suffix = pointer.strip_prefix(&prefix)?;
    (suffix.is_empty() || suffix.starts_with('/'))
        .then(|| format!("{}{suffix}", path("/operations", new)))
}
