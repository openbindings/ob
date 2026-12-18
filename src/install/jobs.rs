use super::{Problem, Result, bridge::Delegate, refused, trouble};
use crate::{compare::Side, kinds::Registry, output::Warning, text::visible};
use openbindings::{ConformantDocument, validate_document};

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

/// The key in the delegate's OBI of the operation that `accepted`, an
/// accepted interface's key, identifies; `accepted` when none does.
pub(super) fn key(document: &ConformantDocument, accepted: &str) -> String {
    document.operation_identified_by(accepted).map_or_else(
        || accepted.to_owned(),
        |operation| operation.key().to_owned(),
    )
}
/// The delegate's operation that `accepted` identifies, named by its own
/// key and, when that is another, the accepted key after it:
/// `invoke (openbindings.binding-invoker.invokeBinding)`.
fn named(document: &ConformantDocument, accepted: &str) -> String {
    let key = key(document, accepted);
    if key == accepted {
        key
    } else {
        format!("{} ({accepted})", visible(&key))
    }
}

/// The refusal of a registration for `job` (STYLE S4).
fn cannot_register(job: &str, reason: impl std::fmt::Display) -> Problem {
    refused(format!(
        "cannot register for {job}: {reason}; nothing was registered"
    ))
}

/// Refuse a delegate ob could not call for `job`: one where the job's
/// operation, or listKinds, which choosing a delegate needs, has no binding
/// ob would call it through, as every later call selects one
/// ([Delegate::route]): none of a kind ob invokes built in, two that
/// nothing chooses between, or one whose kind's calls execute; or, for
/// invokeBinding, which exchanges a stream of frames (an open frame, then
/// input frames and a close), a binding whose built-in kind takes one input
/// value per call, so even a call with no input is two values too many for
/// it (choice 74). Registering calls nothing: this reads the OBI
/// and ob's own built-in support. One operation's reason is the error's
/// sentence; two are each a detail line under a sentence that counts them,
/// whatever each reason is. A route failure has a next step, hinted once
/// (S6); a binding that cannot carry invokeBinding's frames has none: it
/// already uses a kind ob invokes built in, and no kind built into this ob
/// carries frames (choice 74).
pub(super) async fn callable(
    delegate: &Delegate,
    builtins: &Registry,
    document: &ConformantDocument,
    job: &str,
) -> Result<()> {
    use openbindings_invocation::INVOKE_BINDING;
    let mut reasons = Vec::new();
    let mut hints = Vec::new();
    for op in [operation(job), openbindings_kind_description::LIST_KINDS] {
        let subject = named(document, op);
        match delegate.route(op).await {
            Err(cause) => {
                let hint = cause.remedy(&key(document, op));
                if !hints.contains(&hint) {
                    hints.push(hint);
                }
                reasons.push(cause.why(&subject));
            }
            Ok(binding)
                if op == INVOKE_BINDING && builtins.carries_one_input(&binding.source().kind()) =>
            {
                let source = binding.source();
                let kind = source.kind();
                let carries = if builtins.carries_one_value(&kind) {
                    "carries one value each way per call"
                } else {
                    "takes one input value per call"
                };
                reasons.push(format!(
                    "{subject} exchanges a stream of frames, but the binding ob would call it \
                     through, {}, uses {}, which {carries}",
                    visible(binding.key()),
                    visible(&kind)
                ));
            }
            Ok(_) => (),
        }
    }
    let mut refusal = match reasons.as_slice() {
        [] => return Ok(()),
        [reason] => cannot_register(job, reason),
        many => {
            let many = format!(
                "ob could not call {} of the delegate's operations",
                many.len()
            );
            let mut refusal = cannot_register(job, many);
            refusal.details = reasons;
            refusal
        }
    };
    refusal.hints.extend(hints);
    Err(refusal)
}
fn and(names: &[String]) -> String {
    crate::text::series(names, "and")
}

