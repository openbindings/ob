//! Projecting `tools/list` over the SDK's `SourcePuller`. [`project`] is pure. The puller around it
//! connects, lists and calls no tool.
//!
//! Limit: resources, templates and prompts are not read. A pull from a server that declares them
//! says that it is not exhaustive. So does one whose capabilities could not be read.
//!
//! Limit: two unequal schemas are never judged. The schema-comparison profile decides whether they
//! still mean the same, and this implementation does not apply it. Such an existing entry is
//! `unassessed`, and such an offered tool is omitted as `implementation-unsupported`.
use crate::{
    KIND, Revision,
    agree::{Agreement, NoAgreement, settle},
    common::Common,
    data::{BadData, Server, Side, SourceData, is_ignored, read_binding, read_source},
    draft07,
    invoke::{McpTools, credentials, votes},
    json,
    link::{Answer, Connector, Failure, Obstacle, Session, Stage, Work, or_never},
    request::{named_tool, owned, read_request},
    schema::{
        Unmovable, fits_document, fragment_token, is_object, marks, pointer_token, root_type_is,
        transplant,
    },
    wire,
};
use openbindings::{ConformantDocument, JsonKind, JsonRef, JsonValue, Operation};
use openbindings_source_pull::{
    CancellationToken, ContextChallengeResult, PullFailure, PullOutcome, PullRequest, PullResult,
    SourcePuller,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    sync::Arc,
};

/// Pages read before this implementation stops and says that its list is partial.
pub(crate) const MAX_PAGES: usize = 1000;

/// The place in a listing.
#[derive(Default)]
pub(crate) struct Cursor {
    next: Option<JsonValue>,
    seen: BTreeSet<String>,
}
impl Cursor {
    pub(crate) fn next(&self) -> Option<&JsonValue> {
        self.next.as_ref()
    }
    /// Move past this page. `Ok(false)` after the last one, and `Err` for a cursor that is no
    /// string or came before.
    pub(crate) fn advance(&mut self, page: &JsonValue) -> Result<bool, ()> {
        let next = page.get("nextCursor").filter(|next| next.kind() != JsonKind::Null);
        let Some(next) = next else {
            return Ok(false);
        };
        if next.kind() != JsonKind::String || !self.seen.insert(next.text().into_owned()) {
            return Err(());
        }
        self.next = Some(next.to_owned());
        Ok(true)
    }
}

/// Why there is no truthful report.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PullTrouble {
    /// The source is missing, of another kind, or its data is unusable.
    Source,
    /// The source data is valid, and this implementation cannot use it. Also a server that it
    /// cannot ask ([`Obstacle::Client`]).
    Unsupported,
    /// The host does not permit the server ([`Obstacle::Host`]) or declined, or the server could
    /// not be started or reached.
    Host,
    /// No permitted revision is shared.
    Revision,
    /// The connection ended.
    Lost,
    /// The server answered with a JSON-RPC error, to the listing or when the exchange was opened.
    Protocol,
    /// A page could not be read, or a cursor came back twice.
    Listing,
    /// The report exceeded the SDK's limits.
    Report,
}
impl fmt::Display for PullTrouble {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Source => "the source cannot be read as an MCP source",
            Self::Unsupported => "this implementation cannot use this kind of MCP source",
            Self::Host => "the server was not started or reached",
            Self::Revision => "no permitted protocol revision is shared",
            Self::Lost => "the connection ended before the listing was complete",
            Self::Protocol => "the server answered with an error and did not list its tools",
            Self::Listing => "the tool listing could not be read",
            Self::Report => "the projection exceeds the document limits",
        })
    }
}
impl std::error::Error for PullTrouble {}

/// One listing, as far as it was read.
pub struct Listing {
    pub revision: Revision,
    pub pages: Vec<JsonValue>,
    /// Whether the last page was reached.
    pub finished: bool,
    /// Whether the server declared `tasks.requests.tools.call` (2025-11-25).
    pub task_calls: bool,
    /// Whether the server declared resources or prompts, which are not read here.
    pub other_lists: bool,
    /// Whether the capabilities say if the server has tools. When they do not, an empty listing
    /// proves nothing.
    pub tools_known: bool,
    /// The same for every list that a projection could read.
    pub lists_known: bool,
    pub instructions: Option<String>,
    /// [`Agreement::announced`].
    pub announced: Vec<String>,
}

