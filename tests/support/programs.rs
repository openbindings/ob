//! What the tests need of the system: a tool's file, whether a process runs,
//! Ctrl-C and a terminal.
use std::{
    path::{Path, PathBuf},
    process::Command,
};

#[cfg(unix)]
mod system {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt, process::Stdio};

    pub const TERMINAL: &str = "service_terminal.py";
    pub const END: &str = "Ctrl-D";
    pub const PYTHON: &str = "python3";
    pub const FOLDERS: &[&str] = &["/usr/bin", "/bin"];

    pub fn real(path: &Path) -> PathBuf {
        path.canonicalize().unwrap()
    }
    /// Makes a program of a file that this process wrote. Linux starts no program
    /// that somebody has open for writing, and a program that another test starts
    /// meanwhile holds our open files for a moment. So `cp` writes the one that runs.
    pub fn executable(file: &Path) {
        let mut made = file.as_os_str().to_owned();
        made.push(".made");
        let copied = Command::new("/bin/cp").arg(file).arg(&made).status();
        assert!(copied.unwrap().success(), "{}", file.display());
        fs::set_permissions(&made, PermissionsExt::from_mode(0o755)).unwrap();
        fs::rename(made, file).unwrap();
    }
    pub fn send(signal: &str, id: &str) -> bool {
        let mut kill = Command::new("kill");
        let sent = kill.args(["-s", signal, id.trim()]).stderr(Stdio::null());
        sent.status().unwrap().success()
    }
    pub fn runs(_desk: &Path, id: &str) -> bool {
        send("0", id)
    }
    /// `program`, for a test that presses Ctrl-C.
    pub fn with_ctrl_c(_desk: &Path, program: &str) -> Command {
        Command::new(program)
    }
    pub fn press_ctrl_c(_desk: &Path, called: u32) {
        assert!(send("INT", &called.to_string()));
    }
}

#[cfg(windows)]
mod system {
    use super::*;
    use std::{env, fs, os::windows::process::CommandExt, sync::OnceLock};
    use windows_sys::Win32::{
        Foundation::ERROR_SHARING_VIOLATION, System::Threading::CREATE_NO_WINDOW,
    };

    pub const TERMINAL: &str = "service_console.py";
    pub const END: &str = "Ctrl-Z";
    pub const PYTHON: &str = "python.exe";
    pub const FOLDERS: &[&str] = &[r"C:\Windows\System32"];

    /// Without the start that a path in full gets here, which programs show and
    /// few take.
    pub fn real(path: &Path) -> PathBuf {
        let path = path.canonicalize().unwrap();
        let path = path.to_str().unwrap();
        path.strip_prefix(r"\\?\").unwrap_or(path).into()
    }
    /// tests/program/tool.rs, compiled once. Cargo would build and pack a program
    /// of this package with ob itself.
    fn tool() -> &'static Path {
        static TOOL: OnceLock<(tempfile::TempDir, PathBuf)> = OnceLock::new();
        let (_, tool) = TOOL.get_or_init(|| {
            let folder = tempfile::tempdir().unwrap();
            let tool = folder.path().join("tool.exe");
            let compiler = Path::new(env!("CARGO")).with_file_name("rustc.exe");
            let source = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/program/tool.rs");
            let made = Command::new(&compiler)
                .args(["--edition", "2024", "-o"])
                .args([&tool, Path::new(source)])
                .current_dir(folder.path())
                .output();
            let made = made.unwrap_or_else(|why| panic!("{}: {why}", compiler.display()));
            let said = String::from_utf8_lossy(&made.stderr);
            assert!(made.status.success(), "{said}");
            (folder, tool)
        });
        tool
    }
    /// A copy that knows its work by its name.
    pub fn install(file: &Path) {
        fs::copy(tool(), file).unwrap();
    }
    /// A copy that has its work in it: the name it was made with, the folder of the
    /// record, the work and what that needs to know.
    pub fn install_script(file: &Path, lines: &[&str]) {
        let text = lines.join("\n");
        let length = u32::try_from(text.len()).unwrap().to_le_bytes();
        let program = fs::read(tool()).unwrap();
        let parts = [&program[..], text.as_bytes(), &length, b"#ob-test-tool"];
        fs::write(file, parts.concat()).unwrap();
    }
    /// The tool holds a file open that nobody else can open meanwhile.
    pub fn runs(desk: &Path, id: &str) -> bool {
        let alive = desk.join(format!("alive-{}", id.trim()));
        match fs::OpenOptions::new().append(true).open(alive) {
            Ok(_) => false,
            Err(why) => {
                let held = Some(ERROR_SHARING_VIOLATION.cast_signed());
                assert_eq!(why.raw_os_error(), held, "{id}: {why}");
                true
            }
        }
    }
    /// `program`, for a test that presses Ctrl-C. All that is in a console hears
    /// that, so this one gets a console of its own.
    pub fn with_ctrl_c(desk: &Path, program: &str) -> Command {
        let mut command = Command::new(python());
        command
            .arg(support("press_ctrl_c.py"))
            .arg(desk.join("ctrl-c"))
            .arg(program)
            .creation_flags(CREATE_NO_WINDOW);
        command
    }
    pub fn press_ctrl_c(desk: &Path, _called: u32) {
        fs::write(desk.join("ctrl-c"), "").unwrap();
    }
}
pub use system::*;

