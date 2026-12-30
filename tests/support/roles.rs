//! Test providers own the illustrative data, including a queue-free scripted pull
//! result for exercising uncommon SDK role reports. Compiled only by test targets.
use super::Provider;
use crate::task_fixture::{self, KIND, RECORDED_KIND};
use openbindings::{JsonRef, JsonValue};
use openbindings_kind_description::*;
use openbindings_source_pull::{PULL_SOURCE, PullFailure, PullOutcome, PullRequest, SourcePuller};
use serde_json::{Value, json};
use std::borrow::Cow;
use std::future::{Ready, ready};

/// A kind and the provider that registers it.
pub(crate) struct Roles(&'static str, &'static str);
pub(super) fn providers() -> Vec<Provider> {
    let mut providers: Vec<_> = [
        // The Tasks HTTP source has a provider. Its MCP source has none.
        (task_fixture::installed_kind(), "built-in", true),
        ("test@1", "built-in", true),
        ("private@1", "built-in", true),
        ("delegate@1", "d_test", true),
        ("exec@1", "built-in", true),
        ("exec@2", "d_exec", true),
        ("empty@1", "built-in", false),
        ("layout@1", "built-in", false),
        // Checked and pulled built in, invoked through a delegate.
        ("split@1", "built-in", true),
        ("split@1", "d_split", false),
        // Pulled through a delegate, and neither checked nor invoked.
        ("pull@1", "d_pull", true),
        // Invoked through a delegate, and neither checked nor pulled: a
        // registration an earlier ob wrote, which this ob's delegate add
        // refuses (choice 74), so it stands for no session.
        ("invoke@1", "d_invoke", false),
        // Kinds whose descriptor gives schemas of both data: built in, a
        // delegate's, and one whose schemas reach another document, so no
        // data gets a verdict.
        ("typed@1", "built-in", true),
        ("typed@2", "d_typed", true),
        ("typed@3", "built-in", true),
        // Kinds a delegate describes in a schema ob cannot use, in one that
        // gives no verdict, and with no check, though it lists one.
        ("odd@1", "d_odd", true),
        ("odd@2", "d_odd", true),
        ("odd@3", "d_odd", true),
        // A titled form whose value carries alternatives with no title.
        ("forms@1", "built-in", true),
        // A challenge whose alternatives have no title.
        ("alts@1", "built-in", true),
    ]
    .map(|(kind, origin, pulls)| {
        let roles = std::rc::Rc::new(Roles(kind, origin));
        let mut provider = Provider::new(kind, origin, roles.clone()).with_checker(roles.clone());
        if kind == "test@1" {
            provider = provider.with_binding_check(std::rc::Rc::new(|doc, key| {
                use crate::kinds::{BindingCheck, BindingProblem};
                if doc
                    .binding(key)
                    .is_some_and(|binding| binding.value().get("x-unusable").is_some())
                {
                    BindingCheck::Problem(BindingProblem {
                        hint: None,
                        at: None,
                        code: "test.binding-unusable".into(),
                        message: "the binding is unusable".into(),
                        explanation: None,
                    })
                } else {
                    BindingCheck::Met
                }
            }));
        }
        if pulls {
            provider = provider.with_puller(roles.clone(), 0);
        }
        if roles
            .supports()
            .contains(&openbindings_invocation::INVOKE_BINDING)
        {
            provider = provider.with_invoker(roles, 0);
        }
        provider
    })
    .into();
    if std::env::var(task_fixture::KIND_ENV).as_deref() == Ok(STARTS_KIND) {
        let roles = std::rc::Rc::new(Roles(STARTS_KIND, "built-in"));
        let provider = Provider::new(STARTS_KIND, "built-in", roles.clone())
            .with_checker(roles)
            .with_puller(std::rc::Rc::new(Starting), 0);
        providers.push(provider.with_programs(crate::service_cases::either_programs()));
    }
    if std::env::var(task_fixture::KIND_ENV).as_deref() == Ok("ledger@1") {
        for kind in ["ledger@1", "ledger@2"] {
            let roles = std::rc::Rc::new(Roles(kind, "built-in"));
            let p = Provider::new(kind, "built-in", roles.clone())
                .with_puller(roles.clone(), 0)
                .with_checker(roles.clone())
                .with_invoker(roles, 0);
            providers.push(if kind == "ledger@1" {
                p.marked_bound_credentials()
                    .marked_local_preflight()
                    .with_finding_explanation(ledger_finding)
                    .with_reach(std::rc::Rc::new(|_, _| crate::kinds::Reach {
                        credentials: Some(Default::default()),
                        ..Default::default()
                    }))
                    .with_held(|context, _| {
                        context.get("saved")?;
                        Some(crate::kinds::Held {
                            choices: vec!["/saved".into()],
                            chosen: vec!["the ledger that you chose".into()],
                            ..Default::default()
                        })
                    })
            } else {
                p
            });
        }
    }
    providers
}
fn ledger_finding(
    finding: crate::kinds::SourceFinding<'_>,
    _: Option<JsonRef<'_>>,
    hints: &dyn crate::kinds::SourceHints,
) -> crate::kinds::FindingExplanation {
    let mut explained = crate::kinds::FindingExplanation::default();
    match finding {
        crate::kinds::SourceFinding::Loss {
            code: "ledger.field",
            ..
        } => {
            explained.sentence = Some("lost a field".into());
            explained.hints.push(hints.check());
        }
        crate::kinds::SourceFinding::Check {
            code: "BAD_SOURCE", ..
        } => {
            explained.sentence = Some("the account list is incomplete".into());
            explained.hints.push(hints.check());
        }
        _ => {}
    }
    explained
}
fn exact(v: &Value) -> JsonValue {
    JsonValue::parse(v.to_string()).expect("test carrier")
}
/// An operational failure for `reason`, with the code the kind computes
/// from its data's `code`, qualified by the kind's own prefix, when the
/// data names one, as the built-in kinds give their codes.
fn failure(reason: String, data: Option<JsonRef<'_>>) -> std::io::Error {
    match data.and_then(|d| d.get("code")?.as_str()) {
        Some(code) => std::io::Error::other(crate::kinds::KindFailure::new(
            format!("test.{code}"),
            reason,
        )),
        None => std::io::Error::other(reason),
    }
}
fn challenge(kind: &str) -> ContextChallenge {
    let mut schema = json!({"type":"object","properties":{"token":{"type":"string","writeOnly":true}},"required":["token"]});
    if kind == "alts@1" {
        schema["properties"]["key"] = json!({"type":"string","writeOnly":true});
        schema["anyOf"] = json!([{"required":["token"]},{"required":["key"]}]);
        schema.as_object_mut().unwrap().remove("required");
    }
    let challenge = json!({"message":"A credential is needed.","schema":schema});
    ContextChallenge::from_json(exact(&challenge).as_object().unwrap()).unwrap()
}
impl Roles {
    fn supports(&self) -> Vec<&'static str> {
        if self.0 == "split@1" {
            return if self.1 == "built-in" {
                vec![CHECK_SOURCE, PULL_SOURCE]
            } else {
                vec![openbindings_invocation::INVOKE_BINDING]
            };
        }
        if matches!(self.0, "pull@1" | "odd@3") {
            return vec![PULL_SOURCE];
        }
        let mut ops = Vec::new();
        if self.0 != "invoke@1" {
            ops.push(CHECK_SOURCE);
        }
        if !matches!(self.0, "invoke@1" | "empty@1" | "layout@1") {
            ops.push(PULL_SOURCE);
        }
        if matches!(
            self.0,
            KIND | RECORDED_KIND | "invoke@1" | "ledger@1" | "ledger@2"
        ) {
            ops.push(openbindings_invocation::INVOKE_BINDING);
        }
        ops
    }
}
impl KindDescriptor for Roles {
    type Error = std::io::Error;
    type List<'a> = Ready<Result<Vec<KindSummary>, Self::Error>>;
    type Describe<'a> = Ready<Result<KindDescription, Self::Error>>;
    fn handle_list_kinds(&self, _: CancellationToken) -> Self::List<'_> {
        let mut supports = self.supports();
        if self.0 == "odd@3" {
            supports.push(CHECK_SOURCE);
        }
        ready(
            KindSummary::from_json(exact(&json!({"kind":self.0,"supports": supports})))
                .map(|s| vec![s])
                .map_err(|_| std::io::Error::other("invalid fixture summary")),
        )
    }
    fn handle_describe_kind(
        &self,
        _: DescribeKindRequest,
        _: CancellationToken,
    ) -> Self::Describe<'_> {
        let d = json!({"description":"Read the test description.","executes":self.0.starts_with("exec@")});
        let mut doc = json!({"kind":self.0,"description":"Test fixture","supports":[]});
        let supports = self.supports();
        for (op, field) in [
            (CHECK_SOURCE, "check"),
            (PULL_SOURCE, "pull"),
            (openbindings_invocation::INVOKE_BINDING, "invoke"),
        ] {
            if supports.contains(&op) {
                doc[field] = d.clone();
            }
        }
        if self.0 != "empty@1" {
            doc["sourceData"] = if matches!(self.0, KIND | RECORDED_KIND) {
                json!({"oneOf":[{"title":"Embedded","description":"The document is the source. Nothing is fetched.","type":"object","properties":{"artifact":{}},"required":["artifact"]},{"title":"Fetched","description":"Read from the URL on every pull.","type":"object","properties":{"fetch":{"type":"string"}},"required":["fetch"]}]})
            } else if self.0 == "split@1" {
                // A menu of one form, which Enter takes.
                json!({"oneOf":[{"title":"Nothing","description":"The source carries no data.","const":null}]})
            } else {
                json!(true)
            };
        }
        match self.0 {
            "odd@1" => doc["sourceData"] = json!({"type":"strng"}),
            "odd@2" => doc["sourceData"] = json!({"$ref":"https://schemas.test/data.json"}),
            "forms@1" => {
                doc["sourceData"] = json!({"oneOf":[
                    {"title":"Embedded","type":"object","required":["artifact"],"properties":{
                        "artifact":{"title":"The document","type":"object","properties":{"paths":{},"webhooks":{}},
                            "anyOf":[{"required":["paths"]},{"required":["webhooks"]}]},
                        "note":{"$ref":"#/$defs/note"},
                        "secret":{"type":"integer","writeOnly":true,"maximum":9}}},
                    {"title":"Fetched","type":"object","properties":{"fetch":{"type":"string"}},"required":["fetch"]}],
                    "$defs":{"note":{"maxLength":3}}});
            }
            _ => {}
        }
        if self.0 == "typed@3" {
            let elsewhere = json!({"$ref":"https://schemas.test/data.json"});
            doc["sourceData"] = elsewhere.clone();
            doc["bindingData"] = elsewhere;
        } else if self.0.starts_with("typed@") {
            let text = json!({"type":"string"});
            doc["sourceData"] = json!({"type":"object","properties":{"path":text}});
            doc["bindingData"] =
                json!({"type":"object","properties":{"col":text},"required":["col"]});
        }
        doc["supports"] = json!(supports);
        ready(
            KindDescription::from_json(exact(&doc))
                .map_err(|_| std::io::Error::other("invalid fixture description")),
        )
    }
}
fn permitted(kind: &str, context: Option<&Context>) -> bool {
    if kind == "delegate@1" {
        return context.is_none();
    }
    !matches!(kind, "private@1" | "alts@1")
        || context.is_some_and(|c| {
            c.value()
                .value()
                .get("token")
                .and_then(JsonRef::as_str)
                .as_deref()
                == Some("test-secret")
        })
}
impl SourceChecker for Roles {
    type Error = std::io::Error;
    type Check<'a> = Ready<Result<CheckResult, CheckFailure<Self::Error>>>;
    fn handle_check_source(&self, r: CheckSourceRequest, _: CancellationToken) -> Self::Check<'_> {
        if !permitted(self.0, r.context().as_ref()) {
            return ready(Ok(CheckResult::Challenge(
                ContextChallengeResult::new(challenge(self.0)).unwrap(),
            )));
        }
        if r.data().is_some_and(|v| v.get("cancel").is_some()) {
            return ready(Err(CheckFailure::Cancelled));
        }
        if let Some(reason) = r
            .data()
            .and_then(|v| v.get("fail")?.as_str().map(Cow::into_owned))
        {
            return ready(Err(CheckFailure::Operational(failure(
                reason,
                r.data().as_ref().map(JsonValue::view),
            ))));
        }
        if r.data().is_some_and(|v| v.get("reject").is_some()) {
            let rejection = CheckRejection::from_json(exact(
                &json!({"rejection":{"code":"BAD_SOURCE","message":"the description is incomplete"}}),
            ))
            .unwrap();
            return ready(Ok(CheckResult::Rejected(rejection)));
        }
        if r.data().is_some_and(|v| v.get("mismatch").is_some()) {
            let other = exact(&json!({"kind":"other@1"}));
            return ready(
                CheckResult::from_json(other).map_err(|_| {
                    CheckFailure::Operational(std::io::Error::other("invalid fixture"))
                }),
            );
        }
        // Other data, or none, when the data given says what the check
        // returns.
        let data = r
            .data()
            .filter(|given| given.get("drops").is_none())
            .map(|given| {
                given
                    .get("returns")
                    .map_or(given.clone(), JsonRef::to_owned)
            });
        // The fixture, not the CLI, chooses the description and completes data.
        let new = if matches!(self.0, KIND | RECORDED_KIND) {
            let admin = data.as_ref().is_some_and(|d| d.get("fetch").is_some());
            let (title, n) = if admin {
                ("Task Manager Admin API 2.0.0", 8900)
            } else {
                ("Task Manager API 1.4.0", 11900)
            };
            json!({"kind":self.0,"data":{"artifact":{"info":{"title":title},"padding":"x".repeat(n)}},"description":title}).to_string()
        } else if self.0 == "layout@1"
            && let Some(data) = data.as_ref().filter(|data| data.get("capture").is_some())
        {
            format!(
                "{{\"kind\":\"layout@1\",\"description\":{},\"data\":{}}}",
                serde_json::to_string(&*data.text()).unwrap(),
                data.text()
            )
        } else {
            format!(
                "{{\"kind\":\"{}\"{}}}",
                self.0,
                data.map(|v| format!(",\"data\":{}", v.text()))
                    .unwrap_or_default()
            )
        };
        ready(
            CheckResult::from_json(JsonValue::parse(new).unwrap())
                .map_err(|_| CheckFailure::Operational(std::io::Error::other("invalid fixture"))),
        )
    }
}
impl SourcePuller for Roles {
    type Error = std::io::Error;
    type Pull<'a> = Ready<Result<PullOutcome, PullFailure<Self::Error>>>;
    fn handle_pull_source(&self, r: PullRequest, _: CancellationToken) -> Self::Pull<'_> {
        if !permitted(self.0, r.context()) {
            return ready(Ok(PullOutcome::Challenge(
                ContextChallengeResult::new(challenge(self.0)).unwrap(),
            )));
        }
        let data = r.interface().source(r.source()).and_then(|s| s.data());
        if data.as_ref().is_some_and(|v| v.get("cancel").is_some()) {
            return ready(Err(PullFailure::Cancelled));
        }
        if let Some(reason) = data
            .as_ref()
            .and_then(|v| v.get("fail")?.as_str().map(Cow::into_owned))
        {
            return ready(Err(PullFailure::Operational(failure(
                reason,
                data.as_ref().map(JsonValue::view),
            ))));
        }
        let result = if let Some(result) = data.as_ref().and_then(|d| d.get("result")) {
            result.to_owned()
        } else if matches!(self.0, KIND | RECORDED_KIND) {
            exact(&tasks(&r, self.0))
        } else {
            exact(&json!({"additions":{},"report":{"added":[],"existing":[],"exhaustive":true}}))
        };
        ready(
            PullOutcome::from_json(result)
                .map_err(|_| PullFailure::Operational(std::io::Error::other("bad fixture"))),
        )
    }
}
/// A kind that executes. Some of its sources start a program, and others do not.
pub(crate) const STARTS_KIND: &str = "exec@3";
/// Its pull. The source's data has the words of a `program`, and those of the one
/// `after` that, once the document's schema Free is a string. Behind a word & is another
/// program that starts at the same time. A first word NOTE=x is a variable. `closes` says
/// whether it leaves something open that closes soon after, and then writes a file of that
/// name. `insists` says whether the kind tries again where it was refused. The file `starts`
/// gets a line for each start that ob allowed.
struct Starting;
impl SourcePuller for Starting {
    type Error = std::io::Error;
    type Pull<'a> =
        std::pin::Pin<Box<dyn Future<Output = Result<PullOutcome, PullFailure<Self::Error>>> + 'a>>;
    fn handle_pull_source(&self, r: PullRequest, _: CancellationToken) -> Self::Pull<'_> {
        Box::pin(async move {
            let data = r.interface().source(r.source()).and_then(|s| s.data());
            let data: Value = serde_json::from_str(&data.unwrap().view().text()).unwrap();
            // A request to a server is judged by this.
            assert_eq!(crate::service::handed_out(), Ok(None));
            assert!(!crate::service::bars_programs());
            let schemas = r.interface().document().value().get("schemas");
            let free = schemas.and_then(|schemas| schemas.get("Free")?.get("type")?.as_str());
            let settled = free.as_deref() == Some("string");
            if data["closes"] == true {
                crate::closings::wait_for("reader", async {
                    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                    std::fs::write("closes", "").unwrap();
                    true
                });
            }
            let words = match &data["after"] {
                Value::Array(after) if settled => Some(after),
                _ => data["program"].as_array(),
            };
            if let Some(words) = words {
                let words: Vec<_> = words.iter().map(|w| w.as_str().unwrap().into()).collect();
                let mut started = start(&words).await;
                if data["insists"] == true && started.is_err() {
                    assert!(crate::service::bars_programs());
                    started = start(&words).await;
                }
                if let Err(why) = started {
                    let why = std::io::Error::other(format!("{why:?}"));
                    return Err(PullFailure::Operational(why));
                }
            }
            let result = &data[if settled { "settled" } else { "result" }];
            PullOutcome::from_json(exact(result))
                .map_err(|_| PullFailure::Operational(std::io::Error::other("bad fixture")))
        })
    }
}
async fn start(words: &[String]) -> Result<ob_tool::Outcome, ob_tool::NotStarted> {
    match words.iter().position(|word| word == "&") {
        None => start_one(words).await,
        Some(at) => {
            let (one, other) = tokio::join!(start_one(&words[..at]), start_one(&words[at + 1..]));
            one.and(other)
        }
    }
}
async fn start_one(words: &[String]) -> Result<ob_tool::Outcome, ob_tool::NotStarted> {
    use ob_tool::{Deliver as _, Limits, Process, Run, Start, Tool};
    use std::io::Write as _;
    let allow = async |start: &Start<'_>| -> Result<(), String> {
        crate::service::allow_program(start).await?;
        let mut starts = std::fs::OpenOptions::new();
        let mut starts = starts.append(true).create(true).open("starts").unwrap();
        writeln!(starts, "{} {}", start.file.display(), start.words.join(" ")).unwrap();
        Ok(())
    };
    let process = Process {
        path: std::env::var_os("PATH").unwrap(),
        allow,
        outlived: || (),
    };
    let note = words[0].strip_prefix("NOTE=").map(|note| {
        let mut all = vec![("NOTE".to_owned(), note.to_owned())];
        // Python needs it on Windows.
        all.extend(std::env::var("SystemRoot").map(|root| ("SystemRoot".to_owned(), root)));
        all
    });
    let run = Run {
        tool: Tool {
            name: "reader".into(),
            program: Some(crate::loopback::programs::python()),
        },
        words: words[usize::from(note.is_some())..].into(),
        input: None,
        folder: None,
        environment: note,
    };
    process.deliver(run, &Limits::default()).await
}
fn tasks(r: &PullRequest, kind: &str) -> Value {
    let source = r.source();
    let mut additions = json!({});
    let mut added = Vec::new();
    let mut existing = Vec::new();
    let embedded = r
        .interface()
        .source(source)
        .and_then(|s| s.data())
        .is_some_and(|d| d.get("artifact").is_some());
    let is_admin = source == "adminApi";
    let ops: &[&str] = if is_admin {
        &["auditTasks", "exportTasks"]
    } else {
        &["createTask", "listTasks", "completeTask", "deleteTask"]
    };
    let bindings: Vec<_> = r
        .interface()
        .bindings()
        .into_iter()
        .flatten()
        .filter(|b| b.source_key() == source)
        .collect();
    for op in ops {
        let b = bindings.iter().find(|b| {
            b.operation_key() == *op
                || (*op == "deleteTask" && b.operation_key() == "acme.tasks.deleteTask")
        });
        if let Some(b) = b {
            let row = json!({"binding":b.key(),"status":"current"});
            let row = match (*op, embedded) {
                ("createTask", false)
                    if b.operation()
                        .input()
                        .and_then(|s| s.json().at("/properties/dueDate").map(JsonRef::to_owned))
                        .is_none() =>
                {
                    let mut input: Value =
                        serde_json::from_str(&b.operation().input().unwrap().json().text())
                            .unwrap();
                    input["properties"]["dueDate"] = json!({"type":"string"});
                    json!({"binding":b.key(),"status":"stale","message":"the operation's input gained the optional property dueDate","change":"non-breaking","proposal":{"input":input}})
                }
                ("completeTask", false)
                    if b.data()
                        .and_then(|d| {
                            d.get("target")
                                .and_then(JsonRef::as_str)
                                .map(Cow::into_owned)
                        })
                        .as_deref()
                        != Some("#/paths/~1tasks~1{id}~1done/post") =>
                {
                    json!({"binding":b.key(),"status":"stale","message":"target moved to POST /tasks/{id}/done","change":"non-breaking","proposal":{"data":{"target":"#/paths/~1tasks~1{id}~1done/post"}}})
                }
                _ => row,
            };
            existing.push(row);
            continue;
        }
        let key = format!("{op}.{source}");
        let mut row = json!({"binding":key,"operation":op});
        if r.interface().operation(op).is_some() {
            row["reused"] = json!(true);
        } else {
            // An embedded description's operations refer to its schemas, so
            // a pull keeps them (Source Puller, Using the result).
            additions["operations"][*op] = match (*op, embedded) {
                ("createTask", true) => json!({"output":{"$ref":"#/schemas/Task"}}),
                ("listTasks", true) => json!({"output":{"$ref":"#/schemas/Problem"}}),
                ("auditTasks", true) => json!({"output":{"$ref":"#/schemas/Audit"}}),
                _ => json!({}),
            };
        }
        additions["bindings"][&key] = json!({"operation":op,"source":source,"data":{"target":op}});
        added.push(row);
    }
    let mut report = json!({"exhaustive":true,"added":added,"existing":existing});
    if embedded {
        let schemas: &[&str] = if is_admin {
            &["Audit"]
        } else {
            &["Task", "Problem"]
        };
        for s in schemas {
            if r.interface().schema(s).is_none() {
                additions["schemas"][s] = json!({"type":"object"});
            }
        }
        if !is_admin {
            let (name, _) = kind.split_once('@').unwrap();
            report["omitted"] = json!([{"status":"excluded","reasonCode":format!("{name}.webhooks"),"message":"Webhooks are not callable targets.","rule":format!("{kind} section 3"),"details":{"webhook":"taskCompleted"}}]);
        }
    }
    json!({"additions":additions,"report":report})
}

impl openbindings_invocation::BindingInvoker for Roles {
    type Invoke<'a> = Ready<Result<(), openbindings_invocation::InvocationError>>;
    type Preflight<'a> =
        Ready<Result<Option<ContextChallenge>, openbindings_invocation::InvocationError>>;
    fn handle_invoke<'a>(
        &'a self,
        _: openbindings_invocation::BindingRequest,
        _: openbindings_invocation::ProviderIo,
        _: CancellationToken,
    ) -> Self::Invoke<'a> {
        ready(Ok(()))
    }
    fn handle_preflight<'a>(
        &'a self,
        request: openbindings_invocation::BindingRequest,
        _: CancellationToken,
    ) -> Self::Preflight<'a> {
        let needs_context = matches!(self.0, "ledger@1" | "ledger@2")
            && request
                .interface
                .binding(&request.binding)
                .and_then(|b| b.source().data())
                .is_some_and(|d| d.get("restricted").is_some());
        ready(Ok(needs_context.then(|| challenge(self.0))))
    }
}
