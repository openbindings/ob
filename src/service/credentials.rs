//! Native credential storage. A private index marker contains only the backend
//! name. The native record holds the document and source key, the digest of
//! the exact source entry, its context and any renewal tokens from sign-in. On
//! Windows the file itself is that record, encrypted ([super::sealed]).
use super::*;
use std::sync::mpsc;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Backend {
    Files,
    #[cfg(target_os = "macos")]
    Keychain,
    #[cfg(target_os = "linux")]
    SecretService,
    /// In its file, encrypted by Windows.
    #[cfg(any(windows, test))]
    Sealed,
    /// Stands in for a system's store that asks a person at each use, and
    /// holds as little as the Secret Service.
    #[cfg(test)]
    Asks,
}
impl Backend {
    /// Whether it is one of the system, which `OB_CONFIG_DIR` keeps ob out of.
    pub fn is_the_systems(self) -> bool {
        #[cfg(test)]
        if self == Self::Asks {
            return false;
        }
        !self.in_its_file()
    }
    /// Whether the record's own file holds it, and not another store.
    pub fn in_its_file(self) -> bool {
        #[cfg(any(windows, test))]
        if self == Self::Sealed {
            return true;
        }
        self == Self::Files
    }
    /// The file for a record that is kept there.
    pub fn sealed(self, record: Vec<u8>) -> Result<Vec<u8>> {
        #[cfg(any(windows, test))]
        if self == Self::Sealed {
            return sealed::seal(&record);
        }
        Ok(record)
    }
    /// The record in such a file, or the status that says why not.
    pub fn opened(self, file: Vec<u8>) -> std::result::Result<Vec<u8>, u32> {
        #[cfg(any(windows, test))]
        if self == Self::Sealed {
            return sealed::open(&file);
        }
        Ok(file)
    }
    pub fn record_limit(self) -> Option<u64> {
        match self {
            Self::Files => Some(store::record_limit()),
            #[cfg(any(windows, test))]
            Self::Sealed => Some(store::record_limit().saturating_sub(sealed::ADDS)),
            #[cfg(test)]
            Self::Asks => Some(asks::LIMIT as u64),
            #[cfg(target_os = "linux")]
            Self::SecretService => Some(SECRET_TOOL_LIMIT),
            #[cfg(target_os = "macos")]
            Self::Keychain => None,
        }
    }
    pub fn default_for_user() -> Self {
        #[cfg(target_os = "macos")]
        {
            // No default keychain or no keychain service in this account. A
            // locked keychain, denied access or other failure never downgrades.
            use security_framework::os::macos::keychain::SecKeychain;
            let absent = matches!(
                SecKeychain::default(),
                Err(e) if matches!(e.code(), -25307 | -25294 | -25291)
            );
            if !absent {
                return Self::Keychain;
            }
        }
        #[cfg(target_os = "linux")]
        if secret_service_available() {
            return Self::SecretService;
        }
        #[cfg(windows)]
        return Self::Sealed;
        #[cfg(not(windows))]
        Self::Files
    }
    pub fn marker(self) -> Option<&'static [u8]> {
        match self {
            Self::Files => None,
            #[cfg(target_os = "macos")]
            Self::Keychain => Some(b"ob:macos-keychain:1\n"),
            #[cfg(target_os = "linux")]
            Self::SecretService => Some(b"ob:secret-service:1\n"),
            #[cfg(any(windows, test))]
            Self::Sealed => None,
            #[cfg(test)]
            Self::Asks => Some(asks::MARKER),
        }
    }
    /// Whether the file is a marker as ob writes them, whichever store it names.
    pub fn marks(bytes: &[u8]) -> bool {
        bytes.starts_with(b"ob:")
    }
    /// The store a record's file names; None for one this ob does not know,
    /// or a file ob does not write.
    pub fn from_marker(bytes: &[u8]) -> Option<Self> {
        match bytes {
            #[cfg(target_os = "macos")]
            b"ob:macos-keychain:1\n" => Some(Self::Keychain),
            #[cfg(target_os = "linux")]
            b"ob:secret-service:1\n" => Some(Self::SecretService),
            #[cfg(any(windows, test))]
            _ if bytes.starts_with(sealed::MARK) => Some(Self::Sealed),
            #[cfg(test)]
            asks::MARKER => Some(Self::Asks),
            _ if bytes.first() == Some(&b'{') => Some(Self::Files),
            _ => None,
        }
    }
    /// What a person calls it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Files => "the context store",
            #[cfg(target_os = "macos")]
            Self::Keychain => "the macOS Keychain",
            #[cfg(target_os = "linux")]
            Self::SecretService => "the Secret Service",
            #[cfg(any(windows, test))]
            Self::Sealed => "the context store",
            #[cfg(test)]
            Self::Asks => "the store that asks",
        }
    }
    /// The system can ask a person first, for as long as they take. ob says that
    /// it waits, and a deadline or a signal ends the wait, not the question.
    pub fn read(self, id: &str) -> Result<Option<Vec<u8>>> {
        let id = id.to_owned();
        waited(self.name(), move || self.read_now(&id))
    }
    // Windows has no other store than files.
    #[cfg_attr(windows, allow(unused_variables))]
    fn read_now(self, id: &str) -> Result<Option<Vec<u8>>> {
        match self {
            Self::Files => unreachable!("plain record already read"),
            #[cfg(any(windows, test))]
            Self::Sealed => unreachable!("encrypted record already read"),
            #[cfg(target_os = "macos")]
            Self::Keychain => match security_framework::passwords::get_generic_password(
                "org.openbindings.ob.context",
                id,
            ) {
                Ok(bytes) => Ok(Some(bytes)),
                Err(e) if e.code() == -25300 => Ok(None),
                Err(e) => Err(keychain_error("read", e.code())),
            },
            #[cfg(target_os = "linux")]
            Self::SecretService => secret_tool(SECRET_TOOL, "lookup", id, None),
            #[cfg(test)]
            Self::Asks => asks::read(id),
        }
    }
    pub fn read_without_prompt(self, id: &str) -> Result<Option<Vec<u8>>> {
        #[cfg(test)]
        if self == Self::Asks {
            return Err(Error::usage("the store would ask"));
        }
        #[cfg(target_os = "linux")]
        if self == Self::SecretService {
            // secret-tool lookup may prompt to unlock the collection.
            return Err(silent_lookup_error(
                "Secret Service",
                &"the service may prompt to unlock the collection",
            ));
        }
        #[cfg(target_os = "macos")]
        let _guard = {
            use security_framework::os::macos::keychain::SecKeychain;
            let failure = |e: security_framework::base::Error| silent_lookup_error("Keychain", &e);
            if SecKeychain::user_interaction_allowed().map_err(failure)? {
                Some(SecKeychain::disable_user_interaction().map_err(failure)?)
            } else {
                None
            }
        };
        self.read_now(id)
    }
    /// Returns when the store is done, however long a person takes to allow it,
    /// also after a deadline or Ctrl-C. On Windows, closing the console or
    /// Ctrl-Break ends the process at once, also in here.
    pub fn write(self, id: &str, bytes: &[u8]) -> Result<()> {
        said(self.name(), || self.write_now(id, bytes))
    }
    // Windows has no other store than files.
    #[cfg_attr(windows, allow(unused_variables))]
    fn write_now(self, id: &str, bytes: &[u8]) -> Result<()> {
        match self {
            Self::Files => unreachable!("plain records use atomic replacement"),
            #[cfg(any(windows, test))]
            Self::Sealed => unreachable!("encrypted records use atomic replacement"),
            #[cfg(target_os = "macos")]
            Self::Keychain => security_framework::passwords::set_generic_password(
                "org.openbindings.ob.context",
                id,
                bytes,
            )
            .map_err(|e| keychain_error("store", e.code())),
            #[cfg(target_os = "linux")]
            Self::SecretService => secret_tool(SECRET_TOOL, "store", id, Some(bytes)).map(|_| ()),
            #[cfg(test)]
            Self::Asks => asks::write(id, bytes),
        }
    }
    pub fn remove(self, id: &str) -> Result<()> {
        said(self.name(), || self.remove_now(id))
    }
    // Windows has no other store than files.
    #[cfg_attr(windows, allow(unused_variables))]
    fn remove_now(self, id: &str) -> Result<()> {
        match self {
            Self::Files => Ok(()),
            #[cfg(any(windows, test))]
            Self::Sealed => Ok(()),
            #[cfg(target_os = "macos")]
            Self::Keychain => match security_framework::passwords::delete_generic_password(
                "org.openbindings.ob.context",
                id,
            ) {
                Ok(()) => Ok(()),
                Err(e) if e.code() == -25300 => Ok(()),
                Err(e) => Err(keychain_error("remove", e.code())),
            },
            #[cfg(target_os = "linux")]
            Self::SecretService => secret_tool(SECRET_TOOL, "clear", id, None).map(|_| ()),
            #[cfg(test)]
            Self::Asks => asks::remove(id),
        }
    }
}

