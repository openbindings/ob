//! Plan one argv without starting a program or consulting the environment.
//! The caller resolves a program separately and supplies any stdin independently.
use crate::{Arg, Cli, Command as Declared, DoubleDash, Flag, Refusal};

type Words = Vec<String>;

/// A switch state, repetition count, or explicit text values in occurrence order.
/// Giving no texts to a repeatable flag omits it. An empty text is still a value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FlagValue {
    Switch(bool),
    Count(usize),
    Values(Vec<String>),
}

/// Set each named slot once. For repeats, put all values in the same slot.
/// A resolved selector can name a specific flag declared on the command path.
#[derive(Debug)]
pub enum Occurrence<'a> {
    Flag(&'a str, FlagValue),
    Declared(&'a Flag, FlagValue),
    Argument(&'a str, Vec<String>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlanError {
    Unsupported(String),
    Ambiguous(String),
    UnknownSetting(String),
    Invalid(String),
    Missing { name: String, message: String },
}

impl PlanError {
    fn cannot(message: impl Into<String>) -> Self {
        Self::Invalid(message.into())
    }
}

impl std::fmt::Display for PlanError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unsupported(why) | Self::Ambiguous(why) => f.write_str(why),
            Self::UnknownSetting(name) => write!(
                f,
                "{name} cannot be disabled because an unknown setting can enable it"
            ),
            Self::Invalid(message) | Self::Missing { message, .. } => f.write_str(message),
        }
    }
}
impl std::error::Error for PlanError {}

/// A resolved command in one supplied description, including inherited flags.
#[derive(Debug)]
pub struct Planner<'a> {
    cli: &'a Cli,
    /// The commands from the program down to this one.
    chain: Vec<&'a Declared>,
    said: String,
}

impl<'a> Planner<'a> {
    pub fn find(cli: &'a Cli, names: &[String]) -> Result<Self, Refusal> {
        let command = cli.command(names)?;
        let at = |length: usize| {
            let above = &command.path[..length];
            let mut all = cli.commands.iter();
            all.find(|command| command.path == above)
                .expect("every command above is in the file")
        };
        let mut said = vec![&*cli.bin];
        said.extend(command.path.iter().map(String::as_str));
        Ok(Self {
            cli,
            chain: (0..=command.path.len()).map(at).collect(),
            said: said.join(" "),
        })
    }

