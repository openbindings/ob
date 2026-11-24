use super::{Problem, Result, bridge::Delegate, refused, trouble};
use crate::{compare::Side, kinds::Registry, text::visible};
use openbindings::{ConformantDocument, validate_document};
use std::collections::BTreeMap;

/// Each job's accepted interface: the operations of the interface the job
/// accepts and of Kind Descriptor that a delegate must provide, copied
/// unchanged from the interfaces (ob delegate --help, "Jobs").
const JOBS: [(&str, &str); 2] = [
    ("pull", include_str!("contracts/pull.json")),
    ("invoke", include_str!("contracts/invoke.json")),
];

/// The operation ob calls a delegate's `job` through: the Source Puller's
/// pullSource for pull, the Binding Invoker's invokeBinding for invoke.
pub(super) fn operation(job: &str) -> &'static str {
    match job {
        "pull" => openbindings_source_pull::PULL_SOURCE,
        _ => openbindings_invocation::INVOKE_BINDING,
    }
}

/// The delegate's operation that `accepted`, an accepted interface's key,
/// identifies, named by its own key and, when that is another, the
/// accepted key after it: `invoke (openbindings.binding-invoker.invokeBinding)`.
fn named(document: &ConformantDocument, accepted: &str) -> String {
    match document.resolve_operation(accepted) {
        Some(operation) if operation.key() != accepted => {
            format!("{} ({accepted})", visible(operation.key()))
        }
        _ => accepted.to_owned(),
    }
}

/// Why ob could not call a delegate for a job: the refusal, and whether any
/// of its reasons is a route failure, an operation with no binding ob would
/// call it through, which how ob reaches a delegate explains. A binding
/// that cannot carry invokeBinding's frames is not one: it already uses a
/// kind ob invokes built in, and no kind built into this ob carries frames
/// (choice 74), so no step follows it.
pub(super) struct Uncallable {
    pub(super) refusal: Problem,
    pub(super) unrouted: bool,
}

/// Refuse a delegate ob could not call for `job`: one where the job's
/// operation, or listKinds, which choosing a delegate needs, has no binding
/// ob would call it through, as every later call selects one
/// ([Delegate::route]): none of a kind ob invokes built in, two that
/// nothing chooses between, or one whose kind's calls execute; or, for
/// invokeBinding, which exchanges a stream of frames (an open frame, then
/// input frames and a close), a binding whose built-in kind carries one
/// value each way per call, so even a call with no input is two values too
/// many for it (choice 74). Registering calls nothing: this reads the OBI
/// and ob's own built-in support. One operation's reason is the error's
/// sentence; two are each a detail line under a sentence that counts them,
/// whatever each reason is.
pub(super) async fn callable(
    delegate: &Delegate,
    builtins: &Registry,
    document: &ConformantDocument,
    job: &str,
) -> std::result::Result<(), Uncallable> {
    use openbindings_invocation::INVOKE_BINDING;
    let mut reasons = Vec::new();
    let mut unrouted = false;
    for op in [operation(job), openbindings_kind_description::LIST_KINDS] {
        let subject = named(document, op);
        match delegate.route(op).await {
            Err(cause) => {
                unrouted = true;
                reasons.push(cause.why(&subject));
            }
            Ok(binding)
                if op == INVOKE_BINDING && builtins.carries_one_value(binding.source().kind()) =>
            {
                reasons.push(format!(
                    "{subject} exchanges a stream of frames, but the binding ob would call it \
                     through, {}, uses {}, which carries one value each way per call",
                    visible(binding.key()),
                    visible(binding.source().kind())
                ));
            }
            Ok(_) => (),
        }
    }
    let (message, details) = match reasons.as_slice() {
        [] => return Ok(()),
        [reason] => (format!("cannot register for {job}: {reason}"), Vec::new()),
        many => (
            format!(
                "cannot register for {job}: ob could not call {} of the delegate's operations",
                many.len()
            ),
            reasons,
        ),
    };
    let mut refusal = refused(format!("{message}; nothing was registered"));
    refusal.details = details;
    Err(Uncallable { refusal, unrouted })
}
fn and(names: &[String]) -> String {
    crate::text::series(names, "and")
}

