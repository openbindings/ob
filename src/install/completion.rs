//! Completions come from the same built clap tree as argument parsing, with
//! corrections clap's generators cannot express: an option whose value must
//! be attached with `=` is completed as a flag, a URL argument offers only
//! the schemes ob reads, bash falls back to file names wherever a word that
//! is not an option is expected, and zsh still offers options after a
//! repeatable positional.
use clap::{Command, ValueHint};
use clap_complete::Shell;
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{self, Write},
};

/// The URL schemes ob reads (R1): what a URL argument completes to.
const SCHEMES: [&str; 2] = ["http://", "https://"];

pub(crate) fn write(shell: &str, command: &mut Command, out: &mut impl Write) -> io::Result<()> {
    command.build();
    if shell == "powershell" {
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
    let mut model = attached(command.clone());
    let mut script = Vec::new();
    clap_complete::generate(shell, &mut model, "ob", &mut script);
    let script = String::from_utf8(script).map_err(io::Error::other)?;
    let script = match shell {
        Shell::Bash => bash(&script, &urls(&model)),
        Shell::Zsh => zsh(&script),
        _ => script,
    };
    out.write_all(script.as_bytes())?;
    if shell == Shell::Fish {
        deep_fish(&model, &mut Vec::new(), out)?;
        for path in urls(&model) {
            writeln!(
                out,
                "complete -c ob -n \"{}\" -f -a \"{}\"",
                fish_condition(&path),
                SCHEMES.join(" ")
            )?;
        }
    }
    Ok(())
}

/// An option whose value is optional and must follow `=` in the same word,
/// such as `--examples` or `--examples=false`, takes no value from the next word,
/// so to a shell it is a flag: completing after it offers what follows it,
/// never its values as separate words. This copy only generates scripts.
fn attached(command: Command) -> Command {
    command
        .mut_args(|arg| {
            let optional = arg.get_num_args().is_some_and(|n| n.min_values() == 0);
            if arg.is_positional() || !arg.is_require_equals_set() || !optional {
                return arg;
            }
            arg.num_args(0)
                .require_equals(false)
                .value_hint(ValueHint::Unknown)
        })
        .mut_subcommands(attached)
}

/// The paths, below `ob`, of the commands with a URL argument.
fn urls(command: &Command) -> BTreeSet<Vec<String>> {
    fn visit(command: &Command, path: &mut Vec<String>, found: &mut BTreeSet<Vec<String>>) {
        if command
            .get_positionals()
            .any(|arg| arg.get_value_hint() == ValueHint::Url)
        {
            found.insert(path.clone());
        }
        for child in command.get_subcommands() {
            path.push(child.get_name().to_owned());
            visit(child, path, found);
            path.pop();
        }
    }
    let mut found = BTreeSet::new();
    visit(command, &mut Vec::new(), &mut found);
    found
}

/// clap's bash completer offers a command's options for any word that is
/// not an option's value, so bash never falls back to file names, and it
/// offers the options of a URL argument's command where the URL goes. Each
/// command's block then offers its options only for a word that starts
/// with `-`; any other word gets the command's subcommands and its
/// positionals' fixed values, or URL schemes, or nothing, so that bash
/// completes file names (`complete -o default`).
fn bash(script: &str, urls: &BTreeSet<Vec<String>>) -> String {
    // clap names each command's block after its path.
    let labels: BTreeSet<String> = urls
        .iter()
        .map(|path| {
            let mut label = String::from("ob");
            for name in path {
                label.push_str("__subcmd__");
                label.push_str(&name.replace('-', "__subcmd__"));
            }
            label
        })
        .collect();
    let mut out = String::with_capacity(script.len());
    let mut label = "";
    let mut words = String::new();
    let mut url = false;
    for line in script.split_inclusive('\n') {
        let body = line.trim_end_matches('\n');
        if let Some(name) = body
            .strip_prefix("        ")
            .and_then(|l| l.strip_suffix(')'))
            .filter(|l| !l.starts_with(' ') && !l.contains([' ', '"', ',']))
        {
            label = name;
        } else if let Some(opts) = body
            .strip_prefix("            opts=\"")
            .and_then(|l| l.strip_suffix('"'))
        {
            url = labels.contains(label);
            let mut list: Vec<&str> = opts.split(' ').filter(|w| !w.starts_with('-')).collect();
            if url {
                list.extend(SCHEMES);
            }
            words = list.join(" ");
        } else if body.starts_with("            if [[ ${cur} == -* || ${COMP_CWORD} -eq ") {
            out.push_str("            if [[ ${cur} == -* ]] ; then\n");
            continue;
        } else if body == "            COMPREPLY=( $(compgen -W \"${opts}\" -- \"${cur}\") )" {
            if words.is_empty() {
                out.push_str("            COMPREPLY=()\n");
            } else {
                out.push_str(&format!(
                    "            COMPREPLY=( $(compgen -W \"{words}\" -- \"${{cur}}\") )\n"
                ));
            }
            if url {
                out.push_str(
                    "            if [[ \"${BASH_VERSINFO[0]}\" -ge 4 ]]; then\n                \
                     compopt -o nospace\n            fi\n",
                );
            }
            continue;
        }
        out.push_str(line);
    }
    out
}

/// Two corrections to clap's zsh specs. A URL argument offers the schemes
/// ob reads, with no space after one, where `_urls` offered file:, ftp://
/// and gopher:// too. A repeatable positional, such as validate's
/// documents, is `*:` rather than `*::`, which made `_arguments` stop
/// offering options once one document was given.
fn zsh(script: &str) -> String {
    let script = script.replace(
        ":_urls'",
        ":{_wanted urls expl URL compadd -S \"\" -- http\\:// https\\://}'",
    );
    script
        .split_inclusive('\n')
        .map(|line| match line.strip_prefix("'*::") {
            Some(rest) if !rest.starts_with(':') => format!("'*:{rest}"),
            _ => line.to_owned(),
        })
        .collect()
}

/// The condition clap's fish script uses for the command at `path`.
fn fish_condition(path: &[String]) -> String {
    match path.split_first() {
        None => "__fish_ob_needs_command".to_owned(),
        Some((root, rest)) => format!(
            "__fish_ob_using_subcommand {root}{}",
            rest.iter()
                .map(|name| format!("; and __fish_seen_subcommand_from {name}"))
                .collect::<String>()
        ),
    }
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
        let owned: Vec<String> = path.iter().map(|name| (*name).to_owned()).collect();
        let condition = fish_condition(&owned);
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
    /// Fixed values of a positional argument, such as completion's <shell>,
    /// or the URL schemes ob reads for a URL argument.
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
            if arg.get_value_hint() == ValueHint::Url {
                options.values.extend(SCHEMES.map(str::to_owned));
            }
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
