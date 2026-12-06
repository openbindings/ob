use super::{
    description::{bundle, shell_variable},
    explanation::embedding_hint,
};
use crate::kinds::{FindingExplanation, SourceFinding, SourceHints, SourceNote};
use crate::text;
use openbindings::{JsonRef, JsonValue};
use openbindings_source_pull::PullReport;
use std::collections::BTreeSet;

pub(super) fn explain(
    finding: SourceFinding<'_>,
    data: Option<JsonRef<'_>>,
    hints: &dyn SourceHints,
) -> FindingExplanation {
    let mut explained = FindingExplanation::default();
    let location = data.and_then(|d| d.get("location")?.as_str());
    let url = location.filter(|url| text::is_url(url));
    match finding {
        SourceFinding::Check { code, .. } => match code {
            "openbindings.openapi.target-absent" => {
                explained.target_absent = true;
                explained.hints.push(hints.check());
            }
            "openbindings.openapi.document-retrieval-unimplemented" => {
                if let Some(url) = url {
                    explained
                        .hints
                        .push(embedding_hint(&text::hint_url(url), |opts| {
                            hints.retry_add(opts)
                        }));
                }
            }
            _ => {}
        },
        SourceFinding::Loss {
            code: "openbindings.openapi.operation-id-not-used",
            bindings,
        } => {
            explained.sentence = Some(format!(
                "{bindings} bindings use a key other than the operationId"
            ));
        }
        SourceFinding::Loss { .. } => {}
        SourceFinding::Omission(loss) => {
            if loss.reason_code().as_str() == Some("openbindings.openapi.binding-key-occupied") {
                let details = loss.details();
                let binding = details
                    .as_ref()
                    .and_then(|d| d.get("binding")?.as_str())
                    .map(text::visible);
                let binding = binding.as_deref().unwrap_or("the existing binding");
                let command = hints.pull(" --prefix '<prefix>'");
                explained.hints.push(format!(
                    "rename {binding} in your editor and pull again, or use --prefix to give the new binding its own key:\n    {command}"
                ));
            }
        }
        SourceFinding::ReAdd { check, from } => {
            if data.and_then(|d| d.get("document")).is_some() {
                explained.hints.extend(readd(location, from, check, hints));
            }
        }
        SourceFinding::Pull { report, can_add } => {
            let prior = bundle(location, |opts| hints.add(opts));
            let files = unread(report, hints.prior_details(&prior));
            let n = files.len();
            if n == 0 {
                return explained;
            }
            let count = format!("{n} file{}", if n == 1 { "" } else { "s" });
            explained.sentence = Some(format!(
                "the description refers to {count} ob was not given, so what {} is left out",
                if n == 1 { "it holds" } else { "they hold" }
            ));
            let hint = bundle(url.filter(|_| can_add), |opts| hints.add(opts));
            if prior == hint && !hints.prior_details(&prior).is_empty() {
                explained.replaces_hint = Some(prior);
            }
            explained.warning = Some(SourceNote {
                message: format!(
                    "{}: {count} the description refers to {} not given to ob",
                    text::visible(hints.source()),
                    if n == 1 { "was" } else { "were" }
                ),
                details: files,
                hints: vec![hint],
            });
        }
    }
    explained
}

