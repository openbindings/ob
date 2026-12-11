use super::*;
use crate::values::{self, Outcome, Side, Takes};
use openbindings::{InputError, JsonLimits, JsonValue, Operation};
use openbindings_invocation::{InvocationInput, InvocationLimits};
use std::{
    cell::{Cell, RefCell},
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
/// Each --input, in order. Inline values, a regular file's values and the
/// first value of a stream, standard input, a pipe or a device, are read and
/// checked against the input schema before anything is sent, so a value ob
/// cannot read, or one that fails, never opens the call (R9, choice 75). A
/// value is "input N", its place among every value written to the call,
/// counting from 1 (R7), as `ob validate` numbers them; after a stream,
/// whose count is known only during the call, an inline value is named by
/// its argument and a file's value by its place in the file. None when there
/// are arguments and none holds a value.
pub(super) async fn prepare(
    args: &[String],
    operation: &Operation,
    previous: Vec<Input>,
    json: bool,
    diagnose: impl Fn(&mut Outcome, &JsonValue),
) -> Result<Option<Vec<Input>>> {
    let mut previous = previous.into_iter();
    let mut inputs = vec![];
    let prepared = std::cell::OnceCell::new();
    let schema = || prepared.get_or_init(|| Side::input(operation));
    // How many values the arguments so far hold, beside the streams'.
    let mut count = 0;
    // Each stream, by its place among the arguments, and the place its first
    // value takes when the streams before it hold none.
    let mut streams: Vec<(usize, usize)> = vec![];
    for (i, arg) in args.iter().enumerate() {
        let position = values::position(i, args.len());
        let option = values::label("--input", position, "");
        // How a value that is not JSON names the argument (STYLE S4).
        let label = values::label("--input", position, arg);
        let position_of = |n| ValuePosition {
            side: "input",
            position: if streams.is_empty() { count + n } else { n },
            argument: (!streams.is_empty()).then_some(i + 1),
        };
        let input = if arg == "-" {
            streams.push((i, count + 1));
            Input::Stream(Stream::new(
                if prompt::interactive() {
                    Source::Terminal
                } else {
                    Source::Open(None)
                },
                label,
            ))
        } else if let Some(path) = values::file(arg) {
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
                count += scan(path, &label, |n, value| {
                    let name = if streams.is_empty() {
                        format!("input {}", count + n)
                    } else {
                        format!("value {n} in {}", text::visible(path))
                    };
                    check(
                        schema(),
                        value,
                        &name,
                        position_of(n),
                        operation,
                        json,
                        &diagnose,
                    )
                })
                .await?;
            } else {
                streams.push((i, count + 1));
            }
            Input::Stream(Stream::new(Source::Open(Some(path.into())), label))
        } else {
            let v = values::inline(
                arg,
                "--input",
                position,
                Takes::Value,
                JsonLimits::default(),
            )?;
            let name = if streams.is_empty() {
                format!("input {}", count + 1)
            } else {
                option
            };
            check(
                schema(),
                &v,
                &name,
                position_of(1),
                operation,
                json,
                &diagnose,
            )?;
            count += 1;
            Input::Inline(v)
        };
        // A replacement may require checking the inputs against a new
        // document. A pipe already opened still has the bytes read ahead.
        inputs.push(match (previous.next(), input) {
            (Some(Input::Stream(stream)), Input::Stream(_)) => Input::Stream(stream),
            (_, input) => input,
        });
    }
    // Once nothing else is left to refuse, the first value a stream gives:
    // the first stream's, or, when that one ends with none, the next's. Any
    // value after it is read during the call.
    let mut holds = count > 0 || args.is_empty();
    for (i, place) in streams {
        let Input::Stream(stream) = &mut inputs[i] else {
            unreachable!("a stream's argument");
        };
        if let Some(value) = stream.first().await? {
            check(
                schema(),
                &value,
                &format!("input {place}"),
                ValuePosition {
                    side: "input",
                    position: place,
                    argument: None,
                },
                operation,
                json,
                &diagnose,
            )?;
            holds = true;
            break;
        }
    }
    Ok(holds.then_some(inputs))
}
/// Look for a value in the files named, before ob waits for context.
/// [prepare] takes what was read, and words what cannot be.
pub(super) async fn ahead(args: &[String]) -> Option<Vec<Input>> {
    let mut inputs = vec![];
    for arg in args {
        let Some(path) = values::file(arg) else {
            return Some(inputs);
        };
        let name = values::label("--input", None, arg);
        let mut stream = Stream::new(Source::Open(Some(path.into())), name);
        let first = stream.first().await;
        inputs.push(Input::Stream(stream));
        if !matches!(first, Ok(None)) {
            return Some(inputs);
        }
    }
    args.is_empty().then_some(inputs)
}
/// Read a regular file before the call opens, handing `each` every value in
/// order with its place in the file, counting from 1, and count them; it is
/// read again, as a stream, during the call. The file is read on a worker,
/// so Ctrl-C and the deadline still end a read that blocks. `name` is the
/// argument as a value that is not JSON names it.
async fn scan(
    path: &str,
    name: &str,
    mut each: impl FnMut(usize, &JsonValue) -> Result<()>,
) -> Result<usize> {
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
        let (complete, problem) = values.read(&bytes, name);
        // A value is judged before a later one ob cannot read.
        for (i, value) in complete.iter().enumerate() {
            each(earlier + i + 1, value)?;
        }
        // Worded as ob validate words the same file (STYLE S4): nothing
        // has been sent, as for an inline value that is not JSON.
        if let Some(problem) = problem {
            return Err(problem.into());
        }
        if bytes.is_empty() {
            return Ok(values.count);
        }
    }
}
fn check(
    schema: &Side,
    value: &JsonValue,
    name: &str,
    position: ValuePosition,
    operation: &Operation,
    json: bool,
    diagnose: &impl Fn(&mut Outcome, &JsonValue),
) -> Result<()> {
    let op = text::visible(operation.key());
    let mut outcome = schema.evaluate(value).map_or_else(
        |outcome| outcome,
        |result| {
            values::judged_with(
                &result,
                Some(value),
                operation.document(),
                values::ProblemView::InvokeInput,
            )
        },
    );
    let (code, problem) = match outcome {
        Outcome::Satisfies | Outcome::NoSchema => return Ok(()),
        Outcome::Fails { .. } => ("ERR_OPERATION_VALIDATION_FAILED", "fails"),
        _ => ("ERR_SCHEMA_UNRESOLVED", "gives no verdict against"),
    };
    let mut err = Error::new(
        3,
        code,
        format!("{name} {problem} the input schema of {op}; nothing was sent"),
    );
    err.report.value = Some(position);
    diagnose(&mut outcome, value);
    err.hints
        .extend(values::scalar_hint(&outcome, "input", operation.key()));
    if err.hints.is_empty() && !matches!(outcome, Outcome::Fails { .. }) {
        err.hints.push(format!("correct the reported input schema of {op} and check the input with ob validate before invoking"));
    }
    err.details = details(outcome, &mut err.report, json);
    Err(err)
}
/// The lines under a value's error: each problem at its place in the value,
/// or why no verdict was given.
pub(super) fn details(
    outcome: Outcome,
    report: &mut ReportFacts,
    enum_in_problems: bool,
) -> Vec<String> {
    match outcome {
        Outcome::Fails { problems, complete } => {
            report.problems_complete = (!complete).then_some(false);
            report.problems = problems.iter().map(values::Problem::report).collect();
            problems
                .iter()
                .filter(|p| !p.secondary && !(enum_in_problems && p.code == "enum"))
                .map(|p| {
                    format!(
                        "at {}: {}: {}",
                        text::at(&p.pointer),
                        text::visible(&p.keyword),
                        text::visible(&p.message)
                    )
                })
                .collect()
        }
        Outcome::Undefined(detail) => {
            use crate::json::Json;
            let mut problem = vec![
                ("outcome", Json::string("undefined")),
                ("code", Json::string(&detail.code)),
                ("message", Json::string(&detail.message)),
            ];
            if let Some(origin) = &detail.location {
                let mut location = vec![("pointer", Json::Pointer(origin.pointer.clone()))];
                if let Some(uri) = &origin.retrieval_uri {
                    location.push(("retrievalUri", Json::string(crate::text::resource_url(uri))));
                }
                problem.push(("schemaLocation", Json::Line(location)));
            }
            report.problems.push(Json::Object(problem));
            vec![format!(
                "{}: {}",
                text::visible(&detail.code),
                text::visible(&values::undefined_message(&detail))
            )]
        }
        Outcome::NoVerdict { code, message, .. } => {
            vec![format!(
                "{}: {}",
                text::visible(&code),
                text::visible(&message)
            )]
        }
        Outcome::Satisfies | Outcome::NoSchema => vec![],
    }
}

