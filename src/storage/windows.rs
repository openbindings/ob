//! Windows access lists and file replacement.
//!
//! A part of ob's per-user state is its owner's alone as OpenSSH for Windows
//! judges a private key: it belongs to the user running ob, SYSTEM or the
//! Administrators group, and grants nobody else anything. The system's own
//! accounts can take any file, as root can elsewhere. What ob makes there it
//! makes the user's alone.
//!
//! A document's replacement takes the document's access list, and takes its
//! name by a rename that the handles open on the document do not stop. ob's
//! writers of a document wait for each other under a lock that no reader or
//! editor meets.
use super::Part;
use std::{
    fs, io,
    os::windows::{ffi::OsStrExt, fs::OpenOptionsExt, io::AsRawHandle},
    path::Path,
    ptr,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, ERROR_INVALID_PARAMETER, ERROR_NOT_SUPPORTED, LocalFree},
    Security::{
        ACCESS_ALLOWED_ACE, ACL,
        Authorization::{
            ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
            GetNamedSecurityInfoW, GetSecurityInfo, SDDL_REVISION_1, SE_FILE_OBJECT,
        },
        DACL_SECURITY_INFORMATION, EqualSid, GetAce, GetSecurityDescriptorControl,
        GetTokenInformation, IsWellKnownSid, OWNER_SECURITY_INFORMATION,
        PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SE_DACL_PROTECTED,
        SECURITY_ATTRIBUTES, SetFileSecurityW, SetKernelObjectSecurity, TOKEN_QUERY, TOKEN_USER,
        TokenUser, UNPROTECTED_DACL_SECURITY_INFORMATION, WinBuiltinAdministratorsSid,
        WinLocalSystemSid,
    },
    Storage::FileSystem::{
        CreateDirectoryW, DELETE, FILE_FLAG_DELETE_ON_CLOSE, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_RENAME_INFO, FILE_RENAME_INFO_0, FileRenameInfoEx, LOCKFILE_EXCLUSIVE_LOCK,
        LockFileEx, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW, SYNCHRONIZE,
        SetFileInformationByHandle,
    },
    System::{
        IO::{OVERLAPPED, OVERLAPPED_0, OVERLAPPED_0_0},
        SystemServices::{ACCESS_ALLOWED_ACE_TYPE, ACCESS_DENIED_ACE_TYPE},
        Threading::{GetCurrentProcess, OpenProcessToken},
        WindowsProgramming::{
            FILE_RENAME_FLAG_POSIX_SEMANTICS, FILE_RENAME_FLAG_REPLACE_IF_EXISTS,
        },
    },
};

/// `FILE_RENAME_FLAG_IGNORE_READONLY_ATTRIBUTE`, which windows-sys does not
/// name: a rename replaces a read-only file, as rename(2) does elsewhere.
const IGNORE_READONLY: u32 = 0x40;

/// `path`, nul-terminated.
fn wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain(Some(0)).collect()
}

/// The user ob runs as.
struct User(Vec<usize>);
impl User {
    fn current() -> io::Result<Self> {
        let mut token = ptr::null_mut();
        // SAFETY: the token handle is closed below, and GetTokenInformation
        // writes no more than the length it is given into the aligned buffer.
        unsafe {
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
                return Err(io::Error::last_os_error());
            }
            let mut length = 0;
            GetTokenInformation(token, TokenUser, ptr::null_mut(), 0, &mut length);
            let mut buffer = vec![0usize; (length as usize).div_ceil(size_of::<usize>())];
            let read = GetTokenInformation(
                token,
                TokenUser,
                buffer.as_mut_ptr().cast(),
                length,
                &mut length,
            );
            let error = io::Error::last_os_error();
            CloseHandle(token);
            if read == 0 {
                return Err(error);
            }
            Ok(Self(buffer))
        }
    }
    /// The user's SID, which lives as long as this does.
    fn sid(&self) -> PSID {
        // SAFETY: GetTokenInformation filled the buffer with a TOKEN_USER.
        unsafe { (*self.0.as_ptr().cast::<TOKEN_USER>()).User.Sid }
    }
    /// Whether `sid` may hold a part of ob's per-user state: this user, or
    /// the system's own accounts.
    fn trusts(&self, sid: PSID) -> bool {
        // SAFETY: both SIDs are valid while their owners live.
        unsafe {
            EqualSid(sid, self.sid()) != 0
                || IsWellKnownSid(sid, WinLocalSystemSid) != 0
                || IsWellKnownSid(sid, WinBuiltinAdministratorsSid) != 0
        }
    }
}

