//! The schemas a pull leaves with no references (choice 78, STYLE S5). Pull
//! keeps no memory of names, so after an author renames a schema, a proposal
//! that follows the source points the references back at the source's name:
//! the document still conforms, and the renamed schema is left unused.
use super::*;
use std::collections::{BTreeMap, BTreeSet};

/// Warn of each named schema that had a reference in `before` and, the
/// proposals of the run applied, has none in `after`, with the proposals that
/// took them and what those name in its place. Where either document's
/// references are not all known, no schema is said to have none.
pub(super) fn warn(
    before: &Document,
    after: &Document,
    rows: &[Row],
    m: &ArgMatches,
    notes: &mut report::Notes,
) {
    let pulls = rows.iter().filter_map(|row| row.pulled.as_ref());
    let applied: Vec<&ProposalEdit> = pulls
        .flat_map(|p| {
            let proposals = p.proposals.iter();
            proposals.filter(|q| p.applied.contains(&q.label))
        })
        .collect();
    if applied.is_empty() {
        return;
    }
    let (Some(held), Some(left)) = (sites(before), sites(after)) else {
        return;
    };
    // Each schema left with none, by the sites that referred to it.
    let referenced: BTreeSet<&str> = left.values().map(String::as_str).collect();
    let mut lost: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for (site, key) in &held {
        if !referenced.contains(key.as_str()) {
            lost.entry(key).or_default().push(site);
        }
    }
    // The applied proposals that write each place, in the report's order.
    let mut writers: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (index, proposal) in applied.iter().enumerate() {
        for (place, _) in &proposal.writes {
            writers.entry(place).or_default().push(index);
        }
    }
    let (has, as_written) = if flag(m, "dry-run") {
        ("would have", "as proposed")
    } else {
        ("has", "as applied")
    };
    for (key, _) in entries(before.value().view(), "schemas") {
        let Some(sites) = lost.get(key) else { continue };
        // The proposals that took its references, and whether each refers to
        // another schema there; and those schemas.
        let mut took: BTreeMap<usize, bool> = BTreeMap::new();
        let mut instead = Vec::new();
        for site in sites {
            let to = left.get(*site);
            for index in writers.get(place(site)).into_iter().flatten() {
                *took.entry(*index).or_default() |= to.is_some();
            }
            if let Some(to) = to {
                add(&mut instead, format!("schemas/{to}"));
            }
        }
        let mut entries = Vec::new();
        for index in took.keys() {
            add(&mut entries, applied[*index].label.clone());
        }
        let mut warning = format!("schemas/{key} {has} no references left");
        if !entries.is_empty() {
            let by = report::few(&entries);
            let s = if entries.len() == 1 { "s" } else { "" };
            warning.push_str(&if took.values().all(|moved| *moved) {
                let instead = report::few(&instead);
                format!(": {by}, {as_written}, name{s} {instead}")
            } else {
                format!(": {by}, {as_written}, no longer name{s} it")
            });
        }
        notes.warn(warning);
    }
}
fn add(list: &mut Vec<String>, item: String) {
    if !list.contains(&item) {
        list.push(item);
    }
}
/// Each reference that reaches a named schema, as ob show counts them: where
/// it is, and the schema's key.
fn sites(doc: &Document) -> Option<BTreeMap<String, String>> {
    let (references, uncounted) = crate::schema::known_references(doc);
    if uncounted.is_some() {
        return None;
    }
    let reached = references.iter().filter_map(|reference| {
        let key = crate::schema::reached(reference)?;
        Some((reference.location.pointer.as_str()?.to_owned(), key))
    });
    Some(reached.collect())
}
/// The place a proposal would write to change the schema a site is in: a
/// `schemas` entry, or an operation's input or output.
fn place(site: &str) -> &str {
    let segments = if site.starts_with("/schemas/") { 3 } else { 4 };
    let end = site.match_indices('/').nth(segments - 1);
    &site[..end.map_or(site.len(), |(at, _)| at)]
}
