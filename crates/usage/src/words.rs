//! From an input value to the words and the standard input of the tool (US77-035
//! to US77-068).
use crate::{
    Binding, Class, Framing, Outline, Part, Refusal,
    command::Command,
    data::{At, Input, Slot},
    value::{is_unicode, kind, name},
};
use openbindings::{JsonRef, JsonValue};
use usage_plan::{Flag, FlagValue, Occurrence, PlanError, in_order};

type Words = Vec<String>;

/// The most bytes that counted flags add to one line, where a small number can ask for any
/// number of words. A Mac gives a program no more for all its words and variables together.
const COUNTED: usize = 1 << 20;

/// The native input (US77-035).
#[derive(Default)]
struct Native<'a> {
    flags: Vec<(String, JsonRef<'a>)>,
    args: Vec<(String, JsonRef<'a>)>,
    stdin: Option<JsonRef<'a>>,
}

impl Binding<'_> {
    /// Every delivery fills the same single-valued place.
    pub fn takes_at_most_one(&self) -> bool {
        let Input::Map(places) = &self.data.input else {
            return false;
        };
        places.iter().any(|p| {
            matches!(p.slot, Slot::Whole { .. })
                && match &p.at {
                    At::Stdin => self.data.stdin == Some(Framing::Json),
                    At::Arg(name) => self.command.argument(name).is_ok_and(|arg| !arg.var),
                    At::Flag(name) => self
                        .command
                        .flag(name)
                        .is_ok_and(|(flag, _)| !flag.var && !flag.count),
                }
        })
    }

    /// Check unconditional placements without manufacturing a sample input.
    /// Conditional flags on optional stdin are checked when stdin is supplied.
    pub(crate) fn check_fixed_values(&self) -> Result<(), Refusal> {
        let Input::Map(places) = &self.data.input else {
            return Ok(());
        };
        let required = places
            .iter()
            .any(|p| matches!(p.at, At::Stdin) && matches!(p.slot, Slot::Whole { required: true }));
        for place in places {
            let value = match &place.slot {
                Slot::Const(v) => *v,
                Slot::WithStdin(v) if required => *v,
                _ => continue,
            };
            let check = || -> Result<(), Refusal> {
                match &place.at {
                    At::Flag(name) => {
                        let (flag, _) = self.command.flag(name).map_err(Refusal::cannot)?;
                        typed(flag, name, value, "")?;
                    }
                    At::Arg(name) => {
                        let arg = self.command.argument(name).map_err(Refusal::cannot)?;
                        texts(name, value, arg.var, "")?;
                    }
                    At::Stdin => {
                        self.stdin(value)?;
                    }
                }
                Ok(())
            };
            check().map_err(|e| match e.class {
                Class::CannotBeSent => Refusal::new(Class::Unusable, e.message),
                _ => e,
            })?;
        }
        Ok(())
    }

    /// Build one command. A missing input still uses the absent-input mapping.
    pub(crate) fn compose(
        &self,
        inputs: &[JsonValue],
    ) -> Result<(Words, Option<Vec<u8>>), Refusal> {
        let mut all = Native::default();
        let mut bytes: Option<Vec<u8>> = None;
        for index in 0..inputs.len().max(1) {
            let next = self.contribution(inputs.get(index), index == 0, bytes.is_none())?;
            all.flags.extend(next.flags);
            all.args.extend(next.args);
            if let Some(stdin) = next.stdin {
                let part = self.stdin(stdin)?;
                match &mut bytes {
                    None => bytes = Some(part),
                    Some(_) if self.data.stdin == Some(Framing::Json) => {
                        return Err(Refusal::cannot(
                            "two contributions would supply two JSON texts to one stdin",
                        ));
                    }
                    Some(buffer) => {
                        buffer.try_reserve(part.len()).map_err(|_| {
                            Refusal::new(
                                Class::NotSupported,
                                "this host cannot hold the complete standard input",
                            )
                        })?;
                        buffer.extend_from_slice(&part);
                    }
                }
            }
        }
        let words = self.line(&all)?;
        Ok((words, bytes))
    }

    fn contribution<'v>(
        &'v self,
        input: Option<&'v JsonValue>,
        first: bool,
        no_stdin_yet: bool,
    ) -> Result<Native<'v>, Refusal> {
        if input.is_some_and(JsonValue::has_duplicate_names) {
            let message = "an object in the input has two members with one name";
            return Err(Refusal::cannot(message));
        }
        let native = match &self.data.input {
            Input::Same => native(input.map(JsonValue::view))?,
            Input::Map(places) => {
                if self.data.closed {
                    let allowed = self
                        .data
                        .placed()
                        .ok_or_else(|| Refusal::cannot("invalid closed map"))?;
                    let valid =
                        input
                            .and_then(|v| v.view().members())
                            .is_some_and(|mut entries| {
                                entries.all(|entry| {
                                    entry
                                        .name
                                        .as_str()
                                        .is_some_and(|key| allowed.contains(&*key))
                                })
                            });
                    if !valid {
                        let names = allowed.iter().copied().collect::<Vec<_>>().join(", ");
                        let advice = if names.len() <= 256
                            && names
                                .chars()
                                .all(|c| c.is_ascii_alphanumeric() || " ,_-".contains(c))
                        {
                            format!("Use only {names}.")
                        } else {
                            "Use only the named members of the input map.".to_owned()
                        };
                        return Err(Refusal::cannot(format!(
                            "expected a closed input object. {advice}"
                        )));
                    }
                }
                let pipe = no_stdin_yet
                    && input.is_some_and(|v| {
                        places.iter().any(|p| {
                            matches!(p.at, At::Stdin)
                                && match &p.slot {
                                    Slot::Member(key) => v.get(key).is_some(),
                                    Slot::Whole { .. } => true,
                                    _ => false,
                                }
                        })
                    });
                let members = |value: &JsonValue| value.view().members().is_some();
                if !input.is_none_or(members)
                    && places
                        .iter()
                        .any(|p| matches!(p.slot, Slot::Member(_) | Slot::Nonempty(_)))
                {
                    let message =
                        "the input value must be an object, because the map reads a member";
                    return Err(Refusal::cannot(message));
                }
                // Members that the map does not name are the caller's own affair (US77-038).
                let mut native = Native::default();
                for place in places {
                    let value = match &place.slot {
                        Slot::Const(value) => first.then_some(*value),
                        Slot::WithStdin(value) => pipe.then_some(*value),
                        Slot::Whole { required: true } if input.is_none() => {
                            return Err(Refusal::cannot("this command needs an input"));
                        }
                        Slot::Whole { .. } => input.map(JsonValue::view),
                        Slot::Member(name) => input.and_then(|value| value.get(name)),
                        Slot::Nonempty(name) => {
                            let item = input.and_then(|v| v.get(name));
                            if item.is_some_and(|v| {
                                v.elements().is_some_and(|mut e| e.next().is_none())
                            }) {
                                return Err(Refusal::cannot(
                                    "an explicit selection must contain at least one item",
                                ));
                            }
                            item
                        }
                    };
                    let Some(value) = value else { continue };
                    match &place.at {
                        At::Flag(name) => native.flags.push((name.clone(), value)),
                        At::Arg(name) => native.args.push((name.clone(), value)),
                        At::Stdin => native.stdin = Some(value),
                    }
                }
                native
            }
        };
        Ok(native)
    }

    // A dynamic stdin alone cannot change the option separators or argument
    // terminators. Use the command planner even for required whole stdin,
    // without inventing a delivered value. Conditional flags remain dynamic.
    fn fixed_outline(&self) -> Option<Outline> {
        let Input::Map(places) = &self.data.input else {
            return None;
        };
        let mut native = Native::default();
        let mut stdin = None;
        for place in places {
            match (&place.at, &place.slot) {
                (At::Flag(name), Slot::Const(v)) => native.flags.push((name.clone(), *v)),
                (At::Arg(name), Slot::Const(v)) => native.args.push((name.clone(), *v)),
                (At::Stdin, Slot::Member(name)) => stdin = Some(Part::Member(name.to_string())),
                (At::Stdin, Slot::Whole { .. }) => stdin = Some(Part::Input),
                (At::Stdin, Slot::Const(v)) => {
                    stdin = Some(Part::Fixed(String::from_utf8(self.stdin(*v).ok()?).ok()?))
                }
                _ => return None,
            }
        }
        let words = self
            .line(&native)
            .ok()?
            .into_iter()
            .map(Part::Fixed)
            .collect();
        Some(Outline { words, stdin })
    }

    /// Show the actual words for a fixed map. A dynamic outline describes
    /// sources of words in order. Its separators and repetitions can depend
    /// on the supplied values. A fixed value no run can have is left out.
    pub fn outline(&self) -> Outline {
        if let Some(outline) = self.fixed_outline() {
            return outline;
        }
        let command = &self.command;
        let fixed = |words: Result<Words, _>| -> Vec<_> {
            let words = words.unwrap_or_default().into_iter();
            words.map(Part::Fixed).collect()
        };
        let mut room = COUNTED;
        let asks = self.reading.asks.iter();
        let mut flags: Vec<_> = asks
            .map(|(flag, value)| {
                let words = written(command, flag, "", value.view(), "", &mut room);
                (*flag, command.last(), fixed(words))
            })
            .collect();
        let (mut args, mut stdin, mut rest) = (Vec::new(), None, None);
        let places = match &self.data.input {
            Input::Map(places) => &places[..],
            Input::Same => {
                rest = Some(Part::Input);
                &[]
            }
        };
        let member = |name: &str| Part::Member(name.to_owned());
        for place in places {
            match (&place.at, &place.slot) {
                (At::Flag(name), slot) => {
                    let Ok((flag, level)) = command.flag(name) else {
                        continue;
                    };
                    let words = match slot {
                        Slot::Const(value) => {
                            fixed(written(command, flag, "", *value, "", &mut room))
                        }
                        Slot::Whole { .. } => vec![Part::WholeFlag(name.clone())],
                        Slot::WithStdin(value) => written(command, flag, "", *value, "", &mut room)
                            .unwrap_or_default()
                            .into_iter()
                            .map(Part::WithStdin)
                            .collect(),
                        Slot::Member(key) | Slot::Nonempty(key) => vec![Part::Flag {
                            flag: name.clone(),
                            member: key.to_string(),
                        }],
                    };
                    flags.push((flag, level, words));
                }
                (At::Arg(name), slot) => {
                    let Ok(arg) = command.argument(name) else {
                        continue;
                    };
                    let words = match slot {
                        Slot::Const(value) => fixed(texts("", *value, arg.var, "")),
                        Slot::Member(name) | Slot::Nonempty(name) => vec![member(name)],
                        Slot::Whole { .. } => vec![Part::Input],
                        Slot::WithStdin(_) => unreachable!("only flags can accompany stdin"),
                    };
                    args.push((arg, words));
                }
                (At::Stdin, Slot::Whole { .. }) => stdin = Some(Part::Input),
                (At::Stdin, Slot::WithStdin(_) | Slot::Nonempty(_)) => {
                    unreachable!("invalid stdin slot")
                }
                (At::Stdin, Slot::Member(name)) => stdin = Some(member(name)),
                (At::Stdin, Slot::Const(value)) => {
                    let text = self.stdin(*value).unwrap_or_default();
                    let text = String::from_utf8_lossy(&text).into_owned();
                    stdin = Some(Part::Fixed(text));
                }
            }
        }
        let mut words = Vec::new();
        for (level, command) in command.chain().iter().enumerate() {
            words.extend(command.path.last().cloned().map(Part::Fixed));
            for flag in in_order(&command.flags) {
                let given = flags.iter().filter(|(_, at, _)| *at == level);
                let given = given.filter(|(given, ..)| std::ptr::eq(*given, flag));
                words.extend(given.flat_map(|(.., words)| words.iter().cloned()));
            }
        }
        for arg in &command.me().args {
            let given = args.iter().filter(|(given, _)| std::ptr::eq(*given, arg));
            words.extend(given.flat_map(|(_, words)| words.iter().cloned()));
        }
        words.extend(rest.clone());
        Outline {
            words,
            stdin: stdin.or(rest),
        }
    }

    /// What follows "needs args.title" where the binding shows which member of
    /// the caller's input gives it.
    fn whence(&self, at: &str) -> String {
        let member = self.data.member(at);
        member.map_or_else(String::new, |member| {
            format!(", which the binding takes from the input's member {member}")
        })
    }

    /// The bytes of standard input (US77-066).
    fn stdin(&self, value: JsonRef<'_>) -> Result<Vec<u8>, Refusal> {
        if !is_unicode(value) {
            return Err(Refusal::cannot("stdin is not valid Unicode text"));
        }
        if self.data.stdin == Some(Framing::Json) {
            return Ok(value.text().into_owned().into_bytes());
        }
        let text = value.as_str().ok_or_else(|| {
            let kind = kind(value);
            Refusal::cannot(format!(
                "supply text for every stdin contribution (this value is {kind})"
            ))
        })?;
        Ok(text.into_owned().into_bytes())
    }

    /// The words after the program's name, in order (US77-058).
    fn line(&self, native: &Native<'_>) -> Result<Words, Refusal> {
        let command = &self.command;

        let mut values: Vec<Occurrence<'_>> = Vec::new();
        // The binding controls the output. The native planner knows only which
        // flag to set, never how an operation chose it.
        let mut flags = Vec::new();
        for (name, value) in &native.flags {
            let (flag, _) = command.flag(name).map_err(Refusal::cannot)?;
            if command.selects(flag) {
                return Err(Refusal::cannot(format!(
                    "flags.{name} chooses the output: use the binding's format instead"
                )));
            }
            flags.push((flag, *value));
        }
        flags.extend(
            self.reading
                .asks
                .iter()
                .map(|(flag, value)| (*flag, value.view())),
        );
        let mut by_flag = std::collections::BTreeMap::<_, usize>::new();
        for (flag, value) in flags {
            let at = format!("flags.{}", flag.name);
            let value = typed(flag, &at, value, "")?;
            // Collect only text repetitions declared by the command. A flag
            // selected by the binding's output format occurs once per command.
            if let Some(&index) = by_flag.get(&std::ptr::from_ref(flag)) {
                if flag.count
                    && let Occurrence::Declared(_, FlagValue::Count(prior)) = &mut values[index]
                    && let FlagValue::Count(n) = &value
                {
                    // A saturated total always exceeds the native planner's byte cap.
                    *prior = prior.saturating_add(*n);
                    continue;
                }
                if flag.var
                    && let Occurrence::Declared(_, FlagValue::Values(prev)) = &mut values[index]
                    && let FlagValue::Values(more) = value
                {
                    prev.extend(more);
                    continue;
                }
                return Err(Refusal::cannot(format!(
                    "{at} cannot take two settings in one command"
                )));
            }
            by_flag.insert(std::ptr::from_ref(flag), values.len());
            values.push(Occurrence::Declared(flag, value));
        }
        let mut by_arg = std::collections::BTreeMap::<&String, usize>::new();
        for (name, value) in &native.args {
            let arg = command.argument(name).map_err(Refusal::cannot)?;
            if let Some(refusal) = &arg.refusal {
                return Err(refusal.clone().into());
            }
            let at = format!("args.{name}");
            let words = texts(&at, *value, arg.var, "")?;
            if let Some(&index) = by_arg.get(name) {
                if arg.var
                    && let Occurrence::Argument(_, previous) = &mut values[index]
                {
                    previous.extend(words);
                    continue;
                }
                return Err(Refusal::cannot(format!(
                    "{at} takes one argument, and two were supplied"
                )));
            }
            by_arg.insert(name, values.len());
            values.push(Occurrence::Argument(name, words));
        }
        command.plan(values, COUNTED).map_err(|why| match why {
            PlanError::Missing { name, message } => {
                Refusal::cannot(format!("{message}{}", self.whence(&name)))
            }
            other => other.into(),
        })
    }
}

