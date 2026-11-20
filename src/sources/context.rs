//! Context belongs to the document path, source key, and exact kind/data pair.
//! The service seat owns the final shared store. Inline context never enters a request to a delegate.
use super::*;
use openbindings::{JsonLimits, JsonObject};
use openbindings_context::Context;
use sha2::{Digest, Sha256};
use std::{env, fs, io::Read, path::PathBuf};

pub(super) fn read_value(arg: &str, option: &str) -> Result<JsonValue> {
    let reader: Box<dyn Read> =
        if arg == "-" {
            Box::new(std::io::stdin())
        } else if let Some(path) = arg.strip_prefix('@') {
            Box::new(fs::File::open(path).map_err(|e| {
                Error::usage(format!("cannot read {option} file: {}", obi::reason(&e)))
            })?)
        } else {
            return JsonValue::parse(arg)
                .map_err(|e| Error::usage(format!("{option} needs one JSON value: {e}")));
        };
    let limits = JsonLimits::default();
    let mut bytes = Vec::new();
    reader
        .take(limits.max_bytes as u64 + 1)
        .read_to_end(&mut bytes)?;
    JsonValue::parse_owned_with_limits(bytes, limits)
        .map_err(|e| Error::usage(format!("{option} needs one JSON value: {e}")))
}
pub(super) fn object(v: JsonValue) -> Result<Context> {
    Context::new(
        JsonObject::try_from(v).map_err(|_| Error::usage("context must be a JSON object"))?,
    )
    .map_err(|_| Error::usage("context must be a JSON object with unique member names"))
}
pub(super) fn supplied(m: &ArgMatches) -> Result<Option<Context>> {
    arg(m, "context")
        .map(|s| read_value(s, "--context").and_then(object))
        .transpose()
}
pub(super) fn same(a: Option<JsonRef<'_>>, b: Option<JsonRef<'_>>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => a.to_owned().semantic_eq(&b.to_owned()) == Some(true),
        _ => false,
    }
}
fn same_entry(record: JsonRef<'_>, source: JsonRef<'_>) -> bool {
    same(record.get("kind"), source.get("kind")) && same(record.get("data"), source.get("data"))
}

pub(super) fn load(path: &str, key: &str, source: JsonRef<'_>) -> Result<Option<Context>> {
    let Some(slot) = Slot::new(path, key)? else {
        return Ok(None);
    };
    let Some(record) = slot.read()? else {
        return Ok(None);
    };
    if !same_entry(record.view(), source) {
        return Ok(None);
    }
    object(record.get("context").ok_or_else(invalid)?.to_owned()).map(Some)
}
// Keep enough state to roll back if another context write or the document rename fails.
pub(super) struct Change {
    slot: Slot,
    previous: Option<JsonValue>,
    next: Option<JsonValue>,
}
impl Change {
    pub fn forget(path: &str, key: &str, source: JsonRef<'_>) -> Result<Option<Self>> {
        let Some(slot) = Slot::new(path, key)? else {
            return Ok(None);
        };
        let Some(previous) = slot.read()? else {
            return Ok(None);
        };
        if !same_entry(previous.view(), source) {
            return Ok(None);
        }
        Ok(Some(Self {
            slot,
            previous: Some(previous),
            next: None,
        }))
    }
    pub fn store(
        path: &str,
        key: &str,
        source: JsonRef<'_>,
        context: &Context,
    ) -> Result<Option<Self>> {
        let Some(slot) = Slot::new(path, key)? else {
            return Ok(None);
        };
        let previous = slot.read()?;
        let next = record(source, context)?;
        Ok(Some(Self {
            slot,
            previous,
            next: Some(next),
        }))
    }
    fn set(&self, record: Option<&JsonValue>) -> Result<()> {
        match record {
            Some(v) => self.slot.write(v.text().as_bytes()),
            None => self.slot.delete(),
        }
    }
}
pub(super) fn commit(changes: &[Change], publish: impl FnOnce() -> Result<()>) -> Result<()> {
    let mut applied = 0;
    let result = changes
        .iter()
        .try_for_each(|c| {
            c.set(c.next.as_ref())?;
            applied += 1;
            Ok(())
        })
        .and_then(|()| publish());
    if result.is_err() {
        let mut recovered = true;
        for change in changes[..applied].iter().rev() {
            recovered &= change.set(change.previous.as_ref()).is_ok();
        }
        if !recovered {
            return Err(Error::refuse(
                "the document was not written and its previous stored context could not be restored",
            ));
        }
    }
    result
}
fn record(source: JsonRef<'_>, context: &Context) -> Result<JsonValue> {
    let kind = source.get("kind").ok_or_else(invalid)?;
    let data = source
        .get("data")
        .map(|v| format!(",\"data\":{}", v.text()))
        .unwrap_or_default();
    let record = format!(
        "{{\"kind\":{}{data},\"context\":{}}}",
        kind.text(),
        context.value().value().text()
    );
    JsonValue::parse(record)
        .map_err(|_| Error::refuse("the context record exceeds the JSON admission limit"))
}
fn invalid() -> Error {
    Error::refuse("stored context is unreadable")
}
enum Slot {
    File(PathBuf),
    #[cfg(target_os = "macos")]
    Keychain(String),
}
#[cfg(target_os = "macos")]
const SERVICE: &str = "org.openbindings.ob.context";

