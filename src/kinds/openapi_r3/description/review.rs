//! A keep of an adapted binding reviews the declarations its maps see.
//! The diagnostic alone can stay identical when a request or reply changes type.
use super::{OpenApi, ReferenceKind, Value, binding_method, embedded};
use crate::document_limits;
use openbindings::{Edit, JsonRef, JsonValue};
use std::collections::BTreeMap;

impl crate::kinds::Provider {
    /// Source declarations behind an adapted binding. Only the built-in
    /// reader interprets the binding and source, never a delegate's details.
    pub fn binding_review<'a>(
        &self,
        data: JsonRef<'a>,
    ) -> impl FnMut(JsonRef<'_>) -> Option<BTreeMap<String, JsonValue>> + use<'a> {
        let supported = self.description_reader().is_some() && super::super::supports(self.kind());
        let document = std::cell::LazyCell::new(move || embedded(data));
        // An empty map asks the caller to digest the entire source if the
        // loader cannot isolate a target. Never fetch missing references.
        move |binding| {
            // A member map can gather a body that pull cannot project,
            // even without an expression or an adapted response.
            let adapted_input = binding
                .get("input")
                .is_some_and(|input| input.as_str().is_some() || input.get("body").is_some());
            if !supported
                || binding.get("output").is_none()
                    && binding.get("failure").is_none()
                    && !adapted_input
            {
                return None;
            }
            Some(
                document
                    .as_ref()
                    .and_then(|doc| observe(doc, binding))
                    .unwrap_or_default(),
            )
        }
    }
}

fn observe(doc: &OpenApi, binding: JsonRef<'_>) -> Option<BTreeMap<String, JsonValue>> {
    // The same keep must compare identically regardless of other keeps.
    let mut remaining = document_limits::BYTES;
    let op = doc
        .operation(&binding.get("path")?.as_str()?, binding_method(binding)?.1)
        .ok()?
        .inspect();
    let resource = doc.entry_resource();
    let mut pending: Vec<_> = [
        op.path_parameters,
        op.parameters,
        op.request_body,
        op.responses,
    ]
    .into_iter()
    .flatten()
    .collect();
    let mut parts = BTreeMap::new();
    while let Some(root) = pending.pop() {
        let at = root.location().pointer;
        if parts.contains_key(&at) {
            continue;
        }
        remaining = remaining.checked_sub(root.raw().len())?;
        let mut prose = Vec::new();
        let mut stack = vec![root.clone()];
        while let Some(node) = stack.pop() {
            if let Some(members) = node.members() {
                let reference = node.get("$ref").is_some() || node.get("$dynamicRef").is_some();
                if !reference && node.get("description").is_none() && node.get("title").is_none() {
                    stack.extend(members.map(|(_, child)| child));
                    continue;
                }
                let pointer = node.location().pointer;
                let schema = resource.schema_at(&pointer).ok();
                if reference {
                    if let Some(schema) = &schema {
                        for edge in schema.references().ok()? {
                            let target = edge.resolve_static().ok()?;
                            if target.requires_dynamic_scope() {
                                return None;
                            }
                            pending.push(target.target().authored());
                        }
                    } else if let Some(site) = protocol(&resource, &node) {
                        pending.push(doc.resolve_protocol(&site).ok()?.target);
                    }
                }
                let documented = schema.is_some()
                    || node.get("description").is_some() && protocol(&resource, &node).is_some();
                for (key, child) in members {
                    if documented && key == "description" || schema.is_some() && key == "title" {
                        prose.push(Edit::remove_at(&format!(
                            "{}/{key}",
                            pointer.strip_prefix(&at)?
                        )));
                    } else {
                        stack.push(child);
                    }
                }
            } else if let Some(items) = node.elements() {
                stack.extend(items);
            }
        }
        let value = document_limits::document(root.raw()).ok()?;
        parts.insert(at, value.edit(&prose).ok()?.value().clone());
    }
    Some(parts)
}

fn protocol(
    resource: &super::ResourceHandle,
    node: &Value,
) -> Option<dynamic_openapi_client::graph::ProtocolSite> {
    use ReferenceKind::*;
    let pointer = node.location().pointer;
    [Response, RequestBody, Parameter, Header, MediaType]
        .into_iter()
        .find_map(|kind| resource.protocol_at(&pointer, kind).ok())
}
