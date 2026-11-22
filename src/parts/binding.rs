use super::add::{answer, read_value};
use super::*;
use crate::json::quoted;
use crate::kinds::BindingCheck;
use clap::parser::ValueSource;
use edit::{ByteEdits, Change};
use openbindings::{JsonValue, ValueOutcome};
use openbindings_kind_description::{CancellationToken, DescribeKindRequest, KindDescriptorExt};
use std::io::{BufRead, IsTerminal};

pub(super) fn add(parts: &Parts<'_>, m: &ArgMatches) -> Result<Change> {
    let key = arg(m, "key");
    add::grammar(parts, key)?;
    let operation = parts.operation(arg(m, "operation"))?;
    let source = arg(m, "source");
    let entry = parts.entry("sources", source, "source")?;
    let kind =
        field(entry, "kind").ok_or_else(|| Error::refused("cannot read the source's kind"))?;
    let map = add::entry_map(parts.root(), "bindings")?;
    let style = BindingLayout::at(parts, map);
    let mut change = Change::new(parts.doc);
    let show = add::show(parts, "binding", key);
    if map.and_then(|m| m.get(key)).is_some() {
        // Decide a taken key before consulting the descriptor or prompting:
        // the binding as given again is no change, and anything else is refused.
        let data = m
            .get_one::<String>("data")
            .map(|data| read_value(data, "--data"))
            .transpose()?;
        let fields = binding_fields(m, &operation, source, data.as_ref().map(JsonValue::view));
        let binding = JsonValue::parse(style.object(&fields, 2))
            .map_err(|e| Error::usage(format!("cannot admit the binding: {e}")))?;
        add::already_present(map, key, &binding, "binding", &show)?;
        change.fields.push(("added", Json::Array(vec![])));
        change.fields.push(("locations", Json::Array(vec![])));
        return Ok(change);
    }
    let data = binding_data(
        parts,
        &NewBinding {
            key,
            operation: &operation,
            source,
        },
        (kind, entry.get("data").map(|d| d.to_owned()).as_ref()),
        m.get_one::<String>("data").map(String::as_str),
        &mut change.warnings,
    )?;
    let fields = binding_fields(m, &operation, source, data.as_ref().map(JsonValue::view));
    let raw = style.object(&fields, 2);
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
    // A new bindings map goes where ob's field order puts it, as every edit
    // command's new root map does.
    match crate::documents::next_root_field(parent, name).filter(|_| map.is_none()) {
        Some(next) => edits.before_member(parent, next, name, &raw),
        None => edits.append(parent, Some(name), &raw)?,
    }
    change.doc = edits.apply()?;
    change.record("add", &at, Some(edit::exact(&raw)?));
    change.fields.push(("added", array([key])));
    // Every add locates what it wrote (inventory S12-5, as recommended).
    change.fields.push((
        "locations",
        edit::locations(&change.doc, &[path("/bindings", key)])?,
    ));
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
    /// The containers the document lays out one member or element to a
    /// line wherever they hold any (write::Style, e2e3-dogfood F10).
    every: crate::documents::Expanded,
}
impl BindingLayout {
    fn at(parts: &Parts<'_>, map: Option<JsonRef<'_>>) -> Self {
        let doc = parts.root();
        let crate::documents::Style {
            indent,
            newline,
            expanded: every,
        } = crate::documents::Style::of(parts.doc);
        let expanded = map
            .and_then(|m| m.members())
            .and_then(|m| m.last())
            .map(|binding| binding.value.text().contains('\n'))
            .unwrap_or_else(|| doc.text().contains('\n'));
        Self {
            newline,
            indent,
            expanded,
            every,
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
    /// line is at most 80 columns, otherwise one member per line; in a
    /// document that lays out every object, or every array, one member or
    /// element to a line, so too. Every token is kept as written.
    fn value(&self, v: JsonRef<'_>, depth: usize, column: usize, trail: usize) -> String {
        let line = inline(v);
        let every = v.is_empty() == Some(false)
            && match v.kind() {
                openbindings::JsonKind::Object => self.every.objects,
                openbindings::JsonKind::Array => self.every.arrays,
                _ => false,
            };
        if !self.expanded || (!every && column + line.chars().count() + trail <= 80) {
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

/// The binding an add writes: its key, and the operation and source it names.
struct NewBinding<'a> {
    key: &'a str,
    operation: &'a str,
    source: &'a str,
}

fn binding_data(
    parts: &Parts<'_>,
    new: &NewBinding<'_>,
    (kind, source_data): (&str, Option<&JsonValue>),
    arg: Option<&str>,
    warnings: &mut Vec<String>,
) -> Result<Option<JsonValue>> {
    #[cfg(test)]
    let registry = fake::registry();
    #[cfg(not(test))]
    let registry = crate::installed_kinds::registry_for_kinds(None, &[kind.to_owned()])?;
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
        let data = read_value(arg, "--data")?;
        warnings.push(format!(
            "warning: no descriptor for {}; binding data is unchecked",
            text::visible(kind)
        ));
        return Ok(Some(data));
    };
    let request = DescribeKindRequest::new(kind)
        .map_err(|_| Error::refused("cannot describe the source's kind"))?;
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| {
            Error::usage(format!(
                "cannot ask the descriptor for {}: {}",
                text::visible(kind),
                obi::reason(&error)
            ))
        })?;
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
    // The kind's rule beyond its schema, such as a target the source's
    // embedded document must hold: the check ob validate --kinds makes.
    match provider.check_binding(source_data, &data) {
        BindingCheck::Met => {}
        BindingCheck::Problem(problem) => {
            return Err(Error::usage(format!(
                "{}: binding data does not satisfy the kind\n  at {}: {}",
                text::visible(kind),
                problem.at,
                text::visible(&problem.message)
            )));
        }
        // Written, as the data satisfies the kind's schema, with what was
        // left unchecked and the command that checks it.
        BindingCheck::NotChecked(unchecked) => warnings.push(format!(
            "warning: {}",
            crate::validate::unchecked_binding(
                parts.argument,
                new.source,
                &[new.key],
                &unchecked,
                provider.puller().is_some()
            )
        )),
    }
    // A target that takes nothing the operation's input admits: written,
    // since the kind's input mapping may change, but no call can succeed.
    if let Some(mismatch) = provider.input_mismatch(source_data, &data, parts.root(), new.operation)
    {
        warnings.push(format!(
            "warning: {}; ob kind describe {} shows the input mapping",
            text::visible(&mismatch.sentence("the target")),
            text::shell(kind)
        ));
    }
    Ok(Some(data))
}

fn validate_data(kind: &str, schema: JsonValue, data: &JsonValue) -> Result<()> {
    let validator = crate::kind_data::prepare(schema).map_err(Error::refused)?;
    match validator.explain(data) {
        ValueOutcome::Satisfies => Ok(()),
        ValueOutcome::Fails { problems, .. } => {
            let mut message = format!(
                "{}: binding data does not satisfy the kind's schema",
                text::visible(kind)
            );
            for p in problems {
                let detail = crate::kind_data::detail(&p);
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
        return read_value(arg, "--data");
    }
    if !io::stdin().is_terminal() || !io::stderr().is_terminal() {
        return Err(Error::usage(
            "--data is required without a terminal; give JSON, @FILE, or -\nhint: ob binding add --help shows the syntax",
        ));
    }
    let mut tty = io::stdin().lock();
    let mut output = io::stderr().lock();
    prompt(Some(schema.view()), &mut tty, &mut output)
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
        let n = answer(input, out, "Choose a form", "binding data")?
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
    let raw = answer(input, out, &label, "binding data")?;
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
#[path = "../../tests/support/fake_kind.rs"]
mod fake;

#[cfg(test)]
#[path = "../../tests/support/binding_cases.rs"]
mod tests;
