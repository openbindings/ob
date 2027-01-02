//! The private OpenAPI editions, over the adapter's shared SDK roles.
mod description;
mod explanation;
mod findings;
pub(super) mod keys;
use crate::{kinds::exchange::MessageMask, negotiation, text};
mod response;
pub(super) use response::ResponseFacts;
pub use response::{repeat_hint, safe_method};
mod validation;
pub use validation::invocation_problem_message;

use super::provider::Election;
use super::{Exchange, KindFailure, Provider, ProviderError, Registry, SourceNote, Takes, Unused};
use dynamic_openapi_client::{
    exact,
    inspect::{Edition, Method},
};
use openbindings::{JsonRef, JsonValue};
use openbindings_invocation::{
    BindingInvoker, BindingRequest, CancellationToken, InvocationError, ProviderIo,
};
use openbindings_openapi::{
    DirectLoopback, Error, KIND_20, KIND_30, KIND_31, KIND_32, OpenApi, Options, Transport,
};
use std::{borrow::Cow, cell::OnceCell, collections::BTreeSet, io, rc::Rc};
use std::{future::Future, pin::Pin};

/// Every kind ob supports, in `ob kind`'s order, and the edition each reads:
/// what a description added or refreshed without --kind gets. A refresh
/// moves a source to or from the Swagger 2.0 kind only by --kind.
pub const EDITIONS: [(Edition, &str); 4] = [
    (Edition::OpenApi32, KIND_32),
    (Edition::OpenApi31, KIND_31),
    (Edition::OpenApi30, KIND_30),
    (Edition::Swagger20, KIND_20),
];

/// An older source requires explicit migration after reviewing its bindings.
pub(super) const RETIRED: &[&str] = &[
    "local.openapi-2.0.r3",
    "local.openapi-3.0.r3",
    "local.openapi-3.1.r3",
    "local.openapi-3.2.r3",
    "local.openapi-3.2.r4",
];

/// The supported kind spelled `kind`, and the edition it reads.
pub(super) fn known(kind: &str) -> Option<(Edition, &'static str)> {
    EDITIONS
        .into_iter()
        .find(|(_, supported)| *supported == kind)
}

pub fn edition_names(conjunction: &str) -> String {
    let editions: Vec<_> = EDITIONS
        .iter()
        .rev()
        .map(|(_, kind)| {
            let kind = kind.trim_start_matches("local.openapi-");
            kind.split_once(".r").map_or(kind, |(edition, _)| edition)
        })
        .collect();
    crate::text::series(&editions, conjunction)
}

pub(super) fn supports(kind: &str) -> bool {
    known(kind).is_some()
}

/// The limits ob gives the OpenAPI kinds for documents and pull results (OA31-112).
pub fn options() -> Options {
    let obi = crate::document_limits::json();
    let mut options = Options::default();
    // OA31-102: the client disables ambient proxies and pins localhost to
    // loopback addresses. ob always selects Route::Direct for loopback, and
    // every redirect hop re-enters the transport and uses that same rule.
    options.direct_loopback = DirectLoopback::Every;
    options.document_json_limits = Some(obi);
    let service = openbindings::JsonLimits::default();
    options.limits.nodes = service.max_nodes;
    crate::document_limits::configure_graph(&mut options);
    let obi = obi.max_bytes;
    options.limits.document_bytes = service.max_bytes;
    options.limits.body_bytes = service.max_bytes;
    options.diagnostic_content_bytes = options.limits.body_bytes;
    options.source_bytes = obi;
    options.result_bytes = obi;
    options
}

/// The context that sends a call to a base URL of the caller's own in place
/// of the servers the description declares (OA31-088, OA31-126), which a
/// call that could not connect may need: one sole declared server can be
/// wrong or a placeholder, and the kind asks for nothing then. Offered only
/// where ob's options accept a caller's base URL, which is also when the
/// kind's description, as ob kind shows it, names the member.
const BASE_URL: &str = r#"its base URL as the context member server.baseUrl, such as {"server":{"baseUrl":"https://api.example.com/v1"}}"#;
/// Where that context holds the base URL (OA31-126).
const BASE_URL_AT: &str = "/server/baseUrl";

