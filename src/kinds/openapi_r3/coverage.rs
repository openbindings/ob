//! Finds declared input members that a binding's map gives no place (OA31-044).
use crate::kinds::{BindingCheck, BindingProblem, declared::Declared, provider::InputCoverage};
use std::{collections::BTreeSet, rc::Rc};

pub(super) fn rule() -> InputCoverage {
    let declared = Declared::default();
    Rc::new(move |binding, control| {
        binding.operation().value().get("input")?;
        let takes = openbindings_openapi::input_members(binding.value().get("data")?)?;
        if takes.rest {
            return None;
        }
        let mut missing = match declared.names(binding, control) {
            Ok(names) => names,
            Err(unchecked) => return Some(BindingCheck::NotChecked(unchecked)),
        };
        missing.retain(|name| !takes.names.contains(name.as_str()));
        problem(&missing).map(BindingCheck::Problem)
    })
}

fn problem(missing: &BTreeSet<String>) -> Option<BindingProblem> {
    let (member, it) = match missing.len() {
        0 => return None,
        1 => ("member", "it"),
        _ => ("members", "them"),
    };
    let mut shown: Vec<_> = (missing.iter().take(3))
        .map(|name| match name.char_indices().nth(64) {
            Some((end, _)) => crate::text::quoted(&format!("{}...", &name[..end])),
            None => crate::text::quoted(name),
        })
        .collect();
    if missing.len() > shown.len() {
        shown.push(format!("{} more", missing.len() - shown.len()));
    }
    Some(BindingProblem {
        at: "/input",
        code: "openbindings.openapi.input-member-unplaced".into(),
        message: format!(
            "The binding has no place for input {member} {} (OA31-044). Give {it} a place in the binding's input map or remove {it} from the operation's input schema.",
            crate::text::series(&shown, "and")
        ),
        hint: None,
        explanation: None,
    })
}
