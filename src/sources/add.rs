use super::*;
use edit::{Finish, Plan};
use openbindings_context::Context;
use openbindings_invocation::INVOKE_BINDING;
use openbindings_kind_description::{
    CHECK_SOURCE, CheckFailure, CheckResult, CheckSourceRequest, DescriptionLimits,
    SourceCheckerExt, SourceEntry,
};
use std::borrow::Cow;

pub(super) fn run(
    loaded: &Loaded,
    doc: &Document,
    m: &ArgMatches,
    installed: Installed<'_>,
    io: &mut Output,
    warnings: &Warnings,
) -> Result<Status> {
    let key = one(m, "key");
    if crate::native::enabled(m) {
        if key.is_empty() {
            return Err(Error::usage("a source name must be nonempty"));
        }
    } else {
        grammar(loaded, key)?;
    }
    let pull = flag(m, "pull");
    // --pull pulls only from a document that conforms, as ob source pull
    // does, and is refused before anything is read or run.
    if pull
        && !crate::native::enabled(m)
        && let Some(refusal) = unpulled(loaded, one(m, "obi"))
    {
        return Err(refusal);
    }
    // A built-in reader identifies the kind before ob asks for its provider.
    let old = doc.value().get("sources").and_then(|s| s.get(key));
    let from = arg(m, "from")
        .map(|from| from::ingest(m, from, warnings, &crate::installed_kinds::builtins(), old))
        .transpose()?;
    let named = from
        .as_ref()
        .map(|from| from.kind.as_str())
        .or(arg(m, "kind"));
    let asked_about = from.as_ref().and_then(|from| from.asked_about.clone());
    let registry = &installed(named.map(|kind| vec![kind.to_owned()]).as_deref())?;
    let rt = runtime()?;
    let provider = select(m, named, registry, &rt)?;
    if flag(m, "keep-context") && !provider.credentials_stay_bound() {
        return Err(Error::usage(format!(
            "--keep-context requires a kind whose source data cannot redirect a stored credential from its bound destination, such as the built-in OpenAPI kinds; {} context is stored for one exact entry",
            text::visible(provider.kind())
        )).hint("omit --keep-context and supply context for the replacement"));
    }
    let desc = describe(provider, &rt)?;
    let Some(check) = desc.check() else {
        return Err(no_check(provider, &desc, registry, &rt));
    };
    // --pull runs the pull of the provider ob would pull the kind with.
    if pull && (provider.puller().is_none() || desc.pull().is_none()) {
        return Err(pull::unpullable(registry, provider.kind(), key));
    }
    let (data, noted) = match from {
        Some(from) => {
            let schema = desc.source_data();
            match (&schema, &from.data) {
                (Some(schema), Some(data)) => {
                    let prepared = prompt::prepare(provider, schema)?;
                    prompt::validate(provider, &prepared, data, None)?;
                }
                (None, Some(_)) => {
                    return Err(Error::usage(format!(
                        "sources of {} carry no data",
                        text::visible(provider.kind())
                    ))
                    .hint("remove data from the copied source or omit --data"));
                }
                _ => {}
            }
            (
                from.data,
                from.warnings.into_iter().map(description_warning).collect(),
            )
        }
        None => (proposed_data(provider, desc.source_data(), m)?, vec![]),
    };
    // Without --replace or a terminal to confirm at, a source already under
    // the key is replaced by nothing: an identical one is no change, and any
    // other is refused. The same kind and data as given is identical without
    // asking the kind. Otherwise the kind's check says
    // what entry the data stands for (data that fetches a document is
    // stored as the document), and only a check that runs nothing is asked:
    // for one that executes, the refusal comes first, so nothing runs for
    // an entry that will be refused.
    let quiet = old.is_some() && !flag(m, "replace") && !prompt::terminal();
    if let Some(old) = old
        && quiet
    {
        // With --pull, an identical source is still pulled, after its check.
        if !pull
            && old.get("kind").and_then(JsonRef::as_str).as_deref() == Some(provider.kind())
            && context::same(old.get("data"), data.as_ref().map(JsonValue::view))
        {
            let mut result = Finish::new(
                vec![
                    ("replaced", strings([] as [&str; 0])),
                    ("locations", Json::Array(vec![])),
                    ("provider", Json::string(provider.origin())),
                ],
                "no change".into(),
            );
            result.warnings = noted;
            edit::finish(
                "source add",
                loaded,
                m,
                Plan::new(doc),
                result,
                io,
                warnings,
                registry,
            )?;
            return Ok(Status::Done);
        }
        if check.executes() {
            return Err(taken(key));
        }
    }
    if let Some(cause) = rt.block_on(provider.unrouted(CHECK_SOURCE)) {
        return Err(if quiet {
            taken(key)
        } else {
            unrouted(provider, &cause)
        });
    }
    let explicit = context::supplied(m)?;
    let ctx = check_context(m, explicit.clone(), provider, old, data.as_ref(), warnings)?;
    if check.executes() {
        let sentence = check.description().as_str();
        let execution = prompt::Execution {
            provider,
            job: "check",
            source: key,
            sentence: sentence.as_deref().unwrap_or("the check executes"),
        };
        if !prompt::confirmed(&execution, m)? {
            return Err(prompt::unconfirmed());
        }
    }
    let data = data
        .as_ref()
        .map(|data| crate::documents::source_data_layout(doc, key, provider.kind(), data))
        .transpose()?;
    let (checked, acquired) = checked(provider, &rt, data, ctx, m).map_err(|e| {
        // A check that could not say what the data stands for cannot show
        // the entry identical; the key stays taken.
        if quiet && e.status != Status::Cancelled {
            taken(key)
        } else {
            e
        }
    })?;
    let kept = old.and_then(|old| custom_description(old, &checked, provider, registry, &rt, m));
    write_checked(
        loaded,
        doc,
        m,
        Checked {
            source: checked,
            description: kept,
            provider,
            schema: desc.source_data(),
            noted,
            asked_about,
            registry,
            explicit,
        },
        acquired.filter(|_| provider.origin() == "built-in"),
        io,
        warnings,
    )
}
/// A key that breaks the name grammar is refused before anything is asked,
/// fetched or run, where the guard would refuse it after: in a document that
/// meets OBI-04. One that already breaks the rule may take another such key,
/// written with the guard's warning (R3).
fn grammar(loaded: &Loaded, key: &str) -> Result<()> {
    let met = loaded.validation.report().rules.get("OBI-04") == Some(&RuleStatus::Met);
    if !met || openbindings::is_valid_name(key) {
        return Ok(());
    }
    Err(Error::refuse(format!(
        "{} breaks the name grammar (OBI-04); nothing was written",
        json::quoted(key)
    ))
    .hint("supply a nonempty source key"))
}
/// A checked entry, the description an author wrote for the entry it
/// replaces, kept in place of the kind's, and the provider that checked it,
/// with the schema of source data it describes the kind with.
struct Checked<'a> {
    source: SourceEntry,
    description: Option<String>,
    provider: &'a Provider,
    schema: Option<JsonValue>,
    /// What reading a description for --from warns of.
    noted: Vec<Warning>,
    /// As in [`from::Source`].
    asked_about: Option<String>,
    /// The kinds this ob supports, which --pull pulls with.
    registry: &'a Registry,
    /// The --context given, which --pull pulls with too.
    explicit: Option<Context>,
}

