//! A second, unrelated application: ob's tasks.obi.json fixture, with
//! listTasks (which suspends until another thread hands its answer over)
//! and completeTask served, and createTask and notifications.send declared
//! and not. The host source is the same, unedited; only this file's
//! association and match are new. Wired directly, the resolution, routing
//! and control check are written again.
use crate::{
    drive::{meanwhile, now},
    host::{Host, Served, Setup},
};
use ob_validate_host::{Refusal, admit};
use openbindings::ConformantDocument;
use openbindings_kind_description::CancellationToken;
use std::{cell::Cell, sync::mpsc};

const TASKS: &[u8] = include_bytes!("../../../../tests/fixtures/validate/tasks.obi.json");

/// The operations the application implements.
#[derive(Clone, Copy)]
enum Tasks {
    List,
    Complete,
}

/// The trusted association, by exact canonical key.
const SERVED: [(&str, Tasks); 2] = [
    ("listTasks", Tasks::List),
    ("completeTask", Tasks::Complete),
];

/// Either operation's value.
enum Task {
    Listed(String),
    /// Where the payload was, and its length: the request as given.
    Completed(*const u8, usize),
}

/// What each operation does, shared by both wirings, counted as entered.
struct Work {
    released: CancellationToken,
    answers: mpsc::Receiver<String>,
    entered: Cell<usize>,
}

impl Work {
    async fn list(&self) -> String {
        self.entered.set(self.entered.get() + 1);
        self.released.cancelled().await;
        (self.answers.try_recv()).expect("handed over before the release")
    }

    fn complete(&self, bytes: &[u8]) -> Task {
        self.entered.set(self.entered.get() + 1);
        Task::Completed(bytes.as_ptr(), bytes.len())
    }
}

fn hosted(
    work: &Work,
) -> Host<Tasks, impl for<'b> AsyncFn(Tasks, &'b [u8], CancellationToken) -> Task> {
    let run = async move |task: Tasks, bytes: &[u8], _: CancellationToken| match task {
        Tasks::List => Task::Listed(work.list().await),
        Tasks::Complete => work.complete(bytes),
    };
    Host::select(TASKS, &SERVED, run).unwrap()
}

fn direct_setup(obi: &[u8]) -> Result<ConformantDocument, Setup> {
    let obi = admit(obi).map_err(Setup::Obi)?;
    for key in ["listTasks", "completeTask"] {
        obi.operation(key).ok_or(Setup::NotAKey(key))?;
    }
    Ok(obi)
}

fn direct(
    obi: &ConformantDocument,
    name: Option<&str>,
    bytes: &[u8],
    control: CancellationToken,
    work: &Work,
) -> Result<impl Future<Output = Served<Task>>, Refusal> {
    let name = name
        .filter(|name| !name.is_empty())
        .ok_or(Refusal::Missing)?;
    let operation =
        (obi.operation_identified_by(name)).ok_or_else(|| Refusal::Unknown(name.to_owned()))?;
    let listing = match operation.key() {
        "listTasks" => true,
        "completeTask" => false,
        key => return Err(Refusal::Unserved(key.to_owned())),
    };
    Ok(async move {
        if control.is_cancelled() {
            return Served::NotStarted;
        }
        Served::Ran(if listing {
            Task::Listed(work.list().await)
        } else {
            work.complete(bytes)
        })
    })
}

/// The same host type and source for another application's OBI: its keys
/// are taken exactly, its aliases serve requests, its unserved operations
/// start nothing, and its suspending operation is woken from another
/// thread. Wired directly, each says the same.
#[test]
fn a_second_application_is_served_by_the_same_host_unedited() {
    let (answers, received) = mpsc::channel();
    let work = Work {
        released: CancellationToken::new(),
        answers: received,
        entered: Cell::new(0),
    };
    let by_alias = [("acme.tasks.listTasks", Tasks::List)];
    let refused = Host::select(TASKS, &by_alias, ()).err();
    assert_eq!(refused, Some(Setup::NotAKey("acme.tasks.listTasks")));
    let host = hosted(&work);
    let obi = direct_setup(TASKS).unwrap();
    // Bytes listTasks's input schema refuses: no schema is applied.
    let bytes = &br#"{"unexpected":true}"#[..];
    let refusals = |name: Option<&str>| {
        let hosted = host.serve(name, bytes, CancellationToken::new()).err();
        let wired = direct(&obi, name, bytes, CancellationToken::new(), &work).err();
        assert_eq!(hosted, wired);
        hosted
    };
    assert_eq!(refusals(None), Some(Refusal::Missing));
    for unknown in ["validateDocument", "assessDocument", "listtasks"] {
        assert_eq!(
            refusals(Some(unknown)),
            Some(Refusal::Unknown(unknown.into()))
        );
    }
    for (unserved, key) in [
        ("createTask", "createTask"),
        ("acme.tasks.createTask", "createTask"),
        ("notifications.send", "notifications.send"),
    ] {
        assert_eq!(
            refusals(Some(unserved)),
            Some(Refusal::Unserved(key.into()))
        );
    }
    let control = CancellationToken::new();
    control.cancel();
    let served = now(host
        .serve(Some("listTasks"), bytes, control.clone())
        .unwrap());
    assert!(matches!(served, Served::NotStarted));
    let wired = now(direct(&obi, Some("listTasks"), bytes, control, &work).unwrap());
    assert!(matches!(wired, Served::NotStarted));
    assert_eq!(work.entered.get(), 0);

    let exact = r#"["t_1",9007199254740993]"#;
    let (more, release) = (answers.clone(), work.released.clone());
    let work_of = host.serve(
        Some("acme.tasks.listTasks"),
        bytes,
        CancellationToken::new(),
    );
    let driven = meanwhile(work_of.unwrap(), move || {
        answers.send(exact.into()).unwrap();
        release.cancel();
    });
    assert!(driven.woken >= 1, "suspended, then woken");
    assert!(matches!(driven.output, Served::Ran(Task::Listed(listed)) if listed == exact));
    // The latch stays released, so wired directly it answers at once.
    more.send(exact.into()).unwrap();
    let fresh = CancellationToken::new;
    let wired = now(direct(&obi, Some("listTasks"), bytes, fresh(), &work).unwrap());
    assert!(matches!(wired, Served::Ran(Task::Listed(listed)) if listed == exact));
    let as_given = |served: Served<Task>| {
        let Served::Ran(Task::Completed(at, len)) = served else {
            panic!("completed");
        };
        std::ptr::eq(at, bytes.as_ptr()) && len == bytes.len()
    };
    let served = now(host.serve(Some("completeTask"), bytes, fresh()).unwrap());
    assert!(as_given(served));
    let wired = now(direct(&obi, Some("completeTask"), bytes, fresh(), &work).unwrap());
    assert!(as_given(wired));
    assert_eq!(work.entered.get(), 4);
}
