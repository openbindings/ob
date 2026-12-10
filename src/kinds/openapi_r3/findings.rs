use super::{
    description::{METHODS, bundle, curated_pull_note, embedded, shell_variable},
    explanation::embedding_hint,
};
use crate::kinds::{FindingExplanation, SourceFinding, SourceHints, SourceNote};
use crate::text;
use openbindings::{JsonRef, JsonValue};
use openbindings_source_pull::PullReport;
use std::collections::BTreeSet;

fn source_remedy(remedy: Option<JsonRef<'_>>, hints: &dyn SourceHints) -> Option<String> {
    let remedy = remedy?;
    let target = remedy.get("target")?.as_str()?;
    let show = hints.show_source();
    let target = text::visible(target);
    Some(match remedy.get("kind")?.as_str()? {
        "description" => super::explanation::description_remedy(&target, show.as_deref()),
        "sourceData" => {
            super::explanation::source_data_remedy(Some(hints.source()), &target, show.as_deref())
        }
        "obiDocument" => format!(
            "correct {} in the OBI document",
            super::explanation::target_path(&target)
        ),
        "bindingData" => format!(
            "correct {} in the offered binding data. {}",
            super::explanation::target_path(&target),
            hints.check()
        ),
        "context" => format!(
            "supply context member {target} with {}",
            hints.set_context()
        ),
        "resource" => format!(
            "ask the publisher to supply {} or provide a bundled description with --from",
            text::public_url(&target)
        ),
        "implementationLimit" => {
            format!("reduce the description to stay within ob's fixed OpenAPI limit {target}")
        }
        "implementation" => format!("use a source description ob can process without {target}"),
        "ruledLimit" => format!("keep the source within OpenBindings rule {target}"),
        _ => return None,
    })
}

