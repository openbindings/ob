//! The witness as a program.
#[path = "../promises/witness.rs"]
mod witness;

use std::{
    env,
    io::{self, IsTerminal, Read},
};

fn main() {
    let mut stdin = io::stdin();
    let null = is_null(&stdin);
    let input: Option<&mut dyn Read> = (!null).then_some(&mut stdin);
    let status = witness::witness(witness::Given {
        words: env::args().skip(1).collect(),
        input,
        output: &mut io::stdout(),
        messages: &mut io::stderr(),
        terminal: io::stdout().is_terminal(),
        folder: env::current_dir().unwrap().to_str().unwrap().into(),
        environment: env::vars().collect(),
    });
    std::process::exit(status);
}

/// Whether the input is the null device, which is no input at all.
#[cfg(unix)]
fn is_null(input: &io::Stdin) -> bool {
    use std::os::{
        fd::AsFd,
        unix::fs::{FileTypeExt, MetadataExt},
    };
    let input = std::fs::File::from(input.as_fd().try_clone_to_owned().unwrap());
    let input = input.metadata().unwrap();
    let null = std::fs::metadata("/dev/null").unwrap();
    input.file_type().is_char_device() && input.rdev() == null.rdev()
}
#[cfg(not(unix))]
fn is_null(_: &io::Stdin) -> bool {
    false
}