/// OA31-131 declares each selectable server URL as a single-value enum.
fn unaccepted_server(
    challenge: &openbindings_context::ContextChallenge,
    context: &JsonValue,
) -> Option<&'static str> {
    let held = context.at("/server/url")?.as_str()?;
    let schema = challenge.schema();
    let server = schema.value().at("/properties/server")?;
    let alternatives = server.get("oneOf").and_then(JsonRef::elements);
    let mut urls = alternatives
        .into_iter()
        .flatten()
        .chain(std::iter::once(server))
        .filter_map(|branch| branch.at("/properties/url/enum")?.elements())
        .flatten()
        .filter_map(JsonRef::as_str)
        .peekable();
    urls.peek()?;
    (!urls.any(|url| url == held)).then_some("server.url")
}

/// Whether an element is the name of a login that a person can read whole.
fn is_shown_whole(name: JsonRef<'_>) -> bool {
    let name = name.as_str();
    name.is_some_and(|name| matches!(crate::text::login_name(&name), Cow::Borrowed(_)))
}

/// The choices to show in a listing, of the source `stored_for` where there is one.
fn public_choices(stored_for: Option<JsonRef<'_>>) -> super::ShownChoice<'_> {
    let declared = stored_for.map(|source| DeclaredLogins::of(source.get("data")));
    Box::new(move |name, value| public_choice(name, value, declared.as_ref()))
}
/// The scheme names or server selection safe to show in a context listing.
/// An unrecognized shape falls back to masking the whole choice, and so does a
/// name that is not `declared`.
fn public_choice(
    name: &str,
    value: JsonRef<'_>,
    declared: Option<&DeclaredLogins<'_>>,
) -> Option<JsonValue> {
    match name {
        "security" if declared.is_some_and(|logins| !logins.include(value)) => None,
        // What the name of a login leaves out for a person is left out here too.
        "security" if value.elements()?.all(is_shown_whole) => {
            // Keep the public array alone, without the rest of the context's backing bytes.
            JsonValue::parse(value.text().as_bytes()).ok()
        }
        "server" => {
            let mut shown = String::from("{");
            for (i, m) in value.members()?.enumerate() {
                if i != 0 {
                    shown.push(',');
                }
                shown.push_str(&m.name.text());
                shown.push(':');
                match m.name.as_str().as_deref()? {
                    "url" | "baseUrl" => {
                        shown.push_str(&crate::text::quoted(&crate::text::uncredentialed(
                            &m.value.as_str()?,
                        )));
                    }
                    "variables" if m.value.members()?.all(|v| v.value.as_str().is_some()) => {
                        shown.push_str(&m.value.text());
                    }
                    _ => return None,
                }
            }
            shown.push('}');
            // Escaping a URL for display can lengthen its JSON string.
            let mut limits = openbindings::JsonLimits::default();
            limits.max_bytes = shown.len();
            JsonValue::parse_owned_with_limits(shown.into_bytes(), limits).ok()
        }
        _ => None,
    }
}

/// Where a request's carried credential lives in the context.
pub fn credential_path(origin: &str, scheme: &str) -> String {
    let escape = |token: &str| token.replace('~', "~0").replace('/', "~1");
    format!("/credentials/{}/{}", escape(origin), escape(scheme))
}

fn invalid_credential_origins(context: &JsonValue) -> impl Iterator<Item = String> + '_ {
    context
        .get("credentials")
        .and_then(JsonRef::members)
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let key = entry.name.as_str()?;
            let parsed = url::Url::parse(&key).ok();
            if parsed.as_ref().is_some_and(|url| {
                let origin = url.origin();
                origin.is_tuple() && origin.ascii_serialization() == key
            }) {
                return None;
            }
            let shown = match parsed {
                Some(url) if !url.username().is_empty() || url.password().is_some() => {
                    Cow::Owned(url.origin().ascii_serialization())
                }
                _ => crate::text::uncredentialed(&key),
            };
            Some(shown.into_owned())
        })
}

#[cfg(test)]
thread_local! {
    /// How many alternatives this thread has read with [`collect_scheme_names`].
    static ALTERNATIVES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
/// The scheme names in a list of requirements, those too that the adapter
/// cannot offer. None where it is not such a list.
fn collect_scheme_names(security: &exact::Value, names: &mut BTreeSet<String>) -> Option<()> {
    for alternative in security.elements()? {
        #[cfg(test)]
        ALTERNATIVES.set(ALTERNATIVES.get() + 1);
        names.extend(alternative.members()?.map(|(name, _)| name.to_owned()));
    }
    Some(())
}
/// The requirements that the operations have, each list once: many operations
/// can inherit one, or be one that several paths refer to.
fn security_lists(
    description: &dynamic_openapi_client::Document,
) -> impl Iterator<Item = exact::Value> + '_ {
    let mut met = BTreeSet::new();
    (description.operations())
        .filter_map(|operation| operation.inspect().security)
        .filter(move |list| met.insert((list.source_context().id, list.location().pointer)))
}

