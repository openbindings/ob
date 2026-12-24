use super::{
    Answer, Problem, Result,
    bridge::Delegate,
    job, jobs, read,
    store::{Registration, Settings, Store},
    trouble, uncoded,
};
use crate::{
    json::{Json, quoted},
    kinds::Registry,
    output::{Warning, Warnings},
    text::visible,
};
use clap::ArgMatches;
use openbindings::{ConformantDocument, JsonValue};
use openbindings_kind_description::DESCRIBE_KIND;
use std::{
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
};

const ADD: &str = "delegate add";
/// Its argument, as usage names it.
const OBI: &str = "<delegate-obi>";
const SUPPLIED: read::Supplied<'static> = read::Supplied {
    other_line: Some(
        "a delegate's OBI comes from the tool's maker; ask them for one this ob reads (ob help documents says which versions)",
    ),
    missing: "check the path; a delegate is registered by its OBI, given as a path, - or a URL, not by a command to run",
};

fn values<'a>(args: &'a ArgMatches, key: &str) -> impl Iterator<Item = &'a str> {
    args.get_many::<String>(key)
        .into_iter()
        .flatten()
        .map(String::as_str)
}
/// A value on the command line that the command cannot take (S4): ob's own
/// sentence, then the syntax hint.
fn usage(command: &str, message: String) -> Problem {
    uncoded(message).hint(format!("ob {command} --help shows the syntax"))
}
fn job_set(args: &ArgMatches, key: &str, command: &str) -> Result<BTreeSet<String>> {
    let mut result = BTreeSet::new();
    for value in values(args, key) {
        let j = job(value)?;
        if !result.insert(j.to_owned()) {
            return Err(usage(command, format!("--{key} names {j} twice")));
        }
    }
    Ok(result)
}
/// A finite JSON number, spelled as the whole text.
fn finite(text: &str) -> bool {
    JsonValue::parse(text)
        .ok()
        .and_then(|n| n.view().number_text().map(|s| s == text))
        == Some(true)
}
fn preferences(args: &ArgMatches, command: &str) -> Result<BTreeMap<String, String>> {
    let mut result = BTreeMap::new();
    for value in values(args, "preference") {
        let shape = || {
            usage(
                command,
                format!(
                    "--preference takes pull=NUMBER or invoke=NUMBER, not {}",
                    quoted(value)
                ),
            )
        };
        let (key, n) = value.split_once('=').ok_or_else(shape)?;
        let j = job(key).map_err(|_| shape())?;
        if !finite(n) {
            return Err(usage(
                command,
                format!(
                    "--preference takes a finite number for {j}, not {}",
                    quoted(n)
                ),
            ));
        }
        if result.insert(j.to_owned(), n.to_owned()).is_some() {
            return Err(usage(
                command,
                format!("--preference sets the {j} preference twice"),
            ));
        }
    }
    Ok(result)
}
impl Settings {
    /// Whether a stored record's settings are ones ob writes.
    pub(super) fn validate(&self) -> Result<()> {
        let valid = !self.jobs.is_empty()
            && self.jobs.iter().all(|j| job(j).is_ok())
            && self
                .preferences
                .iter()
                .all(|(j, n)| self.jobs.contains(j) && finite(n));
        if valid {
            Ok(())
        } else {
            Err(trouble(
                "the registration's settings are not ones ob writes",
            ))
        }
    }
}

/// Check each job's correspondence. A refusal names each difference in
/// compat's words, so it needs no hint to see them; `delegate` names the
/// OBI as those words do, and `given` is the argument that read it.
fn admit(
    row: &Registration,
    jobs_to_check: impl Iterator<Item = String>,
    delegate: &str,
    given: &str,
) -> Result<Vec<Warning>> {
    let mut warnings = Vec::new();
    for j in jobs_to_check {
        warnings.extend(jobs::admit(&row.document, (delegate, given), &j)?);
    }
    Ok(warnings)
}

/// Refuse, calling nothing, a job ob could not call this delegate for, by
/// ob's own built-in support (choice 74). Then warn when ob could never ask
/// it to describe a kind all the same.
fn reachability(document: &ConformantDocument, jobs: &BTreeSet<String>) -> Result<Vec<Warning>> {
    reach(document, jobs, Rc::new(crate::installed_kinds::builtins()))
}
/// [reachability] with `builtins` as ob's built-in support: each job by
/// [jobs::callable], then a warning when describeKind has no binding ob
/// would call it through, for any reason a call would find.
pub(super) fn reach(
    document: &ConformantDocument,
    jobs: &BTreeSet<String>,
    builtins: Rc<Registry>,
) -> Result<Vec<Warning>> {
    let delegate = Delegate::new(String::new(), document.clone(), builtins.clone());
    super::runtime()?.block_on(async {
        for job in jobs {
            jobs::callable(&delegate, &builtins, document, job).await?;
        }
        Ok(delegate
            .unreachable(DESCRIBE_KIND)
            .await
            .map(|cause| {
                let hint = cause.remedy(&jobs::key(document, DESCRIBE_KIND));
                Warning::new(format!(
                    "ob cannot ask this delegate to describe a kind: {cause}"
                ))
                .hints(vec![hint])
            })
            .into_iter()
            .collect())
    })
}

