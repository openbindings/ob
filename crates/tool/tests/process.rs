//! The delivery that starts a program.
#![cfg(unix)]
mod promises;

use ob_tool::{Deliver, Limits, NotStarted, NotWhole, Process, Run, Start, Status, Tool};
use std::{
    cell::RefCell,
    ffi::OsString,
    fs,
    future::{Ready, ready},
    os::unix::fs::PermissionsExt,
    path::PathBuf,
};

const WITNESS: &str = env!("CARGO_BIN_EXE_ob-tool-witness");

type Allow = fn(&Start<'_>) -> Ready<Result<(), String>>;

struct Programs(Tool);
impl promises::Bench for Programs {
    fn asking<A: AsyncFn(&Start<'_>) -> Result<(), String>>(&self, allow: A) -> impl Deliver {
        let mut path = OsString::from("/usr/bin:/bin:");
        path.push(PathBuf::from(WITNESS).parent().unwrap());
        Process { path, allow }
    }
    fn tool(&self) -> Tool {
        self.0.clone()
    }
    fn adds(&self, _: &Run) -> Option<(String, String)> {
        Some((ob_tool::DEPTH.into(), "1".into()))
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
    let mut run = plain("false", &[folder.path().to_str().unwrap(), "exit", "3"]);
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

#[tokio::test(flavor = "current_thread")]
async fn an_end_without_a_status_or_with_open_output_is_said() {
    let end = |script| async move {
        let delivery = Process {
            path: "/bin".into(),
            allow: (|_| ready(Ok(()))) as Allow,
        };
        let run = plain("sh", &["-c", script]);
        delivery.deliver(run, &Limits::default()).await.unwrap()
    };
    let ended = end("echo part; kill -9 $$").await;
    assert_eq!(
        ended.status,
        Status::Unknown("was ended by signal 9".into())
    );
    assert_eq!(ended.output, Ok(b"part\n".to_vec()));
    let ended = end("echo part; sleep 60 & exit 4").await;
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
        path: "/usr/bin".into(),
        allow: (|_| ready(Ok(()))) as Allow,
    };
    let ended = delivery.deliver(run, &Limits::default()).await;
    ended.map(|ended| ended.status)
}
