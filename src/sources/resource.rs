//! Public names for the resources an OpenAPI source could not read.
use super::{Error, Result};
use openbindings::{JsonLimits, JsonRef, JsonValue};
use openbindings_source_pull::PullReport;
use std::{borrow::Cow, ops::Range};

#[path = "../kinds/openapi_r3/description/resource.rs"]
mod rendering;
use rendering::public_uri;
pub(super) use rendering::{label, message};

/// Mask public finding fields, leaving the adapter's offered edits and
/// unrelated report members intact. A report without protected URIs keeps
/// its existing JSON storage.
pub(super) fn report(
    kind: &str,
    provider: Option<&crate::kinds::Provider>,
    report: PullReport,
) -> Result<PullReport> {
    if report.exhaustive()
        || !matches!(
            kind,
            openbindings_openapi::KIND_30 | openbindings_openapi::KIND_31
        )
        || provider.is_none_or(|provider| provider.origin() != "built-in")
    {
        return Ok(report);
    }
    let root = report.value().value().view();
    let mut edits = Vec::new();
    if let Some(limitation) = root.get("limitation") {
        finding(limitation, &mut edits);
    }
    for map in ["added", "existing", "omitted"] {
        for row in root
            .get(map)
            .and_then(JsonRef::elements)
            .into_iter()
            .flatten()
        {
            finding(row, &mut edits);
            for field in ["lossy", "notices"] {
                for notice in row
                    .get(field)
                    .and_then(JsonRef::elements)
                    .into_iter()
                    .flatten()
                {
                    finding(notice, &mut edits);
                }
            }
        }
    }
    if edits.is_empty() {
        return Ok(report);
    }
    edits.sort_unstable_by_key(|(span, _)| span.start);
    let root_offset = root.location().byte_offset;
    let mut output = String::with_capacity(root.text().len());
    let mut end = 0;
    for (span, replacement) in edits {
        output.push_str(&root.text()[end..span.start - root_offset]);
        output.push_str(&crate::json::quoted(&replacement));
        end = span.end - root_offset;
    }
    output.push_str(&root.text()[end..]);
    let error = || Error::refuse("cannot display the protected resource names in the pull report");
    // These edits only replace already-admitted strings. A mask can be
    // wider than the credential it covers.
    let mut limits = JsonLimits::default();
    limits.max_bytes = output.len();
    let json = JsonValue::parse_with_limits(output, limits).map_err(|_| error())?;
    PullReport::from_json(json).map_err(|_| error())
}

fn finding(row: JsonRef<'_>, edits: &mut Vec<(Range<usize>, String)>) {
    let Some(details) = row.get("details") else {
        return;
    };
    let resources = details
        .at("/inventory/requiredResources")
        .and_then(JsonRef::elements);
    let target = details
        .at("/remedy/target")
        .filter(|_| details.at("/remedy/kind").and_then(JsonRef::as_str) == Some("resource"));
    if resources.is_none() && target.is_none() {
        return;
    }
    for uri in resources.into_iter().flatten().chain(target) {
        edit(uri, public_uri, edits);
    }
    if let Some(value) = row.get("message") {
        edit(value, message, edits);
    }
}

fn edit(
    node: JsonRef<'_>,
    mask: impl FnOnce(&str) -> Cow<'_, str>,
    edits: &mut Vec<(Range<usize>, String)>,
) {
    if let Some(value) = node.as_str()
        && let Cow::Owned(shown) = mask(value)
    {
        let start = node.location().byte_offset;
        edits.push((start..start + node.text().len(), shown));
    }
}
