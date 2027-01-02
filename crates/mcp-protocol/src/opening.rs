//! What a server is asked beside its calls: `initialize`, `ping`, `server/discover` and
//! `tools/list`, which revision a request speaks, and which requests nobody answers. Pure.
//!
//! It announces what it answers itself, and what the host says that it answers. The loop reads and
//! writes the messages, keeps sessions, and does all that belongs to a transport.
use crate::{
    Revision,
    data::{Side, has_only, is_upstreams},
    json::{self, array, entries, object, quote},
    request::{LISTS, Method, owned, set},
    schema::is_object,
    server::{Catalog, Tool},
    tasks::{RpcError, Tasks},
};
use exact_json_value::{JsonRef, JsonValue};

const VERSION: &str = "io.modelcontextprotocol/protocolVersion";
const CAPABILITIES: &str = "io.modelcontextprotocol/clientCapabilities";
const SERVER: &str = "io.modelcontextprotocol/serverInfo";

const NOT_FOUND: RpcError = RpcError { code: -32601, message: "Method not found" };

/// A JSON-RPC error, and the `data` that belongs in it.
#[derive(Clone, Debug)]
pub struct Fault {
    pub error: RpcError,
    pub data: Option<JsonValue>,
}
impl From<RpcError> for Fault {
    fn from(error: RpcError) -> Self {
        Self { error, data: None }
    }
}
fn invalid(message: &'static str) -> Fault {
    RpcError { code: -32602, message }.into()
}

/// Who answers a request, and with what.
#[derive(Clone, Debug)]
pub enum Said {
    Result(JsonValue),
    Error(Fault),
    /// A call of a tool: [`Tasks::call`] where there are tasks, and [`Catalog::decode`]. The
    /// result goes through [`Opening::signed`].
    Call,
    /// [`Tasks::answer`].
    Task,
    /// The host announced this and answers it.
    Host,
}

/// Which of the tools this caller may see.
pub type Sees<'a, Exposed> = &'a dyn Fn(&Exposed) -> bool;

/// What a server says of itself.
#[derive(Clone, Debug)]
pub struct Opening {
    info: String,
    /// The newer one first.
    revisions: Vec<Revision>,
    /// What the host answers itself.
    capabilities: Vec<(String, String)>,
    /// How to use the server, for a model.
    pub instructions: Option<String>,
    /// For how many milliseconds a list may be kept (2026-07-28). The default is 0.
    pub ttl_ms: u64,
    /// Whether a list may be kept for all callers (2026-07-28). The default is no, and it has no
    /// effect where callers see different tools.
    pub shared: bool,
    /// Whether the host tells its clients when the tools change. It then answers
    /// `subscriptions/listen`. The default is no. Either way a tool name has to keep its operation
    /// across catalog changes.
    pub list_changed: bool,
}

impl Opening {
    /// `info` is upstream's description of the server, an object with at least the strings `name`
    /// and `version`. `capabilities` are those that the host answers itself. `None` when one of the
    /// two is not that, without any revision, and when the host names `tools` or `tasks`, which are
    /// announced here.
    pub fn new(
        info: JsonRef<'_>,
        revisions: &[Revision],
        capabilities: Option<JsonRef<'_>>,
    ) -> Option<Self> {
        info.get("name")?.as_str()?;
        info.get("version")?.as_str()?;
        let capabilities = match capabilities {
            None => Vec::new(),
            Some(own) => {
                let sound = !own.to_owned().has_duplicate_names()
                    && ["tools", "tasks"].iter().all(|name| own.get(name).is_none())
                    && own.members()?.all(|member| is_object(member.value));
                sound.then(|| owned(own))??
            }
        };
        let newer_first = [Revision::Modern2026, Revision::Legacy2025].into_iter();
        let revisions: Vec<_> = newer_first.filter(|one| revisions.contains(one)).collect();
        (!revisions.is_empty()).then(|| Self {
            info: info.text().into_owned(),
            revisions,
            capabilities,
            instructions: None,
            ttl_ms: 0,
            shared: false,
            list_changed: false,
        })
    }

