use crate::kinds::BindingProblem;
use openbindings::{Binding, ExternalSchemas, JsonRef, Schema};
use std::{collections::HashSet, sync::atomic::AtomicBool};

pub const UNPLACED_INPUT: &str = "openbindings.openapi.input-member-unplaced";
const COMPOSITIONS: [&str; 3] = ["allOf", "anyOf", "oneOf"];

/// OA31-044 covers top-level property and required names, including those of
/// local references and composed schemas. A kind must report the map first.
pub(super) fn check(binding: &Binding) -> Option<BindingProblem> {
    let operation = binding.operation();
    let root = operation.value().get("input")?;
    let composed = has_branches(root);
    if !composed && root.get("properties").is_none() && root.get("required").is_none() {
        return None;
    }
    let takes = openbindings_openapi::input_members(binding.value().get("data")?)?;
    if takes.rest {
        return None;
    }
    let unplaced = |name: &str| !takes.names.contains(name);
    let member = first_member(root, unplaced)
        .map(str::to_owned)
        .or_else(|| {
            if composed {
                composed_member(&operation.input()?, unplaced)
            } else {
                None
            }
        })?;
    Some(BindingProblem {
        at: "/input",
        code: UNPLACED_INPUT.into(),
        message: format!(
            "The binding has no place for input member {} (OA31-044). Give it a place in the binding's input map or remove it from the operation's input schema.",
            crate::text::quoted(&member),
        ),
        hint: None,
        explanation: None,
    })
}

fn first_member(value: JsonRef<'_>, unplaced: impl Fn(&str) -> bool) -> Option<&str> {
    let properties = value.get("properties").and_then(JsonRef::members);
    let required = value.get("required").and_then(JsonRef::elements);
    properties
        .into_iter()
        .flatten()
        .map(|member| member.name)
        .chain(required.into_iter().flatten())
        .filter_map(JsonRef::as_str)
        .find(|name| unplaced(name))
}

fn has_branches(value: JsonRef<'_>) -> bool {
    value.get("$ref").is_some() || COMPOSITIONS.iter().any(|key| value.get(key).is_some())
}

fn composed_member(schema: &Schema, unplaced: impl Fn(&str) -> bool) -> Option<String> {
    let environment = schema
        .environment(
            &ExternalSchemas::default(),
            &crate::document_limits::preparation(),
            &AtomicBool::new(false),
        )
        .ok()?;
    let mut pending = vec![environment.root()];
    let mut visited = HashSet::new();
    while let Some(node) = pending.pop() {
        if !visited.insert(node.pointer().to_string()) {
            continue;
        }
        let value = node.value();
        if let Some(name) = first_member(value.view(), &unplaced) {
            return Some(name.to_owned());
        }
        for key in COMPOSITIONS.into_iter().rev() {
            if let Some(branches) = value.get(key).and_then(JsonRef::elements) {
                for index in (0..branches.len()).rev() {
                    if let Ok(branch) = node.subschema(&[key, &index.to_string()]) {
                        pending.push(branch);
                    }
                }
            }
        }
        if let Some(reference) = value.get("$ref").and_then(JsonRef::as_str)
            && let Ok(target) = environment.resolve(&node, reference)
            && target.schema.origin().retrieval_uri.is_none()
        {
            pending.push(target.schema);
        }
    }
    None
}
