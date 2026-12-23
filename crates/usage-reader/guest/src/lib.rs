//! Reads one Usage file with Usage's own parser and writes the facts that a call needs.
//!
//! It runs as a WebAssembly module with no imports, so it reaches no file, process,
//! environment or clock, whatever the parser tries. It parses no command line, which is
//! where Usage would run the commands a file names.
#[path = "../../src/facts.rs"]
mod facts;
mod unknown;

use facts::*;
use std::collections::HashSet;
use unknown::{Note, Part, Reason, first};
use usage::kdl::{KdlDocument, KdlError, KdlNode};
use usage::spec::output;
use usage::{Spec, SpecArg, SpecCommand, SpecDoubleDashChoices, SpecFlag, SpecFlagAction};

/// Memory for a file, which the instance keeps until it ends.
#[unsafe(no_mangle)]
extern "C" fn reader_alloc(length: usize) -> *mut u8 {
    vec![0; length].leak().as_mut_ptr()
}

/// Read the file that `reader_alloc` made room for. The answer is JSON, with its address in
/// the high half and its length in the low half.
///
/// # Safety
/// `file` and `length` are those of a `reader_alloc` call whose memory is filled.
#[unsafe(no_mangle)]
unsafe extern "C" fn reader_read(file: *const u8, length: usize) -> u64 {
    let file = unsafe { std::slice::from_raw_parts(file, length) };
    let answer = serde_json::to_vec(&read(file)).expect("the facts are plain data");
    let answer = answer.leak();
    ((answer.as_ptr() as u64) << 32) | answer.len() as u64
}

fn read(file: &[u8]) -> Result<Cli, Refusal> {
    let text = str::from_utf8(file).map_err(|error| not_usage(&error))?;
    let document: KdlDocument = text.parse().map_err(|error: KdlError| {
        let first = error.diagnostics.first();
        first.map_or_else(
            || not_usage(&error),
            |d| not_usage(&at_line(text, d.span.offset(), &d.to_string())),
        )
    })?;
    edition(text, &document)?;
    includes(&document, "")?;
    let (spec, unknown) = unknown::read(text, &document)?;
    if spec.multicall {
        return excluded(
            "this file picks a command from the program's own name: multicall is not supported",
        );
    }
    if spec.bin.is_empty() {
        let message = "this file does not name its program: bin is missing";
        return Err(Refusal::new(Class::NotValid, message));
    }
    if spec.bin.contains(['/', '\\']) {
        let bin = &spec.bin;
        let message = format!("bin is {bin}, and it must be a program name without a path");
        return Err(Refusal::new(Class::NotValid, message));
    }
    let mut repeated = HashSet::new();
    find_repeated(&document, &mut Vec::new(), &mut repeated);
    let mut reader = Reader {
        spec: &spec,
        notes: unknown.notes,
        repeated,
        settings: settings(&document),
        commands: Vec::new(),
    };
    reader.describe(&mut vec![&spec.cmd], &mut Vec::new());
    Ok(Cli {
        bin: spec.bin.clone(),
        unknown_setting: unknown.setting,
        commands: reader.commands,
    })
}

fn at_line(text: &str, at: usize, reason: &str) -> String {
    let line = 1 + text.bytes().take(at).filter(|b| *b == b'\n').count();
    format!("line {line}: {reason}")
}

fn not_usage(reason: &dyn std::fmt::Display) -> Refusal {
    let message = format!("document is not a Usage file: {reason}");
    Refusal::new(Class::NotValid, message)
}

fn excluded<T>(message: impl Into<String>) -> Result<T, Refusal> {
    Err(Refusal::new(Class::Excluded, message))
}

/// Refuse a file for a later Usage than 7.7.0. Usage itself only logs a warning.
fn edition(text: &str, document: &KdlDocument) -> Result<(), Refusal> {
    let number = |part: &str| {
        let digits = part.bytes().all(|b| b.is_ascii_digit());
        part.parse::<u64>().ok().filter(|_| digits)
    };
    let nodes = document.nodes().iter();
    for node in nodes.filter(|n| n.name().value() == "min_usage_version") {
        // Usage says what is wrong when this is not text.
        let Some(least) = node.get(0).and_then(|least| least.as_string()) else {
            continue;
        };
        let Some(mut parts) = least.split('.').map(number).collect::<Option<Vec<_>>>() else {
            let reason = format!("min_usage_version is {least}, which is not a version");
            return Err(not_usage(&at_line(text, node.span().offset(), &reason)));
        };
        while parts.last() == Some(&0) {
            parts.pop();
        }
        if parts > vec![7, 7] {
            let message = format!("this file needs Usage {least}, and this kind reads 7.7.0");
            return Err(Refusal::new(Class::NotValid, message));
        }
    }
    Ok(())
}

