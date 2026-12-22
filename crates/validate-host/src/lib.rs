//! AC-14 experiment, not an API: an in-process, nonterminal consumer of
//! what plain `ob validate` decides about a document's bytes, and the host
//! that serves it as the selected OBI's operation. It links `ob_validate`,
//! the code ob's own validate path links, and the SDK; nothing of ob's
//! argument parsing, reading, naming, rendering, exit status or runtime.
//!
//! The embedder hands over bytes and gets typed values back. [validate]
//! makes ob's calls in ob's order: the admission limits, the SDK's
//! judgement, and, once a document conforms, `externals::of` and
//! `verdict::each_failing_example`. [Host::selected] composes it as the
//! operation of the selected OBI ([OBI]); calling [validate] directly needs
//! no host. The CLI composes nothing, so there is no shared registry.
//! Kind data is assessed two ways, with the Kind Descriptor implementations
//! the embedder supplies, on the embedder's own executor:
//! - **schema-only**, [failing_kind_data] and, beside [validate]'s outcome
//!   from one admission, [assess]: each entry against its kind's schemas
//!   alone. It is plain ob validate's `failingKindData` only for kinds with
//!   no rule beyond their schemas, and lower for ob's OpenAPI kinds, whose
//!   targets it does not check.
//! - **real-target**, [failing_kind_data_ruled] and [assess_ruled]: the same,
//!   with the rule beyond the schemas that the embedder supplies, handed the
//!   implementation that described the kind. Given ob's own providers
//!   (`kinds::registry_with_openapi`) and their `check_binding(..).breaks()`,
//!   it is plain ob validate's count.
//!
//! All four await ob's one walk (`kind_data::walk`), which plain validate
//! and --kinds await too: this crate walks no entry and keeps no kind of its
//! own. What the rule says of a binding reaches the embedder only through
//! its own `breaks`; it is the kind's raw text, not escaped for a terminal
//! as --kinds escapes it. [Host::associate] and
//! [Host::serve] expose any asynchronous implementation, [assess] among
//! them, as an operation of an OBI the application has already selected;
//! [OBI] declares no such operation.
use ob_validate::{
    document_limits,
    externals::{self, Externals},
    kind_data::{self, Described, Entry, Failing, NoVerdict, Prepared, Unprepared},
    verdict,
};
use openbindings::{
    Conformance, ConformantDocument, DocumentValidation, ReferenceRefusal, ValueOutcome,
    VersionRefusal,
};
use openbindings_kind_description::{
    CancellationToken, CarrierError, DescribeKindRequest, KindDescriptor, KindDescriptorExt,
    KindError,
};
use std::{borrow::Borrow, sync::Arc};

/// What plain ob validate decides about one document's bytes: rule
/// conformance, and for a conformant document its external schemas and its
/// failing example values. Plain ob validate also counts the sources and
/// bindings whose data fails a built-in kind's check (`failingKindData`).
/// That count is not taken here: no member carries it, and nothing here
/// stands for 0. [failing_kind_data] takes it, with what the embedder
/// supplies in place of ob's built-in kinds.
pub enum Outcome {
    /// The document declares a version outside the line ob reads, so it is
    /// never judged.
    Unsupported(VersionRefusal),
    /// Judged under ob's admission limits. The SDK's report is unchanged:
    /// every finding with its rule, code, location, keyword and details, the
    /// evidence of every rule, observations and truncation. Malformed bytes
    /// are judged here too, not refused.
    Judged {
        validation: DocumentValidation,
        /// For a conformant document, and only then, what its references
        /// say of the schemas it does not contain, or the refusal that left
        /// them unknown.
        external: Option<Result<Externals, Box<ReferenceRefusal>>>,
        /// For a conformant document, and only then, each example value its
        /// side's schema establishes it fails, which ob counts as
        /// `failingExampleValues` and warns of.
        failing_examples: Option<Vec<FailingExample>>,
    },
}

