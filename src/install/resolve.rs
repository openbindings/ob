use super::{
    Result,
    bridge::{Delegate, Unasked, unanswered, undescribed, warning},
    store::{Registration, Store},
    table,
};
use crate::{
    json::Json,
    kinds::{Cause, Provider, Registry, Role},
    text::visible,
};
use openbindings_internal_json::decimal::Decimal;
use openbindings_invocation::CancellationToken;
use openbindings_kind_description::{
    DESCRIBE_KIND, DescribeKindRequest, KindDescription, KindDescriptorExt, KindSummary,
};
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
/// Whether a listing claims support for the kind for `role`'s job.
fn lists(summary: &KindSummary, role: Role) -> bool {
    let operation = role.job().map(|(_, operation)| operation);
    summary.supports().any(|s| s.as_str() == operation)
}
/// The role the job named `job` is done in.
fn role(job: &str) -> Role {
    if job == "pull" {
        Role::Pull
    } else {
        Role::Invoke
    }
}
/// What `provider` says of its kind.
async fn describe(provider: &Provider) -> Described {
    let request = DescribeKindRequest::new(provider.kind()).map_err(|_| {
        let why = "the kind must be a nonempty exact string";
        (why.to_owned(), Cause::new(why, None))
    })?;
    let described = provider
        .descriptor()
        .describe_kind(request, CancellationToken::new())
        .await;
    described.map_err(|error| {
        let (sentence, _) = undescribed(provider.origin(), provider.kind(), &error);
        (sentence, unanswered(DESCRIBE_KIND, &error).cause())
    })
}
/// A kind's description, or that the delegate could not describe it, as
/// ob's sentence, and why.
type Described = std::result::Result<KindDescription, (String, Cause)>;

