//! Reads one Usage file, in the CLI description format of <https://usage.jdx.dev> as version
//! 7.7.0 reads it, and gives the facts that a call needs.
//!
//! The reading is done by Usage's own parser, unmodified, as the WebAssembly module
//! `guest.wasm`, which `guest/build.py` makes from `guest/`. An unusual file can keep that
//! parser busy for minutes, exhaust its stack or name other files to open. So each file gets a
//! new instance that has no imports and a fixed allowance of work, stack and memory, and
//! every file ends as facts or as an [`Error`]. The limits count steps and not time, so a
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
pub fn read(file: &[u8]) -> Result<Cli, Error> {
    if file.len() > FILE_BYTES {
        return Err(Error::Limit);
    }
    let answer = answer(file).map_err(|error| match error.as_trap_code() {
        Some(
            TrapCode::OutOfFuel
            | TrapCode::GrowthOperationLimited
            | TrapCode::StackOverflow
            // The module's stack is at the start of its memory and grows down.
            | TrapCode::MemoryOutOfBounds,
        ) => Error::Limit,
        _ => Error::Failed,
    })?;
    serde_json::from_slice(&answer).unwrap_or(Err(Error::Failed))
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

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid {
                line: Some(line),
                message,
            } => write!(f, "line {line}: {message}"),
            Self::Invalid {
                line: None,
                message,
            } => f.write_str(message),
            Self::Version(version) => write!(
                f,
                "the file asks for Usage {version}, and this reads files as Usage 7.7.0 does"
            ),
            Self::OtherFile(path) => write!(
                f,
                "the file takes part of its content from {path}, and only a file that is \
                 complete in itself can be read"
            ),
            Self::Limit => f.write_str("the file is too long, too deeply nested or too complex"),
            Self::Failed => f.write_str("the file could not be read"),
        }
    }
}

impl std::error::Error for Error {}

#[cfg(test)]
mod tests {
    #[test]
    fn the_module_can_reach_nothing() {
        assert_eq!(super::module().imports().count(), 0);
    }
}
