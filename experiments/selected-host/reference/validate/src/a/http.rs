//! [DIRECT] Design A's one-shot HTTP host: `POST /operations/<name>`, the
//! body the document's bytes, the response the outcome as JSON.
use crate::{
    native::Implementation,
    shared::{
        Failure,
        config::Config,
        http::{self, Cancel, Connection, Rejection, ServeError, Served},
        render,
    },
};
use openbindings::ConformantDocument;
use serde_json::Value;
use std::net::TcpListener;

pub fn serve_once(
    listener: &TcpListener,
    obi: &[u8],
    implementations: &[Implementation],
    config: &Config,
    cancel: &Cancel,
) -> Result<Served, ServeError> {
    // DECISION 1: the application OBI must be conformant.
    let document = match openbindings::validate_document(obi) {
        Ok(validation) => validation.conformant(),
        Err(_) => None,
    };
    let Some(document) = document else {
        return Err(ServeError::Setup(Failure::new(
            "ERR_OBI_INVALID",
            "the application OBI is not conformant, so no operation can be resolved",
        )));
    };
    // DECISION 2: each implementation names an operation the OBI identifies,
    // and no operation has two.
    let mut table: Vec<(String, Implementation)> = Vec::new();
    for implementation in implementations {
        let Some(operation) = document.operation_identified_by(implementation.operation) else {
            return Err(ServeError::Setup(Failure::new(
                "ERR_IMPLEMENTATION_UNKNOWN",
                format!(
                    "no operation named {:?} in the application OBI, so its implementation cannot be served",
                    implementation.operation
                ),
            )));
        };
        if table.iter().any(|(key, _)| key == operation.key()) {
            return Err(ServeError::Setup(Failure::new(
                "ERR_IMPLEMENTATION_DUPLICATE",
                format!(
                    "operation {} has more than one implementation",
                    operation.key()
                ),
            )));
        }
        table.push((operation.key().to_owned(), *implementation));
    }
    let mut connection =
        http::accept(listener, &config.http, cancel).map_err(ServeError::Stopped)?;
    let (status, body) = answer(&mut connection, &document, &table, config, cancel);
    connection
        .respond(status, &body)
        .map_err(ServeError::Stopped)
}

fn answer(
    connection: &mut Connection,
    document: &ConformantDocument,
    table: &[(String, Implementation)],
    config: &Config,
    cancel: &Cancel,
) -> (u16, Value) {
    let request = match connection.read_request(&config.http, config.limits.read_bound(), cancel) {
        Ok(request) => request,
        Err(rejection) => return rejection.answer(),
    };
    let name = match http::operation_name(&request.target) {
        Ok(name) => name,
        Err(rejection) => return rejection.answer(),
    };
    // DECISION 3: the request names an operation, by key or alias, that an
    // implementation serves; each refusal has its own status.
    let Some(name) = name else {
        return Rejection::new(400, "ERR_OPERATION_MISSING", "no operation was named").answer();
    };
    let Some(operation) = document.operation_identified_by(&name) else {
        return Rejection::new(
            404,
            "ERR_OPERATION_NOT_FOUND",
            format!("no operation named {name:?} in the application OBI"),
        )
        .answer();
    };
    let Some((_, implementation)) = table.iter().find(|(key, _)| key == operation.key()) else {
        return Rejection::new(
            501,
            "ERR_OPERATION_UNIMPLEMENTED",
            format!(
                "operation {} has no implementation in this host",
                operation.key()
            ),
        )
        .answer();
    };
    if cancel.is_cancelled() {
        return http::cancelled().answer();
    }
    // Host edge: run, convert once.
    let validation = (implementation.run)(&request.body, &config.limits);
    (200, render::json(&validation))
}
