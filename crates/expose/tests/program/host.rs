//! A program with the commands of the document beside it. It is a host as the text of the crate
//! describes one: nothing here knows what a caller was told.
use ob_expose::{Exposure, Mount, Read, compact};
use openbindings::{ConformantDocument, JsonLimits, JsonValue, PreparationLimits};
use std::{
    fs,
    io::{self, Write},
    path::Path,
    thread::sleep,
    time::Duration,
};

#[allow(dead_code)] // The test runs the same code without a process.
fn main() {
    let file = std::env::current_exe().unwrap();
    let words: Vec<_> = std::env::args().skip(1).collect();
    let status = run(
        file.parent().unwrap(),
        &words,
        &mut io::stdin(),
        &mut io::stdout(),
        &mut io::stderr(),
    );
    std::process::exit(status.into());
}

/// Where the commands are: words, and one operation after `=` where they call just that.
pub fn mounts(folder: &Path) -> Vec<(Vec<String>, Option<String>)> {
    let text = fs::read_to_string(folder.join("mounts")).unwrap();
    let mounts = text.lines().map(|line| {
        let (words, one) = match line.split_once('=') {
            Some((words, key)) => (words, Some(key.to_owned())),
            None => (line, None),
        };
        (words.split_whitespace().map(str::to_owned).collect(), one)
    });
    mounts.collect()
}
pub fn document(folder: &Path) -> ConformantDocument {
    let text = fs::read(folder.join("document")).unwrap();
    let read = openbindings::validate_document(text).unwrap();
    read.conformant().expect("a conformant document")
}
/// `off…` cannot be called here.
pub fn exposure(document: &ConformantDocument) -> Exposure {
    Exposure::new(
        document,
        PreparationLimits::default(),
        |operation| match operation.key().starts_with("off") {
            true => Err("it is switched off".into()),
            false => Ok(()),
        },
    )
}
#[allow(dead_code)] // The program itself has no command for it.
pub fn described(folder: &Path, program: &str) -> Result<ob_expose::Description, String> {
    let mounts = mounts(folder);
    let mounts = mounts.iter().map(|(words, one)| Mount {
        words,
        operation: one.as_deref(),
    });
    exposure(&document(folder)).describe(program, &mounts.collect::<Vec<_>>())
}

pub fn run(
    folder: &Path,
    words: &[String],
    stdin: &mut dyn io::Read,
    out: &mut dyn Write,
    messages: &mut dyn Write,
) -> u8 {
    let mut say = |status: u8, why: String| {
        _ = writeln!(messages, "{}", why.escape_debug());
        status
    };
    let mounts = mounts(folder);
    let Some((above, one)) = mounts.iter().find(|(above, _)| words.starts_with(above)) else {
        return say(2, "there is no such command".into());
    };
    let words = &words[above.len()..];
    let commands = exposure(&document(folder));
    let read = match one {
        None => commands.read(words),
        Some(key) => commands.command(key).expect("an operation").read(words),
    };
    let (key, input) = match read {
        Ok(Read::Call(key, input)) => (key, input),
        Ok(Read::Help(_)) => return 0,
        Err(refusal) => return say(2, refusal.to_string()),
    };
    let input = match input.value(stdin, JsonLimits::default()) {
        Ok(input) => input,
        Err(why) => return say(2, why),
    };
    let done = call(folder, &key, input, &mut |value| {
        writeln!(out, "{}", compact(&value.text()))?;
        out.flush()
    });
    done.map_or_else(|why| say(1, why), |()| 0)
}

/// The application: it notes each call and gives its input back, or does what `say` and `then`
/// in it ask for. `say` has the text of each output, so that a call can choose its digits.
fn call(
    folder: &Path,
    key: &str,
    input: Option<JsonValue>,
    each: &mut dyn FnMut(&JsonValue) -> io::Result<()>,
) -> Result<(), String> {
    let given = input.as_ref().map(JsonValue::text);
    let noted = format!("{key}\t{}\n", given.as_deref().unwrap_or("no input"));
    let calls = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(folder.join("calls"));
    calls.unwrap().write_all(noted.as_bytes()).unwrap();
    let Some(input) = input else { return Ok(()) };
    let mut each = |value: &JsonValue| each(value).map_err(|why| why.to_string());
    let Some(outputs) = input.view().get("say") else {
        return each(&input);
    };
    for output in outputs.elements().unwrap() {
        each(&JsonValue::parse(&*output.as_str().unwrap()).unwrap())?;
    }
    let then = input.view().get("then");
    match then.and_then(|then| then.as_str()).as_deref() {
        Some("fail") => Err("the application failed".into()),
        Some("go on") => loop {
            sleep(Duration::from_millis(20));
            each(&JsonValue::boolean(true))?;
        },
        _ => Ok(()),
    }
}
