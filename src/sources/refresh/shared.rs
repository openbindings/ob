use super::*;
use openbindings::JsonObject;
use openbindings_context::Context;
use std::borrow::Cow;

pub(super) struct Advice<'a> {
    pub example: String,
    pub remaining: Vec<(&'a str, &'a str, bool)>,
}

/// Compare the bindings with one concrete choice that the provider can
/// disclose. The advisory preflight also sees any other context it would
/// ask for next. Nothing is sent or stored.
pub(super) fn advice<'a>(
    needs: &[(&'a str, &'a str, JsonObject)],
    other_bindings: &[(&str, Cow<'_, str>)],
    provider: &Provider,
    stored: Option<&Found>,
    mut predict: impl FnMut(&str, &str, Option<&Found>) -> Option<ContextNeed>,
    separate_commands: bool,
) -> Option<Advice<'a>> {
    if needs.len() < 2 || provider.choices().is_empty() {
        return None;
    }
    // Prefer the first choice the most bindings declare. A later choice
    // common to more lists can be a fallback, such as a development service.
    let mut counts = BTreeMap::new();
    for (_, _, schema) in needs {
        let mut seen = BTreeSet::new();
        for (index, (name, value)) in choices(provider, schema).into_iter().enumerate() {
            if seen.insert((name, value.clone())) {
                let order = counts.len();
                let (first, offered, _) =
                    counts
                        .entry((name, value))
                        .or_insert((0, 0, std::cmp::Reverse(order)));
                *first += usize::from(index == 0);
                *offered += 1;
            }
        }
    }
    let ((name, value), _) = counts
        .into_iter()
        .filter(|(_, (_, offered, _))| *offered >= 2)
        .max_by_key(|(_, rank)| *rank)?;
    let mut record = match stored {
        Some(record) => record.clone(),
        None => Found {
            context: Context::try_from(JsonValue::parse("{}").ok()?).ok()?,
            choices: Default::default(),
            renewal_places: vec![],
            left: vec![],
            given: None,
        },
    };
    let before = Document::from_json(record.context.value().value().clone());
    let value = JsonValue::parse(&value).ok()?;
    let after = before
        .set(
            &*format!("/{}", name.replace('~', "~0").replace('/', "~1")),
            &value,
        )
        .ok()?;
    record.context = Context::try_from(after.value().clone()).ok()?;
    // A source-wide choice also applies to unchanged bindings and additions
    // that needed nothing. Stop at the first one it could break.
    for (binding, op) in other_bindings.iter().map(|(binding, op)| (*binding, &**op)) {
        if !matches!(
            predict(binding, op, Some(&record)),
            Some(ContextNeed::NoChallenge)
        ) && !matches!(
            predict(binding, op, stored),
            Some(ContextNeed::Required { .. })
        ) {
            return None;
        }
    }
    let mut remaining = Vec::new();
    let mut helped = 0;
    for (binding, op, initial) in needs {
        match predict(binding, op, Some(&record))? {
            ContextNeed::NoChallenge => helped += 1,
            ContextNeed::Required {
                schema,
                operation_choice,
            } => {
                remaining.push((*binding, *op, operation_choice));
                helped += usize::from(initial.value().semantic_eq(schema.value()) == Some(false));
            }
        }
    }
    if helped < 2 {
        return None;
    }
    // Equal challenges already share one command and a per-operation example.
    if other_bindings.is_empty()
        && !separate_commands
        && remaining.is_empty()
        && needs
            .iter()
            .all(|(_, _, s)| s.value().semantic_eq(needs[0].2.value()) == Some(true))
    {
        return None;
    }
    let example = format!("{{{}:{}}}", json::quoted(name), value.text());
    Some(Advice { example, remaining })
}

/// A declared choice with one required, fixed member can be tried as a
/// source-wide answer. Only use its public value, exactly as the kind
/// would display it. The preflight decides whether it answers the need.
fn choices(provider: &Provider, schema: &JsonObject) -> Vec<(&'static str, String)> {
    let mut result = Vec::new();
    for &name in provider.choices() {
        let Some(property) = schema.value().get("properties").and_then(|p| p.get(name)) else {
            continue;
        };
        for branch in property
            .get("oneOf")
            .and_then(JsonRef::elements)
            .into_iter()
            .flatten()
            .chain(std::iter::once(property))
        {
            let fixed = || {
                let mut required = branch.get("required")?.elements()?;
                let member = required.next()?.as_str()?;
                if required.next().is_some() {
                    return None;
                }
                let mut values = branch
                    .get("properties")?
                    .get(&member)?
                    .get("enum")?
                    .elements()?;
                let value = values.next()?.as_str()?;
                if values.next().is_some() {
                    return None;
                }
                let object = format!("{{{}:{}}}", json::quoted(&member), json::quoted(&value));
                let candidate = JsonValue::parse(&object).ok()?;
                let public = provider.public_choices(None)(name, candidate.view())?;
                (public.semantic_eq(&candidate) == Some(true)).then_some(object)
            };
            if let Some(value) = fixed() {
                result.push((name, value));
            }
        }
    }
    result
}
