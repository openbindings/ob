//! The tools of tests/usage_kind.rs on Windows, where a script is no program. It
//! does what the script of the same name does on macOS and Linux, and leaves the
//! same files beside itself.
//!
//! tests/support/programs.rs compiles it, so it has no dependency. While it runs
//! it holds a file open that nobody else can open, and it ends after a minute
//! whatever becomes of the test.
use std::{
    env, fs,
    io::{self, Write},
    os::windows::fs::OpenOptionsExt,
    path::PathBuf,
    process::{Command, exit, id},
    thread,
    time::Duration,
};

struct Tool {
    /// Its folder, and its name without `.exe`.
    here: PathBuf,
    name: String,
}

fn main() {
    let file = env::current_exe().unwrap();
    let tool = Tool {
        here: file.parent().unwrap().to_owned(),
        name: file.file_stem().unwrap().to_str().unwrap().to_owned(),
    };
    thread::spawn(|| {
        thread::sleep(Duration::from_secs(60));
        exit(99);
    });
    let mut alive = fs::OpenOptions::new();
    let alive = alive.create(true).append(true).share_mode(0);
    let _alive = alive.open(tool.at(&format!("alive-{}", id()))).unwrap();
    if tool.has("notes.calls") {
        tool.add("starts", &depth());
        tool.calls("notes.calls");
    }
    match tool.name.as_str() {
        "stubborn" => {
            tool.put("stubborn.id", &id().to_string());
            wait(|| false);
        }
        "feed" => tool.feed(),
        _ => tool.notes(),
    }
}

impl Tool {
    fn at(&self, name: &str) -> PathBuf {
        self.here.join(name)
    }
    fn has(&self, name: &str) -> bool {
        self.at(name).exists()
    }
    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.at(name)).unwrap()
    }
    /// Adds a line to a file.
    fn add(&self, name: &str, line: &str) {
        let mut file = fs::OpenOptions::new();
        let mut file = file.create(true).append(true).open(self.at(name)).unwrap();
        file.write_all(format!("{line}\n").as_bytes()).unwrap();
    }
    /// Writes a file that is either not there or whole. A reader can be in the
    /// way of the new one for a moment.
    fn put(&self, name: &str, text: &str) {
        let new = self.at(&format!("{name}.new"));
        fs::write(&new, text).unwrap();
        while fs::rename(&new, self.at(name)).is_err() {
            thread::sleep(Duration::from_millis(1));
        }
    }

    fn notes(&self) {
        self.add("starts", "start");
        let words: Vec<_> = env::args().skip(1).collect();
        for word in &words {
            self.add("words", word);
        }
        let mut input = fs::File::create(self.at("input")).unwrap();
        io::copy(&mut io::stdin(), &mut input).unwrap();
        if words.first().is_some_and(|word| word == "wait") {
            self.put("ready", "");
            wait(|| false);
        }
        if self.has("fails") {
            eprintln!("notes: cannot open the notebook");
            exit(7);
        }
        print!("added");
    }

    /// Writes a line, and goes on as the file `then` says.
    fn feed(&self) {
        self.add("starts", &id().to_string());
        say("{\"n\":1}\n");
        match self.read("then").as_str() {
            "waits" => {
                wait(|| self.has("go"));
                say("{\"n\":2}\n");
                eprintln!("feed: no more");
                exit(self.read("end").parse().unwrap());
            }
            "breaks" => {
                say("oops\n{\"n\":3}\n");
                wait(|| false);
            }
            "rests" => wait(|| false),
            "repeats" => loop {
                say("1\n");
            },
            "calls" => {
                self.add("depths", &depth());
                // A circle that nothing ends is ended here.
                if self.read("depths").lines().count() >= 12 {
                    exit(9);
                }
                self.calls("feed.calls");
            }
            "floods" => {
                for line in 1..=20_000 {
                    say(&format!("\"{line:4096}\"\n"));
                    self.put("count", &line.to_string());
                }
            }
            then => panic!("{then}"),
        }
    }

    /// Runs what the lines of a file say, a program and its words, and ends as it
    /// does.
    fn calls(&self, name: &str) -> ! {
        let text = self.read(name);
        let mut lines = text.lines();
        let mut said = fs::OpenOptions::new();
        let said = said.create(true).append(true).open(self.at("said"));
        let ended = Command::new(lines.next().unwrap())
            .args(lines)
            .current_dir(&self.here)
            .stderr(said.unwrap())
            .status();
        exit(ended.unwrap().code().unwrap());
    }
}

fn depth() -> String {
    env::var("OB_PROGRAM_DEPTH").unwrap()
}
fn wait(ends: impl Fn() -> bool) {
    while !ends() {
        thread::sleep(Duration::from_millis(10));
    }
}
/// Ends this program once nobody reads, as SIGPIPE does elsewhere.
fn say(text: &str) {
    let mut out = io::stdout().lock();
    if out.write_all(text.as_bytes()).is_err() || out.flush().is_err() {
        exit(1);
    }
}
