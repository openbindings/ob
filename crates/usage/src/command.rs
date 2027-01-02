//! The command that a binding names: its flags, its arguments and its outputs
//! (US77-015 to US77-026, US77-040 to US77-044).
use crate::{Class, Refusal, data::Data, words::written};
use openbindings::JsonValue;
use usage_plan::{Cli, Flag, Output, Planner};

/// How bytes become a value, or a value becomes bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Framing {
    Text,
    Json,
    /// JSON Lines, for output only.
    Jsonl,
}

#[derive(Debug)]
pub struct Command<'a>(Planner<'a>);

impl<'a> std::ops::Deref for Command<'a> {
    type Target = Planner<'a>;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

/// How a binding reads standard output, and the flags that ask for it (US77-023).
#[derive(Debug)]
pub struct Reading<'a> {
    pub framing: Framing,
    pub asks: Vec<(&'a Flag, JsonValue)>,
}

impl<'a> Command<'a> {
    pub fn find(cli: &'a Cli, names: &[String]) -> Result<Self, Refusal> {
        Ok(Self(Planner::find(cli, names)?))
    }
    /// The flag that a `select` names, by the rule of Usage's library (US77-023).
    fn selected(&self, text: &str) -> Option<&'a Flag> {
        let bare = text.trim_start_matches('-');
        let mut flags = self.me().flags.iter();
        flags.find(|flag| {
            let mut short = flag.short.iter().map(char::to_string);
            flag.label == bare || flag.long.iter().any(|l| l == bare) || short.any(|s| s == bare)
        })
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
            self.selected(spelling)
                .is_some_and(|f| std::ptr::eq(f, flag))
        })
    }

    /// Settle how standard output is read (US77-021 to US77-026).
    pub fn reading(&self, data: &Data<'_>) -> Result<Reading<'a>, Refusal> {
        let (outputs, said) = (&self.me().outputs, self.said());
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
        let own = |output: &Output| self.selected(output.select.as_deref()?);
        let shared = (self.me().select.as_deref()).and_then(|select| self.selected(select));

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
        // Nothing else may choose the output. The library resolves a
        // selector by its first match. A same-name declaration still
        // supplies a competing setting (US77-024). If that requires a
        // word, reject the ambiguous name below (US77-044). A default
        // agreeing with the chosen output requires no word.
        let competing = |flag: &Flag, harmless: &str| {
            self.me()
                .flags
                .iter()
                .any(|item| item.name == flag.name && self.other_source(item, Some(harmless)))
        };
        for other in outputs {
            if let Some(flag) = own(other)
                && other.name != output.name
                && !asked(&asks, flag)
                && competing(flag, "false")
            {
                asks.push((flag, JsonValue::boolean(false)));
            }
        }
        if let Some(flag) = shared
            && !asked(&asks, flag)
            && competing(flag, &output.name)
        {
            asks.push((flag, text(&output.name)));
        }
        if let Some(refusal) = &output.refusal {
            return Err(refusal.clone().into());
        }
        // Known before any call: a flag that cannot be set as this needs.
        for (flag, value) in &asks {
            // Selection supplies a value too. The spelling Usage found
            // cannot disambiguate two declarations under one name (US77-044).
            self.flag(&flag.name)
                .map_err(|why| Refusal::new(Class::Excluded, why))?;
            if flag.count {
                let message = format!(
                    "flags.{} counts how often it is given: count is not supported for a flag that chooses the output",
                    flag.name
                );
                return Err(Refusal::new(Class::Excluded, message));
            }
            written(
                self,
                flag,
                &format!("flags.{}", flag.name),
                value.view(),
                "",
                &mut 0,
            )
            .map_err(|refusal| match refusal.class {
                Class::Excluded => refusal,
                _ => Refusal::new(Class::Unusable, refusal.message),
            })?;
        }
        Ok(Reading {
            framing: match output.framing {
                usage_plan::Framing::Text => Framing::Text,
                usage_plan::Framing::Json => Framing::Json,
                usage_plan::Framing::Jsonl => Framing::Jsonl,
            },
            asks,
        })
    }
}

fn asked(asks: &[(&Flag, JsonValue)], flag: &Flag) -> bool {
    asks.iter().any(|(asked, _)| std::ptr::eq(*asked, flag))
}
