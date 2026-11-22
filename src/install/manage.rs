use super::{
    Answer, Problem, Result,
    bridge::Delegate,
    job, jobs, read,
    store::{Registration, Settings, Store},
    trouble,
};
use crate::{
    json::{Json, quoted},
    text::visible,
};
use clap::ArgMatches;
use openbindings::{ConformantDocument, JsonValue};
use openbindings_kind_description::{DESCRIBE_KIND, LIST_KINDS};
use std::{
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
};

const ADD: &str = "delegate add";
const SET: &str = "delegate set";

fn values<'a>(args: &'a ArgMatches, key: &str) -> impl Iterator<Item = &'a str> {
    args.get_many::<String>(key)
        .into_iter()
        .flatten()
        .map(String::as_str)
}
/// A value on the command line that the command cannot take (S4): ob's own
/// sentence, then the syntax hint.
fn usage(command: &str, message: String) -> Problem {
    trouble(message).hint(format!("ob {command} --help shows the syntax"))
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
    /// Apply set's options to registration `id`. Every option is checked
    /// before anything is changed.
    fn change(&mut self, args: &ArgMatches, id: &str) -> Result<()> {
        self.jobs.extend(job_set(args, "add-job", SET)?);
        for j in job_set(args, "remove-job", SET)? {
            self.jobs.remove(&j);
            self.preferences.remove(&j);
        }
        if self.jobs.is_empty() {
            return Err(
                trouble(format!("--remove-job would leave {id} with no job"))
                    .hint(format!("ob delegate remove {id} removes the registration")),
            );
        }
        let registered = |option: &str, j: &str| {
            if self.jobs.contains(j) {
                Ok(())
            } else {
                Err(trouble(format!(
                    "{option} is for job {j}, which {id} is not registered for"
                )))
            }
        };
        let set = preferences(args, SET)?;
        for j in set.keys() {
            registered("--preference", j)
                .map_err(|p| p.hint(format!("--add-job {j} registers it for {j}")))?;
        }
        let mut unset = BTreeSet::new();
        for field in values(args, "unset") {
            let j = field
                .strip_prefix("preference.")
                .and_then(|j| job(j).ok())
                .ok_or_else(|| {
                    usage(
                        SET,
                        format!(
                            "--unset takes preference.pull or preference.invoke, not {}",
                            quoted(field)
                        ),
                    )
                })?;
            registered("--unset", j)
                .map_err(|p| p.hint(format!("ob {SET} --help shows the syntax")))?;
            if !unset.insert(j) {
                return Err(usage(SET, format!("--unset names preference.{j} twice")));
            }
            if set.contains_key(j) {
                return Err(usage(
                    SET,
                    format!("--preference and --unset both change the {j} preference"),
                ));
            }
        }
        for j in unset {
            self.preferences.remove(j);
        }
        self.preferences.extend(set);
        Ok(())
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
        jobs::carriage(&row.document, &j)?;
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
    let document = read::document(given, ADD, "<delegate-obi>")?;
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
    // The ID is the result (S1); the summary says what was added (S7).
    let summary = format!("added registration {} ({})", row.id, row.label());
    Ok(warn(
        single(json, &row, &row.id).summary(summary),
        warnings,
        unreachable,
    ))
}

pub(super) fn set(args: &ArgMatches, json: bool) -> Result<Answer> {
    let id = super::arg(args, "id")?;
    let replacement = if let Some(obi) = args.get_one::<String>("obi") {
        // Validate the proposed edit before consuming stdin or fetching a URL.
        // Recheck against the latest record under the write lock after acquisition.
        let mut current = Store::read()?.get(id)?;
        current.settings.change(args, id)?;
        Some(read::document(obi, SET, "<delegate-obi>")?)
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
    row.settings.change(args, id)?;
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
        "no change".to_owned()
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
    format!("updated registration {}; {}", row.id, said.join("; "))
}
pub(super) fn remove(args: &ArgMatches) -> Result<Answer> {
    let id = super::arg(args, "id")?;
    let store = Store::update()?;
    let label = store.listed(id, &mut Vec::new()).map(|row| row.label());
    let removed = store.remove(id)?;
    let id = visible(id);
    let summary = match (removed, label) {
        (true, Some(label)) => format!("removed registration {id} ({label})"),
        (true, None) => format!("removed registration {id}"),
        (false, _) => "already absent".to_owned(),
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
pub(super) fn show(args: &ArgMatches, json: bool) -> Result<Answer> {
    let row = Store::read()?.get(super::arg(args, "id")?)?;
    if json {
        return Ok(single(true, &row, ""));
    }
    let (jobs, prefs) = settings(&row);
    // A show view (S9): the key, a blank line, then labelled rows whose
    // values, continuations included, start in one column.
    const COLUMN: &str = "              ";
    let mut operations = row
        .document
        .operations()
        .iter()
        .map(|op| visible(op.key()).into_owned())
        .collect::<Vec<_>>()
        .join(&format!("\n{COLUMN}"));
    if operations.is_empty() {
        operations.push_str("none");
    }
    Ok(Answer::text(format!(
        "{} ({})\n\nJobs          {jobs}\nPreferences   {prefs}\nOperations    {operations}\n",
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
    // An empty list is its header row alone, as every list prints it (S8).
    let answer = if json {
        Answer::report("delegates", Json::Array(entries))
    } else {
        Answer::text(super::table(&rows, &[3, 3, 3]))
    };
    Ok(answer.warnings(warnings))
}
