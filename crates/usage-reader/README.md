# Usage plan

Given a Usage 7.7.0 description and typed values, inspect the description and
produce arguments for a program. This workspace crate resolves no executable,
runs no commands, and consults no environment. A caller can preview words
without choosing a program file.

```rust
use usage_plan::{read, Planner, Occurrence, FlagValue};
let cli = read(b"bin \"pack\"\nflag \"--verbose\" count=#true\narg \"<item>...\"")?;
let pack = Planner::find(&cli, &[])?;
let words = pack.plan([
    Occurrence::Argument("item", vec!["one".into(), "--verbose".into()]),
    Occurrence::Flag("verbose", FlagValue::Count(2)),
], 4096)?;
assert_eq!(words, ["--verbose", "--verbose", "--", "one", "--verbose"]);
# Ok::<(), Box<dyn std::error::Error>>(())
```

The count budget bounds the bytes expanded from compact repetition counts.
One occurrence holds all texts supplied for the slot in order. Missing slots
remain absent. A switch has a desired state.

An optional value can be explicit text, even empty. Omitting the member
sends nothing. You cannot request the bare flag. Use the long spelling for optional values. Short-only optional
flags remain unsupported.

An argument list declared with double_dash="preserve" keeps literal
`--` values. The planner declines an option-shaped value when protecting
it would insert another literal value. After a separator needed earlier,
a scalar can also receive a literal `--`.

The reader runs the pinned parser with no imports. It follows no includes
and runs no discovery. The caller supplies stdin and decides whether to
execute anything. Each string represents one word without shell quoting.

When the pinned parser rejects a whole file during output resolution, the reader can
recover declarations by parsing with default marks withheld, then restoring them at
their original commands. It can also preserve a command selector naming a local
switch on a leaf command. The parser still resolves selectors on other commands.
Consumers decide whether a particular output can be requested. Ambiguous declaration
locations or other parser errors can still prevent recovery.