/// The input values one attempt of the call accepted: how many, and the
/// latest of them, which the SDK may not have checked yet. The SDK checks a
/// value as it delivers it, and holds at most its input capacity plus the
/// one it is checking, under the default limits ob's invoker keeps; so the
/// value a failed check names is among the last of them, kept until the
/// later values show it delivered and so checked. A failure is then worded
/// from the value itself, as one ob checked before the call is.
pub(super) struct Sent {
    count: Cell<usize>,
    unchecked: RefCell<VecDeque<JsonValue>>,
}
impl Sent {
    pub fn new() -> Self {
        Self {
            count: Cell::new(0),
            unchecked: RefCell::new(VecDeque::new()),
        }
    }
    /// How many values the call accepted.
    pub fn count(&self) -> usize {
        self.count.get()
    }
    /// The `n`th value the call accepted, counting from 1, while it may be
    /// unchecked.
    pub fn value(&self, n: usize) -> Option<JsonValue> {
        let unchecked = self.unchecked.borrow();
        let first = self.count() + 1 - unchecked.len();
        unchecked.get(n.checked_sub(first)?).cloned()
    }
    fn accepted(&self, value: JsonValue) {
        crate::kinds::Exchange::accepted_key_input(&value);
        let mut unchecked = self.unchecked.borrow_mut();
        if unchecked.len() == InvocationLimits::default().input_capacity + 1 {
            unchecked.pop_front();
        }
        unchecked.push_back(value);
        self.count.set(self.count() + 1);
    }
}
/// Write every input value, in order, keeping each one the call accepted.
pub(super) async fn feed(
    inputs: &mut [Input],
    mut sink: InvocationInput,
    sent: &Sent,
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
                sent.accepted(value.clone());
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
    /// The bytes read to find the first value before the call opened, which
    /// the call takes before it reads more, and how many, all whitespace,
    /// came before them and are not kept.
    ahead: VecDeque<Vec<u8>>,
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
            skipped: 0,
            label,
            name,
        }
    }
    /// The first value, read before the call opens, or none when the stream
    /// ends before one begins. What was read stays the call's to send.
    async fn first(&mut self) -> Result<Option<JsonValue>> {
        let mut values = Splitter {
            offset: self.skipped,
            ..Splitter::default()
        };
        let mut ahead = std::mem::take(&mut self.ahead);
        loop {
            let bytes = match ahead.pop_front() {
                Some(bytes) => bytes,
                None => self.read().await?,
            };
            let ended = bytes.is_empty();
            let (complete, problem) = values.read(&bytes, &self.name);
            if values.frame.bytes.is_empty() && complete.is_empty() && problem.is_none() {
                self.skipped = values.offset;
            } else {
                self.ahead.push_back(bytes);
            }
            if let Some(value) = complete.into_iter().next() {
                return Ok(Some(value));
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
    async fn send(&mut self, sink: &mut InvocationInput, sent: &Sent) -> Result<()> {
        let mut cached = if let Some(file) = &mut self.cache {
            let end = file.metadata()?.len();
            file.seek(SeekFrom::Start(0))?;
            end
        } else {
            0
        };
        let mut values = Splitter {
            offset: self.skipped,
            ..Splitter::default()
        };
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
                sent.accepted(value);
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
/// counting them and the bytes read, so a problem names the byte, from the
/// start of the stream, where it is.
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
                self.count += 1;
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
            Ok(value) => {
                self.count += 1;
                (vec![value], None)
            }
            Err(e) => (vec![], Some(values::not_json(label, &e, self.start))),
        }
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
                Some(path) => crate::obi::open(path).and_then(|f| copy_chunks(f, &tx)),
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
        if self.bytes.len() >= JsonLimits::default().max_bytes {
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
        JsonValue::parse_owned_with_limits(std::mem::take(&mut self.bytes), JsonLimits::default())
    }
}
