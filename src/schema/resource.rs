//! Public SDK operations for resource identities. All resolution of document
//! references themselves is done by Document::references in inventory.rs.
use crate::json;
use openbindings::{
    EvaluationRequest, ExternalSchema, ExternalSchemas, JsonValue, PreparationLimits, ResourceBase,
    SchemaRoot,
};
use std::sync::atomic::AtomicBool;

/// Registration performs OBI-13's exact identity comparison, preserving case
/// and percent escapes and removing literal dot segments and an empty fragment.
pub(super) fn identity(uri: &str) -> Option<String> {
    let resources = register(uri, JsonValue::boolean(true))?;
    resources.iter().next().map(|item| item.uri.clone())
}

/// Resolve an identifier against an explicit retrieval base. The same RFC 3986
/// operation applies to relative HTTP redirects. Using the SDK's public resource
/// base also keeps encoded dot segments literal in both acquisition paths.
pub(crate) fn resolve(base: &str, reference: &str) -> Option<String> {
    let uri = fluent_uri::UriRef::parse(reference).ok()?;
    if uri.fragment().is_some_and(|f| !f.is_empty()) {
        return None;
    }
    let schema = JsonValue::parse(format!(r#"{{"$id":{}}}"#, json::quoted(reference))).ok()?;
    let resources = register(base, schema)?;
    let request = EvaluationRequest {
        root: SchemaRoot::Supplied(base),
        external_schemas: &resources,
    };
    let environment = request
        .environment(&PreparationLimits::default(), &AtomicBool::new(false))
        .ok()?;
    let root = environment.root();
    match root.resource_base() {
        ResourceBase::Named(uri) => Some(uri.to_owned()),
        _ => None,
    }
}

fn register(uri: &str, document: JsonValue) -> Option<ExternalSchemas> {
    ExternalSchemas::new([ExternalSchema {
        uri: uri.to_owned(),
        document,
    }])
    .ok()
}