/// A tool this implementation can represent.
struct Offer {
    name: String,
    description: Option<String>,
    input: JsonValue,
    output: Option<JsonValue>,
    marks: Vec<(String, String)>,
    /// Whether a title, icons or `_meta` has no place in the proposal.
    metadata_lost: bool,
    /// Whether the tool may also run as a task, and whether it runs in no other way.
    task_possible: bool,
    task_required: bool,
}

/// A tool it leaves out.
struct Omission {
    status: &'static str,
    code: &'static str,
    message: &'static str,
}
const fn invalid(code: &'static str, message: &'static str) -> Omission {
    Omission { status: "invalid", code, message }
}

/// What the projector would write for one offer under one operation key.
struct Written {
    /// Absent when the schema could not be moved with its meaning.
    input: Option<String>,
    output: Option<String>,
    data: String,
    lossy: Vec<Finding>,
    notices: Vec<Finding>,
}

fn code(name: &str) -> String {
    json::quote(&format!("{KIND}.{name}"))
}

fn offer(
    tool: JsonRef<'_>,
    name: &str,
    source: &SourceData,
    listing: &Listing,
) -> Result<Offer, Omission> {
    let revision = listing.revision;
    let task = tool.get("execution").and_then(|execution| execution.get("taskSupport"));
    let task = task.and_then(|task| task.as_str());
    let input = tool
        .get("inputSchema")
        .filter(|schema| is_object(*schema))
        .ok_or(invalid("input-schema", "The tool states no inputSchema object."))?;
    let marks = match marks(input) {
        Ok(marks) => marks,
        Err(_)
            if revision == Revision::Modern2026
                && matches!(source.server, Some(Server::Url(_))) =>
        {
            return Err(invalid(
                "parameter-header",
                "An x-mcp-header mark breaks the constraints of 2026-07-28.",
            ));
        }
        // Other transports may ignore the marks, and 2025-11-25 does not define them.
        Err(_) => Vec::new(),
    };
    let text = |place| tool.at(place).and_then(|text| text.as_str()).map(|text| text.into_owned());
    let titles = [text("/title"), text("/annotations/title")];
    let description = text("/description").or_else(|| titles.iter().flatten().next().cloned());
    let metadata_lost = tool.get("icons").is_some()
        || tool.get("_meta").is_some()
        || titles.iter().flatten().any(|title| description.as_ref() != Some(title));
    Ok(Offer {
        name: name.to_owned(),
        description,
        input: input.to_owned(),
        output: tool.get("outputSchema").map(|schema| schema.to_owned()),
        marks,
        metadata_lost,
        // `task_calls` is false under 2026-07-28, which has no such member.
        task_possible: listing.task_calls && task.as_deref() == Some("optional"),
        task_required: listing.task_calls && task.as_deref() == Some("required"),
    })
}

/// Something that the report says of one tool: a loss or a notice.
struct Finding {
    code: &'static str,
    message: String,
    /// The keyword that prevented a schema from being moved.
    keyword: Option<&'static str>,
}
impl Finding {
    fn new(code: &'static str, message: &str) -> Self {
        Self { code, message: message.to_owned(), keyword: None }
    }
}

/// Move one schema into its slot, and say whether it was translated. It fails when the meaning
/// could change.
fn place(
    version: &str,
    key: &str,
    slot: &str,
    schema: &JsonValue,
) -> Result<(String, bool), Unmovable> {
    let translated = draft07::translate(schema)
        .map(|text| json::value(text?).ok_or(Unmovable(None)))
        .transpose()?;
    let to = format!("#/operations/{}/{slot}", fragment_token(key));
    let moved = transplant(translated.as_ref().unwrap_or(schema).view(), "#", &to)?;
    if !fits_document(version, key, slot, &moved.text) {
        return Err(Unmovable(None));
    }
    Ok((moved.text, translated.is_some()))
}

