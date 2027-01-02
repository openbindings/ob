//! MCP servers. `openbindings_mcp` holds the kind's rules, and nothing here reads
//! a method's name or decides what a message means. This file gives that kind to the SDK's
//! roles, and tells a person in ob's words what the kind found. How a server is reached is
//! the host's ([`Servers`]).
use super::{
    Added, Address, AnotherValue, BindingCheck, BindingProblem, CallData, CallEnd, Destination,
    Ending, Exchange, Explanation, Given, Held, LeadsTo, LeftTask, NoStart, Outlined, Planned,
    ProgramTrouble, Provider, ProviderError, Reach, Recalled, Registry, RunsFor, RunsPrograms,
    Sent, Uncallable, Unchecked, Unused, exchange::MessageMask, usage_r1::last_lines,
};
use crate::text;
use mcp_streamable_http::address::Address as HttpAddress;
use ob_tool::{NotStarted, Run, Tail, Tool};
use ob_usage::{Outline, Part};
use openbindings::{Binding, JsonObject, JsonRef, JsonValue};
use openbindings_context::ContextChallenge;
use openbindings_invocation::{
    BindingInvoker, BindingRequest, CancellationToken, InvocationControl, InvocationError,
    ProviderIo,
};
use openbindings_mcp::{
    AUTHORIZATION_REQUIRED, KIND, NEEDS_CLIENT_SUPPORT, PARTLY_ACCEPTED, PROTOCOL_ERROR,
    RESULT_MISMATCH, SOURCE_DATA, TASK_LEFT, TOOL_ERROR,
    data::{BadData, Server, SourceData, read_source},
    describe::DescribeTrouble,
    invoke::{
        ChangeDropped, Corrected, HandedOver, ListenEnded, McpTools, NotFollowed, ProtocolError,
        TaskNotice, TaskSaid,
    },
    link::{Connector, Declined, Link, Obstacle, Supplied, Work},
    project::PullTrouble,
    request::{Bound, read_request, unknown_method},
};
use openbindings_source_pull::{PullFailure, PullOutcome, PullRequest, SourcePuller};
use std::{
    collections::{BTreeMap, BTreeSet},
    future::{Future, Ready, pending, ready},
    io,
    path::{Path, PathBuf},
    pin::Pin,
    rc::Rc,
};

/// What a call or a pull sends, as the kind reads it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Sends {
    /// The method or the notification that a binding names. What is sent before it only
    /// opens the exchange. A pull has none.
    pub name: Option<String>,
    /// The header fields or the environment variables that take a member of the context,
    /// each with the member's place.
    pub context: Vec<(String, String)>,
}
impl Sends {
    /// Nothing is sent for a binding that the kind cannot read, so only a pull has none.
    pub fn is_pull(&self) -> bool {
        self.name.is_none()
    }
}

/// How the host reaches servers.
pub trait Servers {
    type Connector: Connector + 'static;
    /// For one call or pull, or for a look before it, which sends nothing.
    fn connector(&self, sends: Option<Sends>) -> Self::Connector;
    /// The file that a server would start from and its folder, if it is there and can be
    /// executed. This starts and asks nothing.
    fn place(&self, run: &Run) -> Result<(PathBuf, PathBuf), NoStart>;
}

/// Whether ob has a way to such a server, and can ask for its address exactly as written.
/// Whether a program is there is another question, for [`Servers::place`].
pub fn reachable(server: &Server) -> Result<(), Obstacle> {
    let Server::Url(url) = server else {
        return Ok(());
    };
    (HttpAddress::parse(url).as_ref())
        .is_some_and(mcp_streamable_http_reqwest::can_ask)
        .then_some(())
        .ok_or(Obstacle::Client)
}

/// A server, for a person. The values in a query can be secret.
pub fn server_name(server: &Server) -> String {
    match server {
        Server::Url(url) => text::resource_url(url).into_owned(),
        Server::Command { command, args } => {
            let words = std::iter::once(command).chain(args);
            words.map(String::as_str).collect::<Vec<_>>().join(" ")
        }
    }
}

/// The start of a server that is a program. ob looks up a name in PATH, as for any tool,
/// and takes a full path as it is.
pub fn run_of(server: &Server) -> Option<Run> {
    let Server::Command { command, args } = server else {
        return None;
    };
    let file = Path::new(command);
    Some(Run {
        tool: Tool {
            name: command.clone(),
            program: file.is_absolute().then(|| file.to_owned()),
        },
        words: args.clone(),
        input: None,
        folder: None,
        environment: None,
    })
}

pub fn register<S: Servers + 'static>(registry: &mut Registry, servers: S) {
    let mcp = Rc::new(Mcp { servers });
    let (explain, plan, outline) = (mcp.clone(), mcp.clone(), mcp.clone());
    let described = Rc::new(McpTools::new(Unasked));
    let provider = Provider::new(KIND, "built-in", described.clone())
        .with_checker(described)
        .with_invoker(mcp.clone(), 0)
        .with_puller(mcp, 0)
        .with_binding_check(Rc::new(|document, key| {
            check(&BindingRequest::new(document.clone(), key))
        }))
        .with_used_input(Rc::new(|binding| {
            let takes = read_request(binding.data().as_ref()).ok()?.takes_input();
            (!takes).then(BTreeSet::new)
        }))
        // Its data has a place for the value, or says that there is none.
        .with_unused_input(Rc::new(|binding| {
            let takes = read_request(binding.data().as_ref()).ok()?.takes_input();
            (!takes).then_some(Unused::Any)
        }))
        .with_several_outputs(Rc::new(|binding| {
            Some(match read_request(binding.data().as_ref()).ok()? {
                Bound::Request(request) => !request.emit.is_empty(),
                Bound::Notice(_) => false,
            })
        }))
        .with_programs(RunsPrograms {
            sources: RunsFor::These {
                which: runs_program,
                leads_to,
            },
            named: Rc::new(|source| {
                let server = source_of(source).and_then(|source| source.server);
                server.map(|server| server_name(&server)).ok_or("data")
            }),
            outline: Rc::new(move |request| outline.outlined(request)),
            plan: Rc::new(move |request, _| plan.plan(request)),
            static_check: None,
            plan_reads_input: false,
        })
        .with_reach(Rc::new(reach))
        .with_held(held)
        .with_recall(Rc::new(recalled))
        .with_call_name(call_name, &["tool", "request", "notify"])
        .with_handed_over(handed_over)
        .with_explanation(Rc::new(move |end, hints| match end {
            CallEnd::Invocation { error, control, .. } => {
                let binding = hints.and_then(super::CallHints::binding);
                let source = binding.map(Binding::source);
                let mut explained = explained(error, control, source.as_ref());
                // ob can add a source only to a document that a pull can write too.
                if let Some(hints) =
                    hints.filter(|hints| was_corrected(control) && hints.add_source().is_some())
                {
                    let check = hints.check_source();
                    let hint =
                        format!("{check} compares the binding with the server's list of tools");
                    explained.hints.push(hint);
                }
                explained
            }
            CallEnd::Preflight(request, _) => {
                let refused = explain.look(request).err();
                refused.map(|it| it.1).unwrap_or_default()
            }
            CallEnd::Challenge(_) => Explanation::default(),
        }))
        .marked_local_preflight()
        .marked_own_errors()
        .marked_reporting()
        .marked_complete_input()
        .with_single_input(Rc::new(|binding| {
            read_request(binding.data().as_ref()).is_ok_and(|request| request.single_input())
        }))
        .marked_preview();
    registry.register(provider);
}

