use dynamic_openapi_client::{
    ParameterLocation,
    diagnostics::DiagnosticReason,
    inspect::{BodyFields, EffectiveOperationDescription},
};
use openbindings::Binding;
use openbindings_invocation::CancellationToken;
use openbindings_openapi::OpenApi;
use openbindings_source_pull::{
    ExistingTarget, PullNotice, PullOutcome, PullRequest, SourcePuller,
};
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
    let operation = super::description::bound_operation(binding).and_then(|op| op.describe().ok());
    if let Some(operation) = &operation {
        for header in operation.parameters.iter().filter(|parameter| {
            parameter.unsupported_reason() == Some(&DiagnosticReason::IgnoredHeaderParameter)
        }) {
            let flat = member_pointer(header.name());
            let native = format!("/header{flat}");
            for pointer in pointers.iter().filter(|pointer| {
                pointer.eq_ignore_ascii_case(&flat) || pointer.eq_ignore_ascii_case(&native)
            }) {
                add(
                    &mut omitted,
                    pointer,
                    &format!(
                        "OpenAPI ignores the header parameter {} (OA31-032). Remove it from the invocation input.",
                        crate::text::quoted(header.name()),
                    ),
                );
            }
        }
    }
    // An undescribed operation can hold a reference that the puller resolves.
    if operation
        .as_ref()
        .is_some_and(|op| !may_have_omitted(binding, pointers, op))
    {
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
        if let Some(at) = disclosure_pointer(binding, &notice)
            && pointers.contains(at.as_str())
            && let Some(message) = notice.message().as_str()
        {
            add(&mut omitted, &at, message);
            if notice.code().as_str() == Some("openbindings.openapi.style-member-not-sendable")
                && let Some(step) = nested_member_step(binding, &at)
            {
                add(&mut omitted, &at, &step);
            }
        }
    }
    omitted
}

/// A native slot has a location and a name. A mapped parameter or residual
/// form field starts at the root. A named body also has its input member.
fn nested_member_step(binding: &Binding, at: &str) -> Option<String> {
    let input = binding.value().at("/data/input");
    let tokens: Vec<_> = at.strip_prefix('/')?.split('/').collect();
    let decode = |t: &str| t.replace("~1", "/").replace("~0", "~");
    let body = input.and_then(|m| m.get("body")?.as_str());
    let location =
        input.is_none() || body.is_some_and(|name| name != "*" && name == decode(tokens[0]));
    let members = tokens.get(usize::from(location)..)?;
    let [parent, child] = members else {
        return None;
    };
    let name = |token| crate::text::quoted(&decode(token));
    Some(format!(
        "If the operation's input allows it, leave {} out of {} to send the remaining members.",
        name(child),
        name(parent)
    ))
}

fn disclosure_pointer(binding: &Binding, notice: &PullNotice) -> Option<String> {
    match notice.code().as_str() {
        Some("openbindings.openapi.request-body-not-sendable") => body_member(binding)
            .filter(|&name| name != "*")
            .map(member_pointer),
        Some("openbindings.openapi.parameter-not-sendable") => notice
            .details()?
            .get("name")
            .and_then(|v| v.as_str())
            .map(member_pointer),
        Some(
            "openbindings.openapi.style-member-not-sendable"
            | "openbindings.openapi.form-member-not-sendable",
        ) => notice
            .details()?
            .get("inputPointer")
            .and_then(|v| v.as_str())
            .map(str::to_owned),
        _ => None,
    }
}

fn body_member(binding: &Binding) -> Option<&str> {
    match binding.value().at("/data/input") {
        None => Some("body"),
        // Pull leaves the body slot out of the map when it omits the payload.
        Some(map) => match map.get("body") {
            Some(body) => body.as_str(),
            None => Some("payload"),
        },
    }
}

