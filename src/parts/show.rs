use super::*;
use crate::json::quoted;
use std::fmt::Write as _;

/// The maps a part is named in, with the noun for one of their parts
/// (spine, R4).
pub(super) const MAPS: [(&str, &str); 5] = [
    ("operations", "operation"),
    ("bindings", "binding"),
    ("sources", "source"),
    ("dependencies", "dependency"),
    ("schemas", "schema"),
];

pub(super) fn run(parts: &Parts<'_>, part: &str, json: bool, warnings: &Warnings) -> Result<()> {
    // A key cannot contain `/` (OBI-04): a bare name is an operation's key or
    // alias, and `<map>/<key>` names a part of any map (choice 63).
    let (map, name) = part.split_once('/').unwrap_or(("operations", part));
    let Some(&(map, noun)) = MAPS.iter().find(|(m, _)| *m == map) else {
        return Err(Error::usage(unknown_map(parts, part, map)));
    };
    // A suggestion takes the form the part was typed in.
    let form = &part[..part.len() - name.len()];
    let key = if map == "operations" {
        parts.operation(name, form)?
    } else {
        name.to_owned()
    };
    if map == "schemas" {
        // A key that names no schema of a readable map is refused as a
        // missing key of any map is, with what it may have meant.
        if parts
            .root()
            .get("schemas")
            .is_none_or(|m| m.members().is_some())
        {
            parts.entry(map, &key, noun, form)?;
        }
        return Ok(crate::schema::show(parts.loaded, &key, json, warnings)?);
    }
    let v = parts.entry(map, &key, noun, form)?;
    if json {
        return stored(parts, v, warnings);
    }
    if v.get("$ref").is_some() {
        writeln!(
            crate::output::stdout(),
            "{map}/{}   authored reference (no proof available)",
            text::visible(&key)
        )?;
        return Ok(());
    }
    if parts.unreadable(map, &key, v) {
        writeln!(
            crate::output::stdout(),
            "{}   {}",
            text::visible(&key),
            unreadable_text(parts, v)
        )?;
        return Ok(());
    }
    let entry = Entry {
        parts,
        map,
        key: &key,
        v,
    };
    let mut out = text::visible(&key).into_owned();
    if map == "operations" && name != key {
        write!(out, " (identified by its alias {})", text::visible(name)).expect("String");
    }
    out.push('\n');
    description(&mut out, v, entry.unreadable("description"));
    match map {
        "operations" => return operation(&entry, &mut out),
        "bindings" => binding(&entry, &mut out),
        "sources" => source(&entry, &mut out),
        _ => {
            out.push_str(&table(&[
                vec![
                    "Operation".into(),
                    entry.or("operation", || {
                        text::visible(field(v, "operation").unwrap_or("-")).into_owned()
                    }),
                ],
                vec![
                    "Kinds".into(),
                    entry.or("kinds", || words(strings(v, "kinds"), "any")),
                ],
            ]));
        }
    }
    write!(crate::output::stdout(), "{out}")?;
    if map == "dependencies" {
        writeln!(
            crate::output::stderr(),
            "hint: ob compat '<candidate>' {} --dependency {}",
            hint_document(parts.argument),
            text::shell(&key)
        )?;
    }
    Ok(())
}

