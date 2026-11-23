use super::{
    Answer, Result, arg,
    bridge::{Delegate, Unasked},
    job,
    store::{Registration, Store},
    table,
};
use crate::{
    json::Json,
    kinds::{self, Provider, Registry},
    text::visible,
};
use clap::ArgMatches;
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
/// for each record skipped and the IDs of those that could not be read.
struct Registrations {
    rows: Vec<Registration>,
    warnings: Vec<String>,
    unreadable: Vec<String>,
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
        let Some(row) = store.listed(&id, &mut found.warnings) else {
            found.unreadable.push(id);
            continue;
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
    for id in found.unreadable {
        registry.unavailable(id);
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
            warnings.push(cause.warning(&o.row.id));
            registry.unavailable(o.row.id.clone());
        }
        o.register(&mut registry, &mut budget)?;
    }
    Ok((registry, warnings))
}

struct Candidate {
    provider: String,
    name: Option<String>,
    version: Option<String>,
    preference: String,
    rank: Decimal,
    annotation: &'static str,
    supported: Option<bool>,
    /// The warning saying why a delegate could not be asked, when it could not.
    unasked: Option<String>,
}
impl Candidate {
    fn builtin(registry: &Registry, job: &str, kind: &str) -> Self {
        let supported = registry.get(kind).is_some_and(|p| {
            if job == "pull" {
                p.puller().is_some()
            } else {
                p.invoker().is_some()
            }
        });
        Self {
            provider: "built-in".into(),
            name: None,
            version: None,
            preference: "0".into(),
            rank: Decimal::parse("0"),
            annotation: " (fixed)",
            supported: Some(supported),
            unasked: None,
        }
    }
    fn delegate(o: Observation, job: &str, kind: &str) -> Self {
        let (supported, unasked) = match &o.kinds {
            Ok(items) => (
                Some(
                    items
                        .iter()
                        .any(|k| k.kind().as_str() == Some(kind) && supports(k, job)),
                ),
                None,
            ),
            Err(cause) => (None, Some(cause.warning(&o.row.id))),
        };
        let preference = preference(&o.row, job).to_owned();
        let annotation = if o.row.settings.preferences.contains_key(job) {
            ""
        } else {
            " (not set)"
        };
        Self {
            name: Some(o.row.name()),
            version: o.row.document.version().map(|v| visible(v).into_owned()),
            provider: o.row.id,
            rank: Decimal::parse(&preference),
            preference,
            annotation,
            supported,
            unasked,
        }
    }
    fn label(&self, full: bool) -> String {
        let Some(name) = &self.name else {
            return "built in".into();
        };
        if !full {
            return format!("{} ({name})", self.provider);
        }
        let version = self
            .version
            .as_ref()
            .map_or(String::new(), |v| format!(" {v}"));
        format!("delegate {} ({name}{version})", self.provider)
    }

    fn text_row(&self) -> Vec<String> {
        let support = match self.supported {
            Some(true) => "yes",
            Some(false) => "no",
            None => "could not be asked",
        };
        vec![
            self.label(false),
            format!("{}{}", self.preference, self.annotation),
            support.into(),
        ]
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
        match self.supported {
            Some(yes) => fields.push(("supported", Json::Bool(yes))),
            None => fields.extend([
                ("answered", Json::Bool(false)),
                ("reason", Json::string("delegate-unavailable")),
            ]),
        }
        Json::Object(fields)
    }
}
fn reason(winner: &Candidate, runner: Option<&Candidate>) -> (&'static str, &'static str) {
    match runner {
        None => ("only-supporter", "the only one that supports the kind"),
        Some(other) if winner.rank != other.rank => ("higher-preference", "the higher preference"),
        _ if winner.provider == "built-in" => (
            "built-in-at-tie",
            "built-in support first at equal preference",
        ),
        _ => ("earlier-registration", "the earlier registration"),
    }
}
fn explain(job: &str, kind: &str, mut candidates: Vec<Candidate>, json: bool) -> Answer {
    // Stable sort preserves built-in-first and registration order at ties.
    candidates.sort_by(|a, b| b.rank.compare(&a.rank));
    let mut eligible = candidates
        .iter()
        .enumerate()
        .filter(|(_, c)| c.supported == Some(true));
    let winner = eligible.next();
    let why = winner.map(|(_, c)| reason(c, eligible.next().map(|(_, c)| c)));
    let warnings = candidates
        .iter()
        .enumerate()
        .filter_map(|(i, c)| Some((i, c.unasked.as_ref()?)))
        .map(|(i, warning)| {
            let detail = if winner.is_some_and(|(index, _)| i < index) {
                "; it might have ranked above the provider chosen"
            } else {
                ""
            };
            format!("{warning}{detail}")
        })
        .collect();
    let choice = winner.map(|(_, c)| c).zip(why);
    let answer = if json {
        let winner = choice.map(|(candidate, (key, _))| (candidate, key));
        json_report(job, kind, &candidates, winner)
    } else {
        let winner = choice.map(|(candidate, (_, why))| (candidate, why));
        text_report(job, kind, &candidates, winner)
    };
    answer.warnings(warnings)
}

fn json_report(
    job: &str,
    kind: &str,
    candidates: &[Candidate],
    winner: Option<(&Candidate, &str)>,
) -> Answer {
    let mut fields = vec![("job", Json::string(job)), ("kind", Json::string(kind))];
    if let Some((candidate, reason)) = winner {
        fields.extend([
            ("provider", Json::string(&candidate.provider)),
            ("reason", Json::string(reason)),
        ]);
    }
    fields.push((
        "candidates",
        Json::Array(candidates.iter().map(Candidate::report).collect()),
    ));
    Answer::fields(fields)
}

fn text_report(
    job: &str,
    kind: &str,
    candidates: &[Candidate],
    winner: Option<(&Candidate, &str)>,
) -> Answer {
    let mut text = format!("{job} {}: ", visible(kind));
    if let Some((candidate, reason)) = winner {
        text.push_str(&format!("{}\nreason: {reason}\n", candidate.label(true)));
    } else if candidates.iter().any(|c| c.supported.is_none()) {
        // A delegate that could not be asked might support it.
        text.push_str("nothing that could be asked supports the kind\n");
    } else {
        text.push_str("nothing supports the kind\n");
    }
    let mut rows = vec![vec![
        "CANDIDATE".into(),
        "PREFERENCE".into(),
        "SUPPORTS THE KIND".into(),
    ]];
    rows.extend(candidates.iter().map(Candidate::text_row));
    text.push('\n');
    text.push_str(&table(&rows, &[3, 3]));
    Answer::text(text)
}

pub(super) async fn resolve(
    builtins: Registry,
    rows: Vec<Registration>,
    job: &str,
    kind: &str,
    json: bool,
) -> Answer {
    let mut candidates = vec![Candidate::builtin(&builtins, job, kind)];
    let builtins = Rc::new(builtins);
    for row in rows {
        let obs = observe(builtins.clone(), row).await;
        candidates.push(Candidate::delegate(obs, job, kind));
    }
    explain(job, kind, candidates, json)
}
pub(super) fn run(args: &ArgMatches, json: bool) -> Result<Answer> {
    let job = job(arg(args, "job")?)?;
    let kind = arg(args, "kind")?;
    let found = registrations(Some(job))?;
    let mut answer =
        super::runtime()?.block_on(resolve(kinds::registry(), found.rows, job, kind, json));
    answer.warnings.splice(0..0, found.warnings);
    Ok(answer)
}