/// Refuse `include`. Usage opens the file that it names.
fn includes(document: &KdlDocument, parent: &str) -> Result<(), Refusal> {
    for node in document.nodes() {
        let name = node.name().value();
        // The nodes in `default` are values.
        if name == "include" && parent != "default" {
            let other = node.get("file").and_then(|file| file.as_string());
            let other = other.unwrap_or(first(node));
            return excluded(format!(
                "this file includes another file, {other}: include is not supported"
            ));
        }
        node.children()
            .map_or(Ok(()), |below| includes(below, name))?;
    }
    Ok(())
}

/// Add the path of every command that `document`, which declares the commands below `path`,
/// has more than once. Usage keeps the last one and does not say so.
fn find_repeated(document: &KdlDocument, path: &mut Vec<String>, found: &mut HashSet<Vec<String>>) {
    let mut seen = HashSet::new();
    let command = |n: &&KdlNode| n.name().value() == "cmd";
    for node in document.nodes().iter().filter(command) {
        path.push(first(node).into());
        if !seen.insert(first(node)) {
            found.insert(path.clone());
        }
        if let Some(below) = node.children() {
            find_repeated(below, path, found);
        }
        path.pop();
    }
}

/// The settings of a file with the flags that each names. Usage keeps only the last `config`,
/// and the last `prop` of a name. A setting counts wherever it stands.
fn settings(document: &KdlDocument) -> Vec<(&str, Vec<&str>)> {
    fn named<'a>(nodes: &'a [KdlNode], name: &str) -> impl Iterator<Item = &'a KdlNode> {
        nodes.iter().filter(move |n| n.name().value() == name)
    }
    fn below(node: &KdlNode) -> &[KdlNode] {
        node.children().map_or(&[], KdlDocument::nodes)
    }
    let mut settings = Vec::new();
    for prop in named(document.nodes(), "config").flat_map(|config| named(below(config), "prop")) {
        let words = named(below(prop), "cli").flat_map(KdlNode::entries);
        let flags = words.filter_map(|e| e.value().as_string()).collect();
        settings.push((first(prop), flags));
    }
    settings
}

struct Reader<'a> {
    spec: &'a Spec,
    /// The names of the settings and the flags they name.
    settings: Vec<(&'a str, Vec<&'a str>)>,
    notes: Vec<Note>,
    repeated: HashSet<Vec<String>>,
    commands: Vec<Command>,
}

impl<'a> Reader<'a> {
    /// Add the last command of `chain`, which starts at the program, and those below it.
    /// `path` has the names of all but the first.
    fn describe(&mut self, chain: &mut Vec<&'a SpecCommand>, path: &mut Vec<String>) {
        let (command, below) = (chain[chain.len() - 1], &chain[1..]);
        let flags = self.flags(chain, path);
        let outputs = output::effective_outputs_ref(self.spec, below.iter().copied());
        let outputs = outputs.into_iter().map(|o| Output {
            refusal: self.output_refusal(chain, path, &o),
            framing: match o.framing {
                output::Framing::Text => Framing::Text,
                output::Framing::Json => Framing::Json,
                output::Framing::Jsonl => Framing::Jsonl,
            },
            name: o.name,
            default: o.default,
            select: o.select,
        });
        let exit_codes = usage::effective_exit_codes_ref(self.spec, below.iter().copied());
        let exit_codes = exit_codes.into_iter().map(|e| ExitCode {
            code: e.code,
            help: e.help,
        });
        let described = Command {
            path: path.clone(),
            aliases: [&command.aliases[..], &command.hidden_aliases].concat(),
            refusal: self.command_refusal(chain, path).err(),
            mount: !command.mounts.is_empty(),
            flags,
            args: command.args.iter().map(arg).collect(),
            outputs: outputs.collect(),
            select: output::effective_select_ref(self.spec, below),
            exit_codes: exit_codes.collect(),
            allow_missing_positional: command.allow_missing_positional,
            arg_required_else_help: command.arg_required_else_help,
            args_conflicts_with_subcommands: command.args_conflicts_with_subcommands,
            subcommand_precedence_over_arg: command.subcommand_precedence_over_arg,
        };
        self.commands.push(described);
        for subcommand in command.subcommands.values() {
            chain.push(subcommand);
            path.push(subcommand.name.clone());
            self.describe(chain, path);
            path.pop();
            chain.pop();
        }
    }

