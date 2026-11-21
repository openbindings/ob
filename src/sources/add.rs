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
    let check = desc
        .check()
        .ok_or_else(|| unsupported(provider.kind(), "check"))?;
    let data = proposed_data(provider.kind(), desc.source_data(), arg(m, "data"))?;
    let old = doc.value().get("sources").and_then(|s| s.get(key));
    // Without --replace or a terminal to confirm at, a source already under
    // the key is refused before the check sends anything (R8). The entry as
    // given decides: the same kind, data and description is no change.
    if let Some(old) = old
        && !flag(m, "replace")
        && !prompt::terminal()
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
        return Err(taken(key));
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
    let (checked, acquired) = checked(provider, &rt, data, ctx, m)?;
    write_checked(
        loaded,
        doc,
        m,
        checked,
        acquired.filter(|_| provider.origin() == "built-in"),
        io,
    )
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
    checked: CheckedSource,
    acquired: Option<Context>,
    io: &mut Output,
) -> Result<Status> {
    let path = one(m, "obi");
    let key = one(m, "key");
    let old = doc
        .value()
        .get("sources")
        .and_then(|sources| sources.get(key));
    let mut source = Document::from_json(checked.value().value().clone());
    if let Some(desc) = arg(m, "description") {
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
        return registry.get(kind).ok_or_else(|| unsupported(kind, "check"));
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
                        "ob source add {} {} --kind {} --context @FILE supplies context for this attempt",
                        hint_document(one(m, "obi")),
                        text::shell(key),
                        text::shell(kind)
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
            Err(KindError::Provider(CheckFailure::Rejected(r))) => {
                return Err(Error::usage(format!(
                    "{} ({})",
                    text::visible(
                        r.message()
                            .as_str()
                            .unwrap_or("the kind rejected the source")
                    ),
                    text::visible(r.code().as_str().unwrap_or("rejected"))
                )));
            }
            Err(KindError::Provider(CheckFailure::Operational(e))) => {
                return Err(failed(
                    format!("{} could not check the source", text::visible(kind)),
                    &e,
                    kind,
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