struct Mcp<S> {
    servers: S,
}
/// Why a call would be refused, and what ob says beside it.
type Refusal = Box<(InvocationError, Explanation)>;

impl<S: Servers> Mcp<S> {
    /// Everything that can be told before the call: what it needs first, or else the
    /// program that it would start, if it starts one.
    fn look(
        &self,
        request: &BindingRequest,
    ) -> Result<(Option<ContextChallenge>, Option<Planned>), Refusal> {
        let needed = look(self.servers.connector(None), request.clone());
        let needed = needed.map_err(|error| {
            let explained = Explanation {
                details: refused(&error).into_iter().collect(),
                ..Default::default()
            };
            Box::new((error, explained))
        })?;
        Ok(match needed {
            None => (None, self.planned(request)?),
            needed => (needed, None),
        })
    }

    /// What a call would start.
    fn plan(&self, request: &BindingRequest) -> Result<Planned, Refusal> {
        let (_, planned) = self.look(request)?;
        planned.ok_or_else(|| Box::new((InvocationError::refused(), Explanation::default())))
    }

    /// The program of the call's source, if it has one, and where it is.
    fn planned(&self, request: &BindingRequest) -> Result<Option<Planned>, Refusal> {
        let binding = request.interface.binding(&request.binding);
        let source = binding.as_ref().map(Binding::source);
        let Some((run, added)) = source.as_ref().and_then(starts) else {
            return Ok(None);
        };
        let placed = self.servers.place(&run);
        let (file, folder) = placed.map_err(|why| {
            let (words, hints) = not_started(&why, source.as_ref());
            let explained = Explanation {
                words: Some(words),
                hints,
                ..Default::default()
            };
            Box::new((InvocationError::refused(), explained))
        })?;
        Ok(Some(Planned {
            file,
            folder,
            words: run.words,
            environment: None,
            input: None,
            talks: Some(added),
            in_memory: Err("ob talks to it while it runs".into()),
        }))
    }

    /// The same for every input.
    fn outlined(&self, request: &BindingRequest) -> Option<Outlined> {
        let binding = request.interface.binding(&request.binding)?;
        let (run, added) = starts(&binding.source())?;
        let (file, folder) = self.servers.place(&run).ok()?;
        Some(Outlined {
            file,
            folder,
            environment: None,
            talks: Some(added),
            fixed: Outline {
                words: run.words.into_iter().map(Part::Fixed).collect(),
                stdin: None,
            },
        })
    }
}

/// The program of a source, and the variables that the source adds.
fn starts(source: &openbindings::Source) -> Option<(Run, Added)> {
    let data = source_of(source.value().get("data"))?;
    let run = run_of(data.server.as_ref()?)?;
    let added = Added {
        from_context: data.context.into_iter().map(|(name, _)| name).collect(),
        fixed: data.fixed,
    };
    Some((run, added))
}

/// Why a server did not start, and what a person can do.
fn not_started(
    NoStart { why, shell_script }: &NoStart,
    source: Option<&openbindings::Source>,
) -> (String, Vec<String>) {
    let server = source.and_then(|source| source_of(source.value().get("data"))?.server);
    let command = match &server {
        Some(Server::Command { command, .. }) => command,
        _ => "the program",
    };
    let of = source.map_or_else(String::new, |source| {
        format!(" of source {}", text::visible(source.key()))
    });
    match why {
        // ob looks only for a name.
        NotStarted::NoTool if Path::new(command).file_name() != Some(command.as_ref()) => (
            format!("{command} is neither the name of a program nor the full path of its file"),
            vec![format!(
                "write the full path of its file as the command in the data{of}"
            )],
        ),
        NotStarted::NoTool => (
            format!("no program file is known for {command}: ob looked for it on PATH"),
            vec![format!(
                "install it, or write the full path of its file as the command in the data{of}"
            )],
        ),
        NotStarted::Refused(words) if *shell_script => {
            (words.clone(), shell_script_hints(command, &of))
        }
        NotStarted::Refused(words) => (words.clone(), vec![]),
    }
}
/// Windows would read the words of a `.cmd` file again by other rules, so ob starts none.
fn shell_script_hints(command: &str, of: &str) -> Vec<String> {
    let name = command.rsplit(['/', '\\']).next().unwrap_or(command);
    let name = name.split_once('.').map_or(name, |(name, _)| name);
    let is_npx = name.eq_ignore_ascii_case("npx");
    let first = if is_npx {
        "npx starts a server that is an npm package. Install the package, for example with npm install -g <package>. npm root -g then prints the folder that holds it, and \"bin\" in its package.json names the server's script"
    } else {
        "start the program that this script starts, with its own file and arguments"
    };
    let node = r#""server":{"command":"node","args":["<full path of the script>"]}"#;
    let give = match is_npx {
        true => format!("give {node}, followed by the server's other arguments"),
        false => format!(
            "give that program as the command, and its file and arguments in args. For a script of Node.js that is {node}"
        ),
    };
    let second = format!(
        "in the data{of}, {give}. Write the path out: ob does not fill in names such as %APPDATA%"
    );
    vec![first.into(), second]
}