/// Copies a program that a test then runs. Linux starts none that somebody has open
/// for writing, and a program that another test starts meanwhile holds our open files
/// for a moment. So `cp` writes it.
pub fn copy(from: &Path, to: &Path) {
    #[cfg(unix)]
    {
        let copied = Command::new("/bin/cp").arg(from).arg(to).status();
        assert!(copied.unwrap().success(), "{}", to.display());
    }
    #[cfg(windows)]
    std::fs::copy(from, to).unwrap();
}

/// Runs a program at a terminal, or what a system has for it, with the arguments
/// that follow. OB_SERVICE_TTY_STEPS has what is typed. END is the key that ends it.
pub fn at_a_terminal() -> Command {
    let mut command = Command::new(python());
    command.arg(support(TERMINAL));
    command
}

/// The first in this test's own path. A tool's path may not have it.
pub fn python() -> PathBuf {
    let path = std::env::var_os("PATH").unwrap();
    std::env::split_paths(&path)
        .map(|folder| folder.join(PYTHON))
        .find(|file| file.exists())
        .unwrap()
}

/// A file that has a text only once somebody reads it, and only once.
pub struct Pipe {
    /// What a command calls it.
    pub name: String,
    #[cfg(windows)]
    runtime: tokio::runtime::Runtime,
    /// The only one: whoever opens the pipe a second time, if only to look what it
    /// is, hears that it is busy.
    #[cfg(windows)]
    server: tokio::net::windows::named_pipe::NamedPipeServer,
    #[cfg(unix)]
    path: PathBuf,
}
impl Pipe {
    #[cfg(unix)]
    pub fn new(folder: &Path, name: &str) -> Self {
        let path = folder.join(name);
        let made = Command::new("mkfifo").arg(&path).status().unwrap();
        assert!(made.success());
        let name = name.to_owned();
        Self { name, path }
    }
    /// Windows has these for the whole computer, so the folder is in the name.
    #[cfg(windows)]
    pub fn new(folder: &Path, name: &str) -> Self {
        let folder = folder.file_name().unwrap().to_str().unwrap();
        let name = format!(r"\\.\pipe\ob-test-{}-{folder}-{name}", std::process::id());
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let server = {
            let _entered = runtime.enter();
            let mut options = tokio::net::windows::named_pipe::ServerOptions::new();
            options.max_instances(1).create(&name).unwrap()
        };
        Self {
            name,
            runtime,
            server,
        }
    }
    /// Waits until somebody has opened it, does this, and gives the text.
    #[cfg(unix)]
    pub fn gives(self, text: &str, first: impl FnOnce()) {
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .open(self.path)
            .unwrap();
        first();
        file.write_all(text.as_bytes()).unwrap();
    }
    #[cfg(windows)]
    pub fn gives(self, text: &str, first: impl FnOnce()) {
        use std::os::windows::io::AsRawHandle;
        use tokio::io::AsyncWriteExt;
        use windows_sys::Win32::Storage::FileSystem::FlushFileBuffers;
        let mut server = self.server;
        let opened = |why| panic!("{} was opened and not read: {why}", self.name);
        self.runtime.block_on(async {
            server.connect().await.unwrap_or_else(opened);
            first();
            let given = server.write_all(text.as_bytes()).await;
            given.unwrap_or_else(opened);
        });
        // SAFETY: the handle is open. This waits until all was read, and fails if the
        // other end is closed before that.
        if unsafe { FlushFileBuffers(server.as_raw_handle()) } == 0 {
            opened(std::io::Error::last_os_error());
        }
    }
}

/// A file in tests/support.
pub fn support(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/support")
        .join(name)
}
