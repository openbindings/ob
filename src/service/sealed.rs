//! A record that Windows encrypts for its user, in the record's own file. The
//! Data Protection API keeps the keys: only this user can decrypt it, and as a
//! rule only on this computer. It asks nobody and sets no limit on the size.
//! Elsewhere a stand-in takes its place, for the tests alone.
use super::*;

pub(super) const MARK: &[u8] = b"ob:windows-dpapi:1\n";
/// ERROR_INVALID_DATA, as Windows says of what it did not encrypt so.
const DAMAGED: u32 = 13;
/// More than the encryption adds to a record.
pub(super) const ADDS: u64 = 1024;

/// Only what this session can open again: a session without the keys may not
/// notice before that.
pub(crate) fn seal(record: &[u8]) -> Result<Vec<u8>> {
    let again = |sealed: Vec<u8>| match system::open(&sealed)? == record {
        true => Ok(sealed),
        false => Err(DAMAGED),
    };
    let sealed = system::seal(record).and_then(again).map_err(|status| {
        Error::usage(format!(
            "the context is not stored, because Windows did not encrypt it for your account (status {status:#x})"
        ))
        .hint(super::credentials::SIGN_IN)
        .hint("or give it to each call with --context @FILE")
    })?;
    Ok([MARK, &sealed].concat())
}
/// What `file` holds, or the status that Windows gave.
pub(super) fn open(file: &[u8]) -> std::result::Result<Vec<u8>, u32> {
    system::open(file.strip_prefix(MARK).unwrap_or_default())
}
#[cfg(windows)]
mod system {
    use std::ptr;
    use windows_sys::Win32::{
        Foundation::{GetLastError, LocalFree},
        Security::Cryptography::{
            CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
        },
    };

    fn blob(data: &[u8]) -> Result<CRYPT_INTEGER_BLOB, u32> {
        Ok(CRYPT_INTEGER_BLOB {
            cbData: u32::try_from(data.len()).map_err(|_| super::DAMAGED)?,
            pbData: data.as_ptr().cast_mut(),
        })
    }
    /// # Safety
    /// `made` is what a call that returned `done` left there.
    unsafe fn taken(done: i32, made: CRYPT_INTEGER_BLOB) -> Result<Vec<u8>, u32> {
        // SAFETY: a call that succeeded left a LocalAlloc of that length, which
        // only this reads, clears and frees.
        unsafe {
            if done == 0 {
                return Err(GetLastError());
            }
            let there = std::slice::from_raw_parts_mut(made.pbData, made.cbData as usize);
            let bytes = there.to_vec();
            // It can be a login. A plain write before the end could be left out.
            for byte in there {
                ptr::write_volatile(byte, 0);
            }
            LocalFree(made.pbData.cast());
            Ok(bytes)
        }
    }
    pub fn seal(data: &[u8]) -> Result<Vec<u8>, u32> {
        let (given, mut made) = (blob(data)?, CRYPT_INTEGER_BLOB::default());
        // SAFETY: the data lives until the call returns, which only reads it.
        unsafe {
            let done = CryptProtectData(
                &given,
                ptr::null(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut made,
            );
            taken(done, made)
        }
    }
    pub fn open(data: &[u8]) -> Result<Vec<u8>, u32> {
        #[cfg(test)]
        super::keys()?;
        let (given, mut made) = (blob(data)?, CRYPT_INTEGER_BLOB::default());
        // SAFETY: as above.
        unsafe {
            let done = CryptUnprotectData(
                &given,
                ptr::null_mut(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut made,
            );
            taken(done, made)
        }
    }
}
/// It hides nothing from a person, but no test finds a login in it, and it
/// notices a change, as Windows does.
#[cfg(all(test, not(windows)))]
mod system {
    use sha2::{Digest, Sha256};
    pub fn seal(data: &[u8]) -> Result<Vec<u8>, u32> {
        let hidden = data.iter().map(|byte| byte ^ 0xa5);
        Ok(Sha256::digest(data).into_iter().chain(hidden).collect())
    }
    pub fn open(data: &[u8]) -> Result<Vec<u8>, u32> {
        super::keys()?;
        let (sum, hidden) = data.split_at_checked(32).ok_or(super::DAMAGED)?;
        let data: Vec<u8> = hidden.iter().map(|byte| byte ^ 0xa5).collect();
        let is_same = Sha256::digest(&data)[..] == *sum;
        is_same.then_some(data).ok_or(super::DAMAGED)
    }
}

/// Whether this system encrypts files so.
pub(super) fn is_used() -> bool {
    #[cfg(test)]
    return USED.get();
    #[cfg(not(test))]
    true
}
#[cfg(test)]
thread_local! {
    static USED: std::cell::Cell<bool> = const { std::cell::Cell::new(cfg!(windows)) };
    /// Whether this thread is in a session that cannot open what it encrypts.
    static NO_KEYS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}
#[cfg(test)]
fn keys() -> std::result::Result<(), u32> {
    (!NO_KEYS.get()).then_some(()).ok_or(0x8009_000b)
}
#[cfg(test)]
pub(super) fn as_on_windows<T>(work: impl FnOnce() -> T) -> T {
    let before = USED.replace(true);
    let done = work();
    USED.set(before);
    done
}
#[cfg(test)]
pub(super) fn without_keys<T>(work: impl FnOnce() -> T) -> T {
    NO_KEYS.set(true);
    let done = work();
    NO_KEYS.set(false);
    done
}
