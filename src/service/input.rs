use super::*;
use crate::values::{Outcome, Side};
use openbindings::{InputError, InputErrorKind, JsonLimits, JsonValue, Operation};
use openbindings_invocation::InvocationInput;
use std::{
    cell::Cell,
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::PathBuf,
};
use tokio::sync::mpsc;

pub(super) enum Input {
    Inline(JsonValue),
    Stream(Stream),
}
/// Each --input, in order. Inline values and a regular file's values are
/// read and checked against the input schema before anything is sent, so a
/// value ob cannot read, or one that fails, never opens the call (R9). A
/// value is "input N", its place among every value written to the call,
/// counting from 1 (R7), as `ob validate` numbers them; after a stream,
/// whose count is known only during the call, an inline value is named by
/// its argument and a file's value by its place in the file.
pub(super) async fn prepare(args: &[String], operation: &Operation) -> Result<Vec<Input>> {
    let mut inputs = vec![];
    let prepared = std::cell::OnceCell::new();
    let schema = || prepared.get_or_init(|| Side::input(operation));
    // How many values come before this argument, while that is known: a
    // stream's count is known only once it has been read during the call.
    let mut before = Some(0);
    for (i, arg) in args.iter().enumerate() {
        let option = format!("--input {}", i + 1);
        let input = if arg == "-" {
            before = None;
            Input::Stream(Stream::new(if prompt::interactive() {
                Source::Terminal
            } else {
                Source::Open(None)
            }))
        } else if let Some(path) = arg.strip_prefix('@').filter(|p| !p.is_empty()) {
            let meta = std::fs::metadata(path).map_err(|e| unreadable(path, &e))?;
            if meta.is_dir() {
                return Err(Error::usage(format!(
                    "cannot read {}: it is a directory",
                    text::visible(path)
                )));
            }
            if meta.is_file() {
                let count = scan(path, |n, value| {
                    let name = match before {
                        Some(earlier) => format!("input {}", earlier + n),
                        None => format!("value {n} in {}", text::visible(path)),
                    };
                    check(schema(), value, &name, operation)
                })
                .await?;
                before = before.map(|n| n + count);
            } else {
                before = None;
            }
            Input::Stream(Stream::new(Source::Open(Some(path.into()))))
        } else {
            let v = JsonValue::parse(arg).map_err(|e| Error::usage(admission(&option, &e)))?;
            let name = match before {
                Some(n) => format!("input {}", n + 1),
                None => option,
            };
            check(schema(), &v, &name, operation)?;
            before = before.map(|n| n + 1);
            Input::Inline(v)
        };
        inputs.push(input);
    }
    Ok(inputs)
}
/// Why an --input file cannot be read (STYLE S4).
fn unreadable(path: &str, e: &io::Error) -> Error {
    let path = text::visible(path);
    Error::usage(if e.kind() == io::ErrorKind::NotFound {
        format!("--input file {path} does not exist")
    } else {
        format!("cannot read {path}: {}", obi::reason(e))
    })
}
/// An argument or value that is not JSON, in `ob validate`'s words.
fn admission(label: &str, e: &InputError) -> String {
    if e.kind() == InputErrorKind::Limit {
        return format!("{label} exceeds the JSON admission limit ({})", e.code());
    }
    format!("{label} is not JSON: {e}")
}
/// Read a regular file before the call opens, handing `each` every value in
/// order with its place in the file, counting from 1, and count them; it is
/// read again, as a stream, during the call. The file is read on a worker,
/// so Ctrl-C and the deadline still end a read that blocks.
async fn scan(path: &str, mut each: impl FnMut(usize, &JsonValue) -> Result<()>) -> Result<usize> {
    let mut chunks = start_reader(Some(path.into()))?;
    let label = text::visible(path).into_owned();
    let mut values = Splitter::default();
    loop {
        let bytes = chunks
            .recv()
            .await
            .transpose()
            .map_err(|e| Error::usage(format!("cannot read {label}: {}", e.message)))?
            .unwrap_or_default();
        let earlier = values.count;
        let (complete, problem) = if bytes.is_empty() {
            values.end(&label)
        } else {
            values.feed(&bytes, &label)
        };
        // A value is judged before a later one ob cannot read.
        for (i, value) in complete.iter().enumerate() {
            each(earlier + i + 1, value)?;
        }
        if let Some(problem) = problem {
            return Err(Error::usage(format!("{problem}; nothing was sent")));
        }
        if bytes.is_empty() {
            return Ok(values.count);
        }
    }
}
fn check(schema: &Side, value: &JsonValue, name: &str, operation: &Operation) -> Result<()> {
    let op = text::visible(operation.key());
    let outcome = schema.check(value, operation.document());
    let (code, problem) = match outcome {
        Outcome::Satisfies | Outcome::NoSchema => return Ok(()),
        Outcome::Fails(_) => ("ERR_OPERATION_VALIDATION_FAILED", "fails"),
        _ => ("ERR_SCHEMA_UNRESOLVED", "gives no verdict against"),
    };
    let mut err = Error::new(
        3,
        code,
        format!("{name} {problem} the input schema of {op}; nothing was sent"),
    );
    err.details = details(outcome);
    Err(err)
}
/// The lines under a value's error: each problem at its place in the value,
/// or why no verdict was given.
pub(super) fn details(outcome: Outcome) -> Vec<String> {
    match outcome {
        Outcome::Fails(problems) => problems
            .iter()
            .map(|p| {
                format!(
                    "at {}: {}: {}",
                    text::at(&p.pointer),
                    text::visible(&p.code),
                    text::visible(&p.message)
                )
            })
            .collect(),
        Outcome::Undefined { code, message } | Outcome::NoVerdict { code, message, .. } => {
            vec![format!(
                "{}: {}",
                text::visible(&code),
                text::visible(&message)
            )]
        }
        Outcome::Satisfies | Outcome::NoSchema => vec![],
    }
}

