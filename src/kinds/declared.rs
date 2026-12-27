//! What a binding's member map does not use: of the members that the
//! operation's input schema declares, for an author, and of those given in a
//! call, for whoever calls. A map may use a part of the input, so neither
//! fails anything.
use openbindings::{Binding, ConformantDocument, ExternalSchemas, JsonRef, NeverCancelled};
use std::{
    borrow::Cow,
    cell::RefCell,
    collections::{BTreeSet, HashSet},
};

const COMPOSITIONS: [&str; 3] = ["allOf", "anyOf", "oneOf"];
/// Schemas and names read for one document. Inputs written by pull are plain
/// objects and stay far below it, whatever the size of the API.
const WORK: usize = 1_000_000;

struct Walk<'a> {
    names: BTreeSet<String>,
    work: &'a mut usize,
}

/// Each step answers nothing where the schema is too large or cannot be read.
impl Walk<'_> {
    fn spend(&mut self) -> Option<()> {
        *self.work = self.work.checked_sub(1)?;
        Some(())
    }

    fn declared(&mut self, value: JsonRef<'_>) -> Option<()> {
        self.spend()?;
        let properties = value.get("properties").and_then(JsonRef::members);
        let required = value.get("required").and_then(JsonRef::elements);
        // A member whose schema is false is one the input cannot have.
        for name in (properties.into_iter().flatten())
            .filter(|member| member.value.as_bool() != Some(false))
            .map(|member| member.name)
            .chain(required.into_iter().flatten())
            .filter_map(JsonRef::as_str)
        {
            self.spend()?;
            self.names.insert(name.into_owned());
        }
        Some(())
    }

    /// Read the input schema, its composed branches and its local references.
    fn input(&mut self, binding: &Binding, root: JsonRef<'_>) -> Option<()> {
        self.declared(root)?;
        let composed = |value: JsonRef<'_>| {
            value.get("$ref").is_some() || COMPOSITIONS.iter().any(|key| value.get(key).is_some())
        };
        if !composed(root) {
            return Some(());
        }
        let limits = crate::document_limits::preparation();
        let schema = binding.operation().input()?;
        let environment = schema
            .environment(&ExternalSchemas::default(), &limits, &NeverCancelled)
            .ok()?;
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
                    environment.resolve_with_control(&node, &reference, &NeverCancelled)
                && target.schema.origin().retrieval_uri.is_none()
            {
                pending.push(target.schema);
            }
        }
        Some(())
    }
}

/// Reads the input schemas of one document at a time, inside one budget.
#[derive(Default)]
pub(super) struct Declared(RefCell<(Option<ConformantDocument>, usize)>);

impl Declared {
    /// The members that the operation's input declares.
    fn names(&self, binding: &Binding) -> Option<BTreeSet<String>> {
        let operation = binding.operation();
        let root = operation.value().get("input")?;
        let (read, work) = &mut *self.0.borrow_mut();
        let document = binding.document();
        if !read.as_ref().is_some_and(|read| {
            same_bytes(read.document().as_bytes(), document.document().as_bytes())
        }) {
            (*read, *work) = (Some(document.clone()), WORK);
        }
        let mut walk = Walk {
            names: BTreeSet::new(),
            work,
        };
        walk.input(binding, root)?;
        Some(walk.names)
    }

    /// What to say of the declared members that a map which uses `used` leaves
    /// out, if any.
    pub(super) fn unused(&self, binding: &Binding, used: &BTreeSet<String>) -> Option<String> {
        let mut unused = self.names(binding)?;
        unused.retain(|name| !used.contains(name));
        let (member, it) = match unused.len() {
            0 => return None,
            1 => ("member", "it"),
            _ => ("members", "them"),
        };
        Some(format!(
            "the operation declares input {member} {}, and this binding does not use {it}. That can be intended",
            listed(&unused, shown)
        ))
    }

    /// The same of the members of a value given in a call. One that the
    /// operation does not declare may be a misspelling of one that the binding
    /// uses, and `meant` picks which of those not given. The value is only
    /// looked at for its names.
    pub(super) fn ignored(
        &self,
        binding: &Binding,
        used: &BTreeSet<String>,
        given: JsonRef<'_>,
        meant: impl for<'a> Fn(&str, &[&'a str]) -> Option<&'a str>,
    ) -> Option<String> {
        let mut unused: BTreeSet<_> = (given.members()?)
            .filter_map(|member| Some(member.name.as_str()?.into_owned()))
            .collect();
        let missing: Vec<_> = (used.iter().map(String::as_str))
            .filter(|name| given.get(name).is_none())
            .collect();
        unused.retain(|name| !used.contains(name));
        let member = match unused.len() {
            0 => return None,
            1 => "member",
            _ => "members",
        };
        let declared = self.names(binding).unwrap_or_default();
        let said = listed(&unused, |name| {
            match meant(name, &missing).filter(|_| !declared.contains(name)) {
                Some(meant) => format!("{} (did you mean {}?)", shown(name), shown(meant)),
                None => shown(name),
            }
        });
        Some(format!(
            "binding {} does not use the input {member} {said}",
            crate::text::visible(binding.key())
        ))
    }
}

/// A name of somebody else's, never so long that it hides the rest.
pub(super) fn shown(name: &str) -> String {
    match name.char_indices().nth(64) {
        Some((end, _)) => crate::text::quoted(&format!("{}...", &name[..end])),
        None => crate::text::quoted(name),
    }
}
pub(super) fn listed(names: &BTreeSet<String>, say: impl Fn(&str) -> String) -> String {
    let mut said: Vec<_> = names.iter().take(3).map(|name| say(name)).collect();
    if names.len() > said.len() {
        said.push(format!("{} more", names.len() - said.len()));
    }
    crate::text::series(&said, "and")
}
/// Whether two documents' bytes are one identity: the same borrowed bytes,
/// or, where either is an owned copy with no identity of its own, equal bytes.
pub(super) fn same_bytes(a: Cow<'_, [u8]>, b: Cow<'_, [u8]>) -> bool {
    match (&a, &b) {
        (Cow::Borrowed(a), Cow::Borrowed(b)) => std::ptr::eq(*a, *b),
        _ => a == b,
    }
}
