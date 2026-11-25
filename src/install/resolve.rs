use super::{
    Result,
    bridge::{Delegate, Unasked, warning},
    store::{Registration, Store},
    table,
};
use crate::{
    json::Json,
    kinds::{Cause, Provider, Registry},
};
use openbindings_internal_json::decimal::Decimal;
use openbindings_invocation::INVOKE_BINDING;
use openbindings_kind_description::KindSummary;
use openbindings_source_pull::PULL_SOURCE;
use std::rc::Rc;

struct Observation {
    row: Registration,
    adapter: Rc<Delegate>,
    kinds: std::result::Result<Vec<KindSummary>, Unasked>,
}
/// The readable registrations for a job, or for any job, with a warning
/// for each record skipped and the IDs of those that could not be read,
/// each with why.
struct Registrations {
    rows: Vec<Registration>,
    warnings: Vec<String>,
    unreadable: Vec<(String, Cause)>,
}
fn registrations(filter: Option<&str>) -> Result<Registrations> {
    let store = Store::read()?;
    let mut found = Registrations {
        rows: Vec::new(),
        warnings: Vec::new(),
        unreadable: Vec::new(),
    };
    let mut budget = super::SnapshotBudget::default();
    for id in store.scan(&mut found.warnings)? {
        let row = match store.listed(&id, &mut found.warnings)? {
            Some(Ok(row)) => row,
            Some(Err(why)) => {
                found.unreadable.push((id, Cause::new(why, None)));
                continue;
            }
            None => continue,
        };
        if filter.is_none_or(|j| row.settings.jobs.contains(j)) {
            budget.charge(row.document.document().retained_bytes() + row.metadata_bytes())?;
            found.rows.push(row);
        }
    }
    Ok(found)
}
async fn observe(builtins: Rc<Registry>, row: Registration) -> Observation {
    let adapter = Rc::new(Delegate::new(
        row.id.clone(),
        row.document.clone(),
        builtins,
    ));
    let kinds = adapter.ask().await;
    Observation {
        row,
        adapter,
        kinds,
    }
}
fn supports(summary: &KindSummary, job: &str) -> bool {
    let key = if job == "pull" {
        PULL_SOURCE
    } else {
        INVOKE_BINDING
    };
    summary.supports().any(|s| s.as_str() == Some(key))
}
fn preference<'a>(row: &'a Registration, job: &str) -> &'a str {
    row.settings
        .preferences
        .get(job)
        .map_or("0", String::as_str)
}
impl Observation {
    fn register(&self, registry: &mut Registry, budget: &mut super::SnapshotBudget) -> Result<()> {
        let Ok(advertised) = &self.kinds else {
            return Ok(());
        };
        let rank = |j: &str| {
            self.row
                .settings
                .jobs
                .contains(j)
                .then(|| Rc::new(Decimal::parse(preference(&self.row, j))))
        };
        let (pull_rank, invoke_rank) = (rank("pull"), rank("invoke"));
        for kind in advertised {
            let pull = pull_rank
                .as_ref()
                .filter(|_| supports(kind, "pull"))
                .cloned();
            let invoke = invoke_rank
                .as_ref()
                .filter(|_| supports(kind, "invoke"))
                .cloned();
            if let Some(name) = kind.kind().as_str() {
                // The inventory retains the summary, a provider row, and up to
                // one selected entry and its index key. Charge before retaining.
                budget.charge(kind.value().value().bytes().len() + 3 * name.len() + 512)?;
                let mut provider = Provider::new(name, &self.row.id, self.adapter.clone())
                    .with_checker(self.adapter.clone());
                if let Some(rank) = pull {
                    provider = provider.with_pull_rank(self.adapter.clone(), (*rank).clone());
                }
                if let Some(rank) = invoke {
                    let adapter = self.adapter.clone();
                    provider = provider
                        .with_invoke_rank(self.adapter.clone(), (*rank).clone())
                        .with_carrier(Rc::new(move |error| adapter.carried(error)));
                }
                registry.register(provider.advertised(kind.clone()));
            }
        }
        Ok(())
    }
}
/// Whether built-in support covers `job` for `kind`.
fn built_in(builtins: &Registry, job: &str, kind: &str) -> bool {
    builtins.iter().any(|p| {
        p.kind() == kind
            && if job == "pull" {
                p.puller().is_some()
            } else {
                p.invoker().is_some()
            }
    })
}
/// Whether the delegate's answer could decide which provider serves one of
/// `kinds`, by the job's rule (ob delegate --help): for some job it is
/// registered for, built-in support does not cover one of the kinds, or
/// the delegate's preference ranks it above built-in support's fixed 0.
/// Otherwise built-in support outranks it for every one of them, winning
/// at an equal preference, whatever the delegate would answer.
fn could_decide(builtins: &Registry, row: &Registration, kinds: &[String]) -> bool {
    let zero = Decimal::parse("0");
    row.settings.jobs.iter().any(|job| {
        Decimal::parse(preference(row, job)).compare(&zero) == std::cmp::Ordering::Greater
            || kinds.iter().any(|kind| !built_in(builtins, job, kind))
    })
}
/// Built-in support and the delegates registered for `job`, or for any job.
/// Only those delegates are asked which kinds they support; given `kinds`,
/// only those whose answer could decide which provider serves one of them.
/// The registry then answers for those kinds alone.
pub(crate) async fn installed(
    builtins: Registry,
    job: Option<&str>,
    kinds: Option<&[String]>,
) -> Result<(Registry, Vec<String>)> {
    let mut found = registrations(job)?;
    if let Some(kinds) = kinds {
        found.rows.retain(|row| could_decide(&builtins, row, kinds));
    }
    let (mut registry, warnings) = assemble(builtins, found.rows).await?;
    // A record ob cannot read might have supported a kind: like a delegate
    // that cannot be asked, it leaves no verdict where it might have.
    for (id, why) in found.unreadable {
        registry.unavailable(id, why);
    }
    Ok((
        registry,
        found.warnings.into_iter().chain(warnings).collect(),
    ))
}
pub(super) async fn assemble(
    mut registry: Registry,
    rows: Vec<Registration>,
) -> Result<(Registry, Vec<String>)> {
    let builtins = Rc::new(registry.clone());
    let mut budget = super::SnapshotBudget::default();
    let mut warnings = Vec::new();
    for row in rows {
        let o = observe(builtins.clone(), row).await;
        if let Err(cause) = &o.kinds {
            let cause = cause.cause();
            warnings.push(warning(&o.row.id, &cause));
            registry.unavailable(o.row.id.clone(), cause);
        }
        o.register(&mut registry, &mut budget)?;
    }
    Ok((registry, warnings))
}

