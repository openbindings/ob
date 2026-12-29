use super::{
    description::{METHODS, References, bundle, curated_pull_note, embedded, shell_variable},
    explanation::embedding_hint,
};
use crate::kinds::{FindingExplanation, SourceFinding, SourceHints, SourceNote};
use crate::text;
use openbindings::{JsonRef, JsonValue};
use openbindings_source_pull::PullReport;
use std::borrow::Cow;
use std::collections::BTreeSet;

fn source_remedy(remedy: Option<JsonRef<'_>>, hints: &dyn SourceHints) -> Option<String> {
    let remedy = remedy?;
    let target = remedy.get("target")?.as_str()?;
    let show = hints.show_source();
    let shown = text::visible(&target);
    Some(match remedy.get("kind")?.as_str().as_deref()? {
        "description" => super::explanation::description_remedy(&shown, show.as_deref()),
        "sourceData" => {
            super::explanation::source_data_remedy(Some(hints.source()), &shown, show.as_deref())
        }
        "obiDocument" => format!(
            "correct {} in the OBI document",
            super::explanation::target_path(&shown)
        ),
        "bindingData" => format!(
            "correct {} in the offered binding data. {}",
            super::explanation::target_path(&shown),
            hints.check()
        ),
        "context" => format!("supply context member {shown} with {}", hints.set_context()),
        "resource" => format!(
            "ask the publisher to supply {} or provide a bundled description with --from",
            text::resource_url(&target)
        ),
        "implementationLimit" => {
            format!("reduce the description to stay within ob's fixed OpenAPI limit {shown}")
        }
        "implementation" => format!("use a source description ob can process without {shown}"),
        "ruledLimit" if target == "OA31-098" => super::explanation::QUERY_KEY_STEP.into(),
        "ruledLimit" => format!("keep the source within OpenBindings rule {shown}"),
        _ => return None,
    })
}

/// What to say of the types an open `media` can name, and one as an example.
/// The adapter's message for a form names the rule for forms.
fn media_choice(message: &str) -> (&'static str, &'static str) {
    if message.contains("(OA20-029)") {
        (
            ": multipart/form-data where the form has a file, and otherwise that or application/x-www-form-urlencoded",
            super::description::forms::MULTIPART,
        )
    } else {
        ("", "text/xml")
    }
}

