//! Native Credential Manager, owner-only context files and console echo.
use super::*;
use std::ptr;
use windows_sys::Win32::{
    Foundation::{CloseHandle, HANDLE, LocalFree},
    Security::{
        ACCESS_ALLOWED_ACE, ACL,
        Authorization::{
            ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
            GetNamedSecurityInfoW, SDDL_REVISION_1, SE_FILE_OBJECT,
        },
        Credentials::*,
        DACL_SECURITY_INFORMATION, EqualSid, GetAce, GetTokenInformation,
        OWNER_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION, PSID, SetFileSecurityW,
        TOKEN_QUERY, TOKEN_USER, TokenUser,
    },
    System::{
        Console::*,
        SystemServices::ACCESS_ALLOWED_ACE_TYPE,
        Threading::{GetCurrentProcess, OpenProcessToken},
    },
};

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
pub(super) fn write(id: &str, data: &[u8]) -> Result<()> {
    if data.len() > CRED_MAX_CREDENTIAL_BLOB_SIZE as usize {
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

fn with_user_sid<T>(use_sid: impl FnOnce(PSID) -> io::Result<T>) -> io::Result<T> {
    let mut handle = ptr::null_mut();
    // TokenUser owns the SID in this aligned buffer for the duration of use_sid.
    unsafe {
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut handle) == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut len = 0;
        GetTokenInformation(handle, TokenUser, ptr::null_mut(), 0, &mut len);
        let mut data = vec![0usize; (len as usize).div_ceil(size_of::<usize>())];
        let ok = GetTokenInformation(handle, TokenUser, data.as_mut_ptr().cast(), len, &mut len);
        let result = if ok == 0 {
            Err(io::Error::last_os_error())
        } else {
            use_sid((*data.as_ptr().cast::<TOKEN_USER>()).User.Sid)
        };
        CloseHandle(handle);
        result
    }
}
fn user_sid_string() -> io::Result<String> {
    with_user_sid(|sid| unsafe {
        let mut out = ptr::null_mut();
        if ConvertSidToStringSidW(sid, &mut out) == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut n = 0;
        while *out.add(n) != 0 {
            n += 1;
        }
        let s = String::from_utf16_lossy(std::slice::from_raw_parts(out, n));
        LocalFree(out.cast());
        Ok(s)
    })
}
pub(super) fn private(path: &[u16]) -> Result<()> {
    let user = user_sid_string()?;
    let dacl = wide(&format!("O:{user}D:P(A;OICI;FA;;;{user})"));
    let mut descriptor = ptr::null_mut();
    // Set a protected DACL granting only the calling user access. Child files
    // and directories inherit it. The converted descriptor is a LocalAlloc.
    unsafe {
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(
            dacl.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            ptr::null_mut(),
        ) == 0
        {
            return Err(io::Error::last_os_error().into());
        }
        let ok = SetFileSecurityW(
            path.as_ptr(),
            OWNER_SECURITY_INFORMATION
                | DACL_SECURITY_INFORMATION
                | PROTECTED_DACL_SECURITY_INFORMATION,
            descriptor,
        );
        let result = if ok == 0 {
            Err(io::Error::last_os_error().into())
        } else {
            Ok(())
        };
        LocalFree(descriptor);
        result
    }
}

/// Check the owner and all access grants before opening an existing store.
pub(super) fn verify_private(path: &[u16]) -> Result<()> {
    if owner_only(path)? {
        return Ok(());
    }
    Err(Error::usage(
        "context store permissions must allow only its owner",
    ))
}
/// Whether the calling user owns what is at `path` and is alone granted it.
pub(super) fn owner_only(path: &[u16]) -> io::Result<bool> {
    let mut owner = ptr::null_mut();
    let mut acl: *mut ACL = ptr::null_mut();
    let mut descriptor = ptr::null_mut();
    // Owner and ACL point into descriptor, allocated by GetNamedSecurityInfoW.
    // Inherited grants to the owner are valid for children of the protected directory.
    unsafe {
        let status = GetNamedSecurityInfoW(
            path.as_ptr(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            ptr::null_mut(),
            &mut acl,
            ptr::null_mut(),
            &mut descriptor,
        );
        if status != 0 {
            return Err(io::Error::from_raw_os_error(status as i32));
        }
        let check = with_user_sid(|sid| {
            if owner.is_null() || acl.is_null() || EqualSid(owner, sid) == 0 {
                return Ok(false);
            }
            for i in 0..u32::from((*acl).AceCount) {
                let mut ace = ptr::null_mut();
                if GetAce(acl, i, &mut ace) == 0 {
                    return Err(io::Error::last_os_error());
                }
                let ace = ace.cast::<ACCESS_ALLOWED_ACE>();
                if u32::from((*ace).Header.AceType) != ACCESS_ALLOWED_ACE_TYPE
                    || EqualSid(ptr::addr_of_mut!((*ace).SidStart).cast(), sid) == 0
                {
                    return Ok(false);
                }
            }
            Ok(true)
        });
        LocalFree(descriptor);
        check
    }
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
        Ok(Echo(Some((h, mode))))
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
