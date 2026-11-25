//! Who may read and write a document, carried to the file that replaces it.
//! The new file never grants more than the old one did (STYLE S4): a group
//! this user cannot give costs the group and others what they had beyond each
//! other, and an access rule that cannot be carried is a failure. Other
//! extended attributes are carried where they can be.
use std::{
    fs, io,
    os::unix::fs::{MetadataExt, PermissionsExt, fchown},
    path::Path,
};

/// Give `to`, a new file of this run's own under the name `name`, what `from`
/// has. Until it has it, its mode gives it to its owner alone.
pub(super) fn carry(from: &fs::File, to: &fs::File, name: &Path) -> io::Result<()> {
    let old = from.metadata()?;
    let held = |now: &fs::Metadata| Held {
        owner: now.uid() == old.uid(),
        group: now.gid() == old.gid(),
    };
    let mut kept = held(&to.metadata()?);
    if !kept.both() {
        // Root can give the owner; anyone else, a group of their own.
        let give = |uid| fchown(to, uid, Some(old.gid()));
        if give(Some(old.uid())).is_err() {
            let _ = give(None);
        }
        kept = held(&to.metadata()?);
    }
    // Before the mode, which can keep an attribute from being written.
    attributes::carry(from, to, kept.both())?;
    to.set_permissions(fs::Permissions::from_mode(mode(old.mode(), kept)))?;
    #[cfg(target_os = "macos")]
    list::carry(from, to, name)?;
    #[cfg(not(target_os = "macos"))]
    let _ = name;
    Ok(())
}

/// Whether the new file has the old one's owner and its group.
#[derive(Clone, Copy)]
struct Held {
    owner: bool,
    group: bool,
}
impl Held {
    fn both(self) -> bool {
        self.owner && self.group
    }
}