pub(super) fn explain(
    finding: SourceFinding<'_>,
    data: Option<JsonRef<'_>>,
    hints: &dyn SourceHints,
) -> FindingExplanation {
    let mut explained = FindingExplanation::default();
    let stored_location = data.and_then(|d| d.get("location")?.as_str());
    let location = stored_location.as_deref();
    let url = location.filter(|url| text::is_url(url));
    match finding {
        SourceFinding::Check {
            code,
            message,
            remedy,
        } => match code {
            "openbindings.openapi.target-absent" => {
                explained.target_absent = true;
                explained.hints.push(hints.check());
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
            code: "openbindings.openapi.file-name-not-given",
            ..
        } => {
            explained.sentence = Some("send a file without its own name".into());
        }
        SourceFinding::Loss {
            code: "openbindings.openapi.part-header-required",
            ..
        } => {
            explained.sentence = Some("need a part header that their input does not give".into());
        }
        SourceFinding::Loss {
            code: "openbindings.openapi.part-header-not-given",
            ..
        } => {
            explained.sentence = Some("send a part without a header it can have".into());
        }
        SourceFinding::Loss {
            code: "openbindings.openapi.operation-reference-ignored",
            ..
        } => {
            explained.sentence =
                Some("leave out what the operation points to with a \"$ref\"".into());
            explained.hints.push("a parameter, body or login described only at that place is not part of a call; if a call needs it, ask the publisher to write it into the operation".into());
        }
        SourceFinding::Loss {
            code: "openbindings.openapi.response-given-whole",
            ..
        } => {
            explained.sentence = Some("give a sequence or event stream as one value".into());
        }
        SourceFinding::Loss {
            code: "openbindings.openapi.response-media-unlisted",
            ..
        } => {
            explained.sentence = Some("leave the output open".into());
        }
        SourceFinding::Loss {
            code: "openbindings.openapi.relative-server-url",
            message,
            ..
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
        SourceFinding::Loss {
            code:
                "openbindings.openapi.oauth-flow-unreadable"
                | "openbindings.openapi.openid-url-unreadable",
            ..
        } => {
            explained.shared_loss =
                Some("with a login whose sign-in the description does not say as it should".into());
        }
        // The binding is written, and a call that needs the type is refused until it has one.
        SourceFinding::Loss {
            members, message, ..
        } if members.contains("/media") => {
            let (choice, example) = media_choice(message);
            explained.hints.push(format!(
                "to send it, write media and the type the service expects in the binding's data, beside path and method{choice}, as in \"media\":\"{example}\". {} then proposes the input it needs, if any",
                hints.pull(" --check")
            ));
        }
        SourceFinding::Loss { .. } => {}
        SourceFinding::BindingNotice(notice) => {
            if notice.code().as_str().as_deref()
                == Some("openbindings.openapi.response-media-unmatched")
            {
                explained.unusable_binding = notice.message().as_str().map(Cow::into_owned);
            }
        }
        SourceFinding::Omission(loss) => match loss.reason_code().as_str().as_deref() {
            Some("openbindings.openapi.operation-description-unavailable") => {
                let mut elsewhere = false;
                explained.omission_at = loss.details().and_then(|d| {
                    let pointer = d.get("declaration")?.as_str()?;
                    let resource = |raw: &str| {
                        let file = text::resource_url(raw);
                        (!file.is_empty()).then(|| file.into_owned())
                    };
                    let file = data.and_then(|data| {
                        let doc = data.get("document")?;
                        if doc.as_str().is_some() {
                            let parsed = embedded(data)?;
                            resource(parsed.root().pointer(&pointer).ok()?.as_str()?)
                        } else {
                            resource(&doc.at(&pointer)?.as_str()?)
                        }
                    });
                    elsewhere = file.is_some();
                    Some(match file {
                        Some(file) => format!("{pointer} (refers to {file})"),
                        None => pointer.into_owned(),
                    })
                });
                // The files a description lacks have one hint for the whole pull.
                let details = loss.details();
                let remedy = details.as_ref().and_then(|d| d.get("remedy")).filter(|r| {
                    !elsewhere
                        && r.get("kind").and_then(JsonRef::as_str).as_deref() == Some("description")
                });
                explained.hints.extend(source_remedy(remedy, hints));
            }
            Some("openbindings.openapi.webhook-excluded") => {
                if let Some(name) = loss.details().and_then(webhook_name) {
                    explained.sentence = Some("A webhook describes requests the API makes, which are not targets of the kind.".into());
                    explained.omission_label = Some(name);
                }
            }
            Some("openbindings.openapi.form-content-type-unusable")
                if loss.details().is_some_and(|details| {
                    details
                        .at("/remedy/kind")
                        .and_then(JsonRef::as_str)
                        .as_deref()
                        == Some("bindingData")
                }) =>
            {
                let check = hints.pull(" --check");
                let apply = hints.pull(" --apply='bindings/<key>'");
                explained.hints.push(format!(
                    "in your editor, write the operation and a binding naming its path, its method or additionalMethod, and in partMedia one concrete type for each member whose contentType is only a list or range. {check} proposes the input and output the description supplies. {apply} writes the proposal"
                ));
            }
            // The type is the author's to choose, in a binding the pull does not write.
            Some("openbindings.openapi.request-media-unchosen")
                if loss.details().is_some_and(|details| {
                    details
                        .at("/remedy/target")
                        .and_then(JsonRef::as_str)
                        .as_deref()
                        == Some("/media")
                }) =>
            {
                let check = hints.pull(" --check");
                let apply = hints.pull(" --apply='bindings/<key>'");
                let (choice, example) = media_choice(&loss.message().as_str().unwrap_or_default());
                explained.hints.push(format!(
                    "in your editor, write the operation and a binding whose data names its path, its method or additionalMethod, and in media the type the service expects{choice}, as in {{\"path\":\"/items\",\"method\":\"post\",\"media\":\"{example}\"}}. {check} proposes the input and output the description supplies. {apply} writes the proposal"
                ));
            }
            Some("openbindings.openapi.binding-key-occupied") => {
                let details = loss.details();
                let stored = details.as_ref().and_then(|d| d.get("binding")?.as_str());
                let binding = stored.as_deref().map(text::visible);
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
            explained.counted_binding_notices = &[
                "openbindings.openapi.wildcard-request-json",
                "openbindings.openapi.wildcard-response-json",
            ];
            explained.obsolete_binding_notices = &[
                "openbindings.openapi.response-media-unmatched",
                "openbindings.openapi.request-media-excluded",
                "openbindings.openapi.output-header-unexposed",
            ];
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
                    key.as_str().map(Cow::into_owned)
                })
                .collect();
            let prior = bundle(location, |opts| hints.add(opts), |opts| hints.pull(opts));
            let prior_files = hints.prior_details(&prior);
            let mut files = unread(report);
            if let Some(data) = data {
                files.extend(omitted_operation_resources(report, data));
                if !prior_files.is_empty()
                    && let Some(description) = embedded(data)
                {
                    files.extend(References::read(&description).files);
                }
            }
            let n = files.len();
            if n == 0 {
                // An exhaustive inventory can still omit an operation whose
                // response or other required declaration could not be read.
                if report.exhaustive()
                    && report.omitted().into_iter().flatten().any(|loss| {
                        loss.reason_code().as_str().as_deref()
                            == Some("openbindings.openapi.operation-description-unavailable")
                    })
                {
                    explained.sentence =
                        Some("some operation declarations could not be read".into());
                }
                let details = report.limitation().and_then(|l| l.details());
                let remedy = details.as_ref().and_then(|d| d.get("remedy"));
                explained.hints.extend(source_remedy(remedy, hints));
                return explained;
            }
            let count = format!("{n} file{}", if n == 1 { "" } else { "s" });
            explained.sentence = Some(format!(
                "the description refers to {count} ob was not given, so what {} is left out",
                if n == 1 { "it holds" } else { "they hold" }
            ));
            let bundle_location = location.filter(|_| can_add);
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
                        "ask the publisher for a bundled description with the files ob needs ({n} in all)"
                    ),
                ],
            });
        }
    }
    if let SourceFinding::Omission(loss) = finding {
        explained.omission_at_fault = !declared_right(loss);
    }
    if let SourceFinding::Omission(loss) = finding
        && let Some(details) = loss.details()
    {
        match details
            .at("/remedy/kind")
            .and_then(JsonRef::as_str)
            .as_deref()
        {
            Some("resource") => {
                if let Some(message) = loss.message().as_str().as_deref() {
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
                    .as_deref()
                    .and_then(|message| message.rsplit_once(". Correct the description at "))
                {
                    let cause = format!("{cause}.");
                    // There is nothing to correct in a declaration that is right. A form
                    // body that admits no object, or no array of parts, was read, but no
                    // call can send it.
                    if !explained.omission_at_fault
                        && !matches!(
                            loss.reason_code().as_str().as_deref(),
                            Some(
                                "openbindings.openapi.form-body-non-object"
                                    | "openbindings.openapi.form-body-non-array"
                            )
                        )
                    {
                        explained.hints.clear();
                        explained.omission_cause = Some(cause.clone());
                    }
                    explained.omission_group = Some(cause);
                }
            }
            _ => {}
        }
    }
    explained
}

