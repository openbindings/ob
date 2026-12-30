//! JSON Literal: the data of a binding is the answer. `openbindings_json_literal` holds the
//! kind's rules. This file gives that kind to the SDK's roles, and tells a person what to do
//! where it refuses.
use super::{
    BindingCheck, BindingProblem, CallData, CallEnd, CallHints, Explanation, Held,
    InvocationBindingCheck, Provider, ProviderError, Reach, Recalled, Registry, Unused,
};
use crate::text;
use openbindings::Binding;
use openbindings_json_literal::{KIND, Literal, Refusal};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    rc::Rc,
};

impl ProviderError for Refusal {
    fn into_io(self) -> io::Error {
        io::Error::other(self)
    }
}

/// Why the kind refuses a binding, with the end of the code for that, and what to do. The
/// kind itself decides that again in a call.
fn refused(binding: &Binding) -> Option<(Refusal, &'static str, String)> {
    let source = binding.source();
    if source.data().is_some() {
        let next = format!("remove the data of source {}", text::visible(source.key()));
        Some((Refusal::SourceData, "source-data", next))
    } else if binding.data().is_none() {
        let key = text::visible(binding.key());
        let next = format!("add data to binding {key}, null for a null answer");
        Some((Refusal::NoAnswer, "binding-data", next))
    } else {
        None
    }
}
fn check(refused: Option<(Refusal, &'static str, String)>) -> BindingCheck {
    refused.map_or(BindingCheck::Met, |(refusal, code, next)| {
        BindingCheck::Problem(BindingProblem {
            code: format!("{KIND}.{code}"),
            at: None,
            message: refusal.to_string(),
            hint: Some(next),
            explanation: None,
        })
    })
}

/// What an update of a document changes for a caller.
fn recalled(was: CallData<'_>, is: CallData<'_>) -> Recalled {
    // With data in the source there is no answer.
    let answer = |(source, data): CallData<'_>| match source {
        Some(_) => None,
        None => data.map(|data| data.to_owned()),
    };
    match (answer(was), answer(is)) {
        (None, None) => Recalled::Same,
        (Some(was), Some(is)) if was.semantic_eq(&is) == Some(true) => Recalled::Same,
        (_, Some(_)) => Recalled::Other("now gives another answer".into()),
        (_, None) => Recalled::Other("now gives no answer".into()),
    }
}

pub fn register(registry: &mut Registry) {
    let literal = Rc::new(Literal);
    let provider = Provider::new(KIND, "built-in", literal.clone())
        .with_checker(literal.clone())
        .with_invoker(literal, 0)
        // The data of a source is a fault of that source, which its own check tells.
        .with_binding_check(Rc::new(|document, key| {
            let refused = document.binding(key).and_then(|it| refused(&it));
            check(refused.filter(|(refusal, ..)| *refusal == Refusal::NoAnswer))
        }))
        // A call of such a binding ends in the kind's own refusal. Only a choice among
        // several bindings passes over it.
        .with_invocation_binding_check(Rc::new(|document, key, _| {
            match check(document.binding(key).and_then(|it| refused(&it))) {
                BindingCheck::Met => InvocationBindingCheck::Checked(BindingCheck::Met),
                problem => InvocationBindingCheck::Refused(problem),
            }
        }))
        .with_used_input(Rc::new(|_| Some(BTreeSet::new())))
        .with_unused_input(Rc::new(|_| Some(Unused::Any)))
        .with_several_outputs(Rc::new(|_| Some(false)))
        .with_leads_to(|_, _| Vec::new())
        .with_reach(Rc::new(|_, _| Reach {
            to: Some(BTreeSet::new()),
            credentials: Some(BTreeMap::new()),
            ..Reach::default()
        }))
        // No call uses anything of a stored context.
        .with_held(|_, _| Some(Held::default()))
        .with_recall(Rc::new(recalled))
        .with_explanation(Rc::new(|end, hints| {
            let binding = match end {
                CallEnd::Preflight(request, _) => request.interface.binding(&request.binding),
                CallEnd::Invocation { error: Some(_), .. } => {
                    hints.and_then(CallHints::binding).cloned()
                }
                CallEnd::Invocation { .. } | CallEnd::Challenge(_) => None,
            };
            let refused = binding.and_then(|binding| refused(&binding));
            refused.map_or_else(Explanation::default, |(refusal, _, next)| Explanation {
                details: vec![refusal.to_string()],
                hints: vec![next],
                ..Explanation::default()
            })
        }))
        .marked_local_preflight()
        .marked_own_errors()
        // It sends nothing and starts nothing, so there is nothing to report.
        .marked_reporting()
        .marked_preview();
    registry.register(provider);
}
