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
    pointers: &BTreeSet<&str>,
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
                    let pointer = member_pointer(name);
                    for supplied in pointers.iter().filter(|&&supplied| {
                        supplied == pointer
                            || (location == "header" && supplied.eq_ignore_ascii_case(&pointer))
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
    if may_have_omitted(binding, pointers) == Some(false) {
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
        if let Some(at) = disclosure_pointer(&notice)
            && pointers.contains(at.as_str())
            && let Some(message) = notice.message().as_str()
        {
            add(&mut omitted, &at, message);
        }
    }
    omitted
}

fn disclosure_pointer(notice: &openbindings_source_pull::PullNotice) -> Option<String> {
    let details = notice.details()?;
    match notice.code().as_str() {
        Some("openbindings.openapi.parameter-not-sendable") => details
            .get("name")
            .and_then(|v| v.as_str())
            .map(member_pointer),
        Some(
            "openbindings.openapi.style-member-not-sendable"
            | "openbindings.openapi.form-member-not-sendable",
        ) => details
            .get("inputPointer")
            .and_then(|v| v.as_str())
            .map(str::to_owned),
        _ => None,
    }
}

/// Only an optional parameter declared by this operation can have a
/// parameter-not-sendable notice. If the target cannot be inspected,
/// let the puller match the existing binding as usual.
fn may_have_omitted(binding: &Binding, pointers: &BTreeSet<&str>) -> Option<bool> {
    if pointers
        .iter()
        .any(|p| p.strip_prefix('/').is_some_and(|p| p.contains('/')))
    {
        return Some(true);
    }
    let data = binding.data()?;
    let path = data.get("path")?.as_str()?;
    let method = dynamic_openapi_client::inspect::Method::parse(data.get("method")?.as_str()?)?;
    let source = binding.source();
    let document = super::description::embedded(source.value().get("data")?)?;
    let operation = document.operation(path, method).ok()?.describe().ok()?;
    Some(
        operation.request_body.is_some()
            || operation
                .parameters
                .iter()
                .any(|p| !p.required() && pointers.contains(member_pointer(p.name()).as_str())),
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

fn member_pointer(name: &str) -> String {
    format!("/{}", name.replace('~', "~0").replace('/', "~1"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use openbindings::JsonValue;
    use openbindings_source_pull::PullNotice;

    #[test]
    fn nested_disclosures_keep_their_full_input_pointer() {
        for code in ["style-member-not-sendable", "form-member-not-sendable"] {
            let notice = serde_json::json!({"code":format!("openbindings.openapi.{code}"),"message":"left out","details":{"inputPointer":"/body/a~1b/~0tags"}});
            let notice =
                PullNotice::from_json(JsonValue::parse(notice.to_string()).unwrap()).unwrap();
            assert_eq!(
                disclosure_pointer(&notice).as_deref(),
                Some("/body/a~1b/~0tags")
            );
        }
    }
}
