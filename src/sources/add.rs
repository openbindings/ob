use super::*;
use edit::{Finish, Plan};
use openbindings_context::Context;
use openbindings_kind_description::{
    CheckFailure, CheckSourceRequest, CheckedSource, SourceCheckerExt,
};

pub(super) fn run(
    loaded: &Loaded,
    doc: &Document,
    m: &ArgMatches,
    registry: &Registry,
    io: &mut Output,
) -> Result<Status> {
    let key = one(m, "key");

    let rt = runtime()?;
    let provider = select(m, registry, &rt)?;
    let desc = describe(provider, &rt)?;
    let Some(check) = desc.check() else {
        return Err(no_check(
            provider.kind(),
            desc.source_data().is_some(),
            doc,
            m,
            registry,
            &rt,
        ));
    };
    let data = proposed_data(provider.kind(), desc.source_data(), arg(m, "data"))?;
    let old = doc.value().get("sources").and_then(|s| s.get(key));
    // Without --replace or a terminal to confirm at, a source already under
    // the key is replaced by nothing: an identical one is no change, and any
    // other is refused. The same kind, data and description as given is
    // identical without asking the kind. Otherwise the kind's check says
    // what entry the data stands for (data that fetches a document is
    // stored as the document), and only a check that runs nothing is asked:
    // for one that executes, the refusal comes first, so nothing runs for
    // an entry that will be refused.
    let quiet = old.is_some() && !flag(m, "replace") && !prompt::terminal();
    if let Some(old) = old
        && quiet
    {
        let description = arg(m, "description").map(string).transpose()?;
        if old.get("kind").and_then(JsonRef::as_str) == Some(provider.kind())
            && context::same(old.get("data"), data.as_ref().map(JsonValue::view))
            && description
                .as_ref()
                .is_none_or(|d| context::same(old.get("description"), Some(d.view())))
        {
            let result = Finish::new(
                vec![
                    ("replaced", strings([] as [&str; 0])),
                    ("locations", Json::Array(vec![])),
                ],
                "no change".into(),
            );
            edit::finish(loaded, m, Plan::new(doc), result, io)?;
            return Ok(Status::Done);
        }
        if check.executes() {
            return Err(taken(key));
        }
    }
    let ctx = check_context(m, provider, old, data.as_ref())?;
    prompt::consent(
        check.executes(),
        check
            .description()
            .as_str()
            .unwrap_or("the source check executes"),
        flag(m, "yes"),
    )?;
    let (checked, acquired) = checked(provider, &rt, data, ctx, m).map_err(|e| {
        // A check that could not say what the data stands for cannot show
        // the entry identical; the key stays taken.
        if quiet && e.status != Status::Cancelled {
            taken(key)
        } else {
            e
        }
    })?;
    let kept = old.and_then(|old| custom_description(old, &checked, provider, &rt, m));
    write_checked(
        loaded,
        doc,
        m,
        Checked {
            source: checked,
            description: kept,
        },
        acquired.filter(|_| provider.origin() == "built-in"),
        io,
    )
}
/// A checked entry, and the description an author wrote for the entry it
/// replaces, kept in place of the kind's.
struct Checked {
    source: CheckedSource,
    description: Option<String>,
}
/// The description of the replaced entry, when the author wrote it: one the
/// kind did not derive from that entry's data. Without --description, a
/// replace keeps it; a description the kind derived gives way to the one
/// it derives now. ob asks the kind for the old data's description, quietly
/// and only for a check that runs nothing, under the same kind; when that
/// cannot be told, the kind's new description stands, as --description's
/// help says.
fn custom_description(
    old: JsonRef<'_>,
    checked: &CheckedSource,
    provider: &Provider,
    rt: &tokio::runtime::Runtime,
    m: &ArgMatches,
) -> Option<String> {
    if arg(m, "description").is_some() {
        return None;
    }
    let written = old.get("description")?.as_str()?;
    let new = checked.value().value().view();
    let derived_now = new.get("description").and_then(JsonRef::as_str);
    if derived_now == Some(written) || old.get("kind")?.as_str()? != provider.kind() {
        return None;
    }
    let derived_then = if context::same(old.get("data"), new.get("data")) {
        derived_now.map(str::to_owned)
    } else {
        derived(old, provider, rt, m)?
    };
    (derived_then.as_deref() != Some(written)).then(|| written.to_owned())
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
    let request =
        CheckSourceRequest::new(provider.kind(), old.get("data").map(JsonRef::to_owned), ctx)
            .ok()?;
    let answer = crate::install::answer::Answer::check(provider.origin(), &request, None).ok()?;
    let source = rt
        .block_on(crate::install::answer::run(
            answer,
            provider
                .descriptor()
                .check_source(request, CancellationToken::new()),
        ))
        .ok()?;
    Some(
        source
            .value()
            .value()
            .view()
            .get("description")
            .and_then(JsonRef::as_str)
            .map(str::to_owned),
    )
}
/// The refusal for a kind this ob supports, but whose check it cannot run:
/// adding a source needs the check (draft J13), so the hint gives the way
/// that needs none, the editor or a ready ob patch, as ob help obi does.
fn no_check(
    kind: &str,
    takes_data: bool,
    doc: &Document,
    m: &ArgMatches,
    registry: &Registry,
    rt: &tokio::runtime::Runtime,
) -> Error {
    let supported: Vec<String> = display::support(registry, kind, rt)
        .map(|(_, words)| words)
        .unwrap_or_default()
        .split(", ")
        .filter(|w| !w.is_empty())
        .map(str::to_owned)
        .collect();
    let what = if supported.is_empty() {
        format!(
            "adding a source needs the kind's check, which this ob cannot run for {}",
            text::visible(kind)
        )
    } else {
        format!(
            "this ob supports {} only for {}, but adding a source needs the kind's check",
            text::visible(kind),
            edit::series(&supported)
        )
    };
    let key = one(m, "key");
    let mut entry = format!("{{\"kind\":{}", json::quoted(kind));
    if takes_data {
        let data = arg(m, "data")
            .and_then(|d| context::read_value(d, "--data").ok())
            .map_or_else(|| "<data>".to_owned(), |v| text::compact(v.text()));
        entry.push_str(&format!(",\"data\":{data}"));
    }
    if let Some(description) = arg(m, "description") {
        entry.push_str(&format!(",\"description\":{}", json::quoted(description)));
    }
    entry.push('}');
    let (path, value) = if doc.value().get("sources").is_some() {
        (label("sources", key), entry)
    } else {
        (
            "/sources".to_owned(),
            format!("{{{}:{entry}}}", json::quoted(key)),
        )
    };
    let patch = format!(
        "[{{\"op\":\"add\",\"path\":{},\"value\":{value}}}]",
        json::quoted(&path)
    );
    Error::refuse(format!("{what}; nothing was written"))
    .hint(format!(
        "write the source in your editor and run ob validate, or add it with ob patch:\n    ob patch {} {}",
        hint_document(one(m, "obi")),
        text::shell(&patch)
    ))
}
/// The command that makes this attempt again, as given (STYLE S6): the
/// data inline or as @FILE, as typed, and `<data>` for data read from
/// standard input, which cannot be read twice; and each option that
/// decides what the attempt writes.
fn attempt(m: &ArgMatches, kind: &str) -> String {
    let mut command = format!(
        "ob source add {} {} --kind {}",
        hint_document(one(m, "obi")),
        text::shell(one(m, "key")),
        text::shell(kind)
    );
    if let Some(data) = arg(m, "data") {
        let data = if data == "-" {
            "<data>".into()
        } else {
            text::shell(data)
        };
        command.push_str(&format!(" --data {data}"));
    }
    if let Some(description) = arg(m, "description") {
        command.push_str(&format!(" --description {}", text::shell(description)));
    }
    for option in ["replace", "yes", "dry-run"] {
        if flag(m, option) {
            command.push_str(&format!(" --{option}"));
        }
    }
    command
}
fn taken(key: &str) -> Error {
    Error::refuse(format!(
        "source {} already exists; give --replace to replace it",
        text::visible(key)
    ))
}
fn proposed_data(
    kind: &str,
    schema: Option<JsonValue>,
    input: Option<&str>,
) -> Result<Option<JsonValue>> {
    Ok(match (schema, input) {
        (None, None) => None,
        (None, Some(_)) => {
            return Err(Error::usage(
                "this kind's sources carry no data; omit --data",
            ));
        }
        (Some(schema), input) => {
            let value = if let Some(input) = input {
                context::read_value(input, "--data")?
            } else if prompt::terminal() {
                prompt::data(&schema)?
            } else {
                return Err(Error::usage("--data is required without a terminal")
                    .hint(syntax(CommandId::SourceAdd)));
            };
            prompt::validate(kind, &schema, &value)?;
            Some(value)
        }
    })
}

