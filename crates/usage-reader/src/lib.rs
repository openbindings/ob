//! Reads one Usage file, in the CLI description format of <https://usage.jdx.dev> as version
//! 7.7.0 reads it, and gives the facts that a call needs.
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
    Config, Engine, Instance, Module, Store, StoreLimits, StoreLimitsBuilder, TrapCode, WasmParams,
    WasmResults,
};

static MODULE: &[u8] = include_bytes!("guest.wasm");

/// The longest file: twice the longest known, which describes mise in 256 KB.
const FILE_BYTES: usize = 512 << 10;
/// Steps of the interpreter. The mise file takes 1.7 billion.
const WORK: u64 = 4_000_000_000;
/// The mise file takes 10 MiB.
const MEMORY_BYTES: usize = 32 << 20;
// The interpreter's own stack. The module's, for the parser's locals, is 1 MiB.
const FRAMES: usize = 65_536;
const STACK_BYTES: usize = 1 << 20;

/// Read the bytes of one Usage file.
pub fn read(file: &[u8]) -> Result<Cli, Refusal> {
    let limit = || {
        let message = "document is too long, too deeply nested or too complex to read";
        Refusal::new(Class::NotSupported, message)
    };
    let failed = || Refusal::new(Class::NotSupported, "document could not be read");
    if file.len() > FILE_BYTES {
        return Err(limit());
    }
    let answer = answer(file).map_err(|error| match error.as_trap_code() {
        Some(
            TrapCode::OutOfFuel
            | TrapCode::GrowthOperationLimited
            | TrapCode::StackOverflow
            // The module's stack is at the start of its memory and grows down.
            | TrapCode::MemoryOutOfBounds,
        ) => limit(),
        _ => failed(),
    })?;
    serde_json::from_slice(&answer).unwrap_or_else(|_| Err(failed()))
}

impl Cli {
    /// The command that a binding names with its names from the top down and single spaces
    /// between them, or the program itself without a name.
    pub fn command(&self, name: Option<&str>) -> Result<&Command, Refusal> {
        let path: Vec<&str> = name.map_or_else(Vec::new, |name| name.split(' ').collect());
        if path.contains(&"") {
            let message =
                "command must be one or more command names with single spaces between them";
            return Err(Refusal::new(Class::NotValid, message));
        }
        let command = self.commands.iter().find(|c| c.path == path);
        let command = command.ok_or_else(|| self.no_command(&path))?;
        command.refusal.clone().map_or(Ok(command), Err)
    }

    /// Why there is no command at `path`.
    fn no_command(&self, path: &[&str]) -> Refusal {
        let declared = |path: &[&str]| self.commands.iter().find(|c| c.path == path);
        let ends = (0..path.len()).rev();
        let nearest = ends.filter_map(|end| declared(&path[..end])).next();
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
            None => format!("{} has no command {}", self.bin, path.join(" ")),
        };
        Refusal::new(Class::Unusable, message)
    }
}

/// The module's answer about `file`, from an instance that nothing else uses.
fn answer(file: &[u8]) -> Result<Vec<u8>, wasmi::Error> {
    let module = module();
    let limits = StoreLimitsBuilder::new()
        .memory_size(MEMORY_BYTES)
        .trap_on_grow_failure(true)
        .build();
    let mut store = Store::new(module.engine(), limits);
    store.limiter(|limits| limits);
    store.set_fuel(WORK)?;
    let instance = Instance::new(&mut store, module, &[])?;
    let memory = instance
        .get_memory(&store, "memory")
        .expect("the module exports its memory");
    let length = file.len() as u32;
    let at: u32 = call(&instance, &mut store, "reader_alloc", length)?;
    memory.write(&mut store, at as usize, file)?;
    let answer: u64 = call(&instance, &mut store, "reader_read", (at, length))?;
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
    LOADED.get_or_init(|| {
        let mut config = Config::default();
        config
            .consume_fuel(true)
            .set_max_recursion_depth(FRAMES)
            .set_max_stack_height(STACK_BYTES);
        Module::new(&Engine::new(&config), MODULE).expect("the module is fixed and valid")
    })
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Refusal {}

#[cfg(test)]
mod tests {
    #[test]
    fn the_module_can_reach_nothing() {
        assert_eq!(super::module().imports().count(), 0);
    }
}
