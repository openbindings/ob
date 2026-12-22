//! [DIRECT] Design A's thin CLI: `<operation> <document>`.
use crate::{
    native::Implementation,
    shared::{
        Failure,
        cli::{self, Streams},
        config::Config,
        render,
    },
};

pub fn run(
    args: &[String],
    obi: &[u8],
    implementations: &[Implementation],
    config: &Config,
    io: &mut Streams<'_>,
) -> u8 {
    let arguments = match cli::arguments(args) {
        Ok(arguments) => arguments,
        Err(failure) => return io.fail(&failure),
    };
    // DECISION 1: the application OBI must be conformant.
    let document = match openbindings::validate_document(obi) {
        Ok(validation) => validation.conformant(),
        Err(_) => None,
    };
    let Some(document) = document else {
        return io.fail(&Failure::new(
            "ERR_OBI_INVALID",
            "the application OBI is not conformant, so no operation can be resolved",
        ));
    };
    // DECISION 2: each implementation names an operation the OBI identifies,
    // and no operation has two.
    let mut table: Vec<(String, Implementation)> = Vec::new();
    for implementation in implementations {
        let Some(operation) = document.operation_identified_by(implementation.operation) else {
            return io.fail(&Failure::new(
                "ERR_IMPLEMENTATION_UNKNOWN",
                format!(
                    "no operation named {:?} in the application OBI, so its implementation cannot be served",
                    implementation.operation
                ),
            ));
        };
        if table.iter().any(|(key, _)| key == operation.key()) {
            return io.fail(&Failure::new(
                "ERR_IMPLEMENTATION_DUPLICATE",
                format!(
                    "operation {} has more than one implementation",
                    operation.key()
                ),
            ));
        }
        table.push((operation.key().to_owned(), *implementation));
    }
    // DECISION 3: the request names an operation, by key or alias, that an
    // implementation serves.
    let Some(name) = arguments.operation else {
        return io.fail(&Failure::new(
            "ERR_OPERATION_MISSING",
            "no operation was named",
        ));
    };
    let Some(operation) = document.operation_identified_by(&name) else {
        return io.fail(&Failure::new(
            "ERR_OPERATION_NOT_FOUND",
            format!("no operation named {name:?} in the application OBI"),
        ));
    };
    let Some((_, implementation)) = table.iter().find(|(key, _)| key == operation.key()) else {
        return io.fail(&Failure::new(
            "ERR_OPERATION_UNIMPLEMENTED",
            format!(
                "operation {} has no implementation in this host",
                operation.key()
            ),
        ));
    };
    // Host edge: read, run, convert once.
    let Some(argument) = arguments.document else {
        return io.fail(&cli::usage());
    };
    let input = match cli::read_document(&argument, config.limits.read_bound(), &mut *io.stdin) {
        Ok(input) => input,
        Err(failure) => return io.fail(&failure),
    };
    let validation = (implementation.run)(&input.bytes, &config.limits);
    io.print(&render::text(&validation, &input.name));
    render::exit_code(&validation)
}
