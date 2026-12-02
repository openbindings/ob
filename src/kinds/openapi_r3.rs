//! The private OpenAPI editions, over the adapter's shared SDK roles.
mod validation;

use super::{Exchange, KindFailure, Provider, ProviderError, Registry, Takes};
use openbindings_openapi::{Error, KIND_30, KIND_31, OpenApi, Options, PreRequest, Transport};
use std::{io, rc::Rc};

/// The limits ob gives the OpenAPI kinds, a host's choice (OA31-112): every
/// byte budget as large as the OBIs ob reads, so a description an OBI can
/// hold is one these kinds read, and a pull of it fits. GitHub's REST
/// description takes about 15 MB in an OBI, past the adapter's own default
/// of 8 MiB, which suits a host with tighter limits. A request or response
/// body may be as large as a value ob reads, past the client's default of
/// 4 MiB. ob's limits on time are its transport's.
pub fn options() -> Options {
    let obi = openbindings::JsonLimits::default().max_bytes;
    let mut options = Options::default();
    options.limits.document_bytes = obi;
    options.limits.body_bytes = obi;
    options.source_bytes = obi;
    options.result_bytes = obi;
    options
}

/// The adapter over ob's options, which are constants the adapter accepts
/// (a unit test holds them to it).
pub(crate) fn adapter() -> OpenApi {
    OpenApi::new(options()).expect("ob's OpenAPI options are within the adapter's own")
}

pub(super) fn register<T: Transport + 'static>(registry: &mut Registry, transport: T) {
    let api = Rc::new(adapter().with_transport(transport));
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
                        Ok(PreRequest::Refused(reason)) => Some(reason.to_string()),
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