/// The published interface an accepted operation comes from, as the
/// interfaces name it, such as `Kind Descriptor 0.1.0`: the interface its
/// key's namespace names (`openbindings.kind-descriptor`), at the version
/// of the SDK companion that implements that interface.
fn interface(key: &str) -> String {
    fn namespace(key: &str) -> Option<&str> {
        key.rsplit_once('.').map(|(namespace, _)| namespace)
    }
    let version = [
        (
            openbindings_kind_description::LIST_KINDS,
            openbindings_kind_description::INTERFACE_VERSION,
        ),
        (
            openbindings_source_pull::PULL_SOURCE,
            openbindings_source_pull::INTERFACE_VERSION,
        ),
        (
            openbindings_invocation::INVOKE_BINDING,
            openbindings_invocation::INTERFACE_VERSION,
        ),
    ]
    .into_iter()
    .find(|(operation, _)| namespace(operation) == namespace(key))
    .map(|(_, version)| version)
    .expect("an operation of an interface the SDK implements");
    let words: Vec<String> = namespace(key)
        .and_then(|namespace| namespace.strip_prefix("openbindings."))
        .expect("an interface's namespace")
        .split('-')
        .map(|word| {
            let mut chars = word.chars();
            chars
                .next()
                .map(|first| first.to_uppercase().chain(chars).collect())
                .unwrap_or_default()
        })
        .collect();
    format!("{} {version}", words.join(" "))
}

/// Admit `document` for `job` when each accepted operation's key identifies
/// one of its operations and none is incompatible, checked as realized: the
/// delegate serves ob's calls. `delegate` is the OBI's name, as compat's
/// words name a document, and the argument that read it. Returns a warning
/// for each operation whose check cannot decide.
pub(super) fn admit(
    document: &ConformantDocument,
    (delegate, argument): (&str, &str),
    job: &str,
) -> Result<Vec<String>> {
    let (_, contract) = JOBS
        .iter()
        .find(|(id, _)| *id == job)
        .ok_or_else(|| trouble("unknown delegate job"))?;
    let required = validate_document(contract.as_bytes())
        .ok()
        .and_then(|v| v.conformant())
        .ok_or_else(|| trouble("the built-in delegate job interface is invalid"))?;
    // Admission matches precisely each key, including aliases on the
    // provider only, and names every one the OBI lacks.
    let missing = required
        .operations()
        .into_iter()
        .filter(|expected| document.resolve_operation(expected.key()).is_none())
        .map(|expected| expected.key().to_owned())
        .collect::<Vec<_>>();
    if !missing.is_empty() {
        let noun = if missing.len() == 1 {
            "operation"
        } else {
            "operations"
        };
        return Err(refused(format!(
            "cannot register for {job}: missing {noun} {}",
            and(&missing)
        ))
        .hint(
            "ob delegate --help lists each job's operation keys and the commands that copy them in"
                .into(),
        ));
    }
    let provided = Side::new(
        document.clone(),
        delegate.into(),
        argument.into(),
        "<delegate-obi>",
    );
    // One side per interface, each named as its operations' words name it;
    // an embedded interface has no argument of its own.
    let mut interfaces = BTreeMap::new();
    let mut incompatible = Vec::new();
    let mut warnings = Vec::new();
    for expected in required.operations() {
        let actual = document
            .resolve_operation(expected.key())
            .expect("no key is missing");
        let name = interface(expected.key());
        let accepted = interfaces.entry(name.clone()).or_insert_with(|| {
            Side::new(required.clone(), name.clone(), String::new(), "<interface>")
        });
        let found = crate::compare::realized(accepted, expected.key(), &provided, actual.key());
        let named = named(document, expected.key());
        if !found.differences.is_empty() {
            incompatible.push((
                format!("{named} is incompatible with {name}"),
                found.differences,
            ));
        } else if !found.undecided.is_empty() {
            let details: String = found
                .undecided
                .iter()
                .map(|line| format!("\n  {line}"))
                .collect();
            warnings.push(format!(
                "could not establish compatibility of {named} with {name} for {job}; \
                 accepting the delegate's correspondence claim{details}"
            ));
        }
    }
    // One operation is the error's sentence; several are each a detail
    // line with its differences under it, as merge lists its conflicts.
    let mut problem = match incompatible.as_slice() {
        [] => return Ok(warnings),
        [(sentence, _)] => refused(format!("cannot register for {job}: {sentence}")),
        many => refused(format!(
            "cannot register for {job}: {} operations are incompatible with the interfaces the job accepts",
            many.len()
        )),
    };
    let several = incompatible.len() > 1;
    for (sentence, differences) in incompatible {
        let indent = if several {
            problem.details.push(sentence);
            "  "
        } else {
            ""
        };
        problem.details.extend(
            differences
                .into_iter()
                .map(|line| format!("{indent}{line}")),
        );
    }
    Err(problem)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every operation a job accepts is named by the interface it comes
    /// from, as the slices' descriptions name them.
    #[test]
    fn each_accepted_operation_names_its_interface() {
        for (job, contract) in JOBS {
            let document = validate_document(contract.as_bytes())
                .unwrap()
                .conformant()
                .unwrap();
            let description = document.value().get("description").unwrap();
            for operation in document.operations() {
                let name = interface(operation.key());
                assert!(
                    description.as_str().unwrap().contains(&name),
                    "{job}: {name}"
                );
            }
        }
        assert_eq!(
            interface("openbindings.kind-descriptor.describeKind"),
            "Kind Descriptor 0.1.0"
        );
    }
}