/// An example value that fails its side's schema.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailingExample {
    /// The operation's key.
    pub operation: String,
    /// The example's key.
    pub example: String,
    /// `input` or `output`.
    pub side: &'static str,
}

/// The implementation: the bytes as given, admitted once.
pub fn validate(bytes: &[u8]) -> Outcome {
    judged(bytes).0
}

/// [validate]'s outcome, and the conformant document of the same admission
/// for a caller that judges more of it.
fn judged(bytes: &[u8]) -> (Outcome, Option<ConformantDocument>) {
    match document_limits::validate(bytes) {
        Err(refusal) => (Outcome::Unsupported(refusal), None),
        Ok(validation) => {
            let conformant = validation.conformant();
            let external = conformant.as_ref().map(externals::of);
            let failing_examples = conformant.as_ref().map(failing);
            let outcome = Outcome::Judged {
                validation,
                external,
                failing_examples,
            };
            (outcome, conformant)
        }
    }
}

fn failing(document: &ConformantDocument) -> Vec<FailingExample> {
    let mut failing = Vec::new();
    verdict::each_failing_example(document, |operation, example, side| {
        failing.push(FailingExample {
            operation: operation.key().to_owned(),
            example: example.key().to_owned(),
            side,
        });
    });
    failing
}

/// A count of failing kind data, schema-only or real-target as the call
/// that gave it, and the entries it could not judge. An entry is failing,
/// holding, or here: so `failing` is the
/// whole count only when `unassessed` is empty, and 0 with entries
/// unassessed is not "nothing fails".
pub struct KindData<E> {
    pub failing: Failing,
    /// In document order.
    pub unassessed: Vec<Unassessed<E>>,
}

/// A source or binding its kind gave no verdict on, and why.
pub struct Unassessed<E> {
    pub entry: Entry,
    pub cause: Cause<E>,
}

pub enum Cause<E> {
    /// The kind's schema of the entry's part was not had. Every entry it
    /// leaves unassessed holds the same cause.
    Undescribed(Arc<Undescribed<E>>),
    /// The evaluator gave no verdict on the entry's data, or an undefined
    /// result, with its detail.
    Undecided(ValueOutcome),
    /// The caller's token was cancelled before the entry was judged, so it
    /// was not, and its kind was not asked if it had not been yet. This is
    /// the consumer's own stop, not an answer from the SDK or an
    /// implementation, and it says nothing of the kind's description.
    Cancelled,
}

/// Why a kind's schema of a part was not had.
pub enum Undescribed<E> {
    /// No implementation was supplied for the kind.
    Unsupplied,
    /// The SDK formed no request for the kind's name.
    Unaskable(CarrierError),
    /// The SDK's checked call gave no description: the implementation's own
    /// failure, an answer naming another kind, a handoff limit, or the
    /// caller's cancellation, as the SDK tells them apart.
    Refused(KindError<E>),
    /// What it describes of the part is not a schema the SDK prepares.
    Unprepared(Unprepared),
}

/// The schema-only count of failing kind data for `document`, each kind's
/// schemas described by the implementation `supplied` names for it, where ob
/// asks its built-in ones. Nothing is ranked, registered or replaced here and no
/// delegate is asked: the embedder names one implementation for a kind, or
/// none. Implementations of several native types are named through the
/// SDK's `LocalBoxKindDescriptor` or `BoxKindDescriptor`.
///
/// Each kind is asked once, one at a time, in the order of its first entry,
/// and every kind before any entry is judged, through the SDK's checked
/// call, which is awaited: an implementation may answer at once or later, as
/// the embedder's executor polls it. No executor is started here. `control`
/// goes to every call, and is read again before each entry is judged: once
/// it is cancelled no further kind is asked and no further entry is judged.
/// A kind whose call the SDK ended as cancelled is `Refused` with the SDK's
/// error, a cause had before is kept, an entry judged before stays judged
/// and counted, and every other entry is [Cause::Cancelled]. Work already
/// started, the synchronous part of a call or a rule, is not interrupted.
/// Dropping the future drops the call in progress.
///
/// A supplied implementation carries no rule beyond its schemas, as a
/// delegate's does not, so a binding whose data its schema accepts holds.
/// So for a kind ob builds in with such a rule (OpenAPI's target check) the
/// count can be lower than ob's; it is ob's for a kind with none.
/// [failing_kind_data_ruled], the real-target count, takes such a rule from
/// the embedder.
pub async fn failing_kind_data<'d, D: KindDescriptor + 'd>(
    document: &ConformantDocument,
    supplied: impl Fn(&str) -> Option<&'d D>,
    control: CancellationToken,
) -> KindData<D::Error> {
    failing_kind_data_ruled(document, supplied, |_, _| false, control).await
}