fn place(doc: &Document, entry: &str, source: &JsonValue) -> Result<Plan> {
    let mut plan = Plan::new(doc);
    plan.ensure_maps(["sources".into()])?;
    plan.batch(vec![(entry.to_owned(), Some(source.clone()))])?;
    Ok(plan)
}

/// The description of the replaced entry, when the author wrote it: one the
/// kind did not derive from that entry's data. A replace keeps it; a
/// description the kind derived gives way to the one it derives now. ob
/// asks the kind the old entry was read under for the old data's
/// description, quietly and only for a check that runs nothing: the same
/// kind, or for a change of kind the provider this ob has for the old one.
/// When that cannot be told, ob cannot tell the description from one the
/// author wrote, so it keeps it, and the write warns, naming both.
fn custom_description(
    old: JsonRef<'_>,
    checked: &SourceEntry,
    provider: &Provider,
    registry: &Registry,
    rt: &tokio::runtime::Runtime,
    m: &ArgMatches,
) -> Option<String> {
    let written = old.get("description")?.as_str()?;
    let new = checked.value().value().view();
    let derived_now = new.get("description").and_then(JsonRef::as_str);
    if derived_now.as_deref() == Some(&*written) {
        return None;
    }
    let old_kind = old.get("kind").and_then(JsonRef::as_str);
    let same_kind = old_kind.as_deref() == Some(provider.kind());
    let derived_then = if same_kind && context::same(old.get("data"), new.get("data")) {
        Some(derived_now.map(Cow::into_owned))
    } else {
        let deriver = match old_kind.as_deref() {
            _ if same_kind => Some(provider),
            Some(kind) => registry.get(kind),
            None => None,
        };
        deriver.and_then(|deriver| derived(old, deriver, rt, m))
    };
    match derived_then {
        Some(derived) if derived.as_deref() == Some(&*written) => None,
        _ => Some(written.into_owned()),
    }
}
/// The extensions (OpenBindings §12) of the replaced entry, `old`, which
/// are its author's, carried into the entry the kind returned, `source`,
/// where it gives none of the same name; and the names of those it gives
/// another value, whose old value the replacement discards.
fn extensions(old: JsonRef<'_>, source: Document) -> Result<(Document, Vec<String>)> {
    let mut source = source;
    let mut discarded = Vec::new();
    let members = old.members().into_iter().flatten();
    for member in members {
        let Some(name) = member.name.as_str().filter(|name| name.starts_with("x-")) else {
            continue;
        };
        match source.value().get(&name) {
            None => {
                let at = format!("/{}", name.replace('~', "~0").replace('/', "~1"));
                source = source
                    .set(at.as_str(), &member.value.to_owned())
                    .map_err(|e| Error::usage(e.to_string()))?;
            }
            Some(given) if given.to_owned().semantic_eq(&member.value.to_owned()) != Some(true) => {
                discarded.push(name.into_owned());
            }
            Some(_) => {}
        }
    }
    Ok((source, discarded))
}
/// The description the kind derives for an entry's data, asked without a
/// prompt: Some(None) when it derives none, None when it cannot be told.
fn derived(
    old: JsonRef<'_>,
    provider: &Provider,
    rt: &tokio::runtime::Runtime,
    m: &ArgMatches,
) -> Option<Option<String>> {
    let description = describe(provider, rt).ok()?;
    if description.check()?.executes() {
        return None;
    }
    let ctx = if provider.origin() == "built-in" {
        context::load(one(m, "obi"), one(m, "key"), old).ok()?
    } else {
        None
    };
    let request = check_request(
        provider.kind(),
        old.get("data").map(JsonRef::to_owned).as_ref(),
        ctx.as_ref(),
    )
    .ok()?;
    let limits = check_limits(&request);
    let answer = crate::install::answer::Answer::check(provider.origin(), &request, None).ok()?;
    let source = rt
        .block_on(crate::install::answer::run(
            answer,
            provider.descriptor().check_source_with_limits(
                request,
                CancellationToken::new(),
                limits,
            ),
        ))
        .ok()?
        .into_checked()?;
    Some(
        source
            .value()
            .value()
            .view()
            .get("description")
            .and_then(JsonRef::as_str)
            .map(Cow::into_owned),
    )
}
/// What this ob supports a kind for that it cannot check, each operation from
/// the provider ob would use for it: pull from the one `desc` is the
/// description of, and invoke from the one it invokes the kind with, as ob
/// kind attributes them.
fn support(
    registry: &Registry,
    kind: &str,
    desc: &KindDescription,
    rt: &tokio::runtime::Runtime,
) -> Vec<String> {
    let described = registry.get(kind);
    let invokes = registry.for_invoke(kind).is_some_and(|invoker| {
        if described.is_some_and(|p| std::ptr::eq(p, invoker)) {
            return desc.invoke().is_some();
        }
        listed(invoker, rt)
            .is_ok_and(|listing| listing.supports().any(|op| op.eq_str(INVOKE_BINDING)))
    });
    [("pull", desc.pull().is_some()), ("invoke", invokes)]
        .into_iter()
        .filter(|(_, supported)| *supported)
        .map(|(word, _)| word.to_owned())
        .collect()
}

