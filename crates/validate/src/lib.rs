//! What plain `ob validate` decides about one document's bytes, short of
//! reading, wording, placing and exit status: ob's admission limits and the
//! SDK's judgement under them, and for a conformant document the schemas it
//! references but does not contain, the example values that fail their
//! schemas and the kind data that fails its kind's check. It links the SDK
//! alone, so a host with no terminal, argument parser or async runtime can
//! take the same answers. Who describes a kind stays the caller's choice:
//! ob's is its kind registry.
//!
//! Private to the ob workspace (`publish = false`), not an API commitment.
pub mod document_limits;
mod embedding;
pub mod externals;
pub mod kind_data;
pub mod verdict;
