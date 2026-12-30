//! One JSON-RPC message, kept as the exact text that was received or is to be sent.
use crate::json::{self, Ambiguous};
use std::fmt;

/// A request id. The two directions number their requests independently.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Id {
    Integer(i128),
    Text(String),
}

impl Id {
    fn read(text: &str) -> Option<Self> {
        json::string(text).map(Self::Text).or_else(|| json::integer(text).map(Self::Integer))
    }
    /// The id as JSON.
    pub fn json(&self) -> String {
        match self {
            Self::Integer(number) => number.to_string(),
            Self::Text(text) => json::quote(text),
        }
    }
}
impl fmt::Display for Id {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.json())
    }
}
impl From<i64> for Id {
    fn from(number: i64) -> Self {
        Self::Integer(i128::from(number))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    Request {
        id: Id,
        method: String,
    },
    Notification {
        method: String,
    },
    /// A result.
    Success {
        id: Id,
    },
    /// An error. The id is missing when the other side could not read it.
    Error {
        id: Option<Id>,
        code: Option<i64>,
    },
}

/// Why a text is no message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Unreadable {
    NotJson,
    /// Several messages in one array. Neither revision has them.
    Batch,
    /// JSON, but no JSON-RPC message, or one with a repeated member name.
    NotRpc,
    /// A request whose id is neither a string nor an integer.
    BadId,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    text: String,
    pub kind: Kind,
}

impl Message {
    pub fn parse(text: &str) -> Result<Self, Unreadable> {
        let text = text.trim_matches([' ', '\t', '\r', '\n']);
        if !json::is_json(text) {
            return Err(Unreadable::NotJson);
        }
        if text.starts_with('[') {
            return Err(Unreadable::Batch);
        }
        let object = json::object(text).map_err(|Ambiguous| Unreadable::NotRpc)?.ok_or(Unreadable::NotRpc)?;
        if object.get("jsonrpc").and_then(json::string).as_deref() != Some("2.0") {
            return Err(Unreadable::NotRpc);
        }
        let id = object.get("id");
        let kind = match (object.get("method"), object.get("result"), object.get("error")) {
            (Some(method), None, None) => {
                let method = json::string(method).ok_or(Unreadable::NotRpc)?;
                match id {
                    Some(id) => Kind::Request { id: Id::read(id).ok_or(Unreadable::BadId)?, method },
                    None => Kind::Notification { method },
                }
            }
            (None, Some(_), None) => Kind::Success { id: id.and_then(Id::read).ok_or(Unreadable::BadId)? },
            (None, None, Some(error)) => {
                let error = json::object(error).map_err(|Ambiguous| Unreadable::NotRpc)?.ok_or(Unreadable::NotRpc)?;
                let id = match id {
                    None | Some("null") => None,
                    Some(id) => Some(Id::read(id).ok_or(Unreadable::BadId)?),
                };
                let code = error.get("code").and_then(json::integer).and_then(|code| i64::try_from(code).ok());
                Kind::Error { id, code }
            }
            _ => return Err(Unreadable::NotRpc),
        };
        Ok(Self { text: text.to_owned(), kind })
    }

    /// The exact text, without blanks around it.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The text on one line. JSON strings cannot hold a raw CR or LF, so only blanks between tokens change.
    pub fn line(&self) -> String {
        self.text.replace(['\r', '\n'], " ")
    }

    /// The exact text of the value at a path of member names.
    pub fn at(&self, path: &[&str]) -> Result<Option<&str>, Unreadable> {
        json::at(&self.text, path).map_err(|Ambiguous| Unreadable::NotRpc)
    }

    /// The string at a path. `None` also when the value is no string.
    pub fn string_at(&self, path: &[&str]) -> Result<Option<String>, Unreadable> {
        Ok(self.at(path)?.and_then(json::string))
    }

    /// The id at a path, as in `params.requestId`.
    pub fn id_at(&self, path: &[&str]) -> Option<Id> {
        self.at(path).ok().flatten().and_then(Id::read)
    }

    /// The version that a 2026-07-28 request states for itself.
    pub(crate) fn stated_version(&self) -> Result<Option<String>, Unreadable> {
        self.string_at(&["params", "_meta", crate::PROTOCOL_VERSION])
    }

    pub fn method(&self) -> Option<&str> {
        match &self.kind {
            Kind::Request { method, .. } | Kind::Notification { method } => Some(method),
            Kind::Success { .. } | Kind::Error { .. } => None,
        }
    }
}

/// A JSON-RPC error answer. `data` is JSON.
pub fn error(id: Option<&Id>, code: i64, message: &str, data: Option<&str>) -> String {
    let id = id.map(|id| format!(r#""id":{},"#, id.json())).unwrap_or_default();
    let data = data.map(|data| format!(r#","data":{data}"#)).unwrap_or_default();
    format!(r#"{{"jsonrpc":"2.0",{id}"error":{{"code":{code},"message":{}{data}}}}}"#, json::quote(message))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds() {
        let kind = |text: &str| Message::parse(text).map(|message| message.kind);
        let ping = || "ping".to_owned();
        assert_eq!(
            kind(r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#),
            Ok(Kind::Request { id: Id::Integer(1), method: ping() })
        );
        assert_eq!(kind(r#"{"jsonrpc":"2.0","method":"ping"}"#), Ok(Kind::Notification { method: ping() }));
        assert_eq!(kind(r#"{"jsonrpc":"2.0","id":"1","result":{}}"#), Ok(Kind::Success { id: Id::Text("1".into()) }));
        assert_eq!(
            kind(r#"{"jsonrpc":"2.0","id":null,"error":{"code":-32700}}"#),
            Ok(Kind::Error { id: None, code: Some(-32700) })
        );
        assert_eq!(kind(r#"{"jsonrpc":"2.0","id":null,"method":"ping"}"#), Err(Unreadable::BadId));
        assert_eq!(kind(r#"{"jsonrpc":"2.0","id":1.5,"method":"ping"}"#), Err(Unreadable::BadId));
        assert_eq!(kind(r#"[{"jsonrpc":"2.0","method":"ping"}]"#), Err(Unreadable::Batch));
        assert_eq!(kind(r#"{"jsonrpc":"2.0","method":"ping","method":"x"}"#), Err(Unreadable::NotRpc));
        assert_eq!(kind(r#"{"jsonrpc":"2.0","id":1,"result":{},"error":{}}"#), Err(Unreadable::NotRpc));
        assert_eq!(kind("{"), Err(Unreadable::NotJson));
    }

    #[test]
    fn an_error_is_a_message() {
        let text = error(Some(&Id::Text("a\"b".into())), -32022, "no \"x\"", Some(r#"{"supported":[]}"#));
        let read = Message::parse(&text).unwrap();
        assert_eq!(read.kind, Kind::Error { id: Some(Id::Text("a\"b".into())), code: Some(-32022) });
        assert_eq!(read.at(&["error", "data", "supported"]), Ok(Some("[]")));
    }
}
