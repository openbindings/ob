//! Whether a candidate can serve a dependency another document declares,
//! as `ob compat <candidate> <document> --dependency <key>` answers it. The
//! SDK decides every part: which of the candidate's operations correspond
//! to the dependency's operation, by its key or an alias of either
//! document, and how each compares to it checked as realized
//! (`check_interface`); and whether a binding's source is of a kind the
//! dependency accepts (`Dependency::accepts_kind`). [check] makes that one
//! call itself, with the dependency's operation as the only selection, the
//! realized role and ob's [limits](crate::limits), so no caller chooses
//! them; this module only combines what the SDK returns.
use crate::{limits, verdict};
use openbindings::{Binding, ConformantDocument, Dependency, NeverCancelled, WorkControl};
use openbindings_schema_comparison::{
    self as sdk, ComparisonContext, ComparisonFailure, ComparisonLimits, InterfaceComparison,
    OperationRole, Verdict,
};
use std::{borrow::Cow, collections::HashMap};

/// Why a key names no dependency to check.
#[derive(Debug, PartialEq, Eq)]
pub enum Unresolved {
    /// The candidate declares it and the declaring document does not, so
    /// the two were likely given the other way round.
    DeclaredByCandidate,
    /// Neither document declares it.
    Undeclared,
}

/// The dependency `key` of `declaring`. The candidate's own dependencies
/// are never checked, even under the same key; one only it declares is
/// told apart.
pub fn resolve(
    declaring: &ConformantDocument,
    candidate: &ConformantDocument,
    key: &str,
) -> Result<Dependency, Unresolved> {
    declaring.dependency(key).ok_or_else(|| {
        if candidate.dependency(key).is_some() {
            Unresolved::DeclaredByCandidate
        } else {
            Unresolved::Undeclared
        }
    })
}

/// What a corresponding operation, or the dependency, answers, worst
/// first, so that of several the greatest is the dependency's.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Serving {
    /// Incompatible, or no binding of it meets the dependency's kinds.
    Cannot,
    /// A binding meets the kinds, and the comparison gives no verdict.
    Undecided,
    /// A binding meets the kinds, and the comparison is compatible.
    Serves,
}

/// One of the candidate's operations that corresponds to the dependency's.
#[derive(Debug)]
pub struct CandidateOperation {
    operation: String,
    bindings: Vec<(Binding, bool)>,
    serving: Serving,
}
impl CandidateOperation {
    /// The operation's key in the candidate.
    pub fn operation(&self) -> &str {
        &self.operation
    }
    /// Each of its bindings, as the SDK keeps them, and whether its source
    /// is of a kind the dependency accepts.
    pub fn bindings(&self) -> &[(Binding, bool)] {
        &self.bindings
    }
    pub fn serving(&self) -> Serving {
        self.serving
    }
}

/// A dependency checked against a candidate.
#[derive(Debug)]
pub struct Checked {
    interface: InterfaceComparison,
    candidates: Vec<CandidateOperation>,
}
impl Checked {
    /// The SDK's records of the check, each realized, for a caller that
    /// words them, as compat's rows do.
    pub fn interface(&self) -> &InterfaceComparison {
        &self.interface
    }
    /// The corresponding operations, in the candidate's document order.
    /// None where no operation of the candidate carries a name of the
    /// dependency's operation: the SDK's one missing record.
    pub fn candidates(&self) -> &[CandidateOperation] {
        &self.candidates
    }
    /// The first corresponding operation that serves, if any.
    pub fn first_serving(&self) -> Option<&CandidateOperation> {
        self.candidates
            .iter()
            .find(|c| c.serving == Serving::Serves)
    }
    /// The dependency's answer: one that serves is enough, and with none
    /// corresponding it cannot serve.
    pub fn answer(&self) -> Serving {
        (self.candidates.iter().map(CandidateOperation::serving))
            .max()
            .unwrap_or(Serving::Cannot)
    }
}