/// Windows can lack the keys where nobody gave the password.
pub(super) const SIGN_IN: &str = "sign in to Windows with your password and run the command again. Without it, as in a scheduled task or through SSH with a key, Windows may not have your keys";
/// What such a store can be doing in the meantime.
pub(super) const ASKING: &str = " may be asking in a window";
/// Does `work` in the system's store `name`, and says so where it takes long.
fn said<T>(name: &str, work: impl FnOnce() -> T) -> T {
    let (done, waits) = mpsc::channel::<()>();
    let run = Run::here();
    std::thread::scope(|scope| {
        scope.spawn(move || {
            if waits.recv_timeout(store::LOCK_NOTICE) == Err(mpsc::RecvTimeoutError::Timeout) {
                run.notice(&format!("waiting: {name}{ASKING}"));
            }
        });
        let result = work();
        drop(done);
        result
    })
}
/// The same for `work` that a deadline or a signal leaves alone with its question.
pub(super) fn waited<T: Send + 'static>(
    name: &'static str,
    work: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    let (reply, answer) = mpsc::channel();
    let run = Run::here();
    std::thread::Builder::new()
        .name("ob store".into())
        .spawn(move || drop(reply.send(run.within(work))))?;
    let waiting = invoke::waiting();
    waiting.set(Some(name));
    said(name, || {
        loop {
            match answer.recv_timeout(std::time::Duration::from_millis(10)) {
                Ok(result) => {
                    waiting.set(None);
                    return result;
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    invoke::going_on()?;
                    Run::here().going_on()?;
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    waiting.set(None);
                    return Err(Error::usage(format!("{name} gave no answer"))
                        .hint("give --context @FILE for this call"));
                }
            }
        }
    })
}

