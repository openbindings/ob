//! What tests/usage_kind.rs and loopback.rs need of the system: a tool's file,
//! whether a process runs, Ctrl-C and a terminal.
use std::{
    path::{Path, PathBuf},
    process::Command,
};

#[cfg(unix)]
mod system {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt, process::Stdio};

    pub const TERMINAL: &str = "service_terminal.py";
    pub const PYTHON: &str = "python3";
    pub const FOLDERS: &[&str] = &["/usr/bin", "/bin"];

    pub fn real(path: &Path) -> PathBuf {
        path.canonicalize().unwrap()
    }
    pub fn executable(file: &Path) {
        fs::set_permissions(file, PermissionsExt::from_mode(0o755)).unwrap();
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

/// The first in this test's own path. A tool's path may not have it.
pub fn python() -> PathBuf {
    let path = std::env::var_os("PATH").unwrap();
    std::env::split_paths(&path)
        .map(|folder| folder.join(PYTHON))
        .find(|file| file.exists())
        .unwrap()
}

/// A file in tests/support.
pub fn support(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/support")
        .join(name)
}
