# Rust command surface

The [README](../README.md) lists the commands. This page says where their help
and arguments are written, and how to change them.

ob does what needs OpenBindings, and you edit the file. `ob source add`,
`ob source pull` and `ob merge` bring parts into a document, and no command
makes other edits, such as a rename. A removed command prints a hint that
names what does the job now.

## Where it is written

| What | File |
| --- | --- |
| Each command's help page, arguments and options | `src/commands/documents.rs`, `sources.rs`, `service.rs`, `shortcuts.rs` and `runtime.rs` |
| The root help, and the summary `-h` cuts from a page | `src/commands/help.rs` |
| Help topics, such as `ob help documents` | `src/install/help/`, and `src/kinds/openapi_r3/help.txt` |
| `describe`, `completion` and `help`, rows several pages share, and the list of topics | `src/commands/mod.rs`, and `src/install/help/` for the pages of the last two |
| Rules between arguments, such as `--quiet` needing `--check` | `src/syntax.rs` |
| Hints for removed commands, and the step from a command to its handler | `src/main.rs` |

The pages began as a design draft, adopted on 2026-11-23.
`tests/fixtures/PROVENANCE.json` records the hashes of the text adopted then.
The pages have been edited here since, and the draft has not followed. Do not
regenerate them from it.

## Change a command

1. Edit the page and its arguments together. `--help` prints the page as
   written, so an option missing from either fails a test.
2. Make the same change in `tests/fixtures/surface.json`, the record of the
   commands' arguments, options and descriptions, if it has the command. For
   `ob validate`, also change `tests/fixtures/validate-page.txt`.
3. Keep a command's page under 100 lines, a topic within 150, and lines within
   80 columns.
4. If you remove or rename a command, add a row to `REMOVED` in `src/main.rs`.
   Run the command the hint names, and check that it does the old job.

`src/commands/tests.rs` checks the pages, and `tests/command_surface.rs` runs
the program. See [CONTRIBUTING.md](../CONTRIBUTING.md) for the full checks.
