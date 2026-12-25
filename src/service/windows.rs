//! Native Credential Manager and console echo.
use super::credentials::windows_failure;
use super::*;
use std::ptr;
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
impl Drop for Echo {
    fn drop(&mut self) {
        if let Some((h, mode)) = self.0.take() {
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