/// The name of a login in a sentence for a person.
fn said_scheme(name: &str, mask: &MessageMask) -> String {
    mask.words(&crate::text::login_name(name))
}

/// The same in quotes, with its mark after them.
fn quoted_scheme(name: &str, alike: &crate::text::Alike<&str>, mask: &MessageMask) -> String {
    let quoted = crate::text::quoted(&said_scheme(name, mask));
    format!("{quoted}{}", alike.mark(name))
}

fn context_warnings(source: Option<JsonRef<'_>>, context: &JsonValue) -> Vec<SourceNote> {
    let mut warnings: Vec<_> = invalid_credential_origins(context)
        .map(|key| {
            let key = crate::text::quoted(&key);
            SourceNote::new(format!("credentials-origin-invalid: credentials key {key} is not a canonical origin (OA31-129)"))
        })
        .collect();
    let credentials = context.get("credentials");
    let stored: BTreeSet<_> = credentials
        .and_then(JsonRef::members)
        .into_iter()
        .flatten()
        .filter_map(|origin| origin.value.members())
        .flatten()
        .filter_map(|member| member.name.as_str())
        .collect();
    if stored.is_empty() {
        return warnings;
    }
    let Some(description) = source
        .and_then(description::embedded)
        .filter(|d| d.discovery_complete())
    else {
        return warnings;
    };
    let mut declared = BTreeSet::new();
    if security_lists(&description)
        .try_for_each(|list| collect_scheme_names(&list, &mut declared))
        .is_none()
    {
        return warnings;
    }
    let mask = MessageMask::for_call(credentials);
    let alike = crate::text::Alike::logins(stored.iter().map(|name| &**name));
    for name in &stored {
        if !declared.contains(&**name) {
            let name = quoted_scheme(name, &alike, &mask);
            warnings.push(
                SourceNote::new(format!(
                    "no operation of this source declares credential scheme {name}"
                ))
                .hints(vec![
                    "remove that credential member or refresh the source description".into(),
                ]),
            );
        }
    }
    warnings
}

/// A security alternative by its scheme names, or the anonymous one.
fn names<T: AsRef<str>>(schemes: &BTreeSet<T>) -> String {
    let names: Vec<&str> = schemes.iter().map(AsRef::as_ref).collect();
    match names.split_last() {
        None => "the anonymous alternative".to_owned(),
        Some((last, [])) => (*last).to_owned(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
    }
}

/// The logins that the description in the data of a source names. It is read
/// where the first question needs it, and once. Another name can be a credential
/// stored in the wrong place, so it is not shown.
struct DeclaredLogins<'a> {
    data: Option<JsonRef<'a>>,
    components: OnceCell<Option<BTreeSet<String>>>,
    all: OnceCell<Option<BTreeSet<String>>>,
}
impl<'a> DeclaredLogins<'a> {
    fn of(data: Option<JsonRef<'a>>) -> Self {
        let (components, all) = Default::default();
        Self {
            data,
            components,
            all,
        }
    }
    /// Whether they include every login in `chosen`, the array of a context.
    fn include(&self, chosen: JsonRef<'_>) -> bool {
        let names = (chosen.elements())
            .and_then(|names| names.map(JsonRef::as_str).collect::<Option<BTreeSet<_>>>());
        names.is_some_and(|names| self.include_all(&names))
    }
    fn include_all(&self, names: &BTreeSet<Cow<'_, str>>) -> bool {
        let Some(data) = self.data else { return false };
        let has = |declared: &Option<BTreeSet<String>>| {
            (declared.as_ref()).is_some_and(|all| names.iter().all(|name| all.contains(&**name)))
        };
        // An object says its components without a whole read, which takes seconds
        // for a large description. Only OpenAPI 3.2 has names beside them.
        if let Some(document) = data.get("document").filter(|it| it.as_str().is_none()) {
            if has(self.components.get_or_init(|| declared_schemes(data))) {
                return true;
            }
            if !document
                .get("openapi")
                .and_then(JsonRef::as_str)
                .is_some_and(|it| names_by_uri(&it))
            {
                return false;
            }
        }
        let read = || Some(login_names(&description::embedded(data)?));
        has(self.all.get_or_init(read))
    }
}
fn names_by_uri(edition: &str) -> bool {
    edition.starts_with("3.2.")
}
/// The names that a login can have: those of the components and, in OpenAPI
/// 3.2, each URI that an operation names one by (OA32-022).
fn login_names(description: &dynamic_openapi_client::Document) -> BTreeSet<String> {
    let mut names = schemes_of(description);
    let edition = description.root().get("openapi");
    if edition.is_some_and(|it| it.as_str().is_some_and(names_by_uri)) {
        for list in security_lists(description) {
            // Of one that cannot be read, none is known.
            let _ = collect_scheme_names(&list, &mut names);
        }
    }
    names
}

