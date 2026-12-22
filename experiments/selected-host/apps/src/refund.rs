//! The refund supplier: one `refundOrder` call on the reference trial's
//! native merchant implementation, with its policy, approval suppliers and
//! idempotency unchanged. Its two arguments, fixed by the trusted host
//! config, are absolute paths: the merchant's provider config (state
//! directory, callers, orders, approval supplier, deadline) and a file
//! holding the opaque token of the caller this binding acts for. The caller
//! never comes from the body or the environment. Standard input is the
//! request JSON; standard output is the result or problem JSON and a line
//! break, with the reference exit statuses.
use refund_trial::{
    convert,
    native::{Cancel, Problem},
    plumbing::{self, HostConfig},
};
use std::{
    fs,
    io::{Read, Write},
    path::Path,
};

pub fn run(
    args: &[String],
    stdin: &mut dyn Read,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> u8 {
    let result = refund(args, stdin);
    if let Err(problem) = &result {
        let detail = problem
            .detail()
            .map_or_else(String::new, |detail| format!(": {detail}"));
        let _ = writeln!(stderr, "refund13: {}{detail}", problem.code());
    }
    let (mut body, code) = plumbing::cli_outcome(result);
    body.push(b'\n');
    // An effect stands whether or not its answer is delivered; a retry with
    // the same key gets it again.
    if stdout
        .write_all(&body)
        .and_then(|()| stdout.flush())
        .is_err()
    {
        let _ = writeln!(stderr, "refund13: cannot write standard output");
    }
    u8::try_from(code).unwrap_or(1)
}

fn refund(args: &[String], stdin: &mut dyn Read) -> Result<Vec<u8>, Problem> {
    let failure = |why: &str| Problem::HostFailure(why.to_owned());
    let [config, token] = args else {
        return Err(failure(
            "usage: refund13 <provider-config> <caller-token-file>",
        ));
    };
    let (config, token) = (Path::new(config), Path::new(token));
    if !config.is_absolute() || !token.is_absolute() {
        return Err(failure(
            "the provider config and caller token file must be absolute paths",
        ));
    }
    let config = HostConfig::load(config)?;
    let token =
        fs::read_to_string(token).map_err(|_| failure("caller token file is unreadable"))?;
    // Trusted state only: the token this binding was given.
    let caller = config.caller(Some(token.trim()))?;
    let limits = config.limits;
    let mut input = Vec::new();
    (&mut *stdin)
        .take(limits.max_request_bytes as u64 + 1)
        .read_to_end(&mut input)
        .map_err(|_| failure("stdin is unreadable"))?;
    if input.len() > limits.max_request_bytes {
        return Err(Problem::RequestTooLarge);
    }
    let value =
        convert::parse_json(&input, limits.max_request_bytes).map_err(Problem::InvalidInput)?;
    let request = convert::refund_request(&value)?;
    let cancel = Cancel::with_deadline(limits.deadline);
    let service = config.service()?;
    service
        .refund_order(caller, &request, &cancel)
        .map(|refunded| convert::refunded_body(&refunded))
}
