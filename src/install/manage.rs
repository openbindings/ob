use super::{
    Answer, Result,
    bridge::Delegate,
    job, jobs, read,
    store::{Registration, Settings, Store},
    trouble,
};
use crate::{json::Json, text::visible};
use clap::ArgMatches;
use openbindings::{ConformantDocument, JsonValue};
use openbindings_kind_description::{DESCRIBE_KIND, LIST_KINDS};
use std::{
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
};

fn values<'a>(args: &'a ArgMatches, key: &str) -> impl Iterator<Item = &'a str> {
    args.get_many::<String>(key)
        .into_iter()
        .flatten()
        .map(String::as_str)
}
fn job_set(args: &ArgMatches, key: &str) -> Result<BTreeSet<String>> {
    let mut result = BTreeSet::new();
    for value in values(args, key) {
        if !result.insert(job(value)?.to_owned()) {
            return Err(trouble(format!("--{key} requested the same job twice")));
        }
    }
    Ok(result)
}
fn number(text: &str) -> Result<()> {
    if JsonValue::parse(text)
        .ok()
        .and_then(|n| n.view().number_text().map(|s| s == text))
        == Some(true)
    {
        Ok(())
    } else {
        Err(trouble(
            "--preference takes JOB=NUMBER with a finite JSON number",
        ))
    }
}
fn preferences(args: &ArgMatches) -> Result<BTreeMap<String, String>> {
    let mut result = BTreeMap::new();
    for value in values(args, "preference") {
        let (key, n) = value
            .split_once('=')
            .ok_or_else(|| trouble("--preference takes JOB=NUMBER"))?;
        number(n)?;
        if result.insert(job(key)?.to_owned(), n.to_owned()).is_some() {
            return Err(trouble("more than one --preference for the same job"));
        }
    }
    Ok(result)
}
impl Settings {
    pub(super) fn validate(&self) -> Result<()> {
        if self.jobs.is_empty() {
            return Err(trouble(
                "at least one job must remain; use ob delegate remove to remove the registration",
            ));
        }
        for j in &self.jobs {
            job(j)?;
        }
        for (j, n) in &self.preferences {
            self.require_job(j)?;
            number(n)?;
        }
        Ok(())
    }
    fn require_job(&self, j: &str) -> Result<()> {
        if self.jobs.contains(j) {
            Ok(())
        } else {
            Err(trouble(format!("job {j} is not in this registration")))
        }
    }
    fn change(&mut self, args: &ArgMatches) -> Result<()> {
        self.jobs.extend(job_set(args, "add-job")?);
        for j in job_set(args, "remove-job")? {
            self.jobs.remove(&j);
            self.preferences.remove(&j);
        }
        let set = preferences(args)?;
        let mut unset = BTreeSet::new();
        for field in values(args, "unset") {
            let j = job(field
                .strip_prefix("preference.")
                .ok_or_else(|| trouble("--unset takes preference.JOB"))?)?;
            self.require_job(j)?;
            if !unset.insert(j) || set.contains_key(j) {
                return Err(trouble("contradictory or repeated preference changes"));
            }
            self.preferences.remove(j);
        }
        self.preferences.extend(set);
        self.validate()
    }
}

/// Check each job's correspondence. `given` is the delegate OBI argument
/// when this run read one, for the hint that shows every difference.
fn admit(
    row: &Registration,
    jobs_to_check: impl Iterator<Item = String>,
    given: Option<&str>,
) -> Result<Vec<String>> {
    let mut warnings = Vec::new();
    for j in jobs_to_check {
        let checked = jobs::admit(&row.document, &j).map_err(|problem| {
            if problem.status == crate::exit::Status::Refused {
                problem.hint(compare_hint(&j, given))
            } else {
                problem
            }
        })?;
        warnings.extend(checked);
    }
    Ok(warnings)
}
/// The commands that save a job's accepted interface and compare the
/// delegate's OBI with it (ob delegate jobs --help gives the same two).
fn compare_hint(job: &str, given: Option<&str>) -> String {
    let obi = given
        .filter(|a| *a != "-" && !a.contains(['?', '#']))
        .map_or_else(
            || "<delegate-obi>".to_owned(),
            |a| crate::text::document_argument(&visible(a)).into_owned(),
        );
    format!(
        "compare the OBI with the job's accepted interface to see each difference:\n    \
         ob delegate jobs -F json | jq '.jobs[] | select(.id == \"{job}\") | .acceptedInterfaces[0]' > {job}-job.obi.json\n    \
         ob compat {obi} {job}-job.obi.json"
    )
}

const UNREACHABLE: &str = "ob reaches a delegate only through a kind it invokes built in \
without executing anything; ob describe lists the built-in kinds";

/// Warn, calling nothing, when ob could never ask this delegate about kinds:
/// each of listKinds and describeKind needs a binding that a built-in kind
/// whose calls do not execute can carry.
fn reachability(document: &ConformantDocument) -> Result<Vec<String>> {
    let delegate = Delegate::new(
        String::new(),
        document.clone(),
        Rc::new(crate::kinds::registry()),
    );
    super::runtime()?.block_on(async {
        let mut warnings = Vec::new();
        for (op, question) in [
            (LIST_KINDS, "which kinds it supports"),
            (DESCRIBE_KIND, "to describe a kind"),
        ] {
            if let Some(cause) = delegate.unreachable(op).await {
                warnings.push(format!("ob cannot ask this delegate {question}: {cause}"));
            }
        }
        Ok(warnings)
    })
}
fn warn(answer: Answer, admission: Vec<String>, reachability: Vec<String>) -> Answer {
    let unreachable = !reachability.is_empty();
    let answer = answer.warnings(admission.into_iter().chain(reachability).collect());
    if unreachable {
        answer.hint(UNREACHABLE)
    } else {
        answer
    }
}

