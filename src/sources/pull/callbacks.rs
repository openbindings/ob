//! Local composition using the service role attested by the author. The
//! puller need not receive dependencies and cannot authorize their addition.
use super::*;
use openbindings_openapi::{
    Cancellation, KIND_30, KIND_31, KIND_32, OpenApi,
    receivers::{Gap, Parent},
};
use sha2::{Digest, Sha256};

fn reason(gap: &Gap) -> &'static str {
    match gap {
        Gap::Reference => "unresolved contract reference",
        Gap::Parameters => "parameter mapping needs review",
        Gap::Media => "media mapping needs review",
        Gap::Schema => "cannot preserve all schema constraints",
        Gap::Responses => "response mapping needs review",
        Gap::Headers => "response headers need review",
    }
}

// These labels only suggest vacant names. A prior entry with that name is
// never proof of identity, even if the schemas happen to match. Never expose
// a source expression (possibly a secret-bearing URL) through a key.
fn digest(parts: &[&str]) -> String {
    let mut hash = Sha256::new();
    for part in parts {
        hash.update((part.len() as u64).to_be_bytes());
        hash.update(part.as_bytes());
    }
    format!("{:x}", hash.finalize())
}

pub(super) fn apply(
    row: &Row<'_>,
    original: &Document,
    plan: &mut Plan,
    result: &mut Finish,
    io: &mut Output,
    m: &ArgMatches,
    mut room: usize,
) -> Result<(bool, usize)> {
    if ![KIND_30, KIND_31, KIND_32].contains(&row.kind.as_str()) || row.pulled.is_none() {
        return Err(Error::usage(
            "--describe-service needs an OpenAPI 3.x source",
        ));
    }
    let source = entry(&plan.doc, m, &row.key)?;
    let data = row
        .data
        .as_ref()
        .ok_or_else(|| Error::refuse("missing service description"))?;
    if source
        .get("data")
        .is_none_or(|current| current.text() != data.text())
        || source.get("kind").and_then(JsonRef::as_str).as_deref() != Some(row.kind.as_str())
    {
        return Err(Error::refuse(
            "service source changed while pulling, review the new description",
        ));
    }
    let adapter = OpenApi::new(crate::kinds::openapi_options())
        .map_err(|_| Error::refuse("cannot initialize callback projection"))?;
    let offers = adapter
        .callback_offers(&row.kind, data, &Cancellation::default())
        .map_err(|_| Error::refuse("could not inspect callbacks with the local OpenAPI reader"))?;
    let mut names = HashSet::new();
    for (name, op) in entries(plan.doc.value().view(), "operations") {
        names.insert(name.to_owned());
        for a in op
            .get("aliases")
            .and_then(|v| v.elements())
            .into_iter()
            .flatten()
        {
            if let Some(alias) = a.as_str() {
                names.insert(alias.into_owned());
            }
        }
    }
    let mut used = entries(plan.doc.value().view(), "dependencies")
        .map(|(name, _)| name.to_owned())
        .collect::<HashSet<_>>();
    let prefix = prefix(source, &row.key)?.unwrap_or_default();
    // The destination carries no source linkage for a consumption point.
    // Preserve and disclose *all* preexisting points. Similar-looking labels
    // can prompt review but never establish an association or authorize edits.
    let existing = used.iter().cloned().collect::<BTreeSet<_>>();
    let mut edits = Vec::new();
    let mut reports = Vec::new();
    let mut complete = true;
    let mut receiver_uses = 0;
    // A selection is valid only for this destination and the same checked
    // parent edit. It is never a grant to invoke anything or reuse a name.
    let snapshot = digest(&[&original.value().text(), &plan.doc.value().text()]);
    let requested = arg(m, "callback-use");
    let mut matches = 0;
    for offer in offers.service_uses() {
        // Count the two repeated prefixed labels in the document, patch,
        // report and text, including escaping, before allocating them.
        reserve(
            &mut room,
            prefix.len().saturating_add(64).saturating_mul(48),
        )?;
        receiver_uses += 1;
        let method = &offers.inventory.methods[offer.method];
        let declaration = &offers.inventory.declarations[method.declaration];
        let Some(Parent::Path {
            path, method: verb, ..
        }) = &declaration.parent
        else {
            return Err(Error::refuse("ambiguous service role"));
        };
        let identity = digest(&[
            &row.key,
            &row.kind,
            path,
            verb,
            &declaration.name,
            method.expression.as_deref().unwrap_or_default(),
            &method.method,
        ]);
        let selection = digest(&[&snapshot, &identity]);
        if requested.is_some_and(|value| value != selection) {
            continue;
        }
        matches += 1;
        let tag = &identity[..16];
        let operation = format!("{prefix}receiveCallback_{tag}");
        let dependency = format!("{prefix}callback_{tag}");
        let state = match &offer.operation {
            Err(gap) => {
                complete = false;
                reason(gap)
            }
            Ok(_) if names.contains(&operation) || used.contains(&dependency) => {
                complete = false;
                "name already in use, both entries left alone"
            }
            Ok(value) => {
                names.insert(operation.clone());
                used.insert(dependency.clone());
                let point =
                    JsonValue::parse(serde_json::json!({"operation":operation}).to_string())
                        .map_err(|_| Error::refuse("cannot encode callback dependency"))?;
                edits.push((label("operations", &operation), Some(value.clone())));
                edits.push((label("dependencies", &dependency), Some(point)));
                if preview(m) {
                    "would add both entries"
                } else {
                    "added both entries"
                }
            }
        };
        let (Some(path_member), Some(expression_member)) =
            (declaration.path_member, method.expression_member)
        else {
            return Err(Error::refuse(
                "cannot locate callback in the source snapshot",
            ));
        };
        if preview(m) {
            writeln!(
                io.err(),
                "paths[{path_member}] {verb} callbacks[{}] expression[{expression_member}] {} (zero-based member positions after following references)",
                declaration.member,
                method.method
            )?;
            writeln!(io.err(), "callback selection {selection}")?;
        }
        reports.push(Json::Object(vec![
            ("selection", Json::string(&selection)),
            (
                "site",
                Json::Object(vec![
                    ("pathMember", Json::Number(path_member)),
                    ("parentMethod", Json::string(verb)),
                    ("callbackMember", Json::Number(declaration.member)),
                    (
                        "declarationResource",
                        Json::Number(declaration.site.resource),
                    ),
                    ("expressionMember", Json::Number(expression_member)),
                    (
                        "expressionResource",
                        Json::Number(method.path_item.resource),
                    ),
                    ("receiverMethod", Json::string(&method.method)),
                    ("receiverResource", Json::Number(method.site.resource)),
                ]),
            ),
            ("operation", Json::string(&operation)),
            ("dependency", Json::string(&dependency)),
            ("result", Json::string(state)),
        ]));
        writeln!(
            io.err(),
            "{} and {} — {state}",
            text::visible(&dependency),
            text::visible(&operation)
        )?;
    }
    if requested.is_some() && matches != 1 {
        return Err(Error::refuse(
            "no unique callback use in this document matches the selection. Preview the current service pull with --dry-run",
        ));
    }
    let other = offers.offers.len() - receiver_uses;
    let deferred = offers.inventory.deferred.len();
    if other != 0 {
        writeln!(
            io.err(),
            "{other} callback uses have another sender, left alone"
        )?;
    }
    if deferred != 0 {
        complete = false;
        writeln!(io.err(), "{deferred} receiver sites could not be resolved")?;
    }
    if !existing.is_empty() {
        // An omitted or retargeted interaction cannot establish removal or
        // replacement. The user may have supplied unrelated dependencies.
        writeln!(
            io.err(),
            "{} existing dependencies kept. No association with the current callback offers was verified. Review any earlier callback entries.",
            existing.len()
        )?;
        result
            .fields
            .push(("unverifiedDependencies", strings(&existing)));
    }
    let count = edits.len() / 2;
    if !edits.is_empty() {
        plan.ensure_maps(["operations".to_owned(), "dependencies".to_owned()])?;
        plan.batch(edits)?;
    }
    result
        .fields
        .push(("serviceCallbacks", Json::Array(reports)));
    Ok((complete, count))
}
