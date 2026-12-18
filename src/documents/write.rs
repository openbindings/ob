//! Values an edit command writes on its caller's behalf, in the document's
//! layout. A new member follows its siblings' separators, and a new root map
//! takes its place in ob's field order. Each written value takes the layout
//! ob fmt gives it in its role, in the document's own whitespace (Style),
//! and a part already so laid out that a write reaches into is laid out
//! again, so a formatted document stays formatted. In a document on one
//! line, all of it goes on that line, as jq -c writes it. An object or array
//! a removal empties closes up. Every other byte stays as it was. Each kind
//! of change is one snapshot, so a large pull costs a few admissions.
use super::{Error, Result, layout, layout::Expanded};
use crate::{json::quoted, text};
use openbindings::{Document, Edit, JsonKind, JsonLimits, JsonRef, JsonValue};
use std::ops::Range;

/// A JSON Pointer and the value to write there, or `None` to remove it.
/// The changes of one call address distinct, unrelated locations.
pub(crate) type Change = (String, Option<JsonValue>);

pub(crate) fn write(doc: &Document, changes: &[Change]) -> Result<Document> {
    // A value that repeats a member name is written as given; the guard then
    // refuses the OBI-01 violation, naming where it is (R3).
    let respelled: Vec<Option<JsonValue>> = changes
        .iter()
        .map(|(_, value)| value.as_ref().and_then(short_escapes))
        .collect();
    let owned: Vec<Change>;
    let changes = if respelled.iter().any(Option::is_some) {
        owned = changes
            .iter()
            .zip(respelled)
            .map(|((path, value), new)| (path.clone(), new.or_else(|| value.clone())))
            .collect();
        &owned[..]
    } else {
        changes
    };
    let style = Style::of(doc);
    let reflow = parts_in_layout(doc, changes, &style)?;
    let doc = remove(doc, changes)?;
    let doc = replace(&doc, changes, &style)?;
    let doc = insert(&doc, changes, &style)?;
    relayout(&doc, &reflow, &style)
}

/// `value` with each control character a string escapes as `\u0008`,
/// `\u0009`, `\u000a`, `\u000c` or `\u000d` written `\b`, `\t`, `\n`, `\f`
/// or `\r`, as RFC 8785 and ob's own strings write them, so a description a
/// kind composed reads "List tasks\n\nReturns ..." in the document
/// (e2e2-provider); `None` when it holds none. The value means the same, and
/// every other token keeps its spelling.
fn short_escapes(value: &JsonValue) -> Option<JsonValue> {
    short_escapes_text(&value.text()).and_then(|text| crate::document_limits::value(text).ok())
}

fn short_escapes_text(text: &str) -> Option<String> {
    if !text.contains("\\u00") {
        return None;
    }
    let mut out = String::with_capacity(text.len());
    let mut changed = false;
    let mut quoted = false;
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        if quoted && c == '\\' {
            let short = rest.get(1..6).and_then(|code| {
                Some(match code.to_ascii_lowercase().as_str() {
                    "u0008" => "\\b",
                    "u0009" => "\\t",
                    "u000a" => "\\n",
                    "u000c" => "\\f",
                    "u000d" => "\\r",
                    _ => return None,
                })
            });
            if let Some(short) = short {
                out.push_str(short);
                rest = &rest[6..];
                changed = true;
            } else {
                // Any other escape, kept as written: the backslash and the
                // character it escapes, so an escaped quote ends nothing.
                let next = rest[1..].chars().next().map_or(0, char::len_utf8);
                out.push_str(&rest[..1 + next]);
                rest = &rest[1 + next..];
            }
            continue;
        }
        if c == '"' {
            quoted = !quoted;
        }
        out.push(c);
        rest = &rest[c.len_utf8()..];
    }
    changed.then_some(out)
}

