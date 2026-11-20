use super::*;
use crate::{json::quoted, kinds};
use clap::parser::ValueSource;
use edit::{ByteEdits, Change};
use openbindings::{
    ExternalSchema, ExternalSchemas, JsonLimits, JsonValue, ValueOutcome, ValueProblemDetails,
};
use openbindings_json_schema_evaluator::DefaultEvaluator;
use openbindings_kind_description::{CancellationToken, DescribeKindRequest, KindDescriptorExt};
use std::io::{BufRead, IsTerminal, Read};

pub(super) fn add(parts: &Parts<'_>, m: &ArgMatches, warnings: &mut impl Write) -> Result<Change> {
    let key = arg(m, "key");
    let operation = parts.operation(arg(m, "operation"))?;
    let source = arg(m, "source");
    let entry = parts.entry("sources", source, "source")?;
    let kind =
        field(entry, "kind").ok_or_else(|| Error::refused("cannot read the source's kind"))?;
    let data = binding_data(
        kind,
        m.get_one::<String>("data").map(String::as_str),
        warnings,
    )?;
    let map = parts.root().get("bindings");
    if map.is_some_and(|v| v.members().is_none()) {
        return Err(Error::refused("bindings is not an object"));
    }
    let style = BindingLayout::at(parts, map);
    let fields = binding_fields(m, &operation, source, data.as_ref().map(JsonValue::view));
    let raw = style.object(&fields, 2);
    let binding = JsonValue::parse(&raw)
        .map_err(|e| Error::usage(format!("cannot admit the binding: {e}")))?;
    let mut change = Change::new(parts.doc);
    if let Some(existing) = map.and_then(|v| v.get(key)) {
        if existing.to_owned().semantic_eq(&binding) == Some(true) {
            change.fields.push(("added", Json::Array(vec![])));
            return Ok(change);
        }
        return Err(Error::refused(format!(
            "{} already names a different binding; nothing was written",
            quoted(key)
        )));
    }
    let (parent, name, raw, at) = if let Some(map) = map {
        (map, key, raw, path("/bindings", key))
    } else {
        (
            parts.root(),
            "bindings",
            style.object(&[(key, Field::Token(raw))], 1),
            "/bindings".into(),
        )
    };
    let mut edits = ByteEdits::new(parts.doc);
    edits.append(parent, Some(name), &raw)?;
    change.doc = edits.apply()?;
    change.record("add", &at, Some(edit::exact(&raw)?));
    change.fields.push(("added", array([key])));
    change.summary = format!("added binding {}", text::visible(key));
    Ok(change)
}

/// A member of the new binding: a token ob writes, or the data as supplied.
enum Field<'a> {
    Token(String),
    Value(JsonRef<'a>),
}

fn binding_fields<'a>(
    m: &ArgMatches,
    op: &str,
    source: &str,
    data: Option<JsonRef<'a>>,
) -> Vec<(&'static str, Field<'a>)> {
    let mut fields = vec![
        ("operation", Field::Token(quoted(op))),
        ("source", Field::Token(quoted(source))),
    ];
    if let Some(data) = data {
        fields.push(("data", Field::Value(data)));
    }
    for flag in ["idempotent", "preference", "deprecated"] {
        if m.value_source(flag) != Some(ValueSource::CommandLine) {
            continue;
        }
        let value = if flag == "preference" {
            m.get_one::<i64>(flag).map(ToString::to_string)
        } else {
            m.get_one::<bool>(flag).map(ToString::to_string)
        };
        if let Some(v) = value {
            fields.push((flag, Field::Token(v)));
        }
    }
    if let Some(s) = m.get_one::<String>("description") {
        fields.push(("description", Field::Token(quoted(s))));
    }
    fields
}