    fn served(&self) -> String {
        array(self.revisions.iter().map(|revision| quote(revision.as_str())))
    }

    /// An error that names the versions of this server.
    fn unserved(&self, code: i64, message: &'static str, asked: Option<&str>) -> Fault {
        let mut data = vec![("supported", self.served())];
        data.extend(asked.map(|asked| ("requested", quote(asked))));
        Fault { error: RpcError { code, message }, data: json::value(object(data)) }
    }

    /// The revision of a request. `opened` says whether `initialize` was answered on this
    /// connection. Over HTTP the transport has decided this already, from the fields and the
    /// session.
    ///
    /// # Errors
    /// What to answer when there is none.
    pub fn revision(
        &self,
        method: &str,
        params: Option<JsonRef<'_>>,
        opened: bool,
    ) -> Result<Revision, Fault> {
        let meta = params.and_then(|params| params.get("_meta"));
        if let Some(version) = meta.and_then(|meta| meta.get(VERSION)) {
            let version =
                version.as_str().ok_or_else(|| invalid("protocolVersion is no string"))?;
            let revision = Revision::parse(&version).filter(|one| self.revisions.contains(one));
            match revision {
                None => {
                    return Err(self.unserved(
                        -32022,
                        "Unsupported protocol version",
                        Some(&version),
                    ));
                }
                Some(Revision::Legacy2025) => {}
                Some(Revision::Modern2026) => {
                    let declared = meta.and_then(|meta| meta.get(CAPABILITIES));
                    return declared
                        .filter(|declared| is_object(*declared))
                        .map(|_| Revision::Modern2026)
                        .ok_or_else(|| invalid("clientCapabilities is missing"));
                }
            }
        }
        let legacy = self.revisions.contains(&Revision::Legacy2025);
        if legacy && (opened || matches!(method, "initialize" | "ping")) {
            return Ok(Revision::Legacy2025);
        }
        if method == "initialize" {
            let asked = params.and_then(|params| params.get("protocolVersion")?.as_str());
            let message = "This server has no revision that begins with initialize";
            return Err(self.unserved(-32602, message, asked.as_deref()));
        }
        Err(invalid("The request names no protocol version, and initialize did not come before it"))
    }

