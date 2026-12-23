//! What plain `ob validate` decides about one document's bytes, short of
//! reading, wording, placing and exit status: ob's admission limits and the
//! SDK's judgement under them, and for a conformant document the schemas it
//! references but does not contain and the example values that fail their
//! schemas. It links the SDK alone, so a host with no terminal, argument
//! parser or async runtime can take the same answers. The count of failing
//! kind data is not here: ob's kind registry still takes it.
//!
//! Private to the ob workspace (`publish = false`), not an API commitment.
pub mod document_limits;
mod embedding;
pub mod externals;
pub mod verdict;