struct BindingLayout {
    newline: &'static str,
    indent: String,
    expanded: bool,
}
impl BindingLayout {
    fn at(parts: &Parts<'_>, map: Option<JsonRef<'_>>) -> Self {
        let doc = parts.root();
        let source = doc.text();
        let first = doc.members().and_then(|mut m| m.next());
        let indent = first
            .map(|m| {
                let offset = m.name.location().byte_offset - doc.location().byte_offset;
                source[..offset]
                    .rsplit('\n')
                    .next()
                    .unwrap_or("")
                    .chars()
                    .take_while(|c| matches!(c, ' ' | '\t'))
                    .collect::<String>()
            })
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "  ".into());
        let expanded = map
            .and_then(|m| m.members())
            .and_then(|m| m.last())
            .map(|binding| binding.value.text().contains('\n'))
            .unwrap_or_else(|| source.contains('\n'));
        Self {
            newline: if source.contains("\r\n") {
                "\r\n"
            } else {
                "\n"
            },
            indent,
            expanded,
        }
    }
    fn object(&self, fields: &[(&str, Field<'_>)], depth: usize) -> String {
        let column = self.indent.chars().count() * (depth + 1);
        let fields = fields
            .iter()
            .enumerate()
            .map(|(i, (k, v))| {
                let name = quoted(k);
                let value = match v {
                    Field::Token(token) => token.clone(),
                    Field::Value(value) => {
                        let at = column + name.chars().count() + 2;
                        let trail = usize::from(i + 1 < fields.len());
                        self.value(*value, depth + 1, at, trail)
                    }
                };
                format!("{name}: {value}")
            })
            .collect::<Vec<_>>();
        if !self.expanded {
            return format!("{{{}}}", fields.join(", "));
        }
        let parent = self.indent.repeat(depth);
        let prefix = format!("{}{parent}{}", self.newline, self.indent);
        format!(
            "{{{prefix}{}{}{parent}}}",
            fields.join(&format!(",{prefix}")),
            self.newline
        )
    }

    /// A supplied value in ob's layout (draft choice 27): on one line when that
    /// line is at most 80 columns, otherwise one member per line. Every token
    /// is kept as written.
    fn value(&self, v: JsonRef<'_>, depth: usize, column: usize, trail: usize) -> String {
        let line = inline(v);
        if !self.expanded || column + line.chars().count() + trail <= 80 {
            return line;
        }
        let inner = self.indent.repeat(depth + 1);
        let (open, close, items): (char, char, Vec<_>) = if let Some(members) = v.members() {
            let items = members.map(|m| (Some(m.name.text()), m.value)).collect();
            ('{', '}', items)
        } else if let Some(elements) = v.elements() {
            ('[', ']', elements.map(|e| (None, e)).collect())
        } else {
            return line;
        };
        let count = items.len();
        let mut out = String::from(open);
        for (i, (name, item)) in items.into_iter().enumerate() {
            let head = name.map(|n| format!("{n}: ")).unwrap_or_default();
            let at = inner.chars().count() + head.chars().count();
            let trail = usize::from(i + 1 < count);
            out.push_str(&format!("{}{inner}{head}", self.newline));
            out.push_str(&self.value(item, depth + 1, at, trail));
            if trail == 1 {
                out.push(',');
            }
        }
        out.push_str(self.newline);
        out.push_str(&self.indent.repeat(depth));
        out.push(close);
        out
    }
}

fn binding_data(
    kind: &str,
    arg: Option<&str>,
    warnings: &mut impl Write,
) -> Result<Option<JsonValue>> {
    let registry = kinds::registry();
    let Some(provider) = registry.get(kind) else {
        // With no descriptor there is no schema to prompt from (help, ob
        // binding add): only --data can supply the data, recorded unchecked.
        let Some(arg) = arg else {
            return Err(Error::usage(format!(
                "no descriptor for {} gives its binding-data schema to prompt from; \
                 give --data to record the data unchecked, or write the binding in \
                 your editor and run ob validate",
                text::visible(kind)
            )));
        };
        let data = read_value(arg)?;
        writeln!(
            warnings,
            "warning: no descriptor for {}; binding data is unchecked",
            text::visible(kind)
        )?;
        return Ok(Some(data));
    };
    let request = DescribeKindRequest::new(kind)
        .map_err(|_| Error::refused("cannot describe the source's kind"))?;
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let description = rt
        .block_on(
            provider
                .descriptor()
                .describe_kind(request, CancellationToken::new()),
        )
        .map_err(|_| {
            Error::refused(format!(
                "cannot read the descriptor for {}",
                text::visible(kind)
            ))
        })?;
    let Some(schema) = description.binding_data() else {
        if arg.is_some() {
            return Err(Error::usage(format!(
                "bindings of {} carry no data; omit --data",
                text::visible(kind)
            )));
        }
        return Ok(None);
    };
    let data = supplied_or_prompt(arg, &schema)?;
    validate_data(kind, schema, &data)?;
    Ok(Some(data))
}

fn validate_data(kind: &str, schema: JsonValue, data: &JsonValue) -> Result<()> {
    // A descriptor schema is an independent JSON Schema resource. In particular
    // its fragment references resolve within itself, not within the user's OBI.
    const BASE: &str = "urn:openbindings:binding-data";
    let resources = ExternalSchemas::new([ExternalSchema {
        uri: BASE.into(),
        document: schema,
    }])
    .map_err(|_| Error::refused("cannot admit the kind's binding-data schema"))?;
    let validator = resources
        .prepare(BASE, &DefaultEvaluator::new())
        .map_err(|_| Error::refused("cannot prepare the kind's binding-data schema"))?;
    match validator.explain(data) {
        ValueOutcome::Satisfies => Ok(()),
        ValueOutcome::Fails { problems, .. } => {
            let mut message = format!(
                "{}: binding data does not satisfy the kind's schema",
                text::visible(kind)
            );
            for p in problems {
                let detail = match &p.details {
                    Some(ValueProblemDetails::Required { member }) => {
                        format!("required property {} is missing", quoted(member))
                    }
                    _ => p.message,
                };
                message.push_str(&format!("\n  at {}: {detail}", text::at(&p.instance)));
            }
            Err(Error::usage(message))
        }
        _ => Err(Error::refused(
            "the kind's schema gives no verdict on binding data",
        )),
    }
}

fn supplied_or_prompt(arg: Option<&str>, schema: &JsonValue) -> Result<JsonValue> {
    if let Some(arg) = arg {
        return read_value(arg);
    }
    if !io::stdin().is_terminal() || !io::stderr().is_terminal() {
        return Err(Error::usage(
            "--data is required without a terminal; give JSON, @FILE, or -",
        ));
    }
    let mut tty = io::stdin().lock();
    let mut output = io::stderr().lock();
    prompt(Some(schema.view()), &mut tty, &mut output)
}

fn read_value(arg: &str) -> Result<JsonValue> {
    let parsed =
        if arg == "-" {
            read_one(io::stdin().lock())?
        } else if let Some(file) = arg.strip_prefix('@') {
            read_one(std::fs::File::open(file).map_err(|e| {
                Error::usage(format!("cannot read --data file: {}", obi::reason(&e)))
            })?)?
        } else {
            JsonValue::parse(arg)
                .map_err(|e| Error::usage(format!("--data needs one JSON value: {e}")))?
        };
    Ok(parsed)
}
fn read_one(reader: impl Read) -> Result<JsonValue> {
    let limits = JsonLimits::default();
    let mut input = Vec::new();
    reader
        .take(limits.max_bytes as u64 + 1)
        .read_to_end(&mut input)?;
    JsonValue::parse_owned_with_limits(input, limits)
        .map_err(|e| Error::usage(format!("--data needs one JSON value: {e}")))
}
fn answer(input: &mut impl BufRead, out: &mut impl Write, label: &str) -> Result<String> {
    write!(out, "{label}: ")?;
    out.flush()?;
    let mut line = String::new();
    let limit = JsonLimits::default().max_bytes;
    let n = input.take(limit as u64 + 1).read_line(&mut line)?;
    if n == 0 {
        return Err(Error::usage("binding data input ended before the answer"));
    }
    if n > limit {
        return Err(Error::usage("binding data exceeds the byte limit"));
    }
    Ok(line.trim_end_matches(['\r', '\n']).to_owned())
}

fn prompt(
    schema: Option<JsonRef<'_>>,
    input: &mut impl BufRead,
    out: &mut impl Write,
) -> Result<JsonValue> {
    let mut schema = schema;
    if let Some(branches) = schema
        .and_then(|s| s.get("oneOf"))
        .and_then(|a| a.elements())
    {
        let branches: Vec<_> = branches.collect();
        for (n, s) in branches.iter().enumerate() {
            writeln!(
                out,
                "  {}   {}",
                n + 1,
                text::visible(field(*s, "title").unwrap_or("alternative"))
            )?;
        }
        let n = answer(input, out, "Choose a form")?
            .parse::<usize>()
            .ok()
            .and_then(|n| n.checked_sub(1));
        schema = Some(
            n.and_then(|i| branches.get(i))
                .copied()
                .ok_or_else(|| Error::usage("choose a listed form number"))?,
        );
    }
    let Some(s) = schema.filter(|s| s.get("properties").and_then(|v| v.members()).is_some()) else {
        return prompt_value(schema, "Binding data", false, input, out)?
            .ok_or_else(|| Error::usage("binding data is required"));
    };
    let mut fields = Vec::new();
    for (k, prop) in members(s.get("properties")) {
        if let Some(d) = field(prop, "description") {
            writeln!(out, "{}", text::visible(d))?;
        }
        let optional = !strings(s, "required").any(|r| r == k);
        if let Some(value) = prompt_value(Some(prop), k, optional, input, out)? {
            fields.push(format!("{}: {}", quoted(k), value.text()));
        }
    }
    JsonValue::parse(format!("{{{}}}", fields.join(", ")))
        .map_err(|_| Error::usage("cannot admit the supplied binding data"))
}

fn prompt_value(
    schema: Option<JsonRef<'_>>,
    label: &str,
    optional: bool,
    input: &mut impl BufRead,
    out: &mut impl Write,
) -> Result<Option<JsonValue>> {
    let string = schema.and_then(|s| field(s, "type")) == Some("string");
    let mut label = text::visible(label).into_owned();
    if let Some(choices) = schema.and_then(|s| s.get("enum")) {
        label.push_str(&format!(" ({})", compact(choices)));
    }
    if !string {
        label.push_str(" (JSON)");
    }
    if optional {
        label.push_str(" [optional]");
    }
    let raw = answer(input, out, &label)?;
    if optional && raw.is_empty() {
        return Ok(None);
    }
    let v = if string {
        JsonValue::string(&raw)
    } else {
        JsonValue::parse(&raw)
    };
    v.map(Some)
        .map_err(|_| Error::usage("the answer is not a valid value; supply JSON with --data"))
}

#[cfg(test)]
#[path = "../../tests/support/binding_cases.rs"]
mod tests;