/// Whitespace to lay a document out in: an indent unit, a line ending, and
/// the containers laid out one member or element to a line where ob's
/// packing would put them on one line. ob fmt lays a whole document out in
/// its own (`of`), and every edit what it writes, so the two never differ,
/// except in a document on one line, which only ob fmt lays out anew.
pub(crate) struct Style {
    pub(crate) indent: String,
    pub(crate) newline: &'static str,
    pub(crate) expanded: Expanded,
    /// The document has no line break between its first byte and its last,
    /// as jq -c writes one: an edit writes into it on that line, with no
    /// whitespace of its own, so a file of one-line documents stays one
    /// (choice 76).
    pub(crate) one_line: bool,
}

impl Style {
    /// A document's own whitespace, each part as most of the document has
    /// it, so one deviation is corrected rather than adopted: the
    /// indentation of its first root member (two spaces when it has none);
    /// CRLF when more than half of its line breaks are CRLF, otherwise LF;
    /// and its expansion (layout::expanded). A document with no indented
    /// line, as jq -c writes one, has ob's own (`default`).
    pub(crate) fn of(doc: &Document) -> Self {
        let bytes = doc.as_bytes();
        let source = std::str::from_utf8(&bytes).expect("admitted UTF-8");
        let root = doc.value().view();
        let indent = root
            .members()
            .and_then(|mut m| m.next())
            .and_then(|first| {
                // The root's text up to its first member's name.
                let start = root.location().byte_offset;
                let at = first.name.location().byte_offset;
                let (_, line) = source[start..at].rsplit_once('\n')?;
                Some(&line[..line.len() - line.trim_start_matches([' ', '\t']).len()])
            })
            .filter(|indent| !indent.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| "  ".to_owned());
        // JSON holds a line break only as whitespace, never in a token.
        let newline = if source.contains('\r') {
            let mut breaks = 0;
            let mut crlf = 0;
            for (at, _) in source.match_indices('\n') {
                breaks += 1;
                crlf += usize::from(at > 0 && bytes[at - 1] == b'\r');
            }
            if 2 * crlf > breaks { "\r\n" } else { "\n" }
        } else {
            "\n"
        };
        let one_line = !root.text().contains('\n') && !root.text().contains('\r');
        Self {
            indent,
            newline,
            expanded: if one_line {
                Expanded::default()
            } else {
                layout::expanded(root, &bytes)
            },
            one_line,
        }
    }
}

/// ob's own whitespace: two spaces, LF, and ob's packing, as ob init
/// writes a new document and a report lays out a value.
impl Default for Style {
    fn default() -> Self {
        Self {
            indent: "  ".to_owned(),
            newline: "\n",
            expanded: Expanded::default(),
            one_line: false,
        }
    }
}

fn segments(path: &str) -> Vec<String> {
    path.split('/')
        .skip(1)
        .map(|t| t.replace("~1", "/").replace("~0", "~"))
        .collect()
}
fn pointer(segments: &[String]) -> String {
    segments
        .iter()
        .map(|s| format!("/{}", s.replace('~', "~0").replace('/', "~1")))
        .collect()
}
fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(parent, _)| parent)
}

/// `value` laid out where `at` stands: its column, and whether a comma follows.
fn laid(
    doc: &Document,
    at: JsonRef<'_>,
    value: JsonRef<'_>,
    segments: &[String],
    style: &Style,
) -> Result<String> {
    let (column, comma) = placement(doc, at);
    let path: Vec<&str> = segments.iter().map(String::as_str).collect();
    lay(value, &path, column, comma, style)
}

fn placement(doc: &Document, at: JsonRef<'_>) -> (usize, bool) {
    let bytes = doc.as_bytes();
    let column = text::column(&bytes, &at.location()) - 1;
    let end = at.location().byte_offset + at.encoded_len();
    let comma = bytes[end..].iter().find(|c| !c.is_ascii_whitespace()) == Some(&b',');
    (column, comma)
}