fn readd(
    location: Option<&str>,
    from: Option<&str>,
    check: bool,
    hints: &dyn SourceHints,
) -> Option<String> {
    let option = if check { "--dry-run" } else { "--pull" };
    let add = |from: &str, location: &str| {
        hints.add(&format!(" --from {from}{location} --replace {option}"))
    };
    let purpose = if check {
        "compare a newer copy of the description"
    } else {
        "refresh the embedded description"
    };
    let Some(location) = location else {
        return check.then(|| {
            format!(
                "to {purpose}, re-add it from its file with {option}:\n    {}",
                add("'<file>'", "")
            )
        });
    };
    let public = text::public_url(location) == location;
    if from == Some("file") || !text::is_url(location) && from.is_none() {
        let located = text::is_url(location);
        if !check && !located {
            return None;
        }
        let (base, setup) = if public {
            (text::shell(location).into_owned(), "")
        } else {
            (
                shell_variable("LOCATION"),
                "set LOCATION to the stored location, then ",
            )
        };
        let caution = if located {
            "the location may hold a different description, such as the unbundled copy. To "
        } else {
            "to "
        };
        return Some(format!(
            "{caution}{purpose}, {setup}re-add it from its file with {option}:\n    {}",
            add("'<file>'", &format!(" --location {base}"))
        ));
    }

    let fetch = from.filter(|uri| text::is_url(uri) && text::public_url(uri) == *uri);
    let (url, base, setup) = match (fetch, public, from) {
        (Some(url), false, _) => {
            let url = text::shell(url).into_owned();
            (
                url.clone(),
                url,
                "the stored location holds a query. To use the original URL as the recorded location, run:\n    ",
            )
        }
        (Some(url), true, _) => (
            text::shell(url).into_owned(),
            text::shell(location).into_owned(),
            "",
        ),
        (None, true, Some("private-url")) => (
            shell_variable("DESCRIPTION_URL"),
            text::shell(location).into_owned(),
            "set DESCRIPTION_URL to the URL to read, then run:\n    ",
        ),
        (None, false, _) => (
            shell_variable("DESCRIPTION_URL"),
            shell_variable("LOCATION"),
            "set DESCRIPTION_URL to a fresh URL for the description and LOCATION to a URL without a query, then run:\n    ",
        ),
        (None, true, _) => {
            let url = text::shell(location).into_owned();
            (url.clone(), url, "")
        }
    };
    let command = add(&url, &format!(" --location {base}"));
    if !setup.is_empty() {
        return Some(format!("{setup}{command}"));
    }
    let caution = if from.is_none() {
        format!(
            "\n    If you added a local copy, the location may hold a different description. Re-add the file instead:\n    {}",
            add("'<file>'", &format!(" --location {base}"))
        )
    } else {
        String::new()
    };
    Some(format!(
        "to {purpose} with {option}:\n    {command}{caution}"
    ))
}

fn unread(report: &PullReport, prior: &[String]) -> Vec<String> {
    let mut files: BTreeSet<_> = prior.iter().cloned().collect();
    let mut collect = |details: Option<JsonValue>| {
        let Some(details) = details else { return };
        let resources = details
            .get("inventory")
            .and_then(|i| i.get("requiredResources"))
            .and_then(|r| r.elements());
        for uri in resources.into_iter().flatten().filter_map(|v| v.as_str()) {
            files.insert(text::public_url(uri).into_owned());
        }
    };
    collect(
        report
            .limitation()
            .filter(|l| l.code().as_str() == Some("openbindings.openapi.inventory-incomplete"))
            .and_then(|l| l.details()),
    );
    for entry in report.added() {
        for loss in entry.lossy().into_iter().flatten() {
            collect(loss.details());
        }
    }
    for entry in report.omitted().into_iter().flatten() {
        collect(entry.details());
    }
    files.into_iter().collect()
}

#[test]
fn a_pull_counts_required_resources_from_the_inventory_losses_and_omissions() {
    use serde_json::json;
    let inventory = |files: &[&str]| json!({"inventory":{"requiredResources":files}});
    let added = json!({"binding":"n.s","operation":"n","lossy":[{
        "reasonCode":"openbindings.openapi.schema-not-projected","message":"Output schema unavailable.",
        "details":inventory(&["schemas.json?secret=1#Output","paths.json#items"])
    }]});
    let omitted = json!({"status":"implementation-unsupported","item":"operations/missing",
        "reasonCode":"openbindings.openapi.operation-description-unavailable","message":"Missing path item.",
        "details":inventory(&["other.json","paths.json?secret=2#Item"])});
    let mut report = json!({"added":[added],"omitted":[omitted],"exhaustive":false,
        "existing":[{"binding":"b","status":"current"}],"limitation":{
        "code":"openbindings.openapi.inventory-incomplete","message":"Partial inventory.",
        "details":inventory(&["paths.json"])
    }});
    let files = |report: &serde_json::Value| {
        let report = PullReport::from_json(JsonValue::from_serializable(report).unwrap()).unwrap();
        unread(&report, &[])
    };
    assert_eq!(files(&report), ["other.json", "paths.json", "schemas.json"]);
    // Message text remains prose even when it looks like the pinned adapter's link list.
    let loss = &mut report["added"][0]["lossy"][0];
    loss.as_object_mut().unwrap().remove("details");
    loss["message"] = json!(
        "Its references name resources this implementation was not given, and it fetches none (OA31-016, OA31-020): https://example.test/prose.json."
    );
    report["omitted"] = json!([]);
    assert_eq!(files(&report), ["paths.json"]);
}
