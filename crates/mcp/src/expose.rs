//! Exposing operations as tools. [`generate`] reads operations and choices, never bindings. The
//! adapter decodes a call, hands the operation key and input to the host, and encodes the outcome.
//! It authorizes and selects nothing.
//!
//! Limit: tools only. Resources, templates, prompts, completion, client features and sources of
//! notifications are not exposed.
//!
//! [`crate::mount`] makes the same adapter from bindings that exist already, and [`crate::opening`]
//! answers what a server is asked beside its calls.
use crate::{
    KIND, Revision,
    data::{Input, Output, Server, has_only, is_absolute_uri, pointer_tokens},
    json,
    mount::turned_back,
    request::{Request, set},
    schema::{
        MARK, MAX_DEPTH, Names, fragment_token, is_object, marks, parts, pointer_token, shows_type,
        transplant, transplant_sharing,
    },
};
use openbindings::{ConformantDocument, Document, JsonKind, JsonRef, JsonValue};
use openbindings_invocation::{Invocation, InvocationError, OutputEvent};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    future::Future,
};

/// How many operation values one tool result stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Values {
    One,
    /// At most this many, returned together as one array.
    Collect(usize),
}

/// The choice `taskSupport`, for clients of 2025-11-25.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskSupport {
    /// The client decides, and callers of the generated interface ask for no task.
    Optional,
    /// The same, and those callers follow a task.
    Followed,
    /// Every call is a task.
    Required,
}

/// What the author says about a tool beside its description: `title`, `annotations`, `icons` and
/// `_meta`. The default says nothing.
#[derive(Clone, Debug, Default)]
pub struct About(Vec<(&'static str, String)>);
impl About {
    /// An object with some of the four members, each in the shape that upstream has for it. `None`
    /// for anything else. An annotation that this version does not know is let through.
    pub fn read(said: JsonRef<'_>) -> Option<Self> {
        if said.to_owned().has_duplicate_names() {
            return None;
        }
        let read = said.members()?.map(|member| {
            let value = member.value;
            let (name, sound) = match &*member.name.as_str()? {
                "title" => ("title", is_string(value)),
                "annotations" => ("annotations", are_annotations(value)),
                "icons" => ("icons", value.elements()?.all(is_icon)),
                "_meta" => ("_meta", is_object(value)),
                _ => return None,
            };
            sound.then(|| (name, value.text().into_owned()))
        });
        read.collect::<Option<_>>().map(Self)
    }
}
fn is_string(value: JsonRef<'_>) -> bool {
    value.kind() == JsonKind::String
}
fn are_annotations(value: JsonRef<'_>) -> bool {
    let hints = ["readOnlyHint", "destructiveHint", "idempotentHint", "openWorldHint"];
    is_object(value)
        && value.get("title").is_none_or(is_string)
        && hints
            .iter()
            .all(|hint| value.get(hint).is_none_or(|hint| hint.kind() == JsonKind::Boolean))
}
fn is_icon(icon: JsonRef<'_>) -> bool {
    let source = icon.get("src").and_then(|source| source.as_str());
    let theme = icon.get("theme").map(|theme| theme.as_str());
    source.is_some_and(|source| is_absolute_uri(&source))
        && icon.get("mimeType").is_none_or(is_string)
        && icon
            .get("sizes")
            .is_none_or(|sizes| sizes.elements().is_some_and(|mut sizes| sizes.all(is_string)))
        && theme.is_none_or(|theme| matches!(theme.as_deref(), Some("light" | "dark")))
}

/// One exposure choice.
#[derive(Clone, Debug)]
pub struct Entry {
    /// Key in the accepted interface.
    pub operation: String,
    /// Key in the caller-facing interface, when it is another one.
    pub key: Option<String>,
    pub tool: Option<String>,
    pub input: Input,
    pub output: Output,
    pub values: Option<Values>,
    pub include_failure_data: bool,
    /// `None`: it never runs as a task.
    pub task: Option<TaskSupport>,
    /// `Mcp-Param-` name, then a JSON Pointer into the arguments.
    pub parameter_headers: Vec<(String, String)>,
    pub about: About,
}

/// Where callers reach the server, and what it takes from their context there.
#[derive(Clone, Debug)]
pub struct Location {
    pub server: Server,
    /// The name of an HTTP field, or of an environment variable for a program, and the context
    /// member it takes. Names only, so no generated document holds a value here. The author states
    /// them, and nothing comes from the source of the operation.
    pub credentials: Vec<(String, String)>,
}
impl From<Server> for Location {
    fn from(server: Server) -> Self {
        Self { server, credentials: Vec::new() }
    }
}

/// What stands in the way of advertising anything, and which choice to change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refused {
    /// The operation of the entry, by its key in the accepted interface. `None` when no single
    /// entry is the cause.
    pub operation: Option<String>,
    pub reason: Refusal,
}
impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.operation {
            Some(operation) => write!(f, "operation {operation:?}: {}", self.reason),
            None => self.reason.fmt(f),
        }
    }
}
impl std::error::Error for Refused {}

