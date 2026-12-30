//! The program the tests run. It appends its process ID to `starts` in the
//! folder it runs in, then takes the steps its words name. Whatever becomes
//! of the test, it ends after a minute. On Windows it also holds a file of its
//! own open until it ends, however it does.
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
    #[cfg(windows)]
    let _alive = {
        use std::os::windows::fs::OpenOptionsExt;
        let mut alive = fs::OpenOptions::new();
        let alive = alive.create(true).append(true).share_mode(0);
        alive.open(format!("alive-{}", std::process::id())).unwrap()
    };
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
            // As many blocks of 4 KiB, and after each a byte more in a file.
            "counted" => {
                for _ in 0..value.parse().unwrap() {
                    write(&mut io::stdout(), &[b'x'; 4096]);
                    let mut count = fs::OpenOptions::new();
                    let count = count.create(true).append(true).open("count");
                    count.unwrap().write_all(b"x").unwrap();
                }
            }
            // A write of no bytes, which Windows passes on to the reader.
            "nothing" => assert_eq!(output().write(&[]).unwrap(), 0),
            "pause" => thread::sleep(Duration::from_millis(value.parse().unwrap())),
            "flood" => endless(&mut io::stdout()),
            "flood-stderr" => endless(&mut io::stderr()),
            "flood-stderr-beside" => drop(thread::spawn(|| endless(&mut io::stderr()))),
            "copy" => each_chunk(|chunk| {
                write(&mut io::stdout(), chunk);
                write(&mut io::stderr(), chunk);
            }),
            // Each line of the input with a mark behind it, until that ends.
            "answer" => {
                for line in io::stdin().lines() {
                    write(
                        &mut io::stdout(),
                        format!("{}!\n", line.unwrap()).as_bytes(),
                    );
                }
            }
            // Read slowly, and leave a file once the input has ended.
            "sip" => {
                each_chunk(|_| thread::sleep(Duration::from_millis(5)));
                fs::write("whole", "").unwrap();
            }
            "child" => drop(this(value).spawn().unwrap()),
            "child-apart" => {
                keep_streams();
                drop(apart(value).spawn().unwrap());
            }
            "child-warns" => {
                keep_streams();
                drop(this(value).stdout(Stdio::null()).spawn().unwrap());
            }
            // Start this again and end, until the test says that the stop is over.
            // Without that, end at that time in milliseconds.
            #[cfg(windows)]
            "hop" => {
                while !fs::exists("stopped").unwrap() {
                    if now() > value.parse().unwrap() || apart(&word).spawn().is_ok() {
                        exit(0);
                    }
                }
                let mut survived = fs::OpenOptions::new();
                let survived = survived.create(true).append(true).open("survived");
                survived.unwrap().write_all(b"x").unwrap();
            }
            #[cfg(windows)]
            "child-careless" => drop(apart(value).spawn().unwrap()),
            #[cfg(windows)]
            "child-detached" => {
                use std::os::windows::process::CommandExt;
                use windows_sys::Win32::System::Threading as flags;
                let mut child = apart(value);
                child.creation_flags(flags::DETACHED_PROCESS | flags::CREATE_NEW_PROCESS_GROUP);
                drop(child.spawn().unwrap());
            }
            #[cfg(windows)]
            "child-outside" => {
                use std::os::windows::process::CommandExt;
                use windows_sys::Win32::System::Threading::CREATE_BREAKAWAY_FROM_JOB;
                let child = apart(value)
                    .creation_flags(CREATE_BREAKAWAY_FROM_JOB)
                    .spawn();
                let child = child.map(drop).map_err(|why| why.kind());
                write(&mut io::stdout(), format!("{child:?}").as_bytes());
            }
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
            #[cfg(windows)]
            "input" => {
                use std::os::windows::io::AsRawHandle;
                use windows_sys::Win32::Storage::FileSystem as files;
                // SAFETY: the handle is this program's standard input.
                let kind = match unsafe { files::GetFileType(io::stdin().as_raw_handle()) } {
                    files::FILE_TYPE_PIPE => "pipe",
                    files::FILE_TYPE_CHAR => "device",
                    _ => "other",
                };
                write(&mut io::stdout(), kind.as_bytes());
            }
            // The words after this one, as the C runtime reads them.
            #[cfg(windows)]
            "echo-c" => {
                let all = c_words();
                let after = all.iter().position(|word| word == "echo-c").unwrap() + 1;
                for word in &all[after..] {
                    write(&mut io::stdout(), format!("{word}\0").as_bytes());
                }
                return;
            }
            #[cfg(windows)]
            "variables" => {
                for (name, value) in env::vars_os() {
                    let line = [
                        name.as_encoded_bytes(),
                        b"=",
                        value.as_encoded_bytes(),
                        b"\0",
                    ];
                    write(&mut io::stdout(), &line.concat());
                }
            }
            #[cfg(windows)]
            "folder" => {
                let folder = env::current_dir().unwrap();
                write(&mut io::stdout(), folder.to_str().unwrap().as_bytes());
            }
            // Who shares its console.
            #[cfg(windows)]
            "console" => {
                let mut all = [0; 64];
                // SAFETY: it writes as many numbers as it is told there is room for.
                let count = unsafe {
                    windows_sys::Win32::System::Console::GetConsoleProcessList(all.as_mut_ptr(), 64)
                };
                let count = count.min(64) as usize;
                let alone = all[..count] == [std::process::id()];
                write(
                    &mut io::stdout(),
                    format!("{count}, alone {alone}").as_bytes(),
                );
            }
            #[cfg(unix)]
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
            // Windows has no signal to ignore.
            #[cfg(windows)]
            "deaf" => {}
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

