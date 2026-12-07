use openbindings::Binding;
use openbindings_invocation::CancellationToken;
use openbindings_openapi::OpenApi;
use openbindings_source_pull::{ExistingTarget, PullOutcome, PullRequest, SourcePuller};
use std::collections::{BTreeMap, BTreeSet};

/// Use the puller's notices for this binding, so invocation names the
/// rule that actually left the parameter out of the projected input.
pub(super) fn omissions<T>(
    api: &OpenApi<T>,
    binding: &Binding,
    names: &BTreeSet<&str>,
    control: &CancellationToken,
) -> BTreeMap<String, String> {
    let mut omitted = BTreeMap::<String, String>::new();
    if let Some(input) = binding
        .value()
        .get("data")
        .and_then(|data| data.get("input"))
    {
        for location in ["path", "query", "header", "cookie"] {
            for slot in input
                .get(location)
                .and_then(|slots| slots.members())
                .into_iter()
                .flatten()
            {
                if let Some(name) = slot.name.as_str()
                    && slot.value.get("const").is_some()
                {
                    for supplied in names.iter().filter(|&&supplied| {
                        supplied == name
                            || (location == "header" && supplied.eq_ignore_ascii_case(name))
                    }) {
                        let parameter = crate::text::quoted(name);
                        add(
                            &mut omitted,
                            supplied,
                            &format!(
                                "The binding sends the {location} parameter {parameter} as a constant. The operation's input leaves it out."
                            ),
                        );
                    }
                }
            }
        }
    }
    if may_have_omitted(binding, names) == Some(false) {
        return omitted;
    }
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
        add(&mut omitted, name, message);
    }
    omitted
}

/// Only an optional parameter declared by this operation can have a
/// parameter-not-sendable notice. If the target cannot be inspected,
/// let the puller match the existing binding as usual.
fn may_have_omitted(binding: &Binding, names: &BTreeSet<&str>) -> Option<bool> {
    let data = binding.data()?;
    let path = data.get("path")?.as_str()?;
    let method = dynamic_openapi_client::inspect::Method::parse(data.get("method")?.as_str()?)?;
    let source = binding.source();
    let document = super::description::embedded(source.value().get("data")?)?;
    let operation = document.operation(path, method).ok()?.describe().ok()?;
    Some(
        operation
            .parameters
            .iter()
            .any(|p| !p.required() && names.contains(p.name())),
    )
}

fn add(omitted: &mut BTreeMap<String, String>, name: &str, message: &str) {
    omitted
        .entry(name.to_owned())
        .and_modify(|words| {
            words.push(' ');
            words.push_str(message);
        })
        .or_insert_with(|| message.to_owned());
}