/// Files in `asks` beside the context store, and each use in `asks/asked`. A
/// read there waits for as long as `asks/open` does, as for a person.
#[cfg(test)]
mod asks {
    use super::*;
    use std::{fs, path::PathBuf};
    pub const MARKER: &[u8] = b"ob:asks:1\n";
    pub const LIMIT: usize = 8192;

    fn used(how: &str, id: &str) -> Result<PathBuf> {
        if how != "read" {
            crate::loopback::writes();
        }
        let root = crate::install::state_dir().map_err(Error::usage)?.0;
        let dir = root.join("asks");
        let asked = fs::read_to_string(dir.join("asked")).unwrap_or_default();
        fs::write(dir.join("asked"), format!("{asked}{how}\n"))?;
        Ok(dir.join(id))
    }
    pub fn read(id: &str) -> Result<Option<Vec<u8>>> {
        let file = used("read", id)?;
        while file.with_file_name("open").exists() {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        Ok(fs::read(file).ok())
    }
    pub fn write(id: &str, bytes: &[u8]) -> Result<()> {
        let path = used("write", id)?;
        assert!(bytes.len() <= LIMIT, "more than such a store holds");
        Ok(fs::write(path, bytes)?)
    }
    pub fn remove(id: &str) -> Result<()> {
        let _ = fs::remove_file(used("remove", id)?);
        Ok(())
    }
}

#[cfg(target_os = "linux")]
fn secret_service_available() -> bool {
    use std::{
        path::{Path, PathBuf},
        process::{Command, Stdio},
    };
    if !Path::new(SECRET_TOOL).is_file() {
        return false;
    }
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from("/run/user").join(rustix::process::geteuid().as_raw().to_string())
        });
    if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_none()
        && std::env::var_os("DISPLAY").is_none()
        && !runtime.join("bus").exists()
    {
        return false;
    }
    // A session bus alone does not imply a credential service. Check both
    // active and activatable names. If introspection is denied or unavailable,
    // try the native store so that access errors cannot downgrade storage.
    let listed = |method| {
        let result = Command::new("/usr/bin/gdbus")
            .args([
                "call",
                "--session",
                "--dest",
                "org.freedesktop.DBus",
                "--object-path",
                "/org/freedesktop/DBus",
                "--method",
                method,
            ])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()?;
        result.status.success().then(|| {
            String::from_utf8_lossy(&result.stdout)
                .split(['\'', '"'])
                .any(|name| name == "org.freedesktop.secrets")
        })
    };
    listed("org.freedesktop.DBus.ListNames") != Some(false)
        || listed("org.freedesktop.DBus.ListActivatableNames") != Some(false)
}