    pub fn me(&self) -> &'a Declared {
        self.chain[self.last()]
    }
    /// The level of this command in [`Self::chain`].
    pub fn last(&self) -> usize {
        self.chain.len() - 1
    }
    /// The program and the command, such as `git log`.
    pub fn said(&self) -> &str {
        &self.said
    }

    /// The flag that a name means, the nearest one, and the level where it is written.
    pub fn flag(&self, name: &str) -> Result<(&'a Flag, usize), String> {
        let nearest = (0..=self.last()).rev().find_map(|level| {
            // The flags of a command hold the global ones from above already.
            let here = |flag: &&Flag| level == self.last() || !flag.global;
            let flags = self.chain[level].flags.iter().filter(here);
            let mut found = flags.filter(|flag| flag.name == name);
            Some((found.next()?, level, found.next()))
        });
        match nearest {
            None => Err(format!("{} has no flag {name}", self.said)),
            Some((flag, level, None)) => Ok((flag, level)),
            Some(_) => Err(format!("{} has two flags called {name}", self.said)),
        }
    }

    pub fn argument(&self, name: &str) -> Result<&'a Arg, String> {
        let mut found = self.me().args.iter().filter(|arg| arg.name == name);
        let first = found.next();
        let first = first.ok_or_else(|| format!("{} has no argument {name}", self.said))?;
        match found.next() {
            None => Ok(first),
            Some(_) => Err(format!("{} has two arguments called {name}", self.said)),
        }
    }

    pub fn cli(&self) -> &'a Cli {
        self.cli
    }
    pub fn chain(&self) -> &[&'a Declared] {
        &self.chain
    }

    /// What besides the command line can set a flag, unless it is a
    /// default of just `harmless`. The file can say it of the flag or of the
    /// flag's value.
    pub fn other_source(&self, flag: &Flag, harmless: Option<&str>) -> bool {
        self.source(flag, harmless).is_some()
    }
    fn source(&self, flag: &Flag, harmless: Option<&str>) -> Option<Source> {
        let value = flag.arg.as_ref();
        let mut defaults = std::iter::once(&flag.default).chain(value.map(|arg| &arg.default));
        let harmless = |default: &[String]| match (default, harmless) {
            ([], _) => true,
            ([only], Some(harmless)) => only == harmless,
            _ => false,
        };
        if !defaults.all(|default| harmless(default)) {
            return Some(Source::Known("its default".into()));
        }
        if flag.default_if {
            return Some(Source::Known("its default_if".into()));
        }
        let mut variables = flag.env.iter().chain(value.iter().flat_map(|arg| &arg.env));
        if let Some(variable) = variables.next() {
            return Some(Source::Known(format!("the variable {variable}")));
        }
        if self.cli.unknown_setting {
            return Some(Source::Unknown);
        }
        let setting = flag.config.first()?;
        Some(Source::Known(format!("the setting {setting}")))
    }
    /// The arguments after the program name, grouped in declaration order.
    /// `count_bytes` bounds the total bytes requested through compact counts,
    /// including one terminating byte for each expanded word.
    pub fn plan<'v>(
        &self,
        values: impl IntoIterator<Item = Occurrence<'v>>,
        count_bytes: usize,
    ) -> Result<Vec<String>, PlanError> {
        let command = self;
        let (me, last, said) = (self.me(), self.last(), self.said());
        let cannot = |why| Err(PlanError::cannot(why));
        let mut placed = Vec::new();
        let mut args = Vec::new();
        for value in values {
            match value {
                Occurrence::Argument(name, words) => args.push((name, words)),
                Occurrence::Flag(name, value) => {
                    let (flag, level) = self.flag(name).map_err(PlanError::cannot)?;
                    placed.push((flag, level, value));
                }
                Occurrence::Declared(candidate, value) => {
                    let declared = self
                        .chain
                        .iter()
                        .enumerate()
                        .rev()
                        .find_map(|(level, cmd)| {
                            cmd.flags
                                .iter()
                                .find(|flag| {
                                    std::ptr::eq(*flag, candidate)
                                        && (level == last || !flag.global)
                                })
                                .map(|flag| (level, flag))
                        });
                    let (level, flag) = declared.ok_or_else(|| {
                        PlanError::cannot(format!("{} has no such flag", self.said()))
                    })?;
                    placed.push((flag, level, value));
                }
            }
        }
        let mut seen = std::collections::BTreeSet::new();
        let mut given: Vec<Given<'_>> = Vec::new();
        let mut room = count_bytes;
        for (flag, level, value) in placed {
            let at = format!("flags.{}", flag.name);
            if let Some(unclear) = &flag.unclear {
                return cannot(format!("{unclear}, and it could change what {said} means"));
            }
            if !seen.insert((level, &flag.name)) {
                return cannot(format!("{at} is given twice: put its values together"));
            }
            let times = match &value {
                FlagValue::Switch(_) => 1,
                FlagValue::Count(n) => *n,
                FlagValue::Values(texts) => texts.len(),
            };
            let words = self.flag_words(flag, value, &mut room)?;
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
            // The flag that the tool takes this word for.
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
                times,
                words,
            });
        }
        for (i, one) in given.iter().enumerate() {
            if one.times > 1 && replaces(me, one.flag, one.flag) {
                return cannot(format!(
                    "{} can be given only once here: the flag overrides itself, so only the last would count",
                    one.at
                ));
            }
            for (j, other) in given.iter().enumerate().filter(|(j, _)| *j != i) {
                if replaces(me, one.flag, other.flag) {
                    return cannot(format!(
                        "{} and {} override each other: give only one",
                        one.at, other.at
                    ));
                }
                if i < j && one.flag.label == other.flag.label {
                    return cannot(format!(
                        "{} and {} are both called {} in the file, and Usage would keep only one: give only one",
                        one.at, other.at, one.flag.label
                    ));
                }
            }
        }
        let is_given = |flag: &Flag| given.iter().any(|given| std::ptr::eq(given.flag, flag));
        // Such a flag stands alone, so nothing else is needed.
        let alone = (given.iter()).any(|given| given.flag.exclusive || given.flag.action);
        // Required flags are local to a declaration, even if a parent uses the same flagset.
        for flag in me.flags.iter().take(me.declared_flags) {
            let supplied = command.other_source(flag, None);
            let overridden = || {
                let mut given = given.iter().map(|given| given.flag);
                given.any(|other| replaces(me, other, flag) || replaces(me, flag, other))
            };
            if flag.required && !alone && !supplied && !is_given(flag) && !overridden() {
                let at = format!("flags.{}", flag.name);
                return Err(PlanError::Missing {
                    message: format!("{said} needs {at}"),
                    name: at,
                });
            }
        }
        let args = self.args(args, alone)?;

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
        // A word supplied by the file itself, such as a list terminator,
        // must also fit in a command line before any host sees the run.
        if line.iter().any(|word| word.contains('\0')) {
            return cannot("the command line contains a zero byte".to_owned());
        }
        // Usage finds the called command first, so its word counts before the command's name too.
        if let Some(word) = me.restart_token.as_ref().filter(|word| line.contains(word)) {
            return cannot(format!(
                "a value is {word}, the word that starts the arguments again"
            ));
        }
        Ok(line)
    }

    /// The words of the arguments, with the word that ends a list and `--`
    /// where they belong, or why one would not land where it was
    /// given.
    fn args(&self, native: Vec<(&str, Words)>, alone: bool) -> Result<Words, PlanError> {
        let command = self;
        let (me, said) = (command.me(), command.said());
        let cannot = |message| Err(PlanError::cannot(message));

        let mut got: Vec<(&Arg, Words)> = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        for (name, words) in native {
            let (arg, at) = (
                command.argument(name).map_err(PlanError::cannot)?,
                format!("args.{name}"),
            );
            if let Some(refusal) = &arg.refusal {
                return Err(PlanError::Unsupported(refusal.message.clone()));
            }
            if me.external_subcommand {
                let message = format!(
                    "{at} could be the name of another program that {said} runs: external_subcommand is not supported with an argument"
                );
                return Err(PlanError::Unsupported(message));
            }
            let split = arg.delimiter.filter(|_| !me.dont_delimit_trailing_values);
            if !seen.insert(name) {
                return cannot(format!("{at} is given twice: put its values together"));
            }
            check(&at, &words, arg.var, split)?;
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
                return Err(PlanError::Unsupported(message));
            }
        }
        for arg in &me.args {
            let supplied = !arg.default.is_empty() || !arg.env.is_empty();
            if arg.required && !alone && !supplied && words_of(arg).is_none() {
                let at = format!("args.{}", arg.name);
                return Err(PlanError::Missing {
                    message: format!("{said} needs {at}"),
                    name: at,
                });
            }
        }

        // Go through the arguments as Usage does.
        let marked: Vec<_> = (mine.iter())
            .filter(|arg| arg.double_dash == DoubleDash::Required)
            .collect();
        // `--` goes before this one.
        let jump = marked.iter().find(|arg| words_of(arg).is_some());
        let (mut before, mut after): (Vec<Placed<'_>>, Words) = (Vec::new(), Vec::new());
        // A list that can take more words, and the word that ends it.
        let mut open: Option<(String, Option<Placed<'_>>)> = None;
        let mut ended = None;
        let mut kept_scalar = None;
        let (mut skipped, mut automatic) = (None, None);
        // The next argument to take a word where no list is open.
        let mut next = 0;
        for (i, arg) in mine.iter().enumerate() {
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
                // A variadic that can take another word still owns a literal --.
                // Its own terminator, if usable, can hand the separator to the next one.
                if open.is_some()
                    && mine[next - 1].double_dash == DoubleDash::Preserve
                    && let Some((list, Some(end))) = open.take_if(|(_, end)| end.is_some())
                {
                    ended = Some((list, end.word));
                    before.push(end);
                }
                let taker = if open.is_some() {
                    mine[next - 1]
                } else {
                    mine[next]
                };
                if taker.double_dash == DoubleDash::Preserve {
                    return cannot(format!(
                        "{at} cannot be given here: args.{} would take the -- before it as a value",
                        taker.name
                    ));
                }
                (open, skipped) = (None, None);
            }
            if let Some((list, end)) = open {
                // Where options are no longer read, Usage's parsers do not agree that the
                // word ends the list. The pages call every word there a value.
                let reads_options = automatic.is_none() && after.is_empty();
                let Some(end) = end.filter(|_| reads_options) else {
                    return cannot(format!(
                        "{at} cannot be given after {list}, which takes the words that follow"
                    ));
                };
                ended = Some((list, end.word));
                before.push(end);
            }
            if let Some(skipped) = skipped {
                return cannot(format!(
                    "{at} cannot be given without {skipped}, which comes first"
                ));
            }
            (open, skipped) = (None, None);
            next = i + 1;
            let quiet = automatic.is_some();
            let quiets = arg.double_dash == DoubleDash::Automatic;
            if quiets {
                automatic = Some(at.clone());
            }
            if arg.var && Some(words.len()) != arg.var_max {
                open = Some((at.clone(), self.end(arg, &at)));
            }
            if jumps || !after.is_empty() {
                after.extend_from_slice(words);
                continue;
            }
            for (i, word) in words.iter().enumerate() {
                // Options are not read after a value of an automatic argument.
                let quiet = quiet || quiets && i > 0;
                let kept = word == "--" && arg.double_dash == DoubleDash::Preserve;
                if kept && !arg.var {
                    kept_scalar.get_or_insert(&arg.name);
                }
                before.push(Placed {
                    at: at.clone(),
                    kept,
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
        if let (Some((_, placed)), Some((list, word))) = (risky, ended) {
            return cannot(format!(
                "{} would be misread without a -- before it, and after a -- the word {word} does not end {list}",
                placed.at
            ));
        }
        if let Some((_, placed)) = risky
            && let Some(first) = mine.first()
            && first.double_dash == DoubleDash::Preserve
        {
            return cannot(format!(
                "{} would be misread without a -- before it, and args.{} would take that -- as a value",
                placed.at, first.name
            ));
        }
        // Once an earlier separator has stopped both parsers, even a scalar
        // can take -- as ordinary data. A later separator cannot protect it.
        if risky.is_none()
            && let Some(name) = kept_scalar
        {
            return Err(PlanError::Ambiguous(format!(
                "args.{name} keeps -- outside a list: Usage's parsers disagree here"
            )));
        }
        let separator = || "--".to_owned();
        let before = before.iter().map(|placed| placed.word.clone());
        Ok(match risky {
            Some(_) => std::iter::once(separator()).chain(before).collect(),
            None if after.is_empty() => before.collect(),
            None => before.chain([separator()]).chain(after).collect(),
        })
    }

    /// The word that ends a list before another argument, unless the tool
    /// would take it for something else.
    fn end<'v>(&self, list: &'v Arg, at: &str) -> Option<Placed<'v>> {
        let end = Placed {
            at: at.to_owned(),
            word: list.value_terminator.as_ref()?,
            quiet: false,
            kept: false,
            splits: false,
        };
        let restarts = self.me().restart_token.as_ref() == Some(end.word);
        (!restarts && !self.misread(false, &end)).then_some(end)
    }

    /// Whether the tool would take a word for something else than a value.
    fn misread(&self, first: bool, placed: &Placed<'_>) -> bool {
        let (me, word) = (self.me(), placed.word);
        if word == "--" {
            return !placed.kept || placed.splits;
        }
        if placed.splits {
            return true;
        }
        if placed.quiet {
            return false;
        }
        let sigils = self.chain.iter().flat_map(|command| &command.args);
        let mut sigils = sigils.filter_map(|arg| arg.sigil.as_deref());
        let mut below = self.cli.commands.iter().filter(|command| {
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
pub fn in_order(flags: &[Flag]) -> impl Iterator<Item = &Flag> {
    let own = flags.iter().filter(|flag| !flag.global);
    own.chain(flags.iter().filter(|flag| flag.global))
}

/// A flag that a call gives, and its words.
struct Given<'a> {
    flag: &'a Flag,
    level: usize,
    at: String,
    /// How often it is given: once for each value.
    times: usize,
    words: Words,
}

/// One word of an argument, or the word that ends its list.
struct Placed<'a> {
    at: String,
    word: &'a String,
    quiet: bool,
    /// A literal -- that the receiving argument keeps as a value.
    kept: bool,
    /// Whether the tool would split it at a delimiter, unless `--` comes before it.
    splits: bool,
}

/// Whether giving `flag` drops what `other` was given. Usage's library finds a flag
/// by a spelling or its label, and drops every flag of that label.
fn replaces(me: &Declared, flag: &Flag, other: &Flag) -> bool {
    let names = |by: &Flag, flag: &Flag| {
        let mut texts = by.overrides.iter();
        texts.any(|text| *text == flag.label || spellings(flag).any(|s| s == *text))
    };
    names(flag, other)
        || (me.flags.iter()).any(|alike| {
            alike.label == other.label && names(flag, alike)
                || alike.label == flag.label && names(alike, other)
        })
}

/// Whether a tool that reads `word` as an option takes it for this flag.
fn means(word: &str, flag: &Flag) -> bool {
    let name = word.split_once('=').map_or(word, |(name, _)| name);
    let mut letters = word.chars().skip(1);
    let letter = letters.next().filter(|letter| *letter != '-');
    spellings(flag).any(|spelling| spelling == name)
        || letter.is_some_and(|letter| flag.short.contains(&letter))
}

/// Every way to write a flag, hyphens included.
pub fn spellings(flag: &Flag) -> impl Iterator<Item = String> + '_ {
    let long = flag.long.iter().map(|name| format!("--{name}"));
    let short = flag.short.iter().map(|letter| format!("-{letter}"));
    long.chain(short).chain(flag.negate.clone())
}

/// The spelling that a call writes.
pub fn spelling(flag: &Flag) -> String {
    spellings(flag).next().expect("a flag has a spelling")
}

fn check(at: &str, words: &[String], many: bool, delimiter: Option<char>) -> Result<(), PlanError> {
    if !many && words.len() != 1 {
        return Err(PlanError::cannot(format!("{at} takes one value")));
    }
    if words.iter().any(|word| word.contains('\0')) {
        return Err(PlanError::cannot(format!(
            "{at} contains a zero byte, which a command line cannot carry"
        )));
    }
    if let Some(delimiter) = delimiter
        && words.iter().any(|text| text.contains(delimiter))
    {
        return Err(PlanError::cannot(format!(
            "{at} contains {delimiter}, where the program would split it"
        )));
    }
    Ok(())
}

impl Planner<'_> {
    /// Preview a flag in isolation. Only `plan` checks interactions among slots.
    pub fn flag_words(
        &self,
        flag: &Flag,
        value: FlagValue,
        room: &mut usize,
    ) -> Result<Vec<String>, PlanError> {
        let at = format!("flags.{}", flag.name);
        if let Some(refusal) = &flag.refusal {
            return Err(PlanError::Unsupported(refusal.message.clone()));
        }
        let spelling = spelling(flag);
        if flag.count {
            let FlagValue::Count(times) = value else {
                return Err(PlanError::cannot(format!("{at} needs a count")));
            };
            // Before a word is formed. One byte ends each.
            let bytes = times.checked_mul(spelling.len() + 1);
            let left = bytes.and_then(|bytes| room.checked_sub(bytes));
            *room = left.ok_or_else(|| {
                PlanError::cannot(format!(
                    "{at} asks for more words than a command line can carry"
                ))
            })?;
            return Ok(vec![spelling; times]);
        }

        let Some(arg) = &flag.arg else {
            let FlagValue::Switch(enabled) = value else {
                return Err(PlanError::cannot(format!(
                    "{at} is a switch: it must be true or false"
                )));
            };
            let sent = if enabled {
                Some(&spelling)
            } else {
                flag.negate.as_ref()
            };
            if let Some(word) = sent
                && flag.negate.as_ref() == Some(word)
                && spellings(flag).filter(|spelling| spelling == word).count() > 1
            {
                return Err(PlanError::cannot(format!(
                    "{at} cannot be given: the file has {word} for both on and off"
                )));
            }
            if enabled {
                return Ok(vec![spelling]);
            }
            if let Some(off) = &flag.negate {
                return Ok(vec![off.clone()]);
            }
            if flag.bool_value && !flag.long.is_empty() {
                return Ok(vec![format!("{spelling}=false")]);
            }
            return match self.source(flag, Some("false")) {
                None => Ok(Vec::new()),
                Some(Source::Unknown) => Err(PlanError::UnknownSetting(at)),
                Some(Source::Known(what)) => Err(PlanError::cannot(format!(
                    "{at} cannot be switched off: {what} can switch it on, and the file gives no way to say off"
                ))),
            };
        };
        let FlagValue::Values(texts) = value else {
            return Err(PlanError::cannot(format!("{at} needs text")));
        };
        check(&at, &texts, flag.var, arg.delimiter)?;
        let mut words = Vec::new();
        for text in texts {
            let dash = text.starts_with('-') && text.len() > 1;
            // A detached optional value could be a positional. Even an empty text
            // needs to remain distinct from the bare flag.
            if flag.require_equals || (flag.optional_value && !flag.long.is_empty()) {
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
}

enum Source {
    Known(String),
    Unknown,
}