/// The kind's own look at a call. It asks nobody and sends nothing.
fn look(
    connector: impl Connector,
    request: BindingRequest,
) -> Result<Option<ContextChallenge>, InvocationError> {
    let kind = McpTools::new(connector);
    let look = kind.handle_preflight(request, CancellationToken::new());
    look.into_inner()
}

/// For what the kind says without any host.
struct Unasked;
impl Connector for Unasked {
    fn can_ask(&self, server: &Server, _: &[&str], _: &[(String, String)]) -> Result<(), Obstacle> {
        reachable(server)
    }
    fn connect<'a>(
        &'a self,
        _: &'a Server,
        _: Supplied,
    ) -> Work<'a, Result<Box<dyn Link>, Declined>> {
        Box::pin(ready(Err(Declined)))
    }
    fn silence<'a>(&'a self, _: &'a Server) -> Work<'a, ()> {
        Box::pin(pending())
    }
    fn wait<'a>(&'a self, _: &'a Server, _: Option<u64>) -> Work<'a, ()> {
        Box::pin(pending())
    }
    fn stray_error(&self, _: Option<&Server>, _: &JsonObject) {}
}

impl<S: Servers> BindingInvoker for Mcp<S> {
    type Invoke<'a>
        = Pin<Box<dyn Future<Output = Result<(), InvocationError>> + 'a>>
    where
        S: 'a;
    type Preflight<'a>
        = Ready<Result<Option<ContextChallenge>, InvocationError>>
    where
        S: 'a;

    fn handle_invoke(
        &self,
        request: BindingRequest,
        io: ProviderIo,
        control: CancellationToken,
    ) -> Self::Invoke<'_> {
        Box::pin(async move {
            // Every member of the context is a value that the source sends.
            let context = request.context.as_ref();
            Exchange::hold(context.map(|context| context.value().value().clone()), "");
            let binding = request.interface.binding(&request.binding);
            let source = binding.as_ref().and_then(|binding| binding.source().data());
            let sends = sends(source.as_ref(), binding.as_ref());
            let kind = McpTools::new(self.servers.connector(Some(sends)));
            kind.handle_invoke(request, io, control).await
        })
    }

    fn handle_preflight(
        &self,
        request: BindingRequest,
        _: CancellationToken,
    ) -> Self::Preflight<'_> {
        let looked = self.look(&request);
        ready(looked.map(|(needed, _)| needed).map_err(|it| it.0))
    }
}

/// What the kind cannot read it refuses before it sends anything.
fn sends(source: Option<&JsonValue>, binding: Option<&Binding>) -> Sends {
    let context = read_source(source).ok().map(|source| source.context);
    let bound = binding.and_then(|binding| read_request(binding.data().as_ref()).ok());
    Sends {
        name: bound.map(|bound| match bound {
            Bound::Request(request) => request.method.as_str().to_owned(),
            Bound::Notice(told) => told.notice.name.to_owned(),
        }),
        context: (context.unwrap_or_default().into_iter())
            .map(|(field, member)| (field, place(&member)))
            .collect(),
    }
}
/// Where the context has a member, as a JSON Pointer.
fn place(member: &str) -> String {
    format!("/{}", member.replace('~', "~0").replace('/', "~1"))
}

impl<S: Servers> SourcePuller for Mcp<S> {
    type Error = io::Error;
    type Pull<'a>
        = Pin<Box<dyn Future<Output = Result<PullOutcome, PullFailure<io::Error>>> + 'a>>
    where
        S: 'a;

    fn handle_pull_source(
        &self,
        request: PullRequest,
        control: CancellationToken,
    ) -> Self::Pull<'_> {
        Box::pin(Exchange::observe(false, async move {
            let source = request.interface().source(request.source());
            let data = source.as_ref().and_then(|source| source.data());
            let context = request.context();
            Exchange::hold(context.map(|context| context.value().value().clone()), "");
            let kind = McpTools::new(self.servers.connector(Some(sends(data.as_ref(), None))));
            let pulled = kind.handle_pull_source(request, control).await;
            pulled.map_err(|why| why.map_error(|trouble| not_pulled(trouble, source.as_ref())))
        }))
    }
}

/// A pull has no other place than its error for what its requests showed.
fn not_pulled(trouble: PullTrouble, source: Option<&openbindings::Source>) -> io::Error {
    let said = match trouble {
        PullTrouble::Host | PullTrouble::Lost => Exchange::current().and_then(|exchange| {
            if let Some(unanswered) = &exchange.unanswered {
                return Some(unanswered.words());
            }
            match &exchange.program_trouble {
                Some(ProgramTrouble::NotStarted(why)) => {
                    let (words, hints) = not_started(why, source);
                    let hints = hints.into_iter().map(|hint| format!(". To use it, {hint}"));
                    return Some(std::iter::once(words).chain(hints).collect());
                }
                Some(ProgramTrouble::Silent(messages)) => {
                    let (silent, lines) = silent(source, messages);
                    let lines = lines.iter().map(|line| line.trim());
                    let lines: Vec<_> = std::iter::once(&*silent).chain(lines).collect();
                    return Some(lines.join(" "));
                }
                None => {}
            }
            if let Some(last) = exchange.hops.last()
                && last.status == Some(401)
            {
                let origin = exchange.shown_origin(&last.origin, &MessageMask::for_call(None));
                let (why, (hints, _)) = (wants_sign_in(401, None, source), with_a_token(source));
                let hints = hints.join("; ");
                return Some(format!(
                    "{origin} refused a question with 401: {why}. What can help: {hints}, with --context @FILE"
                ));
            }
            // A pull has no call.
            let refused = exchange.refused_redirect_ending(None);
            (refused.map(|end| end.how + &end.why)).or_else(|| shown(&exchange))
        }),
        _ => None,
    };
    io::Error::other(said.unwrap_or_else(|| trouble.to_string()))
}
impl ProviderError for DescribeTrouble {
    fn into_io(self) -> io::Error {
        io::Error::other(self)
    }
}

