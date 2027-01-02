//! One loopback origin with ordered replies. The worker records what ob sent
//! before replying, including requests for which the script has no reply.
#[path = "../support/http_request.rs"]
mod http_request;
use super::runner::masked;
pub(super) use http_request::Request;
use std::{
    collections::VecDeque,
    io::Write,
    net::{TcpListener, TcpStream},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::Receiver,
    },
    thread::{self, JoinHandle},
    time::Duration,
};

#[derive(Clone)]
pub struct Wire {
    method: String,
    target: String,
    fields: Vec<(&'static str, String)>,
    body: Vec<u8>,
    multipart: Option<(&'static str, String)>,
    form: Option<Vec<(String, String)>>,
}

impl Wire {
    pub fn new(method: &str, target: impl Into<String>, accept: &str) -> Self {
        Self {
            method: method.to_owned(),
            target: target.into(),
            fields: vec![("accept", accept.into())],
            body: vec![],
            multipart: None,
            form: None,
        }
    }

    pub fn field(mut self, name: &'static str, value: impl Into<String>) -> Self {
        self.fields.push((name, value.into()));
        self
    }

    pub fn body(mut self, media: &str, bytes: impl AsRef<[u8]>) -> Self {
        self = self.field("content-type", media);
        self.body = bytes.as_ref().to_vec();
        self
    }

    pub fn multipart(self, template: &str) -> Self {
        self.parts("multipart/form-data", template)
    }

    pub fn parts(mut self, media: &'static str, template: &str) -> Self {
        self.multipart = Some((media, template.into()));
        self
    }

    pub fn form(mut self, fields: &[(&str, &str)]) -> Self {
        self.form = Some(
            fields
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        );
        self.field("content-type", "application/x-www-form-urlencoded")
    }

    fn check(&self, got: &Request, secrets: &[String]) {
        let line = format!("{} {} HTTP/1.1", self.method, self.target);
        assert!(
            got.line == line,
            "expected {}, received {}",
            masked(&line, secrets),
            masked(&got.line, secrets)
        );
        if let Some((media, template)) = &self.multipart {
            let values: Vec<_> = got
                .fields
                .iter()
                .filter(|(name, _)| name == "content-type")
                .collect();
            assert_eq!(values.len(), 1);
            let boundary = values[0]
                .1
                .strip_prefix(media)
                .and_then(|rest| rest.strip_prefix("; boundary="))
                .unwrap()
                .trim_matches('"');
            assert!(!boundary.is_empty());
            assert_eq!(
                got.body,
                template.replace("{boundary}", boundary).as_bytes()
            );
        } else if let Some(fields) = &self.form {
            let all: Vec<_> = url::form_urlencoded::parse(&got.body)
                .into_owned()
                .collect();
            let form: std::collections::BTreeMap<_, _> = all.iter().cloned().collect();
            assert_eq!(all.len(), form.len(), "a form field came twice");
            // What a sign-in sends beside the fields that a test names.
            let others = ["client_id", "code_verifier", "grant_type", "redirect_uri"];
            for key in form.keys() {
                let named = fields.iter().any(|(name, _)| name == key);
                assert!(
                    named || others.contains(&&**key),
                    "form field {key} came too"
                );
            }
            for (key, value) in fields {
                assert!(form.get(key) == Some(value), "form field {key} differs");
            }
        } else {
            assert!(
                got.body == self.body,
                "body for {}: expected {}, received {}",
                self.method,
                preview(&self.body, secrets),
                preview(&got.body, secrets)
            );
        }
        assert!(
            got.field("transfer-encoding").is_none(),
            "unaccounted request framing"
        );
        for (name, value) in &self.fields {
            let values: Vec<_> = got
                .fields
                .iter()
                .filter(|f| f.0 == *name)
                .map(|f| &f.1)
                .collect();
            assert!(
                values == [value],
                "request header {name}: expected {}, received {}",
                masked(value, secrets),
                masked(&format!("{values:?}"), secrets)
            );
        }
        for (name, value) in &got.fields {
            if self.multipart.is_some() && name == "content-type" {
                continue;
            }
            if !self.fields.iter().any(|f| f.0 == name) {
                assert!(
                    !matches!(
                        name.as_str(),
                        "content-type" | "authorization" | "proxy-authorization" | "cookie"
                    ),
                    "unexpected request header {name}"
                );
                assert!(
                    !secrets.iter().any(|s| value.contains(s)),
                    "credential in unexpected header {name}"
                );
            }
        }
    }
}

fn preview(body: &[u8], secrets: &[String]) -> String {
    let value = masked(&String::from_utf8_lossy(body), secrets);
    format!(
        "{:?} ({} bytes)",
        value.chars().take(150).collect::<String>(),
        body.len()
    )
}

pub struct Reply {
    status: Option<u16>,
    headers: Vec<(&'static str, String)>,
    bytes: Vec<u8>,
    delay: Duration,
    body_delay: Duration,
    advertised_length: Option<usize>,
    pieces: Option<(Vec<Vec<u8>>, Receiver<()>)>,
    before_send: Option<Box<dyn FnOnce() + Send>>,
}

impl Reply {
    pub fn new(status: u16, bytes: impl Into<Vec<u8>>) -> Self {
        Self {
            status: Some(status),
            headers: vec![],
            bytes: bytes.into(),
            delay: Duration::ZERO,
            body_delay: Duration::ZERO,
            advertised_length: None,
            pieces: None,
            before_send: None,
        }
    }
    pub fn disconnect() -> Self {
        Self {
            status: None,
            ..Self::new(200, "")
        }
    }
    pub fn field(mut self, name: &'static str, value: impl Into<String>) -> Self {
        self.headers.push((name, value.into()));
        self
    }
    pub fn delayed(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }

    pub fn body_delayed(mut self, delay: Duration) -> Self {
        self.body_delay = delay;
        self
    }

    pub fn advertised_length(mut self, length: usize) -> Self {
        self.advertised_length = Some(length);
        self
    }

    /// Send the content in pieces, each after the first once `gate` gives its
    /// word. Without it, the content is cut off.
    pub fn in_pieces(status: u16, pieces: &[&str], gate: Receiver<()>) -> Self {
        let pieces = pieces.iter().map(|piece| piece.as_bytes().to_vec());
        Self {
            pieces: Some((pieces.collect(), gate)),
            ..Self::new(status, "")
        }
    }

    pub fn before_send(mut self, before: impl FnOnce() + Send + 'static) -> Self {
        self.before_send = Some(Box::new(before));
        self
    }

    fn send(self, mut stream: TcpStream) -> std::io::Result<()> {
        if let Some(before) = self.before_send {
            before();
        }
        thread::sleep(self.delay);
        let Some(status) = self.status else {
            return Ok(());
        };
        let mut head = format!("HTTP/1.1 {status} Test\r\n");
        for (name, value) in self.headers {
            head.push_str(&format!("{name}: {value}\r\n"));
        }
        if let Some((pieces, gate)) = self.pieces {
            write!(
                stream,
                "{head}Transfer-Encoding: chunked\r\nConnection: close\r\n\r\n"
            )?;
            for (i, piece) in pieces.iter().enumerate() {
                if i > 0 && gate.recv_timeout(Duration::from_secs(10)).is_err() {
                    return Ok(());
                }
                write!(stream, "{:x}\r\n", piece.len())?;
                stream.write_all(piece)?;
                stream.write_all(b"\r\n")?;
            }
            return stream.write_all(b"0\r\n\r\n");
        }
        write!(
            stream,
            "{head}Content-Length: {}\r\nConnection: close\r\n\r\n",
            self.advertised_length.unwrap_or(self.bytes.len())
        )?;
        thread::sleep(self.body_delay);
        stream.write_all(&self.bytes)
    }
}

#[derive(Default)]
struct Script {
    replies: VecDeque<Reply>,
    expected: Vec<Wire>,
    received: Vec<Request>,
}

pub struct Origin {
    pub url: String,
    script: Arc<Mutex<Script>>,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl Origin {
    pub fn start() -> Self {
        Self::on_port(0)
    }

    pub fn on_port(port: u16) -> Self {
        let listener =
            TcpListener::bind(("127.0.0.1", port)).expect("journeys require a loopback socket");
        listener.set_nonblocking(true).unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let script = Arc::new(Mutex::new(Script::default()));
        let worker_script = Arc::clone(&script);
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        let worker = thread::spawn(move || {
            loop {
                let stream = match listener.accept() {
                    Ok((stream, _)) => stream,
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        // Drain connections already queued before finishing the journey.
                        if stopped.load(Ordering::Acquire) {
                            break;
                        }
                        thread::sleep(Duration::from_millis(2));
                        continue;
                    }
                    Err(err) => panic!("loopback listener: {err}"),
                };
                stream.set_nonblocking(false).unwrap();
                let got = Request::read(&stream);
                let reply = {
                    let mut script = worker_script.lock().unwrap();
                    script.received.push(got);
                    script
                        .replies
                        .pop_front()
                        .unwrap_or_else(|| Reply::new(500, "unscripted request"))
                };
                // ob can close early on a deadline or size limit.
                let _ = reply.send(stream);
            }
        });
        Self {
            url,
            script,
            stop,
            worker: Some(worker),
        }
    }

    pub fn has_received(&self) -> bool {
        !self.script.lock().unwrap().received.is_empty()
    }

    pub fn expect(&self, wire: Wire, reply: Reply) {
        let mut script = self.script.lock().unwrap();
        script.expected.push(wire);
        script.replies.push_back(reply);
    }
}

impl super::runner::LocalService for Origin {
    fn shutdown(&mut self) {
        if let Some(worker) = self.worker.take() {
            self.stop.store(true, Ordering::Release);
            let joined = worker.join();
            if !thread::panicking() {
                joined.unwrap();
            }
        }
    }

    fn proxy_trap(&self) -> Option<&str> {
        Some(&self.url)
    }

    fn verify(&self, secrets: &[String]) -> Vec<String> {
        let mut script = self.script.lock().unwrap();
        let got = std::mem::take(&mut script.received);
        let expected = std::mem::take(&mut script.expected);
        assert_eq!(
            got.len(),
            expected.len(),
            "{} request count; received {:?}",
            self.url,
            got.iter()
                .map(|r| masked(&r.line, secrets))
                .collect::<Vec<_>>()
        );
        for (wire, request) in expected.iter().zip(&got) {
            wire.check(request, secrets);
        }
        expected
            .iter()
            .map(|wire| {
                let path = wire
                    .target
                    .split_once('?')
                    .map_or(wire.target.as_str(), |(p, _)| p);
                format!("{} {path}", wire.method)
            })
            .collect()
    }
}

impl Drop for Origin {
    fn drop(&mut self) {
        super::runner::LocalService::shutdown(self);
    }
}
