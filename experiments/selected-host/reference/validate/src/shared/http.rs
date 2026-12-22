//! [SHARED] One-shot loopback HTTP plumbing and policy: bind an ephemeral
//! loopback port only, accept one connection within a deadline, read one
//! bounded `POST /operations/<name>` request with a Content-Length body,
//! write one JSON response and close. Every wait polls a cancellation token.
//! No keep-alive, chunked bodies, TLS or concurrency.
use crate::shared::{Failure, config::HttpPolicy, render};
use serde_json::Value;
use std::{
    io::{self, Read, Write},
    net::{Shutdown, TcpListener, TcpStream},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Instant,
};

/// Cooperative cancellation, checked between waits and before the
/// operation runs; the native operation itself is not interrupted.
#[derive(Clone, Debug, Default)]
pub struct Cancel(Arc<AtomicBool>);

impl Cancel {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

/// Why a host stopped without answering a request.
#[derive(Debug, PartialEq, Eq)]
pub enum Stopped {
    AcceptTimeout,
    Cancelled,
    Io(io::ErrorKind),
}

/// Why a one-shot host returned without serving.
#[derive(Debug, PartialEq, Eq)]
pub enum ServeError {
    /// The OBI or the implementations were refused before listening.
    Setup(Failure),
    Stopped(Stopped),
}

/// A request answered, with the status it was answered with.
#[derive(Debug, PartialEq, Eq)]
pub struct Served {
    pub status: u16,
}

/// A request refused by the plumbing, or by a host, with its status.
#[derive(Debug)]
pub struct Rejection {
    pub status: u16,
    pub failure: Failure,
}

impl Rejection {
    pub fn new(status: u16, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            failure: Failure::new(code, message),
        }
    }

    /// The status and body that answer it.
    pub fn answer(self) -> (u16, Value) {
        (self.status, render::failure_json(&self.failure))
    }
}

pub fn cancelled() -> Rejection {
    Rejection::new(
        503,
        "ERR_CANCELLED",
        "the host was cancelled before the request was answered",
    )
}

fn malformed(message: &str) -> Rejection {
    Rejection::new(400, "ERR_REQUEST_MALFORMED", message)
}

pub struct Request {
    pub method: String,
    pub target: String,
    pub body: Vec<u8>,
}

/// Listen on the policy's address, which must be loopback with port 0.
pub fn bind(policy: &HttpPolicy) -> io::Result<TcpListener> {
    if !policy.bind.ip().is_loopback() || policy.bind.port() != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the trial hosts listen only on an ephemeral loopback port",
        ));
    }
    TcpListener::bind(policy.bind)
}

/// Wait for the one connection; a zero `poll` is refused before any wait.
pub fn accept(
    listener: &TcpListener,
    policy: &HttpPolicy,
    cancel: &Cancel,
) -> Result<Connection, Stopped> {
    if policy.poll.is_zero() {
        return Err(Stopped::Io(io::ErrorKind::InvalidInput));
    }
    let failed = |error: io::Error| Stopped::Io(error.kind());
    listener.set_nonblocking(true).map_err(failed)?;
    let deadline = Instant::now() + policy.accept_timeout;
    loop {
        if cancel.is_cancelled() {
            return Err(Stopped::Cancelled);
        }
        match listener.accept() {
            Ok((stream, _)) => {
                stream.set_nonblocking(false).map_err(failed)?;
                stream.set_read_timeout(Some(policy.poll)).map_err(failed)?;
                stream
                    .set_write_timeout(Some(policy.io_timeout))
                    .map_err(failed)?;
                return Ok(Connection {
                    stream,
                    deadline: Instant::now() + policy.io_timeout,
                });
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                if Instant::now() >= deadline {
                    return Err(Stopped::AcceptTimeout);
                }
                thread::sleep(policy.poll);
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(failed(error)),
        }
    }
}

/// The most a response waits to discard of a request it did not read.
const DRAIN_BYTES: usize = 64 * 1024;

/// The one accepted connection.
pub struct Connection {
    stream: TcpStream,
    deadline: Instant,
}

impl Connection {
    /// Read the request, its body bounded by the policy and by `read_bound`,
    /// the most the document limits read: the smaller applies.
    pub fn read_request(
        &mut self,
        policy: &HttpPolicy,
        read_bound: usize,
        cancel: &Cancel,
    ) -> Result<Request, Rejection> {
        let max_body = policy.max_body_bytes.min(read_bound);
        let mut buffer = Vec::new();
        let head_end = loop {
            if let Some(at) = buffer.windows(4).position(|w| w == b"\r\n\r\n") {
                break at;
            }
            if buffer.len() >= policy.max_head_bytes {
                return Err(Rejection::new(
                    431,
                    "ERR_REQUEST_HEAD_TOO_LARGE",
                    format!(
                        "the request head exceeds the host's limit of {} bytes",
                        policy.max_head_bytes
                    ),
                ));
            }
            let room = policy.max_head_bytes - buffer.len();
            if self.read_some(&mut buffer, room, cancel)? == 0 {
                return Err(malformed(
                    "the connection closed before the request head was complete",
                ));
            }
        };
        let (method, target, length) = parse_head(&buffer[..head_end])?;
        if method != "POST" {
            return Err(Rejection::new(
                405,
                "ERR_METHOD_NOT_ALLOWED",
                "operations are called with POST",
            ));
        }
        let Some(length) = length else {
            return Err(Rejection::new(
                411,
                "ERR_LENGTH_REQUIRED",
                "a request needs a Content-Length",
            ));
        };
        if length > max_body {
            return Err(Rejection::new(
                413,
                "ERR_REQUEST_TOO_LARGE",
                format!("the request body exceeds the host's limit of {max_body} bytes"),
            ));
        }
        let mut body = buffer.split_off(head_end + 4);
        while body.len() < length {
            let room = length - body.len();
            if self.read_some(&mut body, room, cancel)? == 0 {
                return Err(malformed(
                    "the connection closed before the request body was complete",
                ));
            }
        }
        body.truncate(length);
        Ok(Request {
            method,
            target,
            body,
        })
    }

    /// Read at most `most` bytes, waiting in polls until the deadline.
    fn read_some(
        &mut self,
        buffer: &mut Vec<u8>,
        most: usize,
        cancel: &Cancel,
    ) -> Result<usize, Rejection> {
        let mut chunk = [0u8; 4096];
        let most = most.clamp(1, chunk.len());
        loop {
            if cancel.is_cancelled() {
                return Err(cancelled());
            }
            if Instant::now() >= self.deadline {
                return Err(Rejection::new(
                    408,
                    "ERR_REQUEST_TIMEOUT",
                    "the request did not arrive within the host's timeout",
                ));
            }
            match self.stream.read(&mut chunk[..most]) {
                Ok(read) => {
                    buffer.extend_from_slice(&chunk[..read]);
                    return Ok(read);
                }
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock
                            | io::ErrorKind::TimedOut
                            | io::ErrorKind::Interrupted
                    ) => {}
                Err(_) => {
                    return Err(malformed(
                        "the connection failed while the request was read",
                    ));
                }
            }
        }
    }

    /// Write the one response and close the connection.
    pub fn respond(mut self, status: u16, body: &Value) -> Result<Served, Stopped> {
        let body = serde_json::to_vec(body).expect("a JSON value serializes");
        let head = format!(
            "HTTP/1.1 {status} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            reason(status),
            body.len()
        );
        let failed = |error: io::Error| Stopped::Io(error.kind());
        self.stream.write_all(head.as_bytes()).map_err(failed)?;
        self.stream.write_all(&body).map_err(failed)?;
        self.stream.flush().map_err(failed)?;
        let _ = self.stream.shutdown(Shutdown::Write);
        // Drain what a refused request still sends, boundedly, so closing
        // with unread bytes does not reset the connection before the client
        // reads the response.
        let mut chunk = [0u8; 4096];
        let mut left = DRAIN_BYTES;
        while left > 0 && Instant::now() < self.deadline {
            match self.stream.read(&mut chunk) {
                Ok(0) => break,
                Ok(read) => left = left.saturating_sub(read),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => break,
            }
        }
        Ok(Served { status })
    }
}

