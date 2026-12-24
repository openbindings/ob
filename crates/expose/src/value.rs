//! How a word becomes a value.
use crate::shape::{Shape, Types};
use openbindings::{JsonKind, JsonValue};

/// What an option takes. The schema decides it, never the word.
///
/// Where any text is taken, a word that could also be a number or null is refused, as
/// [`Refusal::Two`](crate::Refusal::Two). An option that takes JSON reads `404` as a number,
/// even if the schema admits text as well.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Takes {
    /// The word is the text.
    Text,
    /// The word is a JSON number, kept digit for digit.
    Number,
    /// `true` or `false`. Unless it is given once per item, the option alone means true, and
    /// a value is attached: `--draft=false`.
    Boolean,
    /// The word is the text, unless it could be a number as well.
    TextOrNumber,
    /// The word is one JSON value. A text that the schema lists needs no quotes.
    Json,
}

/// What one word can be.
#[derive(Clone, Debug)]
pub(crate) struct Word {
    pub takes: Takes,
    pub kinds: Vec<JsonKind>,
    /// The only texts, where the schema lists them.
    texts: Option<Vec<String>>,
}
/// Why a word is not taken.
pub(crate) enum Fault {
    /// It cannot be what the option takes.
    Not,
    /// It can be text, and something else.
    Two,
    /// It has double quotes around text that needs none, so they may belong to the text.
    Quotes,
}
impl Word {
    pub fn of(shape: &Shape) -> Self {
        let any_text = shape.texts.is_none();
        let takes = if shape.types.only(Types::STRING) {
            Takes::Text
        } else if shape.types.only(Types::NUMBER) {
            Takes::Number
        } else if shape.types.only(Types::BOOLEAN) {
            Takes::Boolean
        } else if shape.types.only(Types::STRING.or(Types::NUMBER)) && any_text {
            Takes::TextOrNumber
        } else {
            Takes::Json
        };
        Self {
            takes,
            kinds: shape.types.kinds(),
            texts: shape.texts.clone(),
        }
    }
    pub fn read(&self, word: &str) -> Result<JsonValue, Fault> {
        let json = || {
            let value = JsonValue::parse(word).ok();
            value.filter(|value| self.kinds.contains(&value.kind()))
        };
        let text = || JsonValue::string(word).map_err(|_| Fault::Not);
        let listed = self.texts.as_ref().map(|all| all.iter().any(|t| t == word));
        match self.takes {
            Takes::Text if !self.kinds.contains(&JsonKind::Null) => text(),
            Takes::Text | Takes::TextOrNumber => match json() {
                None => text(),
                Some(value) if listed == Some(false) => Ok(value),
                Some(value) if value.kind() == JsonKind::String => {
                    let inner = value.view().as_str().map(|inner| inner.into_owned());
                    let bare = inner.as_deref().and_then(|inner| self.read(inner).ok());
                    let bare = bare.and_then(|bare| Some(bare.view().as_str()?.into_owned()));
                    // The text would be taken without the quotes, so are they part of it?
                    match bare.is_some() && bare == inner {
                        true => Err(Fault::Quotes),
                        false => Ok(value),
                    }
                }
                Some(_) => Err(Fault::Two),
            },
            Takes::Json if listed == Some(true) => match json() {
                None => text(),
                Some(_) => Err(Fault::Two),
            },
            Takes::Number | Takes::Boolean | Takes::Json => json().ok_or(Fault::Not),
        }
    }
    /// The word that [`read`](Self::read) turns into this value.
    pub fn word(&self, value: &JsonValue) -> Option<String> {
        let bare = value.view().as_str().map(|text| text.into_owned());
        let mut words = bare.into_iter().chain([value.text().into_owned()]);
        words.find(|word| {
            let read = self.read(word).ok();
            read.is_some_and(|read| read.semantic_eq(value) == Some(true))
        })
    }
}
/// Usage's rule for a word that is not taken as a value unless it is attached.
pub(crate) fn like_an_option(word: &str) -> bool {
    let number = || JsonValue::parse(word).is_ok_and(|value| value.kind() == JsonKind::Number);
    word.starts_with('-') && word != "-" && !number()
}
