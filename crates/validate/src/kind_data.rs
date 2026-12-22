//! The count plain `ob validate` gives as `failingKindData`: of a conformant
//! document's sources and bindings, those whose data fails its kind's check.
//! Each kind's schemas come from the Kind Descriptor implementation the
//! caller selects for it. Which implementation answers a kind, how it is
//! asked, why it gives no verdict and every word are the caller's: ob ranks
//! its registry's providers and asks them on its runtime, and an embedder
//! supplies its own. [judge] is the one decision of an entry. [walk] is the
//! one walk, which ob's plain count, ob's --kinds and an embedder's count
//! ([failing_until]) all await: it alone orders the kinds and entries, keeps
//! each kind's schemas, selects an entry's part, judges and counts. Nothing
//! here lists, places or warns: --kinds words each judged entry it is handed.
use openbindings::{
    Binding, ConformantDocument, ExternalSchema, ExternalSchemaError, ExternalSchemas, JsonRef,
    JsonValue, PreparationFailure, PreparedSchema, Source, ValueOutcome, ValueProblem,
};
use openbindings_json_schema_evaluator::{DefaultEvaluator, DefaultValidator};
use std::{
    borrow::{Borrow, Cow},
    collections::{HashMap, hash_map},
};

/// The URI a kind's data schema is prepared at, as an independent resource.
pub const BASE: &str = "urn:openbindings:kind-data";

/// A kind's data schema as the SDK prepares it.
pub type Prepared = PreparedSchema<DefaultValidator>;

/// Why the SDK did not prepare a kind's data schema.
pub enum Unprepared {
    /// It did not admit the schema as a resource.
    Admission(ExternalSchemaError),
    /// It admitted the schema and could not prepare it.
    Preparation(PreparationFailure),
}

/// A kind's data schema, prepared on its own at [BASE].
pub fn prepare(schema: JsonValue) -> Result<Prepared, Unprepared> {
    ExternalSchemas::new([ExternalSchema {
        uri: BASE.into(),
        document: schema,
    }])
    .map_err(Unprepared::Admission)?
    .prepare(BASE, &DefaultEvaluator::new())
    .map_err(Unprepared::Preparation)
}

/// A source or binding whose data its kind judges.
#[derive(Clone, Debug)]
pub enum Entry {
    Source(Source),
    Binding(Binding),
}

impl Entry {
    pub fn key(&self) -> &str {
        match self {
            Self::Source(source) => source.key(),
            Self::Binding(binding) => binding.key(),
        }
    }

    /// The kind that judges its data: a binding's is its source's.
    pub fn kind(&self) -> String {
        match self {
            Self::Source(source) => source.kind().into_owned(),
            Self::Binding(binding) => binding.source().kind().into_owned(),
        }
    }

    pub fn value(&self) -> JsonRef<'_> {
        match self {
            Self::Source(source) => source.value(),
            Self::Binding(binding) => binding.value(),
        }
    }
}

/// Every source, then every binding, each in document order, as every list
/// ob prints (the SDK's are sorted).
pub fn entries(document: &ConformantDocument) -> impl Iterator<Item = Entry> {
    let sources = keys(document, "sources")
        .filter_map(move |key| document.source(&key))
        .map(Entry::Source);
    let bindings = keys(document, "bindings")
        .filter_map(move |key| document.binding(&key))
        .map(Entry::Binding);
    sources.chain(bindings)
}

/// The keys of one of the document's maps, in document order.
fn keys<'a>(document: &'a ConformantDocument, map: &str) -> impl Iterator<Item = Cow<'a, str>> {
    document
        .document()
        .value()
        .get(map)
        .and_then(|v| v.members())
        .into_iter()
        .flatten()
        .filter_map(|m| m.name.as_str())
}

/// What a kind's implementation describes of each part's data, prepared:
/// none where the kind carries no such data, or why there is no verdict, in
/// the caller's terms.
pub struct Described<S, E> {
    pub source: Result<Option<S>, E>,
    pub binding: Result<Option<S>, E>,
}

