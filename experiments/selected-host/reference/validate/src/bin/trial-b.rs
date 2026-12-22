//! [REUSABLE] Design B's CLI binary: the selected OBI, the one
//! implementation and ob's default limits, handed to the host.
use ob_host_trial::{
    b, native,
    shared::{APP_OBI, cli::Streams, config::Config},
};
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (mut stdin, mut stdout, mut stderr) = (
        std::io::stdin().lock(),
        std::io::stdout().lock(),
        std::io::stderr().lock(),
    );
    let mut io = Streams {
        stdin: &mut stdin,
        stdout: &mut stdout,
        stderr: &mut stderr,
    };
    let code = b::cli::run(
        &args,
        APP_OBI,
        &[native::VALIDATE_DOCUMENT],
        &Config::ob_default(),
        &mut io,
    );
    let _ = io.stdout.flush();
    ExitCode::from(code)
}
