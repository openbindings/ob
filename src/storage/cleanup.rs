//! A run's own temporary file goes when SIGINT, SIGTERM or SIGHUP ends the
//! run (choice 77). While a file changes places with a document, what is
//! under its name can be a person's save, so a signal then waits until that
//! is settled: a signal removes only a name that holds what ob wrote there.
use std::path::Path;

/// The mark on a temporary file's name, from before the file is made until
/// the name is no longer ob's.
pub(super) struct Mark(#[cfg(unix)] &'static on_signal::Name);

impl Mark {
    /// Mark a name at which ob is about to make a file. Until [Self::own], a
    /// signal waits.
    pub(super) fn new(path: &Path) -> Self {
        #[cfg(not(unix))]
        let _ = path;
        Self(
            #[cfg(unix)]
            on_signal::Name::mark(path),
        )
    }
    /// The name holds ob's own text: from here on a signal removes it, and
    /// ends ob.
    pub(super) fn own(&self) {
        #[cfg(unix)]
        self.0.own();
    }
    /// The name is about to hold something else, or nothing: from here on a
    /// signal waits until this is dropped.
    pub(super) fn hold(&self) {
        #[cfg(unix)]
        self.0.hold();
    }
}
#[cfg(unix)]
impl Drop for Mark {
    fn drop(&mut self) {
        self.0.release();
    }
}

#[cfg(unix)]
mod on_signal {
    use crate::signals::{Caught, end};
    use libc::c_int;
    use std::{
        ffi::CString,
        iter,
        os::unix::ffi::OsStrExt,
        path::Path,
        ptr,
        sync::{
            Mutex, PoisonError,
            atomic::{AtomicI32, AtomicPtr, AtomicU8, Ordering::SeqCst},
        },
        thread,
    };

    const SIGNALS: [c_int; 3] = [libc::SIGHUP, libc::SIGINT, libc::SIGTERM];

    /// Every name this process has marked, newest first, which a handler, on
    /// whichever thread, can walk: one is never taken out or freed. A run
    /// marks one at a time, and few in all.
    static NAMES: AtomicPtr<Name> = AtomicPtr::new(ptr::null_mut());
    /// The signal that came while a name was [HELD], or 0.
    static WAITING: AtomicI32 = AtomicI32::new(0);
    /// How many names are marked now, and while any is, the signals.
    static MARKED: Mutex<(usize, Option<Caught>)> = Mutex::new((0, None));

    pub(super) struct Name {
        path: CString,
        state: AtomicU8,
        next: *const Name,
    }
    /// ob is putting something at the name or taking it away: a signal waits.
    const HELD: u8 = 0;
    /// The name holds what ob wrote there: a signal removes it.
    const OWN: u8 = 1;
    /// A handler is removing it.
    const TAKEN: u8 = 2;
    /// The name is no longer ob's.
    const FREE: u8 = 3;

    // SAFETY: nothing but the atomic state changes once the name is made.
    unsafe impl Sync for Name {}

    impl Name {
        pub(super) fn mark(path: &Path) -> &'static Self {
            let mut marked = MARKED.lock().unwrap_or_else(PoisonError::into_inner);
            marked.0 += 1;
            marked
                .1
                .get_or_insert_with(|| Caught::new(&SIGNALS, remove_and_end));
            // A path that holds a NUL, which no file has, marks none.
            let path = CString::new(path.as_os_str().as_bytes()).unwrap_or_default();
            // Names are only added under the lock.
            let name = Box::leak(Box::new(Self {
                path,
                state: AtomicU8::new(HELD),
                next: NAMES.load(SeqCst),
            }));
            NAMES.store(name, SeqCst);
            name
        }
        pub(super) fn own(&self) {
            self.state.store(OWN, SeqCst);
            deliver();
        }
        pub(super) fn hold(&self) {
            let state = &self.state;
            if let Err(TAKEN | FREE) = state.compare_exchange(OWN, HELD, SeqCst, SeqCst) {
                // A handler on another thread has the name, and ends ob.
                loop {
                    thread::park();
                }
            }
        }
        pub(super) fn release(&self) {
            self.state.store(FREE, SeqCst);
            {
                let mut marked = MARKED.lock().unwrap_or_else(PoisonError::into_inner);
                marked.0 -= 1;
                if marked.0 == 0 {
                    marked.1 = None;
                }
            }
            deliver();
        }
    }

    /// Give a signal that waited its turn.
    fn deliver() {
        let signal = WAITING.swap(0, SeqCst);
        if signal != 0 {
            // SAFETY: raise takes no memory.
            unsafe { libc::raise(signal) };
        }
    }

    fn names() -> impl Iterator<Item = &'static Name> {
        // SAFETY: a name is complete before it is added, and is never freed.
        let first = unsafe { NAMES.load(SeqCst).as_ref() };
        iter::successors(first, |name| unsafe { name.next.as_ref() })
    }

    /// Remove every name that holds what ob wrote there and end as the signal
    /// would have, unless a name is held. Every call here is
    /// async-signal-safe (POSIX.1-2017, 2.4.3).
    extern "C" fn remove_and_end(signal: c_int) {
        let busy = |state| matches!(state, HELD | TAKEN);
        loop {
            let mut wait = false;
            for name in names() {
                match name.state.compare_exchange(OWN, TAKEN, SeqCst, SeqCst) {
                    Ok(_) => {
                        // SAFETY: the path is a C string that is never freed.
                        unsafe { libc::unlink(name.path.as_ptr()) };
                        name.state.store(FREE, SeqCst);
                    }
                    Err(state) => wait |= busy(state),
                }
            }
            if !wait {
                return end(signal);
            }
            WAITING.store(signal, SeqCst);
            // Whoever held it may have let it go before the line above, and
            // then found no signal to give its turn.
            if names().any(|name| busy(name.state.load(SeqCst))) || WAITING.swap(0, SeqCst) == 0 {
                return;
            }
        }
    }
}
