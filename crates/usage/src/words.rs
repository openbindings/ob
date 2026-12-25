//! From an input value to the words and the standard input of the tool (US77-035
//! to US77-068).
use crate::{
    Binding, Class, Framing, Outline, Part, Refusal,
    command::{Command, spelling, spellings},
    data::{At, Input, Slot},
    value::{failed, is_unicode, kind, name},
};
use ob_usage_reader::{Arg, DoubleDash, Flag};
use openbindings::{JsonRef, JsonValue};

type Words = Vec<String>;

/// The native input (US77-035).
#[derive(Default)]
struct Native<'a> {
    flags: Vec<(String, JsonRef<'a>)>,
    args: Vec<(String, JsonRef<'a>)>,
    stdin: Option<JsonRef<'a>>,
}

impl Binding<'_> {
    pub(crate) fn words(
        &self,
        input: Option<&JsonValue>,
    ) -> Result<(Words, Option<Vec<u8>>), Refusal> {
        if input.is_some_and(JsonValue::has_duplicate_names) {
            let message = "an object in the input has two members with one name";
            return Err(Refusal::cannot(message));
        }
        let made;
        let native = match &self.data.input {
            Input::Same => native(input.map(JsonValue::view))?,
            Input::Map(places) => {
                let members = |value: &JsonValue| value.view().members().is_some();
                if !input.is_none_or(members) {
                    let message = "the input value must be an object, because input is a map";
                    return Err(Refusal::cannot(message));
                }
                // Members that the map does not name are the caller's own affair (US77-038).
                let mut native = Native::default();
                for place in places {
                    let value = match &place.slot {
                        Slot::Const(value) => Some(*value),
                        Slot::Member(name) => input.and_then(|value| value.get(name)),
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
            Input::Expression(text) => {
                made = openbindings_jsonata::evaluate(text, input, &[]).map_err(|error| {
                    let class = match error {
                        openbindings_jsonata::Error::Failed => Class::CannotBeSent,
                        _ => Class::NotSupported,
                    };
                    Refusal::new(class, failed("input", text, input, &error))
                })?;
                native(made.as_ref().map(JsonValue::view))?
            }
        };
        let words = self.line(&native)?;
        let stdin = native.stdin.map(|value| self.stdin(value)).transpose()?;
        Ok((words, stdin))
    }

    /// What every run has, and where a run has something of its input. The words are
    /// in the order of a run, but `--` is not among them. A fixed value that no run
    /// can have is left out: every call with it is refused.
    pub fn outline(&self) -> Outline {
        let command = &self.command;
        let fixed = |words: Result<Words, _>| -> Vec<_> {
            let words = words.unwrap_or_default().into_iter();
            words.map(Part::Fixed).collect()
        };
        let asks = self.reading.asks.iter();
        let mut flags: Vec<_> = asks
            .map(|(flag, value)| {
                let words = written(command, flag, "", value.view(), "");
                (*flag, command.last(), fixed(words))
            })
            .collect();
        let (mut args, mut stdin, mut rest) = (Vec::new(), None, None);
        let places = match &self.data.input {
            Input::Map(places) => &places[..],
            Input::Expression(text) => {
                rest = Some(Part::Expression(text.clone().into_owned()));
                &[]
            }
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
                        Slot::Const(value) => fixed(written(command, flag, "", *value, "")),
                        Slot::Member(name) => vec![Part::Fixed(spelling(flag)), member(name)],
                    };
                    flags.push((flag, level, words));
                }
                (At::Arg(name), slot) => {
                    let Ok(arg) = command.argument(name) else {
                        continue;
                    };
                    let words = match slot {
                        Slot::Const(value) => fixed(texts("", *value, arg.var, None, "")),
                        Slot::Member(name) => vec![member(name)],
                    };
                    args.push((arg, words));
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
        for (level, command) in command.chain.iter().enumerate() {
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

    /// How the binding can make text of the number that it puts `at` a place.
    fn way_out(&self, at: &str) -> String {
        match &self.data.input {
            Input::Same => String::new(),
            Input::Expression(_) => ": $string in the binding's input makes it text".into(),
            Input::Map(_) => {
                let member = self.data.member(at).and_then(in_expression);
                member.map_or_else(String::new, |member| {
                    format!(
                        ": with an expression for input, the binding can give $string({member})"
                    )
                })
            }
        }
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
            let hint = "set stdinFraming to json to send JSON";
            Refusal::cannot(format!("stdin must be text, and it is {kind}: {hint}"))
        })?;
        Ok(text.into_owned().into_bytes())
    }

    /// The words after the program's name, in order (US77-058).
    fn line(&self, native: &Native<'_>) -> Result<Words, Refusal> {
        let command = &self.command;
        let (me, last, said) = (command.me(), command.last(), command.said());
        let cannot = |message| Err(Refusal::cannot(message));

        let mut placed = Vec::new();
        for (name, value) in &native.flags {
            let (flag, level) = command.flag(name).map_err(Refusal::cannot)?;
            if command.selects(flag) {
                return cannot(format!(
                    "flags.{name} chooses the output: use the binding's format instead"
                ));
            }
            placed.push((flag, level, *value));
        }
        for (flag, value) in &self.reading.asks {
            placed.push((flag, last, value.view()));
        }
        let mut given: Vec<Given<'_>> = Vec::new();
        for (flag, level, value) in placed {
            let at = format!("flags.{}", flag.name);
            if let Some(unclear) = &flag.unclear {
                return cannot(format!("{unclear}, and it could change what {said} means"));
            }
            let words = written(command, flag, &at, value, &self.way_out(&at))?;
            let Some(first) = words.first() else {
                continue;
            };
            let above = command.chain[level];
            if level < last && above.args_conflicts_with_subcommands {
                let program = std::slice::from_ref(&command.cli.bin);
                let above = [program, &above.path].concat().join(" ");
                return cannot(format!(
                    "{at} cannot be given here: {above} does not take it together with a command of its own"
                ));
            }
            // The flag that the tool takes this word for (US77-064).
            let meant = above.flags.iter().find(|flag| means(first, flag));
            if let Some(meant) = meant.filter(|meant| !std::ptr::eq(*meant, flag)) {
                return cannot(format!(
                    "{at} cannot be given here: in {said}, {} means {}",
                    spelling(flag),
                    meant.name
                ));
            }
            given.push(Given {
                flag,
                level,
                at,
                words,
            });
        }
        for one in &given {
            for other in &given {
                let mut replaced = one.flag.overrides.iter();
                if !std::ptr::eq(one.flag, other.flag)
                    && replaced.any(|text| spellings(other.flag).any(|spelling| spelling == *text))
                {
                    return cannot(format!(
                        "{} and {} override each other: give only one",
                        one.at, other.at
                    ));
                }
            }
        }
        let is_given = |flag: &Flag| given.iter().any(|given| std::ptr::eq(given.flag, flag));
        // Such a flag stands alone, so nothing else is needed (US77-049).
        let alone = (given.iter()).any(|given| given.flag.exclusive || given.flag.action);
        // The flags of a command start with its own.
        let inherited = |flag: &&Flag| {
            let above = command.chain[..last].iter().flat_map(|c| &c.flags);
            flag.global
                && above
                    .filter(|above| above.global)
                    .any(|above| above == *flag)
        };
        for flag in me.flags.iter().filter(|flag| !inherited(flag)) {
            let supplied = command.other_source(flag, None).is_some();
            if flag.required && !alone && !supplied && !is_given(flag) {
                let at = format!("flags.{}", flag.name);
                return cannot(format!("{said} needs {at}{}", self.whence(&at)));
            }
        }
        let args = self.args(&native.args, alone)?;

        let mut line = Vec::new();
        for (level, command) in command.chain.iter().enumerate() {
            line.extend(command.path.last().cloned());
            for flag in in_order(&command.flags) {
                let given = given.iter().filter(|given| given.level == level);
                for given in given.filter(|given| std::ptr::eq(given.flag, flag)) {
                    line.extend_from_slice(&given.words);
                }
            }
        }
        line.extend(args);
        // Usage finds the called command first, so its word counts before the command's name too.
        if let Some(word) = me.restart_token.as_ref().filter(|word| line.contains(word)) {
            return cannot(format!(
                "a value is {word}, the word that starts the arguments again"
            ));
        }
        Ok(line)
    }

    /// The words of the arguments, with `--` where it belongs (US77-060 to
    /// US77-063), or why one would not land where it was given (US77-064).
    fn args(&self, native: &[(String, JsonRef<'_>)], alone: bool) -> Result<Words, Refusal> {
        let command = &self.command;
        let (me, said) = (command.me(), command.said());
        let cannot = |message| Err(Refusal::cannot(message));

        let mut got: Vec<(&Arg, Words)> = Vec::new();
        for (name, value) in native {
            let (arg, at) = (
                command.argument(name).map_err(Refusal::cannot)?,
                format!("args.{name}"),
            );
            if let Some(refusal) = &arg.refusal {
                return Err(refusal.clone().into());
            }
            if me.external_subcommand {
                let message = format!(
                    "{at} could be the name of another program that {said} runs: external_subcommand is not supported with an argument"
                );
                return Err(Refusal::new(Class::Excluded, message));
            }
            let split = arg.delimiter.filter(|_| !me.dont_delimit_trailing_values);
            let words = texts(&at, *value, arg.var, split, &self.way_out(&at))?;
            if let Some(end) = arg
                .value_terminator
                .as_ref()
                .filter(|end| words.contains(end))
            {
                return cannot(format!("{at} contains the word {end}, which ends the list"));
            }
            if let Some(most) = arg.var_max.filter(|most| words.len() > *most) {
                return cannot(format!(
                    "{at} takes at most {most} values, and it has {}",
                    words.len()
                ));
            }
            if !words.is_empty() {
                got.push((arg, words));
            }
        }
        let words_of = |arg: &Arg| {
            let mut got = got.iter();
            got.find(|(given, _)| std::ptr::eq(*given, arg))
                .map(|(_, words)| words)
        };
        let mine: Vec<_> = me.args.iter().filter(|arg| arg.sigil.is_none()).collect();
        for (i, arg) in mine.iter().enumerate() {
            let left_out = !got.is_empty() && words_of(arg).is_none();
            if left_out && me.allow_missing_positional && mine[i..].iter().any(|a| a.required) {
                let message = format!(
                    "{said} can skip an argument, and this call leaves out args.{}: allow_missing_positional is not supported",
                    arg.name
                );
                return Err(Refusal::new(Class::Excluded, message));
            }
        }
        for arg in &mine {
            let supplied = !arg.default.is_empty() || !arg.env.is_empty();
            if arg.required && !alone && !supplied && words_of(arg).is_none() {
                let at = format!("args.{}", arg.name);
                return cannot(format!("{said} needs {at}{}", self.whence(&at)));
            }
        }

        // Go through the arguments as Usage does.
        let marked: Vec<_> = (mine.iter())
            .filter(|arg| arg.double_dash == DoubleDash::Required)
            .collect();
        // `--` goes before this one.
        let jump = marked.iter().find(|arg| words_of(arg).is_some());
        let (mut before, mut after): (Vec<Placed<'_>>, Words) = (Vec::new(), Vec::new());
        let (mut full, mut skipped, mut automatic) = (None, None, None);
        for arg in &mine {
            let at = format!("args.{}", arg.name);
            let Some(words) = words_of(arg) else {
                skipped.get_or_insert(at);
                continue;
            };
            let jumps = jump.is_some_and(|jump| std::ptr::eq(**jump, *arg));
            if jumps {
                if !std::ptr::eq(*marked[0], *arg) {
                    return cannot(format!(
                        "{at} cannot be given without args.{}, which comes first",
                        marked[0].name
                    ));
                }
                if let Some(automatic) = automatic {
                    return cannot(format!(
                        "{at} cannot be given after {automatic}, which takes the words that follow"
                    ));
                }
                (full, skipped) = (None, None);
            }
            if let Some(full) = full {
                return cannot(format!(
                    "{at} cannot be given after {full}, which takes the words that follow"
                ));
            }
            if let Some(skipped) = skipped {
                return cannot(format!(
                    "{at} cannot be given without {skipped}, which comes first"
                ));
            }
            (full, skipped) = (None, None);
            let quiet = automatic.is_some();
            let quiets = arg.double_dash == DoubleDash::Automatic;
            if quiets {
                automatic = Some(at.clone());
            }
            if arg.var && Some(words.len()) != arg.var_max {
                full = Some(at.clone());
            }
            if jumps || !after.is_empty() {
                after.extend_from_slice(words);
                continue;
            }
            for (i, word) in words.iter().enumerate() {
                // Options are not read after a value of an automatic argument.
                let quiet = quiet || quiets && i > 0;
                before.push(Placed {
                    at: at.clone(),
                    word,
                    quiet,
                    splits: arg
                        .delimiter
                        .is_some_and(|delimiter| word.contains(delimiter))
                        && !(quiet && quiets),
                });
            }
        }

        let risky = (before.iter().enumerate()).find(|(i, placed)| self.misread(*i == 0, placed));
        if let (Some((_, placed)), Some(marked)) = (risky, marked.first()) {
            return cannot(format!(
                "{} would be misread without a -- before it, and that -- belongs to args.{}",
                placed.at, marked.name
            ));
        }
        let separator = || "--".to_owned();
        let before = before.iter().map(|placed| placed.word.clone());
        Ok(match risky {
            Some(_) => std::iter::once(separator()).chain(before).collect(),
            None if after.is_empty() => before.collect(),
            None => before.chain([separator()]).chain(after).collect(),
        })
    }

    /// Whether the tool would take a word for something else than a value (US77-061).
    fn misread(&self, first: bool, placed: &Placed<'_>) -> bool {
        let (me, word) = (self.command.me(), placed.word);
        if word == "--" || placed.splits {
            return true;
        }
        if placed.quiet {
            return false;
        }
        let sigils = self.command.chain.iter().flat_map(|command| &command.args);
        let mut sigils = sigils.filter_map(|arg| arg.sigil.as_deref());
        let mut below = self.command.cli.commands.iter().filter(|command| {
            let above = command.path.split_last();
            above.is_some_and(|(_, above)| above == me.path)
        });
        let names_command = (first || me.subcommand_precedence_over_arg)
            && below
                .clone()
                .any(|command| command.path.last() == Some(word) || command.aliases.contains(word));
        word.starts_with('-') && word.len() > 1
            || sigils.any(|sigil| word.starts_with(sigil))
            || names_command
            || first && word == "help" && below.next().is_some()
    }
}

/// The flags of one level in the order of the line. One from above that is global is
/// written at the last level.
fn in_order(flags: &[Flag]) -> impl Iterator<Item = &Flag> {
    let own = flags.iter().filter(|flag| !flag.global);
    own.chain(flags.iter().filter(|flag| flag.global))
}

/// A flag that a call gives, and its words.
struct Given<'a> {
    flag: &'a Flag,
    level: usize,
    at: String,
    words: Words,
}

/// One word of an argument.
struct Placed<'a> {
    at: String,
    word: &'a String,
    quiet: bool,
    /// Whether the tool would split it at a delimiter, unless `--` comes before it.
    splits: bool,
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

/// A member's name as an expression has it, if it can have it.
fn in_expression(name: &str) -> Option<String> {
    let mut letters = name.chars();
    let plain = letters
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && letters.all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !matches!(
            name,
            "and" | "or" | "in" | "true" | "false" | "null" | "function"
        );
    match (plain, name.contains('`')) {
        (true, _) => Some(name.to_owned()),
        (false, false) => Some(format!("`{name}`")),
        (false, true) => None,
    }
}

/// Whether a tool that reads `word` as an option takes it for this flag.
fn means(word: &str, flag: &Flag) -> bool {
    let name = word.split_once('=').map_or(word, |(name, _)| name);
    let mut letters = word.chars().skip(1);
    let letter = letters.next().filter(|letter| *letter != '-');
    spellings(flag).any(|spelling| spelling == name)
        || letter.is_some_and(|letter| flag.short.contains(&letter))
}

/// The words of one flag, none if it is not given (US77-045, US77-047, US77-059).
pub fn written(
    command: &Command<'_>,
    flag: &Flag,
    at: &str,
    value: JsonRef<'_>,
    way_out: &str,
) -> Result<Words, Refusal> {
    if let Some(refusal) = &flag.refusal {
        return Err(refusal.clone().into());
    }
    let spelling = spelling(flag);
    let Some(arg) = &flag.arg else {
        return match (value.as_bool(), kind(value)) {
            (Some(true), _) => Ok(vec![spelling]),
            (None, "null") => Err(null(at)),
            (None, _) => Err(Refusal::cannot(format!(
                "{at} is a switch: it must be true or false"
            ))),
            (Some(false), _) => {
                if let Some(off) = &flag.negate {
                    return Ok(vec![off.clone()]);
                }
                if flag.bool_value && !flag.long.is_empty() {
                    return Ok(vec![format!("{spelling}=false")]);
                }
                match command.other_source(flag, Some("false")) {
                    None => Ok(Vec::new()),
                    Some(what) => Err(Refusal::cannot(format!(
                        "{at} cannot be switched off: {what} can switch it on, and the file gives no way to say off"
                    ))),
                }
            }
        };
    };
    let mut words = Vec::new();
    for text in texts(at, value, flag.var, arg.delimiter, way_out)? {
        let dash = text.starts_with('-') && text.len() > 1;
        if flag.require_equals {
            words.push(format!("{spelling}={text}"));
        } else if dash && arg.double_dash != DoubleDash::Automatic {
            let equals = if flag.long.is_empty() { "" } else { "=" };
            words.push(format!("{spelling}{equals}{text}"));
        } else {
            words.extend([spelling.clone(), text]);
        }
    }
    Ok(words)
}

/// The texts of a value that takes one, or several if `many` (US77-045, US77-051).
/// `way_out` follows the refusal of a number, true or false.
fn texts(
    at: &str,
    value: JsonRef<'_>,
    many: bool,
    delimiter: Option<char>,
    way_out: &str,
) -> Result<Words, Refusal> {
    let one = |value: JsonRef<'_>, way_out: &str| {
        let kind = kind(value);
        let why = match value.as_str() {
            Some(text) if text.contains('\0') => {
                format!("{at} contains a zero byte, which a command line cannot carry")
            }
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
    if let Some(delimiter) = delimiter
        && texts.iter().any(|text| text.contains(delimiter))
    {
        return Err(Refusal::cannot(format!(
            "{at} contains {delimiter}, where the program would split it"
        )));
    }
    Ok(texts)
}

fn null(at: &str) -> Refusal {
    Refusal::cannot(format!("{at} is null: leave it out instead"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refused_value_names_the_member_and_the_way_out() {
        let file = r#"bin "tally"; cmd "add" { flag "--by <by>"; flag "--at <at>" required=#true; arg "<name>" }"#;
        let cli = ob_usage_reader::read(file.as_bytes()).unwrap();
        let said = |binding: &str, input: &str| {
            let binding = JsonValue::parse(binding).unwrap();
            let binding = Binding::new(&cli, Some(binding.view())).unwrap();
            let input = JsonValue::parse(input).unwrap();
            binding.words(Some(&input)).unwrap_err().message
        };
        let map = r#"{"command": "add", "input": {"flags": {"by": "how many", "at": "when"}, "args": {"name": "who"}}}"#;
        let expression = r#"{"command": "add", "input": "{'flags': $}"}"#;
        for (binding, input, message) in [
            (
                map,
                r#"{"how many": 3, "when": "now", "who": "a"}"#,
                "flags.by must be text, and it is a number: with an expression for input, the binding can give $string(`how many`)",
            ),
            (
                map,
                r#"{"when": "now", "who": true}"#,
                "args.name must be text, and it is true or false: with an expression for input, the binding can give $string(who)",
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
                expression,
                r#"{"by": 3, "at": "now"}"#,
                "flags.by must be text, and it is a number: $string in the binding's input makes it text",
            ),
            (expression, r#"{"by": "3"}"#, "tally add needs flags.at"),
            (
                r#"{"command": "add"}"#,
                r#"{"flags": {"by": 3}}"#,
                "flags.by must be text, and it is a number",
            ),
        ] {
            assert_eq!(said(binding, input), message, "{input}");
        }
        assert_eq!(in_expression("in").unwrap(), "`in`");
        assert_eq!(in_expression("a`b"), None);
    }
}
