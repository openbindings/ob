//! The event stream format of the HTML standard (Server-sent events), incrementally and in both directions.
//!
//! An event whose name, data or id is not UTF-8 is a fault, because MCP messages are UTF-8. The standard replaces such bytes. An empty
//! `retry` is ignored.
use std::sync::Arc;

/// One dispatched event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Event {
    /// Empty when the stream gave none, which means `message`.
    pub name: String,
    pub data: String,
    /// The last id of the stream so far. Empty when there is none. All events after it share it, because a server can make it long and
    /// events short.
    pub id: Arc<str>,
}

impl Event {
    /// Whether this event carries an MCP message.
    pub fn is_message(&self) -> bool {
        !self.data.is_empty() && (self.name.is_empty() || self.name == "message")
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Item {
    Event(Event),
    /// Wait at least so many milliseconds before reconnecting.
    Retry(u64),
    Comment,
    /// A block without data set another last id.
    Id(Arc<str>),
}

/// The stream cannot be read further.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    /// One event or line exceeds the limit.
    TooLarge,
    /// MCP messages are UTF-8, and these bytes are not.
    NotUtf8,
}

const BYTE_ORDER_MARK: &[u8] = b"\xEF\xBB\xBF";

/// Takes the bytes of one stream in pieces of any size. What is incomplete when the stream ends is dropped.
#[derive(Debug)]
pub struct Decoder {
    /// The most bytes that one line, or the data of one event, may have.
    limit: usize,
    line: Vec<u8>,
    first_line: bool,
    after_cr: bool,
    name: Vec<u8>,
    data: Vec<u8>,
    has_data: bool,
    /// The id field of the current block.
    id: Option<Vec<u8>>,
    last_id: Arc<str>,
}

impl Decoder {
    pub fn new(limit: usize) -> Self {
        Self {
            limit,
            line: Vec::new(),
            first_line: true,
            after_cr: false,
            name: Vec::new(),
            data: Vec::new(),
            has_data: false,
            id: None,
            last_id: Arc::default(),
        }
    }

    /// For a stream that is taken up again: the id holds until the stream sends another.
    pub fn resumed(limit: usize, last_id: impl Into<Arc<str>>) -> Self {
        Self { last_id: last_id.into(), ..Self::new(limit) }
    }

    /// The id to resume from. Empty when there is none.
    pub fn last_id(&self) -> &str {
        &self.last_id
    }

    /// Read more bytes. Items found before a fault are kept in `items`.
    pub fn feed(&mut self, bytes: &[u8], items: &mut Vec<Item>) -> Result<(), Fault> {
        for &byte in bytes {
            // The LF of a CRLF, wherever the bytes were split.
            if std::mem::take(&mut self.after_cr) && byte == b'\n' {
                continue;
            }
            match byte {
                b'\n' => self.end_line(items)?,
                b'\r' => {
                    self.after_cr = true;
                    self.end_line(items)?;
                }
                _ if self.line.len() >= self.limit.saturating_add(16) => return Err(Fault::TooLarge),
                _ => self.line.push(byte),
            }
        }
        Ok(())
    }

    fn end_line(&mut self, items: &mut Vec<Item>) -> Result<(), Fault> {
        let mut line = std::mem::take(&mut self.line);
        if std::mem::take(&mut self.first_line) && line.starts_with(BYTE_ORDER_MARK) {
            line.drain(..BYTE_ORDER_MARK.len());
        }
        if line.is_empty() {
            return self.dispatch(items);
        }
        let (field, value) = match line.iter().position(|&byte| byte == b':') {
            Some(0) => {
                items.push(Item::Comment);
                return Ok(());
            }
            Some(colon) => {
                let value = &line[colon + 1..];
                (&line[..colon], value.strip_prefix(b" ").unwrap_or(value))
            }
            None => (&line[..], &b""[..]),
        };
        match field {
            b"event" => self.name = value.to_vec(),
            b"data" => {
                if self.data.len() + value.len() > self.limit {
                    return Err(Fault::TooLarge);
                }
                if self.has_data {
                    self.data.push(b'\n');
                }
                self.has_data = true;
                self.data.extend_from_slice(value);
            }
            b"id" if !value.contains(&0) => self.id = Some(value.to_vec()),
            b"retry" if !value.is_empty() && value.iter().all(u8::is_ascii_digit) => {
                // Digits only, so the one possible failure is a number that is too large.
                let wait = std::str::from_utf8(value).ok().and_then(|text| text.parse().ok()).unwrap_or(u64::MAX);
                items.push(Item::Retry(wait));
            }
            _ => {}
        }
        Ok(())
    }

    fn dispatch(&mut self, items: &mut Vec<Item>) -> Result<(), Fault> {
        let utf8 = |bytes: Vec<u8>| String::from_utf8(bytes).map_err(|_| Fault::NotUtf8);
        let name = utf8(std::mem::take(&mut self.name))?;
        let changed = match self.id.take() {
            Some(id) => {
                let id = utf8(id)?;
                let changed = id != *self.last_id;
                if changed {
                    self.last_id = id.into();
                }
                changed
            }
            None => false,
        };
        if std::mem::take(&mut self.has_data) {
            let data = utf8(std::mem::take(&mut self.data))?;
            items.push(Item::Event(Event { name, data, id: self.last_id.clone() }));
        } else if changed {
            items.push(Item::Id(self.last_id.clone()));
        }
        Ok(())
    }
}

/// One event as text. `id` must have no line ending and no NUL.
pub fn encode(id: Option<&str>, retry: Option<u64>, data: &str) -> String {
    let mut text = String::with_capacity(data.len() + 32);
    if let Some(id) = id {
        text.push_str(&format!("id: {id}\n"));
    }
    if let Some(retry) = retry {
        text.push_str(&format!("retry: {retry}\n"));
    }
    for line in data.replace("\r\n", "\n").split(['\n', '\r']) {
        text.push_str(&format!("data: {line}\n"));
    }
    text.push('\n');
    text
}

/// A comment, which clients ignore. It keeps intermediaries from closing a silent stream.
pub const COMMENT: &str = ":\r\n";