/// The refusal for a kind this ob supports, but whose check it cannot run:
/// adding a source needs the check (draft J13). A delegate answers for itself
/// alone, so its refusal names it. The hint gives the way that needs no check:
/// the entry written in the editor, unchecked, and then ob validate --kinds,
/// which checks its data where it can. Where another provider checks the
/// kind, it is the choice of provider that keeps ob from its check, which ob
/// kind shows.
fn no_check(
    provider: &Provider,
    desc: &KindDescription,
    registry: &Registry,
    rt: &tokio::runtime::Runtime,
) -> Error {
    let kind = provider.kind();
    let shown = text::visible(kind);
    let id = provider.origin();
    let what = if id != "built-in" {
        format!(
            "delegate {}, whose descriptor ob consults for {shown}, does not check it, but adding a source needs the kind's check",
            text::visible(id)
        )
    } else {
        match support(registry, kind, desc, rt).as_slice() {
            [] => format!(
                "adding a source needs the kind's check, which this ob cannot run for {shown}"
            ),
            supported => format!(
                "this ob supports {shown} only for {}, but adding a source needs the kind's check",
                edit::series(supported)
            ),
        }
    };
    let checked = registry
        .iter()
        .filter(|p| p.kind() == kind && p.origin() != id)
        .any(|p| listed(p, rt).is_ok_and(|s| s.supports().any(|op| op.eq_str(CHECK_SOURCE))));
    let refusal = Error::refuse(format!("{what}; nothing was written"));
    if checked {
        refusal.hint(format!("ob kind {} shows why", text::shell(kind)))
    } else {
        refusal.hint("write it in your editor, unchecked; ob validate --kinds checks its data")
    }
}
/// The refusal of a check ob found no way to call the delegate for, which was
/// not called.
fn unrouted(delegate: &Provider, cause: &crate::kinds::Cause) -> Error {
    let id = delegate.origin();
    Error::refuse(format!(
        "delegate {} cannot check {}: {}; nothing was written",
        text::visible(id),
        text::visible(delegate.kind()),
        cause.message()
    ))
    .hint(format!(
        "{}. Give checkSource a binding that uses a built-in invokable kind",
        crate::install::bridge::registration_hint(id)
    ))
}
/// The command that makes this attempt again, as given (STYLE S6): the
/// data inline or as @FILE, as typed, and `'<data>'` for data read from
/// standard input, which cannot be read twice, or `data` in its place; or
/// the description --from read, `'<file>'` for standard input, with its
/// --location, a URL whose query messages hide being `'<url>'`; and each
/// option that decides what the attempt writes. A comparison instead uses
/// --dry-run --pull and repeats any standard input operand.
fn attempt(m: &ArgMatches, kind: &str, data: Option<&str>, compare: bool) -> String {
    let given = match (arg(m, "from"), data) {
        (Some(from), None) => {
            let from = match from {
                "-" if !compare => "'<file>'".into(),
                from if obi::is_url(from) && text::public_url(from) != from => "'<url>'".into(),
                from => text::document_argument(from),
            };
            let location = arg(m, "location")
                .map(|location| {
                    let location = if text::public_url(location) == location {
                        text::shell(location)
                    } else {
                        "'<url>'".into()
                    };
                    format!(" --location {location}")
                })
                .unwrap_or_default();
            let mut given = format!(" --from {from}{location}");
            for file in m.get_many::<String>("resource").into_iter().flatten() {
                given.push_str(" --resource ");
                given.push_str(&text::shell(file));
            }
            given
        }
        _ => {
            let given = arg(m, "data").map(|given| match given {
                "-" if !compare => "'<data>'".into(),
                given => text::shell(given),
            });
            data.map(text::shell)
                .or(given)
                .map(|data| format!(" --data {data}"))
                .unwrap_or_default()
        }
    };
    command(m, Some(kind), &given, compare)
}
/// The attempt again with the description on standard input and `location`
/// as its location: the end of the pipeline that fetches a description
/// behind sign-in with a tool that can sign in.
pub(super) fn piped(m: &ArgMatches, location: &str) -> String {
    with_context(
        command(
            m,
            arg(m, "kind"),
            &format!(" --from - --location {location}"),
            false,
        ),
        m,
    )
}
/// ob source add with `given`, the source's data or where it is read from,
/// and each option that decides what the attempt writes.
fn command(m: &ArgMatches, kind: Option<&str>, given: &str, compare: bool) -> String {
    let mut command = format!(
        "ob source add {} {}",
        if compare {
            text::document_argument(one(m, "obi"))
        } else {
            hint_document(one(m, "obi"))
        },
        text::shell(one(m, "key")),
    );
    if let Some(kind) = kind {
        command.push_str(&format!(" --kind {}", text::shell(kind)));
    }
    command.push_str(given);
    for option in ["replace", "keep-context", "pull", "yes", "dry-run", "check"] {
        if flag(m, option) && !(compare && matches!(option, "pull" | "dry-run" | "check")) {
            command.push_str(&format!(" --{option}"));
        }
    }
    if compare {
        if !flag(m, "replace") {
            command.push_str(" --replace");
        }
        command.push_str(" --dry-run --pull");
    }
    if arg(m, "format").is_some_and(|format| format == "json") {
        command.push_str(" -F json");
    }
    command
}
/// The refusal of an add without a terminal to ask for `option`, with what
/// finishes the job in a script: the kind and any data it takes, and where
/// ob shows what each kind takes.
fn unprompted(option: &str, m: &ArgMatches, kind: Option<&str>) -> Error {
    let (data, qualifier, shows) = match kind {
        Some(kind) => (
            Some("<data>"),
            "",
            format!("ob kind {} shows the data its sources take", text::shell(kind)),
        ),
        None if arg(m, "data").is_none() => (
            None,
            " for a kind whose sources carry no data",
            "ob kind shows the kinds this ob supports and for what. If ob kind '<kind>' shows a source-data schema, add --data '<data>'".to_owned(),
        ),
        None => (
            None,
            "",
            "ob kind shows the kinds this ob supports and for what, and ob kind '<kind>' the data its sources take".to_owned(),
        ),
    };
    let add = with_context(attempt(m, kind.unwrap_or("<kind>"), data, false), m);
    // Name the descriptions that built-in readers accept before the explicit kind.
    if option == "--kind" && arg(m, "data").is_none() {
        let from = with_context(command(m, None, " --from '<file-or-url>'", false), m);
        let mut error = Error::usage("--from or --kind is required without a terminal");
        for reader in crate::installed_kinds::builtins().description_readers(None) {
            error.hints.push(reader.add_hint(&from));
        }
        return error
            .hint(format!("{add} runs without a terminal{qualifier}"))
            .hint(shows);
    }
    Error::usage(format!("{option} is required without a terminal"))
        .hint(format!("{add} runs without a terminal{qualifier}"))
        .hint(shows)
}
fn taken(key: &str) -> Error {
    Error::refuse(format!("source {} already exists", text::visible(key)))
        .hint("give --replace to replace this source")
}
fn proposed_data(
    provider: &Provider,
    schema: Option<JsonValue>,
    m: &ArgMatches,
) -> Result<Option<JsonValue>> {
    Ok(match (schema, arg(m, "data")) {
        (None, None) => None,
        (None, Some(_)) => {
            return Err(Error::usage(
                "this kind's sources carry no data; omit --data",
            ));
        }
        (Some(schema), input) => {
            if input.is_none() && !prompt::terminal() {
                return Err(unprompted("--data", m, Some(provider.kind())));
            }
            let prepared = prompt::prepare(provider, &schema)?;
            let value = match input {
                Some(input) => context::read_value(input, "--data")?,
                None => prompt::data(&schema)?,
            };
            prompt::validate(provider, &prepared, &value, embedding(provider, &value, m))?;
            Some(value)
        }
    })
}
/// The recognising kind's hint for giving this data as a description.
fn embedding(provider: &Provider, data: &JsonValue, m: &ArgMatches) -> Option<String> {
    let recognised = provider
        .description_reader()?
        .recognise(crate::kinds::DescriptionText::Json(data.view()))?;
    let file = arg(m, "data").and_then(|data| data.strip_prefix('@'));
    let from = match (arg(m, "data"), file) {
        (_, Some(file)) => text::document_argument(file),
        (Some("-"), None) => "-".into(),
        _ => "'<file>'".into(),
    };
    let add = with_context(command(m, None, &format!(" --from {from}"), false), m);
    Some(recognised.hint(&add))
}
/// The attempt with the --context it was given, a file for standard input,
/// which the attempt's data or document may need.
pub(super) fn retry(m: &ArgMatches, options: &str) -> String {
    with_context(command(m, None, options, false), m)
}
fn with_context(mut add: String, m: &ArgMatches) -> String {
    match arg(m, "context") {
        Some("-") => add.push_str(&format!(" --context {}", text::shell("@FILE"))),
        Some(context) => add.push_str(&format!(" --context {}", text::shell(context))),
        None => {}
    }
    add
}

fn check_context(
    m: &ArgMatches,
    explicit: Option<Context>,
    provider: &Provider,
    old: Option<JsonRef<'_>>,
    data: Option<&JsonValue>,
    warnings: &Warnings,
) -> Result<Option<Context>> {
    Ok(if provider.origin() != "built-in" {
        if explicit.is_some() {
            warnings.warn(crate::install::bridge::context_unsent(provider.origin()));
        }
        None
    } else if explicit.is_some() {
        explicit
    } else if let Some(old) = old
        && old.get("kind").and_then(JsonRef::as_str).as_deref() == Some(provider.kind())
        && context::same(old.get("data"), data.map(JsonValue::view))
    {
        context::load(one(m, "obi"), one(m, "key"), old)?
    } else {
        None
    })
}