/// `sid` in its string form, `S-1-...`, as icacls takes it after a `*`.
fn string(sid: PSID) -> io::Result<String> {
    let mut text = ptr::null_mut();
    // SAFETY: the SID is valid, and ConvertSidToStringSidW allocates a
    // nul-terminated string, read here and freed once.
    unsafe {
        if ConvertSidToStringSidW(sid, &mut text) == 0 {
            return Err(io::Error::last_os_error());
        }
        let length = (0..).take_while(|&i| *text.add(i) != 0).count();
        let string = String::from_utf16_lossy(std::slice::from_raw_parts(text, length));
        LocalFree(text.cast());
        Ok(string)
    }
}

/// A security descriptor the system allocated, and its parts.
struct Descriptor {
    descriptor: PSECURITY_DESCRIPTOR,
    owner: PSID,
    list: *mut ACL,
}
impl Descriptor {
    /// What `part` has of `what`: its own, not that of what a link names.
    fn of(part: Part<'_>, what: u32) -> io::Result<Self> {
        let (mut owner, mut list, mut descriptor) =
            (ptr::null_mut(), ptr::null_mut(), ptr::null_mut());
        // SAFETY: the name lives until the call returns, the handle is open,
        // and the descriptor is freed when this is dropped.
        let status = unsafe {
            match part {
                Part::Named(path) => GetNamedSecurityInfoW(
                    wide(path).as_ptr(),
                    SE_FILE_OBJECT,
                    what,
                    &mut owner,
                    ptr::null_mut(),
                    &mut list,
                    ptr::null_mut(),
                    &mut descriptor,
                ),
                Part::Open(file) => GetSecurityInfo(
                    file.as_raw_handle(),
                    SE_FILE_OBJECT,
                    what,
                    &mut owner,
                    ptr::null_mut(),
                    &mut list,
                    ptr::null_mut(),
                    &mut descriptor,
                ),
            }
        };
        if status != 0 {
            return Err(io::Error::from_raw_os_error(status as i32));
        }
        Ok(Self {
            descriptor,
            owner,
            list,
        })
    }
    /// Whether its access list ignores what its directory passes on.
    fn protected(&self) -> io::Result<bool> {
        let (mut control, mut revision) = (0, 0);
        // SAFETY: the descriptor lives until this is dropped.
        if unsafe { GetSecurityDescriptorControl(self.descriptor, &mut control, &mut revision) }
            == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(control & SE_DACL_PROTECTED != 0)
    }
    /// Who an entry of its access list allows anything that `user` does not
    /// trust, by SID, if anyone: none for a list that grants nobody else
    /// anything. An entry that denies is no grant; one of any other kind
    /// cannot be told, and counts as one to someone it cannot name, as does
    /// no list at all, which grants everyone everything.
    fn others(&self, user: &User) -> Option<Vec<String>> {
        if self.list.is_null() {
            return Some(Vec::new());
        }
        let (mut others, mut open) = (Vec::new(), false);
        // SAFETY: the list and its entries live until this is dropped; an
        // allowing entry has its SID last.
        unsafe {
            for index in 0..u32::from((*self.list).AceCount) {
                let mut entry = ptr::null_mut();
                if GetAce(self.list, index, &mut entry) == 0 {
                    open = true;
                    continue;
                }
                let entry = entry.cast::<ACCESS_ALLOWED_ACE>();
                match u32::from((*entry).Header.AceType) {
                    ACCESS_DENIED_ACE_TYPE => {}
                    ACCESS_ALLOWED_ACE_TYPE => {
                        let sid = ptr::addr_of_mut!((*entry).SidStart).cast();
                        if !user.trusts(sid) {
                            open = true;
                            others.extend(string(sid).ok().filter(|sid| !others.contains(sid)));
                        }
                    }
                    _ => open = true,
                }
            }
        }
        open.then_some(others)
    }
}
impl Drop for Descriptor {
    fn drop(&mut self) {
        // SAFETY: the system allocated it with LocalAlloc, and only this frees it.
        unsafe { LocalFree(self.descriptor) };
    }
}

