use openbindings::Binding;
use openbindings_invocation::CancellationToken;
use openbindings_openapi::OpenApi;
use openbindings_source_pull::{ExistingTarget, PullOutcome, PullRequest, SourcePuller};
use std::collections::BTreeMap;

/// Use the puller's notices for this binding, so invocation names the
/// rule that actually left the parameter out of the projected input.
pub(super) fn omissions<T>(
    api: &OpenApi<T>,
    binding: &Binding,
    control: &CancellationToken,
) -> BTreeMap<String, String> {
    let mut omitted = BTreeMap::<String, String>::new();
    let request = PullRequest::new(binding.document().clone(), binding.source_key());
    let Ok(PullOutcome::Pulled(pull)) = api
        .handle_pull_source(request, control.clone())
        .into_inner()
    else {
        return omitted;
    };
    let Some(entry) = pull.report().existing().into_iter().flatten().find(|e|
        matches!(e.target(), ExistingTarget::Binding(key) if key.as_str() == Some(binding.key()))
    ) else {
        return omitted;
    };
    for notice in entry.notices().into_iter().flatten() {
        if notice.code().as_str() != Some("openbindings.openapi.parameter-not-sendable") {
            continue;
        }
        let Some(details) = notice.details() else {
            continue;
        };
        let (Some(name), Some(message)) = (
            details.get("name").and_then(|name| name.as_str()),
            notice.message().as_str(),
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