/// The schema as the operation states it. It keeps its meaning or is left unstated, and nothing is
/// put in its place. The report says which.
fn stated(
    placed: Result<(String, bool), Unmovable>,
    slot: &str,
    [omitted, translated]: [&'static str; 2],
    lossy: &mut Vec<Finding>,
    notices: &mut Vec<Finding>,
) -> Option<String> {
    match placed {
        Ok((text, was_translated)) => {
            if was_translated {
                let message = format!(
                    "The server states the {slot} schema in draft-07. It was translated into 2020-12."
                );
                notices.push(Finding::new(translated, &message));
            }
            Some(text)
        }
        Err(Unmovable(keyword)) => {
            let mut message = format!(
                "The {slot} schema could not be moved with its meaning intact and is not stated."
            );
            if let Some(keyword) = keyword {
                message.push_str(&format!(" The keyword {keyword} prevents it."));
            }
            lossy.push(Finding { code: omitted, message, keyword });
            None
        }
    }
}

/// `include_errors` is the author's choice in an existing binding, which no listing judges.
fn write(
    offer: &Offer,
    key: &str,
    version: &str,
    source: &SourceData,
    include_errors: bool,
) -> Written {
    let mut lossy = Vec::new();
    let mut notices = Vec::new();
    let input = stated(
        place(version, key, "input", &offer.input),
        "input",
        ["input-schema-omitted", "input-schema-translated"],
        &mut lossy,
        &mut notices,
    );
    if offer.metadata_lost {
        lossy.push(Finding::new(
            "metadata-not-kept",
            "A title, icons or _meta of this tool has no place in an operation.",
        ));
    }
    if offer.task_possible {
        let message = "The server can also run this tool as a task.";
        notices.push(Finding::new("task-possible", message));
    }
    let output = offer.output.as_ref().and_then(|schema| {
        stated(
            place(version, key, "output", schema),
            "output",
            ["output-schema-omitted", "output-schema-translated"],
            &mut lossy,
            &mut notices,
        )
    });
    let choice = match &offer.output {
        Some(schema) => {
            lossy.push(Finding::new(
                "content-not-delivered",
                "Content blocks beside structuredContent do not reach the caller.",
            ));
            if !root_type_is(schema.view(), "object")
                && source.revisions.contains(&Revision::Legacy2025)
            {
                notices.push(Finding::new(
                    "needs-revision",
                    "This output needs 2026-07-28, and the source also permits 2025-11-25.",
                ));
            }
            "structured"
        }
        None => {
            notices.push(Finding::new(
                "output-undeclared",
                "The server declares nothing about what this tool returns.",
            ));
            "result"
        }
    };
    let mut data = vec![
        ("tool", json::quote(&offer.name)),
        ("input", json::quote("arguments")),
        ("output", json::quote(choice)),
    ];
    if !offer.marks.is_empty() {
        let map = offer.marks.iter().map(|(name, pointer)| (&**name, json::quote(pointer)));
        data.push(("parameterHeaders", json::object(map)));
    }
    if offer.task_required {
        data.push(("task", json::object([("as", json::quote("follow"))])));
    }
    if include_errors {
        data.push(("errors", json::quote("include")));
    }
    Written { input, output, data: json::object(data), lossy, notices }
}

fn findings<'a>(label: &'static str, found: impl IntoIterator<Item = &'a Finding>) -> String {
    json::array(found.into_iter().map(|finding| {
        let mut row = vec![(label, code(finding.code)), ("message", json::quote(&finding.message))];
        if let Some(keyword) = finding.keyword {
            row.push(("details", json::object([("keyword", json::quote(keyword))])));
        }
        json::object(row)
    }))
}

fn same(left: Option<JsonRef<'_>>, right: Option<&str>) -> Option<bool> {
    match (left, right) {
        (None, None) => Some(true),
        (Some(left), Some(right)) => {
            // Unequal JSON may still be the same schema, so `false` is not claimed.
            let right = JsonValue::parse(right).ok()?;
            (left.to_owned().semantic_eq(&right) == Some(true)).then_some(true)
        }
        _ => Some(false),
    }
}

/// The data of a binding for a tool as far as it means something, and its members that do not.
fn sort_out(data: &JsonValue) -> Option<(JsonValue, Vec<(String, String)>)> {
    let members = owned(data.view())?.into_iter();
    let (ignored, mut meant): (Vec<_>, Vec<_>) = members.partition(|(name, _)| is_ignored(name));
    for (name, value) in &mut meant {
        // `parameterHeaders` is a map, where every name counts.
        if ["input", "output", "task"].contains(&&**name)
            && let Some(mut inside) = data.get(name).and_then(owned)
        {
            inside.retain(|(name, _)| !is_ignored(name));
            *value = json::entries(&inside);
        }
    }
    Some((json::value(json::entries(&meant))?, ignored))
}