impl From<PlanError> for Refusal {
    fn from(error: PlanError) -> Self {
        match error {
            PlanError::Unsupported(message) => Self::new(Class::Excluded, message),
            PlanError::Ambiguous(message) => Self::new(Class::NotSupported, message),
            PlanError::UnknownSetting(at) => Self::cannot(format!(
                "{at} cannot be switched off: a setting this kind cannot read can switch it on, and the file gives no way to say off"
            )),
            PlanError::Invalid(message) | PlanError::Missing { message, .. } => {
                Self::cannot(message)
            }
        }
    }
}

fn native(value: Option<JsonRef<'_>>) -> Result<Native<'_>, Refusal> {
    let mut native = Native::default();
    let Some(value) = value else {
        return Ok(native);
    };
    let shape = || Refusal::cannot("input must give an object with flags, args or stdin");
    let mut other = None;
    for member in value.members().ok_or_else(shape)? {
        let group = name(member.name);
        let into = match &*group {
            "flags" => &mut native.flags,
            "args" => &mut native.args,
            "stdin" => {
                native.stdin = Some(member.value);
                continue;
            }
            _ => {
                other.get_or_insert(group);
                continue;
            }
        };
        let places = member.value.members().ok_or_else(shape)?;
        into.extend(places.map(|place| (name(place.name), place.value)));
    }
    match other {
        None => Ok(native),
        Some(group) => Err(Refusal::cannot(format!(
            "input gave {group}: only flags, args and stdin are read"
        ))),
    }
}

/// The words of one flag, none if it is not given (US77-045, US77-047, US77-059).
/// `room` is what is left of [`COUNTED`].
pub fn written(
    command: &Command<'_>,
    flag: &Flag,
    at: &str,
    value: JsonRef<'_>,
    way_out: &str,
    room: &mut usize,
) -> Result<Words, Refusal> {
    let value = typed(flag, at, value, way_out)?;
    Ok(command.flag_words(flag, value, room)?)
}

fn typed(flag: &Flag, at: &str, value: JsonRef<'_>, way_out: &str) -> Result<FlagValue, Refusal> {
    if let Some(refusal) = &flag.refusal {
        return Err(refusal.clone().into());
    }
    if flag.count {
        return times(at, value).map(FlagValue::Count);
    }
    if flag.arg.is_some() {
        return texts(at, value, flag.var, way_out).map(FlagValue::Values);
    }
    match (value.as_bool(), kind(value)) {
        (Some(b), _) => Ok(FlagValue::Switch(b)),
        (None, "null") => Err(null(at)),
        (None, _) => Err(Refusal::cannot(format!(
            "{at} is a switch: it must be true or false"
        ))),
    }
}

/// How often a value says that a flag is given (US77-045), or the most there is for a
/// larger number.
fn times(at: &str, value: JsonRef<'_>) -> Result<usize, Refusal> {
    if kind(value) == "null" {
        return Err(null(at));
    }
    let whole = value.as_number().filter(|number| number.is_integer());
    // Its text, so that a small token such as 1e1000000000 stays small, and -0 is 0.
    let small = whole.and_then(|number| number.canonical_text(20)?.parse().ok());
    let below = value
        .number_text()
        .is_some_and(|text| text.starts_with('-'));
    match (whole, small) {
        (_, Some(times)) => Ok(times),
        (Some(_), None) if !below => Ok(usize::MAX),
        _ => Err(Refusal::cannot(format!(
            "{at} counts how often the flag is given: it must be a whole number from 0 up"
        ))),
    }
}

/// The texts of a value that takes one, or several if `many` (US77-045, US77-051).
/// `way_out` follows the refusal of a number, true or false.
fn texts(at: &str, value: JsonRef<'_>, many: bool, way_out: &str) -> Result<Words, Refusal> {
    let one = |value: JsonRef<'_>, way_out: &str| {
        let kind = kind(value);
        let why = match value.as_str() {
            Some(text) => return Ok(text.into_owned()),
            None if kind == "null" => return Err(null(at)),
            None if kind == "text" => format!("{at} is not valid Unicode text"),
            None if value.as_bool().is_some() || value.as_number().is_some() => {
                format!("{at} must be text, and it is {kind}{way_out}")
            }
            None => format!("{at} must be text, and it is {kind}"),
        };
        Err(Refusal::cannot(why))
    };
    let texts: Words = match value.elements() {
        None => vec![one(value, way_out)?],
        Some(_) if !many => {
            let message = format!("{at} takes one value, and it is a list");
            return Err(Refusal::cannot(message));
        }
        Some(elements) => elements
            .map(|one_of| one(one_of, ""))
            .collect::<Result<_, _>>()?,
    };
    Ok(texts)
}

