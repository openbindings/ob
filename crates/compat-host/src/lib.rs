//! AC-14 experiment, not an API: an in-process, nonterminal consumer of
//! `ob compat <candidate> <document> --dependency <key>`. The embedder
//! hands over the two documents' bytes and gets typed values back: the
//! answer `ob_compat::dependency` gives, the code ob's compat links, or why
//! there is none, told apart as ob's exit statuses tell them apart. It
//! admits each document under ob's admission limits
//! (`ob_validate::document_limits`, which ob's reader uses), in ob's order,
//! and decides nothing itself. Nothing of ob's argument parsing, reading,
//! wording, exit status or runtime; it keeps no state between calls.
use ob_compat::dependency::{self, Checked, Unresolved};
use ob_validate::document_limits;
use openbindings::{Conformance, ConformantDocument};
use openbindings_schema_comparison::ComparisonFailure;

/// One of the two documents.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Document {
    Candidate,
    /// The document that declares the dependency.
    Declaring,
}

/// Why there is no answer.
#[derive(Debug, PartialEq, Eq)]
pub enum Refused {
    /// The document declares a version outside the line ob reads, so it is
    /// never judged.
    Unsupported {
        document: Document,
        declared: String,
    },
    /// The document does not conform, or its conformance is undetermined,
    /// as past an admission limit. The conclusion keeps the two apart.
    NotConformant {
        document: Document,
        conclusion: Conformance,
    },
    /// The key names no dependency of the declaring document.
    Unresolved(Unresolved),
    /// The SDK's comparison failed before it compared an operation, at ob's
    /// limits or otherwise, so it gives no verdict.
    NoVerdict(ComparisonFailure),
}

/// Whether `candidate` serves the dependency `key` of `declaring`.
pub fn answer(candidate: &[u8], declaring: &[u8], key: &str) -> Result<Checked, Refused> {
    let candidate = admit(candidate, Document::Candidate)?;
    let declaring = admit(declaring, Document::Declaring)?;
    let dependency =
        dependency::resolve(&declaring, &candidate, key).map_err(Refused::Unresolved)?;
    dependency::check(&dependency, &candidate).map_err(Refused::NoVerdict)
}

fn admit(bytes: &[u8], document: Document) -> Result<ConformantDocument, Refused> {
    let validation = document_limits::validate(bytes).map_err(|refusal| Refused::Unsupported {
        document,
        declared: refusal.declared().to_owned(),
    })?;
    let conclusion = validation.report().conclusion;
    validation.conformant().ok_or(Refused::NotConformant {
        document,
        conclusion,
    })
}
