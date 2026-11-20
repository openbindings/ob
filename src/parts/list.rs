use super::*;
use openbindings::JsonKind;

type Fields = Vec<(&'static str, Json)>;

pub(super) fn run(parts: &Parts<'_>, id: CommandId, m: &ArgMatches) -> Result<()> {
    let (map, headers): (_, &[&str]) = match id {
        CommandId::OperationList => (
            "operations",
            &["KEY", "ALIASES", "SCHEMAS", "BINDINGS", "DEPENDENCIES"],
        ),
        CommandId::BindingList => (
            "bindings",
            &[
                "KEY",
                "OPERATION",
                "SOURCE",
                "KIND",
                "IDEMPOTENT",
                "PREFERENCE",
            ],
        ),
        _ => ("dependencies", &["KEY", "OPERATION", "KINDS"]),
    };
    let filter = m
        .try_get_one::<String>("operation")
        .ok()
        .flatten()
        .map(|n| parts.operation(n))
        .transpose()?;
    let json = arg(m, "format") == "json";
    let mut out = io::stdout().lock();
    if let Some(value) = parts
        .root()
        .get(map)
        .filter(|v| v.kind() != JsonKind::Object)
    {
        if json {
            json::write(
                &mut out,
                &Json::Object(vec![
                    ("formatVersion", Json::Number(1)),
                    (map, unreadable(None, &parts.place(value))),
                ]),
            )?;
        } else {
            writeln!(out, "{}", unreadable_text(parts, value))?;
        }
        return Ok(());
    }
    let related: Option<std::collections::HashSet<&str>> = filter
        .as_deref()
        .map(|op| parts.related(map, op).iter().copied().collect());
    let entries = || {
        parts
            .entries(map)
            .filter(|(key, _)| related.as_ref().is_none_or(|keys| keys.contains(key)))
    };
    if json {
        return Ok(json::write_list(
            &mut out,
            map,
            entries().map(|(key, v)| record(parts, map, key, v, false, false).1),
        )?);
    }
    let deprecated = map != "dependencies"
        && entries().any(|(_, v)| v.get("deprecated").and_then(|x| x.as_bool()).is_some());
    let mut heading = headers.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    if deprecated {
        heading.push("DEPRECATED".into());
    }
    write_table(
        &mut out,
        |measuring| {
            std::iter::once(heading.clone()).chain(
                entries().map(move |(k, v)| record(parts, map, k, v, deprecated, measuring).0),
            )
        },
        None,
    )?;
    Ok(())
}

fn record(
    parts: &Parts<'_>,
    map: &str,
    key: &str,
    v: JsonRef<'_>,
    deprecated: bool,
    measuring: bool,
) -> (Vec<String>, Json) {
    if parts.bad(map, key, v) {
        let key_cell = text::visible(key).into_owned();
        if measuring {
            // The location spans the rest of the row and sets no width; a
            // measured row's JSON is never read.
            return (vec![key_cell, String::new()], Json::Array(Vec::new()));
        }
        let at = parts.place(v);
        return (
            vec![key_cell, unreadable_at(parts, &at)],
            unreadable(Some(key), &at),
        );
    }
    let mut row = vec![text::visible(key).into_owned()];
    let mut fields = vec![("key", Json::string(key))];
    match map {
        "operations" => operation(parts, key, v, &mut row, &mut fields),
        "bindings" => binding(parts, v, &mut row, &mut fields),
        _ => dependency(v, &mut row, &mut fields),
    }
    if deprecated {
        row.push(v.get("deprecated").map(|d| d.text()).unwrap_or("-").into());
    }
    (row, Json::Object(fields))
}

fn unreadable(key: Option<&str>, at: &Place) -> Json {
    let mut fields = Vec::new();
    if let Some(key) = key {
        fields.push(("key", Json::string(key)));
    }
    fields.extend([
        ("unreadable", Json::Bool(true)),
        ("location", crate::validate::location(at)),
    ]);
    Json::Object(fields)
}
pub(super) fn unreadable_text(parts: &Parts<'_>, value: JsonRef<'_>) -> String {
    unreadable_at(parts, &parts.place(value))
}
fn unreadable_at(parts: &Parts<'_>, at: &Place) -> String {
    // The draft's form (J5), as show, source and schema commands print it.
    format!(
        "unreadable: {}:{}:{} (at {})",
        text::visible(&parts.loaded.name),
        at.line,
        at.column,
        at.pointer.as_ref().map(text::at).unwrap_or_default()
    )
}
fn optional(v: JsonRef<'_>, name: &'static str, fields: &mut Fields) {
    if let Some(x) = v.get(name) {
        fields.push((name, Json::Exact(x.to_owned())));
    }
}
fn operation(
    parts: &Parts<'_>,
    key: &str,
    v: JsonRef<'_>,
    row: &mut Vec<String>,
    fields: &mut Fields,
) {
    let schemas = ["input", "output"]
        .into_iter()
        .filter(|s| v.get(s).is_some());
    let bindings = parts.related("bindings", key);
    let dependencies = parts.related("dependencies", key);
    row.extend([
        words(strings(v, "aliases"), "-"),
        words(schemas, "-"),
        words(bindings.iter().copied(), "-"),
        words(dependencies.iter().copied(), "-"),
    ]);
    if v.get("aliases").is_some() {
        fields.push(("aliases", array(strings(v, "aliases"))));
    }
    fields.extend([
        ("inputSchemaStated", Json::Bool(v.get("input").is_some())),
        ("outputSchemaStated", Json::Bool(v.get("output").is_some())),
        ("bindings", array(bindings.iter().copied())),
        ("dependencies", array(dependencies.iter().copied())),
    ]);
    optional(v, "deprecated", fields);
}
fn binding(parts: &Parts<'_>, v: JsonRef<'_>, row: &mut Vec<String>, fields: &mut Fields) {
    for (name, value) in [
        ("operation", field(v, "operation")),
        ("source", field(v, "source")),
        ("kind", parts.kind(v)),
    ] {
        row.push(text::visible(value.unwrap_or("-")).into_owned());
        if let Some(value) = value {
            fields.push((name, Json::string(value)));
        }
    }
    for signal in ["idempotent", "preference"] {
        row.push(v.get(signal).map(|x| x.text()).unwrap_or("-").to_owned());
        optional(v, signal, fields);
    }
    optional(v, "deprecated", fields);
}
fn dependency(v: JsonRef<'_>, row: &mut Vec<String>, fields: &mut Fields) {
    let op = field(v, "operation").unwrap_or("-");
    row.extend([
        text::visible(op).into_owned(),
        words(strings(v, "kinds"), "any"),
    ]);
    fields.push(("operation", Json::string(op)));
    if v.get("kinds").is_some() {
        fields.push(("kinds", array(strings(v, "kinds"))));
    }
}