/// The security scheme names declared in the embedded object or text:
/// Swagger 2.0 declares them in securityDefinitions.
fn declared_schemes(data: JsonRef<'_>) -> Option<BTreeSet<String>> {
    let document = data.get("document")?;
    if let Some(text) = document.as_str() {
        let location = data.get("location").and_then(JsonRef::as_str);
        let parsed = description::parse(text.as_bytes(), location.as_deref(), &options()).ok()?;
        return Some(schemes_of(&parsed));
    }
    let schemes = if document.get("swagger").is_some() {
        document.get("securityDefinitions")
    } else {
        document
            .get("components")
            .and_then(|c| c.get("securitySchemes"))
    };
    Some(
        schemes
            .and_then(|schemes| schemes.members())
            .into_iter()
            .flatten()
            .filter_map(|member| member.name.as_str().map(Cow::into_owned))
            .collect(),
    )
}

fn schemes_of(description: &dynamic_openapi_client::Document) -> BTreeSet<String> {
    let root = description.root();
    let schemes = if root.get("swagger").is_some() {
        root.get("securityDefinitions")
    } else {
        root.get("components")
            .and_then(|c| c.get("securitySchemes"))
    };
    let names = schemes.iter().filter_map(|schemes| schemes.members());
    names.flatten().map(|(name, _)| name.to_owned()).collect()
}

/// The adapter over ob's options, which are constants the adapter accepts
/// (a unit test holds them to it).
pub(crate) fn adapter() -> OpenApi {
    OpenApi::new(options()).expect("ob's OpenAPI options are within the adapter's own")
}

/// The format the kind establishes for each named binding's request body when
/// its data names no media, or whether it leaves the format of a required or
/// optional body open. A call may still be unable to send the format. The
/// source is read once, and only when one of the bindings names no media and
/// its method is neither GET nor HEAD, which hardly ever have a body. None when
/// it cannot be read in full, as past a size limit.
fn elected_request_media(
    document: &openbindings::ConformantDocument,
    source: &str,
    bindings: &[&str],
) -> Option<Vec<Election>> {
    use openbindings_openapi::RequestMediaElection;
    let unnamed = |key: &&str| {
        let Some(binding) = document.binding(key) else {
            return false;
        };
        binding.data().is_some_and(|data| {
            data.get("media").is_none()
                && description::binding_method(data.view())
                    .is_some_and(|(_, method)| !matches!(method, Method::Get | Method::Head))
        })
    };
    if !bindings.iter().any(unnamed) {
        return Some(vec![Election::NotCompared; bindings.len()]);
    }
    let source = document.source(source).filter(|s| supports(&s.kind()))?;
    let prepared = adapter().prepare_source(source, &CancellationToken::new());
    if prepared.error().is_some() {
        return None;
    }
    Some(
        bindings
            .iter()
            .map(|key| match prepared.implicit_request_media(key) {
                Some(RequestMediaElection::Format(format)) => Election::Format(format),
                Some(RequestMediaElection::Open) => Election::Open,
                None => Election::NotCompared,
            })
            .collect(),
    )
}

pub fn runtime_media_repair(control: &openbindings_invocation::InvocationControl) -> bool {
    control.diagnostic().is_some_and(|diagnostic| {
        diagnostic
            .downcast_ref::<openbindings_openapi::OpenApiDiagnostic>()
            .is_some_and(|diagnostic| {
                diagnostic.response_reason()
                    == Some(openbindings_openapi::ResponseReason::ResponseMediaUndeclared)
            })
    })
}

