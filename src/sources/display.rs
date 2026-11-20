use super::*;
use openbindings_invocation::INVOKE_BINDING;
use openbindings_kind_description::CHECK_SOURCE;
use openbindings_source_pull::PULL_SOURCE;
use std::collections::HashMap;

fn location(v: JsonRef<'_>, pointer: &str, doc: &Document) -> Json {
    let at = v.location();
    Json::Line(vec![
        ("pointer", Json::string(pointer)),
        ("line", Json::Number(at.line)),
        ("column", Json::Number(text::column(doc.as_bytes(), &at))),
        ("offset", Json::Number(at.byte_offset)),
    ])
}
fn unreadable(v: JsonRef<'_>, pointer: &str, doc: &Document, key: Option<&str>) -> Json {
    let mut fields = Vec::new();
    if let Some(key) = key {
        fields.push(("key", Json::string(key)));
    }
    fields.extend([
        ("unreadable", Json::Bool(true)),
        ("location", location(v, pointer, doc)),
    ]);
    Json::Object(fields)
}
fn diagnostic(v: JsonRef<'_>, pointer: &str, doc: &Document, m: &ArgMatches) -> String {
    let at = v.location();
    format!(
        "unreadable: {}:{}:{} (at {})",
        text::visible(obi::name(one(m, "obi"))),
        at.line,
        text::column(doc.as_bytes(), &at),
        text::visible(pointer)
    )
}
fn malformed(v: JsonRef<'_>) -> bool {
    v.get("kind")
        .and_then(JsonRef::as_str)
        .is_none_or(str::is_empty)
        || v.get("description").is_some_and(|x| x.as_str().is_none())
}
/// What this ob supports for a kind, each operation from the provider ob
/// would use for it: check and pull from the one it pulls the kind with (or,
/// where nothing pulls it, invokes it with), invoke from the one it invokes
/// it with, as ob kind list and ob kind describe attribute them.
fn support(
    registry: &Registry,
    kind: &str,
    rt: &tokio::runtime::Runtime,
) -> Result<(Json, String)> {
    let main = registry.get(kind);
    let invoker = registry.for_invoke(kind);
    let main_listing = main.map(|p| listed(p, rt)).transpose()?;
    // One listing per provider: the same provider is asked once.
    let invoke_listing = match invoker {
        Some(p) if main.is_some_and(|m| std::ptr::eq(m, p)) => None,
        Some(p) => Some(listed(p, rt)?),
        None => None,
    };
    let mut fields = Vec::new();
    let mut words = Vec::new();
    for (op, word, provider, listing) in [
        (CHECK_SOURCE, "check", main, main_listing.as_ref()),
        (PULL_SOURCE, "pull", main, main_listing.as_ref()),
        (
            INVOKE_BINDING,
            "invoke",
            invoker,
            invoke_listing.as_ref().or(main_listing.as_ref()),
        ),
    ] {
        if let (Some(provider), Some(listing)) = (provider, listing)
            && listing.supports().any(|s| s.eq_str(op))
        {
            fields.push((
                op,
                Json::Line(vec![("provider", Json::string(provider.origin()))]),
            ));
            words.push(word);
        }
    }
    Ok((Json::Object(fields), words.join(", ")))
}

