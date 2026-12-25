//! The command that a binding names: its flags, its arguments and its outputs
//! (US77-015 to US77-026, US77-040 to US77-044).
use crate::{Class, Refusal, data::Data, words::written};
use ob_usage_reader::{Arg, Cli, Command as Declared, Flag, Output};
use openbindings::JsonValue;

/// How bytes become a value, or a value becomes bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Framing {
    Text,
    Json,
    /// JSON Lines, for output only.
    Jsonl,
}

#[derive(Debug)]
pub struct Command<'a> {
    pub cli: &'a Cli,
    /// The commands from the program down to this one.
    pub chain: Vec<&'a Declared>,
    said: String,
}

/// How a binding reads standard output, and the flags that ask for it (US77-023).
#[derive(Debug)]
pub struct Reading<'a> {
    pub framing: Framing,
    pub asks: Vec<(&'a Flag, JsonValue)>,
}

impl<'a> Command<'a> {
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

    /// The flag that a name means, and the level it is written at (US77-043).
    pub fn flag(&self, name: &str) -> Result<(&'a Flag, usize), String> {
        let named = |level: usize| {
            let flags = self.chain[level].flags.iter();
            flags
                .filter(move |flag| flag.name == name)
                .map(move |flag| (flag, level))
        };
        // The flags of a command hold the global ones from above already.
        let above = (0..self.last()).flat_map(named);
        let mut found = named(self.last()).chain(above.filter(|(flag, _)| !flag.global));
        let first = found.next();
        let first = first.ok_or_else(|| format!("{} has no flag {name}", self.said))?;
        match found.next() {
            None => Ok(first),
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

    fn spelled(&self, text: &str) -> Option<&'a Flag> {
        let mut flags = self.me().flags.iter();
        flags.find(|flag| spellings(flag).any(|spelling| spelling == text))
    }

    /// Whether this flag chooses an output, so that no value may be given for it.
    pub fn selects(&self, flag: &Flag) -> bool {
        let me = self.me();
        let own = me
            .outputs
            .iter()
            .filter_map(|output| output.select.as_deref());
        let shared = me.select.as_deref().filter(|_| !me.outputs.is_empty());
        own.chain(shared).any(|spelling| {
            self.spelled(spelling)
                .is_some_and(|f| std::ptr::eq(f, flag))
        })
    }

    /// Settle how standard output is read (US77-021 to US77-026).
    pub fn reading(&self, data: &Data<'_>) -> Result<Reading<'a>, Refusal> {
        let (outputs, said) = (&self.me().outputs, &self.said);
        let unusable = |message| Err(Refusal::new(Class::Unusable, message));
        if outputs.is_empty() {
            return match data.format {
                Some(_) => unusable(format!(
                    "the file declares no outputs for {said}: use stdoutFraming instead of format"
                )),
                None => Ok(Reading {
                    framing: data.stdout.unwrap_or(Framing::Text),
                    asks: Vec::new(),
                }),
            };
        }
        if data.stdout.is_some() {
            return unusable(format!(
                "the file declares the outputs of {said}: use format instead of stdoutFraming"
            ));
        }
        let names: Vec<_> = outputs.iter().map(|output| &*output.name).collect();
        let names = names.join(", ");
        let own = |output: &Output| self.spelled(output.select.as_deref()?);
        let shared = (self.me().select.as_deref()).and_then(|select| self.spelled(select));

        let mut marked = outputs.iter().filter(|output| output.default);
        let usual = match (marked.next(), marked.next()) {
            (Some(output), None) => Some(output),
            (None, _) if shared.is_none() => match &outputs[..] {
                [only] if own(only).is_none() => Some(only),
                _ => None,
            },
            _ => None,
        };
        let mut asks: Vec<(&Flag, JsonValue)> = Vec::new();
        let text = |text| JsonValue::string(text).expect("a name in a file is short");
        let output = match &data.format {
            None => match usual {
                Some(output) => output,
                None => {
                    return unusable(format!(
                        "{said} has no usual output: choose one with format: {names}"
                    ));
                }
            },
            Some(format) => {
                let Some(output) = outputs.iter().find(|output| output.name == **format) else {
                    return unusable(format!("{said} has no output {format}: it has {names}"));
                };
                if let Some(flag) = own(output) {
                    asks.push((flag, JsonValue::boolean(true)));
                } else if let Some(flag) = shared {
                    asks.push((flag, text(&output.name)));
                } else if !usual.is_some_and(|usual| std::ptr::eq(usual, output)) {
                    return unusable(format!(
                        "the file does not say how to ask {said} for the output {format}"
                    ));
                }
                output
            }
        };
        // Nothing else may choose the output.
        for other in outputs {
            if let Some(flag) = own(other)
                && other.name != output.name
                && !asked(&asks, flag)
                && self.other_source(flag, Some("false")).is_some()
            {
                asks.push((flag, JsonValue::boolean(false)));
            }
        }
        if let Some(flag) = shared
            && !asked(&asks, flag)
            && self.other_source(flag, Some(&output.name)).is_some()
        {
            asks.push((flag, text(&output.name)));
        }
        if let Some(refusal) = &output.refusal {
            return Err(refusal.clone().into());
        }
        // Known before any call: a flag that cannot be set as this needs.
        for (flag, value) in &asks {
            written(
                self,
                flag,
                &format!("flags.{}", flag.name),
                value.view(),
                "",
            )
            .map_err(|refusal| match refusal.class {
                Class::Excluded => refusal,
                _ => Refusal::new(Class::Unusable, refusal.message),
            })?;
        }
        Ok(Reading {
            framing: match output.framing {
                ob_usage_reader::Framing::Text => Framing::Text,
                ob_usage_reader::Framing::Json => Framing::Json,
                ob_usage_reader::Framing::Jsonl => Framing::Jsonl,
            },
            asks,
        })
    }

    /// What besides the command line can set a flag (US77-047), unless it is a
    /// default of just `harmless`. The file can say it of the flag or of the
    /// flag's value.
    pub fn other_source(&self, flag: &Flag, harmless: Option<&str>) -> Option<String> {
        let value = flag.arg.as_ref();
        let mut defaults = std::iter::once(&flag.default).chain(value.map(|arg| &arg.default));
        let harmless = |default: &[String]| match (default, harmless) {
            ([], _) => true,
            ([only], Some(harmless)) => only == harmless,
            _ => false,
        };
        if !defaults.all(|default| harmless(default)) {
            return Some("its default".into());
        }
        if flag.default_if {
            return Some("its default_if".into());
        }
        let mut variables = flag.env.iter().chain(value.iter().flat_map(|arg| &arg.env));
        if let Some(variable) = variables.next() {
            return Some(format!("the variable {variable}"));
        }
        if self.cli.unknown_setting {
            return Some("a setting this kind cannot read".into());
        }
        let setting = flag.config.first()?;
        Some(format!("the setting {setting}"))
    }
}

fn asked(asks: &[(&Flag, JsonValue)], flag: &Flag) -> bool {
    asks.iter().any(|(asked, _)| std::ptr::eq(*asked, flag))
}

/// Every way to write a flag, hyphens included.
pub fn spellings(flag: &Flag) -> impl Iterator<Item = String> + '_ {
    let long = flag.long.iter().map(|name| format!("--{name}"));
    let short = flag.short.iter().map(|letter| format!("-{letter}"));
    long.chain(short).chain(flag.negate.clone())
}

/// The spelling that a call writes (US77-059).
pub fn spelling(flag: &Flag) -> String {
    spellings(flag).next().expect("a flag has a spelling")
}