/// Why nothing is advertised.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    UnknownOperation,
    ToolNameRequired,
    DuplicateTool,
    /// A changed operation needs a key that is no identifier of the original.
    KeyRequired,
    /// A limit of this implementation. One published operation could have two bindings.
    DuplicateKey,
    InputNotObject,
    StructuredNotObject,
    TextNotString,
    /// The stated output is no MCP result, or several values were to be collected.
    ResultNotExposable,
    /// Not stated, or a limit of zero.
    ValuesRequired,
    /// Stated together with `"none"`.
    ValuesNotUsed,
    /// A schema that cannot be moved. The rule covers references that do not resolve inside the
    /// document. References to anything but `#/schemas/…`, identifiers, other dialects and clashing
    /// definition names are limits of this implementation.
    SchemaReference,
    ParameterHeaderMark,
    /// `parameterHeaders` would make a mark that upstream does not permit.
    ParameterHeaders,
    /// `taskSupport` without 2025-11-25 among the revisions.
    TaskSupportNotServed,
    /// The caller-facing interface did not validate.
    Document,
}
impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::UnknownOperation => "the interface has no operation with this key",
            Self::ToolNameRequired => "the entry has to name the tool",
            Self::DuplicateTool => "another entry has the same tool name",
            Self::KeyRequired => {
                "the exposed operation is a changed one and needs a key that the original does not use"
            }
            Self::DuplicateKey => "another entry publishes an operation with the same key",
            Self::InputNotObject => {
                "the input schema does not show that every value is an object, so \"arguments\" cannot carry it"
            }
            Self::StructuredNotObject => {
                "the output schema does not show that every value is an object, which \"structured\" needs under 2025-11-25"
            }
            Self::TextNotString => {
                "the output schema does not show that every value is a string, so \"text\" would lose the difference"
            }
            Self::ResultNotExposable => "the output is not known to be one MCP tool result",
            Self::ValuesRequired => "the entry has to say how many values it returns",
            Self::ValuesNotUsed => "\"none\" returns no value, so \"values\" cannot stand beside it",
            Self::SchemaReference => "a schema refers to something that cannot be published with it",
            Self::ParameterHeaderMark => "a schema has an x-mcp-header mark that no choice states",
            Self::ParameterHeaders => {
                "\"parameterHeaders\" would make an x-mcp-header mark that MCP does not permit, so clients over HTTP would leave the tool out"
            }
            Self::TaskSupportNotServed => {
                "only 2025-11-25 has a choice of tasks for a tool, and it is not served"
            }
            Self::Document => "the interface for callers would not be valid",
        })
    }
}

/// Something the author should know, although nothing is refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    pub operation: String,
    pub fact: &'static str,
}

/// One advertised tool and what its calls do.
#[derive(Clone, Debug)]
pub struct Exposed {
    pub tool: String,
    /// The operation to invoke, by its key in the accepted interface.
    pub operation: String,
    /// The operation that the caller-facing interface publishes.
    pub key: String,
    /// The complete MCP tool declaration.
    pub declaration: JsonValue,
    pub(crate) input: Taken,
    pub(crate) output: Output,
    /// `None` when no value is expected.
    pub(crate) values: Option<Values>,
    pub(crate) include_failure_data: bool,
    pub(crate) task: Option<TaskSupport>,
}

/// How the input value is taken from the arguments.
#[derive(Clone, Debug)]
pub(crate) enum Taken {
    Choice(Input),
    /// The value with which this binding makes the same arguments.
    Beside(Box<Request>),
}

/// The three products of one set of choices. **Before a newer one takes its place,** see
/// [`Exposure::reassigned`]: a tool name has to keep its operation.
#[derive(Clone, Debug)]
pub struct Exposure {
    pub tools: Vec<Exposed>,
    /// What a caller of the tools can bind against. From [`generate`] it is made for publishing.
    /// **From [`crate::mount::mount`] it is the host's own document as it was given,** which can
    /// name private suppliers, so the host decides what of it anybody sees.
    pub caller: ConformantDocument,
    pub reports: Vec<Report>,
}

fn plain_tool_name(name: &str) -> bool {
    (1..=128).contains(&name.len())
        && name.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"_-.".contains(&byte))
}

/// An object that requires exactly one member.
fn wrapper(member: &str, schema: &str) -> String {
    json::object([
        ("type", json::quote("object")),
        ("properties", json::object([(member, schema.to_owned())])),
        ("required", json::array([json::quote(member)])),
        ("additionalProperties", "false".to_owned()),
    ])
}

/// Where definitions go in a schema that stands alone, and in a document.
const ALONE: &str = "#/$defs";
const DOCUMENT: &str = "#/schemas";

/// What becomes of the marks in a stated schema.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Marks {
    Keep,
    Drop,
    Refuse,
}

/// A stated schema at a new location. Definitions it refers to are expected at `place`, and their
/// names join `names`.
fn carry(
    schema: JsonRef<'_>,
    from: &str,
    to: &str,
    place: &str,
    names: &mut Names,
    marks: Marks,
) -> Result<String, Refusal> {
    let moved = transplant_sharing(schema, from, to, place, names, marks == Marks::Keep)
        .map_err(|_| Refusal::SchemaReference)?;
    if moved.had_marks && marks == Marks::Refuse {
        return Err(Refusal::ParameterHeaderMark);
    }
    Ok(moved.text)
}

/// Whether `parameterHeaders` states every mark that the operation's own input schema has.
fn states_marks(entry: &Entry, schema: JsonRef<'_>) -> bool {
    let inside = match &entry.input {
        Input::Member(member) => format!("/{}", pointer_token(member)),
        Input::Arguments | Input::None => String::new(),
    };
    marks(schema).is_ok_and(|marks| {
        let mut marks = marks.into_iter().map(|(name, at)| (name, format!("{inside}{at}")));
        marks.all(|mark| entry.parameter_headers.contains(&mark))
    })
}

/// The schema with a mark for each of these fields.
fn with_marks(mut schema: String, headers: &[(String, String)]) -> Option<String> {
    for (name, pointer) in headers {
        let tokens = pointer_tokens(pointer).filter(|tokens| tokens.len() <= MAX_DEPTH)?;
        let mut path: Vec<_> =
            tokens.into_iter().flat_map(|token| ["properties".to_owned(), token]).collect();
        path.push(MARK.to_owned());
        let whole = json::value(schema)?;
        schema = set(Some(whole.view()), &path, &|_| Some(json::quote(name)))?;
    }
    Some(schema)
}

