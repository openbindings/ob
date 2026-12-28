use std::{
    env,
    ffi::OsStr,
    path::{Component, Path, PathBuf},
};

/// Why a name gives no program to run.
#[derive(Debug, PartialEq, Eq)]
pub enum NotFound {
    /// It is not the name of one file, as with a slash in it.
    Name,
    /// No absolute folder of the path holds it.
    Missing,
    /// No file of that name is executable. This is the first.
    NotExecutable(PathBuf),
    /// The system does not let this process execute the first file of that
    /// name, which is executable, for the reason with this number.
    NotAllowed(PathBuf, i32),
    /// Windows would run this file through its shell, which reads the words
    /// again by its own rules.
    ShellScript(PathBuf),
}

/// The file the program called `name` has in the first folder of `path`, the
/// value of PATH, that holds one. A relative or empty entry, which would mean
/// a file in whatever folder ob runs in, is passed over. The result is the
/// folder with the name, not what a symbolic link there leads to.
pub fn find(name: &str, path: &OsStr) -> Result<PathBuf, NotFound> {
    find_for(cfg!(windows), name, path)
}

fn find_for(windows: bool, name: &str, path: &OsStr) -> Result<PathBuf, NotFound> {
    let mut parts = Path::new(name).components();
    if parts.next() != Some(Component::Normal(name.as_ref())) || parts.next().is_some() {
        return Err(NotFound::Name);
    }
    let mut refused = None;
    for folder in env::split_paths(path).filter(|folder| folder.is_absolute()) {
        for file in file_names(windows, name) {
            let file = folder.join(file);
            if !file.is_file() {
                continue;
            }
            if windows && has_suffix(&file.to_string_lossy(), &SCRIPTS) {
                return Err(NotFound::ShellScript(file));
            }
            let Some(why) = refusal(&file) else {
                return Ok(file);
            };
            refused.get_or_insert(why);
        }
    }
    Err(refused.unwrap_or(NotFound::Missing))
}

/// Whether Windows would run the file through its shell. It passes over dots and
/// spaces at the end of a name, and so does this.
#[cfg(windows)]
pub(crate) fn is_shell_script(file: &Path) -> bool {
    let file = std::path::absolute(file).unwrap_or_else(|_| file.to_owned());
    has_suffix(&file.to_string_lossy(), &SCRIPTS)
}
/// The names of files that Windows runs through its shell end like this.
const SCRIPTS: [&str; 2] = [".bat", ".cmd"];

