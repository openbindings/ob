//! A delivery that starts no process: it hands the run to a function on a
//! thread of its own. It is here to show that the promises can be kept that
//! way, for a tool that looks at its output while it works.
mod promises;
#[path = "promises/witness.rs"]
mod witness;

use ob_tool::{Deliver, Limits, NotStarted, NotWhole, Outcome, Run, Status, Tail, Tool};
use std::{
    io::{self, Read, Write},
    sync::{Arc, Mutex},
    thread::JoinHandle,
};
use witness::{Given, witness};

/// What the caller and the tool share while it runs.
struct Shared {
    limits: Limits,
    state: Mutex<State>,
}
#[derive(Default)]
struct State {
    stopped: bool,
    too_long: bool,
    output: Vec<u8>,
    messages: Tail,
}

struct Output(Arc<Shared>);
impl Write for Output {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let mut state = self.0.state.lock().unwrap();
        state.too_long |= bytes.len() > self.0.limits.output - state.output.len();
        if state.stopped || state.too_long {
            // Not a broken pipe: a tool may take that for a reader that left,
            // and go on to its answer.
            return Err(io::Error::other("the run was stopped"));
        }
        state.output.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct Messages(Arc<Shared>);
impl Write for Messages {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let mut state = self.0.state.lock().unwrap();
        let tail = &mut state.messages;
        tail.bytes.extend_from_slice(bytes);
        let over = tail.bytes.len().saturating_sub(self.0.limits.messages);
        tail.bytes.drain(..over);
        tail.omitted += over as u64;
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// The thread of one run. Dropped before its end, it tells the tool to stop and
/// waits for it.
struct Running {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}
impl Drop for Running {
    fn drop(&mut self) {
        self.shared.state.lock().unwrap().stopped = true;
        let _ = self.thread.take().map(JoinHandle::join);
    }
}

struct InMemory;
impl Deliver for InMemory {
    async fn deliver(&self, run: Run, limits: &Limits) -> Result<Outcome, NotStarted> {
        if run.tool.name != "witness" {
            return Err(NotStarted::NoTool);
        }
        // The variables of a process are the same for all of its threads.
        for (given, member) in [
            (run.tool.program.is_some(), "program"),
            (run.environment.is_some(), "environment"),
        ] {
            if given {
                let why = format!("{member} in context is not supported");
                return Err(NotStarted::Refused(why));
            }
        }
        let folder = run.folder.or_else(|| std::env::current_dir().ok()).unwrap();
        // A program would not start there.
        if !folder.is_dir() {
            let why = format!("witness did not start: folder {}", folder.display());
            return Err(NotStarted::Refused(why));
        }
        let shared = Arc::new(Shared {
            limits: *limits,
            state: Mutex::default(),
        });
        let (done, ended) = tokio::sync::oneshot::channel();
        let theirs = shared.clone();
        // The stack of a main thread: one that overflows ends the whole process.
        let thread = std::thread::Builder::new().stack_size(8 << 20);
        let thread = thread.spawn(move || {
            let mut input = run.input.map(io::Cursor::new);
            let status = witness(Given {
                words: run.words,
                input: input.as_mut().map(|input| input as &mut dyn Read),
                output: &mut Output(theirs.clone()),
                messages: &mut Messages(theirs),
                terminal: false,
                folder: folder.to_str().unwrap().into(),
                environment: std::env::vars().collect(),
            });
            let _ = done.send(status);
        });
        let running = Running {
            shared,
            thread: Some(thread.map_err(|why| NotStarted::Refused(why.to_string()))?),
        };
        // The sender is dropped without a status if the tool panics.
        let status = ended.await;
        let mut state = running.shared.state.lock().unwrap();
        let stopped = |why: &str| Status::Unknown(why.into());
        Ok(Outcome {
            status: match status {
                _ if state.too_long => stopped("was stopped because it wrote too much output"),
                Ok(status) if cfg!(windows) => Status::Exit(status.cast_unsigned()),
                Ok(status) => Status::Exit(u32::from(status as u8)),
                Err(_) => stopped("failed"),
            },
            output: match state.too_long {
                true => Err(NotWhole::TooLong),
                false => Ok(std::mem::take(&mut state.output)),
            },
            messages: std::mem::take(&mut state.messages),
        })
    }
}

impl promises::Bench for InMemory {
    fn delivery(&self) -> impl Deliver {
        InMemory
    }
    fn tool(&self) -> Tool {
        Tool {
            name: "witness".into(),
            program: None,
        }
    }
}

#[tokio::test(flavor = "current_thread")]
async fn a_function_in_this_process_keeps_the_promises() {
    promises::kept_by(&InMemory).await;
}