pub(super) fn explain(
    finding: SourceFinding<'_>,
    data: Option<JsonRef<'_>>,
    hints: &dyn SourceHints,
) -> FindingExplanation {
    let mut explained = FindingExplanation::default();
    let location = data.and_then(|d| d.get("location")?.as_str());
    let url = location.filter(|url| text::is_url(url));
    match finding {
        SourceFinding::KeptObservation(entry) => {
            if entry.reason_code().and_then(|code| code.as_str())
                == Some("openbindings.openapi.output-adapted")
                && let Some(cause) = entry.message().and_then(|message| {
                    message.as_str()?.strip_suffix(
                        " Review the mapped failure values and record a keep for this binding.",
                    )
                })
            {
                explained.sentence = Some(format!(
                    "{cause} The keep records the pull's observation for later checks."
                ));
            }
        }
        SourceFinding::Check {
            code,
            message,
            remedy,
        } => match code {
            "openbindings.openapi.target-absent" => {
                explained.target_absent = true;
                explained.hints.push(hints.check());
            }
            "openbindings.openapi.adaptation-unimplemented" => {
                explained.unusable_binding = Some(message.to_owned());
            }
            "openbindings.openapi.document-retrieval-unimplemented" => {
                if let Some(url) = url {
                    let public = text::public_url(url);
                    if public != url {
                        let quoted =
                            |value: &str| serde_json::to_string(value).expect("JSON string");
                        explained.sentence = Some(message.replace(&quoted(url), &quoted(&public)));
                    }
                    explained
                        .hints
                        .push(embedding_hint(&text::hint_url(url), |opts| {
                            hints.retry_add(opts)
                        }));
                }
            }
            _ => explained.hints.extend(source_remedy(remedy, hints)),
        },
        SourceFinding::Loss {
            code: "openbindings.openapi.operation-id-not-used",
            ..
        } => {
            explained.sentence = Some("use a key other than the operationId".into());
        }
        SourceFinding::Loss {
            code: "openbindings.openapi.form-member-octets",
            ..
        } => {
            explained.sentence = Some("have form members that take canonical Base64".into());
        }
        SourceFinding::Loss {
            code: "openbindings.openapi.relative-server-url",
            message,
        } => {
            // This loss quotes the server as JSON. It has no separate URL member.
            let server = message.strip_prefix("The server URL ").and_then(|rest| {
                serde_json::Deserializer::from_str(rest)
                    .into_iter::<String>()
                    .next()?
                    .ok()
            });
            if let Some(server) = server {
                let base = format!(
                    "https://{}",
                    server.split(['?', '#']).next().unwrap_or(&server)
                );
                let example = serde_json::json!({"server":{"baseUrl":base}});
                explained.hints.push(format!("if the URL lacks its scheme, store the service's base URL, for example {example}, with {}", hints.set_context()));
            }
        }
        SourceFinding::Loss { .. } => {}
        SourceFinding::BindingNotice(notice) => {
            if notice.code().as_str() == Some("openbindings.openapi.response-media-unmatched") {
                explained.unusable_binding = notice.message().as_str().map(str::to_owned);
            }
        }
        SourceFinding::Omission(loss) => match loss.reason_code().as_str() {
            Some("openbindings.openapi.operation-description-unavailable") => {
                explained.omission_at = loss.details().and_then(|d| {
                    let pointer = d.get("declaration")?.as_str()?;
                    let resource = |raw: &str| {
                        let file = raw.split(['?', '#']).next()?;
                        (!file.is_empty()).then(|| text::public_url(file).into_owned())
                    };
                    let file = data.and_then(|data| {
                        let doc = data.get("document")?;
                        if doc.as_str().is_some() {
                            let parsed = embedded(data)?;
                            resource(parsed.root().pointer(pointer).ok()?.as_str()?)
                        } else {
                            resource(doc.at(pointer)?.as_str()?)
                        }
                    });
                    Some(match file {
                        Some(file) => format!("{pointer} (refers to {file})"),
                        None => pointer.to_owned(),
                    })
                });
            }
            Some("openbindings.openapi.webhook-excluded") => {
                if let Some(name) = loss.details().and_then(webhook_name) {
                    explained.sentence = Some("A webhook describes requests the API makes, which are not targets of the kind.".into());
                    explained.omission_label = Some(name);
                }
            }
            Some("openbindings.openapi.form-content-type-unusable")
                if loss
                    .details()
                    .and_then(|details| details.get("partMediaRequired")?.as_bool())
                    == Some(true) =>
            {
                let check = hints.pull(" --check");
                let apply = hints.pull(" --apply='bindings/<key>'");
                explained.hints.push(format!(
                    "in your editor, write the operation and a binding naming its path, method and a matching concrete partMedia for the member. {check} proposes the input and output the description supplies. {apply} writes the proposal"
                ));
            }
            Some("openbindings.openapi.binding-key-occupied") => {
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
            _ => explained.hints.extend(source_remedy(
                loss.details().as_ref().and_then(|d| d.get("remedy")),
                hints,
            )),
        },
        SourceFinding::UnmatchedBinding { key } => {
            explained.hints.push(format!("if the target moved, edit the path and method in the data of bindings/{} to name its new target, keeping its input mapping and public operation, then run {}", text::visible(key), hints.pull(" --check")));
        }
        SourceFinding::ReAdd { check } => {
            if data.and_then(|d| d.get("document")).is_some()
                && let Some(mut hint) = readd(
                    location,
                    if check { Readd::Check } else { Readd::Refresh },
                    &|options| hints.readd(options),
                    hints.readd_note(),
                )
            {
                if !check {
                    hint.push_str(&curated_pull_note(|opts| hints.pull(opts)));
                }
                explained.hints.push(hint);
            }
        }
        SourceFinding::Pull { report, can_add } => {
            explained.counted_binding_notice = Some("openbindings.openapi.wildcard-response-json");
            explained.preserved_binding_notice = Some("openbindings.openapi.deprecated-operation");
            explained.ambiguous_schemas = report
                .existing()
                .into_iter()
                .flatten()
                .filter_map(|entry| {
                    if entry.reason_code()?.as_str()?
                        != "openbindings.openapi.schema-reference-ambiguous"
                    {
                        return None;
                    }
                    let openbindings_source_pull::ExistingTarget::Schema(key) = entry.target()
                    else {
                        return None;
                    };
                    key.as_str().map(str::to_owned)
                })
                .collect();
            let prior = bundle(location, |opts| hints.add(opts), |opts| hints.pull(opts));
            let prior_files = hints.prior_details(&prior);
            let mut files = unread(report, prior_files);
            if let Some(data) = data {
                files.extend(omitted_operation_resources(report, data));
            }
            let n = files.len();
            if n == 0 {
                return explained;
            }
            let count = format!("{n} file{}", if n == 1 { "" } else { "s" });
            explained.sentence = Some(format!(
                "the description refers to {count} ob was not given, so what {} is left out",
                if n == 1 { "it holds" } else { "they hold" }
            ));
            let bundle_location = url.filter(|_| can_add);
            let mut hint = bundle(
                bundle_location,
                |opts| hints.readd(opts),
                |opts| hints.pull(opts),
            );
            hint.push_str(hints.readd_note());
            if location == bundle_location && !prior_files.is_empty() {
                explained.replaces_hint = Some(prior);
            }
            explained.warning = Some(SourceNote {
                message: format!(
                    "{}: {count} the description refers to {} not given to ob",
                    text::visible(hints.source()),
                    if n == 1 { "was" } else { "were" }
                ),
                details: files.into_iter().collect(),
                hints: vec![
                    hint,
                    format!(
                        "ask the publisher to supply the missing files ({n} in all). See the resource list above"
                    ),
                ],
            });
        }
    }
    if let SourceFinding::Omission(loss) = finding
        && let Some(details) = loss.details()
    {
        match details.at("/remedy/kind").and_then(JsonRef::as_str) {
            Some("resource") => {
                if let Some(message) = loss.message().as_str() {
                    let (cause, _) = message
                        .rsplit_once(" Supply the resource at ")
                        .unwrap_or((message, ""));
                    explained.bundled_omission_cause = Some(cause.to_owned());
                }
            }
            Some("description") => {
                if let Some((cause, _)) = loss
                    .message()
                    .as_str()
                    .and_then(|message| message.rsplit_once(". Correct the description at "))
                {
                    explained.omission_group = Some(format!("{cause}."));
                }
            }
            _ => {}
        }
    }
    explained
}

fn omitted_operation_resources(report: &PullReport, data: JsonRef<'_>) -> Vec<String> {
    let Some(document) = data.get("document") else {
        return Vec::new();
    };
    let parsed = std::cell::LazyCell::new(|| embedded(data));
    let base = data
        .get("location")
        .and_then(|v| fluent_uri::Uri::parse(v.as_str()?).ok());
    let other_file = |raw: &str| {
        let reference = fluent_uri::UriRef::parse(raw).ok()?;
        let file = reference.strip_fragment();
        if file.as_str().is_empty() {
            return None;
        }
        if let Some(base) = &base {
            let target = file.resolve_against(base).ok()?;
            return (target != *base).then(|| text::public_url(target.as_str()).into_owned());
        }
        Some(text::public_url(file.as_str()).into_owned())
    };
    report
        .omitted()
        .into_iter()
        .flatten()
        .filter(|entry| {
            entry.status() == openbindings_source_pull::OmittedStatus::ImplementationUnsupported
        })
        .filter_map(|entry| {
            let details = entry.details()?;
            let target = details.get("target")?.as_str()?;
            let (path, method) = target.strip_prefix("/paths/")?.split_once('/')?;
            if path.is_empty() || !METHODS.contains(&method) {
                return None;
            }
            if document.as_str().is_some() {
                let operation = parsed.as_ref()?.root().pointer(target).ok()?;
                other_file(operation.get("$ref")?.as_str()?)
            } else {
                other_file(document.at(target)?.get("$ref")?.as_str()?)
            }
        })
        .collect()
}

fn webhook_name(details: JsonValue) -> Option<String> {
    let target = details.get("target")?.as_str()?;
    let name = target.strip_prefix("/webhooks/")?;
    if name.contains('/') {
        return None;
    }
    Some(name.replace("~1", "/").replace("~0", "~"))
}

pub(super) enum Readd {
    Check,
    Refresh,
    WithheldOutput,
}

pub(super) fn readd(
    location: Option<&str>,
    step: Readd,
    command: &dyn Fn(&str) -> String,
    note: &str,
) -> Option<String> {
    let check = !matches!(step, Readd::Refresh);
    let withheld = matches!(step, Readd::WithheldOutput);
    let option = if check { "--dry-run" } else { "--pull" };
    let add = |from: &str, base: &str| command(&format!(" --from {from}{base} --replace {option}"));
    let purpose = if check {
        "compare a newer copy of the description"
    } else {
        "refresh the embedded description"
    };
    let Some(url) = location.filter(|uri| text::is_url(uri)) else {
        return check.then(|| {
            let (base, setup) = match location {
                Some(uri) if text::public_url(uri) == uri => {
                    (format!(" --location {}", text::shell(uri)), "")
                }
                Some(_) => (
                    format!(" --location {}", shell_variable("LOCATION")),
                    "set LOCATION to the stored location, then ",
                ),
                None => (String::new(), ""),
            };
            let instruction = if withheld {
                let setup = if setup.is_empty() {
                    ""
                } else {
                    " Set LOCATION to the stored location first."
                };
                format!("Then {purpose} from its file with {option}.{setup}")
            } else {
                format!("to {purpose}, {setup}re-add it from its file with {option}:")
            };
            format!("{instruction}\n    {}{note}", add("'<file>'", &base))
        });
    };
    if text::public_url(url) != url {
        let from = shell_variable("DESCRIPTION_URL");
        let base = format!(" --location {}", shell_variable("LOCATION"));
        let instruction = if withheld {
            "Then set DESCRIPTION_URL to a fresh URL for the description and LOCATION to a URL without a query. Run the comparison with --dry-run."
        } else {
            "set DESCRIPTION_URL to a fresh URL for the description and LOCATION to a URL without a query, then run:"
        };
        return Some(format!("{instruction}\n    {}{note}", add(&from, &base)));
    }
    let url = text::shell(url);
    let base = format!(" --location {url}");
    let command = add(&url, &base);
    let file = add("'<file>'", &base);
    let instruction = if withheld {
        format!("Then {purpose} with {option}.")
    } else {
        format!("to {purpose} with {option}:")
    };
    Some(format!(
        "{instruction}\n    {command}\n    If you added a local copy, the location may hold a different description. Re-add the file instead:\n    {file}{note}"
    ))
}

fn unread(report: &PullReport, prior: &[String]) -> BTreeSet<String> {
    let mut files: BTreeSet<_> = prior.iter().cloned().collect();
    let path_items = std::cell::LazyCell::new(|| {
        report
            .omitted()
            .into_iter()
            .flatten()
            .filter_map(|entry| {
                if entry.reason_code().as_str()?
                    != "openbindings.openapi.path-item-resource-missing"
                {
                    return None;
                }
                let details = entry.details()?;
                Some(details.at("/remedy/target")?.as_str()?.to_owned())
            })
            .collect::<BTreeSet<_>>()
    });
    let mut collect = |details: Option<JsonValue>| {
        let Some(details) = details else { return };
        let resources = details
            .get("inventory")
            .and_then(|i| i.get("requiredResources"))
            .and_then(|r| r.elements());
        for uri in resources.into_iter().flatten().filter_map(|v| v.as_str()) {
            let resource = uri.split('#').next().unwrap_or(uri);
            let shown = if path_items.contains(resource) {
                text::visible(resource)
            } else {
                text::public_url(uri)
            };
            files.insert(shown.into_owned());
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
    files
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
        unread(&report, &[]).into_iter().collect::<Vec<_>>()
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