/// The published input schema with a mark for each of these fields. `None` unless they alone would
/// be exactly the marks that upstream reads in it.
fn marked(schema: String, headers: &[(String, String)]) -> Option<String> {
    let plain = transplant(json::value(schema.clone())?.view(), "#", "#").ok()?.text;
    let found = marks(json::value(with_marks(plain, headers)?)?.view()).ok()?;
    let set_of = |marks: &[(String, String)]| marks.iter().cloned().collect::<BTreeSet<_>>();
    let same = found.len() == headers.len() && set_of(&found) == set_of(headers);
    if same { with_marks(schema, headers) } else { None }
}

/// Put the named entries of the accepted interface's `schemas`, and every entry they lead to, into
/// `found`, which holds the first of them already. A loop, because a document chooses how long a
/// chain of names is.
fn definitions(
    interface: &ConformantDocument,
    place: &str,
    names: &mut Names,
    found: &mut Vec<(String, String)>,
    marks: Marks,
) -> Result<(), Refusal> {
    while let Some(name) = names.get(found.len()).cloned() {
        let schema = interface
            .value()
            .get("schemas")
            .and_then(|schemas| schemas.get(&name))
            .ok_or(Refusal::SchemaReference)?;
        let token = fragment_token(&name);
        let (from, to) = (format!("{DOCUMENT}/{token}"), format!("{place}/{token}"));
        let text = carry(schema, &from, &to, place, names, marks)?;
        found.push((name, text));
    }
    Ok(())
}

/// The object that means the same as a boolean schema. Other schemas stay as they are.
fn object_form(schema: &str) -> &str {
    match schema {
        "true" => "{}",
        "false" => r#"{"not":{}}"#,
        other => other,
    }
}

/// Complete a published root schema: `found` joins its `$defs`. A boolean root, and booleans
/// directly under `properties`, take their object form. With `as_object`, a root without `type`
/// gets `"object"`. `None` when a definition of the schema's own already has one of the names.
fn complete(root: &str, found: Vec<(String, String)>, as_object: bool) -> Option<String> {
    let parsed = json::value(root.to_owned())?;
    let view = parsed.view();
    let Some(members) = view.members() else {
        // A boolean, which refers to nothing.
        return Some(object_form(root).to_owned());
    };
    let mut parts = Vec::new();
    if as_object && view.get("type").is_none() {
        parts.push(("type".to_owned(), json::quote("object")));
    }
    let taken: BTreeSet<&str> = found.iter().map(|(name, _)| &**name).collect();
    let mut own = Vec::new();
    for member in members {
        let name = member.name.as_str()?.into_owned();
        let text = match (&*name, member.value.members()) {
            ("properties", Some(properties)) => {
                let mut rewritten = Vec::new();
                for property in properties {
                    let text = property.value.text();
                    rewritten.push((
                        property.name.as_str()?.into_owned(),
                        object_form(&text).to_owned(),
                    ));
                }
                json::entries(&rewritten)
            }
            ("$defs", Some(definitions)) => {
                for definition in definitions {
                    let name = definition.name.as_str()?.into_owned();
                    if taken.contains(&*name) {
                        return None;
                    }
                    own.push((name, definition.value.text().into_owned()));
                }
                continue;
            }
            _ => member.value.text().into_owned(),
        };
        parts.push((name, text));
    }
    own.extend(found);
    if !own.is_empty() {
        parts.push(("$defs".to_owned(), json::entries(&own)));
    }
    Some(json::entries(&parts))
}

/// One schema position of an operation, `input` or `output`.
struct Slot<'a> {
    interface: &'a ConformantDocument,
    stated: Option<JsonRef<'a>>,
    /// Its place in the accepted interface, and in the caller-facing one.
    from: String,
    to: String,
    /// Whether the position holds an array of what the operation returns.
    collected: bool,
    /// What becomes of marks in the published schema.
    marks: Marks,
}
impl Slot<'_> {
    fn shows(&self, wanted: &str) -> bool {
        let document = self.interface.value();
        !self.collected && self.stated.is_some_and(|schema| shows_type(document, schema, wanted))
    }
    /// Whether the schema shows an object that requires `content` as an array.
    fn is_result(&self) -> bool {
        let document = self.interface.value();
        let parts = self.stated.map_or_else(Vec::new, |schema| parts(document, schema));
        self.shows("object")
            && parts.iter().any(|part| {
                part.at("/properties/content")
                    .is_some_and(|content| shows_type(document, content, "array"))
            })
            && parts.iter().any(|part| {
                part.get("required").and_then(|names| names.elements()).is_some_and(|mut names| {
                    names.any(|name| name.as_str().as_deref() == Some("content"))
                })
            })
    }
    fn at(
        &self,
        to: &str,
        place: &str,
        names: &mut Names,
        marks: Marks,
    ) -> Result<Option<String>, Refusal> {
        let Some(schema) = self.stated else {
            return Ok(None);
        };
        Ok(Some(if self.collected {
            let to = format!("{to}/items");
            let items = carry(schema, &self.from, &to, place, names, marks)?;
            json::object([("type", json::quote("array")), ("items", items)])
        } else {
            carry(schema, &self.from, to, place, names, marks)?
        }))
    }
    /// The schema as the caller-facing operation states it, which is without marks.
    fn kept(&self, names: &mut Names) -> Result<Option<String>, Refusal> {
        self.at(&self.to, DOCUMENT, names, Marks::Drop)
    }
    /// The schema alone, or as the one member of a wrapper. `as_object` puts `"type": "object"` at
    /// a root that shows it and does not say it.
    fn published(&self, member: Option<&str>, as_object: bool) -> Result<Option<String>, Refusal> {
        let mut names = Names::default();
        let root = match member {
            None => match self.at("#", ALONE, &mut names, self.marks)? {
                Some(root) => root,
                None => return Ok(None),
            },
            Some(member) => {
                let at = format!("#/properties/{}", fragment_token(member));
                let any = if self.collected { r#"{"type":"array"}"# } else { "{}" };
                wrapper(
                    member,
                    self.at(&at, ALONE, &mut names, self.marks)?.as_deref().unwrap_or(any),
                )
            }
        };
        let mut found = Vec::new();
        // `parameterHeaders` states marks of the schema itself, and none of a definition.
        let marks = if self.marks == Marks::Drop { Marks::Refuse } else { self.marks };
        definitions(self.interface, ALONE, &mut names, &mut found, marks)?;
        complete(&root, found, as_object).map(Some).ok_or(Refusal::SchemaReference)
    }
}

