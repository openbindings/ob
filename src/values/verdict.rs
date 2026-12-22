//! One side of an operation prepared for its values. Its preparation, the
//! cheap verdict and the failing examples are `ob_validate::verdict`'s,
//! which an in-process consumer links too; values.rs words a full check
//! ([Side] `check`).
pub(crate) use ob_validate::verdict::each_failing_example;
use ob_validate::verdict::{self, Prepared};
use openbindings::{ExternalSchemas, JsonValue, Operation, Schema};

/// One side of an operation, prepared once for all its values.
pub(crate) struct Side(pub(super) Prepared);

impl Side {
    pub(crate) fn with_resources(schema: Option<Schema>, resources: &ExternalSchemas) -> Self {
        Self(verdict::prepare(schema, resources))
    }

    pub(crate) fn input(operation: &Operation) -> Self {
        Self::with_resources(operation.input(), &ExternalSchemas::default())
    }

    pub(crate) fn output(operation: &Operation) -> Self {
        Self::with_resources(operation.output(), &ExternalSchemas::default())
    }

    /// Whether the value is established to fail; the cheap check.
    pub(crate) fn fails(&self, value: &JsonValue) -> bool {
        verdict::fails(&self.0, value)
    }
}
