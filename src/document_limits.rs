//! Admission of OBIs, source descriptions and schemas read by ob. The limits
//! plain `ob validate` judges and walks a document under are `ob_validate`'s,
//! so every command admits under one set of numbers.
pub use ob_validate::document_limits::{
    BYTES, json, preparation, references, validate, value_work,
};
use openbindings::{Document, InputError, JsonValue};

pub fn configure_graph(options: &mut openbindings_openapi::Options) {
    options.graph_limits.original_bytes = BYTES;
    options.graph_limits.nodes = json().max_nodes;
    options.graph_limits.retained_bytes = 288 << 20;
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
