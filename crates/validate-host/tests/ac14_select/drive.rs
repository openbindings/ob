//! The embedder's executor: std only, on the test's thread, beside at most
//! one scoped helper thread. It polls again only once woken, so a lost wake
//! fails within BOUND instead of being covered by a timed re-poll, and a
//! spurious unpark does not count as a wake.
use std::{
    pin::pin,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    task::{Context, Poll, Wake, Waker},
    thread::{self, Thread},
    time::{Duration, Instant},
};

/// How long anything here waits before the test fails instead.
const BOUND: Duration = Duration::from_secs(10);

struct Flag {
    thread: Thread,
    woken: AtomicBool,
}

impl Wake for Flag {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }
    fn wake_by_ref(self: &Arc<Self>) {
        self.woken.store(true, Ordering::SeqCst);
        self.thread.unpark();
    }
}

/// What driving a future gave: its output, and how often it was pending and
/// then woken.
pub struct Driven<T> {
    pub output: T,
    pub woken: usize,
}

/// Each time `work` is pending, `pending` is told, and the work is polled
/// again only once its waker is woken, within [BOUND].
fn drive<F: Future>(work: F, pending: impl Fn()) -> Driven<F::Output> {
    let flag = Arc::new(Flag {
        thread: thread::current(),
        woken: AtomicBool::new(false),
    });
    let waker = Waker::from(flag.clone());
    let mut task = Context::from_waker(&waker);
    let mut work = pin!(work);
    let mut woken = 0;
    loop {
        flag.woken.store(false, Ordering::SeqCst);
        if let Poll::Ready(output) = work.as_mut().poll(&mut task) {
            return Driven { output, woken };
        }
        pending();
        let deadline = Instant::now() + BOUND;
        while !flag.woken.load(Ordering::SeqCst) {
            let left =
                (deadline.checked_duration_since(Instant::now())).filter(|left| !left.is_zero());
            thread::park_timeout(left.expect("woken within the bound"));
        }
        woken += 1;
    }
}

/// Work that completes when first polled.
pub fn now<F: Future>(work: F) -> F::Output {
    drive(work, || panic!("completes when first polled")).output
}

/// `work` driven here while a scoped helper thread, once the work is
/// pending, does `then`: hands an answer over, or cancels. The helper is
/// joined before this returns, and fails if the work never suspends.
pub fn meanwhile<F: Future>(work: F, then: impl FnOnce() + Send) -> Driven<F::Output> {
    let (tell, told) = mpsc::channel();
    thread::scope(|scope| {
        scope.spawn(move || {
            (told.recv_timeout(BOUND)).expect("the work suspends");
            then();
        });
        // The helper stops listening once it has acted.
        let driven = drive(work, || {
            let _ = tell.send(());
        });
        drop(tell);
        driven
    })
}