/// Why a part of ob's per-user state is not its owner's alone.
pub(crate) enum Exposed {
    /// It belongs to someone else.
    Owner,
    /// Its access list grants someone else something, or cannot be read:
    /// the arguments after its name that make `icacls` repair it, where they
    /// can be told. They drop the entries it inherits and those that grant
    /// the others it names, and grant the user everything, passed on to what
    /// a directory holds.
    Open(Option<String>),
}

/// Whether others may use `part`, a directory when `dir`, from its owner and
/// access list.
pub(crate) fn exposed(part: Part<'_>, dir: bool) -> Option<Exposed> {
    let what = OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION;
    let named = matches!(part, Part::Named(_));
    let descriptor = match Descriptor::of(part, what) {
        // A file that is just being replaced can be missing for a moment. Nobody
        // reads one that is not there, and the one that ob opens is judged again.
        Err(e) if named && !dir && e.kind() == io::ErrorKind::NotFound => return None,
        descriptor => descriptor,
    };
    let (Ok(user), Ok(descriptor)) = (User::current(), descriptor) else {
        return Some(Exposed::Open(None));
    };
    if descriptor.owner.is_null() || !user.trusts(descriptor.owner) {
        return Some(Exposed::Owner);
    }
    let others = descriptor.others(&user)?;
    let repair = string(user.sid()).ok().map(|user| {
        let mut words = vec!["/inheritance:r".to_owned()];
        if !others.is_empty() {
            words.push("/remove:g".into());
            words.extend(others.iter().map(|sid| format!("*{sid}")));
        }
        let rights = if dir { "(OI)(CI)F" } else { "F" };
        words.extend(["/grant:r".into(), format!("*{user}:{rights}")]);
        let words: Vec<_> = words.iter().map(|word| crate::text::shell(word)).collect();
        words.join(" ")
    });
    Some(Exposed::Open(repair))
}

/// What makes a part of ob's per-user state the user's alone: theirs, with an
/// access list granting them everything and nobody else anything, which
/// ignores what its directory passes on and, for a directory, passes itself
/// on to what it holds.
struct Alone(PSECURITY_DESCRIPTOR);
impl Alone {
    fn new(dir: bool) -> io::Result<Self> {
        let user = string(User::current()?.sid())?;
        let passed = if dir { "OICI" } else { "" };
        let text = wide(Path::new(&format!("O:{user}D:P(A;{passed};FA;;;{user})")));
        let mut descriptor = ptr::null_mut();
        // SAFETY: the text lives until the call returns, and the descriptor
        // it makes is a LocalAlloc that this frees when it is dropped.
        if unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                text.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                ptr::null_mut(),
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(descriptor))
    }
}
impl Drop for Alone {
    fn drop(&mut self) {
        // SAFETY: the system allocated it with LocalAlloc, and only this frees it.
        unsafe { LocalFree(self.0) };
    }
}

