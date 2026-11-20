use super::*;
use crate::json::quoted;
use document::missing;
use std::fmt::Write as _;

pub(super) fn run(parts: &Parts<'_>, id: CommandId, m: &ArgMatches) -> Result<()> {
    let (map, key, noun) = match id {
        CommandId::OperationShow => ("operations", parts.operation(arg(m, "name"))?, "operation"),
        CommandId::BindingShow => ("bindings", arg(m, "key").to_owned(), "binding"),
        _ => ("dependencies", arg(m, "key").to_owned(), "dependency"),
    };
    let v = parts.entry(map, &key, noun)?;
    let example = m
        .try_get_one::<String>("example")
        .ok()
        .flatten()
        .map(|name| {
            v.get("examples")
                .and_then(|e| e.get(name))
                .map(|value| (name, value))
                .ok_or_else(|| {
                    missing(
                        format!(
                            "{} has no example named {}",
                            text::visible(&key),
                            quoted(name)
                        ),
                        name,
                        members(v.get("examples")).map(|(k, _)| k),
                    )
                })
        })
        .transpose()?;
    if arg(m, "format") == "json" {
        return stored(parts, example.map_or(v, |(_, v)| v));
    }
    if parts.bad(map, &key, v) {
        writeln!(
            io::stdout(),
            "{}   {}",
            text::visible(&key),
            list::unreadable_text(parts, v)
        )?;
        return Ok(());
    }
    if let Some((name, value)) = example {
        let mut out = format!("{}, example {}\n", text::visible(&key), text::visible(name));
        description(&mut out, value);
        out.push_str(&table(&example_rows(value, false)));
        write!(io::stdout(), "{out}")?;
        return Ok(());
    }
    let mut out = text::visible(&key).into_owned();
    if id == CommandId::OperationShow && arg(m, "name") != key {
        write!(
            out,
            " (identified by its alias {})",
            text::visible(arg(m, "name"))
        )
        .expect("String");
    }
    out.push('\n');
    description(&mut out, v);
    match id {
        CommandId::OperationShow => return operation(parts, &key, v, &mut out),
        CommandId::BindingShow => binding(parts, v, &mut out),
        _ => {
            out.push_str(&format!(
                "Operation   {}\nKinds       {}\n",
                text::visible(field(v, "operation").unwrap_or("-")),
                words(strings(v, "kinds"), "any")
            ));
        }
    }
    write!(io::stdout(), "{out}")?;
    if id == CommandId::DependencyShow {
        writeln!(
            io::stderr(),
            "hint: ob compat <candidate> {} --dependency {}",
            text::shell(parts.argument),
            text::shell(&key)
        )?;
    }
    Ok(())
}

fn stored(parts: &Parts<'_>, v: JsonRef<'_>) -> Result<()> {
    let at = v.location();
    let start = at.byte_offset.saturating_sub(at.byte_column - 1);
    let indent: Vec<_> = parts.loaded.text[start..at.byte_offset]
        .iter()
        .take_while(|b| matches!(b, b' ' | b'\t'))
        .copied()
        .collect();
    let mut out = io::stdout().lock();
    for (i, line) in v.text().split_inclusive('\n').enumerate() {
        let bytes = line.as_bytes();
        out.write_all(if i == 0 {
            bytes
        } else {
            bytes.strip_prefix(&indent[..]).unwrap_or(bytes)
        })?;
    }
    out.write_all(b"\n")?;
    Ok(())
}
fn description(out: &mut String, v: JsonRef<'_>) {
    for line in field(v, "description").into_iter().flat_map(prose) {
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
fn binding(parts: &Parts<'_>, v: JsonRef<'_>, out: &mut String) {
    let source = text::visible(field(v, "source").unwrap_or("-"));
    let source = parts
        .kind(v)
        .map(|k| format!("{source} ({})", text::visible(k)))
        .unwrap_or_else(|| source.into_owned());
    let mut rows = vec![
        vec![
            "Operation".into(),
            text::visible(field(v, "operation").unwrap_or("-")).into_owned(),
        ],
        vec!["Source".into(), source],
    ];
    for (label, key) in [
        ("Data", "data"),
        ("Idempotent", "idempotent"),
        ("Preference", "preference"),
        ("Deprecated", "deprecated"),
    ] {
        if let Some(x) = v.get(key) {
            rows.push(vec![label.into(), compact(x)]);
        }
    }
    out.push_str(&table(&rows));
}
fn example_rows(v: JsonRef<'_>, lower: bool) -> Vec<Vec<String>> {
    [("Input", "input"), ("Output", "output")]
        .into_iter()
        .filter_map(|(label, k)| {
            Some(vec![
                if lower { k } else { label }.into(),
                compact(v.get(k)?),
            ])
        })
        .collect()
}
fn op_lines(out: &mut String, label: &str, lines: &[String]) {
    for (i, line) in lines.iter().enumerate() {
        writeln!(out, "{:<18}{line}", if i == 0 { label } else { "" }).expect("String");
    }
}
fn operation(parts: &Parts<'_>, key: &str, v: JsonRef<'_>, out: &mut String) -> Result<()> {
    op_lines(out, "Aliases", &[words(strings(v, "aliases"), "none")]);
    if v.get("tags").is_some() {
        op_lines(out, "Tags", &[words(strings(v, "tags"), "none")]);
    }
    if let Some(deprecated) = v.get("deprecated") {
        op_lines(out, "Deprecated", &[compact(deprecated)]);
    }
    for (label, k) in [("Input schema", "input"), ("Output schema", "output")] {
        op_lines(
            out,
            label,
            &[v.get(k).map(compact).unwrap_or_else(|| "none".into())],
        );
    }
    let mut examples = Vec::new();
    for (k, e) in members(v.get("examples")) {
        examples.push(text::visible(k).into_owned());
        for line in field(e, "description").into_iter().flat_map(prose) {
            examples.push(format!("  {line}"));
        }
        examples.extend(
            table(&example_rows(e, true))
                .lines()
                .map(|s| format!("  {s}")),
        );
    }
    if examples.is_empty() {
        examples.push("none".into());
    }
    op_lines(out, "Examples", &examples);
    let mut output = io::stdout().lock();
    write!(output, "{out}")?;
    let keys = parts.related("bindings", key);
    if keys.is_empty() {
        writeln!(output, "{:<18}none", "Bindings")?;
    } else {
        write_table(
            &mut output,
            || keys.iter().filter_map(|k| binding_row(parts, k)),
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
            list::unreadable_text(parts, d)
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

fn binding_row(parts: &Parts<'_>, k: &str) -> Option<Vec<String>> {
    let b = parts.root().get("bindings")?.get(k)?;
    if parts.bad("bindings", k, b) {
        return Some(vec![
            text::visible(k).into_owned(),
            list::unreadable_text(parts, b),
        ]);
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