/// A whole-parameter omission needs a declared optional parameter. Style and
/// form disclosures identify members inside the slot as the binding maps it.
fn may_have_omitted(
    binding: &Binding,
    pointers: &BTreeSet<&str>,
    operation: &EffectiveOperationDescription,
) -> bool {
    let input = binding.value().at("/data/input");
    let nested = |at: &str| {
        pointers
            .iter()
            .any(|p| p.strip_prefix(at).is_some_and(|tail| tail.starts_with('/')))
    };
    for parameter in &operation.parameters {
        let name = parameter.name();
        let at = member_pointer(name);
        if !parameter.required() && pointers.contains(at.as_str()) {
            return true;
        }
        let location = match parameter.location() {
            ParameterLocation::Path => "path",
            ParameterLocation::Query => "query",
            ParameterLocation::QueryString => "querystring",
            ParameterLocation::Header => "header",
            ParameterLocation::Cookie => "cookie",
        };
        let at = match input {
            None => format!("/{location}{at}"),
            Some(map) => {
                let Some(slot) = map
                    .get(location)
                    .and_then(|slots| {
                        slots.members()?.find(|slot| {
                            slot.name.as_str().is_some_and(|n| {
                                n == name || (location == "header" && n.eq_ignore_ascii_case(name))
                            })
                        })
                    })
                    .and_then(|slot| slot.value.as_str())
                else {
                    continue;
                };
                member_pointer(slot)
            }
        };
        if nested(&at) {
            return true;
        }
    }
    let Some(body) = &operation.request_body else {
        return false;
    };
    match body_member(binding) {
        // A residual body takes its named form fields straight from the input.
        Some("*") => body.media.iter().any(|media| match &media.fields {
            BodyFields::Declared { fields, .. } | BodyFields::Partial { fields, .. } => {
                fields.iter().any(|field| {
                    let at = member_pointer(&field.name);
                    pointers.contains(at.as_str()) || nested(&at)
                })
            }
            _ => false,
        }),
        Some(member) => {
            let at = member_pointer(member);
            (!body.required && pointers.contains(at.as_str())) || nested(&at)
        }
        None => false,
    }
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

pub(super) fn member_pointer(name: &str) -> String {
    format!("/{}", name.replace('~', "~0").replace('/', "~1"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use openbindings::JsonValue;

    #[test]
    fn disclosure_lookup_only_pulls_for_this_operations_members() {
        let doc = serde_json::json!({
            "openbindings":"0.2.0", "operations":{"write":{}},
            "bindings":{"b":{"operation":"write","source":"s","data":{
                "method":"post","path":"/","input":{"body":"payload","query":{"v":"v/~"}}
            }}},
            "sources":{"s":{"kind":openbindings_openapi::KIND_31,"data":{"document":{
                "openapi":"3.1.0","info":{"title":"Test","version":"1"},
                "paths":{"/":{"post":{
                    "parameters":[{"in":"query","name":"v","schema":{"type":"object"}}],
                    "requestBody":{"content":{"application/json":{"schema":{"type":"object"}}}},
                    "responses":{"204":{"description":"done"}}
                }}}
            }}}}
        });
        let document = openbindings::validate_document(doc.to_string())
            .unwrap()
            .conformant()
            .unwrap();
        let binding = document.binding("b").unwrap();
        let operation = super::super::description::bound_operation(&binding)
            .unwrap()
            .describe()
            .unwrap();
        for (pointer, expected) in [
            ("/nmae", false),
            ("/nmae/nested", false),
            ("/payload", true),
            ("/payload2/member", false),
            ("/payload/member", true),
            ("/v", true),
            ("/v/member", false),
            ("/v~1~0/member", true),
        ] {
            assert_eq!(
                may_have_omitted(&binding, &BTreeSet::from([pointer]), &operation),
                expected,
                "{pointer}"
            );
        }
    }

    #[test]
    fn nested_disclosures_keep_their_full_input_pointer() {
        let document = openbindings::validate_document(
            br#"{"openbindings":"0.2.0","operations":{"op":{}},"sources":{"s":{"kind":"test"}},"bindings":{"b":{"operation":"op","source":"s"}}}"#,
        )
        .unwrap()
        .conformant()
        .unwrap();
        let binding = document.binding("b").unwrap();
        for code in ["style-member-not-sendable", "form-member-not-sendable"] {
            let notice = serde_json::json!({"code":format!("openbindings.openapi.{code}"),"message":"left out","details":{"inputPointer":"/body/a~1b/~0tags"}});
            let notice =
                PullNotice::from_json(JsonValue::parse(notice.to_string()).unwrap()).unwrap();
            assert_eq!(
                disclosure_pointer(&binding, &notice).as_deref(),
                Some("/body/a~1b/~0tags")
            );
        }
    }
}
