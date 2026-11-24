//! The data a pull writes against the kind's own schemas of it (choice 76).
//! Kind data is outside conformance, and the Source Puller does not promise
//! that what it returns satisfies the schemas the same provider describes the
//! kind with, so what they reject gets a warning, never a refusal. A schema
//! that is absent, or that gives no verdict, establishes nothing.
use super::*;
use std::cell::LazyCell;

/// The schemas of a kind's source data and binding data, as the provider
/// that pulled the source described the kind.
#[derive(Default)]
pub(super) struct Schemas {
    source: Option<JsonValue>,
    binding: Option<JsonValue>,
}
impl Schemas {
    pub fn of(kind: &KindDescription) -> Self {
        Self {
            source: kind.source_data(),
            binding: kind.binding_data(),
        }
    }
    /// What retaining them holds in memory.
    pub fn bytes(&self) -> usize {
        [&self.source, &self.binding]
            .into_iter()
            .flatten()
            .map(|schema| schema.text().len())
            .sum()
    }
}

/// Warn of each entry whose data the run wrote, or would write, and its
/// kind's schema rejects, in the order the report's rows give the entries.
/// `written` is the document the run writes.
pub(super) fn warn(
    rows: &[Row],
    written: &Document,
    loaded: &Loaded,
    m: &ArgMatches,
    notes: &mut report::Notes,
) {
    let verb = if flag(m, "dry-run") {
        "would write"
    } else {
        "wrote"
    };
    let prepare = |schema: &Option<JsonValue>| {
        let schema = schema.clone()?;
        crate::kind_data::prepare(schema).ok()
    };
    for row in rows {
        let Some(p) = &row.pulled else { continue };
        let binding = LazyCell::new(|| prepare(&p.schemas.binding));
        let source = LazyCell::new(|| prepare(&p.schemas.source));
        for label in entries(p) {
            let (noun, schema) = if label.starts_with("bindings/") {
                ("binding", binding.as_ref())
            } else {
                ("source", source.as_ref())
            };
            let data = written.value().at(&format!("/{label}/data"));
            let (Some(schema), Some(data)) = (schema, data) else {
                continue;
            };
            let rejected = crate::validate::rejected(schema, data);
            if rejected.is_empty() {
                continue;
            }
            let mut warning = Warning::new(format!(
                "{}: the pull {verb} {noun} data that fails {}'s schema",
                text::visible(label),
                text::visible(&row.kind)
            ));
            for (value, message) in rejected {
                let place = findings::Place::new(written.as_bytes(), &value.location());
                let pointer = place.pointer.as_ref().map_or_else(|| "/".into(), text::at);
                // No document holds the lines of a dry run's result.
                let within = if flag(m, "dry-run") {
                    String::new()
                } else {
                    let name = text::name(&loaded.name);
                    format!("{name}:{}:{}: ", place.line, place.column)
                };
                warning.detail(format!(
                    "{within}{} (at {pointer})",
                    text::visible(&message)
                ));
            }
            notes.warn(warning);
        }
    }
}
/// The entries the run wrote data to, as labels: each applied proposal that
/// carries data, then each added binding.
fn entries(p: &Pulled) -> impl Iterator<Item = &str> {
    let proposed = p.proposals.iter().filter(|q| {
        p.applied.contains(&q.label)
            && q.writes
                .iter()
                .any(|(path, value)| value.is_some() && *path == format!("/{}/data", q.label))
    });
    let added = std::iter::once(&p.additions).chain(p.after.iter().map(|a| &a.additions));
    proposed
        .map(|q| q.label.as_str())
        .chain(added.flat_map(Additions::bindings))
}
