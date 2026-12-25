//! Reads one Usage file, in the CLI description format of <https://usage.jdx.dev> as version
//! 7.7.0 reads it, and gives the facts that a call needs. It applies the rules of the kind
//! `local.usage-7.7.r1` about the file and the command (US77-009 to US77-017) and those
//! about words and flags that the file alone decides. Its refusals are in the words of that kind.
//!
//! Names and messages hold the file's text as it is, control characters too, so whoever prints
//! them must escape those. An [`Allowance`] is for all the files of one document.
//!
//! The reading is done by Usage's own parser, unmodified, as the WebAssembly module
//! `guest.wasm`, which `guest/build.py` makes from `guest/`. An unusual file can keep that
//! parser busy for minutes, exhaust its stack or name other files to open. So each file gets a
//! new instance that has no imports and a fixed allowance of work, stack and memory, and
//! every file ends as facts or as a [`Refusal`]. The limits count steps and not time, so a
//! file has the same answer on every machine.
//!
//! This crate runs no command, including those a file names, and builds no command line.
//! The module is loaded by the first [`read`] and never before it.
//!
//! Private to the ob workspace (`publish = false`), not an API commitment.
mod facts;

pub use facts::*;
use std::fmt;
use std::sync::OnceLock;
use wasmi::{
    CompilationMode, Config, Engine, Instance, Module, Store, StoreLimits, StoreLimitsBuilder,
    TrapCode, WasmParams, WasmResults,
};

static MODULE: &[u8] = include_bytes!("guest.wasm");

// Each limit is about twice what the largest real files need, out of 25 published ones. Those
// are the file of mise, with 365 commands, and that of seleniumbase-rs, whose 160 commands each
// carry over 100 flags of the program.
/// mise has 639,945 bytes.
const FILE_BYTES: usize = 1280 << 10;
/// Steps of the interpreter. mise takes 2.9 billion.
const WORK: u64 = 6_000_000_000;
/// Steps for all files of one document. A limit on their size would not do: 137 bytes can take
/// all the steps of a file, which are about 4 seconds. mise and seleniumbase-rs take 5 billion
/// together, and 100 files as small as most take less than one.
pub const ALL_WORK: u64 = 2 * WORK;
/// seleniumbase-rs takes 40 MiB.
const MEMORY_BYTES: usize = 80 << 20;
// The interpreter's own stack. The module's, for the parser's locals, is 1 MiB.
const FRAMES: usize = 65_536;
const STACK_BYTES: usize = 1 << 20;

/// Read the bytes of one Usage file.
pub fn read(file: &[u8]) -> Result<Cli, Refusal> {
    let read = Allowance::default().read(file);
    read.expect("no other file took steps")
}

/// The steps that are left for reading the Usage files of one document.
#[derive(Debug)]
pub struct Allowance(u64);
impl Default for Allowance {
    fn default() -> Self {
        Self(ALL_WORK)
    }
}
impl Allowance {
    /// Read the bytes of one more file. `None` says nothing about the file: the files before it
    /// left too few steps for it, and [`read`] may well read it.
    pub fn read(&mut self, file: &[u8]) -> Option<Result<Cli, Refusal>> {
        if file.len() > FILE_BYTES {
            return Some(Err(stopped(Some(TrapCode::OutOfFuel))));
        }
        let given = self.0.min(WORK);
        let (answer, left) = answer(file, given);
        self.0 -= given - left;
        Some(match answer.map_err(|error| error.as_trap_code()) {
            Ok(answer) => serde_json::from_slice(&answer).unwrap_or_else(|_| Err(stopped(None))),
            Err(Some(TrapCode::OutOfFuel)) if given < WORK => {
                self.0 = 0;
                return None;
            }
            Err(code) => Err(stopped(code)),
        })
    }
}

/// The refusal of a file whose reading ended with `code`: at a limit, or by a fault of ours.
fn stopped(code: Option<TrapCode>) -> Refusal {
    let message = match code {
        Some(
            TrapCode::OutOfFuel
            | TrapCode::GrowthOperationLimited
            | TrapCode::StackOverflow
            // The module's stack is at the start of its memory and grows down.
            | TrapCode::MemoryOutOfBounds,
        ) => "document is too long, too deeply nested or too complex to read",
        _ => "document could not be read",
    };
    Refusal::new(Class::NotSupported, message)
}

impl Cli {
    /// The command with these names from the top down, or the program itself without a name.
    pub fn command<S: AsRef<str>>(&self, path: &[S]) -> Result<&Command, Refusal> {
        let path: Vec<&str> = path.iter().map(S::as_ref).collect();
        let command = self.commands.iter().find(|c| c.path == path);
        let command = command.ok_or_else(|| self.no_command(&path))?;
        command.refusal.clone().map_or(Ok(command), Err)
    }

