//! The delivery that starts a program.
mod promises;

use ob_tool::{Deliver, Limits, NotStarted, NotWhole, Process, Run, Start, Status, Tool};
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::{
    cell::RefCell,
    fs,
    future::{Ready, ready},
    path::{Path, PathBuf},
};

const WITNESS: &str = env!("CARGO_BIN_EXE_ob-tool-witness");

/// A folder of the system with programs, and one of them that fails.
const TOOLS: &str = if cfg!(windows) {
    r"C:\Windows\System32"
} else {
    "/usr/bin"
};
const FAILS: &str = if cfg!(windows) { "where" } else { "false" };

type Allow = fn(&Start<'_>) -> Ready<Result<(), String>>;

struct Programs(Tool);
impl promises::Bench for Programs {
    fn asking<A: AsyncFn(&Start<'_>) -> Result<(), String>>(&self, allow: A) -> impl Deliver {
        let folders = [Path::new(TOOLS), Path::new(WITNESS).parent().unwrap()];
        let path = std::env::join_paths(folders).unwrap();
        Process {
            path,
            allow,
            outlived: || {},
        }
    }
    fn tool(&self) -> Tool {
        self.0.clone()
    }
    fn adds(&self, run: &Run) -> Option<(String, String)> {
        run.environment
            .is_none()
            .then(|| (ob_tool::DEPTH.into(), "1".into()))
    }
}

#[tokio::test(flavor = "current_thread")]
async fn a_program_found_by_its_name_keeps_the_promises() {
    let tool = Tool {
        name: "ob-tool-witness".into(),
        program: None,
    };
    promises::kept_by(&Programs(tool)).await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_program_file_that_is_named_is_the_one_that_runs() {
    // The file has another name, and the one of its name on the path fails.
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("other");
    fs::copy(WITNESS, &file).unwrap();
    let mut run = plain(FAILS, &[folder.path().to_str().unwrap(), "exit", "3"]);
    run.tool.program = Some(file);
    assert_eq!(status(run).await, Ok(Status::Exit(3)));
}

#[tokio::test(flavor = "current_thread")]
async fn a_program_starts_only_once_it_is_allowed() {
    let folder = tempfile::tempdir().unwrap();
    let asked = RefCell::new(Vec::new());
    let words = [folder.path().to_str().unwrap(), "exit", "0"];
    for answer in [Err("ob was not allowed to run".to_owned()), Ok(())] {
        let delivery = Process {
            path: PathBuf::from(WITNESS).parent().unwrap().into(),
            outlived: || {},
            allow: async |start: &Start<'_>| {
                assert!(!folder.path().join("starts").exists());
                asked.borrow_mut().push((
                    start.file.to_owned(),
                    start.words.to_vec(),
                    start.folder.to_owned(),
                ));
                answer.clone()
            },
        };
        let run = plain("ob-tool-witness", &words);
        let result = delivery.deliver(run, &Limits::default()).await;
        assert_eq!(result.is_ok(), answer.is_ok());
        if let Err(why) = answer {
            assert_eq!(result, Err(NotStarted::Refused(why)));
            assert!(!folder.path().join("starts").exists());
        }
    }
    let start = (
        PathBuf::from(WITNESS),
        words.map(str::to_owned).to_vec(),
        std::env::current_dir().unwrap(),
    );
    assert_eq!(asked.into_inner(), [start.clone(), start]);
}

/// The same on Windows, where a script needs a shell and nothing has a permission
/// to be executed that could be missing.
#[cfg(windows)]
#[tokio::test(flavor = "current_thread")]
async fn what_cannot_start_on_windows_is_said_in_its_words() {
    let folder = tempfile::tempdir().unwrap();
    let at = |name: &str| folder.path().join(name);
    // In the language of this computer, without the number.
    let system = |number| {
        let said = std::io::Error::from_raw_os_error(number).to_string();
        said.replace(&format!(" (os error {number})"), "")
    };
    let refused = |why: String| Err(NotStarted::Refused(format!("tool did not start: {why}")));
    let script = "is a script that Windows runs through its shell, which can change the words";
    for (name, why) in [
        ("lines", "is not a program that this computer can start"),
        ("a.CMD", script),
    ] {
        fs::write(at(name), "echo ran> proof\r\n").unwrap();
        let mut run = plain("tool", &[]);
        run.tool.program = Some(at(name));
        let why = format!("{} {why}", at(name).display());
        assert_eq!(status(run).await, refused(why));
    }
    let mut run = plain("tool", &[]);
    run.tool.program = Some(at("missing"));
    assert_eq!(status(run.clone()).await, refused(system(2)));
    run.tool.program = Some(WITNESS.into());
    run.folder = Some(at("gone"));
    let why = format!("folder {}: {}", at("gone").display(), system(2));
    assert_eq!(status(run).await, refused(why));

    // The first that a shell would take is a script.
    fs::write(at("tool.cmd"), "echo ran> proof\r\n").unwrap();
    let on_path = || {
        let delivery = Process {
            path: folder.path().into(),
            outlived: || {},
            allow: (|_| ready(Ok(()))) as Allow,
        };
        async move {
            let limits = Limits::default();
            let ended = delivery.deliver(plain("tool", &[]), &limits).await;
            ended.map(|ended| ended.status)
        }
    };
    let why = format!("{} {script}", at("tool.cmd").display());
    assert_eq!(on_path().await, refused(why));

    // A program, and not for this user. Everyone goes by a number here.
    fs::copy(WITNESS, at("tool.exe")).unwrap();
    let mut deny = std::process::Command::new("icacls");
    let deny = deny.arg(at("tool.exe")).args(["/deny", "*S-1-1-0:(X)"]);
    let deny = deny.output().unwrap();
    assert!(deny.status.success(), "{deny:?}");
    let why = format!(
        "the system did not allow the start of {}: {}",
        at("tool.exe").display(),
        system(5)
    );
    assert_eq!(on_path().await, refused(why));
    assert!(!at("proof").exists());
}

/// Unix only: interpreters and permissions. Windows has a test of its own.
#[cfg(unix)]
#[tokio::test(flavor = "current_thread")]
async fn what_cannot_start_is_said_in_the_words_of_the_system() {
    let folder = tempfile::tempdir().unwrap();
    let at = |name: &str| folder.path().join(name);
    let refused = |why: String| Err(NotStarted::Refused(why));
    let mut run = plain("tool", &[]);
    run.tool.program = Some(at("missing"));
    let why = "tool did not start: No such file or directory";
    assert_eq!(status(run.clone()).await, refused(why.into()));
    run.tool.program = Some("/usr/bin/true".into());
    run.folder = Some(at("gone"));
    let why = format!(
        "tool did not start: folder {}: No such file or directory",
        at("gone").display()
    );
    assert_eq!(status(run).await, refused(why));

    for (name, text, why) in [
        (
            "lines",
            "echo ran\n",
            "FILE is not a program that this computer can start. If it is a script, its first line must name its interpreter, such as #!/bin/sh",
        ),
        (
            "script",
            "#!/nowhere/sh\n",
            "what starts FILE is missing, such as the interpreter that its first line names",
        ),
    ] {
        fs::write(at(name), text).unwrap();
        fs::set_permissions(at(name), fs::Permissions::from_mode(0o755)).unwrap();
        let mut run = plain("tool", &[]);
        run.tool.program = Some(at(name));
        let why = why.replace("FILE", at(name).to_str().unwrap());
        assert_eq!(
            status(run).await,
            refused(format!("tool did not start: {why}"))
        );
    }

    fs::write(at("tool"), "").unwrap();
    fs::set_permissions(at("tool"), fs::Permissions::from_mode(0o644)).unwrap();
    let delivery = Process {
        path: folder.path().into(),
        outlived: || {},
        allow: (|_| ready(Ok(()))) as Allow,
    };
    let result = delivery
        .deliver(plain("tool", &[]), &Limits::default())
        .await;
    let why = format!(
        "tool did not start: {} is not executable",
        at("tool").display()
    );
    assert_eq!(result.map(|ended| ended.status), refused(why));

    // The file is executable, and not for this user.
    fs::set_permissions(at("tool"), fs::Permissions::from_mode(0o011)).unwrap();
    let result = delivery
        .deliver(plain("tool", &[]), &Limits::default())
        .await;
    let why = format!(
        "tool did not start: the system did not allow the start of {}: Permission denied",
        at("tool").display()
    );
    assert_eq!(result.map(|ended| ended.status), refused(why));
}

/// Unix only: on Windows every end has a status.
#[cfg(unix)]
#[tokio::test(flavor = "current_thread")]
async fn an_end_without_a_status_is_said() {
    let delivery = Process {
        path: "/bin".into(),
        outlived: || {},
        allow: (|_| ready(Ok(()))) as Allow,
    };
    let run = plain("sh", &["-c", "echo part; kill -9 $$"]);
    let ended = delivery.deliver(run, &Limits::default()).await.unwrap();
    assert_eq!(
        ended.status,
        Status::Unknown("was ended by signal 9".into())
    );
    assert_eq!(ended.output, Ok(b"part\n".to_vec()));
}

#[tokio::test(flavor = "current_thread")]
async fn an_output_that_stays_open_is_said() {
    let folder = tempfile::tempdir().unwrap();
    let delivery = Process {
        path: PathBuf::from(WITNESS).parent().unwrap().into(),
        outlived: || {},
        allow: (|_| ready(Ok(()))) as Allow,
    };
    let run = plain(
        "ob-tool-witness",
        &[folder.path().to_str().unwrap(), "leave"],
    );
    let ended = delivery.deliver(run, &Limits::default()).await.unwrap();
    assert_eq!(ended.status, Status::Exit(4));
    assert_eq!(ended.output, Err(NotWhole::Open));
}

fn plain(name: &str, words: &[&str]) -> Run {
    Run {
        tool: Tool {
            name: name.into(),
            program: None,
        },
        words: words.iter().map(|&word| word.to_owned()).collect(),
        input: None,
        folder: None,
        environment: None,
    }
}

async fn status(run: Run) -> Result<Status, NotStarted> {
    let delivery = Process {
        path: TOOLS.into(),
        outlived: || {},
        allow: (|_| ready(Ok(()))) as Allow,
    };
    let ended = delivery.deliver(run, &Limits::default()).await;
    ended.map(|ended| ended.status)
}