/// Make the file at `path`, which this run just made and has written
/// nothing to, the user's alone, as [Alone] says.
pub(crate) fn private(path: &Path) -> io::Result<()> {
    let alone = Alone::new(false)?;
    // SAFETY: the name lives until the call returns, and the descriptor
    // until `alone` is dropped.
    let set = unsafe {
        SetFileSecurityW(
            wide(path).as_ptr(),
            OWNER_SECURITY_INFORMATION
                | DACL_SECURITY_INFORMATION
                | PROTECTED_DACL_SECURITY_INFORMATION,
            alone.0,
        )
    };
    if set == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// A file in the temporary directory for bytes ob keeps only while it runs
/// ([super::scratch]): opened by no other handle while ob holds it, made
/// the user's alone as [Alone] says before anything is written, and deleted
/// when its handle closes, however the process ends.
pub(crate) fn scratch() -> io::Result<fs::File> {
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_TEMPORARY, FILE_GENERIC_READ, FILE_GENERIC_WRITE, WRITE_DAC, WRITE_OWNER,
    };
    let dir = std::env::temp_dir();
    loop {
        let mut random = [0u8; 12];
        getrandom::fill(&mut random).map_err(io::Error::other)?;
        let name: String = random.iter().map(|b| format!("{b:02x}")).collect();
        let opened = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .access_mode(FILE_GENERIC_READ | FILE_GENERIC_WRITE | WRITE_DAC | WRITE_OWNER)
            .share_mode(0)
            .custom_flags(FILE_ATTRIBUTE_TEMPORARY | FILE_FLAG_DELETE_ON_CLOSE)
            .open(dir.join(format!(".ob-{name}.tmp")));
        let file = match opened {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        };
        let alone = Alone::new(false)?;
        // SAFETY: the handle is open until `file` is dropped, and the
        // descriptor until `alone` is.
        let set = unsafe {
            SetKernelObjectSecurity(
                file.as_raw_handle() as _,
                OWNER_SECURITY_INFORMATION
                    | DACL_SECURITY_INFORMATION
                    | PROTECTED_DACL_SECURITY_INFORMATION,
                alone.0,
            )
        };
        if set == 0 {
            return Err(io::Error::last_os_error());
        }
        return Ok(file);
    }
}

/// Make the directory `dir` of ob's per-user state, and each missing one
/// above it, the user's alone as each is made, as [Alone] says: another run
/// that finds one never finds it with what its directory passes on.
pub(crate) fn private_dir(dir: &Path) -> io::Result<()> {
    let missing: Vec<&Path> = dir
        .ancestors()
        .take_while(|above| !above.as_os_str().is_empty() && fs::symlink_metadata(above).is_err())
        .collect();
    if missing.is_empty() {
        return Ok(());
    }
    let alone = Alone::new(true)?;
    let attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: alone.0,
        bInheritHandle: 0,
    };
    for made in missing.into_iter().rev() {
        let mut name = verbatim(made)?;
        name.push(0);
        // SAFETY: the name and the attributes live until the call returns.
        if unsafe { CreateDirectoryW(name.as_ptr(), &attributes) } == 0 {
            let e = io::Error::last_os_error();
            // Another run made it meanwhile, as this one would have.
            if e.kind() != io::ErrorKind::AlreadyExists {
                return Err(e);
            }
        }
    }
    Ok(())
}

/// Give the file at `name`, a new one of this run's own, the access list of
/// `from`, entry for entry, and whether it ignores what its directory passes
/// on. Its own file system call takes the list as given, so an entry that the
/// directory passes on now and `from` lacks is none of the new file's.
pub(super) fn carry(from: &fs::File, name: &Path) -> io::Result<()> {
    let old = Descriptor::of(Part::Open(from), DACL_SECURITY_INFORMATION)?;
    let passed = if old.protected()? {
        PROTECTED_DACL_SECURITY_INFORMATION
    } else {
        UNPROTECTED_DACL_SECURITY_INFORMATION
    };
    // SAFETY: the name lives until the call returns, and the descriptor
    // until `old` is dropped.
    let set = unsafe {
        SetFileSecurityW(
            wide(name).as_ptr(),
            DACL_SECURITY_INFORMATION | passed,
            old.descriptor,
        )
    };
    if set == 0 {
        return Err(io::Error::last_os_error());
    }
    // Under a list that denies its deletion, the new file could not take the
    // document's name, and ob could not remove its own.
    let removable = fs::OpenOptions::new()
        .access_mode(DELETE)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(name);
    if let Err(e) = removable {
        private(name)?;
        return Err(e);
    }
    Ok(())
}

