//! Ends as the files beside it say, and records what it was given.
use std::{
    env, fs,
    io::{self, IsTerminal, Read, Write},
    path::PathBuf,
    process::{Command, exit},
    thread,
    time::Duration,
};

fn main() {
    let me = PathBuf::from(env::args_os().next().unwrap());
    let beside = |name: &str| me.with_file_name(name);
    if env::args().nth(1).as_deref() == Some("hold the output") {
        thread::sleep(Duration::from_secs(20));
        return;
    }
    let mut starts = fs::OpenOptions::new();
    let mut starts = starts
        .create(true)
        .append(true)
        .open(beside("starts"))
        .unwrap();
    starts.write_all(b".").unwrap();
    let words: Vec<_> = env::args().skip(1).collect();
    let variables: Vec<_> = env::vars()
        .map(|(name, value)| format!("{name}={value}"))
        .collect();
    fs::write(beside("word-count"), words.len().to_string()).unwrap();
    fs::write(beside("words"), words.join("\0")).unwrap();
    fs::write(beside("variables"), variables.join("\0")).unwrap();
    fs::write(
        beside("folder"),
        env::current_dir().unwrap().to_str().unwrap(),
    )
    .unwrap();
    if !beside("ignores-input").exists() {
        let mut input = Vec::new();
        io::stdin().read_to_end(&mut input).unwrap();
        fs::write(beside("input"), input).unwrap();
    }
    if beside("leaves-output-open").exists() {
        drop(Command::new(&me).arg("hold the output").spawn().unwrap());
    }
    let output = match io::stdout().is_terminal() {
        true => "terminal",
        false => "output",
    };
    io::stdout()
        .write_all(&fs::read(beside(output)).unwrap())
        .unwrap();
    let end = fs::read_to_string(beside("end")).unwrap();
    if let Some(signal) = end.strip_prefix("signal ") {
        let id = std::process::id().to_string();
        Command::new("/bin/kill")
            .args([&format!("-{signal}"), &id])
            .status()
            .unwrap();
        thread::sleep(Duration::from_secs(20));
    }
    // A status of Windows, which is given as text.
    if let Some(status) = end.strip_prefix("\"0x") {
        let status = u32::from_str_radix(status.trim_end_matches('"'), 16);
        exit(status.unwrap().cast_signed());
    }
    exit(end.parse().unwrap());
}