/// Judge one existing binding of the pulled source.
fn judge(binding_key: &str, operation: &Operation, data: &JsonValue, written: &Written) -> String {
    let (data, ignored) = sort_out(data).unwrap_or_else(|| (data.clone(), Vec::new()));
    // Whatever is said below rests on the translation, so the report names it here too.
    let translated = ["input-schema-translated", "output-schema-translated"];
    let mut notices: Vec<&Finding> =
        written.notices.iter().filter(|notice| translated.contains(&notice.code)).collect();
    let row = |mut members: Vec<(&str, String)>, notices: &[&Finding]| {
        members.insert(0, ("binding", json::quote(binding_key)));
        if !notices.is_empty() {
            members.push(("notices", findings("code", notices.iter().copied())));
        }
        json::object(members)
    };
    // The document states a schema where this projector could not move the server's. It cannot say
    // whether the two agree, so it does not propose to remove the statement.
    let unmoved = |slot: &str, loss: &str| {
        operation.value().get(slot)?;
        written.lossy.iter().find(|found| found.code == loss)
    };
    let unmoved = unmoved("input", "input-schema-omitted")
        .or_else(|| unmoved("output", "output-schema-omitted"));
    if let Some(found) = unmoved {
        let mut message =
            "The server's schema could not be moved, so the stated one was not judged.".to_owned();
        let mut members =
            vec![("status", json::quote("unassessed")), ("reasonCode", code("schema-not-moved"))];
        if let Some(keyword) = found.keyword {
            message.push_str(&format!(" The keyword {keyword} prevents it."));
            members.push(("details", json::object([("keyword", json::quote(keyword))])));
        }
        members.push(("message", json::quote(&message)));
        return row(members, &notices);
    }
    let input = same(operation.value().get("input"), written.input.as_deref());
    let output = same(operation.value().get("output"), written.output.as_deref());
    let new = JsonValue::parse(&written.data).ok();
    let data_same = new.as_ref().and_then(|new| data.semantic_eq(new)) == Some(true);
    // Whether one member of the binding data would change.
    let moved = |name: &str| {
        let old = data.get(name).map(|value| value.to_owned());
        let new = new.as_ref().and_then(|new| new.get(name)).map(|value| value.to_owned());
        match (old, new) {
            (Some(old), Some(new)) => old.semantic_eq(&new) != Some(true),
            (None, None) => false,
            _ => true,
        }
    };
    let (Some(input_same), Some(output_same)) = (input, output) else {
        let members = vec![
            ("status", json::quote("unassessed")),
            ("reasonCode", code("schema-comparison")),
            ("message", json::quote("A schema differs, and this draft cannot compare schemas.")),
        ];
        return row(members, &notices);
    };
    if input_same && output_same && data_same {
        return row(vec![("status", json::quote("current"))], &notices);
    }
    let mut proposal = Vec::new();
    if !data_same {
        // It replaces the old data, and what the author wrote beside that stays.
        let proposed = new.as_ref().and_then(|new| owned(new.view()));
        let proposed = proposed.map(|proposed| json::entries(&[proposed, ignored].concat()));
        proposal.push(("data", proposed.unwrap_or_else(|| written.data.clone())));
    }
    // `None` cannot differ here: a stated input beside it was unassessed above.
    if let (Some(input), false) = (&written.input, input_same) {
        proposal.push(("input", input.clone()));
    }
    match (&written.output, output_same) {
        (Some(output), false) => proposal.push(("output", output.clone())),
        (None, false) => proposal.push(("remove", json::array([json::quote("output")]))),
        _ => {}
    }
    // Stating an input where any value was accepted, withdrawing a stated output, or placing the
    // input or reading the output elsewhere can break a caller. Nothing else here is classified.
    let breaking = !input_same
        || (!output_same && written.output.is_none())
        || moved("input")
        || moved("output");
    let members = vec![
        ("status", json::quote("stale")),
        ("change", json::quote(if breaking { "breaking" } else { "dangerous" })),
        ("proposal", json::object(proposal)),
    ];
    // The server declares nothing, so whatever the document says came from its author.
    let undeclared = written.notices.iter().any(|notice| notice.code == "output-undeclared");
    let claim = Finding::new(
        "output-is-authors-claim",
        "The server declares nothing about this output. What the document says is its author's claim.",
    );
    if undeclared && (moved("output") || !output_same) {
        notices.push(&claim);
    }
    row(members, &notices)
}

