//! Finds declared input members that a binding's map gives no place (OA31-044).
use crate::kinds::{BindingCheck, BindingProblem, Unchecked, provider::InputCoverage};
use openbindings::{
    Binding, ConformantDocument, ExternalSchemas, JsonRef, PreparationFailureKind, WorkControl,
};
use std::{
    cell::RefCell,
    collections::{BTreeSet, HashSet},
    rc::Rc,
};

const COMPOSITIONS: [&str; 3] = ["allOf", "anyOf", "oneOf"];
/// Schemas and names read for one document. Inputs written by pull are plain
/// objects and stay far below it, whatever the size of the API.
const WORK: usize = 1_000_000;

// Why the input was not compared, said of the binding's source.
const CANCELLED: &str = "was being checked when the command was cancelled";
const LARGE: &str = "is bound to an operation whose input schema is too large to check";
const UNREADABLE: &str = "is bound to an operation whose input schema ob could not read";

struct Walk<'a> {
    names: BTreeSet<String>,
    work: &'a mut usize,
    control: &'a dyn WorkControl,
}

impl Walk<'_> {
    fn spend(&mut self) -> Result<(), &'static str> {
        self.control.check().map_err(|_| CANCELLED)?;
        *self.work = self.work.checked_sub(1).ok_or(LARGE)?;
        Ok(())
    }

    fn declared(&mut self, value: JsonRef<'_>) -> Result<(), &'static str> {
        self.spend()?;
        let properties = value.get("properties").and_then(JsonRef::members);
        let required = value.get("required").and_then(JsonRef::elements);
        for name in (properties.into_iter().flatten().map(|member| member.name))
            .chain(required.into_iter().flatten())
            .filter_map(JsonRef::as_str)
        {
            self.spend()?;
            self.names.insert(name.into_owned());
        }
        Ok(())
    }

    /// Read the input schema, its composed branches and its local references.
    fn input(&mut self, binding: &Binding, root: JsonRef<'_>) -> Result<(), &'static str> {
        self.declared(root)?;
        let composed = |value: JsonRef<'_>| {
            value.get("$ref").is_some() || COMPOSITIONS.iter().any(|key| value.get(key).is_some())
        };
        if !composed(root) {
            return Ok(());
        }
        let limits = crate::document_limits::preparation();
        let schema = binding.operation().input().ok_or(UNREADABLE)?;
        let environment = schema
            .environment(&ExternalSchemas::default(), &limits, self.control)
            .map_err(|failure| match failure.kind {
                PreparationFailureKind::Cancelled => CANCELLED,
                PreparationFailureKind::LimitExceeded { .. } => LARGE,
                _ => UNREADABLE,
            })?;
        let mut visited = HashSet::new();
        let mut pending = vec![environment.root()];
        while let Some(node) = pending.pop() {
            if !visited.insert(node.pointer().to_string()) {
                continue;
            }
            let value = node.value();
            self.declared(value.view())?;
            for key in COMPOSITIONS {
                for index in 0..value
                    .get(key)
                    .and_then(JsonRef::elements)
                    .map_or(0, |b| b.len())
                {
                    self.spend()?;
                    pending.extend(node.subschema(&[key, &index.to_string()]));
                }
            }
            if let Some(reference) = value.get("$ref").and_then(JsonRef::as_str)
                && let Ok(target) =
                    environment.resolve_with_control(&node, &reference, self.control)
                && target.schema.origin().retrieval_uri.is_none()
            {
                pending.push(target.schema);
            }
        }
        Ok(())
    }
}

pub(super) fn rule() -> InputCoverage {
    let state = RefCell::new((None::<ConformantDocument>, 0));
    Rc::new(move |binding, control| {
        let operation = binding.operation();
        let root = operation.value().get("input")?;
        let takes = openbindings_openapi::input_members(binding.value().get("data")?)?;
        if takes.rest {
            return None;
        }
        let (read, work) = &mut *state.borrow_mut();
        let document = binding.document();
        if !read.as_ref().is_some_and(|read| {
            super::same_bytes(read.document().as_bytes(), document.document().as_bytes())
        }) {
            (*read, *work) = (Some(document.clone()), WORK);
        }
        let mut walk = Walk {
            names: BTreeSet::new(),
            work,
            control,
        };
        if let Err(why) = walk.input(binding, root) {
            return Some(BindingCheck::NotChecked(Unchecked {
                at: "/input",
                what: "input map",
                why: why.into(),
                pull_checks: false,
                code: None,
            }));
        }
        let mut missing = walk.names;
        missing.retain(|name| !takes.names.contains(name.as_str()));
        problem(&missing).map(BindingCheck::Problem)
    })
}

fn problem(missing: &BTreeSet<String>) -> Option<BindingProblem> {
    let (member, it) = match missing.len() {
        0 => return None,
        1 => ("member", "it"),
        _ => ("members", "them"),
    };
    let mut shown: Vec<_> = (missing.iter().take(3))
        .map(|name| match name.char_indices().nth(64) {
            Some((end, _)) => crate::text::quoted(&format!("{}...", &name[..end])),
            None => crate::text::quoted(name),
        })
        .collect();
    if missing.len() > shown.len() {
        shown.push(format!("{} more", missing.len() - shown.len()));
    }
    Some(BindingProblem {
        at: "/input",
        code: "openbindings.openapi.input-member-unplaced".into(),
        message: format!(
            "The binding has no place for input {member} {} (OA31-044). Give {it} a place in the binding's input map or remove {it} from the operation's input schema.",
            crate::text::series(&shown, "and")
        ),
        hint: None,
        explanation: None,
    })
}