fn write_checked(
    loaded: &Loaded,
    doc: &Document,
    m: &ArgMatches,
    mut checked: Checked<'_>,
    acquired: Option<Context>,
    io: &mut Output,
    warnings: &Warnings,
) -> Result<Status> {
    let path = one(m, "obi");
    let key = one(m, "key");
    let old = doc
        .value()
        .get("sources")
        .and_then(|sources| sources.get(key));
    let mut source =
        crate::document_limits::document(checked.source.value().value().text().as_bytes())
            .map_err(|e| Error::usage(e.to_string()))?;
    if source.value().get("x-ob-pull").is_some() {
        source = source
            .remove("/x-ob-pull")
            .map_err(|e| Error::usage(e.to_string()))?;
    }
    if let Some(desc) = checked.description.as_deref() {
        source = source
            .set("/description", &string(desc)?)
            .map_err(|e| Error::usage(e.to_string()))?;
    }
    // A refresh keeps what the author added beside the kind's fields, as it
    // keeps a description the author wrote.
    let mut discarded = Vec::new();
    if let Some(old) = old {
        (source, discarded) = extensions(old, source)?;
    }
    let identical = old.is_some_and(|old| old.to_owned().semantic_eq(source.value()) == Some(true));
    if !identical && old.is_some() && !flag(m, "replace") {
        match prompt::consent(
            &format!("Replace source {}?", text::visible(key)),
            "give --replace to replace this source",
        ) {
            Ok(true) => {}
            Ok(false) => return Err(taken(key)),
            Err(error) => return Err(error.coded("")),
        }
    }
    let entry = label("sources", key);
    let plan = place(doc, &entry, source.value())?;
    let verb = if old.is_none() {
        crate::output::ADD
    } else {
        crate::output::REPLACE
    };
    let (keys, written) = if identical {
        (vec![], vec![])
    } else {
        (vec![key], vec![entry])
    };
    let mut result = Finish::new(
        vec![
            (verb.1, strings(keys)),
            ("locations", edit::locations(&plan.doc, &written)?),
            ("provider", Json::string(checked.provider.origin())),
        ],
        if identical {
            "no change".into()
        } else {
            let tense = crate::output::Tense::of(preview(m));
            summary(
                &tense.verb(verb),
                key,
                source.value().view(),
                checked.provider,
            )
        },
    );
    if !identical && let Some(old) = old {
        let verb = crate::output::Tense::of(preview(m)).verb(("change", "changed"));
        let prior_kind = old.get("kind").and_then(JsonRef::as_str);
        let prior = prior_kind.as_deref();
        if let Some(prior) = prior.filter(|kind| *kind != checked.provider.kind()) {
            result.summary_details.push(format!(
                "kind {verb} from {} to {}",
                text::visible(prior),
                text::visible(checked.provider.kind())
            ));
        }
        if let Some(reader) = checked.provider.description_reader()
            && prior
                .and_then(|kind| checked.registry.get(kind))
                .and_then(Provider::description_reader)
                .is_some_and(|prior| std::rc::Rc::ptr_eq(reader, prior))
            && let Some(old) = old.get("data")
            && let Some(new) = source.value().get("data")
            && !context::same(Some(old), Some(new))
        {
            result
                .summary_details
                .extend(reader.replacement_note(old, new, &verb));
        }
        if !result.summary_details.is_empty() {
            result
                .fields
                .push(("replacementNotes", strings(&result.summary_details)));
        }
    }
    if !identical
        && old.is_some()
        && arg(m, "from").is_none()
        && let Some(reader) = checked.provider.description_reader()
        && let Some(data) = source.value().get("data")
    {
        checked.noted.extend(
            reader
                .missing_resources(data, &SourceCommands::new(one(m, "obi"), key))
                .into_iter()
                .map(description_warning),
        );
    }
    // What will affect calls, which reading a description found, whatever
    // the add writes.
    result.warnings.append(&mut checked.noted);
    if let Some(about) = &checked.asked_about {
        let tense = crate::output::Tense::of(preview(m));
        let [before, after] = [doc, &plan.doc].map(|doc| doc.value().view());
        let brought = crate::programs::brought(path, about, before, after, tense);
        result.warnings.extend(brought);
    }
    // Kind data is outside conformance, and the Kind Descriptor does not
    // promise that what a check returns satisfies the schema the same
    // provider gives, so what it rejects gets a warning, never a refusal.
    if !identical
        && let Some(schema) = checked.schema
        && let Ok(schema) = crate::kind_data::prepare(schema)
    {
        result.warnings.extend(rejected_data(
            &plan.doc,
            loaded,
            m,
            &format!("sources/{key}"),
            checked.provider.kind(),
            &schema,
            "source add",
        ));
    }
    // A replaced entry may no longer hold what its bindings name, such as a
    // path a newer description dropped: each is checked as ob validate
    // --kinds checks it. For one that names no format, the description may
    // now establish another one or leave the body's format open, required
    // or optional, which passes that check.
    if !identical && let Some(old) = old {
        let proof = if crate::native::enabled(m) {
            super::pull::by_value(&plan.doc).ok()
        } else {
            plan.doc.validate().ok().and_then(|v| v.conformant())
        };
        if let Some(proof) = &proof {
            result
                .warnings
                .extend(unbound(proof, &plan.doc, loaded, m, key, checked.provider));
            result.warnings.extend(
                format_changes(
                    proof,
                    loaded,
                    m,
                    key,
                    old,
                    checked.provider,
                    checked.registry,
                )
                .into_iter()
                .flatten(),
            );
        }
    }
    // An extension the kind's entry gives another value replaces the
    // author's, which the replacement discards: said, never silent.
    if !identical && !discarded.is_empty() {
        let fields = discarded
            .iter()
            .map(|name| text::visible(name).into_owned());
        let fields: Vec<String> = fields.collect();
        let would = if preview(m) { "would take" } else { "takes" };
        result.warnings.push(
            Warning::new(format!(
                "source {} {would} the {} {} gives in place of its own, which {} not kept",
                text::visible(key),
                text::series(&fields, "and"),
                text::visible(checked.provider.kind()),
                if fields.len() == 1 { "is" } else { "are" }
            ))
            .hints(vec![
                "copy the original extension values if you need to retain them".into(),
            ]),
        );
    }
    // A kept description that differs from the one the kind derives now may
    // be the author's or the kind's from earlier data, such as a version a
    // live description has since moved past: ob cannot tell the two apart,
    // so it keeps it and says so, naming both (choice 79).
    if let Some(kept) = checked.description.as_deref()
        && let Some(now) = checked
            .source
            .value()
            .value()
            .view()
            .get("description")
            .and_then(JsonRef::as_str)
    {
        let keeps = if preview(m) { "would keep" } else { "keeps" };
        result.warnings.push(
            Warning::new(format!(
                "source {} {keeps} its description {}, though {} now derives {}",
                text::visible(key),
                json::quoted(kept),
                text::visible(checked.provider.kind()),
                json::quoted(&now)
            ))
            .hints(vec![format!(
                "to take the kind's, remove the description of source {} in your editor and run the add again",
                text::visible(key)
            )]),
        );
    }
    // Context is stored for an exact entry, so a replaced entry's goes with
    // it, unless it is kept for the new one (Decision 3).
    let mut kept_context = None;
    if let Some(o) = old
        && (!context::same(o.get("data"), source.value().get("data"))
            || !context::same(o.get("kind"), source.value().get("kind")))
    {
        let same_kind = context::same(o.get("kind"), source.value().get("kind"))
            && checked.provider.credentials_stay_bound();
        let dry = preview(m);
        if flag(m, "keep-context")
            && !same_kind
            && path != "-"
            && matches!(context::load(path, key, o), Ok(Some(_)))
        {
            // --keep-context keeps context for one kind's entries only: a
            // kind reads its context by its own definition. Said, never
            // set aside in silence.
            let goes = if dry {
                "would be removed"
            } else {
                "is removed"
            };
            result.warnings.push(
                Warning::new(format!(
                    "--keep-context keeps context only for a source whose kind stays the same, and source {} changes from {} to {}, so its stored context {goes}",
                    text::visible(key),
                    text::visible(o.get("kind").and_then(JsonRef::as_str).as_deref().unwrap_or_default()),
                    text::visible(checked.provider.kind()),
                ))
                .hints(vec![format!(
                    "ob context set {} {} - stores context for the new entry",
                    hint_document(path),
                    text::shell(key)
                )]),
            );
        } else if same_kind && !flag(m, "keep-context") {
            result.keeps = Some(
                "--keep-context keeps a replaced source's stored context for its new entry".into(),
            );
        }
        match kept(
            m,
            key,
            (o, source.value().view()),
            doc,
            checked.provider,
            same_kind,
        )? {
            Some(Kept {
                goes_on,
                left,
                renewal,
                scopes,
            }) => {
                let whole = left.is_empty() && !renewal;
                for (credential, why) in left {
                    let source = text::visible(key);
                    let what = match (credential, &goes_on) {
                        (Some(one), _) => {
                            format!("the stored credential {one} of source {source} is")
                        }
                        (None, Some(_)) => {
                            format!("each credential stored for source {source} is")
                        }
                        (None, None) => format!("the context stored for source {source} is"),
                    };
                    result
                        .warnings
                        .push(Warning::new(format!("{what} not kept: {why}")).hints(vec![
                            format!(
                                "ob context set {} {} - stores context for the new entry",
                                hint_document(path),
                                text::shell(key)
                            ),
                        ]));
                }
                let scopes = scopes.into_iter().map(Warning::new);
                result.warnings.extend(scopes);
                if goes_on.is_some() && renewal {
                    result.warnings.push(Warning::new(format!(
                        "the renewal token stored for source {} is not kept: it is only for the entry it was given for",
                        text::visible(key)
                    )));
                }
                if let Some((record, keep)) = goes_on {
                    let dry = preview(m);
                    result.fields.push(("contextKept", Json::Bool(true)));
                    result.summary.push_str(match (dry, whole) {
                        (true, true) => "; would keep its stored context",
                        (true, false) => "; would keep a part of its stored context",
                        (false, true) => "; kept its stored context",
                        (false, false) => "; kept a part of its stored context",
                    });
                    // What is kept is stored again under the new entry's digest;
                    // a dry run moves nothing.
                    result.kept.push((key.into(), keep));
                    if let Some(check) = source.value().get("data").and_then(|data| {
                        checked
                            .provider
                            .description_reader()?
                            .kept_context_check(o.get("data")?, data)
                    }) {
                        kept_context_warnings(&mut result, path, key, doc, &record, check);
                    }
                    kept_context = Some(record.context);
                } else {
                    result.forgotten.push(key.into());
                }
            }
            None => result.forgotten.push(key.into()),
        }
    }
    // The pull reads the new entry with the context --context gave, or the
    // context the add acquired for it now, or the context it kept; without
    // any, what is stored for the entry.
    let pulling = checked
        .explicit
        .take()
        .or_else(|| acquired.clone())
        .or_else(|| kept_context.clone());
    if acquired.is_some()
        && path != "-"
        && !preview(m)
        && prompt::yes(
            &format!(
                "Store this for {} in {}?",
                text::visible(key),
                context::destination(path, key, source.value().view())?
            ),
            crate::service::prompt::CONTEXT_HINT,
        )?
    {
        result.stored.extend(acquired.map(|c| (key.into(), c)));
    }
    // The document gains a source and nothing it offers: one hint names the
    // next step (STYLE S6, the next-step policy every add follows), unless
    // --pull pulls it in the same write (Decision 8) or its kind has no pull.
    if !identical && !flag(m, "pull") && checked.provider.puller().is_some() {
        result.hints.push(format!(
            "ob source pull {} {} pulls in what it offers",
            hint_document(path),
            text::shell(key)
        ));
    }
    if !flag(m, "pull") {
        let status = if flag(m, "check") && plan.changed() {
            Status::No
        } else {
            Status::Done
        };
        edit::finish(
            "source add",
            loaded,
            m,
            plan,
            result,
            io,
            warnings,
            checked.registry,
        )?;
        return Ok(status);
    }
    let pull::AfterAdd {
        plan,
        rendered,
        report,
        summary,
        warnings: noted,
        hints,
        status,
    } = pull::after_add(
        loaded,
        plan,
        key,
        pulling.as_ref(),
        kept_context.as_ref(),
        m,
        checked.registry,
        warnings,
        &mut result,
    )?;
    result.fields.push(("pull", report));
    result.summary = format!("{}; pull: {summary}", result.summary);
    result.warnings.extend(noted);
    // The pull's report, then the add's summary, warnings and hints, as
    // ob source pull orders its own (STYLE S2).
    let mut edit = Output::default();
    edit::finish(
        "source add",
        loaded,
        m,
        plan,
        result,
        &mut edit,
        warnings,
        checked.registry,
    )?;
    io.append_edit(rendered, edit, m);
    hints.write(io)?;
    Ok(status)
}
fn description_warning(mut note: crate::kinds::SourceNote) -> Warning {
    if !note.details.windows(2).any(|pair| pair[0] == pair[1]) {
        return Warning::from(note).capped();
    }
    // The reader supplies one label per resource. Equal labels can hide
    // different values and must consume their full count in the text cap.
    let shown = text::resource_lines(
        &note.details,
        Some((crate::output::SHOWN, "; -F json lists them all")),
    );
    note.details = text::resource_lines(&note.details, None);
    Warning::from(note).with_text_details(shown)
}

