use super::{Problem, Result, refused, trouble};
use crate::{compare::Side, exit::Status, text::visible};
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

/// Refuse a delegate ob could not call for `job`: no binding of each of
/// `operations`, the job's operation or listKinds, which choosing a
/// delegate needs, uses a kind ob invokes built in, and ob reaches a
/// delegate through no other (ob delegate --help). One operation is the
/// error's sentence; two are each a detail line under it.
pub(super) fn uncallable(document: &ConformantDocument, job: &str, operations: &[&str]) -> Problem {
    let built_in = "uses a kind this ob invokes built in; nothing was registered";
    let (message, details) = match operations {
        [operation] => (
            format!(
                "cannot register for {job}: no binding of {} {built_in}",
                named(document, operation)
            ),
            Vec::new(),
        ),
        many => (
            format!(
                "cannot register for {job}: {} operations have no binding that {built_in}",
                many.len()
            ),
            many.iter().map(|op| named(document, op)).collect(),
        ),
    };
    let mut problem = Problem::new(Status::Refused, "ERR_DELEGATE", message);
    problem.details = details;
    problem
}

/// Refuse a delegate ob could never call for `job`: one whose operation that
/// exchanges a stream of frames (Binding Invoker's invokeBinding: an open
/// frame, then input frames and a close) is bound only through kinds ob
/// knows carry one value each way per call, so even a call with no input
/// is two values too many for them. A binding through a kind ob cannot
/// judge, such as another delegate's, is not refused here; [uncallable]
/// refuses an operation with no binding ob could call it through at all.
/// Registering calls nothing: this reads the OBI and ob's own built-in
/// support.
pub(super) fn carriage(document: &ConformantDocument, job: &str) -> Result<()> {
    use openbindings_invocation::INVOKE_BINDING;
    if job != "invoke" {
        return Ok(());
    }
    let Some(operation) = document.resolve_operation(INVOKE_BINDING) else {
        return Ok(());
    };
    let builtins = crate::kinds::registry();
    let bindings = operation.bindings();
    if bindings.is_empty()
        || !bindings
            .iter()
            .all(|b| builtins.carries_one_value(b.source().kind()))
    {
        return Ok(());
    }
    let named = named(document, INVOKE_BINDING);
    let keys = bindings
        .iter()
        .map(|b| visible(b.key()).into_owned())
        .collect::<Vec<_>>();
    let mut kinds: Vec<String> = Vec::new();
    for b in &bindings {
        let kind = visible(b.source().kind()).into_owned();
        if !kinds.contains(&kind) {
            kinds.push(kind);
        }
    }
    let (binding, verb, carries) = match (keys.len(), kinds.len()) {
        (1, _) => ("binding", "uses", "carries"),
        (_, 1) => ("bindings", "use", "carries"),
        _ => ("bindings", "use", "carry"),
    };
    Err(refused(format!(
        "cannot register for invoke: {named} exchanges a stream of frames, but its {binding} {} \
         {verb} {}, which {carries} one value each way per call",
        and(&keys),
        and(&kinds)
    )))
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