/// The refusal of a part named in a map no document has, with the map meant
/// when one is close, such as `schemas/Task` for `schema/Task`.
fn unknown_map(parts: &Parts<'_>, part: &str, map: &str) -> String {
    if part.starts_with('/') && part.parse::<openbindings::Pointer>().is_ok() {
        let operand = hint_document(parts.argument);
        let document = text::visible(&parts.loaded.name);
        let mut cursor = parts.root();
        for token in part[1..].split('/') {
            if cursor.members().is_none() && cursor.elements().is_none() {
                return format!(
                    "{} tries to select a member of a scalar in {document}\nhint: ob show {operand} -F json shows the document's values",
                    quoted(part)
                );
            }
            let Some(next) = cursor.at(&format!("/{token}")) else {
                return format!(
                    "{} does not exist in {document}\nhint: ob show {operand} lists its parts; give the map and an existing key",
                    quoted(part)
                );
            };
            cursor = next;
        }
        if let Some(meant) = parts.meant(part) {
            return format!(
                "{} is a JSON Pointer in {document}\nhint: did you mean {}?",
                quoted(part),
                text::visible(&meant)
            );
        }
        return format!(
            "{} selects a value outside the named parts of {document}\nhint: ob show {operand} -F json shows the document's values",
            quoted(part)
        );
    }
    let mut message = format!(
        "no part named {} in {}; a part is <map>/<key>, the map one of operations, bindings, sources, dependencies and schemas",
        quoted(part),
        text::visible(&parts.loaded.name)
    );
    // A reference spelling (`#/schemas/Task`) means the part it starts
    // with; otherwise the map may be misspelled (`schema/Task`).
    let meant = parts.meant(part).or_else(|| {
        crate::names::closest(map, MAPS.map(|(m, _)| m))
            .map(|close| format!("{close}{}", &part[map.len()..]))
    });
    if let Some(meant) = meant {
        write!(message, "\nhint: did you mean {}?", text::visible(&meant)).expect("String");
    }
    message
}

fn unreadable_text(parts: &Parts<'_>, value: JsonRef<'_>) -> String {
    let at = parts.place(value);
    // The draft's form (J5), as every view prints an unreadable part.
    format!(
        "unreadable: {}:{}:{} (at {})",
        text::visible(&parts.loaded.name),
        at.line,
        at.column,
        at.pointer.as_ref().map(text::at).unwrap_or_default()
    )
}

fn stored(parts: &Parts<'_>, v: JsonRef<'_>, warnings: &Warnings) -> Result<()> {
    let at = v.location();
    let start = at.byte_offset.saturating_sub(at.byte_column - 1);
    let indent: Vec<_> = parts.loaded.text[start..at.byte_offset]
        .iter()
        .take_while(|b| matches!(b, b' ' | b'\t'))
        .copied()
        .collect();
    let mut value = Vec::new();
    for (i, line) in v.text().split_inclusive('\n').enumerate() {
        let bytes = line.as_bytes();
        value.extend_from_slice(if i == 0 {
            bytes
        } else {
            bytes.strip_prefix(&indent[..]).unwrap_or(bytes)
        });
    }
    value.push(b'\n');
    Ok(crate::output::result(value, warnings)?)
}
/// One readable entry; a field whose shape is wrong is shown as unreadable,
/// with its location, and the rest as usual (spine, R3).
struct Entry<'p, 'a> {
    parts: &'p Parts<'a>,
    map: &'static str,
    key: &'p str,
    v: JsonRef<'a>,
}
impl Entry<'_, '_> {
    fn unreadable(&self, name: &str) -> Option<String> {
        let value = self.v.get(name)?;
        self.parts
            .malformed(self.map, self.key, &[name])
            .then(|| unreadable_text(self.parts, value))
    }
    /// The field as `shown` prints it, or where it is unreadable.
    fn or(&self, name: &str, shown: impl FnOnce() -> String) -> String {
        self.unreadable(name).unwrap_or_else(shown)
    }
}

