//! validate13: the validation supplier as a process (`apps13::validate`).
use std::{ffi::OsString, io, process::ExitCode};

fn main() -> ExitCode {
    // A non-UTF-8 argument names no framing, so it is refused as usage.
    let args = std::env::args_os()
        .skip(1)
        .map(OsString::into_string)
        .collect::<Result<Vec<_>, _>>()
        .unwrap_or_else(|_| vec![String::new()]);
    ExitCode::from(apps13::validate::run(
        &args,
        &mut io::stdin().lock(),
        &mut io::stdout().lock(),
        &mut io::stderr().lock(),
    ))
}
