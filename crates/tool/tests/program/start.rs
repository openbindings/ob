//! The witness as a program.
#[path = "../promises/witness.rs"]
mod witness;

use std::{
    env,
    io::{self, IsTerminal, Read},
};

fn main() {
    leave_another();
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

/// With the word `leave` this starts itself again, to go on for longer, and ends.
/// Only a program can do that.
fn leave_another() {
    let words: Vec<_> = env::args().skip(1).collect();
    if let [record, act] = &words[..]
        && act == "leave"
    {
        println!("part");
        let mut other = std::process::Command::new(env::current_exe().unwrap());
        other.args([record, "last"]).spawn().unwrap();
        std::process::exit(4);
    }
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
/// Of the devices with characters, only a console is a terminal.
#[cfg(windows)]
fn is_null(input: &io::Stdin) -> bool {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{FILE_TYPE_CHAR, GetFileType};
    // SAFETY: the handle is this program's standard input.
    let kind = unsafe { GetFileType(input.as_raw_handle()) };
    kind == FILE_TYPE_CHAR && !input.is_terminal()
}