pub(super) fn add(args: &ArgMatches, json: bool, warnings: &Warnings) -> Result<Answer> {
    let settings = Settings {
        version: Default::default(),
        jobs: job_set(args, "job", ADD)?,
        preferences: preferences(args, ADD)?,
    };
    // No registration exists yet, so name the option that left the job out.
    if let Some(j) = settings
        .preferences
        .keys()
        .find(|j| !settings.jobs.contains(*j))
    {
        return Err(usage(
            ADD,
            format!("--preference is for job {j}, which --job does not request"),
        ));
    }
    settings.validate()?;
    let given = super::arg(args, "delegate-obi")?;
    let (document, loaded) = read::document(given, ADD, OBI, Some(&SUPPLIED), warnings)?;
    let name = &loaded.name;
    let mut row = Registration {
        id: String::new(),
        settings,
        document,
    };
    let admission = admit(&row, row.settings.jobs.iter().cloned(), name, given)?;
    let unreachable = reachability(&row.document, &row.settings.jobs)?;
    // As ob validate warns of the same file: ob calls the delegate through
    // these bindings, and asks it nothing here (choice 77).
    let validate = read::validate(given, OBI);
    let kind_data = crate::validate::kind_data_warning(given, &row.document, &loaded, &validate)
        .map_err(|e| trouble(crate::obi::reason(&e)))?;
    let store = Store::create()?;
    row.id = store.allocate()?;
    store.save(&row)?;
    // The ID is the result (S1); the summary says what was added (S7).
    let summary = match row.titled() {
        Some(label) => format!("added registration {} ({label})", row.id),
        None => format!("added registration {}", row.id),
    };
    let warnings = (admission.into_iter().chain(unreachable))
        .chain(kind_data.map(Warning::new))
        .collect();
    Ok(single(json, &row, &row.id)
        .summary(summary)
        .done(format!("delegate {} was registered", row.id))
        .warnings(warnings))
}

pub(super) fn remove(args: &ArgMatches) -> Result<Answer> {
    let id = super::arg(args, "id")?;
    let store = Store::update()?;
    let label = store
        .listed(id, &mut Vec::new())?
        .and_then(|row| row.ok()?.titled());
    let removed = store.remove(id)?;
    let id = visible(id);
    let summary = match (removed, label) {
        (true, Some(label)) => format!("removed registration {id} ({label})"),
        (true, None) => format!("removed registration {id}"),
        // Named, as context remove names what is already absent.
        (false, _) => format!("already absent: registration {id}"),
    };
    Ok(Answer::text(String::new()).summary(summary))
}
fn single(json: bool, row: &Registration, message: &str) -> Answer {
    if json {
        Answer::report("delegate", registration(row))
    } else {
        Answer::text(format!("{message}\n"))
    }
}
fn registration(row: &Registration) -> Json {
    Json::Object(vec![
        ("id", Json::string(&row.id)),
        // Every token as retained; the layout is the report's (S12).
        ("interface", Json::Indented(row.document.value().to_owned())),
        (
            "jobs",
            Json::Array(row.settings.jobs.iter().map(Json::string).collect()),
        ),
        (
            "jobPreferences",
            Json::Object(
                ["pull", "invoke"]
                    .into_iter()
                    .filter_map(|j| {
                        row.settings.preferences.get(j).map(|n| {
                            (
                                j,
                                Json::Exact(
                                    openbindings::JsonValue::parse(n).expect("admitted preference"),
                                ),
                            )
                        })
                    })
                    .collect(),
            ),
        ),
    ])
}
fn settings(row: &Registration) -> (String, String) {
    let jobs = row
        .settings
        .jobs
        .iter()
        .cloned()
        .collect::<Vec<_>>()
        .join(", ");
    let mut prefs = row
        .settings
        .preferences
        .iter()
        .map(|(j, n)| format!("{j}={n}"))
        .collect::<Vec<_>>()
        .join(", ");
    if prefs.is_empty() {
        prefs.push_str("none");
    }
    (jobs, prefs)
}
pub(super) fn list(json: bool) -> Result<Answer> {
    let store = Store::read()?;
    let mut entries = Vec::new();
    let mut budget = super::SnapshotBudget::default();
    let mut rows = vec![vec![
        "ID".into(),
        "INTERFACE".into(),
        "JOBS".into(),
        "PREFERENCES".into(),
    ]];
    let mut warnings = Vec::new();
    for id in store.scan(&mut warnings)? {
        let Some(Ok(row)) = store.listed(&id, &mut warnings)? else {
            continue;
        };
        budget.charge(row.metadata_bytes())?;
        if json {
            budget.charge(row.document.value().text().len())?;
            entries.push(registration(&row));
        } else {
            let label = row.label();
            budget.charge(label.len())?;
            let (jobs, prefs) = settings(&row);
            rows.push(vec![id, label, jobs, prefs]);
        }
    }
    // An empty list is its header row alone, as every list prints it (S8).
    let answer = if json {
        Answer::report("delegates", Json::Array(entries))
    } else {
        Answer::text(super::table(&rows, &[3, 3, 3]))
    };
    Ok(answer.warnings(warnings))
}
