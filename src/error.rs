use crate::{exit::Status, obi::Problem};
use std::io;

pub(crate) type Result<T> = std::result::Result<T, Error>;

#[derive(Debug)]
pub(crate) enum Error {
    Command(Status, String),
    Output(io::Error),
}
impl Error {
    pub(crate) fn usage(message: impl Into<String>) -> Self {
        Self::Command(Status::Trouble, message.into())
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
        let mut message = p.text();
        for hint in p.hints {
            message.push_str("\nhint: ");
            message.push_str(&hint);
        }
        Self::Command(p.status, message)
    }
}