/// Lay out a source's data where its entry would be written. The kind may
/// return smaller data, so only the final write admits the whole document.
pub(crate) fn source_data_layout(
    doc: &Document,
    key: &str,
    kind: &str,
    data: &JsonValue,
) -> Result<JsonValue> {
    let sources = doc.value().get("sources");
    let old = sources.and_then(|map| map.get(key));
    // A replacement of this exact entry is a no-op for the writer. The
    // unchanged data should reach the check in the spelling already stored.
    if let Some(old) = old
        && old.get("kind").and_then(JsonRef::as_str).as_deref() == Some(kind)
        && old.members().is_some_and(|members| members.len() == 2)
        && let Some(written) = old.get("data").map(JsonRef::to_owned)
        && written.semantic_eq(data) == Some(true)
    {
        return Ok(written);
    }

    let style = Style::of(doc);
    let (column, comma) = match sources {
        Some(map) if map.kind() != JsonKind::Object => {
            return Err(Error::refused(format!(
                "cannot add source {}: /sources is not an object",
                quoted(key)
            ))
            .hint("make /sources an object keyed by source name"));
        }
        Some(map) if map.is_empty() == Some(false) => match old {
            Some(old) => placement(doc, old),
            None => {
                let ((_, column), sep, colon) = siblings(doc, map, &style);
                let lead = format!(",{sep}{}{colon}", quoted(key));
                (advance(column, &lead), false)
            }
        },
        // The sources map starts each entry on its own line when the
        // document uses multiple lines. The column is immaterial otherwise.
        _ => (
            2 * style.indent.len() + quoted(key).chars().count() + 2,
            false,
        ),
    };
    let data_text = data.text();
    let shortened = short_escapes_text(&data_text);
    let source = parse_for_source_check(format!(
        "{{\"kind\":{},\"data\":{}}}",
        quoted(kind),
        shortened.as_deref().unwrap_or(&data_text)
    ))?;
    let laid = layout::fragment(
        source.view(),
        &["sources", key],
        column,
        comma,
        &style,
        // A kind may shrink this entry before the write. Allow up to one
        // document of extra whitespace while preparing the checked spelling.
        source
            .bytes()
            .len()
            .saturating_add(crate::document_limits::BYTES),
    )?;
    parse_for_source_check(laid)?
        .get("data")
        .map(|data| data.to_owned())
        .ok_or_else(|| Error::refused("cannot locate the written source data"))
}

/// Parse the JSON ob assembled for a source check. The checked entry is
/// admitted under the document's limits when it is placed for writing.
fn parse_for_source_check(text: String) -> Result<JsonValue> {
    let mut limits = JsonLimits::default();
    limits.max_bytes = usize::MAX;
    limits.max_nodes = usize::MAX;
    limits.max_depth = usize::MAX;
    JsonValue::parse_owned_with_limits(text.into_bytes(), limits)
        .map_err(|e| Error::usage(e.to_string()))
}

/// `value` in ob's layout for its role. A layout past the byte limit is a
/// change ob declines (exit 3), as any result it cannot admit is.
fn lay(
    value: JsonRef<'_>,
    path: &[&str],
    column: usize,
    comma: bool,
    style: &Style,
) -> Result<String> {
    layout::fragment_in(value, path, column, comma, style)
}

/// The column after `text` written from `column`.
fn advance(column: usize, text: &str) -> usize {
    match text.rsplit_once('\n') {
        Some((_, tail)) => tail.chars().count(),
        None => column + text.chars().count(),
    }
}

/// The parts (map entries such as an operation or a binding) that a write
/// reaches into and that are in ob's layout before it.
fn parts_in_layout(doc: &Document, changes: &[Change], style: &Style) -> Result<Vec<Vec<String>>> {
    let mut parts: Vec<Vec<String>> = Vec::new();
    for (path, _) in changes {
        let segments = segments(path);
        if segments.len() <= 2
            || !matches!(
                segments[0].as_str(),
                "operations" | "sources" | "bindings" | "dependencies" | "schemas"
            )
        {
            continue;
        }
        let part = segments[..2].to_vec();
        if parts.contains(&part) {
            continue;
        }
        if let Some(v) = doc.value().at(&pointer(&part))
            && laid(doc, v, v, &part, style)? == v.text()
        {
            parts.push(part);
        }
    }
    Ok(parts)
}