/// Whether an excluded operation is declared as it should be, so that only calling it
/// is out of the kind's reach. A code this does not know counts as a fault, which keeps
/// a binding rather than losing it.
fn declared_right(loss: &openbindings_source_pull::OmittedEntry) -> bool {
    let details = loss.details();
    let class = details.as_ref().and_then(|d| d.get("class")?.as_str());
    let code = loss.reason_code().as_str();
    let code = code
        .as_deref()
        .and_then(|code| code.strip_prefix("openbindings.openapi."));
    match (code.unwrap_or_default(), class.as_deref()) {
        (_, Some("excluded")) => true,
        // Its own URL is broken.
        ("server-url-unusable", _) => false,
        (_, Some("cannotBeSent")) => true,
        (
            "webhook-excluded"
            | "security-scheme-excluded"
            | "header-parameter-unusable"
            | "cookie-parameter-unusable"
            | "deep-object-shape-unusable"
            | "required-style-value-unsendable"
            | "request-charset-unsendable"
            | "request-representation-excluded"
            | "form-body-non-object"
            | "form-body-non-array",
            _,
        ) => true,
        _ => false,
    }
}

fn omitted_operation_resources(report: &PullReport, data: JsonRef<'_>) -> Vec<String> {
    let Some(document) = data.get("document") else {
        return Vec::new();
    };
    let parsed = std::cell::LazyCell::new(|| embedded(data));
    let location = data.get("location").and_then(JsonRef::as_str);
    let base = location
        .as_deref()
        .and_then(|v| fluent_uri::Uri::parse(v).ok());
    let other_file = |raw: &str| {
        let reference = fluent_uri::UriRef::parse(raw).ok()?;
        let file = reference.strip_fragment();
        if file.as_str().is_empty() {
            return None;
        }
        if let Some(base) = &base {
            let target = file.resolve_against(base).ok()?;
            return (target != *base).then(|| target.as_str().to_owned());
        }
        Some(file.as_str().to_owned())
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
                let operation = parsed.as_ref()?.root().pointer(&target).ok()?;
                other_file(operation.get("$ref")?.as_str()?)
            } else {
                other_file(&document.at(&target)?.get("$ref")?.as_str()?)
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
}

pub(super) fn readd(
    location: Option<&str>,
    step: Readd,
    command: &dyn Fn(&str) -> String,
    note: &str,
) -> Option<String> {
    let check = !matches!(step, Readd::Refresh);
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
            let instruction =
                format!("to {purpose}, {setup}re-add it from its file with {option}:");
            format!("{instruction}\n    {}{note}", add("'<file>'", &base))
        });
    };
    if text::public_url(url) != url {
        let from = shell_variable("DESCRIPTION_URL");
        let base = format!(" --location {}", shell_variable("LOCATION"));
        let instruction = "set DESCRIPTION_URL to a fresh URL for the description and LOCATION to a URL without a query, then run:";
        return Some(format!("{instruction}\n    {}{note}", add(&from, &base)));
    }
    let url = text::shell(url);
    let base = format!(" --location {url}");
    let command = add(&url, &base);
    let file = add("'<file>'", &base);
    let instruction = format!("to {purpose} with {option}:");
    Some(format!(
        "{instruction}\n    {command}\n    If you added a local copy, the location may hold a different description. Re-add the file instead:\n    {file}{note}"
    ))
}

