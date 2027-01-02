use super::*;
use crate::values::{self, Takes};
use openbindings::{InputError, JsonLimits, JsonValue};
use openbindings_invocation::InvocationInput;
use std::{
    collections::VecDeque,
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::PathBuf,
};
use tokio::sync::mpsc;

pub(super) enum Input {
    Inline(JsonValue),
    Stream(Stream),
}
/// Read inline arguments, scan regular files and read the first available
/// stream value before opening the call. Reject unreadable JSON and distinguish
/// empty input arguments from a deliberate call with no arguments.
pub(super) async fn prepare(args: &[String], previous: Vec<Input>) -> Result<Option<Vec<Input>>> {
    let mut previous = previous.into_iter();
    let mut inputs = vec![];
    let mut holds = args.is_empty();
    let mut streams = Vec::new();
    for (i, arg) in args.iter().enumerate() {
        let position = values::position(i, args.len());
        // How a value that is not JSON names the argument (STYLE S4).
        let label = values::label("--input", position, arg);
        let input = if arg == "-" {
            streams.push(i);
            Input::Stream(Stream::new(
                if prompt::interactive() {
                    Source::Terminal
                } else {
                    Source::Open(None)
                },
                label,
            ))
        } else if let Some(path) = values::file(arg) {
            if obi::is_device(path) {
                streams.push(i);
            } else {
                let meta = std::fs::metadata(path)
                    .map_err(|e| Error::from(values::unreadable("--input", path, &e)))?;
                if meta.is_dir() {
                    return Err(Error::usage(format!(
                        "cannot read {}: it is a directory",
                        text::visible(path)
                    ))
                    .hint("give the path of a readable file"));
                }
                if meta.is_file() {
                    holds |= scan(path, &label).await?;
                } else {
                    streams.push(i);
                }
            }
            Input::Stream(Stream::new(Source::Open(Some(path.into())), label))
        } else {
            let v = values::inline(
                arg,
                "--input",
                position,
                Takes::Value,
                limits(),
                &Run::here(),
            )?;
            holds = true;
            Input::Inline(v)
        };
        // Keep the bytes already read ahead if the document is replaced.
        inputs.push(match (previous.next(), input) {
            (Some(Input::Stream(stream)), Input::Stream(_)) => Input::Stream(stream),
            (_, input) => input,
        });
    }
    // Once nothing else is left to refuse, the first value a stream gives:
    // the first stream's, or, when that one ends with none, the next's. Any
    // value after it is read during the call.
    for i in streams {
        let Input::Stream(stream) = &mut inputs[i] else {
            unreachable!("a stream's argument");
        };
        if stream.has_value().await? {
            holds = true;
            break;
        }
    }
    Ok(holds.then_some(inputs))
}
/// Look for a value in the files named, before ob waits for context.
/// [prepare] reuses the bytes and reports any read errors.
pub(super) async fn ahead(args: &[String]) -> Option<Vec<Input>> {
    let mut inputs = vec![];
    for arg in args {
        let Some(path) = values::file(arg) else {
            return Some(inputs);
        };
        let name = values::label("--input", None, arg);
        let mut stream = Stream::new(Source::Open(Some(path.into())), name);
        let first = stream.has_value().await;
        inputs.push(Input::Stream(stream));
        if !matches!(first, Ok(false)) {
            return Some(inputs);
        }
    }
    args.is_empty().then_some(inputs)
}
/// Check the syntax of a regular file before the call opens. The file is
/// read again, as a stream, during the call. The file is read on a worker,
/// so Ctrl-C and the deadline still end a read that blocks. `name` is the
/// argument as a value that is not JSON names it.
async fn scan(path: &str, name: &str) -> Result<bool> {
    let mut chunks = start_reader(Some(path.into()))?;
    let label = text::visible(path).into_owned();
    let mut values = Splitter::after(0);
    let mut has_value = false;
    loop {
        let bytes = chunks
            .recv()
            .await
            .transpose()
            .map_err(|e| Error::usage(format!("cannot read {label}: {}", e.message)))?
            .unwrap_or_default();
        let (complete, problem) = values.read(&bytes, name);
        has_value |= !complete.is_empty();
        // Worded as ob validate words the same file (STYLE S4): nothing
        // has been sent, as for an inline value that is not JSON.
        if let Some(problem) = problem {
            return Err(problem.into());
        }
        if bytes.is_empty() {
            return Ok(has_value);
        }
    }
}
/// Input may have broken off in the very chunk that completed a value.
/// Keep that error separate from any count of preceding complete values.
pub(super) fn prepared_error(inputs: &[Input]) -> Option<&values::Unread> {
    inputs.iter().find_map(|input| match input {
        Input::Inline(_) => None,
        Input::Stream(stream) => stream.prepared_error.as_deref(),
    })
}
/// Count all complete values already available for the call budget. On successful
/// traversal the graph takes all of them. A preceding stream may fail
/// or never end, but cannot erase a later argument from such a traversal.
/// Never read ahead or count the earlier scan of a file we will reopen.
pub(super) fn prepared_count(inputs: &[Input]) -> usize {
    inputs
        .iter()
        .map(|input| match input {
            Input::Inline(_) => 1,
            Input::Stream(stream) => stream.prepared,
        })
        .sum()
}
/// The same, and whether any value contains a duplicate name.
pub(super) fn prepared(inputs: &[Input]) -> ob_graph::Known {
    ob_graph::Known {
        count: prepared_count(inputs),
        duplicate_names: inputs.iter().any(|input| match input {
            Input::Inline(value) => value.has_duplicate_names(),
            Input::Stream(stream) => stream.prepared_duplicate_names,
        }),
    }
}
/// The first value that the call would send, which it still sends.
pub(super) async fn peek(inputs: &mut [Input]) -> Result<Option<JsonValue>> {
    for input in inputs {
        let value = match input {
            Input::Inline(value) => Some(value.clone()),
            Input::Stream(stream) => stream.peek().await?,
        };
        if value.is_some() {
            return Ok(value);
        }
    }
    Ok(None)
}
/// Read the complete input for preflight of a command that depends on it.
pub(super) async fn for_plan(inputs: &mut [Input]) -> Result<Vec<JsonValue>> {
    let mut values_for_plan = Vec::new();
    for input in inputs {
        match input {
            Input::Inline(value) => values_for_plan.push(value.clone()),
            Input::Stream(stream) => {
                let mut values = Splitter::after(stream.skipped);
                loop {
                    let bytes = stream.next().await?;
                    let (complete, problem) = values.read(&bytes, &stream.name);
                    values_for_plan.extend(complete);
                    if let Some(problem) = problem {
                        return Err(problem.into());
                    }
                    if bytes.is_empty() {
                        break;
                    }
                }
            }
        }
    }
    Ok(values_for_plan)
}
/// The call has this value now, though its kind may not have taken it yet.
fn accepted(value: &JsonValue) {
    crate::kinds::Exchange::accepted_key_input(value);
    if let Some(step) = Run::here().step() {
        step.accepted();
    }
}
/// Write every input value in order. If one cannot be read, the input stays open:
/// whoever has `sink` decides what becomes of the call.
pub(super) async fn feed(
    inputs: &mut [Input],
    sink: &mut InvocationInput,
    mut observe: impl FnMut(&JsonValue),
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
                accepted(value);
                observe(value);
            }
            Input::Stream(stream) => stream.send(sink, &mut observe).await?,
        }
    }
    // A step can have read its last byte from the graph while the
    // invocation still has input waiting for room. Recheck at handoff.
    if !sink.is_closed() {
        if let Some(step) = Run::here().step() {
            if !step.hand_off_end(|| sink.close()) {
                return Err(Error::new(3, "ERR_CANCELLED", "the graph has stopped"));
            }
        } else {
            sink.close();
        }
    }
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
    /// The bytes read to find the first value before the call opened, which
    /// the call takes before it reads more, and how many, all whitespace,
    /// came before them and are not kept.
    ahead: VecDeque<Vec<u8>>,
    /// All complete values already buffered for this call.
    prepared: usize,
    /// Whether any of those values contains a duplicate name.
    prepared_duplicate_names: bool,
    prepared_error: Option<Box<values::Unread>>,
    skipped: usize,
    /// Standard input, or the file's path, for messages.
    label: String,
    /// The argument, as a value that is not JSON names it (STYLE S4).
    name: String,
    /// It is a terminal that ob has not yet said it is reading.
    unsaid: bool,
}
impl Stream {
    fn new(source: Source, name: String) -> Self {
        let (label, unsaid) = match &source {
            Source::Open(Some(path)) => {
                let path = text::visible(&path.to_string_lossy()).into_owned();
                (path, false)
            }
            _ => ("standard input".into(), prompt::stdin_is_terminal()),
        };
        Self {
            source,
            unsaid,
            cache: None,
            ahead: VecDeque::new(),
            prepared: 0,
            prepared_duplicate_names: false,
            prepared_error: None,
            skipped: 0,
            label,
            name,
        }
    }
    async fn has_value(&mut self) -> Result<bool> {
        Ok(self.peek().await?.is_some())
    }
    /// Read ahead through the first JSON value, preserving its bytes for dispatch.
    async fn peek(&mut self) -> Result<Option<JsonValue>> {
        let mut values = Splitter::after(self.skipped);
        let mut ahead = std::mem::take(&mut self.ahead);
        loop {
            let bytes = match ahead.pop_front() {
                Some(bytes) => bytes,
                None => self.read().await?,
            };
            let ended = bytes.is_empty();
            let (mut complete, problem) = values.read(&bytes, &self.name);
            if values.frame.bytes.is_empty() && complete.is_empty() && problem.is_none() {
                self.skipped = values.offset;
            } else {
                self.ahead.push_back(bytes);
            }
            if !complete.is_empty() {
                self.prepared = complete.len();
                let mut read = complete.iter();
                self.prepared_duplicate_names = read.any(JsonValue::has_duplicate_names);
                self.prepared_error = problem.map(Box::new);
                return Ok(Some(complete.swap_remove(0)));
            }
            // Worded as a file's (STYLE S4): nothing has been sent.
            if let Some(problem) = problem {
                return Err(problem.into());
            }
            if ended {
                return Ok(None);
            }
        }
    }
    async fn next(&mut self) -> Result<Vec<u8>> {
        match self.ahead.pop_front() {
            Some(chunk) => Ok(chunk),
            None => self.read().await,
        }
    }
    async fn read(&mut self) -> Result<Vec<u8>> {
        if std::mem::take(&mut self.unsaid) {
            prompt::reading("input values", "")?;
        }
        if let Source::Open(path) = &mut self.source {
            self.source = Source::Reader(start_reader(path.take())?);
        }
        let chunk = match &mut self.source {
            Source::Reader(rx) => rx
                .recv()
                .await
                .transpose()
                .map_err(|e| {
                    Error::usage(format!("cannot read {}: {}", self.label, e.message))
                        .hint("supply a readable input stream or use --input @FILE")
                })?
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

    // Any attempt can be retried: after an answer typed at a terminal, or
    // one ob gives from what it holds or the schema fixes, with no terminal
    // at all. Retain the bytes it has actually read in a private, unnamed
    // file. On a guaranteed no-effect challenge, replay that prefix then
    // resume the same file or live stdin, so the next attempt gets exactly
    // the values this one read.
    async fn send(
        &mut self,
        sink: &mut InvocationInput,
        observe: &mut impl FnMut(&JsonValue),
    ) -> Result<()> {
        let mut cached = if let Some(file) = &mut self.cache {
            let end = file.metadata()?.len();
            file.seek(SeekFrom::Start(0))?;
            end
        } else {
            0
        };
        let mut values = Splitter::after(self.skipped);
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
                if !chunk.is_empty() {
                    if self.cache.is_none() {
                        self.cache = Some(crate::storage::scratch()?);
                    }
                    self.cache
                        .as_mut()
                        .expect("replay file")
                        .write_all(&chunk)?;
                }
                chunk
            };
            // The values before a problem are written before ob stops.
            let (complete, problem) = values.read(&bytes, &self.name);
            for value in complete {
                if sink.send(value.clone()).await.is_err() {
                    return Ok(());
                }
                accepted(&value);
                observe(&value);
            }
            if let Some(problem) = problem {
                return Err(problem.into());
            }
            if bytes.is_empty() {
                return Ok(());
            }
        }
    }
}
/// Splits a stream of bytes into its whitespace-separated JSON values,
/// tracking the byte offset of each value for syntax diagnostics.
struct Splitter {
    frame: Frame,
    /// The bytes read, and where the value being read began.
    offset: usize,
    start: usize,
}
impl Splitter {
    /// For a stream of which so many bytes are already behind.
    fn after(offset: usize) -> Self {
        let limits = limits();
        Self {
            frame: Frame {
                limits,
                ..Frame::default()
            },
            offset,
            start: 0,
        }
    }
    /// The values the next bytes complete, or, with no bytes, the stream's
    /// end, and the problem that stops the stream after them, if one does.
    fn read(&mut self, bytes: &[u8], label: &str) -> (Vec<JsonValue>, Option<values::Unread>) {
        if bytes.is_empty() {
            self.end(label)
        } else {
            self.feed(bytes, label)
        }
    }
    fn feed(&mut self, bytes: &[u8], label: &str) -> (Vec<JsonValue>, Option<values::Unread>) {
        let mut complete = vec![];
        for &b in bytes {
            if self.frame.bytes.is_empty() {
                self.start = self.offset;
            }
            let done = match self.frame.push(b) {
                Ok(done) => done,
                Err(Stop::Unseparated) => {
                    return (complete, Some(values::unseparated(label, self.offset)));
                }
                Err(Stop::Limit) => {
                    return (complete, Some(values::too_large(label)));
                }
            };
            self.offset += 1;
            if done {
                match self.frame.finish() {
                    Ok(value) => complete.push(value),
                    Err(e) => return (complete, Some(values::not_json(label, &e, self.start))),
                }
                self.frame.separator = !space(b);
            }
        }
        (complete, None)
    }
    /// The value the stream ends inside, if it ends inside one.
    fn end(&mut self, label: &str) -> (Vec<JsonValue>, Option<values::Unread>) {
        if self.frame.bytes.is_empty() {
            return (vec![], None);
        }
        match self.frame.finish() {
            Ok(value) => (vec![value], None),
            Err(e) => (vec![], Some(values::not_json(label, &e, self.start))),
        }
    }
}
fn start_reader(path: Option<PathBuf>) -> Result<mpsc::Receiver<Result<Vec<u8>>>> {
    let (tx, rx) = mpsc::channel(1);
    // Keep blocking OS reads off the executor. A deadline or early terminal
    // frame ends the CLI even when a script holds its pipe open.
    let run = Run::here();
    let read = move || {
        let result = match path {
            Some(path) => crate::obi::open(path).and_then(|f| copy_chunks(f, &tx)),
            None => copy_chunks(Run::here().stdin(), &tx),
        };
        if let Err(e) = result {
            let _ = tx.blocking_send(Err(e.into()));
        }
    };
    std::thread::Builder::new()
        .name("ob stream input".into())
        .spawn(move || run.within(read))?;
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

/// What one input value may be. ob had the value of a step already, and nobody gave an
/// `--input` for it: only what the graph may hold bounds its length.
fn limits() -> JsonLimits {
    let mut limits = JsonLimits::default();
    if Run::here().step().is_some() {
        limits.max_bytes = usize::MAX;
    }
    limits
}
fn space(b: u8) -> bool {
    matches!(b, b' ' | b'\n' | b'\r' | b'\t')
}
/// Why a byte cannot continue the stream's values.
enum Stop {
    /// A value begins right after another, with no whitespace between.
    Unseparated,
    /// The value has reached the JSON admission limit's size.
    Limit,
}
// Find token boundaries incrementally; the SDK alone admits the exact value.
// A complete container can be submitted while the peer keeps its pipe open.
#[derive(Default)]
struct Frame {
    limits: JsonLimits,
    bytes: Vec<u8>,
    depth: usize,
    string: bool,
    escape: bool,
    separator: bool,
}
impl Frame {
    /// Whether the value is complete, or why the byte cannot continue it.
    fn push(&mut self, b: u8) -> std::result::Result<bool, Stop> {
        if self.bytes.is_empty() {
            if space(b) {
                self.separator = false;
                return Ok(false);
            }
            if self.separator {
                return Err(Stop::Unseparated);
            }
        } else if !self.string && self.depth == 0 && space(b) {
            return Ok(true);
        }
        if self.bytes.len() >= self.limits.max_bytes {
            return Err(Stop::Limit);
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
        JsonValue::parse_owned_with_limits(std::mem::take(&mut self.bytes), self.limits)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn count_complete_prepared_values_regardless_of_position() {
        let value = || Input::Inline(JsonValue::parse("[]").unwrap());
        let stream = || Stream::new(Source::Open(Some("unopened".into())), "test".into());
        assert_eq!(prepared_count(&[]), 0);
        assert_eq!(prepared_count(&[value()]), 1);
        assert_eq!(prepared_count(&[value(), value()]), 2);
        assert_eq!(prepared_count(&[value(), value(), value()]), 3);
        assert_eq!(prepared_count(&[Input::Stream(stream())]), 0);
        assert_eq!(prepared_count(&[Input::Stream(stream()), value()]), 1);
        assert_eq!(
            prepared_count(&[value(), Input::Stream(stream()), value()]),
            2
        );
        let object = || Input::Inline(JsonValue::parse("{}").unwrap());
        assert!(!prepared(&[object(), object()]).duplicate_names);
        assert!(!prepared(&[object(), value()]).duplicate_names);
        let repeated = Input::Inline(JsonValue::parse(r#"[{"x":1,"x":2}]"#).unwrap());
        assert!(prepared(&[object(), repeated]).duplicate_names);
        let mut empty = stream();
        empty.source = Source::End;
        assert_eq!(prepared_count(&[Input::Stream(empty), value()]), 1);
        let mut batch = stream();
        batch.ahead.push_back(b"{} ".repeat(10_001));
        assert!(matches!(batch.peek().await, Ok(Some(_))));
        assert_eq!(prepared(&[Input::Stream(batch)]).count, 10_001);
        for (chunk, known) in [("null [", 1), ("null []", 2), ("null [] []", 3)] {
            let mut live = stream();
            live.ahead.push_back(chunk.as_bytes().to_vec());
            assert!(matches!(live.peek().await, Ok(Some(first)) if first.text() == "null"));
            assert_eq!(live.ahead.front().unwrap(), chunk.as_bytes());
            let mut inputs = vec![Input::Stream(live)];
            assert!(!prepared(&inputs).duplicate_names);
            assert_eq!(prepared_count(&inputs), known);
            inputs.push(value());
            assert_eq!(prepared_count(&inputs), known + 1);
        }
    }

    #[tokio::test]
    async fn a_known_input_error_stops_at_the_first_ready_chunk() {
        for (chunks, left, count, broken) in [
            (vec!["null [] no JSON\n"], 0, 2, true),
            (vec!["nu", "ll [] no JSON\n"], 0, 2, true),
            (vec!["null []\n", "no JSON\n"], 1, 2, false),
            (vec!["null\n", "[] no JSON\n"], 1, 1, false),
            (vec!["null [", "] no JSON\n"], 1, 1, false),
        ] {
            let (tx, rx) = mpsc::channel(2);
            let mut stream = Stream::new(Source::Open(Some("unused".into())), "--input".into());
            stream.source = Source::Reader(rx);
            for chunk in chunks {
                assert!(tx.try_send(Ok(chunk.as_bytes().to_vec())).is_ok());
            }
            let ready =
                tokio::time::timeout(std::time::Duration::from_secs(1), stream.peek()).await;
            assert!(matches!(ready, Ok(Ok(Some(first))) if first.text() == "null"));
            assert_eq!(tx.capacity(), 2 - left);
            let inputs = [Input::Stream(stream)];
            assert_eq!(prepared_count(&inputs), count);
            assert_eq!(prepared_error(&inputs).is_some(), broken);
            assert!(!tx.is_closed());
        }
    }
}
