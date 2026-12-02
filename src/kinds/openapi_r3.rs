//! The private OpenAPI editions, over the adapter's shared SDK roles.
mod validation;

use super::{Exchange, KindFailure, Provider, ProviderError, Registry, Takes};
use openbindings_openapi::{Error, KIND_30, KIND_31, OpenApi, PreRequest, Transport};
use std::{io, rc::Rc};

pub(super) fn register<T: Transport + 'static>(registry: &mut Registry, transport: T) {
    let api = Rc::new(OpenApi::default().with_transport(transport));
    let check = validation::rule();
    for kind in [KIND_31, KIND_30] {
        let explain = api.clone();
        registry.register(
            Provider::new(kind, "built-in", api.clone())
                .with_checker(api.clone())
                .with_puller(api.clone(), 0)
                .with_invoker(api.clone(), 0)
                .marked_preview()
                .marked_one_value()
                .marked_own_errors()
                .with_binding_check(check.clone())
                .with_target_input(Rc::new(|_, data| {
                    data.get("input").is_none().then(|| Takes {
                        types: vec!["object".into()],
                        what: "the native HTTP request: path, query, header, cookie and body"
                            .into(),
                    })
                }))
                .with_refusal_reason(Rc::new(move |request, input| {
                    match explain.pre_request(request, input) {
                        Ok(PreRequest::Refused(reason)) => Some(reason.into()),
                        _ => None,
                    }
                }))
                .with_exchange(Rc::new(Exchange::current)),
        );
    }
}

fn qualified(code: &str) -> String {
    format!("openbindings.openapi.{code}")
}

impl ProviderError for Error {
    fn into_io(self) -> io::Error {
        io::Error::other(KindFailure::new(qualified(self.code()), self.to_string()))
    }
}

#[cfg(test)]
mod tests;