/// Write every input value, in order, counting each one the call accepted.
pub(super) async fn feed(
    inputs: &mut [Input],
    mut sink: InvocationInput,
    sent: &Cell<usize>,
) -> Result<()> {
    for input in inputs {
        if sink.is_closed() {
            break;
        }
        match input {
            Input::Inline(value) => {
                if sink.send(value.clone()).await.is_err() {
                    break;
                }
                sent.set(sent.get() + 1);
            }
            Input::Stream(stream) => stream.send(&mut sink, sent).await?,
        }
    }
    sink.close();
    Ok(())
}

enum Source {
    Open(Option<PathBuf>),
    Reader(mpsc::Receiver<Result<Vec<u8>>>),
    Terminal,
    End,
}
pub(super) struct Stream {
    source: Source,
    cache: Option<File>,
    /// Standard input, or the file's path, for messages.
    label: String,
}
impl Stream {
    fn new(source: Source) -> Self {
        let label = match &source {
            Source::Open(Some(path)) => text::visible(&path.to_string_lossy()).into_owned(),
            _ => "standard input".into(),
        };
        Self {
            source,
            cache: None,
            label,
        }
    }
    async fn next(&mut self) -> Result<Vec<u8>> {
        if let Source::Open(path) = &mut self.source {
            self.source = Source::Reader(start_reader(path.take())?);
        }
        let chunk = match &mut self.source {
            Source::Reader(rx) => rx
                .recv()
                .await
                .transpose()
                .map_err(|e| Error::usage(format!("cannot read {}: {}", self.label, e.message)))?
                .unwrap_or_default(),
            Source::Terminal => prompt::terminal_chunk().await?,
            Source::End => return Ok(vec![]),
            Source::Open(_) => unreachable!("started stream reader"),
        };
        if chunk.is_empty() {
            self.source = Source::End;
        }
        Ok(chunk)
    }

