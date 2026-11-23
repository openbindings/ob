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
/// The commands that compare the delegate's OBI with the interfaces the
/// job accepts, published with the interfaces at their canonical URLs
/// (ob delegate --help, "Jobs"): the job's own, and Kind Descriptor's
/// listKinds and describeKind, which every delegate provides.
fn compare_hint(job: &str, given: Option<&str>) -> String {
    let obi = given
        .filter(|a| *a != "-" && !a.contains(['?', '#']))
        .map_or_else(
            || "<delegate-obi>".to_owned(),
            |a| crate::text::document_argument(&visible(a)).into_owned(),
        );
    let (directory, version) = if job == "pull" {
        ("source-puller", openbindings_source_pull::INTERFACE_VERSION)
    } else {
        (
            "binding-invoker",
            openbindings_invocation::INTERFACE_VERSION,
        )
    };
    format!(
        "compare the OBI with the interfaces the job accepts to see each difference:\n    \
         ob compat {obi} {}\n    \
         ob compat {obi} {} --operation {LIST_KINDS} --operation {DESCRIBE_KIND}",
        canonical_url(directory, version),
        canonical_url(
            "kind-descriptor",
            openbindings_kind_description::INTERFACE_VERSION
        ),
    )
}
/// An interface's canonical URL, which addresses its contract: the file is
/// named by the major and minor parts of its version (the interfaces
/// README).
fn canonical_url(directory: &str, version: &str) -> String {
    let file = version.splitn(3, '.').take(2).collect::<Vec<_>>().join(".");
    format!("https://openbindings.com/interfaces/{directory}/{file}.json")
}

const UNREACHABLE: &str = "ob reaches a delegate only through a kind it invokes built in \
without executing anything; ob kind lists the kinds this ob supports, and for what";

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

pub(super) fn remove(args: &ArgMatches) -> Result<Answer> {
    let id = super::arg(args, "id")?;
    let store = Store::update()?;
    let label = store.listed(id, &mut Vec::new()).map(|row| row.label());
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
        let Some(row) = store.listed(&id, &mut warnings) else {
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