fn observe_pull(
    api: &OpenApi,
    document: &openbindings::ConformantDocument,
    source: &openbindings::Source,
    context: Option<openbindings_context::Context>,
    control: &CancellationToken,
) -> Option<openbindings_source_pull::PullReport> {
    use openbindings_source_pull::{PullOutcome, PullRequest, SourcePuller};
    if !supports(&source.kind()) {
        return None;
    }
    let mut request = PullRequest::new(document.clone(), source.key());
    if let Some(prefix) = source.value().at("/x-ob-pull/prefix") {
        request = request.with_key_prefix(prefix.as_str().as_deref()?).ok()?;
    }
    if let Some(context) = context {
        request = request.with_context(context);
    }
    match api
        .handle_pull_source(request, control.clone())
        .into_inner()
        .ok()?
    {
        PullOutcome::Pulled(result) => Some(result.report()),
        _ => None,
    }
}

fn has_input_proposal(
    binding: &openbindings::Binding,
    context: Option<openbindings_context::Context>,
) -> bool {
    use openbindings_source_pull::{ExistingTarget, Proposal};
    observe_pull(
        &adapter(),
        binding.document(),
        &binding.source(),
        context,
        &CancellationToken::new(),
    )
    .is_some_and(|report| {
        report.existing().is_some_and(|mut entries| {
            entries.any(|entry| {
                matches!(entry.target(), ExistingTarget::Binding(key) if key.as_str().as_deref() == Some(binding.key()))
                    && matches!(entry.proposal(), Some(Proposal::Binding(proposal)) if proposal.input().is_some())
            })
        })
    })
}

#[derive(Default)]
pub struct OperationLookup {
    pub omitted: Option<String>,
    pub unread: Vec<(String, Vec<String>)>,
    pub split: Vec<(String, String, String)>,
}

pub fn operation_lookup(
    document: &openbindings::ConformantDocument,
    name: &str,
    control: &CancellationToken,
) -> OperationLookup {
    let label = format!("operations/{name}");
    let api = adapter();
    let mut lookup = OperationLookup::default();
    let mut by_source = std::collections::BTreeMap::<_, Vec<_>>::new();
    for binding in document
        .document()
        .value()
        .get("bindings")
        .and_then(|bindings| bindings.members())
        .into_iter()
        .flatten()
        .filter_map(|member| document.binding(&member.name.as_str()?))
    {
        by_source
            .entry(binding.source_key().into_owned())
            .or_default()
            .push(binding);
    }
    for member in document
        .document()
        .value()
        .get("sources")
        .and_then(|sources| sources.members())
        .into_iter()
        .flatten()
    {
        let Some(source) = member.name.as_str().and_then(|key| document.source(&key)) else {
            continue;
        };
        let Some(report) = observe_pull(&api, document, &source, None, control) else {
            continue;
        };
        let mut unread = Vec::new();
        for entry in report.omitted().into_iter().flatten() {
            if entry
                .item()
                .is_some_and(|item| item.as_str().as_deref() == Some(label.as_str()))
                || entry
                    .also_identifies()
                    .into_iter()
                    .flatten()
                    .any(|item| item.as_str().as_deref() == Some(label.as_str()))
            {
                lookup
                    .omitted
                    .get_or_insert_with(|| source.key().to_owned());
            }
            if entry.reason_code().as_str().as_deref()
                == Some("openbindings.openapi.path-item-resource-missing")
                && let Some(details) = entry.value().value().get("details")
                && let Some(path) = details.get("path").and_then(|v| v.as_str())
                && let Some(pointer) = details.get("declaration").and_then(|v| v.as_str())
            {
                let mut line = format!("{} (at {})", text::quoted(&path), text::visible(&pointer));
                let resources: Vec<_> = details
                    .at("/inventory/requiredResources")
                    .and_then(|v| v.elements())
                    .into_iter()
                    .flatten()
                    .filter_map(|v| v.as_str())
                    .map(|uri| text::resource_url(&uri).into_owned())
                    .collect();
                if !resources.is_empty() {
                    line.push_str(&format!(", which needs {}", resources.join(", ")));
                }
                unread.push(line);
            }
        }
        if !unread.is_empty() {
            lookup.unread.push((source.key().to_owned(), unread));
        }

        if let Some(bindings) = by_source.get(source.key())
            && let Some(description) = source.value().get("data").and_then(description::embedded)
        {
            let targets: BTreeSet<_> = description
                .operations()
                .filter(|op| op.id().as_deref() == Some(name))
                .map(|op| (op.path().to_owned(), op.method().as_str().to_owned()))
                .collect();
            if targets.len() < 2 {
                continue;
            }
            lookup.split.extend(bindings.iter().filter_map(|binding| {
                let data = binding.data()?;
                let target = (
                    data.get("path")?.as_str()?.into_owned(),
                    description::binding_method(data.view())?
                        .1
                        .as_str()
                        .to_owned(),
                );
                targets
                    .contains(&target)
                    .then(|| (binding.operation_key().into_owned(), target.1, target.0))
            }));
        }
    }
    lookup.split.sort();
    lookup.split.dedup();
    lookup
}