/// The permissions of a file that replaces one of mode `old`. Each class gets
/// only what everyone now in it had: the old owner may have come under the
/// group or the others, and a member of either group under the other class.
/// Writing a file in place takes its set-user-ID and set-group-ID bits, and so
/// does this.
fn mode(old: u32, kept: Held) -> u32 {
    let (owner, group, others) = (old >> 6 & 7, old >> 3 & 7, old & 7);
    let former = if kept.owner { 7 } else { owner };
    let (group, others) = if kept.group {
        (group & former, others & former)
    } else {
        let either = group & others & former;
        (either, either)
    };
    owner << 6 | group << 3 | others
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod attributes {
    use rustix::{
        fs::{
            XattrFlags, fgetxattr, fgetxattr_query, flistxattr, flistxattr_query, fremovexattr,
            fsetxattr,
        },
        io::{Errno, Result},
    };
    use std::{
        ffi::{CStr, CString},
        fs, io,
    };

    /// Whether attributes can be access rules: on Linux, the access control
    /// list a file system has (`system.posix_acl_access`, `system.nfs4_acl`)
    /// and the SELinux label.
    const RULES: bool = cfg!(target_os = "linux");
    fn rule(name: &CStr) -> bool {
        let name = name.to_bytes();
        RULES && (list(name) || name == b"security.selinux")
    }
    fn list(name: &[u8]) -> bool {
        name.starts_with(b"system.")
    }

    /// Give `to` the attributes of `from`, and no access rule `from` lacks.
    /// `same` is whether they have one owner and one group: a Linux access
    /// control list says what both get, so without that it is not carried.
    pub(super) fn carry(from: &fs::File, to: &fs::File, same: bool) -> io::Result<()> {
        let names = match names(from) {
            Err(_) if !RULES => Vec::new(),
            names => names?,
        };
        for name in &names {
            let value = get(from, name);
            if !rule(name) {
                // Nobody can read or write more without one of these. The
                // other Linux ones are the system's, or vouch for the bytes of
                // the old file.
                if !RULES || name.to_bytes().starts_with(b"user.") {
                    let _ = value.and_then(|value| set(to, name, &value));
                }
                continue;
            }
            let value = value?;
            if list(name.to_bytes()) && !same {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            if get(to, name).ok().as_ref() != Some(&value) {
                set(to, name, &value)?;
            }
        }
        for name in self::names(to)? {
            if rule(&name) && !names.contains(&name) {
                fremovexattr(to, &name)?;
            }
        }
        Ok(())
    }
    fn names(file: &fs::File) -> Result<Vec<CString>> {
        let list = match sized(|| flistxattr_query(file), |value| flistxattr(file, value)) {
            // A file system without them.
            Err(Errno::NOTSUP) => return Ok(Vec::new()),
            list => list?,
        };
        let names = list.split_inclusive(|byte| *byte == 0);
        Ok(names
            .filter_map(|name| Some(CStr::from_bytes_with_nul(name).ok()?.to_owned()))
            .collect())
    }
    fn get(file: &fs::File, name: &CStr) -> Result<Vec<u8>> {
        sized(
            || fgetxattr_query(file, name),
            |value| fgetxattr(file, name, value),
        )
    }
    fn set(file: &fs::File, name: &CStr, value: &[u8]) -> Result<()> {
        fsetxattr(file, name, value, XattrFlags::empty())
    }
    /// What `read` fills of a buffer of the size that `size` gives.
    fn sized(
        size: impl Fn() -> Result<usize>,
        read: impl Fn(&mut [u8]) -> Result<usize>,
    ) -> Result<Vec<u8>> {
        loop {
            let mut value = vec![0; size()?];
            match read(&mut value) {
                // It grew meanwhile.
                Err(Errno::RANGE) => {}
                length => {
                    value.truncate(length?);
                    return Ok(value);
                }
            }
        }
    }
}
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
mod attributes {
    pub(super) fn carry(_: &std::fs::File, _: &std::fs::File, _: bool) -> std::io::Result<()> {
        Ok(())
    }
}

/// macOS access control lists, entry for entry: a copy with `fcopyfile` would
/// keep the entries the new file inherited and leave out those the old one
/// did.
#[cfg(target_os = "macos")]
mod list {
    use rustix::fs::{Access, access};
    use std::{
        ffi::{c_int, c_uint, c_void},
        fs, io,
        os::fd::AsRawFd,
        path::Path,
    };

    /// <sys/acl.h>, acl(3).
    const ACL_TYPE_EXTENDED: c_uint = 0x100;
    unsafe extern "C" {
        fn acl_get_fd_np(fd: c_int, kind: c_uint) -> *mut c_void;
        fn acl_set_fd_np(fd: c_int, acl: *mut c_void, kind: c_uint) -> c_int;
        fn acl_init(count: c_int) -> *mut c_void;
        fn acl_free(acl: *mut c_void) -> c_int;
    }
    /// <sys/unistd.h>, access(2): whether the file may be deleted.
    const DELETE_OK: c_int = 1 << 12;

    struct List(*mut c_void);
    impl List {
        fn empty() -> io::Result<Self> {
            // SAFETY: it takes no memory of ours.
            Self::of(unsafe { acl_init(0) })
        }
        /// None where the file, or its file system, has none.
        fn get(file: &fs::File) -> io::Result<Option<Self>> {
            // SAFETY: the descriptor is open.
            let list = Self::of(unsafe { acl_get_fd_np(file.as_raw_fd(), ACL_TYPE_EXTENDED) });
            match list {
                Err(e) if matches!(e.raw_os_error(), Some(libc::ENOENT | libc::ENOTSUP)) => {
                    Ok(None)
                }
                list => list.map(Some),
            }
        }
        fn of(list: *mut c_void) -> io::Result<Self> {
            if list.is_null() {
                return Err(io::Error::last_os_error());
            }
            Ok(Self(list))
        }
        fn set(&self, file: &fs::File) -> io::Result<()> {
            // SAFETY: the descriptor is open, and the list lives until it is
            // dropped.
            let set = unsafe { acl_set_fd_np(file.as_raw_fd(), self.0, ACL_TYPE_EXTENDED) };
            if set == 0 {
                return Ok(());
            }
            Err(io::Error::last_os_error())
        }
    }
    impl Drop for List {
        fn drop(&mut self) {
            // SAFETY: acl_init or acl_get_fd_np made it, and only this frees it.
            unsafe { acl_free(self.0) };
        }
    }

    pub(super) fn carry(from: &fs::File, to: &fs::File, name: &Path) -> io::Result<()> {
        match (List::get(from)?, List::get(to)?) {
            (None, None) => return Ok(()),
            (Some(list), _) => list.set(to)?,
            (None, Some(_)) => List::empty()?.set(to)?,
        }
        // Under a list that denies its deletion, neither file could take the
        // other's place, and ob could not remove its own.
        let removable = access(name, Access::from_bits_retain(DELETE_OK));
        if removable.is_err() {
            List::empty()?.set(to)?;
        }
        Ok(removable?)
    }
}

#[cfg(test)]
mod tests {
    use super::{Held, mode};

    /// Nobody comes to have a permission that they might not have had,
    /// whichever of the owner and the group the new file could not keep, and
    /// nobody loses one that the new file could have left them.
    #[test]
    fn a_mode_never_grants_more() {
        let kept = |owner, group| Held { owner, group };
        for old in 0..=0o777 {
            for (owner, group) in [(true, true), (false, true), (true, false), (false, false)] {
                let new = mode(old, kept(owner, group));
                let class = |mode: u32, class: u32| mode >> (3 * class) & 7;
                assert_eq!(class(new, 2), class(old, 2));
                for to in [0, 1] {
                    // The classes that those now in this one may have been in.
                    let from = [(0, !group || to == 0), (1, !group || to == 1), (2, !owner)];
                    let had = from
                        .into_iter()
                        .filter(|(_, possible)| *possible)
                        .fold(7, |had, (from, _)| had & class(old, from));
                    assert_eq!(class(new, to), had, "{old:o} {new:o}");
                }
            }
        }
        // A teammate's edit of a file their group may write leaves it so.
        assert_eq!(mode(0o664, kept(false, true)), 0o664);
        assert_eq!(mode(0o640, kept(true, false)), 0o600);
        assert_eq!(mode(0o664, kept(true, false)), 0o644);
        assert_eq!(mode(0o6755, kept(true, true)), 0o755);
    }
}