/// [failing_kind_data], with `breaks` as the count's rule beyond the kinds'
/// schemas: whether the data of the binding with that key breaks the rule of
/// the implementation given. That is the one `supplied` named for the
/// binding's kind, the one that described it: `supplied` is asked once per
/// kind, and `breaks` gets its answer, kept with the schema that accepted
/// the binding's data, not a kind's name to look up again. So the schemas
/// and the rule are one implementation's, as ob takes both from the provider
/// its registry selects. The rule is not in the Kind Descriptor's answer,
/// which carries schemas alone, and not the OBI's. It is asked only of a
/// binding its kind judged and whose data that kind's schema accepts, at
/// most once for each, and not once `control` is seen cancelled, by the
/// caller or by the rule itself. Each entry with no rule's answer is
/// unassessed, never counted as holding.
pub async fn failing_kind_data_ruled<'d, D: KindDescriptor + 'd>(
    document: &ConformantDocument,
    supplied: impl Fn(&str) -> Option<&'d D>,
    mut breaks: impl FnMut(&D, &str) -> bool,
    control: CancellationToken,
) -> KindData<D::Error> {
    // ob's one walk, which plain validate and --kinds await too, with the token read
    // before each kind it would ask and each entry it would judge. A cause
    // of `None` is the consumer's own stop: a kind not asked, or a part
    // withheld once cancelled.
    let mut unassessed = Vec::new();
    let failing = kind_data::failing_until(
        document,
        async |kind: &str| described(kind, &supplied, &control).await,
        |entry: &Entry, schema: &Ruled<'d, D>| breaks(schema.by, entry.key()),
        || control.is_cancelled().then_some(None),
        |entry, why| {
            let cause = match why {
                NoVerdict::Undescribed(Some(why)) => Cause::Undescribed(Arc::clone(why)),
                NoVerdict::Undescribed(None) => Cause::Cancelled,
                NoVerdict::Undecided(outcome) => Cause::Undecided(outcome),
            };
            unassessed.push(Unassessed {
                entry: entry.clone(),
                cause,
            });
        },
    )
    .await;
    KindData {
        failing,
        unassessed,
    }
}

/// A part's schema, prepared, kept with the implementation that described
/// its kind: the one whose rule the count asks of a binding it accepts.
struct Ruled<'d, D> {
    by: &'d D,
    schema: Prepared,
}

impl<D> Borrow<Prepared> for Ruled<'_, D> {
    fn borrow(&self) -> &Prepared {
        &self.schema
    }
}

