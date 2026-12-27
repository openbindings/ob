//! Completions come from the same built clap tree as argument parsing, with
//! corrections clap's generators cannot express: an option whose value must
//! be attached with `=` is completed as a flag, a URL argument offers only
//! the schemes ob reads, bash offers file names only where a file goes (a
//! positional that takes a document or a path, or a value given as @FILE),
//! folder names where only a folder goes, and a positional's fixed values only
//! at its place, completes a value attached with `=` (`--format=json`) as its
//! option's, and quotes a file name and marks a directory itself where readline
//! cannot (bash 3, which has no compopt, and after an @), and zsh still offers
//! options after a repeatable positional and completes a value given as @FILE as
//! bash does.
//!
//! Shortcuts, and the commands of files and of registered interfaces, are in no
//! script, since they come and go. For a line that is not plainly one of ob's own
//! commands, a script asks ob while Tab is pressed ([answer]). The name of a file
//! that goes first is the shell's to complete, where no command begins so.
use super::interfaces::{operations, paths, run};
use crate::syntax;
use clap::{Command, ValueHint};
use clap_complete::Shell;
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    io::{self, Write},
};

/// The URL schemes ob reads (R1): what a URL argument completes to.
const SCHEMES: [&str; 2] = ["http://", "https://"];

/// How a script asks for the words of files and registered interfaces:
/// `ob ob-complete --last=<word> [<word before it>...]`. The last word is
/// attached since a shell can drop an empty one. This is for the scripts of
/// the same ob alone, and may change with them: it is no command, and no page
/// names it. No registered interface's path can start with it, as with any `ob-` word.
pub(crate) const ASK: &str = "ob-complete";

/// Answers with a line for each word: the word, a tab, and one line about it,
/// which may be empty. No shell reads anything into the word, and nothing in
/// the line reaches a terminal raw. The status is 0 where only these words can
/// stand there, and 1 where those of the script can too.
pub(crate) fn answer(root: &Command, asked: &[OsString], out: &mut impl Write) -> io::Result<u8> {
    let mut words: Vec<_> = (asked.iter())
        .map(|word| word.to_string_lossy().into_owned())
        .collect();
    let last = match words.first().and_then(|word| word.strip_prefix("--last=")) {
        Some(last) => last.to_owned(),
        None => return Ok(1),
    };
    words.remove(0);
    let (found, own) = run::complete(root, &words, &last);
    for candidate in found {
        let said = operations::line(candidate.description.as_deref());
        writeln!(out, "{}\t{said}", candidate.word)?;
    }
    out.flush()?;
    Ok(own.into())
}

/// ob's own commands that no registered interface can have, for which a script need
/// not ask. `ob help` takes the command of a registered interface too.
fn own(command: &Command) -> String {
    let names = command.get_subcommands().map(Command::get_name);
    let own: Vec<_> = names
        .filter(|name| paths::fixed(name) && *name != "help")
        .collect();
    own.join(" ")
}

/// Those of them that take no interface either, for which no script asks. After each
/// other one a shortcut can stand.
fn alone(command: &Command) -> String {
    let own: Vec<_> = (own(command).split(' '))
        .filter(|name| {
            let words = [name, "word", "word", "word"];
            let below = command.find_subcommand(name).into_iter();
            let mut below = below.flat_map(Command::get_subcommands);
            syntax::interfaces_read(command, &words).is_empty()
                && !below.any(|sub| {
                    let words = [name, sub.get_name(), "word", "word"];
                    !syntax::interfaces_read(command, &words).is_empty()
                })
        })
        .map(str::to_owned)
        .collect();
    own.join(" ")
}

