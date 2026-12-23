//! In which role each operation of a document is checked against the
//! operation it corresponds to, by what the document itself does with it:
//! one with bindings is realized, one a dependency names is consumed, and
//! one that is both is checked both ways. A document says neither of an
//! operation it only declares; the caller says how that one is checked.
use openbindings::{ConformantDocument, Operation};
use openbindings_schema_comparison::OperationRole;
use std::collections::BTreeSet;

/// The roles of one document's operations.
#[derive(Debug)]
pub struct Roles {
    consumed: BTreeSet<String>,
    undeclared: OperationRole,
}
impl Roles {
    /// The roles in `document`, where an operation with neither bindings
    /// nor a dependency on it is checked as `undeclared` says.
    pub fn new(document: &ConformantDocument, undeclared: OperationRole) -> Self {
        Self {
            consumed: document
                .dependencies()
                .into_iter()
                .flatten()
                .map(|d| d.operation_key().into_owned())
                .collect(),
            undeclared,
        }
    }
    /// Whether the document leaves `op`'s role to the caller: it has
    /// neither bindings nor a dependency that consumes it.
    pub fn undeclared(&self, op: &Operation) -> bool {
        op.bindings().is_empty() && !self.consumed.contains(op.key())
    }
    pub fn get(&self, op: &Operation) -> OperationRole {
        match (!op.bindings().is_empty(), self.consumed.contains(op.key())) {
            (true, true) => OperationRole::Both,
            (true, false) => OperationRole::Realized,
            (false, true) => OperationRole::Consumed,
            (false, false) => self.undeclared,
        }
    }
}