    /// The program and the names after it, as a person types them.
    fn typed(&self, path: &[String]) -> String {
        [std::slice::from_ref(&self.spec.bin), path]
            .concat()
            .join(" ")
    }

    fn command_refusal(&self, chain: &[&SpecCommand], path: &[String]) -> Result<(), Refusal> {
        let (typed, command) = (self.typed(path), chain[path.len()]);
        let unusable = |message| Err(Refusal::new(Class::Unusable, message));
        let mut declared = (1..=path.len()).map(|end| &path[..end]);
        if let Some(twice) = declared.find(|path| self.repeated.contains(*path)) {
            let twice = twice.join(" ");
            return unusable(format!(
                "the file declares {twice} twice, so it cannot tell which is meant"
            ));
        }
        // The program's own mount adds commands beside the declared ones and changes none.
        let mut mounts = path.len().min(1)..=path.len();
        if let Some(end) = mounts.find(|end| !chain[*end].mounts.is_empty()) {
            let typed = self.typed(&path[..end]);
            return excluded(format!(
                "{typed} finds its commands by running another program: mount is not supported"
            ));
        }
        if command.clause.is_some() {
            return excluded(format!(
                "{typed} repeats groups of arguments: clause is not supported"
            ));
        }
        if command.restart_token.is_some() {
            return excluded(format!(
                "{typed} can start its arguments again: restart_token is not supported"
            ));
        }
        if command.external_subcommand {
            return excluded(format!(
                "{typed} passes words on to other programs: external_subcommand is not supported"
            ));
        }
        if let (true, Some(name)) = (path.is_empty(), &self.spec.default_subcommand) {
            return excluded(format!(
                "{typed} on its own can mean {typed} {name}: default_subcommand is not \
                 supported, so name the command"
            ));
        }
        if command.subcommand_required {
            let names: Vec<_> = command.subcommands.keys().map(String::as_str).collect();
            let names = names.join(", ");
            return unusable(format!("{typed} needs one of its own commands: {names}"));
        }
        let reaches = |note: &&Note| {
            path.starts_with(&note.path)
                && match &note.part {
                    Part::Command => true,
                    Part::Arg => path == note.path,
                    Part::Flag(name) => {
                        let global = |f: &SpecFlag| f.global && flag_name(f) == *name;
                        path == note.path || chain[note.path.len()].flags.iter().any(global)
                    }
                    Part::Output(_) => false,
                }
        };
        match self.notes.iter().find(reaches) {
            Some(note) => Err(changes(&note.reason, &typed)),
            None => Ok(()),
        }
    }

    fn output_refusal(
        &self,
        chain: &[&SpecCommand],
        path: &[String],
        output: &usage::SpecOutput,
    ) -> Option<Refusal> {
        let name = &output.name;
        // The nearest declaration is the one that counts.
        let declares = |end: &usize| {
            let own = if *end == 0 {
                &self.spec.outputs
            } else {
                &chain[*end].outputs
            };
            own.iter().any(|o| o.name == *name)
        };
        let nearest = (0..=path.len()).rev().find(declares).unwrap_or(0);
        if let Some(reason) = self.noted(&path[..nearest], &Part::Output(name.clone())) {
            return Some(changes(reason, &self.typed(path)));
        }
        (output.framing == output::Framing::Jsonl).then(|| {
            let message = format!(
                "the output {name} is JSON Lines, one value per line: jsonl is not supported"
            );
            Refusal::new(Class::Excluded, message)
        })
    }

    fn noted(&self, path: &[String], part: &Part) -> Option<&Reason> {
        let mut notes = self.notes.iter();
        let note = notes.find(|note| note.path == path && note.part == *part)?;
        Some(&note.reason)
    }

    /// The flags of the last command of `chain`, then the `global` ones above that no nearer
    /// flag replaces. Usage's library would merge a nearer flag into the `global` one, and
    /// Usage's text says that the nearer declaration is the one that counts.
    fn flags(&self, chain: &[&SpecCommand], path: &[String]) -> Vec<Flag> {
        let mut flags: Vec<Flag> = Vec::new();
        for end in (0..=path.len()).rev() {
            let nearer = flags.len();
            for f in chain[end]
                .flags
                .iter()
                .filter(|f| end == path.len() || f.global)
            {
                let name = flag_name(f);
                if flags[..nearer].iter().all(|f| f.name != name) {
                    let reason = self.noted(&path[..end], &Part::Flag(name));
                    let mut flag = self.flag(f);
                    flag.unknown = reason.and_then(|r| r.word.clone());
                    if let Some(reason) = reason.filter(|r| r.word.is_none()) {
                        flag.refusal = Some(changes(reason, &self.typed(path)));
                    }
                    flags.push(flag);
                }
            }
        }
        flags
    }

