//! [shared] Host plumbing reused unchanged by design A, design B and the
//! approval simulator: explicit host config, supplier construction, a
//! loopback-only one-shot HTTP host with bounded framing and timeouts, a
//! loopback client, CLI input gathering, and the problem -> status/exit tables.
//! It makes no OBI or operation decision.

use crate::approval::{ApprovalPolicy, LocalApprover, RemoteApprover};
use crate::convert;
use crate::native::{Approver, Caller, Order, Problem, RefundService};
use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub max_request_bytes: usize,
    pub max_response_bytes: usize,
    pub max_header_bytes: usize,
    /// Whole-request read, whole-response write and client exchange bound.
    pub io_timeout: Duration,
    /// Deadline for one operation call, from admission to the last check before effects.
    pub deadline: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_request_bytes: 16 * 1024,
            max_response_bytes: 16 * 1024,
            max_header_bytes: 8 * 1024,
            io_timeout: Duration::from_secs(2),
            deadline: Duration::from_secs(5),
        }
    }
}

/// Which `refundApproval` supplier to build. Swapping it is a config change only.
pub enum ApprovalChoice {
    Local(ApprovalPolicy),
    Remote {
        address: SocketAddr,
        credential_file: PathBuf,
    },
}

/// Trusted host state. Callers are keyed by token; orders carry the recipient.
pub struct HostConfig {
    pub state_dir: PathBuf,
    pub callers: HashMap<String, Caller>,
    pub orders: HashMap<String, Order>,
    pub approval: ApprovalChoice,
    pub limits: Limits,
}

impl HostConfig {
    pub fn load(path: &Path) -> Result<Self, Problem> {
        let failure = |why: &str| Problem::HostFailure(why.to_owned());
        let bytes = std::fs::read(path).map_err(|_| failure("config is unreadable"))?;
        let value = convert::parse_json(&bytes, 64 * 1024).map_err(Problem::HostFailure)?;
        let base = path.parent().unwrap_or(Path::new("."));
        convert::host_config(&value, base).map_err(Problem::HostFailure)
    }

    /// The caller a token names in host state; anything else is unauthorised.
    pub fn caller(&self, token: Option<&str>) -> Result<&Caller, Problem> {
        token
            .and_then(|token| self.callers.get(token))
            .ok_or(Problem::Unauthorized)
    }

    /// The native implementation with the configured approval supplier.
    pub fn service(&self) -> Result<RefundService, Problem> {
        let failure = |why: &str| Problem::HostFailure(why.to_owned());
        let approver: Arc<dyn Approver> = match &self.approval {
            ApprovalChoice::Local(policy) => Arc::new(LocalApprover::new(*policy)),
            ApprovalChoice::Remote {
                address,
                credential_file,
            } => {
                let credential = std::fs::read_to_string(credential_file)
                    .map_err(|_| failure("approval credential is unreadable"))?;
                let remote =
                    RemoteApprover::new(*address, credential.trim().to_owned(), self.limits)
                        .map_err(Problem::HostFailure)?;
                Arc::new(remote)
            }
        };
        RefundService::new(self.orders.clone(), approver, &self.state_dir).map_err(|error| {
            match error.kind() {
                io::ErrorKind::InvalidData => {
                    failure("order recipients must be 1 to 64 of A-Z a-z 0-9 - _")
                }
                _ => failure("state directory is unusable"),
            }
        })
    }
}

pub fn http_status(code: &str) -> u16 {
    match code {
        "missing-operation" | "invalid-input" => 400,
        "unauthorized" => 401,
        "not-found" | "unknown-operation" => 404,
        "in-progress" | "idempotency-conflict" => 409,
        "request-too-large" => 413,
        "unknown-order" | "approval-rejected" => 422,
        "unimplemented-operation" => 501,
        "approval-unavailable" => 502,
        "cancelled" => 503,
        _ => 500,
    }
}

pub fn exit_code(code: &str) -> i32 {
    match code {
        "unauthorized" => 3,
        "invalid-obi"
        | "missing-dependency"
        | "host-failure"
        | "not-found"
        | "missing-operation"
        | "unknown-operation"
        | "unimplemented-operation"
        | "request-too-large" => 2,
        _ => 1,
    }
}

pub fn problem_response(problem: &Problem) -> HttpResponse {
    HttpResponse {
        status: http_status(problem.code()),
        body: convert::problem_body(problem),
    }
}

/// A thin CLI's inputs, gathered before any OBI decision:
/// `<obi-file> <config-file> [operation] < input`, caller token in `REFUND_CALLER_TOKEN`.
pub struct CliInvocation {
    pub obi: Vec<u8>,
    pub config: HostConfig,
    pub operation: Option<String>,
    pub token: Option<String>,
    pub input: Vec<u8>,
}

