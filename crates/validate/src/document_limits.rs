//! ob's admission limits for the documents plain `ob validate` judges and the
//! schemas it prepares and walks. Every ob command admits under these numbers.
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

/// The work ob gives the schema evaluator for all the values of one document
/// that one check judges, in the SDK's units: a count and not a time, so a
/// document gets one answer on every machine. Preparing the schemas may take
/// as much again.
///
/// Measured in optimized builds with SDK 8ff289d1: GitHub's description, which
/// comes nearest with 1,084 example values, takes at most 1/17 of one value's
/// part to prepare a schema and 1/70 to judge a value, and the slowest document
/// made for the purpose stops after 12 seconds on an Apple computer.
pub const VALUE_WORK: u64 = 10_000_000_000;

/// One value's part of [VALUE_WORK] when a check judges `values` of them.
/// The SDK limits the work of one value and does not say how much a value
/// took, so the parts are equal and together never more than the whole.
pub fn value_work(values: usize) -> usize {
    usize::try_from(VALUE_WORK / values.max(1) as u64).unwrap_or(usize::MAX)
}

pub fn references() -> openbindings::ReferenceLimits {
    let mut limits = openbindings::ReferenceLimits::default();
    limits.max_schema_nodes = preparation().max_schema_nodes;
    limits
}

pub fn validate(bytes: &[u8]) -> Result<DocumentValidation, VersionRefusal> {
    openbindings::validate_document_with_limits(bytes, json())
}
