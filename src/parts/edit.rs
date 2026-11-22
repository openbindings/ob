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
    /// What the plan found to warn about, each a whole `warning:` line and
    /// its detail lines, printed after the summary (STYLE S2).
    pub warnings: Vec<String>,
    /// The next steps, printed last (STYLE S2, S6), each without its prefix.
    pub hints: Vec<String>,
}

impl Change {
    pub fn new(doc: &Document) -> Self {
        Self {
            doc: doc.clone(),
            summary: "no change".into(),
            patch: vec![],
            fields: vec![],
            renamed: None,
            warnings: vec![],
            hints: vec![],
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

/// The text an appended member or element takes: its siblings' separators,
/// so a compact container stays compact and an expanded one expanded.
fn appended(parent: JsonRef<'_>, name: Option<&str>, value: &str) -> Result<(usize, String)> {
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
    } else if original.as_bytes().get(1) == Some(&b' ') || original.contains(", ") || name.is_none()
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
    Ok((at, format!("{comma}{separator}{member}{value}")))
}
fn indent_before(source: &str, offset: usize) -> &str {
    let prefix = source[..offset].rsplit('\n').next().unwrap_or("");
    &prefix[..prefix.len() - prefix.trim_start_matches([' ', '\t']).len()]
}

/// Name-token edits and appends that follow a container's own separators,
/// which the shared writer (documents::write) does not make: it lays every
/// value it writes out as ob fmt does. They are byte edits on the shared
/// splices, admitted once.
pub(super) struct ByteEdits<'a> {
    doc: &'a Document,
    splices: crate::documents::Splices<'a>,
}

impl<'a> ByteEdits<'a> {
    pub fn new(doc: &'a Document) -> Self {
        Self {
            doc,
            splices: crate::documents::Splices::new(doc),
        }
    }

    pub fn replace(&mut self, v: JsonRef<'_>, raw: String) {
        self.splices.replace(v, raw);
    }
    pub fn append(&mut self, parent: JsonRef<'_>, name: Option<&str>, raw: &str) -> Result<()> {
        if let Some(name) = name
            && let Some((range, text)) = self.first_member(parent, name, raw)
        {
            self.splices.splice(range, text);
            return Ok(());
        }
        let (at, text) = appended(parent, name, raw)?;
        self.splices.insert(at, text);
        Ok(())
    }
    /// An empty object written `{}` inside a container laid out one member per
    /// line takes its first member on a line of its own, one level deeper,
    /// as the rest of the document is laid out.
    fn first_member(
        &self,
        parent: JsonRef<'_>,
        name: &str,
        raw: &str,
    ) -> Option<(Range<usize>, String)> {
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
        let style = crate::documents::Style::of(self.doc);
        let (unit, newline) = (&style.indent, style.newline);
        Some((
            at.byte_offset..at.byte_offset + parent.text().len(),
            format!(
                "{{{newline}{line}{unit}{}: {raw}{newline}{line}}}",
                quoted(name)
            ),
        ))
    }
    /// A new array holding the one element `raw`, for a member of `parent`:
    /// its element on a line of its own, one unit deeper than `parent`'s
    /// members, where the document lays out every array so (write::Style,
    /// e2e3-dogfood F10); otherwise on one line.
    pub fn array(&self, parent: JsonRef<'_>, raw: &str) -> String {
        let style = crate::documents::Style::of(self.doc);
        let first = parent.members().and_then(|mut m| m.next());
        let (Some(first), true) = (first, style.expanded.arrays) else {
            return format!("[{raw}]");
        };
        let source = std::str::from_utf8(self.doc.as_bytes()).expect("admitted UTF-8");
        let line = indent_before(source, first.name.location().byte_offset);
        let (unit, newline) = (&style.indent, style.newline);
        format!("[{newline}{line}{unit}{raw}{newline}{line}]")
    }
    /// Insert a member before an existing name without moving any original bytes.
    pub fn before_member(&mut self, parent: JsonRef<'_>, next: JsonRef<'_>, name: &str, raw: &str) {
        let start = next.location().byte_offset;
        let source = parent.text();
        let prefix = &source[..start - parent.location().byte_offset];
        let gap = &prefix[prefix.trim_end_matches([' ', '\t', '\r', '\n']).len()..];
        let colon = if gap.is_empty() { ":" } else { ": " };
        self.splices
            .insert(start, format!("{}{colon}{raw},{gap}", quoted(name)));
    }

    pub fn apply(self) -> Result<Document> {
        Ok(self.splices.apply()?)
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
    let new = change.doc.as_bytes();
    let written = if changed {
        guard(parts, &change)
    } else {
        Ok(vec![])
    }
    .and_then(|lines| {
        if !dry && parts.argument != "-" && changed {
            crate::storage::replace(parts.argument, &parts.loaded.text, new)?;
        }
        Ok(lines)
    });
    // A refusal still follows the plan's warnings, as the error follows
    // them in every run (STYLE S2).
    let guarded = match written {
        Ok(lines) => lines,
        Err(error) => {
            for line in &change.warnings {
                writeln!(err, "{line}")?;
            }
            return Err(error);
        }
    };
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
    // The summary, then the warnings, each guard hint after the finding it
    // explains, then the next steps (STYLE S2). A dry run that changes
    // something prints its diff instead of a summary, and no next step.
    let summarized = !dry || !changed;
    if summarized {
        crate::output::summary(err, change.summary)?;
    }
    for line in change.warnings.iter().chain(&guarded) {
        writeln!(err, "{line}")?;
    }
    if summarized {
        for hint in &change.hints {
            crate::output::diagnostic(err, "hint", hint)?;
        }
    }
    Ok(())
}

/// The shared guard (R3), told which operation a rename moved: the lines to
/// print once the edit is written.
fn guard(parts: &Parts<'_>, change: &Change) -> Result<Vec<String>> {
    let mut guard = crate::documents::Guard::edit();
    if let Some((old, new)) = &change.renamed {
        guard = guard.renamed(path("/operations", old), path("/operations", new));
    }
    Ok(guard.check(parts.loaded, &change.doc)?)
}
pub(super) fn remap(pointer: &str, old: &str, new: &str) -> Option<String> {
    let prefix = path("/operations", old);
    let suffix = pointer.strip_prefix(&prefix)?;
    (suffix.is_empty() || suffix.starts_with('/'))
        .then(|| format!("{}{suffix}", path("/operations", new)))
}
