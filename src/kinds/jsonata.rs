//! Standalone expression binding. Checking the syntax must never evaluate it.
use super::{
    BindingCheck, BindingProblem, CallData, Held, InvocationBindingCheck, Provider, ProviderError,
    Reach, Recalled, Registry, Uncallable,
};
use openbindings::ConformantDocument;
use openbindings_invocation::BindingRequest;
use openbindings_jsonata_binding::{Jsonata, KIND, Refusal, expression};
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

fn check(document: &ConformantDocument, key: &str, source_checked: bool) -> BindingCheck {
    let request = BindingRequest::new(document.clone(), key);
    match expression(&request) {
        Ok(_) => BindingCheck::Met,
        // The source checker already locates this problem on the source.
        Err(Refusal::SourceData) if source_checked => BindingCheck::Met,
        Err(error) => {
            let problem = BindingProblem {
                code: format!(
                    "{KIND}.{}",
                    match &error {
                        Refusal::SourceData => "source-data",
                        Refusal::Implementation(_) => "implementation",
                        Refusal::NoExpression => "syntax",
                        _ => "binding-data",
                    }
                ),
                at: None,
                message: error.to_string(),
                hint: match &error {
                    Refusal::NoText | Refusal::NoExpression => {
                        Some("put a JSONata expression in the binding's data as a string".into())
                    }
                    Refusal::SourceData => Some("remove the data of the JSONata source".into()),
                    _ => None,
                },
                explanation: None,
            };
            if matches!(error, Refusal::Implementation(_)) {
                BindingCheck::Uncallable(Uncallable {
                    at: "",
                    reason: error.to_string(),
                    problem: Some(problem),
                })
            } else {
                BindingCheck::Problem(problem)
            }
        }
    }
}

fn recalled(was: CallData<'_>, is: CallData<'_>) -> Recalled {
    match (was, is) {
        ((None, Some(a)), (None, Some(b))) if a.as_str().is_some() && b.as_str().is_some() => {
            if a.as_str() == b.as_str() {
                Recalled::Same
            } else {
                Recalled::Other("now evaluates a different expression".into())
            }
        }
        _ => Recalled::Untold,
    }
}

pub fn register(registry: &mut Registry) {
    let kind = Rc::new(Jsonata);
    let provider = Provider::new(KIND, "built-in", kind.clone())
        .with_checker(kind.clone())
        .with_invoker(kind, 0)
        .with_binding_check(Rc::new(|document, key| check(document, key, true)))
        .with_invocation_binding_check(Rc::new(|document, key, _| {
            match check(document, key, false) {
                BindingCheck::Met => InvocationBindingCheck::Checked(BindingCheck::Met),
                problem => InvocationBindingCheck::Refused(problem),
            }
        }))
        // Standalone evaluation has one root, even for a constant expression.
        // A kind that embeds a per-value transform does not inherit this.
        .with_single_input(Rc::new(|_| true))
        .marked_complete_input()
        .with_several_outputs(Rc::new(|_| Some(false)))
        .with_leads_to(|_, _| Vec::new())
        .with_reach(Rc::new(|_, _| Reach {
            to: Some(BTreeSet::new()),
            credentials: Some(BTreeMap::new()),
            ..Reach::default()
        }))
        .with_held(|_, _| Some(Held::default()))
        .with_recall(Rc::new(recalled))
        // JN-18. Match only the complete fixed diagnostics produced by
        // this provider. No authored text or input goes into the message.
        .with_preflight_detail(|error| match error.data()?.text().as_ref() {
            r#"{"reason":"implementation"}"# => {
                Some("this evaluator cannot support the expression (implementation)")
            }
            r#"{"reason":"binding-data"}"# => {
                Some("the binding needs a valid JSONata expression (binding-data)")
            }
            r#"{"reason":"source-data"}"# => {
                Some("the JSONata source must omit data (source-data)")
            }
            _ => None,
        })
        .marked_local_preflight()
        .marked_own_errors()
        .marked_reporting()
        .marked_preview();
    registry.register(provider);
}

#[test]
fn only_known_local_predictions_have_a_fixed_explanation() {
    use openbindings::JsonValue;
    use openbindings_invocation::InvocationError;
    let mut registry = Registry::default();
    register(&mut registry);
    let local = registry.for_invoke(KIND).unwrap();
    let foreign = Provider::new(KIND, "other", Rc::new(Jsonata))
        .with_preflight_detail(|_| Some("unexpected"));
    for reason in ["binding-data", "source-data", "implementation"] {
        let data = JsonValue::parse(format!(r#"{{"reason":"{reason}"}}"#).as_bytes()).unwrap();
        let refusal = InvocationError::new("ERR_REFUSED", Some(data.clone())).unwrap();
        assert!(
            local
                .preflight_detail(&refusal)
                .unwrap()
                .ends_with(&format!("({reason})"))
        );
        assert_eq!(foreign.preflight_detail(&refusal), None);
        let other = InvocationError::new("ERR_CANCELLED", Some(data)).unwrap();
        assert_eq!(local.preflight_detail(&other), None);
    }
    for data in [
        r#"{"reason":"failed","error":"private"}"#,
        r#"{"reason":"implementation","extra":{"value":"private"}}"#,
        r#"{"reason":"implementation","reason":"binding-data"}"#,
    ] {
        let error =
            InvocationError::new("ERR_REFUSED", Some(JsonValue::parse(data).unwrap())).unwrap();
        assert_eq!(local.preflight_detail(&error), None);
    }
}
