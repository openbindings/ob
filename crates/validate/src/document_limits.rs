//! ob's admission limits for the documents plain `ob validate` judges and the
//! schemas it prepares and walks. `openbindings_cli::document_limits`
//! re-exports them, so every ob command admits under the same numbers.
use openbindings::{DocumentValidation, JsonLimits, VersionRefusal};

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

pub fn validate(bytes: &[u8]) -> Result<DocumentValidation, VersionRefusal> {
    openbindings::validate_document_with_limits(bytes, json())
}
