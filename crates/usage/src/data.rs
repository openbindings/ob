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
    Nonempty(Cow<'a, str>),
    Const(JsonRef<'a>),
    Whole {
        required: bool,
    },
    /// A flag accompanying named or whole stdin, once even for several text inputs.
    WithStdin(JsonRef<'a>),
}

/// A fixed location in decoded stdout, optionally paired with the terminal exit.
#[derive(Debug, Default)]
pub struct Output<'a> {
    pub pointer: Option<Cow<'a, str>>,
    pub receipt: bool,
    pub omit_empty_text: bool,
}

/// Which exit statuses other than 0 are answers.
#[derive(Debug)]
pub enum Answers {
    None,
    These(Vec<u64>),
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
    pub closed: bool,
    pub output: Output<'a>,
    pub failure: Answers,
}

const INPUT: &str = "a native placement map";

impl<'a> Data<'a> {
    pub fn read(data: Option<JsonRef<'a>>) -> Result<Self, Refusal> {
        let mut read = Self {
            command: Vec::new(),
            format: None,
            stdin: None,
            stdout: None,
            input: Input::Same,
            closed: false,
            output: Output::default(),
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
            "input" | "output" | "failure" if value.as_str().is_some() => {
                return Err(must_be(
                    name,
                    "a native declaration. Embedded programs are retired",
                ));
            }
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
            "input" => {
                self.input = Input::Map(map(value)?);
                self.closed = value.get("closed").is_some();
            }
            "output" => self.output = output(value)?,
            "failure" => {
                let statuses = value.elements().and_then(|xs| xs.map(status).collect());
                self.failure = Answers::These(
                    statuses.ok_or_else(|| must_be(name, "a list of positive exit codes"))?,
                );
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
        if self.output.omit_empty_text && reading.framing != Framing::Text {
            return Err(Refusal::new(
                Class::Unusable,
                "only text output has an empty text framing option",
            ));
        }
        if reading.framing == Framing::Text
            && self
                .output
                .pointer
                .as_deref()
                .is_some_and(|p| !p.is_empty())
        {
            return Err(Refusal::new(
                Class::Unusable,
                "text stdout has no children. Select the root or omit the pointer",
            ));
        }
        if reading.framing == Framing::Jsonl && self.output.receipt {
            return Err(Refusal::new(
                Class::Unusable,
                "a live line has no terminal exit status",
            ));
        }
        Ok(())
    }

    /// The input members that a map names.
    pub fn placed(&self) -> Option<BTreeSet<&str>> {
        let Input::Map(places) = &self.input else {
            return None;
        };
        if places.iter().any(|p| matches!(p.slot, Slot::Whole { .. })) {
            return None;
        }
        let names = places.iter().filter_map(|place| match &place.slot {
            Slot::Member(name) | Slot::Nonempty(name) => Some(&**name),
            _ => None,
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
            At::Stdin => at == "stdin",
        };
        match &places.iter().find(here)?.slot {
            Slot::Member(name) | Slot::Nonempty(name) => Some(name),
            _ => None,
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
    if map.members().is_none() {
        return Err(shape());
    }
    let mut places = Vec::new();
    let mut rest = false;
    for group in map.members().into_iter().flatten() {
        let (name, value) = (name(group.name), group.value);
        let at = match &*name {
            "closed" if value.as_bool() == Some(true) => continue,
            "stdin" if value.as_str().as_deref() == Some("*") => {
                rest = true;
                continue;
            }
            "stdin" => {
                let slot = slot(value).ok_or_else(shape)?;
                if matches!(slot, Slot::Nonempty(_)) {
                    return Err(shape());
                }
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
    let pipe = places.iter().any(|p| {
        matches!(p.at, At::Stdin) && matches!(p.slot, Slot::Whole { .. } | Slot::Member(_))
    });
    if map.get("closed").is_some()
        && (!places
            .iter()
            .any(|p| matches!(p.slot, Slot::Member(_) | Slot::Nonempty(_)))
            || places.iter().any(|p| matches!(p.slot, Slot::Whole { .. })))
    {
        return Err(must_be(
            "closed",
            "a closed map with named places and no whole place",
        ));
    }
    for place in &places {
        if matches!(place.slot, Slot::WithStdin(_)) && (!pipe || !matches!(place.at, At::Flag(_))) {
            return Err(must_be(
                "withStdin",
                "a flag accompanying named or whole stdin",
            ));
        }
    }
    Ok(places)
}

fn slot(value: JsonRef<'_>) -> Option<Slot<'_>> {
    if let Some(name) = value.as_str() {
        return Some(Slot::Member(name));
    }
    if value.get("whole").and_then(JsonRef::as_bool) == Some(true) {
        let required = value.get("required");
        if value.len()? != 1 + usize::from(required.is_some()) {
            return None;
        }
        return Some(Slot::Whole {
            required: match required {
                Some(v) => v.as_bool()?,
                None => false,
            },
        });
    }
    if value.get("nonempty").and_then(JsonRef::as_bool) == Some(true) && value.len() == Some(2) {
        return Some(Slot::Nonempty(value.get("member")?.as_str()?));
    }
    if let Some(v) = value.get("withStdin") {
        return (value.len() == Some(1)).then_some(Slot::WithStdin(v));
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

fn output(value: JsonRef<'_>) -> Result<Output<'_>, Refusal> {
    let bad = || {
        must_be(
            "output",
            "a receipt or a single JSON Pointer on decoded stdout",
        )
    };
    if value.len() == Some(1) && value.get("omitEmptyText").and_then(JsonRef::as_bool) == Some(true)
    {
        return Ok(Output {
            omit_empty_text: true,
            ..Output::default()
        });
    }
    let mut result = Output::default();
    for entry in value.members().ok_or_else(bad)? {
        match name(entry.name).as_str() {
            "receipt" if entry.value.as_bool() == Some(true) => result.receipt = true,
            "pointer" => {
                let pointer = entry.value.as_str().ok_or_else(bad)?;
                if !pointer.is_empty() && !pointer.starts_with('/') {
                    return Err(bad());
                }
                let mut bytes = pointer.bytes();
                while let Some(b) = bytes.next() {
                    if b == b'~' && !matches!(bytes.next(), Some(b'0' | b'1')) {
                        return Err(bad());
                    }
                }
                result.pointer = Some(pointer);
            }
            _ => return Err(bad()),
        }
    }
    if !result.receipt && result.pointer.is_none() {
        return Err(bad());
    }
    Ok(result)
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
