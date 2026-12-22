//! [REUSABLE] The service: an admitted application OBI, the implementations
//! matched to its operations, and the document limits they run under. It is
//! also the in-process entry: [`Service::call`].
use crate::{
    native::{DocumentLimits, Implementation, Validation},
    shared::Failure,
};
use openbindings::ConformantDocument;

pub const MISSING: &str = "ERR_OPERATION_MISSING";
pub const NOT_FOUND: &str = "ERR_OPERATION_NOT_FOUND";
pub const UNIMPLEMENTED: &str = "ERR_OPERATION_UNIMPLEMENTED";

pub struct Service {
    document: ConformantDocument,
    table: Vec<(String, Implementation)>,
    limits: DocumentLimits,
}

/// An operation resolved to the implementation that serves it.
pub struct Resolved<'a> {
    pub key: &'a str,
    implementation: Implementation,
    limits: &'a DocumentLimits,
}

impl Resolved<'_> {
    pub fn run(&self, bytes: &[u8]) -> Validation {
        (self.implementation.run)(bytes, self.limits)
    }
}

impl Service {
    pub fn new(
        obi: &[u8],
        implementations: &[Implementation],
        limits: DocumentLimits,
    ) -> Result<Self, Failure> {
        let document = match openbindings::validate_document(obi) {
            Ok(validation) => validation.conformant(),
            Err(_) => None,
        };
        let Some(document) = document else {
            return Err(Failure::new(
                "ERR_OBI_INVALID",
                "the application OBI is not conformant, so no operation can be resolved",
            ));
        };
        let mut table: Vec<(String, Implementation)> = Vec::new();
        for implementation in implementations {
            let Some(operation) = document.operation_identified_by(implementation.operation) else {
                return Err(Failure::new(
                    "ERR_IMPLEMENTATION_UNKNOWN",
                    format!(
                        "no operation named {:?} in the application OBI, so its implementation cannot be served",
                        implementation.operation
                    ),
                ));
            };
            if table.iter().any(|(key, _)| key == operation.key()) {
                return Err(Failure::new(
                    "ERR_IMPLEMENTATION_DUPLICATE",
                    format!(
                        "operation {} has more than one implementation",
                        operation.key()
                    ),
                ));
            }
            table.push((operation.key().to_owned(), *implementation));
        }
        Ok(Self {
            document,
            table,
            limits,
        })
    }

    /// The implementation of the operation `name` identifies, by key or alias.
    pub fn resolve(&self, name: Option<&str>) -> Result<Resolved<'_>, Failure> {
        let name = name.ok_or_else(|| Failure::new(MISSING, "no operation was named"))?;
        let operation = self.document.operation_identified_by(name).ok_or_else(|| {
            Failure::new(
                NOT_FOUND,
                format!("no operation named {name:?} in the application OBI"),
            )
        })?;
        let (key, implementation) = self
            .table
            .iter()
            .find(|(key, _)| key == operation.key())
            .ok_or_else(|| {
                Failure::new(
                    UNIMPLEMENTED,
                    format!(
                        "operation {} has no implementation in this host",
                        operation.key()
                    ),
                )
            })?;
        Ok(Resolved {
            key,
            implementation: *implementation,
            limits: &self.limits,
        })
    }

    /// Resolve and run in process.
    pub fn call(&self, name: Option<&str>, bytes: &[u8]) -> Result<Validation, Failure> {
        Ok(self.resolve(name)?.run(bytes))
    }

    pub fn limits(&self) -> &DocumentLimits {
        &self.limits
    }
}
