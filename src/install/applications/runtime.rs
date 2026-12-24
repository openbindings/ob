//! What answers the operations of `app:runtime`, the OBI of ob's own
//! applications: `ob runtime call`, for a program. Each answer is made by the
//! function that the command for a person uses, and a refusal is an answer.
//! The OBI is part of ob. No file of ob's holds it, so none can damage it.
use super::{
    Origin, Store, bundled,
    commands::{Reason, Restored, Stopped, free, keep, mistaken, removed, restored},
    exposure::Exposure,
    names,
    paths::Path,
    store::Facts,
};
use crate::{
    exit::Status,
    install::{Answer, Result, arg, uncoded},
    json::{self, Json},
    obi::{self, Problem, Versioned},
    output::Warning,
    text,
};
use clap::ArgMatches;
use openbindings::{Conformance, ConformantDocument, JsonValue};
use std::{cell::OnceCell, io};

type Answered = std::result::Result<Json, Stopped>;
type Operation = fn(&Input) -> Answered;

/// Each operation that `ob runtime call` answers. The last one of the OBI,
/// `validateDocument`, has a command of its own, which ob can also run in memory.
const OPERATIONS: [(&str, Operation); 6] = [
    ("listApplications", list),
    ("registerApplication", register),
    ("removeApplication", remove),
    ("listBundledApplications", list_bundled),
    ("getBundledApplication", get_bundled),
    ("restoreBundledApplication", restore),
];

pub(in crate::install) fn call(args: &ArgMatches) -> Result<Answer> {
    let name = arg(args, "operation")?;
    let (_, operation) = (OPERATIONS.iter().find(|(key, _)| *key == name)).ok_or_else(|| {
        uncoded(format!(
            "ob runtime call answers no operation {}",
            text::visible(&json::quoted(name))
        ))
        .hint("ob show app:runtime lists the operations".into())
    })?;
    let answer = match operation(&Input::default()) {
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

/// The input on standard input, read once an operation asks for a member.
#[derive(Default)]
struct Input(OnceCell<JsonValue>);
impl Input {
    fn text(&self, member: &str) -> Result<String> {
        let missing = || unusable(format!("the input needs {member}, a text"));
        self.given(member)?.ok_or_else(missing)
    }
    /// A member that may be missing.
    fn given(&self, member: &str) -> Result<Option<String>> {
        let input = match self.0.get() {
            Some(input) => input,
            None => {
                let read = obi::admitted(io::stdin().lock())
                    .map_err(|e| unusable(format!("standard input: {}", obi::reason(&e))))?;
                let value = crate::document_limits::value(read)
                    .map_err(|e| unusable(format!("standard input is not one JSON value: {e}")))?;
                self.0.get_or_init(|| value)
            }
        };
        let Some(value) = input.get(member) else {
            return Ok(None);
        };
        let text = value.as_str().map(|text| Some(text.into_owned()));
        text.ok_or_else(|| unusable(format!("{member} in the input must be a text")))
    }
}
fn unusable(message: String) -> Problem {
    uncoded(message).hint("ob show app:runtime <operation> describes its input".into())
}

fn list(_: &Input) -> Answered {
    let (mut applications, mut unreadable) = (vec![], vec![]);
    if let Some(store) = Store::read()? {
        for (name, facts) in store.all(|_| ())? {
            match facts {
                Ok(facts) => applications.push(application(&facts)),
                Err(why) => unreadable.push(Json::Object(vec![
                    ("name", Json::string(&name)),
                    ("message", Json::string(why.reason(&store.path(&name)))),
                ])),
            }
        }
    }
    Ok(Json::Object(vec![
        ("applications", Json::Array(applications)),
        ("unreadable", Json::Array(unreadable)),
    ]))
}

fn register(input: &Input) -> Answered {
    let (name, given) = (input.text("name")?, input.text("document")?);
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
    let read = accepted(&name, given).map_err(|why| refused("document-not-accepted", why));
    let (document, warning) = match (named, read) {
        (Ok(()), Ok(read)) => read,
        (Err(Stopped::Refused(mut all)), Err(Stopped::Refused(more))) => {
            all.extend(more);
            return Err(Stopped::Refused(all));
        }
        (Err(stopped), _) | (_, Err(stopped)) => return Err(stopped),
    };
    let (facts, mut warnings) = keep(&name, &document, Origin::Supplied, vec![])?;
    warnings.extend(warning);
    warnings.extend(mistaken(&facts.registration, &facts.exposures));
    Ok(Json::Object(vec![
        ("outcome", Json::string("registered")),
        ("application", application(&facts)),
        ("warnings", said(&warnings)),
    ]))
}
/// A document that may be registered, and what its kinds do not accept in it;
/// or why it may not be.
fn accepted(
    name: &str,
    text: String,
) -> std::result::Result<(ConformantDocument, Option<Warning>), String> {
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
    let command = format!("ob validate {}", super::argument(name));
    let warning = crate::validate::kind_data_warning("-", &document, &loaded, &command)
        .map_err(|e| obi::reason(&e))?;
    Ok((document, warning.map(Warning::new)))
}

fn remove(input: &Input) -> Answered {
    Ok(Json::Object(match removed(&input.text("name")?)? {
        None => vec![("outcome", Json::string("absent"))],
        Some((_, warnings)) => vec![
            ("outcome", Json::string("removed")),
            ("warnings", said(&warnings)),
        ],
    }))
}

fn list_bundled(_: &Input) -> Answered {
    let all = bundled::ALL.iter().map(shipped).collect();
    Ok(Json::Object(vec![("applications", Json::Array(all))]))
}

fn get_bundled(input: &Input) -> Answered {
    Ok(match bundled::named(&input.text("name")?) {
        None => Json::Exact(JsonValue::parse("null").expect("null is JSON")),
        Some(bundled) => Json::Object(vec![
            ("application", shipped(bundled)),
            ("document", Json::string(bundled.document)),
        ]),
    })
}

fn restore(input: &Input) -> Answered {
    let (name, replacing) = (input.text("name")?, input.given("replacing")?);
    let refused = |code, message: String| {
        let problem = Problem::new(Status::Refused, super::CODE, message);
        Err(Stopped::by(code, &name, problem))
    };
    let Some(bundled) = bundled::named(&name) else {
        let message = format!("no application {} comes with this ob", json::quoted(&name));
        return refused("unknown-application", message);
    };
    let agreed = |saved: &str| replacing.as_deref() == Some(saved);
    match restored(bundled, &bundled.exposures(), agreed)? {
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

fn application(facts: &Facts) -> Json {
    let registration = &facts.registration;
    let mut members = vec![("name", Json::string(&registration.name))];
    let claims = &registration.claims;
    for (member, claim) in [("title", &claims.name), ("version", &claims.version)] {
        members.extend(claim.as_ref().map(|claim| (member, Json::string(claim))));
    }
    members.push(("digest", Json::string(&registration.digest)));
    members.push(("registered", Json::string(&registration.registered)));
    match &registration.origin {
        Origin::File { location } | Origin::Url { location, .. } => {
            let origin = vec![
                ("location", Json::string(location)),
                ("fetched", Json::Bool(registration.origin.fetched())),
            ];
            members.push(("origin", Json::Object(origin)));
        }
        Origin::Bundled { name, .. } => members.push(("bundled", Json::string(name))),
        Origin::Piped | Origin::Supplied => {}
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
        let message = Json::string(warning.message());
        Json::Object(vec![("message", message)])
    };
    Json::Array(warnings.iter().map(warning).collect())
}
fn problem(reason: Reason) -> Json {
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