/// One provider ob considers for a job on a kind: built-in support, or a
/// delegate registered for the job, with its effective preference and
/// whether it supports the kind, or why it could not be asked.
struct Candidate {
    provider: String,
    name: Option<String>,
    preference: String,
    rank: Decimal,
    supported: std::result::Result<bool, Cause>,
}
impl Candidate {
    fn builtin(registry: &Registry, job: &str, kind: &str) -> Self {
        Self {
            provider: "built-in".into(),
            name: None,
            preference: "0".into(),
            rank: Decimal::parse("0"),
            supported: Ok(built_in(registry, job, kind)),
        }
    }
    fn delegate(o: &Observation, job: &str, kind: &str) -> Self {
        let supported = match &o.kinds {
            Ok(items) => Ok(items
                .iter()
                .any(|k| k.kind().as_str() == Some(kind) && supports(k, job))),
            Err(unasked) => Err(unasked.cause()),
        };
        let preference = preference(&o.row, job).to_owned();
        Self {
            name: Some(o.row.name()),
            provider: o.row.id.clone(),
            rank: Decimal::parse(&preference),
            preference,
            supported,
        }
    }
    /// The provider as the jobs table names it: built in, or the delegate's
    /// registration ID and its OBI's name.
    fn label(&self) -> String {
        match &self.name {
            Some(name) => format!("{} ({name})", self.provider),
            None => "built in".into(),
        }
    }
    fn report(&self) -> Json {
        let mut fields = vec![
            ("provider", Json::string(&self.provider)),
            (
                "preference",
                Json::Exact(
                    openbindings::JsonValue::parse(&self.preference).expect("admitted preference"),
                ),
            ),
        ];
        match &self.supported {
            Ok(yes) => fields.push(("supported", Json::Bool(*yes))),
            Err(cause) => {
                fields.push(("answered", Json::Bool(false)));
                fields.extend(unavailable(cause));
            }
        }
        Json::Object(fields)
    }
}
/// What ob kind's report says of a delegate that could not be asked, after
/// its ID: the members of an entry of unasked, and of a candidate that did
/// not answer.
pub(crate) fn unavailable(cause: &Cause) -> Vec<(&'static str, Json)> {
    let mut fields = vec![
        ("reason", Json::string("delegate-unavailable")),
        ("message", Json::string(cause.message())),
    ];
    if let Some(code) = cause.code() {
        fields.push(("code", Json::string(code)));
    }
    fields
}
/// The part of the job's rule (ob delegate --help) that decided.
#[derive(Clone, Copy)]
enum Reason {
    OnlySupporter,
    HigherPreference,
    BuiltInAtTie,
    EarlierRegistration,
}
impl Reason {
    /// Why `winner` is used, `runner` the next provider that answered that
    /// it supports the kind.
    fn new(winner: &Candidate, runner: Option<&Candidate>) -> Self {
        match runner {
            None => Self::OnlySupporter,
            Some(other) if winner.rank != other.rank => Self::HigherPreference,
            _ if winner.provider == "built-in" => Self::BuiltInAtTie,
            _ => Self::EarlierRegistration,
        }
    }
    /// The reason in ob kind's JSON report.
    fn key(self) -> &'static str {
        match self {
            Self::OnlySupporter => "only-supporter",
            Self::HigherPreference => "higher-preference",
            Self::BuiltInAtTie => "built-in-at-tie",
            Self::EarlierRegistration => "earlier-registration",
        }
    }
    /// The reason in the jobs table. `unasked`: a delegate that could not
    /// be asked might support the kind too (choice 75).
    fn text(self, unasked: bool) -> &'static str {
        match self {
            Self::OnlySupporter if unasked => "the only one that answered for the kind",
            Self::OnlySupporter => "the only one that supports the kind",
            Self::HigherPreference => "the higher preference",
            Self::BuiltInAtTie => "built-in support first at equal preference",
            Self::EarlierRegistration => "the earlier registration",
        }
    }
}