/// The published interface an accepted operation comes from, as the
/// interfaces name it, such as `Kind Descriptor 0.1`: the interface its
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
) -> Result<Vec<Warning>> {
    let (_, contract) = JOBS
        .iter()
        .find(|(id, _)| *id == job)
        .ok_or_else(|| trouble("unknown delegate job"))?;
    let mut interfaces = Vec::new();
    for text in [*contract, include_str!("contracts/kind-descriptor.json")] {
        let doc = validate_document(text.as_bytes())
            .ok()
            .and_then(|v| v.conformant())
            .ok_or_else(|| trouble("the built-in delegate job interface is invalid"))?;
        let operations = doc
            .operations()
            .into_iter()
            .filter(|op| op.key() != openbindings_kind_description::CHECK_SOURCE)
            .collect::<Vec<_>>();
        let name = interface(operations[0].key());
        interfaces.push((
            operations,
            Side::new(doc, name, String::new(), "<interface>"),
        ));
    }
    let mut required: Vec<_> = interfaces
        .iter()
        .flat_map(|(ops, side)| ops.iter().map(move |op| (op, side)))
        .collect();
    required.sort_by(|a, b| a.0.key().cmp(b.0.key()));
    // Admission matches precisely each key, including aliases on the
    // provider only, and names every one the OBI lacks.
    let missing = required
        .iter()
        .map(|(expected, _)| expected)
        .filter(|expected| document.operation_identified_by(expected.key()).is_none())
        .map(|expected| expected.key().to_owned())
        .collect::<Vec<_>>();
    if !missing.is_empty() {
        let noun = if missing.len() == 1 {
            "operation"
        } else {
            "operations"
        };
        let missing = format!("missing {noun} {}", and(&missing));
        return Err(cannot_register(job, missing).hint(
            "ob help delegation lists each job's operation keys and the commands that copy them in"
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
    let mut incompatible = Vec::new();
    let mut warnings = Vec::new();
    for (expected, accepted) in required {
        let actual = document
            .operation_identified_by(expected.key())
            .expect("no key is missing");
        let name = interface(expected.key());
        let found = crate::compare::realized(accepted, expected.key(), &provided, actual.key());
        let named = named(document, expected.key());
        if !found.differences.is_empty() {
            incompatible.push((
                format!("{named} is incompatible with {name}"),
                found.differences,
            ));
        } else if !found.undecided.is_empty() {
            let mut warning = Warning::new(format!(
                "could not establish compatibility of {named} with {name} for {job}; \
                 accepting the delegate's correspondence claim"
            ))
            .hints(vec![
                "compare the listed schemas with the job before relying on the registration".into(),
            ]);
            for line in found.undecided {
                warning.detail(line);
            }
            warnings.push(warning);
        }
    }
    // One operation is the error's sentence; several are each a detail
    // line with its differences under it, as merge lists its conflicts.
    let mut problem = match incompatible.as_slice() {
        [] => return Ok(warnings),
        [(sentence, _)] => cannot_register(job, sentence),
        many => cannot_register(
            job,
            format!(
                "{} operations are incompatible with the interfaces the job accepts",
                many.len()
            ),
        ),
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
    Err(problem.hint("make the listed inputs accept the job inputs and restrict the outputs to those allowed by the job, then register the corrected document".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every operation a job accepts is named by the interface it comes
    /// from, as the slices' descriptions name them.
    #[test]
    fn each_accepted_operation_names_its_interface() {
        for (job, contract) in JOBS
            .into_iter()
            .chain([("describe", include_str!("contracts/kind-descriptor.json"))])
        {
            let document = validate_document(contract.as_bytes())
                .unwrap()
                .conformant()
                .unwrap();
            let title = document.value().get("name").unwrap();
            let version = document.value().get("version").unwrap();
            for operation in document.operations() {
                let name = interface(operation.key());
                assert!(
                    format!("{} {}", title.as_str().unwrap(), version.as_str().unwrap()) == name,
                    "{job}: {name}"
                );
            }
        }
        assert_eq!(
            interface("openbindings.kind-descriptor.describeKind"),
            "Kind Descriptor 0.1"
        );
    }
}