/// The warning for the bindings of source `key` that fail its kind's check
/// against the entry the add writes into `written`, such as one whose path
/// the new description no longer has: the check ob validate --kinds runs,
/// each binding a line in its finding form, located in the document the
/// add writes, as a rejected entry's data is, as many as text shows, since
/// a description whose paths all moved fails every one. A call through
/// such a binding is refused. None when every one passes. `doc` is
/// `written` as it conforms, and the caller warns of nothing for a document
/// that does not conform, which the add then refuses.
fn unbound(
    doc: &openbindings::ConformantDocument,
    written: &Document,
    loaded: &Loaded,
    m: &ArgMatches,
    key: &str,
    provider: &Provider,
) -> Option<Warning> {
    let dry = preview(m);
    let location = written
        .value()
        .get("sources")?
        .get(key)?
        .at("/data/location")
        .and_then(JsonRef::as_str);
    let mut failing = Vec::new();
    let mut hints = Vec::new();
    let mut binding_data = 0;
    for (binding, entry) in entries(written.value().view(), "bindings") {
        if entry.get("source").and_then(JsonRef::as_str).as_deref() != Some(key) {
            continue;
        }
        let problem = match provider.check_binding(doc, binding) {
            crate::kinds::BindingCheck::Problem(problem) => problem,
            crate::kinds::BindingCheck::Uncallable(crate::kinds::Uncallable {
                problem: Some(problem),
                ..
            }) => problem,
            _ => continue,
        };
        if let Some(remedy) = problem.source_remedy() {
            let place = findings::source_place(remedy);
            failing.push(format!(
                "binding {}: {} (at {place})",
                text::visible(binding),
                text::visible(problem.message()),
            ));
            let step = if remedy.kind == "resource" {
                "obtain a bundled description with the files ob needs"
            } else {
                "correct the source description"
            };
            let replace =
                SourceCommands::new(one(m, "obi"), key).replace_from_file(location.as_deref());
            let hint = format!("{step}, then replace the source with {replace}");
            if !hints.contains(&hint) {
                hints.push(hint);
            }
            continue;
        }
        if problem
            .remedy()
            .is_some_and(|remedy| remedy.kind == "bindingData")
        {
            binding_data += 1;
        }
        let data = entry.get("data");
        let node = problem
            .at()
            .parse::<openbindings::Pointer>()
            .ok()
            .and_then(|at| data?.at_pointer(&at))
            .or(data)
            .unwrap_or(entry);
        let place = findings::Place::new(&written.as_bytes(), &node.location());
        let pointer = place.pointer.as_ref().map_or_else(|| "/".into(), text::at);
        // No document holds the lines of a dry run's result.
        let within = if dry {
            String::new()
        } else {
            format!(
                "{}:{}:{}: ",
                text::name(&loaded.name),
                place.line,
                place.column
            )
        };
        failing.push(format!(
            "{within}binding {}: {} (at {pointer})",
            text::visible(binding),
            text::visible(problem.message())
        ));
    }
    if failing.is_empty() {
        return None;
    }
    if dry && !flag(m, "pull") {
        let mut command = attempt(m, provider.kind(), None, true);
        if let Some(context) = arg(m, "context") {
            command.push_str(&format!(" --context {}", text::shell(context)));
        }
        hints.push(format!("compare the proposed replacement with {command}"));
    } else if !dry && (binding_data > 0 || hints.is_empty()) {
        let command = format!(
            "ob source pull {} {} --check",
            hint_document(one(m, "obi")),
            text::shell(key)
        );
        let step = if binding_data == failing.len() {
            " and update the listed bindings"
        } else if binding_data > 0 {
            " and update the bindings with binding data findings"
        } else {
            ""
        };
        hints.push(format!("check the replacement with {command}{step}"));
    }
    let mut warning = Warning::new(format!(
        "the source add {} {} of source {} failing {}'s check, so a call through {} is refused",
        if dry { "would leave" } else { "left" },
        crate::documents::count(failing.len(), "binding"),
        text::visible(key),
        text::visible(provider.kind()),
        if failing.len() == 1 { "it" } else { "one" },
    ))
    .capped();
    for line in failing {
        warning.detail(line);
    }
    Some(warning.hints(hints))
}