/// Propose operations and bindings for one listing.
///
/// # Errors
/// When a page is not a tool listing, or the result exceeds the SDK's limits.
pub fn project(
    interface: &ConformantDocument,
    source_key: &str,
    source: &SourceData,
    key_prefix: &str,
    listing: &Listing,
) -> Result<PullResult, PullTrouble> {
    let version = interface.openbindings();
    let mut tools = Vec::new();
    for page in &listing.pages {
        let list = page.get("tools").and_then(|tools| tools.elements());
        tools.extend(list.ok_or(PullTrouble::Listing)?);
    }

    let mut omitted = Vec::new();
    let mut omit = |name: Option<&str>, omission: &Omission| {
        let mut row = vec![
            ("status", json::quote(omission.status)),
            ("reasonCode", code(omission.code)),
            ("message", json::quote(omission.message)),
        ];
        if let Some(name) = name {
            let key = format!("{key_prefix}{name}");
            row.push(("item", json::quote(&format!("operations/{key}"))));
            if let Some(existing) = interface.operation_identified_by(&key) {
                let label = format!("operations/{}", pointer_token(existing.key()));
                row.push(("existing", json::quote(&label)));
            }
        }
        omitted.push(json::object(row));
    };

    // One entry for each name, in listing order, and whether another declaration differs.
    let mut places: BTreeMap<String, usize> = BTreeMap::new();
    let mut named: Vec<(String, JsonRef<'_>, bool)> = Vec::new();
    for tool in tools {
        let name = tool.get("name").and_then(|name| name.as_str()).filter(|name| !name.is_empty());
        let Some(name) = name.map(|name| name.into_owned()) else {
            omit(None, &invalid("tool-name", "A listed tool has no usable name."));
            continue;
        };
        if let Some(place) = places.get(&name) {
            // Equal declarations are one tool, as when the list moved between two pages.
            let (_, first, differs) = &mut named[*place];
            *differs |= first.to_owned().semantic_eq(&tool.to_owned()) != Some(true);
        } else {
            places.insert(name.clone(), named.len());
            named.push((name, tool, false));
        }
    }
    // One for each entry of `named`, in the same place.
    let mut offers: Vec<(String, Result<Offer, Omission>)> = Vec::new();
    for (name, tool, differs) in named {
        let read = if differs {
            Err(invalid("duplicate-tool", "Several listed tools share this name and differ."))
        } else {
            offer(tool, &name, source, listing)
        };
        if let Err(omission) = &read {
            omit(Some(&name), omission);
        }
        offers.push((name, read));
    }

    let mut existing = Vec::new();
    let mut bound = BTreeSet::new();
    let mut binding_keys = BTreeSet::new();
    for binding in interface.bindings().unwrap_or_default() {
        binding_keys.insert(binding.key().to_owned());
        if binding.source_key() != source_key {
            continue;
        }
        let unassessed = |reason: &str, message: &str| {
            json::object([
                ("binding", json::quote(binding.key())),
                ("status", json::quote("unassessed")),
                ("reasonCode", code(reason)),
                ("message", json::quote(message)),
            ])
        };
        let data = binding.data();
        // With `emit` the operation returns more than the tool's result, so a comparison with the
        // listing alone would mislead.
        let read = data.as_ref().and_then(|data| {
            let read = read_binding(Some(data)).ok().filter(|read| read.emit.is_empty());
            Some((data, read?))
        });
        let Some((stated, read)) = read else {
            let asked = read_request(data.as_ref());
            // The calls have the revision of this listing. At an address, one that only 2026-07-28
            // defines goes by itself.
            let is_left_out = asked.as_ref().is_ok_and(|asked| {
                let goes_alone = matches!(source.server, Some(Server::Url(_)))
                    && source.revisions.contains(&Revision::Modern2026)
                    && asked.defined_by(Side::Server, Revision::Modern2026);
                source.shared && !asked.defined_by(Side::Server, listing.revision) && !goes_alone
            });
            let invalid = matches!(asked, Err(BadData::Binding));
            existing.push(if invalid {
                unassessed("binding-data", "The binding data cannot be read.")
            } else if is_left_out {
                let revision = listing.revision.as_str();
                unassessed(
                    "other-revision",
                    &format!(
                        "The calls of this source use {revision}, which does not define this request. A second source would serve it."
                    ),
                )
            } else {
                unassessed(
                    "other-request",
                    "The binding is valid, and this projection judges plain tool bindings only.",
                )
            });
            // A tool that is bound in another form is not offered a second binding.
            if let (false, Some(tool)) = (invalid, data.as_ref().and_then(|d| named_tool(d.view())))
            {
                bound.insert(tool);
            }
            continue;
        };
        existing.push(match places.get(&read.tool).map(|place| &offers[*place]) {
            None if !listing.tools_known => unassessed(
                "capabilities-unread",
                "The server's capabilities could not be read, so its tools were not listed.",
            ),
            None if !listing.finished => unassessed(
                "page-limit",
                "Reading stopped before the last page, and the tool was not on an earlier one.",
            ),
            None => json::object([
                ("binding", json::quote(binding.key())),
                ("status", json::quote("unmatched")),
            ]),
            Some((_, Err(omission))) => unassessed(omission.code, omission.message),
            // The listing asks for no more than `follow`, and only where a task is required.
            Some((_, Ok(offer)))
                if read.task.as_ref().is_some_and(|task| {
                    !offer.task_required || !task.follow || task.ttl.is_some()
                }) =>
            {
                unassessed(
                    "task-chosen",
                    "How the call is used as a task is its author's choice, which the listing does not judge.",
                )
            }
            Some((_, Ok(offer))) => {
                let operation = binding.operation();
                let written =
                    write(offer, operation.key(), version, source, read.include_errors);
                judge(binding.key(), &operation, stated, &written)
            }
        });
        bound.insert(read.tool);
    }

    let mut added = Vec::new();
    let mut operations = Vec::new();
    let mut bindings = Vec::new();
    for (name, read) in &offers {
        let Ok(offer) = read else { continue };
        if bound.contains(name) {
            continue;
        }
        let offered_key = format!("{key_prefix}{name}");
        let reused = interface.operation_identified_by(&offered_key);
        let key = reused.as_ref().map_or(offered_key.clone(), |found| found.key().to_owned());
        let written = write(offer, &key, version, source, false);
        if let Some(found) = &reused {
            let equal = same(found.value().get("input"), written.input.as_deref()) == Some(true)
                && same(found.value().get("output"), written.output.as_deref()) == Some(true);
            if !equal {
                omit(
                    Some(name),
                    &Omission {
                        status: "implementation-unsupported",
                        code: "schema-comparison",
                        message: "An operation with this name exists, and this draft cannot compare its schemas.",
                    },
                );
                continue;
            }
        } else {
            let mut operation = Vec::new();
            if let Some(description) = &offer.description {
                operation.push(("description", json::quote(description)));
            }
            if let Some(input) = &written.input {
                operation.push(("input", input.clone()));
            }
            if let Some(output) = &written.output {
                operation.push(("output", output.clone()));
            }
            operations.push((key.clone(), json::object(operation)));
        }
        let mut binding_key = format!("{offered_key}.{source_key}");
        while !binding_keys.insert(binding_key.clone()) {
            binding_key.push('+');
        }
        bindings.push((
            binding_key.clone(),
            json::object([
                ("operation", json::quote(&key)),
                ("source", json::quote(source_key)),
                ("data", written.data.clone()),
            ]),
        ));
        let mut row =
            vec![("binding", json::quote(&binding_key)), ("operation", json::quote(&key))];
        if reused.is_some() {
            row.push(("reused", "true".to_owned()));
        }
        if !written.lossy.is_empty() {
            row.push(("lossy", findings("reasonCode", &written.lossy)));
        }
        if !written.notices.is_empty() {
            row.push(("notices", findings("code", &written.notices)));
        }
        added.push(json::object(row));
    }

    let map = |entries: &[(String, String)]| {
        json::object(entries.iter().map(|(key, text)| (&**key, text.clone())))
    };
    let mut additions = Vec::new();
    if !operations.is_empty() {
        additions.push(("operations", map(&operations)));
    }
    if !bindings.is_empty() {
        additions.push(("bindings", map(&bindings)));
    }
    // Facts about the server as a whole stand on the source's own row.
    let mut facts = Vec::new();
    let private = listing.revision == Revision::Modern2026
        && listing.pages.iter().any(|page| {
            page.get("cacheScope").and_then(|scope| scope.as_str()).as_deref() == Some("private")
        });
    if private {
        facts.push(json::object([
            ("code", code("private-listing")),
            (
                "message",
                json::quote(
                    "The server marks this listing as private. Others may see another one.",
                ),
            ),
        ]));
    }
    if let Some(instructions) = listing.instructions.as_deref().filter(|text| !text.is_empty()) {
        facts.push(json::object([
            ("code", code("server-instructions")),
            ("message", json::quote("The server gives instructions for its use as a whole.")),
            ("details", json::object([("instructions", json::quote(instructions))])),
        ]));
    }
    // No member of a tool says that it needs one, so the author has to.
    if !listing.announced.is_empty() {
        let names = json::array(listing.announced.iter().map(|name| json::quote(name)));
        facts.push(json::object([
            ("code", code("needs-unstated")),
            (
                "message",
                json::quote(
                    "The server announces extensions, or capabilities that MCP does not define. A listing does not say which tool needs one.",
                ),
            ),
            ("details", json::object([("announced", names)])),
        ]));
    }
    if !facts.is_empty() {
        existing.push(json::object([
            ("source", json::quote(source_key)),
            ("status", json::quote("current")),
            ("notices", json::array(facts)),
        ]));
    }

    let limitation = if !listing.finished {
        Some(("page-limit", "Reading stopped before the last page of the listing."))
    } else if !listing.lists_known {
        Some((
            "capabilities-unread",
            "The server's capabilities could not be read in full, so it is not known what else it lists.",
        ))
    } else if listing.other_lists {
        Some((
            "lists-unread",
            "The server also declares resources or prompts, which were not read.",
        ))
    } else {
        None
    };
    let mut report = vec![("exhaustive", limitation.is_none().to_string())];
    if let Some((name, message)) = limitation {
        let members = [("code", code(name)), ("message", json::quote(message))];
        report.push(("limitation", json::object(members)));
    }
    report.push(("added", json::array(added)));
    if !existing.is_empty() {
        report.push(("existing", json::array(existing)));
    }
    if !omitted.is_empty() {
        report.push(("omitted", json::array(omitted)));
    }
    let result =
        json::object([("additions", json::object(additions)), ("report", json::object(report))]);
    json::value(result)
        .and_then(|value| PullResult::from_json(value).ok())
        .ok_or(PullTrouble::Report)
}

/// Read `tools/list` to its last page. A server that did not declare tools is not asked, and the
/// listing is then empty. After `most` bytes it is partial.
async fn list(
    session: &mut Session<'_>,
    agreed: Agreement,
    connector: &impl Connector,
    server: &Server,
    most: usize,
) -> Result<Listing, PullTrouble> {
    let revision = agreed.revision;
    let finish = |pages, finished| Listing {
        revision,
        pages,
        finished,
        task_calls: agreed.task_calls(),
        other_lists: agreed.declares("/resources") || agreed.declares("/prompts"),
        tools_known: agreed.answers_for("tools"),
        lists_known: ["tools", "resources", "prompts"].iter().all(|name| agreed.answers_for(name)),
        instructions: agreed.instructions.clone(),
        announced: agreed.announced(),
    };
    if !agreed.declares("/tools") {
        return Ok(finish(Vec::new(), true));
    }
    let mut pages = Vec::new();
    let mut bytes: usize = 0;
    let mut cursor = Cursor::default();
    // How often the current page was refused for want of authorization.
    let mut attempt = 0;
    while pages.len() < MAX_PAGES {
        let fields = match revision {
            Revision::Modern2026 => wire::modern_fields("tools/list", None),
            Revision::Legacy2025 => Vec::new(),
        };
        let params = wire::list_params(
            revision,
            &session.offers(revision),
            session.introduction(),
            cursor.next(),
        );
        let limit = or_never(connector.limit(server, "tools/list"));
        let answer = session.ask_within(revision, "tools/list", &params, fields, limit).await;
        attempt += 1;
        if let Some(Answer::Failed(failure)) = &answer
            && session.may_repeat(failure, Stage::Before, attempt).await
        {
            continue;
        }
        attempt = 0;
        let page = match answer {
            Some(Answer::Result(page)) => page,
            Some(Answer::Error { .. }) => return Err(PullTrouble::Protocol),
            Some(Answer::Failed(_)) | None => return Err(PullTrouble::Lost),
        };
        let kind = page.get("resultType").map(|kind| kind.to_owned());
        if revision == Revision::Modern2026
            && kind.is_some_and(|kind| kind.view().as_str().as_deref() != Some("complete"))
        {
            return Err(PullTrouble::Listing);
        }
        let more = cursor.advance(&page).map_err(|()| PullTrouble::Listing)?;
        bytes = bytes.saturating_add(page.text().len());
        pages.push(page);
        if !more {
            return Ok(finish(pages, true));
        }
        if bytes > most {
            break;
        }
    }
    Ok(finish(pages, false))
}

impl<C: Connector> McpTools<C> {
    async fn pull(&self, request: PullRequest) -> Result<PullOutcome, PullTrouble> {
        let declared = request.interface().source(request.source()).ok_or(PullTrouble::Source)?;
        if declared.kind() != KIND {
            return Err(PullTrouble::Source);
        }
        let mut source = read_source(declared.data().as_ref()).map_err(|bad| match bad {
            BadData::Unsupported => PullTrouble::Unsupported,
            BadData::Source | BadData::Binding => PullTrouble::Source,
        })?;
        // A client offers no address and no listing.
        if source.describes == Side::Client {
            return Err(PullTrouble::Unsupported);
        }
        let prefix = match request.key_prefix() {
            None => String::new(),
            Some(prefix) => prefix.as_str().ok_or(PullTrouble::Source)?.into_owned(),
        };
        let server = source.server.clone().or_else(|| self.connector.server());
        if let Some(server) = &server {
            let asked = self.connector.can_ask(server, &source.names(), &source.fixed);
            asked.map_err(|obstacle| match obstacle {
                Obstacle::Client => PullTrouble::Unsupported,
                Obstacle::Host => PullTrouble::Host,
            })?;
        }
        let supplied = match credentials(&source, request.context()) {
            Ok(supplied) => supplied,
            Err(None) => return Err(PullTrouble::Unsupported),
            Err(Some(challenge)) => {
                return ContextChallengeResult::new(challenge)
                    .map(PullOutcome::Challenge)
                    .map_err(|_| PullTrouble::Report);
            }
        };
        let server = server.ok_or(PullTrouble::Host)?;
        source.server = Some(server.clone());
        // A listing changes no state, so it needs no part in a shared session. What a server lists
        // only after a login is then not seen.
        let mut link =
            self.connector.connect(&server, supplied).await.map_err(|_| PullTrouble::Host)?;
        let mut session = Session::new(&mut *link, Arc::new(Common::default()));
        // A server may show other tools to a client that cannot answer, so this one declares what
        // its calls will. It keeps no question as a task.
        if let Some(answerer) = self.connector.answerer(&server) {
            session.answered_by(answerer, answerer.offers().at_once(), &server, false);
        }
        session.authorized_by(&self.connector, &server, None);
        let silence = || self.connector.silence(&server);
        let limit = |method: &str| or_never(self.connector.limit(&server, method));
        // Under the revision that the calls will have.
        let order = match source.shared {
            true => votes(request.interface(), request.source(), &source.revisions).order(&server),
            false => source.revisions.clone(),
        };
        let agreed = settle(&mut session, &order, silence, limit).await;
        let agreed = agreed.map_err(|failure| match failure {
            NoAgreement::Refused => PullTrouble::Revision,
            NoAgreement::Unopened | NoAgreement::Elsewhere => PullTrouble::Protocol,
            NoAgreement::Unanswered(Failure::NotSent) => PullTrouble::Host,
            NoAgreement::Silent(_) | NoAgreement::Unanswered(_) => PullTrouble::Lost,
        })?;
        let listing =
            list(&mut session, agreed, &self.connector, &server, self.max_listing_bytes).await?;
        project(request.interface(), request.source(), &source, &prefix, &listing)
            .map(PullOutcome::Pulled)
    }
}

impl<C: Connector> SourcePuller for McpTools<C> {
    type Error = PullTrouble;
    type Pull<'a>
        = Work<'a, Result<PullOutcome, PullFailure<PullTrouble>>>
    where
        Self: 'a;

    fn handle_pull_source(
        &self,
        request: PullRequest,
        // The checked caller drops this future on cancellation, as invocation does.
        _control: CancellationToken,
    ) -> Self::Pull<'_> {
        Box::pin(async move { self.pull(request).await.map_err(PullFailure::Operational) })
    }
}