fn unread(report: &PullReport) -> BTreeSet<String> {
    let mut files = BTreeSet::new();
    let mut collect = |details: Option<JsonValue>| {
        let Some(details) = details else { return };
        let resources = details
            .get("inventory")
            .and_then(|i| i.get("requiredResources"))
            .and_then(|r| r.elements());
        for uri in resources.into_iter().flatten().filter_map(|v| v.as_str()) {
            files.insert(uri.split('#').next().unwrap_or(&uri).into());
        }
    };
    collect(
        report
            .limitation()
            .filter(|l| {
                l.code().as_str().as_deref() == Some("openbindings.openapi.inventory-incomplete")
            })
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
    if !report.exhaustive() {
        for entry in report.existing().into_iter().flatten() {
            for notice in entry.notices().into_iter().flatten() {
                collect(notice.details());
            }
        }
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
        unread(&report).into_iter().collect::<Vec<_>>()
    };
    assert_eq!(
        files(&report),
        [
            "other.json",
            "paths.json",
            "paths.json?secret=2",
            "schemas.json?secret=1"
        ]
    );
    // Message text remains prose even when it looks like the pinned adapter's link list.
    let loss = &mut report["added"][0]["lossy"][0];
    loss.as_object_mut().unwrap().remove("details");
    loss["message"] = json!(
        "Its references name resources this implementation was not given, and it fetches none (OA31-016, OA31-020): https://example.test/prose.json."
    );
    report["omitted"] = json!([]);
    assert_eq!(files(&report), ["paths.json"]);
}
