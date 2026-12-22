//! What plain `ob validate` decides about one document's bytes, short of
//! reading, naming, wording, placing and exit status: ob's admission limits
//! and the SDK's judgement under them, and for a conformant document the
//! schemas it references but does not contain, the example values that
//! fail their schemas and the count of failing kind data. ob links each
//! module on its own validate path (`openbindings_cli::document_limits`,
//! `validate.rs`, `values::Side`, `kind_checks.rs`), and so does an
//! in-process consumer (crates/validate-host). Which implementation answers
//! a kind stays the caller's: ob's at its kind registry.
//!
//! Private to the ob workspace (`publish = false`), not an API commitment.
pub mod document_limits;
mod embedding;
pub mod externals;
pub mod kind_data;
pub mod verdict;
