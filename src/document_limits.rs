//! Admission of OBIs, source descriptions and schemas read by ob.
use openbindings::{
    Document, DocumentValidation, InputError, JsonLimits, JsonValue, VersionRefusal,
};

pub const BYTES: usize = 64 << 20;

pub fn json() -> JsonLimits {
    let mut limits = JsonLimits::default();
    limits.max_bytes = BYTES;
    // Discovery and the OpenAPI adapter currently share the SDK's node ceiling.
    limits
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
