//! The members that an operation's input schema declares, for a kind whose
//! binding gives each of them a place.
use crate::kinds::Unchecked;
use openbindings::{
    Binding, ConformantDocument, ExternalSchemas, JsonRef, PreparationFailureKind, WorkControl,
};
use std::{
    borrow::Cow,
    cell::RefCell,
    collections::{BTreeSet, HashSet},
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

/// Reads the input schemas of one document at a time, inside one budget.
#[derive(Default)]
pub(super) struct Declared(RefCell<(Option<ConformantDocument>, usize)>);

impl Declared {
    /// The names that the binding's operation declares for its input.
    pub(super) fn names(
        &self,
        binding: &Binding,
        control: &dyn WorkControl,
    ) -> Result<BTreeSet<String>, Unchecked> {
        let operation = binding.operation();
        let mut names = BTreeSet::new();
        let Some(root) = operation.value().get("input") else {
            return Ok(names);
        };
        let (read, work) = &mut *self.0.borrow_mut();
        let document = binding.document();
        if !read.as_ref().is_some_and(|read| {
            same_bytes(read.document().as_bytes(), document.document().as_bytes())
        }) {
            (*read, *work) = (Some(document.clone()), WORK);
        }
        let mut walk = Walk {
            names,
            work,
            control,
        };
        let walked = walk.input(binding, root);
        names = walk.names;
        walked.map(|()| names).map_err(|why| Unchecked {
            at: "/input",
            what: "input map",
            why: why.into(),
            pull_checks: false,
            code: None,
        })
    }
}

/// Whether two documents' bytes are one identity: the same borrowed bytes,
/// or, where either is an owned copy with no identity of its own, equal bytes.
pub(super) fn same_bytes(a: Cow<'_, [u8]>, b: Cow<'_, [u8]>) -> bool {
    match (&a, &b) {
        (Cow::Borrowed(a), Cow::Borrowed(b)) => std::ptr::eq(*a, *b),
        _ => a == b,
    }
}