    /// The answer to a request, or who has it. `tasks` are those that the server keeps for this
    /// exposure. `sees` is absent when every caller sees every tool.
    pub fn answer<C: Catalog>(
        &self,
        revision: Revision,
        method: &str,
        params: Option<JsonRef<'_>>,
        exposure: &C,
        tasks: Option<&Tasks>,
        sees: Option<Sees<'_, C::Tool>>,
    ) -> Said {
        let modern = revision == Revision::Modern2026;
        // Under 2026-07-28 tasks belong to an extension.
        let known = Method::parse(method).filter(|known| !(modern && known.is_about_tasks()));
        let Some(known) = known else {
            return if self.has_more() { Said::Host } else { Said::Error(NOT_FOUND.into()) };
        };
        if !known.defined_by(Side::Server, revision) {
            return Said::Error(NOT_FOUND.into());
        }
        let announced = self.announced(revision, tasks);
        let answered = match known {
            Method::Ping => Ok(Vec::new()),
            Method::Initialize => match params.and_then(|p| p.get("protocolVersion")?.as_str()) {
                // Whatever version was asked for: this is the only one that begins so.
                Some(_) => Ok(vec![
                    ("protocolVersion", quote(revision.as_str())),
                    ("capabilities", announced),
                    ("serverInfo", self.info.clone()),
                ]),
                None => Err(invalid("protocolVersion is missing")),
            },
            Method::Discover => {
                Ok(vec![("supportedVersions", self.served()), ("capabilities", announced)])
            }
            Method::ListTools => match params.and_then(|params| params.get("cursor")) {
                // There is one page, so no cursor was ever given.
                Some(_) => Err(invalid("Unknown cursor")),
                None => {
                    let seen =
                        exposure.tools().iter().filter(|tool| sees.is_none_or(|sees| sees(tool)));
                    let tools = array(seen.map(|tool| tool.declaration().text().into_owned()));
                    Ok(vec![("tools", tools)])
                }
            },
            Method::CallTool => {
                let name = params.and_then(|params| params.get("name")?.as_str());
                let mut tools = exposure.tools().iter();
                let tool = tools.find(|tool| Some(tool.name()) == name.as_deref());
                return match (tool, sees) {
                    // The words are those for a tool that does not exist.
                    (Some(tool), Some(sees)) if !sees(tool) => Said::Error(invalid("Unknown tool")),
                    _ => Said::Call,
                };
            }
            other => {
                return if !self.has(other, &announced) {
                    Said::Error(NOT_FOUND.into())
                } else if other.is_about_tasks() {
                    Said::Task
                } else {
                    Said::Host
                };
            }
        };
        let mut members = match answered {
            Ok(members) => members,
            Err(fault) => return Said::Error(fault),
        };
        if matches!(known, Method::Initialize | Method::Discover) {
            members.extend(self.instructions.iter().map(|said| ("instructions", quote(said))));
        }
        if modern {
            let scope = if self.shared && sees.is_none() { "public" } else { "private" };
            members.push(("resultType", quote("complete")));
            members.push(("ttlMs", self.ttl_ms.to_string()));
            members.push(("cacheScope", quote(scope)));
        }
        match json::value(object(members)) {
            Some(result) => Said::Result(self.signed(revision, result)),
            None => {
                Said::Error(RpcError { code: -32603, message: "The answer is too large" }.into())
            }
        }
    }

    /// The result with the name of this server, which upstream recommends for every result of
    /// 2026-07-28. [`Self::answer`] has done it. One of 2025-11-25 stays as it is.
    pub fn signed(&self, revision: Revision, result: JsonValue) -> JsonValue {
        if revision == Revision::Legacy2025 {
            return result;
        }
        let path = ["_meta".to_owned(), SERVER.to_owned()];
        let signed = set(Some(result.view()), &path, &|_| Some(self.info.clone()));
        signed.and_then(json::value).unwrap_or(result)
    }

    /// The server's capabilities, as text.
    fn announced(&self, revision: Revision, tasks: Option<&Tasks>) -> String {
        let changes = self.list_changed.then(|| ("listChanged", "true".to_owned()));
        let mut all = vec![("tools".to_owned(), object(changes))];
        all.extend(self.capabilities.iter().cloned());
        if let (Revision::Legacy2025, Some(tasks)) = (revision, tasks) {
            all.push(("tasks".to_owned(), tasks.capabilities()));
        }
        entries(&all)
    }

    /// Whether these capabilities announce this request.
    fn has(&self, method: Method, announced: &str) -> bool {
        let announced = json::value(announced.to_owned());
        let is_there = |at: &str| {
            let found = announced.as_ref().and_then(|announced| announced.at(at));
            found.is_some_and(|found| found.as_bool() != Some(false))
        };
        match method.capability() {
            Some(at) => is_there(at),
            // It carries every kind of change.
            None if method == Method::Listen => {
                self.has_more()
                    || is_there("/resources/subscribe")
                    || LISTS.iter().any(|(_, _, at)| is_there(at))
            }
            None => false,
        }
    }

    /// Whether the host announced something whose requests this version cannot know.
    fn has_more(&self) -> bool {
        self.capabilities.iter().any(|(name, value)| match &**name {
            "extensions" | "experimental" => {
                json::value(value.clone()).is_some_and(|value| !has_only(value.view(), &[]))
            }
            name => !is_upstreams(Side::Server, name),
        })
    }
}
