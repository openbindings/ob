use super::{
    Answer, Result, arg,
    bridge::{DEADLINE, Delegate},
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
use openbindings_invocation::{CancellationToken, INVOKE_BINDING};
use openbindings_kind_description::{KindDescriptorExt, KindSummary};
use openbindings_source_pull::PULL_SOURCE;
use std::rc::Rc;

struct Observation {
    row: Registration,
    adapter: Rc<Delegate>,
    kinds: Option<Vec<KindSummary>>,
}
fn registrations(filter: Option<&str>) -> Result<Vec<Registration>> {
    let store = Store::read()?;
    let mut rows = Vec::new();
    let mut budget = super::SnapshotBudget::default();
    for id in store.ids()? {
        let row = store.get(&id)?;
        if filter.is_none_or(|j| row.settings.jobs.contains(j)) {
            budget.charge(row.document.document().retained_bytes() + row.metadata_bytes())?;
            rows.push(row);
        }
    }
    Ok(rows)
}
async fn observe(builtins: Rc<Registry>, row: Registration) -> Observation {
    let adapter = Rc::new(Delegate::new(
        row.id.clone(),
        row.document.clone(),
        builtins,
    ));
    // A delegate that has not answered by the deadline could not be asked.
    let kinds = tokio::time::timeout(DEADLINE, adapter.list_kinds(CancellationToken::new()))
        .await
        .ok()
        .and_then(std::result::Result::ok)
        .filter(|items| {
            // A routing key has to be a unique scalar string.
            let mut seen = std::collections::BTreeSet::new();
            items
                .iter()
                .all(|k| k.kind().as_str().is_some_and(|s| seen.insert(s)))
        });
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
        let Some(advertised) = &self.kinds else {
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
                    provider = provider.with_invoke_rank(self.adapter.clone(), (*rank).clone());
                }
                registry.register(provider.advertised(kind.clone()));
            }
        }
        Ok(())
    }
}
/// Built-in support and the delegates registered for `job`, or for any job.
/// Only those delegates are asked which kinds they support.
pub(crate) async fn installed(
    builtins: Registry,
    job: Option<&str>,
) -> Result<(Registry, Vec<String>)> {
    assemble(builtins, registrations(job)?).await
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
        if o.kinds.is_none() {
            warnings.push(format!("delegate {} could not be asked", o.row.id));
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
        }
    }
    fn delegate(o: Observation, job: &str, kind: &str) -> Self {
        let supported = o.kinds.as_ref().map(|items| {
            items
                .iter()
                .any(|k| k.kind().as_str() == Some(kind) && supports(k, job))
        });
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
            None => "could not be asked (delegate-unavailable)",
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
        .filter(|(_, c)| c.supported.is_none())
        .map(|(i, c)| {
            let detail = if winner.is_some_and(|(index, _)| i < index) {
                "; it might have ranked above the provider chosen"
            } else {
                ""
            };
            format!("delegate {} could not be asked{detail}", c.provider)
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
    Ok(super::runtime()?.block_on(resolve(
        kinds::registry(),
        registrations(Some(job))?,
        job,
        kind,
        json,
    )))
}
