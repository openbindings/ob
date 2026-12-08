//! Native Credential Manager and console echo.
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
            if windows_sys::Win32::Foundation::GetLastError()
                == windows_sys::Win32::Foundation::ERROR_NOT_FOUND
            {
                return Ok(None);
            }
            return Err(Error::usage(
                "cannot read context from Windows Credential Manager",
            ));
        }
        let size = (*item).CredentialBlobSize as usize;
        let data = (*item).CredentialBlob;
        let result = if size == 0 || data.is_null() {
            Err(Error::usage("empty Windows credential record"))
        } else {
            Ok(std::slice::from_raw_parts(data, size).to_vec())
        };
        CredFree(item.cast());
        result.map(Some)
    }
}
pub(super) const RECORD_LIMIT: usize = CRED_MAX_CREDENTIAL_BLOB_SIZE as usize;

pub(super) fn write(id: &str, data: &[u8]) -> Result<()> {
    if data.len() > RECORD_LIMIT {
        return Err(Error::usage(
            "the context record exceeds Windows Credential Manager's size limit",
        )
        .hint("use OB_CONFIG_DIR for an owner-only file store"));
    }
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
        return Err(Error::usage(
            "cannot store context in Windows Credential Manager",
        ));
    }
    Ok(())
}
pub(super) fn remove(id: &str) -> Result<()> {
    // name is a live, nul-terminated UTF-16 string for the duration of the call.
    if unsafe { CredDeleteW(target(id).as_ptr(), CRED_TYPE_GENERIC, 0) } == 0
        && io::Error::last_os_error().raw_os_error()
            != Some(windows_sys::Win32::Foundation::ERROR_NOT_FOUND as i32)
    {
        return Err(Error::usage(
            "cannot remove context from Windows Credential Manager",
        ));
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
            return Err(Error::usage("cannot disable console echo"));
        }
        let echo = Echo(Some((h, mode)));
        if FlushConsoleInputBuffer(h) == 0 {
            return Err(Error::usage("cannot discard pending console input"));
        }
        Ok(echo)
    }
}
impl Drop for Echo {
    fn drop(&mut self) {
        if let Some((h, mode)) = self.0.take() {
            unsafe {
                SetConsoleMode(h, mode);
            }
            let _ = writeln!(crate::output::stderr());
        }
    }
}
