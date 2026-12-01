# Rust command surface

The integrated command list is in the [README](../README.md). Since the command audit of 2026-11-22, the surface is eighteen leaf commands: `init`, `show`, `validate`, `compat`, `merge`, `bundle` and `fmt`; `source add` and `pull`; `invoke`, `context set`, `list` and `remove`; `kind`, `delegate add`, `list` and `remove`; and `completion`. ob does what needs OpenBindings, and you edit the file: the part groups (`operation`, `binding`, `dependency`, `schema`) and `ob patch` are gone, `ob show <obi> [<part>]` shows one part in full where their `list` and `show` commands did, `ob bundle` replaces `ob schema bundle`, and `ob --version` prints the OpenBindings release and revision the build applies. Each removed command prints a hint naming its replacement. Every page, the root help and the five help topics are the draft's text as written, adopted on 2026-11-23 rather than generated; `tests/fixtures/PROVENANCE.json` records the hash of each drafted text block and of the draft files adopted. The following sections document the original 44-command preview at `00848f6`.

This phase makes the designed CLI surface executable in Rust and implements
its first command, `ob validate` (see [below](#ob-validate)). Help, argument
parsing, shell completion and the argument grammar are real; every other
operational command exits 3 and performs no operation. The surface can be
reviewed, and felt from a terminal, independently of the binding-kind work.

## Source of the surface

The surface is the ob CLI draft in the project's design records
(`design/ob-cli-surface-rethink-2026-10-22/surface/` in the
openbindings-project container repository): its spine (`README.md`, with the
root help, the help topics and the command tree) and its help pages
(`help/documents.md`, `help/parts.md`, `help/sources.md`, `help/service.md`),
one page per command, which are the full `--help` text as drafted. The draft
was reviewed over seven rounds, its Sources group rewritten for the 0.2 model
in which sources returned to the document (the fifth version of its
`sources-0.2-decisions.md`, 2026-10-30), and its words follow the
specification, the published interfaces (Operation Invoker, Binding Invoker,
Source Puller, Kind Descriptor, the context document, Delegate Manager,
Software Descriptor) and the schema-comparison profile.

The draft's generator, `tools/gen_ob_surface.py` beside it, writes:

- `src/commands/{documents,parts,sources,service}.rs`: one clap `Command` per
  page, with its summary, its usage line and its page text, and its positional
  arguments and options as the page lists them;
- `src/commands/help.rs`: the root help, the three help topics, and the `-h`
  summary of every page (its usage, first paragraph, commands, options,
  examples and exit status);
- `tests/fixtures/surface.json`: the frozen surface, every path with its
  arguments and flags;
- `tests/fixtures/command-examples.json`: the argv of every example on every
  page, tokenized with the standard shell tokenizer and never executed;
- `tests/fixtures/PROVENANCE.json`: the hashes of the pages the generation
  read.

The generated files are checked in and are the source of truth from then on;
regenerate only when deliberately adopting a changed draft. `ob validate`'s
page was adopted alone on 2026-11-16, from the generator's output for the
current draft: `tests/fixtures/PROVENANCE.json` records it under
`adoptedPages`, and `tests/fixtures/validate-page.txt` is the page as drafted. `src/commands/mod.rs`
holds the helpers the generated code calls and assembles the root;
`src/syntax.rs` holds the argument grammar; `src/main.rs` has the removed-command
hints, the `-h` cut and the one placeholder dispatch boundary. Nothing else is
generated.

## What works

- Root, group, leaf and topic help: `ob --help`, `ob source`,
  `ob help source pull`, `ob source pull --help`, `ob help documents`. `--help`
  and `ob help <command>` print the drafted page; `-h` prints its summary cut.
- The 44 domain command paths, their positionals, options, short forms,
  required options, fixed choices (`-F text|json`, `--check-as`, `--supports`,
  `--job`), and the examples on their pages.
- Repeated values in order; explicit booleans such as `--idempotent=false`;
  signed integer `--preference`; bounded Go-style duration syntax for
  `--timeout`; `--force` alone or `--force=<entry>`, repeatable.
- Argument-only relationships: validate's mode selection, compat's
  `--dependency`, merge's `--onto` and `--ours`/`--theirs`, fmt's `--canonical`,
  source pull's `--check` and the two `--force` forms, invoke's `--context`
  source and `--frames` with `--preflight`, context set's value source,
  delegate set's job changes, `-F json` on a document read from standard
  input, and more than one reader of standard input.
- Removed and renamed commands (`ob synthesize`, `ob source status`,
  `ob kind check`, `ob operation set`, `ob version`, ...) get the draft's
  fixed hint and exit 2.
- Version output and Bash, Zsh, Fish, and PowerShell completion scripts.

Outside `ob validate`, payload text remains opaque. Inline JSON is not parsed
or rounded by the CLI shell; `@FILE` is not opened; URLs are not fetched;
standard input is not read. Accepting command syntax does not validate a
document, schema, context object, name, or kind.

| Exit | Current meaning |
| --- | --- |
| `0` | Help, version, or completion output succeeded |
| `1` | Output I/O failed (a closed output pipe is handled quietly) |
| `2` | Argument parsing or argument-only validation failed, or a removed command was named |
| `3` | A domain command reached the unimplemented boundary; no operation ran |

`ob validate` uses the exit statuses its page gives instead. All other accepted
domain requests leave stdout empty and explain the placeholder on stderr. This also applies to `--quiet`, `--dry-run`, `-F json`, `--check`,
`--preflight` and `describe`. There are no sample success records. Exit codes
described in the operational help are future behavior, not current
capability. Help carries a conspicuous notice about that distinction.

## Deliberate limits and differences

- Clap parses; the drafted page is printed as written for `--help`, so help is
  byte-faithful to the draft, while usage errors use clap's own wording with
  the page's usage line.
- A repeated singleton option is an error; repeatable options append in order.
- Stdin conflicts count actual input sources. A literal `-` in a description
  or output path does not consume stdin.
- Interactive prompts (a kind's source schema, a context challenge, the
  confirmation before a check that executes) are described, not implemented.
- Value validity, document semantics, URL policies, the context store, and
  runtime capability checks belong to future handlers. No permissive parser
  result establishes their policy.

## ob validate

`main.rs` hands `ob validate` to `src/validate.rs` at the dispatch boundary,
after the argument grammar. It depends on the SDK by git revision: core
`openbindings` for documents, conformance, operations and schemas, its default
evaluator for values, and native HTTP discovery for an origin given as a URL,
on a Tokio runtime started only for the first URL.

- `src/obi.rs` reads a document argument (spine R1 and R2): a path or standard
  input, read up to one byte past the SDK's default admission limit, or an
  origin through discovery with plain HTTP admitted (R1); it returns the SDK's
  validation, or a problem with its exit status and ob's code. A version
  outside the 0.2 line is refused there.
- `src/findings.rs` prints a document's findings (R7): in document order, with
  character columns converted from the SDK's byte columns, messages in the
  document's words where the SDK's codes, keywords and facts give them, and the
  alias hint for OBI-06 and OBI-08.
- `src/values.rs` reads values (inline JSON, `@FILE`, `-`, several whitespace
  separated values with the SDK's prefix parser) and checks them against a
  prepared side of an operation, mapping the SDK's outcome to the page's words.
- `src/json.rs` writes reports in the layout the draft's sessions show;
  `src/exit.rs` combines statuses, most serious first: 2, 3, 1, 4, 0.

This build has no kind providers, so `--kinds` gives each source and binding
no verdict once the document conforms. A URL that is not a bare origin exits
2 with a hint to fetch it another way, because the SDK's discovery reads only
an origin's well-known document.

## Internal shape and next phase

`CommandId` identifies each domain leaf, and `main.rs` contains one dispatch
boundary. Only `ob validate` reaches the SDK; there is no context store, kind
adapter or server dependency yet.

When an operation is ready to implement, introduce its typed request and
handler at that boundary. Keep parsing and help available without initializing
host services. The next useful implementation slice is the rest of the
read-only document workflow (`show`, the `list` and `show` commands of each
part), then `source add` and `source pull` over the Kind Descriptor and Source
Puller.

## Verification

`cargo test --locked` checks the Rust tree against the frozen surface, runs the
help-example command lines of every unimplemented command and verifies that
they collectively reach all 43 placeholders, runs `ob validate` as a user runs
it (reproducing the draft's worked sessions byte for byte, every result word and
exit status, standard input, values from files, JSON, and URLs from a loopback
server), and checks grammar, explicit false values, ordered repetitions,
exact payload spellings, help lengths, removed-command hints, completions,
secret-free usage errors, unchanged files, no connection to a supplied
loopback URL, and prompt exit while stdin remains open. Rust CI runs these on
Linux, macOS, and Windows.

The checked-in fixtures are frozen source evidence; change them by
regenerating from a deliberately adopted draft revision.

See [CONTRIBUTING.md](../CONTRIBUTING.md) for the full Rust check commands.
These checks qualify the shell and `ob validate`, not other operational
behavior, cross-platform distribution, performance targets, or a Rust release.

## History

The first Rust surface (2026-10-09) transcribed the frozen Go surface of the
`codex/cli-surface-lab` branch, 73 commands, as the canonical development CLI.
That transcription was replaced on 2026-10-30 by the generated draft surface
described above. The Go implementation is preserved on `legacy/go-cli`; see
[the preservation record](legacy-go.md).
