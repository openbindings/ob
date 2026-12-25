//! The authored JSON and a report of a selected terminal are different
//! outputs. Never splice a terminal into the consumer.
use super::*;
use crate::{
    json::{self, Json},
    native::{self, Chains},
};
use openbindings::native_references::Entry;

pub(super) fn run(m: &ArgMatches, warnings: &Warnings) -> Result<Status> {
    let path = arg(m, "obi");
    let (proof, _) = native::proof(m, path, false)?;
    show(m, warnings, proof)
}

// Reuse the admitted proof. Ordinary validation can now resolve local
// references too, including when the input came from stdin or a direct URL.
pub(super) fn show(
    m: &ArgMatches,
    warnings: &Warnings,
    proof: ConformantDocument,
) -> Result<Status> {
    let path = arg(m, "obi");
    let raw = arg(m, "format") == "json";
    let label = if native::enabled(m) {
        "native draft"
    } else {
        "native references"
    };
    let Some(part) = m.get_one::<String>("part") else {
        if raw {
            output::result(proof.as_bytes(), warnings)?;
        } else {
            let mut out = output::stdout();
            writeln!(
                out,
                "{} ({label})",
                proof
                    .name()
                    .as_deref()
                    .map(text::name)
                    .unwrap_or_else(|| obi::label(path))
            )?;
            for op in proof.operations() {
                let aliases = op.aliases().into_iter().flatten().collect::<Vec<_>>();
                let names = if aliases.is_empty() {
                    String::new()
                } else {
                    format!(" ({})", aliases.join(", "))
                };
                writeln!(
                    out,
                    "  operations/{}{}   {} bindings",
                    text::visible(op.key()),
                    text::visible(&names),
                    op.bindings().len()
                )?;
            }
            for map in ["sources", "bindings", "dependencies", "schemas"] {
                for key in crate::names::keys(proof.value(), map) {
                    writeln!(out, "  {map}/{}", text::visible(key))?;
                }
            }
        }
        return Ok(Status::Done);
    };
    let decoded: String;
    let part = if m.get_flag("part-json") {
        decoded = serde_json::from_str(part)
            .map_err(|_| Error::usage("--part-json expects a JSON string".to_owned()))?;
        decoded.as_str()
    } else {
        part.as_str()
    };
    let (map, name) = part.split_once('/').unwrap_or(("operations", part));
    let mut fields = vec![(
        "document",
        Json::string(crate::obi::reported(path).into_owned()),
    )];
    let missing = || Error::usage(format!("no part named {}", json::quoted(part)));
    let mut relations = Vec::new();
    let mut chains = Chains::default();
    let (key, entry) = match map {
        "operations" => {
            let op = crate::validate::identified(&proof, name, path)?;
            let keys = op
                .bindings()
                .into_iter()
                .map(|b| Json::string(b.key()))
                .collect();
            relations.push(("bindingKeys", Json::Array(keys)));
            (op.key().to_owned(), None)
        }
        "sources" => (name.into(), Some(Entry::Source(name))),
        "bindings" => (name.into(), Some(Entry::Binding(name))),
        "dependencies" => {
            let dep = proof.dependency(name).ok_or_else(missing)?;
            let bindings = dep
                .operation()
                .bindings()
                .into_iter()
                .map(|b| {
                    Json::Line(vec![
                        ("key", Json::string(b.key())),
                        (
                            "meetsKinds",
                            Json::Bool(dep.accepts_kind(&b.source().kind())),
                        ),
                    ])
                })
                .collect();
            relations.push(("bindings", Json::Array(bindings)));
            (name.into(), Some(Entry::Dependency(name)))
        }
        "schemas" => (name.into(), None),
        _ => return Err(missing()),
    };
    let authored = proof
        .value()
        .get(map)
        .and_then(|v| v.get(&key))
        .ok_or_else(missing)?;
    if raw && !m.get_flag("effective") {
        output::result(authored.text().as_bytes(), warnings)?;
        return Ok(Status::Done);
    }
    let selected = if map == "schemas" {
        authored.to_owned()
    } else {
        let chain = proof
            .native_chain(entry.unwrap_or(Entry::Operation(&key)))
            .ok_or_else(missing)?;
        chains.add(&format!("{map}/{key}"), &chain);
        chain.sites().last().ok_or_else(missing)?.1.clone()
    };
    if raw {
        fields.extend([
            ("map", Json::string(map)),
            ("key", Json::string(key)),
            ("authored", Json::Exact(authored.to_owned())),
            ("selected", Json::Exact(selected)),
            ("chains", Json::Array(chains.rows)),
            ("chainsTruncated", Json::Bool(chains.truncated)),
        ]);
        fields.extend(relations);
        json::draft_report(fields, warnings)?;
    } else {
        let mut out = output::stdout();
        writeln!(out, "{map}/{} ({label})", text::visible(&key))?;
        for line in chains.lines {
            writeln!(out, "{}", text::visible(&line))?
        }
        if chains.truncated {
            writeln!(out, "Additional diagnostics omitted")?
        }
        for (field, value) in relations {
            writeln!(out, "{field}  {}", text::visible(&value.compact()))?;
        }
        writeln!(out, "{}", text::visible(&selected.text()))?;
    }
    Ok(Status::Done)
}
