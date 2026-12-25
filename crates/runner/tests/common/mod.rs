//! A folder in which the probe runs, and the processes that it noted there.
use std::{
    fs,
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

/// A folder for one test's program to run in.
pub struct Folder {
    path: PathBuf,
    /// Removes it in the end, if this made it.
    _made: Option<tempfile::TempDir>,
}
impl Folder {
    pub fn new() -> Self {
        let made = tempfile::tempdir().unwrap();
        Self {
            path: made.path().to_owned(),
            _made: Some(made),
        }
    }
    /// The folder of the process that started this one.
    #[cfg(windows)]
    #[allow(dead_code, reason = "tests/stream.rs starts no other process")]
    pub fn given(path: PathBuf) -> Self {
        Self { path, _made: None }
    }
    pub fn path(&self) -> &Path {
        &self.path
    }
    /// The process each start recorded, in order.
    pub fn started(&self) -> Vec<u32> {
        let starts = fs::read_to_string(self.path().join("starts")).unwrap_or_default();
        let complete = starts.split_inclusive('\n').filter(|l| l.ends_with('\n'));
        complete.map(|line| line.trim().parse().unwrap()).collect()
    }
    pub fn alive(&self) -> Vec<u32> {
        let mut started = self.started();
        started.retain(|&process| self.runs(process));
        started
    }
    #[cfg(unix)]
    fn runs(&self, process: u32) -> bool {
        rustix::process::test_kill_process(pid(process)).is_ok()
    }
    /// It holds a file open that nobody else can open meanwhile. Its number may be
    /// another's by now.
    #[cfg(windows)]
    fn runs(&self, process: u32) -> bool {
        let alive = self.path().join(format!("alive-{process}"));
        match fs::OpenOptions::new().append(true).open(alive) {
            Ok(_) => false,
            Err(why) => {
                use windows_sys::Win32::Foundation::ERROR_SHARING_VIOLATION;
                let held = Some(ERROR_SHARING_VIOLATION.cast_signed());
                assert_eq!(why.raw_os_error(), held, "{process}: {why}");
                true
            }
        }
    }
    /// Nothing that started here is left, give or take the moment the system
    /// takes to collect a process whose parent has gone.
    pub fn assert_gone(&self, starts: usize) {
        assert_eq!(self.started().len(), starts);
        let limit = Instant::now() + Duration::from_secs(2);
        while !self.alive().is_empty() {
            assert!(Instant::now() < limit, "left: {:?}", self.alive());
            thread::sleep(Duration::from_millis(5));
        }
    }
}

#[cfg(unix)]
pub fn pid(process: u32) -> rustix::process::Pid {
    rustix::process::Pid::from_raw(process.cast_signed()).unwrap()
}
