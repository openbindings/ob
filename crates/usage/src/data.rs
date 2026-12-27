//! The data of a source and of a binding (US77-009, US77-014).
use crate::{
    Class, Framing, Refusal,
    command::{Command, Reading},
    value::name,
};
use openbindings::JsonRef;
use std::{borrow::Cow, collections::BTreeSet};

const NO_DOCUMENT: &str = "the source's data needs document, the text of a Usage file";

pub fn document(source: Option<JsonRef<'_>>) -> Result<String, Refusal> {
    let bad = |message: String| Refusal::new(Class::NotValid, message);
    let members = source.and_then(JsonRef::members);
    let mut document = None;
    for member in members.ok_or_else(|| bad(NO_DOCUMENT.into()))? {
        let name = name(member.name);
        if name == "location" {
            let message =
                "reading a Usage file from an address is not supported: put its text in document";
            return Err(Refusal::new(Class::Excluded, message));
        }
        if name == "document" {
            document = Some(member.value);
        } else if !name.starts_with("x-") {
            let message = "the source's data has a member this kind does not read";
            return Err(bad(format!("{message}: {name}")));
        }
    }
    let document = document.and_then(JsonRef::as_str);
    let document = document.ok_or_else(|| bad(NO_DOCUMENT.into()))?;
    Ok(document.into_owned())
}

/// How a member turns one value into another.
#[derive(Debug)]
pub enum Input<'a> {
    Same,
    Map(Vec<Place<'a>>),
    Expression(Cow<'a, str>),
}

/// Where a map puts a value, and which value.
#[derive(Debug)]
pub struct Place<'a> {
    pub at: At,
    pub slot: Slot<'a>,
}

#[derive(Debug)]
pub enum At {
    Flag(String),
    Arg(String),
    Stdin,
}

#[derive(Debug)]
pub enum Slot<'a> {
    /// A member of the input value.
    Member(Cow<'a, str>),
    Const(JsonRef<'a>),
}

/// Which exit statuses other than 0 are answers.
#[derive(Debug)]
pub enum Answers<'a> {
    None,
    These(Vec<u64>),
    Expression(Cow<'a, str>),
}

/// A binding's data, each member in the form it must have.
#[derive(Debug)]
pub struct Data<'a> {
    /// The command's names from the top down, none for the program itself.
    pub command: Vec<String>,
    pub format: Option<Cow<'a, str>>,
    pub stdin: Option<Framing>,
    pub stdout: Option<Framing>,
    pub input: Input<'a>,
    pub output: Option<Cow<'a, str>>,
    pub failure: Answers<'a>,
}

const INPUT: &str = "a map or a JSONata expression";

impl<'a> Data<'a> {
    pub fn read(data: Option<JsonRef<'a>>) -> Result<Self, Refusal> {
        let mut read = Self {
            command: Vec::new(),
            format: None,
            stdin: None,
            stdout: None,
            input: Input::Same,
            output: None,
            failure: Answers::None,
        };
        let Some(data) = data else {
            return Ok(read);
        };
        let Some(members) = data.members() else {
            let message = "the binding's data must be an object";
            return Err(Refusal {
                at: Some(String::new()),
                ..Refusal::new(Class::NotValid, message)
            });
        };
        for member in members {
            let name = name(member.name);
            read.take(&name, member.value).map_err(|refusal| {
                let key = name.replace('~', "~0").replace('/', "~1");
                Refusal {
                    at: Some(format!("/{key}")),
                    ..refusal
                }
            })?;
        }
        Ok(read)
    }

    /// Take one member of the binding's data.
    fn take(&mut self, name: &str, value: JsonRef<'a>) -> Result<(), Refusal> {
        let text = || value.as_str().ok_or(());
        match name {
            "command" => {
                let allowed =
                    "one or more command names, in a list or with single spaces between them";
                self.command = names(value).ok_or_else(|| must_be(name, allowed))?;
            }
            "format" => {
                let format = text().map_err(|()| must_be(name, "the name of an output"))?;
                self.format = Some(format);
            }
            "stdinFraming" => self.stdin = Some(framing(name, value)?),
            "stdoutFraming" => self.stdout = Some(framing(name, value)?),
            "input" if value.members().is_some() => self.input = Input::Map(map(value)?),
            "input" => self.input = Input::Expression(expression(name, value, INPUT)?),
            "output" if value.members().is_some() => {
                let message = "a map is not supported for output: use a JSONata expression";
                return Err(Refusal::new(Class::Excluded, message));
            }
            "output" => {
                self.output = Some(expression(name, value, "a JSONata expression")?);
            }
            "failure" => {
                let allowed = "a list of exit statuses above 0 or a JSONata expression";
                self.failure = match value.elements() {
                    None => Answers::Expression(expression(name, value, allowed)?),
                    Some(elements) => {
                        let statuses = elements.map(status).collect::<Option<Vec<_>>>();
                        Answers::These(statuses.ok_or_else(|| must_be(name, allowed))?)
                    }
                };
            }
            _ if name.starts_with("x-") => {}
            _ => return Err(unread(name)),
        }
        Ok(())
    }

    /// Check the places of a map against the command (US77-039).
    pub fn check_places(&self, command: &Command<'_>) -> Result<(), Refusal> {
        let Input::Map(places) = &self.input else {
            return Ok(());
        };
        for place in places {
            match &place.at {
                At::Flag(name) => command.flag(name).map(drop),
                At::Arg(name) => command.argument(name).map(drop),
                At::Stdin => Ok(()),
            }
            .map_err(|message| Refusal::new(Class::Unusable, message))?;
        }
        Ok(())
    }