/// Check `candidate` against `dependency`, which its declaring document
/// holds. The SDK's failure is a comparison that compared nothing and so
/// gives no verdict, at ob's limits or otherwise; one slot's failure is
/// that operation's indeterminate verdict instead.
pub fn check(
    dependency: &Dependency,
    candidate: &ConformantDocument,
) -> Result<Checked, ComparisonFailure> {
    check_with_control(dependency, candidate, &NeverCancelled)
}

/// [check], ended early once `control` is cancelled. What it then returns,
/// a failure or operations left undecided, is no answer.
pub fn check_with_control(
    dependency: &Dependency,
    candidate: &ConformantDocument,
    control: &dyn WorkControl,
) -> Result<Checked, ComparisonFailure> {
    check_within(dependency, candidate, &limits(), control)
}

fn check_within(
    dependency: &Dependency,
    candidate: &ConformantDocument,
    limits: &ComparisonLimits,
    control: &dyn WorkControl,
) -> Result<Checked, ComparisonFailure> {
    let declaring = dependency.document();
    let operation = dependency.operation_key().into_owned();
    let contexts = (
        ComparisonContext::new(declaring.document().value().clone()),
        ComparisonContext::new(candidate.document().value().clone()),
    );
    let interface = sdk::check_interface_with_control(
        declaring,
        candidate,
        &contexts.0,
        &contexts.1,
        &|op| op.key() == operation.as_str(),
        &|_, _| Some(OperationRole::Realized),
        limits,
        control,
    )?;
    let mut candidates: Vec<CandidateOperation> = (interface.operations().iter())
        .filter_map(|checked| {
            let key = checked.provided()?;
            let op = candidate.operation(key).expect("SDK provided key");
            let verdict = verdict([checked.input(), checked.output()].into_iter().flatten());
            let bindings: Vec<_> = (op.bindings().into_iter())
                .map(|binding| {
                    let meets = dependency.accepts_kind(&binding.source().kind());
                    (binding, meets)
                })
                .collect();
            let serving = match (bindings.iter().any(|(_, meets)| *meets), verdict) {
                (true, Verdict::Compatible) => Serving::Serves,
                (true, Verdict::Indeterminate) => Serving::Undecided,
                _ => Serving::Cannot,
            };
            Some(CandidateOperation {
                operation: key.to_owned(),
                bindings,
                serving,
            })
        })
        .collect();
    // The SDK's records are sorted; ob lists the candidate's operations in
    // its document's order (STYLE S12).
    let order: HashMap<String, usize> = (candidate.value().get("operations"))
        .and_then(|operations| operations.members())
        .into_iter()
        .flatten()
        .filter_map(|member| member.name.as_str().map(Cow::into_owned))
        .enumerate()
        .map(|(at, key)| (key, at))
        .collect();
    candidates.sort_by_key(|c| order.get(&c.operation).copied());
    Ok(Checked {
        interface,
        candidates,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use openbindings_schema_comparison::ComparisonFailureKind;

    fn document(text: &str) -> ConformantDocument {
        let validation = openbindings::validate_document(text).expect("0.2 line");
        validation.conformant().expect("conformant")
    }

    const DECLARING: &str = r#"{"openbindings": "0.2.0",
        "operations": {"op": {
            "input": {"type": "object", "required": ["a"],
                "properties": {"a": {"type": "string"}, "b": {"type": "integer", "minimum": 0}}},
            "output": {"type": "string", "maxLength": 9}}},
        "dependencies": {"d": {"operation": "op", "kinds": ["grpc"]}}}"#;

    const CANDIDATE: &str = r#"{"openbindings": "0.2.0",
        "operations": {"op": {
            "input": {"type": "object", "required": ["a"],
                "properties": {"a": {"type": "string"}, "b": {"type": "integer", "minimum": 0}}},
            "output": {"type": "string", "maxLength": 9}}},
        "sources": {"g": {"kind": "grpc"}},
        "bindings": {"op.g": {"operation": "op", "source": "g"}}}"#;

    /// Every allowance below what the check needs fails one of two ways:
    /// before any operation is compared, the SDK's limit failure, which
    /// gives no verdict; or in a slot, which leaves the operation
    /// indeterminate, so undecided. Never incompatible, never cannot.
    #[test]
    fn short_of_the_work_it_needs_a_check_gives_no_verdict() {
        let (declaring, candidate) = (document(DECLARING), document(CANDIDATE));
        let dependency = declaring.dependency("d").unwrap();
        let unlimited = check(&dependency, &candidate).unwrap();
        assert_eq!(unlimited.answer(), Serving::Serves);
        let (mut before, mut within) = (0, 0);
        for work in 0.. {
            assert!(work < 10_000_000, "no allowance was enough");
            let mut limits = limits();
            limits.max_work = Some(work);
            match check_within(&dependency, &candidate, &limits, &NeverCancelled) {
                Err(failure) => {
                    let work_limit = ComparisonFailureKind::LimitExceeded("work");
                    assert_eq!(failure.kind(), work_limit);
                    // A larger allowance never fails sooner.
                    assert_eq!(within, 0, "at {work}");
                    before += 1;
                }
                Ok(checked) if checked.answer() == Serving::Serves => break,
                Ok(checked) => {
                    assert_eq!(checked.answer(), Serving::Undecided, "at {work}");
                    within += 1;
                }
            }
        }
        assert!(before > 0 && within > 0, "{before}, {within}");
    }

    /// A cancelled check compares nothing and says so.
    #[test]
    fn a_cancelled_check_gives_no_verdict() {
        let (declaring, candidate) = (document(DECLARING), document(CANDIDATE));
        let dependency = declaring.dependency("d").unwrap();
        let cancelled = std::sync::atomic::AtomicBool::new(true);
        let failure = check_with_control(&dependency, &candidate, &cancelled).unwrap_err();
        assert_eq!(failure.kind(), ComparisonFailureKind::Cancelled);
    }

    /// The candidates follow the candidate's document order, not the SDK's
    /// sorted one, and the first that serves is the one the answer names.
    #[test]
    fn the_first_that_serves_in_document_order_answers() {
        let declaring = document(
            r#"{"openbindings": "0.2.0",
                "operations": {"op": {"aliases": ["one", "two"]}},
                "dependencies": {"d": {"operation": "op"}}}"#,
        );
        let candidate = document(
            r#"{"openbindings": "0.2.0",
                "operations": {"zulu": {"aliases": ["one"]}, "alpha": {"aliases": ["two"]}},
                "sources": {"g": {"kind": "grpc"}},
                "bindings": {"z.g": {"operation": "zulu", "source": "g"},
                    "a.g": {"operation": "alpha", "source": "g"}}}"#,
        );
        let dependency = resolve(&declaring, &candidate, "d").unwrap();
        let checked = check(&dependency, &candidate).unwrap();
        let order: Vec<_> = checked
            .candidates()
            .iter()
            .map(CandidateOperation::operation)
            .collect();
        assert_eq!(order, ["zulu", "alpha"]);
        let sdk: Vec<_> = (checked.interface().operations().iter())
            .filter_map(|o| o.provided())
            .collect();
        assert_eq!(sdk, ["alpha", "zulu"]);
        assert_eq!(
            checked.first_serving().map(CandidateOperation::operation),
            Some("zulu")
        );
        let mut records = checked.interface().operations().iter();
        assert!(records.all(|o| o.role() == Some(OperationRole::Realized)));
        assert_eq!(
            resolve(&candidate, &declaring, "d").err(),
            Some(Unresolved::DeclaredByCandidate)
        );
        let undeclared = resolve(&declaring, &candidate, "e").err();
        assert_eq!(undeclared, Some(Unresolved::Undeclared));
    }
}
