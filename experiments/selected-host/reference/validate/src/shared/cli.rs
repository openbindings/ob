//! [SHARED] CLI host plumbing: the argument grammar `<operation> <document>`,
//! reading the document bounded as ob reads it, and writing to the streams.
//! The streams are passed in, so a CLI host runs in process as in a binary.
use crate::shared::{Failure, render};
use std::io::{self, Read, Write};

/// The exit status of every host failure, ob's "could not do what was asked".
pub const FAILED: u8 = 2;

pub const UNREADABLE: &str = "ERR_DOCUMENT_UNREADABLE";

pub struct Streams<'a> {
    pub stdin: &'a mut dyn Read,
    pub stdout: &'a mut dyn Write,
    pub stderr: &'a mut dyn Write,
}

impl Streams<'_> {
    pub fn fail(&mut self, failure: &Failure) -> u8 {
        let _ = self
            .stderr
            .write_all(render::error_line(failure).as_bytes());
        FAILED
    }

    pub fn print(&mut self, printed: &render::Printed) {
        let _ = self.stdout.write_all(printed.stdout.as_bytes());
        let _ = self.stderr.write_all(printed.stderr.as_bytes());
    }
}

pub struct Arguments {
    /// None when no operation, or an empty one, was given.
    pub operation: Option<String>,
    pub document: Option<String>,
}

pub fn arguments(args: &[String]) -> Result<Arguments, Failure> {
    if args.len() > 2 {
        return Err(usage());
    }
    Ok(Arguments {
        operation: args.first().filter(|name| !name.is_empty()).cloned(),
        document: args.get(1).cloned(),
    })
}

pub fn usage() -> Failure {
    Failure::new(
        "ERR_USAGE",
        "expected <operation> <document>, the document a path or - for standard input",
    )
}

/// A document read: the name findings use, and at most `bound` bytes.
pub struct Input {
    pub name: String,
    pub bytes: Vec<u8>,
}

pub fn read_document(argument: &str, bound: usize, stdin: &mut dyn Read) -> Result<Input, Failure> {
    let (name, read) = if argument == "-" {
        ("<stdin>".to_owned(), bounded(stdin, bound))
    } else {
        let read = std::fs::File::open(argument).and_then(|file| bounded(file, bound));
        (argument.to_owned(), read)
    };
    match read {
        Ok(bytes) => Ok(Input { name, bytes }),
        Err(error) if error.kind() == io::ErrorKind::NotFound && argument != "-" => Err(
            Failure::new(UNREADABLE, format!("{argument} does not exist")),
        ),
        Err(error) => Err(Failure::new(
            UNREADABLE,
            format!("cannot read {name}: {error}"),
        )),
    }
}

fn bounded(reader: impl Read, bound: usize) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader.take(bound as u64).read_to_end(&mut bytes)?;
    Ok(bytes)
}
