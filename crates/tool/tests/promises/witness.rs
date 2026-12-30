//! The tool of the promise tests. It is one function, so that a program and
//! code in this process can both be it. The first word is a folder for what it
//! saw, the second says what to do.
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    path::Path,
    thread,
    time::Duration,
};

/// What the tool is given, however it is reached.
pub struct Given<'a> {
    pub words: Vec<String>,
    /// `None` is no input.
    pub input: Option<&'a mut dyn Read>,
    pub output: &'a mut dyn Write,
    pub messages: &'a mut dyn Write,
    pub terminal: bool,
    pub folder: String,
    pub environment: Vec<(String, String)>,
}

/// A run of the tool: the exit status it asks for.
pub fn witness(given: Given<'_>) -> i32 {
    let (record, rest) = given.words.split_first().unwrap();
    let record = Path::new(record);
    append(&record.join("starts"), b".");
    let number = |at: usize| rest[at].parse().unwrap();
    match rest[0].as_str() {
        "tell" => {
            let input = given.input.map(|input| {
                let mut read = Vec::new();
                input.read_to_end(&mut read).unwrap();
                read
            });
            let mut environment = given.environment;
            environment.sort_unstable();
            let (words, input) = (&rest[1..], input.as_deref());
            let (terminal, folder) = (given.terminal, given.folder);
            // What the promises expect.
            let saw = format!("{words:?}\n{input:?}\n{terminal}\n{folder}\n{environment:?}");
            fs::write(record.join("saw"), saw).unwrap();
            0
        }
        "exit" => rest[1].parse().unwrap(),
        // Bytes of output, then bytes of messages.
        "write" => {
            let text = |n: usize| (0..n).map(|i| (i % 251) as u8).collect::<Vec<_>>();
            let _ = given.messages.write_all(&text(number(2)));
            match given.output.write_all(&text(number(1))) {
                Ok(()) => 0,
                Err(_) => 98,
            }
        }
        // Lines of 16 KiB, each noted once it is written.
        "lines" => {
            for _ in 0..number(1) {
                let mut line = vec![b'x'; (16 << 10) - 1];
                line.push(b'\n');
                if given.output.write_all(&line).is_err() || given.output.flush().is_err() {
                    return 96;
                }
                append(&record.join("written"), b".");
            }
            0
        }
        // Each line of the input with a mark behind it, until that ends.
        "answer" => {
            let mut lines = BufReader::new(given.input.unwrap());
            let mut line = String::new();
            while lines.read_line(&mut line).unwrap() > 0 {
                let answer = format!("{}!\n", line.trim_end());
                given.output.write_all(answer.as_bytes()).unwrap();
                given.output.flush().unwrap();
                line.clear();
            }
            given.messages.write_all(b"ended\n").unwrap();
            rest[1].parse().unwrap()
        }
        // Say that it is there, and end once another run is there too.
        "meet" => {
            append(&record.join(&rest[1]), b".");
            for _ in 0..1000 {
                if record.join(&rest[2]).exists() {
                    return 0;
                }
                thread::sleep(Duration::from_millis(10));
            }
            95
        }
        // Go on until stopped, but no longer than a minute.
        "last" => {
            for _ in 0..6000 {
                append(&record.join("ticks"), b".");
                if given.output.write_all(b".").is_err() || given.output.flush().is_err() {
                    break;
                }
                thread::sleep(Duration::from_millis(10));
            }
            97
        }
        other => panic!("no act {other}"),
    }
}

fn append(file: &Path, bytes: &[u8]) {
    let mut open = fs::OpenOptions::new();
    let mut file = open.create(true).append(true).open(file).unwrap();
    file.write_all(bytes).unwrap();
}