/// Why an entry gets no verdict, which is never counted, not even as 0.
pub enum NoVerdict<'a, E> {
    /// The kind's schema of the entry's part was not had, and why, in the
    /// caller's terms.
    Undescribed(&'a E),
    /// The evaluator gave no verdict on the data, or an undefined result.
    Undecided(ValueOutcome),
}

/// What a kind's check decides of one entry's data, before any wording.
pub enum Judgement<'a, E, R> {
    /// No verdict, and why.
    NoVerdict(NoVerdict<'a, E>),
    /// The entry holds no data and its kind carries none.
    Empty,
    /// It holds data its kind carries none of.
    Unexpected(JsonRef<'a>),
    /// It holds none where its kind gives a schema of it.
    Missing,
    /// Its data fails the schema, with the problems the evaluation gave. The
    /// rule is not asked.
    Fails(JsonRef<'a>, Vec<ValueProblem>),
    /// Its data satisfies the schema, and for a binding what the kind's
    /// rule says beyond it, where the kind has one.
    Satisfies(JsonRef<'a>, Option<R>),
}

impl<E, R> Judgement<'_, E, R> {
    /// Whether the entry fails its kind's check: none where there is no
    /// verdict. `breaks` says whether what the rule says counts; the rule is
    /// the implementation's, and that a binding it breaks fails is the count's.
    pub fn fails(&self, breaks: impl FnOnce(&R) -> bool) -> Option<bool> {
        match self {
            Self::NoVerdict(_) => None,
            Self::Empty => Some(false),
            Self::Unexpected(_) | Self::Missing | Self::Fails(..) => Some(true),
            Self::Satisfies(_, rule) => Some(rule.as_ref().is_some_and(breaks)),
        }
    }
}

/// The judgement of `entry` under `schema`, its kind's schema of the entry's
/// part. `evaluate` is the caller's call of the SDK's evaluation (ob's plain
/// count takes the cheap verdict, --kinds the explained one; the SDK gives
/// both the same verdict). `rule` is asked only for a binding whose data its
/// schema accepts, and is handed that schema.
pub fn judge<'a, S, E, R>(
    entry: &'a Entry,
    schema: &'a Result<Option<S>, E>,
    evaluate: impl FnOnce(&S, &JsonValue) -> ValueOutcome,
    rule: impl FnOnce(&S) -> Option<R>,
) -> Judgement<'a, E, R> {
    let schema = match schema {
        Ok(schema) => schema,
        Err(why) => return Judgement::NoVerdict(NoVerdict::Undescribed(why)),
    };
    match (schema, entry.value().get("data")) {
        (None, None) => Judgement::Empty,
        (None, Some(data)) => Judgement::Unexpected(data),
        (Some(_), None) => Judgement::Missing,
        (Some(schema), Some(data)) => match evaluate(schema, &data.to_owned()) {
            ValueOutcome::Fails { problems, .. } => Judgement::Fails(data, problems),
            ValueOutcome::Satisfies => {
                let rule = matches!(entry, Entry::Binding(_))
                    .then(|| rule(schema))
                    .flatten();
                Judgement::Satisfies(data, rule)
            }
            // No verdict, or an undefined result.
            outcome => Judgement::NoVerdict(NoVerdict::Undecided(outcome)),
        },
    }
}

/// The entries whose data fails its kind's check, the sources apart, as
/// ob's warning words them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Failing {
    pub sources: usize,
    pub bindings: usize,
}

