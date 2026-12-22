//! A small typed exposure resolver over the SDK's `ConformantDocument`. The
//! handler type is the embedder's choice: a pipe provider in the CLI, native
//! closures in tests. Nothing here knows any application.
use openbindings::{ConformantDocument, validate_document};
use std::collections::BTreeMap;

/// Admit OBI bytes through the SDK; only a conformant document is used.
pub fn conformant(obi: &[u8]) -> Result<ConformantDocument, String> {
    let validation = validate_document(obi).map_err(|refusal| format!("OBI refused: {refusal}"))?;
    validation
        .conformant()
        .ok_or_else(|| match validation.report().findings.first() {
            Some(f) => format!(
                "OBI is not conformant: {} {}: {}",
                f.rule, f.code, f.message
            ),
            None => "OBI is not conformant".to_owned(),
        })
}

pub struct Exposure<H> {
    operation: String,
    handler: H,
}

impl<H> Exposure<H> {
    /// The canonical operation key the SDK resolved.
    pub fn operation(&self) -> &str {
        &self.operation
    }
    pub fn handler(&self) -> &H {
        &self.handler
    }
}

pub struct Registry<H> {
    document: ConformantDocument,
    exposures: BTreeMap<String, Exposure<H>>,
}

impl<H> Registry<H> {
    pub fn new(document: ConformantDocument) -> Self {
        Self {
            document,
            exposures: BTreeMap::new(),
        }
    }

    /// Expose `operation` (a key or alias the SDK resolves) under `name`.
    /// Exposure names and canonical operations are each unique.
    pub fn register(&mut self, name: &str, operation: &str, handler: H) -> Result<(), String> {
        if name.is_empty() {
            return Err("exposure name is empty".into());
        }
        if self.exposures.contains_key(name) {
            return Err(format!("exposure {name:?} is registered twice"));
        }
        let key = self
            .document
            .operation_identified_by(operation)
            .ok_or_else(|| format!("exposure {name:?}: operation {operation:?} is not declared"))?
            .key()
            .to_owned();
        if let Some((other, _)) = self.exposures.iter().find(|(_, e)| e.operation == key) {
            return Err(format!(
                "exposure {name:?}: operation {key:?} is already exposed as {other:?}"
            ));
        }
        self.exposures.insert(
            name.to_owned(),
            Exposure {
                operation: key,
                handler,
            },
        );
        Ok(())
    }

    pub fn resolve(&self, name: &str) -> Option<&Exposure<H>> {
        self.exposures.get(name)
    }

    pub fn len(&self) -> usize {
        self.exposures.len()
    }

    pub fn is_empty(&self) -> bool {
        self.exposures.is_empty()
    }
}