pub(crate) fn write(shell: &str, command: &mut Command, out: &mut impl Write) -> io::Result<()> {
    command.build();
    let (own, alone) = (own(command), alone(command));
    if shell == "powershell" {
        let mut tree = BTreeMap::new();
        collect(command, "ob".to_owned(), &mut tree);
        let json = serde_json::to_string(&tree)?.replace('\'', "''");
        return out.write_all(
            include_str!("powershell.ps1")
                .replace("__OB_COMMANDS__", &json)
                .replace("__OB_ALONE__", &alone)
                .as_bytes(),
        );
    }
    let shell = shell
        .parse::<Shell>()
        .map_err(|_| io::Error::other("unknown completion shell"))?;
    let mut model = attached(crate::commands::described(command.clone()));
    let mut script = Vec::new();
    clap_complete::generate(shell, &mut model, "ob", &mut script);
    let script = String::from_utf8(script).map_err(io::Error::other)?;
    let script = match shell {
        Shell::Bash => bash(&script, &blocks(&model)),
        Shell::Zsh => zsh(&script),
        _ => script,
    };
    out.write_all(script.replace("__OB_ALONE__", &alone).as_bytes())?;
    if shell == Shell::Fish {
        let asks = FISH_INTERFACES.replace("__OB_ALONE__", &alone);
        out.write_all(asks.replace("__OB_OWN__", &own).as_bytes())?;
        deep_fish(&model, &mut Vec::new(), out)?;
        // The rules above offer no file name beside ob's words, and -F does.
        for (hint, offers) in [
            (ValueHint::Url, format!("-f -a \"{}\"", SCHEMES.join(" "))),
            (ValueHint::FilePath, "-F".to_owned()),
            (
                ValueHint::DirPath,
                "-f -a \"(__fish_complete_directories)\"".to_owned(),
            ),
        ] {
            for path in taking(&model, hint) {
                let condition = fish_condition(&path);
                writeln!(out, "complete -c ob -n \"{condition}\" {offers}")?;
            }
        }
    }
    Ok(())
}

/// An option whose value is optional and must follow `=` in the same word,
/// such as `--apply` or `--apply=<entry>`, takes no value from the next word,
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

/// The paths, below `ob`, of the commands with an argument of this kind.
fn taking(command: &Command, hint: ValueHint) -> BTreeSet<Vec<String>> {
    fn visit(
        command: &Command,
        hint: ValueHint,
        path: &mut Vec<String>,
        found: &mut BTreeSet<Vec<String>>,
    ) {
        if takes_argument(command, hint) {
            found.insert(path.clone());
        }
        for child in command.get_subcommands() {
            path.push(child.get_name().to_owned());
            visit(child, hint, path, found);
            path.pop();
        }
    }
    let mut found = BTreeSet::new();
    visit(command, hint, &mut Vec::new(), &mut found);
    found
}
fn takes_argument(command: &Command, hint: ValueHint) -> bool {
    (command.get_positionals()).any(|arg| arg.get_value_hint() == hint)
}

