use openbindings::Binding;
use openbindings_invocation::CancellationToken;
use openbindings_openapi::OpenApi;
use openbindings_source_pull::{PullOutcome, PullRequest, SourcePuller};
use std::collections::BTreeMap;

/// Use the puller's omissions for this target, so invocation names the
/// rule that actually left the parameter out of the projected input.
pub(super) fn omissions<T>(
    api: &OpenApi<T>,
    binding: &Binding,
    control: &CancellationToken,
) -> BTreeMap<String, String> {
    let mut omitted = BTreeMap::<String, String>::new();
    let Some((path, method)) = binding.data().and_then(|data| {
        Some((
            data.get("path")?
                .as_str()?
                .replace('~', "~0")
                .replace('/', "~1"),
            data.get("method")?.as_str()?.to_ascii_lowercase(),
        ))
    }) else {
        return omitted;
    };
    let target = format!("/paths/{path}/{method}");
    let request = PullRequest::new(binding.document().clone(), binding.source_key());
    let Ok(PullOutcome::Pulled(pull)) = api
        .handle_pull_source(request, control.clone())
        .into_inner()
    else {
        return omitted;
    };
    for entry in pull.report().omitted().into_iter().flatten() {
        if entry.reason_code().as_str() != Some("openbindings.openapi.parameter-not-sendable") {
            continue;
        }
        let Some(details) = entry.details() else {
            continue;
        };
        if details.get("target").and_then(|target| target.as_str()) != Some(&target) {
            continue;
        }
        let (Some(name), Some(message)) = (
            details.get("name").and_then(|name| name.as_str()),
            entry.message().as_str(),
        ) else {
            continue;
        };
        omitted
            .entry(name.to_owned())
            .and_modify(|words| {
                words.push(' ');
                words.push_str(message);
            })
            .or_insert_with(|| message.to_owned());
    }
    omitted
}