/// The warnings for the bindings of source `key` that name no request body
/// format and whose format the description establishes changes under the
/// entry the add writes, as when a PATCH body's sole declared type moves
/// from JSON Merge Patch to JSON Patch, or gains a second type that leaves
/// the format of a required or optional body open. The kind's binding check
/// still passes such a binding, so [unbound] does not name it. The old
/// entry, from the loaded document, is compared only when the kind that
/// read it reads the new one too. When the kind cannot read
/// either entry in full, a warning says the formats went uncompared, and
/// no binding is read on its own instead. The bindings' data stays as
/// written.
fn format_changes(
    written: &openbindings::ConformantDocument,
    loaded: &Loaded,
    m: &ArgMatches,
    key: &str,
    old: JsonRef<'_>,
    provider: &Provider,
    registry: &Registry,
) -> Option<Vec<Warning>> {
    let member = provider.format_member()?;
    let reader = provider.description_reader()?;
    let prior = old.get("kind").and_then(JsonRef::as_str);
    let prior = registry.get(prior.as_deref()?)?.description_reader()?;
    if !std::rc::Rc::ptr_eq(reader, prior) {
        return None;
    }
    let before = if crate::native::enabled(m) {
        super::pull::by_value(loaded.validation.document()?).ok()?
    } else {
        loaded.validation.conformant()?
    };
    let changes = provider.format_changes(&before, written, key);
    let mut warnings = Vec::new();
    if !changes.changed.is_empty() {
        let n = changes.changed.len();
        let mut warning = Warning::new(format!(
            "the source add {} the request body format of {} of source {}, which {} no {member}",
            if preview(m) {
                "would change"
            } else {
                "changed"
            },
            crate::documents::count(n, "binding"),
            text::visible(key),
            if n == 1 { "names" } else { "name" },
        ))
        .capped();
        for change in &changes.changed {
            let now = match &change.now {
                Some(now) => text::visible(now).into_owned(),
                None => "no single format".into(),
            };
            warning.detail(format!(
                "binding {} from {} to {now}",
                text::visible(&change.binding),
                text::visible(&change.was),
            ));
        }
        warnings.push(warning.hints(vec![format!(
            "set the {member} of a listed binding to the format the service expects"
        )]));
    }
    if changes.uncompared {
        warnings.push(
            Warning::new(format!(
                "the source add could not compare the request body format of bindings of source {} that name no {member}, since the kind could not read the old or new description in full",
                text::visible(key),
            ))
            .hints(vec![format!(
                "set the {member} of each such binding to the format the service expects"
            )]),
        );
    }
    Some(warnings)
}
/// Check the source context and each stored choice against its operation targets.
fn kept_context_warnings(
    result: &mut Finish,
    path: &str,
    key: &str,
    doc: &Document,
    record: &crate::service::store::Found,
    check: crate::kinds::KeptContextCheck<'_>,
) {
    let mut targets = std::collections::BTreeMap::<Cow<'_, str>, Vec<JsonRef<'_>>>::new();
    if let Some(bindings) = doc.value().get("bindings").and_then(|v| v.members()) {
        for binding in bindings.map(|m| m.value) {
            if binding.get("source").and_then(JsonRef::as_str).as_deref() == Some(key)
                && let Some(op) = binding.get("operation").and_then(JsonRef::as_str)
                && let Some(data) = binding.get("data")
            {
                targets.entry(op).or_default().push(data);
            }
        }
    }
    let mut notes = Vec::new();
    let mut warn = |messages: Vec<String>, select: &str, note: String| {
        if messages.is_empty() {
            return;
        }
        let hint = format!(
            "ob context set {} {}{select} - {note}",
            hint_document(path),
            text::shell(key),
        );
        let mut messages = messages.into_iter().peekable();
        while let Some(message) = messages.next() {
            notes.push(Json::Object(vec![
                ("message", Json::string(&message)),
                ("hint", Json::string(&hint)),
            ]));
            let mut warning = Warning::new(message);
            if messages.peek().is_none() {
                warning = warning.hints(vec![hint.clone()]);
            }
            result.warnings.push(warning);
        }
    };
    // One that calls did the same with before is no change.
    let check = |context: JsonRef<'_>, targets: Option<[&[JsonRef<'_>]; 2]>, own: bool| {
        let asked = crate::kinds::KeptContext {
            contexts: [context; 2],
            targets,
            own,
        };
        (check(asked).into_iter())
            .filter(|one| one.before)
            .map(|one| one.said)
            .collect::<Vec<_>>()
    };
    let context = record.context.value().value().view();
    let of_all = check(context, None, false);
    // One that some operation still offers can be lost to another.
    let mut of_some = std::collections::BTreeMap::<String, Vec<&str>>::new();
    if of_all.is_empty() {
        for (op, bindings) in &targets {
            if !record.choices.contains_key(&**op) {
                for said in check(context, Some([bindings; 2]), false) {
                    of_some.entry(said).or_default().push(op);
                }
            }
        }
    }
    warn(of_all, "", context::replacement_note(context).to_string());
    for (said, operations) in of_some {
        let (first, more) = crate::output::shown_items(&operations);
        let mut names: Vec<_> = first.iter().map(|name| text::excerpt(name)).collect();
        if more > 0 {
            names.push(format!("{} more", text::grouped(more)));
        }
        let first = text::excerpt(operations[0]);
        let others = match operations.len() - 1 {
            0 => String::new(),
            1 => format!(". {} needs one too", text::excerpt(operations[1])),
            more => format!(". The other {} need one too", text::grouped(more)),
        };
        warn(
            vec![format!("{said}: {}", text::series(&names, "and"))],
            &format!(" --operation {}", text::shell(operations[0])),
            format!("stores another choice for operation {first}{others}"),
        );
    }
    for (op, bindings) in &targets {
        let Some(choice) = record.choices.get(&**op) else {
            continue;
        };
        let context = choice.value().value().view();
        warn(
            check(context, Some([bindings; 2]), true),
            &format!(" --operation {}", text::shell(op)),
            context::replacement_note(context).to_string(),
        );
    }
    if !notes.is_empty() {
        result
            .fields
            .push(("keptContextWarnings", Json::Array(notes)));
    }
}

