//! Completions come from the same built clap tree as argument parsing.
use clap::Command;
use clap_complete::Shell;
use serde::Serialize;
use std::{
    collections::BTreeMap,
    io::{self, Write},
};

pub(crate) fn write(shell: &str, command: &mut Command, out: &mut impl Write) -> io::Result<()> {
    if shell == "powershell" {
        command.build();
        let mut tree = BTreeMap::new();
        collect(command, "ob".to_owned(), &mut tree);
        let json = serde_json::to_string(&tree)?.replace('\'', "''");
        return out.write_all(
            include_str!("powershell.ps1")
                .replace("__OB_COMMANDS__", &json)
                .as_bytes(),
        );
    }
    let shell = shell
        .parse::<Shell>()
        .map_err(|_| io::Error::other("unknown completion shell"))?;
    let mut script = Vec::new();
    clap_complete::generate(shell, command, "ob", &mut script);
    out.write_all(&script)?;
    if shell == Shell::Fish {
        deep_fish(command, &mut Vec::new(), out)?;
    }
    Ok(())
}

/// clap_complete's Fish generator stops after two subcommands. Generate the
/// remaining leaves through that same generator, scoped to their full paths.
fn deep_fish<'a>(
    cmd: &'a Command,
    path: &mut Vec<&'a str>,
    out: &mut impl Write,
) -> io::Result<()> {
    if path.len() > 2 {
        let mut leaf = cmd.clone();
        let mut generated = Vec::new();
        clap_complete::generate(Shell::Fish, &mut leaf, "ob", &mut generated);
        let condition = format!(
            "__fish_ob_using_subcommand {}{}",
            path[0],
            path[1..]
                .iter()
                .map(|name| format!("; and __fish_seen_subcommand_from {name}"))
                .collect::<String>()
        );
        for line in std::str::from_utf8(&generated)
            .map_err(io::Error::other)?
            .lines()
        {
            if let Some(options) = line.strip_prefix("complete -c ob ") {
                let options =
                    if let Some(s) = options.strip_prefix("-n \"__fish_ob_needs_command\" ") {
                        s
                    } else if options.starts_with("-n ") {
                        continue;
                    } else {
                        options
                    };
                writeln!(out, "complete -c ob -n \"{condition}\" {options}")?;
            }
        }
    }
    for child in cmd.get_subcommands() {
        path.push(child.get_name());
        deep_fish(child, path, out)?;
        path.pop();
    }
    Ok(())
}

#[derive(Serialize, Default)]
struct Options {
    commands: Vec<String>,
    flags: Vec<String>,
    takes_value: Vec<String>,
    choices: BTreeMap<String, Vec<String>>,
    /// Fixed values of a positional argument, such as completion's <shell>.
    values: Vec<String>,
}
fn collect(command: &Command, path: String, tree: &mut BTreeMap<String, Options>) {
    let mut options = Options::default();
    for arg in command.get_arguments().filter(|a| !a.is_hide_set()) {
        let names = arg
            .get_long()
            .map(|n| format!("--{n}"))
            .into_iter()
            .chain(arg.get_short().map(|n| format!("-{n}")));
        let values: Vec<_> = arg
            .get_possible_values()
            .into_iter()
            .filter(|v| !v.is_hide_set())
            .map(|v| v.get_name().to_owned())
            .collect();
        if arg.is_positional() {
            options.values.extend(values.iter().cloned());
        }
        for name in names {
            options.flags.push(name.clone());
            if arg.get_action().takes_values() && !arg.is_require_equals_set() {
                options.takes_value.push(name.clone());
            }
            if !values.is_empty() {
                options.choices.insert(name, values.clone());
            }
        }
    }
    for sub in command.get_subcommands().filter(|c| !c.is_hide_set()) {
        let key = sub.get_name();
        options.commands.push(key.to_owned());
        collect(sub, format!("{path} {key}"), tree);
    }
    tree.insert(path, options);
}
