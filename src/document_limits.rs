//! Admission of OBIs, source descriptions and schemas read by ob.
use openbindings::{
    Document, DocumentValidation, InputError, JsonLimits, JsonValue, VersionRefusal,
};

pub const BYTES: usize = 72 << 20;

pub fn json() -> JsonLimits {
    let mut limits = JsonLimits::default();
    limits.max_bytes = BYTES;
    limits.max_nodes = 3_000_000;
    limits
}

pub fn preparation() -> openbindings::PreparationLimits {
    let mut limits = openbindings::PreparationLimits::default();
    limits.max_schema_nodes = 140_000;
    limits
}

pub fn references() -> openbindings::ReferenceLimits {
    let mut limits = openbindings::ReferenceLimits::default();
    limits.max_schema_nodes = preparation().max_schema_nodes;
    limits
}

pub fn configure_graph(options: &mut openbindings_openapi::Options) {
    options.graph_limits.original_bytes = BYTES;
    options.graph_limits.nodes = json().max_nodes;
    options.graph_limits.retained_bytes = 288 << 20;
}

pub fn validate(bytes: &[u8]) -> Result<DocumentValidation, VersionRefusal> {
    openbindings::validate_document_with_limits(bytes, json())
}

pub fn document(bytes: impl AsRef<[u8]>) -> Result<Document, InputError> {
    Document::parse_with_limits(bytes, json())
}

/// Start an edit with the SDK's authoring version and ob's admission limits.
pub fn empty_document() -> Document {
    document(Document::new().as_bytes()).expect("the empty OBI fits ob's limits")
}

pub fn value(bytes: impl AsRef<[u8]>) -> Result<JsonValue, InputError> {
    JsonValue::parse_with_limits(bytes, json())
}
