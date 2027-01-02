//! Server tasks for clients of 2025-11-25.
//!
//! It keeps what was promised and says what to answer. It invokes nothing, sends nothing and reads
//! no clock: the server loop does, and tells it what happened. The loop also declares
//! [`Tasks::capabilities`], and answers `-32601` for what [`Tasks::answer`] does not know.
use crate::{
    Revision,
    ask::tied,
    json::{self, array, entries, object, quote},
    request::owned,
    schema::is_object,
    server::{Catalog, Decoded, TaskSupport, Tool, failure},
};
use exact_json_value::{JsonRef, JsonValue};

/// Said of a cancelled call, also when its operation ended well after all.
const CANCELLED: &str = "The call was cancelled. It is not known whether it had any effect.";

/// A JSON-RPC error.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RpcError {
    pub code: i64,
    pub message: &'static str,
}
const NO_TASK: RpcError = RpcError { code: -32602, message: "No such task" };
const NO_PLACE: RpcError =
    RpcError { code: -32603, message: "No task can be kept now. Nothing was carried out." };

/// What a call ended with: a tool result, or an error of the protocol.
pub type Outcome = Result<JsonValue, RpcError>;

/// A request that waits for its answer. Ids repeat between the sessions of a client, so both parts
/// are needed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Waiting {
    /// The number that the server loop gave the session. It gives none twice.
    pub session: u64,
    /// The id as JSON text. A value would keep its whole message in memory.
    pub id: String,
}

/// An answer that leaves now.
#[derive(Clone, Debug)]
pub struct Reply {
    pub to: Waiting,
    pub outcome: Outcome,
}

/// What a message about a task brings about.
#[derive(Clone, Debug, Default)]
pub struct Said {
    pub replies: Vec<Reply>,
    /// Whether the invocation of this task is cancelled now.
    pub cancels: bool,
}

/// What the host gives a new task.
#[derive(Clone, Debug)]
pub struct NewTask {
    /// **Nobody may be able to guess it** where no authorization says whose the task is
    /// (`basic/utilities/tasks`), and none is given twice.
    pub id: String,
    /// Who may ask for it, in the host's own words. Always the same where it cannot tell.
    pub whose: String,
    /// The time as ISO 8601.
    pub now: String,
    /// How long it is kept in milliseconds, which may be longer than the client asked. `None` is
    /// without end. The host calls [`Tasks::passed`] then.
    pub ttl: Option<u64>,
}