fn remove(doc: &Document, changes: &[Change]) -> Result<Document> {
    let paths: Vec<&str> = changes
        .iter()
        .filter(|(path, value)| value.is_none() && doc.value().at(path).is_some())
        .map(|(path, _)| path.as_str())
        .collect();
    if paths.is_empty() {
        return Ok(doc.clone());
    }
    let edits: Vec<_> = paths.iter().map(|p| Edit::remove_at(*p)).collect();
    let removed = doc.edit(&edits).map_err(|e| {
        Error::refused(format!(
            "cannot remove {}: {e}",
            text::visible(&paths.join(", "))
        ))
        .hint("check the current entries and retry the edit")
    })?;
    let mut splices = Splices::new(&removed);
    let mut closed = Vec::new();
    for path in paths {
        let at = parent(path);
        if closed.contains(&at) {
            continue;
        }
        closed.push(at);
        if let Some(v) = removed.value().at(at)
            && v.is_empty() == Some(true)
        {
            let empty = if v.kind() == JsonKind::Object {
                "{}"
            } else {
                "[]"
            };
            if v.text() != empty {
                splices.replace(v, empty.to_owned());
            }
        }
    }
    splices.apply()
}

fn replace(doc: &Document, changes: &[Change], style: &Style) -> Result<Document> {
    let mut splices = Splices::new(doc);
    for (path, value) in changes {
        let (Some(value), Some(old)) = (value, doc.value().at(path)) else {
            continue;
        };
        splices.replace(old, laid(doc, old, value.view(), &segments(path), style)?);
    }
    splices.apply()
}

fn insert(doc: &Document, changes: &[Change], style: &Style) -> Result<Document> {
    let mut doc = doc.clone();
    // New root maps one at a time, each before the first root member that
    // ob's field order puts after it.
    for (path, value) in changes {
        let segments = segments(path);
        if let (Some(value), [key]) = (value, segments.as_slice())
            && doc.value().at(path).is_none()
        {
            doc = root_member(&doc, key, value, style)?;
        }
    }
    // The other new members of one object, in their order, in one splice.
    let mut groups: Vec<(&str, Vec<(String, &JsonValue)>)> = Vec::new();
    for (path, value) in changes {
        let Some(value) = value else { continue };
        let segments = segments(path);
        if segments.len() < 2 || doc.value().at(path).is_some() {
            continue;
        }
        let key = segments.last().expect("a member segment").clone();
        let at = parent(path);
        match groups.iter_mut().find(|(p, _)| *p == at) {
            Some((_, members)) => members.push((key, value)),
            None => groups.push((at, vec![(key, value)])),
        }
    }
    let mut splices = Splices::new(&doc);
    for (at, members) in groups {
        let object = doc
            .value()
            .at(at)
            .filter(|v| v.kind() == JsonKind::Object)
            .ok_or_else(|| {
                Error::refused(format!(
                    "cannot add to {}: the edit needs an object there",
                    text::visible(at)
                ))
                .hint("create or correct the parent object")
            })?;
        let path = segments(at);
        if object.is_empty() == Some(true) {
            let mut raw = String::from("{");
            for (i, (key, value)) in members.iter().enumerate() {
                if i != 0 {
                    raw.push(',');
                }
                raw.push_str(&quoted(key));
                raw.push(':');
                raw.push_str(&value.text());
            }
            raw.push('}');
            let container = crate::document_limits::value(raw).map_err(|e| {
                Error::refused(format!(
                    "cannot compose the edit at {}: {e}",
                    text::visible(at)
                ))
                .hint("reduce the entries added in one edit")
            })?;
            splices.replace(object, laid(&doc, object, container.view(), &path, style)?);
            continue;
        }
        let (end, sep, colon) = siblings(&doc, object, style);
        let mut column = end.1;
        let mut raw = String::new();
        for (i, (key, value)) in members.iter().enumerate() {
            let lead = format!(",{sep}{}{colon}", quoted(key));
            column = advance(column, &lead);
            raw.push_str(&lead);
            let mut member = path.clone();
            member.push(key.clone());
            let segments: Vec<&str> = member.iter().map(String::as_str).collect();
            let value = lay(
                value.view(),
                &segments,
                column,
                i + 1 != members.len(),
                style,
            )?;
            column = advance(column, &value);
            raw.push_str(&value);
        }
        splices.insert(end.0, raw);
    }
    splices.apply()
}