/// The published schema and the schema the caller-facing operation states.
struct Side {
    published: Option<String>,
    stated: Option<String>,
    /// Whether the published root is the operation's own schema and no wrapper.
    own_root: bool,
}

fn input_side(entry: &Entry, slot: &Slot<'_>, names: &mut Names) -> Result<Side, Refusal> {
    Ok(match &entry.input {
        Input::None => Side {
            published: Some(r#"{"type":"object","additionalProperties":false}"#.to_owned()),
            stated: None,
            own_root: false,
        },
        Input::Arguments => {
            // A schema that cannot be published is the more exact reason, so it comes first.
            let published = slot.published(None, true)?;
            if !slot.shows("object") {
                return Err(Refusal::InputNotObject);
            }
            Side { published, stated: slot.kept(names)?, own_root: true }
        }
        Input::Member(member) => Side {
            published: slot.published(Some(member), false)?,
            stated: slot.kept(names)?,
            own_root: false,
        },
    })
}

fn output_side(
    entry: &Entry,
    slot: &Slot<'_>,
    legacy: bool,
    names: &mut Names,
) -> Result<Side, Refusal> {
    Ok(match &entry.output {
        Output::None => Side { published: None, stated: None, own_root: false },
        // Without a stated schema the choice is the author's claim, which `generate` reports.
        Output::Result => {
            if slot.stated.is_some() && !slot.is_result() {
                return Err(Refusal::ResultNotExposable);
            }
            Side { published: None, stated: slot.kept(names)?, own_root: false }
        }
        Output::Text => {
            if !slot.shows("string") {
                return Err(Refusal::TextNotString);
            }
            Side { published: None, stated: slot.kept(names)?, own_root: false }
        }
        Output::Structured => {
            let published = slot.published(None, legacy)?;
            if legacy && !slot.shows("object") {
                return Err(Refusal::StructuredNotObject);
            }
            Side { published, stated: slot.kept(names)?, own_root: true }
        }
        Output::Member(member) => Side {
            published: slot.published(Some(member), false)?,
            stated: slot.kept(names)?,
            own_root: false,
        },
    })
}

/// How many values an entry expects. `None` when it expects none.
pub(crate) fn expected(output: &Output, values: Option<Values>) -> Result<Option<Values>, Refusal> {
    match (output, values) {
        (Output::Result, Some(Values::Collect(_))) => Err(Refusal::ResultNotExposable),
        (Output::None, None) => Ok(None),
        (Output::None, Some(_)) => Err(Refusal::ValuesNotUsed),
        (_, None | Some(Values::Collect(0))) => Err(Refusal::ValuesRequired),
        (_, values) => Ok(values),
    }
}

/// Source data `server` for a public location.
fn server(server: &Server) -> String {
    match server {
        Server::Url(url) => json::object([("url", json::quote(url))]),
        Server::Command { command, args } => {
            let mut members = vec![("command", json::quote(command))];
            if !args.is_empty() {
                members.push(("args", json::array(args.iter().map(|arg| json::quote(arg)))));
            }
            json::object(members)
        }
    }
}

fn choice(member: Option<&str>, word: &str) -> String {
    match member {
        Some(member) => json::object([("member", json::quote(member))]),
        None => json::quote(word),
    }
}

/// An object whose values are these strings.
fn quoted(names: &[(String, String)]) -> String {
    json::object(names.iter().map(|(name, value)| (&**name, json::quote(value))))
}

/// Root keywords that 2025-11-25 names for both schemas.
fn only_legacy_keywords(schema: &str) -> bool {
    JsonValue::parse(schema).is_ok_and(|schema| {
        schema.view().members().is_none_or(|mut members| {
            members.all(|member| {
                let name = member.name.as_str().unwrap_or_default();
                ["$schema", "type", "properties", "required"].contains(&&*name)
            })
        })
    })
}

/// Turn exposure choices into declarations, a caller-facing interface and an adapter.
///
/// # Errors
/// The first condition that forbids advertising, with the operation it concerns. Nothing is renamed
/// to avoid it.
pub fn generate(
    interface: &ConformantDocument,
    entries: &[Entry],
    revisions: &[Revision],
    location: &Location,
) -> Result<Exposure, Refused> {
    let mut at = None;
    generate_noting(interface, entries, revisions, location, &mut at)
        .map_err(|reason| Refused { operation: at, reason })
}

/// [`generate`]. `at` names the operation of the entry in hand.
fn generate_noting(
    interface: &ConformantDocument,
    entries: &[Entry],
    revisions: &[Revision],
    location: &Location,
    at: &mut Option<String>,
) -> Result<Exposure, Refusal> {
    let legacy = revisions.contains(&Revision::Legacy2025);
    let mut tools: Vec<Exposed> = Vec::new();
    let mut reports = Vec::new();
    let mut operations = Vec::new();
    let mut bindings = Vec::new();
    // The names of the tools, the same without case, and the keys of the operations.
    let (mut names, mut folded, mut keys) = (BTreeSet::new(), BTreeSet::new(), BTreeSet::new());
    // Entries of `schemas` that the caller-facing operations refer to, and those published.
    let (mut shared, mut schemas) = (Names::default(), Vec::new());
    for entry in entries {
        *at = Some(entry.operation.clone());
        let operation = interface.operation(&entry.operation).ok_or(Refusal::UnknownOperation)?;
        let original = operation.key();
        let tool = match &entry.tool {
            Some(tool) if !tool.is_empty() => tool.clone(),
            None if plain_tool_name(original) => original.to_owned(),
            _ => return Err(Refusal::ToolNameRequired),
        };
        if !names.insert(tool.clone()) {
            return Err(Refusal::DuplicateTool);
        }
        let values = expected(&entry.output, entry.values)?;
        if entry.task.is_some() && !legacy {
            return Err(Refusal::TaskSupportNotServed);
        }
        let mut report = |fact| reports.push(Report { operation: original.to_owned(), fact });

        let (own_input, own_output) =
            (operation.value().get("input"), operation.value().get("output"));
        // The exposed operation is another operation when it returns something else or no longer
        // states what it takes or returns.
        let hides = (entry.input == Input::None && own_input.is_some())
            || (entry.output == Output::None && own_output.is_some());
        let collects = matches!(values, Some(Values::Collect(_)));
        let changed = hides || collects;
        let identifies = |key: &str| {
            original == key
                || operation.aliases().is_some_and(|mut aliases| aliases.any(|alias| alias == key))
        };
        let key = match entry.key.as_deref() {
            Some("") => return Err(Refusal::KeyRequired),
            Some(key) if !(changed && identifies(key)) => key,
            None if !changed => original,
            _ => return Err(Refusal::KeyRequired),
        };
        if !keys.insert(key.to_owned()) {
            return Err(Refusal::DuplicateKey);
        }

        let place = |key: &str, name: &str| format!("#/operations/{}/{name}", fragment_token(key));
        let input_slot = Slot {
            interface,
            stated: own_input,
            from: place(original, "input"),
            to: place(key, "input"),
            collected: false,
            marks: match location.server {
                // Over stdio clients may ignore marks (`basic/transports`).
                Server::Command { .. } => Marks::Keep,
                Server::Url(_) if own_input.is_some_and(|own| states_marks(entry, own)) => {
                    Marks::Drop
                }
                Server::Url(_) => Marks::Refuse,
            },
        };
        let output_slot = Slot {
            interface,
            stated: own_output,
            from: place(original, "output"),
            to: place(key, "output"),
            collected: collects,
            // Upstream gives them a meaning in an input schema only.
            marks: Marks::Keep,
        };
        let mut input = input_side(entry, &input_slot, &mut shared)?;
        if !entry.parameter_headers.is_empty() {
            let schema =
                input.published.and_then(|schema| marked(schema, &entry.parameter_headers));
            input.published = Some(schema.ok_or(Refusal::ParameterHeaders)?);
        }
        let output = output_side(entry, &output_slot, legacy, &mut shared)?;
        // Here, so that a refusal names the entry that is the cause.
        definitions(interface, DOCUMENT, &mut shared, &mut schemas, Marks::Drop)?;
        if hides {
            report("schema-hidden");
        }
        if collects {
            report("values-collected");
        }
        if own_output.is_none() && entry.output != Output::None {
            report("output-undeclared");
        }
        if !folded.insert(tool.to_ascii_lowercase()) {
            report("names-differ-by-case");
        }
        // A wrapper is this generator's own schema and tells the author nothing.
        let beyond = |side: &Side| {
            side.own_root
                && side.published.as_deref().is_some_and(|schema| !only_legacy_keywords(schema))
        };
        if legacy && (beyond(&input) || beyond(&output)) {
            report("root-keywords-beyond-2025");
        }

        let mut declaration = vec![("name", json::quote(&tool))];
        let mut exposed = Vec::new();
        if let Some(description) = operation.description() {
            declaration.push(("description", json::quote(&description)));
            exposed.push(("description", json::quote(&description)));
        }
        if let Some(schema) = input.published {
            declaration.push(("inputSchema", schema));
        }
        if let Some(schema) = output.published {
            declaration.push(("outputSchema", schema));
        }
        if let Some(support) = entry.task {
            let word = match support {
                TaskSupport::Optional | TaskSupport::Followed => "optional",
                TaskSupport::Required => "required",
            };
            declaration.push(("execution", json::object([("taskSupport", json::quote(word))])));
        }
        declaration.extend(entry.about.0.iter().cloned());
        if let (false, Some(aliases)) = (changed, operation.aliases()) {
            // An alias that the author made the key is not repeated.
            let kept = aliases.filter(|alias| *alias != key).map(|alias| json::quote(&alias));
            exposed.push(("aliases", json::array(kept)));
        }
        if let Some(schema) = input.stated {
            exposed.push(("input", schema));
        }
        if let Some(schema) = output.stated {
            exposed.push(("output", schema));
        }
        operations.push((key.to_owned(), json::object(exposed)));

        let input_choice = match &entry.input {
            Input::Arguments => choice(None, "arguments"),
            Input::None => choice(None, "none"),
            Input::Member(member) => choice(Some(member), ""),
        };
        let output_choice = match &entry.output {
            Output::Structured => choice(None, "structured"),
            Output::Text => choice(None, "text"),
            Output::None => choice(None, "none"),
            Output::Result => choice(None, "result"),
            Output::Member(member) => choice(Some(member), ""),
        };
        let mut data =
            vec![("tool", json::quote(&tool)), ("input", input_choice), ("output", output_choice)];
        if matches!(entry.task, Some(TaskSupport::Followed | TaskSupport::Required)) {
            data.push(("task", json::object([("as", json::quote("follow"))])));
        }
        if !entry.parameter_headers.is_empty() {
            data.push(("parameterHeaders", quoted(&entry.parameter_headers)));
        }
        let binding = json::object([
            ("operation", json::quote(key)),
            ("source", json::quote("mcp")),
            ("data", json::object(data)),
        ]);
        bindings.push((format!("{key}.mcp"), binding));
        tools.push(Exposed {
            tool,
            operation: original.to_owned(),
            key: key.to_owned(),
            declaration: json::value(json::object(declaration)).ok_or(Refusal::Document)?,
            input: Taken::Choice(entry.input.clone()),
            output: entry.output.clone(),
            values,
            include_failure_data: entry.include_failure_data,
            task: entry.task,
        });
    }

    *at = None;
    let served = json::array(revisions.iter().map(|revision| json::quote(revision.as_str())));
    let mut data = vec![("server", server(&location.server)), ("revisions", served)];
    if !location.credentials.is_empty() {
        let member = match &location.server {
            Server::Url(_) => "headers",
            Server::Command { .. } => "env",
        };
        data.push((member, quoted(&location.credentials)));
    }
    let data = json::object(data);
    let source = json::object([("kind", json::quote(KIND)), ("data", data)]);
    let mut caller = vec![
        ("openbindings", json::quote(interface.openbindings())),
        ("operations", json::entries(&operations)),
        ("sources", json::object([("mcp", source)])),
        ("bindings", json::entries(&bindings)),
    ];
    if !schemas.is_empty() {
        caller.push(("schemas", json::entries(&schemas)));
    }
    let caller = json::value(json::object(caller))
        .and_then(|value| Document::from_json(value).validate().ok()?.conformant())
        .ok_or(Refusal::Document)?;
    // The generated source must also be readable by this kind, address included.
    let data = caller.source("mcp").and_then(|source| source.data());
    crate::data::read_source(data.as_ref()).map_err(|_| Refusal::Document)?;
    Ok(Exposure { tools, caller, reports })
}

/// The input value of one call.
#[derive(Clone, Debug)]
pub enum Given {
    /// Unchecked: whether it meets the `input` of the operation is the host's to judge.
    Value(JsonValue),
    /// The tool takes none, as its author chose.
    NotTaken,
    /// The caller left it out, although the binding has a place for it. Only after
    /// [`crate::mount::mount`]. Whether the operation can do without it is the host's to judge too.
    Missing,
}
impl Given {
    /// For [`answer`], once the host has judged it.
    pub fn into_value(self) -> Option<JsonValue> {
        match self {
            Self::Value(value) => Some(value),
            Self::NotTaken | Self::Missing => None,
        }
    }
}

/// What one incoming `tools/call` asks for.
#[derive(Clone, Debug)]
pub enum Decoded<'a> {
    /// The host may now check, authorize and invoke.
    Invoke { exposed: &'a Exposed, input: Given },
    /// Answer with this result. Nothing is invoked.
    Answer(JsonValue),
    /// Answer with a JSON-RPC error. Nothing is invoked.
    RpcError { code: i64, message: &'static str },
}

/// A tool result. Its text is composed from parts that already parsed.
fn result(
    revision: Revision,
    text: Option<&str>,
    structured: Option<&JsonValue>,
    failed: bool,
) -> JsonValue {
    let mut members = Vec::new();
    if revision == Revision::Modern2026 {
        members.push(("resultType", json::quote("complete")));
    }
    let block =
        text.map(|text| json::object([("type", json::quote("text")), ("text", json::quote(text))]));
    members.push(("content", json::array(block)));
    if let Some(value) = structured {
        members.push(("structuredContent", value.text().into_owned()));
    }
    if failed {
        members.push(("isError", "true".to_owned()));
    }
    json::value(json::object(members)).unwrap_or_else(|| {
        // Only size can cause this. The texts below are short, so this does not come back.
        failure(
            revision,
            if failed {
                FAILED
            } else {
                "The operation returned a result that is too large to pass on."
            },
        )
    })
}

pub(crate) fn failure(revision: Revision, text: &str) -> JsonValue {
    result(revision, Some(text), None, true)
}

/// The answer to a call that the host refuses, in its own words. It has invoked nothing, and the
/// text should say so.
pub fn refusal(revision: Revision, text: &str) -> JsonValue {
    failure(revision, text)
}

/// An operation value that is an MCP result already, as projection produces it. `None` when it is
/// something else, or is not a result under this revision.
fn relayed(value: &JsonValue, revision: Revision) -> Option<JsonValue> {
    if !has_only(value.view(), &["content", "structuredContent"]) {
        return None;
    }
    let object = value.as_object().ok()?;
    let content = object.member("content").ok()??;
    let blocks_are_typed = content
        .view()
        .elements()?
        .all(|block| block.get("type").is_some_and(|kind| kind.kind() == JsonKind::String));
    let structured = object.member("structuredContent").ok()?;
    let admitted = revision == Revision::Modern2026
        || structured.as_ref().is_none_or(|value| value.kind() == JsonKind::Object);
    if !blocks_are_typed || !admitted {
        return None;
    }
    let mut members = Vec::new();
    if revision == Revision::Modern2026 {
        members.push(("resultType", json::quote("complete")));
    }
    members.push(("content", content.text().into_owned()));
    if let Some(structured) = structured {
        members.push(("structuredContent", structured.text().into_owned()));
    }
    json::value(json::object(members))
}

/// What reached a server while a call was running.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Signal {
    /// `notifications/cancelled` with the id of the call.
    CancelledNotification,
    /// The response stream closed over HTTP, or the connection ended over stdio.
    StreamClosed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transport {
    Stdio,
    Http,
}

/// What the signal means for the operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AfterSignal {
    /// Cancel the invocation, for example by dropping the future of [`answer`].
    Cancel,
    /// The operation goes on. The signal says nothing about it.
    Continue,
    /// No answer can be delivered, and upstream does not say what becomes of the work.
    HostDecides,
}

/// Decide what a signal means. A 2025-11-25 client that loses its stream has not cancelled
/// (`basic/transports`).
///
/// The server loop calls this. The example `serve` does not, because it reads one request at a
/// time.
pub fn after_signal(revision: Revision, transport: Transport, signal: Signal) -> AfterSignal {
    match (transport, signal, revision) {
        (Transport::Stdio, Signal::StreamClosed, _) => AfterSignal::HostDecides,
        (Transport::Stdio, Signal::CancelledNotification, _)
        | (Transport::Http, Signal::CancelledNotification, Revision::Legacy2025)
        | (Transport::Http, Signal::StreamClosed, Revision::Modern2026) => AfterSignal::Cancel,
        (Transport::Http, Signal::StreamClosed, Revision::Legacy2025)
        | (Transport::Http, Signal::CancelledNotification, Revision::Modern2026) => {
            AfterSignal::Continue
        }
    }
}

impl Exposure {
    /// Ask this before `newer` takes the place of this exposure, **and ask it of every earlier
    /// exposure whose callers may still be there:** a name can have been away in between. The names
    /// of the tools that both have and that reach another operation in the newer one, by
    /// `operation` or by `key`. **An older caller of such a name reaches the other operation and
    /// cannot notice,** because a call carries the name alone. So a host gives the tool a new name.
    /// An operation whose key alone changed is named too.
    pub fn reassigned(&self, newer: &Exposure) -> Vec<&str> {
        let reached: BTreeMap<_, _> =
            newer.tools.iter().map(|new| (&new.tool, (&new.operation, &new.key))).collect();
        let is_other = |old: &&Exposed| {
            reached.get(&old.tool).is_some_and(|new| *new != (&old.operation, &old.key))
        };
        self.tools.iter().filter(is_other).map(|old| &*old.tool).collect()
    }

    /// Decode one call.
    pub fn decode(&self, params: &JsonValue, revision: Revision) -> Decoded<'_> {
        let unknown = Decoded::RpcError { code: -32602, message: "Unknown tool" };
        let Ok(params) = params.as_object() else {
            return unknown;
        };
        let name = params.member("name").ok().flatten();
        let name = name.as_ref().and_then(|name| name.view().as_str());
        let Some(exposed) = self.tools.iter().find(|tool| Some(&*tool.tool) == name.as_deref())
        else {
            return unknown;
        };
        let wrong = |text| Decoded::Answer(failure(revision, text));
        let arguments = match params.member("arguments") {
            Ok(None) => None,
            Ok(Some(value)) if is_object(value.view()) => Some(value),
            // Not the shape of a call at all, so this is no tool result.
            _ => return Decoded::RpcError { code: -32602, message: "Invalid arguments" },
        };
        let input = match (&exposed.input, arguments) {
            (Taken::Beside(request), arguments) => {
                match turned_back(request, &arguments.unwrap_or_else(nothing)) {
                    Some(Some(input)) => Given::Value(input),
                    Some(None) if request.input.is_none() => Given::NotTaken,
                    Some(None) => Given::Missing,
                    None => {
                        return wrong(
                            "This tool does not take these arguments. Nothing was carried out.",
                        );
                    }
                }
            }
            (Taken::Choice(Input::Arguments), arguments) => {
                Given::Value(arguments.unwrap_or_else(nothing))
            }
            (Taken::Choice(Input::Member(member)), arguments) => {
                let only = arguments.filter(|arguments| arguments.view().len() == Some(1));
                match only.as_ref().and_then(|only| only.get(member)) {
                    Some(value) => Given::Value(value.to_owned()),
                    None => {
                        return wrong(
                            "Exactly the declared argument is required. Nothing was carried out.",
                        );
                    }
                }
            }
            (Taken::Choice(Input::None), arguments)
                if arguments.as_ref().is_none_or(|value| value.view().is_empty() == Some(true)) =>
            {
                Given::NotTaken
            }
            (Taken::Choice(Input::None), _) => {
                return wrong("This tool takes no arguments. Nothing was carried out.");
            }
        };
        Decoded::Invoke { exposed, input }
    }
}

