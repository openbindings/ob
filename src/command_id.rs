// One dispatch identity per domain command; no implementation is attached yet.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum CommandId {
    Describe,
    Init,
    Get,
    Show,
    Validate,
    Compat,
    Merge,
    Bundle,
    Fmt,
    SourceAdd,
    SourcePull,
    Invoke,
    ContextSet,
    ContextList,
    ContextRemove,
    Kind,
    List,
    ShortcutAdd,
    ShortcutRemove,
    DelegateAdd,
    DelegateRemove,
    DelegateList,
    RuntimeRegister,
    RuntimeList,
    RuntimeShow,
    RuntimeDescribe,
    RuntimeRemove,
    RuntimeExpose,
    RuntimeUnexpose,
    RuntimeRestore,
    RuntimeUpdate,
    RuntimeCall,
    RuntimeValidateDocument,
}
/// Every command, by the words that name it.
const COMMANDS: [(&str, CommandId); 33] = [
    ("ob describe", CommandId::Describe),
    ("ob init", CommandId::Init),
    ("ob get", CommandId::Get),
    ("ob show", CommandId::Show),
    ("ob validate", CommandId::Validate),
    ("ob compat", CommandId::Compat),
    ("ob merge", CommandId::Merge),
    ("ob bundle", CommandId::Bundle),
    ("ob fmt", CommandId::Fmt),
    ("ob source add", CommandId::SourceAdd),
    ("ob source pull", CommandId::SourcePull),
    ("ob invoke", CommandId::Invoke),
    ("ob context set", CommandId::ContextSet),
    ("ob context list", CommandId::ContextList),
    ("ob context remove", CommandId::ContextRemove),
    ("ob kind", CommandId::Kind),
    ("ob list", CommandId::List),
    ("ob shortcut add", CommandId::ShortcutAdd),
    ("ob shortcut remove", CommandId::ShortcutRemove),
    ("ob delegate add", CommandId::DelegateAdd),
    ("ob delegate remove", CommandId::DelegateRemove),
    ("ob delegate list", CommandId::DelegateList),
    ("ob runtime register", CommandId::RuntimeRegister),
    ("ob runtime list", CommandId::RuntimeList),
    ("ob runtime show", CommandId::RuntimeShow),
    ("ob runtime describe", CommandId::RuntimeDescribe),
    ("ob runtime remove", CommandId::RuntimeRemove),
    ("ob runtime expose", CommandId::RuntimeExpose),
    ("ob runtime unexpose", CommandId::RuntimeUnexpose),
    ("ob runtime restore", CommandId::RuntimeRestore),
    ("ob runtime update", CommandId::RuntimeUpdate),
    ("ob runtime call", CommandId::RuntimeCall),
    (
        "ob runtime validate-document",
        CommandId::RuntimeValidateDocument,
    ),
];

impl CommandId {
    pub(crate) fn from_path(path: &str) -> Option<Self> {
        COMMANDS
            .iter()
            .find(|(words, _)| *words == path)
            .map(|(_, id)| *id)
    }

    /// The words that name the command, such as `ob source add`, for a
    /// hint that names it.
    pub(crate) fn path(self) -> &'static str {
        COMMANDS
            .iter()
            .find(|(_, id)| *id == self)
            .map(|(words, _)| *words)
            .expect("every command is in the table")
    }
}