/// Why a delegate was passed over for a kind its listing names.
enum Why {
    /// It could not describe the kind: ob's sentence.
    Undescribed(String),
    /// Its description lacks the job its listing claims, or, `listed` being
    /// false, that the description alone could have given it.
    Lacks { role: Role, listed: bool },
}
struct PassedOver {
    id: String,
    why: Why,
}
impl PassedOver {
    fn warning(&self, kind: &str) -> Option<String> {
        match &self.why {
            Why::Undescribed(sentence) => Some(sentence.clone()),
            Why::Lacks { role, listed: true } => lacks(&self.id, kind, *role),
            Why::Lacks { .. } => None,
        }
    }
}
/// That the delegate's two answers disagree about a job: its description
/// decides (choice 77).
fn lacks(id: &str, kind: &str, role: Role) -> Option<String> {
    let (job, _) = role.job()?;
    Some(format!(
        "delegate {} lists {} for {job}, but its description does not",
        visible(id),
        visible(kind)
    ))
}
/// Settle which provider of `kind` the registry gives for `roles`, tried in
/// order, before any check, pull or call begins (choice 77): the one ranked
/// first is asked to describe the kind, and, where it cannot, or its
/// description lacks the job, it is passed over and the next is asked.
/// Built-in support is ob's own, and is not asked. When none is left, the
/// first that could not describe the kind stays, so that failure is the
/// command's error, except for a call, whose error is that nothing this ob
/// has can make it.
async fn settle(registry: &mut Registry, kind: &str, roles: &[Role]) -> Vec<PassedOver> {
    let mut passed: Vec<PassedOver> = Vec::new();
    let undescribed = |passed: &[PassedOver], id: &str| {
        (passed.iter()).any(|p| p.id == id && matches!(p.why, Why::Undescribed(_)))
    };
    let mut settled = false;
    'roles: for &role in roles {
        let ranked: Vec<Provider> = registry.ranked(kind, role).into_iter().cloned().collect();
        for provider in ranked {
            let id = provider.origin();
            if undescribed(&passed, id) {
                continue;
            }
            let why = if id == "built-in" {
                settled = true;
                break 'roles;
            } else {
                match describe(&provider).await {
                    Ok(description) if role.described(&description) => {
                        settled = true;
                        break 'roles;
                    }
                    Ok(_) => Why::Lacks {
                        role,
                        listed: provider.summary().is_some_and(|s| lists(s, role)),
                    },
                    Err((sentence, _)) => Why::Undescribed(sentence),
                }
            };
            passed.push(PassedOver { id: id.into(), why });
        }
    }
    if !settled
        && roles != [Role::Invoke]
        && let Some(first) = (passed.iter()).position(|p| matches!(p.why, Why::Undescribed(_)))
    {
        passed.remove(first);
    }
    for PassedOver { id, why } in &passed {
        registry.pass_over(
            kind,
            id,
            match why {
                Why::Undescribed(_) => None,
                Why::Lacks { role, .. } => Some(*role),
            },
        );
    }
    passed
}
fn preference<'a>(row: &'a Registration, job: &str) -> &'a str {
    row.settings
        .preferences
        .get(job)
        .map_or("0", String::as_str)
}
impl Observation {
    /// `wanted`: the kinds whose descriptions decide what the delegate is a
    /// candidate for ([settle]); for any other, its listing does.
    fn register(
        &self,
        registry: &mut Registry,
        wanted: &[String],
        budget: &mut super::SnapshotBudget,
    ) -> Result<()> {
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
            let described = wanted.iter().any(|w| kind.kind().as_str() == Some(w));
            let ranked = |rank: &Option<Rc<Decimal>>, role| {
                rank.clone().filter(|_| described || lists(kind, role))
            };
            let pull = ranked(&pull_rank, Role::Pull);
            let invoke = ranked(&invoke_rank, Role::Invoke);
            if let Some(name) = kind.kind().as_str() {
                // The inventory retains the summary, a provider row, and up to
                // one selected entry and its index key. Charge before retaining.
                budget.charge(kind.value().value().bytes().len() + 3 * name.len() + 512)?;
                let adapter = self.adapter.clone();
                let mut provider = Provider::new(name, &self.row.id, self.adapter.clone())
                    .with_checker(self.adapter.clone())
                    .with_route(Rc::new(move |op| {
                        let adapter = adapter.clone();
                        Box::pin(async move { Some(adapter.unreachable(op).await?.cause()) })
                    }));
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
impl Observation {
    /// The delegate's listing of `kind`, when it has one.
    fn lists(&self, kind: &str) -> Option<&KindSummary> {
        let listed = self.kinds.as_ref().ok()?;
        listed.iter().find(|k| k.kind().as_str() == Some(kind))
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
        let above =
            Decimal::parse(preference(row, job)).compare(&zero) == std::cmp::Ordering::Greater;
        (kinds.iter()).any(|kind| above || !built_in(builtins, job, kind))
    })
}
/// Built-in support and the delegates registered for `job`, or for any job.
/// Only those delegates are asked which kinds they support; given `kinds`,
/// only those whose answer could decide which provider serves one of them.
/// The registry then answers for those kinds alone, with each settled by
/// description ([settle]).
pub(crate) async fn installed(
    builtins: Registry,
    job: Option<&str>,
    kinds: Option<&[String]>,
) -> Result<(Registry, Vec<String>)> {
    let mut found = registrations(job)?;
    if let Some(kinds) = kinds {
        found.rows.retain(|row| could_decide(&builtins, row, kinds));
    }
    let wanted = kinds.unwrap_or_default();
    let (mut registry, mut warnings) = assemble(builtins, found.rows, wanted).await?;
    let job = job.map(|job| [role(job)]);
    let roles = job.as_ref().map_or(&Role::ALL[..], |role| &role[..]);
    for kind in wanted {
        let passed = settle(&mut registry, kind, roles).await;
        warnings.extend(passed.iter().filter_map(|p| p.warning(kind)));
    }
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
    wanted: &[String],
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
        o.register(&mut registry, wanted, &mut budget)?;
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
    /// Its listing claims support for the job its description lacks.
    lacks: bool,
}
impl Candidate {
    fn builtin(registry: &Registry, job: &str, kind: &str) -> Self {
        Self {
            provider: "built-in".into(),
            name: None,
            preference: "0".into(),
            rank: Decimal::parse("0"),
            supported: Ok(built_in(registry, job, kind)),
            lacks: false,
        }
    }
    /// The delegate's answer about `kind`: what its description says, where
    /// its listing names the kind, `described` being that description.
    fn delegate(o: &Observation, job: &str, kind: &str, described: Option<&Described>) -> Self {
        let role = role(job);
        let supported = match (&o.kinds, described) {
            (Err(unasked), _) => Err(unasked.cause()),
            (Ok(_), None) => Ok(false),
            (Ok(_), Some(Ok(description))) => Ok(role.described(description)),
            (Ok(_), Some(Err((_, cause)))) => Err(cause.clone()),
        };
        let listed = o.lists(kind).is_some_and(|summary| lists(summary, role));
        let lacks = listed && matches!(supported, Ok(false));
        let preference = preference(&o.row, job).to_owned();
        Self {
            name: Some(o.row.name()),
            provider: o.row.id.clone(),
            rank: Decimal::parse(&preference),
            preference,
            supported,
            lacks,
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
    /// Whether the delegate `id` could not be asked, or to describe the
    /// kind, or lacks the job its listing claims, and ranks above the
    /// provider chosen, so it might have been chosen.
    fn passed_over(&self, id: &str) -> bool {
        self.winner.is_some_and(|(index, _)| {
            self.candidates[..index]
                .iter()
                .any(|c| c.provider == id && (c.supported.is_err() || c.lacks))
        })
    }
    /// Whether the listing of the delegate `id` claims the job its
    /// description lacks.
    fn lacked(&self, id: &str) -> bool {
        self.candidates.iter().any(|c| c.provider == id && c.lacks)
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
/// asked, and to describe the kind where its listing names it, as no
/// command that only does a job needs (installed). A delegate that could not
/// be asked, or whose description fails or lacks a job it lists, is named in
/// a warning, which says when its preference ranked it above the provider
/// chosen.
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
    let wanted = [kind.to_owned()];
    let mut registry = builtins.clone();
    let mut budget = super::SnapshotBudget::default();
    let mut observations = Vec::new();
    for row in rows {
        let o = observe(shared.clone(), row).await;
        if let Err(cause) = &o.kinds {
            registry.unavailable(o.row.id.clone(), cause.cause());
        }
        o.register(&mut registry, &wanted, &mut budget)?;
        let provider = (registry.iter())
            .find(|p| p.kind() == kind && p.origin() == o.row.id)
            .cloned();
        let described = match provider {
            Some(provider) => Some(describe(&provider).await),
            None => None,
        };
        observations.push((o, described));
    }
    settle(&mut registry, kind, &Role::ALL).await;
    // What ob kind <kind> describes the kind with: one it cannot use is the
    // command's error, and not a warning too.
    let consulted = registry.get(kind).map(|p| p.origin().to_owned());
    let choices: Vec<_> = ["pull", "invoke"]
        .into_iter()
        .map(|job| {
            let delegates = observations
                .iter()
                .filter(|(o, _)| o.row.settings.jobs.contains(job))
                .map(|(o, described)| Candidate::delegate(o, job, kind, described.as_ref()));
            let candidates = std::iter::once(Candidate::builtin(&builtins, job, kind))
                .chain(delegates)
                .collect();
            Choice::new(job, candidates, unread)
        })
        .collect();
    let mut warnings = Vec::new();
    for (o, described) in &observations {
        let id = &o.row.id;
        let mut warn = |text: String, above: bool| {
            let suffix = "; it might have ranked above the provider chosen";
            warnings.push(text + if above { suffix } else { "" });
        };
        let above = choices.iter().any(|c| c.passed_over(id));
        match (&o.kinds, described) {
            (Err(unasked), _) => warn(warning(id, &unasked.cause()), above),
            (Ok(_), Some(Err((sentence, _)))) if consulted.as_ref() != Some(id) => {
                warn(sentence.clone(), above);
            }
            _ => {
                for choice in choices.iter().filter(|c| c.lacked(id)) {
                    if let Some(text) = lacks(id, kind, role(choice.job)) {
                        warn(text, choice.passed_over(id));
                    }
                }
            }
        }
    }
    Ok((registry, choices, warnings))
}
