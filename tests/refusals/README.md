# OpenBindings CLI refusal checks

Use this catalog to check what a caller sees when `ob` declines a command and
how the caller can recover. From the repository root on macOS:

```sh
cargo build --locked --release
python3 -B tests/refusals/check.py target/release/ob
```

CI runs the catalog there because it includes Darwin credential errors, POSIX file modes, signals and terminal questions. The ordinary Rust tests still run on every supported host.

Each line of `catalog.jsonl` identifies one refusal. A CLI witness gives its fixture, exit status, output stream and literal cause and recovery text. Use `"hint": true` to assert the recovery on its own hint line. Use `"hintCount"` where duplicate advice or advice for a service status would be a regression. Format-specific witnesses can require a terminal error frame. Several rows can use one execution. Each fixture gets its own document files and config directory. The loopback listeners are owned and reaped by their launching process. Focused Rust witnesses name an exact release test. Unreachable rows record the invariant that makes a replay unnecessary.

When fixing a refusal, add its row and witness to the catalog. Add any new CLI operands to `cases.jsonl` and file recipes to `files.json`. Keep witnesses for variants with different remedies. Replay against the earlier release binary with `--base` to check that the amended witness distinguishes the two releases.