    // Only an interactive attempt can be retried. Retain the bytes it has
    // actually read in a private, unnamed file. On a guaranteed no-effect
    // challenge, replay that prefix then resume the same file or live stdin.
    async fn send(&mut self, sink: &mut InvocationInput, sent: &Cell<usize>) -> Result<()> {
        let mut cached = if let Some(file) = &mut self.cache {
            let end = file.metadata()?.len();
            file.seek(SeekFrom::Start(0))?;
            end
        } else {
            0
        };
        let mut values = Splitter::default();
        loop {
            let bytes = if cached > 0 {
                let mut chunk = vec![0; cached.min(8192) as usize];
                self.cache
                    .as_mut()
                    .expect("replay prefix")
                    .read_exact(&mut chunk)?;
                cached -= chunk.len() as u64;
                chunk
            } else {
                let chunk = tokio::select! { biased; _=sink.closed()=>return Ok(()), chunk=self.next()=>chunk? };
                if !chunk.is_empty() && prompt::interactive() {
                    if self.cache.is_none() {
                        self.cache = Some(tempfile::tempfile()?);
                    }
                    self.cache
                        .as_mut()
                        .expect("replay file")
                        .write_all(&chunk)?;
                }
                chunk
            };
            // The values before a problem are written before ob stops.
            let (complete, problem) = if bytes.is_empty() {
                values.end(&self.label)
            } else {
                values.feed(&bytes, &self.label)
            };
            for value in complete {
                if sink.send(value).await.is_err() {
                    return Ok(());
                }
                sent.set(sent.get() + 1);
            }
            if let Some(problem) = problem {
                return Err(Error::usage(problem));
            }
            if bytes.is_empty() {
                return Ok(());
            }
        }
    }
}
/// Splits a stream of bytes into its whitespace-separated JSON values,
/// counting them and the bytes read, so a problem names its value by its
/// place in the stream and its byte from the start of the stream.
#[derive(Default)]
struct Splitter {
    frame: Frame,
    /// The bytes read, and where the value being read began.
    offset: usize,
    start: usize,
    /// The values completed.
    count: usize,
}
impl Splitter {
    /// The values these bytes complete, and the problem that stops the
    /// stream after them, if one does.
    fn feed(&mut self, bytes: &[u8], label: &str) -> (Vec<JsonValue>, Option<String>) {
        let mut complete = vec![];
        for &b in bytes {
            if self.frame.bytes.is_empty() {
                self.start = self.offset;
            }
            let done = match self.frame.push(b) {
                Ok(done) => done,
                Err(problem) => {
                    let at = self.offset;
                    return (
                        complete,
                        Some(self.problem(label, &format!("{problem}, at byte {at}"))),
                    );
                }
            };
            self.offset += 1;
            if done {
                match self.frame.finish() {
                    Ok(value) => complete.push(value),
                    Err(e) => return (complete, Some(self.not_json(label, &e))),
                }
                self.count += 1;
                self.frame.separator = !space(b);
            }
        }
        (complete, None)
    }
    /// The value the stream ends inside, if it ends inside one.
    fn end(&mut self, label: &str) -> (Vec<JsonValue>, Option<String>) {
        if self.frame.bytes.is_empty() {
            return (vec![], None);
        }
        match self.frame.finish() {
            Ok(value) => {
                self.count += 1;
                (vec![value], None)
            }
            Err(e) => (vec![], Some(self.not_json(label, &e))),
        }
    }
    /// The value being read, by its place in this stream, as `ob validate`
    /// names a value in a file.
    fn problem(&self, label: &str, what: &str) -> String {
        format!("value {} in {label} {what}", self.count + 1)
    }
    /// The SDK's reason, with its byte counted from the start of the stream
    /// rather than of the value.
    fn not_json(&self, label: &str, e: &InputError) -> String {
        if e.kind() == InputErrorKind::Limit {
            return self.problem(
                label,
                &format!("exceeds the JSON admission limit ({})", e.code()),
            );
        }
        let reason = e.to_string();
        let reason = match reason.strip_suffix(&format!(" at byte {}", e.byte_offset())) {
            Some(what) => format!("{what} at byte {}", self.start + e.byte_offset()),
            None => reason,
        };
        self.problem(label, &format!("is not JSON: {reason}"))
    }
}
fn start_reader(path: Option<PathBuf>) -> Result<mpsc::Receiver<Result<Vec<u8>>>> {
    let (tx, rx) = mpsc::channel(1);
    // Keep blocking OS reads off the executor. A deadline or early terminal
    // frame ends the CLI even when a script holds its pipe open.
    std::thread::Builder::new()
        .name("ob stream input".into())
        .spawn(move || {
            let result = match path {
                Some(path) => File::open(path).and_then(|f| copy_chunks(f, &tx)),
                None => copy_chunks(io::stdin().lock(), &tx),
            };
            if let Err(e) = result {
                let _ = tx.blocking_send(Err(e.into()));
            }
        })?;
    Ok(rx)
}
fn copy_chunks(mut reader: impl Read, tx: &mpsc::Sender<Result<Vec<u8>>>) -> io::Result<()> {
    let mut buffer = [0; 8192];
    while !tx.is_closed() {
        let n = reader.read(&mut buffer)?;
        if n == 0 || tx.blocking_send(Ok(buffer[..n].to_vec())).is_err() {
            break;
        }
    }
    Ok(())
}

fn space(b: u8) -> bool {
    matches!(b, b' ' | b'\n' | b'\r' | b'\t')
}
// Find token boundaries incrementally; the SDK alone admits the exact value.
// A complete container can be submitted while the peer keeps its pipe open.
#[derive(Default)]
struct Frame {
    bytes: Vec<u8>,
    depth: usize,
    string: bool,
    escape: bool,
    separator: bool,
}
impl Frame {
    /// Whether the value is complete, or why the byte cannot continue it.
    fn push(&mut self, b: u8) -> std::result::Result<bool, &'static str> {
        if self.bytes.is_empty() {
            if space(b) {
                self.separator = false;
                return Ok(false);
            }
            if self.separator {
                return Err("needs whitespace before it");
            }
        } else if !self.string && self.depth == 0 && space(b) {
            return Ok(true);
        }
        if self.bytes.len() >= JsonLimits::default().max_bytes {
            return Err("exceeds the JSON value size limit");
        }
        self.bytes.push(b);
        if self.string {
            if self.escape {
                self.escape = false;
            } else if b == b'\\' {
                self.escape = true;
            } else if b == b'"' {
                self.string = false;
                return Ok(self.depth == 0);
            }
            return Ok(false);
        }
        match b {
            b'"' => self.string = true,
            b'{' | b'[' => self.depth += 1,
            b'}' | b']' => {
                self.depth = self.depth.saturating_sub(1);
                return Ok(self.depth == 0);
            }
            _ => (),
        }
        Ok(self.depth == 0 && matches!(self.bytes.as_slice(), b"true" | b"false" | b"null"))
    }
    fn finish(&mut self) -> std::result::Result<JsonValue, InputError> {
        JsonValue::parse_owned_with_limits(std::mem::take(&mut self.bytes), JsonLimits::default())
    }
}