/// Why a server refused a request with `status`, which says that it wants a sign-in. The
/// scope is the server's word.
fn wants_sign_in(
    status: u64,
    scope: Option<&str>,
    source: Option<&openbindings::Source>,
) -> String {
    let sent = match takes(source).iter().any(|(field, _)| is_token(field)) {
        true => "the token",
        false => "what ob sent",
    };
    match (status, scope) {
        (403, Some(scope)) => format!(
            "{sent} lacks the scope {}",
            Exchange::credential_mask().excerpt(scope)
        ),
        (403, None) => format!("{sent} does not allow this"),
        _ => "it wants a sign-in. ob cannot sign in to MCP servers yet".into(),
    }
}
/// The header fields that take a member of the context, each with the member's name.
fn takes(source: Option<&openbindings::Source>) -> Vec<(String, String)> {
    let data = source.and_then(|source| source_of(source.value().get("data")));
    data.map(|data| data.context.into_iter().collect())
        .unwrap_or_default()
}
fn is_token(field: &str) -> bool {
    field.eq_ignore_ascii_case("authorization")
}
/// How a person helps themselves with a ready token. The kind sends a value from context as
/// it is, so it is the whole of the header field.
fn with_a_token(source: Option<&openbindings::Source>) -> (Vec<String>, AnotherValue) {
    let takes = takes(source);
    let data = source.and_then(|source| source_of(source.value().get("data")));
    let is_fixed = data.is_some_and(|data| data.fixed.iter().any(|(field, _)| is_token(field)));
    let (mut hints, mut value) = (vec![], AnotherValue::Taken);
    let mut file: serde_json::Map<_, _> = (takes.iter())
        .map(|(field, member)| {
            let given = if is_token(field) {
                "Bearer <token>"
            } else {
                "<value>"
            };
            (member.clone(), given.into())
        })
        .collect();
    let what = match takes.iter().find(|(field, _)| is_token(field)) {
        Some((_, member)) => {
            let is_one_word = |value: JsonRef<'_>| {
                (value.as_str()).is_some_and(|value| !value.contains(char::is_whitespace))
            };
            if Exchange::held_choice_matches(member, is_one_word) {
                hints.push(
                    "the value that ob sent has one word only. It usually begins with Bearer"
                        .into(),
                );
            }
            "get an access token from the service"
        }
        None if !is_fixed && !takes.is_empty() => "check what the service gave you",
        None => {
            let source = source.map_or_else(
                || "the source".into(),
                |source| format!("the source {}", text::visible(source.key())),
            );
            const TAKES: &str = r#""headers":{"Authorization":"authorization"}"#;
            hints.push(match is_fixed {
                true => format!(
                    r#"everyone who can read {source} can read the token in its data. In "headers" there, put "Authorization":"authorization" in place of its entry, and the source takes the token from context"#
                ),
                false => {
                    format!("{source} does not say that it takes a token. Add {TAKES} to its data")
                }
            });
            file.insert("authorization".into(), "Bearer <token>".into());
            value = AnotherValue::Undeclared;
            "get an access token from the service"
        }
    };
    let file = serde_json::Value::from(file).to_string();
    hints.push(format!("{what}, and give it as {}", text::visible(&file)));
    (hints, value)
}

/// What the last request showed, in words that hold whatever the kind made of it.
fn shown(exchange: &Exchange) -> Option<String> {
    let last = exchange.hops.last()?;
    let origin = || exchange.shown_origin(&last.origin, &MessageMask::for_call(None));
    match last.status {
        Some(200..=299) => Some(format!(
            "{} answered, and ob could not use the answer",
            origin()
        )),
        // It can have begun one.
        None if last.dispatched && last.bound.is_none() => {
            Some(format!("{} gave no answer that ob could read", origin()))
        }
        _ => exchange.said(),
    }
}

/// The command of the program of this source, if it is one.
fn program_of(source: Option<&openbindings::Source>) -> Option<String> {
    let server = source_of(source?.value().get("data"))?.server?;
    matches!(server, Server::Command { .. }).then(|| text::excerpt(&server_name(&server)))
}
/// That a program gave no answer, and what it said about it. A server writes what it likes
/// there, also what it got from context.
fn silent(source: Option<&openbindings::Source>, messages: &Tail) -> (String, Vec<String>) {
    let program = program_of(source).unwrap_or_else(|| "the program".into());
    let said = String::from_utf8_lossy(&messages.bytes);
    let masked = Tail {
        bytes: MessageMask::for_call(None).words(&said).into_bytes(),
        omitted: messages.omitted,
    };
    let lines = last_lines("it", &masked);
    (
        format!("{program} gave no answer that ob could read"),
        lines,
    )
}

/// The reason that the kind gives with a refusal, in words.
fn refused(error: &InvocationError) -> Option<String> {
    let reason = reason(error)?;
    let words = match &*reason {
        "source-data" => "the source's data has a member or a value that its kind does not define",
        "binding-data" => {
            "the binding's data has a member or a value that its kind does not define, or it does not suit the source"
        }
        "implementation" => {
            "this ob does not do what the source or the binding asks for, and another client may"
        }
        "revision" => {
            "no revision of MCP that the source permits has this request and is one of the server's"
        }
        "exchange" => "the request does not suit the exchange that ob has with the server",
        "host" => "ob did not reach the server",
        "input-value" => "the input does not suit the request",
        "header-mismatch" => "the server says that the header fields do not agree with the message",
        "capability" => {
            "the binding uses something that the server does not say it has, or that ob does not have"
        }
        other => return Some(format!("the reason is {}", text::excerpt(other))),
    };
    Some(words.into())
}
fn reason(error: &InvocationError) -> Option<String> {
    let data = error.data().filter(|_| error.code() == "ERR_REFUSED")?;
    Some(data.view().get("reason")?.as_str()?.into_owned())
}

