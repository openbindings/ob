//! What a conformant document's sources and bindings hold, against the data
//! schemas their kinds describe: every entry in ob's order ([entries]), what
//! its kind's check decides of one ([judge]), and which entries count as
//! failing ([Failing]). Which implementation describes a kind, how it is
//! asked, its rule beyond the schemas and every word are the caller's.
//!
//! Nothing here waits or keeps a loop: a caller asks for each kind's schemas
//! as it meets one, at once or by awaiting them, and may stop after any entry.
use openbindings::{
    Binding, ConformantDocument, ExternalSchema, ExternalSchemaError, ExternalSchemas, JsonRef,
    JsonValue, PreparationFailure, PreparedSchema, Source, ValueOutcome, ValueProblem,
};
use openbindings_json_schema_evaluator::{DefaultEvaluator, DefaultValidator};
use std::borrow::Cow;

/// The URI a kind's data schema is prepared at, as an independent resource.
pub const BASE: &str = "urn:openbindings:kind-data";

/// Why the SDK did not prepare a kind's data schema.
pub enum Unprepared {
    /// It did not admit the schema as a resource.
    Admission(ExternalSchemaError),
    /// It admitted the schema and could not prepare it.
    Preparation(PreparationFailure),
}

/// A kind's data schema, prepared on its own at [BASE].
pub fn prepare(schema: JsonValue) -> Result<PreparedSchema<DefaultValidator>, Unprepared> {
    ExternalSchemas::new([ExternalSchema {
        uri: BASE.into(),
        document: schema,
    }])
    .map_err(Unprepared::Admission)?
    .prepare(BASE, &DefaultEvaluator::new())
    .map_err(Unprepared::Preparation)
}

/// A source or binding whose data its kind judges.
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

/// What a kind describes of each part's data, prepared: none where the kind
/// carries no such data, or why there is no schema, in the caller's terms.
pub struct Described<S, E> {
    pub source: Result<Option<S>, E>,
    pub binding: Result<Option<S>, E>,
}

/// What a kind's check decides of one entry's data, before any wording.
pub enum Judgement<'a, E, R> {
    /// No verdict: the kind's schema of the part was not had, and why.
    Undescribed(&'a E),
    /// No verdict: the evaluator gave none on the data, or an undefined
    /// result.
    Undecided(ValueOutcome),
    /// The entry holds no data and its kind carries none.
    Empty,
    /// It holds data its kind carries none of.
    Unexpected(JsonRef<'a>),
    /// It holds none where its kind gives a schema of it.
    Missing,
    /// Its data fails the schema. The kind's rule is not asked.
    Fails(JsonRef<'a>, Vec<ValueProblem>),
    /// Its data satisfies the schema, and for a binding what the kind's rule
    /// beyond the schema says of it.
    Satisfies(JsonRef<'a>, Option<R>),
}

/// The judgement of `entry` by what its kind describes. `evaluate` is the
/// caller's call of the SDK's evaluation, cheap or explained, which give one
/// verdict. `rule` is the kind's rule beyond its schema, asked only of a
/// binding whose data the schema accepts.
pub fn judge<'a, S, E, R>(
    entry: &'a Entry,
    kind: &'a Described<S, E>,
    evaluate: impl FnOnce(&S, &JsonValue) -> ValueOutcome,
    rule: impl FnOnce() -> R,
) -> Judgement<'a, E, R> {
    let schema = match entry {
        Entry::Source(_) => &kind.source,
        Entry::Binding(_) => &kind.binding,
    };
    match (schema, entry.value().get("data")) {
        (Err(why), _) => Judgement::Undescribed(why),
        (Ok(None), None) => Judgement::Empty,
        (Ok(None), Some(data)) => Judgement::Unexpected(data),
        (Ok(Some(_)), None) => Judgement::Missing,
        (Ok(Some(schema)), Some(data)) => match evaluate(schema, &data.to_owned()) {
            ValueOutcome::Fails { problems, .. } => Judgement::Fails(data, problems),
            ValueOutcome::Satisfies => {
                Judgement::Satisfies(data, matches!(entry, Entry::Binding(_)).then(rule))
            }
            outcome => Judgement::Undecided(outcome),
        },
    }
}

/// The entries whose data fails its kind's check, the sources apart.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Failing {
    pub sources: usize,
    pub bindings: usize,
}

impl Failing {
    /// Counts `entry` where its judgement fails it, and says whether it did.
    /// An entry with no verdict is never counted. `breaks` is whether what
    /// the kind's rule says of a binding fails it.
    pub fn count<E, R>(
        &mut self,
        entry: &Entry,
        judgement: &Judgement<'_, E, R>,
        breaks: impl FnOnce(&R) -> bool,
    ) -> bool {
        let fails = match judgement {
            Judgement::Undescribed(_) | Judgement::Undecided(_) | Judgement::Empty => false,
            Judgement::Unexpected(_) | Judgement::Missing | Judgement::Fails(..) => true,
            Judgement::Satisfies(_, rule) => rule.as_ref().is_some_and(breaks),
        };
        match entry {
            Entry::Source(_) => self.sources += usize::from(fails),
            Entry::Binding(_) => self.bindings += usize::from(fails),
        }
        fails
    }

    pub fn total(&self) -> usize {
        self.sources + self.bindings
    }
}
