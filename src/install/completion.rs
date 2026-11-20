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
    out.write_all(&script)
}

#[derive(Serialize, Default)]
struct Options {
    commands: Vec<String>,
    flags: Vec<String>,
    takes_value: Vec<String>,
    choices: BTreeMap<String, Vec<String>>,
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