/// The entries of `document` whose data fails its kind's check, each
/// [judge]d with the SDK's cheap verdict. `describe` gives a kind's
/// schemas, and is awaited once per kind, in the order of the kind's first
/// entry, before any entry is judged. `breaks` is whether a binding's data
/// breaks the kind's rule beyond its schema, handed the binding and the
/// schema `describe` gave that accepted its data: so the caller keeps with
/// each schema whatever its rule needs, such as the implementation that
/// described it (ob takes both from the provider its registry selects).
/// Each entry with no verdict goes to `unassessed`, in document order, and
/// is not counted. It judges every entry: [failing_until] with nothing that
/// stops it.
pub async fn failing<S, E>(
    document: &ConformantDocument,
    describe: impl AsyncFnMut(&str) -> Described<S, E>,
    breaks: impl FnMut(&Entry, &S) -> bool,
    unassessed: impl FnMut(&Entry, NoVerdict<'_, E>),
) -> Failing
where
    S: Borrow<Prepared>,
{
    failing_until(document, describe, breaks, || None, unassessed).await
}

/// [failing], with `stop` read before each entry whose part its kind
/// described, with a schema or none, and so before that entry's evaluation
/// and rule. Once it gives a cause, the entry is not judged: it goes to
/// `unassessed` as [NoVerdict::Undescribed] with that cause, its part
/// withheld. An entry judged before stays counted, and one whose part was
/// not had keeps its own cause, `stop` unread. `stop` is not read while the
/// kinds are described: a caller that stops there says so in what
/// `describe` gives.
pub async fn failing_until<S, E>(
    document: &ConformantDocument,
    describe: impl AsyncFnMut(&str) -> Described<S, E>,
    mut breaks: impl FnMut(&Entry, &S) -> bool,
    stop: impl FnMut() -> Option<E>,
    mut unassessed: impl FnMut(&Entry, NoVerdict<'_, E>),
) -> Failing
where
    S: Borrow<Prepared>,
{
    walk(
        document,
        describe,
        |schema: &S, data: &JsonValue| {
            let schema: &Prepared = schema.borrow();
            schema.evaluate(data)
        },
        |entry, schema| Some(breaks(entry, schema)),
        |broken: &bool| *broken,
        stop,
        |entry, judged, _| {
            if let Judgement::NoVerdict(why) = judged {
                unassessed(entry, why);
            }
        },
    )
    .await
}

/// The one walk: each entry of `document`, in document order, [judge]d with
/// `evaluate` and `rule`, counted where it fails, and handed to `judged` with
/// whether it was counted. `describe` and `stop` are [failing_until]'s: each
/// kind is described once, in the order of its first entry, before any entry
/// is judged, and an entry `stop` stops is handed over as
/// [NoVerdict::Undescribed] with that cause, neither evaluated nor put to the
/// rule. `breaks` is whether the rule's answer counts. An entry with no
/// verdict is never counted. ob's plain count passes the cheap verdict and
/// ignores what it is handed; --kinds passes the explained one, the rule's
/// own answer, and words each entry from it.
pub async fn walk<S, E, R>(
    document: &ConformantDocument,
    mut describe: impl AsyncFnMut(&str) -> Described<S, E>,
    mut evaluate: impl FnMut(&S, &JsonValue) -> ValueOutcome,
    mut rule: impl FnMut(&Entry, &S) -> Option<R>,
    mut breaks: impl FnMut(&R) -> bool,
    mut stop: impl FnMut() -> Option<E>,
    mut judged: impl FnMut(&Entry, Judgement<'_, E, R>, bool),
) -> Failing {
    let all: Vec<Entry> = entries(document).collect();
    // Each kind once, in the order of its first entry, and every kind before
    // any entry is judged.
    let mut described = HashMap::new();
    for entry in &all {
        if let hash_map::Entry::Vacant(vacant) = described.entry(entry.kind()) {
            let schemas = describe(vacant.key().as_str()).await;
            vacant.insert(schemas);
        }
    }
    let mut failing = Failing::default();
    for entry in &all {
        // Described above, for this same list.
        let schemas = &described[&entry.kind()];
        let (schema, count) = match entry {
            Entry::Source(_) => (&schemas.source, &mut failing.sources),
            Entry::Binding(_) => (&schemas.binding, &mut failing.bindings),
        };
        let stopped = match schema {
            Ok(_) => stop(),
            Err(_) => None,
        };
        if let Some(why) = stopped {
            judged(
                entry,
                Judgement::NoVerdict(NoVerdict::Undescribed(&why)),
                false,
            );
            continue;
        }
        let judgement = judge(entry, schema, &mut evaluate, |schema| rule(entry, schema));
        let fails = judgement.fails(&mut breaks) == Some(true);
        *count += usize::from(fails);
        judged(entry, judgement, fails);
    }
    failing
}