#[cfg(target_os = "macos")]
fn native_available() -> Result<bool> {
    // A default keychain handle can exist even when Security Services cannot
    // answer a query. Probe a fixed account outside the SHA-256 key space.
    static AVAILABLE: std::sync::OnceLock<std::result::Result<bool, i32>> =
        std::sync::OnceLock::new();
    let result = AVAILABLE.get_or_init(|| {
        match security_framework::passwords::get_generic_password(SERVICE, "availability") {
            Ok(_) => Ok(true),
            Err(e) => match e.code() {
                -25300 => Ok(true), // errSecItemNotFound
                // The known-valid probe cannot be served in this environment.
                -50 | -25291 | -25307 | -34018 => Ok(false),
                code => Err(code),
            },
        }
    });
    result.map_err(|_| Error::refuse("cannot access the OS keychain"))
}
impl Slot {
    fn new(path: &str, key: &str) -> Result<Option<Self>> {
        if path == "-" {
            return Ok(None);
        }
        let absolute = std::path::absolute(path)?;
        let mut digest = Sha256::new();
        digest.update(absolute.as_os_str().as_encoded_bytes());
        digest.update([0]);
        digest.update(key.as_bytes());
        let id = format!("{:x}", digest.finalize());
        if let Some(dir) = env::var_os("OB_CONFIG_DIR") {
            return Ok(Some(Self::File(
                PathBuf::from(dir).join("contexts").join(id),
            )));
        }
        #[cfg(target_os = "macos")]
        if native_available()? {
            return Ok(Some(Self::Keychain(id)));
        }
        let dir = env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| env::var_os("HOME").map(|v| PathBuf::from(v).join(".config")))
            .ok_or_else(|| Error::refuse("cannot locate the context store"))?;
        Ok(Some(Self::File(dir.join("ob/contexts").join(id))))
    }
    #[cfg(unix)]
    fn private_dir(path: &std::path::Path) -> Result<()> {
        use std::os::unix::fs::MetadataExt;
        let metadata = fs::symlink_metadata(path)?;
        if !metadata.is_dir()
            || metadata.mode() & 0o077 != 0
            || metadata.uid() != rustix::process::geteuid().as_raw()
        {
            return Err(Error::refuse(
                "the context directory must be private (0700) and owned by this user",
            ));
        }
        Ok(())
    }
    fn read(&self) -> Result<Option<JsonValue>> {
        let bytes = match self {
            Self::File(path) => {
                #[cfg(unix)]
                {
                    let dir = path.parent().ok_or_else(invalid)?;
                    match fs::symlink_metadata(dir) {
                        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
                        Err(e) => return Err(e.into()),
                        Ok(_) => Self::private_dir(dir)?,
                    }
                }
                let mut options = fs::OpenOptions::new();
                options.read(true);
                #[cfg(unix)]
                {
                    use std::os::unix::fs::OpenOptionsExt;
                    options.custom_flags(
                        (rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32,
                    );
                }
                let file = match options.open(path) {
                    Ok(f) => f,
                    Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
                    Err(_) => return Err(invalid()),
                };
                if !file.metadata()?.is_file() {
                    return Err(invalid());
                }
                #[cfg(unix)]
                {
                    use std::os::unix::fs::MetadataExt;
                    let meta = file.metadata()?;
                    if meta.mode() & 0o077 != 0 || meta.uid() != rustix::process::geteuid().as_raw()
                    {
                        return Err(Error::refuse(
                            "stored context must be readable only by its owner",
                        ));
                    }
                }
                let mut bytes = Vec::new();
                file.take(JsonLimits::default().max_bytes as u64 + 1)
                    .read_to_end(&mut bytes)?;
                bytes
            }
            #[cfg(target_os = "macos")]
            Self::Keychain(id) => {
                match security_framework::passwords::get_generic_password(SERVICE, id) {
                    Ok(b) => b,
                    Err(e) if e.code() == -25300 => return Ok(None),
                    Err(_) => return Err(invalid()),
                }
            }
        };
        JsonValue::parse_owned_with_limits(bytes, JsonLimits::default())
            .map(Some)
            .map_err(|_| invalid())
    }
    fn write(&self, bytes: &[u8]) -> Result<()> {
        match self {
            Self::File(path) => {
                let dir = path.parent().ok_or_else(invalid)?;
                let mut builder = fs::DirBuilder::new();
                builder.recursive(true);
                #[cfg(unix)]
                {
                    use std::os::unix::fs::DirBuilderExt;
                    builder.mode(0o700);
                }
                builder.create(dir)?;
                #[cfg(unix)]
                Self::private_dir(dir)?;
                let mut temp = tempfile::NamedTempFile::new_in(dir)?;
                temp.write_all(bytes)?;
                temp.as_file().sync_all()?;
                temp.persist(path).map_err(|e| Error::from(e.error))?;
                Ok(())
            }
            #[cfg(target_os = "macos")]
            Self::Keychain(id) => {
                security_framework::passwords::set_generic_password(SERVICE, id, bytes)
                    .map_err(|_| Error::refuse("could not store context in the OS keychain"))
            }
        }
    }
    fn delete(&self) -> Result<()> {
        match self {
            Self::File(path) => Ok(fs::remove_file(path)?),
            #[cfg(target_os = "macos")]
            Self::Keychain(id) => {
                security_framework::passwords::delete_generic_password(SERVICE, id)
                    .map_err(|_| Error::refuse("could not remove context from the OS keychain"))
            }
        }
    }
}
