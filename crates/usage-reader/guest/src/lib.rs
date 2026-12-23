//! Reads one Usage file with Usage's own parser and writes the facts a call needs.
//!
//! It runs as a WebAssembly module with no imports, so it reaches no file, process,
//! environment or clock, whatever the parser tries. It parses no command line, which is
//! where Usage would run the commands a file names.
#[path = "../../src/facts.rs"]
mod facts;

use facts::*;
use std::collections::HashSet;
use std::path::Path;
use usage::error::UsageErr;
use usage::kdl::KdlDocument;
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

fn read(file: &[u8]) -> Result<Cli, Error> {
    let text = str::from_utf8(file).map_err(|e| Error::Invalid {
        line: Some(line(file, e.valid_up_to())),
        message: "The text is not UTF-8".into(),
    })?;
    // With a path, a relative include is a file that cannot be opened, as an absolute one is.
    let spec = Spec::parse_str_with_path(text, Path::new("file")).map_err(|e| refusal(file, e))?;
    if let Some(least) = &spec.min_usage_version
        && !supported(least)
    {
        return Err(Error::Version(least.clone()));
    }
    let mut commands = Vec::new();
    describe(&spec, &mut vec![&spec.cmd], &mut commands);
    // Usage keeps the last of several commands with one name and does not say so.
    let mut repeated = HashSet::new();
    if let Ok(document) = text.parse() {
        find_repeated(&document, &mut Vec::new(), &mut repeated);
    }
    for command in &mut commands {
        command.repeated = repeated.contains(&command.path);
    }
    Ok(Cli {
        bin: Some(spec.bin.clone()).filter(|bin| !bin.is_empty()),
        multicall: spec.multicall,
        commands,
    })
}

/// Add the path of every command that `document`, which declares the commands below `path`,
/// has more than once.
fn find_repeated(document: &KdlDocument, path: &mut Vec<String>, found: &mut HashSet<Vec<String>>) {
    let mut seen = HashSet::new();
    for node in document
        .nodes()
        .iter()
        .filter(|n| n.name().value() == "cmd")
    {
        let Some(name) = node.get(0).and_then(|name| name.as_string()) else {
            continue;
        };
        path.push(name.into());
        if !seen.insert(name) {
            found.insert(path.clone());
        }
        if let Some(below) = node.children() {
            find_repeated(below, path, found);
        }
        path.pop();
    }
}

fn refusal(file: &[u8], error: UsageErr) -> Error {
    let (at, message) = match &error {
        UsageErr::FileError(_, path) => return Error::OtherFile(path.display().to_string()),
        UsageErr::InvalidInput(message, span, _) => (Some(span.offset()), message.clone()),
        UsageErr::KdlError(kdl) => {
            let first = kdl.diagnostics.first();
            let message = first.map_or_else(|| kdl.to_string(), ToString::to_string);
            (first.map(|d| d.span.offset()), message)
        }
        _ => (None, error.to_string()),
    };
    Error::Invalid {
        line: at.map(|at| line(file, at)),
        message,
    }
}

fn line(file: &[u8], at: usize) -> usize {
    1 + file.iter().take(at).filter(|b| **b == b'\n').count()
}

/// Whether 7.7.0 is enough. Usage only logs a warning when it is not. As there, `7` and
/// `7.7` leave out zeros.
fn supported(least: &str) -> bool {
    let core = least.find(['-', '+']).unwrap_or(least.len());
    let zeros = match least[..core].matches('.').count() {
        0 => ".0.0",
        1 => ".0",
        _ => "",
    };
    semver::Version::parse(&format!("{}{zeros}{}", &least[..core], &least[core..]))
        .is_ok_and(|least| least <= semver::Version::new(7, 7, 0))
}