/// What becomes of a `tools/call`.
#[derive(Clone, Debug)]
pub enum Called<'a, Exposed, Given> {
    /// An ordinary call, for [`Catalog::decode`].
    Plain,
    /// Nothing is invoked, and no task began.
    Refused(RpcError),
    /// Answer with this handle at once. Then invoke `work`, and call [`Tasks::finished`] with what
    /// it brought. Without work the task has failed already.
    Begun { handle: JsonValue, work: Option<(&'a Exposed, Given)> },
}

#[derive(Clone, Debug)]
enum State {
    Working,
    /// The operation waits for this many answers of the client, at least one.
    NeedsInput(usize),
    Ended(Outcome),
    Cancelled,
}

#[derive(Clone, Debug)]
struct Kept {
    task: NewTask,
    changed: String,
    state: State,
    /// The `tasks/result` that wait. The server loop bounds the open requests of a session.
    waiting: Vec<Waiting>,
}
impl Kept {
    fn is_open(&self) -> bool {
        matches!(self.state, State::Working | State::NeedsInput(_))
    }

    /// Upstream's task object.
    fn fields(&self) -> String {
        let has_failed = |result: &JsonValue| {
            result.get("isError").and_then(|failed| failed.as_bool()) == Some(true)
        };
        let (status, message) = match &self.state {
            State::Working => ("working", None),
            State::NeedsInput(_) => ("input_required", None),
            State::Ended(Ok(result)) if !has_failed(result) => ("completed", None),
            // Why is in the result, as far as the author lets it out.
            State::Ended(_) => ("failed", Some("The tool failed.")),
            State::Cancelled => ("cancelled", Some(CANCELLED)),
        };
        let mut members = vec![
            ("taskId", quote(&self.task.id)),
            ("status", quote(status)),
            ("createdAt", quote(&self.task.now)),
            ("lastUpdatedAt", quote(&self.changed)),
            ("ttl", self.task.ttl.map_or_else(|| "null".to_owned(), |ttl| ttl.to_string())),
        ];
        members.extend(message.map(|message| ("statusMessage", quote(message))));
        object(members)
    }

    /// What `tasks/result` answers. `None` before the end.
    fn outcome(&self) -> Option<Outcome> {
        let result = match &self.state {
            State::Working | State::NeedsInput(_) => return None,
            State::Cancelled => failure(Revision::Legacy2025, CANCELLED),
            State::Ended(Ok(result)) => result.clone(),
            State::Ended(Err(error)) => return Some(Err(*error)),
        };
        let members = owned(result.view()).unwrap_or_default();
        Some(composed(entries(&tied(members, named(&self.task.id)))))
    }

    /// The state changes for the last time. The answers to whoever waited for that.
    fn end(&mut self, state: State, now: String) -> Vec<Reply> {
        (self.state, self.changed) = (state, now);
        let waiting = std::mem::take(&mut self.waiting);
        let outcome = self.outcome();
        let reply = |to| Some(Reply { to, outcome: outcome.clone()? });
        waiting.into_iter().filter_map(reply).collect()
    }
}

fn named(task: &str) -> String {
    object([("taskId", quote(task))])
}

/// A result from JSON text. Only its size can stand in the way.
fn composed(text: String) -> Outcome {
    json::value(text).ok_or(RpcError { code: -32603, message: "The answer is too large" })
}

/// The tasks of one server.
#[derive(Clone, Debug)]
pub struct Tasks {
    kept: Vec<Kept>,
    most: usize,
    lists: bool,
}

impl Tasks {
    /// `None` when no tool may run as a task. The server then declares no tasks and ignores `task`.
    /// At most `most` are kept. `lists` says that the host can tell its callers apart.
    pub fn new(exposure: &impl Catalog, most: usize, lists: bool) -> Option<Self> {
        let may = exposure.tools().iter().any(|tool| tool.support().is_some());
        may.then(|| Self { kept: Vec::new(), most, lists })
    }

    /// The member `tasks` of the server's capabilities.
    pub fn capabilities(&self) -> String {
        let none = || "{}".to_owned();
        let calls = object([("tools", object([("call", none())]))]);
        let mut members = vec![("cancel", none()), ("requests", calls)];
        if self.lists {
            members.push(("list", none()));
        }
        object(members)
    }

    /// Decide about one call. `exposure` is the one that these tasks were made for. `begin` is
    /// asked only when there is a place, with the time that the client asked for.
    pub fn call<'a, C: Catalog>(
        &mut self,
        exposure: &'a C,
        params: &JsonValue,
        revision: Revision,
        begin: impl FnOnce(Option<u64>) -> NewTask,
    ) -> Called<'a, C::Tool, C::Input> {
        if revision != Revision::Legacy2025 {
            return Called::Plain;
        }
        let refused = |code, message| Called::Refused(RpcError { code, message });
        let name = params.get("name").and_then(|name| name.as_str());
        let tool = exposure.tools().iter().find(|tool| Some(tool.name()) == name.as_deref());
        let Some(tool) = tool else {
            // The same words as for an ordinary call.
            return match params.get("task") {
                Some(_) => refused(-32602, "Unknown tool"),
                None => Called::Plain,
            };
        };
        let task = match (params.get("task"), tool.support()) {
            (None, Some(TaskSupport::Required)) => {
                return refused(-32601, "This tool runs as a task only");
            }
            (None, _) => return Called::Plain,
            (Some(_), None) => return refused(-32601, "This tool does not run as a task"),
            (Some(task), Some(_)) => task,
        };
        let ttl = task.get("ttl").map(|ttl| ttl.as_number().map(|ttl| ttl.to_u64()));
        // A number that is no whole one asks for nothing that can be kept, so the host decides.
        let (true, Some(ttl)) = (is_object(task), ttl.unwrap_or(Some(None))) else {
            return refused(-32602, "Invalid task");
        };
        let (state, work) = match exposure.decode(params, revision) {
            Decoded::RpcError { code, message } => return refused(code, message),
            Decoded::Answer(result) => (State::Ended(Ok(result)), None),
            Decoded::Invoke { exposed, input } => (State::Working, Some((exposed, input))),
        };
        if self.kept.len() >= self.most {
            return Called::Refused(NO_PLACE);
        }
        let task = begin(ttl);
        if self.kept.iter().any(|kept| kept.task.id == task.id) {
            return Called::Refused(NO_PLACE);
        }
        let changed = task.now.clone();
        // Upstream has every task begin at work (`basic/utilities/tasks`), also one that has
        // nothing to do.
        let mut kept = Kept { task, changed, state: State::Working, waiting: Vec::new() };
        let Some(handle) = json::value(object([("task", kept.fields())])) else {
            return Called::Refused(NO_PLACE);
        };
        kept.state = state;
        self.kept.push(kept);
        Called::Begun { handle, work }
    }

    /// Answer a request about tasks that came from `whose`. `None` for any other method.
    pub fn answer(
        &mut self,
        from: Waiting,
        whose: &str,
        method: &str,
        params: Option<JsonRef<'_>>,
        now: String,
    ) -> Option<Said> {
        let say = |to, outcome| Said { replies: vec![Reply { to, outcome }], cancels: false };
        if method == "tasks/list" && self.lists {
            // This server gives no cursor, so none is valid.
            let outcome = match params.and_then(|params| params.get("cursor")) {
                Some(_) => Err(RpcError { code: -32602, message: "Unknown cursor" }),
                None => {
                    let own = self.kept.iter().filter(|kept| kept.task.whose == whose);
                    composed(object([("tasks", array(own.map(Kept::fields)))]))
                }
            };
            return Some(say(from, outcome));
        }
        if !matches!(method, "tasks/get" | "tasks/result" | "tasks/cancel") {
            return None;
        }
        let id = params.and_then(|params| params.get("taskId")?.as_str());
        let kept = self
            .kept
            .iter_mut()
            .find(|kept| Some(&*kept.task.id) == id.as_deref() && kept.task.whose == whose);
        // Unknown, gone or somebody else's. The answer does not say which.
        let Some(kept) = kept else {
            return Some(say(from, Err(NO_TASK)));
        };
        Some(match method {
            "tasks/get" => say(from, composed(kept.fields())),
            "tasks/result" => match kept.outcome() {
                Some(outcome) => say(from, outcome),
                None => {
                    kept.waiting.push(from);
                    Said::default()
                }
            },
            _ if !kept.is_open() => {
                say(from, Err(RpcError { code: -32602, message: "The task has ended" }))
            }
            _ => {
                let released = kept.end(State::Cancelled, now);
                let mut said = say(from, composed(kept.fields()));
                said.replies.extend(released);
                said.cancels = true;
                said
            }
        })
    }

    /// The operation of this task has ended. What a cancelled one brought is thrown away.
    pub fn finished(&mut self, task: &str, outcome: Outcome, now: String) -> Vec<Reply> {
        match self.open(task) {
            Some(kept) => kept.end(State::Ended(outcome), now),
            None => Vec::new(),
        }
    }

    /// The operation of this task asks the client one thing more. `false` when the task has ended.
    pub fn asked(&mut self, task: &str, now: String) -> bool {
        let Some(kept) = self.open(task) else {
            return false;
        };
        match &mut kept.state {
            State::NeedsInput(questions) => *questions = questions.saturating_add(1),
            _ => (kept.state, kept.changed) = (State::NeedsInput(1), now),
        }
        true
    }

    /// One of these questions was answered or withdrawn. `false` when the task has ended.
    pub fn answered(&mut self, task: &str, now: String) -> bool {
        let Some(kept) = self.open(task) else {
            return false;
        };
        match &mut kept.state {
            State::NeedsInput(questions) if *questions > 1 => *questions -= 1,
            State::NeedsInput(_) => (kept.state, kept.changed) = (State::Working, now),
            _ => {}
        }
        true
    }

    /// The `tasks/result` that wait for this task, the newest first. A question of the operation
    /// goes out once, on the first of them **whose stream is still open and whose session declared
    /// what the question needs**. This table knows neither. Without one it goes out on the stream
    /// of a GET, in a session of the same owner that declared it, or waits until there is one of
    /// the two.
    pub fn streams(&self, task: &str) -> impl Iterator<Item = &Waiting> {
        let kept = self.kept.iter().find(|kept| kept.task.id == task);
        kept.into_iter().flat_map(|kept| kept.waiting.iter().rev())
    }

    /// The `ttl` of this task is over. That time was promised, so nothing but a cancelled task goes
    /// earlier. Its operation is cancelled if it still runs.
    pub fn passed(&mut self, task: &str) -> Said {
        let Some(place) = self.kept.iter().position(|kept| kept.task.id == task) else {
            return Said::default();
        };
        let kept = self.kept.remove(place);
        let cancels = kept.is_open();
        let gone = |to| Reply { to, outcome: Err(NO_TASK) };
        Said { replies: kept.waiting.into_iter().map(gone).collect(), cancels }
    }

    /// `notifications/cancelled` came in this session for the request with this id. A
    /// `tasks/result` that waits is withdrawn, and its operation goes on. Whether there was one.
    pub fn withdrawn(&mut self, session: u64, id: JsonRef<'_>) -> bool {
        let id = id.to_owned();
        let is_meant = |waiting: &Waiting| {
            let own = JsonValue::parse(waiting.id.clone());
            waiting.session == session && own.is_ok_and(|own| own.semantic_eq(&id) == Some(true))
        };
        let before = self.kept.iter().map(|kept| kept.waiting.len()).sum::<usize>();
        for kept in &mut self.kept {
            kept.waiting.retain(|waiting| !is_meant(waiting));
        }
        self.kept.iter().map(|kept| kept.waiting.len()).sum::<usize>() < before
    }

    fn open(&mut self, task: &str) -> Option<&mut Kept> {
        self.kept.iter_mut().find(|kept| kept.task.id == task && kept.is_open())
    }
}

/// A request or a notification to the client that belongs to this task, with the key that says so,
/// which upstream requires (`basic/utilities/tasks`). `params` are its own. `None` when they are no
/// object, or too large with it.
pub fn of_task(params: Option<&JsonValue>, task: &str) -> Option<JsonValue> {
    let members = params.map_or_else(|| Some(Vec::new()), |params| owned(params.view()))?;
    json::value(entries(&tied(members, named(task))))
}
