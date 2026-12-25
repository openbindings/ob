//! The commands as a Usage 7.7.0 file, for programs that read one.
use crate::command::LISTING;
use crate::names::spelled;
use crate::{Command, Exposure, Members, Opt, Takes};
use std::fmt::Write;

/// A Usage file, and what it could not say.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Usage {
    /// The file.
    pub text: String,
    /// What is not in it, a line for each.
    pub left_out: Vec<String>,
}

impl Exposure {
    /// Describe every command that can be called. `bin` is the host's program and `group` the
    /// words that come before a command's name. Options are described down to `levels` members
    /// deep, since a schema that contains itself has options without end.
    ///
    /// A command has the operation's exact key as its name, and its spelling as an alias. A name
    /// that two operations would have is an alias of neither, and is named.
    pub fn usage(&self, bin: &str, group: &[&str], levels: usize) -> Usage {
        let mut file = File {
            text: format!(
                "min_usage_version \"7.7.0\"\nbin {}\nunknown_flags \"error\"\nargs_override_self #false\n",
                quoted(bin)
            ),
            left_out: vec![],
        };
        for word in group {
            file.line(&format!(
                "cmd {} subcommand_required=#true {{",
                quoted(word)
            ));
        }
        for entry in self.entries() {
            let name = &entry.key;
            if let Some(reason) = &entry.unavailable {
                file.leave(name, &format!("cannot be called: {reason}"));
            } else if untakeable(name) {
                file.leave(name, "a binding could not name this command");
            } else if let Some(command) = self.command(name) {
                file.command(&command, levels);
            }
        }
        for _ in group {
            file.line("}");
        }
        Usage {
            text: file.text,
            left_out: file.left_out,
        }
    }
}

struct File {
    text: String,
    left_out: Vec<String>,
}
impl File {
    fn line(&mut self, line: &str) {
        self.text.push_str(line);
        self.text.push('\n');
    }
    fn leave(&mut self, at: &str, what: &str) {
        self.left_out.push(format!("{at}: {what}"));
    }
    fn command(&mut self, command: &Command, levels: usize) {
        let entry = &command.entry;
        let mut line = format!("cmd {}", quoted(&entry.key));
        if let Some(text) = &entry.description {
            _ = write!(line, " help={}", quoted(first(text)));
        }
        if entry.deprecated {
            line.push_str(" deprecated=\"The author recommends another operation.\"");
        }
        self.line(&format!("{line} {{"));
        let spelled = spelled(&entry.key);
        if spelled != entry.key && entry.name == entry.key {
            let what = format!("the alias {spelled:?}, which another operation has too");
            self.leave(&entry.key, &what);
        }
        let name = Some(&entry.name).filter(|name| **name != entry.key);
        for alias in name.into_iter().chain(&entry.aliases) {
            match untakeable(alias) {
                true => self.leave(&entry.key, &format!("the alias {alias:?}")),
                false => self.line(&format!("alias {}", quoted(alias))),
            }
        }
        if let Some(text) = entry
            .description
            .as_deref()
            .filter(|text| first(text) != *text)
        {
            self.line(&format!("long_help {}", quoted(text)));
        }
        self.line(
            "flag \"--input <json>\" var=#true exclusive=#true help=\"The whole input, as JSON\"",
        );
        let left = &mut { LISTING };
        let members = command.listing(None, left);
        self.options(command, members, levels, true, &[], left);
        self.line("}");
    }
    /// `needed` is whether the object around these members has to be given.
    fn options(
        &mut self,
        command: &Command,
        members: Members,
        levels: usize,
        needed: bool,
        above: &[&str],
        left: &mut usize,
    ) {
        let name = &command.entry.key;
        if members.cut {
            self.leave(name, "more options, since the schema is very large");
        }
        for (other, _) in &members.others {
            self.leave(name, &format!("the member {other:?} has no option"));
        }
        for option in &members.options {
            if !option
                .exact
                .chars()
                .all(|c| c.is_alphanumeric() || "-_.".contains(c))
            {
                self.leave(name, &format!("--{} is no flag name in Usage", option.name));
                continue;
            }
            let needed_here = needed && option.required;
            if option.required && !needed {
                let what = format!(
                    "--{} is required with others, which only its help says",
                    option.name
                );
                self.leave(name, &what);
            }
            self.option(option, needed_here, above);
            if !option.members {
                continue;
            }
            if levels > 1 {
                let above: Vec<_> = above
                    .iter()
                    .copied()
                    .chain([option.name.as_str()])
                    .collect();
                self.options(
                    command,
                    command.below(option, left),
                    levels - 1,
                    needed_here,
                    &above,
                    left,
                );
            } else {
                self.leave(name, &format!("options below --{}", option.name));
            }
        }
    }
    fn option(&mut self, option: &Opt, needed: bool, above: &[&str]) {
        let switch = option.takes == Takes::Boolean && !option.many;
        let takes = match option.takes {
            Takes::Text | Takes::TextOrNumber => "text",
            Takes::Number => "number",
            Takes::Boolean => "boolean",
            Takes::Json => "json",
        };
        let mut names = format!("--{}", option.name);
        if option.exact != option.name {
            _ = write!(names, " --{}", option.exact);
        }
        let mut line = match switch {
            true => format!("flag {} bool_value=#true", quoted(&names)),
            false => format!("flag {}", quoted(&format!("{names} <{takes}>"))),
        };
        if option.many {
            line.push_str(" var=#true");
        }
        if option.deprecated {
            line.push_str(" deprecated=\"The author recommends another option.\"");
        }
        let mut help = option
            .description
            .as_deref()
            .map(first)
            .unwrap_or_default()
            .to_owned();
        if option.required && !needed {
            help.push_str(" (required if its object is given)");
        }
        _ = write!(line, " help={}", quoted(help.trim()));
        // Usage has a way to say each of these, so its own readers can refuse what this crate does.
        let mut inside = vec![];
        let above: String = above.iter().map(|name| format!(" \"--{name}\"")).collect();
        if needed && !option.members {
            // An object with members of its own is given by them as well as by its own option.
            inside.push(format!("required_unless \"--input\"{above}"));
        }
        if !above.is_empty() {
            inside.push(format!("conflicts{above}"));
        }
        if !switch && !option.choices.is_empty() {
            let choices = option
                .choices
                .iter()
                .map(|choice| format!(" {}", quoted(choice)));
            inside.push(format!(
                "choices strict=#false{}",
                choices.collect::<String>()
            ));
        }
        if inside.is_empty() {
            self.line(&line);
        } else {
            self.line(&format!("{line} {{"));
            for node in inside {
                self.line(&node);
            }
            self.line("}");
        }
    }
}

/// Whether a binding of the Usage kind could not name this command.
pub(crate) fn untakeable(name: &str) -> bool {
    name.is_empty()
        || name.starts_with('-')
        || name.contains(|c: char| c.is_whitespace() || c.is_control())
}

/// The first line of a description that has any text.
fn first(text: &str) -> &str {
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default()
}

/// A KDL 2 quoted string.
pub(crate) fn quoted(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            c if crate::unseen(c) => {
                _ = write!(out, "\\u{{{:x}}}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}
