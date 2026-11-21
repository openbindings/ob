// One dispatch identity per domain command; no implementation is attached yet.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum CommandId {
    Init,
    Show,
    Validate,
    Diff,
    Compat,
    Merge,
    Patch,
    Fmt,
    OperationAdd,
    OperationExampleAdd,
    OperationList,
    OperationShow,
    OperationRename,
    OperationRemove,
    BindingList,
    BindingShow,
    BindingAdd,
    DependencyAdd,
    DependencyList,
    DependencyShow,
    SchemaAdd,
    SchemaList,
    SchemaShow,
    SchemaRename,
    SchemaRemove,
    SchemaBundle,
    SourceList,
    SourceShow,
    SourceAdd,
    SourcePull,
    SourceRename,
    SourceRemove,
    Fetch,
    Invoke,
    ContextSet,
    ContextList,
    ContextShow,
    ContextRemove,
    KindList,
    KindDescribe,
    DelegateJobs,
    DelegateAdd,
    DelegateSet,
    DelegateRemove,
    DelegateList,
    DelegateShow,
    DelegateResolve,
    Describe,
}
/// Every command, by the words that name it.
const COMMANDS: [(&str, CommandId); 48] = [
    ("ob init", CommandId::Init),
    ("ob show", CommandId::Show),
    ("ob validate", CommandId::Validate),
    ("ob diff", CommandId::Diff),
    ("ob compat", CommandId::Compat),
    ("ob merge", CommandId::Merge),
    ("ob patch", CommandId::Patch),
    ("ob fmt", CommandId::Fmt),
    ("ob operation add", CommandId::OperationAdd),
    ("ob operation example add", CommandId::OperationExampleAdd),
    ("ob operation list", CommandId::OperationList),
    ("ob operation show", CommandId::OperationShow),
    ("ob operation rename", CommandId::OperationRename),
    ("ob operation remove", CommandId::OperationRemove),
    ("ob binding list", CommandId::BindingList),
    ("ob binding show", CommandId::BindingShow),
    ("ob binding add", CommandId::BindingAdd),
    ("ob dependency add", CommandId::DependencyAdd),
    ("ob dependency list", CommandId::DependencyList),
    ("ob dependency show", CommandId::DependencyShow),
    ("ob schema add", CommandId::SchemaAdd),
    ("ob schema list", CommandId::SchemaList),
    ("ob schema show", CommandId::SchemaShow),
    ("ob schema rename", CommandId::SchemaRename),
    ("ob schema remove", CommandId::SchemaRemove),
    ("ob schema bundle", CommandId::SchemaBundle),
    ("ob source list", CommandId::SourceList),
    ("ob source show", CommandId::SourceShow),
    ("ob source add", CommandId::SourceAdd),
    ("ob source pull", CommandId::SourcePull),
    ("ob source rename", CommandId::SourceRename),
    ("ob source remove", CommandId::SourceRemove),
    ("ob fetch", CommandId::Fetch),
    ("ob invoke", CommandId::Invoke),
    ("ob context set", CommandId::ContextSet),
    ("ob context list", CommandId::ContextList),
    ("ob context show", CommandId::ContextShow),
    ("ob context remove", CommandId::ContextRemove),
    ("ob kind list", CommandId::KindList),
    ("ob kind describe", CommandId::KindDescribe),
    ("ob delegate jobs", CommandId::DelegateJobs),
    ("ob delegate add", CommandId::DelegateAdd),
    ("ob delegate set", CommandId::DelegateSet),
    ("ob delegate remove", CommandId::DelegateRemove),
    ("ob delegate list", CommandId::DelegateList),
    ("ob delegate show", CommandId::DelegateShow),
    ("ob delegate resolve", CommandId::DelegateResolve),
    ("ob describe", CommandId::Describe),
];

impl CommandId {
    pub(crate) fn from_path(path: &str) -> Option<Self> {
        COMMANDS
            .iter()
            .find(|(words, _)| *words == path)
            .map(|(_, id)| *id)
    }

    /// The words that name the command, such as `ob operation add`, for a
    /// hint that names it.
    pub(crate) fn path(self) -> &'static str {
        COMMANDS
            .iter()
            .find(|(_, id)| *id == self)
            .map(|(words, _)| *words)
            .expect("every command is in the table")
    }
}
