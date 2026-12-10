//! Names an operation input declares through local references and composition (OA31-044).
use crate::kinds::{BindingCheck, BindingProblem, Unchecked, provider::InputCoverage};
use openbindings::{
    ConformantDocument, ExternalSchemas, JsonRef, Schema, SchemaEnvironment, SchemaNode,
    WorkControl,
};
use std::{
    cell::RefCell,
    collections::{BTreeSet, HashMap, HashSet},
    rc::Rc,
};

const COMPOSITIONS: [&str; 3] = ["allOf", "anyOf", "oneOf"];
type Names = Rc<BTreeSet<Rc<str>>>;
// Original JSON tokens identify physical schema positions while the cache owns the document.
type Id = *const u8;
type Cache = HashMap<Id, Names>;

fn declared(value: JsonRef<'_>) -> impl Iterator<Item = &str> {
    let props = value
        .get("properties")
        .and_then(JsonRef::members)
        .into_iter()
        .flatten()
        .map(|m| m.name);
    let required = value
        .get("required")
        .and_then(JsonRef::elements)
        .into_iter()
        .flatten();
    props.chain(required).filter_map(JsonRef::as_str)
}

fn composed(value: JsonRef<'_>) -> bool {
    value.get("$ref").is_some() || COMPOSITIONS.iter().any(|k| value.get(k).is_some())
}

pub(super) fn rule() -> InputCoverage {
    let external = ExternalSchemas::default();
    let state = RefCell::new((None::<ConformantDocument>, Cache::new(), 0usize));
    Rc::new(move |binding, control| {
        let operation = binding.operation();
        let root = operation.value().get("input")?;
        if !composed(root) && root.get("properties").is_none() && root.get("required").is_none() {
            return None;
        }
        let takes = openbindings_openapi::input_members(binding.value().get("data")?)?;
        if takes.rest {
            return None;
        }
        let (owner, cache, remaining) = &mut *state.borrow_mut();
        let doc = binding.document();
        if !owner
            .as_ref()
            .is_some_and(|old| std::ptr::eq(old.document().as_bytes(), doc.document().as_bytes()))
        {
            *owner = Some(doc.clone());
            cache.clear();
            // Bound expanded unions by the admitted document, including shared sets cloned
            // by copy-on-write. The graph itself is admitted under the SDK's schema limits.
            *remaining = doc
                .document()
                .as_bytes()
                .len()
                .min(crate::document_limits::json().max_nodes);
        }
        let key = root.text().as_ptr();
        if let std::collections::hash_map::Entry::Vacant(slot) = cache.entry(key) {
            if composed(root) {
                if *remaining == 0
                    || inventory(&operation.input()?, cache, &external, remaining, control)
                        .is_none()
                {
                    if !control.is_cancelled() {
                        *remaining = 0;
                    }
                    return Some(BindingCheck::NotChecked(Unchecked {
                        at: "/input",
                        what: "input map",
                        why: if control.is_cancelled() {
                            "input schema check was cancelled"
                        } else {
                            "exceeds the document limits for indexing its input schemas"
                        }
                        .into(),
                        pull_checks: false,
                        code: None,
                    }));
                }
            } else {
                let mut names = BTreeSet::new();
                for name in declared(root) {
                    control.check().ok()?;
                    names.insert(Rc::from(name));
                }
                slot.insert(Rc::new(names));
            }
        }
        let names = cache.get(&key)?;
        let missing = names.len() - takes.names.iter().filter(|n| names.contains(**n)).count();
        if missing == 0 {
            return None;
        }
        let mut shown: Vec<_> = names
            .iter()
            .filter(|n| !takes.names.contains(n.as_ref()))
            .take(3)
            .map(|n| {
                let end = n.char_indices().nth(64);
                match end {
                    Some((i, _)) => crate::text::quoted(&format!("{}...", &n[..i])),
                    None => crate::text::quoted(n),
                }
            })
            .collect();
        if missing > shown.len() {
            shown.push(format!("{} more", missing - shown.len()));
        }
        let (member, it) = if missing == 1 {
            ("member", "it")
        } else {
            ("members", "them")
        };
        Some(BindingCheck::Problem(BindingProblem {
            at: "/input",
            code: "openbindings.openapi.input-member-unplaced".into(),
            message: format!(
                "The binding has no place for input {member} {} (OA31-044). Give {it} a place in the binding's input map or remove {it} from the operation's input schema.",
                crate::text::series(&shown, "and")
            ),
            hint: None,
            explanation: None,
        }))
    })
}

