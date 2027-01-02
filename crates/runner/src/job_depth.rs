//! A live launcher's non-inherited event identifies the leading process by
//! PID, held open until the launch ends. Check both job membership and the
//! path back to that process. A terminal's job can contain unrelated calls.
//! This is a recursion guard for cooperating programs, never authority.
use std::{
    collections::{HashMap, HashSet},
    io,
    os::windows::io::{FromRawHandle, OwnedHandle},
    ptr,
    sync::OnceLock,
};
use windows_sys::Win32::{
    Foundation::{
        ERROR_ALREADY_EXISTS, ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_NO_MORE_FILES,
        GetLastError, INVALID_HANDLE_VALUE,
    },
    System::{
        Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
            TH32CS_SNAPPROCESS,
        },
        JobObjects::{IsProcessInJob, JobObjectBasicProcessIdList, QueryInformationJobObject},
        Threading::{CreateEventW, GetCurrentProcess, OpenEventW, SYNCHRONIZATION_SYNCHRONIZE},
    },
};

fn name(pid: u32, depth: usize) -> Vec<u16> {
    format!(r"Local\ob-calls-v1-{pid}-{depth}")
        .encode_utf16()
        .chain([0])
        .collect()
}
fn find(pid: u32) -> io::Result<Option<usize>> {
    let mut found = None;
    for level in 1..=crate::DEEPEST {
        // SAFETY: the name is terminated. The new handle belongs only to this scope.
        let name = name(pid, level);
        let h = unsafe { OpenEventW(SYNCHRONIZATION_SYNCHRONIZE, 0, name.as_ptr()) };
        if h.is_null() {
            let why = io::Error::last_os_error();
            if why.raw_os_error() == Some(ERROR_FILE_NOT_FOUND as i32) {
                continue;
            }
            return Err(why);
        }
        // SAFETY: h is a new, valid handle.
        drop(unsafe { OwnedHandle::from_raw_handle(h) });
        if found.replace(level).is_some() {
            return Err(io::ErrorKind::InvalidData.into());
        }
    }
    Ok(found)
}
pub(crate) fn publish(pid: u32, depth: usize) -> io::Result<OwnedHandle> {
    if !(1..=crate::DEEPEST).contains(&depth) || find(pid)?.is_some() {
        return Err(io::Error::other("cannot reserve a program nesting record"));
    }
    let name = name(pid, depth);
    // SAFETY: the name is terminated. Default security, no inheritance.
    let h = unsafe { CreateEventW(ptr::null(), 1, 0, name.as_ptr()) };
    if h.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: read the creation result immediately, and take its new handle.
    let (status, h) = unsafe { (GetLastError(), OwnedHandle::from_raw_handle(h)) };
    if status == ERROR_ALREADY_EXISTS || find(pid)? != Some(depth) {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    Ok(h)
}
fn members() -> io::Result<HashSet<u32>> {
    // JOBOBJECT_BASIC_PROCESS_ID_LIST starts with two DWORDs, then ULONG_PTRs.
    const HEADER: usize = 8 / size_of::<usize>();
    let mut words = vec![0usize; HEADER + 64];
    loop {
        let bytes =
            u32::try_from(size_of_val(&words[..])).map_err(|_| io::ErrorKind::InvalidData)?;
        // SAFETY: null means our immediate job. The buffer is word-aligned.
        let ok = unsafe {
            QueryInformationJobObject(
                ptr::null_mut(),
                JobObjectBasicProcessIdList,
                words.as_mut_ptr().cast(),
                bytes,
                ptr::null_mut(),
            )
        };
        if ok == 0 {
            let why = io::Error::last_os_error();
            if why.raw_os_error() != Some(ERROR_MORE_DATA as i32) {
                return Err(why);
            }
        } else {
            // SAFETY: both header words are initialized and aligned.
            let [total, used] = unsafe { *words.as_ptr().cast::<[u32; 2]>() };
            if total == used && (used as usize) <= words.len() - HEADER {
                return Ok(words[HEADER..HEADER + used as usize]
                    .iter()
                    .map(|&id| id as u32)
                    .collect());
            }
        }
        words.try_reserve(words.len()).map_err(io::Error::other)?;
        words.resize(words.len() * 2, 0);
    }
}
fn ancestors() -> io::Result<HashMap<u32, u32>> {
    // SAFETY: snapshot handle belongs to us until returned or dropped.
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a new valid handle, not inherited.
    let _snapshot = unsafe { OwnedHandle::from_raw_handle(snapshot) };
    let mut row = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    let mut parents = HashMap::new();
    // SAFETY: snapshot stays open and row is correctly sized.
    let mut more = unsafe { Process32FirstW(snapshot, &mut row) };
    while more != 0 {
        parents.insert(row.th32ProcessID, row.th32ParentProcessID);
        // SAFETY: the snapshot and row are the same.
        more = unsafe { Process32NextW(snapshot, &mut row) };
    }
    let why = io::Error::last_os_error();
    if why.raw_os_error() != Some(ERROR_NO_MORE_FILES as i32) {
        return Err(why);
    }
    Ok(parents)
}
/// The launcher's count in this job, if any.
pub fn enclosing() -> io::Result<Option<usize>> {
    static COUNT: OnceLock<Option<usize>> = OnceLock::new();
    if let Some(depth) = COUNT.get() {
        return Ok(*depth);
    }
    let mut in_job = 0;
    // SAFETY: the pseudo-handle is for this process. in_job receives the result.
    if unsafe { IsProcessInJob(GetCurrentProcess(), ptr::null_mut(), &mut in_job) } == 0 {
        return Err(io::Error::last_os_error());
    }
    if in_job == 0 {
        return Ok(None);
    }
    let mut pid = std::process::id();
    let mut found = find(pid)?;
    if found.is_none() {
        let mut ids = members()?;
        if !ids.remove(&pid) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        if !ids.is_empty() {
            let parents = ancestors()?;
            while let Some(&parent) = parents.get(&pid) {
                if !ids.remove(&parent) {
                    break;
                }
                found = find(parent)?;
                if found.is_some() {
                    break;
                }
                pid = parent;
            }
        }
    }
    Ok(*COUNT.get_or_init(|| found))
}

#[test]
fn a_marker_is_exclusive_and_ends_with_its_owner() {
    let pid = u32::MAX - std::process::id();
    let hold = publish(pid, 3).unwrap();
    assert_eq!(find(pid).unwrap(), Some(3));
    assert!(publish(pid, 4).is_err());
    assert!(publish(pid, 3).is_err());
    assert_eq!(find(pid).unwrap(), Some(3));
    drop(hold);
    assert_eq!(find(pid).unwrap(), None);
}
