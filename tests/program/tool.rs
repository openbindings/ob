//! The tools of ob's tests on Windows, where a script is no program. It does what
//! the script of the same name does on macOS and Linux.
//!
//! tests/support/programs.rs compiles it, so it has no dependency. It ends after
//! two minutes whatever becomes of the test.
//!
//! For tests/usage_kind.rs its work is in its name, and it leaves the same files as
//! the script beside itself. While it runs it holds one of them open that nobody
//! else can open. For the other tests its work is written at the end of
//! its own file, so a copy of it does the same under any name, as with a script.
use std::{
    env, fs,
    io::{self, BufRead, Read, Write},
    os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
    path::{Path, PathBuf},
    process::{Command, Stdio, exit, id},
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
    thread::spawn(|| {
        thread::sleep(Duration::from_secs(120));
        exit(99);
    });
    if let Some(script) = script(&file) {
        script.runs();
        return;
    }
    let tool = Tool {
        here: file.parent().unwrap().to_owned(),
        name: file.file_stem().unwrap().to_str().unwrap().to_owned(),
    };
    let mut alive = fs::OpenOptions::new();
    let alive = alive.create(true).append(true).share_mode(0);
    let _alive = alive.open(tool.at(&format!("alive-{}", id()))).unwrap();
    // Only notes does. A tool of the ob that it calls has work of its own.
    if tool.name == "notes" && tool.has("notes.calls") {
        tool.add("starts", &depth());
        if tool.read("starts").lines().count() > 8 {
            exit(91);
        }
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
    fn add(&self, name: &str, line: &str) {
        add(&self.at(name), line);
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
            "counts" => {
                for line in 1..=300 {
                    say(&format!("\"{line:4096}\"\n"));
                }
                eprintln!("feed: no more");
                exit(4);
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
            .env("OB_CONFIG_DIR", self.at("config"))
            .stderr(said.unwrap())
            .status();
        exit(ended.unwrap().code().unwrap());
    }
}

fn depth() -> String {
    env::var("OB_PROGRAM_DEPTH").unwrap_or_else(|_| "absent".into())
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

/// The end of a file that has its work in it: the lines, their length and this.
const MARK: &[u8] = b"#ob-test-tool";

struct Script {
    /// The name that it was made with.
    name: String,
    /// The folder of the test's record.
    record: PathBuf,
    work: String,
    /// What the work needs to know.
    with: Vec<String>,
}

fn script(file: &Path) -> Option<Script> {
    let file = fs::read(file).unwrap();
    let rest = file.strip_suffix(MARK)?;
    let (rest, length) = rest.split_last_chunk().unwrap();
    let length = u32::from_le_bytes(*length) as usize;
    let text = str::from_utf8(&rest[rest.len() - length..]).unwrap();
    let mut lines = text.split('\n').map(str::to_owned);
    Some(Script {
        name: lines.next().unwrap(),
        record: lines.next().unwrap().into(),
        work: lines.next().unwrap(),
        with: lines.collect(),
    })
}

impl Script {
    fn runs(&self) {
        self.append("starts", &self.name);
        match self.work.as_str() {
            "ob" => self.ob(),
            // What it says can have the value of TOKEN in it.
            "says" => {
                io::copy(&mut io::stdin(), &mut io::sink()).unwrap();
                let token = env::var("TOKEN").unwrap_or_default();
                say(&format!("{}\n", self.with[0].replace("$TOKEN", &token)));
            }
            "reads" => say(&format!(
                "got <{}>\n",
                io::read_to_string(io::stdin()).unwrap()
            )),
            "acme" => self.acme(),
            "tells" => self.tells(),
            "gives" => gives(Path::new(&self.with[0])),
            "gives and ticks" => {
                let ticks = PathBuf::from(&self.with[1]);
                let ticks = thread::spawn(move || {
                    for _ in 0..1000 {
                        add(&ticks, ".");
                        thread::sleep(Duration::from_millis(20));
                    }
                });
                gives(Path::new(&self.with[0]));
                ticks.join().unwrap();
            }
            "ticks" => loop {
                add(Path::new(&self.with[0]), ".");
                thread::sleep(Duration::from_millis(50));
            },
            other => panic!("{other}"),
        }
    }
    fn append(&self, name: &str, line: &str) {
        add(&self.record.join(name), line);
    }

    /// Notes its first word and the TOKEN it gets, and writes them. One that waits
    /// does so before it writes.
    fn tells(&self) {
        io::copy(&mut io::stdin(), &mut io::sink()).unwrap();
        let folder = Path::new(&self.with[0]);
        let word = env::args().nth(1).unwrap_or_default();
        let told = format!("{word} {}", env::var("TOKEN").unwrap_or_default());
        add(&folder.join("ran"), &told);
        while self.with[1] == "waits" && folder.join("hold").exists() {
            thread::sleep(Duration::from_millis(20));
        }
        say(&format!("\"{told}\"\n"));
    }

    /// Stands for the program file of ob. ob is the test program, whose test
    /// harness writes to its standard output. So ob gets the real one as another
    /// handle.
    fn ob(&self) {
        // Ctrl-C is for ob. This waits for its end.
        let out = io::stdout().as_raw_handle();
        // SAFETY: the function does nothing, and lives as long as this process. The
        // handle is this process's own standard output.
        unsafe {
            assert_ne!(SetConsoleCtrlHandler(Some(goes_on), 1), 0);
            assert_ne!(SetHandleInformation(out, 1, 1), 0);
        }
        let words: Vec<_> = env::args().skip(1).collect();
        let ended = Command::new(&self.with[0])
            .args(["--exact", "loopback::the_ob", "--nocapture"])
            .env("OB_TEST_LOOPBACK_WORDS", words.join("\u{1f}"))
            .env("OB_TEST_LOOPBACK_RECORD", &self.record)
            .env("OB_TEST_LOOPBACK_FILE", &self.with[1])
            .env("OB_TEST_LOOPBACK_OUT", (out as usize).to_string())
            .stdout(Stdio::null())
            .status();
        exit(ended.unwrap().code().unwrap());
    }

    fn acme(&self) {
        let account = env::var("ACCOUNT").unwrap_or_default();
        match env::args().nth(1).unwrap().as_str() {
            "list" => say(&format!("{{\"account\":\"{account}\"}}\n")),
            "echo" => {
                let mut line = String::new();
                io::stdin().lock().read_line(&mut line).unwrap();
                say(&format!("{}\n", line.trim_end()));
            }
            "meet" => {
                let other = env::var("OTHER").unwrap();
                fs::write(self.record.join(format!("met-{account}")), "").unwrap();
                let met = self.record.join(format!("met-{other}"));
                let mut at = 0;
                while !met.exists() {
                    at += 1;
                    if at > 500 {
                        exit(9);
                    }
                    thread::sleep(Duration::from_millis(20));
                }
                say(&format!("{{\"met\":\"{other}\"}}\n"));
            }
            "fails" => {
                eprintln!("no such {account}");
                exit(5);
            }
            "feed" => {
                let lines = env::var("LINES_TO_GIVE").map_or(3, |lines| lines.parse().unwrap());
                let pad = env::var("PAD").unwrap_or_default();
                let mut fed = fs::OpenOptions::new();
                let fed = fed.create(true).append(true);
                let mut fed = fed.open(self.record.join("fed")).unwrap();
                for at in 0..lines {
                    say(&format!("{{\"at\":{at},\"pad\":\"{pad}\"}}\n"));
                    fed.write_all(format!("{at}\n").as_bytes()).unwrap();
                }
            }
            _ => {}
        }
    }
}

/// Writes all of a file, and ends this program once nobody reads.
fn gives(file: &Path) {
    let mut file = fs::File::open(file).unwrap();
    let mut chunk = vec![0; 64 << 10];
    let mut out = io::stdout().lock();
    loop {
        let read = file.read(&mut chunk).unwrap();
        if read == 0 {
            break;
        }
        if out.write_all(&chunk[..read]).is_err() {
            exit(1);
        }
    }
    let _ = out.flush();
}
/// Adds a line to a file. If its folder has gone, the test has ended.
fn add(file: &Path, line: &str) {
    let mut open = fs::OpenOptions::new();
    let Ok(mut file) = open.create(true).append(true).open(file) else {
        exit(1);
    };
    file.write_all(format!("{line}\n").as_bytes()).unwrap();
}

extern "system" fn goes_on(_: u32) -> i32 {
    1
}
unsafe extern "system" {
    fn SetConsoleCtrlHandler(handler: Option<extern "system" fn(u32) -> i32>, add: i32) -> i32;
    fn SetHandleInformation(handle: std::os::windows::io::RawHandle, which: u32, set: u32) -> i32;
}