/// What a new entry keeps of the record of the one it replaces.
struct Kept {
    /// What is left of it, and which places that is. None where nothing is.
    goes_on: Option<(crate::service::store::Found, crate::service::carry::Keep)>,
    /// The credentials that are not kept, or none for all of it, and why.
    left: Vec<(Option<String>, String)>,
    /// Whether there was a renewal token, which stays behind in any case.
    renewal: bool,
    /// Of those that are kept, each whose calls need other scopes, in words.
    scopes: Vec<String>,
}

/// What the replacement of a source by one of the same kind keeps of its stored
/// context (Decision 3): with --keep-context, or when the answer at a terminal
/// is yes. A dry run asks nothing, and without either the record is not read,
/// as before. Each credential is checked by the rule that an update of a
/// registered interface has ([crate::service::carry]), against all that the source
/// describes, since a later pull can bind any of it. A record
/// ob cannot read refuses the add when --keep-context asked to keep it, so
/// nothing is written or removed; asked at a terminal, it is not kept, and
/// removing it says why.
fn kept(
    m: &ArgMatches,
    key: &str,
    (old, new): (JsonRef<'_>, JsonRef<'_>),
    doc: &Document,
    provider: &Provider,
    same_kind: bool,
) -> Result<Option<Kept>> {
    use crate::service::carry::{Passage, Side, Stored, left};
    let path = one(m, "obi");
    let flagged = flag(m, "keep-context");
    let asked = !preview(m) && prompt::terminal();
    if !same_kind || path == "-" || !(flagged || asked) {
        return Ok(None);
    }
    let record = match context::record(path, key, old) {
        Ok(Some(record)) => record,
        Ok(None) => return Ok(None),
        Err(e) if flagged => return Err(e),
        Err(_) => return Ok(None),
    };
    let stored = Stored::read(Some(provider), &record, old.get("data"));
    // An operation's own choice stays with it while a binding of it is here.
    let bindings = doc.value().get("bindings").and_then(|v| v.members());
    let text_of =
        |binding: JsonRef<'_>, member: &str| Some(binding.get(member)?.as_str()?.into_owned());
    let follows = (bindings.into_iter().flatten())
        .filter(|binding| text_of(binding.value, "source").as_deref() == Some(key))
        .filter_map(|binding| text_of(binding.value, "operation"))
        .map(|operation| (operation.clone(), Some(operation)))
        .collect();
    let reach = [old, new].map(|source| provider.reach(source.get("data"), None));
    let [was, is] = [(old, &reach[0]), (new, &reach[1])].map(|(source, reach)| Side {
        kind: provider.kind(),
        data: source.get("data"),
        reach,
    });
    let mut passage = Passage::new(was, Some(is), follows);
    // A renewal stays bound to the entry it was given for.
    passage.renews = false;
    let credentials = passage.credentials(&stored);
    let going = credentials.iter().filter(|one| one.not.is_none());
    let scopes = match passage.fate.goes_on() {
        true => passage.scopes(going.map(|one| &*one.name)),
        false => vec![],
    };
    let alike = text::Alike::logins(credentials.iter().map(|one| one.name.as_str()));
    let scopes: Vec<_> = scopes.iter().map(|one| one.said(key, &alike)).collect();
    let left = left(passage.fate, Some(&stored), &credentials);
    let renewal = !stored.renews.is_empty();
    let Some(keep) = passage.keep(&stored) else {
        return Ok(Some(Kept {
            goes_on: None,
            left,
            renewal,
            scopes: vec![],
        }));
    };
    let yes = flagged
        || prompt::yes(
            &format!(
                "Keep the context stored for source {} for the new entry?",
                text::visible(key)
            ),
            "give --keep-context to keep the stored context for the new entry",
        )?;
    Ok(match yes {
        true => Some(Kept {
            goes_on: Some((keep.of(&record)?, keep)),
            left,
            renewal,
            scopes,
        }),
        false => None,
    })
}
/// What the add wrote, in one line: the entry's kind, description and size,
/// and the delegate that checked it, if one did.
fn summary(verb: &str, key: &str, source: JsonRef<'_>, provider: &Provider) -> String {
    let mut parts = vec![
        text::visible(
            source
                .get("kind")
                .and_then(JsonRef::as_str)
                .as_deref()
                .unwrap_or_default(),
        )
        .into_owned(),
    ];
    if let Some(desc) = source.get("description").and_then(JsonRef::as_str) {
        parts.push(text::visible(&desc).into_owned());
    }
    if let Some(data) = source.get("data") {
        let size = data.text().len();
        parts.push(if size >= 1000 {
            format!("{} KB", (size + 500) / 1000)
        } else {
            format!("{size} bytes")
        });
    }
    let id = provider.origin();
    if id != "built-in" {
        parts.push(format!("checked by delegate {}", text::visible(id)));
    }
    format!(
        "{verb} source {} ({})",
        text::visible(key),
        parts.join(", ")
    )
}
fn select<'a>(
    m: &ArgMatches,
    named: Option<&str>,
    registry: &'a Registry,
    rt: &tokio::runtime::Runtime,
) -> Result<&'a Provider> {
    if let Some(kind) = named {
        return registry.get(kind).ok_or_else(|| {
            // A delegate that could not be asked may know the kind.
            let unasked = unestablished(registry, kind, "check");
            let close = crate::names::close_kinds(kind, registry.iter().map(Provider::kind));
            let way = match &unasked {
                Some(_) => Some(SHOWS_REGISTRATIONS),
                None if !close.is_empty() => None,
                None => {
                    Some("write the entry in your editor, unchecked; this ob cannot check its data")
                }
            };
            let mut e = Error::refuse(match unasked {
                Some(cause) => format!("{cause}, so nothing was written"),
                None => format!(
                    "this ob supports no kind named {}; nothing was written",
                    json::quoted(kind)
                ),
            });
            e.hints.extend(
                close
                    .into_iter()
                    .map(|name| format!("did you mean {}?", text::visible(name))),
            );
            e.hints.extend(way.map(str::to_owned));
            e
        });
    }
    if !prompt::terminal() {
        return Err(unprompted("--kind", m, None));
    }
    let mut providers = Vec::new();
    for p in registry.iter() {
        if listed(p, rt)?
            .supports()
            .any(|op| op.eq_str(openbindings_kind_description::CHECK_SOURCE))
        {
            providers.push(p);
        }
    }
    if providers.is_empty() {
        return Err(Error::refuse("this ob supports no kinds for check").hint(SHOWS_KINDS));
    }
    let names = providers.iter().map(|p| p.kind()).collect::<Vec<_>>();
    Ok(providers[prompt::choose(&names, "Choose a kind:")?])
}
fn checked(
    provider: &Provider,
    rt: &tokio::runtime::Runtime,
    data: Option<JsonValue>,
    context: Option<Context>,
    m: &ArgMatches,
) -> Result<(SourceEntry, Option<Context>)> {
    let kind = provider.kind();
    let key = one(m, "key");
    let call = |ctx: Option<Context>, prompted: bool| -> Result<_> {
        let request = check_request(kind, data.as_ref(), ctx.as_ref())?;
        let limits = check_limits(&request);
        let answer = crate::install::answer::Answer::check(
            provider.origin(),
            &request,
            ctx.as_ref().filter(|_| prompted),
        )
        .map_err(|e| Error::refuse(e.to_string()))?;
        Ok((
            rt.block_on(crate::install::answer::run(
                answer,
                provider.descriptor().check_source_with_limits(
                    request,
                    CancellationToken::new(),
                    limits,
                ),
            )),
            limits,
        ))
    };
    let failure = format!("{} could not check the source", text::visible(kind));
    // An answer that is not what checkSource returns (choice 73).
    let unusable =
        |why: &str| super::unusable(&failure, provider, CHECK_SOURCE, "check result", why);
    let (mut result, mut limits) = call(context, false)?;
    let mut acquired = None;
    loop {
        match result {
            Ok(CheckResult::Checked(source)) => return Ok((source, acquired)),
            Ok(CheckResult::Challenge(c)) => {
                let hint = if provider.origin() == "built-in" {
                    format!(
                        "to supply context for this attempt:\n    {} --context {}",
                        attempt(m, kind, None, false),
                        text::shell("@FILE")
                    )
                } else {
                    format!(
                        "configure context on delegate {}",
                        text::visible(provider.origin())
                    )
                };
                let ctx = prompt::challenge(c.challenge(), provider, key, hint)?;
                (result, limits) = call(Some(ctx.clone()), true)?;
                acquired = Some(ctx);
            }
            Err(KindError::Cancelled | KindError::Provider(CheckFailure::Cancelled)) => {
                return Err(Error::cancelled(
                    provider.kind(),
                    &format!("the check of source {}", text::visible(key)),
                ));
            }
            // The kind's words follow ob's sentence after a colon, and its
            // code closes the line (STYLE S4).
            Ok(CheckResult::Rejected(r)) => {
                let message = r.message();
                let details = r.data();
                let code = r
                    .code()
                    .as_str()
                    .map_or_else(|| "rejected".to_owned(), Cow::into_owned);
                let message = message.as_str().unwrap_or_default();
                let hints = SourceCommands {
                    attempt: Some(m),
                    ..SourceCommands::new(one(m, "obi"), key)
                };
                let explained = provider.explain_finding(
                    SourceFinding::Check {
                        code: &code,
                        message: &message,
                        remedy: details.as_ref().and_then(|d| d.get("remedy")),
                    },
                    data.as_ref().map(JsonValue::view),
                    &hints,
                );
                let reason = explained.sentence.as_deref().unwrap_or(&message);
                let reason = if reason.trim().is_empty() {
                    String::new()
                } else {
                    format!(": {}", text::visible(reason))
                };
                let mut error = Error::usage(format!(
                    "{} rejected the source{reason}",
                    text::visible(kind)
                ))
                .coded(code);
                error.hints.extend(explained.hints);
                if error.hints.is_empty() {
                    error.hints.push(format!(
                        "ask the provider for {} which source entry to supply",
                        text::visible(kind)
                    ));
                }
                return Err(error);
            }
            Err(KindError::Provider(CheckFailure::Operational(e))) => {
                let explained = provider.explain_finding(
                    SourceFinding::Check {
                        code: crate::kinds::kind_code(&e).unwrap_or_default(),
                        message: &e.to_string(),
                        remedy: crate::kinds::kind_remedy(&e),
                    },
                    data.as_ref().map(JsonValue::view),
                    &SourceCommands {
                        attempt: Some(m),
                        ..SourceCommands::new(one(m, "obi"), key)
                    },
                );
                let mut error = failed(failure, &e, provider, CHECK_SOURCE);
                if !explained.hints.is_empty() {
                    error.hints = explained.hints;
                }
                return Err(error);
            }
            Err(KindError::KindMismatch) => {
                return Err(unusable("names another kind"));
            }
            Err(KindError::LimitExceeded(resource)) => {
                use crate::install::bridge::{description_bound, description_bound_step};
                let cause = description_bound(resource, limits);
                let mut error = if resource == "request-bytes" {
                    Error::usage(format!("{failure}: ob's request {cause}"))
                } else {
                    unusable(&cause)
                };
                error.hints = vec![description_bound_step(resource, provider.origin())];
                return Err(error);
            }
            _ => return Err(unusable("is not a check result ob can use")),
        }
    }
}

