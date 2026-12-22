//! Trusted host config: the only authority for which program, arguments,
//! exposure and operation identifier may run. Admitted by the SDK parser,
//! duplicate members refused, unknown members refused.
use openbindings::{JsonLimits, JsonRef, JsonValue};
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const MAX_CONFIG_BYTES: usize = 1 << 20;

pub const DEFAULT_INPUT_BYTES: u64 = 75_497_473;
pub const DEFAULT_OUTPUT_BYTES: u64 = 8_388_608;
pub const DEFAULT_TIMEOUT_MS: u64 = 10_000;
pub const CEILING_INPUT_BYTES: u64 = 75_497_473;
pub const CEILING_OUTPUT_BYTES: u64 = 8_388_608;
pub const CEILING_TIMEOUT_MS: u64 = 30_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Limits {
    pub max_input_bytes: u64,
    pub max_output_bytes: u64,
    pub timeout: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_input_bytes: DEFAULT_INPUT_BYTES,
            max_output_bytes: DEFAULT_OUTPUT_BYTES,
            timeout: Duration::from_millis(DEFAULT_TIMEOUT_MS),
        }
    }
}

/// One trusted pipe provider. `program` is the canonical (symlink-free) path.
#[derive(Clone, Debug)]
pub struct Entry {
    pub name: String,
    pub operation: String,
    pub program: PathBuf,
    pub args: Vec<String>,
    pub limits: Limits,
}

/// The running host's file identity (device, inode), so config cannot name it.
pub fn own_identity() -> Result<(u64, u64), String> {
    let exe = std::env::current_exe().map_err(|e| format!("cannot locate this host: {e}"))?;
    let meta = fs::metadata(&exe).map_err(|e| format!("cannot inspect this host: {e}"))?;
    Ok((meta.dev(), meta.ino()))
}

/// Parse and check the whole config. `own` is [`own_identity`].
pub fn parse(bytes: &[u8], own: (u64, u64)) -> Result<Vec<Entry>, String> {
    let mut limits = JsonLimits::default();
    limits.max_bytes = MAX_CONFIG_BYTES;
    limits.max_depth = 8;
    limits.max_nodes = 100_000;
    let value = JsonValue::parse_with_limits(bytes, limits)
        .map_err(|e| format!("config is not admissible JSON ({})", e.code()))?;
    if value.has_duplicate_names() {
        return Err("config repeats a member name".into());
    }
    let root = closed(value.view(), &["entries"], "config")?;
    let list = root
        .get("entries")
        .and_then(|v| v.elements())
        .ok_or("config.entries must be an array")?;
    let mut entries: Vec<Entry> = Vec::with_capacity(list.len());
    for (index, item) in list.enumerate() {
        let entry = entry(item, own).map_err(|e| format!("config.entries[{index}]: {e}"))?;
        if entries.iter().any(|other| other.name == entry.name) {
            return Err(format!(
                "config.entries[{index}]: duplicate name {:?}",
                entry.name
            ));
        }
        entries.push(entry);
    }
    Ok(entries)
}

const FIELDS: &[&str] = &[
    "name",
    "operation",
    "program",
    "args",
    "mode",
    "maxInputBytes",
    "maxOutputBytes",
    "timeoutMs",
];

fn entry(view: JsonRef<'_>, own: (u64, u64)) -> Result<Entry, String> {
    let view = closed(view, FIELDS, "entry")?;
    let name = text(view, "name")?;
    if name.is_empty() {
        return Err("name is empty".into());
    }
    let operation = text(view, "operation")?;
    match text(view, "mode")?.as_str() {
        "pipe" => {}
        other => return Err(format!("unsupported mode {other:?}")),
    }
    let program = trusted_program(&text(view, "program")?, own)?;
    let args = match view.get("args") {
        None => Vec::new(),
        Some(args) => args
            .elements()
            .ok_or("args must be an array of strings")?
            .map(|arg| {
                arg.as_str()
                    .map(|a| a.into_owned())
                    .filter(|a| !a.contains('\0'))
                    .ok_or_else(|| "args must be an array of strings".to_owned())
            })
            .collect::<Result<_, _>>()?,
    };
    let defaults = Limits::default();
    Ok(Entry {
        name,
        operation,
        program,
        args,
        limits: Limits {
            max_input_bytes: bound(
                view,
                "maxInputBytes",
                defaults.max_input_bytes,
                CEILING_INPUT_BYTES,
            )?,
            max_output_bytes: bound(
                view,
                "maxOutputBytes",
                defaults.max_output_bytes,
                CEILING_OUTPUT_BYTES,
            )?,
            timeout: Duration::from_millis(bound(
                view,
                "timeoutMs",
                DEFAULT_TIMEOUT_MS,
                CEILING_TIMEOUT_MS,
            )?),
        },
    })
}

/// Absolute, resolvable, a regular executable file, and not this host.
fn trusted_program(path: &str, own: (u64, u64)) -> Result<PathBuf, String> {
    if path.contains('\0') || !Path::new(path).is_absolute() {
        return Err(format!("program {path:?} must be an absolute path"));
    }
    let canonical =
        fs::canonicalize(path).map_err(|e| format!("program {path:?} cannot be resolved: {e}"))?;
    let meta = fs::metadata(&canonical).map_err(|e| format!("program {path:?}: {e}"))?;
    if !meta.is_file() || meta.permissions().mode() & 0o111 == 0 {
        return Err(format!("program {path:?} is not an executable file"));
    }
    if (meta.dev(), meta.ino()) == own {
        return Err(format!(
            "program {path:?} is this host (recursive bootstrap)"
        ));
    }
    Ok(canonical)
}

fn closed<'a>(view: JsonRef<'a>, allowed: &[&str], what: &str) -> Result<JsonRef<'a>, String> {
    let members = view
        .members()
        .ok_or_else(|| format!("{what} must be an object"))?;
    for member in members {
        match member.name.as_str() {
            Some(name) if allowed.contains(&&*name) => {}
            Some(name) => return Err(format!("{what} has unknown field {name:?}")),
            None => return Err(format!("{what} has an unreadable field name")),
        }
    }
    Ok(view)
}

fn text(view: JsonRef<'_>, name: &str) -> Result<String, String> {
    view.get(name)
        .and_then(|v| v.as_str())
        .map(|v| v.into_owned())
        .ok_or_else(|| format!("{name} must be a string"))
}

fn bound(view: JsonRef<'_>, name: &str, default: u64, ceiling: u64) -> Result<u64, String> {
    let Some(value) = view.get(name) else {
        return Ok(default);
    };
    value
        .as_number()
        .and_then(|n| n.to_u64())
        .filter(|n| (1..=ceiling).contains(n))
        .ok_or_else(|| format!("{name} must be an integer from 1 to {ceiling}"))
}
