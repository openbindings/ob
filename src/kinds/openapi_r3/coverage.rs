//! Finds declared input members that a binding's member map does not use.
use crate::kinds::{declared::Declared, provider::UnusedInput};
use std::rc::Rc;

/// What to say of the members a binding's map leaves out, if any.
pub(super) fn rule() -> UnusedInput {
    let declared = Declared::default();
    Rc::new(move |binding| {
        binding.operation().value().get("input")?;
        let takes = openbindings_openapi::input_members(binding.value().get("data")?)?;
        if takes.rest {
            return None;
        }
        let used = takes.names.iter().map(AsRef::as_ref).collect();
        declared.unused(binding, &used)
    })
}
