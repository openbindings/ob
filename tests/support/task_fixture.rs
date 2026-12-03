//! The Tasks fake uses the recorded kind name only for session replays.
use std::sync::LazyLock;

pub(crate) const KIND: &str = "fixture.openapi@1";
pub(crate) const RECORDED_KIND: &str = "example.openapi@1";
pub(crate) const KIND_ENV: &str = "OB_TASK_FIXTURE_KIND";

pub(crate) fn installed_kind() -> &'static str {
    if std::env::var(KIND_ENV).as_deref() == Ok(RECORDED_KIND) {
        RECORDED_KIND
    } else {
        KIND
    }
}

pub(crate) fn document(kind: &str) -> &'static str {
    const RECORDED: &str = include_str!("../fixtures/validate/tasks.obi.json");
    static FIXTURE: LazyLock<String> = LazyLock::new(|| RECORDED.replace(RECORDED_KIND, KIND));
    match kind {
        KIND => &FIXTURE,
        RECORDED_KIND => RECORDED,
        _ => panic!("unknown Tasks fixture kind {kind}"),
    }
}