#[cfg(target_os = "linux")]
const SECRET_TOOL: &str = "/usr/bin/secret-tool";
/// secret-tool stores the first 8192 bytes of its input, in libsecret 0.21.7 as
/// in 0.18.6. Of a longer one it says "password is too long" on standard error,
/// and still ends with 0, so ob must not give it more.
#[cfg(target_os = "linux")]
const SECRET_TOOL_LIMIT: u64 = 8192;
#[cfg(any(target_os = "linux", all(unix, test)))]
fn secret_tool(
    program: &str,
    action: &str,
    id: &str,
    input: Option<&[u8]>,
) -> Result<Option<Vec<u8>>> {
    use std::process::{Command, Stdio};
    let mut cmd = Command::new(program);
    cmd.arg(action);
    if input.is_some() {
        cmd.arg("--label=OpenBindings context");
    }
    let mut child = cmd
        .args(["application", "openbindings-ob", "entry", id])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    if let Some(data) = input {
        supply_secret(child.stdin.take(), data)?;
    }
    let result = child.wait_with_output()?;
    if !result.status.success() {
        if action != "store" && result.status.code() == Some(1) && result.stderr.is_empty() {
            // It ends the same way where a person closed the window that asks to
            // unlock. A search names a locked record too, and opens none.
            let search = Command::new(program)
                .args(["search", "application", "openbindings-ob", "entry", id])
                .stdin(Stdio::null())
                .output()?;
            return match (search.status.success(), search.stdout.is_empty()) {
                (true, true) => Ok(None),
                (true, false) => Err(secret_service_locked(action)),
                (false, _) => Err(secret_service_failure("search for", search.status)),
            };
        }
        return Err(secret_service_failure(action, result.status));
    }
    let mut bytes = result.stdout;
    if action == "lookup" && bytes.last() == Some(&b'\n') {
        bytes.pop();
    }
    Ok(Some(bytes))
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires a disposable account with an unlocked native credential store"]
    fn native_credential_store_writes_replaces_and_removes_a_disposable_record() {
        let backend = Backend::default_for_user();
        assert!(
            backend != Backend::Files,
            "native credential store unavailable"
        );
        let random = getrandom::u64().unwrap();
        let id = format!("ob-credential-test-{random:016x}");
        struct Cleanup(Backend, String);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = self.0.remove(&self.1);
            }
        }
        let _cleanup = Cleanup(backend, id.clone());
        // The store's own words have the system's status, and nothing of a record.
        fn done<T>(result: Result<T>) -> T {
            result.unwrap_or_else(|error| panic!("{}", error.message))
        }
        for bytes in [b"first".as_slice(), b"second".as_slice()] {
            done(backend.write(&id, bytes));
            assert!(done(backend.read(&id)).unwrap() == bytes);
        }
        done(backend.remove(&id));
        assert!(done(backend.read(&id)).is_none());
    }

    /// With a real service, whose collection it locks and leaves so: run it
    /// alone, in a session made for it. No window can open there, so a request
    /// to unlock ends as where a person closes it.
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "locks the default collection of the session's Secret Service"]
    fn a_locked_native_credential_store_is_not_taken_for_an_empty_one() {
        let backend = Backend::default_for_user();
        assert!(backend == Backend::SecretService, "no Secret Service");
        let id = format!("ob-credential-test-{:016x}", getrandom::u64().unwrap());
        let failure = |done: Result<()>| done.err().map(|error| error.message);
        assert_eq!(failure(backend.write(&id, b"kept")), None);
        let service = |method: &str, argument: &str| {
            let called = std::process::Command::new("/usr/bin/gdbus")
                .args(["call", "--session", "--dest", "org.freedesktop.secrets"])
                .args(["--object-path", "/org/freedesktop/secrets", "--method"])
                .arg(format!("org.freedesktop.Secret.Service.{method}"))
                .arg(argument)
                .output()
                .unwrap();
            assert!(called.status.success(), "{called:?}");
            String::from_utf8(called.stdout).unwrap()
        };
        let alias = service("ReadAlias", "default");
        let collection = alias.split('\'').nth(1).unwrap();
        let locked = service("Lock", &format!("['{collection}']"));
        assert!(locked.contains(collection), "{collection}: {locked}");
        // The second read shows that the removal, which failed, removed nothing.
        let read = || failure(backend.read(&id).map(drop));
        for (action, says) in [
            ("read", read()),
            ("remove", failure(backend.remove(&id))),
            ("replace", failure(backend.write(&id, b"new"))),
            ("read again", read()),
        ] {
            let says = says.unwrap_or_else(|| panic!("{action} did not fail"));
            assert!(says.contains("Secret Service"), "{action}: {says}");
        }
    }
}