fn null(at: &str) -> Refusal {
    Refusal::cannot(format!("{at} is null: leave it out instead"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_forwarding_and_presence() {
        let cli = crate::read(br#"bin "post"; flag "--input <value>"; flag "--exact""#).unwrap();
        let data = JsonValue::parse(r#"{"stdinFraming":"json","input":{"flags":{"exact":{"const":true},"input":{"withStdin":"-"}},"stdin":{"whole":true}}}"#).unwrap();
        let binding = Binding::new(&cli, Some(data.view())).unwrap();
        let (words, stdin) = binding.compose(&[]).unwrap();
        assert_eq!(words, ["--exact"]);
        assert!(stdin.is_none());
        for value in ["null", "false", "[]", "1e400", r#"{"id":9007199254740993}"#] {
            let input = JsonValue::parse(value).unwrap();
            let (words, stdin) = binding.compose(std::slice::from_ref(&input)).unwrap();
            assert!(words.iter().any(|word| word == "--input"));
            assert_eq!(stdin.unwrap(), value.as_bytes());
            assert!(binding.compose(&[input.clone(), input]).is_err());
        }
    }

    #[test]
    fn a_refused_value_names_the_member_and_the_way_out() {
        let file = r#"bin "tally"; cmd "add" { flag "--by <by>"; flag "--at <at>" required=#true; arg "<name>" }"#;
        let cli = usage_plan::read(file.as_bytes()).unwrap();
        let said = |binding: &str, input: &str| {
            let binding = JsonValue::parse(binding).unwrap();
            let binding = Binding::new(&cli, Some(binding.view())).unwrap();
            let input = JsonValue::parse(input).unwrap();
            binding
                .compose(std::slice::from_ref(&input))
                .unwrap_err()
                .message
        };
        let map = r#"{"command": "add", "input": {"flags": {"by": "how many", "at": "when"}, "args": {"name": "who"}}}"#;
        for (binding, input, message) in [
            (
                map,
                r#"{"how many": 3, "when": "now", "who": "a"}"#,
                "flags.by must be text, and it is a number",
            ),
            (
                map,
                r#"{"when": "now", "who": true}"#,
                "args.name must be text, and it is true or false",
            ),
            (
                map,
                r#"{"who": "a"}"#,
                "tally add needs flags.at, which the binding takes from the input's member when",
            ),
            (
                map,
                r#"{"when": "now"}"#,
                "tally add needs args.name, which the binding takes from the input's member who",
            ),
            (
                map,
                r#"{"when": {}, "who": "a"}"#,
                "flags.at must be text, and it is an object",
            ),
            (
                r#"{"command": "add"}"#,
                r#"{"flags": {"by": 3}}"#,
                "flags.by must be text, and it is a number",
            ),
        ] {
            assert_eq!(said(binding, input), message, "{input}");
        }
    }
    #[test]
    fn legacy_programs_are_not_reinterpreted() {
        let cli = crate::read(br#"bin "post""#).unwrap();
        for part in ["input", "output", "failure"] {
            let text = format!(r#"{{"{part}":"$$"}}"#);
            let data = JsonValue::parse(&text).unwrap();
            assert!(Binding::new(&cli, Some(data.view())).is_err());
        }
    }
}