/// What ob would use for one job on a kind, and why: the job's rule (ob
/// delegate --help) applied to built-in support and each delegate
/// registered for the job, as ob kind <kind> shows it (choice 68).
pub(crate) struct Choice {
    job: &'static str,
    /// Every provider considered, eligible or not, in rank order.
    candidates: Vec<Candidate>,
    /// The candidate ob uses, and the part of the rule that decided.
    winner: Option<(usize, Reason)>,
    /// Whether a delegate registered for the job could not be asked, or one
    /// whose record ob cannot read, which may be registered for it.
    unasked: bool,
}
impl Choice {
    /// `unread`: the record of some registration could not be read.
    fn new(job: &'static str, mut candidates: Vec<Candidate>, unread: bool) -> Self {
        // Stable sort preserves built-in-first and registration order at ties.
        candidates.sort_by(|a, b| b.rank.compare(&a.rank));
        let mut eligible = candidates
            .iter()
            .enumerate()
            .filter(|(_, c)| matches!(c.supported, Ok(true)));
        let winner = eligible
            .next()
            .map(|(i, c)| (i, Reason::new(c, eligible.next().map(|(_, c)| c))));
        Self {
            unasked: unread || candidates.iter().any(|c| c.supported.is_err()),
            job,
            candidates,
            winner,
        }
    }
    /// Whether the delegate `id` could not be asked and ranks above the
    /// provider chosen, so it might have been chosen.
    fn passed_over(&self, id: &str) -> bool {
        self.winner.is_some_and(|(index, _)| {
            self.candidates[..index]
                .iter()
                .any(|c| c.provider == id && c.supported.is_err())
        })
    }
    /// The job's row: the job, the provider ob would use, and why.
    pub(crate) fn row(&self) -> Vec<String> {
        let (provider, why) = match self.winner {
            Some((index, reason)) => (self.candidates[index].label(), reason.text(self.unasked)),
            // A delegate that could not be asked might support it.
            None if self.unasked => (
                "none".into(),
                "nothing that could be asked supports the kind",
            ),
            None => ("none".into(), "nothing supports the kind"),
        };
        vec![self.job.into(), provider, why.into()]
    }
    /// The job's entry in ob kind's JSON report: job, provider and reason
    /// (both absent when nothing supports the kind), and the candidates.
    pub(crate) fn report(&self) -> Json {
        let mut fields = vec![("job", Json::string(self.job))];
        if let Some((index, reason)) = self.winner {
            fields.extend([
                ("provider", Json::string(&self.candidates[index].provider)),
                ("reason", Json::string(reason.key())),
            ]);
        }
        fields.push((
            "candidates",
            Json::Array(self.candidates.iter().map(Candidate::report).collect()),
        ));
        Json::Object(fields)
    }
}
/// The jobs table ob kind <kind> ends with, one row per job (S8).
pub(crate) fn jobs_table(choices: &[Choice]) -> String {
    let mut rows = vec![vec!["JOB".into(), "PROVIDER".into(), "REASON".into()]];
    rows.extend(choices.iter().map(Choice::row));
    table(&rows, &[3, 3])
}

