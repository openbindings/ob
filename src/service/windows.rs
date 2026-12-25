//! Native Credential Manager and console echo.
use super::credentials::windows_failure;
use super::*;
use std::{
    ptr,
    sync::atomic::{AtomicUsize, Ordering},
    time::{Duration, Instant},
};
use windows_sys::Win32::{Foundation::HANDLE, Security::Credentials::*, System::Console::*};

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}
fn target(id: &str) -> Vec<u16> {
    wide(&format!("org.openbindings.ob.context/{id}"))
}
pub(super) fn read(id: &str) -> Result<Option<Vec<u8>>> {
    let name = target(id);
    let mut item = ptr::null_mut();
    // CredRead owns the variable-length result until CredFree; copy its bytes
    // while it is live. Records written by ob always contain a nonempty blob.
    unsafe {
        if CredReadW(name.as_ptr(), CRED_TYPE_GENERIC, 0, &mut item) == 0 {
            let status = windows_sys::Win32::Foundation::GetLastError();
            if status == windows_sys::Win32::Foundation::ERROR_NOT_FOUND {
                return Ok(None);
            }
            return Err(windows_failure::access("read", status));
        }
        let size = (*item).CredentialBlobSize as usize;
        let data = (*item).CredentialBlob;
        let result = if size == 0 || data.is_null() {
            Err(windows_failure::empty())
        } else {
            Ok(std::slice::from_raw_parts(data, size).to_vec())
        };
        CredFree(item.cast());
        result.map(Some)
    }
}
pub(super) const RECORD_LIMIT: usize = CRED_MAX_CREDENTIAL_BLOB_SIZE as usize;

pub(super) fn write(id: &str, data: &[u8]) -> Result<()> {
    windows_failure::check_size(data.len(), RECORD_LIMIT)?;
    let mut name = target(id);
    let item = CREDENTIALW {
        Type: CRED_TYPE_GENERIC,
        TargetName: name.as_mut_ptr(),
        CredentialBlob: data.as_ptr().cast_mut(),
        CredentialBlobSize: data.len() as u32,
        Persist: CRED_PERSIST_LOCAL_MACHINE,
        ..Default::default()
    };
    // CredWrite copies the borrowed fields synchronously.
    if unsafe { CredWriteW(&item, 0) } == 0 {
        return Err(windows_failure::access("store", unsafe {
            windows_sys::Win32::Foundation::GetLastError()
        }));
    }
    Ok(())
}
pub(super) fn remove(id: &str) -> Result<()> {
    // name is a live, nul-terminated UTF-16 string for the duration of the call.
    if unsafe { CredDeleteW(target(id).as_ptr(), CRED_TYPE_GENERIC, 0) } == 0 {
        let status = unsafe { windows_sys::Win32::Foundation::GetLastError() };
        if status != windows_sys::Win32::Foundation::ERROR_NOT_FOUND {
            return Err(windows_failure::access("remove", status));
        }
    }
    Ok(())
}

pub(crate) struct Echo(Option<(HANDLE, CONSOLE_MODE)>);
pub(crate) fn hidden(hide: bool) -> Result<Echo> {
    if !hide {
        return Ok(Echo(None));
    }
    let mut mode = 0;
    // The process owns its standard handle; only restore its original mode.
    unsafe {
        let h = GetStdHandle(STD_INPUT_HANDLE);
        if GetConsoleMode(h, &mut mode) == 0 || SetConsoleMode(h, mode & !ENABLE_ECHO_INPUT) == 0 {
            return Err(windows_failure::console(
                "cannot disable console echo",
                io::Error::last_os_error(),
            ));
        }
        let echo = Echo(Some((h, mode)));
        if FlushConsoleInputBuffer(h) == 0 {
            return Err(windows_failure::console(
                "cannot discard pending console input",
                io::Error::last_os_error(),
            ));
        }
        Ok(echo)
    }
}