/// Where a new last member goes, as (byte offset, column); the separator
/// before the first member; and the text between its name and value. A
/// document on one line takes neither's whitespace.
fn siblings(
    doc: &Document,
    object: JsonRef<'_>,
    style: &Style,
) -> ((usize, usize), String, String) {
    let bytes = doc.as_bytes();
    let source = std::str::from_utf8(&bytes).expect("admitted UTF-8");
    let mut members = object.members().expect("an object");
    let first = members.next().expect("a nonempty object");
    let last = members.last().unwrap_or(first).value;
    let open = object.location().byte_offset + 1;
    let name = first.name.location().byte_offset;
    let (sep, colon) = if style.one_line {
        ("", ":")
    } else {
        (
            &source[open..name],
            &source[name + first.name.encoded_len()..first.value.location().byte_offset],
        )
    };
    let end = last.location().byte_offset + last.encoded_len();
    let column = advance(text::column(&bytes, &last.location()) - 1, &last.text());
    ((end, column), sep.to_owned(), colon.to_owned())
}

fn root_member(doc: &Document, key: &str, value: &JsonValue, style: &Style) -> Result<Document> {
    let root = doc.value().view();
    let mut splices = Splices::new(doc);
    let lay = |column, comma| lay(value.view(), &[key], column, comma, style);
    if root.is_empty() == Some(true) {
        let whole = crate::document_limits::value(format!("{{{}:{}}}", quoted(key), value.text()))
            .map_err(|e| {
                Error::refused(format!("cannot add {}: {e}", quoted(key)))
                    .hint("reduce the entry size and retry")
            })?;
        splices.replace(root, laid(doc, root, whole.view(), &[], style)?);
        return splices.apply();
    }
    let (end, sep, colon) = siblings(doc, root, style);
    if let Some(next) = layout::next_root_field(root, key) {
        let bytes = doc.as_bytes();
        let source = std::str::from_utf8(&bytes).expect("admitted UTF-8");
        let start = next.location().byte_offset;
        let prefix = &source[..start];
        let gap = if style.one_line {
            ""
        } else {
            &prefix[prefix.trim_end_matches([' ', '\t', '\r', '\n']).len()..]
        };
        let lead = format!("{}{colon}", quoted(key));
        let column = advance(text::column(&bytes, &next.location()) - 1, &lead);
        splices.insert(start, format!("{lead}{},{gap}", lay(column, true)?));
    } else {
        let lead = format!(",{sep}{}{colon}", quoted(key));
        let column = advance(end.1, &lead);
        splices.insert(end.0, format!("{lead}{}", lay(column, false)?));
    }
    splices.apply()
}

fn relayout(doc: &Document, parts: &[Vec<String>], style: &Style) -> Result<Document> {
    let mut splices = Splices::new(doc);
    for part in parts {
        if let Some(v) = doc.value().at(&pointer(part)) {
            let raw = laid(doc, v, v, part, style)?;
            if raw != v.text() {
                splices.replace(v, raw);
            }
        }
    }
    splices.apply()
}

