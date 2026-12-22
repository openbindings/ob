//! [reusable] Thin CLI for design B: `refund-reusable <obi> <config> [operation] < input`.

use refund_trial::plumbing::{self, CliInvocation};
use refund_trial::reusable;
use std::sync::Arc;

fn main() {
    let outcome = CliInvocation::from_process().and_then(|cli| {
        let CliInvocation {
            obi,
            config,
            operation,
            token,
            input,
        } = cli;
        let service = Arc::new(config.service()?);
        let host = reusable::refund_host(&obi, service, Arc::new(config))?;
        Ok(host.cli(operation.as_deref(), token.as_deref(), &input))
    });
    let (body, code) = outcome.unwrap_or_else(|problem| plumbing::cli_outcome(Err(problem)));
    plumbing::finish_cli(&body, code)
}