fn check_limits(request: &CheckSourceRequest) -> DescriptionLimits {
    let mut limits = DescriptionLimits::default();
    limits.max_response_bytes = crate::document_limits::BYTES;
    limits.max_request_bytes =
        crate::document_limits::BYTES.max(request.value().value().text().len());
    limits
}

fn check_request(
    kind: &str,
    data: Option<&JsonValue>,
    context: Option<&Context>,
) -> Result<CheckSourceRequest> {
    // The kind receives the final spelling of the proposed data. It can shrink
    // that data before returning the checked entry. Bound the check envelope
    // by the admitted data and context plus the document allowance.
    let mut limits = crate::document_limits::json();
    if let Some(data) = data {
        limits.max_bytes = limits.max_bytes.max(data.text().len());
    }
    if let Some(context) = context {
        limits.max_bytes = limits
            .max_bytes
            .saturating_add(context.value().value().text().len());
        limits.max_nodes = limits
            .max_nodes
            .saturating_add(openbindings::JsonLimits::default().max_nodes);
    }
    limits.max_bytes = limits
        .max_bytes
        .saturating_add(json::quoted(kind).len())
        .saturating_add(32);
    limits.max_depth = limits.max_depth.saturating_add(1);
    limits.max_nodes = limits.max_nodes.saturating_add(5);
    CheckSourceRequest::new_with_limits(kind, data.cloned(), context.cloned(), limits)
        .map_err(|e| Error::usage(e.to_string()))
}

#[cfg(test)]
#[test]
fn a_builtin_without_a_source_check_offers_an_editor_and_validation() {
    let registry = Registry::default();
    let provider = Provider::new(
        "fixture.kind",
        "built-in",
        std::rc::Rc::new(crate::install_fake::Local::default()),
    );
    let description = KindDescription::from_json(
        JsonValue::parse(r#"{"kind":"fixture.kind","description":"fixture","supports":[]}"#)
            .unwrap(),
    )
    .unwrap();
    let error = no_check(&provider, &description, &registry, &runtime().ok().unwrap());
    assert!(error.message.contains("cannot run for fixture.kind"));
    assert!(
        error.hints[0].contains("write it in your editor")
            && error.hints[0].contains("ob validate --kinds")
    );
}