impl CliInvocation {
    pub fn from_process() -> Result<Self, Problem> {
        let failure = |why: &str| Problem::HostFailure(why.to_owned());
        let args: Vec<String> = std::env::args().skip(1).collect();
        if !(2..=3).contains(&args.len()) {
            return Err(failure(
                "usage: <obi-file> <config-file> [operation] < input.json",
            ));
        }
        let obi = std::fs::read(&args[0]).map_err(|_| failure("OBI file is unreadable"))?;
        let config = HostConfig::load(Path::new(&args[1]))?;
        // One byte past the limit is enough to refuse an oversized input.
        let mut input = Vec::new();
        io::stdin()
            .take(config.limits.max_request_bytes as u64 + 1)
            .read_to_end(&mut input)
            .map_err(|_| failure("stdin is unreadable"))?;
        Ok(Self {
            obi,
            config,
            operation: args.get(2).cloned(),
            token: std::env::var("REFUND_CALLER_TOKEN").ok(),
            input,
        })
    }
}

pub fn cli_outcome(result: Result<Vec<u8>, Problem>) -> (Vec<u8>, i32) {
    match result {
        Ok(body) => (body, 0),
        Err(problem) => (convert::problem_body(&problem), exit_code(problem.code())),
    }
}

pub fn finish_cli(body: &[u8], code: i32) -> ! {
    let mut out = io::stdout().lock();
    let _ = out.write_all(body);
    let _ = out.write_all(b"\n");
    let _ = out.flush();
    std::process::exit(code)
}

pub struct HttpRequest {
    pub method: String,
    pub path: String,
    pub bearer: Option<String>,
    pub body: Vec<u8>,
}

pub struct HttpResponse {
    pub status: u16,
    pub body: Vec<u8>,
}

/// The name addressed by `POST /operations/{name}`; `Ok(None)` when it is empty.
pub fn operation_name(request: &HttpRequest) -> Result<Option<&str>, Problem> {
    match (
        request.method.as_str(),
        request.path.strip_prefix("/operations/"),
    ) {
        ("POST", Some("")) => Ok(None),
        ("POST", Some(name)) if !name.contains('/') => Ok(Some(name)),
        _ => Err(Problem::NotFound),
    }
}

/// Handles one admitted request; `None` closes without answering.
pub type Handler = Arc<dyn Fn(HttpRequest) -> Option<HttpResponse> + Send + Sync>;

/// A one-shot host on 127.0.0.1 with an ephemeral port. It serves at most
/// `max_connections` loopback peers, one thread each, then stops; dropping
/// the handle stops accepting and waits for the bounded connections.
pub struct HostHandle {
    pub address: SocketAddr,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for HostHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

pub fn serve_loopback(
    max_connections: usize,
    limits: Limits,
    handler: Handler,
) -> io::Result<HostHandle> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    listener.set_nonblocking(true)?;
    let address = listener.local_addr()?;
    let stop = Arc::new(AtomicBool::new(false));
    let stopping = stop.clone();
    let thread = thread::spawn(move || {
        let mut workers = Vec::new();
        while workers.len() < max_connections && !stopping.load(Ordering::SeqCst) {
            match listener.accept() {
                Ok((stream, peer)) if peer.ip().is_loopback() => {
                    let handler = handler.clone();
                    workers.push(thread::spawn(move || serve_one(stream, limits, &*handler)));
                }
                Ok(_) => {}
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(2));
                }
                Err(_) => break,
            }
        }
        drop(listener);
        for worker in workers {
            let _ = worker.join();
        }
    });
    Ok(HostHandle {
        address,
        stop,
        thread: Some(thread),
    })
}

enum ReadError {
    TooLarge,
    Malformed,
    Io,
}

fn serve_one(
    mut stream: TcpStream,
    limits: Limits,
    handler: &(dyn Fn(HttpRequest) -> Option<HttpResponse> + Send + Sync),
) {
    // Accepted sockets can inherit the listener's non-blocking mode.
    if stream.set_nonblocking(false).is_err() {
        return;
    }
    let response = match read_request(&mut stream, &limits) {
        Ok(request) => match handler(request) {
            Some(response) => response,
            None => return,
        },
        Err(ReadError::TooLarge) => problem_response(&Problem::RequestTooLarge),
        Err(ReadError::Malformed) => {
            problem_response(&Problem::InvalidInput("malformed HTTP request".into()))
        }
        Err(ReadError::Io) => return,
    };
    if write_response(&mut stream, &response, &limits).is_ok() {
        // Let the peer read the answer before unread request bytes reset the connection.
        let _ = stream.shutdown(Shutdown::Write);
        let deadline = Instant::now() + limits.io_timeout.min(Duration::from_millis(200));
        let mut chunk = [0u8; 4096];
        let mut drained = 0;
        while drained <= limits.max_request_bytes {
            match read_some(&mut stream, &mut chunk, deadline) {
                Ok(0) | Err(_) => break,
                Ok(n) => drained += n,
            }
        }
    }
}