/// The method, target and Content-Length of a request head.
fn parse_head(head: &[u8]) -> Result<(String, String, Option<usize>), Rejection> {
    let head = std::str::from_utf8(head).map_err(|_| malformed("the request head is not UTF-8"))?;
    let mut lines = head.split("\r\n");
    let mut parts = lines.next().unwrap_or("").split(' ');
    let (Some(method), Some(target), Some(version), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(malformed("the request line is not METHOD TARGET VERSION"));
    };
    if !version.starts_with("HTTP/1.") {
        return Err(malformed("the request is not HTTP/1"));
    }
    let mut length = None;
    for line in lines {
        let Some((name, value)) = line.split_once(':') else {
            return Err(malformed("a header line has no colon"));
        };
        if name.eq_ignore_ascii_case("transfer-encoding") {
            return Err(Rejection::new(
                501,
                "ERR_TRANSFER_ENCODING",
                "only a Content-Length body is accepted",
            ));
        }
        if name.eq_ignore_ascii_case("content-length") {
            let parsed: usize = value
                .trim()
                .parse()
                .map_err(|_| malformed("the Content-Length is not a number"))?;
            if length.is_some_and(|earlier| earlier != parsed) {
                return Err(malformed(
                    "the request has conflicting Content-Length headers",
                ));
            }
            length = Some(parsed);
        }
    }
    Ok((method.to_owned(), target.to_owned(), length))
}

/// The operation a target names: `/operations/<name>`, the name
/// percent-decoded; `None` when the name is empty or absent.
pub fn operation_name(target: &str) -> Result<Option<String>, Rejection> {
    let rest = if target == "/operations" {
        ""
    } else if let Some(rest) = target.strip_prefix("/operations/") {
        rest
    } else {
        return Err(Rejection::new(
            404,
            "ERR_ROUTE_NOT_FOUND",
            "operations are called at /operations/<name>",
        ));
    };
    let name = percent_decode(rest)
        .ok_or_else(|| malformed("the operation name is not percent-encoded UTF-8"))?;
    Ok((!name.is_empty()).then_some(name))
}

fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == b'%' {
            let hex = bytes.get(at + 1..at + 3)?;
            if !hex.iter().all(u8::is_ascii_hexdigit) {
                return None;
            }
            decoded.push(u8::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok()?);
            at += 3;
        } else {
            decoded.push(bytes[at]);
            at += 1;
        }
    }
    String::from_utf8(decoded).ok()
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        404 => "Not Found",
        405 => "Method Not Allowed",
        408 => "Request Timeout",
        411 => "Length Required",
        413 => "Content Too Large",
        431 => "Request Header Fields Too Large",
        501 => "Not Implemented",
        503 => "Service Unavailable",
        _ => "Error",
    }
}
