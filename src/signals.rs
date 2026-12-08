//! Signals that would end ob, handled so that something is put right first.
#![cfg(unix)]
use libc::c_int;
use std::mem::MaybeUninit;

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