/// Add the last command of `chain`, which starts at the program, and those below it.
fn describe<'a>(spec: &'a Spec, chain: &mut Vec<&'a SpecCommand>, commands: &mut Vec<Command>) {
    let (command, below) = (chain[chain.len() - 1], &chain[1..]);
    let program = below.is_empty();
    let undescribed = [
        ("clause", command.clause.is_some()),
        (
            "default_subcommand",
            program && spec.default_subcommand.is_some(),
        ),
        ("external_subcommand", command.external_subcommand),
        ("mount", !command.mounts.is_empty()),
        ("restart_token", command.restart_token.is_some()),
    ];
    commands.push(Command {
        path: below.iter().map(|c| c.name.clone()).collect(),
        aliases: [&command.aliases[..], &command.hidden_aliases].concat(),
        repeated: false,
        flags: flags(spec, chain),
        args: command.args.iter().map(arg).collect(),
        outputs: output::effective_outputs_ref(spec, below.iter().copied())
            .into_iter()
            .map(|o| Output {
                framing: match o.framing {
                    output::Framing::Text => Framing::Text,
                    output::Framing::Json => Framing::Json,
                    output::Framing::Jsonl => Framing::Jsonl,
                },
                name: o.name,
                default: o.default,
                select: o.select,
            })
            .collect(),
        select: output::effective_select_ref(spec, below),
        exit_codes: usage::effective_exit_codes_ref(spec, below.iter().copied())
            .into_iter()
            .map(|e| ExitCode {
                code: e.code,
                help: e.help,
            })
            .collect(),
        subcommand_required: command.subcommand_required,
        subcommand_precedence_over_arg: command.subcommand_precedence_over_arg,
        arg_required_else_help: command.arg_required_else_help,
        undescribed: named(&undescribed),
    });
    for subcommand in command.subcommands.values() {
        chain.push(subcommand);
        describe(spec, chain, commands);
        chain.pop();
    }
}

/// The flags in scope as Usage's parser resolves them. That list is in the order of their
/// spellings and has one flag for each name, so this puts back the declared order from the
/// command up, and every flag where the command gives one name to several.
fn flags(spec: &Spec, chain: &[&SpecCommand]) -> Vec<Flag> {
    let mut resolved = usage::available_flags(chain);
    let mut take = |name: &str| {
        let at = resolved.iter().position(|f| f.name == name)?;
        Some(flag(spec, &resolved.swap_remove(at)))
    };
    let (command, above) = chain.split_last().expect("a chain starts at the program");
    let own = command.flags.iter().filter_map(|f| {
        let taken = take(&f.name);
        let names = command.flags.iter().filter(|other| other.name == f.name);
        if names.count() > 1 {
            Some(flag(spec, f))
        } else {
            taken
        }
    });
    let mut flags: Vec<_> = own.collect();
    let above = above.iter().rev().flat_map(|command| &command.flags);
    flags.extend(above.filter(|f| f.global).filter_map(|f| take(&f.name)));
    flags
}

fn flag(spec: &Spec, f: &SpecFlag) -> Flag {
    let spells = |word: &String| match word.strip_prefix("--") {
        _ if f.negate.as_ref() == Some(word) => true,
        Some(long) => f.long.iter().any(|l| l == long),
        None => f
            .short
            .iter()
            .any(|s| word.strip_prefix('-') == Some(s.encode_utf8(&mut [0; 4]))),
    };
    let config = spec.config.props.iter();
    let config = config.filter(|(_, setting)| setting.cli.iter().any(spells));
    Flag {
        name: f.name.clone(),
        short: f.short.clone(),
        long: f.long.clone(),
        negate: f.negate.clone(),
        global: f.global,
        required: f.required,
        var: f.var,
        var_min: f.var_min,
        var_max: f.var_max,
        count: f.count,
        arg: f.arg.as_ref().map(arg),
        require_equals: f.require_equals,
        value_optional: f.value_optional,
        default_missing: f.default_missing.clone(),
        bool_value: f.bool_value,
        default: f.default.clone(),
        env: f.env_names().map(Into::into).collect(),
        overrides: f.overrides.clone(),
        exclusive: f.exclusive,
        config: config.map(|(name, _)| name.clone()).collect(),
        undescribed: named(&[
            ("action", f.action != SpecFlagAction::Set),
            ("default_if", !f.default_if.is_empty()),
        ]),
    }
}

fn arg(a: &SpecArg) -> Arg {
    Arg {
        name: a.name.clone(),
        required: a.required,
        var: a.var,
        var_min: a.var_min,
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

fn named(constructs: &[(&str, bool)]) -> Vec<String> {
    let declared = constructs.iter().filter(|(_, declared)| *declared);
    declared.map(|(name, _)| (*name).into()).collect()
}