    fn flag(&self, f: &SpecFlag) -> Flag {
        let spells = |word: &&str| match word.strip_prefix("--") {
            _ if f.negate.as_deref() == Some(word) => true,
            Some(long) => f.long.iter().any(|l| l == long),
            None => word.strip_prefix('-').is_some_and(|short| {
                let mut letters = f.short.iter();
                letters.any(|s| short == s.encode_utf8(&mut [0; 4]))
            }),
        };
        let config = self.settings.iter();
        let config = config.filter(|(_, flags)| flags.iter().any(spells));
        let name = flag_name(f);
        let left_out = |what: &str| {
            let message = format!("flags.{name} {what} not supported");
            Some(Refusal::new(Class::Excluded, message))
        };
        let several = |a: &SpecArg| a.var || a.value_names.len() > 1;
        Flag {
            refusal: if f.count {
                left_out("counts how often it is given: count is")
            } else if f.var && f.arg.is_none() {
                left_out("can be given several times without a value: that is")
            } else if f.value_optional {
                left_out("can be given with or without a value: value_optional is")
            } else if f.default_missing.is_some() {
                left_out("can be given with or without a value: default_missing is")
            } else if f.arg.as_ref().is_some_and(several) {
                left_out("takes several words at once: that is")
            } else {
                None
            },
            long: f.long.clone(),
            short: f.short.clone(),
            negate: f.negate.clone(),
            unknown: None,
            global: f.global,
            required: f.required
                && f.required_if.is_empty()
                && f.required_if_eq.is_empty()
                && f.required_if_eq_all.is_empty()
                && f.required_unless.is_empty()
                && f.required_unless_all.is_empty(),
            var: f.var,
            arg: f.arg.as_ref().map(|a| Arg {
                refusal: None,
                ..arg(a)
            }),
            require_equals: f.require_equals,
            bool_value: f.bool_value,
            default: f.default.clone(),
            default_if: !f.default_if.is_empty(),
            env: f.env_names().map(Into::into).collect(),
            config: config.map(|(name, _)| name.to_string()).collect(),
            overrides: f.overrides.clone(),
            exclusive: f.exclusive,
            action: f.action != SpecFlagAction::Set,
            name,
        }
    }
}

fn changes(reason: &Reason, typed: &str) -> Refusal {
    reason.refuse(&format!("what {typed} means"))
}

fn flag_name(f: &SpecFlag) -> String {
    let short = || f.short.first().map(char::to_string);
    let name = f.long.first().cloned().or_else(short);
    name.unwrap_or_else(|| f.name.clone())
}

fn arg(a: &SpecArg) -> Arg {
    let left_out = |what: &str| {
        let message = format!("args.{} {what} is not supported", a.name);
        Some(Refusal::new(Class::Excluded, message))
    };
    Arg {
        name: a.name.clone(),
        refusal: if a.sigil.is_some() {
            left_out("is marked by a prefix: sigil")
        } else if a.double_dash == SpecDoubleDashChoices::Preserve {
            left_out("keeps -- as a value: double_dash=\"preserve\"")
        } else {
            None
        },
        required: a.required
            && a.required_if.is_empty()
            && a.required_if_eq.is_empty()
            && a.required_if_eq_all.is_empty()
            && a.required_unless.is_empty()
            && a.required_unless_all.is_empty(),
        var: a.var,
        var_max: a.var_max,
        delimiter: a.delimiter,
        value_terminator: a.value_terminator.clone(),
        sigil: a.sigil.clone(),
        double_dash: match a.double_dash {
            SpecDoubleDashChoices::Automatic => DoubleDash::Automatic,
            SpecDoubleDashChoices::Optional => DoubleDash::Optional,
            SpecDoubleDashChoices::Required => DoubleDash::Required,
            SpecDoubleDashChoices::Preserve => DoubleDash::Preserve,
        },
        default: a.default.clone(),
        env: a.env_names().map(Into::into).collect(),
    }
}
