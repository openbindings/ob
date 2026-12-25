use crate::Takes;
use openbindings::{JsonKind, JsonValue};
use std::fmt;

/// Why the words are no call. Nothing was sent. It never holds a value that was given.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// No word, or one that names no operation, and the commands that differ from it only in
    /// capitals, `-`, `_` or `.`.
    Command(Option<String>, Vec<String>),
    /// After `--exact`, a word that is no operation's exact key or alias, and the keys that differ
    /// from it only so.
    Exact(String, Vec<String>),
    /// The operation cannot be called here.
    Unavailable(String),
    /// The input schema could not be read, so only `--input` can give an input.
    Unread(String),
    /// The command has no such option, and the options that differ from it only in capitals,
    /// `-`, `_` or `.`.
    Option(String, Vec<String>),
    /// A word that is neither an option nor the value of one, counted from the command's name.
    Stray {
        /// Which word.
        at: usize,
        /// Whether the option before it is one that takes no separate value.
        after_switch: bool,
        /// The one option that is not given, still wanted, and takes this word.
        fits: Option<String>,
    },
    /// The option has no value.
    NoValue(String),
    /// The option's value is not what it takes, or is JSON of a type the schema excludes.
    Value(String, Takes, Vec<JsonKind>),
    /// The option's value can be text and something else that the schema admits.
    Two {
        /// The option.
        option: String,
        /// The member's exact name.
        member: String,
        /// The JSON types that the schema admits.
        kinds: Vec<JsonKind>,
        /// Whether the member is a list, and the value one item of it.
        many: bool,
    },
    /// The option's value has double quotes around text that is taken without them.
    Quotes(String),
    /// The option is given again.
    Again(String),
    /// Two options give one member.
    Overlap(String, String),
    /// `--input` is given with another option.
    InputAlone(String),
    /// Required members are not given.
    Missing(Vec<String>),
    /// This required member has no option.
    NoOption(String),
    /// The options give more, or values nested deeper, than one input can hold.
    Limit,
}

fn listed(kinds: &[JsonKind], text: &str) -> String {
    let words = kinds.iter().map(|kind| match kind {
        JsonKind::Null => "null",
        JsonKind::Boolean => "true or false",
        JsonKind::Number => "a number",
        JsonKind::String => text,
        JsonKind::Array => "a list",
        JsonKind::Object => "an object",
    });
    words.collect::<Vec<_>>().join(", or ")
}
fn near(f: &mut fmt::Formatter<'_>, before: &str, names: &[String]) -> fmt::Result {
    for (at, name) in names.iter().enumerate() {
        let start = if at > 0 { " or" } else { ". There is" };
        write!(f, "{start} {before}{name}")?;
    }
    Ok(())
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Command(None, _) => f.write_str("no command was given"),
            Self::Command(Some(name), names) => {
                write!(f, "there is no command {name:?}")?;
                near(f, "", names)
            }
            Self::Exact(name, keys) => {
                write!(
                    f,
                    "no operation has the exact key or alias {name:?}, so nothing was called"
                )?;
                near(f, "", keys)
            }
            Self::Unavailable(reason) => write!(f, "this command cannot be called here: {reason}"),
            Self::Unread(reason) => write!(
                f,
                "the input schema cannot be read, so give --input: {reason}"
            ),
            Self::Option(name, names) => {
                write!(f, "this command has no option {:?}", format!("--{name}"))?;
                near(f, "--", names)
            }
            Self::Stray {
                at,
                after_switch: true,
                ..
            } => write!(
                f,
                "word {at} after the command is not an option, and the option before it takes no \
                 separate value. A value that starts with a hyphen, and true or false, is \
                 attached: --name=value"
            ),
            Self::Stray { at, fits, .. } => {
                write!(f, "word {at} after the command is not an option")?;
                match fits {
                    Some(name) => write!(f, ". If it is the value of --{name}, use --{name}=value"),
                    None => f.write_str(", and a value comes after its option: --name=value"),
                }
            }
            Self::NoValue(name) => write!(
                f,
                "--{name} needs a value. One that starts with a hyphen is attached: \
                 --{name}=value"
            ),
            Self::Value(name, takes, kinds) => {
                write!(f, "the value of --{name} is not ")?;
                match takes {
                    Takes::Text | Takes::TextOrNumber => f.write_str("text that can be sent"),
                    Takes::Number | Takes::Boolean => f.write_str(&listed(kinds, "text")),
                    Takes::Json if kinds.len() == 6 => {
                        f.write_str("JSON, in which text has double quotes")
                    }
                    Takes::Json => {
                        write!(f, "JSON for {}", listed(kinds, "text in double quotes"))
                    }
                }
            }
            Self::Two {
                option,
                member,
                kinds,
                many,
            } => {
                let value = if *many { "[...]" } else { "..." };
                let mut others = kinds.clone();
                others.retain(|kind| *kind != JsonKind::String);
                let others = listed(&others, "");
                let above = option.rsplit_once('.').map_or("input", |(above, _)| above);
                let member = JsonValue::string(member).map(|name| name.text().into_owned());
                let member = member.unwrap_or_default();
                write!(
                    f,
                    "the value of --{option} can be read as text or as {others}. For the text, \
                     put double quotes inside the word: --{option} '\"...\"'. For {others}, use \
                     --{above} '{{{member}: {value}}}'"
                )
            }
            Self::Quotes(name) => write!(
                f,
                "the value of --{name} is text in double quotes, which needs none. Leave them \
                 out. If they are part of the text, use --{name} '\"\\\"...\\\"\"'"
            ),
            Self::Again(name) => write!(f, "--{name} takes one value and is given again"),
            Self::Overlap(outer, inner) => write!(
                f,
                "--{outer} already gives what --{inner} gives. Use one of them"
            ),
            Self::InputAlone(name) => write!(
                f,
                "--input gives the whole input, so it cannot be used with --{name}"
            ),
            Self::Missing(names) => write!(
                f,
                "missing --{}. --input gives an input without this check",
                names.join(", --")
            ),
            Self::Limit => f.write_str("the input is too large or too deeply nested"),
            Self::NoOption(name) => write!(
                f,
                "the required member {name:?} has no option. Give the option above it as JSON, \
                 or --input"
            ),
        }
    }
}
impl std::error::Error for Refusal {}
