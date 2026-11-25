//! Typing a person does not see, for every prompt that hides its answer.
#![cfg(unix)]
use rustix::termios::{LocalModes, OptionalActions, tcgetattr, tcsetattr};
use std::{
    io,
    mem::MaybeUninit,
    sync::atomic::{AtomicBool, Ordering},
};

/// Standard input's terminal with its echo off, until this is dropped. A
/// signal whose default ends the process runs no destructor, so while echo
/// is off each of [SIGNALS] shows typing again, then ends ob as it would
/// have (R11 I2, B-P18). One ob handles another way, as ob invoke handles
/// Ctrl-C, or was started ignoring, as under nohup, is left as it is.
pub(crate) struct Hidden {
    old: rustix::termios::Termios,
    handled: Vec<(libc::c_int, libc::sigaction)>,
}

const SIGNALS: [libc::c_int; 4] = [libc::SIGHUP, libc::SIGINT, libc::SIGQUIT, libc::SIGTERM];
/// The local modes [Hidden] turns off, as the C library names them, and
/// whether each was on, for [show_and_end], which can reach nothing else.
static SHOWN: [(libc::tcflag_t, AtomicBool); 2] = [
    (libc::ECHO, AtomicBool::new(false)),
    (libc::ECHONL, AtomicBool::new(false)),
];

impl Hidden {
    pub(crate) fn new() -> io::Result<Self> {
        let old = tcgetattr(io::stdin())?;
        for (mode, (_, shown)) in [LocalModes::ECHO, LocalModes::ECHONL].iter().zip(&SHOWN) {
            shown.store(old.local_modes.contains(*mode), Ordering::SeqCst);
        }
        let mut new = old.clone();
        new.local_modes
            .remove(LocalModes::ECHO | LocalModes::ECHONL);
        // Caught first, so no signal finds echo off and nothing to show it.
        let hidden = Self {
            old,
            handled: SIGNALS.into_iter().filter_map(catch).collect(),
        };
        tcsetattr(io::stdin(), OptionalActions::Now, &new)?;
        Ok(hidden)
    }
}
impl Drop for Hidden {
    fn drop(&mut self) {
        let _ = tcsetattr(io::stdin(), OptionalActions::Now, &self.old);
        for (signal, old) in &self.handled {
            // Unless something else has taken the signal over since.
            if action(*signal).is_some_and(|now| now.sa_sigaction == handler()) {
                // SAFETY: `old` is the action sigaction gave for this signal.
                unsafe { libc::sigaction(*signal, old, std::ptr::null_mut()) };
            }
        }
    }
}

fn handler() -> libc::sighandler_t {
    show_and_end as extern "C" fn(libc::c_int) as libc::sighandler_t
}
/// What the process does on `signal`.
fn action(signal: libc::c_int) -> Option<libc::sigaction> {
    let mut now = MaybeUninit::uninit();
    // SAFETY: a null new action only reads; sigaction fills `now` on success.
    let read = unsafe { libc::sigaction(signal, std::ptr::null(), now.as_mut_ptr()) };
    (read == 0).then(|| unsafe { now.assume_init() })
}
/// Catch `signal`, if its action is the default: what it was, to put back.
fn catch(signal: libc::c_int) -> Option<(libc::c_int, libc::sigaction)> {
    let old = action(signal).filter(|old| old.sa_sigaction == libc::SIG_DFL)?;
    let mut new = old;
    new.sa_sigaction = handler();
    // The default is back before the handler runs, so raising it ends ob.
    new.sa_flags = libc::SA_RESETHAND | libc::SA_NODEFER;
    // SAFETY: the handler makes only async-signal-safe calls.
    let caught = unsafe { libc::sigaction(signal, &raw const new, std::ptr::null_mut()) };
    (caught == 0).then_some((signal, old))
}
/// Show typing again, then end as the signal would have. Every call here is
/// async-signal-safe (POSIX.1-2017, 2.4.3).
extern "C" fn show_and_end(signal: libc::c_int) {
    // SAFETY: the calls take no memory but `modes`, which tcgetattr fills.
    unsafe {
        // A process in the background, as one stopped and then killed, no
        // longer owns the terminal's modes; where the terminal is not the
        // controlling one, no group does.
        let foreground = libc::tcgetpgrp(libc::STDIN_FILENO);
        let mut modes = MaybeUninit::<libc::termios>::uninit();
        if (foreground == -1 || foreground == libc::getpgrp())
            && libc::tcgetattr(libc::STDIN_FILENO, modes.as_mut_ptr()) == 0
        {
            let mut modes = modes.assume_init();
            for (mode, shown) in &SHOWN {
                if shown.load(Ordering::SeqCst) {
                    modes.c_lflag |= mode;
                }
            }
            libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &raw const modes);
        }
        libc::raise(signal);
    }
}