/// What the implementation `supplied` names for `kind` describes of each
/// part, or why that part was not had. Once `control` is cancelled the kind
/// is not asked, and both parts are the consumer's own stop, `None`.
async fn described<'d, D: KindDescriptor + 'd>(
    kind: &str,
    supplied: &impl Fn(&str) -> Option<&'d D>,
    control: &CancellationToken,
) -> Described<Ruled<'d, D>, Option<Arc<Undescribed<D::Error>>>> {
    if control.is_cancelled() {
        return Described {
            source: Err(None),
            binding: Err(None),
        };
    }
    let answer = match supplied(kind) {
        None => Err(Undescribed::Unsupplied),
        Some(descriptor) => match DescribeKindRequest::new(kind) {
            Err(error) => Err(Undescribed::Unaskable(error)),
            Ok(request) => match descriptor.describe_kind(request, control.clone()).await {
                Ok(description) => Ok((descriptor, description)),
                Err(error) => Err(Undescribed::Refused(error)),
            },
        },
    };
    match answer {
        // Both parts, and so every entry of the kind, hold the one cause.
        Err(why) => {
            let why = Arc::new(why);
            Described {
                source: Err(Some(Arc::clone(&why))),
                binding: Err(Some(why)),
            }
        }
        Ok((by, description)) => {
            let prepared = |schema: Option<openbindings::JsonValue>| {
                let prepared = schema.map(kind_data::prepare).transpose();
                let ruled = prepared.map(|schema| schema.map(|schema| Ruled { by, schema }));
                ruled.map_err(|why| Some(Arc::new(Undescribed::Unprepared(why))))
            };
            Described {
                source: prepared(description.source_data()),
                binding: prepared(description.binding_data()),
            }
        }
    }
}

/// What [assess] gives: [validate]'s outcome, and for a conformant document
/// its failing kind data.
pub struct Assessed<E> {
    pub outcome: Outcome,
    /// For a conformant document, and only then.
    pub kind_data: Option<KindData<E>>,
}

/// [validate], and for a conformant document [failing_kind_data] of the
/// document that same admission judged: the bytes are admitted once and
/// nothing passes between the two but the SDK's own document. `supplied` and
/// `control` are [failing_kind_data]'s. The judgement of the bytes is
/// synchronous, as [validate]'s, and runs whatever `control` says; only the
/// kind data observes it.
pub async fn assess<'d, D: KindDescriptor + 'd>(
    bytes: &[u8],
    supplied: impl Fn(&str) -> Option<&'d D>,
    control: CancellationToken,
) -> Assessed<D::Error> {
    assess_ruled(bytes, supplied, |_, _, _| false, control).await
}

/// [assess], with [failing_kind_data_ruled] in place of
/// [failing_kind_data]. `breaks` is given the implementation that described
/// the binding's kind, the document of the one admission and the binding's
/// key, as ob's rule takes the document under test.
pub async fn assess_ruled<'d, D: KindDescriptor + 'd>(
    bytes: &[u8],
    supplied: impl Fn(&str) -> Option<&'d D>,
    mut breaks: impl FnMut(&D, &ConformantDocument, &str) -> bool,
    control: CancellationToken,
) -> Assessed<D::Error> {
    let (outcome, conformant) = judged(bytes);
    let kind_data = match conformant {
        Some(document) => {
            let rule = |descriptor: &D, key: &str| breaks(descriptor, &document, key);
            Some(failing_kind_data_ruled(&document, supplied, rule, control).await)
        }
        None => None,
    };
    Assessed { outcome, kind_data }
}

/// The selected application OBI this host serves.
pub const OBI: &[u8] = include_bytes!("../validate.obi.json");

/// An implementation as trusted code supplies it: the operation of the
/// selected OBI it serves, by key or alias, and its function.
#[derive(Clone, Copy)]
pub struct Implementation {
    pub operation: &'static str,
    pub run: fn(&[u8]) -> Outcome,
}

pub const VALIDATE_DOCUMENT: Implementation = Implementation {
    operation: "validateDocument",
    run: validate,
};

