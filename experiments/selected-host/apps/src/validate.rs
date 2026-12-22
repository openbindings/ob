//! The validation supplier: judge the raw bytes on standard input as
//! `ob validate -` does, with the reference trial's native implementation
//! and renderings, under ob's document limits. Its one argument, fixed by
//! the trusted host config, is the framing: `text` (ob's lines and exit
//! statuses) or `json` (one `ob validate -F json` entry without `document`,
//! then a line break, with the same exit statuses).
use ob_host_trial::{
    native::{self, DocumentLimits, Validation},
    shared::{Failure, cli, render},
};
use std::io::{Read, Write};

/// The name findings use, as ob names standard input.
pub const NAME: &str = "<stdin>";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Text,
    Json,
}

impl Format {
    pub fn parse(args: &[String]) -> Option<Self> {
        match args {
            [one] if one == "text" => Some(Self::Text),
            [one] if one == "json" => Some(Self::Json),
            _ => None,
        }
    }
}

/// The bytes for standard output and standard error of one outcome.
pub fn output(validation: &Validation, format: Format) -> (Vec<u8>, Vec<u8>) {
    match format {
        Format::Text => {
            let printed = render::text(validation, NAME);
            (printed.stdout.into_bytes(), printed.stderr.into_bytes())
        }
        Format::Json => {
            let mut stdout =
                serde_json::to_vec(&render::json(validation)).expect("a JSON value encodes");
            stdout.push(b'\n');
            (stdout, Vec::new())
        }
    }
}

pub fn run(
    args: &[String],
    stdin: &mut dyn Read,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> u8 {
    let Some(format) = Format::parse(args) else {
        return fail(
            stderr,
            &Failure::new("ERR_USAGE", "expected one argument, text or json"),
        );
    };
    let limits = DocumentLimits::ob_default();
    // One byte past the limit, as ob reads, so the SDK reports byte-limit.
    let mut bytes = Vec::new();
    if let Err(error) = (&mut *stdin)
        .take(limits.read_bound() as u64)
        .read_to_end(&mut bytes)
    {
        return fail(
            stderr,
            &Failure::new(cli::UNREADABLE, format!("cannot read {NAME}: {error}")),
        );
    }
    let validation = native::validate(&bytes, &limits);
    let (out, err) = output(&validation, format);
    let _ = stderr.write_all(&err);
    if stdout
        .write_all(&out)
        .and_then(|()| stdout.flush())
        .is_err()
    {
        return fail(
            stderr,
            &Failure::new("ERR_OUTPUT", "cannot write standard output"),
        );
    }
    render::exit_code(&validation)
}

fn fail(stderr: &mut dyn Write, failure: &Failure) -> u8 {
    let _ = stderr.write_all(render::error_line(failure).as_bytes());
    cli::FAILED
}
