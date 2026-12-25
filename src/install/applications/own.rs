//! The calls that ob's own management commands make. Each goes the way of any
//! call of `app:runtime`: by the ordinary invoker and the binding of the
//! document, to `ob runtime call`, which ob enters in memory. The binding never
//! names a command for people, so none can come back to itself. The caller
//! holds no lock, since the operation takes its own.
use super::{
    CODE, Facts, Origin, Registration, exposure::Exposure, paths::Path, registration::Claims,
};
use crate::{
    exit::Status,
    inside,
    install::{self, uncoded},
    json::{self, Json},
    kinds::{self, Programs, Registry},
    obi::Problem,
    output::Warning,
    text,
};
use ob_tool::{Deliver, Limits, NotStarted, Outcome, Run, Status as Ended, Stream};
use openbindings::JsonValue;
use openbindings_invocation::{
    CancellationToken, DefaultOperationInvoker, OperationRequest, OutputEvent,
};
use serde_json::Value;
use std::{
    cell::Cell,
    env,
    ops::ControlFlow,
    path::{Path as File, PathBuf},
    rc::Rc,
};

/// Why a call of the runtime gave no answer.
pub(in crate::install) enum Unanswered {
    Problem(Problem),
    /// The operation said why itself, and ended with this status.
    Said(u8),
}
impl From<Problem> for Unanswered {
    fn from(problem: Problem) -> Self {
        Self::Problem(problem)
    }
}

/// The tool of the runtime's document, which is this very ob.
struct Itself(Rc<Cell<Option<u8>>>);
impl Itself {
    async fn enter(&self, run: Run, limits: &Limits) -> Result<Outcome, NotStarted> {
        let code = inside::own(&run.words).filter(|_| run.environment.is_none());
        let code = code.ok_or_else(|| NotStarted::Refused("ob answers no such command".into()))?;
        let folder = env::current_dir().unwrap_or_default();
        // Only an answer that is too long stops it, and what gives a long one
        // changes nothing. So nothing goes on that anybody has to know of.
        let outcome = ob_tool::enter_whole(run, folder, code, limits, || {}).await?;
        if let Ended::Exit(status) = outcome.status {
            self.0.set(u8::try_from(status).ok());
        }
        Ok(outcome)
    }
}
impl Deliver for Itself {
    async fn deliver(&self, run: Run, limits: &Limits) -> Result<Outcome, NotStarted> {
        self.enter(run, limits).await
    }
}
impl Stream for Itself {
    async fn stream(
        &self,
        _: Run,
        _: &Limits,
        _: impl AsyncFnMut(&[u8]) -> ControlFlow<()>,
    ) -> Result<Outcome, NotStarted> {
        Err(NotStarted::Refused("ob gives one answer".into()))
    }
}
impl Programs for Itself {
    fn place(&self, _: &Run) -> Result<(PathBuf, PathBuf), NotStarted> {
        Err(NotStarted::NoTool)
    }
    fn delivery(&self, _: &Run, _: &File, _: &File) -> Result<(), String> {
        Ok(())
    }
}

/// The answer of one operation, called once.
pub(super) fn call(operation: &str, input: Option<Json>) -> Result<Value, Unanswered> {
    let ended = Rc::new(Cell::new(None));
    let mut registry = Registry::default();
    kinds::register_usage(&mut registry, Itself(ended.clone()));
    let invoker = DefaultOperationInvoker::new(&registry);
    let request = OperationRequest::operation(super::bundled::RUNTIME.document(), operation);
    let answer = install::runtime()?.block_on(async {
        let invocation = invoker
            .invoke(request, CancellationToken::new())
            .map_err(|error| error.to_string())?;
        let (mut given, mut output) = invocation.split();
        if let Some(input) = input {
            let input = JsonValue::parse(json::member_text(&input, 0));
            let input = input.map_err(|error| error.to_string())?;
            let sent = given.send(input).await;
            sent.map_err(|error| error.to_string())?;
        }
        given.close();
        let mut answer = None;
        while let Some(event) = output.next().await {
            match event {
                OutputEvent::Output(value) => answer = Some(value),
                OutputEvent::Error(error) => return Err(error.to_string()),
                _ => {}
            }
        }
        answer.ok_or_else(|| "it gave no answer".to_owned())
    });
    match (answer, ended.get()) {
        (Ok(answer), _) => serde_json::from_str(&answer.text()).map_err(|_| unread(operation)),
        (Err(why), ended) => Err(unanswered(operation, ended, &why)),
    }
}
/// `ended` is the status of the operation, which has done its work with 0. A
/// person must not take a removal for one that never began.
fn unanswered(operation: &str, ended: Option<u8>, why: &str) -> Unanswered {
    let why = text::visible(why);
    let said = match ended {
        Some(0) => {
            format!("{operation} of ob's own runtime ended, but gave no usable answer: {why}")
        }
        Some(status) => return Unanswered::Said(status),
        None => format!("ob could not call {operation} of its own runtime: {why}"),
    };
    super::trouble(said).into()
}
fn unread(operation: &str) -> Unanswered {
    super::trouble(format!(
        "ob cannot read what {operation} of its own runtime gave"
    ))
    .into()
}

