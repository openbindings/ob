use super::*;
use crate::values::{Outcome, Side};
use openbindings::{JsonLimits, JsonValue, Operation};
use openbindings_invocation::InvocationInput;
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::PathBuf,
};
use tokio::sync::mpsc;

pub(super) enum Input {
    Inline(JsonValue),
    Stream(Stream),
}
pub(super) fn prepare(args: &[String], operation: &Operation) -> Result<Vec<Input>> {
    let mut inputs = vec![];
    let mut schema = None;
    for (i, arg) in args.iter().enumerate() {
        let input = if arg == "-" {
            Input::Stream(Stream::new(if prompt::interactive() {
                Source::Terminal
            } else {
                Source::Open(None)
            }))
        } else if let Some(path) = arg.strip_prefix('@').filter(|p| !p.is_empty()) {
            let meta = std::fs::metadata(path).map_err(|e| {
                Error::usage(format!(
                    "cannot read {}: {}",
                    text::visible(path),
                    obi::reason(&e)
                ))
            })?;
            if meta.is_dir() {
                return Err(Error::usage(format!(
                    "cannot read {}: it is a directory",
                    text::visible(path)
                )));
            }
            Input::Stream(Stream::new(Source::Open(Some(path.into()))))
        } else {
            let v = JsonValue::parse(arg)
                .map_err(|_| Error::usage(format!("--input {} is not JSON", i + 1)))?;
            check(
                schema.get_or_insert_with(|| Side::input(operation)),
                &v,
                i + 1,
                operation,
            )?;
            Input::Inline(v)
        };
        inputs.push(input);
    }
    Ok(inputs)
}
fn check(schema: &Side, value: &JsonValue, n: usize, operation: &Operation) -> Result<()> {
    let op = text::visible(operation.key());
    match schema.check(value, operation.document()) {
        Outcome::Satisfies | Outcome::NoSchema => Ok(()),
        Outcome::Fails(problems) => {
            let mut err = Error::new(
                3,
                "ERR_OPERATION_VALIDATION_FAILED",
                format!("input {n} fails the input schema of {op}; nothing was sent"),
            );
            for p in problems {
                err.details.push(format!(
                    "at {}: {}: {}",
                    text::at(&p.pointer),
                    text::visible(&p.code),
                    text::visible(&p.message)
                ));
            }
            Err(err)
        }
        Outcome::Undefined { code, message } | Outcome::NoVerdict { code, message, .. } => {
            Err(Error::new(
                3,
                "ERR_SCHEMA_UNRESOLVED",
                format!(
                    "input {n} gives no verdict against the input schema of {op}; nothing was sent"
                ),
            )
            .detail(format!(
                "{}: {}",
                text::visible(&code),
                text::visible(&message)
            )))
        }
    }
}

pub(super) async fn feed(inputs: &mut [Input], mut sink: InvocationInput) -> Result<()> {
    for input in inputs {
        if sink.is_closed() {
            break;
        }
        match input {
            Input::Inline(value) => {
                if sink.send(value.clone()).await.is_err() {
                    break;
                }
            }
            Input::Stream(stream) => stream.send(&mut sink).await?,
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
}
impl Stream {
    fn new(source: Source) -> Self {
        Self {
            source,
            cache: None,
        }
    }
    async fn next(&mut self) -> Result<Vec<u8>> {
        if let Source::Open(path) = &mut self.source {
            self.source = Source::Reader(start_reader(path.take())?);
        }
        let chunk = match &mut self.source {
            Source::Reader(rx) => rx.recv().await.transpose()?.unwrap_or_default(),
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
    async fn send(&mut self, sink: &mut InvocationInput) -> Result<()> {
        let mut cached = if let Some(file) = &mut self.cache {
            let end = file.metadata()?.len();
            file.seek(SeekFrom::Start(0))?;
            end
        } else {
            0
        };
        let mut frame = Frame::default();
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
            if bytes.is_empty() {
                break;
            }
            for b in bytes {
                if frame.push(b)? {
                    let value = frame.finish()?;
                    frame.separator = !space(b);
                    if sink.send(value).await.is_err() {
                        return Ok(());
                    }
                }
            }
        }
        if !frame.bytes.is_empty() {
            let _ = sink.send(frame.finish()?).await;
        }
        Ok(())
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
    fn push(&mut self, b: u8) -> Result<bool> {
        if self.bytes.is_empty() {
            if space(b) {
                self.separator = false;
                return Ok(false);
            }
            if self.separator {
                return Err(Error::usage(
                    "streamed input values need whitespace between them",
                ));
            }
        } else if !self.string && self.depth == 0 && space(b) {
            return Ok(true);
        }
        if self.bytes.len() >= JsonLimits::default().max_bytes {
            return Err(Error::usage(
                "streamed input exceeds the JSON value size limit",
            ));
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
    fn finish(&mut self) -> Result<JsonValue> {
        JsonValue::parse_owned_with_limits(std::mem::take(&mut self.bytes), JsonLimits::default())
            .map_err(|e| Error::usage(format!("streamed input is not JSON: {e}")))
    }
}