/// What a word can be at one position: a file name, a JSON value that may
/// be given as @FILE, or something no file name can be.
#[derive(Clone, Copy, PartialEq)]
enum Takes {
    File,
    Folder,
    Value,
    Other,
}
fn takes(arg: &clap::Arg) -> Takes {
    let names = arg.get_value_names().unwrap_or_default();
    if arg.get_value_hint() == ValueHint::FilePath {
        Takes::File
    } else if arg.get_value_hint() == ValueHint::DirPath {
        Takes::Folder
    } else if names.iter().any(|n| n.as_str() == "value") {
        Takes::Value
    } else {
        Takes::Other
    }
}
/// One command's bash block: how many words name it, the options that take
/// their value from the next word, what each positional takes (the last
/// repeating when it is repeatable), the options whose value may be
/// @FILE (always, for `@FILE|-`), and whether a positional is a URL.
#[derive(Default)]
struct Block {
    depth: usize,
    separate: Vec<String>,
    /// Two-word registrations take an identifier followed by a file.
    registrations: Vec<String>,
    positionals: Vec<Takes>,
    repeats: bool,
    at_files: BTreeMap<String, bool>,
    url: bool,
    /// Each positional's fixed values, such as completion's shells.
    fixed: Vec<Vec<String>>,
}
fn blocks(command: &Command) -> BTreeMap<String, Block> {
    fn visit(command: &Command, label: String, depth: usize, found: &mut BTreeMap<String, Block>) {
        let mut block = Block {
            depth,
            ..Block::default()
        };
        for arg in command.get_arguments() {
            if arg.is_positional() {
                block.positionals.push(takes(arg));
                block.fixed.push(
                    arg.get_possible_values()
                        .iter()
                        .filter(|v| !v.is_hide_set())
                        .map(|v| v.get_name().to_owned())
                        .collect(),
                );
                block.repeats = arg.get_num_args().is_some_and(|n| n.max_values() > 1);
                block.url |= arg.get_value_hint() == ValueHint::Url;
                continue;
            }
            // A flag, or a value that must follow = in the same word, takes
            // nothing from the next word (`attached` made both flags).
            let separate = arg.get_action().takes_values()
                && !arg.is_require_equals_set()
                && arg.get_num_args().is_none_or(|n| n.max_values() > 0);
            if !separate {
                continue;
            }
            let names: Vec<String> = arg
                .get_long()
                .map(|n| format!("--{n}"))
                .into_iter()
                .chain(arg.get_short().map(|n| format!("-{n}")))
                .collect();
            let always = arg
                .get_value_names()
                .is_some_and(|v| v.iter().any(|n| n.as_str() == "@FILE|-"));
            if always || takes(arg) == Takes::Value {
                for name in &names {
                    block.at_files.insert(name.clone(), always);
                }
            }
            if arg.get_num_args().is_some_and(|n| n.min_values() == 2) {
                block.registrations.extend(names);
            } else {
                block.separate.extend(names);
            }
        }
        for child in command.get_subcommands() {
            let name = child.get_name();
            visit(
                child,
                format!("{label}__subcmd__{}", name.replace('-', "__subcmd__")),
                depth + 1,
                found,
            );
        }
        found.insert(label, block);
    }
    let mut found = BTreeMap::new();
    visit(command, "ob".to_owned(), 0, &mut found);
    found
}

