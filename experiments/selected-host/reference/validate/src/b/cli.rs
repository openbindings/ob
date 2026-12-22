//! [REUSABLE] Design B's thin CLI over the service.
use crate::{
    b::service::Service,
    native::Implementation,
    shared::{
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
    let service = match Service::new(obi, implementations, config.limits) {
        Ok(service) => service,
        Err(failure) => return io.fail(&failure),
    };
    let resolved = match service.resolve(arguments.operation.as_deref()) {
        Ok(resolved) => resolved,
        Err(failure) => return io.fail(&failure),
    };
    let Some(argument) = arguments.document else {
        return io.fail(&cli::usage());
    };
    let input = match cli::read_document(&argument, service.limits().read_bound(), &mut *io.stdin) {
        Ok(input) => input,
        Err(failure) => return io.fail(&failure),
    };
    let validation = resolved.run(&input.bytes);
    io.print(&render::text(&validation, &input.name));
    render::exit_code(&validation)
}
