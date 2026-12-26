//! What answers the operations of `app:runtime`, the OBI of ob's own
//! applications: `ob runtime call`, for a program. Each answer is made by the
//! function that the command for a person uses, and a refusal is an answer.
//! The OBI is part of ob. No file of ob's holds it, so none can damage it.
use super::{
    Origin, Store, bundled,
    commands::{
        Reason, Restored, Stopped, exposed, finished, free, keep, mistaken, removed, restored,
        unexposed,
    },
    exposure::Exposure,
    names,
    paths::Path,
    repairs,
    store::Facts,
    trouble, unreadable,
};
use crate::{
    exit::Status,
    install::{
        Answer, Result, arg,
        folder::{self, Unreadable},
        uncoded,
    },
    json::{self, Json},
    obi::{self, Loaded, Problem, Versioned},
    output::Warning,
    run::Run,
    text,
};
use clap::ArgMatches;
use openbindings::{Conformance, ConformantDocument, ExternalSchemas, JsonValue, ValueOutcome};

type Answered = std::result::Result<Json, Stopped>;
type Operation = fn(&Input) -> Answered;

/// Each operation that `ob runtime call` answers. The last one of the OBI,
/// `validateDocument`, has a command of its own, which ob can also run in memory.
const OPERATIONS: [(&str, Operation); 9] = [
    ("listApplications", list),
    ("getApplication", get),
    ("registerApplication", register),
    ("removeApplication", remove),
    ("exposeApplication", expose),
    ("removeExposure", unexpose),
    ("listBundledApplications", list_bundled),
    ("getBundledApplication", get_bundled),
    ("restoreBundledApplication", restore),
];

/// Those that change nothing.
const READS: [&str; 4] = [
    "listApplications",
    "getApplication",
    "listBundledApplications",
    "getBundledApplication",
];
pub(crate) fn only_reads(operation: &str) -> bool {
    READS.contains(&operation)
}

pub(in crate::install) fn call(args: &ArgMatches) -> Result<Answer> {
    let name = arg(args, "operation")?;
    let (key, operation) = (OPERATIONS.iter().find(|(key, _)| *key == name)).ok_or_else(|| {
        uncoded(format!(
            "ob runtime call answers no operation {}",
            text::visible(&json::quoted(name))
        ))
        .hint("ob show app:runtime lists the operations".into())
    })?;
    let answer = match operation(&Input::read(key)?) {
        Ok(answer) => answer,
        Err(Stopped::Failed(problem)) => return Err(problem),
        Err(Stopped::Refused(reasons)) => Json::Object(vec![
            ("outcome", Json::string("refused")),
            (
                "problems",
                Json::Array(reasons.into_iter().map(problem).collect()),
            ),
        ]),
    };
    Ok(Answer::text(json::member_text(&answer, 0) + "\n"))
}

/// The input of a call, which satisfies the operation's own schema. None for
/// an operation that takes no input.
struct Input(Option<JsonValue>);
impl Input {
    fn read(operation: &str) -> Result<Self> {
        let unusable = |message: String| {
            let hint = format!("ob show app:runtime {operation} describes its input");
            uncoded(message).hint(hint)
        };
        let runtime = bundled::RUNTIME.document();
        let schema = runtime.operation(operation).and_then(|key| key.input());
        if schema.is_none() {
            return Ok(Self(None));
        }
        let read = obi::admitted(Run::here().stdin())
            .map_err(|e| unusable(format!("standard input: {}", obi::reason(&e))))?;
        let value = crate::document_limits::value(read)
            .map_err(|e| unusable(format!("standard input is not one JSON value: {e}")))?;
        let prepared = ob_validate::verdict::prepare(
            schema,
            &ExternalSchemas::default(),
            crate::document_limits::value_work(1),
        );
        let fits = matches!(&prepared, Some(Ok(schema))
            if matches!(schema.evaluate(&value), ValueOutcome::Satisfies));
        if !fits {
            return Err(unusable(format!("the input is not what {operation} takes")));
        }
        Ok(Self(Some(value)))
    }
    /// A member that the schema requires, as every other one a text.
    fn text(&self, member: &str) -> String {
        self.given(member).expect("the schema requires it")
    }
    /// Whether the call says that a path may be taken although a saved call of
    /// another application could now arrive there, as `--reuse` does.
    fn reuse(&self) -> bool {
        let value = self.0.as_ref().and_then(|input| input.get("reuse"));
        value.and_then(|value| value.as_bool()).unwrap_or(false)
    }
    fn given(&self, member: &str) -> Option<String> {
        let value = self.0.as_ref()?.get(member)?;
        value.as_str().map(|text| text.into_owned())
    }
}

