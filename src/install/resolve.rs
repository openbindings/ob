use super::{
    Result,
    bridge::{Delegate, Unasked, unanswered, undescribed, warning},
    store::{Registration, Store},
    table,
};
use crate::{
    json::Json,
    kinds::{Cause, Provider, Registry, Role},
    output::Warning,
    text::visible,
};
use openbindings_internal_json::decimal::Decimal;
use openbindings_invocation::CancellationToken;
use openbindings_kind_description::{
    DESCRIBE_KIND, DescribeKindRequest, KindDescription, KindDescriptorExt, KindSummary,
};
use std::rc::Rc;

/// What a delegate answered when asked which kinds it supports.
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
    warnings: Vec<Warning>,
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
/// Whether a delegate is registered for calls, or a registration that ob
/// cannot read may be one.
pub(super) fn may_invoke() -> bool {
    registrations(Some("invoke")).map_or(true, |found| {
        !found.rows.is_empty() || !found.unreadable.is_empty()
    })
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
    summary
        .supports()
        .any(|s| s.as_str().as_deref() == operation)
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
    fn warning(&self, kind: &str, instead: &str) -> Option<Warning> {
        let (cause, step) = match &self.why {
            Why::Undescribed(sentence) => (
                sentence.clone(),
                "check the service before you retry the command",
            ),
            Why::Lacks { role, listed: true } => (lacks(&self.id, kind, *role)?, ALIGN_DESC),
            Why::Lacks { .. } => return None,
        };
        Some(Warning::new(cause + instead).hints(vec![super::bridge::owner_step(&self.id, step)]))
    }
}
/// That the delegate's two answers disagree about a job: its description
/// decides (choice 77).
const ALIGN_DESC: &str = "make listKinds and describeKind agree about the kind's support";
fn lacks(id: &str, kind: &str, role: Role) -> Option<String> {
    let (job, _) = role.job()?;
    Some(format!(
        "delegate {} lists {} for {job}, but its description does not",
        visible(id),
        visible(kind)
    ))
}
fn preference<'a>(row: &'a Registration, job: &str) -> &'a str {
    row.settings
        .preferences
        .get(job)
        .map_or("0", String::as_str)
}
/// A refresh cannot ask a delegate which kinds it invokes. At equal
/// preference the built-in wins, so only a higher preference needs a query.
pub(crate) fn built_in_invocation_is_known() -> bool {
    let Ok(found) = registrations(Some("invoke")) else {
        return false;
    };
    let zero = Decimal::parse("0");
    found.unreadable.is_empty()
        && found.rows.iter().all(|row| {
            !Decimal::parse(preference(row, "invoke"))
                .compare(&zero)
                .is_gt()
        })
}
impl Observation {
    /// What its answer retains, charged before it is kept.
    fn charge(&self, budget: &mut super::SnapshotBudget) -> Result<()> {
        for kind in self.kinds.iter().flatten() {
            // The inventory retains the summary, a provider row, and up to
            // one selected entry and its index key.
            let name = kind.kind().as_str().map_or(0, |name| name.len());
            budget.charge(kind.value().value().bytes().len() + 3 * name + 512)?;
        }
        Ok(())
    }
    /// The delegate's listing of `kind`, when it has one.
    fn lists(&self, kind: &str) -> Option<&KindSummary> {
        let listed = self.kinds.as_ref().ok()?;
        listed
            .iter()
            .find(|k| k.kind().as_str().as_deref() == Some(kind))
    }
    /// The delegate as a provider of the kind `summary` lists, for the jobs
    /// it is registered for: those the listing names, or, `described` being
    /// true, every one, since its description decides ([Consulted::settle]).
    fn provider(&self, summary: &KindSummary, described: bool) -> Option<Provider> {
        let rank = |role: Role| {
            let (job, _) = role.job()?;
            let candidate = self.row.settings.jobs.contains(job);
            (candidate && (described || lists(summary, role)))
                .then(|| Decimal::parse(preference(&self.row, job)))
        };
        let adapter = || self.adapter.clone();
        let route = adapter();
        let mut provider = Provider::new(&summary.kind().as_str()?, &self.row.id, adapter())
            .with_checker(adapter())
            .with_route(Rc::new(move |op| {
                let adapter = route.clone();
                Box::pin(async move { Some(adapter.unreachable(op).await?.cause()) })
            }));
        // The built-in kind that carries the calls to the delegate reports them.
        provider = provider.marked_reporting();
        if let Some(rank) = rank(Role::Pull) {
            provider = provider.with_pull_rank(adapter(), rank);
        }
        if let Some(rank) = rank(Role::Invoke) {
            let carrier = adapter();
            provider = provider
                .with_invoke_rank(adapter(), rank)
                .with_carrier(Rc::new(move |error| carrier.carried(error)));
        }
        Some(provider.advertised(summary.clone()))
    }
}
/// Whether built-in support covers `kind` for `role`.
fn built_in(builtins: &Registry, role: Role, kind: &str) -> bool {
    builtins.iter().any(|p| {
        p.kind() == kind
            && match role {
                Role::Pull => p.puller().is_some(),
                Role::Invoke => p.invoker().is_some(),
                Role::Describe => true,
            }
    })
}
/// What a command needs of the kinds it consults.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Need {
    /// A job done under them: `pull` or `invoke`.
    Job(&'static str),
    /// Their descriptor, which the data of their sources and bindings is
    /// checked by.
    Descriptor,
}
impl Need {
    fn job(self) -> Option<&'static str> {
        match self {
            Self::Job(job) => Some(job),
            Self::Descriptor => None,
        }
    }
    /// What the provider is chosen for, in order.
    fn roles(self) -> Vec<Role> {
        self.job()
            .map_or_else(|| Role::ALL.to_vec(), |job| vec![role(job)])
    }
}
/// Built-in support and the registrations a command may consult, each
/// delegate asked which kinds it supports once, when its answer is first
/// needed: one whose answer could change nothing is not asked, so one that
/// cannot be reached costs nothing there (ob delegate --help).
struct Consulted {
    builtins: Rc<Registry>,
    rows: Vec<Registration>,
    /// What each row's delegate answered, where it was asked.
    asked: Vec<Option<Observation>>,
    budget: super::SnapshotBudget,
}
impl Consulted {
    fn new(builtins: Registry, rows: Vec<Registration>) -> Self {
        Self {
            builtins: Rc::new(builtins),
            asked: rows.iter().map(|_| None).collect(),
            rows,
            budget: super::SnapshotBudget::default(),
        }
    }
    async fn ask(&mut self, index: usize) -> Result<&Observation> {
        if self.asked[index].is_none() {
            let answer = observe(self.builtins.clone(), self.rows[index].clone()).await;
            answer.charge(&mut self.budget)?;
            self.asked[index] = Some(answer);
        }
        Ok(self.asked[index].as_ref().expect("asked just now"))
    }
    async fn ask_all(&mut self) -> Result<()> {
        for index in 0..self.rows.len() {
            self.ask(index).await?;
        }
        Ok(())
    }
    /// Who could be chosen for `kind` in `role`, in the order the job's rule
    /// ranks them (ob delegate --help): built-in support, where it covers the
    /// kind, as none, and a row as its index. No preference ranks those that
    /// only describe a kind.
    fn ranked(&self, kind: &str, role: Role) -> Vec<Option<usize>> {
        let zero = || Decimal::parse("0");
        let mut ranked = Vec::new();
        if built_in(&self.builtins, role, kind) {
            ranked.push((zero(), None));
        }
        for (index, row) in self.rows.iter().enumerate() {
            let rank = match role.job() {
                Some((job, _)) if !row.settings.jobs.contains(job) => continue,
                Some((job, _)) => Decimal::parse(preference(row, job)),
                None => zero(),
            };
            ranked.push((rank, Some(index)));
        }
        // Stable, so at a tie built-in support is first, then the earlier
        // registration.
        ranked.sort_by(|(a, _), (b, _)| b.compare(a));
        ranked.into_iter().map(|(_, candidate)| candidate).collect()
    }
    /// Settle which provider of `kind` is used for `roles`, tried in order,
    /// before any check, pull or call begins (choice 77): the one ranked
    /// first is asked whether it lists the kind, and, where it does, to
    /// describe it, and, where it cannot, or its description lacks the job,
    /// it is passed over and the next is asked. Built-in support is ob's own,
    /// and is not asked. When none is left, the first that could not describe
    /// the kind stays, so that failure is the command's error, except for a
    /// call, whose error is that nothing this ob has can make it.
    async fn settle(&mut self, kind: &str, roles: &[Role]) -> Result<Settled> {
        let mut passed: Vec<PassedOver> = Vec::new();
        let mut unasked: Vec<String> = Vec::new();
        for &role in roles {
            for candidate in self.ranked(kind, role) {
                let Some(index) = candidate else {
                    let served = Some((role, None));
                    return Ok(Settled {
                        passed,
                        unasked,
                        served,
                    });
                };
                let id = &self.rows[index].id;
                if (passed.iter()).any(|p| p.id == *id && matches!(p.why, Why::Undescribed(_))) {
                    continue;
                }
                let answer = self.ask(index).await?;
                if answer.kinds.is_err() && !unasked.contains(&answer.row.id) {
                    unasked.push(answer.row.id.clone());
                }
                let Some(summary) = answer.lists(kind) else {
                    continue;
                };
                let Some(provider) = answer.provider(summary, true) else {
                    continue;
                };
                let why = match describe(&provider).await {
                    Ok(description) if role.described(&description) => {
                        let served = Some((role, Some(provider.origin().to_owned())));
                        return Ok(Settled {
                            passed,
                            unasked,
                            served,
                        });
                    }
                    Ok(_) => Why::Lacks {
                        role,
                        listed: lists(summary, role),
                    },
                    Err((sentence, _)) => Why::Undescribed(sentence),
                };
                passed.push(PassedOver {
                    id: provider.origin().to_owned(),
                    why,
                });
            }
        }
        if roles != [Role::Invoke]
            && let Some(first) = (passed.iter()).position(|p| matches!(p.why, Why::Undescribed(_)))
        {
            passed.remove(first);
        }
        Ok(Settled {
            passed,
            unasked,
            served: None,
        })
    }
    /// The registry of built-in support and the delegates asked, in the order
    /// they were registered. `wanted`: the kinds whose descriptions decide
    /// what a delegate is a candidate for; for any other, its listing does.
    fn registry(&self, wanted: &[String]) -> Registry {
        let mut registry = (*self.builtins).clone();
        for answer in self.asked.iter().flatten() {
            match &answer.kinds {
                Ok(listed) => {
                    for summary in listed {
                        let name = summary.kind().as_str();
                        let described =
                            (wanted.iter()).any(|w| name.as_deref() == Some(w.as_str()));
                        if let Some(provider) = answer.provider(summary, described) {
                            registry.register(provider);
                        }
                    }
                }
                Err(why) => registry.unavailable(answer.row.id.clone(), why.cause()),
            }
        }
        registry
    }
    /// A warning for each delegate that could not be asked, ending with who
    /// served in its place, as `instead` gives it for the delegate's ID.
    fn warnings(&self, instead: impl Fn(&str) -> String) -> Vec<Warning> {
        (self.asked.iter().flatten())
            .filter_map(|o| {
                let id = &o.row.id;
                Some(warning(id, &o.kinds.as_ref().err()?.cause(), &instead(id)))
            })
            .collect()
    }
}
/// Who was passed over for a kind before its provider was found, and who
/// was found.
struct Settled {
    passed: Vec<PassedOver>,
    /// The delegates ranked above the provider found that could not be
    /// asked which kinds they support.
    unasked: Vec<String>,
    /// The role the provider was found for, and the delegate it is, none
    /// for built-in support; none when nothing was found.
    served: Option<(Role, Option<String>)>,
}
impl Settled {
    /// Who serves the kind in place of the delegates passed over for it:
    /// built-in support or a delegate, and what for, the job `need` is for or,
    /// for a kind's descriptor, the kind.
    fn instead(&self, kind: &str, need: Need) -> Option<Instead> {
        let (_, by) = self.served.as_ref()?;
        let who = by.as_ref().map_or_else(
            || "built-in support".to_owned(),
            |id| format!("delegate {}", visible(id)),
        );
        Some(Instead {
            who,
            what: need
                .job()
                .map_or_else(|| visible(kind).into_owned(), str::to_owned),
            kind: visible(kind).into_owned(),
        })
    }
    /// Leave those passed over out of what the registry gives for `kind`.
    fn pass_over(&self, kind: &str, registry: &mut Registry) {
        for PassedOver { id, why } in &self.passed {
            registry.pass_over(
                kind,
                id,
                match why {
                    Why::Undescribed(_) => None,
                    Why::Lacks { role, .. } => Some(*role),
                },
            );
        }
    }
}
/// Built-in support and the delegates registered for the job `need` is for,
/// or for any job. Given `kinds`, only a delegate whose answer could decide
/// which provider serves one of them is asked which kinds it supports, and
/// the registry answers for those kinds alone; otherwise every one is.
pub(crate) async fn installed(
    builtins: Registry,
    need: Need,
    kinds: Option<&[String]>,
) -> Result<(Registry, Vec<Warning>)> {
    let found = registrations(need.job())?;
    let (mut registry, warnings) = assemble(builtins, found.rows, need, kinds).await?;
    // A record ob cannot read might have supported a kind: like a delegate
    // that cannot be asked, it leaves no verdict where it might have.
    for (id, why) in found.unreadable {
        registry.unavailable(id, why);
    }
    let found = found.warnings.into_iter();
    Ok((registry, found.chain(warnings).collect()))
}
/// [installed] over `rows`.
pub(super) async fn assemble(
    builtins: Registry,
    rows: Vec<Registration>,
    need: Need,
    kinds: Option<&[String]>,
) -> Result<(Registry, Vec<Warning>)> {
    let mut consulted = Consulted::new(builtins, rows);
    let mut settled = Vec::new();
    match kinds {
        None => consulted.ask_all().await?,
        Some(kinds) => {
            for kind in kinds {
                let choice = consulted.settle(kind, &need.roles()).await?;
                settled.push((kind, choice));
            }
        }
    }
    let mut registry = consulted.registry(kinds.unwrap_or_default());
    // Who served each kind a delegate that could not be asked was passed
    // over for (choice 79).
    let mut warnings = consulted.warnings(|id| {
        let served = settled
            .iter()
            .filter(|(_, choice)| choice.unasked.iter().any(|u| u == id));
        Instead::said(served.filter_map(|(kind, choice)| choice.instead(kind, need)))
    });
    for (kind, choice) in &settled {
        choice.pass_over(kind, &mut registry);
        let instead = Instead::said(choice.instead(kind, need));
        warnings.extend(
            choice
                .passed
                .iter()
                .filter_map(|p| p.warning(kind, &instead)),
        );
    }
    Ok((registry, warnings))
}
/// Who serves a kind in place of a delegate passed over, and what for.
#[derive(PartialEq)]
struct Instead {
    who: String,
    what: String,
    kind: String,
}
impl Instead {
    /// The end of the warning for a delegate passed over for each kind
    /// `served` gives: `; using built-in support for pull`, or, where kinds
    /// were served differently, who served each.
    fn said(served: impl IntoIterator<Item = Self>) -> String {
        let mut each: Vec<Self> = Vec::new();
        for instead in served {
            if !each.contains(&instead) {
                each.push(instead);
            }
        }
        let alike = each
            .windows(2)
            .all(|w| (&w[0].who, &w[0].what) == (&w[1].who, &w[1].what));
        let phrases: Vec<String> = match each.first() {
            None => return String::new(),
            Some(first) if alike => vec![format!("{} for {}", first.who, first.what)],
            Some(_) => each
                .iter()
                .map(|i| format!("{} for {}", i.who, i.kind))
                .collect(),
        };
        format!("; using {}", crate::text::series(&phrases, "and"))
    }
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
            supported: Ok(built_in(registry, role(job), kind)),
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
) -> Result<(Registry, Vec<Choice>, Vec<Warning>)> {
    let found = registrations(None)?;
    let unread = !found.unreadable.is_empty();
    let (mut registry, choices, warnings) = survey_rows(builtins, found.rows, unread, kind).await?;
    for (id, why) in found.unreadable {
        registry.unavailable(id, why);
    }
    let found = found.warnings.into_iter();
    Ok((registry, choices, found.chain(warnings).collect()))
}
/// [survey] over `rows`, `unread` saying whether there are registrations
/// beside them whose records could not be read.
pub(super) async fn survey_rows(
    builtins: Registry,
    rows: Vec<Registration>,
    unread: bool,
    kind: &str,
) -> Result<(Registry, Vec<Choice>, Vec<Warning>)> {
    let mut consulted = Consulted::new(builtins.clone(), rows);
    consulted.ask_all().await?;
    let mut described = Vec::new();
    for answer in consulted.asked.iter().flatten() {
        let provider = (answer.lists(kind)).and_then(|summary| answer.provider(summary, true));
        described.push(match provider {
            Some(provider) => Some(describe(&provider).await),
            None => None,
        });
    }
    let settled = consulted.settle(kind, &Role::ALL).await?;
    let mut registry = consulted.registry(&[kind.to_owned()]);
    settled.pass_over(kind, &mut registry);
    let observations: Vec<_> = (consulted.asked.iter().flatten()).zip(described).collect();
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
        let suffix = |above| match above {
            true => "; it might have ranked above the provider chosen",
            false => "",
        };
        let above = choices.iter().any(|c| c.passed_over(id));
        let mut warn = |text: String, above, step| {
            warnings.push(
                Warning::new(text + suffix(above)).hints(vec![super::bridge::owner_step(id, step)]),
            )
        };
        match (&o.kinds, described) {
            (Err(unasked), _) => warnings.push(warning(id, &unasked.cause(), suffix(above))),
            (Ok(_), Some(Err((sentence, _)))) if consulted.as_ref() != Some(id) => {
                warn(
                    sentence.clone(),
                    above,
                    "check the service before you retry the command",
                );
            }
            _ => {
                for choice in choices.iter().filter(|c| c.lacked(id)) {
                    if let Some(text) = lacks(id, kind, role(choice.job)) {
                        warn(text, choice.passed_over(id), ALIGN_DESC);
                    }
                }
            }
        }
    }
    Ok((registry, choices, warnings))
}