/// Why this ob cannot call a binding, as far as the document tells.
fn check(request: &BindingRequest) -> BindingCheck {
    let Err(error) = look(Unasked, request.clone()) else {
        return BindingCheck::Met;
    };
    match reason(&error).as_deref() {
        None => BindingCheck::Met,
        // The source has a check of its own.
        Some("source-data") => BindingCheck::NotChecked(Unchecked {
            at: "",
            what: "data",
            why: "has data that its kind does not define".into(),
            pull_checks: false,
            code: Some(SOURCE_DATA.into()),
        }),
        Some("binding-data") => BindingCheck::Problem(BindingProblem {
            code: format!("{KIND}.binding-data"),
            at: Some("".into()),
            message: refused(&error).unwrap_or_default(),
            hint: None,
            explanation: None,
        }),
        Some(code) => {
            // Selection has already stopped. Preserve the kind's reason in
            // the binding problem, separately from its advice for a person.
            let message = unknown(request)
                .or_else(|| refused(&error))
                .unwrap_or_default();
            BindingCheck::Uncallable(Uncallable {
                at: "",
                reason: message.clone(),
                problem: Some(BindingProblem {
                    code: format!("{KIND}.{code}"),
                    at: Some("".into()),
                    message,
                    hint: None,
                    explanation: None,
                }),
            })
        }
    }
}

/// That the kind does not know the method that the binding names.
fn unknown(request: &BindingRequest) -> Option<String> {
    let data = request.interface.binding(&request.binding)?.data()?;
    unknown_method(Some(&data))?;
    let name = call_name(data.view())?;
    Some(format!(
        "this ob does not know {name}, and another client may"
    ))
}

fn source_of(data: Option<JsonRef<'_>>) -> Option<SourceData> {
    read_source(data.map(JsonRef::to_owned).as_ref()).ok()
}
/// Yes where the data does not tell.
fn runs_program(source: Option<JsonRef<'_>>) -> bool {
    let read = source_of(source);
    read.is_none_or(|source| matches!(source.server, Some(Server::Command { .. })))
}
/// The address of the source's server. No context changes it.
fn address(source: &SourceData) -> Option<reqwest::Url> {
    match source.server.as_ref()? {
        Server::Url(url) => reqwest::Url::parse(url).ok(),
        Server::Command { .. } => None,
    }
}
fn origin(source: &SourceData) -> Option<String> {
    Some(address(source)?.origin().ascii_serialization())
}
fn leads_to(binding: &Binding, _: Option<&JsonValue>) -> Vec<LeadsTo> {
    let source = source_of(binding.source().value().get("data"));
    let url = source.and_then(|source| address(&source));
    let to = |url| LeadsTo {
        url: Some(url),
        chosen: false,
    };
    url.into_iter().map(to).collect()
}

fn reach(source: Option<JsonRef<'_>>, _: Option<&[JsonRef<'_>]>) -> Reach {
    let Some(source) = source_of(source) else {
        return Reach::default();
    };
    let (to, place) = match (&source.server, address(&source)) {
        (Some(Server::Command { command, args }), _) => {
            let program = Destination::Program {
                name: command.clone(),
                file: None,
                // With `npx`, they say which server it is.
                with: args.clone(),
            };
            (program, "in the environment variable")
        }
        (_, Some(url)) => {
            let public = text::resource_url(url.as_str()).into_owned();
            let address = Destination::Address(Address {
                shown: text::address_excerpt(&public),
                exact: url.into(),
                url: Some(public),
                template: None,
            });
            (address, "in the header")
        }
        _ => return Reach::default(),
    };
    let mut credentials = BTreeMap::<String, Sent>::new();
    for (field, member) in &source.context {
        let how = format!("{place} {}", text::quoted(field));
        let sent = credentials.entry(member.clone()).or_insert_with(|| Sent {
            how: String::new(),
            form: "a value that the server asks for",
            known: true,
            in_address: false,
            to: Some(origin(&source).into_iter().collect()),
            signs_in_at: BTreeSet::new(),
            unread_sign_ins: BTreeSet::new(),
            scopes: BTreeSet::new(),
        });
        // One member can go into several.
        if !sent.how.is_empty() {
            sent.how.push_str(" and ");
        }
        sent.how.push_str(&how);
    }
    Reach {
        to: Some(BTreeSet::from([to])),
        credentials: Some(credentials),
        ..Reach::default()
    }
}

/// The members that the source takes from context, and never their values.
fn held(context: JsonRef<'_>, data: Option<JsonRef<'_>>) -> Option<Held> {
    let source = source_of(data);
    let origin = source.as_ref().and_then(origin);
    let mut held = Held::default();
    for member in context.members()? {
        let name = member.name.as_str()?.into_owned();
        let takes = |source: &SourceData| source.context.iter().any(|(_, taken)| *taken == name);
        if source.as_ref().is_some_and(takes) {
            held.given.push(Given {
                at: place(&name),
                name,
                origin: origin.clone(),
            });
        } else {
            held.unread = true;
        }
    }
    Some(held)
}

/// What a binding sends, as its data has it. Nothing here compares a name: whether the
/// kind knows one is for the kind to say.
fn call_name(data: JsonRef<'_>) -> Option<String> {
    let owned = data.to_owned();
    if matches!(
        read_request(Some(&owned)),
        Err(BadData::Binding | BadData::Source)
    ) && unknown_method(Some(&owned)).is_none()
    {
        return None;
    }
    let words = [
        ("tool", "the tool"),
        ("request", "the method"),
        ("notify", "the notification"),
    ];
    words.into_iter().find_map(|(member, what)| {
        let name = data.get(member)?.as_str()?.into_owned();
        Some(format!("{what} {}", text::excerpt(&name)))
    })
}