    /// Refuse what cannot be said of an output that is used while the tool
    /// still runs.
    pub fn check_reading(&self, reading: &Reading<'_>) -> Result<(), Refusal> {
        match (reading.framing, &self.failure) {
            (Framing::Jsonl, Answers::Expression(_)) => {
                let message = "an expression is not supported for failure when the output is JSON Lines: use a list of exit statuses";
                Err(Refusal::new(Class::Excluded, message))
            }
            _ => Ok(()),
        }
    }

    /// The input members that a map names.
    pub fn placed(&self) -> Option<BTreeSet<&str>> {
        let Input::Map(places) = &self.input else {
            return None;
        };
        let names = places.iter().filter_map(|place| match &place.slot {
            Slot::Member(name) => Some(&**name),
            Slot::Const(_) => None,
        });
        Some(names.collect())
    }

    /// The input member that a map puts `at` a place, such as `flags.tag`.
    pub fn member(&self, at: &str) -> Option<&str> {
        let Input::Map(places) = &self.input else {
            return None;
        };
        let here = |place: &&Place<'_>| match &place.at {
            At::Flag(name) => at.strip_prefix("flags.") == Some(name),
            At::Arg(name) => at.strip_prefix("args.") == Some(name),
            At::Stdin => false,
        };
        match &places.iter().find(here)?.slot {
            Slot::Member(name) => Some(name),
            Slot::Const(_) => None,
        }
    }
}

/// The names of a command. Only a list can hold a name with a space.
fn names(value: JsonRef<'_>) -> Option<Vec<String>> {
    if let Some(elements) = value.elements() {
        let names = elements.map(|name| Some(name.as_str()?.into_owned()));
        let names: Vec<_> = names.collect::<Option<_>>()?;
        return (!names.is_empty()).then_some(names);
    }
    let text = value.as_str()?;
    let names: Vec<_> = text.split(' ').map(str::to_owned).collect();
    (!names.contains(&String::new())).then_some(names)
}

fn map(map: JsonRef<'_>) -> Result<Vec<Place<'_>>, Refusal> {
    let shape = || must_be("input", INPUT);
    let mut places = Vec::new();
    let mut rest = false;
    for group in map.members().into_iter().flatten() {
        let (name, value) = (name(group.name), group.value);
        let at = match &*name {
            "stdin" if value.as_str().as_deref() == Some("*") => {
                rest = true;
                continue;
            }
            "stdin" => {
                let slot = slot(value).ok_or_else(shape)?;
                places.push(Place {
                    at: At::Stdin,
                    slot,
                });
                continue;
            }
            "flags" => At::Flag,
            "args" => At::Arg,
            _ => return Err(unread(&format!("input.{name}"))),
        };
        for place in value.members().ok_or_else(shape)? {
            places.push(Place {
                at: at(self::name(place.name)),
                slot: slot(place.value).ok_or_else(shape)?,
            });
        }
    }
    // Only once the rest of the map is right: this form is left out, and not wrong.
    if rest {
        let message = "\"*\" is not supported for stdin: name one member of the input";
        return Err(Refusal::new(Class::Excluded, message));
    }
    Ok(places)
}

fn slot(value: JsonRef<'_>) -> Option<Slot<'_>> {
    if let Some(name) = value.as_str() {
        return Some(Slot::Member(name));
    }
    let constant = value.get("const")?;
    (value.len() == Some(1)).then_some(Slot::Const(constant))
}

fn framing(name: &str, value: JsonRef<'_>) -> Result<Framing, Refusal> {
    match value.as_str().as_deref() {
        Some("text") => Ok(Framing::Text),
        Some("json") => Ok(Framing::Json),
        Some("jsonl") if name == "stdoutFraming" => Ok(Framing::Jsonl),
        Some("jsonl") => {
            let message = format!("{name} cannot be jsonl: JSON Lines is not supported");
            Err(Refusal::new(Class::Excluded, message))
        }
        _ if name == "stdoutFraming" => Err(must_be(name, "text, json or jsonl")),
        _ => Err(must_be(name, "text or json")),
    }
}

fn expression<'a>(name: &str, value: JsonRef<'a>, allowed: &str) -> Result<Cow<'a, str>, Refusal> {
    use openbindings_jsonata::Error;
    let text = value.as_str().ok_or_else(|| must_be(name, allowed))?;
    openbindings_jsonata::check(&text).map_err(|error| match error {
        Error::Syntax => {
            let message = format!("{name} is not a JSONata expression: it cannot be read as one");
            Refusal::new(Class::NotValid, message)
        }
        error => Refusal::new(Class::NotSupported, format!("{name}: {error}")),
    })?;
    Ok(text)
}

/// A whole number from 1 up. One past every real status matches none.
fn status(value: JsonRef<'_>) -> Option<u64> {
    let number = value.as_number()?;
    let positive = !value.number_text()?.starts_with('-') && number.to_u64() != Some(0);
    (number.is_integer() && positive).then(|| number.to_u64().unwrap_or(u64::MAX))
}

fn must_be(name: &str, allowed: &str) -> Refusal {
    Refusal::new(Class::NotValid, format!("{name} must be {allowed}"))
}

fn unread(name: &str) -> Refusal {
    let message = "the binding's data has a member this kind does not read";
    Refusal::new(Class::NotValid, format!("{message}: {name}"))
}