/// Read with whatever remains of an overall deadline.
fn read_some(stream: &mut TcpStream, buf: &mut [u8], deadline: Instant) -> io::Result<usize> {
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() {
        return Err(io::ErrorKind::TimedOut.into());
    }
    stream.set_read_timeout(Some(left))?;
    stream.read(buf)
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

/// One request: a head within `max_header_bytes`, then exactly Content-Length
/// body bytes within `max_request_bytes`, all within `io_timeout`.
fn read_request(stream: &mut TcpStream, limits: &Limits) -> Result<HttpRequest, ReadError> {
    let deadline = Instant::now() + limits.io_timeout;
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let head_end = loop {
        if let Some(end) = find(&buf, b"\r\n\r\n") {
            break end;
        }
        if buf.len() > limits.max_header_bytes {
            return Err(ReadError::TooLarge);
        }
        match read_some(stream, &mut chunk, deadline) {
            Ok(0) | Err(_) => return Err(ReadError::Io),
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    };
    let head = std::str::from_utf8(&buf[..head_end]).map_err(|_| ReadError::Malformed)?;
    let mut lines = head.split("\r\n");
    let mut start = lines.next().unwrap_or_default().split(' ');
    let (Some(method), Some(path), Some(version), None) =
        (start.next(), start.next(), start.next(), start.next())
    else {
        return Err(ReadError::Malformed);
    };
    if !version.starts_with("HTTP/1.") {
        return Err(ReadError::Malformed);
    }
    let mut length = None;
    let mut bearer = None;
    for line in lines {
        let (name, value) = line.split_once(':').ok_or(ReadError::Malformed)?;
        let value = value.trim();
        if name.eq_ignore_ascii_case("content-length") {
            if length.is_some() {
                return Err(ReadError::Malformed);
            }
            length = Some(value.parse::<usize>().map_err(|_| ReadError::Malformed)?);
        } else if name.eq_ignore_ascii_case("transfer-encoding") {
            return Err(ReadError::Malformed);
        } else if name.eq_ignore_ascii_case("authorization") {
            bearer = value.strip_prefix("Bearer ").map(str::to_owned);
        }
    }
    let length = length.unwrap_or(0);
    if length > limits.max_request_bytes {
        return Err(ReadError::TooLarge);
    }
    let mut body = buf[head_end + 4..].to_vec();
    while body.len() < length {
        match read_some(stream, &mut chunk, deadline) {
            Ok(0) | Err(_) => return Err(ReadError::Io),
            Ok(n) => body.extend_from_slice(&chunk[..n]),
        }
    }
    // One request per connection: bytes past the body are refused.
    if body.len() != length {
        return Err(ReadError::Malformed);
    }
    Ok(HttpRequest {
        method: method.to_owned(),
        path: path.to_owned(),
        bearer,
        body,
    })
}

fn write_response(
    stream: &mut TcpStream,
    response: &HttpResponse,
    limits: &Limits,
) -> io::Result<()> {
    let (status, body) = if response.body.len() > limits.max_response_bytes {
        (500, &[][..])
    } else {
        (response.status, &response.body[..])
    };
    let reason = match status {
        200..=299 => "OK",
        400..=499 => "Client Error",
        _ => "Server Error",
    };
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.set_write_timeout(Some(limits.io_timeout))?;
    stream.write_all(head.as_bytes())?;
    stream.write_all(body)?;
    stream.flush()
}

/// One request to a loopback host within `timeout` overall, with a bounded response.
pub fn post(
    address: SocketAddr,
    path: &str,
    bearer: Option<&str>,
    body: &[u8],
    timeout: Duration,
    max_response_bytes: usize,
) -> io::Result<HttpResponse> {
    if !address.ip().is_loopback() {
        return Err(io::Error::other("only loopback hosts are reachable"));
    }
    if bearer.is_some_and(|token| token.bytes().any(|b| b.is_ascii_control())) {
        return Err(io::Error::other("credential contains control characters"));
    }
    let deadline = Instant::now() + timeout;
    let mut stream = TcpStream::connect_timeout(&address, timeout)?;
    stream.set_write_timeout(Some(timeout))?;
    let authorization = bearer
        .map(|token| format!("Authorization: Bearer {token}\r\n"))
        .unwrap_or_default();
    let head = format!(
        "POST {path} HTTP/1.1\r\nHost: {address}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{authorization}Connection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(body)?;
    let limit = max_response_bytes + 1024;
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let n = read_some(&mut stream, &mut chunk, deadline)?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        if buf.len() > limit {
            return Err(io::Error::other("response exceeds the limit"));
        }
    }
    parse_response(&buf)
        .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "no complete response"))
}

fn parse_response(buf: &[u8]) -> Option<HttpResponse> {
    let end = find(buf, b"\r\n\r\n")?;
    let head = std::str::from_utf8(&buf[..end]).ok()?;
    let mut lines = head.split("\r\n");
    let status = lines.next()?.split(' ').nth(1)?.parse::<u16>().ok()?;
    let mut length = None;
    for line in lines {
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = Some(value.trim().parse::<usize>().ok()?);
        }
    }
    let body = &buf[end + 4..];
    (Some(body.len()) == length).then(|| HttpResponse {
        status,
        body: body.to_vec(),
    })
}
