//! Local explanations of findings returned by the kind's SDK roles.
use super::SourceNote;
use openbindings::JsonRef;
use openbindings_source_pull::{OmittedEntry, PullNotice, PullReport};
use std::collections::BTreeSet;

#[derive(Clone, Copy)]
pub enum SourceFinding<'a> {
    Check {
        code: &'a str,
        message: &'a str,
        remedy: Option<JsonRef<'a>>,
    },
    Pull {
        report: &'a PullReport,
        can_add: bool,
    },
    Loss {
        code: &'a str,
        message: &'a str,
        /// JSON Pointers to the members of the bindings' data that settle it.
        members: &'a BTreeSet<String>,
    },
    Omission(&'a OmittedEntry),
    BindingNotice(&'a PullNotice),
    UnmatchedBinding {
        key: &'a str,
    },
    ReAdd {
        check: bool,
    },
}

pub trait SourceHints {
    fn set_context(&self) -> String;
    fn source(&self) -> &str;
    fn show_source(&self) -> Option<String>;
    fn check(&self) -> String;
    fn add(&self, options: &str) -> String;
    fn readd(&self, options: &str) -> String;
    fn readd_note(&self) -> &'static str;
    fn retry_add(&self, options: &str) -> String;
    fn pull(&self, options: &str) -> String;
    fn prior_details(&self, hint: &str) -> &[String];
}

#[derive(Default)]
pub struct FindingExplanation {
    pub sentence: Option<String>,
    /// What bindings have in common whose losses are of places in the source that
    /// they share, after their number, so that each such loss is told once.
    pub shared_loss: Option<String>,
    /// Binding notice codes to count separately per source in the text check report.
    pub counted_binding_notices: &'static [&'static str],
    /// Notices about the previous binding that become obsolete on apply.
    pub obsolete_binding_notices: &'static [&'static str],
    /// The part named by a grouped omission when it has no operation or schema key.
    pub omission_label: Option<String>,
    /// The location the kind identified for the cause of an omission.
    pub omission_at: Option<String>,
    /// Whether an excluded operation's declaration is at fault. One that is right but
    /// that the kind cannot call was read, and there is nothing to correct in it.
    pub omission_at_fault: bool,
    /// The cause to report in place of a message that asks to correct a right declaration.
    pub omission_cause: Option<String>,
    /// Shared cause of omissions whose reported messages end in different remedies.
    pub omission_group: Option<String>,
    /// The cause of an omission whose resource can be supplied by bundling.
    pub bundled_omission_cause: Option<String>,
    pub hints: Vec<String>,
    pub warning: Option<SourceNote>,
    /// An earlier ingestion warning included in the pull warning.
    pub replaces_hint: Option<String>,
    pub target_absent: bool,
    /// The kind's explanation when it refuses every call through this binding.
    pub unusable_binding: Option<String>,
    /// Schema keys for which the source found several reference correspondences.
    pub ambiguous_schemas: Vec<String>,
}

pub type ExplainFinding =
    fn(SourceFinding<'_>, Option<JsonRef<'_>>, &dyn SourceHints) -> FindingExplanation;