fn list(_: &Input) -> Answered {
    let (mut applications, mut unreadable, mut warnings) = (vec![], vec![], vec![]);
    if let Some(store) = Store::read()? {
        let all = store.all(|path| {
            warnings.push(
                Warning::new(format!(
                    "ignored {}: its name is not a registered interface's, so ob did not write it",
                    folder::shown(&path)
                ))
                .hints(vec!["move that file out of the directory".into()]),
            );
        })?;
        for (name, facts) in all {
            match facts {
                Ok(facts) => applications.push(application(&facts)),
                Err(why) => {
                    let mut members = vec![
                        ("name", Json::string(&name)),
                        ("message", Json::string(why.reason(&store.path(&name)))),
                    ];
                    members.extend(hints(&repairs(&store, &name, why)));
                    unreadable.push(Json::Object(members));
                }
            }
        }
    }
    Ok(Json::Object(vec![
        ("applications", Json::Array(applications)),
        ("unreadable", Json::Array(unreadable)),
        ("warnings", said(&warnings)),
    ]))
}

fn get(input: &Input) -> Answered {
    let name = input.text("name");
    let none = || Json::Exact(JsonValue::parse("null").expect("null is JSON"));
    let store = Store::read()?.filter(|_| names::shaped(&name));
    let Some(store) = store else {
        return Ok(none());
    };
    match store.document(&name) {
        Ok((facts, _)) => Ok(Json::Object(vec![("application", application(&facts))])),
        Err(Unreadable::Missing) => Ok(none()),
        Err(unread) => Err(unreadable(&store, &name, unread).into()),
    }
}

fn register(input: &Input) -> Answered {
    let (name, given) = (input.text("name"), input.text("document"));
    let refused = |code, message: String| {
        let problem = Problem::new(Status::Refused, super::CODE, message);
        Stopped::Refused(vec![Reason::of(code, problem)])
    };
    let named = match names::refusal(&name) {
        Some(why) => Err(refused("name-not-allowed", why)),
        None => match Store::read()? {
            Some(store) => free(&store, &name),
            None => Ok(()),
        },
    };
    let read = accepted(given).map_err(|why| refused("document-not-accepted", why));
    let (document, loaded) = match (named, read) {
        (Ok(()), Ok(read)) => read,
        (Err(Stopped::Refused(mut all)), Err(Stopped::Refused(more))) => {
            all.extend(more);
            return Err(Stopped::Refused(all));
        }
        (Err(stopped), _) | (_, Err(stopped)) => return Err(stopped),
    };
    let command = format!("ob validate {}", super::argument(&name));
    let kind_data = crate::validate::kind_data_warning("-", &document, &loaded, &command)
        .map_err(|e| trouble(obi::reason(&e)))?;
    let (facts, mut warnings) = keep(&name, &document, Origin::Supplied, vec![], &|_| false)?;
    warnings.extend(kind_data.map(Warning::new));
    warnings.extend(mistaken(&facts.registration, &facts.exposures));
    Ok(Json::Object(vec![
        ("outcome", Json::string("registered")),
        ("application", application(&facts)),
        ("warnings", said(&warnings)),
    ]))
}
/// A document that may be registered, or why it may not be.
fn accepted(text: String) -> std::result::Result<(ConformantDocument, Loaded), String> {
    const DOCUMENT: &str = "the document";
    let read = Versioned::from_bytes(text.into_bytes());
    let loaded = match &read.validation {
        Err(refusal) => return Err(obi::unsupported(DOCUMENT, refusal).message),
        Ok(_) => read.loaded("-").map_err(|problem| problem.message)?,
    };
    let Some(document) = loaded.validation.conformant() else {
        let is = match loaded.validation.report().conclusion {
            Conformance::Undetermined => "may not conform",
            _ => "does not conform",
        };
        return Err(format!(
            "{DOCUMENT} {is} to OpenBindings; validateDocument gives the findings"
        ));
    };
    Ok((document, loaded))
}