/// `transport` tells of each request before it is sent ([super::dispatch_started]).
pub(super) fn register<T: Transport + 'static>(registry: &mut Registry, transport: T) {
    let api = Rc::new(adapter().with_transport(transport));
    let check = validation::rule();
    let reader = Rc::new(description::Reader);
    let base_url = options().caller_base_url;
    for (edition, kind) in EDITIONS {
        let notices = api.clone();
        let explain = api.clone();
        let preflight = api.clone();
        let cardinality = api.clone();
        let local = api.clone();
        let invocation_check = validation::invocation_rule(api.clone(), check.clone());
        // Swagger 2.0 has no cookie parameters, and only it has formData.
        let native = match edition {
            Edition::OpenApi32 => {
                "the native HTTP request: path, query, querystring, header, cookie and body"
            }
            Edition::Swagger20 => {
                "the native HTTP request: path, query, header, formData, filename and body"
            }
            _ => "the native HTTP request: path, query, header, cookie and body",
        };
        let provider = Provider::new(kind, "built-in", api.clone())
            .with_checker(api.clone())
            .with_puller(api.clone(), 0)
            .with_pull_notice(Rc::new(move |data, bytes, control| {
                // A missing supplement leaves the checked result intact.
                notices
                    .receiver_notice(kind, data, bytes, control)
                    .ok()
                    .flatten()
            }))
            .with_invoker(Rc::new(Observed(api.clone())), 0)
            .with_finding_explanation(findings::explain)
            .with_description_reader(reader.clone())
            .marked_preview()
            // A response can still give a value for each record or event.
            .marked_complete_input()
            .with_single_input(Rc::new(move |binding| {
                // Only the adapter knows whether this mapping and the selected
                // request media require one body. Named inputs may contribute
                // other settings and a record stream may accept several bodies.
                cardinality
                    .prepare_source(binding.source(), &CancellationToken::new())
                    .requires_single_body(binding.key())
            }))
            .with_several_outputs(Rc::new(move |binding| {
                description::several_outputs(edition, binding)
            }))
            // OA31-128 binds credentials to their origin. The adapter's preflight
            // examines the description without entering its transport.
            .marked_bound_credentials()
            // Scheme names that share one credential are its aliases.
            .marked_credential_aliases()
            .with_context_summary_group("credentials", 3, "credential")
            .marked_local_preflight()
            .with_value_check(Rc::new(move |request, value, control| {
                local.preflight_value(request, value, control)
            }))
            .marked_own_errors()
            .marked_reporting()
            .with_input_credentials(keys::protect)
            .with_elected_formats(elected_request_media, "media")
            .with_used_input(Rc::new(|binding| {
                let takes = openbindings_openapi::input_members(binding.value().get("data")?)?;
                let names = takes.names.into_iter().map(|name| name.into_owned());
                (!takes.rest).then(|| names.collect())
            }))
            // Only maps that look up members require objects (OA31-044).
            .with_unused_input(Rc::new(|binding| {
                let takes = openbindings_openapi::input_members(binding.value().get("data")?)?;
                (!takes.rest && takes.names.is_empty()).then_some(Unused::UniqueNames)
            }))
            .with_binding_check(check.clone())
            .with_reach(Rc::new(description::reach))
            .with_held(description::held)
            .with_said(description::says)
            .with_call_name(
                description::call_name,
                &["path", "method", "additionalMethod"],
            )
            .with_invocation_binding_check(invocation_check)
            .with_binding_notes(validation::notes)
            .with_media_note(description::forms::file_as_text)
            .with_preflight_note(|binding| {
                reference_notice(&description::operation_beside_reference(binding)?)
            })
            .with_binding_diagnostic(explanation::binding_diagnostic)
            .with_stored_challenge(
                Rc::new(move |binding, challenge, stored, control| {
                    explanation::stored_challenge(&preflight, binding, challenge, stored, control)
                }),
                explanation::stored_entries,
            )
            .with_protected_choice(explanation::protect_security)
            .with_context_warnings(context_warnings)
            .with_unused_choice(description::unused_choice, description::left_out)
            .with_leads_to(description::leads_to)
            .with_target_input(Rc::new(move |_, data| {
                data.get("input").is_none().then(|| Takes {
                    types: vec!["object".into()],
                    what: native.into(),
                })
            }))
            .with_explanation(Rc::new(move |end, hints| {
                explanation::explain(&explain, end, hints)
            }))
            .with_choices(&["security", "server"])
            .with_login_choice("security")
            .with_unaccepted_choice(unaccepted_server)
            .with_choice_display(public_choices);
        registry.register(match base_url {
            true => provider.with_destination(BASE_URL, BASE_URL_AT),
            false => provider,
        });
    }
}

