//! AC-14 experiment, not an API: an in-process, nonterminal consumer of
//! what ob decides of two documents. [answer] is
//! `ob compat <candidate> <document> --dependency <key>`: the embedder
//! hands over the two documents' bytes and gets typed values back, the
//! answer `ob_compat::dependency` gives, the code ob's compat links, or why
//! there is none, told apart as ob's exit statuses tell them apart. [drift]
//! lists what another revision of a document changes, by the calculation
//! ob's merge reports its patch from (`ob_compat::changes`). Both admit each
//! document under ob's admission limits (`ob_validate::document_limits`,
//! which ob's reader uses), in ob's order, and decide nothing themselves.
//! Nothing of ob's argument parsing, reading, wording, exit status or
//! runtime; it keeps no state between calls.
use ob_compat::{
    changes::{self, Change, TooLarge},
    dependency::{self, Checked, Unresolved},
};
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
    let candidate = admit(candidate).map_err(|why| why.of(Document::Candidate))?;
    let declaring = admit(declaring).map_err(|why| why.of(Document::Declaring))?;
    let dependency =
        dependency::resolve(&declaring, &candidate, key).map_err(Refused::Unresolved)?;
    dependency::check(&dependency, &candidate).map_err(Refused::NoVerdict)
}

/// Why ob's ordinary reader would not admit a document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Unadmitted {
    /// It declares a version outside the line ob reads.
    Unsupported { declared: String },
    /// It is not JSON.
    Malformed,
    /// It is JSON that does not conform, or its conformance is
    /// undetermined, as past an admission limit.
    NotConformant(Conformance),
}
impl Unadmitted {
    fn of(self, document: Document) -> Refused {
        let conclusion = match self {
            Self::Unsupported { declared } => return Refused::Unsupported { document, declared },
            Self::Malformed => Conformance::NonConformant,
            Self::NotConformant(conclusion) => conclusion,
        };
        Refused::NotConformant {
            document,
            conclusion,
        }
    }
}

fn admit(bytes: &[u8]) -> Result<ConformantDocument, Unadmitted> {
    let validation =
        document_limits::validate(bytes).map_err(|refusal| Unadmitted::Unsupported {
            declared: refusal.declared().to_owned(),
        })?;
    if let Some(proof) = validation.conformant() {
        return Ok(proof);
    }
    Err(match validation.report().conclusion {
        Conformance::NonConformant if validation.document().is_none() => Unadmitted::Malformed,
        conclusion => Unadmitted::NotConformant(conclusion),
    })
}

/// Why the changes between two revisions are not listed.
#[derive(Debug, PartialEq, Eq)]
pub enum Unlisted {
    /// The revision held is not admitted.
    Held(Unadmitted),
    /// The revision offered is not, and the one held is.
    Offered(Unadmitted),
    /// The list would pass ob's limit.
    TooLarge(TooLarge),
}

/// What `offered` changes of `held`, the revision of a document the embedder
/// has: nothing where they differ only as text. Both are admitted as ob's
/// ordinary reader admits them; `ob merge --native-draft` judges documents
/// by the native draft instead, so may take one refused here.
pub fn drift(held: &[u8], offered: &[u8]) -> Result<Vec<Change>, Unlisted> {
    let held = admit(held).map_err(Unlisted::Held)?;
    let offered = admit(offered).map_err(Unlisted::Offered)?;
    changes::differences(held.document(), offered.document()).map_err(Unlisted::TooLarge)
}
