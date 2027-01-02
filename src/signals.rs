//! Signals that would end ob, handled so that something is put right first.
#![cfg(unix)]
use libc::c_int;
use std::{
    mem::MaybeUninit,
    sync::{Mutex, PoisonError},
};

pub(crate) type Handler = extern "C" fn(c_int);

/// Each of some signals that would end ob, handled until this is dropped. One
/// ob handles another way, as ob invoke handles Ctrl-C, or was started
/// ignoring, as under nohup, is left as it is.
pub(crate) struct Caught {
    handler: Handler,
    old: Vec<(c_int, libc::sigaction)>,
}
impl Caught {
    pub(crate) fn new(signals: &[c_int], handler: Handler) -> Self {
        Self {
            handler,
            old: signals
                .iter()
                .filter_map(|&signal| catch(signal, signals, handler))
                .collect(),
        }
    }
}
impl Drop for Caught {
    fn drop(&mut self) {
        for (signal, old) in &self.old {
            // Unless something else has taken the signal over since.
            if action(*signal).is_some_and(|now| now.sa_sigaction == address(self.handler)) {
                // SAFETY: `old` is the action sigaction gave for this signal.
                unsafe { libc::sigaction(*signal, old, std::ptr::null_mut()) };
            }
        }
    }
}

/// The signals that something listens to for a while, and what each does otherwise. A
/// listener of Tokio's keeps its signal for good, so without this a later Ctrl-C would
/// do nothing.
///
/// Only one at a time: of two, the first to go gives the signals back while the other
/// still listens. The pulls of a command run one after another, and `ob source pull`
/// never runs inside another ob ([`crate::inside`]), but as a process of its own.
pub(crate) struct Lent(Vec<(c_int, libc::sigaction)>);
/// What a listener put there. It does so once in a process.
static LISTENERS: Mutex<Vec<(c_int, libc::sigaction)>> = Mutex::new(Vec::new());
impl Lent {
    pub(crate) fn new() -> Self {
        let all = [libc::SIGINT, libc::SIGQUIT, libc::SIGTERM, libc::SIGHUP];
        let lent = all.map(|signal| Some((signal, default_action(signal)?)));
        Self(lent.into_iter().flatten().collect())
    }
    /// To be called once something listens, so that it also hears if it did before.
    pub(crate) fn listens(&self) {
        let listeners = LISTENERS.lock().unwrap_or_else(PoisonError::into_inner);
        for (signal, listener) in listeners.iter() {
            let is_lent = self.0.iter().any(|(lent, _)| lent == signal);
            if is_lent && default_action(*signal).is_some() {
                // SAFETY: sigaction gave `listener` for this signal.
                unsafe { libc::sigaction(*signal, listener, std::ptr::null_mut()) };
            }
        }
    }
}
impl Drop for Lent {
    fn drop(&mut self) {
        let mut listeners = LISTENERS.lock().unwrap_or_else(PoisonError::into_inner);
        for (signal, old) in &self.0 {
            let Some(now) = action(*signal).filter(|now| now.sa_sigaction != old.sa_sigaction)
            else {
                continue;
            };
            if listeners.iter().all(|(known, _)| known != signal) {
                listeners.push((*signal, now));
            }
            // SAFETY: sigaction gave `old` for this signal.
            unsafe { libc::sigaction(*signal, old, std::ptr::null_mut()) };
        }
    }
}

fn address(handler: Handler) -> libc::sighandler_t {
    handler as libc::sighandler_t
}
/// What the process does on `signal`.
fn action(signal: c_int) -> Option<libc::sigaction> {
    let mut now = MaybeUninit::uninit();
    // SAFETY: a null new action only reads; sigaction fills `now` on success.
    let read = unsafe { libc::sigaction(signal, std::ptr::null(), now.as_mut_ptr()) };
    (read == 0).then(|| unsafe { now.assume_init() })
}
/// The default action, if no handler or inherited ignore owns this signal.
pub(crate) fn default_action(signal: c_int) -> Option<libc::sigaction> {
    action(signal).filter(|old| old.sa_sigaction == libc::SIG_DFL)
}
/// Lets the signals that would end ob do so again, once a call has ended. One that ob was
/// started ignoring stays so.
pub(crate) fn give_back() {
    for signal in [libc::SIGINT, libc::SIGQUIT, libc::SIGTERM, libc::SIGHUP] {
        if action(signal).is_some_and(|now| now.sa_sigaction != libc::SIG_IGN) {
            // SAFETY: this only takes a handler away.
            unsafe { libc::signal(signal, libc::SIG_DFL) };
        }
    }
}
/// Catch `signal`, if its action is the default: what it was, to put back.
fn catch(signal: c_int, all: &[c_int], handler: Handler) -> Option<(c_int, libc::sigaction)> {
    let old = default_action(signal)?;
    let mut new = old;
    new.sa_sigaction = address(handler);
    // What a handler that returns interrupted goes on.
    new.sa_flags = libc::SA_RESTART;
    for other in all {
        // SAFETY: the set is initialized, as `old` was. None of the others
        // interrupts the handler, on its thread.
        unsafe { libc::sigaddset(&raw mut new.sa_mask, *other) };
    }
    // SAFETY: a handler makes only async-signal-safe calls.
    let caught = unsafe { libc::sigaction(signal, &raw const new, std::ptr::null_mut()) };
    (caught == 0).then_some((signal, old))
}
/// End as `signal` does where nothing handles it, once the handler that calls
/// this returns. Async-signal-safe, as POSIX.1-2017 lists both (2.4.3).
pub(crate) fn end(signal: c_int) {
    // SAFETY: neither call takes memory.
    unsafe {
        libc::signal(signal, libc::SIG_DFL);
        libc::raise(signal);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::dropped_by_signals;
    use std::{future::pending, os::unix::process::ExitStatusExt, process::Command};

    struct Says;
    impl Drop for Says {
        fn drop(&mut self) {
            println!("dropped");
        }
    }

    /// The same process listens three times. In between a signal does what it did before.
    /// What the work had open is waited for, also where the signal came twice, and where
    /// the work ended before anybody heard it.
    #[test]
    fn a_signal_drops_the_work_and_then_ends_ob() {
        const CHILD: &str = "OB_TEST_DROPPED_BY_SIGNALS";
        if let Ok(work) = std::env::var(CHILD) {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            // As if nobody had it ignored, such as nohup.
            unsafe { libc::signal(libc::SIGTERM, libc::SIG_DFL) };
            for _ in 0..2 {
                let work = async { default_action(libc::SIGTERM).is_none() };
                let listens = runtime.block_on(dropped_by_signals(work, |_| ()));
                assert!(listens.unwrap());
                assert!(default_action(libc::SIGTERM).is_some());
            }
            let work = async {
                let _says = Says;
                crate::closings::wait_for("notes", async {
                    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                    println!("closed");
                    true
                });
                for _ in 0..2 {
                    unsafe { libc::raise(libc::SIGTERM) };
                }
                if work == "goes on" {
                    pending::<()>().await;
                }
            };
            let _ = runtime.block_on(dropped_by_signals(work, |_| ()));
            unreachable!("the signal ends this");
        }
        let test = "signals::tests::a_signal_drops_the_work_and_then_ends_ob";
        for work in ["goes on", "ends"] {
            let ended = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", test, "--nocapture", "--quiet"])
                .env(CHILD, work)
                .output()
                .unwrap();
            assert_eq!(ended.status.signal(), Some(libc::SIGTERM), "{ended:?}");
            assert!(ended.stdout.ends_with(b"dropped\nclosed\n"), "{ended:?}");
        }
    }
}