fn children(
    env: &SchemaEnvironment,
    node: &SchemaNode,
    control: &dyn WorkControl,
) -> Option<Vec<SchemaNode>> {
    let value = node.value();
    let mut children = Vec::new();
    for key in COMPOSITIONS {
        if let Some(branches) = value.get(key).and_then(JsonRef::elements) {
            for i in 0..branches.len() {
                control.check().ok()?;
                if let Ok(child) = node.subschema(&[key, &i.to_string()]) {
                    children.push(child);
                }
            }
        }
    }
    if let Some(r) = value.get("$ref").and_then(JsonRef::as_str)
        && let Ok(target) = env.resolve_with_control(node, r, control)
        && target.schema.origin().retrieval_uri.is_none()
    {
        children.push(target.schema);
    }
    Some(children)
}

/// Postorder the new nodes, then walk their reverse edges to group reference
/// cycles. Every node in a cycle has the same reachable names. Already indexed
/// subgraphs contribute their set directly, including when a new root has siblings.
fn inventory(
    schema: &Schema,
    cache: &mut Cache,
    external: &ExternalSchemas,
    remaining: &mut usize,
    control: &dyn WorkControl,
) -> Option<()> {
    let env = schema
        .environment(external, &crate::document_limits::preparation(), control)
        .ok()?;
    let mut edges = HashMap::new();
    let mut parents: HashMap<Id, Vec<Id>> = HashMap::new();
    let mut order = Vec::new();
    let mut pending = vec![(env.root(), false)];
    while let Some((node, leaving)) = pending.pop() {
        control.check().ok()?;
        let value = node.value();
        let id = value.text().as_ptr();
        if leaving {
            order.push(id);
            continue;
        }
        if edges.contains_key(&id) || cache.contains_key(&id) {
            continue;
        }
        let children = children(&env, &node, control)?;
        let mut targets = Vec::with_capacity(children.len());
        pending.push((node, true));
        for child in children {
            let target = child.value().text().as_ptr();
            parents.entry(target).or_default().push(id);
            targets.push(target);
            pending.push((child, false));
        }
        edges.insert(id, (value, targets));
    }
    let mut assigned = HashSet::new();
    let mut components = Vec::new();
    while let Some(id) = order.pop() {
        let mut stack = vec![id];
        let mut component = Vec::new();
        while let Some(id) = stack.pop() {
            control.check().ok()?;
            if assigned.insert(id) {
                component.push(id);
                stack.extend(parents.remove(&id).unwrap_or_default());
            }
        }
        if !component.is_empty() {
            components.push(component);
        }
    }
    for component in components.into_iter().rev() {
        let mut names = Names::default();
        let mut local = BTreeSet::new();
        for id in &component {
            let (value, targets) = edges.remove(id)?;
            for name in declared(value.view()) {
                control.check().ok()?;
                local.insert(Rc::<str>::from(name));
            }
            for target in targets {
                control.check().ok()?;
                if let Some(child) = cache.get(&target) {
                    if names.is_empty() {
                        names = child.clone();
                    } else if !child.is_empty() && !Rc::ptr_eq(child, &names) {
                        *remaining = remaining.checked_sub(child.len())?;
                        for name in child.iter() {
                            control.check().ok()?;
                            insert(&mut names, name.clone(), remaining)?;
                        }
                    }
                }
            }
        }
        for name in local {
            insert(&mut names, name, remaining)?;
        }
        for id in component {
            cache.insert(id, names.clone());
        }
    }
    Some(())
}

fn insert(names: &mut Names, name: Rc<str>, remaining: &mut usize) -> Option<()> {
    if !names.contains(&name) {
        if Rc::strong_count(names) > 1 {
            *remaining = remaining.checked_sub(names.len())?;
        }
        Rc::make_mut(names).insert(name);
    }
    Some(())
}