fn remove(input: &Input) -> Answered {
    let (outcome, too, warnings) = match removed(&input.text("name"))? {
        None => {
            let (too, warning) = finished();
            ("absent", too, warning.into_iter().collect())
        }
        Some((forgotten, warnings)) => ("removed", forgotten > 0, warnings),
    };
    Ok(Json::Object(vec![
        ("outcome", Json::string(outcome)),
        ("contextRemoved", Json::Bool(too)),
        ("warnings", said(&warnings)),
    ]))
}

fn expose(input: &Input) -> Answered {
    let exposure = input.0.as_ref().and_then(|input| input.get("exposure"));
    let part = |member| {
        let part = exposure.as_ref()?.get(member)?;
        Some(part.as_str()?.into_owned())
    };
    let address: String = part("address").expect("the schema requires it");
    let operation = part("operation");
    let (facts, already, warnings) =
        exposed(&input.text("name"), &address, operation.as_deref(), &|_| {
            input.reuse()
        })?;
    Ok(Json::Object(vec![
        ("outcome", Json::string("exposed")),
        ("already", Json::Bool(already)),
        ("application", application(&facts)),
        ("warnings", said(&warnings)),
    ]))
}

fn unexpose(input: &Input) -> Answered {
    let (outcome, warnings) = match unexposed(&input.text("name"), &input.text("address"))? {
        None => ("absent", vec![]),
        Some(warnings) => ("removed", warnings),
    };
    Ok(Json::Object(vec![
        ("outcome", Json::string(outcome)),
        ("warnings", said(&warnings)),
    ]))
}

fn list_bundled(_: &Input) -> Answered {
    let all = bundled::ALL.iter().map(shipped).collect();
    Ok(Json::Object(vec![("applications", Json::Array(all))]))
}

fn get_bundled(input: &Input) -> Answered {
    Ok(match bundled::named(&input.text("name")) {
        None => Json::Exact(JsonValue::parse("null").expect("null is JSON")),
        Some(bundled) => Json::Object(vec![
            ("application", shipped(bundled)),
            ("document", Json::string(bundled.document)),
        ]),
    })
}

fn restore(input: &Input) -> Answered {
    let (name, replacing) = (input.text("name"), input.given("replacing"));
    let refused = |code, message: String| {
        let problem = Problem::new(Status::Refused, super::CODE, message);
        Err(Stopped::by(code, &name, problem))
    };
    let Some(bundled) = bundled::named(&name) else {
        let message = format!("no interface {} comes with this ob", json::quoted(&name));
        return refused("unknown-application", message);
    };
    let agreed = |saved: &str| replacing.as_deref() == Some(saved);
    match restored(bundled, &bundled.exposures(), agreed, &|_| input.reuse())? {
        Restored::Done(back) => Ok(Json::Object(vec![
            ("outcome", Json::string("restored")),
            ("application", application(&back.facts)),
            ("sameRegistration", Json::Bool(back.same)),
            ("warnings", said(&back.warnings)),
        ])),
        Restored::Differs(_, differences) => refused(
            "another-version",
            format!(
                "the saved document of {name} is whole, and this ob comes with another version: it {}",
                differences.join("; ")
            ),
        ),
    }
}