/// The first reason of a refusal, as the command for people says it. None where
/// the operation did what was asked.
pub(super) fn refusal(answer: &Value) -> Option<Problem> {
    let problem = answer["problems"].get(0)?;
    let message = problem["message"].as_str().unwrap_or_default().to_owned();
    let mut said = match problem["code"].as_str().unwrap_or_default() {
        "unknown-application" | "record-not-usable" => {
            crate::obi::unread(crate::obi::Unread::NotReadable, None, message)
        }
        "unknown-operation" | "address-not-valid" => uncoded(message),
        _ => Problem::new(Status::Refused, CODE, message),
    };
    said.hints = hints(problem);
    Some(said)
}
pub(super) fn hints(of: &Value) -> Vec<String> {
    let hints = of["hints"].as_array().into_iter().flatten();
    hints.filter_map(|it| Some(it.as_str()?.into())).collect()
}
pub(super) fn warnings(answer: &Value) -> Vec<Warning> {
    let all = answer["warnings"].as_array().into_iter().flatten();
    all.filter_map(|it| Some(Warning::new(it["message"].as_str()?).hints(hints(it))))
        .collect()
}

/// What `application` of the runtime wrote.
pub(super) fn facts(application: &Value) -> Result<Facts, Unanswered> {
    read(application).ok_or_else(|| unread("an operation"))
}
fn read(application: &Value) -> Option<Facts> {
    let text = |of: &Value, member: &str| of[member].as_str().map(str::to_owned);
    let own = |member: &str| text(application, member);
    let from = &application["origin"];
    let origin = match (text(from, "location"), own("bundled")) {
        (_, Some(name)) => Origin::Bundled {
            name,
            distribution: own("distribution")?,
        },
        (Some(location), _) if from["fetched"] == true => Origin::Url {
            location,
            served_by: text(from, "servedBy"),
            shortened: from["shortened"] == true,
        },
        (Some(location), _) => Origin::File { location },
        _ if application["suppliedBy"] == "call" => Origin::Supplied,
        _ => Origin::Piped,
    };
    let exposures = application["exposures"].as_array()?.iter();
    let exposure = |of: &Value| {
        Some(Exposure {
            address: Path::read(of["address"].as_str()?).ok()?,
            operation: text(of, "operation"),
        })
    };
    Some(Facts {
        registration: Registration {
            id: own("id")?,
            name: own("name")?,
            claims: Claims {
                name: own("title"),
                version: own("version"),
            },
            origin,
            digest: own("digest")?,
            registered: own("registered")?,
            updated: own("updated"),
        },
        exposures: exposures.map(exposure).collect::<Option<_>>()?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_call_without_an_answer_says_whether_the_operation_ended() {
        let said = |ended| match unanswered("removeApplication", ended, "a\u{1b}") {
            Unanswered::Problem(problem) => problem.message,
            Unanswered::Said(status) => status.to_string(),
        };
        assert_eq!(said(Some(3)), "3");
        assert_eq!(
            said(Some(0)),
            "removeApplication of ob's own runtime ended, but gave no usable answer: a\\u001b"
        );
        assert_eq!(
            said(None),
            "ob could not call removeApplication of its own runtime: a\\u001b"
        );
    }

    /// The operations leave out nothing that a command for people shows.
    #[test]
    fn an_answer_holds_every_fact_of_a_registration() {
        let location = || String::from("/a/b.obi");
        let origins = [
            Origin::File {
                location: location(),
            },
            Origin::Url {
                location: location(),
                served_by: None,
                shortened: false,
            },
            Origin::Url {
                location: location(),
                served_by: Some("https://b.test/\u{1b}x".into()),
                shortened: true,
            },
            Origin::Bundled {
                name: "documents".into(),
                distribution: "another".into(),
            },
            Origin::Piped,
            Origin::Supplied,
        ];
        for origin in origins {
            for some in [false, true] {
                let claim = |text: &str| some.then(|| text.to_owned());
                let exposure = |path: &str, operation: Option<String>| Exposure {
                    address: Path::read(path).unwrap(),
                    operation,
                };
                let facts = Facts {
                    registration: Registration {
                        id: "1".into(),
                        name: "acme".into(),
                        claims: Claims {
                            name: claim("Ta\"sks\n"),
                            version: claim("4"),
                        },
                        origin: origin.clone(),
                        digest: "sha256:0".into(),
                        registered: "2026-12-24T00:00:00Z".into(),
                        updated: claim("2026-12-25T00:00:00Z"),
                    },
                    exposures: vec![
                        exposure("acme", None),
                        exposure("acme-list all", claim("list")),
                    ],
                };
                let written = json::member_text(&super::super::runtime::application(&facts), 0);
                let read = read(&serde_json::from_str(&written).unwrap()).unwrap();
                assert_eq!(read.registration, facts.registration);
                assert_eq!(read.exposures, facts.exposures);
            }
        }
    }
}