/// The same with no stream of this one.
fn apart(steps: &str) -> Command {
    let mut command = this(steps);
    command.stdin(Stdio::null());
    command.stdout(Stdio::null()).stderr(Stdio::null());
    command
}

/// Do as a program must on Windows so that what it starts has no stream but
/// those it is given.
fn keep_streams() {
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::{HANDLE_FLAG_INHERIT, SetHandleInformation};
        let streams = [
            io::stdin().as_raw_handle(),
            io::stdout().as_raw_handle(),
            io::stderr().as_raw_handle(),
        ];
        for stream in streams {
            // SAFETY: the handle is one of this program's own.
            assert_ne!(
                unsafe { SetHandleInformation(stream, HANDLE_FLAG_INHERIT, 0) },
                0
            );
        }
    }
}

#[cfg(windows)]
fn now() -> u128 {
    let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    since.unwrap().as_millis()
}

/// This program's standard output without the buffer.
fn output() -> fs::File {
    #[cfg(unix)]
    use std::os::fd::{AsFd as _, OwnedFd as Owned};
    #[cfg(windows)]
    use std::os::windows::io::{AsHandle as _, OwnedHandle as Owned};
    let output = io::stdout();
    #[cfg(unix)]
    let output: Owned = output.as_fd().try_clone_to_owned().unwrap();
    #[cfg(windows)]
    let output: Owned = output.as_handle().try_clone_to_owned().unwrap();
    output.into()
}

/// What `main` in C gets. This is the C runtime's own reading of the line, where
/// `env::args` is Rust's.
#[cfg(windows)]
fn c_words() -> Vec<String> {
    use std::{ffi::OsString, os::windows::ffi::OsStringExt};
    unsafe extern "C" {
        fn _configure_wide_argv(mode: i32) -> i32;
        fn __p___argc() -> *mut i32;
        fn __p___wargv() -> *mut *mut *mut u16;
    }
    // SAFETY: once it is told to, the runtime keeps so many texts, each with a
    // zero at its end, and nothing else here changes them.
    unsafe {
        assert_eq!(_configure_wide_argv(1), 0);
        let (count, words) = (*__p___argc(), *__p___wargv());
        let word = |at: i32| {
            let word = *words.add(at as usize);
            let length = (0..).take_while(|&i| *word.add(i) != 0).count();
            OsString::from_wide(std::slice::from_raw_parts(word, length))
        };
        (0..count)
            .map(|at| word(at).into_string().unwrap())
            .collect()
    }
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
