//! What ob and the kinds can tell of a version of a document, and of what is stored
//! for it. Nothing is called or asked.
use super::{Command, Through, Unoffered, Use, Version};
use crate::{
    document_limits,
    install::interfaces::operations::{Supported, usable},
    installed_kinds,
    kinds::{KeptContext, Provider, Recalled, Registry},
    service::{carry::Stored, store as contexts},
};
use ob_expose::Exposure;
use openbindings::{Binding, ConformantDocument};
use std::{cell::RefCell, collections::BTreeMap};

/// `commands` gives the names that lead to a group and to one operation each.
pub(in crate::install) fn version(
    supported: &Supported,
    document: &ConformantDocument,
    commands: impl FnOnce(&Exposure) -> (Vec<Command>, Vec<Command>),
) -> Version {
    let limits = document_limits::preparation();
    let callable = RefCell::new(BTreeMap::new());
    let exposure = Exposure::new(document, limits, |operation| {
        usable(operation, |binding| {
            let found = supported.binding(binding);
            (callable.borrow_mut()).insert(binding.key().to_owned(), found.is_ok());
            found
        })
    });
    // As ob invoke takes one: the only binding, or the only one it can call.
    let mut used = BTreeMap::new();
    for operation in document.operations() {
        let bindings = operation.bindings();
        let can = |binding: &&Binding| match callable.borrow().get(binding.key()) {
            Some(can) => *can,
            None => supported.binding(binding).is_ok(),
        };
        let mut can = bindings.iter().filter(can);
        if let (Some(one), None) = (can.next(), can.next()) {
            used.insert(operation.key().to_owned(), one.key().to_owned());
        }
    }
    let (groups, single) = commands(&exposure);
    Version {
        document: document.clone(),
        groups,
        single,
        unavailable: (exposure.entries().iter())
            .filter_map(|entry| Some((entry.key.clone(), entry.unavailable.clone()?)))
            .collect(),
        reach: installed_kinds::reach(&supported.builtins, document),
        used,
    }
}

/// What is stored for a source of the document with this key in the context
/// store. The outer None is where ob cannot tell without asking a person.
pub(super) fn stored(document: &str, source: &openbindings::Source) -> Option<Option<Stored>> {
    let found = contexts::stored(document, source)?;
    let builtins = installed_kinds::builtins();
    let provider = builtins.for_invoke(&source.kind());
    Some(found.map(|found| Stored::read(provider, &found, source.value().get("data"))))
}

/// Whether something can be stored for a source of the document with this key,
/// whichever version of the source it is for.
pub(super) fn left(document: &str, source: &openbindings::Source) -> bool {
    contexts::may_hold(document, source)
}

/// What a person chose, and is stored for this source, that these uses of it do
/// not have in the later version. A choice for one operation goes before the one
/// for all of the source, as in a call. The credentials at the places in `left`
/// stay behind, so the calls do not have them.
pub(super) fn not_offered(
    document: &str,
    (old, new): (&ConformantDocument, &ConformantDocument),
    source: &openbindings::Source,
    uses: &[Use],
    left: &[String],
) -> Vec<Unoffered> {
    let Some(Some(found)) = contexts::stored(document, source) else {
        return vec![];
    };
    let (was, is) = (old.source(source.key()), new.source(source.key()));
    let data = |of: &Option<openbindings::Source>| {
        let data = of.as_ref().and_then(|of| of.value().get("data"));
        data.map(|data| data.to_owned())
    };
    let (was, is) = (data(&was), data(&is));
    let builtins = installed_kinds::builtins();
    let check = (builtins.for_invoke(&source.kind()))
        .and_then(Provider::description_reader)
        .zip(was.as_ref().zip(is.as_ref()))
        .and_then(|(reader, (was, is))| reader.kept_context_check(was.view(), is.view()));
    let Some(check) = check else {
        return vec![];
    };
    // The bindings that a call can use: the one it uses, or each of several
    // where the caller has a choice.
    let bindings = |document: &ConformantDocument, operation: Option<&str>, used: Option<&str>| {
        let operation = operation.and_then(|key| document.operation(key));
        let all = operation.iter().flat_map(openbindings::Operation::bindings);
        let all: Vec<_> = (all.filter(|binding| binding.source_key() == source.key()))
            .filter_map(|binding| Some((binding.key().to_owned(), binding.data()?)))
            .collect();
        match all.iter().find(|(key, _)| Some(&**key) == used) {
            Some(one) => vec![one.clone()],
            None => all,
        }
    };
    let mut all: Vec<Unoffered> = vec![];
    for one in uses {
        let stored = one.stored.as_deref().unwrap_or(&one.is);
        let Ok(held) = found.for_operation(stored) else {
            continue;
        };
        let Ok(context) = crate::service::context::without(&held, left) else {
            continue;
        };
        let own = (found.choices.get(stored))
            .is_some_and(|own| own.value().value().get("security").is_some());
        let [was, is] = [
            bindings(old, one.was.as_deref(), one.through[0].as_deref()),
            bindings(new, Some(&one.is), one.through[1].as_deref()),
        ];
        let was: Vec<_> = was.iter().map(|(_, data)| data.view()).collect();
        let each: Vec<_> = (is.iter())
            .map(|(key, data)| {
                let found = check(KeptContext {
                    contexts: [held.value().value().view(), context.value().value().view()],
                    targets: Some([&was, &[data.view()]]),
                    own,
                });
                (key, found)
            })
            .collect();
        let alike = each.iter().all(|(_, found)| *found == each[0].1);
        for (key, found) in each.iter().take(if alike { 1 } else { each.len() }) {
            for not in found {
                let call = Through {
                    operation: one.is.clone(),
                    binding: (!alike).then(|| (*key).clone()),
                };
                let as_one = |it: &&mut Unoffered| {
                    (&it.said, it.then, it.before) == (&not.said, not.then, not.before)
                };
                match all.iter_mut().find(as_one) {
                    Some(it) => it.calls.push(call),
                    None => all.push(Unoffered {
                        said: not.said.clone(),
                        then: not.then,
                        before: not.before,
                        calls: vec![call],
                    }),
                }
            }
        }
    }
    all
}

/// What the kind of a binding says of its call, as it was with the first of
/// these keys and as it is with the second. None where the two are not of one kind, and where the kind has no words for it.
pub(super) fn recalled(
    builtins: &Registry,
    (old, new): (&ConformantDocument, &ConformantDocument),
    (before, now): (&str, &str),
) -> Option<Recalled> {
    let (was, is) = (old.binding(before)?, new.binding(now)?);
    let (before, now) = (was.source(), is.source());
    if before.kind() != now.kind() {
        return None;
    }
    let (was, is) = (was.data(), is.data());
    let view = openbindings::JsonValue::view;
    builtins.for_invoke(&now.kind())?.recalled(
        (before.value().get("data"), was.as_ref().map(view)),
        (now.value().get("data"), is.as_ref().map(view)),
    )
}

/// What a binding calls, in the words of its kind.
pub(super) fn call_name(
    builtins: &Registry,
    document: &ConformantDocument,
    binding: &str,
) -> Option<String> {
    let binding = document.binding(binding)?;
    let data = binding.data()?;
    (builtins.for_invoke(&binding.source().kind())?).call_name(data.view())
}
