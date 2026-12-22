//! Helpers shared by the test files: fixtures, both CLIs in process and as
//! subprocesses, and both HTTP hosts with a loopback client.
#![allow(dead_code)]
use ob_host_trial::{
    a, b,
    b::service::Service,
    native::Implementation,
    shared::{
        cli::Streams,
        config::Config,
        http::{self, Cancel, ServeError, Served},
    },
};
use std::{
    fs,
    io::{Read, Write},
    net::TcpStream,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::Duration,
};

pub const OPERATION: &str = "validateDocument";

pub const FIXTURES: [&str; 8] = [
    "valid.obi.json",
    "malformed.json",
    "duplicate-member.json",
    "nonconformant.obi.json",
    "missing-fields.json",
    "name-grammar.obi.json",
    "unicode-column.obi.json",
    "unsupported.obi.json",
];

/// A document whose bytes are not UTF-8: a name holding 0xFF 0xFE.
pub const NON_UTF8: &[u8] = b"{\"openbindings\":\"0.2.0\",\"name\":\"\xff\xfe\",\"operations\":{}}";

pub fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

pub fn fixture(name: &str) -> Vec<u8> {
    fs::read(fixtures().join(name)).unwrap()
}

#[derive(Clone, Copy, Debug)]
pub enum Design {
    A,
    B,
}

pub const DESIGNS: [Design; 2] = [Design::A, Design::B];

#[derive(Debug, PartialEq, Eq)]
pub struct Run {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

/// A CLI binary run in the fixtures directory.
pub fn subprocess(design: Design, args: &[&str], stdin: &[u8]) -> Run {
    let program = match design {
        Design::A => env!("CARGO_BIN_EXE_trial-a"),
        Design::B => env!("CARGO_BIN_EXE_trial-b"),
    };
    let mut child = Command::new(program)
        .args(args)
        .current_dir(fixtures())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let bytes = stdin.to_vec();
    let writer = thread::spawn(move || {
        let _ = input.write_all(&bytes);
    });
    let output = child.wait_with_output().unwrap();
    writer.join().unwrap();
    Run {
        code: output.status.code().unwrap(),
        stdout: String::from_utf8(output.stdout).unwrap(),
        stderr: String::from_utf8(output.stderr).unwrap(),
    }
}

/// A CLI host run in process, with paths relative to the fixtures directory.
pub fn in_process(
    design: Design,
    args: &[&str],
    stdin: &[u8],
    obi: &[u8],
    implementations: &[Implementation],
    config: &Config,
) -> Run {
    let dir = fixtures();
    let args: Vec<String> = args
        .iter()
        .enumerate()
        .map(|(index, arg)| {
            if index == 1 && *arg != "-" {
                dir.join(arg).to_string_lossy().into_owned()
            } else {
                (*arg).to_owned()
            }
        })
        .collect();
    let (mut input, mut stdout, mut stderr) = (stdin, Vec::new(), Vec::new());
    let mut io = Streams {
        stdin: &mut input,
        stdout: &mut stdout,
        stderr: &mut stderr,
    };
    let code = match design {
        Design::A => a::cli::run(&args, obi, implementations, config, &mut io),
        Design::B => b::cli::run(&args, obi, implementations, config, &mut io),
    };
    Run {
        code: code.into(),
        stdout: String::from_utf8(stdout).unwrap(),
        stderr: String::from_utf8(stderr).unwrap(),
    }
}

#[derive(Debug, PartialEq)]
pub struct Response {
    pub status: u16,
    pub body: serde_json::Value,
}

/// One host serving once on an ephemeral loopback port, the client sending
/// `request` (if any) from another thread.
pub fn serve(
    design: Design,
    obi: &[u8],
    implementations: &[Implementation],
    config: &Config,
    cancel: &Cancel,
    request: Option<Vec<u8>>,
) -> (Result<Served, ServeError>, Option<Response>) {
    let listener = http::bind(&config.http).unwrap();
    let address = listener.local_addr().unwrap();
    assert!(address.ip().is_loopback());
    let client = request.map(|request| {
        thread::spawn(move || {
            let mut stream = TcpStream::connect(address).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(20)))
                .unwrap();
            let _ = stream.write_all(&request);
            let mut response = Vec::new();
            let _ = stream.read_to_end(&mut response);
            response
        })
    });
    let served = match design {
        Design::A => a::http::serve_once(&listener, obi, implementations, config, cancel),
        Design::B => match Service::new(obi, implementations, config.limits) {
            Ok(service) => b::http::serve_once(&listener, &service, &config.http, cancel)
                .map_err(ServeError::Stopped),
            Err(failure) => Err(ServeError::Setup(failure)),
        },
    };
    drop(listener);
    let response = client.map(|client| parse(&client.join().unwrap()));
    (served, response)
}

pub fn parse(response: &[u8]) -> Response {
    let text = String::from_utf8_lossy(response);
    let (head, body) = text.split_once("\r\n\r\n").expect("a response head");
    let status = head.split(' ').nth(1).unwrap().parse().unwrap();
    Response {
        status,
        body: serde_json::from_str(body).unwrap(),
    }
}

pub fn post(target: &str, body: &[u8]) -> Vec<u8> {
    let mut request = format!(
        "POST {target} HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: {}\r\n\r\n",
        body.len()
    )
    .into_bytes();
    request.extend_from_slice(body);
    request
}