/// What ob kind <kind> consults: the registry, with every registered
/// delegate asked once, and what ob would use for pull and invoke on the
/// kind. Explaining the choice lists every candidate, so every delegate is
/// asked, as no command that only does a job needs (installed). A delegate
/// that could not be asked is named in a warning, which says when its
/// preference ranked it above the provider chosen.
pub(crate) async fn survey(
    builtins: Registry,
    kind: &str,
) -> Result<(Registry, Vec<Choice>, Vec<String>)> {
    let found = registrations(None)?;
    let unread = !found.unreadable.is_empty();
    let (mut registry, choices, warnings) = survey_rows(builtins, found.rows, unread, kind).await?;
    for (id, why) in found.unreadable {
        registry.unavailable(id, why);
    }
    Ok((
        registry,
        choices,
        found.warnings.into_iter().chain(warnings).collect(),
    ))
}
/// [survey] over `rows`, `unread` saying whether there are registrations
/// beside them whose records could not be read.
pub(super) async fn survey_rows(
    builtins: Registry,
    rows: Vec<Registration>,
    unread: bool,
    kind: &str,
) -> Result<(Registry, Vec<Choice>, Vec<String>)> {
    let shared = Rc::new(builtins.clone());
    let mut registry = builtins.clone();
    let mut budget = super::SnapshotBudget::default();
    let mut observations = Vec::new();
    for row in rows {
        let o = observe(shared.clone(), row).await;
        if let Err(cause) = &o.kinds {
            registry.unavailable(o.row.id.clone(), cause.cause());
        }
        o.register(&mut registry, &mut budget)?;
        observations.push(o);
    }
    let choices: Vec<_> = ["pull", "invoke"]
        .into_iter()
        .map(|job| {
            let delegates = observations
                .iter()
                .filter(|o| o.row.settings.jobs.contains(job))
                .map(|o| Candidate::delegate(o, job, kind));
            let candidates = std::iter::once(Candidate::builtin(&builtins, job, kind))
                .chain(delegates)
                .collect();
            Choice::new(job, candidates, unread)
        })
        .collect();
    let warnings = observations
        .iter()
        .filter_map(|o| {
            let cause = o.kinds.as_ref().err()?;
            let mut warning = warning(&o.row.id, &cause.cause());
            if choices.iter().any(|c| c.passed_over(&o.row.id)) {
                warning.push_str("; it might have ranked above the provider chosen");
            }
            Some(warning)
        })
        .collect();
    Ok((registry, choices, warnings))
}
