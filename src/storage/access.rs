//! Who may read and write a document, carried to the file that replaces it.
//! The new file never grants more than the old one did (STYLE S4): a group
//! this user cannot give costs the group and others what they had beyond each
//! other, and an access rule that cannot be carried is a failure. Other
//! extended attributes are carried where they can be.
//!
//! And who may read and write a part of ob's per-user state, which is its
//! owner's alone: its mode says so, and so must its access list.
use super::Part;
use std::{
    fs, io,
    os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt, fchown},
    path::Path,
};

/// Make the directory `dir` of ob's per-user state, and each missing one
/// above it, for its owner alone: mode 0700 and no access list. On macOS a
/// new directory takes the entries its parent passes on, which can grant
/// others what its mode does not, and passes them on to what is made in it.
pub(crate) fn private_dir(dir: &Path) -> io::Result<()> {
    // A relative name ends in the empty one, the current directory.
    let missing: Vec<&Path> = dir
        .ancestors()
        .take_while(|above| !above.as_os_str().is_empty() && fs::symlink_metadata(above).is_err())
        .collect();
    for made in missing.into_iter().rev() {
        match fs::DirBuilder::new().mode(0o700).create(made) {
            Ok(()) => unlisted(Part::Named(made))?,
            // Another run made it meanwhile, and gives it none in turn.
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// Give a part of ob's per-user state that this run just made no access
/// list, clearing the entries it inherited from its directory.
pub(crate) fn unlisted(part: Part<'_>) -> io::Result<()> {
    #[cfg(target_os = "macos")]
    return list::List::empty()?.set(part);
    #[cfg(not(target_os = "macos"))]
    {
        // A Linux access control list shows in the mode's group class, which
        // ob makes empty, so what a new part inherits grants nothing.
        let _ = part;
        Ok(())
    }
}

/// Whether an access list on a part of ob's per-user state may grant someone
/// other than its owner, `owner`, what its mode does not: on macOS, an entry
/// that allows a group or another user anything, or a list ob cannot read.
/// Elsewhere the mode shows it: a Linux list's grants are bounded by the
/// mode's group class.
pub(crate) fn shared(part: Part<'_>, owner: u32) -> bool {
    #[cfg(target_os = "macos")]
    return match list::List::of_part(part) {
        Ok(None) => false,
        Ok(Some(list)) => list.allows_other_than(owner),
        Err(_) => true,
    };
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (part, owner);
        false
    }
}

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
    use super::Part;
    use rustix::fs::{Access, access};
    use std::{
        ffi::{CString, c_char, c_int, c_uint, c_void},
        fs, io,
        os::{fd::AsRawFd, unix::ffi::OsStrExt},
        path::Path,
    };

    /// <sys/acl.h>, acl(3).
    const ACL_TYPE_EXTENDED: c_uint = 0x100;
    const ACL_FIRST_ENTRY: c_int = 0;
    const ACL_NEXT_ENTRY: c_int = -1;
    const ACL_EXTENDED_ALLOW: c_uint = 1;
    /// <membership.h>, mbr_uuid_to_id(3).
    const ID_TYPE_UID: c_int = 0;
    unsafe extern "C" {
        fn acl_get_fd_np(fd: c_int, kind: c_uint) -> *mut c_void;
        fn acl_set_fd_np(fd: c_int, acl: *mut c_void, kind: c_uint) -> c_int;
        fn acl_get_link_np(path: *const c_char, kind: c_uint) -> *mut c_void;
        fn acl_set_link_np(path: *const c_char, kind: c_uint, acl: *mut c_void) -> c_int;
        fn acl_init(count: c_int) -> *mut c_void;
        fn acl_free(acl: *mut c_void) -> c_int;
        fn acl_get_entry(acl: *mut c_void, id: c_int, entry: *mut *mut c_void) -> c_int;
        fn acl_get_tag_type(entry: *mut c_void, tag: *mut c_uint) -> c_int;
        fn acl_get_qualifier(entry: *mut c_void) -> *mut c_void;
        fn mbr_uuid_to_id(uuid: *const u8, id: *mut u32, kind: *mut c_int) -> c_int;
    }
    /// <sys/unistd.h>, access(2): whether the file may be deleted.
    const DELETE_OK: c_int = 1 << 12;

    fn named(path: &Path) -> io::Result<CString> {
        CString::new(path.as_os_str().as_bytes()).map_err(|_| io::ErrorKind::InvalidInput.into())
    }

    pub(super) struct List(*mut c_void);
    impl List {
        pub(super) fn empty() -> io::Result<Self> {
            // SAFETY: it takes no memory of ours.
            Self::of(unsafe { acl_init(0) })
        }
        /// None where the file, or its file system, has none.
        fn get(file: &fs::File) -> io::Result<Option<Self>> {
            Self::of_part(Part::Open(file))
        }
        /// The part's list, not that of what a symbolic link there names.
        pub(super) fn of_part(part: Part<'_>) -> io::Result<Option<Self>> {
            let list = Self::of(match part {
                // SAFETY: the descriptor is open.
                Part::Open(file) => unsafe { acl_get_fd_np(file.as_raw_fd(), ACL_TYPE_EXTENDED) },
                // SAFETY: the name lives until the call returns.
                Part::Named(path) => unsafe {
                    acl_get_link_np(named(path)?.as_ptr(), ACL_TYPE_EXTENDED)
                },
            });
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
        pub(super) fn set(&self, part: Part<'_>) -> io::Result<()> {
            let set = match part {
                // SAFETY: the descriptor is open, and the list lives until it
                // is dropped.
                Part::Open(file) => unsafe {
                    acl_set_fd_np(file.as_raw_fd(), self.0, ACL_TYPE_EXTENDED)
                },
                // SAFETY: as above, and the name lives until the call returns.
                Part::Named(path) => unsafe {
                    acl_set_link_np(named(path)?.as_ptr(), ACL_TYPE_EXTENDED, self.0)
                },
            };
            if set == 0 {
                return Ok(());
            }
            Err(io::Error::last_os_error())
        }
        /// Whether an entry allows anything to a group, or to a user other
        /// than `owner`; one whose holder cannot be told counts as another's.
        pub(super) fn allows_other_than(&self, owner: u32) -> bool {
            let mut entry = std::ptr::null_mut();
            let mut next = ACL_FIRST_ENTRY;
            // SAFETY: the list lives until it is dropped, and each entry
            // belongs to it.
            while unsafe { acl_get_entry(self.0, next, &mut entry) } == 0 {
                next = ACL_NEXT_ENTRY;
                let mut tag = 0;
                // SAFETY: the entry is the list's.
                if unsafe { acl_get_tag_type(entry, &mut tag) } != 0 {
                    return true;
                }
                if tag == ACL_EXTENDED_ALLOW && !holder_is(entry, owner) {
                    return true;
                }
            }
            false
        }
    }
    /// Whether the user `owner` holds the entry.
    fn holder_is(entry: *mut c_void, owner: u32) -> bool {
        // SAFETY: the entry is a list's; an extended entry's qualifier is the
        // 16 bytes of its holder's UUID, freed with acl_free.
        let uuid = unsafe { acl_get_qualifier(entry) };
        if uuid.is_null() {
            return false;
        }
        let (mut id, mut kind) = (0, -1);
        // SAFETY: the UUID lives until it is freed below.
        let found = unsafe { mbr_uuid_to_id(uuid.cast(), &mut id, &mut kind) } == 0;
        // SAFETY: acl_get_qualifier made it, and only this frees it.
        unsafe { acl_free(uuid) };
        found && kind == ID_TYPE_UID && id == owner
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
            (Some(list), _) => list.set(Part::Open(to))?,
            (None, Some(_)) => List::empty()?.set(Part::Open(to))?,
        }
        // Under a list that denies its deletion, neither file could take the
        // other's place, and ob could not remove its own.
        let removable = access(name, Access::from_bits_retain(DELETE_OK));
        if removable.is_err() {
            List::empty()?.set(Part::Open(to))?;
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
