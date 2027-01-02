# ob-expose

Use this crate to turn each operation in an OpenBindings interface document
(OBI) into a command. It handles two sides of the same command line.

- **Describe the commands.** Produce an OBI with a Usage file and a
  `local.usage-7.7.r2` binding for each command.
- **Read a command line.** Identify the operation and its input, and supply
  the information needed for help and completion.

The CLI uses the first to describe a file with `ob describe tasks.obi.json` and the second to read commands such as `ob tasks.obi.json list-tasks`. Each works independently.

```rust
use ob_expose::{Exposure, Input, Mount, Read};
use openbindings::PreparationLimits;

let document = openbindings::validate_document(
    r#"{"openbindings": "0.2.0", "operations": {"addTask": {"input": {
        "type": "object", "required": ["title"], "properties": {"title": {"type": "string"}}}}}}"#,
)?
.conformant()
.ok_or("the document does not conform")?;
let commands = Exposure::new(&document, PreparationLimits::default(), |_operation| Ok(()))
    .bare_is_no_input();

// A person types: tasks add-task --title Milk
let words = ["add-task", "--title", "Milk"].map(String::from);
let Read::Call(key, Input::Value(input)) = commands.read(&words)? else {
    return Err("no call".into());
};
assert_eq!((&*key, &*input.text()), ("addTask", r#"{"title":"Milk"}"#));
// The application calls the operation, and writes each output as one line of JSON.

// What a caller of the program `tasks` gets:
let description = commands.describe("tasks", &[Mount { words: &[], operation: None }])?;
assert!(description.left_out.is_empty());
# Ok::<_, Box<dyn std::error::Error>>(())
```

## What it adapts

| | |
| --- | --- |
| A command's name | The operation's key as a command line spells it: `listTasks` is `list-tasks`. The exact key and the aliases work too |
| An option | One member of the input, by its path: `--payload.due-date`. The schema decides how a word becomes a value, and a word that can be read in two ways is refused |
| `--input` | The whole input as JSON, also for what no option can say |
| A caller's input | The binding of the description gives it to the program on standard input |

It changes no document, and it does not check a value against a schema. An operation or a part
that a description cannot hold stands in `left_out`.

## What stays with the application

The crate opens no file and no connection, starts no program and calls no operation. The
application

1. calls the operation, through a binding of the document or with code of its own, and signs in
2. says for each operation whether it can be called, without starting or opening anything
3. decides who may run a command: the crate checks no permission
4. reads `--input` and standard input, and sets the limits
5. writes the outputs, the messages and the exit status as the description promises them
6. writes its own help page, and escapes text of the document before a terminal shows it
7. decides what to do when an old description could reach something else. `reused` finds the cases

The [documentation of the crate](src/lib.rs) has the whole of each promise, a whole program and
the limits. The crate is not published and is no API commitment.
