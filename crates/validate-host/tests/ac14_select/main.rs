//! AC-14 selection trial, private to these tests and not an API: one
//! selected application exposing two operations, one of which suspends on
//! a native call, served through one trial host (host.rs) and, for
//! comparison, the same work wired directly to the SDK (selected.rs); and a
//! second, unrelated application served by the same host source unedited
//! (tasks.rs). Std-only executor (drive.rs). See trial/README.md.
mod drive;
mod host;
mod selected;
mod tasks;

/// Both applications use one host source, which holds no string literal,
/// so no operation key, alias or name of either, and no application type.
#[test]
fn the_host_names_no_application() {
    let source = include_str!("host.rs");
    for line in source
        .lines()
        .filter(|line| !line.trim_start().starts_with("//"))
    {
        assert!(!line.contains('"'), "{line}");
        assert!(
            !line.contains("Op::") && !line.contains("Tasks::"),
            "{line}"
        );
    }
}
