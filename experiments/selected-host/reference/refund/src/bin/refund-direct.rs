//! [direct] Thin CLI for design A: `refund-direct <obi> <config> [operation] < input`.

use refund_trial::{direct, plumbing};

fn main() {
    let (body, code) = match plumbing::CliInvocation::from_process() {
        Ok(cli) => match cli.config.service() {
            Ok(service) => direct::cli(
                &cli.obi,
                &service,
                &cli.config,
                cli.operation.as_deref(),
                cli.token.as_deref(),
                &cli.input,
            ),
            Err(problem) => plumbing::cli_outcome(Err(problem)),
        },
        Err(problem) => plumbing::cli_outcome(Err(problem)),
    };
    plumbing::finish_cli(&body, code)
}