fn check_context(
    m: &ArgMatches,
    provider: &Provider,
    old: Option<JsonRef<'_>>,
    data: Option<&JsonValue>,
) -> Result<Option<Context>> {
    let explicit = context::supplied(m)?;
    Ok(if provider.origin() != "built-in" {
        None
    } else if explicit.is_some() {
        explicit
    } else if let Some(old) = old
        && old.get("kind").and_then(JsonRef::as_str) == Some(provider.kind())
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
    checked: Checked,
    acquired: Option<Context>,
    io: &mut Output,
) -> Result<Status> {
    let path = one(m, "obi");
    let key = one(m, "key");
    let old = doc
        .value()
        .get("sources")
        .and_then(|sources| sources.get(key));
    let mut source = Document::from_json(checked.source.value().value().clone());
    if let Some(desc) = arg(m, "description").or(checked.description.as_deref()) {
        source = source
            .set("/description", &string(desc)?)
            .map_err(|e| Error::usage(e.to_string()))?;
    }
    let identical = old.is_some_and(|old| old.to_owned().semantic_eq(source.value()) == Some(true));
    if !identical
        && old.is_some()
        && !flag(m, "replace")
        && !prompt::yes(&format!("Replace source {}?", text::visible(key)))?
    {
        return Err(taken(key));
    }
    let mut plan = Plan::new(doc);
    plan.ensure_maps(["sources".into()])?;
    let entry = label("sources", key);
    plan.batch(vec![(entry.clone(), Some(source.value().clone()))])?;
    let verb = if old.is_none() { "added" } else { "replaced" };
    let (keys, written) = if identical {
        (vec![], vec![])
    } else {
        (vec![key], vec![entry])
    };
    let mut result = Finish::new(
        vec![
            (verb, strings(keys)),
            ("locations", edit::locations(&plan.doc, &written)?),
        ],
        if identical {
            "no change".into()
        } else {
            summary(verb, key, source.value().view())
        },
    );
    if old.is_some_and(|o| {
        !context::same(o.get("data"), source.value().get("data"))
            || !context::same(o.get("kind"), source.value().get("kind"))
    }) {
        result.forgotten.push(key.into());
    }
    if acquired.is_some()
        && path != "-"
        && !flag(m, "dry-run")
        && prompt::yes("Store this context for the checked source?")?
    {
        result.stored.extend(acquired.map(|c| (key.into(), c)));
    }
    // The document gains a source and nothing it offers: one hint names the
    // next step (STYLE S6, the next-step policy every add follows).
    if !identical {
        result.hints.push(format!(
            "ob source pull {} {} {}",
            hint_document(path),
            text::shell(key),
            if verb == "added" {
                "pulls in what it offers"
            } else {
                "brings in what changed"
            }
        ));
    }
    edit::finish(loaded, m, plan, result, io)?;
    Ok(Status::Done)
}
fn summary(verb: &str, key: &str, source: JsonRef<'_>) -> String {
    let mut parts = vec![
        text::visible(
            source
                .get("kind")
                .and_then(JsonRef::as_str)
                .unwrap_or_default(),
        )
        .into_owned(),
    ];
    if let Some(desc) = source.get("description").and_then(JsonRef::as_str) {
        parts.push(text::visible(desc).into_owned());
    }
    if let Some(data) = source.get("data") {
        let size = data.text().len();
        parts.push(if size >= 1000 {
            format!("{} KB", (size + 500) / 1000)
        } else {
            format!("{size} bytes")
        });
    }
    format!(
        "{verb} source {} ({})",
        text::visible(key),
        parts.join(", ")
    )
}
fn select<'a>(
    m: &ArgMatches,
    registry: &'a Registry,
    rt: &tokio::runtime::Runtime,
) -> Result<&'a Provider> {
    if let Some(kind) = arg(m, "kind") {
        return registry.get(kind).ok_or_else(|| {
            let kinds: Vec<_> = registry.iter().map(|p| p.kind()).collect();
            let e = Error::refuse(format!(
                "this ob supports no kind named {}; nothing was written",
                json::quoted(kind)
            ));
            match similar_kind(kind, &kinds) {
                Some(similar) => e.hint(format!("did you mean {}?", text::visible(similar))),
                None => e.hint("ob kind list shows the kinds it supports, and for what"),
            }
        });
    }
    if !prompt::terminal() {
        return Err(Error::usage("--kind is required without a terminal")
            .hint(syntax(CommandId::SourceAdd)));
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
        return Err(Error::refuse("this ob supports no kinds for check")
            .hint("ob kind list shows the kinds it supports, and for what"));
    }
    let names = providers.iter().map(|p| p.kind()).collect::<Vec<_>>();
    Ok(providers[prompt::choose(&names, "Choose a kind:")?])
}
/// The one kind a typed kind most likely means: one within two edits, or
/// the only one whose name, without its version and any dotted prefix, is
/// what was typed (`openapi` for `example.openapi@1`).
fn similar_kind<'a>(typed: &str, kinds: &[&'a str]) -> Option<&'a str> {
    let bare = |k: &str| k.split('@').next().unwrap_or(k).to_owned();
    let name = |k: &str| bare(k).rsplit('.').next().unwrap_or_default().to_owned();
    closest(typed, kinds.iter().copied()).or_else(|| {
        let typed = bare(typed);
        let mut found = kinds
            .iter()
            .copied()
            .filter(|k| bare(k) == typed || name(k) == typed);
        let first = found.next()?;
        found.next().is_none().then_some(first)
    })
}
fn checked(
    provider: &Provider,
    rt: &tokio::runtime::Runtime,
    data: Option<JsonValue>,
    context: Option<Context>,
    m: &ArgMatches,
) -> Result<(CheckedSource, Option<Context>)> {
    let kind = provider.kind();
    let key = one(m, "key");
    let call = |ctx: Option<Context>, prompted: bool| -> Result<_> {
        let request = CheckSourceRequest::new(kind, data.clone(), ctx.clone())
            .map_err(|e| Error::usage(e.to_string()))?;
        let answer = crate::install::answer::Answer::check(
            provider.origin(),
            &request,
            ctx.as_ref().filter(|_| prompted),
        )
        .map_err(|e| Error::refuse(e.to_string()))?;
        Ok(rt.block_on(crate::install::answer::run(
            answer,
            provider
                .descriptor()
                .check_source(request, CancellationToken::new()),
        )))
    };
    let mut result = call(context, false)?;
    let mut acquired = None;
    loop {
        match result {
            Ok(source) => return Ok((source, acquired)),
            Err(KindError::Provider(CheckFailure::ContextRequired(c))) => {
                let hint = if provider.origin() == "built-in" {
                    format!(
                        "to supply context for this attempt:\n    {} --context @FILE",
                        attempt(m, kind)
                    )
                } else {
                    format!(
                        "configure context on delegate {}",
                        text::visible(provider.origin())
                    )
                };
                let ctx = prompt::challenge(&c, provider, key, hint)?;
                result = call(Some(ctx.clone()), true)?;
                acquired = Some(ctx);
            }
            Err(KindError::Cancelled) => return Err(Error::cancelled()),
            // The kind's words follow ob's sentence after a colon, and its
            // code closes the line (STYLE S4).
            Err(KindError::Provider(CheckFailure::Rejected(r))) => {
                let message = r.message();
                let reason = message
                    .as_str()
                    .filter(|m| !m.trim().is_empty())
                    .map(|m| format!(": {}", text::visible(m)))
                    .unwrap_or_default();
                return Err(Error::usage(format!(
                    "{} rejected the source{reason} ({})",
                    text::visible(kind),
                    text::visible(r.code().as_str().unwrap_or("rejected"))
                )));
            }
            Err(KindError::Provider(CheckFailure::Operational(e))) => {
                return Err(failed(
                    format!("{} could not check the source", text::visible(kind)),
                    &e,
                    provider,
                    openbindings_kind_description::CHECK_SOURCE,
                ));
            }
            Err(_) => {
                return Err(Error::usage(format!(
                    "{} could not check the source",
                    text::visible(kind)
                )));
            }
        }
    }
}
