//! [REUSABLE] Design B's one-shot HTTP host over the service. The service is
//! built before listening, so a refused OBI never opens a port.
use crate::{
    b::service::{self, Service},
    shared::{
        Failure,
        config::HttpPolicy,
        http::{self, Cancel, Connection, Served, Stopped},
        render,
    },
};
use serde_json::Value;
use std::net::TcpListener;

pub fn serve_once(
    listener: &TcpListener,
    service: &Service,
    policy: &HttpPolicy,
    cancel: &Cancel,
) -> Result<Served, Stopped> {
    let mut connection = http::accept(listener, policy, cancel)?;
    let (status, body) = answer(&mut connection, service, policy, cancel);
    connection.respond(status, &body)
}

fn answer(
    connection: &mut Connection,
    service: &Service,
    policy: &HttpPolicy,
    cancel: &Cancel,
) -> (u16, Value) {
    let request = match connection.read_request(policy, service.limits().read_bound(), cancel) {
        Ok(request) => request,
        Err(rejection) => return rejection.answer(),
    };
    let name = match http::operation_name(&request.target) {
        Ok(name) => name,
        Err(rejection) => return rejection.answer(),
    };
    let resolved = match service.resolve(name.as_deref()) {
        Ok(resolved) => resolved,
        Err(failure) => return (status(&failure), render::failure_json(&failure)),
    };
    if cancel.is_cancelled() {
        return http::cancelled().answer();
    }
    (200, render::json(&resolved.run(&request.body)))
}

/// The status of each refusal the service makes.
fn status(failure: &Failure) -> u16 {
    match failure.code {
        service::MISSING => 400,
        service::NOT_FOUND => 404,
        service::UNIMPLEMENTED => 501,
        _ => 500,
    }
}