#[derive(Debug, PartialEq, Eq)]
pub enum Refusal {
    /// Setup: the selected OBI declares a version outside the line ob reads.
    ObiUnsupported { declared: String },
    /// Setup: the selected OBI does not conform, or its conformance is
    /// undetermined. The conclusion keeps the two apart.
    ObiNotConformant(Conformance),
    /// Setup: the implementation names no operation the selected OBI
    /// declares, so nothing authorizes it.
    Undeclared(&'static str),
    /// Request: no operation was named.
    Missing,
    /// Request: the name identifies no operation of the selected OBI.
    Unknown(String),
    /// Request: an operation the selected OBI declares and this host does
    /// not serve, by its key.
    Unserved(String),
}

/// Admit `obi`, once, as the OBI an application selects, or refuse.
pub fn admit(obi: &[u8]) -> Result<ConformantDocument, Refusal> {
    let validation = document_limits::validate(obi).map_err(|refusal| Refusal::ObiUnsupported {
        declared: refusal.declared().to_owned(),
    })?;
    let conclusion = validation.report().conclusion;
    validation
        .conformant()
        .ok_or(Refusal::ObiNotConformant(conclusion))
}

/// The selected OBI, admitted once, and the implementation bound to the
/// canonical key of the operation it serves. Nothing is taken from the OBI's
/// bindings, sources, kinds or schemas, or from a request. `R` is the
/// implementation: by default a function, as [Implementation] names it,
/// which [Host::call] runs; or an `AsyncFn` of one request, whose work
/// [Host::serve] hands back to be awaited.
pub struct Host<R = fn(&[u8]) -> Outcome> {
    obi: ConformantDocument,
    key: String,
    run: R,
}

impl Host {
    /// [OBI]'s `validateDocument`, served by [validate].
    pub fn selected() -> Result<Self, Refusal> {
        Self::compose(OBI, VALIDATE_DOCUMENT)
    }

    /// Compose, or refuse before anything runs.
    pub fn compose(obi: &[u8], implementation: Implementation) -> Result<Self, Refusal> {
        Self::associate(admit(obi)?, implementation.operation, implementation.run)
    }

    /// Run the operation `name` identifies, by key or alias, if it is the
    /// one served. The bytes are passed as given: no schema of the OBI's
    /// is applied to them.
    pub fn call(&self, name: Option<&str>, bytes: &[u8]) -> Result<Outcome, Refusal> {
        self.identify(name)?;
        Ok((self.run)(bytes))
    }
}

impl<R> Host<R> {
    /// Associate `run`, as trusted code does, with the operation `operation`
    /// identifies, by key or alias, of `obi`: an OBI the application has
    /// already selected and admitted ([admit]). Refused before anything runs
    /// if `obi` declares no such operation.
    pub fn associate(
        obi: ConformantDocument,
        operation: &'static str,
        run: R,
    ) -> Result<Self, Refusal> {
        let key = obi
            .operation_identified_by(operation)
            .ok_or(Refusal::Undeclared(operation))?
            .key()
            .to_owned();
        Ok(Self { obi, key, run })
    }

    /// The key of the operation this host serves.
    pub fn key(&self) -> &str {
        &self.key
    }

    /// The work of the operation `name` identifies, by key or alias, for
    /// `request`, if it is the one served. The name is checked before `run`
    /// is called, so a refused request starts nothing. `request` is passed
    /// as given and the work is the implementation's own future: not
    /// polled, retried or kept here, and dropped with whatever it holds.
    pub fn serve<'h, A, O>(
        &'h self,
        name: Option<&str>,
        request: A,
    ) -> Result<impl Future<Output = O> + use<'h, R, A, O>, Refusal>
    where
        R: AsyncFn(A) -> O,
    {
        self.identify(name)?;
        Ok((self.run)(request))
    }

    /// Whether `name` identifies the operation served.
    fn identify(&self, name: Option<&str>) -> Result<(), Refusal> {
        let name = name
            .filter(|name| !name.is_empty())
            .ok_or(Refusal::Missing)?;
        let operation = (self.obi.operation_identified_by(name))
            .ok_or_else(|| Refusal::Unknown(name.to_owned()))?;
        if operation.key() != self.key {
            return Err(Refusal::Unserved(operation.key().to_owned()));
        }
        Ok(())
    }
}