fn recalled(was: CallData<'_>, is: CallData<'_>) -> Recalled {
    let same = |was: Option<JsonRef<'_>>, is: Option<JsonRef<'_>>| match (was, is) {
        (Some(was), Some(is)) => was.to_owned().semantic_eq(&is.to_owned()) == Some(true),
        (was, is) => was.is_none() && is.is_none(),
    };
    let (Some(ran), Some(runs)) = (was.1.and_then(call_name), is.1.and_then(call_name)) else {
        return Recalled::Untold;
    };
    if ran != runs {
        return Recalled::Other(format!("now calls {runs}, and not {ran}"));
    }
    if same(was.0, is.0) && same(was.1, is.1) {
        return Recalled::Same;
    }
    let server = |data| source_of(data)?.server;
    Recalled::Other(match (server(was.0), server(is.0)) {
        (Some(before), Some(now)) if before != now => {
            let now = text::address_excerpt(&server_name(&now));
            format!("still calls {runs}, and at {now} now")
        }
        _ => format!("still calls {runs}, and can do it differently"),
    })
}

fn handed_over(control: &InvocationControl) -> Option<LeftTask> {
    let diagnostic = control.diagnostic()?;
    let HandedOver { task, server } = diagnostic.downcast_ref()?;
    Some(LeftTask {
        server: server_name(server),
        task: task.clone(),
    })
}

/// Said beside the server's refusal of a call. It holds also where no second one went out.
const CORRECTED: &str = "For a second call ob took the header fields that this tool asks for now from the server's list of tools";

/// Whether the kind took other header fields for a second call.
fn was_corrected(control: &InvocationControl) -> bool {
    (control.diagnostic()).is_some_and(|diagnostic| diagnostic.is::<Corrected>())
}
type Diagnostic = dyn std::error::Error + Send + Sync;
/// Whether the kind told this before the request that failed, so that it does not say why
/// that one did.
fn is_earlier(diagnostic: &Diagnostic) -> bool {
    diagnostic.is::<Corrected>()
        || diagnostic.is::<ChangeDropped>()
        || matches!(
            diagnostic.downcast_ref(),
            Some(TaskNotice::NotOffered | TaskNotice::StateDropped)
        )
}

fn explained(
    error: Option<&InvocationError>,
    control: &InvocationControl,
    source: Option<&openbindings::Source>,
) -> Explanation {
    let exchange = Exchange::current().unwrap_or_default();
    let mut explained = exchange.explanation(error, false, None);
    let last = exchange.hops.last();
    let diagnostic = control.diagnostic();
    let is_earlier = diagnostic.as_deref().is_some_and(is_earlier);
    let is_redirect = exchange.refused_redirect.is_some()
        && (diagnostic.as_deref()).is_some_and(|diagnostic| diagnostic.is::<NotFollowed>());
    let noticed = diagnostic.and_then(|diagnostic| {
        // The caller has the handle, or ob says that a task may go on. A redirect is told
        // from the exchange, which knows where it led.
        let told = diagnostic.is::<HandedOver>() || is_redirect;
        (!told).then(|| said(&*diagnostic))
    });
    let Some(error) = error else {
        explained.notes.extend(noticed);
        return explained;
    };
    explained.connection_lost_before_response =
        last.is_some_and(|last| last.dispatched && last.status.is_none() && last.bound.is_none());
    if error.data().is_none() {
        if let Some(refused) = &exchange.refused_redirect {
            explained.outcome = exchange.refused_redirect_ending(Some("the call"));
            explained.hints.push(refused.hint.clone());
            return explained;
        }
        if let Some(ProgramTrouble::Silent(messages)) = &exchange.program_trouble {
            let (silent, lines) = silent(source, messages);
            explained.words = Some(silent);
            explained.details.extend(noticed);
            explained.details.extend(lines);
            return explained;
        }
        // What the kind noticed is nearer to the reason than the status of an answer.
        let (earlier, reason) = match is_earlier {
            true => (noticed, None),
            false => (None, noticed),
        };
        explained.words = reason.or_else(|| shown(&exchange));
        explained.details.extend(earlier);
    } else {
        explained.details.extend(noticed);
        // The error has a reason of its own. This is why the kind could not correct the call.
        if let Some(refused) = exchange.refused_redirect.as_ref().filter(|_| is_redirect) {
            let ending = exchange.refused_redirect_ending(None);
            explained.details.extend(ending.map(|ending| ending.how));
            explained.hints.push(refused.hint.clone());
        }
    }
    if error.code() == "ERR_REFUSED" {
        if exchange.unsent().is_some() && reason(error).as_deref() == Some("host") {
            // The error has data, which hides `words`.
            explained.unreached = true;
            explained.details.extend(exchange.said());
        } else if let Some(ProgramTrouble::NotStarted(why)) = &exchange.program_trouble {
            let (words, hints) = not_started(why, source);
            explained.details.push(words);
            explained.hints.extend(hints);
        } else if reason(error).as_deref() == Some("host") && was_corrected(control) {
            // It had answered the first call.
            (explained.details).push("ob did not reach the server for that second call".into());
        } else {
            explained.details.extend(refused(error));
        }
        return explained;
    }
    let origin =
        |last: &super::Hop| exchange.shown_origin(&last.origin, &MessageMask::for_call(None));
    if error.code() == AUTHORIZATION_REQUIRED
        && let (Some(last), Some(data)) = (last, error.data())
    {
        let data = data.view();
        let status = data.get("status").and_then(|it| it.as_number()?.to_u64());
        let scope = data
            .get("scope")
            .and_then(|it| Some(it.as_str()?.into_owned()));
        let status = status.unwrap_or(401);
        let was_sent = data.get("requestSent").and_then(|it| it.as_bool());
        explained.refused_late = status == 403 && was_sent != Some(false);
        explained.outcome = Some(Ending {
            how: format!("{} refused the call with {status}", origin(last)),
            why: format!(": {}", wants_sign_in(status, scope.as_deref(), source)),
        });
        let (hints, value) = with_a_token(source);
        explained.hints.extend(hints);
        explained.another_value = Some(value);
        return explained;
    }
    explained.operations_own = error.code() == TOOL_ERROR;
    let how = match error.code() {
        TOOL_ERROR => "says that the call failed",
        RESULT_MISMATCH => "answered, and the result has not what the binding reads from it",
        NEEDS_CLIENT_SUPPORT => "needs something of its client that ob does not have",
        PARTLY_ACCEPTED => "accepted only a part of what the binding asks for",
        PROTOCOL_ERROR => "answered with an error",
        TASK_LEFT => "may go on with the task that the call began",
        _ => return explained,
    };
    if let Some(who) = last.map(origin).or_else(|| program_of(source)) {
        explained.outcome = Some(Ending {
            how: format!("{who} {how}"),
            why: String::new(),
        });
    }
    explained
}