#[cfg(any(test, target_os = "macos"))]
fn keychain_error(action: &str, status: i32) -> Error {
    Error::usage(format!(
        "cannot {action} context in macOS Keychain (status {status}). Unlock the keychain or allow ob to access the entry"
    ))
}

#[cfg(test)]
#[test]
fn keychain_failures_name_the_action_status_and_access_step() {
    for action in ["read", "store", "remove"] {
        let error = keychain_error(action, -25293);
        assert!(error.message.contains(&format!(
            "{action} context in macOS Keychain (status -25293)"
        )));
        assert!(
            error
                .message
                .contains("Unlock the keychain or allow ob to access the entry")
        );
    }
}

#[cfg(any(windows, test))]
pub(super) mod windows_failure {
    use super::*;

    pub(crate) fn console(action: &str, cause: std::io::Error) -> Error {
        Error::usage(format!("{action} ({cause})"))
            .hint("give the context from a private file with --context @FILE")
    }

    #[test]
    fn console_failures_identify_the_operation_and_private_input() {
        for action in [
            "cannot disable console echo",
            "cannot discard pending console input",
        ] {
            let error = console(action, std::io::Error::other("invalid console handle"));
            assert!(
                error
                    .message
                    .contains(&format!("{action} (invalid console handle)"))
            );
            assert!(
                error
                    .hints
                    .iter()
                    .any(|hint| hint.contains("--context @FILE"))
            );
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "linux", all(unix, test)))]
fn silent_lookup_error(store: &str, why: &dyn std::fmt::Display) -> Error {
    Error::usage(format!("cannot read context silently from {store}: {why}"))
        .hint("give --context @FILE for this call")
}
#[cfg(any(target_os = "linux", all(unix, test)))]
fn supply_secret<W: std::io::Write>(input: Option<W>, data: &[u8]) -> Result<()> {
    let closed = || io::Error::other("its input stream is closed");
    input.ok_or_else(closed).and_then(|mut stream| stream.write_all(data)).map_err(|why| {
        Error::usage(format!("cannot supply context to Secret Service: {why}. Unlock the service or set OB_CONFIG_DIR to a private directory"))
    })
}
#[cfg(any(target_os = "linux", all(unix, test)))]
fn secret_service_locked(action: &str) -> Error {
    let action = if action == "clear" { "remove" } else { "read" };
    Error::usage(format!(
        "cannot {action} the context record in Secret Service, because its collection is locked"
    ))
    .hint("unlock it and run the command again")
}
#[cfg(any(target_os = "linux", all(unix, test)))]
fn secret_service_failure(action: &str, status: std::process::ExitStatus) -> Error {
    Error::usage(format!(
        "Secret Service could not {action} the context record ({status}). Unlock the service or set OB_CONFIG_DIR to a private directory"
    ))
}
#[cfg(all(test, unix))]
#[test]
fn native_store_failures_name_the_operation_and_private_alternative() {
    use std::os::unix::process::ExitStatusExt;
    let error = silent_lookup_error("Keychain", &"interaction is disabled");
    assert!(
        error
            .message
            .contains("read context silently from Keychain: interaction is disabled")
            && error
                .hints
                .iter()
                .any(|hint| hint.contains("--context @FILE"))
    );
    for error in [
        supply_secret::<Vec<u8>>(None, b"private-token")
            .err()
            .unwrap(),
        secret_service_failure("store", std::process::ExitStatus::from_raw(3 << 8)),
    ] {
        assert!(
            error.message.contains("its input stream is closed")
                || error
                    .message
                    .contains("store the context record (exit status: 3)")
        );
        assert!(
            error.message.contains("Secret Service")
                && error
                    .message
                    .contains("set OB_CONFIG_DIR to a private directory")
        );
        assert!(!error.message.contains("private-token"));
    }
}