/// The arguments of a call that has none.
pub(crate) fn nothing() -> JsonValue {
    JsonValue::parse("{}").expect("constant JSON")
}

/// Said for every unsuccessful end that does not itself promise that nothing was carried out.
const FAILED: &str = "The operation failed. It is not known whether it had any effect.";

/// The default of the choice `failureData`: the provider's own explanation stays with the host.
pub const INCLUDE_FAILURE_DATA: bool = false;

/// Builds one tool result from one operation outcome.
pub struct Encoder<'a, C = fn(&JsonValue) -> bool> {
    exposed: &'a Exposed,
    revision: Revision,
    check: Option<C>,
    received: Vec<JsonValue>,
}

impl<'a> Encoder<'a> {
    /// Without a check, conformance rests on the realization's claim.
    pub fn new(exposed: &'a Exposed, revision: Revision) -> Self {
        Self { exposed, revision, check: None, received: Vec::new() }
    }

    /// With the host's check of a value that `outputSchema` describes. It is given what the
    /// operation of the caller-facing interface returns, **without the member that wraps it**, and
    /// with `collect` the array. So it can judge by the `output` of that operation. It is not asked
    /// for a text, for a result that is passed on, or when no value is expected.
    pub fn checking<C: Fn(&JsonValue) -> bool>(self, check: C) -> Encoder<'a, C> {
        let Self { exposed, revision, received, .. } = self;
        Encoder { exposed, revision, check: Some(check), received }
    }
}