/// Lock `file`, a document, against ob's other writers of it until it is
/// closed. Windows denies every other reader and writer the bytes a lock
/// covers, so the lock covers one byte past where any document ends, which
/// only another ob asks for, as an advisory lock elsewhere is one only
/// another ob heeds.
pub(super) fn lock(file: &fs::File) -> io::Result<()> {
    const BEYOND: u64 = 1 << 62;
    let mut at = OVERLAPPED {
        Anonymous: OVERLAPPED_0 {
            Anonymous: OVERLAPPED_0_0 {
                Offset: BEYOND as u32,
                OffsetHigh: (BEYOND >> 32) as u32,
            },
        },
        ..Default::default()
    };
    // SAFETY: the handle is open and synchronous, so the call returns once
    // the lock is held, and `at` outlives it.
    if unsafe {
        LockFileEx(
            file.as_raw_handle(),
            LOCKFILE_EXCLUSIVE_LOCK,
            0,
            1,
            0,
            &mut at,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Give the file at `from` the name `to` in one step, replacing what is
/// there, read-only or not, as rename(2) does: with POSIX semantics, which
/// the handles open on the file replaced, ob's lock among them, do not stop.
/// [io::ErrorKind::Unsupported] where the file system has none, such as FAT32.
pub(super) fn rename(from: &Path, to: &Path) -> io::Result<()> {
    let target = verbatim(to)?;
    let file = fs::OpenOptions::new()
        .access_mode(DELETE | SYNCHRONIZE)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(from)?;
    renamed(&file, &target).map_err(|e| match e.raw_os_error() {
        Some(code) if NO_POSIX_RENAME.contains(&code.cast_unsigned()) => {
            io::ErrorKind::Unsupported.into()
        }
        _ => e,
    })
}
const NO_POSIX_RENAME: [u32; 2] = [ERROR_INVALID_PARAMETER, ERROR_NOT_SUPPORTED];

/// The same by MoveFileExW, which an open handle on the file at `to` stops. ob
/// itself has one only as long as it takes to read or compare the file.
pub(super) fn rename_closed(from: &Path, to: &Path) -> io::Result<()> {
    let (source, mut target) = (wide(from), verbatim(to)?);
    target.push(0);
    // SAFETY: both names are nul-terminated and live until it returns.
    let moved = unsafe {
        MoveFileExW(
            source.as_ptr(),
            target.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    };
    if moved == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Open the document at `path` to read it, with nobody else, not even a reader:
/// it fails while anybody has it open, and until it is closed nobody opens it.
pub(super) fn alone(path: &Path) -> io::Result<fs::File> {
    let mut options = fs::OpenOptions::new();
    options.read(true).share_mode(0).open(path)
}

/// Open the file at `path` for what it is, and not for its text, which also works
/// while somebody has it [alone].
pub(super) fn look(path: &Path) -> io::Result<fs::File> {
    fs::OpenOptions::new().access_mode(0).open(path)
}

/// Have the file at `path`, one of ob's own, no longer read-only, as it is once it
/// has the access rules of such a document. Only some volumes delete it otherwise.
#[allow(clippy::permissions_set_readonly_false, reason = "Windows has one bit")]
pub(super) fn deletable(path: &Path) {
    if let Ok(meta) = fs::metadata(path) {
        let mut mode = meta.permissions();
        mode.set_readonly(false);
        let _ = fs::set_permissions(path, mode);
    }
}

/// The turn to compare a document and replace it, where ob cannot hold the
/// document meanwhile. It is `file`, in the same folder, which only one can have
/// open, on this computer or on another that shares the folder, and which goes
/// when it is closed, however ob ends. One that was left there all the same, as
/// after a power cut, is open nowhere, and so is as good as a new one.
pub(super) fn turn(file: &Path) -> io::Result<fs::File> {
    // One that is read-only, or no file, stays so: no use to wait.
    if let Ok(there) = fs::symlink_metadata(file) {
        super::regular(&there)?;
        if there.permissions().readonly() {
            return Err(io::Error::other("it is read-only"));
        }
    }
    let began = Instant::now();
    loop {
        match take(file) {
            Err(e) if denied(&e) && began.elapsed().as_secs() < 20 => std::thread::sleep(PAUSE),
            result => return result,
        }
    }
}

/// A link that came there meanwhile is taken itself, and goes, and not the file
/// that it leads to.
fn take(file: &Path) -> io::Result<fs::File> {
    fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .share_mode(0)
        .custom_flags(FILE_FLAG_DELETE_ON_CLOSE | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(file)
}

/// Whether to try again: a file is open elsewhere, or about to go, which Windows
/// calls denied.
pub(super) fn denied(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::PermissionDenied || crate::obi::in_use(error)
}
pub(super) const PAUSE: Duration = Duration::from_millis(5);

/// Rename the open `file` to `target`, a full name without its nul.
fn renamed(file: &fs::File, target: &[u16]) -> io::Result<()> {
    let name = size_of_val(target);
    let size = std::mem::offset_of!(FILE_RENAME_INFO, FileName) + name + size_of::<u16>();
    // A buffer of whole FILE_RENAME_INFOs, so it is aligned for one, with
    // room for the name and its nul after the fixed part.
    let mut buffer =
        vec![FILE_RENAME_INFO::default(); size.div_ceil(size_of::<FILE_RENAME_INFO>())];
    let info = buffer.as_mut_ptr();
    // SAFETY: the buffer holds `size` bytes, aligned for the struct, and the
    // name is copied into the room after its fixed part.
    unsafe {
        (*info).Anonymous = FILE_RENAME_INFO_0 {
            Flags: FILE_RENAME_FLAG_REPLACE_IF_EXISTS
                | FILE_RENAME_FLAG_POSIX_SEMANTICS
                | IGNORE_READONLY,
        };
        (*info).RootDirectory = ptr::null_mut();
        (*info).FileNameLength = name as u32;
        let at = ptr::addr_of_mut!((*info).FileName).cast::<u16>();
        at.copy_from_nonoverlapping(target.as_ptr(), target.len());
        at.add(target.len()).write(0);
        if SetFileInformationByHandle(
            file.as_raw_handle(),
            FileRenameInfoEx,
            info.cast(),
            size as u32,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

/// `path` in full and verbatim, `\\?\C:\...` or `\\?\UNC\server\...`, as a
/// rename by handle takes it, without its nul.
fn verbatim(path: &Path) -> io::Result<Vec<u16>> {
    let full: Vec<u16> = std::path::absolute(path)?
        .as_os_str()
        .encode_wide()
        .collect();
    let prefix = |text: &str| text.encode_utf16().collect::<Vec<u16>>();
    if full.starts_with(&prefix(r"\\?\")) || full.starts_with(&prefix(r"\\.\")) {
        return Ok(full);
    }
    if let Some(share) = full.strip_prefix(prefix(r"\\").as_slice()) {
        return Ok([prefix(r"\\?\UNC\").as_slice(), share].concat());
    }
    Ok([prefix(r"\\?\").as_slice(), &full].concat())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// ob has a document to itself only while nobody else has it open. Another ob
    /// waits for that.
    #[test]
    fn a_document_that_ob_has_alone_is_open_to_nobody_else() {
        let folder = tempfile::tempdir().unwrap();
        let document = folder.path().join("doc.obi.json");
        fs::write(&document, "text").unwrap();
        // This one shares all it can.
        let reader = fs::File::open(&document).unwrap();
        assert!(crate::obi::in_use(&alone(&document).unwrap_err()));
        drop(reader);

        // Another program, such as a virus scanner, can have it for a moment.
        let alone = super::super::patient(|| alone(&document)).unwrap();
        assert!(crate::obi::in_use(&fs::File::open(&document).unwrap_err()));
        look(&document).unwrap();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(Duration::from_millis(50));
                drop(alone);
            });
            super::super::open(&document).unwrap();
        });
    }

    /// Others can use no file that is not there, as while it is being replaced. Of
    /// a folder, which nobody judges again, ob takes nothing for granted.
    #[test]
    fn a_file_that_is_not_there_is_open_to_nobody() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("none");
        assert!(exposed(Part::Named(&path), false).is_none());
        assert!(exposed(Part::Named(&path), true).is_some());
    }

    #[test]
    fn a_link_in_the_place_of_the_turn_goes_and_its_file_stays() {
        let folder = tempfile::tempdir().unwrap();
        let (kept, link) = (folder.path().join("kept"), folder.path().join(".ob-turn"));
        fs::write(&kept, "theirs").unwrap();
        std::os::windows::fs::symlink_file(&kept, &link).unwrap();
        drop(take(&link).unwrap());
        assert_eq!(fs::read_to_string(&kept).unwrap(), "theirs");
        assert!(fs::symlink_metadata(&link).is_err());
    }
}
