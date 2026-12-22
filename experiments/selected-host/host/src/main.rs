//! host13 OBI_FILE TRUSTED_CONFIG_FILE EXPOSURE
//!
//! Validates the whole config and the OBI before dispatch, then runs the one
//! configured provider for EXPOSURE. Stdout is the provider's; the exit
//! status is the provider's, or HOST_FAILURE with a diagnostic on stderr.
//! SIGINT, SIGTERM and SIGHUP cancel: the provider is stopped and reaped.
#![deny(unsafe_code)]
mod bootstrap;

use host13::config::{self, Entry, MAX_CONFIG_BYTES};
use host13::pipe::{self, Outcome};
use host13::registry::{self, Registry};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::fd::AsFd;
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::process::exit;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

/// One past the SDK's default document byte limit, so it judges oversize.
const MAX_OBI_READ: u64 = 32 * 1024 * 1024 + 1;
/// The longest a stderr nobody drains can delay exit for a host diagnostic.
const SAY_GRACE: Duration = Duration::from_millis(500);

static CANCELLED: AtomicBool = AtomicBool::new(false);

fn main() {
    // Still single-threaded: nothing the caller left open may reach the provider.
    if let Err(why) = bootstrap::close_inherited_on_exec() {
        fatal(why);
    }
    if let Err(e) = ctrlc::set_handler(|| CANCELLED.store(true, Ordering::SeqCst)) {
        fatal(format!("cannot handle cancellation signals: {e}"));
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [obi, config, exposure] = args.as_slice() else {
        fatal("usage: host13 OBI_FILE TRUSTED_CONFIG_FILE EXPOSURE".into());
    };
    let entry = match setup(obi, config, exposure) {
        Ok(entry) => entry,
        Err(why) => fatal(why),
    };
    // Unbuffered, so no exit-time flush can block on a stdout nobody reads.
    let output = match io::stdout().as_fd().try_clone_to_owned() {
        Ok(fd) => File::from(fd),
        Err(e) => fatal(format!("cannot use stdout: {e}")),
    };
    let outcome = pipe::run(&entry, io::stdin(), output, io::stderr(), &CANCELLED);
    match &outcome {
        Outcome::Failed(why) => say(format!("{}: {why}", entry.name)),
        Outcome::Signaled(signal) => {
            say(format!("{}: provider ended by signal {signal}", entry.name))
        }
        Outcome::Exited(_) => {}
    }
    exit(outcome.exit_code());
}

fn setup(obi: &str, config: &str, exposure: &str) -> Result<Entry, String> {
    let own = config::own_identity()?;
    let entries = config::parse(&read(config, MAX_CONFIG_BYTES as u64 + 1)?, own)
        .map_err(|e| format!("{config}: {e}"))?;
    let document =
        registry::conformant(&read(obi, MAX_OBI_READ)?).map_err(|e| format!("{obi}: {e}"))?;
    let mut registry = Registry::new(document);
    for entry in entries {
        let (name, operation) = (entry.name.clone(), entry.operation.clone());
        registry.register(&name, &operation, entry)?;
    }
    registry
        .resolve(exposure)
        .map(|exposure| exposure.handler().clone())
        .ok_or_else(|| format!("no exposure named {exposure:?} in {config}"))
}

/// Setup files must be regular files: a FIFO or device could block setup or
/// consume a caller's stream. Checked before and after a non-blocking open,
/// then read with pread, so even a path aliasing host stdin keeps its offset.
fn read(path: &str, bound: u64) -> Result<Vec<u8>, String> {
    let cannot = |e: io::Error| format!("cannot read {path}: {e}");
    let irregular = || -> Result<Vec<u8>, String> { Err(format!("{path} is not a regular file")) };
    if !fs::metadata(path).map_err(cannot)?.is_file() {
        return irregular();
    }
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
        .map_err(cannot)?;
    if !file.metadata().map_err(cannot)?.is_file() {
        return irregular();
    }
    let (mut bytes, mut buf) = (Vec::new(), vec![0; 64 * 1024]);
    while (bytes.len() as u64) < bound {
        let want = buf.len().min((bound - bytes.len() as u64) as usize);
        match file.read_at(&mut buf[..want], bytes.len() as u64) {
            Ok(0) => break,
            Ok(n) => bytes.extend_from_slice(&buf[..n]),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(cannot(e)),
        }
    }
    Ok(bytes)
}

/// Best effort: the write runs on its own thread and is abandoned after
/// SAY_GRACE, so a stuck stderr cannot keep the host alive.
fn say(message: String) {
    let (done, written) = mpsc::channel();
    thread::spawn(move || {
        let _ = writeln!(io::stderr(), "host13: {message}");
        let _ = done.send(());
    });
    let _ = written.recv_timeout(SAY_GRACE);
}

fn fatal(why: String) -> ! {
    say(why);
    exit(host13::HOST_FAILURE)
}