/// A part's description, indented as every view indents one (STYLE S9), and
/// so is the location of one ob cannot read.
fn description(out: &mut String, v: JsonRef<'_>, unreadable: Option<String>) {
    if let Some(unreadable) = unreadable {
        writeln!(out, "  {unreadable}").expect("String");
    }
    let lines = field(v, "description").into_iter();
    for line in lines.flat_map(crate::documents::description) {
        writeln!(out, "{line}").expect("String");
    }
    out.push('\n');
}
/// Prose as written, one line per line it has. Other control characters stay
/// escaped, so a document cannot drive the terminal.
fn prose(text: &str) -> impl Iterator<Item = std::borrow::Cow<'_, str>> {
    text.split('\n')
        .map(|line| text::visible(line.strip_suffix('\r').unwrap_or(line)))
}
fn binding(entry: &Entry<'_, '_>, out: &mut String) {
    let v = entry.v;
    let source = entry.or("source", || {
        let source = text::visible(field(v, "source").unwrap_or("-"));
        entry
            .parts
            .kind(v)
            .map(|k| format!("{source} ({})", text::visible(k)))
            .unwrap_or_else(|| source.into_owned())
    });
    let mut rows = vec![
        vec![
            "Operation".into(),
            entry.or("operation", || {
                text::visible(field(v, "operation").unwrap_or("-")).into_owned()
            }),
        ],
        vec!["Source".into(), source],
    ];
    let fields: Vec<_> = [
        ("Data", "data"),
        ("Idempotent", "idempotent"),
        ("Preference", "preference"),
        ("Deprecated", "deprecated"),
    ]
    .into_iter()
    .filter_map(|(label, key)| Some((label, key, v.get(key)?)))
    .collect();
    // The value column, where a value of several lines stacks (STYLE S9).
    let column = fields
        .iter()
        .map(|(label, ..)| label.len())
        .chain([rows[0][0].len(), rows[1][0].len()])
        .max()
        .unwrap_or(0)
        + 3;
    for (label, key, x) in fields {
        rows.push(vec![
            label.into(),
            entry.or(key, || shown(x, column, column)),
        ]);
    }
    out.push_str(&table(&rows));
}
/// A source's view: its kind, its data and the bindings that name it.
fn source(entry: &Entry<'_, '_>, out: &mut String) {
    let v = entry.v;
    let bindings: Vec<_> = entry
        .parts
        .entries("bindings")
        .filter(|(_, b)| field(*b, "source") == Some(entry.key))
        .map(|(k, _)| k)
        .collect();
    let mut rows = vec![vec![
        "Kind".into(),
        entry.or("kind", || {
            text::visible(field(v, "kind").unwrap_or("-")).into_owned()
        }),
    ]];
    // The value column, where a value of several lines stacks (STYLE S9).
    let column = "Bindings".len() + 3;
    if let Some(data) = v.get("data") {
        rows.push(vec![
            "Data".into(),
            entry.or("data", || shown(data, column, column)),
        ]);
    }
    rows.push(vec!["Bindings".into(), words(bindings, "none")]);
    out.push_str(&table(&rows));
}
/// An example's values as rows of a table starting at column `at`.
fn example_rows(v: JsonRef<'_>, at: usize) -> Vec<Vec<String>> {
    let sides: Vec<_> = ["input", "output"]
        .into_iter()
        .filter_map(|k| Some((k, v.get(k)?)))
        .collect();
    let column = sides
        .iter()
        .map(|(label, _)| label.len())
        .max()
        .unwrap_or(0)
        + 3;
    sides
        .into_iter()
        .map(|(label, value)| vec![label.into(), shown(value, at + column, column)])
        .collect()
}
/// A JSON value in a show view, one way in every view (STYLE S9).
fn shown(value: JsonRef<'_>, column: usize, pad: usize) -> String {
    crate::documents::show_value(value, column, pad)
}
fn example_unreadable(parts: &Parts<'_>, operation: &str, example: &str, e: JsonRef<'_>) -> bool {
    e.kind() != openbindings::JsonKind::Object
        || parts.malformed("operations", operation, &["examples", example])
}
fn example_description(
    parts: &Parts<'_>,
    operation: &str,
    example: &str,
    e: JsonRef<'_>,
) -> Option<String> {
    let value = e.get("description")?;
    parts
        .malformed(
            "operations",
            operation,
            &["examples", example, "description"],
        )
        .then(|| unreadable_text(parts, value))
}
/// The value column of operation show's rows.
const LABEL: usize = 18;
fn op_lines(out: &mut String, label: &str, lines: &[String]) {
    for (i, line) in lines.iter().enumerate() {
        writeln!(out, "{:<LABEL$}{line}", if i == 0 { label } else { "" }).expect("String");
    }
}
fn operation(entry: &Entry<'_, '_>, out: &mut String) -> Result<()> {
    let (parts, key, v) = (entry.parts, entry.key, entry.v);
    // Every list row appears, none when empty (STYLE S9, e2e3-newcomer C5);
    // the deprecated flag appears when the document states it, as binding
    // show's flags do (J16).
    for (label, k) in [("Aliases", "aliases"), ("Tags", "tags")] {
        let items = entry.or(k, || words(strings(v, k), "none"));
        op_lines(out, label, &[items]);
    }
    if let Some(deprecated) = v.get("deprecated") {
        op_lines(
            out,
            "Deprecated",
            &[entry.or("deprecated", || compact(deprecated))],
        );
    }
    for (label, k) in [("Input schema", "input"), ("Output schema", "output")] {
        let schema = entry.or(k, || {
            v.get(k)
                .map(|s| shown(s, LABEL, LABEL))
                .unwrap_or_else(|| "none".into())
        });
        op_lines(out, label, &[schema]);
    }
    let mut examples = Vec::from_iter(entry.unreadable("examples"));
    let readable = examples.is_empty().then(|| v.get("examples"));
    for (k, e) in members(readable.flatten()) {
        if example_unreadable(parts, key, k, e) {
            examples.push(format!(
                "{}   {}",
                text::visible(k),
                unreadable_text(parts, e)
            ));
            continue;
        }
        examples.push(text::visible(k).into_owned());
        if let Some(unreadable) = example_description(parts, key, k, e) {
            examples.push(format!("  {unreadable}"));
        }
        for line in field(e, "description").into_iter().flat_map(prose) {
            examples.push(format!("  {line}"));
        }
        examples.extend(
            table(&example_rows(e, LABEL + 2))
                .lines()
                .map(|s| format!("  {s}")),
        );
    }
    if examples.is_empty() {
        examples.push("none".into());
    }
    op_lines(out, "Examples", &examples);
    let mut output = crate::output::stdout();
    write!(output, "{out}")?;
    let keys = parts.related("bindings", key);
    if keys.is_empty() {
        writeln!(output, "{:<18}none", "Bindings")?;
    } else {
        write_table(
            &mut output,
            |measuring| {
                keys.iter()
                    .filter_map(move |k| binding_row(parts, k, measuring))
            },
            Some("Bindings"),
        )?;
    }
    let dependencies = parts.related("dependencies", key);
    if dependencies.is_empty() {
        writeln!(output, "{:<18}none", "Dependencies")?;
    }
    for (i, k) in dependencies.iter().enumerate() {
        let Some(d) = parts.root().get("dependencies").and_then(|v| v.get(k)) else {
            continue;
        };
        let kinds = if parts.bad("dependencies", k, d) {
            unreadable_text(parts, d)
        } else {
            words(strings(d, "kinds"), "any")
        };
        writeln!(
            output,
            "{:<18}{}   {kinds}",
            if i == 0 { "Dependencies" } else { "" },
            text::visible(k)
        )?;
    }
    Ok(())
}

fn binding_row(parts: &Parts<'_>, k: &str, measuring: bool) -> Option<Vec<String>> {
    let b = parts.root().get("bindings")?.get(k)?;
    if parts.bad("bindings", k, b) {
        // The location spans the rest of the row, which sets no width.
        let at = if measuring {
            String::new()
        } else {
            unreadable_text(parts, b)
        };
        return Some(vec![text::visible(k).into_owned(), at]);
    }
    let mut cells = vec![
        text::visible(k).into_owned(),
        text::visible(field(b, "source").unwrap_or("-")).into_owned(),
        text::visible(parts.kind(b).unwrap_or("-")).into_owned(),
    ];
    let signals: Vec<_> = ["idempotent", "preference", "deprecated"]
        .iter()
        .filter_map(|s| b.get(s).map(|v| format!("{s} {}", compact(v))))
        .collect();
    if !signals.is_empty() {
        cells.push(signals.join(", "));
    }
    Some(cells)
}
