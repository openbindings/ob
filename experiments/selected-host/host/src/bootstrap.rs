//! Single-threaded bootstrap: mark every descriptor the caller left open
//! above stderr close-on-exec, so the provider inherits only its three pipes.
//! This binary-only module holds the crate's only unsafe code (one integer
//! `fcntl` wrapper); the shared library forbids unsafe.
use std::io;

#[cfg(target_os = "macos")]
const OPEN_FDS: &str = "/dev/fd";
#[cfg(target_os = "linux")]
const OPEN_FDS: &str = "/proc/self/fd";
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
compile_error!("host13 lists open descriptors only on macOS and Linux");

/// Call before any thread starts, so no descriptor opens or closes meanwhile.
pub fn close_inherited_on_exec() -> Result<(), String> {
    let cannot = |e: io::Error| format!("cannot list inherited descriptors in {OPEN_FDS}: {e}");
    let mut fds = Vec::new();
    for entry in std::fs::read_dir(OPEN_FDS).map_err(cannot)? {
        let name = entry.map_err(cannot)?.file_name();
        match name.to_str().and_then(|n| n.parse::<libc::c_int>().ok()) {
            Some(fd) if fd > 2 => fds.push(fd),
            Some(_) => {}
            None => return Err(format!("unexpected entry {name:?} in {OPEN_FDS}")),
        }
    }
    // The listing's own descriptor is closed by now and reports EBADF.
    for fd in fds {
        set_cloexec(fd).map_err(|e| format!("cannot isolate inherited descriptor {fd}: {e}"))?;
    }
    Ok(())
}

#[allow(unsafe_code)]
fn set_cloexec(fd: libc::c_int) -> io::Result<()> {
    // SAFETY: F_GETFD takes and returns plain integers and touches no memory.
    // A number that is not open fails with EBADF; nothing is borrowed or owned.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
    if flags < 0 {
        let e = io::Error::last_os_error();
        return if e.raw_os_error() == Some(libc::EBADF) {
            Ok(())
        } else {
            Err(e)
        };
    }
    if flags & libc::FD_CLOEXEC != 0 {
        return Ok(());
    }
    // SAFETY: as above; FD_CLOEXEC changes only what a later exec inherits,
    // not ownership or I/O on the descriptor in this process.
    if unsafe { libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