/// Direct SDK callers also need an isolated record while redirects are followed.
struct Observed<T>(Rc<T>);
impl<T: BindingInvoker + 'static> BindingInvoker for Observed<T> {
    type Invoke<'a> = Pin<Box<dyn Future<Output = Result<(), InvocationError>> + 'a>>;
    type Preflight<'a> = T::Preflight<'a>;

    fn handle_invoke(
        &self,
        request: BindingRequest,
        io: ProviderIo,
        control: CancellationToken,
    ) -> Self::Invoke<'_> {
        let held = request.context.as_ref().map(|c| c.value().value().clone());
        let call = self.0.handle_invoke(request, io, control);
        let call = async move {
            Exchange::hold(held, "/credentials");
            call.await
        };
        Box::pin(async move {
            if Exchange::is_observed() {
                call.await
            } else {
                super::observe_call(true, None, call).await
            }
        })
    }
    fn handle_preflight(
        &self,
        request: BindingRequest,
        control: CancellationToken,
    ) -> Self::Preflight<'_> {
        self.0.handle_preflight(request, control)
    }
}

/// What a call leaves out because its operation keeps it behind a `$ref`, which
/// no OpenAPI edition defines there. Said before the call sends anything.
pub fn reference_notice(operation: &dynamic_openapi_client::Operation) -> Option<String> {
    let reference = operation.value().get("$ref")?;
    let place = reference
        .as_str()
        .map(text::resource_url)
        .filter(|place| !place.is_empty())
        .map_or_else(
            || "another place in the description".to_owned(),
            |place| place.into_owned(),
        );
    Some(format!(
        "{} {} also points to {place} with a \"$ref\", which a call does not follow: a parameter, body or login described only there is left out",
        text::visible(operation.method().as_str()),
        text::visible(operation.path()),
    ))
}

/// Only the first request goes to the description's server. A redirect is a
/// destination named by the responding service.
pub async fn sending_notice(method: &str, origin: &str) -> Option<String> {
    let source = Exchange::take_unconfigured_source()?;
    if safe_method(method) && !source.stored_for_other_entry {
        return None;
    }
    let key = crate::text::visible(&source.key);
    let context = if source.stored_for_other_entry {
        format!(
            "The context stored for source {key} was for an earlier version of this source entry and is not used."
        )
    } else {
        format!("No context is stored or given for source {key} in this document.")
    };
    let mut notice =
        format!("about to send {method} to {origin}, the description's server. {context}");
    if let Some(document) = source.stored_for_other_document.await {
        let document = crate::text::visible(&document);
        notice.push_str(&format!(
            " Context for this entry is stored for {document}."
        ));
    }
    Some(notice)
}

fn qualified(code: &str) -> String {
    format!("openbindings.openapi.{code}")
}

impl ProviderError for Error {
    fn into_io(self) -> io::Error {
        let remedy = self.remedy().and_then(|remedy| {
            JsonValue::from_serializable(
                &serde_json::json!({"kind":remedy.kind(), "target":remedy.target()}),
            )
            .ok()
        });
        io::Error::other(
            KindFailure::new(qualified(self.code()), self.to_string()).with_remedy(remedy),
        )
    }
}

#[cfg(test)]
mod tests;