    /// Why there is no command at `path`.
    fn no_command(&self, path: &[&str]) -> Refusal {
        // One pass over the commands, however many names `path` has.
        let holds = |c: &&Command| path.len() >= c.path.len() && c.path == path[..c.path.len()];
        let nearest = self.commands.iter().filter(holds);
        let nearest = nearest.max_by_key(|c| c.path.len());
        let above = nearest.map_or(0, |c| c.path.len());
        if let Some(refusal) = nearest.filter(|c| c.mount && above > 0) {
            return refusal.refusal.clone().expect("a mount is refused");
        }
        let aliased = self.commands.iter().find(|c| {
            let below = c
                .path
                .split_last()
                .is_some_and(|(_, up)| up == &path[..above]);
            below && c.aliases.iter().any(|alias| alias == path[above])
        });
        let message = match aliased {
            Some(c) => {
                let (typed, name) = (path[..=above].join(" "), c.path.join(" "));
                format!("{typed} is another name for {name}: use that name")
            }
            None => {
                let (mut typed, mut length) = (path.join(" "), 200);
                if typed.len() > length {
                    while !typed.is_char_boundary(length) {
                        length -= 1;
                    }
                    typed.truncate(length);
                    typed.push_str("...");
                }
                format!("{} has no command {typed}", self.bin)
            }
        };
        Refusal::new(Class::Unusable, message)
    }
}

/// The module's answer about `file`, from an instance that nothing else uses, and how many of
/// the `given` steps are left.
fn answer(file: &[u8], given: u64) -> (Result<Vec<u8>, wasmi::Error>, u64) {
    let module = module();
    let limits = StoreLimitsBuilder::new()
        .memory_size(MEMORY_BYTES)
        .trap_on_grow_failure(true)
        .build();
    let mut store = Store::new(module.engine(), limits);
    store.limiter(|limits| limits);
    store.set_fuel(given).expect("the engine counts steps");
    let answer = asked(file, module, &mut store);
    (answer, store.get_fuel().expect("the engine counts steps"))
}

fn asked(
    file: &[u8],
    module: &Module,
    mut store: &mut Store<StoreLimits>,
) -> Result<Vec<u8>, wasmi::Error> {
    let instance = Instance::new(&mut store, module, &[])?;
    let memory = instance
        .get_memory(&store, "memory")
        .expect("the module exports its memory");
    let length = file.len() as u32;
    let at: u32 = call(&instance, store, "reader_alloc", length)?;
    memory.write(&mut store, at as usize, file)?;
    let answer: u64 = call(&instance, store, "reader_read", (at, length))?;
    let mut bytes = vec![0; answer as u32 as usize];
    memory.read(&store, (answer >> 32) as usize, &mut bytes)?;
    Ok(bytes)
}

fn call<P: WasmParams, R: WasmResults>(
    instance: &Instance,
    store: &mut Store<StoreLimits>,
    name: &str,
    given: P,
) -> Result<R, wasmi::Error> {
    let function = instance.get_typed_func::<P, R>(&*store, name)?;
    function.call(store, given)
}

/// The module, which every call shares and only a call loads.
fn module() -> &'static Module {
    static LOADED: OnceLock<Module> = OnceLock::new();
    // Each start of ob pays for the functions that it uses, and not for the whole module. The
    // steps of a function's first use include its translation and its validation, by its length,
    // so they too are the same on every machine.
    let load = || loaded(CompilationMode::Lazy).expect("the module is fixed and valid");
    LOADED.get_or_init(load)
}
fn loaded(mode: CompilationMode) -> Result<Module, wasmi::Error> {
    let mut config = Config::default();
    config
        .consume_fuel(true)
        .set_max_recursion_depth(FRAMES)
        .set_max_stack_height(STACK_BYTES)
        .compilation_mode(mode);
    Module::new(&Engine::new(&config), MODULE)
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Refusal {}

#[cfg(test)]
mod tests {
    /// `ob` validates a function when it first uses it, so an invalid one could stay unseen.
    #[test]
    fn the_whole_module_is_valid() {
        super::loaded(wasmi::CompilationMode::Eager).unwrap();
    }

    #[test]
    fn the_module_can_reach_nothing() {
        assert_eq!(super::module().imports().count(), 0);
    }

    #[test]
    fn a_fault_of_the_module_is_not_called_a_limit() {
        let failed = "document could not be read";
        assert_eq!(super::stopped(None).message, failed);
        let fault = Some(wasmi::TrapCode::UnreachableCodeReached);
        assert_eq!(super::stopped(fault).message, failed);
        let limit = super::stopped(Some(wasmi::TrapCode::OutOfFuel));
        assert_ne!(limit.message, failed);
    }

    #[test]
    fn all_files_of_a_document_share_one_allowance() {
        let file = b"bin \"x\"\n";
        let mut whole = super::Allowance::default();
        // The first file also pays for what loading the module left to do.
        whole.read(file).unwrap().unwrap();
        let before = whole.0;
        whole.read(file).unwrap().unwrap();
        let one = before - whole.0;
        let mut two = super::Allowance(2 * one + one / 2);
        assert!(two.read(file).unwrap().is_ok() && two.read(file).unwrap().is_ok());
        for _ in 0..2 {
            assert_eq!(two.read(file), None);
        }
    }
}
