//! The delivery that starts a program, for a caller that uses the output while
//! the tool writes it.
mod promises;
#[path = "promises/streamed.rs"]
mod streamed;

use ob_tool::{Deliver, Limits, NotStarted, Process, Run, Start, Stream, Tool};
use std::path::{Path, PathBuf};

fn run(folder: &Path, words: &[&str]) -> Run {
    let words = std::iter::once(folder.to_str().unwrap()).chain(words.iter().copied());
    Run {
        tool: Tool {
            name: "ob-tool-witness".into(),
            program: None,
        },
        words: words.map(str::to_owned).collect(),
        input: None,
        folder: None,
        environment: None,
    }
}

fn delivery(answer: Result<(), String>) -> Process<impl AsyncFn(&Start<'_>) -> Result<(), String>> {
    let path = PathBuf::from(env!("CARGO_BIN_EXE_ob-tool-witness"));
    Process {
        path: path.parent().unwrap().into(),
        outlived: || {},
        allow: async move |_: &Start<'_>| answer.clone(),
    }
}

struct Streams;
impl promises::Bench for Streams {
    fn asking<A: AsyncFn(&Start<'_>) -> Result<(), String>>(&self, allow: A) -> impl Deliver {
        let path = PathBuf::from(env!("CARGO_BIN_EXE_ob-tool-witness"));
        let path = path.parent().unwrap().into();
        streamed::Collected(Process {
            path,
            allow,
            outlived: || {},
        })
    }
    fn tool(&self) -> Tool {
        Tool {
            name: "ob-tool-witness".into(),
            program: None,
        }
    }
    fn adds(&self, run: &Run) -> Option<(String, String)> {
        run.environment
            .is_none()
            .then(|| (ob_tool::DEPTH.into(), "1".into()))
    }
}

#[tokio::test(flavor = "current_thread")]
async fn a_stream_keeps_the_promises_of_every_delivery() {
    promises::kept_by(&Streams).await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_program_is_read_while_it_writes() {
    streamed::kept_by(&delivery(Ok(())), run).await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_refused_stream_never_starts() {
    let folder = tempfile::tempdir().unwrap();
    let refuses = delivery(Err("not this one".to_owned()));
    let run = run(folder.path(), &["exit", "0"]);
    let limits = Limits::default();
    let end = refuses.stream(run, &limits, async |_| panic!("nothing ran"));
    let refused = NotStarted::Refused("not this one".into());
    assert_eq!(end.await, Err(refused));
    assert!(!folder.path().join("starts").exists());
}