/// secret-tool says nothing and ends with 1 both where there is no record and
/// where a person closed the window that asks to unlock.
#[cfg(all(test, unix))]
#[test]
fn a_record_that_stays_locked_is_not_taken_for_none() {
    let dir = tempfile::tempdir().unwrap();
    let tool = dir.path().join("secret-tool");
    for (search, says) in [
        ("exit 0", None),
        (
            "echo '[/org/freedesktop/secrets/collection/login/1]'",
            Some("its collection is locked"),
        ),
        ("exit 3", Some("could not search for the context record")),
    ] {
        let script = format!("#!/bin/sh\nif [ \"$1\" = search ]; then {search}; else exit 1; fi\n");
        // By another process, since a file that is open for writing cannot start,
        // and a program that a test starts meanwhile would hold it open.
        let writes = "rm -f \"$1\"; printf %s \"$2\" > \"$1\"; chmod 700 \"$1\"";
        let written = std::process::Command::new("sh")
            .args(["-c", writes, "sh", tool.to_str().unwrap(), &script])
            .status();
        assert!(written.unwrap().success());
        for action in ["lookup", "clear"] {
            match (
                secret_tool(tool.to_str().unwrap(), action, "id", None),
                says,
            ) {
                (Ok(None), None) => (),
                (Err(error), Some(says)) => {
                    assert!(error.message.contains(says), "{}", error.message);
                }
                _ => panic!("{action} {search}"),
            }
        }
    }
}