pub(super) fn application(facts: &Facts) -> Json {
    let registration = &facts.registration;
    let mut members = vec![
        ("name", Json::string(&registration.name)),
        ("id", Json::string(&registration.id)),
    ];
    let claims = &registration.claims;
    for (member, claim) in [("title", &claims.name), ("version", &claims.version)] {
        members.extend(claim.as_ref().map(|claim| (member, Json::string(claim))));
    }
    members.push(("digest", Json::string(&registration.digest)));
    members.push(("registered", Json::string(&registration.registered)));
    let updated = registration.updated.as_ref();
    members.extend(updated.map(|updated| ("updated", Json::string(updated))));
    match &registration.origin {
        Origin::File { location } | Origin::Url { location, .. } => {
            let mut origin = vec![
                ("location", Json::string(location)),
                ("fetched", Json::Bool(registration.origin.fetched())),
            ];
            if let Origin::Url {
                served_by,
                shortened,
                ..
            } = &registration.origin
            {
                let served_by = served_by.as_ref();
                origin.extend(served_by.map(|served_by| ("servedBy", Json::string(served_by))));
                origin.extend(shortened.then_some(("shortened", Json::Bool(true))));
            }
            members.push(("origin", Json::Object(origin)));
        }
        Origin::Bundled { name, distribution } => members.extend([
            ("bundled", Json::string(name)),
            ("distribution", Json::string(distribution)),
        ]),
        Origin::Piped => members.push(("suppliedBy", Json::string("person"))),
        Origin::Supplied => members.push(("suppliedBy", Json::string("call"))),
    }
    members.push(("exposures", exposures(&facts.exposures)));
    Json::Object(members)
}
fn shipped(bundled: &bundled::Bundled) -> Json {
    let document = bundled.document();
    let mut members = vec![("name", Json::string(bundled.name))];
    members.extend(document.name().map(|name| ("title", Json::string(name))));
    members.push(("digest", Json::string(bundled.digest())));
    members.push(("exposures", exposures(&bundled.exposures())));
    Json::Object(members)
}
fn exposures(all: &[Exposure<Path>]) -> Json {
    let exposure = |exposure: &Exposure<Path>| {
        let mut members = vec![("address", Json::string(exposure.address.to_string()))];
        let operation = exposure.operation.as_ref();
        members.extend(operation.map(|key| ("operation", Json::string(key))));
        Json::Object(members)
    };
    Json::Array(all.iter().map(exposure).collect())
}
fn said(warnings: &[Warning]) -> Json {
    let warning = |warning: &Warning| {
        let mut members = vec![("message", Json::string(warning.message()))];
        members.extend(hints(warning.own_hints()));
        Json::Object(members)
    };
    Json::Array(warnings.iter().map(warning).collect())
}
/// What a person can do about it, where there is something.
fn hints(all: &[String]) -> Option<(&'static str, Json)> {
    let hints = || Json::Array(all.iter().map(Json::string).collect());
    (!all.is_empty()).then(|| ("hints", hints()))
}
fn problem(reason: Reason) -> Json {
    let reason = reason.told(false);
    let mut members = vec![
        ("code", Json::string(reason.code)),
        ("message", Json::string(&reason.problem.message)),
    ];
    for (member, value) in [
        ("application", reason.application),
        ("address", reason.address),
    ] {
        members.extend(value.map(|value| (member, Json::string(value))));
    }
    members.extend(hints(&reason.problem.hints));
    Json::Object(members)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    /// Every operation of the OBI has one binding, to the one function that
    /// answers it, and no function is without an operation.
    #[test]
    fn each_operation_of_the_runtime_has_its_function() {
        let document: serde_json::Value = serde_json::from_str(bundled::RUNTIME.document).unwrap();
        let mut answered: BTreeSet<_> = OPERATIONS
            .iter()
            .map(|(key, _)| (*key).to_owned())
            .collect();
        assert_eq!(answered.len(), OPERATIONS.len());
        assert!(answered.insert("validateDocument".into()));
        let keys = |part: &str| document[part].as_object().unwrap().keys().cloned();
        assert_eq!(keys("operations").collect::<BTreeSet<_>>(), answered);
        assert_eq!(keys("bindings").len(), answered.len());
        for (key, operation) in document["operations"].as_object().unwrap() {
            let binding = &document["bindings"][format!("{key}.ob")];
            assert_eq!(
                (&binding["operation"], &binding["source"]),
                (&key.as_str().into(), &"ob".into())
            );
            let data = &binding["data"];
            let (command, input) = match (&**key, operation.get("input").is_some()) {
                ("validateDocument", _) => (
                    "runtime validate-document",
                    serde_json::json!({"stdin": "document"}),
                ),
                (_, true) => (
                    "runtime call",
                    format!(r#"{{"args": {{"operation": "{key}"}}, "stdin": $}}"#).into(),
                ),
                (_, false) => (
                    "runtime call",
                    serde_json::json!({"args": {"operation": {"const": key}}}),
                ),
            };
            assert_eq!(
                (&data["command"], &data["input"]),
                (&command.into(), &input),
                "{key}"
            );
        }
        let _ = bundled::RUNTIME.document();
    }
}
