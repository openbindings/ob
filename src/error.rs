use crate::{exit::Status, obi::Problem};
use std::io;

pub(crate) type Result<T> = std::result::Result<T, Error>;

#[derive(Debug)]
pub(crate) enum Error {
    /// A failure with no code, such as a usage error: its `error:` line's
    /// text, then any detail and hint lines.
    Command(Status, String),
    /// A failure of a class that has a code (spine, R7), which its line
    /// ends with and a JSON report carries apart.
    Problem(Problem),
    Output(io::Error),
}
impl Error {
    pub(crate) fn usage(message: impl Into<String>) -> Self {
        Self::Command(Status::Trouble, message.into())
    }
    pub(crate) fn hint(mut self, hint: impl AsRef<str>) -> Self {
        match &mut self {
            Self::Command(_, message) => {
                message.push_str("\nhint: ");
                message.push_str(hint.as_ref());
            }
            Self::Problem(problem) => problem.hints.push(hint.as_ref().to_owned()),
            Self::Output(_) => {}
        }
        self
    }

    pub(crate) fn refused(message: impl Into<String>) -> Self {
        Self::Command(Status::Refused, message.into())
    }
}
impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Self::Output(e)
    }
}
impl From<Problem> for Error {
    fn from(p: Problem) -> Self {
        Self::Problem(p)
    }
}
