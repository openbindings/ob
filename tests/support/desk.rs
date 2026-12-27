//! A folder with programs in it, and `ob` as a person runs it there.
use serde_json::Value;
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    process::{Command, Output, Stdio},
};

pub(crate) struct Desk(tempfile::TempDir);
impl Desk {
    pub(crate) fn new() -> Self {
        Self(tempfile::tempdir().unwrap())
    }
    pub(crate) fn path(&self, name: &str) -> PathBuf {
        self.0.path().canonicalize().unwrap().join(name)
    }
    pub(crate) fn write(&self, name: &str, text: &str) {
        fs::write(self.path(name), text).unwrap();
    }
    /// `cp` writes the program, so that no other test that starts a program
    /// meanwhile holds it open for writing. Linux would not start it then.
    pub(crate) fn script(&self, name: &str, text: &str) {
        let (file, made) = (self.path(name), self.path(&format!("{name}.made")));
        self.write(name, text);
        let copied = Command::new("/bin/cp").arg(&file).arg(&made).status();
        assert!(copied.unwrap().success(), "{name}");
        fs::set_permissions(&made, PermissionsExt::from_mode(0o755)).unwrap();
        fs::rename(made, file).unwrap();
    }
    pub(crate) fn read(&self, name: &str) -> String {
        fs::read_to_string(self.path(name)).unwrap_or_default()
    }
    /// The lines that the programs have written to `log`.
    pub(crate) fn log(&self) -> Vec<String> {
        self.read("log").lines().map(str::to_owned).collect()
    }
    pub(crate) fn ob(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ob"));
        let path = format!("{}:/usr/bin:/bin", self.path("").display());
        command
            .env("PATH", path)
            .env("OB", env!("CARGO_BIN_EXE_ob"))
            .env("OB_CONFIG_DIR", self.path("config"))
            .current_dir(self.path(""))
            .args(args)
            .stdin(Stdio::null());
        for key in ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "NO_PROXY"] {
            command.env_remove(key).env_remove(key.to_lowercase());
        }
        command
    }
    pub(crate) fn run(&self, args: &[&str]) -> End {
        End::of(self.ob(args).output().unwrap())
    }
    #[track_caller]
    pub(crate) fn done(&self, args: &[&str]) -> String {
        let end = self.run(args);
        assert_eq!(end.code, Some(0), "{end:?}");
        end.out
    }
}

#[derive(Debug)]
pub(crate) struct End {
    pub(crate) code: Option<i32>,
    pub(crate) out: String,
    pub(crate) err: String,
}
impl End {
    pub(crate) fn of(output: Output) -> Self {
        Self {
            code: output.status.code(),
            out: String::from_utf8(output.stdout).unwrap(),
            err: String::from_utf8(output.stderr).unwrap(),
        }
    }
    /// The error as `-F json` gives it.
    #[track_caller]
    pub(crate) fn json(&self) -> Value {
        let last = self.err.lines().last().unwrap_or_default();
        serde_json::from_str(last).unwrap_or_else(|_| panic!("{self:?}"))
    }
    /// The report of the graph, without the words for a person.
    #[track_caller]
    pub(crate) fn graph(&self) -> Value {
        fn plain(value: &mut Value) {
            if let Some(members) = value.as_object_mut() {
                members.remove("message");
                members.values_mut().for_each(plain);
            }
        }
        let mut report = self.json()["graph"].take();
        plain(&mut report);
        report
    }
}
