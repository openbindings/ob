//! refund13: the refund supplier as a process (`apps13::refund`).
use std::{ffi::OsString, io, process::ExitCode};

fn main() -> ExitCode {
    // A non-UTF-8 argument is no usable path, so it is refused as usage.
    let args = std::env::args_os()
        .skip(1)
        .map(OsString::into_string)
        .collect::<Result<Vec<_>, _>>()
        .unwrap_or_else(|_| vec![String::new()]);
    ExitCode::from(apps13::refund::run(
        &args,
        &mut io::stdin().lock(),
        &mut io::stdout().lock(),
        &mut io::stderr().lock(),
    ))
}
