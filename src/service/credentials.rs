//! Native credential storage. A private index marker contains only the backend
//! name. The native record holds the document and source key, the digest of
//! the exact source entry, its context and any renewal tokens from sign-in.
use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Backend {
    Files,
    #[cfg(target_os = "macos")]
    Keychain,
    #[cfg(target_os = "linux")]
    SecretService,
    #[cfg(windows)]
    Windows,
}
impl Backend {
    pub fn record_limit(self) -> Option<u64> {
        match self {
            Self::Files => Some(store::record_limit()),
            #[cfg(windows)]
            Self::Windows => Some(windows::RECORD_LIMIT as u64),
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            _ => None,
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
        return Self::Windows;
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
            #[cfg(windows)]
            Self::Windows => Some(b"ob:windows-credentials:1\n"),
        }
    }
    /// The store a record's file names; None for a file ob does not write.
    pub fn from_marker(bytes: &[u8]) -> Option<Self> {
        match bytes {
            #[cfg(target_os = "macos")]
            b"ob:macos-keychain:1\n" => Some(Self::Keychain),
            #[cfg(target_os = "linux")]
            b"ob:secret-service:1\n" => Some(Self::SecretService),
            #[cfg(windows)]
            b"ob:windows-credentials:1\n" => Some(Self::Windows),
            _ if bytes.first() == Some(&b'{') => Some(Self::Files),
            _ => None,
        }
    }
    pub fn read(self, id: &str) -> Result<Option<Vec<u8>>> {
        match self {
            Self::Files => unreachable!("plain record already read"),
            #[cfg(target_os = "macos")]
            Self::Keychain => match security_framework::passwords::get_generic_password(
                "org.openbindings.ob.context",
                id,
            ) {
                Ok(bytes) => Ok(Some(bytes)),
                Err(e) if e.code() == -25300 => Ok(None),
                Err(_) => Err(Error::usage("cannot read context from macOS Keychain")),
            },
            #[cfg(target_os = "linux")]
            Self::SecretService => secret_tool("lookup", id, None),
            #[cfg(windows)]
            Self::Windows => windows::read(id),
        }
    }
    pub fn read_without_prompt(self, id: &str) -> Result<Option<Vec<u8>>> {
        #[cfg(target_os = "linux")]
        if self == Self::SecretService {
            // secret-tool lookup may prompt to unlock the collection.
            return Err(Error::usage("credential lookup may require interaction"));
        }
        #[cfg(target_os = "macos")]
        let _guard = {
            use security_framework::os::macos::keychain::SecKeychain;
            let failure = |_| Error::usage("cannot disable Keychain interaction");
            if SecKeychain::user_interaction_allowed().map_err(failure)? {
                Some(SecKeychain::disable_user_interaction().map_err(failure)?)
            } else {
                None
            }
        };
        self.read(id)
    }
    pub fn write(self, id: &str, bytes: &[u8]) -> Result<()> {
        match self {
            Self::Files => unreachable!("plain records use atomic replacement"),
            #[cfg(target_os = "macos")]
            Self::Keychain => security_framework::passwords::set_generic_password(
                "org.openbindings.ob.context",
                id,
                bytes,
            )
            .map_err(|_| Error::usage("cannot store context in macOS Keychain")),
            #[cfg(target_os = "linux")]
            Self::SecretService => secret_tool("store", id, Some(bytes)).map(|_| ()),
            #[cfg(windows)]
            Self::Windows => windows::write(id, bytes),
        }
    }
    pub fn remove(self, id: &str) -> Result<()> {
        match self {
            Self::Files => Ok(()),
            #[cfg(target_os = "macos")]
            Self::Keychain => match security_framework::passwords::delete_generic_password(
                "org.openbindings.ob.context",
                id,
            ) {
                Ok(()) => Ok(()),
                Err(e) if e.code() == -25300 => Ok(()),
                Err(_) => Err(Error::usage("cannot remove context from macOS Keychain")),
            },
            #[cfg(target_os = "linux")]
            Self::SecretService => secret_tool("clear", id, None).map(|_| ()),
            #[cfg(windows)]
            Self::Windows => windows::remove(id),
        }
    }
}

#[cfg(target_os = "linux")]
fn secret_service_available() -> bool {
    use std::{
        path::{Path, PathBuf},
        process::{Command, Stdio},
    };
    if !Path::new("/usr/bin/secret-tool").is_file() {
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
fn secret_tool(action: &str, id: &str, input: Option<&[u8]>) -> Result<Option<Vec<u8>>> {
    use std::process::{Command, Stdio};
    let mut cmd = Command::new("/usr/bin/secret-tool");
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
        child
            .stdin
            .take()
            .ok_or_else(|| Error::usage("cannot supply context to Secret Service"))?
            .write_all(data)
            .map_err(|_| Error::usage("cannot supply context to Secret Service"))?;
    }
    let result = child.wait_with_output()?;
    if action != "store" && result.status.code() == Some(1) && result.stderr.is_empty() {
        return Ok(None);
    }
    if !result.status.success() {
        return Err(Error::usage(
            "Secret Service could not access the context record",
        ));
    }
    let mut bytes = result.stdout;
    if action == "lookup" && bytes.last() == Some(&b'\n') {
        bytes.pop();
    }
    Ok(Some(bytes))
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux", windows)))]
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
        for bytes in [b"first".as_slice(), b"second".as_slice()] {
            assert!(backend.write(&id, bytes).is_ok(), "native write failed");
            assert!(matches!(backend.read(&id), Ok(Some(record)) if record == bytes));
        }
        assert!(backend.remove(&id).is_ok());
        assert!(matches!(backend.read(&id), Ok(None)));
    }
}
