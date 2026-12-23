//! The program the tests run. It appends its process ID to `starts` in the
//! folder it runs in, then takes the steps its words name. Whatever becomes
//! of the test, it ends after a minute.
use std::{
    env, fs,
    io::{self, Read, Write},
    process::{Command, Stdio, exit},
    thread,
    time::Duration,
};

fn main() {
    let words: Vec<String> = env::args().skip(1).collect();
    #[cfg(unix)]
    if let Some(("deaf", rest)) = words
        .split_first()
        .map(|(first, rest)| (first.as_str(), rest))
    {
        deaf(rest);
    }
    thread::spawn(|| {
        thread::sleep(Duration::from_secs(60));
        exit(99);
    });
    let mut starts = fs::OpenOptions::new();
    let mut starts = starts.create(true).append(true).open("starts").unwrap();
    starts
        .write_all(format!("{}\n", std::process::id()).as_bytes())
        .unwrap();
    let mut words = words.into_iter();
    while let Some(word) = words.next() {
        let (step, value) = word.split_once('=').unwrap_or((&word, ""));
        match step {
            "say" => write(&mut io::stdout(), value.as_bytes()),
            "warn" => write(&mut io::stderr(), value.as_bytes()),
            // The words after this one, exactly.
            "echo" => {
                for word in words.by_ref() {
                    write(&mut io::stdout(), format!("{word}\0").as_bytes());
                }
            }
            "fill" => write(&mut io::stdout(), &vec![b'x'; value.parse().unwrap()]),
            "flood" => endless(&mut io::stdout()),
            "flood-stderr" => endless(&mut io::stderr()),
            "copy" => each_chunk(|chunk| {
                write(&mut io::stdout(), chunk);
                write(&mut io::stderr(), chunk);
            }),
            // Read slowly, and leave a file once the input has ended.
            "sip" => {
                each_chunk(|_| thread::sleep(Duration::from_millis(5)));
                fs::write("whole", "").unwrap();
            }
            "child" => drop(this(value).spawn().unwrap()),
            "child-apart" => drop(
                this(value)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                    .unwrap(),
            ),
            "child-warns" => drop(this(value).stdout(Stdio::null()).spawn().unwrap()),
            #[cfg(unix)]
            "input" => {
                use std::os::{fd::AsFd, unix::fs::FileTypeExt};
                let input = io::stdin().as_fd().try_clone_to_owned().unwrap();
                let kind = fs::File::from(input).metadata().unwrap().file_type();
                let kind = match (kind.is_fifo(), kind.is_char_device()) {
                    (true, _) => "pipe",
                    (_, true) => "device",
                    _ => "other",
                };
                write(&mut io::stdout(), kind.as_bytes());
            }
            "terminal" => {
                let found = fs::File::open("/dev/tty").is_ok();
                write(&mut io::stdout(), format!("terminal {found}").as_bytes());
            }
            #[cfg(unix)]
            "leads" => {
                let id = Some(rustix::process::getpid());
                let session = rustix::process::getsid(None).ok() == id;
                write(&mut io::stdout(), format!("leads {session} ").as_bytes());
            }
            "sleep" => thread::sleep(Duration::from_secs(60)),
            "exit" => exit(value.parse().unwrap()),
            _ => panic!("no step {step}"),
        }
    }
}

/// This program again, with the steps `steps` names between commas.
fn this(steps: &str) -> Command {
    let mut command = Command::new(env::current_exe().unwrap());
    command.args(steps.split(','));
    command
}

/// Take the rest of the steps as a program that ignores the signal that asks
/// it to end.
#[cfg(unix)]
fn deaf(rest: &[String]) -> ! {
    use std::os::unix::process::CommandExt;
    let mut shell = Command::new("/bin/sh");
    shell.args(["-c", r#"trap '' TERM; exec "$0" "$@""#]);
    let error = shell.arg(env::current_exe().unwrap()).args(rest).exec();
    panic!("{error}");
}

/// Write all of it, or end quietly if nothing reads it any more.
fn write(to: &mut impl Write, bytes: &[u8]) {
    if to.write_all(bytes).and_then(|()| to.flush()).is_err() {
        exit(98);
    }
}

fn endless(to: &mut impl Write) {
    loop {
        write(to, &[b'x'; 8192]);
    }
}

fn each_chunk(mut take: impl FnMut(&[u8])) {
    let mut chunk = [0; 8192];
    loop {
        match io::stdin().read(&mut chunk).unwrap() {
            0 => return,
            n => take(&chunk[..n]),
        }
    }
}