/// The reads of the console that are open, each in a thread that nobody can stop.
static OPEN: AtomicUsize = AtomicUsize::new(0);
/// `read`, counted from now until its end if it reads the console.
pub(super) fn counted<T>(
    console: bool,
    read: impl FnOnce() -> T + Send,
) -> impl FnOnce() -> T + Send {
    struct Open;
    impl Drop for Open {
        fn drop(&mut self) {
            OPEN.fetch_sub(1, Ordering::SeqCst);
        }
    }
    let open = console.then(|| {
        OPEN.fetch_add(1, Ordering::SeqCst);
        Open
    });
    move || {
        let _open = open;
        read()
    }
}
/// Ends the reads of the console that are open, and drops what is typed and not
/// read. What they give is the caller's to throw away. False if one goes on.
///
/// Up to version 1.18 a console decides as a read begins whether it shows what is
/// typed. Later ones look at each key, and then show the whole row again. So a read
/// that began with the echo can show a secret, and so can one that is still open
/// when the echo comes back. Only a key ends a read, so ob presses it.
pub(super) fn end_reads() -> bool {
    if OPEN.load(Ordering::SeqCst) == 0 {
        return true;
    }
    let press = |key: u16, character: u8, held: u32| INPUT_RECORD {
        EventType: KEY_EVENT as u16,
        Event: INPUT_RECORD_0 {
            KeyEvent: KEY_EVENT_RECORD {
                bKeyDown: 1,
                wRepeatCount: 1,
                wVirtualKeyCode: key,
                wVirtualScanCode: 0,
                uChar: KEY_EVENT_RECORD_0 {
                    UnicodeChar: character.into(),
                },
                dwControlKeyState: held,
            },
        },
    };
    // Enter ends a row, and Ctrl-Z a text of several rows.
    let keys = [press(0x0D, b'\r', 0), press(0x5A, 0x1A, LEFT_CTRL_PRESSED)];
    let mut written = 0;
    // SAFETY: the handle is this process's own, and both pointers are to values of
    // this function.
    let pressed = unsafe {
        let h = GetStdHandle(STD_INPUT_HANDLE);
        WriteConsoleInputW(h, keys.as_ptr(), keys.len() as u32, &mut written) != 0
    };
    if !pressed {
        return false;
    }
    let began = Instant::now();
    let open = || OPEN.load(Ordering::SeqCst) != 0;
    while open() && began.elapsed() < Duration::from_secs(1) {
        std::thread::sleep(Duration::from_millis(1));
    }
    // A key that no read took must not reach the shell.
    // SAFETY: as above.
    unsafe { FlushConsoleInputBuffer(GetStdHandle(STD_INPUT_HANDLE)) };
    !open()
}

impl Drop for Echo {
    fn drop(&mut self) {
        if let Some((h, mode)) = self.0.take() {
            // A question that was stopped leaves its read open.
            end_reads();
            // Some versions of the console go to a new row at Enter although they
            // echo nothing, and others do not. So look where the cursor is.
            let mut screen = CONSOLE_SCREEN_BUFFER_INFO::default();
            // SAFETY: both are this process's standard handles, and the structure
            // is this function's own.
            let in_new_row = unsafe {
                SetConsoleMode(h, mode);
                GetConsoleScreenBufferInfo(GetStdHandle(STD_ERROR_HANDLE), &mut screen) != 0
                    && screen.dwCursorPosition.X == 0
            };
            if !in_new_row {
                let _ = writeln!(crate::output::stderr());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::loopback::programs;

    /// The read here never begins, so it never ends. This needs a console and a
    /// process of its own: the test starts itself in one, and what is said there
    /// shows that the second run got to its end.
    #[test]
    fn a_read_that_goes_on_leaves_no_key_in_the_console() {
        const INSIDE: &str = "OB_TEST_CONSOLE_KEYS";
        const SHOWN: &str = "no key was left in the console";
        if std::env::var_os(INSIDE).is_none() {
            let run = programs::at_a_terminal()
                .arg(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "service::windows::tests::a_read_that_goes_on_leaves_no_key_in_the_console",
                    "--nocapture",
                ])
                .env(INSIDE, "1")
                .env("OB_SERVICE_TTY_STEPS", "[]")
                .output()
                .unwrap();
            let out = String::from_utf8_lossy(&run.stdout);
            let shown = String::from_utf8_lossy(&run.stderr);
            assert!(
                run.status.success() && out.contains(SHOWN),
                "{}\n{out}\n{shown}",
                run.status
            );
            return;
        }
        let read = counted(true, || ());
        let began = Instant::now();
        assert!(!end_reads());
        // At once would mean that the console did not take the keys.
        let waited = began.elapsed();
        assert!(waited >= Duration::from_secs(1), "{waited:?}");
        let mut left = u32::MAX;
        // SAFETY: the handle is this process's own, and the number this function's.
        let asked =
            unsafe { GetNumberOfConsoleInputEvents(GetStdHandle(STD_INPUT_HANDLE), &mut left) };
        assert_ne!(asked, 0, "{}", io::Error::last_os_error());
        assert_eq!(left, 0);
        drop(read);
        let began = Instant::now();
        assert!(end_reads());
        let waited = began.elapsed();
        assert!(waited < Duration::from_millis(500), "{waited:?}");
        println!("{SHOWN}");
    }
}