pub(super) fn list(
    doc: &Document,
    m: &ArgMatches,
    registry: &Registry,
    io: &mut Output,
) -> Result<Status> {
    let json_mode = one(m, "format") == "json";
    if let Some(map) = doc.value().get("sources")
        && map.members().is_none()
    {
        if json_mode {
            write_list(io, unreadable(map, "/sources", doc, None))?;
        } else {
            writeln!(
                io.out(),
                "sources   {}",
                diagnostic(map, "/sources", doc, m)
            )?;
        }
        return Ok(Status::Done);
    }
    let mut counts = HashMap::new();
    for (_, v) in entries(doc.value().view(), "bindings") {
        if let Some(s) = v.get("source").and_then(JsonRef::as_str) {
            *counts.entry(s).or_insert(0usize) += 1;
        }
    }
    let mut reports = Vec::new();
    let mut rows =
        vec![["KEY", "KIND", "DESCRIPTION", "BINDINGS", "SUPPORTED FOR"].map(str::to_owned)];
    let mut cache = HashMap::new();
    let rt = runtime()?;
    for (key, v) in entries(doc.value().view(), "sources") {
        let ptr = label("sources", key);
        if malformed(v) {
            if json_mode {
                reports.push(unreadable(v, &ptr, doc, Some(key)));
                continue;
            }
            rows.push([
                text::visible(key).into_owned(),
                diagnostic(v, &ptr, doc, m),
                String::new(),
                String::new(),
                String::new(),
            ]);
            continue;
        }
        let kind = v.get("kind").and_then(JsonRef::as_str).unwrap_or_default();
        let desc = v.get("description").and_then(JsonRef::as_str);
        let count = counts.get(key).copied().unwrap_or(0);
        if !cache.contains_key(kind) {
            cache.insert(kind, support(registry, kind, &rt)?);
        }
        let (supports, words) = &cache[kind];
        if json_mode {
            let mut row = vec![("key", Json::string(key)), ("kind", Json::string(kind))];
            if let Some(desc) = desc {
                row.push(("description", Json::string(desc)));
            }
            row.extend([
                ("bindingCount", Json::Number(count)),
                ("supports", supports.clone()),
            ]);
            reports.push(Json::Object(row));
            continue;
        }
        rows.push([
            text::visible(key).into_owned(),
            text::visible(kind).into_owned(),
            text::visible(desc.unwrap_or("-")).into_owned(),
            count.to_string(),
            if words.is_empty() {
                "-".into()
            } else {
                words.clone()
            },
        ]);
    }
    if json_mode {
        write_list(io, Json::Array(reports))?;
    } else {
        table(io, &rows)?;
    }
    Ok(Status::Done)
}
fn write_list(io: &mut Output, list: Json) -> Result<()> {
    Ok(json::write(
        &mut io.out(),
        &Json::Object(vec![("formatVersion", Json::Number(1)), ("sources", list)]),
    )?)
}
fn table(io: &mut Output, rows: &[[String; 5]]) -> Result<()> {
    let widths = crate::output::widths(rows.iter().map(|row| row.as_slice()));
    for row in rows {
        writeln!(io.out(), "{}", crate::output::row(row, &widths))?;
    }
    Ok(())
}
/// The value column of a show view.
const VALUE: usize = 11;
/// Source data for the show view, every token as stored: on one line when
/// it fits in 80 columns, as J3 shows it, and otherwise laid out as ob fmt
/// lays it out, each continuation line under the value column (STYLE S9).
fn shown(data: JsonRef<'_>, key: &str) -> Result<String> {
    let line = text::compact(data.text());
    if VALUE + line.chars().count() <= 80 {
        return Ok(text::visible(&line).into_owned());
    }
    let path = ["sources", key, "data"];
    let laid = crate::documents::fragment_in(data, &path, VALUE, false, "  ", "\n")?;
    // The fragment indents its lines for the data's depth in a document.
    let depth = "  ".repeat(path.len());
    let mut lines = laid.split('\n');
    let mut shown = text::visible(lines.next().unwrap_or_default()).into_owned();
    for line in lines {
        shown.push('\n');
        shown.push_str(&" ".repeat(VALUE));
        shown.push_str(&text::visible(
            line.strip_prefix(depth.as_str()).unwrap_or(line),
        ));
    }
    Ok(shown)
}
pub(super) fn show(doc: &Document, m: &ArgMatches, io: &mut Output) -> Result<Status> {
    let key = one(m, "key");
    let source = entry(doc, m, key)?;
    if one(m, "format") == "json" {
        // Remove the indentation of the containing map, leaving tokens and all inner layout intact.
        let start = source.location().byte_offset;
        let prefix = &doc.as_bytes()[..start];
        let indent = prefix
            .rsplit(|b| *b == b'\n')
            .next()
            .unwrap_or_default()
            .iter()
            .take_while(|b| matches!(b, b' ' | b'\t'))
            .count();
        for (i, line) in source.text().split('\n').enumerate() {
            let cut = if i == 0 {
                0
            } else {
                line.bytes()
                    .take(indent)
                    .take_while(|b| matches!(b, b' ' | b'\t'))
                    .count()
            };
            writeln!(io.out(), "{}", &line[cut..])?;
        }
        return Ok(Status::Done);
    }
    if malformed(source) {
        writeln!(
            io.out(),
            "{}   {}",
            text::visible(key),
            diagnostic(source, &label("sources", key), doc, m)
        )?;
        return Ok(Status::Done);
    }
    writeln!(io.out(), "{}", text::visible(key))?;
    if let Some(desc) = source.get("description").and_then(JsonRef::as_str) {
        writeln!(io.out(), "{}", text::visible(desc))?;
    }
    writeln!(
        io.out(),
        "\nKind       {}",
        text::visible(
            source
                .get("kind")
                .and_then(JsonRef::as_str)
                .unwrap_or_default()
        )
    )?;
    if let Some(data) = source.get("data") {
        writeln!(io.out(), "Data       {}", shown(data, key)?)?;
    }
    let bindings = names(doc, "bindings", "source", key)
        .into_iter()
        .map(text::visible)
        .collect::<Vec<_>>()
        .join(", ");
    writeln!(
        io.out(),
        "Bindings   {}",
        if bindings.is_empty() { "-" } else { &bindings }
    )?;
    Ok(Status::Done)
}