impl<C: Fn(&JsonValue) -> bool> Encoder<'_, C> {
    /// Take one operation value. `Some` settles the answer, and the caller must cancel.
    pub fn value(&mut self, value: JsonValue) -> Option<JsonValue> {
        let most = match self.exposed.values {
            None => 0,
            Some(Values::One) => 1,
            Some(Values::Collect(limit)) => limit,
        };
        if self.received.len() == most {
            return Some(failure(
                self.revision,
                "The operation returned more values than this tool can carry. It ran and was then cancelled.",
            ));
        }
        self.received.push(value);
        None
    }

    /// The answer for the operation's own ending.
    pub fn end(self, ending: Result<(), &InvocationError>) -> JsonValue {
        match ending {
            Ok(()) => self.success(),
            Err(error) => self.failed(error),
        }
    }

    fn success(self) -> JsonValue {
        let revision = self.revision;
        let ran = |text| failure(revision, text);
        let value = match self.exposed.values {
            None => return result(revision, None, None, false),
            Some(Values::One) => match self.received.into_iter().next() {
                Some(value) => value,
                None => return ran("The operation ran and returned no value."),
            },
            Some(Values::Collect(_)) => {
                let items = self.received.iter().map(|value| value.text().into_owned());
                match json::value(json::array(items)) {
                    Some(value) => value,
                    None => return ran("The operation ran. Its values are too large to return."),
                }
            }
        };
        match &self.exposed.output {
            Output::Text => {
                return match value.view().as_str() {
                    Some(text) => result(revision, Some(&text), None, false),
                    None => ran("The operation ran and returned something other than text."),
                };
            }
            Output::Result => {
                return relayed(&value, revision).unwrap_or_else(|| {
                    ran("The operation ran and returned something other than a tool result.")
                });
            }
            _ => {}
        }
        let undeclared = "The operation ran and returned a value that this tool does not declare.";
        if self.check.is_some_and(|check| !check(&value)) {
            return ran(undeclared);
        }
        let structured = match &self.exposed.output {
            Output::Member(member) => {
                match json::value(json::object([(&**member, value.text().into_owned())])) {
                    Some(value) => value,
                    None => return ran("The operation ran. Its value is too large to return."),
                }
            }
            _ => value,
        };
        if revision == Revision::Legacy2025 && structured.kind() != JsonKind::Object {
            return ran(undeclared);
        }
        result(revision, Some(&json::compact(&structured.text())), Some(&structured), false)
    }

    fn failed(self, error: &InvocationError) -> JsonValue {
        // These codes promise that no effect occurred. A provider that sends a value first has
        // broken that promise, so the stronger wording is dropped.
        let untouched = matches!(
            error.code(),
            "ERR_REFUSED"
                | "CONTEXT_REQUIRED"
                | "ERR_OPERATION_NOT_FOUND"
                | "ERR_BINDING_NOT_FOUND"
                | "ERR_BINDING_SELECTION_REQUIRED"
        );
        if untouched && self.received.is_empty() {
            return failure(self.revision, "The request was refused. Nothing was carried out.");
        }
        let mut parts = Vec::new();
        if self.exposed.include_failure_data {
            // Nothing from a refusal or challenge is ever sent on.
            if let Some(data) = error.data().filter(|_| !untouched) {
                parts.push(("data", data.text().into_owned()));
            }
            if !self.received.is_empty() {
                let values = self.received.iter().map(|value| value.text().into_owned());
                parts.push(("values", json::array(values)));
            }
        }
        if parts.is_empty() {
            // The error's code defines nothing about effects, so the text claims nothing.
            failure(self.revision, FAILED)
        } else {
            failure(self.revision, &json::compact(&json::object(parts)))
        }
    }
}

/// Run one invocation that the host has already authorized, and encode it.
///
/// Dropping this future cancels the invocation. A server drops it only when [`after_signal`] or its
/// host says so, and not because a connection closed. It can move to another thread when the
/// invocation and the check can.
pub async fn answer<F, C>(
    mut encoder: Encoder<'_, C>,
    invocation: Invocation<F>,
    input: Option<JsonValue>,
) -> JsonValue
where
    F: Future<Output = Result<(), InvocationError>>,
    C: Fn(&JsonValue) -> bool,
{
    let revision = encoder.revision;
    let (mut sender, mut output) = invocation.split();
    if let Some(input) = input {
        // The queue holds at least one value, so this does not wait. A refusal to take it shows in
        // the outcome.
        let _ = sender.send(input).await;
    }
    sender.close();
    while let Some(event) = output.next().await {
        match event {
            OutputEvent::Output(value) => {
                if let Some(settled) = encoder.value(value) {
                    output.control().cancel();
                    return settled;
                }
            }
            OutputEvent::Complete => return encoder.end(Ok(())),
            OutputEvent::Error(error) => return encoder.end(Err(&error)),
            _ => {}
        }
    }
    failure(revision, FAILED)
}
