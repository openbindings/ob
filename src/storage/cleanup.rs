//! A run's own temporary file goes when SIGINT, SIGTERM or SIGHUP ends the
//! run (choice 77), or on Windows Ctrl-C or the end of its console. While a file changes places with a document, what is
//! under its name can be a person's save, so a signal then waits until that
//! is settled: a signal removes only a name that holds what ob wrote there.
use std::path::Path;

/// The mark on a temporary file's name, from before the file is made until
/// the name is no longer ob's.
pub(super) struct Mark(on_signal::Marked);

impl Mark {
    /// Mark a name at which ob is about to make a file. Until [Self::own], a
    /// signal waits.
    pub(super) fn new(path: &Path) -> Self {
        Self(on_signal::Name::mark(path))
    }
    /// The name holds ob's own text: from here on a signal removes it, and
    /// ends ob.
    pub(super) fn own(&self) {
        self.0.own();
    }
    /// The name is about to hold something else, or nothing: from here on a
    /// signal waits until this is dropped.
    pub(super) fn hold(&self) {
        self.0.hold();
    }
}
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

    pub(super) type Marked = &'static Name;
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

/// Windows calls a handler on a thread of its own, so this one can wait, and
/// needs none of the care of the other.
#[cfg(windows)]
pub(crate) mod on_signal {
    use std::{
        fs,
        path::{Path, PathBuf},
        sync::{Condvar, Mutex, MutexGuard, PoisonError},
    };
    use windows_sys::{
        Win32::System::Console::{CTRL_C_EVENT, SetConsoleCtrlHandler},
        core::BOOL,
    };

    struct Names {
        /// How many ob is putting something at or taking away: the end waits.
        held: usize,
        /// Those that hold what ob wrote there: they go at the end.
        own: Vec<PathBuf>,
    }
    static NAMES: Mutex<Names> = Mutex::new(Names {
        held: 0,
        own: Vec::new(),
    });
    static SETTLED: Condvar = Condvar::new();

    fn names() -> MutexGuard<'static, Names> {
        NAMES.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) type Marked = Name;
    pub(super) struct Name(PathBuf);
    impl Name {
        pub(super) fn mark(path: &Path) -> Self {
            names().held += 1;
            Self(path.to_owned())
        }
        pub(super) fn own(&self) {
            let mut names = names();
            if !names.own.contains(&self.0) {
                names.held -= 1;
                names.own.push(self.0.clone());
                SETTLED.notify_all();
            }
        }
        pub(super) fn hold(&self) {
            let mut names = names();
            if names.disown(&self.0) {
                names.held += 1;
            }
        }
        pub(super) fn release(&self) {
            let mut names = names();
            if !names.disown(&self.0) {
                names.held -= 1;
            }
            SETTLED.notify_all();
        }
    }
    impl Names {
        /// Whether it was one that ob wrote. Otherwise it is held.
        fn disown(&mut self, path: &Path) -> bool {
            let at = self.own.iter().position(|own| own == path);
            at.map(|at| self.own.swap_remove(at)).is_some()
        }
    }

    /// Remove every name that holds what ob wrote there, once none is held, and
    /// end: at Ctrl-C with the status that a shell gives for it elsewhere, and
    /// otherwise as Windows ends what has no handler. A command that handles
    /// Ctrl-C itself, such as ob invoke, does so before this.
    unsafe extern "system" fn remove_and_end(event: u32) -> BOOL {
        let names = SETTLED
            .wait_while(names(), |names| names.held > 0)
            .unwrap_or_else(PoisonError::into_inner);
        for path in &names.own {
            super::super::windows::deletable(path);
            let _ = fs::remove_file(path);
        }
        if event == CTRL_C_EVENT {
            std::process::exit(130);
        }
        // ob does nothing more with a name.
        std::mem::forget(names);
        0
    }

    /// Have Ctrl-C end this process so. One that was started ignoring it still
    /// does.
    pub(crate) fn handle() {
        // SAFETY: the handler is a function of this program, and safe to call.
        unsafe { SetConsoleCtrlHandler(Some(remove_and_end), 1) };
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::{thread, time::Duration};

        /// While a name can hold somebody else's file, the end waits, and leaves
        /// it. This needs a process of its own, which the handler ends.
        #[test]
        fn the_end_waits_while_a_name_is_held() {
            const INSIDE: &str = "OB_TEST_HELD_NAME";
            if let Some(folder) = std::env::var_os(INSIDE).map(PathBuf::from) {
                let (own, held) = (folder.join("own"), folder.join("held"));
                let mark = |path: &Path| {
                    let mark = Name::mark(path);
                    fs::write(path, "").unwrap();
                    mark.own();
                    mark
                };
                let (_own, held_mark) = (mark(&own), mark(&held));
                held_mark.hold();
                // SAFETY: this is what Windows does at Ctrl-C.
                thread::spawn(|| unsafe { remove_and_end(CTRL_C_EVENT) });
                thread::sleep(Duration::from_millis(300));
                assert!(own.exists() && held.exists());
                fs::write(folder.join("settled"), "").unwrap();
                held_mark.release();
                thread::sleep(Duration::from_secs(20));
                panic!("it did not end");
            }
            let folder = tempfile::tempdir().unwrap();
            let name = "storage::cleanup::on_signal::tests::the_end_waits_while_a_name_is_held";
            let ended = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", name, "--nocapture"])
                .env(INSIDE, folder.path())
                .output()
                .unwrap();
            assert_eq!(ended.status.code(), Some(130), "{ended:?}");
            let left = |name| folder.path().join(name).exists();
            assert_eq!(["own", "held", "settled"].map(left), [false, true, true]);
        }
    }
}