/// Helpers the bash blocks call: the index of the positional the current
/// word is, and the files a word completes to, plain or after an @.
const BASH_HELPERS: &str = r#"# The index, from 0, of the positional argument the word being completed
# is: the words after the command's own that are neither an option nor the
# value of one of the options named in $2, everything after -- counting.
# A value attached to its option with =, which bash 4 and later split into
# the option, = and the value (COMP_WORDBREAKS), is the option's: -1 when
# it is the word being completed.
_ob_positional() {
    local takes=" $2 " pairs=" $3 " i n=0 skip=0 rest=0 file=0 w
    if [[ ${COMP_WORDS[COMP_CWORD]} == -?*=* ]] ||
        [[ ${COMP_WORDS[COMP_CWORD]} == = && ${COMP_WORDS[COMP_CWORD-1]} == -?* ]] ||
        [[ ${COMP_WORDS[COMP_CWORD-1]} == = && ${COMP_WORDS[COMP_CWORD-2]} == -?* ]]; then
        echo -1
        return
    fi
    for ((i = $1 + 1; i < COMP_CWORD; i++)); do
        w="${COMP_WORDS[i]}"
        if ((rest)); then
            n=$((n + 1))
        elif [[ $w == = && ${COMP_WORDS[i-1]} == -?* ]]; then
            skip=1
        elif ((skip)); then
            skip=$((skip - 1))
        elif [[ $w == -- ]]; then
            rest=1
        elif [[ $pairs == *" $w "* ]]; then
            skip=2
            file=$((i + 2))
        elif [[ $takes == *" $w "* ]]; then
            skip=1
        elif [[ $w == -?* ]]; then
            :
        else
            n=$((n + 1))
        fi
    done
    if ((file && file == COMP_CWORD)); then
        echo -2
    else
        echo "$n"
    fi
}
# Sets _ob_word to file name $1, which compgen gave for the word being
# completed, as the word to insert, as compopt -o filenames has readline
# insert it: a directory, one of the names on the lines of $2, ends in /,
# and the name is quoted for the shell, a leading ~ or ~user left to expand,
# or, after a quote that opens the word, quoted for inside it, which
# readline closes.
_ob_quote() {
    local name="$1" tilde="" q
    [[ $2 == *$'\n'"$name"$'\n'* ]] && name="$name/"
    # Each replacement is a variable: bash 3 keeps a quoted replacement's
    # backslashes.
    case ${COMP_WORDS[COMP_CWORD]} in
        \'*)
            q="'\\''"
            _ob_word="${name//\'/$q}"
            ;;
        \"*)
            q='\\'
            name="${name//\\/$q}"
            q='\"'
            name="${name//\"/$q}"
            q='\$'
            name="${name//\$/$q}"
            q='\`'
            _ob_word="${name//\`/$q}"
            ;;
        *)
            if [[ $name == \~* ]]; then
                tilde="${name%%/*}"
                name="${name#"$tilde"}"
            fi
            if [[ -n $name ]]; then
                printf -v _ob_word '%s%q' "$tilde" "$name"
            else
                _ob_word="$tilde"
            fi
            ;;
    esac
}
# File names for the word being completed, added to COMPREPLY. bash 4 and
# later have readline quote each and mark a directory (compopt -o
# filenames); bash 3 has no compopt, so _ob_quote does. After an opening
# double quote _ob_quote does on every bash: bash 5.2's readline leaves a $
# in a name unescaped there, so the shell would expand it. With -d, only
# directories.
_ob_files() {
    local f dirs _ob_word kind="${1:--f}"
    if [[ "${BASH_VERSINFO[0]}" -ge 4 && ${COMP_WORDS[COMP_CWORD]} != \"* ]]; then
        while IFS= read -r f; do
            [[ -n $f ]] && COMPREPLY+=("$f")
        done < <(compgen "$kind" -- "${cur}")
        compopt -o filenames
        return
    fi
    dirs=$'\n'"$(compgen -d -- "${cur}")"$'\n'
    while IFS= read -r f; do
        [[ -n $f ]] || continue
        _ob_quote "$f" "$dirs"
        COMPREPLY+=("$_ob_word")
    done < <(compgen "$kind" -- "${cur}")
}
# File names after an @, for a value given as @FILE: the whole reply. The
# @ is no file name's, so readline must not quote the reply as one; each
# name after it is quoted as _ob_quote words it, on every bash.
_ob_at_files() {
    local f dirs _ob_word
    COMPREPLY=()
    dirs=$'\n'"$(compgen -d -- "${cur#@}")"$'\n'
    while IFS= read -r f; do
        [[ -n $f ]] || continue
        _ob_quote "$f" "$dirs"
        COMPREPLY+=("@$_ob_word")
    done < <(compgen -f -- "${cur#@}")
    if [[ "${BASH_VERSINFO[0]}" -ge 4 && ${#COMPREPLY[@]} -eq 1 && ${COMPREPLY[0]} == */ ]]; then
        compopt -o nospace
    fi
}
# Completes a word of ob: _ob for ob's own commands, and ob itself for those
# of a file or a registered interface. ob gives a line for each word, the word
# before a tab, and its status is 0 where only these can stand there. A file can
# go first too, and is offered where no command begins so.
_ob_or_interface() {
    # The person's own may split nothing at a space.
    local IFS=$' \t\n'
    local line="${COMP_LINE:0:COMP_POINT}" words=() n=-1 i cur found only
    if [[ $COMP_CWORD -gt 1 && " __OB_ALONE__ " == *" ${COMP_WORDS[1]} "* ]]; then
        _ob "$@"
        return
    fi
    # COMP_WORDS is split at = and : as well: join what has no space between.
    for ((i = 0; i <= COMP_CWORD; i++)); do
        if [[ $n -lt 0 || $line == [[:space:]]* ]]; then
            line="${line#"${line%%[![:space:]]*}"}"
            n=$((n + 1))
            words[n]=""
        fi
        ((i < COMP_CWORD)) || break
        words[n]="${words[n]}${COMP_WORDS[i]}"
        line="${line#"${COMP_WORDS[i]}"}"
    done
    cur="${words[n]}$line"
    unset "words[n]"
    # A word before it can be a file, whose name bash gives as it was typed. Its
    # quotes go, and nothing in it is expanded.
    words=("${words[@]//[\\\"\']/}")
    found="$(command ob ob-complete "--last=$cur" "${words[@]:1}" 2>/dev/null </dev/null)"
    only=$?
    COMPREPLY=()
    ((only == 0)) || _ob "$@"
    # readline replaces only what follows the last = or :, which is $2.
    cur="${cur%"$2"}"
    while IFS=$'\t' read -r i _; do
        [[ -n $i ]] && COMPREPLY+=("${i#"$cur"}")
    done < <(printf '%s\n' "$found")
    if ((COMP_CWORD == 1 && ${#COMPREPLY[@]} == 0)); then
        cur="$2"
        _ob_files
    fi
}
"#;

/// Read a value attached to its option with `=`, such as `--format=json`,
/// as that option's value, as zsh and fish do. bash 4 and later split the
/// word at the `=`, which COMP_WORDBREAKS holds, so the `=` is the word
/// being completed or the one before it; bash 3 keeps the word whole, and
/// readline replaces only what follows the `=`. clap's completer takes
/// `prev` for the option, so `--format=` offered file names.
const ATTACHED_VALUE: &str = r#"    # bash 4 and later split an @ from the word after it (COMP_WORDBREAKS),
    # though $2 is the whole @FILE value: join the @ back to its value, or,
    # for an attached =@, part it from the = as a value of its own.
    if [[ "${BASH_VERSINFO[0]}" -ge 4 ]]; then
        if [[ ${COMP_WORDS[COMP_CWORD]} == =@ ]]; then
            COMP_WORDS=("${COMP_WORDS[@]:0:COMP_CWORD}" "=" "@" "${COMP_WORDS[@]:COMP_CWORD+1}")
            COMP_CWORD=$((COMP_CWORD + 1))
            prev="="
        elif [[ $2 == @* && ${COMP_WORDS[COMP_CWORD]} != @* && ${COMP_WORDS[COMP_CWORD-1]} == *@ ]]; then
            COMP_WORDS[COMP_CWORD]="@${COMP_WORDS[COMP_CWORD]}"
            if [[ ${COMP_WORDS[COMP_CWORD-1]} == @ ]]; then
                COMP_WORDS=("${COMP_WORDS[@]:0:COMP_CWORD-1}" "${COMP_WORDS[@]:COMP_CWORD}")
                COMP_CWORD=$((COMP_CWORD - 1))
            else
                COMP_WORDS[COMP_CWORD-1]="${COMP_WORDS[COMP_CWORD-1]%@}"
            fi
            prev="${COMP_WORDS[COMP_CWORD-1]}"
        fi
    fi
    if [[ ${COMP_WORDS[COMP_CWORD]} == = && ${prev} == -?* ]]; then
        cur=""
    elif [[ ${prev} == = && ${COMP_CWORD} -ge 2 && ${COMP_WORDS[COMP_CWORD-2]} == -?* ]]; then
        prev="${COMP_WORDS[COMP_CWORD-2]}"
    elif [[ ${cur} == -?*=* && $2 != *=* ]]; then
        prev="${cur%%=*}"
        cur="${cur#*=}"
    fi
"#;

/// clap's bash completer offers a command's options for any word that is
/// not an option's value, and registers `complete -o default`, so a word
/// with no candidates completes file names wherever it is. Each command's
/// block now offers its options only for a word that starts with `-`; any
/// other word gets the command's subcommands and its positionals' fixed
/// values, or URL schemes, and file names only when the positional it is
/// takes a file, or an @FILE value. An option's value completes files only
/// when the option takes a path, or, after an @, a value given as @FILE.
fn bash(script: &str, blocks: &BTreeMap<String, Block>) -> String {
    let none = Block::default();
    let mut out = String::with_capacity(script.len() + BASH_HELPERS.len());
    out.push_str(BASH_HELPERS);
    let mut block = &none;
    let mut words = String::new();
    let mut option = String::new();
    // The rest of an option's arm after its reply was replaced whole.
    let mut replaced = false;
    for line in script.split_inclusive('\n') {
        let body = line.trim_end_matches('\n');
        if replaced {
            replaced = body != "                    return 0";
            continue;
        }
        if let Some(name) = body
            .strip_prefix("        ")
            .and_then(|l| l.strip_suffix(')'))
            .filter(|l| !l.starts_with(' ') && !l.contains([' ', '"', ',']))
        {
            block = blocks.get(name).unwrap_or(&none);
        } else if let Some(name) = body
            .strip_prefix("                ")
            .and_then(|l| l.strip_suffix(')'))
            .filter(|l| l.starts_with('-') && !l.contains([' ', '"']))
        {
            option = name.to_owned();
        } else if let Some(opts) = body
            .strip_prefix("            opts=\"")
            .and_then(|l| l.strip_suffix('"'))
        {
            // A positional's fixed values are offered only at its place.
            let mut list: Vec<&str> = opts
                .split(' ')
                .filter(|w| !w.starts_with('-'))
                .filter(|w| !block.fixed.iter().flatten().any(|v| v == w))
                .collect();
            if block.url {
                list.extend(SCHEMES);
            }
            words = list.join(" ");
        } else if body == "    prev=\"$3\"" {
            out.push_str(line);
            out.push_str(ATTACHED_VALUE);
            continue;
        } else if body.starts_with("            if [[ ${cur} == -* || ${COMP_CWORD} -eq ") {
            out.push_str("            if [[ ${cur} == -* ]] ; then\n");
            continue;
        } else if body == "                    COMPREPLY=(\"${cur}\")" {
            match block.at_files.get(&option) {
                Some(true) => {
                    out.push_str(
                        "                    _ob_at_files\n                    return 0\n",
                    );
                    replaced = true;
                    continue;
                }
                Some(false) => {
                    out.push_str(
                        "                    if [[ ${cur} == @* ]]; then\n                        \
                         _ob_at_files\n                        return 0\n                    fi\n",
                    );
                }
                None => (),
            }
        } else if body == "            COMPREPLY=( $(compgen -W \"${opts}\" -- \"${cur}\") )" {
            if words.is_empty() {
                out.push_str("            COMPREPLY=()\n");
            } else {
                out.push_str(&format!(
                    "            COMPREPLY=( $(compgen -W \"{words}\" -- \"${{cur}}\") )\n"
                ));
            }
            out.push_str(&positional_files(block));
            if block.url {
                out.push_str(
                    "            if [[ \"${BASH_VERSINFO[0]}\" -ge 4 ]]; then\n                \
                     compopt -o nospace\n            fi\n",
                );
            }
            continue;
        } else if body.starts_with("    complete -F _ob ") {
            // Never fall back to file names: each block offers them where
            // a file goes.
            let mut kept = Vec::new();
            let mut words = body.split_whitespace().peekable();
            while let Some(word) = words.next() {
                if word == "-o"
                    && words
                        .peek()
                        .is_some_and(|o| matches!(*o, "bashdefault" | "default"))
                {
                    words.next();
                } else if word == "_ob" {
                    kept.push("_ob_or_interface");
                } else {
                    kept.push(word);
                }
            }
            out.push_str(&format!("    {}\n", kept.join(" ")));
            continue;
        }
        out.push_str(line);
    }
    out
}

/// The lines that add, for a word at a positional, its fixed values, file
/// names where it takes a file, or @FILE names where it takes a JSON
/// value: nothing when no positional of the command needs any.
fn positional_files(block: &Block) -> String {
    let last = block.positionals.len().saturating_sub(1);
    let place = |i: usize| {
        if block.repeats && i == last {
            format!("n >= {i}")
        } else {
            format!("n == {i}")
        }
    };
    let at = |kind: Takes| {
        block
            .positionals
            .iter()
            .enumerate()
            .filter(|(_, t)| **t == kind)
            .map(|(i, _)| place(i))
            .collect::<Vec<_>>()
            .join(" || ")
    };
    let (files, values) = (at(Takes::File), at(Takes::Value));
    let folders = at(Takes::Folder);
    let fixed: Vec<_> = block
        .fixed
        .iter()
        .enumerate()
        .filter(|(_, words)| !words.is_empty())
        .collect();
    if files.is_empty() && folders.is_empty() && values.is_empty() && fixed.is_empty() {
        return String::new();
    }
    let mut lines = format!(
        "            local n\n            n=$(_ob_positional {} \"{}\" \"{}\")\n",
        block.depth,
        block.separate.join(" "),
        block.registrations.join(" ")
    );
    if !block.registrations.is_empty() {
        lines.push_str("            if (( n == -2 )); then\n                _ob_files\n                return 0\n            fi\n");
    }
    for (i, words) in fixed {
        lines.push_str(&format!(
            "            if (( {} )); then\n                \
             COMPREPLY+=( $(compgen -W \"{}\" -- \"${{cur}}\") )\n            fi\n",
            place(i),
            words.join(" ")
        ));
    }
    if !values.is_empty() {
        lines.push_str(&format!(
            "            if (( {values} )) && [[ ${{cur}} == @* ]]; then\n                \
             _ob_at_files\n                return 0\n            fi\n"
        ));
    }
    for (places, call) in [(files, "_ob_files"), (folders, "_ob_files -d")] {
        if !places.is_empty() {
            lines.push_str(&format!(
                "            if (( {places} )); then\n                {call}\n            fi\n"
            ));
        }
    }
    lines
}

/// The zsh functions that complete a value given as @FILE, as bash does:
/// file names after an @; for a value that is always @FILE or -, every
/// word's file names with their @. `_arguments` passes its compadd options
/// on, so the functions hand them to `_files`.
const ZSH_AT_FILES: &str = r#"
# File names after an @, for a value given as @FILE.
_ob_at_files() {
    compset -P '@' && _files "$@"
}
# File names with their @, for a value that is always @FILE or -.
_ob_at_files_always() {
    compset -P '@' || IPREFIX+='@'
    _files "$@"
}
"#;

/// The zsh function that completes a word of ob: `_ob_own`, as clap wrote it,
/// for ob's own commands, and ob itself for those of a file or a registered
/// interface.
const ZSH_INTERFACES: &str = r#"
_ob() {
    local -i more=0 ret=0
    _ob_interfaces && return
    # zsh tries its other ways to match only where this reports that none did.
    _ob_own "$@" || (( more )) || ret=1
    # A file can go first too, where no command begins so.
    (( CURRENT > 2 || compstate[nmatches] )) && return ret
    _files
}
# The words of files and registered interfaces: a line for each, with a tab between
# the word and what it is. The status is 0 where only these can stand there.
_ob_interfaces() {
    (( CURRENT > 1 )) || return 1
    (( CURRENT > 2 )) && [[ " __OB_ALONE__ " == *" $words[2] "* ]] && return 1
    local found line word said
    local -a before all
    local -i only
    before=("${(@Q)words[2,CURRENT-1]}")
    (( CURRENT > 2 )) || before=()
    found="$(command ob ob-complete "--last=${(Q)PREFIX}" "${before[@]}" 2>/dev/null </dev/null)"
    only=$?
    for line in "${(@f)found}"; do
        word="${line%%$'\t'*}" said="${line#*$'\t'}"
        # _describe reads a backslash as escaping what follows it.
        said="${said//\\/\\\\}"
        [[ -n $word ]] && all+=("${word//:/\\:}${said:+:$said}")
    done
    (( $#all )) && _describe -t interfaces 'command of an interface' all && more=1
    return only
}
"#;

/// The fish functions that ask ob for the words of files and registered
/// interfaces, in the form fish reads: a word, a tab and what it is. A file can
/// go first too, and is offered where no command of ob begins so.
const FISH_INTERFACES: &str = r#"
function __fish_ob_may_be_interface
    set -l words (commandline -opc)
    not contains -- "$words[2]" __OB_ALONE__
end
function __fish_ob_interfaces
    set -l words (commandline -opc)
    set -l last (commandline -ct)
    set -e words[1]
    command ob ob-complete "--last=$last" $words 2>/dev/null </dev/null
end
complete -c ob -n "__fish_ob_may_be_interface" -f -a "(__fish_ob_interfaces)"
function __fish_ob_may_be_file
    set -l words (commandline -opc)
    set -l last (commandline -ct)
    test (count $words) -eq 1; and test -n "$last"
    and not string match -q -- "$last*" __OB_OWN__ help
end
complete -c ob -n "__fish_ob_may_be_file" -F
"#;

/// Three corrections to clap's zsh specs. A URL argument offers the schemes
/// ob reads, with no space after one, where `_urls` offered file:, ftp://
/// and gopher:// too. A repeatable positional, such as validate's
/// documents, is `*:` rather than `*::`, which made `_arguments` stop
/// offering options once one document was given. A value that may be
/// given as @FILE completes file names after its @, as in bash: one whose
/// value name is `value` (a JSON value), or `@FILE|-`.
fn zsh(script: &str) -> String {
    let script = script.replace(
        ":_urls'",
        ":{_wanted urls expl URL compadd -S \"\" -- http\\:// https\\://}'",
    );
    let script = script.replacen(
        "autoload -U is-at-least\n",
        &format!("autoload -U is-at-least\n{ZSH_AT_FILES}{ZSH_INTERFACES}"),
        1,
    );
    let script = script.replacen("\n_ob() {\n    typeset", "\n_ob_own() {\n    typeset", 1);
    script
        .split_inclusive('\n')
        .map(|line| {
            let line = match line.strip_prefix("'*::") {
                Some(rest) if !rest.starts_with(':') => format!("'*:{rest}"),
                _ => line.to_owned(),
            };
            // clap repeats the first placeholder for a two-word option.
            let line = line.replace("]:uri::uri:'", "]:uri::file:_files'");
            at_files(&line).unwrap_or(line)
        })
        .collect()
}
/// A zsh spec line whose value takes @FILE, with `_ob_at_files` as its
/// action in place of none: an option's `]:<name>:'`, or a positional's
/// `:<name> -- <description>:'`.
fn at_files(line: &str) -> Option<String> {
    let body = line.trim_end_matches('\n').strip_suffix(" \\")?;
    let spec = body.strip_suffix(":'")?;
    let name = match spec.rfind("]:") {
        Some(i) => &spec[i + 2..],
        None => spec
            .trim_start_matches(['\'', '*', ':'])
            .split(" -- ")
            .next()?,
    };
    let action = match name {
        "value" => "_ob_at_files",
        "@FILE|-" => "_ob_at_files_always",
        _ => return None,
    };
    let end = &line[body.len()..];
    Some(format!("{spec}:{action}'{end}"))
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
    /// Whether an argument is a file.
    files: bool,
}
fn collect(command: &Command, path: String, tree: &mut BTreeMap<String, Options>) {
    let mut options = Options {
        files: takes_argument(command, ValueHint::FilePath),
        ..Options::default()
    };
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