/// Byte edits against one snapshot, admitted once: every edit command's
/// writer ends here, so a result past the SDK's limits is refused the same
/// way whichever command composed it.
pub(crate) struct Splices<'a> {
    doc: &'a Document,
    edits: Vec<(Range<usize>, String)>,
}
impl<'a> Splices<'a> {
    pub(crate) fn new(doc: &'a Document) -> Self {
        Self {
            doc,
            edits: Vec::new(),
        }
    }
    pub(crate) fn replace(&mut self, v: JsonRef<'_>, text: String) {
        let at = v.location().byte_offset;
        self.splice(at..at + v.encoded_len(), text);
    }
    pub(crate) fn insert(&mut self, at: usize, text: String) {
        self.splice(at..at, text);
    }
    pub(crate) fn splice(&mut self, range: Range<usize>, text: String) {
        self.edits.push((range, text));
    }
    pub(crate) fn apply(mut self) -> Result<Document> {
        if self.edits.is_empty() {
            return Ok(self.doc.clone());
        }
        self.edits
            .sort_by_key(|(range, _)| (range.start, range.end));
        let old = self.doc.as_bytes();
        let limit = self.doc.limits().max_bytes;
        let mut bytes = Vec::new();
        let mut previous = 0;
        for (range, text) in &self.edits {
            if range.start < previous {
                return Err(Error::refused(format!(
                    "the document edits overlap at bytes {} to {previous}",
                    range.start
                ))
                .hint("apply the entries separately"));
            }
            bytes.extend_from_slice(&old[previous..range.start]);
            bytes.extend_from_slice(text.as_bytes());
            previous = range.end;
            if bytes.len() > limit {
                return Err(super::past_limit());
            }
        }
        bytes.extend_from_slice(&old[previous..]);
        if bytes.len() > limit {
            return Err(super::past_limit());
        }
        // A result past another admission limit says which, in the words
        // a document past it gets (STYLE S4).
        Document::parse_owned_with_limits(bytes, self.doc.limits()).map_err(|e| {
            Error::refused(
                super::beyond_limit(e.code())
                    .unwrap_or_else(|| format!("cannot admit the changed document: {e}")),
            )
            .hint("check the changed entries and apply fewer changes at once")
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_check_layout_matches_the_writer() {
        let key = "sample";
        let kind = "layout@1";
        let data =
            JsonValue::parse(r#"{"array":[1,2,3],"note":"a\u000ab","other":{"member":true}}"#)
                .unwrap();
        let entry = format!("/sources/{key}");
        let candidate =
            JsonValue::parse(format!(r#"{{"kind":"{kind}","data":{}}}"#, data.text())).unwrap();
        for input in [
            "{\n  \"openbindings\": \"0.2.0\"\n}\n",
            "{\r\n\t\"openbindings\": \"0.2.0\",\r\n\t\"sources\": {}\r\n}\r\n",
            "{\n  \"sources\": {\n    \"other\": { \"kind\": \"old\" }\n  }\n}\n",
            "{\n  \"sources\": {\n    \"sample\": { \"kind\": \"old\" },\n    \"other\": { \"kind\": \"old\" }\n  }\n}\n",
            r#"{"sources":{"other":{"kind":"old"}}}"#,
        ] {
            let doc = Document::parse(input).unwrap();
            let laid = source_data_layout(&doc, key, kind, &data).unwrap();
            let writable = if doc.value().get("sources").is_none() {
                write(
                    &doc,
                    &[("/sources".into(), Some(JsonValue::parse("{}").unwrap()))],
                )
                .unwrap()
            } else {
                doc
            };
            let written = write(&writable, &[(entry.clone(), Some(candidate.clone()))]).unwrap();
            assert_eq!(
                laid.text(),
                written.value().at(&format!("{entry}/data")).unwrap().text(),
                "{input}"
            );
        }
    }

    #[test]
    fn source_check_reuses_the_bytes_of_an_identical_entry() {
        let old =
            Document::parse(r#"{"sources":{"s":{"kind":"layout@1","data":[1,  2]}}}"#).unwrap();
        let data = JsonValue::parse("[1,2]").unwrap();
        assert_eq!(
            source_data_layout(&old, "s", "layout@1", &data)
                .unwrap()
                .text(),
            "[1,  2]"
        );
    }

    /// Every kind of change to a document on one line keeps to it (choice
    /// 76): a value replaced, members added to a map, to an empty map and to
    /// the root, before the field ob's order puts after them, and a removal,
    /// which empties a map or leaves its siblings as they were.
    #[test]
    fn a_change_to_a_document_on_one_line_keeps_to_it() {
        let doc = Document::parse(
            r#"{"openbindings":"0.2.0","operations":{"a":{"tags":[ 1 ],"deprecated":true},"b":{}},"sources":{"s":{"kind":"k"}},"bindings":{},"x-z":[ ]}"#,
        )
        .unwrap();
        let value = |text: &str| Some(JsonValue::parse(text).unwrap());
        let change = |path: &str, value: Option<JsonValue>| (path.to_owned(), value);
        let changed = write(
            &doc,
            &[
                change("/description", value("\"one  line\"")),
                change("/operations/a/input", value("{\n  \"type\": \"string\"\n}")),
                change("/operations/b", value("{ \"output\": { \"a\": [ 1 ] } }")),
                change("/operations/c", value("{}")),
                change("/sources/s", None),
                change(
                    "/bindings/y",
                    value("{ \"source\": \"s\", \"operation\": \"a\" }"),
                ),
                change("/schemas", value("{ \"T\" : { } }")),
            ],
        )
        .unwrap();
        assert_eq!(
            std::str::from_utf8(&changed.as_bytes()).unwrap(),
            r#"{"openbindings":"0.2.0","description":"one  line","operations":{"a":{"tags":[ 1 ],"deprecated":true,"input":{"type":"string"}},"b":{"output":{"a":[1]}},"c":{}},"sources":{},"bindings":{"y":{"operation":"a","source":"s"}},"schemas":{"T":{}},"x-z":[ ]}"#
        );
    }

    #[test]
    fn control_escapes_take_their_short_forms_and_nothing_else_changes() {
        let respell = |text: &str| {
            short_escapes(&JsonValue::parse(text).unwrap()).map(|v| v.text().into_owned())
        };
        assert_eq!(
            respell(r#"{"d\u000a":"a\u000A\u000ab\u0009\u0008\u000c\u000D","n":1.50}"#).as_deref(),
            Some(r#"{"d\n":"a\n\nb\t\b\f\r","n":1.50}"#)
        );
        // An escaped backslash before "u000a" is text, not an escape; other
        // escapes keep their spelling.
        assert_eq!(respell(r#"["\\u000a","\u0001\u0061\/\""]"#), None);
        assert_eq!(respell(r#""\"\u000a""#).as_deref(), Some(r#""\"\n""#));
        assert_eq!(respell("true"), None);
    }
}

#[cfg(test)]
#[test]
fn edited_bytes_must_still_be_an_admitted_document() {
    let doc = Document::parse(r#"{"openbindings":"0.2.0"}"#).unwrap();
    let mut writes = Splices::new(&doc);
    writes.splice(0..1, String::from("["));
    let Err(Error::Command(_, message)) = writes.apply() else {
        panic!("accepted invalid JSON")
    };
    assert!(message.contains("cannot admit the changed document:"));
    assert!(message.contains("hint: check the changed entries"));
}

#[cfg(test)]
#[test]
fn conflicting_removals_name_the_paths_and_current_entry_check() {
    let doc = Document::parse(r#"{"ops":{"one":{}}}"#).unwrap();
    let result = remove(&doc, &[("/ops".into(), None), ("/ops/one".into(), None)]);
    let Err(Error::Command(_, message)) = result else {
        panic!("expected an invalid edit")
    };
    assert!(
        message.contains("/ops, /ops/one") && message.contains("hint: check the current entries")
    );
}

#[cfg(test)]
#[test]
fn inserting_a_value_at_the_depth_bound_names_the_container_and_smaller_edit() {
    let doc = Document::parse(r#"{"schemas":{}}"#).unwrap();
    let depth = JsonLimits::default().max_depth;
    let value = JsonValue::parse(format!("{}0{}", "[".repeat(depth), "]".repeat(depth))).unwrap();
    let Err(Error::Command(_, message)) = insert(
        &doc,
        &[("/schemas/deep".into(), Some(value))],
        &Style::of(&doc),
    ) else {
        panic!("expected wrapper depth refusal")
    };
    assert!(
        message.contains("cannot compose the edit at /schemas")
            && message.contains("hint: reduce the entries added in one edit")
    );
}