/// What the kind noticed beside the end of a call, with the beginning of the server's own
/// words.
fn said(diagnostic: &Diagnostic) -> String {
    let mask = Exchange::credential_mask();
    if let Some(error) = diagnostic.downcast_ref::<ProtocolError>()
        && let Some(message) = &error.message
    {
        return format!("{error}: {}", mask.excerpt(message));
    }
    if let Some(Corrected { rejection }) = diagnostic.downcast_ref() {
        return format!("{}. {CORRECTED}", said(rejection));
    }
    if let Some(TaskNotice::NotOffered) = diagnostic.downcast_ref() {
        return "ob makes this call as an ordinary one and not as a task, so it lasts until the tool ends".into();
    }
    if let Some(TaskSaid { status, message }) = diagnostic.downcast_ref() {
        let (status, message) = (status.clone(), mask.excerpt(message));
        return TaskSaid { status, message }.to_string();
    }
    if let Some(ListenEnded { reason }) = diagnostic.downcast_ref() {
        let reason = mask.excerpt(reason);
        return ListenEnded { reason }.to_string();
    }
    MessageMask::for_call(None).words(&diagnostic.to_string())
}

#[cfg(test)]
mod tests {
    use super::{super::RefusedRedirect, *};
    use serde_json::{Value, json};