/// Whether the file has an execute permission, for anyone.
pub fn is_executable(file: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.metadata()
            .is_ok_and(|file| file.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    file.is_file()
}

/// The files a name can mean, in the order Windows takes them there.
fn file_names(windows: bool, name: &str) -> Vec<String> {
    const SUFFIXES: [&str; 4] = [".com", ".exe", ".bat", ".cmd"];
    if !windows || has_suffix(name, &SUFFIXES) {
        return vec![name.to_owned()];
    }
    SUFFIXES.map(|suffix| format!("{name}{suffix}")).into()
}

fn has_suffix(name: &str, suffixes: &[&str]) -> bool {
    let name = name.to_ascii_lowercase();
    suffixes.iter().any(|suffix| name.ends_with(suffix))
}

#[cfg(unix)]
fn refusal(file: &Path) -> Option<NotFound> {
    let why = rustix::fs::access(file, rustix::fs::Access::EXEC_OK).err()?;
    let path = file.to_owned();
    Some(match is_executable(file) {
        true => NotFound::NotAllowed(path, why.raw_os_error()),
        false => NotFound::NotExecutable(path),
    })
}
#[cfg(not(unix))]
fn refusal(_: &Path) -> Option<NotFound> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// Folders of empty files, and the PATH that lists them in order.
    fn folders(files: &[&[&str]]) -> (tempfile::TempDir, Vec<PathBuf>) {
        let root = tempfile::tempdir().unwrap();
        let folders = files.iter().enumerate().map(|(i, files)| {
            let folder = root.path().join(i.to_string());
            fs::create_dir(&folder).unwrap();
            for file in *files {
                fs::write(folder.join(file), "").unwrap();
                allow(&folder.join(file), 0o755);
            }
            folder
        });
        let folders = folders.collect();
        (root, folders)
    }
    #[cfg(unix)]
    fn allow(file: &Path, mode: u32) {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(file, fs::Permissions::from_mode(mode)).unwrap();
    }
    #[cfg(not(unix))]
    fn allow(_: &Path, _: u32) {}

    #[test]
    fn a_name_is_one_file_name() {
        let (_root, folders) = folders(&[&["tool"]]);
        let path = env::join_paths(&folders).unwrap();
        let absolute = folders[0].join("tool");
        for name in ["", ".", "..", "./tool", "tool/", "0/tool", "../0/tool"] {
            assert_eq!(find(name, &path), Err(NotFound::Name), "{name}");
        }
        let absolute = absolute.to_str().unwrap();
        assert_eq!(find(absolute, &path), Err(NotFound::Name));
        assert_eq!(find("other", &path), Err(NotFound::Missing));
        assert_eq!(find("tool", OsStr::new("")), Err(NotFound::Missing));
    }

    #[test]
    #[cfg(unix)]
    fn the_first_absolute_folder_with_an_executable_file_gives_the_program() {
        let (root, folders) = folders(&[&["tool"], &["tool"], &["tool"]]);
        let path = env::join_paths(&folders).unwrap();
        assert_eq!(find("tool", &path), Ok(folders[0].join("tool")));
        allow(&folders[0].join("tool"), 0o644);
        assert_eq!(find("tool", &path), Ok(folders[1].join("tool")));
        // A folder of the name is no program.
        fs::remove_file(folders[1].join("tool")).unwrap();
        fs::create_dir(folders[1].join("tool")).unwrap();
        assert_eq!(find("tool", &path), Ok(folders[2].join("tool")));
        allow(&folders[2].join("tool"), 0o644);
        assert_eq!(
            find("tool", &path),
            Err(NotFound::NotExecutable(folders[0].join("tool")))
        );
        // One that is executable, and not for this user.
        allow(&folders[0].join("tool"), 0o011);
        let denied = rustix::io::Errno::ACCESS.raw_os_error();
        assert_eq!(
            find("tool", &path),
            Err(NotFound::NotAllowed(folders[0].join("tool"), denied))
        );
        // The link is the answer: some programs act on the name they run by.
        fs::create_dir(root.path().join("links")).unwrap();
        let link = root.path().join("links/true");
        std::os::unix::fs::symlink("/usr/bin/true", &link).unwrap();
        let links = root.path().join("links");
        assert_eq!(find("true", links.as_os_str()), Ok(link));
    }

    #[test]
    fn relative_and_empty_entries_are_passed_over() {
        // Cargo runs the tests in the crate's folder, so each of these entries
        // reaches Cargo.toml.
        assert!(Path::new("Cargo.toml").is_file());
        let path = env::join_paths(["", ".", "../runner"]).unwrap();
        assert_eq!(find_for(false, "Cargo.toml", &path), Err(NotFound::Missing));
    }

    #[test]
    fn windows_lookup_keeps_the_first_file_in_the_first_folder() {
        let (_root, dirs) = folders(&[
            &["a.com", "a.exe", "b.exe", "tool.v1.com", "named.ExE"],
            &["b.com", "c.exe"],
        ]);
        let path = env::join_paths(&dirs).unwrap();
        let find = |name| find_for(true, name, &path);
        for (name, expected) in [
            ("a", "a.com"),
            ("a.com", "a.com"),
            ("a.exe", "a.exe"),
            ("b", "b.exe"),
            ("tool.v1", "tool.v1.com"),
            ("named.ExE", "named.ExE"),
        ] {
            assert_eq!(find(name), Ok(dirs[0].join(expected)));
        }
        assert_eq!(find("c"), Ok(dirs[1].join("c.exe")));
        assert_eq!(find("missing"), Err(NotFound::Missing));
    }

    /// The choice alone: the files are empty and none is run.
    #[test]
    fn on_windows_a_shell_script_that_comes_first_is_refused() {
        let (_root, folders) =
            folders(&[&["a.exe", "a.cmd", "b.cmd", "e.CMD"], &["b.exe", "c.exe"]]);
        let path = env::join_paths(&folders).unwrap();
        let find = |name| find_for(true, name, &path);
        assert_eq!(find("a"), Ok(folders[0].join("a.exe")));
        assert_eq!(find("c"), Ok(folders[1].join("c.exe")));
        assert_eq!(find("c.exe"), Ok(folders[1].join("c.exe")));
        // A shell would take the script, so the later program is not the one.
        let script = |name| Err(NotFound::ShellScript(folders[0].join(name)));
        assert_eq!(find("b"), script("b.cmd"));
        assert_eq!(find("b.exe"), Ok(folders[1].join("b.exe")));
        assert_eq!(find("a.cmd"), script("a.cmd"));
        assert_eq!(find("e.CMD"), script("e.CMD"));
        assert_eq!(find("d"), Err(NotFound::Missing));
    }
}
