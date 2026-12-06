//! Local explanations of findings returned by the kind's SDK roles.
use super::SourceNote;
use openbindings::JsonRef;
use openbindings_source_pull::{OmittedEntry, PullReport};

pub enum SourceFinding<'a> {
    Check {
        code: &'a str,
        message: &'a str,
    },
    Pull {
        report: &'a PullReport,
        can_add: bool,
    },
    Loss {
        code: &'a str,
        bindings: usize,
    },
    Omission(&'a OmittedEntry),
    ReAdd {
        check: bool,
        from: Option<&'a str>,
    },
}

pub trait SourceHints {
    fn source(&self) -> &str;
    fn check(&self) -> String;
    fn add(&self, options: &str) -> String;
    fn retry_add(&self, options: &str) -> String;
    fn pull(&self, options: &str) -> String;
    fn prior_details(&self, hint: &str) -> &[String];
}

#[derive(Default)]
pub struct FindingExplanation {
    pub sentence: Option<String>,
    pub hints: Vec<String>,
    pub warning: Option<SourceNote>,
    /// An earlier ingestion warning included in the pull warning.
    pub replaces_hint: Option<String>,
    pub target_absent: bool,
}

pub type ExplainFinding =
    fn(SourceFinding<'_>, Option<JsonRef<'_>>, &dyn SourceHints) -> FindingExplanation;