    struct Nobody;
    impl Servers for Nobody {
        type Connector = Unasked;
        fn connector(&self, _: Option<Sends>) -> Unasked {
            Unasked
        }
        fn place(&self, _: &Run) -> Result<(PathBuf, PathBuf), NoStart> {
            Err(NoStart {
                why: NotStarted::NoTool,
                shell_script: false,
            })
        }
    }
    /// The kind as ob has it, and a binding with this data.
    fn bound(data: &Value) -> (Registry, Binding) {
        // Not in the order of the alphabet, which `json!` gives them.
        bound_with(r#"{"X-Key": "a/b", "X-Again": "a/b"}"#, data)
    }
    fn bound_with(headers: &str, data: &Value) -> (Registry, Binding) {
        let source = json!({"kind": KIND, "data": {"server": {"url": "https://notes.test/mcp?key=made-up"},
            "headers": "HEADERS"}});
        let document = json!({"openbindings": "0.2.0", "operations": {"o": {}},
            "sources": {"s": source},
            "bindings": {"b": {"operation": "o", "source": "s", "data": data}}});
        let document = document.to_string().replace(r#""HEADERS""#, headers);
        let document = openbindings::validate_document(document.as_bytes());
        let document = document.unwrap().conformant().unwrap();
        let mut registry = Registry::default();
        register(&mut registry, Nobody);
        let binding = document.binding("b").unwrap();
        (registry, binding)
    }
    fn request(method: &str) -> Value {
        json!({"request": method, "params": {"name": "echo"}, "input": {"to": "/arguments"}, "output": {"from": ""}})
    }

    /// Everything that ob knows of a method comes from the kind. Of one that the kind does
    /// not know, ob has the name as it was written, and nothing else.
    #[test]
    fn an_unknown_method_is_named_and_nothing_else_is_said_of_it() {
        let told = |method: &str| {
            let (registry, binding) = bound(&request(method));
            let provider = registry.get(KIND).unwrap();
            let name = provider.call_name(binding.data().unwrap().view());
            (name, provider.several_outputs(&binding))
        };
        for (method, name) in [
            ("acme/tools/call", r#"the method "acme/tools/call""#),
            ("Tools/call", r#"the method "Tools/call""#),
            ("tools/call ", r#"the method "tools/call ""#),
            ("tools/callx", r#"the method "tools/callx""#),
        ] {
            assert_eq!(told(method), (Some(name.into()), None), "{method}");
        }
        let known = r#"the method "tools/call""#;
        assert_eq!(told("tools/call"), (Some(known.into()), Some(false)));
    }

    /// The address is shown without what can be secret in it, and one member of the
    /// context that goes into two headers is told once, with the headers in the order of the
    /// document.
    #[test]
    fn a_source_leads_to_its_address_with_what_it_takes_from_context() {
        let (registry, binding) = bound(&json!({"tool": "t", "input": "none", "output": "none"}));
        let provider = registry.get(KIND).unwrap();
        let to = provider.leads_to(&binding, None).unwrap();
        let to: Vec<_> = to.into_iter().filter_map(|to| to.url).collect();
        assert_eq!(to.len(), 1);
        assert_eq!(to[0].as_str(), "https://notes.test/mcp?key=made-up");

        let source = binding.source().data();
        let reach = reach(source.as_ref().map(JsonValue::view), None);
        let to = reach.to.unwrap();
        assert!(
            to.iter()
                .all(|to| matches!(to, Destination::Address(to) if !to.shown.contains("made-up"))),
            "a query is shown"
        );
        let sent = reach.credentials.unwrap();
        assert_eq!(sent.keys().collect::<Vec<_>>(), ["a/b"]);
        assert_eq!(
            sent["a/b"].how,
            r#"in the header "X-Key" and in the header "X-Again""#
        );
        let sends = sends(source.as_ref(), None);
        let places: Vec<_> = sends.context.iter().map(|(_, at)| at.as_str()).collect();
        assert_eq!(places, ["/a~1b", "/a~1b"]);
    }

    /// A login that stands in the document belongs in context, and ob says how.
    #[test]
    fn a_token_that_everyone_can_read_is_told_to_belong_in_context() {
        let data = json!({"tool": "t", "input": "none", "output": "none"});
        let says = |headers: &str| {
            let (_, binding) = bound_with(headers, &data);
            with_a_token(Some(&binding.source())).0.remove(0)
        };
        let takes = r#""headers":{"Authorization":"authorization"}"#;
        assert_eq!(
            says(r#"{"authorization": {"value": "Bearer made-up"}}"#),
            r#"everyone who can read the source s can read the token in its data. In "headers" there, put "Authorization":"authorization" in place of its entry, and the source takes the token from context"#
        );
        // It takes another value from context as well.
        let headers = r#"{"Authorization": {"value": "Bearer made-up"}, "X-Team": "team"}"#;
        let (_, binding) = bound_with(headers, &data);
        let (hints, value) = with_a_token(Some(&binding.source()));
        assert!(hints[0].starts_with("everyone who can read the source s"));
        let given = r#"{"authorization":"Bearer <token>","team":"<value>"}"#;
        assert!(hints[1].ends_with(given), "{hints:?}");
        assert_eq!(value, AnotherValue::Undeclared);
        assert_eq!(
            says(r#"{"X-Team": {"value": "a"}}"#),
            format!("the source s does not say that it takes a token. Add {takes} to its data")
        );
    }

    /// The kind refuses with it also where ob is the one that lacks something.
    #[test]
    fn a_capability_that_ob_lacks_is_not_said_to_be_the_servers() {
        let data = JsonValue::parse(r#"{"reason": "capability"}"#).unwrap();
        let error = InvocationError::new("ERR_REFUSED", Some(data)).unwrap();
        let said = refused(&error).unwrap();
        assert!(said.ends_with("or that ob does not have"), "{said}");
    }

    /// What the kind tells before the last request is not taken for the reason of its end.
    #[test]
    fn what_came_before_the_last_request_is_no_reason() {
        let rejection = || ProtocolError {
            code: Some(-32020),
            message: None,
            data: None,
        };
        let corrected = Corrected {
            rejection: rejection(),
        };
        assert!(is_earlier(&corrected));
        assert!(is_earlier(&ChangeDropped));
        assert!(is_earlier(&TaskNotice::NotOffered));
        assert!(is_earlier(&TaskNotice::StateDropped));
        assert!(!is_earlier(&TaskNotice::MayExist));
        assert!(!is_earlier(&rejection()));
    }

    #[tokio::test]
    async fn a_pull_names_the_question_that_was_redirected() {
        Exchange::observe(false, async {
            Exchange::refuse_redirect(Some(RefusedRedirect {
                request: Some("tools/list".into()),
                from: "https://notes.test".into(),
                to: "https://other.test".into(),
                barred: None,
                hint: String::new(),
            }));
            assert_eq!(
                not_pulled(PullTrouble::Lost, None).to_string(),
                "https://notes.test redirects tools/list to https://other.test, and ob does not follow it there, since nobody has allowed that address. This request was not sent"
            );
        })
        .await;
    }

    /// The server chooses where the cut falls. A value that it goes through is masked whole.
    #[tokio::test]
    async fn no_beginning_of_a_value_is_left_where_a_servers_words_are_cut() {
        const VALUE: &str = "made-up-token-of-forty-characters-in-all";
        let before = "x".repeat(110);
        let words = || format!("{before}{VALUE} and much more");
        let shown = format!("\"{before}<masked>\"... (164 characters)");
        Exchange::observe(false, async {
            Exchange::withhold([VALUE.to_owned()]);
            let error = ProtocolError {
                code: Some(-32000),
                message: Some(words()),
                data: None,
            };
            let task = TaskSaid {
                status: "failed".into(),
                message: words(),
            };
            let ended = ListenEnded { reason: words() };
            for (said, of) in [
                (said(&error), "JSON-RPC error -32000"),
                (said(&task), "the failed task"),
                (said(&ended), "ended the listen"),
            ] {
                assert!(said.contains(of), "{said}");
                assert!(said.ends_with(&format!(": {shown}")), "{said}");
            }
        })
        .await;
    }

    /// A name is looked up in PATH, and only a full path is taken as it is: what a relative
    /// one means depends on where ob runs.
    #[test]
    fn a_program_starts_by_its_name_or_its_full_path() {
        let run = |command: &str| {
            let args = vec!["a \"b\"".into(), String::new()];
            let command = command.into();
            run_of(&Server::Command { command, args }).unwrap()
        };
        let full = std::env::current_dir().unwrap().join("notes-mcp");
        let full = full.to_str().unwrap();
        for (command, program) in [
            ("notes-mcp", None),
            ("./notes-mcp", None),
            (full, Some(PathBuf::from(full))),
        ] {
            let run = run(command);
            assert_eq!(run.tool.name, command);
            assert_eq!(run.tool.program, program);
            assert_eq!(run.words, ["a \"b\"", ""]);
            assert_eq!((run.environment, run.folder, run.input), (None, None, None));
        }
        assert_eq!(run_of(&Server::Url("https://notes.test/mcp".into())), None);
    }

    /// On Windows npx is a script of the shell, and ob starts none.
    #[test]
    fn a_script_of_the_shell_comes_with_what_to_write_instead() {
        let hints = |command: &str| shell_script_hints(command, " of source notes");
        for npx in ["npx", "npx.cmd", r"C:\Program Files\nodejs\NPX.CMD"] {
            assert!(hints(npx)[0].starts_with("npx starts a server"), "{npx}");
        }
        for other in ["notes-mcp.cmd", "npx-notes"] {
            assert!(
                hints(other)[0].starts_with("start the program that"),
                "{other}"
            );
        }
        let instead = r#"in the data of source notes, give "server":{"command":"node","args":["<full path of the script>"]}, followed by"#;
        assert!(hints("npx")[1].starts_with(instead));
    }
}