pub(super) fn add(args: &ArgMatches, json: bool) -> Result<Answer> {
    let settings = Settings {
        jobs: job_set(args, "job")?,
        preferences: preferences(args)?,
    };
    // No registration exists yet, so name the option that left the job out.
    if let Some(j) = settings
        .preferences
        .keys()
        .find(|j| !settings.jobs.contains(*j))
    {
        return Err(trouble(format!(
            "--preference is for job {j}, which --job does not request"
        )));
    }
    settings.validate()?;
    let given = super::arg(args, "delegate-obi")?;
    let document = read::document(given)?;
    let mut row = Registration {
        id: String::new(),
        settings,
        document,
    };
    let warnings = admit(&row, row.settings.jobs.iter().cloned(), Some(given))?;
    let unreachable = reachability(&row.document)?;
    let store = Store::create()?;
    row.id = store.allocate()?;
    store.save(&row)?;
    Ok(warn(single(json, &row, &row.id), warnings, unreachable))
}

pub(super) fn set(args: &ArgMatches, json: bool) -> Result<Answer> {
    let id = super::arg(args, "id")?;
    let replacement = if let Some(obi) = args.get_one::<String>("obi") {
        // Validate the proposed edit before consuming stdin or fetching a URL.
        // Recheck against the latest record under the write lock after acquisition.
        let mut current = Store::read()?.get(id)?;
        current.settings.change(args)?;
        Some(read::document(obi)?)
    } else {
        None
    };
    let unreachable = match &replacement {
        Some(doc) => reachability(doc)?,
        None => Vec::new(),
    };
    let store = Store::update()?;
    let mut row = store.get(id)?;
    let original = row.settings.clone();
    row.settings.change(args)?;
    let to_check = if replacement.is_some() {
        row.settings.jobs.clone()
    } else {
        row.settings
            .jobs
            .difference(&original.jobs)
            .cloned()
            .collect()
    };
    let mut replaced = false;
    if let Some(doc) = replacement {
        replaced = doc.as_bytes() != row.document.as_bytes();
        row.document = doc;
    }
    let changed = replaced || original != row.settings;
    let given = args.get_one::<String>("obi").map(String::as_str);
    let warnings = admit(&row, to_check.into_iter(), given)?;
    let summary = if changed {
        store.save(&row)?;
        changes(&original, &row, replaced)
    } else {
        format!("{id}: no change")
    };
    let answer = if json {
        single(true, &row, "")
    } else {
        Answer::text(String::new())
    };
    Ok(warn(answer.summary(summary), warnings, unreachable))
}
/// One line saying what a set changed, clause by clause.
fn changes(before: &Settings, row: &Registration, replaced: bool) -> String {
    let after = &row.settings;
    let mut said = Vec::new();
    if replaced {
        said.push(format!("replaced its OBI with {}", row.label()));
    }
    said.extend(
        after
            .jobs
            .difference(&before.jobs)
            .map(|j| format!("added job {j}")),
    );
    said.extend(
        before
            .jobs
            .difference(&after.jobs)
            .map(|j| format!("removed job {j}")),
    );
    for (j, n) in &after.preferences {
        if before.preferences.get(j) != Some(n) {
            said.push(format!("set the {j} preference to {n}"));
        }
    }
    for j in before.preferences.keys() {
        if after.jobs.contains(j) && !after.preferences.contains_key(j) {
            said.push(format!("removed the explicit {j} preference"));
        }
    }
    format!("updated {}: {}", row.id, said.join("; "))
}
pub(super) fn remove(args: &ArgMatches) -> Result<Answer> {
    let id = super::arg(args, "id")?;
    let store = Store::update()?;
    let label = store.listed(id, &mut Vec::new()).map(|row| row.label());
    let removed = store.remove(id)?;
    let id = visible(id);
    let summary = match (removed, label) {
        (true, Some(label)) => format!("removed {id} ({label})"),
        (true, None) => format!("removed {id}"),
        (false, _) => format!("{id}: already absent"),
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
        ("interface", Json::Exact(row.document.value().to_owned())),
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
pub(super) fn show(args: &ArgMatches, json: bool) -> Result<Answer> {
    let row = Store::read()?.get(super::arg(args, "id")?)?;
    if json {
        return Ok(single(true, &row, ""));
    }
    let (jobs, prefs) = settings(&row);
    let operations = row
        .document
        .operations()
        .iter()
        .map(|op| visible(op.key()).into_owned())
        .collect::<Vec<_>>()
        .join("\n  ");
    Ok(Answer::text(format!(
        "{} ({})\nJobs          {jobs}\nPreferences   {prefs}\nOperations\n  {operations}\n",
        row.id,
        row.label()
    )))
}
pub(super) fn list(args: &ArgMatches, json: bool) -> Result<Answer> {
    let filter = args.get_one::<String>("job");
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
        let Some(row) = store.listed(&id, &mut warnings) else {
            continue;
        };
        if filter.is_some_and(|j| !row.settings.jobs.contains(j)) {
            continue;
        }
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
    let answer = if json {
        Answer::report("delegates", Json::Array(entries))
    } else if rows.len() == 1 {
        Answer::text(filter.map_or_else(
            || "no delegates registered\n".to_owned(),
            |j| format!("no delegates registered for {j}\n"),
        ))
    } else {
        Answer::text(super::table(&rows, &[3, 3, 3]))
    };
    Ok(answer.warnings(warnings))
}
